//! Biblioteca local da Steam: jogos instalados, exe de cada um e jogo em execução.
//!
//! A leitura do `appinfo.vdf` foi portada de `SteamAppInfo` do Smart HDR Manager
//! (MIT, (c) 2026 VantaCode420).

use anyhow::{Context, Result, bail};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use winreg::RegKey;
use winreg::enums::*;

const STEAM_KEY: &str = r"Software\Valve\Steam";
const FULLY_INSTALLED: u32 = 4;
/// Somado ao estado enquanto o jogo está aberto.
const APP_RUNNING: u32 = 64;
/// Steamworks Common Redistributables: aparece como app, mas não é jogo.
const REDIST: u32 = 228980;

#[derive(Clone, Debug)]
pub struct Game {
    pub appid: u32,
    pub name: String,
    pub dir: PathBuf,
    /// Falso enquanto a Steam ainda baixa ou atualiza o jogo.
    pub ready: bool,
}

/// Chave de registro observada. A variável existe para os testes não tocarem na Steam real.
pub fn registry_path() -> String {
    std::env::var("HDR_PILOT_STEAM_KEY").unwrap_or_else(|_| STEAM_KEY.into())
}

pub fn root() -> Result<PathBuf> {
    let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey(registry_path()).context("Steam não encontrada")?;
    let path: String = key.get_value("SteamPath").context("Steam sem SteamPath no registro")?;
    Ok(PathBuf::from(path.replace('/', "\\")))
}

/// AppID do jogo aberto pela Steam, ou `None`.
pub fn running_app() -> Option<u32> {
    let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey(registry_path()).ok()?;
    key.get_value::<u32, _>("RunningAppID").ok().filter(|id| *id != 0)
}

/// Imagem horizontal do jogo que a Steam já guardou no disco.
pub fn cover(appid: u32) -> Option<PathBuf> {
    let base = root().ok()?.join(r"appcache\librarycache").join(appid.to_string());
    let mut dirs = vec![base.clone()];
    dirs.extend(std::fs::read_dir(base).ok()?.flatten().map(|e| e.path()).filter(|p| p.is_dir()));
    ["library_header.jpg", "header.jpg"].iter().find_map(|name| dirs.iter().map(|d| d.join(name)).find(|p| p.exists()))
}

// ---------- VDF em texto ----------

#[derive(Debug, Clone, PartialEq)]
pub enum Vdf {
    Text(String),
    Map(Vec<(String, Vdf)>),
}

impl Vdf {
    pub fn get(&self, key: &str) -> Option<&Vdf> {
        match self {
            Vdf::Map(items) => items.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v),
            Vdf::Text(_) => None,
        }
    }
    pub fn text(&self, key: &str) -> &str {
        match self.get(key) {
            Some(Vdf::Text(t)) => t,
            _ => "",
        }
    }
    fn children(&self) -> &[(String, Vdf)] {
        match self {
            Vdf::Map(items) => items,
            Vdf::Text(_) => &[],
        }
    }
}

pub fn parse_vdf(src: &str) -> Vdf {
    let mut stack: Vec<(String, Vec<(String, Vdf)>)> = vec![(String::new(), Vec::new())];
    let mut pending: Option<String> = None;
    let mut chars = src.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                let mut s = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => match chars.next() {
                            Some('n') => s.push('\n'),
                            Some('t') => s.push('\t'),
                            Some(other) => s.push(other),
                            None => break,
                        },
                        _ => s.push(c),
                    }
                }
                match pending.take() {
                    Some(key) => stack.last_mut().expect("raiz").1.push((key, Vdf::Text(s))),
                    None => pending = Some(s),
                }
            }
            '{' => stack.push((pending.take().unwrap_or_default(), Vec::new())),
            '}' if stack.len() > 1 => {
                let (key, items) = stack.pop().expect("nível aberto");
                stack.last_mut().expect("raiz").1.push((key, Vdf::Map(items)));
            }
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    while stack.len() > 1 {
        let (key, items) = stack.pop().expect("nível aberto");
        stack.last_mut().expect("raiz").1.push((key, Vdf::Map(items)));
    }
    Vdf::Map(stack.pop().expect("raiz").1)
}

pub fn parse_manifest(src: &str, steamapps: &Path) -> Option<Game> {
    let doc = parse_vdf(src);
    let state = doc.get("AppState")?;
    let appid = state.text("appid").parse().ok()?;
    let installdir = state.text("installdir");
    if appid == REDIST || installdir.is_empty() || installdir.contains("..") {
        return None;
    }
    Some(Game {
        appid,
        name: state.text("name").to_string(),
        dir: steamapps.join("common").join(installdir),
        ready: state.text("StateFlags").parse::<u32>().is_ok_and(|f| f & !APP_RUNNING == FULLY_INSTALLED),
    })
}

pub fn installed_games() -> Result<Vec<Game>> {
    let root = root()?;
    let index = std::fs::read_to_string(root.join(r"steamapps\libraryfolders.vdf"))
        .context("não consegui ler libraryfolders.vdf")?;
    let doc = parse_vdf(&index);
    let mut libs: Vec<PathBuf> = doc
        .get("libraryfolders")
        .map(|l| l.children().iter().map(|(_, v)| PathBuf::from(v.text("path"))).collect())
        .unwrap_or_default();
    libs.retain(|p| !p.as_os_str().is_empty());
    if libs.is_empty() {
        libs.push(root);
    }
    let (mut games, mut seen) = (Vec::new(), HashSet::new());
    for lib in libs {
        let apps = lib.join("steamapps");
        // Uma biblioteca em disco desconectado não impede ler as outras.
        let Ok(entries) = std::fs::read_dir(&apps) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if !name.starts_with("appmanifest_") || !name.ends_with(".acf") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(entry.path()) else { continue };
            if let Some(game) = parse_manifest(&text, &apps)
                && seen.insert(game.appid)
            {
                games.push(game);
            }
        }
    }
    games.sort_by_key(|g| g.name.to_lowercase());
    Ok(games)
}

// ---------- appinfo.vdf (binário) ----------

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).context("tamanho inválido")?;
        let out = self.data.get(self.pos..end).context("appinfo.vdf terminou antes do esperado")?;
        self.pos = end;
        Ok(out)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into()?))
    }
    fn cstr(&mut self) -> Result<String> {
        let rest = self.data.get(self.pos..).context("posição inválida")?;
        let len = rest.iter().position(|b| *b == 0).context("texto sem fim")?;
        let s = String::from_utf8_lossy(&rest[..len]).into_owned();
        self.pos += len + 1;
        Ok(s)
    }
}

fn read_map(r: &mut Reader, strings: Option<&[String]>, depth: u32) -> Result<Vdf> {
    if depth > 32 {
        bail!("appinfo.vdf aninhado demais");
    }
    let mut items = Vec::new();
    loop {
        let kind = r.u8()?;
        if kind == 8 || kind == 11 {
            return Ok(Vdf::Map(items));
        }
        let key = match strings {
            Some(table) => table.get(r.u32()? as usize).context("índice de texto inválido")?.clone(),
            None => r.cstr()?,
        };
        let value = match kind {
            0 => read_map(r, strings, depth + 1)?,
            1 => Vdf::Text(r.cstr()?),
            2 | 4 | 6 => Vdf::Text((r.u32()? as i32).to_string()),
            3 => Vdf::Text(f32::from_bits(r.u32()?).to_string()),
            5 => {
                let n = r.u32()? as usize;
                r.take(n.checked_mul(2).context("texto grande demais")?)?;
                Vdf::Text(String::new())
            }
            7 | 10 => Vdf::Text(r.u64()?.to_string()),
            9 => {
                let n = r.u32()? as usize;
                r.take(n)?;
                Vdf::Text(String::new())
            }
            other => bail!("appinfo.vdf: tipo {other} desconhecido"),
        };
        items.push((key, value));
    }
}

/// Exes que a Steam abre em cada jogo, relativos à pasta dele, o padrão primeiro.
pub fn launch_exes(data: &[u8], wanted: &HashSet<u32>) -> Result<HashMap<u32, Vec<String>>> {
    let mut r = Reader { data, pos: 0 };
    let magic = r.u32()?;
    let version = magic & 0xFF;
    if magic >> 8 != 0x07_56_44 || !(39..=41).contains(&version) {
        bail!("formato de appinfo.vdf desconhecido (0x{magic:08X})");
    }
    r.u32()?;
    let mut strings = None;
    if version >= 41 {
        let offset = r.u64()? as usize;
        let mut t = Reader { data, pos: offset };
        let count = t.u32()?;
        if count > 1_000_000 {
            bail!("tabela de textos grande demais");
        }
        strings = Some((0..count).map(|_| t.cstr()).collect::<Result<Vec<_>>>()?);
    }
    let mut out = HashMap::new();
    while out.len() < wanted.len() {
        let appid = r.u32()?;
        if appid == 0 {
            break;
        }
        let size = r.u32()? as usize;
        let end = r.pos.checked_add(size).context("registro inválido")?;
        if wanted.contains(&appid) {
            r.take(4 + 4 + 8 + 20 + 4 + if version >= 40 { 20 } else { 0 })?;
            let doc = read_map(&mut r, strings.as_deref(), 0)?;
            out.insert(appid, windows_exes(&doc));
        }
        r.pos = end;
    }
    Ok(out)
}

fn windows_exes(doc: &Vdf) -> Vec<String> {
    const SKIP: [&str; 6] = ["server", "editor", "manual", "config", "benchmark", "openvroverlay"];
    let Some(launch) = doc.get("appinfo").and_then(|a| a.get("config")).and_then(|c| c.get("launch")) else {
        return Vec::new();
    };
    let mut options: Vec<(bool, u32, String)> = Vec::new();
    for (index, opt) in launch.children() {
        let exe = opt.text("executable").trim().replace('/', "\\").trim_start_matches('\\').to_string();
        if !exe.to_lowercase().ends_with(".exe") || exe.contains("..") || exe.contains(':') {
            continue;
        }
        let kind = opt.text("type").to_lowercase();
        let (os, beta) = opt.get("config").map(|c| (c.text("oslist"), c.text("betakey"))).unwrap_or(("", ""));
        if SKIP.contains(&kind.as_str()) || (!os.is_empty() && !os.contains("windows")) {
            continue;
        }
        if !beta.is_empty() && !beta.split([' ', ',', ';']).any(|b| b == "public" || b == "default") {
            continue;
        }
        let secondary = !(kind.is_empty() || kind == "default");
        options.push((secondary, index.parse().unwrap_or(u32::MAX), exe));
    }
    options.sort();
    let mut seen = HashSet::new();
    options.into_iter().map(|o| o.2).filter(|e| seen.insert(e.to_lowercase())).collect()
}

/// Exe que realmente desenha o jogo. Na Unreal, a Steam abre um iniciador na raiz e o
/// jogo fica em `<Projeto>\Binaries\Win64`, que é onde o ReShade precisa estar.
pub fn game_exe(game: &Game, launch: &[String]) -> Option<PathBuf> {
    let direct = launch.iter().map(|e| game.dir.join(e)).find(|p| p.is_file());
    if let Some(p) = &direct
        && p.to_string_lossy().to_lowercase().contains(r"\binaries\win64\")
    {
        return direct;
    }
    unreal_exe(&game.dir).or(direct).or_else(|| only_exe(&game.dir))
}

/// Sem os dados da Steam, só arrisca quando há um único candidato na raiz.
fn only_exe(dir: &Path) -> Option<PathBuf> {
    const HELPERS: [&str; 8] = ["crash", "unins", "setup", "redist", "launcher", "report", "config", "server"];
    let mut found = std::fs::read_dir(dir).ok()?.flatten().map(|f| f.path()).filter(|p| {
        let name = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        name.ends_with(".exe") && !HELPERS.iter().any(|h| name.contains(h))
    });
    let first = found.next();
    if found.next().is_some() { None } else { first }
}

fn unreal_exe(dir: &Path) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        if entry.file_name().eq_ignore_ascii_case("Engine") {
            continue;
        }
        let Ok(files) = std::fs::read_dir(entry.path().join(r"Binaries\Win64")) else { continue };
        let largest = files
            .flatten()
            .map(|f| f.path())
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")))
            .max_by_key(|p| p.metadata().map(|m| m.len()).unwrap_or(0));
        if largest.is_some() {
            return largest;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn le_manifesto_e_estado() {
        let text = "\"AppState\"\n{\n\t\"appid\"\t\"2909400\"\n\t\"name\"\t\"FINAL FANTASY VII REBIRTH\"\n\t\"StateFlags\"\t\"1026\"\n\t\"installdir\"\t\"FF7R\"\n}";
        let g = parse_manifest(text, Path::new(r"D:\Steam\steamapps")).unwrap();
        assert_eq!((g.appid, g.ready), (2909400, false));
        assert_eq!(g.dir, Path::new(r"D:\Steam\steamapps\common\FF7R"));
        let ready = |flags| parse_manifest(&text.replace("1026", flags), Path::new("x")).unwrap().ready;
        assert!(ready("4") && ready("68"), "instalado, parado ou em execução");
        assert!(!ready("6"), "atualização pendente");
    }

    #[test]
    fn ignora_redistribuiveis_e_caminho_malicioso() {
        let t = |id: &str, dir: &str| format!("\"AppState\" {{ \"appid\" \"{id}\" \"installdir\" \"{dir}\" }}");
        assert!(parse_manifest(&t("228980", "Shared"), Path::new("x")).is_none());
        assert!(parse_manifest(&t("10", r"..\\..\\Windows"), Path::new("x")).is_none());
    }

    #[test]
    fn exe_sem_dados_da_steam() {
        let dir = std::env::temp_dir().join(format!("hdr-pilot-exe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let game = Game { appid: 1, name: "x".into(), dir: dir.clone(), ready: true };
        std::fs::write(dir.join("jogo.exe"), "").unwrap();
        std::fs::write(dir.join("UnityCrashHandler64.exe"), "").unwrap();
        assert_eq!(game_exe(&game, &[]), Some(dir.join("jogo.exe")));
        std::fs::write(dir.join("outro.exe"), "").unwrap();
        assert_eq!(game_exe(&game, &[]), None, "ambíguo: melhor não adivinhar");
        std::fs::create_dir_all(dir.join(r"End\Binaries\Win64")).unwrap();
        std::fs::write(dir.join(r"End\Binaries\Win64\real.exe"), "").unwrap();
        let unreal = game_exe(&game, &["jogo.exe".into()]);
        assert_eq!(unreal, Some(dir.join(r"End\Binaries\Win64\real.exe")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn vdf_desfaz_barras() {
        let d = parse_vdf(r#""a" { "path" "D:\\Jogos" }"#);
        assert_eq!(d.get("a").unwrap().text("path"), r"D:\Jogos");
    }

    #[test]
    fn appinfo_escolhe_opcao_padrao_do_windows() {
        fn text(b: &mut Vec<u8>, k: &str, v: &str) {
            b.push(1);
            b.extend(k.bytes().chain([0]).chain(v.bytes()).chain([0]));
        }
        fn open(b: &mut Vec<u8>, k: &str) {
            b.push(0);
            b.extend(k.bytes().chain([0]));
        }
        let mut doc = Vec::new();
        for k in ["appinfo", "config", "launch"] {
            open(&mut doc, k);
        }
        for (i, exe, kind) in
            [("0", "srv.exe", "server"), ("1", "cfg.exe", "option1"), ("2", "bin/jogo.exe", "default")]
        {
            open(&mut doc, i);
            text(&mut doc, "executable", exe);
            text(&mut doc, "type", kind);
            doc.push(8);
        }
        doc.extend([8, 8, 8, 8]);
        let mut file = Vec::new();
        file.extend(0x07_56_44_28u32.to_le_bytes());
        file.extend(1u32.to_le_bytes());
        file.extend(77u32.to_le_bytes());
        file.extend((60 + doc.len() as u32).to_le_bytes());
        file.extend([0u8; 60]);
        file.extend(doc);
        file.extend(0u32.to_le_bytes());
        let got = launch_exes(&file, &HashSet::from([77])).unwrap();
        assert_eq!(got[&77], [r"bin\jogo.exe", "cfg.exe"]);
    }
}
