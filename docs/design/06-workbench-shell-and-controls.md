- **Scope**: 工作台窗口结构、响应式布局、状态反馈、设置与通用控件。
- **Authoritative Code**: `crates/app/src/shell/chrome/mod.rs`、`crates/app/src/shell/chrome/controls.rs`、`crates/app/src/shell/pane_grid.rs`、`crates/app/src/shell/title.rs`。
- **Supersedes**: 原设计文档 01、08、10、11、13、14、16、19 中的工作台与控件条款。

# 06 · 工作台与控件

以下未加前缀的 Rust 路径相对 `crates/app/src/shell/`。尺寸为逻辑 px。共享颜色、焦点与动效见 [05 · 设计系统与动效](05-design-system-tokens-and-motion.md)，会话交互见 [04 · AI 会话与审阅](04-ai-harnesses-and-review.md)。

## 窗口树与布局约束

`chrome/mod.rs` 的 `window_frame`、`workspace`、`panes`、`overlays` 组合以下逻辑结构。`PaneGrid` 统一求解各槽位，`surface.rs` 提供面板外框与弹出层，`chrome/controls.rs` 提供按钮、徽标和工具开关。

`mod.rs` 的 `window_options` 统一请求 `WindowDecorations::Client`。X11 会话没有合成器时，GPUI 自动回退到 `Server`。Wayland 合成器也可以授予 `Server`。运行时布局读取窗口实际获准的 `Decorations` 和当前贴边状态。

`gpui_component::Root` 通过 `WindowBorder` 包裹工作台。`content_bounds` 以窗口为坐标系，在 `Client` 模式下每条未贴边的边减去该侧阴影和 1 px 框线，贴边侧保留至视口边缘。`Server` 模式下内容区等于视口。下文的 W、H 分别为内容区内宽、内高。标题栏、工作区、状态栏和弹层以这块内容区布局。

```text
WindowFrame
├─ MainToolbar
├─ WorkspacePaneGrid
│  ├─ ActivityRail
│  ├─ Sidebar
│  ├─ Center
│  │  ├─ Editor / Preview
│  │  └─ Drawer
│  └─ Assistant
├─ StatusBar
└─ Overlays · 拖柄、浮动工具栏、菜单、HUD、对话框
```

每个面板按 `IslandFrame → PaneHeader + PaneViewport` 组织。`crates/theme/src/contracts/mod.rs` 定义 `ISLAND_GAP = 6`、`PANE_PADDING_X = 8` 和 `WORKSPACE_MIN_HEIGHT = 160`。`crates/theme/src/tokens/chrome.rs` 定义 `PANE_TITLE_X = 12`。内容与标题分别沿对应基线对齐。

`navigation.rs` 统一切换活动标签。切换至媒体、移除文本标签或关闭工程时，先停用原编辑器，释放其缩略图栏纹理。`project.rs` 用 `DiskStamp` 保存上次确认的磁盘长度和 BLAKE3 摘要。重新绑定工程时校验基线，仅传递本地修改，避免为磁盘版本再保留一份 Rope。

出现磁盘冲突时，编辑区的「重新加载磁盘版本」在当前标签内读取磁盘内容。冲突提示同时提供「另存为」。

### 参考文献条目视图

`.bib` 标签的面包屑提供 26 px 高、R4 的「条目 | 源码」分段按钮，Write 布局同样保留该入口。源码显示纯文本编辑器，条目显示按需创建的 `BibManagerView`。两者的编辑与撤销契约见 [03 · BibTeX 源码与条目](03-editor-preview-and-lsp-ux.md#bibtex-源码与条目)。

紧凑条目卡片以标题和引用键为主，按设置显示其他字段。列表支持文本搜索，按引用状态、条目类型或标签筛选，以及按源码顺序、年份、作者、标题或引用次数排序。操作包括添加、编辑、删除、复制引用键、置顶与取消置顶。标签保存在 `keywords`，置顶状态由 `BibSidecar` 按工程相对路径存入 `.typeditor/bib-meta.json`。仅在按源码顺序排列且未应用搜索或筛选时可拖动重排。卡片通过 `MotionTransition` 仅以位移过渡，减少动态效果时直接定位。

精简导出按源码顺序保留有引用的条目及字符串、前导定义，可按设置移除私有字段。引用状态取自[工程源码引文统计](03-editor-preview-and-lsp-ux.md#实时引文补全与悬停)。

### 四个调整边界

`pane_grid.rs` 中 `Dock::preferred` 按内容区内宽 W、内高 H 计算自动值。`PaneGrid::solve` 约束可用空间，`Workbench::solve_grid` 将结果与当前动效槽位合并。窗口暂时缩小不会覆盖用户尺寸偏好。

| 边界 | 自动值 | 约束与降级 |
|---|---|---|
| Sidebar | `clamp(0.165W, 240, 340)` | 仅 Split 可固定，最小宽 184。空间不足时脱离固定槽位，按浮动布局显示。 |
| Assistant | `clamp(0.24W, 320, 480)` | 固定最小宽 260。扣除中央区后不足 `260 + 6` 时覆盖显示。 |
| Drawer | `clamp(0.26H, 180, 320)` | `METRICS.drawer_height = 180` 为自动下限，拖动下限 120。扣除工作区保留高 160 和间隔 6 后不足 120 时覆盖底部。 |
| 编辑器与预览 | `editor_fraction = 0.50` | 双栏要求中央槽宽 ≥ `400 + 320 + 3 × 6 = 738`。可分配宽 U 为中央槽宽减 18，编辑器宽 `clamp(U × fraction, 400, U − 320)`，预览取余量。 |

- **横向**。Split 先扣除 42 宽活动栏，再保留两侧间隔。Review 只需预览最小宽 320，单编辑器需要 400，双栏需保留中间间隔。每个固定侧栏再占一个间隔。两侧同时超出预算时按高于各自最小宽的余量比例收缩，拖动时优先满足当前侧。
- **中央区**。Split 开启预览但无法并排时转为 `Center::Switcher`，切换条高 36。Write 将编辑列宽限制在 `48 × 编辑器字号 + 110` 以内，临时预览无法并排时采用 `Center::Write(None)`，头部高 48。Review 显示 `Center::Preview`。
- **纵向**。内容区内高 H 先减 40 标题栏、26 状态栏和可选的 28 项目缺失提示。项目写作模式隐藏状态栏并释放其高度。
- **拖柄**。`Channel::between` 依据实际相邻边界的中点定位，按 `round(x × scale) / scale` 对齐设备像素。`resize.rs` 的 `ChannelGrip` 在 6 宽通道上覆盖 8 宽命中区，悬停或拖动时显示居中 2 厚 R1 色线，两端各缩进 8。抽屉沿纵向调整，其余沿横向。双击清除对应 `Dock` 的像素偏好并持久化，双击中央分隔线恢复 50:50。

## 主工具栏

`title.rs` 的 `MainToolbar` 高 40，按钮边长 26。左组为 `BrandMark(24.)`、☰ 主菜单和项目切换器（20×20 R5 全彩项目标识）。主菜单按文件、编辑、视图、导航、构建、帮助六类展开级联子菜单。中间保留窗口拖动区。右组依次为目标文件、构建、PDF 导出、分栏 / 写作 / 审阅、Search Everywhere、侧栏 / 抽屉 / 预览 / 助手四个面板按钮。

| 构建状态 | 构建区 | 命令 |
|---|---|---|
| 空闲或 Watch 等后台构建 | 保持单个 Emerald 空心编译按钮（`play-outline`），布局不变。 | `Compile` |
| 仅手动编译（`K::Compile`）进行中 | 显示[实心按钮](05-design-system-tokens-and-motion.md#语义色与用色范围) `BuildControl::Rebuild` 和 `BuildControl::Stop`，图标均用 `primary_button_fg`。 | `Compile` / `StopCompile` |

手动编译在编译器 `Entry::request` 互斥锁内原子获取单调准入票据（`request_ticket`）并与构建 ID 一并记录。同一 ID 的旧发布仍可更新文档，只有票据不低于该准入票据的新发布才结束本次手动状态。更高的构建 ID、取消、被新构建取代或编译器空闲也会清除该状态。`Shift+F5` 或「构建」菜单中的 `StopCompile` 可取消任何正在运行或排队的构建。

`ToolbarPlan::fit` 即使空闲也为两个构建键预留空间。Windows 固定预留 144，macOS 固定预留 80，两者都另扣除基础宽 154 和全屏附加内缩（如有）。Linux 在获准 `Client` 时按桌面按钮布局统计左右两侧受支持的窗口按钮，每个占 34，获准 `Server` 时窗口按钮占宽为 0。Linux 另留 12 逻辑 px 的工具栏起始内距，因此 `A = W − 154 − 左右窗口按钮总宽 − 12 − 全屏附加内缩（如有）`。按下表从上至下选第一个可容纳完整控件组的方案。

| A | 项目 / 目标 / 布局宽 | 布局与面板 |
|---|---|---|
| ≥ 664 | 164 / 140 / 152 | 三段文字，面板独立 |
| ≥ 526 | 128 / 110 / 80 | 三段图标，面板独立 |
| ≥ 394 | 80 / 80 / 26 | 当前布局图标打开菜单 |
| ≥ 130 | 0 / 26 / 0 | 项目入口并入文件菜单，布局与面板收进更多，保留搜索 |
| < 130 | 项目、目标、布局隐藏 | 只保留品牌、主菜单与构建区 |

前三档要求 `A ≥ 项目宽 + 目标宽 + 布局宽 + 208`。目标按钮还按实际字体测量 `.typ`，文字空间不足时仅用图标。每个窗口独立缓存扩展名与项目缩写宽度，按文本、字体、设备缩放位值和字号位值复用。三段轨道高 28，内部按钮高 24。

## 活动栏、侧栏、抽屉与状态栏

| 入口 | 几何与行为 |
|---|---|
| `chrome/mod.rs` · `rail` | 活动栏宽 42，按钮 34×34，左右各留 4 px，纵向间隔 6 px。22×22 图标居中，四面各留 6 px。九个图标在 16×16 网格上使用 1.2 单位描边，主轴轮廓约为 1.5–14.5。按高度折叠超额入口。状态点直径 6，外圈 1。LSP 就绪、构建运行、助手流式输出用 Emerald，启动中、警告或等待操作用 Amber，故障或错误用 Crimson。无有效状态时隐藏。 |
| `crates/sidebar/src/panels/view.rs`、`crates/sidebar/src/panels/search/` | Files / Outline 行高 24，Search 26，Symbols 28，Packages 34。侧栏过滤使用 `styled_search_input`，与工作区搜索字段共用 `FocusInputFrame`，聚焦时保持边界尺寸。 |
| `crates/sidebar/src/panels/view/rows.rs`、`tabs.rs` | JetBrains ExpUI 风格的 `FileKind::document_icon` 与文件树共用类型、主入口标记及[语义色](05-design-system-tokens-and-motion.md#图形资源)。 |
| `drawer.rs`、`build_log.rs` | Problems 与 Build Log 使用相同构建发布的诊断。结构化日志保留 `[ERROR]`、文件与行列、`↳ hint:`。AI 修复请求仅在源码版本匹配时附加对应摘录，可包含该版本未保存内容。 |
| `drawer.rs`、`lsp/console.rs`、`lsp/references.rs` | Tinymist LSP 页展示实时服务日志，References 页展示引用结果。各页独立维护滚动位置。 |
| `status_bar.rs` | 高 26，12 px 字号，`tnum` 数字。按钮点击区域高 24，焦点框高 18，垂直居中，四边至少留 4 px 光晕净空。仅文字层截断溢出内容。左侧仅保留诊断和导出期间的进度入口，主入口切换位于标题栏和菜单。右侧按空间显示编辑、格式化、预览信息，性能入口固定在末端。错误与警告图标保持语义色，计数为零时数字使用中性色。 |

`find_replace.rs` 的 `FindBarView` 在打开时绑定当前编辑器，持有查找与替换输入、查询选项和订阅。编辑器负责匹配、高亮及撤销事务，输入和匹配状态变化定向通知查找栏。关闭或切换编辑器时解除绑定、清除高亮并保留查询和替换默认值，`on_release` 也执行解绑。文件查找和工作区 Search 通过 `search::field` 共用 `FocusInputFrame`。

`workspace_search.rs` 仅在搜索面板可见时启动查询，隐藏后取消在途任务。隐藏期间的修改只标记结果过期，重开时刷新。仅未保存标签提供缓冲区快照，“仅打开的文件”模式另传干净标签的路径。

`Workbench` 持有窗口级的 `AssistantView` 和 `DrawerView`。两者以弱引用委托渲染，显隐控制面板挂载。`AssistantView` 绘制消息与输入区并同步面板动效，草稿事件和流式输出通过 `notify_assistant` 刷新。`DrawerView` 绘制构建日志、问题、语言服务日志和引用结果，数据与滚动状态由工作台会话持有，内容更新通过 `notify_drawer` 刷新。布局和跨面板状态变化由工作台通知。

状态栏左侧和活动栏的 Problems 入口共用当前项目最近一次发布并完成去重的诊断计数。编辑、等待编译、编译中及新诊断后台整理期间均保留上次计数，包括零值。新计数就绪后两个入口一起更新。

状态栏底角随 `window_corner_radii`。获准 `Client` 时，底角相邻的两边均未贴边才沿用窗口圆角。任一相邻边贴边或获准 `Server` 时，该底角为直角。

右端性能按钮始终优先显示最近的 UI 帧耗时和预览缓存占用。帧耗时小于 10 ms 时保留一位小数，其余取整。颜色按舍入前的值判断，≤ 3.5 ms 用 Emerald，> 3.5 且 ≤ 8.3 ms 用 Amber，> 8.3 ms 用 Crimson。首个有效帧样本到达前，以中性色显示上次编译的整数毫秒值，两项均缺失时显示未测量。

构建状态由左侧小图标、悬停提示和可访问名称传达。内存暂停用警告色内存图标，失败用错误色图标。每次成功发布按构建 ID 与序号将勾号强调为 Emerald，1200 ms 后回到次级文字色。重绘不会重启动效。“正在编译”等状态文字只进入提示与可访问名称，保留实时毫秒读数。提示同时提供 UI 帧耗时、上次编译耗时和预览缓存占用，性能面板保留上次编译耗时。

## 助手聊天

### 轮次与工作记录

`chat/timeline.rs` 将每轮正文、推理、工具、计划、审批和问答按事件到达顺序组织为时间线，供 `chat.rs` 显示。仍在流式更新的工作段直接显示，收束后归入可折叠的连续工作组。单击组标题可展开或收起该组，标题显示实际耗时和步数（`Worked for {duration} · {count} steps`）。助手面板页头提供全局开关，可让所有工作组保持展开。推理段独立记录起止时间并显示思考耗时。`chat/cards.rs` 显示审批和问答卡，保留到达顺序，按连接代次与请求句柄匹配回复。

`chat/tools.rs` 按工具类型显示卡片。展开后显示脱敏的命令、输出或只读差异，工作区内可定位的文件及行号可跳转到编辑器。计划卡显示待处理、进行中和已完成的步骤，后续计划快照更新卡片状态。正文和推理使用可选择的主题化 Markdown。`chat/math.rs` 按需处理行内及块级公式，`chat/highlight.rs` 为代码围栏提供语法高亮。

### 输入、停止与排队

运行中，空草稿的主按钮为「停止」。草稿含可发送内容时，主按钮切换为「发送」，旁边保留独立的「停止」按钮。只有对端声明支持追加输入且收到确认当前轮次的 `TurnStarted` 后，Enter 才可将消息追加到该轮。其他运行中的提交进入 `chat/queue.rs` 管理的会话内先进先出队列，最多 16 条。只有当前轮次成功完成且会话可发送时，才会自动提交下一条排队消息。队列项可移除，也可在草稿为空时取回编辑。队列已满或取回会覆盖当前草稿时，保留原有内容并给出提示。

追加输入被对端拒绝时，显示对应错误并保留该消息供重试，已有草稿及队列顺序随之保留。轮次结束时若仍未收到追加输入的确认，消息标记为「发送未确认」，由用户取回草稿、编辑并手动重试。取消当前轮次时保留草稿、排队消息和未获确认的输入，停止请求被拒绝时恢复当前轮次的交互。协议确认及拒绝事件见 [04 · AI 会话与审阅](04-ai-harnesses-and-review.md)。

### AI 更改审阅

`ai_review/ui.rs` 将「AI 更改」卡片放在输入框正上方。有待审阅文件时，卡片可收起，标题仍显示文件数、增删行数和整轮操作。卡片使用 R6、1 px 边框及 26 px 控件。操作图标提供悬停提示和键盘焦点。对 Typst 更改可打开「预览修订」。

展开列表显示相对路径、变更块数和增删行数。有差异块时，点击文件定位第一处更改。已删除的 `.typ` 文件只有在对照编译读取时才会出现在「预览修订」中。各行可保留、还原或评论该文件。AI 新建的空文件仍在列表中，显示 0 个变更块，可按文件保留或还原（删除）。列表可滚动，键盘可用方向键或翻页键浏览。待发送评论仍在输入区内编辑、删除或提交。

活动文件有待审阅更改时，标签栏上方显示 27 px 工具条（含 1 px 底边线）。它显示当前文件的变更块数和增删行数，提供文件级保留或还原及「预览修订」。上一处和下一处仅在有可导航的编辑器差异块时显示。审阅完成后，相应控件随待审阅内容消失。

### 图片附件与会话停放

`chat/images.rs` 管理图片输入及纹理。输入区支持 Ctrl+V（macOS 为 Cmd+V）粘贴剪贴板图片、拖入图片文件，以及通过「添加图片」选择文件。每条消息最多 8 张 PNG、JPEG、WebP 或 GIF，每张不超过 10 MiB。`chat/images/decode.rs` 将单张原图限制为 16 × 1,024² 像素，解码数据上限为 64 MiB。超限、图片无效或对端不支持图片时显示本地化提示。附件以 48 px、R5 的缩略图显示，草稿中的图片可移除，点击缩略图可放大预览。

`chat/live.rs` 用 LRU 最多保留 8 个非活动会话。停放时保存消息、草稿、队列、引用与审阅状态，并释放输入控件、订阅和渲染缓存。图片预览关闭、附件移除或会话停放与销毁时，显式释放对应的 GPU 纹理。恢复会话时按需重建可见图片纹理。

## 欢迎页与对话框

`welcome.rs` 用 `project_badge` 绘制 28×28 R6 的近期项目标识，按项目名稳定选择[五组配色](05-design-system-tokens-and-motion.md)。与侧栏过滤共用 `styled_search_input` 封装的 `FocusInputFrame`，按路径忽略大小写过滤近期项目。新建项目、打开文件夹和打开文件使用同组 26 高按钮。测量全部标签后统一显示图标加文字，宽度不足时整组切换为图标并保留提示与可访问名称。

欢迎页的「新建项目」与「文件」菜单共用向导。填写项目名称，输入或浏览选择已有的父文件夹，界面预览两者组成的目标路径。创建仅接受尚不存在的目标或已有的空文件夹。空白 Typst 项目可离线创建，入口为 `main.typ`。

Typst Universe 模板列表先读取本地索引供搜索，并提供「刷新」。索引刷新使用设置中的宏包缓存路径，失败时保留已加载的目录，模板包已缓存时可离线创建。创建后打开模板声明的入口文件。

`dialogs/mod.rs` 为 Settings 与 About 统一使用 R10 外框、1 px 结构边线、40 高标题区。宽高分别受视口宽高减 32 限制。About 设计尺寸 620×540，`about.rs` 的 `CREDITS` 列出 14 项开源组件，提供名称、版本及许可信息。

通用对话框、命令面板和导出字段通过 `surface::text_field` 使用 `FocusInputFrame`。工作台应用语言设置时更新共享 `I18nBundle`，并将其传给侧栏、编辑器和预览。文案键及 JSON 覆盖规则见 [05 · 界面文案](05-design-system-tokens-and-motion.md#界面文案)。

### 分层设置

`settings/ui.rs` 的 `SettingsModalView` 随设置打开而创建，持有搜索输入、过滤和匹配缓存、订阅及字体枚举任务。过滤变化和字体结果定向通知设置实体。关闭时恢复工作台原有的命令面板输入，释放设置输入、订阅和任务。退场动画保留绘制所需的过滤状态、匹配缓存及滚动位置。

| 实现 | 约束与交互 |
|---|---|
| `settings/ui.rs` · `SheetLayout::new` | 设计尺寸 968×688。外宽 `D = min(W − 32, 968)`。当 D ≥ 680，导航宽 `clamp(round(0.24D), 220, 240)`，否则改为搜索框旁的分类菜单。 |
| `settings/ui.rs` · 导航树 | 4 个可折叠分组，共 11 个页面（含独立快捷键页）。顶部搜索过滤条目，行高 24，子级增加 14 缩进。选中底色用 [`tree_selected_bg`](05-design-system-tokens-and-motion.md#材质文字与状态)。编译器、来源及预览页尾部显示 12 px 齿轮。助手配置与快捷键显示实际条目计数，徽标字号 11，启用 `tnum`。 |
| `settings/ui.rs`、`settings/controls.rs` · 属性表 | 内容宽 `max(0, D − 2 − 导航宽 − 50)`，标签宽 136，间隔 10，控件占余宽。可用表宽 < 352 时上下排列。主从列表在内容宽 < 560 时改为纵向。 |
| `settings/controls.rs` · 字段 | 输入框、组合框和路径字段共用 26 高 R4 外框。设置搜索和可编辑字段通过 `input_frame` 使用 `FocusInputFrame`。文字输入取 `input_bg`，选择器取 `combo_bg`。浏览、来源和下拉后缀置于同一外框，内部不另加分隔边线。左置 14×14 R3 方形复选框，依赖项缩进 22。 |
| `settings/toolchains.rs`、`settings/harnesses.rs` | 内置工具版本来自锁定依赖。Tinymist 提供路径、探测与重启，服务禁用、无状态或启动中时限制重启。助手配置按适配器能力提供协议、程序路径、工作目录与逐项参数。 |
| `settings/ui.rs` · 页脚 | 左侧 26 高 R4 次级重置键恢复当前页，使用 `combo_bg` 与 `control_border`。右侧同高 Done 主按钮按静止、悬停、按下三态取色。 |

「构建、编译与语言服务 → 参考文献与 BibTeX」默认打开条目视图并按源码排序。六项卡片显示偏好中，作者、刊会与年份、标签、DOI 与网址、引用徽标默认开启，摘要默认关闭。标签预设以逗号分隔，默认为空。精简导出默认移除私有字段。

`settings/mod.rs` 按物理 RAM 选择新配置的 `preview_cache_mib`。未知或 ≤ 6 GiB 取 256 MiB，超过 6 至 10 GiB 取 384 MiB，超过 10 至 20 GiB 取 512 MiB，超过 20 GiB 取 1,024 MiB。`render_workers: Option<usize>` 默认 Auto（JSON `null`），按可用逻辑核数的一半向上取整并限制到 2–6，手动选择为 1–6。

运行时 `perf_hud.rs` 按[内存反馈](02-core-vfs-compiler-and-export.md#内存反馈与后台回收)收缩和恢复画布预算。设置值仅决定上限，压力变化不改写用户配置。

`layout_schema` 从 0 或 1 迁入 2 时，仅在 RAM > 10 GiB 时升级旧的 256 MiB 默认值，仅在可用逻辑核数 ≥ 4 时把旧值 2 改为 Auto。版本 2 保留之后明确选择的数值。

## 菜单与浮动操作

`menus/widget.rs` 的 `ContextMenu` 使用 R8 弹出框，内容内缩 6（边框 1、内距 5）。测量后的菜单卡片以窗口为坐标系直接定位在 `content_bounds` 各边内缩 8 的安全区。普通行高 26，含说明行高 42。分隔线高 1，上下各留 4。

- **动态列**。每级菜单独立计算是否存在图标或勾选项。`Columns.icons` 对应 `has_icons` 条件，`Columns.checks` 对应 `has_checks` 条件。仅存在时保留对应列，图标列宽 20、图标 16、勾选标记 14。`harness-` 前缀经 `brand_icons::harness_icon` 选择提供方全彩图形。DeepSeek 在两种主题下共用 `brand-dsh.svg` 钴蓝鲸鱼，随主题切换渐变。
- **级联定位**。对父行实际边界加滚动偏移并进行像素对齐。边框和内距分别吸附。子菜单首行和父行顶部目标偏差 0 px，`flyout_first_row_aligns_with_each_category_at_fractional_dpi` 允许 ≤ 0.5 物理 px。空间不足时反向展开并限制在安全区。
- **键盘**。上下键循环跳过禁用项并滚入可见范围。→ 或 Enter 展开子菜单，Enter 执行命令，← 或 Esc 返回父级，根层 Esc 关闭并恢复焦点。
- **预览缩放**。`crates/preview/src/canvas/viewport.rs` 挂载工具栏。`crates/preview/src/canvas/toolbar.rs` 的 `ZoomList::reveal` 在 Tab 焦点改变时限制滚动偏移，保证整行与光晕可见。上下净空取 `max(FOCUS_CLEARANCE, ceil(blur + spread)) = 5`。

`surface.rs` 的选区工具栏高 30、R8，内部按钮高 24、R5。遵循相似性原则，同一操作行统一使用图标加标签或纯图标。快捷键仅放入悬停提示或菜单右对齐列。

| 可用宽度 B，操作数 n | 渲染决策（按顺序） |
|---|---|
| `B < 35`、高度不足 30 或无操作 | 不显示 |
| `B < 5 + 30n` | 合并为单一“更多”入口 |
| `B ≥ 5 + Σ(35 + 标签塑形宽度)` | 所有按钮均带标签，按 12 px 字号测量 |
| 其余 | 全部为纯图标，保留 Tooltip、键盘焦点及 Enter / Space 激活 |

## 性能概览 HUD

`chrome/mod.rs` 的 `Workbench::render` 在开始时记时，在末尾挂载 1×1 的绝对定位 `canvas`。绘制时记录本帧 UI 耗时，排除帧间空闲与异步 GPU 呈现，跳过窗口初始化首帧。HUD 关闭时继续记录。状态栏每隔至少 250 ms 在实际绘制时取最新样本，下次渲染读取，探针不启动定时器或主动请求重绘。

`perf_hud.rs` 的独立实体 `PerfHudView` 在状态栏上方锚定 R8 弹层，宽 `clamp(W − 20, 0, 436)`，右距 10。刷新间隔至少 250 ms，采样结果变化时只通知弹层，卸载时取消采样任务。`HudSamples` 保留最近 240 个 UI 帧耗时，P99 取升序第 `ceil(0.99 × n)` 项，空样本显示未测量。240 Hz 目标下 UI P99 **> 3.5 ms** 才标记超预算。

| 进程 RSS 分段 | 采样范围 | 色源 |
|---|---|---|
| Typeditor | 主进程 | Blue |
| Tinymist LSP | 当前工程 `LspClient::pid()` 指向的进程 | Teal |
| 助手 | `LiveSession::pid()` 指向的直接子进程 | Violet |

开启详细信息时，后台复用 `sysinfo::System`，仅刷新当前已知 PID。进程退出或切换后丢弃旧句柄和过期采样。每个 PID 仅归入一组，进程表列出 PID 和 RSS。主进程可测时显示已知 RSS 之和，分段按各组占比分配，缺少主进程样本时总量显示未测量。该指标可能包含跨进程共享页。预览缓存与逻辑显存都不计入 RSS 分段。
