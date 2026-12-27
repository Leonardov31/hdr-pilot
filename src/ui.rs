//! Janela em WinUI 3, no desenho das Configurações do Windows 11.

use crate::decide::{self, ModState, Setup, Verdict};
use crate::sources::Sources;
use crate::store::{self, Choice, Config};
use crate::watch::{self, Snapshot};
use crate::{hdr, mods, steam, sys, tray};
use anyhow::{Context as _, Result, bail};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use windows_reactor::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const TITLE: &str = "HDR Pilot";
const REPOSITORY: &str = "https://github.com/Leonardov31/hdr-pilot";
/// Pedido de uma segunda execução para a janela que já está aberta.
const REQUEST: &str = "open.json";

pub fn run(appid: Option<u32>) -> Result<()> {
    let Some(_single) = sys::Lock::try_acquire("window") else {
        store::save(REQUEST, &appid)?;
        focus_existing();
        return Ok(());
    };
    let _ = std::fs::remove_file(store::data_dir().join(REQUEST));
    App::run_component::<Ui>(appid).map_err(|e| anyhow::anyhow!("não consegui abrir a janela: {e}"))
}

fn focus_existing() {
    let (class, title) = (sys::wide("WinUIDesktopWin32WindowClass"), sys::wide(TITLE));
    // SAFETY: textos terminados em zero, vivos durante a chamada.
    unsafe {
        let window = FindWindowW(class.as_ptr(), title.as_ptr());
        if !window.is_null() {
            if IsIconic(window) != 0 {
                ShowWindow(window, SW_RESTORE);
            }
            SetForegroundWindow(window);
        }
    }
}

// ---------- dados ----------

struct Item {
    v: Verdict,
    cover: Option<PathBuf>,
}

struct Library {
    items: Vec<Item>,
    sources: Sources,
    warnings: Vec<String>,
    config: Config,
    snapshot: Snapshot,
}

fn load(force: bool) -> Result<Library> {
    let snapshot = watch::snapshot();
    let config: Config = store::load("config.json")?;
    let sources = Sources::load(force);
    let (verdicts, mut warnings) = decide::evaluate(&config, &sources, force)?;
    warnings.extend(sources.warnings.iter().cloned());
    let items = verdicts.into_iter().map(|v| Item { cover: steam::cover(v.game.appid), v }).collect();
    Ok(Library { items, sources, warnings, config, snapshot })
}

/// O que muda enquanto a janela está aberta.
#[derive(Clone, Default, PartialEq)]
struct Live {
    tray: bool,
    monitors: Vec<(String, bool, bool)>,
    playing: Option<u32>,
    snapshot: Snapshot,
    log: Vec<(String, String)>,
    request: Option<Option<u32>>,
}

impl Live {
    fn read() -> Self {
        let monitors = hdr::monitors().unwrap_or_default();
        Live {
            tray: tray::active(),
            monitors: monitors.into_iter().map(|m| (m.name, m.supported, m.enabled)).collect(),
            playing: steam::running_app(),
            snapshot: watch::snapshot(),
            log: store::recent_log(60),
            request: None,
        }
    }

    /// Espera algo mudar. Volta de tempos em tempos mesmo sem mudança.
    fn wait(last: Live, token: CancellationToken) -> Self {
        for _ in 0..4 {
            std::thread::sleep(Duration::from_millis(700));
            let path = store::data_dir().join(REQUEST);
            if token.is_cancelled() {
                return last;
            }
            if path.exists() {
                let request = store::load(REQUEST).unwrap_or_default();
                let _ = std::fs::remove_file(path);
                return Live { request: Some(request), ..last };
            }
            if steam::running_app() != last.playing || tray::active() != last.tray {
                break;
            }
        }
        Live::read()
    }
}

// ---------- estado ----------

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Games,
    Game(u32),
    Activity,
    Settings,
}

#[derive(Clone)]
enum Message {
    Loaded(Arc<Result<Library>>),
    Live(Live),
    Scheme(ColorScheme),
    Navigate(Option<String>),
    Open(u32),
    Back,
    /// Botão principal ou "Instalar" da linha do RenoDX.
    Setup(u32),
    Confirmed(ContentDialogResult),
    Remove(u32),
    Done(std::result::Result<String, String>),
    Dismiss,
    Choice(u32, Option<usize>),
    StartTray,
    Startup(bool),
    NotifyNew(bool),
    Refresh,
}

struct Ui {
    page: Page,
    library: Option<Arc<Result<Library>>>,
    loading: bool,
    live: Live,
    startup: bool,
    dark: bool,
    /// Tarefa em andamento, com o texto mostrado ao usuário.
    busy: Option<&'static str>,
    /// Instalação esperando confirmação: jogo e motivo.
    confirm: Option<(u32, String)>,
    notice: Option<std::result::Result<String, String>>,
}

impl Component for Ui {
    type Input = Option<u32>;
    type Message = Message;

    fn create(appid: &Option<u32>, context: &ComponentContext<Self>) -> Self {
        let live = Live::read();
        let mut ui = Ui {
            page: appid.map_or(Page::Games, Page::Game),
            library: None,
            loading: false,
            live,
            startup: sys::starts_with_windows(),
            dark: false,
            busy: None,
            confirm: None,
            notice: None,
        };
        ui.reload(context, false);
        ui.follow(context);
        ui
    }

    fn update(&mut self, message: Message, context: &ComponentContext<Self>) {
        match message {
            Message::Loaded(library) => {
                self.library = Some(library);
                self.loading = false;
            }
            Message::Live(mut live) => {
                if let Some(appid) = live.request.take() {
                    self.page = appid.map_or(Page::Games, Page::Game);
                }
                self.live = live;
                let changed = self.data().is_some_and(|l| l.snapshot != self.live.snapshot);
                if changed && !self.loading && self.busy.is_none() {
                    self.reload(context, false);
                }
                self.follow(context);
            }
            Message::Scheme(scheme) => self.dark = scheme == ColorScheme::Dark,
            Message::Navigate(tag) => match tag.as_deref() {
                // A lista e o jogo dividem o mesmo item do menu.
                Some("games") if !matches!(self.page, Page::Game(_)) => self.page = Page::Games,
                Some("activity") => self.page = Page::Activity,
                Some("settings") => self.page = Page::Settings,
                _ => {}
            },
            Message::Open(appid) => {
                self.page = Page::Game(appid);
                self.notice = None;
            }
            Message::Back => self.page = Page::Games,
            Message::Setup(appid) => {
                let risk = self.item(appid).and_then(|i| match (&i.v.mod_state, i.v.setup) {
                    (ModState::Risky(why), _) => Some(why.clone()),
                    _ => None,
                });
                match risk {
                    Some(why) => self.confirm = Some((appid, why)),
                    None => self.set_up(context, appid),
                }
            }
            Message::Confirmed(result) => {
                if let Some((appid, _)) = self.confirm.take()
                    && result == ContentDialogResult::Primary
                {
                    self.set_up(context, appid);
                }
            }
            Message::Remove(appid) => self.work(context, appid, "Removendo o RenoDX", |item, _| {
                let kept = crate::uninstall(item.v.game.appid)?;
                store::log(&format!("{}: RenoDX removido", item.v.game.name));
                Ok(match kept.is_empty() {
                    true => "RenoDX removido.".into(),
                    false => format!("RenoDX removido. Mantive o que foi alterado: {}.", kept.join(", ")),
                })
            }),
            Message::Done(result) => {
                self.busy = None;
                self.notice = Some(result);
                self.live.tray = tray::active();
                self.reload(context, false);
            }
            Message::Dismiss => self.notice = None,
            Message::Choice(appid, index) => {
                let choice = match index {
                    Some(1) => Some(Choice::Hdr),
                    Some(2) => Some(Choice::Sdr),
                    _ => None,
                };
                let current = self.data().and_then(|l| l.config.choices.get(&appid).copied());
                if index.is_some() && self.data().is_some() && choice != current {
                    self.save(context, |c| {
                        match choice {
                            Some(choice) => c.choices.insert(appid, choice),
                            None => c.choices.remove(&appid),
                        };
                    });
                }
            }
            Message::StartTray => {
                self.busy = Some("Ativando");
                _ = context.spawn_background(|_| {
                    Message::Done(
                        tray::start()
                            .map(|_| "O HDR vai ligar quando você abrir um jogo que use HDR.".into())
                            .map_err(|e| format!("{e:#}")),
                    )
                });
            }
            Message::Startup(on) => {
                if on != self.startup {
                    if let Err(e) = sys::set_start_with_windows(on) {
                        self.notice = Some(Err(format!("{e:#}")));
                    }
                    self.startup = sys::starts_with_windows();
                }
            }
            Message::NotifyNew(on) => {
                if self.data().is_some_and(|l| l.config.notify_new != on) {
                    self.save(context, |c| c.notify_new = on);
                }
            }
            Message::Refresh => self.reload(context, true),
        }
    }

    fn view(&self, _: &Option<u32>, context: &mut ViewContext<Self>) -> View {
        let icon = watch::icon_file();
        let mut visuals = WindowVisuals::new()
            .backdrop(SystemBackdrop::Mica)
            .client_size(1080.0, 760.0)
            .constraints(WindowConstraints { min_width: Some(560.0), min_height: Some(420.0), ..Default::default() });
        if let Some(path) = icon.as_ref().and_then(|p| p.to_str()) {
            visuals = visuals.icon(path);
        }
        context.window_title(TITLE);
        context.window_visuals(visuals);
        context.on_color_scheme(context.callback(Message::Scheme));

        let in_game = matches!(self.page, Page::Game(_));
        let mut title_bar = TitleBar::new()
            .title(TITLE)
            .is_back_button_visible(in_game)
            .is_back_button_enabled(in_game)
            .on_back_requested(context.message(Message::Back));
        if let Some(image) = icon.and_then(|p| Icon::image_file(p).ok()) {
            title_bar = title_bar.icon(image);
        }
        let (key, content) = match self.page {
            Page::Games => ("games".to_string(), self.games_page(context)),
            Page::Game(id) => (format!("game-{id}"), self.game_page(context, id)),
            Page::Activity => ("activity".to_string(), self.activity_page()),
            Page::Settings => ("settings".to_string(), self.settings_page(context)),
        };
        let nav = |tag: &str, label: &str, glyph: &str, selected| {
            NavigationViewItem::new().tag(tag).content(label).icon(Icon::font(glyph)).is_selected(selected)
        };
        let navigation = NavigationView::new()
            .pane_display_mode(NavigationViewPaneDisplayMode::Auto)
            .open_pane_length(240.0)
            .is_back_button_visible(NavigationViewBackButtonVisible::Collapsed)
            .is_settings_visible(false)
            .always_show_header(false)
            .menu_items((
                nav("games", "Jogos", "\u{E7FC}", in_game || self.page == Page::Games),
                nav("activity", "Atividade", "\u{E81C}", self.page == Page::Activity),
            ))
            .footer_menu_items((nav("settings", "Configurações", "\u{E713}", self.page == Page::Settings),))
            .on_selected_tag_changed(
                context.callback(|tag: Option<std::rc::Rc<str>>| Message::Navigate(tag.map(|t| t.to_string()))),
            )
            .content(Grid::new().keyed_children([KeyedView::new(key, content)]))
            .grid_row(1);
        Grid::new()
            .rows([GridLength::Auto, GridLength::STAR])
            .children((title_bar, navigation))
            .content_dialog(self.dialog(context))
    }
}

// ---------- ações ----------

impl Ui {
    fn data(&self) -> Option<&Library> {
        self.library.as_ref().and_then(|l| l.as_ref().as_ref().ok())
    }

    fn item(&self, appid: u32) -> Option<&Item> {
        self.data()?.items.iter().find(|i| i.v.game.appid == appid)
    }

    fn reload(&mut self, context: &ComponentContext<Self>, force: bool) {
        self.loading = true;
        _ = context.spawn_background(move |_| Message::Loaded(Arc::new(load(force))));
    }

    fn follow(&self, context: &ComponentContext<Self>) {
        let last = self.live.clone();
        _ = context.spawn_background(move |token| Message::Live(Live::wait(last, token)));
    }

    fn save(&mut self, context: &ComponentContext<Self>, change: impl FnOnce(&mut Config)) {
        if let Err(e) = store::edit_config(change) {
            self.notice = Some(Err(format!("{e:#}")));
        }
        self.reload(context, false);
    }

    fn set_up(&mut self, context: &ComponentContext<Self>, appid: u32) {
        let update = self.item(appid).is_some_and(|i| i.v.setup == Some(Setup::Update));
        let label = if update { "Atualizando o RenoDX" } else { "Baixando e instalando o RenoDX" };
        self.work(context, appid, label, move |item, sources| {
            let name = &item.v.game.name;
            if update {
                if !mods::update(item.v.game.appid, &sources.assets)? {
                    bail!("o arquivo do mod foi alterado por fora; remova e instale de novo");
                }
                store::log(&format!("{name}: RenoDX atualizado"));
            } else {
                crate::install_verdict(&item.v, sources)?;
            }
            if !tray::active() {
                tray::start()?;
            }
            Ok("O HDR liga quando você abrir o jogo e desliga quando fechar.".into())
        });
    }

    fn work(
        &mut self,
        context: &ComponentContext<Self>,
        appid: u32,
        label: &'static str,
        job: impl FnOnce(&Item, &Sources) -> Result<String> + Send + 'static,
    ) {
        let (Some(library), None) = (self.library.clone(), self.busy) else { return };
        self.busy = Some(label);
        self.notice = None;
        _ = context.spawn_background(move |_| {
            let result = (|| {
                let library = library.as_ref().as_ref().ok().context("biblioteca não carregada")?;
                let item = library.items.iter().find(|i| i.v.game.appid == appid).context("jogo não instalado")?;
                job(item, &library.sources)
            })();
            if let Err(e) = &result {
                store::log(&format!("{label}: {e:#}"));
            }
            Message::Done(result.map_err(|e| format!("{e:#}")))
        });
    }
}

// ---------- peças ----------

#[derive(Clone, Copy)]
enum Tone {
    Good,
    Warn,
    Bad,
    Accent,
    Neutral,
}

fn text(content: impl AsRef<str>) -> TextBlock {
    TextBlock::new().text(content).text_wrapping(TextWrapping::Wrap)
}

fn secondary(content: impl AsRef<str>) -> TextBlock {
    text(content).font_size(12.0).opacity(0.75)
}

fn page_title(content: &str) -> TextBlock {
    text(content)
        .font_size(28.0)
        .font_weight(FontWeight::SEMI_BOLD)
        .automation_heading_level(AutomationHeadingLevel::Level1)
}

fn section(content: &str) -> View {
    text(content)
        .font_weight(FontWeight::SEMI_BOLD)
        .automation_heading_level(AutomationHeadingLevel::Level2)
        .margin(Thickness::new(0.0, 24.0, 0.0, 4.0))
        .into()
}

fn page(children: Vec<View>) -> View {
    ScrollViewer::new()
        .content(
            Border::new()
                .padding(Thickness::new(36.0, 24.0, 36.0, 36.0))
                .content(StackPanel::new().max_width(1000.0).spacing(4.0).children(children)),
        )
        .into()
}

fn row(children: Vec<View>) -> StackPanel {
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.0)
        .vertical_alignment(VerticalAlignment::Center)
        .children(children)
}

fn surface(content: impl Into<View>) -> View {
    Border::new()
        .background(ThemeBrush::CardBackground)
        .border_brush(ThemeBrush::CardStroke)
        .border_thickness(1.0)
        .corner_radius(4.0)
        .padding(Thickness::xy(16.0, 14.0))
        .min_height(68.0)
        .content(content)
        .into()
}

/// Linha no formato dos cartões das Configurações do Windows.
fn card(glyph: &str, title: &str, description: &str, trailing: Vec<View>) -> View {
    let mut texts = vec![text(title).into()];
    if !description.is_empty() {
        texts.push(secondary(description).into());
    }
    surface(Grid::new().columns([GridLength::Auto, GridLength::STAR, GridLength::Auto]).column_spacing(16.0).children(
        (
            FontIcon::new().glyph(glyph).font_size(20.0).vertical_alignment(VerticalAlignment::Center),
            StackPanel::new().grid_column(1).vertical_alignment(VerticalAlignment::Center).children(texts),
            row(trailing).spacing(12.0).grid_column(2),
        ),
    ))
}

fn link(label: &str, url: &str) -> Option<View> {
    Some(HyperlinkButton::new().content(label).navigate_uri(url).ok()?.into())
}

fn capitalized(s: &str) -> String {
    let mut chars = s.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

impl Ui {
    /// Cor nunca vem sozinha: sempre com ícone e texto.
    fn status(&self, tone: Tone, label: &str) -> View {
        // Cores de status do Fluent, para fundo escuro e claro.
        let pick = |dark: (u8, u8, u8), light: (u8, u8, u8)| {
            let (r, g, b) = if self.dark { dark } else { light };
            Brush::Solid(Color::rgb(r, g, b))
        };
        let (glyph, brush) = match tone {
            Tone::Good => ("\u{E73E}", pick((108, 203, 95), (15, 123, 15))),
            Tone::Warn => ("\u{E7BA}", pick((252, 225, 0), (157, 93, 0))),
            Tone::Bad => ("\u{E711}", pick((255, 153, 164), (196, 43, 28))),
            Tone::Accent => ("\u{E896}", Brush::Theme(ThemeBrush::AccentText)),
            Tone::Neutral => ("\u{E738}", Brush::Theme(ThemeBrush::PrimaryText)),
        };
        let icon = FontIcon::new().glyph(glyph).font_size(14.0).foreground(brush);
        row(vec![icon.into(), text(label).vertical_alignment(VerticalAlignment::Center).into()]).into()
    }

    fn notices(&self, context: &ViewContext<Self>) -> Vec<View> {
        let mut out = Vec::new();
        if let Some(notice) = &self.notice {
            let (title, message, severity) = match notice {
                Ok(m) => ("Pronto", m.clone(), InfoBarSeverity::Success),
                Err(m) => ("Não deu certo", capitalized(m), InfoBarSeverity::Error),
            };
            let bar = InfoBar::new().title(title).message(message).severity(severity).is_open(true);
            out.push(bar.on_closed(context.message(Message::Dismiss)).into());
        }
        if let Some(Err(e)) = self.library.as_deref() {
            let bar = InfoBar::new().title("Não consegui ler sua biblioteca").message(format!("{e:#}"));
            out.push(bar.severity(InfoBarSeverity::Error).is_open(true).is_closable(false).into());
        }
        for w in self.data().map(|l| l.warnings.as_slice()).unwrap_or_default() {
            let bar = InfoBar::new().title("Dados incompletos").message(w);
            out.push(bar.severity(InfoBarSeverity::Warning).is_open(true).is_closable(false).into());
        }
        out
    }

    fn progress(&self, label: &str) -> View {
        row(vec![
            ProgressRing::new().width(20.0).height(20.0).is_active(true).into(),
            text(label).vertical_alignment(VerticalAlignment::Center).into(),
        ])
        .into()
    }

    fn cover(&self, item: &Item, width: f64) -> View {
        let height = (width * 215.0 / 460.0).round();
        let image = item.cover.as_ref().and_then(|p| Image::new().source_file(p).ok());
        let content: View = match image {
            Some(image) => image.stretch(Stretch::UniformToFill).into(),
            None => FontIcon::new().glyph("\u{E7FC}").font_size(height / 2.5).opacity(0.6).into(),
        };
        Border::new()
            .width(width)
            .height(height)
            .corner_radius(4.0)
            .background(ThemeBrush::CardBackground)
            .content(content)
            .into()
    }

    fn dialog(&self, context: &ViewContext<Self>) -> ContentDialog {
        let (name, why) = self
            .confirm
            .as_ref()
            .and_then(|(id, why)| Some((self.item(*id)?.v.game.name.clone(), why.clone())))
            .unwrap_or_default();
        ContentDialog::new()
            .title("Instalar o RenoDX mesmo assim?")
            .content(text(format!("{name}: {why}.")))
            .primary_button_text("Instalar")
            .close_button_text("Cancelar")
            .default_button(ContentDialogButton::Close)
            .is_open(self.confirm.is_some())
            .on_closed(context.callback(Message::Confirmed))
    }

    // ---------- páginas ----------

    fn overview(&self, context: &ViewContext<Self>) -> View {
        let screens: Vec<String> = self
            .live
            .monitors
            .iter()
            .map(|(name, supported, on)| match (supported, on) {
                (false, _) => format!("{name}: sem suporte a HDR"),
                (_, true) => format!("{name}: HDR ligado agora"),
                (_, false) => format!("{name}: SDR agora"),
            })
            .collect();
        let mut description = screens.join(" · ");
        if let Some(id) = self.live.playing {
            let name = self.item(id).map_or_else(|| format!("App {id}"), |i| i.v.game.name.clone());
            description = format!("Jogando {name} · {description}");
        }
        let trailing = if self.live.tray {
            self.status(Tone::Good, "Ativo")
        } else {
            Button::new()
                .content("Ativar")
                .style(ButtonStyle::Accent)
                .is_enabled(self.busy.is_none())
                .on_click(context.message(Message::StartTray))
                .into()
        };
        card("\u{E706}", "Ligar o HDR ao jogar", &description, vec![trailing])
    }

    fn games_page(&self, context: &ViewContext<Self>) -> View {
        let mut out = vec![page_title("Jogos").margin(Thickness::new(0.0, 0.0, 0.0, 16.0)).into()];
        out.extend(self.notices(context));
        out.push(self.overview(context));
        let Some(library) = self.data() else {
            if self.loading {
                out.push(Border::new().padding(24.0).content(self.progress("Lendo sua biblioteca")).into());
            }
            return page(out);
        };
        if library.items.is_empty() {
            out.push(section("Nenhum jogo instalado"));
            out.push(text("Quando você instalar um jogo na Steam, ele aparece aqui.").into());
        }
        let (todo, rest): (Vec<&Item>, Vec<&Item>) = library.items.iter().partition(|i| i.v.setup.is_some());
        let both = !todo.is_empty() && !rest.is_empty();
        for (title, items) in [("Dá para melhorar", todo), (if both { "Demais jogos" } else { "Instalados" }, rest)] {
            if items.is_empty() {
                continue;
            }
            out.push(section(title));
            out.extend(items.into_iter().map(|i| self.game_row(context, i)));
        }
        page(out)
    }

    fn game_row(&self, context: &ViewContext<Self>, item: &Item) -> View {
        let v = &item.v;
        let (tone, label) = match v.setup {
            _ if !v.game.ready => (Tone::Neutral, "Baixando"),
            Some(Setup::Install) => (Tone::Accent, "Configurar"),
            Some(Setup::Update) => (Tone::Accent, "Atualizar"),
            None if v.plan.hdr() => (Tone::Good, "HDR"),
            None => (Tone::Neutral, "SDR"),
        };
        Button::new()
            .automation_name(format!("{}: {}", v.game.name, v.summary()))
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .horizontal_content_alignment(HorizontalAlignment::Stretch)
            .padding(Thickness::xy(12.0, 10.0))
            .on_click(context.message(Message::Open(v.game.appid)))
            .content(
                Grid::new()
                    .columns([GridLength::Auto, GridLength::STAR, GridLength::Auto, GridLength::Auto])
                    .column_spacing(16.0)
                    .children((
                        self.cover(item, 104.0),
                        StackPanel::new()
                            .grid_column(1)
                            .vertical_alignment(VerticalAlignment::Center)
                            .children((text(&v.game.name), secondary(v.summary()))),
                        Border::new()
                            .grid_column(2)
                            .vertical_alignment(VerticalAlignment::Center)
                            .content(self.status(tone, label)),
                        FontIcon::new()
                            .glyph("\u{E76C}")
                            .font_size(12.0)
                            .grid_column(3)
                            .vertical_alignment(VerticalAlignment::Center),
                    )),
            )
            .into()
    }

    fn game_page(&self, context: &ViewContext<Self>, appid: u32) -> View {
        let Some(item) = self.item(appid) else {
            let waiting = self.loading || self.library.is_none();
            let body =
                if waiting { self.progress("Verificando o jogo") } else { "Este jogo não está instalado.".into() };
            let mut out = self.notices(context);
            out.push(body);
            return page(out);
        };
        let v = &item.v;
        let mut heading: Vec<View> = vec![page_title(&v.game.name).into(), text(v.summary()).into()];
        heading.extend(self.main_action(context, v));
        let header = Grid::new()
            .columns([GridLength::Auto, GridLength::STAR])
            .column_spacing(24.0)
            .margin(Thickness::new(0.0, 0.0, 0.0, 16.0))
            .children((
                Border::new().vertical_alignment(VerticalAlignment::Top).content(self.cover(item, 260.0)),
                StackPanel::new().grid_column(1).spacing(8.0).children(heading),
            ));
        let mut out: Vec<View> = vec![header.into()];
        out.extend(self.notices(context));
        out.push(section("Situação do HDR"));
        out.push(self.native_card(v));
        out.push(self.review_card(v));
        out.push(self.renodx_card(context, v));
        out.push(self.safety_card(v));
        if let Some(note) = v.entry.as_ref().and_then(|e| e.note.as_ref()) {
            out.push(card("\u{E946}", "Observação do RenoDX", note, vec![]));
        }
        out.push(section("Ao jogar"));
        let selected = match self.data().and_then(|l| l.config.choices.get(&appid)) {
            None => 0,
            Some(Choice::Hdr) => 1,
            Some(Choice::Sdr) => 2,
        };
        let combo = ComboBox::new()
            .automation_name("Modo de HDR deste jogo")
            .items_source(["O app decide", "Sempre HDR", "Sempre SDR"])
            .selected_index(selected)
            .min_width(160.0)
            .on_selection_changed(context.callback(move |i| Message::Choice(appid, i)));
        let effect = if v.plan.hdr() {
            "O Windows entra em HDR quando você abre o jogo e volta ao SDR quando fecha."
        } else {
            "O Windows continua em SDR."
        };
        out.push(card("\u{E7F4}", "Modo do Windows", effect, vec![combo.into()]));

        let prefix = format!("{}: ", v.game.name);
        let mine: Vec<(String, String)> = self
            .live
            .log
            .iter()
            .filter_map(|(when, what)| Some((when.clone(), what.strip_prefix(&prefix)?.to_string())))
            .take(5)
            .collect();
        if !mine.is_empty() {
            out.push(section("Atividade recente"));
            out.push(log_list(&mine));
        }
        page(out)
    }

    /// O botão único, com o que ele vai fazer.
    fn main_action(&self, context: &ViewContext<Self>, v: &Verdict) -> Vec<View> {
        if let Some(label) = self.busy {
            return vec![self.progress(label)];
        }
        let playing = self.live.playing == Some(v.game.appid);
        let (label, message, hint) = match v.setup {
            Some(Setup::Install) => (
                "Configurar HDR",
                Message::Setup(v.game.appid),
                "Baixa e instala o ReShade e o RenoDX na pasta do jogo. Dá para remover depois.",
            ),
            Some(Setup::Update) => {
                ("Atualizar RenoDX", Message::Setup(v.game.appid), "Troca o mod pela versão mais nova do projeto.")
            }
            None if v.plan.hdr() && !self.live.tray => (
                "Ligar o HDR ao jogar",
                Message::StartTray,
                "Falta só isto: o app precisa ficar na bandeja para ligar o HDR.",
            ),
            None if v.game.ready => return vec![self.status(Tone::Good, "Nada a configurar")],
            None => return vec![],
        };
        vec![
            Button::new()
                .content(label)
                .style(ButtonStyle::Accent)
                .min_width(160.0)
                .is_enabled(!playing)
                .on_click(context.message(message))
                .into(),
            secondary(if playing { "Feche o jogo para configurar." } else { hint }).into(),
        ]
    }

    fn native_card(&self, v: &Verdict) -> View {
        let listed = v.review.as_ref().is_some_and(|(_, exact)| *exact);
        let (tone, label, description) = match &v.store {
            Some(s) if s.hdr => (Tone::Good, "Tem", "Segundo a página do jogo na Steam."),
            _ if listed => (Tone::Good, "Tem", "A Steam não informa, mas ele está no HDR Gaming Database."),
            Some(_) => (Tone::Neutral, "Não tem", "A página do jogo na Steam não informa suporte a HDR."),
            None => (Tone::Warn, "Não sei", "A loja da Steam não respondeu."),
        };
        card("\u{E706}", "HDR nativo", description, vec![self.status(tone, label)])
    }

    fn review_card(&self, v: &Verdict) -> View {
        let (tone, label, description) = match &v.review {
            Some((r, true)) if r.good => (Tone::Good, "Bom", "Destacado como bom HDR no HDR Gaming Database."),
            Some((_, true)) => {
                (Tone::Warn, "Sem destaque", "Tem análise no HDR Gaming Database, sem a marca de bom HDR.")
            }
            Some(_) => (Tone::Warn, "Incerto", "Achei a análise de um jogo com nome parecido."),
            None => (Tone::Neutral, "Sem análise", "O jogo não está no HDR Gaming Database."),
        };
        let mut trailing: Vec<View> = v.review.iter().filter_map(|(r, _)| link("Ver análise", &r.url)).collect();
        trailing.push(self.status(tone, label));
        card("\u{E734}", "Qualidade do HDR nativo", description, trailing)
    }

    fn renodx_card(&self, context: &ViewContext<Self>, v: &Verdict) -> View {
        let appid = v.game.appid;
        let idle = self.busy.is_none() && self.live.playing != Some(appid);
        let button = |label: &str, message| -> View {
            Button::new().content(label).is_enabled(idle).on_click(context.message(message)).into()
        };
        let mut trailing: Vec<View> =
            v.entry.iter().filter_map(|e| link("Página do mod", e.page.as_deref()?)).collect();
        let (tone, label, description) = match &v.mod_state {
            ModState::None => (Tone::Neutral, "Não existe", "Não há RenoDX para este jogo.".to_string()),
            ModState::Installed => match &v.record {
                Some(r) => {
                    let detail = format!("{} com ReShade {}.", r.addon, r.reshade);
                    let label = if v.setup == Some(Setup::Update) { "Versão nova disponível" } else { "Instalado" };
                    (Tone::Good, label, detail)
                }
                None => (Tone::Good, "Instalado", "Instalado fora do HDR Pilot, então não mexo nele.".to_string()),
            },
            ModState::Available => {
                (Tone::Good, "Disponível", "O mod existe e passa em todas as verificações.".to_string())
            }
            ModState::Risky(why) => (Tone::Warn, "Com ressalva", format!("{}.", capitalized(why))),
            ModState::Blocked(why) => (Tone::Bad, "Não instalo", format!("{}.", capitalized(why))),
        };
        trailing.push(self.status(tone, label));
        match v.mod_state {
            ModState::Installed if v.record.is_some() => trailing.push(button("Remover", Message::Remove(appid))),
            // Quando é a sugestão principal, o botão já está no topo.
            ModState::Available | ModState::Risky(_) if v.setup.is_none() => {
                trailing.push(button("Instalar", Message::Setup(appid)));
            }
            _ => {}
        }
        card("\u{E790}", "RenoDX", &description, trailing)
    }

    fn safety_card(&self, v: &Verdict) -> View {
        let (tone, label, description) = match (&v.store, v.anti_cheat) {
            (_, Some(name)) => (Tone::Bad, name, "Jogos com anti-cheat não recebem mods, para evitar banimento."),
            (Some(s), _) if s.vac => {
                (Tone::Bad, "VAC", "Jogos com anti-cheat não recebem mods, para evitar banimento.")
            }
            (Some(s), _) if s.online => (
                Tone::Warn,
                "Tem modo online",
                "Não achei anti-cheat, mas mods em partidas online podem causar banimento.",
            ),
            (Some(_), _) => (Tone::Good, "Sem risco conhecido", "Não achei anti-cheat nem modo online."),
            (None, _) => (Tone::Warn, "Não sei", "A loja da Steam não respondeu, então não sei se há modo online."),
        };
        card("\u{EA18}", "Segurança para mods", description, vec![self.status(tone, label)])
    }

    fn activity_page(&self) -> View {
        let mut out: Vec<View> = vec![
            page_title("Atividade").into(),
            text("O que o app fez, do mais recente para o mais antigo.")
                .opacity(0.75)
                .margin(Thickness::new(0.0, 4.0, 0.0, 16.0))
                .into(),
        ];
        out.push(if self.live.log.is_empty() { "Nada por enquanto.".into() } else { log_list(&self.live.log) });
        page(out)
    }

    fn settings_page(&self, context: &ViewContext<Self>) -> View {
        let toggle = |name: &str, on: bool, message: fn(bool) -> Message| -> View {
            ToggleSwitch::new()
                .automation_name(name)
                .is_on(on)
                .min_width(0.0)
                .on_content("Ativado")
                .off_content("Desativado")
                .on_toggled(context.callback(message))
                .into()
        };
        let mut out = vec![page_title("Configurações").margin(Thickness::new(0.0, 0.0, 0.0, 16.0)).into()];
        out.extend(self.notices(context));
        out.push(self.overview(context));
        out.push(card(
            "\u{E7E8}",
            "Iniciar com o Windows",
            "O app fica na bandeja, pronto para quando você abrir um jogo.",
            vec![toggle("Iniciar com o Windows", self.startup, Message::Startup)],
        ));
        let notify = self.data().is_none_or(|l| l.config.notify_new);
        out.push(card(
            "\u{EA8F}",
            "Avisar sobre jogos novos",
            "Mostra uma notificação quando a Steam termina de instalar um jogo.",
            vec![toggle("Avisar sobre jogos novos", notify, Message::NotifyNew)],
        ));
        let refresh: View = if self.loading {
            self.progress("Atualizando")
        } else {
            Button::new().content("Atualizar").on_click(context.message(Message::Refresh)).into()
        };
        out.push(card(
            "\u{E72C}",
            "Dados dos jogos",
            "Listas do RenoDX e do HDR Gaming Database e informações da loja da Steam.",
            vec![refresh],
        ));
        out.push(section("Sobre"));
        out.push(card(
            "\u{E946}",
            concat!("HDR Pilot ", env!("CARGO_PKG_VERSION")),
            "Software livre (GPL-3.0), baseado no RHI e no Smart HDR Manager.",
            link("Código-fonte", REPOSITORY).into_iter().collect(),
        ));
        page(out)
    }
}

/// "2026-12-27 14:39:07" vira "27/12 às 14:39".
fn short_date(when: &str) -> String {
    match (when.get(5..7), when.get(8..10), when.get(11..16)) {
        (Some(month), Some(day), Some(time)) => format!("{day}/{month} às {time}"),
        _ => when.to_string(),
    }
}

fn log_list(lines: &[(String, String)]) -> View {
    let rows = lines.iter().map(|(when, what)| -> View {
        Grid::new()
            .columns([GridLength::Pixel(136.0), GridLength::STAR])
            .children((
                secondary(short_date(when)).vertical_alignment(VerticalAlignment::Center),
                text(capitalized(what)).grid_column(1),
            ))
            .into()
    });
    surface(StackPanel::new().spacing(8.0).children(rows.collect::<Vec<View>>()))
}
