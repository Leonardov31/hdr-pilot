//! Ícone na bandeja. A janela roda em outro processo, para este ficar leve.

use crate::{store, sys, watch::Watcher};
use anyhow::Result;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub const ICON_SIZE: u32 = 32;

/// Sol sobre um fundo arredondado, desenhado em código para não depender de arquivos.
pub fn icon_rgba() -> Vec<u8> {
    let mut out = Vec::with_capacity((ICON_SIZE * ICON_SIZE * 4) as usize);
    for y in 0..ICON_SIZE {
        for x in 0..ICON_SIZE {
            let (dx, dy) = (x as f32 - 15.5, y as f32 - 15.5);
            let r = dx.hypot(dy);
            let ray = (dy.atan2(dx) * 4.0).cos() > 0.55 && (9.0..13.5).contains(&r);
            let corner = (dx.abs() - 9.5).max(0.0).hypot((dy.abs() - 9.5).max(0.0));
            out.extend(match () {
                _ if r < 6.8 || ray => [255, 200, 60, 255],
                _ if corner < 6.0 => [32, 34, 48, 255],
                _ => [0, 0, 0, 0],
            });
        }
    }
    out
}

fn open_window() {
    let result = std::env::current_exe().and_then(|exe| std::process::Command::new(exe).spawn());
    if let Err(e) = result {
        store::log(&format!("não consegui abrir a janela: {e}"));
    }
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
        .with_icon(Icon::from_rgba(icon_rgba(), ICON_SIZE, ICON_SIZE)?)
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
                    open_window();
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
                    open_window();
                }
            }
        }
    }
    watcher.stop();
    Ok(())
}
