mod catalog;
mod compiler;
mod composer;
mod controls;
mod fonts;
mod harnesses;
mod runtime;
mod toolchains;
pub(super) use composer::{HarnessChoice, USAGE_WIDTH};
use harnesses::AgentSettings;
pub(super) use runtime::LspSettingsChanged;
#[cfg(test)]
mod tests;
mod ui;
pub(super) use ui::{Filter, SettingsModalView};

use super::*;
use catalog::{Check, Field};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    sync::atomic::{AtomicU64, Ordering},
};
use typeditor_theme::contracts::{LayoutMetrics, SyntaxColorTokens};

pub(super) use AppSettings as Settings;

const MONO: &str = if cfg!(windows) {
    "Cascadia Mono"
} else if cfg!(target_os = "macos") {
    "SF Mono"
} else {
    "DejaVu Sans Mono"
};
const CJK: &str = if cfg!(windows) {
    "Microsoft YaHei UI"
} else if cfg!(target_os = "macos") {
    "PingFang SC"
} else {
    "Noto Sans CJK SC"
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Category {
    #[default]
    General,
    Interface,
    Editor,
    Typography,
    Hints,
    Compiler,
    Sources,
    Preview,
    Agent,
    Shortcuts,
    Bibliography,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum EditField {
    #[default]
    None,
    Primary,
    Fallback,
    AgentCommand,
    AgentName,
    AgentWorkDir,
    AgentModel,
    AgentReasoning,
    AgentMode,
    AgentArg(usize),
    Delay,
    Tinymist,
    Cache,
    FontPath(usize),
    BibTagPresets,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum BibView {
    #[default]
    Entries,
    Source,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum BibSort {
    #[default]
    Source,
    Year,
    Author,
    Title,
    Citations,
}

impl BibSort {
    pub(super) fn label(self) -> K {
        match self {
            Self::Source => K::BibSourceOrder,
            Self::Year => K::BibYear,
            Self::Author => K::BibAuthor,
            Self::Title => K::BibTitle,
            Self::Citations => K::BibCitations,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct BibFields {
    pub show_authors: bool,
    pub show_venue_year: bool,
    pub show_tags: bool,
    pub show_doi_url: bool,
    pub show_abstract: bool,
    pub show_cited_badge: bool,
}

impl Default for BibFields {
    fn default() -> Self {
        Self {
            show_authors: true,
            show_venue_year: true,
            show_tags: true,
            show_doi_url: true,
            show_abstract: false,
            show_cited_badge: true,
        }
    }
}

#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum InlineMathMode {
    #[default]
    All,
    DisplayOnly,
    Off,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum CompileMode {
    #[default]
    Live,
    OnSave,
    Manual,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Zoom {
    #[default]
    FitWidth,
    FitPage,
    Actual,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
enum Standard {
    #[default]
    #[serde(rename = "1.7")]
    Pdf17,
    #[serde(rename = "a-2b")]
    A2b,
    #[serde(rename = "a-3b")]
    A3b,
}

/// The mounted view owns enumerated fonts. Cloning settings for worker
/// jobs must never extend the lifetime of the catalog.
#[derive(Clone, Default)]
pub(super) struct SettingsDialogState {
    category: Category,
    tools: toolchains::Verification,
    font_index: usize,
    source_menu: Option<EditField>,
    editing: EditField,
    invalid: bool,
    arg_profile: String,
    arg_keys: Vec<SharedString>,
    next_arg: u64,
    focus_arg: Option<usize>,
    system_fonts: std::sync::Weak<Vec<String>>,
}

/// The destination belongs to the launcher. Defaults and decoded JSON are
/// detached, so neither can select a file to overwrite. Cloned preferences
/// share a writer only with their own store.
struct SettingsStore {
    path: PathBuf,
    latest: AtomicU64,
    writer: parking_lot::Mutex<()>,
}

/// User preferences only. Runtime state (including the open category and the
/// parsed translation tables) is never part of the persisted settings file.
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct AppSettings {
    #[serde(skip)]
    store: Option<Arc<SettingsStore>>,
    pub light: bool,
    pub english: bool,
    #[serde(rename = "locale_json")]
    json: Option<String>,
    #[serde(rename = "sidebar_pinned")]
    pub pinned: bool,
    #[serde(default)]
    layout_schema: u32,
    pub sidebar_width: Option<f32>,
    pub assistant_width: Option<f32>,
    pub drawer_height: Option<f32>,
    agent: AgentSettings,
    primary_font: String,
    fallback_fonts: Vec<String>,
    font_size_px: u8,
    line_height: f32,
    ligatures: bool,
    soft_wrap: bool,
    pub spread: bool,
    minimap_enabled: bool,
    minimap_max_width: u32,
    inlay: bool,
    parameters: bool,
    #[serde(alias = "inferred")]
    inlay_type_hints: bool,
    pub(super) lsp_enabled: bool,
    lsp_override_path: Option<PathBuf>,
    auto_pair: bool,
    inline_math_mode: InlineMathMode,
    inline_refs_citations: bool,
    inline_footnotes: bool,
    image_hover_preview: bool,
    tab_width: usize,
    #[serde(rename = "format_on_save")]
    pub format: bool,
    pub auto_save: bool,
    compile_mode: CompileMode,
    debounce_ms: Option<u64>,
    font_paths: Vec<PathBuf>,
    disabled_font_paths: Vec<PathBuf>,
    scan_system_fonts: bool,
    package_cache_path: Option<PathBuf>,
    pdf_standard: Standard,
    png_dpi: u32,
    pub click_only: bool,
    pub dark_paper: bool,
    default_zoom: Zoom,
    #[serde(rename = "reduce_motion")]
    pub reduce: bool,
    #[serde(rename = "preview_cache_mib")]
    pub budget: usize,
    render_workers: Option<usize>,
    pub hud_details: bool,
    pub bib_view: BibView,
    pub bib_sort: BibSort,
    pub bib_fields: BibFields,
    pub bib_strip_private_fields: bool,
    pub bib_tag_presets: String,
    pub recent: Vec<PathBuf>,
    pub workspace_mains: std::collections::BTreeMap<String, String>,
    last_ai_sessions: Vec<(String, String)>,
    #[serde(skip)]
    pub(super) dialog: SettingsDialogState,
    #[serde(skip)]
    translations: Option<Arc<I18nBundle>>,
}
impl Default for AppSettings {
    fn default() -> Self {
        let mut fallback_fonts = vec![CJK.to_owned()];
        for font in [
            "Source Han Sans SC",
            "Noto Sans CJK SC",
            "Microsoft YaHei UI",
            "PingFang SC",
        ] {
            if font != CJK {
                fallback_fonts.push(font.into())
            }
        }
        Self {
            store: None,
            light: false,
            english: false,
            json: None,
            pinned: true,
            layout_schema: LAYOUT_SCHEMA,
            sidebar_width: None,
            assistant_width: None,
            drawer_height: None,
            agent: AgentSettings::default(),
            primary_font: MONO.into(),
            fallback_fonts,
            font_size_px: 14,
            line_height: 1.57,
            ligatures: false,
            soft_wrap: true,
            spread: false,
            minimap_enabled: true,
            minimap_max_width: DEFAULT_MINIMAP_WIDTH,
            inlay: true,
            parameters: true,
            inlay_type_hints: true,
            lsp_enabled: true,
            lsp_override_path: None,
            auto_pair: true,
            inline_math_mode: InlineMathMode::All,
            inline_refs_citations: true,
            inline_footnotes: true,
            image_hover_preview: true,
            tab_width: 4,
            format: false,
            auto_save: true,
            compile_mode: CompileMode::Live,
            debounce_ms: None,
            font_paths: vec![],
            disabled_font_paths: vec![],
            scan_system_fonts: true,
            package_cache_path: None,
            pdf_standard: Standard::Pdf17,
            png_dpi: 144,
            click_only: false,
            dark_paper: false,
            default_zoom: Zoom::FitWidth,
            reduce: false,
            budget: default_cache_mib_for_ram(total_ram_bytes()) as usize,
            render_workers: None,
            hud_details: true,
            bib_view: BibView::default(),
            bib_sort: BibSort::default(),
            bib_fields: BibFields::default(),
            bib_strip_private_fields: true,
            bib_tag_presets: String::new(),
            recent: vec![],
            workspace_mains: Default::default(),
            last_ai_sessions: Vec::new(),
            dialog: SettingsDialogState::default(),
            translations: None,
        }
    }
}
fn config_path() -> Option<PathBuf> {
    let var = |k: &str| {
        std::env::var_os(k)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let base = if cfg!(windows) {
        var("APPDATA").or_else(|| var("USERPROFILE").map(|p| p.join("AppData/Roaming")))
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|p| p.join("Library/Application Support"))
    } else {
        var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|p| p.join(".config")))
    }?;
    Some(base.join("typeditor").join("settings.json"))
}

fn valid_font(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
}

impl AppSettings {
    pub(super) fn reset_input(&mut self) {
        self.dialog.editing = EditField::None;
        self.dialog.invalid = false
    }

    pub(in crate::shell) fn toggle_setting_command(&mut self, key: K) {
        let check = match key {
            K::ReduceMotion => Check::Motion,
            K::FormatOnSave => Check::Format,
            K::ToggleDarkPaper => Check::Paper,
            _ => return,
        };
        check.change(self);
    }

    fn accept(&mut self, value: &str) -> bool {
        self.dialog.invalid = true;
        let value = if matches!(self.dialog.editing, EditField::AgentArg(_)) {
            value
        } else {
            value.trim()
        };
        match self.dialog.editing {
            EditField::Primary if valid_font(value) => self.primary_font = value.into(),
            EditField::Fallback
                if valid_font(value) && !self.primary_font.eq_ignore_ascii_case(value) =>
            {
                self.fallback_fonts.insert(0, value.into());
            }
            EditField::Tinymist | EditField::Cache | EditField::FontPath(_) => {
                if !value.is_empty() && !Path::new(value).is_absolute() {
                    return false;
                }
                let path = (!value.is_empty()).then(|| PathBuf::from(value));
                match self.dialog.editing {
                    EditField::Tinymist => self.lsp_override_path = path,
                    EditField::Cache => self.package_cache_path = path,
                    EditField::FontPath(i) => {
                        let Some(path) = path else { return false };
                        if !self.replace_font_dir(i, path) {
                            return false;
                        }
                    }
                    _ => unreachable!(),
                }
            }
            EditField::Delay => {
                let Ok(ms @ 0..=400) = value.parse::<u64>() else {
                    return false;
                };
                self.debounce_ms = Some(ms)
            }
            EditField::BibTagPresets if !value.chars().any(char::is_control) => {
                self.bib_tag_presets = value.into();
            }
            field => {
                if !self.agent.edit_field(field, value) {
                    return false;
                }
            }
        }
        self.normalize();
        self.reset_input();
        true
    }

    pub fn remember_main(&mut self, root: &Path, main: &Path) {
        // VFS has canonicalized the root and verified main is relative.
        if project::is_typ(main)
            && let (Some(key), Some(entry)) = (root.to_str(), main.to_str())
        {
            self.workspace_mains
                .insert(key.to_owned(), entry.to_owned());
        }
    }
    pub(super) fn mode_key(&self) -> K {
        match self.compile_mode {
            CompileMode::Live => K::LiveBuild,
            CompileMode::OnSave => K::SaveBuild,
            CompileMode::Manual => K::ManualBuild,
        }
    }
    pub fn category_index(&self) -> f32 {
        self.dialog.category as usize as f32
    }
    pub fn show_shortcuts(&mut self) {
        self.dialog.category = Category::Shortcuts;
    }
    fn migrate_layout(&mut self, ram: u64, cores: usize) {
        if self.layout_schema == 0 {
            // The original format persisted fixed defaults even without a drag.
            self.sidebar_width = self.sidebar_width.filter(|&w| w != 240.);
            self.assistant_width = self.assistant_width.filter(|&w| w != 340.);
            self.drawer_height = self.drawer_height.filter(|&h| h != METRICS.drawer_height);
        }
        if self.layout_schema < 2 {
            if self.budget == 256 && ram > 10 * GIB {
                self.budget = default_cache_mib_for_ram(ram) as usize;
            }
            if self.render_workers == Some(2) && cores >= 4 {
                self.render_workers = None;
            }
            self.layout_schema = 2;
        }
    }
    fn normalize(&mut self) {
        if self.layout_schema < LAYOUT_SCHEMA {
            self.migrate_layout(
                total_ram_bytes(),
                std::thread::available_parallelism().map_or(1, usize::from),
            );
        }
        self.sidebar_width = self.sidebar_width.map(|w| w.max(METRICS.sidebar_min_width));
        self.assistant_width = self
            .assistant_width
            .map(|w| w.max(pane_grid::MIN_ASSISTANT));
        self.drawer_height = self.drawer_height.map(|h| h.max(METRICS.drawer_min_height));
        self.agent.normalize();
        let d = &mut self.dialog;
        let profile = self.agent.detail_id().to_owned();
        let count = self.agent.detail().map_or(0, |p| p.extra_args.len());
        if d.arg_profile != profile || d.arg_keys.len() != count {
            d.arg_profile.clone_from(&profile);
            d.focus_arg = None;
            d.arg_keys = (0..count)
                .map(|i| format!("arg-{profile}-initial-{i}").into())
                .collect();
        }
        self.budget = self
            .budget
            .min(typeditor_preview::layout::MAX_CACHE_MIB as usize);
        if !CACHE_OPTIONS.contains(&self.budget) {
            self.budget = default_cache_mib_for_ram(total_ram_bytes()) as usize;
        }
        if !MINIMAP_WIDTHS.contains(&self.minimap_max_width) {
            self.minimap_max_width = DEFAULT_MINIMAP_WIDTH;
        }
        if ![144, 300, 600].contains(&self.png_dpi) {
            self.png_dpi = 144
        }
        if ![2, 4].contains(&self.tab_width) {
            self.tab_width = 4
        }
        self.font_size_px = self.font_size_px.clamp(12, 24);
        self.line_height = self.line_height.clamp(1.2, 2.);
        self.debounce_ms = self.debounce_ms.map(|d| d.min(400));
        let workers = typeditor_preview::layout::RenderEngine::worker_count_range();
        self.render_workers = self
            .render_workers
            .map(|n| n.clamp(*workers.start(), *workers.end()));
        let mut paths = std::collections::HashSet::new();
        self.font_paths
            .retain(|p| p.is_absolute() && paths.insert(p.clone()));
        self.disabled_font_paths.retain(|p| paths.contains(p));
        d.font_index = d.font_index.min(self.font_paths.len().saturating_sub(1));
        if self
            .lsp_override_path
            .as_ref()
            .is_some_and(|p| p.as_os_str().is_empty())
        {
            self.lsp_override_path = None;
        }
        if self
            .package_cache_path
            .as_ref()
            .is_some_and(|p| !p.is_absolute())
        {
            self.package_cache_path = None
        }
        if !valid_font(&self.primary_font) {
            self.primary_font = MONO.into()
        }
        self.primary_font = self.primary_font.trim().into();
        let mut seen = std::collections::HashSet::from([self.primary_font.to_lowercase()]);
        self.fallback_fonts.retain_mut(|name| {
            *name = name.trim().into();
            valid_font(name) && seen.insert(name.to_lowercase())
        });
        self.fallback_fonts.truncate(16);
        self.recent.truncate(6);
        self.last_ai_sessions.retain(|(scope, id)| {
            scope.len() == blake3::OUT_LEN * 2
                && scope.bytes().all(|b| b.is_ascii_hexdigit())
                && typeditor_ai::valid_session_id(id)
        });
        self.last_ai_sessions.truncate(Self::AI_SESSION_LIMIT);
    }
    pub fn load() -> Self {
        config_path().map(Self::load_from).unwrap_or_default()
    }
    pub(super) fn load_from(path: PathBuf) -> Self {
        let mut s: Self = fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        s.store = Some(Arc::new(SettingsStore {
            path,
            latest: AtomicU64::new(0),
            writer: parking_lot::Mutex::new(()),
        }));
        s.normalize();
        if let Some(json) = s.json.take()
            && s.install_locale(json).is_err()
        {
            tracing::warn!("Ignoring invalid saved locale overrides");
        }
        s
    }
    fn install_locale(
        &mut self,
        json: String,
    ) -> Result<(), typeditor_theme::contracts::CatalogError> {
        let bundle = I18nBundle::with_overrides(self.locale(), &json)?;
        self.translations = Some(Arc::new(bundle));
        self.json = Some(json);
        Ok(())
    }
    fn locale(&self) -> Locale {
        if self.english {
            Locale::EnUs
        } else {
            Locale::ZhCn
        }
    }
    pub(in crate::shell) fn use_builtin_locale(&mut self, english: bool) {
        self.english = english;
        self.json = None;
        self.translations = None;
    }
    pub fn bundle(&self) -> I18nBundle {
        self.translations.as_ref().map_or_else(
            || I18nBundle::builtin(self.locale()),
            |bundle| (**bundle).clone(),
        )
    }
    fn write(&self, path: &Path, serial: u64) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?
        }
        let tmp = path.with_extension(format!("{}.{}.tmp", std::process::id(), serial));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        let result = (|| {
            serde_json::to_writer_pretty(&mut file, self)?;
            file.flush()?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }
    pub fn persist(&self, cx: &mut Cx) {
        let Some(store) = self.store.clone() else {
            return;
        };
        let serial = store.latest.fetch_add(1, Ordering::SeqCst) + 1;
        let snapshot = self.clone();
        cx.background_spawn(async move {
            let _lock = store.writer.lock();
            if store.latest.load(Ordering::SeqCst) == serial
                && let Err(e) = snapshot.write(&store.path, serial)
            {
                tracing::warn!("{e}")
            }
        })
        .detach()
    }
    const AI_SESSION_LIMIT: usize = 64;

    pub(super) fn last_ai_session(&self, scope: &str) -> Option<&str> {
        self.last_ai_sessions
            .iter()
            .find(|(key, _)| key == scope)
            .map(|(_, id)| id.as_str())
    }

    pub(super) fn remember_ai_session(&mut self, scope: String, id: &str, cx: &mut Cx) {
        if !typeditor_ai::valid_session_id(id)
            || self
                .last_ai_sessions
                .first()
                .is_some_and(|(key, old)| key == &scope && old == id)
        {
            return;
        }
        self.last_ai_sessions.retain(|(key, _)| key != &scope);
        self.last_ai_sessions.insert(0, (scope, id.to_owned()));
        self.last_ai_sessions.truncate(Self::AI_SESSION_LIMIT);
        self.persist(cx);
    }
    pub fn theme(&self) -> Theme {
        Theme::new(if self.light {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        })
    }
    pub fn editor_theme(&self) -> EditorTheme {
        EditorTheme(
            self.theme(),
            LayoutMetrics {
                editor_font_size: self.font_size_px as f32,
                editor_line_height: self.font_size_px as f32 * self.line_height,
                ..METRICS
            },
        )
    }
    pub fn paper(&self) -> PaperColorMode {
        if self.dark_paper {
            PaperColorMode::DarkPaper
        } else {
            PaperColorMode::Standard
        }
    }
    pub fn sync(&self) -> SyncLockState {
        if self.click_only {
            SyncLockState::ClickOnly
        } else {
            SyncLockState::Following
        }
    }
    pub fn pdf(&self) -> ExportFormat {
        ExportFormat::Pdf {
            pdf_standard: Some(match self.pdf_standard {
                Standard::Pdf17 => PdfStandard::V_1_7,
                Standard::A2b => PdfStandard::A_2b,
                Standard::A3b => PdfStandard::A_3b,
            }),
        }
    }
    pub fn png(&self) -> ExportFormat {
        ExportFormat::Png { dpi: self.png_dpi }
    }
    fn zoom(&self) -> PreviewCommand {
        match self.default_zoom {
            Zoom::FitWidth => PreviewCommand::FitWidth,
            Zoom::FitPage => PreviewCommand::FitPage,
            Zoom::Actual => PreviewCommand::Zoom(1.),
        }
    }
}
impl Check {
    fn value(self, c: &AppSettings) -> bool {
        match self {
            Self::Motion => c.reduce,
            Self::Ligatures => c.ligatures,
            Self::Wrap => c.soft_wrap,
            Self::Pair => c.auto_pair,
            Self::Service => c.lsp_enabled,
            Self::Harness => c.agent.detail().is_some_and(|p| p.enabled),
            Self::FontPath => c
                .font_paths
                .get(c.dialog.font_index)
                .is_some_and(|p| !c.disabled_font_paths.contains(p)),
            Self::Minimap => c.minimap_enabled,
            Self::Inlay => c.inlay,
            Self::Parameters => c.parameters,
            Self::Types => c.inlay_type_hints,
            Self::AutoSave => c.auto_save,
            Self::Format => c.format,
            Self::References => c.inline_refs_citations,
            Self::Footnotes => c.inline_footnotes,
            Self::Images => c.image_hover_preview,
            Self::SystemFonts => c.scan_system_fonts,
            Self::Spread => c.spread,
            Self::Paper => c.paper() == PaperColorMode::DarkPaper,
            Self::Hud => c.hud_details,
            Self::Selection => c.agent.implicit_selection,
            Self::BibAuthors => c.bib_fields.show_authors,
            Self::BibVenueYear => c.bib_fields.show_venue_year,
            Self::BibTags => c.bib_fields.show_tags,
            Self::BibDoiUrl => c.bib_fields.show_doi_url,
            Self::BibAbstract => c.bib_fields.show_abstract,
            Self::BibCitedBadge => c.bib_fields.show_cited_badge,
            Self::BibStripPrivateFields => c.bib_strip_private_fields,
        }
    }
    fn enabled(self, c: &AppSettings) -> bool {
        if matches!(self, Self::Inlay | Self::Parameters | Self::Types) && !c.lsp_enabled {
            return false;
        }
        Field::Check(self)
            .parent()
            .is_none_or(|parent| parent.value(c))
    }
    fn change(self, c: &mut AppSettings) {
        if !self.enabled(c) {
            return;
        }
        let next = !self.value(c);
        match self {
            Self::Motion => c.reduce = next,
            Self::Ligatures => c.ligatures = next,
            Self::Wrap => c.soft_wrap = next,
            Self::Pair => c.auto_pair = next,
            Self::Service => c.lsp_enabled = next,
            Self::Harness => c.agent.toggle_detail(),
            Self::FontPath => {
                if let Some(path) = c.font_paths.get(c.dialog.font_index) {
                    if next {
                        c.disabled_font_paths.retain(|p| p != path)
                    } else {
                        c.disabled_font_paths.push(path.clone())
                    }
                }
            }
            Self::Minimap => c.minimap_enabled = next,
            Self::Inlay => c.inlay = next,
            Self::Parameters => c.parameters = next,
            Self::Types => c.inlay_type_hints = next,
            Self::AutoSave => c.auto_save = next,
            Self::Format => c.format = next,
            Self::References => c.inline_refs_citations = next,
            Self::Footnotes => c.inline_footnotes = next,
            Self::Images => c.image_hover_preview = next,
            Self::SystemFonts => c.scan_system_fonts = next,
            Self::Spread => c.spread = next,
            Self::Paper => c.dark_paper = next,
            Self::Hud => c.hud_details = next,
            Self::Selection => c.agent.implicit_selection = next,
            Self::BibAuthors => c.bib_fields.show_authors = next,
            Self::BibVenueYear => c.bib_fields.show_venue_year = next,
            Self::BibTags => c.bib_fields.show_tags = next,
            Self::BibDoiUrl => c.bib_fields.show_doi_url = next,
            Self::BibAbstract => c.bib_fields.show_abstract = next,
            Self::BibCitedBadge => c.bib_fields.show_cited_badge = next,
            Self::BibStripPrivateFields => c.bib_strip_private_fields = next,
        }
    }
}

pub(super) struct EditorTheme(Theme, LayoutMetrics);
impl ThemeProvider for EditorTheme {
    fn mode(&self) -> ThemeMode {
        self.0.mode()
    }
    fn ui(&self) -> &UiColorTokens {
        self.0.ui()
    }
    fn syntax(&self) -> &SyntaxColorTokens {
        self.0.syntax()
    }
    fn metrics(&self) -> &LayoutMetrics {
        &self.1
    }
}

const DEFAULT_MINIMAP_WIDTH: u32 = 88;
const MINIMAP_WIDTHS: [u32; 4] = [64, DEFAULT_MINIMAP_WIDTH, 112, 140];
const LAYOUT_SCHEMA: u32 = 2;
const GIB: u64 = 1 << 30;
const CACHE_OPTIONS: [usize; 5] = [256, 384, 512, 1024, 2048];

fn total_ram_bytes() -> u64 {
    use sysinfo::{MemoryRefreshKind, System};
    static RAM: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *RAM.get_or_init(|| {
        System::new().map_or(0, |mut sys| {
            sys.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
            sys.total_memory()
        })
    })
}

fn default_cache_mib_for_ram(total_ram_bytes: u64) -> u32 {
    if total_ram_bytes <= 6 * GIB {
        256
    } else if total_ram_bytes <= 10 * GIB {
        384
    } else if total_ram_bytes <= 20 * GIB {
        512
    } else {
        1024
    }
}

#[cfg(test)]
mod control_model_tests {
    use super::{AppSettings, Check, EditField, K, PaperColorMode};

    #[test]
    fn shell_setting_commands_toggle_only_their_preferences() {
        let mut settings = AppSettings::default();
        for (command, check) in [
            (K::ReduceMotion, Check::Motion),
            (K::FormatOnSave, Check::Format),
            (K::ToggleDarkPaper, Check::Paper),
        ] {
            let checks = [Check::Motion, Check::Format, Check::Paper];
            let before = checks.map(|other| other.value(&settings));
            settings.toggle_setting_command(command);
            for (other, value) in checks.into_iter().zip(before) {
                assert_eq!(other.value(&settings), value ^ (other == check));
            }
            if check == Check::Paper {
                assert!(settings.paper() == PaperColorMode::DarkPaper);
            }
            settings.toggle_setting_command(command);
            assert_eq!(checks.map(|other| other.value(&settings)), before);
        }
        assert!(settings.paper() == PaperColorMode::Standard);
    }

    #[test]
    fn lsp_checks_keep_their_values_when_disabled() {
        let mut settings = AppSettings::default();
        let hints = [Check::Inlay, Check::Parameters, Check::Types];
        Check::Service.change(&mut settings);
        for check in hints {
            assert!(check.value(&settings));
            assert!(!check.enabled(&settings));
            check.change(&mut settings);
            assert!(check.value(&settings));
        }

        Check::Service.change(&mut settings);
        for check in hints {
            assert!(check.enabled(&settings));
        }
        Check::Parameters.change(&mut settings);
        Check::Inlay.change(&mut settings);
        for (check, value) in [(Check::Parameters, false), (Check::Types, true)] {
            assert!(!check.enabled(&settings));
            check.change(&mut settings);
            assert_eq!(check.value(&settings), value);
        }
        Check::Inlay.change(&mut settings);
        assert!(Check::Parameters.enabled(&settings));
        assert!(Check::Types.enabled(&settings));
        assert!(!Check::Parameters.value(&settings));
        assert!(Check::Types.value(&settings));
    }

    #[test]
    fn font_check_toggles_only_the_selected_path() {
        let base = std::env::temp_dir();
        let first = base.join("first-fonts");
        let second = base.join("second-fonts");
        let mut settings = AppSettings {
            font_paths: vec![first.clone(), second.clone()],
            disabled_font_paths: vec![first.clone()],
            ..AppSettings::default()
        };
        let check = Check::FontPath;
        settings.dialog.font_index = 1;
        assert!(check.enabled(&settings));
        assert!(check.value(&settings));
        check.change(&mut settings);
        assert!(!check.value(&settings));
        assert_eq!(settings.disabled_font_paths, [first.clone(), second]);
        check.change(&mut settings);
        assert!(check.value(&settings));
        assert_eq!(
            settings.disabled_font_paths.as_slice(),
            std::slice::from_ref(&first)
        );

        settings.dialog.font_index = settings.font_paths.len();
        assert!(!check.value(&settings));
        check.change(&mut settings);
        assert_eq!(settings.disabled_font_paths, [first]);
    }

    #[test]
    fn harness_check_toggles_the_detail_profile() {
        let mut settings = AppSettings::default();
        let check = Check::Harness;
        let detail = settings.agent.detail_id().to_owned();
        let enabled = check.value(&settings);
        assert!(settings.agent.detail().is_some());
        for expected in [!enabled, enabled] {
            check.change(&mut settings);
            assert_eq!(settings.agent.detail_id(), detail);
            assert_eq!(check.value(&settings), expected);
        }
    }

    #[test]
    fn rejected_input_keeps_the_edit_available_for_correction() {
        let mut settings = AppSettings::default();
        settings.dialog.editing = EditField::Delay;
        assert!(!settings.accept("401"));
        assert_eq!(settings.debounce_ms, None);
        assert_eq!(settings.dialog.editing, EditField::Delay);
        assert!(settings.dialog.invalid);

        assert!(settings.accept(" 160 "));
        assert_eq!(settings.debounce_ms, Some(160));
        assert_eq!(settings.dialog.editing, EditField::None);
        assert!(!settings.dialog.invalid);
    }
}

#[cfg(test)]
mod preview_settings_tests {
    use super::{AppSettings, CACHE_OPTIONS, GIB, default_cache_mib_for_ram};

    #[test]
    fn cache_defaults_follow_physical_ram() {
        for (gib, expected) in [
            (0, 256),
            (6, 256),
            (8, 384),
            (10, 384),
            (16, 512),
            (20, 512),
            (32, 1024),
            (64, 1024),
        ] {
            assert_eq!(default_cache_mib_for_ram(gib * GIB), expected);
            assert!(CACHE_OPTIONS.contains(&(expected as usize)));
        }
    }

    #[test]
    fn legacy_defaults_upgrade_once_and_preserve_explicit_choices() {
        for schema in [0, 1] {
            for (ram, cores, budget, workers) in [
                (8, 2, 256, Some(2)),
                (10, 4, 256, None),
                (16, 4, 512, None),
                (64, 8, 1024, None),
            ] {
                let mut cfg: AppSettings = serde_json::from_value(serde_json::json!({
                    "layout_schema": schema, "preview_cache_mib":256, "render_workers":2
                }))
                .unwrap();
                cfg.migrate_layout(ram * GIB, cores);
                assert_eq!(
                    (cfg.layout_schema, cfg.budget, cfg.render_workers),
                    (2, budget, workers)
                );
                assert_eq!(
                    serde_json::to_value(&cfg).unwrap()["render_workers"],
                    serde_json::json!(workers)
                );
                cfg.budget = 256;
                cfg.render_workers = Some(2);
                cfg.migrate_layout(64 * GIB, 8);
                assert_eq!((cfg.budget, cfg.render_workers), (256, Some(2)));
            }
        }
    }
}
