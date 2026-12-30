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
    ($($key:ident => $zh:literal,)+) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum TextKey { $($key,)+ }

        impl TextKey {
            pub const ALL: &'static [Self] = &[$(Self::$key,)+];
            pub const fn zh_cn(self) -> &'static str {
                match self { $(Self::$key => $zh,)+ }
            }
        }
    };
}

catalog! {
    AppName => "Typeditor",
    LayoutSplit => "分栏",
    LayoutWrite => "专注写作",
    LayoutReview => "审阅",
    Close => "关闭",
    CloseTab => "关闭标签页",
    CloseOthers => "关闭其他标签页",
    CloseAll => "全部关闭",
    NewFile => "新建文件",
    NewFolder => "新建文件夹",
    Open => "打开",
    OpenFile => "打开文件",
    OpenFolder => "打开文件夹",
    Save => "保存",
    SaveAs => "另存为",
    Unsaved => "尚未保存",
    SaveChanges => "是否保存更改？",
    Discard => "放弃更改",
    Undo => "撤销",
    Redo => "重做",
    Cut => "剪切",
    Copy => "复制",
    CopyCode => "复制代码",
    Copied => "已复制",
    Paste => "粘贴",
    SelectAll => "全选",
    Settings => "设置",
    Language => "界面语言",
    LanguageZhCn => "简体中文",
    LanguageEnUs => "English",
    Appearance => "外观主题",
    FontSize => "字号",
    Shortcuts => "常用快捷键",
    PreviewPerformance => "预览与性能",
    HarnessAutoDetect => "重新检测",
    HarnessAdd => "新增 Harness",
    HarnessDelete => "删除",
    HarnessExecutablePath => "可执行文件路径",
    HarnessWorkDir => "工作目录",
    HarnessDetected => "已检测到",
    HarnessNotFound => "未检测到",
    Browse => "浏览…",
    AddArg => "添加参数",
    RemoveArg => "移除参数",
    NewChat => "新对话",
    SessionHistory => "历史会话",
    SlashCommands => "斜杠命令与技能",
    QuoteReply => "引用",
    AddComment => "添加评论",
    SubmitComments => "提交评论",
    ContextUsage => "上下文占用",
    ExecutionMode => "执行模式",
    AddToChat => "添加到对话",
    DropFilesToReference => "拖入文件以引用",
    Send => "发送",
    StopGenerating => "停止",
    ThemeDark => "深色",
    ThemeLight => "浅色",
    SwitchTheme => "切换主题",
    ReduceMotion => "减少动态效果",
    Confirm => "确认",
    Cancel => "取消",
    AcceptHunk => "接受",
    RejectHunk => "拒绝",
    Refresh => "刷新",
    Search => "搜索",
    NoResults => "没有匹配结果",
    ShowMore => "加载更多",
    ToggleSidebar => "收起或展开侧栏",
    PinSidebar => "固定",
    UnpinSidebar => "取消固定",
    SidebarFiles => "文件",
    SidebarSearch => "搜索",
    SearchInFiles => "在文件中搜索",
    ReplaceInFiles => "在文件中替换",
    MatchCase => "区分大小写",
    WholeWord => "全字匹配",
    UseRegex => "使用正则表达式",
    PreserveCase => "保留大小写",
    FilesToInclude => "要包含的文件",
    FilesToExclude => "要排除的文件",
    IncludeGlobExample => "例如 *.typ, chapters/**",
    ExcludeGlobExample => "例如 *.pdf, build/**",
    UseIgnoreFiles => "使用排除设置和忽略文件 (.gitignore)",
    OnlyOpenEditors => "仅在打开的编辑器中搜索",
    ToggleTreeList => "切换树形与列表视图",
    ReplaceAll => "全部替换",
    ClearSearch => "清除搜索结果",
    NoSearchResults => "未找到匹配项",
    SidebarOutline => "大纲",
    SidebarPackages => "宏包",
    SidebarSymbols => "符号",
    FilterFiles => "筛选文件",
    ScopeMainDag => "主文档依赖",
    ScopeProjectFiles => "项目文件",
    LocateCurrentFile => "定位当前文件",
    SearchOutline => "搜索标题或标签",
    SearchPackages => "搜索宏包",
    SearchSymbols => "搜索符号或名称",
    SetMainEntry => "设为主入口",
    SetAsMainEntry => "设为主入口",
    SwitchMainEntry => "切换主入口",
    MainEntry => "主入口",
    Dependency => "编译依赖",
    ToggleFolder => "展开或折叠",
    CopyPath => "复制路径",
    CopyRelativePath => "复制相对路径",
    RevealInFileManager => "在文件管理器中显示",
    CollapseAll => "全部折叠",
    ExpandAll => "全部展开",
    CollapseToLevel => "折叠至第 {level} 级标题",
    OutlineHeadings => "标题",
    OutlineFigures => "图",
    OutlineTables => "表",
    OutlineEquations => "公式",
    OutlineLabels => "标签",
    Heading => "标题",
    Equation => "公式",
    FootnoteMarker => "[注{number}]",
    InsertHeading => "插入一级标题",
    CachedPackages => "已缓存",
    PackageRegistry => "在线宏包",
    PackageVersion => "选择版本",
    CopyImport => "复制导入语句",
    InsertImport => "插入导入语句",
    DownloadRequired => "需联网下载",
    Offline => "离线",
    CopySymbol => "复制符号",
    InsertSymbol => "插入符号",
    Editor => "编辑器",
    WordWrap => "自动换行",
    ToggleInlineMath => "切换行内矢量公式",
    ToggleMinimap => "切换缩略图",
    InlayHints => "内联提示",
    InlayParameterHints => "参数名提示",
    InlayTypeHints => "推断类型提示",
    GoToLine => "跳转到行",
    FormatDocument => "格式化文档",
    FormatOnSave => "保存时格式化",
    FormatFailed => "格式化失败，已保留原文",
    FormatStale => "文档已更改，请重新格式化",
    CurrentDiagnostic => "查看当前诊断",
    Preview => "实时预览",
    TogglePreview => "显示或隐藏预览",
    PreviousPage => "上一页",
    NextPage => "下一页",
    JumpToPage => "跳转到页",
    JumpToSource => "跳转到源码",
    JumpToPreview => "跳转到预览",
    Pages => "{current} / {total}",
    TotalPages => "共 {total} 页",
    InvalidPage => "页码超出范围",
    Zoom => "缩放",
    ZoomIn => "放大",
    ZoomOut => "缩小",
    ResetZoom => "重置缩放",
    FitWidth => "适合宽度",
    FitPage => "整页",
    TwoPageSpread => "双页并排",
    Thumbnails => "缩略图",
    SyncLockDefault => "同步锁默认模式",
    FollowCursor => "跟随光标",
    ResumeFollowing => "恢复跟随",
    ClickOnly => "仅点击跳转",
    DarkPaper => "深色纸张",
    ToggleDarkPaper => "切换深色纸张",
    LowResolution => "低清预览",
    Rendering => "正在绘制",
    WaitingForLayout => "等待排版更新",
    Typesetting => "正在排版",
    LastSuccess => "上次成功",
    OpenExternalLink => "打开外部链接",
    ToggleDrawer => "收起或展开底部面板",
    CloseDrawer => "关闭底部面板",
    DrawerProblems => "问题",
    DrawerBuildLog => "构建日志",
    ViewProblems => "查看问题",
    Project => "项目",
    Error => "错误",
    Hint => "提示",
    Errors => "{count} 个错误",
    NoProblems => "当前版本无问题",
    ClearLog => "清空日志",
    WaitingForBuild => "等待编译更新",
    Compile => "编译",
    StopCompile => "停止编译",
    Compiling => "正在编译",
    CompileFailed => "编译失败",
    CompileMs => "编译耗时 {ms} 毫秒",
    BuildVersion => "构建版本",
    SourceVersion => "源码版本",
    CursorPosition => "第 {line} 行，第 {col} 列",
    Markup => "标记",
    Math => "数学",
    Code => "代码",
    Performance => "性能概览",
    ColdCompile => "首次编译",
    IncrementalCompile => "增量编译",
    PreviewCache => "预览缓存",
    CacheBudget => "预览缓存预算",
    GpuMemory => "显存逻辑占用",
    ResidentMemory => "常驻内存",
    ActiveWorkers => "活跃工作线程",
    Memoization => "编译缓存",
    Enabled => "已启用",
    Disabled => "已禁用",
    LastEviction => "最近一次驱逐",
    Unmeasured => "—",
    CommandPalette => "命令面板",
    QuickOpen => "快速打开文件",
    CommandSearch => "搜索文件、标题、标签或命令",
    Commands => "命令",
    Indexing => "正在建立索引",
    Export => "导出",
    ExportPdf => "导出 PDF",
    ExportPng => "导出 PNG",
    ExportSvg => "导出 SVG",
    ExportFormat => "格式",
    PdfStandard => "PDF 标准",
    StandardPdf => "普通 PDF",
    PdfComplianceFailed => "文档不符合所选 PDF 标准",
    Resolution => "分辨率",
    AllPages => "全部 {total} 页",
    CurrentPage => "当前页",
    PageRange => "页码范围",
    PageRangeExample => "例如 1-50",
    InvalidRange => "请输入有效的页码或页码范围",
    ReversedRange => "起始页不能大于结束页",
    ChooseLocation => "选择位置",
    OutputCount => "将生成 {count} 个文件",
    ConfirmOverwrite => "目标文件已存在，是否覆盖？",
    Overwrite => "覆盖",
    ExportLastSuccess => "导出上次成功版本",
    ConfirmOldVersion => "请核对上次成功版本的时间和页数",
    ReconfirmExport => "源码版本已更改，请重新确认导出",
    ExportProgress => "导出 {current} / {total}",
    ExportWaiting => "正在等待目标版本编译完成",
    ExportWriting => "正在写入文件",
    ExportComplete => "导出完成",
    ExportFailed => "导出失败",
    CancelExport => "取消导出",
    ExportCancelled => "已取消导出，已写入 {count} 个文件",
    OpenOutputFolder => "打开输出文件夹",
    Welcome => "欢迎使用 Typeditor",
    WelcomeProjects => "项目",
    WelcomeTemplates => "模板",
    WelcomeCustomize => "个性化",
    SearchProjects => "搜索项目",
    NewTypstProject => "新建 Typst 项目",
    RecentProjectsEmpty => "暂无最近项目",
    NewFromTemplate => "从模板新建",
    AcademicPaper => "学术论文",
    Book3000 => "三千页书稿",
    Resume => "简历",
    Slides => "演示文稿",
    RemoveRecent => "从列表中移除",
    CreateMain => "创建 main.typ",
    MissingEntry => "主入口文件不存在",
    ReselectEntry => "重新选择主入口",
    FileChanged => "文件已在外部更改",
    ReloadDisk => "重新加载磁盘版本",
    OpenFailed => "打开失败",
    SaveFailed => "保存失败",
    MemoryPressure => "内存不足，已暂停编译和导出",
    MemoryPaused => "内存不足，已暂停编译和导出",
    RetryCompile => "立即重试编译",
    CompileDeferred => "等待保存或手动编译",
    PreviewUnavailable => "暂时无法显示预览",
    TooltipSync => "跟随编辑器光标定位预览",
    TooltipDarkPaper => "仅改变预览纸色，导出保留原色",
    TooltipExport => "选择格式、页码范围和保存位置",
    TooltipPerformance => "查看编译、绘制和内存占用",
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
    fn default_catalog_is_total() {
        let bundle = I18nBundle::default();
        assert_eq!(bundle.locale().tag(), "zh-CN");
        for &key in TextKey::ALL {
            assert!(!bundle.text(key).trim().is_empty());
            assert!(slots(bundle.text(key)).is_some());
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
            (TextKey::PreviewPerformance, "预览与性能"),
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
