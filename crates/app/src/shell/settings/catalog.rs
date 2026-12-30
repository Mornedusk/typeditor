use super::*;
use serde::de::{Error, MapAccess, Visitor};
use std::{
    collections::{HashMap, HashSet},
    fmt,
};
use typeditor_theme::contracts::CatalogError;

// Settings additions use the same flat JSON format as the shared catalog.
// Keep both languages beside each other so a new setting cannot ship without a translation.
macro_rules! settings_text {
    ($($key:ident => ($zh:literal,$en:literal)),+ $(,)?) => {
        #[derive(Clone,Copy,Debug,Eq,PartialEq,Hash)]
        pub(in crate::shell) enum Label { $($key),+ }
        impl Label {
            fn parse(key:&str)->Option<Self>{
                match key { $(stringify!($key)=>Some(Self::$key),)+ _=>None }
            }
            fn builtin(self,en:bool)->&'static str {
                match self {$(Self::$key=>if en {$en} else {$zh}),+}
            }
            #[cfg(test)] pub(super) const ALL:&'static [Self]=&[$(Self::$key),+];
        }
    };
}
settings_text! {
Connected=>("已连接","Connected"),
Connecting=>("正在连接…","Connecting…"),
Disconnected=>("连接断开","Disconnected"),
CopySource=>("复制源码","Copy source"),
Unverified=>("未验证","Unverified"),
Model=>("模型","Model"),
ModelSwitched=>("已切换模型：{name}","Switched model: {name}"),
HarnessSwitched=>("已切换至 {name}","Switched to {name}"),
OptionDefault=>("下次会话默认值","Default for next session"),
CurrentValue=>("当前","Current"),
FetchingCommands=>("正在获取命令…","Fetching commands…"),
NoCommands=>("当前助手未提供命令或技能","No commands or skills available"),
Skill=>("技能","Skill"),
CommandKind=>("命令","Command"),
HistoryUnavailable=>("此助手不支持历史会话","History unavailable"),
NoLimit=>("上限未提供","Limit unknown"),
Used=>("已用","Used"),
Expired=>("已失效","Expired"),
Allowed=>("已允许","Allowed"),
Denied=>("已拒绝","Denied"),
Answered=>("已回答","Answered"),
PendingReview=>("条待发送评论","pending comments"),
NoCancel=>("不可取消","Cannot cancel"),

    Obsidian=>("深色 · 黑曜石","Dark · Obsidian"),
    Agent=>("AI / 智能体","AI / Agent"),
    HarnessDetecting=>("正在检测","Detecting"),
    AgentBackend=>("默认 Agent 后端","Default Agent Backend"),
    Reasoning=>("思考等级","Reasoning Effort"),




    Fast=>("快速模式","Fast Mode"),
    AutoSelection=>("自动附带选区","Include Selection"),
    SpreadHint=>("并排显示连续两页。","View adjacent pages side by side."),
TemplateAcademic=>("章节、图表与参考文献","Sections, figures and references"),
TemplateBook=>("3,000 页长文档排版","Long document with 3,000 pages"),
TemplateSlides=>("宽屏演示文稿","Widescreen presentation"),
TemplateResume=>("个人资料与项目经历","Profile and project experience"),
    MoveEarlier=>("上移","Move up"),
MoveLater=>("下移","Move down"),
    SystemOpen=>("用系统默认应用打开","Open with default application"),
HarnessName=>("显示名称","Display name"),
Undeclared=>("未声明","Undeclared"),
HarnessArgs=>("附加参数","Arguments"),
HarnessModel=>("默认模型","Default model"),
HarnessProtocol=>("通信协议","Protocol"),
HarnessReset=>("恢复默认","Restore defaults"),
HarnessNew=>("自定义助手","Custom harness"),
PreviewDiff=>("预览差异","Preview Diff"),
AcceptAll=>("全部接受","Accept All"),
RejectAll=>("全部拒绝","Reject All"),
UiFrameP99=>("UI 帧耗时 P99","UI frame time P99"),
GpuUpload=>("GPU 上传量","GPU upload"),
InlayHint=>("在代码内显示辅助信息。","Show contextual hints in code."),
ParamHint=>("在函数调用处显示参数名。","Show parameter names in calls."),
TypeHint=>("在声明旁显示推断类型。","Show inferred declaration types."),
    NameHint=>("在助手列表中显示的名称。","Name shown in the harness list."),
    ArgsHint=>("每行填写一个启动参数。","Enter one launch argument per row."),
    ModelHint=>("留空使用助手的默认模型。","Leave empty to use the harness default model."),
    ProtocolHint=>("编辑器与助手之间使用的通信协议。","Transport used between the editor and the harness."),


    AutoHint=>("将当前选中的文字作为上下文。","Use selected text as context."),
    PathHint=>("留空使用后端默认路径。","Leave empty to use the default path."),
    LanguageHint=>("可导入自定义 JSON 语言包。","Import a custom JSON translation."),
    ThemeHint=>("更改工作台和编辑器的配色。","Workbench and editor colors."),
    SidebarHint=>("固定占宽或浮动覆盖编辑区。","Dock beside or float over the editor."),
    MotionHint=>("减少面板与跳转动画。","Reduce panel and navigation motion."),
    FontHint=>("用于拉丁字母、数字和代码。","Latin letters, numbers and code."),
    SizeHint=>("编辑区文字大小，单位为像素。","Editor text size in pixels."),
    LeadingHint=>("按字号调整行间距离。","Scale line spacing by font size."),
    LigatureHint=>("合并字体支持的连续符号。","Join supported symbol sequences."),
    Minimap=>("代码缩略图","Editor Minimap"),
    MinimapWidth=>("缩略图宽度","Minimap Width"),
    MinimapWidthHint=>("限制缩略图的最大宽度，窄窗口会自动缩小。","Limit minimap width. It shrinks to fit narrow panes."),
    MinimapHint=>("在较宽的编辑区显示文档概览。","Show the document overview in wide editors."),
    WrapHint=>("按编辑区域宽度换行。","Wrap lines at the editor edge."),
    TabHint=>("每个制表符占用的空格数。","Spaces per tab stop."),
    AutoSave=>("自动保存","Auto Save"),
    AutoSaveHint=>("停止输入 1 秒后或切换标签/失焦时自动保存，保留 Ctrl+S 手动保存。","Save after 1 second of inactivity, when switching tabs or on focus loss. Ctrl+S still saves manually."),
    FormatHint=>("保存前运行 typstyle。","Run typstyle before saving."),
    MathHint=>("光标进入公式时显示源码。","Reveal source at the caret."),
    RefHint=>("显示引用内容而非标识符。","Show references in place of keys."),
    FootnoteHint=>("将脚注显示为紧凑标记。","Show compact footnote markers."),
    ImageHint=>("悬停图片路径可预览缩略图。","Preview image paths on hover."),
    CompileHint=>("选择何时更新预览。","Choose when to update the preview."),
    DelayHint=>("合并短时间内的连续编辑。","Coalesce rapid edits."),
    FontsHint=>("为 Typst 添加本地字体。","Add local fonts for Typst."),
    ScanHint=>("允许文档使用系统安装的字体。","Use fonts installed on this device."),
    CacheHint=>("指定本地宏包的存放位置。","Choose a local package directory."),
    PdfHint=>("用于新建 PDF 导出任务。","Standard for new PDF exports."),
    PngHint=>("设置导出位图的清晰度。","Resolution for exported images."),
    SyncHint=>("选择光标移动是否联动预览。","Follow the editor caret in preview."),
    PaperHint=>("仅更改屏幕上的纸张外观。","Change on-screen paper only."),
    ZoomHint=>("打开项目时的页面大小。","Page size when opening a project."),
    MemoryHint=>("限制已渲染页面占用的内存。","Limit cached page memory."),
    WorkerHint=>("并行渲染可见页面。","Render visible pages in parallel."),
    HudHint=>("显示缓存、线程和渲染指标。","Show cache and rendering metrics."),
    GeneralAppearance=>("外观与行为","Appearance & Behavior"),
    EditorFonts=>("编辑器与字体","Editor & Fonts"),
    TypstEngine=>("Typst 编译引擎","Typst Compiler"),
    CustomJson=>("自定义 JSON","Custom JSON"),
    SidebarDefault=>("侧栏默认模式","Default Sidebar Mode"),
    Docked=>("固定停靠","Docked"),
    Floating=>("浮动浮层","Floating Overlay"),
    PrimaryFont=>("主字体 / 拉丁代码字体","Primary Code Font"),
    FallbackFonts=>("回退字体 / 中日韩字体","Fallback Fonts / CJK"),
    FontPriority=>("优先使用所选字体补全缺失字形。","Try this font first for missing glyphs."),
    OtherFont=>("其他字体…","Other Font…"),
    RemoveFont=>("移除回退字体","Remove Fallback Font"),
    FontSample=>("中文排版 · かな · 한글 · ∫ α → β","Typography · 中文 · かな · 한글 · ∫ α → β"),
    LineHeight=>("行高倍率","Line Height"),
    Ligatures=>("字体连字","Font Ligatures"),
    TabWidth=>("Tab 宽度","Tab Width"),
    InlineRendering=>("行内折叠渲染","Inline Rendering"),
    MathRendering=>("公式渲染","Math Rendering"),
    AllMath=>("全部公式","All Equations"),
    DisplayMath=>("仅块级公式","Display Equations Only"),
    MathOff=>("关闭","Off"),
    InlineReferences=>("文献与交叉引用折叠","Citations and Cross-References"),
    InlineFootnotes=>("脚注折叠","Footnotes"),
    ImageHover=>("图片路径悬停缩略图","Image Thumbnails on Hover"),
    MediaFit=>("适屏","Fit"),
    MediaPixels=>("原始像素","Actual Pixels"),
    BinaryFile=>("二进制文件","Binary File"),
    LargeFile=>("大文件","Large File"),
    BinaryExplanation=>("文件包含二进制数据，仅显示文件信息。","This file contains binary data. Only file information is shown."),
    LargeExplanation=>("文件超过 256 MiB 编辑限制，仅显示文件信息。","This file exceeds the 256 MiB editor limit. Only file information is shown."),
    ExternalPdf=>("外部 PDF 文档","External PDF"),
    PdfExplanation=>("此 PDF 是外部附件，可在系统默认的 PDF 阅读器中查看。","This PDF attachment opens in your default PDF viewer."),
    OpenPdfViewer=>("使用系统阅读器打开","Open in Default Viewer"),
    ImageFailed=>("无法解码图片，请检查文件格式。","Could not decode the image. Check the file format."),
    MediaLoading=>("正在加载图片…","Loading image…"),
    MenuFile=>("文件","File"),
    MenuEdit=>("编辑","Edit"),
    MenuView=>("查看","View"),
    RevealPreview=>("在预览中显示","Show in Preview"),
    MenuGo=>("转到","Go"),
    MenuBuild=>("编译","Build"),
    MoreMenus=>("更多菜单","More menus"),
    FilterErrors=>("筛选错误","Filter errors"),
    FilterWarnings=>("筛选警告","Filter warnings"),
    QuoteAll=>("引用全文","Quote all"),
    MenuHelp=>("帮助","Help"),
    NewDocument=>("新建文档","New Document"),
    ToggleLeft=>("切换左侧栏","Toggle Left Sidebar"),
    ToggleBottom=>("切换底部面板","Toggle Bottom Panel"),
    ToggleLive=>("切换实时预览","Toggle Live Preview"),
    ToggleAssistant=>("切换 AI 助手","Toggle AI Assistant"),
    HistoryBack=>("后退","Go Back"),
    HistoryForward=>("前进","Go Forward"),
    Assistant=>("AI 助手","AI Assistant"),
    AssistantHint=>("选中文字或添加文件，开始提问","Select text or attach a file to start a conversation."),
AttachSelection=>("附带当前选区","Attach selection"),
NoHarness=>("没有启用的助手","No enabled harness"),
BinaryContext=>("草稿或引用包含二进制数据","Binary data in draft or reference"),
AttachFile=>("添加选区或打开的文件","Attach selection or open file"),
Configure=>("配置","Configure"),
NeedProject=>("请先打开项目","Open a project first"),
Stopping=>("正在停止","Stopping"),
RemoveContext=>("移除引用","Remove reference"),
    Streaming=>("正在生成","Generating"),
    Stopped=>("已停止生成","Generation stopped"),
    SkippedProposal=>("部分修改无法安全预览，请核对文件和选区。","Some changes could not be previewed safely. Check the file and selection."),
    CheckingHarness=>("正在检测助手","Checking harnesses"),
    Copied=>("已复制","Copied"),
    AskFix=>("问 AI 修复","Ask AI to Fix"),
    FixPrompt=>("请分析以下 Typst 编译信息，解释原因并给出修改建议。","Please explain these Typst build diagnostics and suggest a fix."),
    ExportLog=>("导出日志","Export Log"),
    CopyLog=>("复制日志","Copy Log"),
    BuildLog=>("编译日志","Build Log"),
    CompileMode=>("实时编译模式","Compilation Mode"),
    LiveBuild=>("实时增量 Watch","Live Incremental Watch"),
    SaveBuild=>("仅保存时编译","On Save"),
    ManualBuild=>("手动编译","Manual"),
    Debounce=>("防抖策略","Debounce"),
    Adaptive=>("自适应 EWMA","Adaptive EWMA"),
    CustomDelay=>("自定义毫秒数","Custom Delay (ms)"),
    FontPaths=>("额外字体目录","Additional Font Directories"),
    AddFolder=>("添加目录","Add Directory"),
    RemoveFolder=>("移除目录","Remove Directory"),
    SystemFonts=>("扫描系统字体","Scan System Fonts"),
    PackageCache=>("本地宏包缓存路径","Local Package Cache"),
    SystemDefault=>("系统默认","System Default"),
    DefaultPdf=>("默认导出标准","Default PDF Standard"),
    DefaultDpi=>("默认 PNG 分辨率","Default PNG Resolution"),
    DefaultZoom=>("默认缩放","Default Zoom"),
    RasterThreads=>("渲染工作线程数","Rendering Workers"),
    DetailedHud=>("240 Hz 性能浮层详情","240 Hz HUD Details"),
    CommandColumn=>("操作","Action"),
    InvalidSetting=>("请检查输入值","Check the entered value"),
}
#[derive(Default, Clone)]
pub(super) struct Catalog {
    pub(super) extra: HashMap<Label, String>,
    primary: HashMap<K, String>,
}
impl Catalog {
    pub(super) fn parse(json: &str, locale: Locale) -> Result<(Self, I18nBundle), CatalogError> {
        use serde::Deserializer;
        let mut de = serde_json::Deserializer::from_str(json);
        let entries = de.deserialize_map(CatalogVisitor)?;
        de.end()?;
        let base = I18nBundle::with_overrides(locale, &serde_json::to_string(&entries.primary)?)?;
        Ok((entries, base))
    }
}
struct CatalogVisitor;
impl<'de> Visitor<'de> for CatalogVisitor {
    type Value = Catalog;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a flat translation object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Catalog, A::Error> {
        let mut result = Catalog::default();
        let mut seen = HashSet::new();
        while let Some((key, value)) = map.next_entry::<String, String>()? {
            if value.trim().is_empty() || !seen.insert(key.clone()) {
                return Err(A::Error::custom("empty or duplicate translation"));
            }
            if let Some(label) = Label::parse(&key) {
                let named = label.builtin(false).contains("{name}");
                if named != value.contains("{name}")
                    || value.replacen("{name}", "", 1).contains(['{', '}'])
                {
                    return Err(A::Error::custom("unexpected placeholder"));
                }
                result.extra.insert(label, value);
            } else {
                let base: K = serde_json::from_value(serde_json::Value::String(key))
                    .map_err(A::Error::custom)?;
                result.primary.insert(base, value);
            }
        }
        Ok(result)
    }
}
impl AppSettings {
    pub(in crate::shell) fn label(&self, k: Label) -> String {
        if self.json.is_some()
            && let Some(catalog) = &self.translations
            && let Some(value) = catalog.0.extra.get(&k)
        {
            return value.clone();
        }
        k.builtin(self.english).into()
    }
}
