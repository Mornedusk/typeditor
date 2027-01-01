//! Stable JSON keys use the Rust variant names. A locale file is a flat
//! string map, for example {"LayoutSplit":"Split","Pages":"{current} of {total}"}.
//! UI code holds a Translator. Replacing the bundle requires no UI changes.

use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::Arc};
use thiserror::Error;

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub enum Locale {
    #[default]
    ZhCn,
    EnUs,
    Custom(String),
}

impl Locale {
    pub fn tag(&self) -> &str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::EnUs => "en-US",
            Self::Custom(tag) => tag,
        }
    }
}

// A missing translation is a compile error. The tokens module can extend
// locale discovery and load user overrides without managing a parallel key list.
macro_rules! catalog {
    ($($key:ident => ($zh:literal, $en:literal),)+) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum TextKey { $($key,)+ }

        impl TextKey {
            pub const ALL: &'static [Self] = &[$(Self::$key,)+];
            pub const fn zh_cn(self) -> &'static str {
                match self { $(Self::$key => $zh,)+ }
            }

            pub const fn en_us(self) -> &'static str {
                match self { $(Self::$key => $en,)+ }
            }
        }
    };
}

catalog! {
    AppName => ("Typeditor", "Typeditor"),
    LayoutSplit => ("分栏", "Split"),
    LayoutWrite => ("专注写作", "Focus Write"),
    LayoutReview => ("审阅", "Review"),
    Close => ("关闭", "Close"),
    CloseTab => ("关闭标签页", "Close Tab"),
    CloseOthers => ("关闭其他标签页", "Close Other Tabs"),
    CloseAll => ("全部关闭", "Close all"),
    NewFile => ("新建文件", "New File"),
    NewFolder => ("新建文件夹", "New Folder"),
    Open => ("打开", "Open"),
    OpenFile => ("打开文件", "Open File"),
    OpenFolder => ("打开文件夹", "Open Folder"),
    Save => ("保存", "Save"),
    SaveAs => ("另存为", "Save As"),
    Unsaved => ("尚未保存", "Unsaved"),
    SaveChanges => ("是否保存更改？", "Save changes?"),
    Discard => ("放弃更改", "Discard Changes"),
    Undo => ("撤销", "Undo"),
    Redo => ("重做", "Redo"),
    Cut => ("剪切", "Cut"),
    Copy => ("复制", "Copy"),
    CopyCode => ("复制代码", "Copy code"),
    Copied => ("已复制", "Copied"),
    Paste => ("粘贴", "Paste"),
    SelectAll => ("全选", "Select All"),
    Settings => ("设置", "Settings"),
    Language => ("界面语言", "Interface Language"),
    LanguageZhCn => ("简体中文", "Simplified Chinese"),
    LanguageEnUs => ("English", "English"),
    Appearance => ("外观主题", "Appearance"),
    FontSize => ("字号", "Font Size"),
    Shortcuts => ("常用快捷键", "Keyboard Shortcuts"),
    HarnessAutoDetect => ("重新检测", "Detect again"),
    HarnessAdd => ("新增 Harness", "Add harness"),
    HarnessDelete => ("删除", "Delete"),
    HarnessExecutablePath => ("可执行文件路径", "Executable path"),
    HarnessWorkDir => ("工作目录", "Working directory"),
    HarnessDetected => ("已检测到", "Detected"),
    HarnessNotFound => ("未检测到", "Not detected"),
    Browse => ("浏览…", "Browse…"),
    AddArg => ("添加参数", "Add argument"),
    RemoveArg => ("移除参数", "Remove argument"),
    NewChat => ("新对话", "New chat"),
    SessionHistory => ("历史会话", "Session history"),
    SlashCommands => ("斜杠命令与技能", "Slash commands"),
    QuoteReply => ("引用", "Quote"),
    AddComment => ("添加评论", "Add comment"),
    SubmitComments => ("提交评论", "Submit comments"),
    ContextUsage => ("上下文占用", "Context usage"),
    ExecutionMode => ("执行模式", "Execution mode"),
    AddToChat => ("添加到对话", "Add to chat"),
    DropFilesToReference => ("拖入文件以引用", "Drop files to reference"),
    Send => ("发送", "Send"),
    StopGenerating => ("停止", "Stop generating"),
    ThemeDark => ("深色", "Dark"),
    ThemeLight => ("浅色", "Light"),
    SwitchTheme => ("切换主题", "Switch Theme"),
    ReduceMotion => ("减少动态效果", "Reduce Motion"),
    Confirm => ("确认", "Confirm"),
    Cancel => ("取消", "Cancel"),
    AcceptHunk => ("接受", "Accept"),
    RejectHunk => ("拒绝", "Reject"),
    Refresh => ("刷新", "Refresh"),
    Search => ("搜索", "Search"),
    NoResults => ("没有匹配结果", "No matches"),
    ShowMore => ("加载更多", "Load More"),
    ToggleSidebar => ("收起或展开侧栏", "Toggle Sidebar"),
    PinSidebar => ("固定", "Pin"),
    UnpinSidebar => ("取消固定", "Unpin"),
    SidebarFiles => ("文件", "Files"),
    SidebarSearch => ("搜索", "Search"),
    SearchInFiles => ("在文件中搜索", "Search in Files"),
    ReplaceInFiles => ("在文件中替换", "Replace in Files"),
    MatchCase => ("区分大小写", "Match Case"),
    WholeWord => ("全字匹配", "Match Whole Word"),
    UseRegex => ("使用正则表达式", "Use Regular Expression"),
    PreserveCase => ("保留大小写", "Preserve Case"),
    FilesToInclude => ("要包含的文件", "Files to Include"),
    FilesToExclude => ("要排除的文件", "Files to Exclude"),
    IncludeGlobExample => ("例如 *.typ, chapters/**", "e.g. *.typ, chapters/**"),
    ExcludeGlobExample => ("例如 *.pdf, build/**", "e.g. *.pdf, build/**"),
    UseIgnoreFiles => ("使用排除设置和忽略文件 (.gitignore)", "Use Exclude Settings and Ignore Files (.gitignore)"),
    OnlyOpenEditors => ("仅在打开的编辑器中搜索", "Search Only in Open Editors"),
    ToggleTreeList => ("切换树形与列表视图", "Toggle Tree/List View"),
    ReplaceAll => ("全部替换", "Replace All"),
    ClearSearch => ("清除搜索结果", "Clear Search Results"),
    NoSearchResults => ("未找到匹配项", "No results found"),
    SidebarOutline => ("大纲", "Outline"),
    SidebarPackages => ("宏包", "Packages"),
    SidebarSymbols => ("符号", "Symbols"),
    FilterFiles => ("筛选文件", "Filter files"),
    ScopeMainDag => ("主文档依赖", "Main document dependencies"),
    ScopeProjectFiles => ("项目文件", "Project files"),
    LocateCurrentFile => ("定位当前文件", "Locate current file"),
    SearchOutline => ("搜索标题或标签", "Search headings or labels"),
    SearchPackages => ("搜索宏包", "Search packages"),
    SearchSymbols => ("搜索符号或名称", "Search symbols or names"),
    SetMainEntry => ("设为主入口", "Set as Main File"),
    SetAsMainEntry => ("设为主入口", "Set as main entry"),
    SwitchMainEntry => ("切换主入口", "Switch Main File"),
    MainEntry => ("主入口", "Main File"),
    Dependency => ("编译依赖", "Build dependency"),
    ToggleFolder => ("展开或折叠", "Expand or Collapse"),
    CopyPath => ("复制路径", "Copy Path"),
    CopyRelativePath => ("复制相对路径", "Copy Relative Path"),
    RevealInFileManager => ("在文件管理器中显示", "Reveal in File Manager"),
    CollapseAll => ("全部折叠", "Collapse All"),
    ExpandAll => ("全部展开", "Expand All"),
    CollapseToLevel => ("折叠至第 {level} 级标题", "Collapse to Heading Level {level}"),
    OutlineHeadings => ("标题", "Headings"),
    OutlineFigures => ("图", "Figures"),
    OutlineTables => ("表", "Tables"),
    OutlineEquations => ("公式", "Equations"),
    OutlineLabels => ("标签", "Labels"),
    FootnoteMarker => ("[注{number}]", "[Note {number}]"),
    InsertHeading => ("插入一级标题", "Insert Level 1 Heading"),
    CachedPackages => ("已缓存", "Cached"),
    PackageRegistry => ("在线宏包", "Online Packages"),
    PackageVersion => ("选择版本", "Choose Version"),
    CopyImport => ("复制导入语句", "Copy Import"),
    InsertImport => ("插入导入语句", "Insert Import"),
    DownloadRequired => ("需联网下载", "Download required"),
    Offline => ("离线", "Offline"),
    CopySymbol => ("复制符号", "Copy Symbol"),
    InsertSymbol => ("插入符号", "Insert Symbol"),
    Editor => ("编辑器", "Editor"),
    WordWrap => ("自动换行", "Word Wrap"),
    ToggleInlineMath => ("切换行内矢量公式", "Toggle Inline Math"),
    ToggleMinimap => ("切换缩略图", "Toggle Minimap"),
    InlayHints => ("内联提示", "Inlay hints"),
    InlayParameterHints => ("参数名提示", "Parameter name hints"),
    InlayTypeHints => ("推断类型提示", "Inferred type hints"),
    GoToLine => ("跳转到行", "Go to Line"),
    FormatDocument => ("格式化文档", "Format Document"),
    FormatOnSave => ("保存时格式化", "Format on Save"),
    FormatFailed => ("格式化失败，已保留原文", "Formatting failed. The original text was kept."),
    FormatStale => ("文档已更改，请重新格式化", "The document changed. Format it again."),
    CurrentDiagnostic => ("查看当前诊断", "Show Current Diagnostic"),
    Preview => ("实时预览", "Live Preview"),
    TogglePreview => ("显示或隐藏预览", "Toggle Preview"),
    PreviousPage => ("上一页", "Previous Page"),
    NextPage => ("下一页", "Next Page"),
    JumpToPage => ("跳转到页", "Jump to Page"),
    JumpToSource => ("跳转到源码", "Jump to Source"),
    JumpToPreview => ("跳转到预览", "Jump to Preview"),
    Pages => ("{current} / {total}", "{current} / {total}"),
    TotalPages => ("共 {total} 页", "Pages: {total}"),
    InvalidPage => ("页码超出范围", "Page number out of range"),
    Zoom => ("缩放", "Zoom"),
    ZoomIn => ("放大", "Zoom In"),
    ZoomOut => ("缩小", "Zoom Out"),
    ResetZoom => ("重置缩放", "Reset Zoom"),
    FitWidth => ("适合宽度", "Fit Width"),
    FitPage => ("整页", "Fit Page"),
    TwoPageSpread => ("双页并排", "Two-Page Spread"),
    Thumbnails => ("缩略图", "Thumbnails"),
    SyncLockDefault => ("同步锁默认模式", "Default Sync Mode"),
    FollowCursor => ("跟随光标", "Follow Cursor"),
    ResumeFollowing => ("恢复跟随", "Resume Following"),
    ClickOnly => ("仅点击跳转", "Click to Jump"),
    DarkPaper => ("深色纸张", "Dark Paper"),
    ToggleDarkPaper => ("切换深色纸张", "Toggle Dark Paper"),
    LowResolution => ("低清预览", "Low-resolution preview"),
    WaitingForLayout => ("等待排版更新", "Waiting for layout update"),
    Typesetting => ("正在排版", "Typesetting"),
    LastSuccess => ("上次成功", "Last Successful Build"),
    OpenExternalLink => ("打开外部链接", "Open External Link"),
    ToggleDrawer => ("收起或展开底部面板", "Toggle Bottom Panel"),
    CloseDrawer => ("关闭底部面板", "Close Bottom Panel"),
    DrawerProblems => ("问题", "Problems"),
    DrawerBuildLog => ("构建日志", "Build Log"),
    ViewProblems => ("查看问题", "View Problems"),
    Project => ("项目", "Project"),
    Error => ("错误", "Error"),
    Hint => ("提示", "Hint"),
    Errors => ("{count} 个错误", "Errors: {count}"),
    NoProblems => ("当前版本无问题", "No problems in this version"),
    ClearLog => ("清空日志", "Clear Log"),
    WaitingForBuild => ("等待编译更新", "Waiting for build update"),
    Compile => ("编译", "Compile"),
    StopCompile => ("停止编译", "Stop"),
    Compiling => ("正在编译", "Compiling"),
    CompileFailed => ("编译失败", "Compilation failed"),
    CompileMs => ("编译耗时 {ms} 毫秒", "Compiled in {ms} ms"),
    BuildVersion => ("构建版本", "Build Version"),
    SourceVersion => ("源码版本", "Source Version"),
    CursorPosition => ("第 {line} 行，第 {col} 列", "Ln {line}, Col {col}"),
    Markup => ("标记", "Markup"),
    Math => ("数学", "Math"),
    Code => ("代码", "Code"),
    Performance => ("性能概览", "Performance"),
    ResidentMemory => ("常驻内存", "Resident Memory"),
    ColdCompile => ("首次编译", "Initial Build"),
    IncrementalCompile => ("增量编译", "Incremental Build"),
    PreviewCache => ("预览缓存", "Preview Cache"),
    CacheBudget => ("预览缓存预算", "Preview Cache Budget"),
    Enabled => ("已启用", "Enabled"),
    Disabled => ("已禁用", "Disabled"),
    LastEviction => ("最近一次驱逐", "Last Eviction"),
    Unmeasured => ("—", "—"),
    CommandPalette => ("命令面板", "Command Palette"),
    QuickOpen => ("快速打开文件", "Quick Open"),
    CommandSearch => ("搜索文件、标题、标签或命令", "Search files, headings, labels, or commands"),
    Commands => ("命令", "Commands"),
    Indexing => ("正在建立索引", "Indexing"),
    Export => ("导出", "Export"),
    ExportPdf => ("导出 PDF", "Export PDF"),
    ExportPng => ("导出 PNG", "Export PNG"),
    ExportSvg => ("导出 SVG", "Export SVG"),
    ExportFormat => ("格式", "Format"),
    PdfStandard => ("PDF 标准", "PDF Standard"),
    StandardPdf => ("普通 PDF", "Standard PDF"),
    PdfComplianceFailed => ("文档不符合所选 PDF 标准", "The document does not meet the selected PDF standard."),
    Resolution => ("分辨率", "Resolution"),
    AllPages => ("全部 {total} 页", "All Pages ({total})"),
    CurrentPage => ("当前页", "Current Page"),
    PageRange => ("页码范围", "Page Range"),
    PageRangeExample => ("例如 1-50", "e.g. 1-50"),
    InvalidRange => ("请输入有效的页码或页码范围", "Enter a valid page number or range."),
    ReversedRange => ("起始页不能大于结束页", "The first page cannot come after the last page."),
    ChooseLocation => ("选择位置", "Choose Location"),
    OutputCount => ("将生成 {count} 个文件", "Files to create: {count}"),
    ConfirmOverwrite => ("目标文件已存在，是否覆盖？", "The destination file already exists. Overwrite it?"),
    Overwrite => ("覆盖", "Overwrite"),
    ExportLastSuccess => ("导出上次成功版本", "Export Last Successful Build"),
    ConfirmOldVersion => ("请核对上次成功版本的时间和页数", "Check the time and page count of the last successful build."),
    ReconfirmExport => ("源码版本已更改，请重新确认导出", "The source changed. Confirm the export again."),
    ExportProgress => ("导出 {current} / {total}", "Exporting {current} / {total}"),
    ExportWaiting => ("正在等待目标版本编译完成", "Waiting for the selected version to compile"),
    ExportWriting => ("正在写入文件", "Writing files"),
    ExportComplete => ("导出完成", "Export complete"),
    ExportFailed => ("导出失败", "Export failed"),
    CancelExport => ("取消导出", "Cancel Export"),
    ExportCancelled => ("已取消导出，已写入 {count} 个文件", "Export canceled. Files written: {count}"),
    OpenOutputFolder => ("打开输出文件夹", "Open Output Folder"),
    Welcome => ("欢迎使用 Typeditor", "Welcome to Typeditor"),
    WelcomeProjects => ("项目", "Projects"),
    WelcomeTemplates => ("模板", "Templates"),
    WelcomeCustomize => ("个性化", "Customize"),
    SearchProjects => ("搜索项目", "Search projects"),
    NewTypstProject => ("新建 Typst 项目", "New Typst project"),
    NewFromTemplate => ("从模板新建", "New from Template"),
    AcademicPaper => ("学术论文", "Academic Paper"),
    Book3000 => ("三千页书稿", "3,000-Page Book"),
    Resume => ("简历", "Résumé"),
    Slides => ("演示文稿", "Slides"),
    RemoveRecent => ("从列表中移除", "Remove from List"),
    CreateMain => ("创建 main.typ", "Create main.typ"),
    MissingEntry => ("主入口文件不存在", "Main file missing"),
    ReselectEntry => ("重新选择主入口", "Choose Another Main File"),
    WorkspaceChanged => ("工作区文件已变更，已取消跨文件修改", "Workspace files changed; edit cancelled"),
    FileChanged => ("文件已在外部更改", "The file changed on disk."),
    ReloadDisk => ("重新加载磁盘版本", "Reload from Disk"),
    OpenFailed => ("打开失败", "Could not open file"),
    SaveFailed => ("保存失败", "Could not save file"),
    MemoryPressure => ("内存不足，已暂停编译和导出", "Low memory. Compilation and export are paused."),
    MemoryPaused => ("内存不足，已暂停编译和导出", "Low memory — compilation and export paused"),
    RetryCompile => ("立即重试编译", "Retry compile now"),
    CompileDeferred => ("等待保存或手动编译", "Waiting for save or manual compile"),
    PreviewUnavailable => ("暂时无法显示预览", "Preview temporarily unavailable"),
    TooltipSync => ("跟随编辑器光标定位预览", "Scroll the preview to follow the editor cursor"),
    TooltipDarkPaper => ("仅改变预览纸色，导出保留原色", "Change preview paper only. Exports keep the original colors."),
    TooltipExport => ("选择格式、页码范围和保存位置", "Choose a format, page range, and destination"),
    UiFrameTime => ("界面帧耗时", "UI frame"),
    LastCompile => ("上次编译", "Last compile"),
    TooltipPerformance => ("查看编译、绘制和内存占用", "View build time, rendering time, and memory use"),
}

pub trait Translator: Send + Sync {
    fn locale(&self) -> &Locale;
    fn text(&self, key: TextKey) -> &str;

    fn fmt_pages(&self, current: u32, total: u32) -> String {
        self.text(TextKey::Pages)
            .replace("{current}", &current.to_string())
            .replace("{total}", &total.to_string())
    }

    fn fmt_footnote(&self, number: &str) -> String {
        self.text(TextKey::FootnoteMarker)
            .replace("{number}", number)
    }

    fn fmt_compile_ms(&self, ms: f64) -> String {
        if !ms.is_finite() || ms < 0.0 {
            return self.text(TextKey::Unmeasured).into();
        }
        self.text(TextKey::CompileMs)
            .replace("{ms}", &format!("{ms:.0}"))
    }

    fn fmt_errors(&self, count: usize) -> String {
        self.text(TextKey::Errors)
            .replace("{count}", &count.to_string())
    }
}

#[derive(Clone, Debug, Default)]
pub struct I18nBundle {
    locale: Locale,
    overrides: Arc<HashMap<TextKey, String>>,
}

#[derive(Debug, Error)]
pub enum CatalogError {
    #[error(transparent)]
    InvalidJson(#[from] serde_json::Error),
    #[error("empty translation or invalid placeholders for {0:?}")]
    InvalidText(TextKey),
}

fn slots(text: &str) -> Option<Vec<&str>> {
    let mut rest = text;
    let mut names = Vec::new();
    while let Some((prefix, suffix)) = rest.split_once('{') {
        if prefix.contains('}') {
            return None;
        }
        let (name, tail) = suffix.split_once('}')?;
        names.push(name);
        rest = tail;
    }
    names.sort_unstable();
    (!rest.contains('}')).then_some(names)
}

impl I18nBundle {
    /// Validate the entire override before replacing the live bundle. Missing
    /// keys fall back to zh-CN. Unknown keys and lost parameters are errors.
    pub fn from_json(locale: Locale, json: &str) -> Result<Self, CatalogError> {
        let overrides: HashMap<TextKey, String> = serde_json::from_str(json)?;
        for (&key, value) in &overrides {
            if value.trim().is_empty() || slots(value) != slots(key.zh_cn()) {
                return Err(CatalogError::InvalidText(key));
            }
        }
        Ok(Self {
            locale,
            overrides: Arc::new(overrides),
        })
    }
}

impl Translator for I18nBundle {
    fn locale(&self) -> &Locale {
        &self.locale
    }
    fn text(&self, key: TextKey) -> &str {
        self.overrides
            .get(&key)
            .map_or_else(|| key.zh_cn(), String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_catalogs_are_complete_and_match_placeholders() {
        let bundle = I18nBundle::default();
        assert_eq!(bundle.locale().tag(), "zh-CN");
        for &key in TextKey::ALL {
            assert_eq!(bundle.text(key), key.zh_cn(), "{key:?}");
            assert!(!key.zh_cn().trim().is_empty(), "{key:?}");
            assert!(!key.en_us().trim().is_empty(), "{key:?}");
            let zh_slots = slots(key.zh_cn()).expect("invalid zh-CN placeholders");
            assert_eq!(slots(key.en_us()), Some(zh_slots), "{key:?}");
        }
        assert_eq!(bundle.fmt_errors(2), "2 个错误");
        assert_eq!(bundle.text(TextKey::AcceptHunk), "接受");
        assert_eq!(bundle.text(TextKey::RejectHunk), "拒绝");
        assert_eq!(bundle.fmt_compile_ms(18.), "编译耗时 18 毫秒");
    }

    #[test]
    fn chat_and_harness_controls_match_zh_cn() {
        let bundle = I18nBundle::default();
        for (key, expected) in [
            (TextKey::Send, "发送"),
            (TextKey::StopGenerating, "停止"),
            (TextKey::AddToChat, "添加到对话"),
            (TextKey::DropFilesToReference, "拖入文件以引用"),
            (TextKey::CopyCode, "复制代码"),
            (TextKey::Copied, "已复制"),
            (TextKey::Browse, "浏览…"),
            (TextKey::AddArg, "添加参数"),
            (TextKey::RemoveArg, "移除参数"),
            (TextKey::NewChat, "新对话"),
            (TextKey::SessionHistory, "历史会话"),
            (TextKey::SlashCommands, "斜杠命令与技能"),
            (TextKey::QuoteReply, "引用"),
            (TextKey::AddComment, "添加评论"),
            (TextKey::SubmitComments, "提交评论"),
            (TextKey::ContextUsage, "上下文占用"),
            (TextKey::ExecutionMode, "执行模式"),
        ] {
            assert_eq!(bundle.text(key), expected, "{key:?}");
        }
    }

    #[test]
    fn compile_status_and_retry_labels_match_zh_cn() {
        let bundle = I18nBundle::default();
        for (key, expected) in [
            (TextKey::MemoryPaused, "内存不足，已暂停编译和导出"),
            (TextKey::RetryCompile, "立即重试编译"),
            (TextKey::StopCompile, "停止编译"),
            (TextKey::CompileDeferred, "等待保存或手动编译"),
        ] {
            assert_eq!(bundle.text(key), expected, "{key:?}");
        }
    }

    #[test]
    fn footnote_marker_preserves_document_numbering() {
        assert_eq!(I18nBundle::default().fmt_footnote("12"), "[注12]");
        let bundle =
            I18nBundle::from_json(Locale::EnUs, r#"{"FootnoteMarker":"[Note {number}]"}"#).unwrap();
        assert_eq!(bundle.fmt_footnote("iv"), "[Note iv]");
    }

    #[test]
    fn outline_filters_distinguish_figures_and_tables() {
        let bundle = I18nBundle::default();
        for (key, expected) in [
            (TextKey::OutlineHeadings, "标题"),
            (TextKey::OutlineFigures, "图"),
            (TextKey::OutlineTables, "表"),
            (TextKey::OutlineEquations, "公式"),
            (TextKey::OutlineLabels, "标签"),
        ] {
            assert_eq!(bundle.text(key), expected, "{key:?}");
        }
    }

    #[test]
    fn editor_and_file_actions_match_zh_cn() {
        let bundle = I18nBundle::default();
        for (key, expected) in [
            (TextKey::ToggleInlineMath, "切换行内矢量公式"),
            (TextKey::ToggleMinimap, "切换缩略图"),
            (TextKey::Open, "打开"),
            (TextKey::ToggleFolder, "展开或折叠"),
            (TextKey::CopyRelativePath, "复制相对路径"),
            (TextKey::RevealInFileManager, "在文件管理器中显示"),
        ] {
            assert_eq!(bundle.text(key), expected, "{key:?}");
        }
    }

    #[test]
    fn settings_and_sidebar_labels_match_zh_cn() {
        let bundle = I18nBundle::default();
        for (key, expected) in [
            (TextKey::Settings, "设置"),
            (TextKey::Language, "界面语言"),
            (TextKey::LanguageZhCn, "简体中文"),
            (TextKey::LanguageEnUs, "English"),
            (TextKey::Appearance, "外观主题"),
            (TextKey::FontSize, "字号"),
            (TextKey::Shortcuts, "常用快捷键"),
            (TextKey::PinSidebar, "固定"),
            (TextKey::UnpinSidebar, "取消固定"),
            (TextKey::CacheBudget, "预览缓存预算"),
            (TextKey::SyncLockDefault, "同步锁默认模式"),
        ] {
            assert_eq!(bundle.text(key), expected, "{key:?}");
        }
    }

    #[test]
    fn custom_locale_reorders_parameters_and_falls_back() {
        let bundle = I18nBundle::from_json(
            Locale::Custom("test".into()),
            r#"{"Pages":"{total} / {current}","LayoutWrite":"Focus"}"#,
        )
        .unwrap();
        let translator: &dyn Translator = &bundle;
        assert_eq!(translator.fmt_pages(42, 3000), "3000 / 42");
        assert_eq!(translator.text(TextKey::LayoutWrite), "Focus");
        assert_eq!(translator.text(TextKey::LayoutReview), "审阅");
    }

    #[test]
    fn invalid_maps_are_rejected() {
        for json in [
            r#"{"Missing":"Hello"}"#,
            r#"{"Pages":"{total}"}"#,
            r#"{"Errors":"{number}"}"#,
            r#"{"FootnoteMarker":"[Note]"}"#,
            r#"{"Save":" "}"#,
        ] {
            assert!(I18nBundle::from_json(Locale::EnUs, json).is_err());
        }
    }
}
