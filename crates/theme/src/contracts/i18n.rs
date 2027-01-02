//! A locale file is a flat JSON object keyed by canonical `TextKey` variant names.
//! The former names `BuildLog` and `RevealPreview` are accepted on input.
//! Unknown keys with string values are ignored.
//! UI code holds a Translator. Replacing the bundle requires no UI changes.

use serde::{
    Deserialize, Deserializer, Serialize,
    de::{Error, MapAccess, Visitor},
};
use std::{collections::HashMap, fmt, sync::Arc};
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
    ($($(#[serde(alias = $alias:literal)])? $key:ident => ($zh:literal, $en:literal),)+) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum TextKey {
            $($(#[serde(alias = $alias)])? $key,)+
        }

        impl TextKey {
            pub const ALL: &'static [Self] = &[$(Self::$key,)+];

            fn from_catalog_name(name: &str) -> Option<Self> {
                match name {
                    $(stringify!($key) $(| $alias)? => Some(Self::$key),)+
                    _ => None,
                }
            }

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
    PropertyLabel => ("{label}：", "{label}:"),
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
    DropImagesCount => ("{count} 张图片", "{count} images"),
    Send => ("发送", "Send"),
    StopGenerating => ("停止", "Stop generating"),
    AiDisabled => ("AI 助手已停用", "Harness is disabled"),
    AiUnknownAdapter => ("未知的助手适配器", "Unknown harness adapter"),
    AiUnsupportedProtocol => ("不支持此助手协议", "Unsupported harness protocol"),
    AiExecutableNotFound => ("找不到助手可执行文件", "Harness executable not found"),
    AiInvalidProjectRoot => ("项目根目录无效", "Invalid project root"),
    AiInvalidWorkingDirectory => ("工作目录无效", "Invalid working directory"),
    AiThreadSpawn => ("无法启动会话工作线程", "Could not start the session worker"),
    AiQueueFull => ("会话命令队列已满", "Session command queue is full"),
    AiDisconnected => ("会话已断开", "Session disconnected"),
    AiCommunication => ("与助手通信失败", "Harness communication failed"),
    AiInvalidResponse => ("助手响应无效", "Invalid harness response"),
    AiProcessExit => ("助手退出，未提供状态码", "Harness exited without a status code"),
    AiInputUnavailable => ("助手输入不可用", "Harness input is unavailable"),
    AiOutputClosed => ("助手输出已关闭", "Harness output closed"),
    AiProcessSpawn => ("无法启动助手进程", "Could not start the harness process"),
    AiTooManyRequests => ("待处理的助手请求过多", "Too many pending harness requests"),
    AiInvalidProjectEncoding => ("项目路径不是有效的 UTF-8", "Project path is not valid UTF-8"),
    AiFrameTooLarge => ("助手消息超出大小限制", "Harness message exceeds the size limit"),
    AiUnsupportedCommand => ("不支持此会话命令", "Unsupported session command"),
    AiTurnBusy => ("已有一轮对话正在进行", "A turn is already active"),
    AiInvalidUtf8 => ("助手输出不是有效的 UTF-8", "Harness output is not valid UTF-8"),
    AiTooManyTools => ("工具调用过多", "Too many tool calls"),
    AiTooManyEarlyUpdates => ("会话初始化前收到的更新过多", "Too many updates before session initialization"),
    AiResumeUnsupported => ("此助手不支持恢复会话", "The harness does not support resuming sessions"),
    AiInitializationFailed => ("无法初始化会话", "Could not initialize the session"),
    AiSwitchFailed => ("无法切换会话", "Could not switch sessions"),
    AiApprovalExpired => ("审批请求已过期", "The approval request has expired"),
    AiQuestionExpired => ("问题已过期", "The question has expired"),
    AiSwitchBusy => ("请等待会话空闲后再切换", "Wait until the session is idle before switching"),
    AiNotReady => ("会话尚未就绪", "Session is not ready"),
    AiUnknownOption => ("未知的配置选项", "Unknown configuration option"),
    AiTurnFailed => ("本轮对话失败", "Turn failed"),
    AiConfigRejected => ("助手拒绝了配置更改", "The harness rejected the configuration change"),
    AiRequestFailed => ("助手请求失败", "Harness request failed"),
    AiTurnStartFailed => ("无法开始本轮对话", "Could not start the turn"),
    AiPeerError => ("助手报告了错误", "The harness reported an error"),
    AiProbeEmptyPath => ("可执行文件路径为空", "Executable path is empty"),
    AiProbePathIsDirectory => ("可执行文件路径指向目录", "Executable path is a directory"),
    AiProbeNotExecutable => ("文件不可执行", "File is not executable"),
    AiProbeUnresolvedPath => ("无法解析可执行文件路径", "Could not resolve the executable path"),
    AiProbeHelpAvailable => ("可获取助手帮助，版本未知", "Harness help is available, version unknown"),
    AiProbeAvailable => ("助手可用", "Harness is available"),
    AiProbeTimeout => ("助手检测超时", "Harness probe timed out"),
    AiProbePermissionDenied => ("权限不足", "Permission denied"),
    AiProbeIo => ("检测助手时发生 I/O 错误", "Harness probe encountered an I/O error"),
    AiProbeExit => ("助手检测进程退出，未提供状态码", "Harness probe exited without a status code"),
    AiInstallationSourcePath => ("PATH", "PATH"),
    AiInstallationSourceCommonLocation => ("常见安装位置", "Common install location"),
    AiConfigNameThoughtLevel => ("推理强度", "Thinking effort"),
    AiConfigNameFastMode => ("快速模式", "Fast mode"),
    AiConfigNameMode => ("模式", "Mode"),
    AiChoiceLabelStandard => ("标准", "Standard"),
    AiChoiceLabelFast => ("快速", "Fast"),
    AiApprovalTitleCommand => ("命令审批", "Command approval"),
    AiApprovalTitleFileChange => ("文件更改审批", "File change approval"),
    AiApprovalTitlePermission => ("授予本轮对话权限", "Grant permissions for this turn"),
    AiApprovalActionAllow => ("允许", "Allow"),
    AiApprovalActionDeny => ("拒绝", "Deny"),
    AiProcessExitCode => ("助手退出，状态码为 {code}", "Harness exited with code {code}"),
    AiProbeExitCode => ("助手检测进程退出，状态码为 {code}", "Harness probe exited with code {code}"),
    Version => ("{status} · 版本 {version}", "{status} · Version {version}"),
    ChatToolCall => ("已调用 {count} 次工具", "{count} tool call"),
    ChatToolCalls => ("已调用 {count} 次工具", "{count} tool calls"),
    ChatEvent => ("{count} 条事件", "{count} event"),
    ChatEvents => ("{count} 条事件", "{count} events"),
    ChatWorked => ("工作了 {duration}", "Worked for {duration}"),
    ChatStep => ("{count} 步", "{count} step"),
    ChatSteps => ("{count} 步", "{count} steps"),
    ChatExpandWork => ("展开工作记录", "Expand work"),
    ChatCollapseWork => ("收起工作记录", "Collapse work"),
    ChatThought => ("思考了 {duration}", "Thought for {duration}"),
    ChatMinutesSeconds => ("{minutes} 分 {seconds} 秒", "{minutes}m {seconds}s"),
    ChatSeconds => ("{seconds} 秒", "{seconds}s"),
    ChatInput => ("输入 / 命令", "Input / Command"),
    ChatOutput => ("输出", "Output"),
    ChatToolExit => ("退出状态码 {code}", "exit {code}"),
    ChatPlan => ("计划", "Plan"),
    ChatPlanPending => ("待处理", "Pending"),
    ChatPlanActive => ("进行中", "In progress"),
    ChatPlanDone => ("已完成", "Completed"),
    ChatAttachImage => ("添加图片", "Attach image"),
    ChatRemoveImage => ("移除图片", "Remove image"),
    ChatClipboardImage => ("剪贴板图片", "Clipboard image"),
    ChatImageLimit => ("最多添加 8 张图片，每张不超过 10 MiB", "Attach up to 8 images, each at most 10 MiB"),
    ChatInvalidImage => ("图片无效或过大。请使用不超过 10 MiB 的 PNG、JPEG、GIF 或 WebP 图片。", "Image is invalid or too large. Use a PNG, JPEG, GIF, or WebP image up to 10 MiB."),
    ChatImagesUnsupported => ("当前助手不支持图片附件", "The current harness does not support image attachments"),
    ChatTurnNotActive => ("当前没有可追加输入的对话轮次", "There is no active turn to steer"),
    ChatQueueFull => ("消息队列已满，最多可排队 16 条", "The message queue is full (16 messages max)"),
    ChatEditQueued => ("编辑排队消息", "Edit queued message"),
    ChatRemoveQueued => ("移除排队消息", "Remove queued message"),
    ChatDraftOccupied => ("请先处理当前草稿，再编辑排队消息", "Finish the current draft before editing a queued message"),
    ChatQueued => ("已排队", "Queued"),
    ChatUnconfirmed => ("发送未确认，可编辑后重试", "Delivery unconfirmed – edit to retry"),
    ChatSteer => ("追加到本轮", "Steer"),
    ChatQueue => ("加入队列", "Queue"),
    ChatUsageLimited => ("{label} {used} / {limit} tokens", "{label} {used} / {limit} tokens"),
    ChatUsageUnlimited => ("{used} tokens · {label}", "{used} tokens · {label}"),
    ThemeDark => ("深色", "Dark"),
    ThemeLight => ("浅色", "Light"),
    SwitchTheme => ("切换主题", "Switch Theme"),
    ReduceMotion => ("减少动态效果", "Reduce Motion"),
    Confirm => ("确认", "Confirm"),
    Cancel => ("取消", "Cancel"),
    AiChanges => ("AI 更改", "AI Changes"),
    AiFileCountOne => ("已更改 {count} 个文件", "{count} file changed"),
    AiFileCount => ("已更改 {count} 个文件", "{count} files changed"),
    AiHunkCountOne => ("{count} 处更改", "{count} hunk"),
    AiHunkCount => ("{count} 处更改", "{count} hunks"),
    AiFilesNavigation => ("使用方向键或翻页键滚动更改文件列表", "Use the arrow or page keys to scroll the changed files"),
    AiKeep => ("保留", "Keep"),
    AiRevert => ("还原", "Revert"),
    AiComment => ("评论", "Comment"),
    AiKeepAll => ("全部保留", "Keep All"),
    AiRevertAll => ("全部还原", "Revert All"),
    AiKeepAllInFile => ("保留此文件的全部更改", "Keep All in This File"),
    AiRevertAllInFile => ("还原此文件的全部更改", "Revert All in This File"),
    AiPreviousHunk => ("上一处更改", "Previous Hunk"),
    AiNextHunk => ("下一处更改", "Next Hunk"),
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
    Replace => ("替换", "Replace"),
    SearchDetails => ("搜索详细信息", "Search Details"),
    SearchSummary => ("{count} 个结果，分布在 {files} 个文件中", "{count} results in {files} files"),
    SearchLimited => ("已截断", "Limited"),
    SearchReplaced => ("已替换 {files} 个文件中的 {count} 处匹配", "Replaced {count} matches in {files} files"),
    ConfirmReplaceMatches => ("替换 {files} 个文件中的 {count} 处匹配？", "Replace {count} matches in {files} files?"),
    ReplaceMatch => ("替换匹配项", "Replace Match"),
    ReplaceInFile => ("在文件中替换", "Replace in File"),
    DismissMatch => ("忽略匹配项", "Dismiss Match"),
    DismissFile => ("忽略文件", "Dismiss File"),
    RegexError => ("正则错误", "Regex error"),
    FindNoResults => ("无结果", "No results"),
    PreviousMatch => ("上一个匹配项", "Previous Match"),
    NextMatch => ("下一个匹配项", "Next Match"),
    FindInSelection => ("在选定内容中查找", "Find in Selection"),
    ToggleReplace => ("切换替换", "Toggle Replace"),
    WelcomeSubtitle => ("新建项目或打开已有项目。", "Create a project or open an existing one."),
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
    LanguageServiceUnavailable => ("语言服务不可用", "Language service unavailable"),
    Insert => ("插入", "Insert"),
    InvalidFindRange => ("无效的查找范围", "Invalid find range"),
    NoDefinition => ("未找到定义", "No definition found"),
    CannotRename => ("无法重命名此符号", "Cannot rename this symbol"),
    RenameTo => ("重命名为 {name}", "Rename to {name}"),
    NoApplicableChanges => ("无可应用的修改", "No applicable changes"),
    EmptyName => ("名称不能为空", "Name cannot be empty"),
    ChooseDifferentName => ("请输入不同的名称", "Choose a different name"),
    RenameReferences => ("{files} 个文件 · {refs} 处引用", "{files} files · {refs} references"),
    CountingReferences => ("正在统计…", "Counting…"),
    NoCodeActions => ("没有可用的代码操作", "No code actions available"),
    CodeActionCreateMissingVariable => ("创建缺失的变量", "Create missing variable"),
    CodeActionAddSpacesBetweenLetters => ("在字母之间添加空格", "Add spaces between letters"),
    CodeActionConvertToRelativePath => ("转换为相对路径", "Convert to relative path"),
    CodeActionConvertToAbsolutePath => ("转换为绝对路径", "Convert to absolute path"),
    CodeActionWrapWithContentBlock => ("用内容块包裹", "Wrap with content block"),
    CodeActionDecreaseDepthOfHeading => ("提升标题级别", "Decrease depth of heading"),
    CodeActionIncreaseDepthOfHeading => ("降低标题级别", "Increase depth of heading"),
    CodeActionConvertToInlineEquation => ("转换为行内公式", "Convert to inline equation"),
    CodeActionConvertEquationToInline => ("转换为行内公式", "Convert equation to inline"),
    CodeActionConvertToBlockEquation => ("转换为独立公式", "Convert to block equation"),
    CodeActionConvertEquationToBlock => ("转换为独立公式", "Convert equation to block"),
    CodeActionConvertToMultipleLineBlockEquation => ("转换为多行独立公式", "Convert to multiple-line block equation"),
    CodeActionInvertCondition => ("反转条件", "Invert condition"),
    CodeActionInvertIfStatement => ("反转 if 语句", "Invert if statement"),
    CodeActionExtractVariable => ("提取变量", "Extract variable"),
    CodeActionExtractFunction => ("提取函数", "Extract function"),
    CodeActionRemoveUnusedImport => ("移除未使用的导入", "Remove unused import"),
    CodeActionRemoveUnusedVariable => ("移除未使用的变量", "Remove unused variable"),
    CodeActionInlineVariable => ("内联变量", "Inline variable"),
    CodeActionInlineFunction => ("内联函数", "Inline function"),
    CodeActionExportPdf => ("导出为 PDF", "Export PDF"),
    CodeActionExportToPdf => ("导出为 PDF", "Export to PDF"),
    CodeActionExportHtml => ("导出为 HTML", "Export HTML"),
    CodeActionExportToHtml => ("导出为 HTML", "Export to HTML"),
    CodeActionExportToSvg => ("导出为 SVG", "Export to SVG"),
    CodeActionExportToPng => ("导出为 PNG", "Export to PNG"),
    CodeActionCreateMissingFileAt => ("创建缺失的文件 `{path}`", "Create missing file at `{path}`"),
    CodeActionRewriteEquationTo => ("将公式改写为{form}", "Rewrite equation to {form}"),
    CodeActionInline => ("行内公式", "inline"),
    CodeActionInlineEquation => ("行内公式", "inline equation"),
    CodeActionBlock => ("独立公式", "block"),
    CodeActionBlockEquation => ("独立公式", "block equation"),
    CodeActionMultipleLineBlockEquation => ("多行独立公式", "multiple-line block equation"),
    CodeActionWrapInFigureWithACaption => ("将{kind}放入带题注的图表中", "Wrap {kind} in figure with a caption"),
    CodeActionContentBlock => ("内容块", "content block"),
    CodeActionCodeBlock => ("代码块", "code block"),
    CodeActionRawBlock => ("原样文本块", "raw block"),
    CodeActionRaw => ("原样文本", "raw"),
    CodeActionImage => ("图片", "image"),
    CodeActionTable => ("表格", "table"),
    Preview => ("实时预览", "Live Preview"),
    TogglePreview => ("显示或隐藏预览", "Toggle Preview"),
    PreviousPage => ("上一页", "Previous Page"),
    NextPage => ("下一页", "Next Page"),
    JumpToPage => ("跳转到页", "Jump to Page"),
    JumpToSource => ("跳转到源码", "Jump to Source"),
    #[serde(alias = "RevealPreview")]
    JumpToPreview => ("跳转到预览", "Jump to Preview"),
    Pages => ("{current} / {total}", "{current} / {total}"),
    TotalPages => ("共 {total} 页", "Pages: {total}"),
    InvalidPage => ("页码超出范围", "Page number out of range"),
    Zoom => ("缩放", "Zoom"),
    ZoomIn => ("放大", "Zoom In"),
    ZoomOut => ("缩小", "Zoom Out"),
    ResetZoom => ("实际大小", "Reset Zoom"),
    FitWidth => ("适合页宽", "Fit Width"),
    FitPage => ("适合整页", "Fit Page"),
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
    #[serde(alias = "BuildLog")]
    DrawerBuildLog => ("编译日志", "Build Log"),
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
    ExportLatex => ("导出 LaTeX (.tex)…", "Export LaTeX (.tex)…"),
    LatexFormat => ("LaTeX (.tex)", "LaTeX (.tex)"),
    LatexClass => ("文档类", "Document class"),
    LatexFullDocument => ("生成完整文档", "Generate a complete document"),
    LatexBundleBib => ("附带 BibTeX（仅引用的条目）", "Include BibTeX (cited entries only)"),
    LatexStripPrivate => ("移除 BibTeX 私有字段", "Remove private BibTeX fields"),
    LatexBundleAssets => ("附带引用的图片", "Include referenced images"),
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
    Welcome => ("欢迎访问 Typeditor", "Welcome to Typeditor"),
    WelcomeProjects => ("项目", "Projects"),
    WelcomeCustomize => ("自定义", "Customize"),
    SearchProjects => ("搜索项目", "Search projects"),
    NewTypstProject => ("新建 Typst 项目", "New Typst project"),
    WelcomeNewProject => ("新建项目", "New Project"),
    ProjectName => ("项目名称", "Project Name"),
    ProjectLocation => ("位置（父文件夹）", "Location (Parent Folder)"),
    ProjectTarget => ("目标路径", "Target"),
    InvalidProjectName => ("请输入有效的项目名称", "Enter a valid project name"),
    InvalidProjectLocation => ("请选择有效的父文件夹", "Choose a valid parent folder"),
    EmptyProject => ("空白 Typst 项目", "Empty Typst Project"),
    UniverseTemplates => ("Typst Universe 模板", "Typst Universe Templates"),
    SearchTemplates => ("搜索模板", "Search templates"),
    TemplatesLoading => ("正在加载模板", "Loading templates"),
    TemplatesOffline => ("当前离线，仍可使用已缓存的模板", "Offline. Cached templates are still available."),
    CreateProject => ("创建", "Create"),
    CreatingProject => ("正在创建项目", "Creating project"),
    CreateProjectFailed => ("无法创建项目", "Could not create project"),
    ProjectNotEmpty => ("目标已存在且不是空文件夹", "The target exists and is not an empty folder"),
    ImageImportFailed => ("无法导入图片", "Could not import image"),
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
    LayoutWriteShort => ("写作", "Write"),
    Warnings => ("{count} 个警告", "{count} warnings"),
    More => ("更多", "More"),
    WaitingForInput => ("等待响应", "Waiting for input"),
    AssistantStreaming => ("正在生成", "Streaming"),
    References => ("引用", "References"),
    ReferencesSummary => ("{count} 处引用，{files} 个文件", "{count} references in {files} files"),
    ReferencesStale => ("引用已过期，请重新查找", "References changed. Run Find References again."),
    LspReady => ("就绪", "Ready"),
    LspStarting => ("启动中", "Starting"),
    LspStopped => ("已停止", "Stopped"),
    LspFailed => ("失败", "Failed"),
    LspUnavailable => ("不可用", "Unavailable"),
    LspDocs => ("文档", "Docs"),
    RestartTinymist => ("重启 Tinymist", "Restart Tinymist"),
    ShowContextActions => ("显示快速修复", "Show Context Actions"),
    GoToDefinition => ("转到定义", "Go to Definition"),
    FindReferences => ("查找引用", "Find References"),
    RenameSymbol => ("重命名符号", "Rename Symbol"),
    SelectTextFirst => ("请先选择文本", "Select text first"),
    NothingToPaste => ("剪贴板中没有可粘贴的文本", "No text to paste"),
    DocumentClosing => ("文档正在关闭", "Document is closing"),
    RasterTime => ("绘制耗时", "Raster time"),
    CompileTime => ("编译耗时", "Compile time"),
    ComemoCache => ("comemo 缓存", "comemo cache"),
    Workers => ("工作线程", "Workers"),
    RenderingAndFrames => ("240 Hz 渲染与帧率", "240 Hz rendering and frames"),
    CompilationAndCache => ("编译与缓存", "Compilation and cache"),
    ActiveProcesses => ("活跃进程", "Active processes"),
    ProcessName => ("名称", "Name"),
    ProcessStatus => ("状态", "Status"),
    ProcessRunning => ("运行中", "Running"),
    TooltipSync => ("跟随编辑器光标定位预览", "Scroll the preview to follow the editor cursor"),
    TooltipDarkPaper => ("仅改变预览纸色，导出保留原色", "Change preview paper only. Exports keep the original colors."),
    TooltipExport => ("选择格式、页码范围和保存位置", "Choose a format, page range, and destination"),
    UiFrameTime => ("界面帧耗时", "UI frame"),
    LastCompile => ("上次编译", "Last compile"),
    TooltipPerformance => ("查看编译、绘制和内存占用", "View build time, rendering time, and memory use"),
    SearchSettings => ("搜索设置…", "Search settings…"),
    SettingsMatches => ("匹配项", "Matches"),
    Interface => ("界面", "Interface"),
    Animations => ("动效", "Motion"),
    FontGroup => ("字体", "Font"),
    EditorBehavior => ("编辑行为", "Editing"),
    SaveGroup => ("保存", "Saving"),
    CompilerGroup => ("编译", "Compilation"),
    SourcesGroup => ("字体与宏包", "Fonts and packages"),
    BibSettings => ("参考文献与 BibTeX", "Bibliography & BibTeX"),
    BibDefaultView => ("默认视图", "Default view"),
    BibViewHint => ("选择打开文献文件时显示条目还是源码。", "Choose which view opens for bibliography files."),
    BibDefaultSort => ("默认排序", "Default sort"),
    BibSortHint => ("选择文献条目的初始顺序。", "Choose the initial order of bibliography entries."),
    BibAuthorsHint => ("在条目中显示作者。", "Show authors on entries."),
    BibVenueYearHint => ("在条目中显示发表刊会和年份。", "Show publication venues and years on entries."),
    BibTagsHint => ("在条目中显示标签。", "Show tags on entries."),
    BibDoiUrlHint => ("在条目中显示 DOI 和网址。", "Show DOI and URL links on entries."),
    BibAbstractHint => ("在条目中显示摘要。", "Show abstracts on entries."),
    BibCitedBadgeHint => ("在条目中显示引用状态和次数。", "Show citation status and counts on entries."),
    BibEditing => ("编辑条目", "Entry editing"),
    BibTagPresets => ("标签预设", "Tag presets"),
    BibTagPresetsHint => ("用逗号分隔条目编辑器中建议的标签。", "Separate suggested tags for the entry editor with commas."),
    BibNoTagPresets => ("无预设", "No presets"),
    BibStripPrivateFields => ("移除私有字段", "Strip private fields"),
    BibStripPrivateFieldsHint => ("精简导出时省略私有字段。", "Omit private fields when exporting a slim bibliography."),
    BibEntries => ("条目", "Entries"),
    BibSource => ("源码", "Source"),
    BibSourceOrder => ("源码顺序", "Source order"),
    BibYear => ("年份", "Year"),
    BibAuthor => ("作者", "Author"),
    BibTitle => ("标题", "Title"),
    BibCitations => ("引用次数", "Citations"),
    BibAuthors => ("作者", "Authors"),
    BibVenueYear => ("刊会与年份", "Venue and year"),
    BibTags => ("标签", "Tags"),
    BibDoiUrl => ("DOI 与网址", "DOI and URL"),
    BibAbstract => ("摘要", "Abstract"),
    BibCitedBadge => ("引用徽标", "Citation badge"),
    BibAdd => ("添加条目", "Add Entry"),
    BibEdit => ("编辑条目", "Edit entry"),
    BibDelete => ("删除条目", "Delete entry"),
    BibDeleted => ("已删除条目", "Entry deleted"),
    BibPin => ("置顶条目", "Pin entry"),
    BibUnpin => ("取消置顶", "Unpin entry"),
    BibCopyKey => ("复制引用键", "Copy citation key"),
    BibType => ("条目类型", "Entry type"),
    BibKey => ("引用键", "Citation key"),
    BibVenue => ("发表刊会", "Venue"),
    BibDoi => ("DOI", "DOI"),
    BibUrl => ("网址", "URL"),
    BibDuplicateKey => ("引用键已存在。", "This citation key already exists."),
    BibInvalidKey => ("引用键无效。", "Invalid citation key."),
    BibInvalidValue => ("字段值无效。", "Invalid field value."),
    BibStale => ("文献文件已更改，请重新打开条目。", "The bibliography changed. Reopen the entry."),
    BibCitedCount => ("已引用 {count} 次", "Cited {count}×"),
    BibUncited => ("未引用", "Uncited"),
    BibCited => ("已引用", "Cited"),
    BibAll => ("全部", "All"),
    BibDisplay => ("显示", "Display"),
    BibExportSlim => ("精简导出 .bib", "Export Slim .bib"),
    BibReorder => ("重排条目", "Reorder entries"),
    BibFilter => ("筛选", "Filter"),
    BibSort => ("排序", "Sort"),
    BibSearch => ("搜索条目…", "Search entries…"),
    BibNoEntries => ("没有条目", "No entries"),
    ExportGroup => ("导出默认值", "Export defaults"),
    PreviewGroup => ("预览", "Preview"),
    PerformanceGroup => ("性能", "Performance"),
    ConnectionGroup => ("连接", "Connection"),
    SessionGroup => ("会话默认值", "Session defaults"),
    ContextGroup => ("上下文", "Context"),
    DisabledOption => ("请先启用父选项", "Enable the parent option first"),
    ResetHeight => ("重置行高", "Reset line height"),
    Connected => ("已连接", "Connected"),
    Connecting => ("正在连接…", "Connecting…"),
    Disconnected => ("连接断开", "Disconnected"),
    CopySource => ("复制源码", "Copy source"),
    Unverified => ("未验证", "Unverified"),
    Model => ("模型", "Model"),
    ModelSwitched => ("已切换模型：{name}", "Switched model: {name}"),
    HarnessSwitched => ("已切换至 {name}", "Switched to {name}"),
    OptionDefault => ("下次会话默认值", "Default for next session"),
    CurrentValue => ("当前", "Current"),
    FetchingCommands => ("正在获取命令…", "Fetching commands…"),
    NoCommands => ("当前助手未提供命令或技能", "No commands or skills available"),
    Skill => ("技能", "Skill"),
    CommandKind => ("命令", "Command"),
    HistoryUnavailable => ("此助手不支持历史会话", "History unavailable"),
    NoLimit => ("上限未提供", "Limit unknown"),
    Used => ("已用", "Used"),
    Expired => ("已失效", "Expired"),
    Allowed => ("已允许", "Allowed"),
    Denied => ("已拒绝", "Denied"),
    Answered => ("已回答", "Answered"),
    PendingReview => ("条待发送评论", "pending comments"),
    NoCancel => ("不可取消", "Cannot cancel"),
    Obsidian => ("深色 · 黑曜石", "Dark · Obsidian"),
    Agent => ("AI / 智能体", "AI / Agent"),
    HarnessDetecting => ("正在检测", "Detecting"),
    AgentBackend => ("默认 Agent 后端", "Default Agent Backend"),
    Reasoning => ("思考等级", "Reasoning Effort"),
    Fast => ("快速模式", "Fast Mode"),
    AutoSelection => ("自动附带选区", "Include Selection"),
    SpreadHint => ("并排显示连续两页。", "View adjacent pages side by side."),
    MoveEarlier => ("上移", "Move up"),
    MoveLater => ("下移", "Move down"),
    SystemOpen => ("用系统默认应用打开", "Open with default application"),
    HarnessName => ("显示名称", "Display name"),
    Undeclared => ("未声明", "Undeclared"),
    HarnessArgs => ("附加参数", "Arguments"),
    HarnessModel => ("默认模型", "Default model"),
    HarnessProtocol => ("通信协议", "Protocol"),
    HarnessReset => ("恢复默认", "Restore defaults"),
    HarnessNew => ("自定义助手", "Custom harness"),
    UiFrameP99 => ("UI 帧耗时 P99", "UI frame time P99"),
    GpuUpload => ("GPU 上传量", "GPU upload"),
    InlayHint => ("在代码内显示辅助信息。", "Show contextual hints in code."),
    ParamHint => ("在函数调用处显示参数名。", "Show parameter names in calls."),
    TypeHint => ("在声明旁显示推断类型。", "Show inferred declaration types."),
    NameHint => ("在助手列表中显示的名称。", "Name shown in the harness list."),
    ArgsHint => ("每行填写一个启动参数。", "Enter one launch argument per row."),
    ModelHint => ("留空使用助手的默认模型。", "Leave empty to use the harness default model."),
    ProtocolHint => ("编辑器与助手之间使用的通信协议。", "Transport used between the editor and the harness."),
    AutoHint => ("将当前选中的文字作为上下文。", "Use selected text as context."),
    PathHint => ("留空使用后端默认路径。", "Leave empty to use the default path."),
    LanguageHint => ("可导入自定义 JSON 语言包。", "Import a custom JSON translation."),
    ThemeHint => ("更改工作台和编辑器的配色。", "Workbench and editor colors."),
    SidebarHint => ("固定占宽或浮动覆盖编辑区。", "Dock beside or float over the editor."),
    MotionHint => ("减少面板与跳转动画。", "Reduce panel and navigation motion."),
    FontHint => ("用于拉丁字母、数字和代码。", "Latin letters, numbers and code."),
    SizeHint => ("编辑区文字大小，单位为像素。", "Editor text size in pixels."),
    LeadingHint => ("按字号调整行间距离。", "Scale line spacing by font size."),
    LigatureHint => ("合并字体支持的连续符号。", "Join supported symbol sequences."),
    Minimap => ("代码缩略图", "Editor Minimap"),
    MinimapWidth => ("缩略图宽度", "Minimap Width"),
    MinimapWidthHint => ("限制缩略图的最大宽度，窄窗口会自动缩小。", "Limit minimap width. It shrinks to fit narrow panes."),
    MinimapHint => ("在较宽的编辑区显示文档概览。", "Show the document overview in wide editors."),
    WrapHint => ("按编辑区域宽度换行。", "Wrap lines at the editor edge."),
    TabHint => ("每个制表符占用的空格数。", "Spaces per tab stop."),
    AutoSave => ("自动保存", "Auto Save"),
    AutoSaveHint => ("停止输入 1 秒后或切换标签/失焦时自动保存，保留 Ctrl+S 手动保存。", "Save after 1 second of inactivity, when switching tabs or on focus loss. Ctrl+S still saves manually."),
    FormatHint => ("保存前运行 typstyle。", "Run typstyle before saving."),
    MathHint => ("光标进入公式时显示源码。", "Reveal source at the caret."),
    RefHint => ("显示引用内容而非标识符。", "Show references in place of keys."),
    FootnoteHint => ("将脚注显示为紧凑标记。", "Show compact footnote markers."),
    ImageHint => ("悬停图片路径可预览缩略图。", "Preview image paths on hover."),
    CompileHint => ("选择何时更新预览。", "Choose when to update the preview."),
    DelayHint => ("合并短时间内的连续编辑。", "Coalesce rapid edits."),
    FontsHint => ("为 Typst 添加本地字体。", "Add local fonts for Typst."),
    ScanHint => ("允许文档使用系统安装的字体。", "Use fonts installed on this device."),
    CacheHint => ("指定本地宏包的存放位置。", "Choose a local package directory."),
    PdfHint => ("用于新建 PDF 导出任务。", "Standard for new PDF exports."),
    PngHint => ("设置导出位图的清晰度。", "Resolution for exported images."),
    SyncHint => ("选择光标移动是否联动预览。", "Follow the editor caret in preview."),
    PaperHint => ("仅更改屏幕上的纸张外观。", "Change on-screen paper only."),
    ZoomHint => ("打开项目时的页面大小。", "Page size when opening a project."),
    MemoryHint => ("限制已渲染页面占用的内存。", "Limit cached page memory."),
    WorkerHint => ("并行渲染可见页面。", "Render visible pages in parallel."),
    HudHint => ("显示缓存、线程和渲染指标。", "Show cache and rendering metrics."),
    GeneralAppearance => ("外观与行为", "Appearance & Behavior"),
    EditorFonts => ("编辑器", "Editor"),
    TypstEngine => ("构建、编译与语言服务", "Build & Language Services"),
    Themes => ("外观与主题", "Appearance & Theme"),
    UiLanguage => ("界面与语言", "Interface & Language"),
    GeneralEditing => ("常规与编辑", "General & Editing"),
    Typography => ("字体与排版", "Fonts & Typography"),
    InlineHints => ("内联提示与遮罩", "Hints & Concealment"),
    Tools => ("工具链与 Tinymist LSP", "Toolchains & Tinymist LSP"),
    Output => ("预览与导出", "Preview & Export"),
    AgentGroup => ("AI 智能体", "AI Agents"),
    ConfigureAgent => ("智能体配置", "Agent Configuration"),
    Pair => ("自动补全成对符号（含 $|$）", "Auto-pair delimiters (including $|$)"),
    PairHint => ("输入起始符号时插入配对符号。", "Insert a closing delimiter as you type."),
    Service => ("启用 Tinymist 语言服务", "Enable Tinymist language server"),
    ServiceHint => ("提供补全、诊断与内联提示。", "Provide completions, diagnostics and hints."),
    Bundled => ("内置", "Bundled"),
    Override => ("留空使用内置 Tinymist，或选择绝对路径。", "Leave empty for bundled Tinymist or select an absolute path."),
    Restart => ("重启服务", "Restart service"),
    CheckVersion => ("正在验证…", "Verifying…"),
    FixedHarness => ("不能删除内置助手", "Built-in agents cannot be removed"),
    NoFontDirectory => ("请先添加字体目录", "Add a font directory first"),
    FirstFont => ("已在列表首位", "Already first in the list"),
    LastFont => ("已在列表末位", "Already last in the list"),
    NoHistory => ("没有可跳转的设置页面", "No settings page in this direction"),
    EnableService => ("请先启用 Tinymist 语言服务", "Enable the Tinymist language server first"),
    NoSources => ("无其他可选来源", "No other sources available"),
    SourceList => ("选择来源", "Select source"),
    Incompatible => ("内置版本不匹配", "Unexpected bundled version"),
    Scan => ("重新扫描", "Rescan"),
    FileCount => ("字体文件数", "Font files"),
    RestorePage => ("恢复本页默认", "Restore page defaults"),
    Done => ("完成", "Done"),
    CustomJson => ("自定义 JSON", "Custom JSON"),
    SidebarDefault => ("侧栏默认模式", "Default Sidebar Mode"),
    Docked => ("固定停靠", "Docked"),
    Floating => ("浮动浮层", "Floating Overlay"),
    PrimaryFont => ("主字体", "Primary Code Font"),
    FallbackFonts => ("回退字体", "Fallback Fonts"),
    FontPriority => ("优先使用所选字体补全缺失字形。", "Try this font first for missing glyphs."),
    OtherFont => ("其他字体…", "Other Font…"),
    RemoveFont => ("移除回退字体", "Remove Fallback Font"),
    FontSample => ("中文排版 · かな · 한글 · ∫ α → β", "Typography · 中文 · かな · 한글 · ∫ α → β"),
    LineHeight => ("行高", "Line Height"),
    Ligatures => ("字体连字", "Font Ligatures"),
    TabWidth => ("Tab 宽度", "Tab Width"),
    InlineRendering => ("行内折叠渲染", "Inline Rendering"),
    MathRendering => ("公式渲染", "Math Rendering"),
    AllMath => ("全部公式", "All Equations"),
    DisplayMath => ("仅块级公式", "Display Equations Only"),
    MathOff => ("关闭", "Off"),
    InlineReferences => ("文献与交叉引用折叠", "Citations and Cross-References"),
    InlineFootnotes => ("脚注折叠", "Footnotes"),
    ImageHover => ("图片路径悬停缩略图", "Image Thumbnails on Hover"),
    MediaFit => ("适屏", "Fit"),
    MediaPixels => ("原始像素", "Actual Pixels"),
    BinaryFile => ("二进制文件", "Binary File"),
    LargeFile => ("大文件", "Large File"),
    BinaryExplanation => ("文件包含二进制数据，仅显示文件信息。", "This file contains binary data. Only file information is shown."),
    LargeExplanation => ("文件超过 256 MiB 编辑限制，仅显示文件信息。", "This file exceeds the 256 MiB editor limit. Only file information is shown."),
    ExternalPdf => ("外部 PDF 文档", "External PDF"),
    PdfExplanation => ("此 PDF 是外部附件，可在系统默认的 PDF 阅读器中查看。", "This PDF attachment opens in your default PDF viewer."),
    OpenPdfViewer => ("使用系统阅读器打开", "Open in Default Viewer"),
    ImageFailed => ("无法解码图片，请检查文件格式。", "Could not decode the image. Check the file format."),
    MediaLoading => ("正在加载图片…", "Loading image…"),
    MenuFile => ("文件", "File"),
    MenuEdit => ("编辑", "Edit"),
    MenuView => ("查看", "View"),
    MenuGo => ("转到", "Go"),
    MenuBuild => ("编译", "Build"),
    MoreMenus => ("更多菜单", "More menus"),
    FilterErrors => ("筛选错误", "Filter errors"),
    FilterWarnings => ("筛选警告", "Filter warnings"),
    LogIssues => ("仅显示错误和警告", "Errors and warnings only"),
    LogSuccess => ("成功", "OK"),
    LogWarning => ("警告", "WARN"),
    LogFailure => ("失败", "FAIL"),
    LogCounts => ("{files} 个文件 · {errors} 错误 · {warnings} 警告", "Files {files} · Errors {errors} · Warnings {warnings}"),
    LogPages => ("{pages} 页", "{pages}p"),
    LogKept => ("保留 {pages} 页", "kept {pages}p"),
    LogOmitted => ("另有 {count} 条诊断未显示", "{count} more diagnostics omitted"),
    LogStarted => ("开始导出", "Export started"),
    LogProduced => ("已生成 {count} 个文件", "Files written {count}"),
    QuoteAll => ("引用全文", "Quote all"),
    MenuHelp => ("帮助", "Help"),
    About => ("关于 Typeditor", "About Typeditor"),
    AboutSubtitle => ("本地 Typst 集成开发环境", "Local Typst IDE"),
    CopyVersionInfo => ("复制版本信息", "Copy Version Info"),
    Acknowledgments => ("开源致谢", "Open-Source Acknowledgments"),
    CreditTypst => ("编译、排版、渲染、PDF / SVG 导出与 typst-ide", "Compilation, layout, rendering, PDF / SVG export and typst-ide"),
    CreditGpui => ("GPU 加速的原生桌面界面框架", "GPU-accelerated native desktop UI framework"),
    CreditComponents => ("桌面界面组件", "Desktop UI components"),
    CreditTypstyle => ("通过 typstyle-core 在进程内格式化 Typst 源码", "In-process Typst formatting with typstyle-core"),
    CreditMitex => ("将 LaTeX 数学公式编译为 Typst", "LaTeX-to-Typst math compilation"),
    CreditTinymist => ("随附的 Typst 语言服务器（LSP）", "Bundled Typst language server (LSP)"),
    CreditRipgrep => ("并行工作区搜索 · grep-searcher、grep-regex、ignore、globset", "Parallel workspace search · grep-searcher, grep-regex, ignore, globset"),
    CreditRopey => ("增量 UTF-8 / UTF-16 文本缓冲区", "Incremental UTF-8 / UTF-16 rope text buffer"),
    CreditSyntect => ("AI 对话代码块的离线语法高亮", "Offline syntax highlighting for AI chat code blocks"),
    CreditRayon => ("多核数据并行处理", "Multi-core data parallelism"),
    CreditBlake3 => ("页面缓存与安全替换校验的内容哈希", "Content hashing for page caching and safe replacement checks"),
    CreditNotify => ("跨平台文件系统监控", "Cross-platform filesystem monitoring"),
    CreditFonts => ("字体检测与度量", "Font inspection and metrics"),
    CreditIcons => ("界面矢量图标设计参考", "Design references for vector UI icons"),
    NewDocument => ("新建文档", "New Document"),
    ToggleLeft => ("切换左侧栏", "Toggle Left Sidebar"),
    ToggleBottom => ("切换底部面板", "Toggle Bottom Panel"),
    ToggleLive => ("切换实时预览", "Toggle Live Preview"),
    ToggleAssistant => ("切换 AI 助手", "Toggle AI Assistant"),
    HistoryBack => ("后退", "Go Back"),
    HistoryForward => ("前进", "Go Forward"),
    Assistant => ("AI 助手", "AI Assistant"),
    AssistantHint => ("选中文字或添加文件，开始提问", "Select text or attach a file to start a conversation."),
    AttachSelection => ("附带当前选区", "Attach selection"),
    NoHarness => ("没有启用的助手", "No enabled harness"),
    BinaryContext => ("草稿或引用包含二进制数据", "Binary data in draft or reference"),
    AttachFile => ("添加选区或打开的文件", "Attach selection or open file"),
    Configure => ("配置", "Configure"),
    NeedProject => ("请先打开项目", "Open a project first"),
    Stopping => ("正在停止", "Stopping"),
    RemoveContext => ("移除引用", "Remove reference"),
    Streaming => ("正在生成", "Generating"),
    Stopped => ("已停止生成", "Generation stopped"),
    CheckingHarness => ("正在检测助手", "Checking harnesses"),
    AskFix => ("问 AI 修复", "Ask AI to Fix"),
    FixPrompt => ("请分析以下 Typst 编译信息，解释原因并给出修改建议。", "Please explain these Typst build diagnostics and suggest a fix."),
    ExportLog => ("导出日志", "Export Log"),
    CopyLog => ("复制日志", "Copy Log"),
    CompileMode => ("实时编译模式", "Compilation Mode"),
    LiveBuild => ("实时增量 Watch", "Live Incremental Watch"),
    SaveBuild => ("仅保存时编译", "On Save"),
    ManualBuild => ("手动编译", "Manual"),
    Debounce => ("防抖策略", "Debounce"),
    Adaptive => ("自适应 EWMA", "Adaptive EWMA"),
    CustomDelay => ("自定义毫秒数", "Custom Delay (ms)"),
    FontPaths => ("额外字体目录", "Additional Font Directories"),
    AddFolder => ("添加目录", "Add Directory"),
    RemoveFolder => ("移除目录", "Remove Directory"),
    SystemFonts => ("扫描系统字体", "Scan System Fonts"),
    PackageCache => ("本地宏包缓存路径", "Local Package Cache"),
    SystemDefault => ("系统默认", "System Default"),
    DefaultPdf => ("默认导出标准", "Default PDF Standard"),
    DefaultDpi => ("默认 PNG 分辨率", "Default PNG Resolution"),
    DefaultZoom => ("默认缩放", "Default Zoom"),
    RasterThreads => ("渲染工作线程数", "Rendering Workers"),
    DetailedHud => ("240 Hz 性能浮层详情", "240 Hz HUD Details"),
    CommandColumn => ("操作", "Action"),
    InvalidSetting => ("请检查输入值", "Check the entered value"),
    // Perf HUD GPU/CPU
    HudCpuUsage => ("CPU 利用率", "CPU Utilization"),
    HudGpuUsage => ("GPU 利用率", "GPU Utilization"),
    HudDedicatedMemory => ("显存", "Dedicated GPU Memory"),
    HudOther => ("其他", "Other"),

    // Bib manager diagnostics
    BibDiagnosticSummary => ("发现 {count} 处 BibTeX 格式问题 · 第 {line} 行第 {column} 列：{reason}", "BibTeX format issues: {count} · Line {line}, column {column}: {reason}"),
    BibLocateSource => ("定位源码", "Locate in source"),
    BibOpenSource => ("打开源码", "Open source"),
    BibParseFailure => ("无法解析任何文献条目，请在源码中修正 BibTeX 格式问题。", "No bibliography entries could be parsed. Open the source to fix the BibTeX format issues."),
    BibDuplicateBadge => ("重复键", "Duplicate key"),
    BibUnexpectedText => ("意外的文本", "Unexpected text"),
    BibExpectedType => ("@ 后缺少指令类型", "Expected a directive type after @"),
    BibExpectedOpen => ("缺少左花括号或左圆括号", "Expected an opening brace or parenthesis"),
    BibUnterminatedComment => ("注释块未闭合", "Unterminated comment block"),
    BibExpectedMacroName => ("缺少字符串宏名称", "Expected a string macro name"),
    BibExpectedEquals => ("缺少等号", "Expected an equals sign"),
    BibExpectedClose => ("缺少结束括号", "Expected a closing delimiter"),
    BibExpectedKey => ("缺少引用键", "Expected a citation key"),
    BibExpectedCommaOrClose => ("缺少逗号或结束括号", "Expected a comma or closing delimiter"),
    BibExpectedFieldName => ("缺少字段名", "Expected a field name"),
    BibExpectedValue => ("缺少字段值", "Expected a field value"),
    BibUnterminatedBrace => ("字段值的花括号未闭合", "Unterminated braced value"),
    BibUnterminatedQuote => ("字段值的引号未闭合", "Unterminated quoted value"),

    // AI overhaul keys
    AiApprovalMode => ("权限模式", "Approval mode"),
    AiFullAccess => ("完全权限 (默认)", "Full access (default)"),
    AiAsk => ("每次询问", "Ask each time"),
    AiToolCompleted => ("已完成", "Completed"),
    AiToolRunning => ("运行中", "Running"),
    AiToolFailed => ("失败", "Failed"),
    AiCompactionRunning => ("正在压缩上下文…", "Compacting context…"),
    AiCompactionCompleted => ("上下文已压缩", "Context compacted"),
    AiThought => ("已思考", "Thought"),

    // AI protocol closure
    AiRetry => ("重试", "Retry"),
    AiRetrying => ("正在重试…", "Retrying…"),
    AiRateLimited => ("请求过于频繁", "Rate limited"),
    AiReconnect => ("重新连接", "Reconnect"),
    AiJumpToLatest => ("跳转到最新消息", "Jump to latest message"),
    AiCompactContext => ("压缩当前会话的上下文", "Compact the current conversation context"),
    AiStartFresh => ("开始新会话", "Start a new conversation"),
    AiSlashHasAttachments => ("请先移除附件和待发送的评论", "Remove attachments and pending comments before running this command"),
    AiDropInvalidFile => ("只能引用项目内不超过 16 MiB 的文件", "Only workspace files up to 16 MiB can be referenced"),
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

struct Translations;

impl<'de> Visitor<'de> for Translations {
    type Value = HashMap<TextKey, String>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON object mapping TextKey names to strings")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut entries = HashMap::new();
        while let Some((name, value)) = map.next_entry::<String, String>()? {
            let Some(key) = TextKey::from_catalog_name(&name) else {
                continue;
            };
            if entries.insert(key, value).is_some() {
                return Err(A::Error::custom(format!(
                    "duplicate translation for {key:?}"
                )));
            }
        }
        Ok(entries)
    }
}

impl I18nBundle {
    /// Create a bundle from a flat JSON object of translation overrides.
    /// Missing keys use English for `Locale::EnUs` and Simplified Chinese otherwise.
    /// All values must be strings. Entries for unknown keys are ignored.
    /// Duplicate known keys (including aliases), trailing input, empty known
    /// translations and mismatched placeholders in known translations are errors.
    pub fn from_json(locale: Locale, json: &str) -> Result<Self, CatalogError> {
        let mut parser = serde_json::Deserializer::from_str(json);
        let overrides = parser.deserialize_map(Translations)?;
        parser.end()?;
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

    /// Use the built-in translations for the locale without any overrides.
    /// Custom locales use Simplified Chinese until overrides are loaded.
    #[cfg(feature = "tokens")]
    pub fn builtin(locale: Locale) -> Self {
        Self {
            locale,
            ..Self::default()
        }
    }
}

impl Translator for I18nBundle {
    fn locale(&self) -> &Locale {
        &self.locale
    }
    fn text(&self, key: TextKey) -> &str {
        self.overrides.get(&key).map_or_else(
            || match self.locale {
                Locale::EnUs => key.en_us(),
                _ => key.zh_cn(),
            },
            String::as_str,
        )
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
        assert_eq!(bundle.text(TextKey::AiKeep), "保留");
        assert_eq!(bundle.text(TextKey::AiRevert), "还原");
        assert_eq!(bundle.text(TextKey::AiComment), "评论");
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
            "{} {}",
            "[]",
            r#"{"FutureKey":null}"#,
            r#"{"WelcomeTemplates":[]}"#,
            r#"{"Save":true}"#,
            r#"{"FutureKey":"bad\q"}"#,
            r#"{"FutureKey":"unfinished"#,
            r#"{"Pages":"{total}"}"#,
            r#"{"Errors":"{number}"}"#,
            r#"{"FootnoteMarker":"[Note]"}"#,
            r#"{"Save":" "}"#,
        ] {
            assert!(I18nBundle::from_json(Locale::EnUs, json).is_err());
        }
    }

    #[test]
    fn catalog_ignores_unrecognized_strings_but_text_key_deserialization_stays_strict() {
        let bundle = I18nBundle::from_json(
            Locale::EnUs,
            r#"{"FutureKey":" ","Save":"Save document","FutureKey":"{unfinished"}"#,
        )
        .unwrap();
        assert_eq!(bundle.text(TextKey::Save), "Save document");
        assert_eq!(bundle.text(TextKey::OpenFile), "Open File");
        for name in [r#""FutureKey""#, r#""WelcomeTemplates""#] {
            assert!(serde_json::from_str::<TextKey>(name).is_err());
        }
    }

    #[test]
    fn english_json_uses_english_for_missing_keys() {
        let bundle = I18nBundle::from_json(Locale::EnUs, r#"{"Save":"Save File"}"#).unwrap();
        assert_eq!(bundle.text(TextKey::Save), "Save File");
        assert_eq!(bundle.text(TextKey::OpenFile), "Open File");
    }

    #[test]
    fn retired_proposal_keys_do_not_override_review_actions() {
        let bundle = I18nBundle::from_json(
            Locale::EnUs,
            r#"{
                "AcceptHunk":" ",
                "RejectHunk":" ",
                "PreviewDiff":" ",
                "AcceptAll":" ",
                "RejectAll":" ",
                "AiKeep":"Keep edit"
            }"#,
        )
        .unwrap();
        assert_eq!(bundle.text(TextKey::AiKeep), "Keep edit");
        assert_eq!(bundle.text(TextKey::AiRevert), "Revert");
        assert_eq!(bundle.text(TextKey::AiComment), "Comment");
    }

    #[test]
    fn previous_key_names_load_and_serialize_as_canonical_names() {
        let bundle = I18nBundle::from_json(
            Locale::EnUs,
            r#"{"BuildLog":"Compile log","RevealPreview":"Locate in preview"}"#,
        )
        .unwrap();
        assert_eq!(bundle.text(TextKey::DrawerBuildLog), "Compile log");
        assert_eq!(bundle.text(TextKey::JumpToPreview), "Locate in preview");
        for (key, name, alias) in [
            (
                TextKey::DrawerBuildLog,
                r#""DrawerBuildLog""#,
                r#""BuildLog""#,
            ),
            (
                TextKey::JumpToPreview,
                r#""JumpToPreview""#,
                r#""RevealPreview""#,
            ),
        ] {
            assert_eq!(serde_json::from_str::<TextKey>(alias).unwrap(), key);
            assert_eq!(serde_json::to_string(&key).unwrap(), name);
        }
    }

    #[test]
    fn duplicate_keys_are_rejected_after_resolving_aliases() {
        for (json, key) in [
            (r#"{"Save":"a","Save":"b"}"#, TextKey::Save),
            (
                r#"{"BuildLog":"a","DrawerBuildLog":"b"}"#,
                TextKey::DrawerBuildLog,
            ),
            (
                r#"{"JumpToPreview":"a","RevealPreview":"b"}"#,
                TextKey::JumpToPreview,
            ),
        ] {
            let expected = format!("duplicate translation for {key:?}");
            let err = I18nBundle::from_json(Locale::EnUs, json).unwrap_err();
            assert!(err.to_string().starts_with(&expected), "{err}");
            #[cfg(feature = "tokens")]
            {
                let err = I18nBundle::with_overrides(Locale::EnUs, json).unwrap_err();
                assert!(err.to_string().starts_with(&expected), "{err}");
            }
        }
    }
}
