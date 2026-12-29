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
    GeneralAppearance=>("通用与外观","General & Appearance"),
    EditorFonts=>("编辑器与字体","Editor & Fonts"),
    TypstEngine=>("Typst 编译引擎","Typst Compiler"),
    CustomJson=>("自定义 JSON","Custom JSON"),
    SidebarDefault=>("侧栏默认模式","Default Sidebar Mode"),
    Docked=>("固定停靠","Docked"),
    Floating=>("浮动浮层","Floating Overlay"),
    PrimaryFont=>("主字体 / 拉丁代码字体","Primary Code Font"),
    FallbackFonts=>("回退字体 / 中日韩字体","Fallback Fonts / CJK"),
    FontPriority=>("按顺序查找缺失的字形。点击字体可将其移至首位。","Fonts are tried in order for missing glyphs. Click a font to move it first."),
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
    ExternalPdf=>("外部 PDF 文档","External PDF"),
    PdfExplanation=>("此 PDF 是外部附件，可在系统默认的 PDF 阅读器中查看。","This PDF attachment opens in your default PDF viewer."),
    OpenPdfViewer=>("使用系统阅读器打开","Open in Default Viewer"),
    ImageFailed=>("无法解码图片，请检查文件格式。","Could not decode the image. Check the file format."),
    MediaLoading=>("正在加载图片…","Loading image…"),
    MenuFile=>("文件","File"),
    MenuEdit=>("编辑","Edit"),
    MenuView=>("查看","View"),
    MenuGo=>("转到","Go"),
    MenuBuild=>("编译","Build"),
    MenuHelp=>("帮助","Help"),
    NewDocument=>("新建文档","New Document"),
    ToggleLeft=>("切换左侧栏","Toggle Left Sidebar"),
    ToggleBottom=>("切换底部面板","Toggle Bottom Panel"),
    ToggleLive=>("切换实时预览","Toggle Live Preview"),
    ToggleAssistant=>("切换 AI 助手","Toggle AI Assistant"),
    HistoryBack=>("后退","Go Back"),
    HistoryForward=>("前进","Go Forward"),
    Assistant=>("AI 助手","AI Assistant"),
    AssistantHint=>("尚未连接 AI 服务。可编辑并复制下方内容，粘贴到你的 AI 工具中。","No AI service is connected. Edit and copy this draft into your AI tool."),
    CopyDraft=>("复制草稿","Copy Draft"),
    AskFix=>("问 AI 修复","Ask AI to Fix"),
    FixPrompt=>("请分析以下 Typst 编译信息，解释原因并给出修改建议。","Please explain these Typst build diagnostics and suggest a fix."),
    ExportLog=>("导出日志","Export Log"),
    CopyLog=>("复制日志","Copy Log"),
    BuildLog=>("编译日志","Build Log"),
    CompileMode=>("实时编译模式","Compilation Mode"),
    LiveBuild=>("实时增量编译","Live Incremental"),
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
                if value.contains(['{', '}']) {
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
