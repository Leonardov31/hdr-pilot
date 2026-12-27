//! Liga o HDR para um jogo e devolve o estado anterior depois.
//!
//! O que foi ligado fica em disco, então um travamento do app ou do PC ainda é desfeito.

use crate::store::{self, Session};
use crate::{hdr, sys};
use anyhow::Result;

/// Liga o HDR onde estava desligado. Não faz nada se o usuário já o usava ligado.
pub fn begin() -> Result<bool> {
    let _lock = sys::Lock::acquire("session")?;
    let mut session: Session = store::load("session.json").unwrap_or_default();
    let changed = hdr::enable_all()?;
    let any = !changed.is_empty();
    for key in changed {
        if !session.monitors.contains(&key) {
            session.monitors.push(key);
        }
    }
    if let Err(e) = store::save("session.json", &session) {
        // Sem registro o HDR ficaria ligado para sempre.
        hdr::disable(&session.monitors)?;
        return Err(e);
    }
    Ok(any)
}

/// Desliga só o que `begin` ligou.
pub fn end() -> Result<bool> {
    let _lock = sys::Lock::acquire("session")?;
    let session: Session = store::load("session.json").unwrap_or_default();
    if session.monitors.is_empty() {
        return Ok(false);
    }
    hdr::disable(&session.monitors)?;
    store::save("session.json", &Session::default())?;
    Ok(true)
}
