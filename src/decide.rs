//! Decide como cada jogo deve rodar.

use crate::mods::{self, Installed};
use crate::sources::{self, Mod, Review, Sources, StoreInfo};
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
    /// Passa em todas as travas.
    Available,
    /// Dá para instalar, mas pede confirmação. O texto diz por quê.
    Risky(String),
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
    let why = if f.store.is_none() {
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
        return ModState::Available;
    };
    ModState::Risky(why.into())
}

/// O que o botão único da tela do jogo faz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setup {
    Install,
    Update,
}

/// Só sugere o RenoDX quando ele melhora o que o jogo já tem.
pub fn setup(plan: Plan, state: &ModState, declined: bool, update: bool) -> Option<Setup> {
    let available = matches!(state, ModState::Available | ModState::Risky(_));
    if update && *state == ModState::Installed {
        Some(Setup::Update)
    } else if available && !declined && matches!(plan, Plan::UnratedNative | Plan::Sdr) {
        Some(Setup::Install)
    } else {
        None
    }
}

pub struct Verdict {
    pub game: Game,
    pub plan: Plan,
    pub mod_state: ModState,
    pub entry: Option<Mod>,
    pub exe: Option<PathBuf>,
    /// Análise no HDR Gaming Database e se o nome bate exatamente.
    pub review: Option<(Review, bool)>,
    /// `None` quando a loja não respondeu.
    pub store: Option<StoreInfo>,
    pub anti_cheat: Option<&'static str>,
    /// Instalado por nós, então dá para remover.
    pub record: Option<Installed>,
    pub setup: Option<Setup>,
}

impl Verdict {
    /// Situação do jogo em uma frase.
    pub fn summary(&self) -> &'static str {
        if !self.game.ready {
            return "A Steam ainda está baixando ou atualizando este jogo.";
        }
        match (self.plan, self.setup) {
            (_, Some(Setup::Update)) => "O RenoDX está instalado e tem uma versão nova.",
            (Plan::Sdr, Some(Setup::Install)) => "Não tem HDR nativo, mas dá para adicionar com o RenoDX.",
            (_, Some(Setup::Install)) => "Tem HDR nativo sem boa avaliação. O RenoDX pode melhorar.",
            (Plan::Chosen(Choice::Hdr), _) => "O HDR liga sempre, por escolha sua.",
            (Plan::Chosen(Choice::Sdr), _) => "Fica em SDR, por escolha sua.",
            (Plan::GoodNative, _) => "O HDR nativo é bem avaliado. Não precisa instalar nada.",
            (Plan::RenoDx, _) => "O RenoDX está instalado. O HDR liga quando você abrir o jogo.",
            (Plan::UnratedNative, _) => "Tem HDR nativo, mas ainda sem boa avaliação.",
            (Plan::Sdr, _) => "Não achei HDR para este jogo. Ele fica em SDR.",
        }
    }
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
            let verified = entry.is_some_and(|(m, _)| {
                [&m.url64, &m.url32]
                    .iter()
                    .filter_map(|u| u.as_deref())
                    .all(|u| mods::verified(u, &sources.assets).is_some())
            });
            let mod_state = mod_state(&ModFacts {
                entry,
                installed,
                verified,
                anti_cheat,
                store: store.as_ref(),
                exe_found: exe.is_some(),
                ready: game.ready,
            });
            let record = registry.get(&game.appid).cloned();
            // Uma avaliação só vale como "boa" quando o nome bate exatamente.
            let good = review.is_some_and(|(r, exact)| r.good && exact);
            let plan = plan(
                config.choices.get(&game.appid).copied(),
                good,
                installed,
                store.as_ref().is_some_and(|s| s.hdr) || review.is_some_and(|(_, exact)| exact),
            );
            // Um fork pode usar o mesmo nome de arquivo: só o oficial tem atualização conhecida.
            let update = verified && record.as_ref().is_some_and(|r| mods::outdated(r, &sources.assets));
            Verdict {
                setup: setup(plan, &mod_state, config.no_mod.contains(&game.appid), update),
                plan,
                mod_state,
                entry: entry.map(|(m, _)| m.clone()),
                review: review.map(|(r, exact)| (r.clone(), exact)),
                store,
                anti_cheat,
                record,
                exe,
                game,
            }
        })
        .collect();
    Ok((verdicts, warnings))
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
    fn botao_so_aparece_quando_ajuda() {
        let ok = ModState::Available;
        let risky = ModState::Risky("online".into());
        assert_eq!(setup(Plan::Sdr, &ok, false, false), Some(Setup::Install));
        assert_eq!(setup(Plan::UnratedNative, &risky, false, false), Some(Setup::Install));
        assert_eq!(setup(Plan::GoodNative, &ok, false, false), None, "o nativo já é bom");
        assert_eq!(setup(Plan::Chosen(Choice::Sdr), &ok, false, false), None, "respeita a escolha");
        assert_eq!(setup(Plan::Sdr, &ok, true, false), None, "o usuário removeu o mod");
        assert_eq!(setup(Plan::Sdr, &ModState::Blocked("VAC".into()), false, false), None);
        assert_eq!(setup(Plan::RenoDx, &ModState::Installed, false, true), Some(Setup::Update));
        assert_eq!(setup(Plan::RenoDx, &ModState::Installed, false, false), None);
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
        };
        assert_eq!(mod_state(&base()), ModState::Available);

        let blocked = |f: ModFacts| assert!(matches!(mod_state(&f), ModState::Blocked(_)));
        let manual = |f: ModFacts| assert!(matches!(mod_state(&f), ModState::Risky(_)));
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

        let wip = Mod { working: false, ..m.clone() };
        let noted = Mod { note: Some("leia".into()), ..m.clone() };
        manual(ModFacts { entry: Some((&wip, true)), ..base() });
        manual(ModFacts { entry: Some((&noted, true)), ..base() });
    }
}
