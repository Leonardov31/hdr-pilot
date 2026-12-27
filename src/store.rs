//! Configuração e estado em `%LOCALAPPDATA%\HdrPilot`.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Choice {
    Hdr,
    Sdr,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Escolhas fixadas pelo usuário, por AppID.
    pub choices: BTreeMap<u32, Choice>,
    /// Jogos em que o usuário removeu o mod: não sugerir de novo.
    pub no_mod: BTreeSet<u32>,
    /// Avisar quando a Steam terminar de instalar um jogo.
    pub notify_new: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self { choices: BTreeMap::new(), no_mod: BTreeSet::new(), notify_new: true }
    }
}

/// O que o app mudou e precisa desfazer, mesmo depois de um travamento.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    /// Monitores em que nós ligamos o HDR.
    pub monitors: Vec<String>,
}

pub fn data_dir() -> PathBuf {
    std::env::var_os("HDR_PILOT_DATA").map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_else(|| ".".into())).join("HdrPilot")
    })
}

/// Grava ao lado e renomeia, para uma queda de energia não deixar o arquivo pela metade.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let dir = path.parent().context("caminho sem pasta")?;
    std::fs::create_dir_all(dir)?;
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path).with_context(|| format!("não consegui gravar {}", path.display()))
}

/// Arquivo ausente vira o padrão; arquivo ilegível é erro, para não ser sobrescrito em silêncio.
pub fn load<T: DeserializeOwned + Default>(file: &str) -> Result<T> {
    let path = data_dir().join(file);
    match std::fs::read(&path) {
        Ok(data) => serde_json::from_slice(&data).with_context(|| format!("{} está corrompido", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e).with_context(|| format!("não consegui ler {}", path.display())),
    }
}

pub fn save<T: Serialize>(file: &str, value: &T) -> Result<()> {
    write_atomic(&data_dir().join(file), &serde_json::to_vec_pretty(value)?)
}

pub fn edit_config(change: impl FnOnce(&mut Config)) -> Result<()> {
    let _lock = crate::sys::Lock::acquire("config")?;
    let mut config: Config = load("config.json")?;
    change(&mut config);
    save("config.json", &config)
}

/// Últimos registros, do mais novo para o mais antigo: (data e hora, texto).
pub fn recent_log(max: usize) -> Vec<(String, String)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut data = Vec::new();
    if let Ok(mut f) = std::fs::File::open(data_dir().join("hdr-pilot.log")) {
        let start = f.metadata().map_or(0, |m| m.len().saturating_sub(32 * 1024));
        let _ = f.seek(SeekFrom::Start(start)).and_then(|_| f.read_to_end(&mut data));
    }
    let text = String::from_utf8_lossy(&data);
    let line = |l: &str| Some((l.get(..19)?.to_string(), l.get(20..)?.to_string()));
    // Linhas de continuação de um erro não começam com a data.
    text.lines().rev().filter(|l| l.starts_with("20")).filter_map(line).take(max).collect()
}

pub fn log(message: &str) {
    let path = data_dir().join("hdr-pilot.log");
    if path.metadata().is_ok_and(|m| m.len() > 512 * 1024) {
        let _ = std::fs::rename(&path, path.with_extension("old.log"));
    }
    let _ = std::fs::create_dir_all(data_dir());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{} {message}", crate::sys::timestamp());
    }
}
