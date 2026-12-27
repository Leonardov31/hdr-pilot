//! Ícone na bandeja. A janela roda em outro processo, para este ficar leve.

use crate::{icon, store, sys, watch::Watcher};
use anyhow::Result;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Abre a janela, direto em um jogo se for o caso.
pub fn open_window(appid: Option<u32>) {
    let args = appid.map(|id| vec!["game".to_string(), id.to_string()]).unwrap_or_default();
    let result = std::env::current_exe().and_then(|exe| std::process::Command::new(exe).args(args).spawn());
    if let Err(e) = result {
        store::log(&format!("não consegui abrir a janela: {e}"));
    }
}

/// Inicia a bandeja em outro processo e espera ela assumir.
pub fn start() -> Result<()> {
    std::process::Command::new(std::env::current_exe()?).arg("tray").spawn()?;
    for _ in 0..50 {
        if active() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    anyhow::bail!("o app não conseguiu ficar na bandeja")
}

pub fn active() -> bool {
    sys::Lock::exists("tray")
}
pub fn run() -> Result<()> {
    let Some(_single) = sys::Lock::try_acquire("tray") else {
        return Ok(()); // já está rodando
    };
    let open = MenuItem::new("Abrir HDR Pilot", true, None);
    let startup = CheckMenuItem::new("Iniciar com o Windows", true, sys::starts_with_windows(), None);
    let quit = MenuItem::new("Sair", true, None);
    let menu = Menu::with_items(&[&open, &startup, &PredefinedMenuItem::separator(), &quit])?;
    let _tray = TrayIconBuilder::new()
        .with_tooltip("HDR Pilot")
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_icon(Icon::from_rgba(icon::rgba(32), 32, 32)?)
        .build()?;
    let watcher = Watcher::start();
    store::log("bandeja iniciada");

    // SAFETY: laço de mensagens padrão, na thread que criou o ícone.
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        'main: while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
            while let Ok(e) = MenuEvent::receiver().try_recv() {
                if e.id == *open.id() {
                    open_window(None);
                } else if e.id == *startup.id() {
                    if let Err(e) = sys::set_start_with_windows(startup.is_checked()) {
                        store::log(&format!("iniciar com o Windows: {e:#}"));
                        startup.set_checked(sys::starts_with_windows());
                    }
                } else if e.id == *quit.id() {
                    break 'main;
                }
            }
            while let Ok(e) = TrayIconEvent::receiver().try_recv() {
                if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                    open_window(None);
                }
            }
        }
    }
    watcher.stop();
    Ok(())
}
