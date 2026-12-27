//! Decide como cada jogo deve rodar.

use crate::mods;
use crate::sources::{self, Mod, Sources, StoreInfo};
use crate::steam::{self, Game};
use crate::store::{Choice, Config};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Escolha fixada pelo usuário.
    Chosen(Choice),
    /// HDR nativo marcado como bom no HDR Gaming Database.
    GoodNative,
    /// RenoDX já está na pasta do jogo.
    RenoDx,
    /// Tem HDR nativo, mas sem avaliação positiva.
    UnratedNative,
    Sdr,
}

impl Plan {
    pub fn hdr(self) -> bool {
        !matches!(self, Plan::Sdr | Plan::Chosen(Choice::Sdr))
    }
    pub fn label(self) -> &'static str {
        match self {
            Plan::Chosen(Choice::Hdr) => "HDR (sua escolha)",
            Plan::Chosen(Choice::Sdr) => "SDR (sua escolha)",
            Plan::GoodNative => "HDR nativo, bem avaliado",
            Plan::RenoDx => "RenoDX + HDR",
            Plan::UnratedNative => "HDR nativo, avaliar",
            Plan::Sdr => "SDR",
        }
    }
}

/// Situação do RenoDX para o jogo.
#[derive(Clone, Debug, PartialEq)]
pub enum ModState {
    None,
    Installed,
    /// Passa em todas as travas: pode ser instalado sem perguntar.
    Auto,
    /// Dá para instalar, mas o usuário precisa clicar. O texto diz por quê.
    Manual(String),
    /// Não instalamos. O texto diz por quê.
    Blocked(String),
}

pub fn plan(choice: Option<Choice>, good_review: bool, renodx: bool, native: bool) -> Plan {
    if let Some(c) = choice {
        Plan::Chosen(c)
    } else if good_review {
        Plan::GoodNative
    } else if renodx {
        Plan::RenoDx
    } else if native {
        Plan::UnratedNative
    } else {
        Plan::Sdr
    }
}

pub struct ModFacts<'a> {
    pub entry: Option<(&'a Mod, bool)>,
    pub installed: bool,
    pub verified: bool,
    pub anti_cheat: Option<&'a str>,
    pub store: Option<&'a StoreInfo>,
    pub exe_found: bool,
    pub ready: bool,
    pub removed_by_user: bool,
}

pub fn mod_state(f: &ModFacts) -> ModState {
    if f.installed {
        return ModState::Installed;
    }
    let Some((entry, exact)) = f.entry else { return ModState::None };
    if let Some(ac) = f.anti_cheat {
        return ModState::Blocked(format!("o jogo usa {ac}"));
    }
    if f.store.is_some_and(|s| s.vac) {
        return ModState::Blocked("o jogo usa VAC".into());
    }
    if entry.url64.is_none() && entry.url32.is_none() {
        return ModState::Blocked("só disponível para download manual".into());
    }
    if !f.ready {
        return ModState::Blocked("a Steam ainda está baixando ou atualizando o jogo".into());
    }
    if !f.exe_found {
        return ModState::Blocked("não encontrei o executável do jogo".into());
    }
    let why = if f.removed_by_user {
        "você removeu este mod antes"
    } else if f.store.is_none() {
        "não consegui confirmar se o jogo é online"
    } else if f.store.is_some_and(|s| s.online) {
        "o jogo tem modo online; mods podem causar banimento"
    } else if !exact {
        "o nome do mod é parecido, mas não idêntico"
    } else if !entry.working {
        "o mod ainda está em desenvolvimento"
    } else if entry.note.is_some() {
        "o mod tem instruções próprias"
    } else if !f.verified {
        "o arquivo é de um repositório sem verificação por hash"
    } else {
        return ModState::Auto;
    };
    ModState::Manual(why.into())
}

pub struct Verdict {
    pub game: Game,
    pub plan: Plan,
    pub mod_state: ModState,
    pub entry: Option<Mod>,
    pub exe: Option<PathBuf>,
    /// Análise no HDR Gaming Database.
    pub review: Option<String>,
    /// Instalado por nós, então dá para remover.
    pub ours: bool,
}

/// Avalia toda a biblioteca. Devolve também avisos para mostrar ao usuário.
pub fn evaluate(config: &Config, sources: &Sources, force: bool) -> anyhow::Result<(Vec<Verdict>, Vec<String>)> {
    let mut warnings = Vec::new();
    let games = steam::installed_games()?;
    let wanted = games.iter().map(|g| g.appid).collect();
    let exes = std::fs::read(steam::root()?.join(r"appcache\appinfo.vdf"))
        .map_err(anyhow::Error::from)
        .and_then(|d| steam::launch_exes(&d, &wanted))
        .unwrap_or_else(|e| {
            // A Steam só grava este arquivo ao fechar; numa instalação nova ele ainda não existe.
            let missing = e.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound);
            if !missing {
                warnings.push(format!("appinfo.vdf: {e}"));
            }
            HashMap::new()
        });
    let registry = mods::registry()?;
    let verdicts = games
        .into_iter()
        .map(|game| {
            let store = sources::store_info(game.appid, force);
            let exe = steam::game_exe(&game, exes.get(&game.appid).map(Vec::as_slice).unwrap_or(&[]));
            let entry = sources::lookup(&sources.mods, &game.name);
            let review = sources::lookup(&sources.reviews, &game.name);
            let installed = exe.as_deref().and_then(|e| e.parent()).is_some_and(mods::has_renodx);
            let anti_cheat = mods::anti_cheat(&game.dir, exe.as_deref());
            let mod_state = mod_state(&ModFacts {
                entry,
                installed,
                verified: entry.is_some_and(|(m, _)| {
                    [&m.url64, &m.url32]
                        .iter()
                        .filter_map(|u| u.as_deref())
                        .all(|u| mods::verified(u, &sources.assets).is_some())
                }),
                anti_cheat,
                store: store.as_ref(),
                exe_found: exe.is_some(),
                ready: game.ready,
                removed_by_user: config.no_mod.contains(&game.appid),
            });
            // Uma avaliação só vale como "boa" quando o nome bate exatamente.
            let good = review.is_some_and(|(r, exact)| r.good && exact);
            Verdict {
                plan: plan(
                    config.choices.get(&game.appid).copied(),
                    good,
                    installed,
                    store.as_ref().is_some_and(|s| s.hdr) || review.is_some_and(|(_, exact)| exact),
                ),
                mod_state,
                entry: entry.map(|(m, _)| m.clone()),
                review: review.map(|(r, _)| r.url.clone()),
                ours: registry.contains_key(&game.appid),
                exe,
                game,
            }
        })
        .collect();
    Ok((verdicts, warnings))
}

/// Instala sozinho apenas quando o RenoDX é mesmo o melhor caminho.
pub fn should_auto_install(v: &Verdict, config: &Config) -> bool {
    config.auto_install && v.mod_state == ModState::Auto && matches!(v.plan, Plan::UnratedNative | Plan::Sdr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordem_das_regras() {
        assert_eq!(plan(Some(Choice::Sdr), true, true, true), Plan::Chosen(Choice::Sdr));
        assert_eq!(plan(None, true, true, true), Plan::GoodNative);
        assert_eq!(plan(None, false, true, true), Plan::RenoDx);
        assert_eq!(plan(None, false, false, true), Plan::UnratedNative);
        assert_eq!(plan(None, false, false, false), Plan::Sdr);
        assert!(!Plan::Chosen(Choice::Sdr).hdr() && Plan::RenoDx.hdr() && !Plan::Sdr.hdr());
    }

    #[test]
    fn travas_do_mod() {
        let m = Mod { name: "X".into(), working: true, note: None, url64: Some("u".into()), url32: None, page: None };
        let solo = StoreInfo { hdr: true, online: false, vac: false };
        let base = || ModFacts {
            entry: Some((&m, true)),
            installed: false,
            verified: true,
            anti_cheat: None,
            store: Some(&solo),
            exe_found: true,
            ready: true,
            removed_by_user: false,
        };
        assert_eq!(mod_state(&base()), ModState::Auto);

        let blocked = |f: ModFacts| assert!(matches!(mod_state(&f), ModState::Blocked(_)));
        let manual = |f: ModFacts| assert!(matches!(mod_state(&f), ModState::Manual(_)));
        let vac = StoreInfo { hdr: false, online: true, vac: true };
        let online = StoreInfo { hdr: false, online: true, vac: false };
        blocked(ModFacts { store: Some(&vac), ..base() });
        blocked(ModFacts { anti_cheat: Some("BattlEye"), ..base() });
        blocked(ModFacts { ready: false, ..base() });
        blocked(ModFacts { exe_found: false, ..base() });
        manual(ModFacts { store: Some(&online), ..base() });
        manual(ModFacts { store: None, ..base() });
        manual(ModFacts { entry: Some((&m, false)), ..base() });
        manual(ModFacts { verified: false, ..base() });
        manual(ModFacts { removed_by_user: true, ..base() });

        let wip = Mod { working: false, ..m.clone() };
        let noted = Mod { note: Some("leia".into()), ..m.clone() };
        manual(ModFacts { entry: Some((&wip, true)), ..base() });
        manual(ModFacts { entry: Some((&noted, true)), ..base() });
    }
}
