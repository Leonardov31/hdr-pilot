//! Janela com os jogos e o que será feito em cada um.

use crate::decide::{self, ModState, Verdict};
use crate::sources::Sources;
use crate::store::{self, Choice, Config};
use crate::{mods, sys, tray};
use anyhow::Result;
use eframe::egui::{self, Color32, RichText};
use std::sync::mpsc::{Receiver, channel};

type Loaded = Result<(Vec<Verdict>, Vec<String>, Sources)>;

enum Job {
    Load(Receiver<Loaded>),
    Mod(Receiver<Result<String>>),
}

struct App {
    config: Config,
    games: Vec<Verdict>,
    sources: std::sync::Arc<Sources>,
    warnings: Vec<String>,
    message: Option<(bool, String)>,
    job: Option<Job>,
    /// Instalação que precisa de confirmação: (posição, motivo).
    confirm: Option<(usize, String)>,
    startup: bool,
    tray_on: bool,
}

pub fn run() -> Result<()> {
    let config: Config = store::load("config.json")?;
    let icon = egui::IconData { rgba: tray::icon_rgba(), width: tray::ICON_SIZE, height: tray::ICON_SIZE };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("HDR Pilot")
            .with_inner_size([760.0, 560.0])
            .with_min_inner_size([560.0, 360.0])
            .with_icon(icon),
        ..Default::default()
    };
    eframe::run_native(
        "HDR Pilot",
        options,
        Box::new(move |cc| {
            let mut app = App {
                config,
                games: Vec::new(),
                sources: Default::default(),
                warnings: Vec::new(),
                message: None,
                job: None,
                confirm: None,
                startup: sys::starts_with_windows(),
                tray_on: sys::Lock::try_acquire("tray").is_none(),
            };
            app.load(&cc.egui_ctx, false);
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| anyhow::anyhow!("não consegui abrir a janela: {e}"))
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        egui::CentralPanel::default().show(ui, |ui| self.body(ui));
        self.confirm_dialog(&ctx);
    }
}

impl App {
    fn load(&mut self, ctx: &egui::Context, force: bool) {
        let (tx, rx) = channel();
        let (config, ctx) = (self.config.clone(), ctx.clone());
        std::thread::spawn(move || {
            let sources = Sources::load(force);
            let result = decide::evaluate(&config, &sources, force).map(|(v, mut w)| {
                w.extend(sources.warnings.iter().cloned());
                (v, w, sources)
            });
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.job = Some(Job::Load(rx));
    }

    fn poll(&mut self, ctx: &egui::Context) {
        match &self.job {
            Some(Job::Load(rx)) => {
                if let Ok(result) = rx.try_recv() {
                    self.job = None;
                    match result {
                        Ok((games, warnings, sources)) => {
                            self.games = games;
                            self.warnings = warnings;
                            self.sources = sources.into();
                        }
                        Err(e) => self.message = Some((false, format!("{e:#}"))),
                    }
                }
            }
            Some(Job::Mod(rx)) => {
                if let Ok(result) = rx.try_recv() {
                    self.message = Some(match result {
                        Ok(text) => (true, text),
                        Err(e) => (false, format!("{e:#}")),
                    });
                    self.config = store::load("config.json").unwrap_or_default();
                    self.load(ctx, false);
                }
            }
            None => {}
        }
    }

    fn save(&mut self, ctx: &egui::Context, change: impl FnOnce(&mut Config)) {
        if let Err(e) = store::edit_config(change) {
            self.message = Some((false, format!("{e:#}")));
        }
        self.config = store::load("config.json").unwrap_or_default();
        self.load(ctx, false);
    }

    fn install(&mut self, ctx: &egui::Context, index: usize) {
        // O jogo sai da lista enquanto a tarefa roda; `load` a refaz ao terminar.
        let (tx, rx) = channel();
        let (verdict, sources, ctx) = (self.games.remove(index), self.sources.clone(), ctx.clone());
        std::thread::spawn(move || {
            let result = crate::install_verdict(&verdict, &sources)
                .map(|_| format!("RenoDX instalado em {}.", verdict.game.name));
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.job = Some(Job::Mod(rx));
    }

    fn uninstall(&mut self, ctx: &egui::Context, index: usize) {
        let (id, name) = (self.games[index].game.appid, self.games[index].game.name.clone());
        let result = mods::uninstall(id).and_then(|kept| {
            store::edit_config(|c| {
                c.no_mod.insert(id);
            })?;
            Ok(kept)
        });
        self.message = Some(match result {
            Ok(kept) if kept.is_empty() => (true, format!("RenoDX removido de {name}.")),
            Ok(kept) => {
                (true, format!("RenoDX removido de {name}. Mantidos por terem sido alterados: {}", kept.join(", ")))
            }
            Err(e) => (false, format!("{e:#}")),
        });
        self.config = store::load("config.json").unwrap_or_default();
        self.load(ctx, false);
    }

    fn settings(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if self.tray_on {
                ui.colored_label(Color32::from_rgb(90, 200, 120), "HDR automático ativo");
            } else {
                ui.colored_label(Color32::from_rgb(230, 170, 60), "HDR automático parado");
                if ui.button("Ativar").clicked() {
                    let spawned =
                        std::env::current_exe().and_then(|e| std::process::Command::new(e).arg("tray").spawn());
                    match spawned {
                        Ok(_) => self.tray_on = true,
                        Err(e) => self.message = Some((false, e.to_string())),
                    }
                }
            }
            ui.separator();
            if ui.checkbox(&mut self.startup, "Iniciar com o Windows").changed()
                && let Err(e) = sys::set_start_with_windows(self.startup)
            {
                self.message = Some((false, format!("{e:#}")));
                self.startup = sys::starts_with_windows();
            }
            let mut auto = self.config.auto_install;
            let hint = "Só em jogos sem anti-cheat nem modo online, com arquivo verificado.";
            if ui.checkbox(&mut auto, "Instalar RenoDX sozinho").on_hover_text(hint).changed() {
                let ctx = ui.ctx().clone();
                self.save(&ctx, |c| c.auto_install = auto);
            }
            let busy = self.job.is_some();
            if ui.add_enabled(!busy, egui::Button::new("Atualizar dados")).clicked() {
                let ctx = ui.ctx().clone();
                self.load(&ctx, true);
            }
            if busy {
                ui.spinner();
            }
        });
    }

    fn game(&mut self, ui: &mut egui::Ui, index: usize) {
        let v = &self.games[index];
        let id = v.game.appid;
        let current = self.config.choices.get(&id).copied();
        let mut choice = current;
        let (mut install, mut confirm, mut uninstall) = (false, None, false);
        ui.group(|ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(&v.game.name).strong().size(15.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    egui::ComboBox::from_id_salt(id)
                        .selected_text(match choice {
                            None => "Automático",
                            Some(Choice::Hdr) => "Sempre HDR",
                            Some(Choice::Sdr) => "Sempre SDR",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut choice, None, "Automático");
                            ui.selectable_value(&mut choice, Some(Choice::Hdr), "Sempre HDR");
                            ui.selectable_value(&mut choice, Some(Choice::Sdr), "Sempre SDR");
                        });
                });
            });
            ui.horizontal_wrapped(|ui| {
                let color = if v.plan.hdr() { Color32::from_rgb(255, 200, 60) } else { Color32::GRAY };
                ui.colored_label(color, v.plan.label());
                if let Some(url) = &v.review {
                    ui.hyperlink_to("ver análise", url);
                }
                match &v.mod_state {
                    ModState::None => {}
                    ModState::Installed if v.ours => {
                        ui.label("· RenoDX instalado");
                        uninstall = ui.small_button("Remover").clicked();
                    }
                    ModState::Installed => {
                        ui.label("· RenoDX instalado por você");
                    }
                    ModState::Auto => {
                        ui.label("· RenoDX disponível");
                        install = ui.small_button("Instalar").clicked();
                    }
                    ModState::Manual(why) => {
                        ui.label(format!("· RenoDX disponível: {why}"));
                        if ui.small_button("Instalar…").clicked() {
                            confirm = Some(why.clone());
                        }
                    }
                    ModState::Blocked(why) => {
                        ui.label(format!("· RenoDX indisponível: {why}"));
                    }
                }
                if let Some(page) = v.entry.as_ref().and_then(|e| e.page.as_ref()) {
                    ui.hyperlink_to("Nexus", page);
                }
            });
            if let Some(note) = v.entry.as_ref().and_then(|e| e.note.as_ref()) {
                ui.label(RichText::new(note).small().weak());
            }
        });
        let ctx = ui.ctx().clone();
        if choice != current {
            self.save(&ctx, |c| {
                match choice {
                    Some(choice) => c.choices.insert(id, choice),
                    None => c.choices.remove(&id),
                };
            });
        }
        if let Some(why) = confirm {
            self.confirm = Some((index, why));
        } else if install {
            self.install(&ctx, index);
        } else if uninstall {
            self.uninstall(&ctx, index);
        }
    }

    fn confirm_dialog(&mut self, ctx: &egui::Context) {
        let Some((index, why)) = self.confirm.clone() else { return };
        let Some(v) = self.games.get(index) else {
            self.confirm = None;
            return;
        };
        let name = v.game.name.clone();
        egui::Window::new("Instalar RenoDX?")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(format!("{name}: {why}."));
                ui.horizontal(|ui| {
                    if ui.button("Cancelar").clicked() {
                        self.confirm = None;
                    }
                    if ui.button("Instalar mesmo assim").clicked() {
                        self.confirm = None;
                        self.install(ctx, index);
                    }
                });
            });
    }

    fn body(&mut self, ui: &mut egui::Ui) {
        self.settings(ui);
        if let Some((ok, text)) = &self.message {
            let color = if *ok { Color32::from_rgb(90, 200, 120) } else { Color32::from_rgb(240, 100, 90) };
            ui.colored_label(color, text);
        }
        for w in &self.warnings {
            ui.colored_label(Color32::from_rgb(230, 170, 60), w);
        }
        ui.separator();
        // Enquanto algo roda, a lista está para mudar: não aceita cliques.
        let busy = self.job.is_some() || self.confirm.is_some();
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            if self.games.is_empty() && !busy {
                ui.label("Nenhum jogo da Steam instalado.");
            }
            ui.add_enabled_ui(!busy, |ui| {
                for i in 0..self.games.len() {
                    // Um clique pode ter encurtado a lista.
                    if i < self.games.len() {
                        self.game(ui, i);
                    }
                }
            });
        });
    }
}
