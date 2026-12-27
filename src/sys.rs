//! Pequenos utilitários do Windows.

use anyhow::{Result, bail};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Threading::*;
use winreg::RegKey;
use winreg::enums::*;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Trava entre processos (bandeja, janela e linha de comando).
pub struct Lock(HANDLE);

impl Lock {
    /// Inclui a pasta de dados: uma instância de teste não disputa com a real.
    fn full_name(name: &str) -> Vec<u16> {
        let scope = crate::sources::normalize(&crate::store::data_dir().to_string_lossy());
        wide(&format!("Local\\HdrPilot-{name}-{scope}"))
    }

    fn open(name: &str, wait_ms: u32) -> Option<Self> {
        let name = Self::full_name(name);
        // SAFETY: nome terminado em zero; o handle é fechado no Drop.
        unsafe {
            let h = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            if h.is_null() {
                return None;
            }
            match WaitForSingleObject(h, wait_ms) {
                WAIT_OBJECT_0 | WAIT_ABANDONED => Some(Lock(h)),
                _ => {
                    CloseHandle(h);
                    None
                }
            }
        }
    }

    pub fn acquire(name: &str) -> Result<Self> {
        match Self::open(name, 60_000) {
            Some(l) => Ok(l),
            None => bail!("outra janela do HDR Pilot está ocupada; tente de novo"),
        }
    }

    pub fn try_acquire(name: &str) -> Option<Self> {
        Self::open(name, 0)
    }

    /// Alguém tem esta trava? Só olha, sem tomá-la nem por um instante.
    pub fn exists(name: &str) -> bool {
        let name = Self::full_name(name);
        // SAFETY: nome terminado em zero; o handle aberto é fechado em seguida.
        unsafe {
            let h = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr());
            !h.is_null() && CloseHandle(h) != 0
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        // SAFETY: handle válido e mutex pertencente a esta thread.
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

pub fn process_running(names: &[&str]) -> bool {
    // SAFETY: uso padrão da API de snapshot, com dwSize preenchido.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut found = false;
        let mut more = Process32FirstW(snap, &mut entry) != 0;
        while more && !found {
            let end = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(entry.szExeFile.len());
            let exe = String::from_utf16_lossy(&entry.szExeFile[..end]);
            found = names.iter().any(|n| exe.eq_ignore_ascii_case(n));
            more = Process32NextW(snap, &mut entry) != 0;
        }
        CloseHandle(snap);
        found
    }
}

pub fn timestamp() -> String {
    // SAFETY: struct de saída local.
    let t = unsafe {
        let mut t = std::mem::zeroed();
        GetLocalTime(&mut t);
        t
    };
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

fn run_command() -> Result<String> {
    Ok(format!("\"{}\" tray", std::env::current_exe()?.display()))
}

pub fn starts_with_windows() -> bool {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(RUN_KEY)
        .and_then(|k| k.get_value::<String, _>("HdrPilot"))
        .is_ok_and(|v| run_command().is_ok_and(|c| c == v))
}

pub fn set_start_with_windows(on: bool) -> Result<()> {
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN_KEY)?;
    if on {
        key.set_value("HdrPilot", &run_command()?)?;
    } else if let Err(e) = key.delete_value("HdrPilot")
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(e.into());
    }
    Ok(())
}
