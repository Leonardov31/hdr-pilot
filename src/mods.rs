//! Instala e remove ReShade + RenoDX na pasta do jogo.
//!
//! Princípios: nunca sobrescrever arquivo que não seja nosso, nunca executar o
//! instalador do ReShade, e ao remover apagar só o que continua igual ao que gravamos.
//!
//! A obtenção do ReShade e a detecção de anti-cheat seguem as do RHI (GPL-3.0, RankFTW).

use crate::sources::{self, Asset, Mod};
use crate::store;
use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const RESHADE: &str = "https://reshade.me";
/// Não abre o tutorial do ReShade na primeira execução.
const INI: &str = "[OVERLAY]\r\nTutorialProgress=4\r\n";
const RUNTIME_FILES: [&str; 4] = ["ReShade.ini", "ReShade.log", "ReShade.log1", "ReShadePreset.ini"];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Installed {
    pub dir: PathBuf,
    pub addon: String,
    pub reshade: String,
    /// nome do arquivo -> SHA-256 do que gravamos
    pub files: BTreeMap<String, String>,
    /// Arquivos que o ReShade cria e que não existiam antes.
    pub runtime: Vec<String>,
}

pub type Registry = BTreeMap<u32, Installed>;

pub fn registry() -> Result<Registry> {
    store::load("installed.json")
}

pub fn sha256(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

// ---------- inspeção do jogo ----------

/// Procura EAC e BattlEye na pasta do jogo, na do exe e nas intermediárias.
pub fn anti_cheat(game_dir: &Path, exe: Option<&Path>) -> Option<&'static str> {
    let mut dirs = vec![game_dir.to_path_buf()];
    if let Ok(entries) = std::fs::read_dir(game_dir) {
        dirs.extend(entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).take(200));
    }
    let mut up = exe.and_then(Path::parent);
    while let Some(d) = up.filter(|d| d.starts_with(game_dir) && *d != game_dir) {
        dirs.push(d.to_path_buf());
        up = d.parent();
    }
    for dir in dirs {
        for place in [dir.clone(), dir.join("EasyAntiCheat"), dir.join("BattlEye")] {
            let Ok(files) = std::fs::read_dir(place) else { continue };
            for f in files.flatten() {
                let n = f.file_name().to_string_lossy().to_lowercase();
                if !(n.ends_with(".exe") || n.ends_with(".dll")) {
                    continue;
                }
                if n == "start_protected_game.exe" || n.starts_with("easyanticheat") {
                    return Some("Easy Anti-Cheat");
                }
                if n.starts_with("beservice") || n.starts_with("beclient") || n.ends_with("_be.exe") {
                    return Some("BattlEye");
                }
            }
        }
    }
    None
}

/// Existe um add-on de HDR do RenoDX nesta pasta? Ferramentas (limitador de FPS, DLSS...) não contam.
pub fn has_renodx(dir: &Path) -> bool {
    const TOOLS: [&str; 7] = ["devkit", "dlss", "fpslimiter", "limiter", "mfg", "framegen", "unlock"];
    std::fs::read_dir(dir).is_ok_and(|files| {
        files.flatten().any(|f| {
            let n = f.file_name().to_string_lossy().to_lowercase();
            n.starts_with("renodx")
                && [".addon", ".addon64", ".addon32"].iter().any(|e| n.ends_with(e))
                && !TOOLS.iter().any(|t| n.contains(t))
        })
    })
}

pub fn is_64bit(exe: &[u8]) -> Result<bool> {
    let word = |at: usize| exe.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    ensure!(word(0) == Some(0x5A4D), "não é um executável do Windows");
    let pe = exe.get(0x3C..0x40).map(|b| u32::from_le_bytes(b.try_into().expect("4 bytes"))).context("exe truncado")?;
    match word(pe as usize + 4) {
        Some(0x8664) => Ok(true),
        Some(0x014C) => Ok(false),
        _ => bail!("arquitetura não suportada"),
    }
}

fn mentions(data: &[u8], dll: &str) -> bool {
    let lower = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).any(|w| w.eq_ignore_ascii_case(needle));
    let wide: Vec<u8> = dll.encode_utf16().flat_map(u16::to_le_bytes).collect();
    lower(data, dll.as_bytes()) || lower(data, &wide)
}

/// Nome com que o ReShade precisa ser gravado para o jogo carregá-lo.
fn proxy_name(exe: &Path, data: &[u8]) -> Result<&'static str> {
    if exe.to_string_lossy().to_lowercase().contains(r"\binaries\win64\") {
        return Ok("dxgi.dll");
    }
    let unity = exe.with_file_name("UnityPlayer.dll");
    let extra = std::fs::read(unity).unwrap_or_default();
    let has = |dll| mentions(data, dll) || mentions(&extra, dll);
    if has("dxgi.dll") || has("d3d11.dll") || has("d3d12.dll") {
        Ok("dxgi.dll")
    } else if has("d3d9.dll") {
        Ok("d3d9.dll")
    } else {
        bail!("não reconheci a API gráfica do jogo; instale este mod manualmente")
    }
}

// ---------- downloads ----------

fn download(url: &str, limit_mb: u64) -> Result<Vec<u8>> {
    ensure!(url.starts_with("https://"), "endereço sem HTTPS recusado");
    let mut res = sources::agent()
        .get(url)
        .header("Referer", "https://reshade.me/")
        .call()
        .with_context(|| format!("falha ao baixar {url}"))?;
    let data = res.body_mut().with_config().limit(limit_mb * 1024 * 1024).read_to_vec()?;
    Ok(data)
}

/// Extrai um arquivo do ZIP embutido no instalador, sem executá-lo.
fn extract(installer: &[u8], name: &str) -> Result<Vec<u8>> {
    let mut zip =
        zip::ZipArchive::new(Cursor::new(installer)).context("não achei o ZIP dentro do instalador do ReShade")?;
    let mut out = Vec::new();
    zip.by_name(name)
        .with_context(|| format!("{name} não está no instalador"))?
        .take(64 << 20)
        .read_to_end(&mut out)?;
    is_64bit(&out).context("DLL do ReShade inválida")?;
    Ok(out)
}

/// (versão, DLL) do ReShade com suporte a add-ons.
fn reshade(x64: bool) -> Result<(String, Vec<u8>)> {
    static LINK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"/downloads/ReShade_Setup_([\d.]+)_Addon\.exe").expect("regex"));
    let dll = if x64 { "ReShade64.dll" } else { "ReShade32.dll" };
    let cache = store::data_dir().join("cache");
    // O site às vezes responde 500 com a página completa, então o status não é erro aqui.
    let page = sources::agent()
        .get(RESHADE)
        .config()
        .http_status_as_error(false)
        .build()
        .call()?
        .body_mut()
        .read_to_string()?;
    let found = LINK.captures(&page).context("não achei o ReShade em reshade.me")?;
    let version = found[1].to_string();
    let file = cache.join(format!("ReShade-{version}-{dll}"));
    if let Ok(data) = std::fs::read(&file)
        && is_64bit(&data).is_ok_and(|b| b == x64)
    {
        return Ok((version, data));
    }
    let data = extract(&download(&format!("{RESHADE}{}", &found[0]), 64)?, dll)?;
    store::write_atomic(&file, &data)?;
    Ok((version, data))
}

// ---------- instalação ----------

pub fn addon_file(url: &str) -> Option<String> {
    let name = url.rsplit('/').next()?.to_lowercase();
    let plain = name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    (plain && name.starts_with("renodx") && (name.ends_with(".addon64") || name.ends_with(".addon32"))).then_some(name)
}

/// Add-on publicado no release oficial, com SHA-256 conhecido.
pub fn verified<'a>(url: &str, assets: &'a std::collections::HashMap<String, Asset>) -> Option<&'a Asset> {
    // Só vale quando o link da wiki é o do projeto oficial: um fork pode ter outra versão com o mesmo nome.
    let official = url.starts_with("https://clshortfuse.github.io/renodx/")
        || url.starts_with("https://github.com/clshortfuse/renodx/releases/");
    official.then(|| assets.get(&addon_file(url)?)).flatten()
}

pub fn install(appid: u32, exe: &Path, entry: &Mod, assets: &std::collections::HashMap<String, Asset>) -> Result<()> {
    let _lock = crate::sys::Lock::acquire("mods")?;
    ensure!(crate::steam::running_app() != Some(appid), "feche o jogo antes de instalar o mod");
    let mut reg = registry()?;
    ensure!(!reg.contains_key(&appid), "o mod já está instalado");

    let data = std::fs::read(exe).with_context(|| format!("não consegui ler {}", exe.display()))?;
    let x64 = is_64bit(&data)?;
    let url = if x64 { &entry.url64 } else { &entry.url32 };
    let url = url.as_deref().context("o mod não tem versão para a arquitetura deste jogo")?;
    let addon = addon_file(url).context("nome de arquivo inesperado no link do mod")?;
    let proxy = proxy_name(exe, &data)?;

    let payload = match verified(url, assets) {
        Some(a) => {
            let d = download(&a.url, 128)?;
            ensure!(sha256(&d) == a.sha256, "o arquivo baixado não confere com o SHA-256 publicado");
            d
        }
        None => download(url, 128)?,
    };
    ensure!(is_64bit(&payload)? == x64, "o mod baixado não é da arquitetura do jogo");
    let (version, dll) = reshade(x64)?;

    let dir = exe.parent().context("exe sem pasta")?;
    let files = [(proxy, dll), (addon.as_str(), payload), ("ReShade.ini", INI.as_bytes().to_vec())];
    let record = write_files(dir, &files, addon.clone(), version)?;
    reg.insert(appid, record.clone());
    if let Err(e) = store::save("installed.json", &reg) {
        // Sem registro não haveria como remover depois.
        remove_files(&record);
        return Err(e);
    }
    Ok(())
}

fn write_files(dir: &Path, files: &[(&str, Vec<u8>)], addon: String, reshade: String) -> Result<Installed> {
    for (name, _) in files {
        ensure!(!dir.join(name).exists(), "já existe {name} na pasta do jogo (outro mod?); não vou sobrescrever");
    }
    let runtime = RUNTIME_FILES.iter().filter(|f| !dir.join(f).exists()).map(|f| f.to_string()).collect();
    let mut record = Installed { dir: dir.to_path_buf(), addon, reshade, files: BTreeMap::new(), runtime };
    for (name, data) in files {
        record.files.insert(name.to_string(), sha256(data));
        if let Err(e) = std::fs::write(dir.join(name), data) {
            remove_files(&record);
            return Err(e).with_context(|| format!("não consegui gravar {name} na pasta do jogo"));
        }
    }
    Ok(record)
}

/// Remove o que é nosso e devolve os arquivos que mudaram e por isso ficaram.
fn remove_files(record: &Installed) -> Vec<String> {
    let mut kept = Vec::new();
    for (name, hash) in &record.files {
        if record.runtime.contains(name) {
            continue;
        }
        let path = record.dir.join(name);
        match std::fs::read(&path) {
            Ok(data) if sha256(&data) == *hash => {
                if std::fs::remove_file(&path).is_err() {
                    kept.push(name.clone());
                }
            }
            Ok(_) => kept.push(name.clone()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => kept.push(name.clone()),
        }
    }
    // O ReShade reescreve estes, então o hash não serve; não existiam antes da instalação.
    for name in &record.runtime {
        let _ = std::fs::remove_file(record.dir.join(name));
    }
    kept
}

pub fn uninstall(appid: u32) -> Result<Vec<String>> {
    let _lock = crate::sys::Lock::acquire("mods")?;
    ensure!(crate::steam::running_app() != Some(appid), "feche o jogo antes de remover o mod");
    let mut reg = registry()?;
    let record = reg.get(&appid).context("este mod não foi instalado pelo HDR Pilot")?.clone();
    let kept = remove_files(&record);
    reg.remove(&appid);
    store::save("installed.json", &reg)?;
    Ok(kept)
}

/// O release oficial tem outra versão do add-on que instalamos?
pub fn outdated(record: &Installed, assets: &std::collections::HashMap<String, Asset>) -> bool {
    match (assets.get(&record.addon), record.files.get(&record.addon)) {
        (Some(asset), Some(current)) => asset.sha256 != *current,
        _ => false,
    }
}

/// Troca o add-on pelo do release oficial. Devolve se houve atualização.
pub fn update(appid: u32, assets: &std::collections::HashMap<String, Asset>) -> Result<bool> {
    let _lock = crate::sys::Lock::acquire("mods")?;
    let mut reg = registry()?;
    let Some(record) = reg.get_mut(&appid) else { return Ok(false) };
    let (Some(asset), Some(current)) = (assets.get(&record.addon), record.files.get(&record.addon)) else {
        return Ok(false);
    };
    let path = record.dir.join(&record.addon);
    // Se o arquivo mudou por fora, é do usuário: não mexer.
    if asset.sha256 == *current || std::fs::read(&path).map(|d| sha256(&d) != *current).unwrap_or(true) {
        return Ok(false);
    }
    let data = download(&asset.url, 128)?;
    ensure!(sha256(&data) == asset.sha256, "a atualização não confere com o SHA-256 publicado");
    ensure!(crate::steam::running_app() != Some(appid), "jogo aberto; atualização adiada");
    store::write_atomic(&path, &data)?;
    record.files.insert(record.addon.clone(), asset.sha256.clone());
    store::save("installed.json", &reg)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hdr-pilot-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    fn names(d: &Path) -> Vec<String> {
        let mut v: Vec<_> =
            std::fs::read_dir(d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }
    fn put(d: &Path) -> Result<Installed> {
        let files = [("dxgi.dll", vec![1]), ("renodx-x.addon64", vec![2]), ("ReShade.ini", vec![3])];
        write_files(d, &files, "renodx-x.addon64".into(), "6".into())
    }

    #[test]
    fn instala_e_remove_sem_residuos() {
        let d = temp("limpo");
        std::fs::write(d.join("jogo.exe"), "x").unwrap();
        let rec = put(&d).unwrap();
        assert!(has_renodx(&d));
        std::fs::write(d.join("ReShade.ini"), "alterado pelo ReShade").unwrap();
        std::fs::write(d.join("ReShade.log"), "log").unwrap();
        assert!(remove_files(&rec).is_empty());
        assert_eq!(names(&d), ["jogo.exe"]);
    }

    /// Baixa ReShade e RenoDX de verdade. Rode com `HDR_PILOT_DATA` apontando para uma pasta temporária:
    /// `cargo test -- --ignored`
    #[test]
    #[ignore = "usa a internet"]
    fn instalacao_real_em_jogo_falso() {
        assert!(std::env::var_os("HDR_PILOT_DATA").is_some(), "defina HDR_PILOT_DATA");
        let d = temp("real").join(r"End\Binaries\Win64");
        std::fs::create_dir_all(&d).unwrap();
        let exe = d.join("jogo.exe");
        std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        let s = crate::sources::Sources::load(false);
        assert!(s.warnings.is_empty(), "{:?}", s.warnings);
        assert!(s.mods.len() > 250 && s.reviews.len() > 80 && s.assets.len() > 200);
        let (entry, exact) = sources::lookup(&s.mods, "FINAL FANTASY VII REBIRTH").unwrap();
        assert!(exact && verified(entry.url64.as_ref().unwrap(), &s.assets).is_some());
        install(1, &exe, entry, &s.assets).unwrap();
        assert_eq!(names(&d), ["ReShade.ini", "dxgi.dll", "jogo.exe", "renodx-ff7rebirth.addon64"]);
        assert!(install(1, &exe, entry, &s.assets).is_err(), "não instala duas vezes");
        assert!(!update(1, &s.assets).unwrap(), "já está na versão atual");
        assert!(uninstall(1).unwrap().is_empty());
        assert_eq!(names(&d), ["jogo.exe"]);
    }

    #[test]
    fn nao_sobrescreve_outro_mod() {
        let d = temp("conflito");
        std::fs::write(d.join("dxgi.dll"), "de outro mod").unwrap();
        assert!(put(&d).is_err());
        assert_eq!(names(&d), ["dxgi.dll"]);
        assert_eq!(std::fs::read(d.join("dxgi.dll")).unwrap(), b"de outro mod");
    }

    #[test]
    fn mantem_arquivo_trocado_pelo_usuario() {
        let d = temp("trocado");
        let rec = put(&d).unwrap();
        std::fs::write(d.join("dxgi.dll"), "versao do usuario").unwrap();
        assert_eq!(remove_files(&rec), ["dxgi.dll"]);
        assert_eq!(names(&d), ["dxgi.dll"]);
    }

    #[test]
    fn acha_anti_cheat_em_subpasta() {
        let d = temp("ac");
        assert_eq!(anti_cheat(&d, None), None);
        std::fs::create_dir_all(d.join(r"Game\EasyAntiCheat")).unwrap();
        std::fs::write(d.join(r"Game\EasyAntiCheat\EasyAntiCheat_EOS_Setup.exe"), "").unwrap();
        assert_eq!(anti_cheat(&d, None), Some("Easy Anti-Cheat"));
    }

    #[test]
    fn ferramenta_renodx_nao_e_hdr() {
        let d = temp("ferramenta");
        std::fs::write(d.join("renodx-dlssfix.addon64"), "").unwrap();
        assert!(!has_renodx(&d));
    }

    #[test]
    fn nome_do_addon_nao_escapa_da_pasta() {
        assert_eq!(addon_file("https://github.com/x/renodx-a.addon64").as_deref(), Some("renodx-a.addon64"));
        assert_eq!(addon_file(r"https://github.com/x/renodx..\..\a.addon64"), None);
        assert_eq!(addon_file("https://github.com/x/virus.exe"), None);
    }

    #[test]
    fn hash_oficial_nao_vale_para_fork() {
        let a = Asset { url: "u".into(), sha256: "h".into() };
        let assets = std::collections::HashMap::from([("renodx-a.addon64".to_string(), a)]);
        assert!(verified("https://clshortfuse.github.io/renodx/renodx-a.addon64", &assets).is_some());
        assert!(verified("https://outro.github.io/renodx/renodx-a.addon64", &assets).is_none());
    }
}
