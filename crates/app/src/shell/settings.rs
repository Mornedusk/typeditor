mod catalog;
mod runtime;
#[cfg(test)]
mod tests;
mod ui;

use super::*;
use catalog::Catalog;
pub(super) use catalog::Label;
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

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Category {
    #[default]
    General,
    Editor,
    Compiler,
    Preview,
    Agent,
    Shortcuts,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum EditField {
    #[default]
    None,
    Primary,
    Fallback,
    AgentCommand,
    Delay,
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

#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Backend {
    #[default]
    Codex,
    Agy,
    Dsh,
    OpenCode,
    ClaudeCode,
    CustomAcp,
}
#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Effort {
    Low,
    #[default]
    Medium,
    High,
    XHigh,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
struct AgentSettings {
    backend: Backend,
    reasoning_effort: Effort,
    fast: bool,
    implicit_selection: bool,
    command: String,
    context_kib: usize,
}
impl Default for AgentSettings {
    fn default() -> Self {
        Self {
            backend: Backend::default(),
            reasoning_effort: Effort::default(),
            fast: false,
            implicit_selection: true,
            command: String::new(),
            context_kib: 32,
        }
    }
}

/// User preferences only. Runtime state (including the open category and the
/// parsed translation tables) is never part of the persisted settings file.
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct AppSettings {
    pub light: bool,
    pub english: bool,
    #[serde(rename = "locale_json")]
    pub json: Option<String>,
    #[serde(rename = "sidebar_pinned")]
    pub pinned: bool,
    pub assistant_width: f32,
    agent: AgentSettings,
    #[serde(skip)]
    pub system_fonts: Arc<[String]>,
    primary_font: String,
    fallback_fonts: Vec<String>,
    font_size_px: u8,
    line_height: f32,
    ligatures: bool,
    soft_wrap: bool,
    minimap_enabled: bool,
    inline_math_mode: InlineMathMode,
    inline_refs_citations: bool,
    inline_footnotes: bool,
    image_hover_preview: bool,
    tab_width: usize,
    #[serde(rename = "format_on_save")]
    pub format: bool,
    compile_mode: CompileMode,
    debounce_ms: Option<u64>,
    font_paths: Vec<PathBuf>,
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
    render_workers: usize,
    pub hud_details: bool,
    pub recent: Vec<PathBuf>,
    pub workspace_mains: std::collections::BTreeMap<String, String>,
    #[serde(skip)]
    category: Category,
    #[serde(skip)]
    editing: EditField,
    #[serde(skip)]
    invalid: bool,
    #[serde(skip)]
    translations: Option<Arc<(Catalog, I18nBundle)>>,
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
            light: false,
            english: false,
            json: None,
            pinned: true,
            assistant_width: 340.,
            agent: AgentSettings::default(),
            system_fonts: Arc::default(),
            primary_font: MONO.into(),
            fallback_fonts,
            font_size_px: 14,
            line_height: 1.57,
            ligatures: false,
            soft_wrap: true,
            minimap_enabled: true,
            inline_math_mode: InlineMathMode::All,
            inline_refs_citations: true,
            inline_footnotes: true,
            image_hover_preview: true,
            tab_width: 4,
            format: false,
            compile_mode: CompileMode::Live,
            debounce_ms: None,
            font_paths: vec![],
            scan_system_fonts: true,
            package_cache_path: None,
            pdf_standard: Standard::Pdf17,
            png_dpi: 144,
            click_only: false,
            dark_paper: false,
            default_zoom: Zoom::FitWidth,
            reduce: false,
            budget: 256,
            render_workers: 2,
            hud_details: true,
            recent: vec![],
            workspace_mains: Default::default(),
            category: Category::General,
            editing: EditField::None,
            invalid: false,
            translations: None,
        }
    }
}
fn path() -> Option<PathBuf> {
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
    pub fn remember_main(&mut self, root: &Path, main: &Path) {
        // VFS has canonicalized the root and verified main is relative.
        if project::is_typ(main)
            && let (Some(key), Some(entry)) = (root.to_str(), main.to_str())
        {
            self.workspace_mains
                .insert(key.to_owned(), entry.to_owned());
        }
    }
    pub fn show_shortcuts(&mut self) {
        self.category = Category::Shortcuts;
    }
    fn normalize(&mut self) {
        self.assistant_width = self.assistant_width.clamp(260., 620.);
        if ![16, 32, 64, 128].contains(&self.agent.context_kib) {
            self.agent.context_kib = 32
        }
        if self.agent.command.len() > 4096 || self.agent.command.chars().any(char::is_control) {
            self.agent.command.clear();
        }
        if ![192, 256, 384].contains(&self.budget) {
            self.budget = 256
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
        self.render_workers = self.render_workers.clamp(*workers.start(), *workers.end());
        self.font_paths.retain(|p| p.is_absolute());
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
    }
    pub fn load() -> Self {
        let mut s: Self = path()
            .and_then(|p| fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        s.normalize();
        if let Some(json) = s.json.take() {
            let _ = s.install_locale(json);
        }
        s
    }
    fn install_locale(
        &mut self,
        json: String,
    ) -> Result<(), typeditor_theme::contracts::CatalogError> {
        let catalog = Catalog::parse(&json, self.locale())?;
        self.translations = Some(Arc::new(catalog));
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
    pub fn bundle(&self) -> I18nBundle {
        if self.json.is_some()
            && let Some(catalog) = &self.translations
        {
            return catalog.1.clone();
        }
        I18nBundle::builtin(self.locale())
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
        static SERIAL: AtomicU64 = AtomicU64::new(0);
        static WRITER: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
        let Some(path) = path() else { return };
        let serial = SERIAL.fetch_add(1, Ordering::SeqCst) + 1;
        let snapshot = self.clone();
        cx.background_spawn(async move {
            let _lock = WRITER.lock();
            if SERIAL.load(Ordering::SeqCst) == serial
                && let Err(e) = snapshot.write(&path, serial)
            {
                tracing::warn!("{e}")
            }
        })
        .detach()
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
