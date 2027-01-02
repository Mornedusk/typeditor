- **Scope**: 工作台双主题、语义颜色、度量、图标、动效与界面文案的共享契约。
- **Authoritative Code**: `crates/theme/src/contracts/mod.rs`、`crates/theme/src/contracts/i18n.rs`、`crates/theme/src/tokens/mod.rs`、`crates/theme/src/contracts/motion.rs`、`crates/theme/src/ui/`。
- **Supersedes**: 原设计文档 01、08、10、11、12、16、18、19 中的设计令牌与动效条款。

# 05 · 设计系统与动效

`ThemeProvider` 提供 `ui()`、`syntax()`、`metrics()`。`ThemeMode::surfaces()` 提供 `SurfaceTokens`，`crates/theme/src/tokens/chrome.rs` 根据宿主材质派生交互状态。下表使用不透明 sRGB `#RRGGBB`，仅 `_rgba` 后缀采用 `#RRGGBBAA`。几何量为逻辑 px。

## Layer 1 工作台控件

`typeditor_theme::ui` 由 `gpui` 特性启用。`app`、`sidebar`、`preview` 和 `editor` 必须组合这些共享控件。需要新控件时先在 `theme::ui` 添加原语。

| 组件 | 用途与状态 |
|---|---|
| `UiButton` | 执行一次性命令，无持久选中态 |
| `UiToggle` | 切换持续开启状态，仅接收 `active` |
| `UiDisclosure` | 展开或折叠内容，仅接收 `expanded` |
| `UiCheckbox` | 勾选状态，方形标记为 14 × 14 px、R3 |
| `UiBadge` | 简短计数或状态 |
| `UiBanner` | 面板内的提示或状态消息 |
| `UiPopoverFrame` | 弹出层外框 |

动作控件以 `new(id, mode, host, label[, state])` 初始化，配置后调用 `.build()`。文字使用 `TextSize::Xs`、`Sm`、`Md`、`Lg`。

| `ControlSize` | `Xs` | `Sm` | `Md` | `Lg` |
|---|---|---|---|---|
| 控件高度 (px) | 20 | 24 | 26 | 28 |
| 图标边长 (px) | 12 | 14 | 16 | 16 |

## 界面文案

Layer 0 的 `TextKey` 统一定义设置和其他界面的文案键及内置中英文。各界面通过 `Translator::text` 从 `I18nBundle` 查找文案。设置导入的语言包是以 `TextKey` 名称为键的扁平 JSON 对象，所有值必须是字符串。`I18nBundle::from_json` 忽略已退役或未识别的键，拒绝已识别键的重复项（含规范名与别名重复）、空白译文和占位符不匹配的译文。缺项继承当前内置语言，自定义语言回退到简体中文。

Serde 仅在导入时接受旧键 `BuildLog` 和 `RevealPreview`，分别解析为规范键 `DrawerBuildLog` 和 `JumpToPreview`。序列化使用规范键。同一 JSON 同时提供规范键与对应旧键时，按重复键拒绝整个语言包。

`Copied` 和 `Enabled` 是全局共享键。覆盖 `Copied` 会统一更新助手和关于页的复制反馈，覆盖 `Enabled` 会统一更新设置、侧栏、状态栏和性能 HUD 中使用该键的启用状态。

## 材质、文字与状态

| 令牌或别名 | Obsidian Dark | Daylight Light |
|---|---|---|
| `bg_canvas` | #111215 | #E6E9EF |
| `bg_window` | #141518 | #E4E7EC |
| `bg_sidebar`、`dialog_bg()` | #191A1E | #EFF1F4 |
| `bg_editor` | #1E1F22 | #F7F8FA |
| `bg_elevated` | #24262C | #FBFCFD |
| `popup_bg` | #292B32 | #FFFFFF |
| `bg_paper` | #FFFFFF | #FFFFFF |
| `dark_paper_bg` | #1A1C20 | #191A1C |
| `input_bg` | #1E1F22 | #FFFFFF |
| `combo_bg` | #2B2D30 | #FFFFFF |
| `tree_selected_bg` | #2E436E | #D4E2FF |
| `border_subtle` | #2F3136 | #E1E4EA |
| `border_strong` | #393B40 | #CFD4DE |
| `control_border` | #4E5157 | #C2C8D2 |
| `control_border_hover` | #62666F | #9EA6B3 |
| `checkbox_border` | #6F747F | #7C8390 |
| `active_wash` | #637B9A | #7B9EC8 |
| `text_primary` | #DFE3EB | #222630 |
| `text_secondary`、`neutral` | #B9C0CE | #404753 |
| `text_muted`、`gutter_line_number` | #ADB7C7 | #495460 |
| `gutter_border` | #26282C | #EBECF0 |
| `current_line` | #2D323C | #E7ECF3 |
| `selection_bg` / `selection_fg` | #2A4371 / #DFE1E5 | #E3EBFE / #000000 |
| `inlay_bg` / `inlay_fg` | #252830 / #A2A5AA | #EDEDED / #696B71 |
| `diff_inserted` / `diff_deleted` | #1F3229 / #3B2627 | #E2F5E4 / #FDEAE7 |
| `diff_inserted_emphasis` / `diff_deleted_emphasis` | #1C4E35 / #732A2E | #A0E0A8 / #FFC2B7 |
| `jump_beacon`（双向跳转） | #FF5A36 | #E5481F |
| `primary` / `primary_hover` / `primary_pressed` | #356CDA / #3C72DF / #336AD8 | #3062C6 / #2856AD / #224A97 |
| `primary_border` / `primary_button_fg` | `None` / #FFFFFF | `None` / #FFFFFF |
| `focus` / `focus_halo_rgba` | #3574F0 / #3574F052 | #3574F0 / #3574F03D |
| `modal_scrim_rgba` | #00000066 | #00000033 |

- 相对亮度严格满足 `bg_window < bg_sidebar < bg_editor < bg_elevated < popup_bg`。画布与纸张单独取色。
- `active_bg(base)` 每通道按 `(82 × base + 18 × active_wash + 50) / 100` 混合一次，结果不透明。`accent_selected` 取 `bg_editor` 为底，结果为 #2A3038 / #E1E8F1。编辑器文本选区另用 `selection_bg` 与 `selection_fg`。
- 可聚焦控件统一使用 `selected_bg()`，取 `bg_sidebar` 为底，深浅主题分别为 #262B34 / #DAE2EC。侧栏选中行、活动标签页、活动栏、标题栏开关、设置主从列表、预览工具栏与缩放预设共用此色。焦点实线同时与内侧选中底色、外侧宿主保持至少 3.20:1 的对比度。
- `hover_surface(host)` 在 `popup_bg` 或 `bg_elevated` 上返回 `bg_editor`，其他宿主返回 `bg_elevated`。
- 行内审查在增删行上铺对应的差异底色，成对行中的变更片段使用 `diff_inserted_emphasis` 或 `diff_deleted_emphasis`。强调色在深色主题中更亮，在浅色主题中更暗。

## 语义色与用色范围

`SurfaceTokens::icon` 解析中性角色与八种彩色角色。`SyntaxColorTokens::color` 取最内层 Markup、Math 或 Code 上下文的 `SyntaxRole`。

| `IconRole` | Dark | Light | UI 别名或用途 | 同色语法角色 |
|---|---|---|---|---|
| Neutral | #B9C0CE | #404753 | 常规图标 | Punctuation |
| Blue | #8DB9FF | #1D52A6 | `accent_brand`、链接、活动拖柄 | Heading、Reference |
| Emerald | #68C995 | #0F653D | `diagnostic_success` | String |
| Crimson | #FF9399 | #A02638 | `diagnostic_error` | Error |
| Azure | #79B8FF | #11569A | `diagnostic_info` | MathOperator、Function、Link |
| Violet | #BCA5FF | #603CAE | — | MathDelimiter、Keyword |
| Amber | #E2B665 | #794D00 | `diagnostic_warning` | — |
| Teal | #5DCCC7 | #005F65 | — | Label、MathSymbol、Number |
| Sand | #CFB58A | #6A502F | — | Emphasis |

Text、Strong、MathVariable、Raw 用 `text_primary`，Comment 用 `text_muted`。

结构界面中性色面积目标 **> 95%**，作为视觉审查的色彩约束基线。彩色强调限定在四类位置，分别为四角的项目、构建、诊断与性能信息，活动栏 6 px 状态点，AI 提供方全彩图标及几何 `Te_` 标志。文件类型、内容、选区、焦点与数据可视化按语义取色。

| 局部色源（`crates/app/src/shell/`） | Dark | Light |
|---|---|---|
| `title.rs` · `BuildControl::Rebuild` 填充 | #2E7D4F | #2A824E |
| `title.rs` · `BuildControl::Stop` 填充 | #C64C56 | #C64C56 |

`crates/app/src/shell/welcome.rs` 的 `avatar_colors` 对项目名 UTF-8 字节做 32 位 FNV-1a，结果模 5。`project_badge` 在两主题共用下表，白色粗体首字母按塑形宽度缩小以容纳全宽字形。对比度按内部填充计算。

| 索引 | 外缘 rim | 填充 fill |
|---|---|---|
| 0 | #7C5CFC | #7A5AF7 |
| 1 | #00A3A3 | #008484 |
| 2 | #2970F5 | #286EF0 |
| 3 | #2B9E68 | #258658 |
| 4 | #DC5648 | #C84E42 |

### WCAG 2.1 AA 对比度验收

用线性化 sRGB 相对亮度计算 `(L亮 + 0.05) / (L暗 + 0.05)`。`crates/theme/src/tokens/tests.rs` 分别检查两主题、实际背景和派生交互背景。项目标识与 HUD 的测试分别位于 `crates/app/src/shell/welcome.rs` 和 `crates/app/src/shell/perf_hud.rs`。静止 Gunmetal 细线只区分结构，不能单独表达状态。

| 被测组合 | 最低对比度 |
|---|---|
| 正文、次级文字、弱化文字、语法墨色、语义图标与各自测试背景，嵌入提示前景与底色，主按钮文字与三态填充，项目首字母与五种填充 | 4.5:1 |
| 19 个语法角色、正文与删除线 `diagnostic_error` 分别对四种差异底色 | 4.5:1 |
| 增加、删除底色分别与对应的片段强调色 | 1.30:1 |
| 行内审查图标与按钮的静止、悬停、按下底色 | 4.5:1 |
| 活动拖柄、未勾选复选框边线与内侧输入底色及外侧弹出层或面板宿主（含悬停与按下底色）、状态强调色、品牌强调色、合成后的静态滚动条滑块、主按钮三态填充与面板宿主 | 3.0:1 |
| 焦点实线与选中控件内侧填充、外侧宿主、输入框及组合框材质 | 3.20:1 |
| 行内审查焦点实线与按钮三态底色及外侧工具栏底色 | 3.20:1 |
| HUD 图例和分段与 `popup_bg`（`perf_hud.rs`） | 4.5:1 |

主按钮的宿主限定为 `bg_window`、`bg_sidebar`、`bg_editor`、`bg_elevated` 和 `bg_canvas`。深色主按钮在 `bg_elevated` #24262C 上的静止、悬停和按下填充对比度分别约为 3.1029120562:1、3.3591411789:1、3.0202088470:1。静止填充按未舍入的值验收 3.10:1。选中底色和 `popup_bg` 须单独验证控件边界对比度。

### 钴蓝色柔边焦点环与滚动条

JetBrains CLion 风格的单色边线按用途分级。Dark 的相对亮度满足 `border_subtle < border_strong < control_border < control_border_hover`，Light 顺序相反。

- 内部分隔线和行内审查工具栏外框用 `border_subtle`。岛屿、下拉与级联菜单、补全窗口、其他浮动工具栏、性能 HUD 和模态对话框使用 1 px `border_strong`。浮层保留投影，对话框另有遮罩。
- 输入框、组合框、助手编辑框和次级按钮静止时用 `control_border`，悬停时用 `control_border_hover`。未勾选的方形复选框使用 `checkbox_border`。普通面板上的已勾选方框以 `primary` 填充，深色 `popup_bg` 上改用 `primary_hover`。后者对白色勾记的对比度约为 4.501994:1，与弹出层底色的边界对比度约为 3.139259:1。
- 活动栏、布局、面板与预览工具栏的开关使用 `UiToggle`。选中时以 `selected_bg()` 填充，悬停保留该底色，活动栏另有指示条。仅在键盘焦点可见时显示钴蓝焦点环。
- 行内审查按钮静止时沿用工具栏的 `bg_elevated`（#24262C / #FBFCFD），悬停时使用 `bg_editor`（#1E1F22 / #F7F8FA）。深色按下时取 `selected_bg()`（#262B34），保证焦点实线与内侧填充达到 3.32:1。浅色按下时取 `active_surface(bg_elevated)`（#E4EBF3），对应 3.56:1。

`crates/theme/src/tokens/gpui.rs` 中 `field_border` 和 `keyboard_focus` 在静止时已预留 1.0 px 边线。`focus_ring` 仅改内边颜色为 #3574F0，叠加 `focus_ring_shadow` 的 `BoxShadow`，偏移 (0, 0)，模糊半径 3.0 px，扩展 1.5 px，颜色取 `focus_halo_rgba`。距裁剪边界保留 `FOCUS_CLEARANCE = 4.0`。同步时设 `theme.focus_ring = false`，避免重复绘制，聚焦前后布局尺寸相同。

主按钮仅在键盘焦点可见时使用专用焦点环。预留的 1 px 边线绘成宿主色，在按钮填充与外侧 1 px、零模糊的钴蓝实线 #3574F0 之间留出间隙，实线外叠加原有柔光。实线内外均与宿主色相邻，在深浅主题的面板宿主上，两侧对比度均达到 3.20:1。键盘焦点不可见时，静止、悬停和按下三态均无内描边或外轮廓。

`FocusInputFrame` 接收输入实体 ID、焦点句柄、主题和调用方布置的外框。布局时读取当前窗口焦点，为未聚焦字段提供悬停边线，为已聚焦字段应用焦点环。内边距、前后缀和材质由调用方配置，边线切换保持字段几何不变。

`crates/theme/src/tokens/scrollbar.rs` 在 10 px 轨道内居中绘制 6 px 滑块，静止不透明度 0.85，活动时 1.0。内容高 C 超过有效视口高 V 时，滑块高 `min(V, max(28, V²/C))`。位置按滚动比例映射到剩余行程，反算时扣除初始抓取偏移。无溢出或宽度不足时不绘制。

## 几何与排版

同心嵌套采用 `R_outer = R_inner + padding`。纸张 R2，方形复选框 R3，普通按钮、行内审查按钮、输入框与列表行 R4，其他浮动工具栏内键 R5，卡片与标签页 R6，面板、分段轨道、弹出层与浮动工具栏 R8，模态对话框 R10。`PILL` 的槽高 40，横纵内距 8/6，间隔 4，分段轨道再加 2 内距。

| `METRICS` 字段（按列出顺序） | 值 |
|---|---|
| `title_bar_height` / `toolbar_height` / `activity_rail_width` / `status_bar_height` | 40 / 40 / 42 / 26 |
| `sidebar_width` / `sidebar_min_width` / `tree_row_height` / `tree_indent` | 240 / 184 / 24 / 18 |
| `tab_height` / `breadcrumb_height` | 40 / 24 |
| `editor_fraction` / `editor_min_width` / `preview_min_width` / `spread_min_width` | 0.50（比例） / 400 / 320 / 864 |
| `page_margin` / `page_gap` / `drawer_height` / `drawer_min_height` | 24 / 16 / 180 / 120 |
| `editor_font_size` / `editor_line_height` | 13 / 22 |
| `ui_font_size` / `ui_line_height` | 13 / 18.2 |
| `status_font_size` / `status_line_height` / `focus_ring_width` | 12 / 16.8 / 1 |

活动栏宽 42 px，`RAIL_BUTTON_SIZE` 为 34 px，左右各留 4 px，按钮纵向间隔 6 px。`RAIL_ICON_SIZE` 为 22 px，图标在按钮内居中，四边各留 6 px。

行内审查工具栏在 36 px 动作行内居中，工具栏外框为 76 × 28 px，含 1 px 边线，上下各留 4 px。外框 R8，四边至按钮各留 4 px，包含边线。三个 R4 按钮各占 20 × 20 px，间隔 4 px，内置居中的 14 px 图标。焦点光晕向按钮外延伸 4.5 px，可越过工具栏外框，完整可见的动作行容纳整圈光晕。

计数徽标 11 px，启用 OpenType `tnum` 等宽数字（`crates/app/src/shell/settings/ui.rs`）。辅助信息 12 px，正文 13 px，标题 14–16 px，见 `crates/app/src/shell/welcome.rs` 与 `crates/app/src/shell/about.rs`。

## 图形资源

| 入口 | 资源与渲染约束 |
|---|---|
| `crates/app/src/shell/assets.rs` | `crates/app/assets/icons/mark-brand.svg` 保留 `Te_` 多边形轮廓与原色，标题栏边长 24 px。白色字标统一采用几何精度渲染，`e` 的字腔高 4 个设计单位。Windows 的 `typeditor.ico` 由同一 SVG 生成。 |
| `crates/app/src/shell/brand_icons.rs` | `crates/app/assets/icons/` 下的 `brand-agy.svg`、`brand-codex.svg`、`brand-codex-light.svg`、`brand-dsh.svg` 按主题选取，按 `round(逻辑边长 × scale_factor)` 光栅化为 `RenderImage`，保留原始填色。 |
| `assets.rs` · `optical_masks_are_addressable_and_unique` | 单色遮罩使用 16×16 viewBox。文件和文件夹采用 1.1 px 黑色描边、平端点与斜接角，直边优先对齐半像素。文件夹内用 14% 不透明度的同色填充。活动栏的 `files`、`search`、`outline`、`packages`、`symbols`、`problems`、`build-log`、`lsp`、`settings` 采用 1.2 单位描边，主轴轮廓约从 1.5 延伸至 14.5，放大到 22 px 后线宽为 1.65 px。其他线性图标使用 1.5 单位描边。两组均用圆端点与圆连接。仅 `play`、`stop`、`radio`、`dirty`、`more-horizontal`、`main-mark` 使用黑色实心填充且无描边。 |

全彩标志用 `image_size` 共用一次取整结果。物理边长为 `round(逻辑边长 × scale_factor)`，图像布局边长为该值除以 `scale_factor`。DeepSeek 的 `brand-dsh.svg` 使用同一鲸鱼轮廓，Light 采用 `cobalt` 渐变，Dark 采用更亮的 `night` 渐变。

文件树、标签与面包屑共用 16×16 的 `FileKind` 图标。`ThemeMode::file_icon` 独立解析低饱和度 ExpUI 色，保留上表文字、诊断和语法角色的对比度。两主题在 `bg_sidebar` 与 `bg_window` 上均须达到 4.5:1。

| 文件标记 | 角色 | Dark | Light |
|---|---|---|---|
| 文件夹、通用折角页 | Neutral | #9AA1AE | #58606E |
| Typst 折角页与 T，主入口右下留空叠加蓝色菱形 | Teal | #56B2AC | #1E6F6B |
| PDF 折角页与双横线 | Crimson | #D87A7C | #A8343C |
| BibTeX 书脊与索引 | Amber | #C8A05A | #825A16 |
| Markdown 的 M↓ | Azure | #6FA0E3 | #275CA3 |
| 配置文件花括号 | Violet | #A596D6 | #5D459B |
| 图像边框、山脊与圆点 | Emerald | #69B082 | #236D42 |

性能 HUD 的 RSS 分段按进程互斥归类。Typeditor、Tinymist 和助手分别使用 Blue、Teal、Violet。进程边界与 RAM 自适应缓存、自动渲染线程设置见[工作台](06-workbench-shell-and-controls.md)。

## 动效与空闲收敛

`MotionTokens::standard()` 给出下表。`resolve` 按 `MotionKind`、`MotionPhase` 和减少动态效果设置取值。

| 类型 | 进入 / 退出 ms | 偏移 px | 进入 / 退出曲线 |
|---|---|---|---|
| Micro | 90 / 90 | 0 | EaseOutCubic / EaseOutCubic |
| Popover | 115 / 80 | 4 | EaseOutExpo / EaseOutExpo |
| Modal | 140 / 95 | 8 | EaseOutExpo / EaseOutExpo |
| Panel | 155 / 120 | 14 | EaseOutQuart / EaseOutExpo |

1. `MotionTrack::retarget` 以当前值为起点。同一活动目标保持进度与期限，反向切换按剩余距离占两目标间距的比例缩短时长。瞬时规格或距离 ≤ `1e-4` 时直接到达目标。
2. `advance_with_deadline` 每帧最多推进 32 ms。自上次目标改变起，未经截断的单调时间达到 `MAX_WALL_DEADLINE_MS = 180` 时在该帧收敛。完成帧仍返回真，是否续帧由 `is_active()` 判断。
3. `CycleTrack` 以 `ambient_period_ms = 1350` 的共享相位驱动脉冲、交错点与扫光。减少动态效果时使用 `MotionSpec::INSTANT`，周期为 0。
4. `crates/app/src/shell/motion.rs` 的 `sync_motion` 合并应用设置、系统 `reduce_motion()` 与窗口不可见状态。只保留一个待执行的下一帧回调。全部轨道停稳后清除计时和调度标志，动效空闲 CPU 目标为 0%，独立采样任务另计。
