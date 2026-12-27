#![windows_subsystem = "windows"]

mod decide;
mod hdr;
mod icon;
mod mods;
mod session;
mod sources;
mod steam;
mod store;
mod sys;
mod tray;
mod ui;
mod watch;

use anyhow::{Context, Result, bail};
use decide::ModState;
use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};

const HELP: &str = "HDR Pilot: liga o HDR do Windows ao abrir jogos da Steam

  hdr-pilot                    abre a janela
  hdr-pilot game <appid>       abre a janela em um jogo
  hdr-pilot tray               fica na bandeja e cuida do HDR
  hdr-pilot list               mostra os jogos e o que será feito em cada um
  hdr-pilot status             mostra os monitores
  hdr-pilot on | off           liga o HDR / desliga o que o app ligou
  hdr-pilot install <appid>    instala o RenoDX em um jogo
  hdr-pilot uninstall <appid>  remove o RenoDX instalado pelo app
  hdr-pilot --launch <cmd...>  liga o HDR antes de abrir o jogo
                               (na Steam: \"caminho\\hdr-pilot.exe\" --launch %command%)";

fn main() {
    // SAFETY: sem argumentos por ponteiro. Falha é normal quando não há console.
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    if let Err(e) = run() {
        store::log(&format!("erro: {e:#}"));
        eprintln!("erro: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let word = |i: usize| args.get(i).and_then(|a| a.to_str()).unwrap_or("");
    let appid = || word(1).parse::<u32>().context("informe o AppID do jogo (veja `hdr-pilot list`)");
    match word(0) {
        "" => ui::run(None),
        "game" => ui::run(Some(appid()?)),
        "tray" => tray::run(),
        "list" => list(),
        "status" => {
            for m in hdr::monitors()? {
                let state = match (m.supported, m.enabled) {
                    (false, _) => "sem suporte a HDR",
                    (_, true) => "HDR ligado",
                    (_, false) => "HDR desligado",
                };
                println!("{}: {state}", m.name);
            }
            Ok(())
        }
        "on" => {
            println!("{}", if session::begin()? { "HDR ligado" } else { "nada a mudar" });
            Ok(())
        }
        "off" => {
            println!("{}", if session::end()? { "HDR desligado" } else { "nada a desfazer" });
            Ok(())
        }
        "install" => install(appid()?),
        "uninstall" => {
            let kept = uninstall(appid()?)?;
            println!("removido");
            if !kept.is_empty() {
                println!("mantidos porque foram alterados: {}", kept.join(", "));
            }
            Ok(())
        }
        "--launch" => launch(&args[1..]),
        _ => {
            println!("{HELP}");
            Ok(())
        }
    }
}

fn list() -> Result<()> {
    let config = store::load("config.json")?;
    let sources = sources::Sources::load(false);
    let (verdicts, warnings) = decide::evaluate(&config, &sources, false)?;
    for w in sources.warnings.iter().chain(&warnings) {
        eprintln!("aviso: {w}");
    }
    for v in verdicts {
        println!("{:>8}  {}\n          {}", v.game.appid, v.game.name, v.summary());
        match &v.mod_state {
            ModState::None => {}
            ModState::Installed => println!("          RenoDX instalado"),
            ModState::Available => println!("          RenoDX disponível"),
            ModState::Risky(why) => println!("          RenoDX disponível: {why}"),
            ModState::Blocked(why) => println!("          RenoDX indisponível: {why}"),
        }
    }
    Ok(())
}

fn install(appid: u32) -> Result<()> {
    let config = store::load("config.json")?;
    let sources = sources::Sources::load(false);
    let (verdicts, _) = decide::evaluate(&config, &sources, false)?;
    let v = verdicts.iter().find(|v| v.game.appid == appid).context("jogo não instalado")?;
    install_verdict(v, &sources)?;
    println!("RenoDX instalado em {}", v.game.name);
    Ok(())
}

/// Instalação pedida pelo usuário. As travas de `Blocked` continuam valendo.
pub fn install_verdict(v: &decide::Verdict, sources: &sources::Sources) -> Result<()> {
    match &v.mod_state {
        ModState::Available | ModState::Risky(_) => {}
        ModState::Blocked(why) => bail!("não instalado: {why}"),
        ModState::Installed => bail!("o RenoDX já está instalado"),
        ModState::None => bail!("não há RenoDX para este jogo"),
    }
    let (exe, entry) = (v.exe.as_ref().context("exe não encontrado")?, v.entry.as_ref().context("mod não encontrado")?);
    mods::install(v.game.appid, exe, entry, &sources.assets)?;
    store::log(&format!("{}: RenoDX instalado", v.game.name));
    store::edit_config(|c| {
        c.no_mod.remove(&v.game.appid);
        // Quem instala o mod quer HDR.
        if c.choices.get(&v.game.appid) == Some(&store::Choice::Sdr) {
            c.choices.remove(&v.game.appid);
        }
    })
}

/// Remove o mod e deixa de sugeri-lo. Devolve os arquivos mantidos por terem sido alterados.
pub fn uninstall(appid: u32) -> Result<Vec<String>> {
    let kept = mods::uninstall(appid)?;
    store::edit_config(|c| {
        c.no_mod.insert(appid);
    })?;
    Ok(kept)
}

/// Para jogos que só checam o HDR ao abrir.
fn launch(cmd: &[std::ffi::OsString]) -> Result<()> {
    let program = cmd.first().context("faltou o comando do jogo")?;
    // Um problema no HDR não pode impedir o jogo de abrir.
    if let Err(e) = session::begin() {
        store::log(&format!("--launch: {e:#}"));
    }
    let status = std::process::Command::new(program).args(&cmd[1..]).status();
    // Com a bandeja ativa, ela restaura quando a Steam disser que o jogo fechou.
    if !tray::active() {
        session::end()?;
    }
    std::process::exit(status.context("não consegui abrir o jogo")?.code().unwrap_or(0))
}
