//! Fontes públicas: loja da Steam, HDR Gaming Database, wiki e releases do RenoDX.
//! Tudo fica em cache; sem internet vale a última cópia.
//!
//! A leitura da wiki e do banco de HDR segue a do RHI (GPL-3.0, RankFTW).

use crate::store;
use anyhow::{Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Duration;

const WIKI: &str = "https://raw.githubusercontent.com/wiki/clshortfuse/renodx/Mods.md";
const HDR_DB: &str = "https://raw.githubusercontent.com/KoKlusz/HDR-Gaming-Database/main/README.md";
const RELEASE: &str = "https://api.github.com/repos/clshortfuse/renodx/releases/tags/snapshot";
const HOUR: u64 = 3600;

#[derive(Clone, Debug, PartialEq)]
pub struct Mod {
    pub name: String,
    /// Marcado como funcional na wiki (e não "em progresso").
    pub working: bool,
    pub note: Option<String>,
    pub url64: Option<String>,
    pub url32: Option<String>,
    /// Página do Nexus, para mods que não baixamos.
    pub page: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Review {
    pub good: bool,
    pub url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Asset {
    pub url: String,
    pub sha256: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct StoreInfo {
    pub hdr: bool,
    pub online: bool,
    pub vac: bool,
}

#[derive(Default)]
pub struct Sources {
    pub mods: HashMap<String, Mod>,
    pub reviews: HashMap<String, Review>,
    pub assets: HashMap<String, Asset>,
    pub warnings: Vec<String>,
}

// ---------- nomes ----------

/// "FINAL FANTASY® VII: Rebirth" -> "finalfantasyviirebirth".
pub fn normalize(name: &str) -> String {
    name.replace("&amp;", "&")
        .replace("&#39;", "'")
        .replace('&', "and")
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Versão sem sufixo de edição. Só serve para sugerir, nunca para instalar sozinho.
fn loose(name: &str) -> String {
    static SUFFIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\s*(\([^)]*\)|[-:–]?\s*(game of the year|goty|definitive|complete|ultimate|deluxe|enhanced|director'?s cut|gold)( edition)?)\s*$").expect("regex")
    });
    normalize(&SUFFIX.replace(name, ""))
}

/// Procura pelo nome; o segundo valor diz se a correspondência foi exata.
pub fn lookup<'a, T>(map: &'a HashMap<String, T>, name: &str) -> Option<(&'a T, bool)> {
    map.get(&normalize(name)).map(|v| (v, true)).or_else(|| map.get(&loose(name)).map(|v| (v, false)))
}

// ---------- parsers ----------

/// Só aceitamos downloads do próprio GitHub.
fn trusted_host(url: &str) -> bool {
    let Some(host) = url.strip_prefix("https://").and_then(|r| r.split('/').next()) else { return false };
    host == "github.com" || host.ends_with(".github.io")
}

pub fn parse_wiki(md: &str) -> HashMap<String, Mod> {
    static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\]\((https://[^)\s]+)\)").expect("regex"));
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\[([^\]]+)\]\(").expect("regex"));
    static NOTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\]\(#\s*"([^"]+)"\)"#).expect("regex"));
    let mut out = HashMap::new();
    for line in md.lines() {
        // Daqui em diante são mods genéricos de engine e mods descontinuados.
        if line.starts_with("## Multi-Game Mods") {
            break;
        }
        let working = line.contains(":white_check_mark:");
        if !line.starts_with('|') || !(working || line.contains(":construction:")) {
            continue;
        }
        let cell = line[1..].split('|').next().unwrap_or("").trim();
        let name = NAME.captures(cell).map(|c| c[1].to_string()).unwrap_or_else(|| cell.to_string());
        if name.is_empty() {
            continue;
        }
        let links: Vec<&str> = LINK.captures_iter(line).map(|c| c.get(1).expect("grupo").as_str()).collect();
        let addon = |ext: &str| links.iter().find(|l| l.ends_with(ext) && trusted_host(l)).map(|l| l.to_string());
        let entry = Mod {
            working,
            note: NOTE.captures(line).map(|c| c[1].to_string()),
            url64: addon(".addon64"),
            url32: addon(".addon32"),
            page: links.iter().find(|l| l.contains("nexusmods.com")).map(|l| l.to_string()),
            name,
        };
        out.entry(normalize(&entry.name)).or_insert(entry);
    }
    out
}

pub fn parse_reviews(md: &str) -> HashMap<String, Review> {
    static ROW: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"<a href="(https://github\.com/KoKlusz/HDR-Gaming-Database/discussions/\d+)">([^<]+)</a></td><td[^>]*>([^<]*)</td>"#)
            .expect("regex")
    });
    ROW.captures_iter(md)
        .map(|c| (normalize(&c[2]), Review { good: c[3].contains('⭐'), url: c[1].to_string() }))
        .collect()
}

pub fn parse_release(json: &str) -> Result<HashMap<String, Asset>> {
    #[derive(Deserialize)]
    struct Release {
        assets: Vec<Raw>,
    }
    #[derive(Deserialize)]
    struct Raw {
        name: String,
        digest: Option<String>,
        browser_download_url: String,
    }
    let release: Release = serde_json::from_str(json).context("resposta inesperada do GitHub")?;
    Ok(release
        .assets
        .into_iter()
        .filter_map(|a| {
            let sha256 = a.digest?.strip_prefix("sha256:")?.to_lowercase();
            Some((a.name.to_lowercase(), Asset { url: a.browser_download_url, sha256 }))
        })
        .collect())
}

pub fn parse_store(json: &str, appid: u32) -> Option<StoreInfo> {
    // 1 multijogador, 8 VAC, 9 co-op, 20 MMO, 27 entre plataformas, 36 PvP online,
    // 38 co-op online, 49 PvP, 61 HDR
    let doc: serde_json::Value = serde_json::from_str(json).ok()?;
    let app = doc.get(appid.to_string())?;
    if !app.get("success")?.as_bool()? {
        return None;
    }
    let ids: Vec<u64> = app
        .get("data")?
        .get("categories")
        .and_then(|c| c.as_array())
        .map(|c| c.iter().filter_map(|i| i.get("id")?.as_u64()).collect())
        .unwrap_or_default();
    let any = |set: &[u64]| ids.iter().any(|i| set.contains(i));
    Some(StoreInfo { hdr: any(&[61]), online: any(&[1, 8, 9, 20, 27, 36, 38, 49]), vac: any(&[8]) })
}

// ---------- rede ----------

pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(120)))
        .timeout_connect(Some(Duration::from_secs(10)))
        .user_agent("hdr-pilot")
        .tls_config(
            // TLS e certificados do próprio Windows.
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into()
}

/// Texto do cache se for recente; senão baixa. Se a rede falhar, usa o cache antigo.
fn cached(file: &str, url: &str, max_age: u64) -> (Result<String>, Option<String>) {
    let path = store::data_dir().join("cache").join(file);
    let old = std::fs::read_to_string(&path).ok();
    let fresh = path
        .metadata()
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age.as_secs() < max_age);
    if let (true, Some(text)) = (fresh, &old) {
        return (Ok(text.clone()), None);
    }
    let fetched =
        agent().get(url).call().and_then(|mut r| r.body_mut().with_config().limit(32 * 1024 * 1024).read_to_string());
    match (fetched, old) {
        (Ok(text), _) => {
            let _ = store::write_atomic(&path, text.as_bytes());
            (Ok(text), None)
        }
        (Err(e), Some(text)) => (Ok(text), Some(format!("{file}: usando a cópia salva ({e})"))),
        (Err(e), None) => (Err(anyhow::anyhow!("{file}: {e}")), None),
    }
}

impl Sources {
    /// `force` ignora a validade do cache.
    pub fn load(force: bool) -> Self {
        let age = if force { 0 } else { 12 * HOUR };
        let mut s = Sources::default();
        let mut text = |file, url| {
            let (result, warning) = cached(file, url, age);
            s.warnings.extend(warning);
            result.map_err(|e| s.warnings.push(e.to_string())).unwrap_or_default()
        };
        let (wiki, reviews, release) =
            (text("renodx-wiki.md", WIKI), text("hdr-db.md", HDR_DB), text("renodx-release.json", RELEASE));
        s.mods = parse_wiki(&wiki);
        s.reviews = parse_reviews(&reviews);
        s.assets = parse_release(&release).unwrap_or_default();
        for (empty, what) in [
            (s.mods.is_empty(), "wiki do RenoDX"),
            (s.reviews.is_empty(), "HDR Gaming Database"),
            (s.assets.is_empty(), "release do RenoDX"),
        ] {
            if empty {
                s.warnings.push(format!("{what}: nenhum dado; o formato pode ter mudado"));
            }
        }
        s
    }
}

/// Dados da loja. `None` quando não foi possível saber, e aí nada é instalado sozinho.
pub fn store_info(appid: u32, force: bool) -> Option<StoreInfo> {
    let url = format!("https://store.steampowered.com/api/appdetails?appids={appid}&filters=categories");
    let (text, _) = cached(&format!("steam-{appid}.json"), &url, if force { 0 } else { 7 * 24 * HOUR });
    parse_store(&text.ok()?, appid)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIKI_SAMPLE: &str = r##"
| Name | Maintainer | Links | Status |
| :--- | :--- | :--- | :---: |
| FINAL FANTASY VII REBIRTH | Ritsu | [![Snapshot](https://img.shields.io/x?label=Snapshot)](https://clshortfuse.github.io/renodx/renodx-ff7rebirth.addon64) | :white_check_mark: |
| [Arknights: Endfield](https://github.com/clshortfuse/renodx/discussions/490) | Rat | [![Snapshot](https://img.shields.io/x)](https://evil.example/renodx-endfield.addon64) | :white_check_mark: |
| Alien: Isolation | Musa | [![Nexus](https://img.shields.io/x)](https://www.nexusmods.com/alienisolation/mods/78) | [:construction:](# "Veja a nota") |
## Multi-Game Mods
| Outro | x | [a](https://clshortfuse.github.io/renodx/renodx-outro.addon64) | :white_check_mark: |
"##;

    #[test]
    fn wiki() {
        let m = parse_wiki(WIKI_SAMPLE);
        assert_eq!(m.len(), 3);
        let ff = lookup(&m, "FINAL FANTASY® VII REBIRTH").unwrap();
        assert!(ff.1 && ff.0.working && ff.0.note.is_none());
        assert!(ff.0.url64.as_ref().unwrap().ends_with("renodx-ff7rebirth.addon64"));
        assert!(m["arknightsendfield"].url64.is_none(), "host fora do GitHub é recusado");
        let alien = &m["alienisolation"];
        assert!(!alien.working && alien.page.is_some());
        assert_eq!(alien.note.as_deref(), Some("Veja a nota"));
    }

    #[test]
    fn host_parecido_nao_passa() {
        assert!(trusted_host("https://a.github.io/x"));
        assert!(!trusted_host("https://github.com.evil.io/x"));
        assert!(!trusted_host("https://evilgithub.io/x"));
        assert!(!trusted_host("http://github.com/x"));
    }

    #[test]
    fn avaliacoes() {
        let row = |n: &str, s: &str| {
            format!(
                r#"<tr><td><a href="https://github.com/KoKlusz/HDR-Gaming-Database/discussions/1">{n}</a></td><td align="center">{s}</td></tr>"#
            )
        };
        let r = parse_reviews(&(row("Alan Wake 2", "⭐") + "\n" + &row("Elden Ring", "")));
        assert!(r["alanwake2"].good && !r["eldenring"].good);
    }

    #[test]
    fn edicao_e_aproximada_mas_sequencia_nao_casa() {
        let m = HashMap::from([(normalize("Control"), 1), (normalize("Hades"), 2)]);
        assert_eq!(lookup(&m, "Control Ultimate Edition"), Some((&1, false)));
        assert_eq!(lookup(&m, "Control"), Some((&1, true)));
        assert_eq!(lookup(&m, "Hades II"), None);
    }

    #[test]
    fn loja() {
        let j = r#"{"730":{"success":true,"data":{"categories":[{"id":1},{"id":8}]}}}"#;
        assert_eq!(parse_store(j, 730), Some(StoreInfo { hdr: false, online: true, vac: true }));
        assert_eq!(parse_store(r#"{"5":{"success":false}}"#, 5), None);
    }

    #[test]
    fn release_sem_hash_e_ignorado() {
        let j = r#"{"assets":[{"name":"A.addon64","digest":"sha256:AB","browser_download_url":"u"},{"name":"b","digest":null,"browser_download_url":"u"}]}"#;
        let a = parse_release(j).unwrap();
        assert_eq!(a.len(), 1);
        assert_eq!(a["a.addon64"].sha256, "ab");
    }
}
