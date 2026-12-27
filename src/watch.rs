//! Acompanha a Steam: jogo aberto, jogo fechado e biblioteca alterada.

use crate::decide::{self, Plan, Verdict};
use crate::sources::Sources;
use crate::store::{self, Choice, Config};
use crate::{mods, session, steam, sys};
use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant, SystemTime};
use tauri_winrt_notification::Toast;
use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows_sys::Win32::System::Registry::{REG_NOTIFY_CHANGE_LAST_SET, RegNotifyChangeKeyValue};
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use winreg::RegKey;
use winreg::enums::*;

const APP_ID: &str = "HdrPilot";
const RESCAN: Duration = Duration::from_secs(60);
const REFRESH: Duration = Duration::from_secs(12 * 3600);

enum Event {
    Running(Option<u32>),
    Quit,
}

pub struct Watcher(Sender<Event>, Option<std::thread::JoinHandle<()>>);

impl Watcher {
    pub fn start() -> Self {
        let (tx, rx) = channel();
        let registry_tx = tx.clone();
        std::thread::spawn(move || watch_registry(registry_tx));
        let worker = std::thread::spawn(move || {
            register_app_id();
            let mut state = State::default();
            // Um travamento anterior pode ter deixado o HDR ligado.
            if steam::running_app().is_none() {
                report("restaurar HDR", session::end());
            }
            state.reload(false);
            loop {
                match rx.recv_timeout(RESCAN) {
                    Ok(Event::Running(app)) => state.running(app),
                    Ok(Event::Quit) | Err(RecvTimeoutError::Disconnected) => break,
                    Err(RecvTimeoutError::Timeout) => state.tick(),
                }
            }
            report("restaurar HDR", session::end());
        });
        Watcher(tx, Some(worker))
    }

    /// Restaura o HDR e espera terminar.
    pub fn stop(mut self) {
        let _ = self.0.send(Event::Quit);
        if let Some(w) = self.1.take() {
            let _ = w.join();
        }
    }
}

/// Avisa a cada mudança de `RunningAppID`. O Windows acorda a thread; não há varredura de processos.
fn watch_registry(tx: Sender<Event>) {
    let mut last = None;
    loop {
        let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(steam::registry_path(), KEY_READ);
        let Ok(key) = key else {
            // Steam ainda não instalada.
            std::thread::sleep(Duration::from_secs(30));
            continue;
        };
        // SAFETY: evento próprio desta thread, fechado ao sair do laço.
        let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if event.is_null() {
            std::thread::sleep(Duration::from_secs(5));
            continue;
        }
        loop {
            // Registrar antes de ler, para não perder uma mudança entre as duas coisas.
            // SAFETY: `key` e `event` seguem abertos durante a espera.
            let rc = unsafe { RegNotifyChangeKeyValue(key.raw_handle() as _, 0, REG_NOTIFY_CHANGE_LAST_SET, event, 1) };
            if rc != 0 {
                break;
            }
            let mut now = steam::running_app();
            // Se a Steam caiu com um jogo aberto, o valor fica preso no registro.
            if now.is_some() && last.is_some() && !steam_alive() {
                now = None;
            }
            if now != last {
                last = now;
                if tx.send(Event::Running(now)).is_err() {
                    // SAFETY: handle criado acima.
                    unsafe { CloseHandle(event) };
                    return;
                }
            }
            // Só com jogo aberto há o que conferir de tempos em tempos.
            let wait = if last.is_some() { 5_000 } else { u32::MAX };
            // SAFETY: handle válido. Ao expirar, o laço registra o mesmo evento de novo.
            while unsafe { WaitForSingleObject(event, wait) } != WAIT_OBJECT_0 {
                if !steam_alive() {
                    break;
                }
            }
        }
        // SAFETY: handle criado acima.
        unsafe { CloseHandle(event) };
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn steam_alive() -> bool {
    std::env::var_os("HDR_PILOT_STEAM_KEY").is_some() || sys::process_running(&["steam.exe"])
}

#[derive(Default)]
struct State {
    verdicts: HashMap<u32, Plan>,
    names: HashMap<u32, String>,
    snapshot: Snapshot,
    failed: HashSet<u32>,
    refreshed: Option<Instant>,
    playing: Option<u32>,
}

impl State {
    fn running(&mut self, app: Option<u32>) {
        self.playing = app;
        let Some(id) = app else {
            match session::end() {
                Ok(true) => store::log("jogo fechado: SDR restaurado"),
                Ok(false) => store::log("jogo fechado: nada a restaurar"),
                Err(e) => warn("Não consegui desligar o HDR", &e.to_string()),
            }
            // Mods adiados porque havia um jogo aberto entram na próxima varredura.
            self.snapshot = Snapshot::default();
            return;
        };
        // Algo mudou desde a última varredura (jogo novo, mod instalado pela janela).
        if snapshot() != self.snapshot {
            self.reload(false);
        }
        // A janela pode ter mudado a escolha há instantes.
        let config: Config = store::load("config.json").unwrap_or_default();
        let plan = match config.choices.get(&id) {
            Some(c) => Plan::Chosen(*c),
            None => self.verdicts.get(&id).copied().unwrap_or(Plan::Sdr),
        };
        let name = self.names.get(&id).cloned().unwrap_or_else(|| format!("App {id}"));
        store::log(&format!("{name}: {}", plan.label()));
        // Trocar direto de um jogo HDR para um SDR também precisa restaurar.
        let start = Instant::now();
        let result = if plan.hdr() { session::begin() } else { session::end() };
        if matches!(result, Ok(true)) {
            store::log(&format!("HDR trocado em {} ms", start.elapsed().as_millis()));
        }
        if let Err(e) = result {
            warn(&format!("{name}: não consegui trocar o HDR"), &e.to_string());
        } else if plan == Plan::UnratedNative {
            ask(id, &name);
        }
        if sys::process_running(&["AutoActions.exe"]) {
            warn("O Auto Actions está aberto", "Feche-o para os dois não disputarem o controle do HDR.");
        }
    }

    fn tick(&mut self) {
        if self.playing.is_some() {
            return;
        }
        let snapshot = snapshot();
        let stale = self.refreshed.is_none_or(|t| t.elapsed() > REFRESH);
        if stale || snapshot != self.snapshot {
            self.reload(stale);
        }
    }

    fn reload(&mut self, update_mods: bool) {
        if update_mods || self.refreshed.is_none() {
            self.refreshed = Some(Instant::now());
            self.failed.clear();
        }
        let result = (|| -> Result<()> {
            let config: Config = store::load("config.json")?;
            let sources = Sources::load(false);
            let (verdicts, warnings) = decide::evaluate(&config, &sources, false)?;
            for w in sources.warnings.iter().chain(&warnings) {
                store::log(w);
            }
            for v in &verdicts {
                if update_mods && v.ours {
                    match mods::update(v.game.appid, &sources.assets) {
                        Ok(true) => store::log(&format!("{}: RenoDX atualizado", v.game.name)),
                        Ok(false) => {}
                        Err(e) => store::log(&format!("{}: atualização falhou: {e:#}", v.game.name)),
                    }
                }
                let plan = if self.auto_install(v, &config, &sources) { Plan::RenoDx } else { v.plan };
                self.names.insert(v.game.appid, v.game.name.clone());
                self.verdicts.insert(v.game.appid, plan);
            }
            Ok(())
        })();
        report("atualizar biblioteca", result.map(|_| false));
        // Depois das instalações, que também mudam o que observamos.
        self.snapshot = snapshot();
    }

    fn auto_install(&mut self, v: &Verdict, config: &Config, sources: &Sources) -> bool {
        let (true, Some(exe), Some(entry)) = (decide::should_auto_install(v, config), &v.exe, &v.entry) else {
            return false;
        };
        // Não insiste a cada varredura num jogo que já falhou.
        if self.playing.is_some() || self.failed.contains(&v.game.appid) {
            return false;
        }
        match mods::install(v.game.appid, exe, entry, &sources.assets) {
            Ok(()) => {
                store::log(&format!("{}: RenoDX instalado", v.game.name));
                notify(
                    &format!("{} está pronto em HDR", v.game.name),
                    "RenoDX instalado. Para desfazer, abra o HDR Pilot.",
                );
                true
            }
            Err(e) => {
                self.failed.insert(v.game.appid);
                store::log(&format!("{}: instalação falhou: {e:#}", v.game.name));
                warn(&format!("{}: RenoDX não instalado", v.game.name), &e.to_string());
                false
            }
        }
    }
}

/// O que, ao mudar, exige reavaliar a biblioteca.
#[derive(Default, PartialEq)]
struct Snapshot {
    games: Vec<(u32, bool)>,
    files: [Option<SystemTime>; 2],
}

fn snapshot() -> Snapshot {
    let modified = |f| store::data_dir().join(f).metadata().and_then(|m| m.modified()).ok();
    Snapshot {
        games: steam::installed_games().map(|g| g.iter().map(|g| (g.appid, g.ready)).collect()).unwrap_or_default(),
        files: ["config.json", "installed.json"].map(modified),
    }
}

fn report(what: &str, result: Result<bool>) {
    if let Err(e) = result {
        store::log(&format!("{what}: {e:#}"));
    }
}

// ---------- notificações ----------

fn register_app_id() {
    let path = format!(r"Software\Classes\AppUserModelId\{APP_ID}");
    if let Ok((key, _)) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(path) {
        let _ = key.set_value("DisplayName", &"HDR Pilot");
    }
}

fn notify(title: &str, text: &str) {
    if let Err(e) = Toast::new(APP_ID).title(title).text1(text).show() {
        store::log(&format!("notificação falhou: {e}"));
    }
}

fn warn(title: &str, text: &str) {
    store::log(&format!("{title}: {text}"));
    notify(title, text);
}

fn ask(appid: u32, name: &str) {
    let toast = Toast::new(APP_ID)
        .title(&format!("{name}: HDR nativo ligado"))
        .text1("Não achei uma avaliação positiva deste HDR. O que fazer nas próximas vezes?")
        .add_button("Manter HDR", "hdr")
        .add_button("Usar SDR", "sdr")
        .on_activated(move |action| {
            let choice = match action.as_deref() {
                Some("hdr") => Choice::Hdr,
                Some("sdr") => Choice::Sdr,
                _ => return Ok(()),
            };
            if let Err(e) = store::edit_config(|c| {
                c.choices.insert(appid, choice);
            }) {
                store::log(&format!("não consegui salvar a escolha: {e:#}"));
            }
            Ok(())
        });
    if let Err(e) = toast.show() {
        store::log(&format!("notificação falhou: {e}"));
    }
}
