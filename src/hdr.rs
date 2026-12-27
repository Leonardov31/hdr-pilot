//! Lê e troca o estado de HDR dos monitores pela API DisplayConfig do Windows.
//!
//! Portado de `HdrController` do Smart HDR Manager (MIT, (c) 2026 VantaCode420).
//! O Windows 11 24H2 separou "HDR" de "cor avançada"; usamos as chamadas novas
//! quando existem e as antigas nas versões anteriores.

use anyhow::{Result, bail};
use std::mem::{size_of, zeroed};
use std::time::{Duration, Instant};
use windows_sys::Win32::Devices::Display::*;
use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, LUID};

const GET_ADVANCED_COLOR_INFO_2: i32 = 15;
const SET_HDR_STATE: i32 = 16;

#[repr(C)]
struct ColorInfo2 {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    value: u32,
    color_encoding: i32,
    bits_per_channel: u32,
    active_color_mode: i32,
}

/// Mesmo formato para as chamadas antiga e nova: cabeçalho + bit 0 = ligar.
#[repr(C)]
struct SetState {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    value: u32,
}

#[repr(C)]
struct ColorInfo1 {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    value: u32,
    color_encoding: i32,
    bits_per_channel: u32,
}

#[derive(Clone)]
pub struct Monitor {
    pub name: String,
    /// Identificador que sobrevive a reinícios.
    pub key: String,
    pub supported: bool,
    pub enabled: bool,
    adapter: LUID,
    target: u32,
    modern_api: bool,
}

fn header(kind: i32, size: usize, adapter: LUID, id: u32) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
    DISPLAYCONFIG_DEVICE_INFO_HEADER { r#type: kind, size: size as u32, adapterId: adapter, id }
}

fn utf16(buf: &[u16]) -> String {
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

fn active_paths() -> Result<Vec<DISPLAYCONFIG_PATH_INFO>> {
    // A configuração pode mudar entre as duas chamadas (monitor conectado): tenta de novo.
    for _ in 0..3 {
        let (mut np, mut nm) = (0u32, 0u32);
        // SAFETY: ponteiros para variáveis locais válidas.
        let rc = unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) };
        if rc != ERROR_SUCCESS {
            bail!("GetDisplayConfigBufferSizes: erro {rc}");
        }
        // SAFETY: são structs C simples, para as quais zero é um valor válido.
        let mut paths: Vec<DISPLAYCONFIG_PATH_INFO> = (0..np).map(|_| unsafe { zeroed() }).collect();
        let mut modes: Vec<DISPLAYCONFIG_MODE_INFO> = (0..nm).map(|_| unsafe { zeroed() }).collect();
        // SAFETY: os vetores têm exatamente os tamanhos informados.
        let rc = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut np,
                paths.as_mut_ptr(),
                &mut nm,
                modes.as_mut_ptr(),
                std::ptr::null_mut(),
            )
        };
        if rc == ERROR_SUCCESS {
            paths.truncate(np as usize);
            return Ok(paths);
        }
        if rc != ERROR_INSUFFICIENT_BUFFER {
            bail!("QueryDisplayConfig: erro {rc}");
        }
    }
    bail!("a configuração de monitores não parou de mudar")
}

/// (suportado, ligado, api moderna)
fn read_state(adapter: LUID, id: u32) -> Option<(bool, bool, bool)> {
    let mut new = ColorInfo2 {
        header: header(GET_ADVANCED_COLOR_INFO_2, size_of::<ColorInfo2>(), adapter, id),
        value: 0,
        color_encoding: 0,
        bits_per_channel: 0,
        active_color_mode: 0,
    };
    // SAFETY: o cabeçalho é o primeiro campo e informa o tamanho da struct inteira.
    if unsafe { DisplayConfigGetDeviceInfo((&mut new as *mut ColorInfo2).cast()) } == 0 {
        let supported = new.value & 0x10 != 0;
        let enabled = supported && (new.value & 0x20 != 0 || new.active_color_mode == 2);
        return Some((supported, enabled, true));
    }
    let mut old = ColorInfo1 {
        header: header(DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO, size_of::<ColorInfo1>(), adapter, id),
        value: 0,
        color_encoding: 0,
        bits_per_channel: 0,
    };
    // SAFETY: idem.
    if unsafe { DisplayConfigGetDeviceInfo((&mut old as *mut ColorInfo1).cast()) } == 0 {
        let supported = old.value & 1 != 0;
        return Some((supported, supported && old.value & 2 != 0, false));
    }
    None
}

pub fn monitors() -> Result<Vec<Monitor>> {
    let mut out: Vec<Monitor> = Vec::new();
    for path in active_paths()? {
        let (adapter, id) = (path.targetInfo.adapterId, path.targetInfo.id);
        // SAFETY: struct C simples.
        let mut target: DISPLAYCONFIG_TARGET_DEVICE_NAME = unsafe { zeroed() };
        target.header = header(
            DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
            size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>(),
            adapter,
            id,
        );
        // SAFETY: cabeçalho preenchido com tipo e tamanho corretos.
        unsafe { DisplayConfigGetDeviceInfo(&mut target.header) };
        let mut key = utf16(&target.monitorDevicePath);
        if key.is_empty() {
            key = format!("{}:{}", adapter.LowPart, id);
        }
        if out.iter().any(|m| m.key == key) {
            continue;
        }
        let Some((supported, enabled, modern_api)) = read_state(adapter, id) else { continue };
        let mut name = utf16(&target.monitorFriendlyDeviceName);
        if name.is_empty() {
            name = format!("Monitor {}", out.len() + 1);
        }
        out.push(Monitor { name, key, supported, enabled, adapter, target: id, modern_api });
    }
    Ok(out)
}

fn switch(m: &Monitor, on: bool) -> Result<()> {
    let kind = if m.modern_api { SET_HDR_STATE } else { DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE };
    let req = SetState { header: header(kind, size_of::<SetState>(), m.adapter, m.target), value: on as u32 };
    // SAFETY: o cabeçalho é o primeiro campo e informa o tamanho da struct inteira.
    let rc = unsafe { DisplayConfigSetDeviceInfo((&req as *const SetState).cast()) };
    if rc != 0 {
        bail!("{}: o Windows recusou a troca de HDR (erro {rc})", m.name);
    }
    // A chamada volta antes de o monitor terminar a troca.
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        if read_state(m.adapter, m.target).is_some_and(|(_, enabled, _)| enabled == on) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    bail!("{}: o HDR não mudou de estado em 5 s", m.name)
}

/// Liga o HDR nos monitores compatíveis que estavam desligados e devolve suas chaves.
/// Se um monitor falhar, os que já mudaram ainda são devolvidos, para poderem ser restaurados.
pub fn enable_all() -> Result<Vec<String>> {
    let (mut changed, mut error) = (Vec::new(), None);
    for m in monitors()?.iter().filter(|m| m.supported && !m.enabled) {
        match switch(m, true) {
            Ok(()) => changed.push(m.key.clone()),
            Err(e) => error = Some(e),
        }
    }
    match error {
        Some(e) if changed.is_empty() => Err(e),
        _ => Ok(changed),
    }
}

/// Desliga o HDR apenas nos monitores indicados.
pub fn disable(keys: &[String]) -> Result<()> {
    for m in monitors()?.iter().filter(|m| m.enabled && keys.contains(&m.key)) {
        switch(m, false)?;
    }
    Ok(())
}
