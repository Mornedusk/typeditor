use super::*;

// Rows are indexed before layout. Search and the property sheet consume the
// same titles, hints, section order and live capability list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Check {
    Motion,
    Pair,
    Service,
    Harness,
    FontPath,
    Ligatures,
    Wrap,
    Minimap,
    Inlay,
    Parameters,
    Types,
    AutoSave,
    Format,
    References,
    Footnotes,
    Images,
    SystemFonts,
    Spread,
    Paper,
    Hud,
    Selection,
    BibAuthors,
    BibVenueYear,
    BibTags,
    BibDoiUrl,
    BibAbstract,
    BibCitedBadge,
    BibStripPrivateFields,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Field {
    Language,
    Theme,
    Sidebar,
    Primary,
    Fallback,
    Typography,
    Tab,
    Math,
    MinimapWidth,
    Typst,
    Tinymist,
    Typstyle,
    Trigger,
    Delay,
    Fonts,
    Cache,
    Pdf,
    Png,
    Sync,
    Zoom,
    Resources,
    Profiles,
    ApprovalMode,
    Detection,
    Name,
    Command,
    Directory,
    Args,
    Protocol,
    Model,
    Reasoning,
    Mode,
    Live(usize),
    Check(Check),
    Shortcut(usize),
    BibView,
    BibSort,
    BibTagPresets,
}
impl Field {
    pub(super) fn parent(self) -> Option<Check> {
        match self {
            Self::MinimapWidth => Some(Check::Minimap),
            Self::Check(Check::Parameters | Check::Types) => Some(Check::Inlay),
            _ => None,
        }
    }
}
pub(super) struct Entry {
    pub page: Category,
    pub section: Option<K>,
    pub field: Field,
    pub title: String,
    pub hint: String,
    pub aliases: String,
}

impl Workbench {
    pub(super) fn settings_catalog(&self) -> Vec<Entry> {
        use Category::*;
        use Field as F;
        let c = &self.settings;
        let t = |k| self.t(k);
        let mut rows = Vec::new();
        let mut group = |page, section, items: &[(Field, String, K, &str)]| {
            rows.extend(items.iter().map(|(field, title, hint, aliases)| Entry {
                page,
                section: Some(section),
                field: *field,
                title: title.clone(),
                hint: t(*hint),
                aliases: (*aliases).into(),
            }));
        };
        group(
            General,
            K::Themes,
            &[(
                F::Theme,
                t(K::Appearance),
                K::ThemeHint,
                "theme light dark 深色 浅色",
            )],
        );
        group(
            Interface,
            K::Interface,
            &[
                (
                    F::Language,
                    t(K::Language),
                    K::LanguageHint,
                    "language locale json 中文 English",
                ),
                (
                    F::Sidebar,
                    t(K::SidebarDefault),
                    K::SidebarHint,
                    "sidebar dock float",
                ),
            ],
        );
        group(
            General,
            K::Animations,
            &[(
                F::Check(Check::Motion),
                t(K::ReduceMotion),
                K::MotionHint,
                "motion animation",
            )],
        );
        group(
            Typography,
            K::FontGroup,
            &[
                (
                    F::Primary,
                    t(K::PrimaryFont),
                    K::FontHint,
                    "font latin 字体 拉丁",
                ),
                (
                    F::Fallback,
                    t(K::FallbackFonts),
                    K::FontPriority,
                    "fallback font cjk 中日韩",
                ),
                (
                    F::Typography,
                    t(K::FontSize),
                    K::SizeHint,
                    &format!(
                        "font size line height 行高 倍率 {} {}",
                        t(K::LineHeight),
                        t(K::LeadingHint)
                    ),
                ),
                (
                    F::Check(Check::Ligatures),
                    t(K::Ligatures),
                    K::LigatureHint,
                    "ligatures",
                ),
            ],
        );
        group(
            Editor,
            K::EditorBehavior,
            &[
                (
                    F::Check(Check::Wrap),
                    t(K::WordWrap),
                    K::WrapHint,
                    "word wrap",
                ),
                (
                    F::Check(Check::Pair),
                    t(K::Pair),
                    K::PairHint,
                    "auto pair brackets $|$",
                ),
                (
                    F::Check(Check::Minimap),
                    t(K::Minimap),
                    K::MinimapHint,
                    "minimap",
                ),
                (
                    F::MinimapWidth,
                    t(K::MinimapWidth),
                    K::MinimapWidthHint,
                    "minimap width",
                ),
                (F::Tab, t(K::TabWidth), K::TabHint, "tab indent 缩进"),
            ],
        );
        group(
            Hints,
            K::InlineHints,
            &[
                (
                    F::Check(Check::Inlay),
                    t(K::InlayHints),
                    K::InlayHint,
                    "inlay hints",
                ),
                (
                    F::Check(Check::Parameters),
                    t(K::InlayParameterHints),
                    K::ParamHint,
                    "parameter hints",
                ),
                (
                    F::Check(Check::Types),
                    t(K::InlayTypeHints),
                    K::TypeHint,
                    "type hints",
                ),
            ],
        );
        group(
            Editor,
            K::SaveGroup,
            &[
                (
                    F::Check(Check::AutoSave),
                    t(K::AutoSave),
                    K::AutoSaveHint,
                    "autosave",
                ),
                (
                    F::Check(Check::Format),
                    t(K::FormatOnSave),
                    K::FormatHint,
                    "format typstyle",
                ),
            ],
        );
        group(
            Hints,
            K::InlineRendering,
            &[
                (F::Math, t(K::MathRendering), K::MathHint, "math 数学"),
                (
                    F::Check(Check::References),
                    t(K::InlineReferences),
                    K::RefHint,
                    "references citation bib",
                ),
                (
                    F::Check(Check::Footnotes),
                    t(K::InlineFootnotes),
                    K::FootnoteHint,
                    "footnote",
                ),
                (
                    F::Check(Check::Images),
                    t(K::ImageHover),
                    K::ImageHint,
                    "image hover",
                ),
            ],
        );
        group(
            Compiler,
            K::Tools,
            &[
                (F::Typst, "Typst".into(), K::CreditTypst, "typst engine"),
                (
                    F::Typstyle,
                    "typstyle".into(),
                    K::CreditTypstyle,
                    "formatter",
                ),
                (
                    F::Check(Check::Service),
                    t(K::Service),
                    K::ServiceHint,
                    "lsp",
                ),
                (
                    F::Tinymist,
                    "Tinymist LSP".into(),
                    K::Override,
                    &format!("tinymist override path restart {}", t(K::Restart)),
                ),
            ],
        );
        group(
            Compiler,
            K::CompilerGroup,
            &[
                (
                    F::Trigger,
                    t(K::CompileMode),
                    K::CompileHint,
                    "compile live watch manual",
                ),
                (
                    F::Delay,
                    t(K::Debounce),
                    K::DelayHint,
                    "debounce delay ewma",
                ),
            ],
        );
        group(
            Sources,
            K::SourcesGroup,
            &[
                (F::Fonts, t(K::FontPaths), K::FontsHint, "font paths"),
                (
                    F::Check(Check::SystemFonts),
                    t(K::SystemFonts),
                    K::ScanHint,
                    "system fonts",
                ),
                (F::Cache, t(K::PackageCache), K::CacheHint, "package cache"),
            ],
        );
        group(
            Bibliography,
            K::BibDisplay,
            &[
                (
                    F::BibView,
                    t(K::BibDefaultView),
                    K::BibViewHint,
                    "bibtex entries source 条目 源码",
                ),
                (
                    F::BibSort,
                    t(K::BibDefaultSort),
                    K::BibSortHint,
                    "sort order year author title citations 排序 年份 作者 标题 引用",
                ),
                (
                    F::Check(Check::BibAuthors),
                    t(K::BibAuthors),
                    K::BibAuthorsHint,
                    "authors 作者",
                ),
                (
                    F::Check(Check::BibVenueYear),
                    t(K::BibVenueYear),
                    K::BibVenueYearHint,
                    "venue journal conference year 期刊 会议 年份",
                ),
                (
                    F::Check(Check::BibTags),
                    t(K::BibTags),
                    K::BibTagsHint,
                    "tags keywords 标签 关键词",
                ),
                (
                    F::Check(Check::BibDoiUrl),
                    t(K::BibDoiUrl),
                    K::BibDoiUrlHint,
                    "doi url links 链接",
                ),
                (
                    F::Check(Check::BibAbstract),
                    t(K::BibAbstract),
                    K::BibAbstractHint,
                    "abstract 摘要",
                ),
                (
                    F::Check(Check::BibCitedBadge),
                    t(K::BibCitedBadge),
                    K::BibCitedBadgeHint,
                    "cited badge count 引用次数 徽标",
                ),
            ],
        );
        group(
            Bibliography,
            K::BibEditing,
            &[(
                F::BibTagPresets,
                t(K::BibTagPresets),
                K::BibTagPresetsHint,
                "tags presets keywords 标签 预设 关键词",
            )],
        );
        group(
            Bibliography,
            K::BibExportSlim,
            &[(
                F::Check(Check::BibStripPrivateFields),
                t(K::BibStripPrivateFields),
                K::BibStripPrivateFieldsHint,
                "export strip private fields 导出 移除 私有字段",
            )],
        );
        group(
            Preview,
            K::ExportGroup,
            &[
                (F::Pdf, t(K::DefaultPdf), K::PdfHint, "pdf"),
                (F::Png, t(K::DefaultDpi), K::PngHint, "png dpi"),
            ],
        );
        group(
            Preview,
            K::PreviewGroup,
            &[
                (F::Sync, t(K::SyncLockDefault), K::SyncHint, "sync lock"),
                (F::Zoom, t(K::DefaultZoom), K::ZoomHint, "zoom"),
                (
                    F::Check(Check::Spread),
                    t(K::TwoPageSpread),
                    K::SpreadHint,
                    "spread",
                ),
                (
                    F::Check(Check::Paper),
                    t(K::ToggleDarkPaper),
                    K::PaperHint,
                    "dark paper",
                ),
            ],
        );
        group(
            Preview,
            K::PerformanceGroup,
            &[
                (
                    F::Resources,
                    t(K::CacheBudget),
                    K::MemoryHint,
                    &format!(
                        "cache render workers threads 线程 {} {}",
                        t(K::RasterThreads),
                        t(K::WorkerHint)
                    ),
                ),
                (F::Check(Check::Hud), t(K::DetailedHud), K::HudHint, "hud"),
            ],
        );
        if c.agent.detail().and_then(harnesses::capabilities).is_some() {
            group(
                Agent,
                K::ConnectionGroup,
                &[
                    (F::Name, t(K::HarnessName), K::NameHint, "display name"),
                    (
                        F::Protocol,
                        t(K::HarnessProtocol),
                        K::ProtocolHint,
                        "protocol acp json rpc",
                    ),
                    (
                        F::Command,
                        t(K::HarnessExecutablePath),
                        K::PathHint,
                        "executable command",
                    ),
                    (
                        F::Directory,
                        t(K::HarnessWorkDir),
                        K::PathHint,
                        "working directory cwd",
                    ),
                    (F::Args, t(K::HarnessArgs), K::ArgsHint, "args arguments"),
                    (
                        F::Check(Check::Harness),
                        t(K::Enabled),
                        K::AgentBackend,
                        "enable",
                    ),
                    (
                        F::Detection,
                        t(K::HarnessAutoDetect),
                        K::HarnessReset,
                        "detected version reset",
                    ),
                ],
            );
            if self.live.connected() && c.agent.detail_id() == c.agent.active {
                for (i, o) in self
                    .live
                    .snapshot
                    .options
                    .iter()
                    .enumerate()
                    .filter(|(_, o)| !o.choices.is_empty())
                {
                    group(
                        Agent,
                        K::SessionGroup,
                        &[(
                            F::Live(i),
                            super::super::chat::ai_text::config_name(&self.tr, &o.name).to_owned(),
                            K::OptionDefault,
                            &o.id,
                        )],
                    );
                }
            } else {
                group(
                    Agent,
                    K::SessionGroup,
                    &[
                        (F::Model, t(K::HarnessModel), K::ModelHint, "model"),
                        (
                            F::Reasoning,
                            t(K::Reasoning),
                            K::OptionDefault,
                            "reasoning effort",
                        ),
                        (F::Mode, t(K::ExecutionMode), K::OptionDefault, "mode"),
                    ],
                );
            }
        }
        group(
            Agent,
            K::ContextGroup,
            &[(
                F::Check(Check::Selection),
                t(K::AutoSelection),
                K::AutoHint,
                "selection context",
            )],
        );
        let profiles = c
            .profiles()
            .iter()
            .map(|p| p.display_name.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let first = rows
            .iter()
            .position(|r| r.page == Agent)
            .unwrap_or(rows.len());
        rows.insert(
            first,
            Entry {
                page: Agent,
                section: None,
                field: F::Profiles,
                title: t(K::AgentBackend),
                hint: t(K::HarnessAutoDetect),
                aliases: format!(
                    "harness {profiles} {} {} {}",
                    t(K::HarnessAdd),
                    t(K::HarnessReset),
                    t(K::HarnessDelete)
                ),
            },
        );
        rows.insert(
            first + 1,
            Entry {
                page: Agent,
                section: None,
                field: F::ApprovalMode,
                title: t(K::AiApprovalMode),
                hint: t(K::AiApprovalMode),
                aliases: "approval 权限".into(),
            },
        );
        for section in [
            K::MenuFile,
            K::MenuEdit,
            K::MenuView,
            K::MenuGo,
            K::MenuBuild,
        ] {
            for (i, &(key, binding)) in dialogs::SHORTCUTS.iter().enumerate() {
                let group = match key {
                    K::NewFile | K::OpenFile | K::Save | K::Close | K::ExportPdf => K::MenuFile,
                    K::FormatDocument | K::InsertSymbol => K::MenuEdit,
                    K::ToggleSidebar
                    | K::SidebarFiles
                    | K::SidebarOutline
                    | K::ToggleDrawer
                    | K::DrawerProblems => K::MenuView,
                    K::Compile | K::StopCompile => K::MenuBuild,
                    _ => K::MenuGo,
                };
                if section == group {
                    rows.push(Entry {
                        page: Shortcuts,
                        section: Some(group),
                        field: F::Shortcut(i),
                        title: t(key),
                        hint: binding.into(),
                        aliases: format!("shortcut keybinding {key:?}"),
                    });
                }
            }
        }
        rows
    }
}
