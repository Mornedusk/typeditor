# 10 · Typeditor 桌面视觉与组件实施规范（OpenIDEA Islands 对照）

**适用基线**　Typeditor `a93981d`，GPUI 0.3.0，gpui-component 1.2.0。参照 [OpenIDEA 设计准则](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/DESIGN.md)、[产品取舍](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/PRODUCT.md)、[设计记录](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/.impeccable/design.json)、[检测例外](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/.impeccable/config.json) 及提交 `0e5fe83` 的桌面组件源码。以下为 100% 缩放、标准密度、逻辑 px 的实施目标。上游值来自静态读码，尚未与运行中窗口截图逐像素比较。

**视觉决策**　让用户第一眼看见正文、纸页和当前操作。外框与内容岛之间只留一条连续灰带。编辑区、树和抽屉同底，点击、选中、键盘焦点各有独立反馈。蓝色标操作，青色只标 Typst 与双向定位。只有浮在工作区之上的临时窗口投影。欢迎页与编辑态共用字体、按钮和快捷键。

## 1 · “塑料感”从哪里来

当前深色框比编辑器更暗，侧栏、浮层又逐级偏蓝。每个分区同时画边界，活动文件标签又叠描边、阴影和状态线。标题搜索、切换按钮、标签和稿纸争夺同一层注意力。优先统一底色、视觉层级与字面，再调整单个控件。以下双值均按深／浅排列。

| 检查位置 | Typeditor 当前代码 | OpenIDEA 默认桌面实现 | Typeditor 目标 |
| --- | --- | --- | --- |
| 外框／源码 | `#11141B/#F5F7F9`、`#161A23/#FFFFFF` | `#26282C/#E9EAEE`、`#191A1C/#FFFFFF` | 沿用这两组色值，深色外框亮于内容 |
| 侧栏／弹层 | `#1E2330/#EFF2F5`、`#262C3B/#FFFFFF` | 岛面同源码，弹层 `#26282C/#FFFFFF` | 撤销固定岛面的整圈描边和阴影，靠 6 的缝分区 |
| 装饰边／源码 | `#333C4E/#DDE2E8`，1.57／1.30∶1 | `#26282C/#E9EAEE`，1.18／1.20∶1 | 只用于内容区内部的 1 px 结构线 |
| 强边与字段边 | 强边 `#5C6B85/#A3AFBB`，字段另算 `#72869A/#708091` | `#40434A/#D1D3D9` 对岛面仅 1.76／1.50∶1 | 结构线与必要边界分开，字段必要边界按第 2 节校正 |
| 正文、焦点、选中 | `#F0F4F8/#141B24`、`#70CDD5/#006A75`、`#243743/#DDF2F4` | `#D1D3D9/#000000`、蓝 `#3871E1`、`#2A4371/#D0DFFE` | 沿用参考值，按实际邻色检查前景，选中与失焦分开 |
| 主按钮 | `primary_surface` 按窗口色分支，常态 `#225158/#DAEDEF`，悬停 `#285D65/#CDE6E9` | 蓝底白字，28 高，最小宽 72 | 一窗一个默认动作，组件从语义主题取色，去掉按 hex 猜模式的分支 |
| 标题栏、状态栏 | 36／24，历史键 25，搜索高 26 有框，面板键 27 | 40／32，工具键和下拉高 30，状态栏直接落在框上 | 40／32，标题搜索常态无框，宽度按实际字面收纳 |
| 侧条、树 | 单侧 44，键 36，图 20 加 10 勾。行 26，缩进 12 | 图标模式 40、键 30、图 20。行 24，缩进默认 18 | 双侧 40，图 20，行 24，缩进 18，左右内距 12 |
| 编辑标签 | 槽 36，间隔 4，活动底 `#2C3949/#FFFFFF`、边框、黑影 y1 模糊 3 透明度 10%、青顶线 2 | 实际横排槽 40，标签 28，间隔 4，R6，内描边 1，默认指示线透明 | 移除顶线和阴影。活动、失焦、悬停各用一层色块，固定关闭槽 |
| 预览／抽屉头 | 32／36，预览键高 25 最小宽 22，悬停借用分隔色 | 工具头 41，普通字段 28，日志工具条 32 | 编辑与预览顶线对齐。40 内容 + 1 线，按钮 28，图标按钮 24 |
| 字体与图标 | UI 13/20，源码 14/22，状态 12/16。标题图 14、16、17、22 混排，壳与树的 16 图线宽分别为 1.2、1.5 | UI 13 × 1.4，源码 13/22，常用 16 画板，另有独立小图 | 统一字号、基线和光学墨迹，保留用户字体设置。详见第 4、7 节 |
| 欢迎与设置 | 530 居中列、54 标记、27/38 标题、44 高模板块。设置侧栏 180 或 136，导航至少 34 | 欢迎侧栏 240、标记 40，设置宽 980，导航占 22.5% | 首页改为可搜索项目列表，设置改为分类树与独立滚动表单 |
| 助手与上下文 | `title.rs::assistant` 以整栏 Textarea 和复制草稿为主，源码菜单仅 8 项 | 内嵌引用、底部输入框、模型配置、评审工具栏 | 保留草稿，补齐上下文、权限、逐块处理和键盘菜单 |

核查入口为 [主题](../../crates/theme/src/tokens/mod.rs)、[胶囊与边界](../../crates/theme/src/tokens/chrome.rs)、[壳](../../crates/app/src/shell/chrome.rs)、[标题栏](../../crates/app/src/shell/title.rs)、[预览条](../../crates/preview/src/canvas/toolbar.rs) 和 [上游色值与尺寸](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/styles/tokens.css)。本文更新 [08 的旧样稿目标](08-design-system-audit-and-geometry.md)，工程章程的半径上限、性能和输入约束继续适用。

**上游文档与组件有分歧时按实际选择器复核。** 设计记录写状态栏 30，CSS 使用 32。标签变量 38，实际 `.editor` 取 40。设计文字写树内缩 6，实际左右 12、上下 4。命名侧条按钮宽 58，加左右 5 后整条宽 68，纯图模式为 40。设计稿描述亮蓝激活侧条，组件的 `.stripeFocused` 仍取中性选中底。按业主最终指示，参考组件的实际半径与比例优先于 08 的旧档位。岛面 R10、字段 R4、设置树通栏选中均按上游执行。下文出现的 Typst 专属控件、双栏 PDF、缩略地图、提示语义均为项目适配。

## 2 · Obsidian Dark / Light 颜色合同

**基准层**　两套主题分别取 Islands Dark 与 Light。表中逐项解析 [tokens.css](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/styles/tokens.css#L52) 的默认值和浅色覆写，省略 CSS 名称前缀 `--`。八位色值尾部两位为 alpha，按 RGBA 读取。图标模式的侧条底等于 frame，编辑器、行号区和工具窗等于 island，预览画布用 frame。焦点环和主按钮常态取 accent，白色按钮字为 `#FFFFFF`。默认主题为 Obsidian Dark，Light 以浅色覆写为准。主题引擎只在切换时解析，组件按角色读取。

| 基准键 | Obsidian Dark | Light |
| --- | --- | --- |
| `bg-frame` | `#26282C` | `#E9EAEE` |
| `bg-island` | `#191A1C` | `#FFFFFF` |
| `border-island` | `transparent` | `transparent` |
| `bg-elev` | `#212326` | `#F7F8F9` |
| `bg-popup` | `#26282C` | `#FFFFFF` |
| `bg-dialog` | `#191A1C` | `#F7F8F9` |
| `bg-field` | `#191A1C` | `#FFFFFF` |
| `bg-button` | `transparent` | `#FFFFFF` |
| `bg-control` | `#26282C` | `#FFFFFF` |
| `bg-control-hover` | `#33353B` | `#F7F8F9` |
| `bg-hover` | `#2E2F30` | `#EDEDED` |
| `bg-active` | `#40434A` | `#DDDFE4` |
| `border` | `#26282C` | `#E9EAEE` |
| `border-popup` | `#33353B` | `#D1D3D9` |
| `border-window` | `#40434A` | `#D1D3D9` |
| `border-button` | `#40434A` | `#D1D3D9` |
| `border-strong` | `#40434A` | `#D1D3D9` |
| `fg` | `#D1D3D9` | `#000000` |
| `fg-strong` | `#DFE1E5` | `#000000` |
| `fg-secondary` | `#9FA2A8` | `#5F6269` |
| `fg-muted` | `#8C8F95` | `#6C707E` |
| `fg-subtle` | `#73767C` | `#73767C` |
| `fg-faint` | `#5F6269` | `#9FA2A8` |
| `fg-icon` | `#CED0D6` | `#6C707E` |
| `accent` | `#3871E1` | `#3871E1` |
| `link` | `#71A1FE` | `#2F5EB9` |
| `link-hover` | `#92B7FF` | `#2E4D89` |
| `bg-stripe-hover` | `#FFFFFF17` | `#00000012` |
| `bg-stripe-selected` | `#FFFFFF29` | `#00000020` |
| `fg-stripe-label` | `#9FA2A8` | `#5F6269` |
| `bg-toolbar-hover` | `#FFFFFF17` | `#00000012` |
| `bg-toolbar-pressed` | `#FFFFFF29` | `#00000020` |
| `bg-toolbar-selected` | `#2E4D89` | `#D0DFFE` |
| `bg-toolbar-selected-hover` | `#2F5EB9` | `#BDD3FF` |
| `bg-tab-hover` | `#FFFFFF17` | `#00000012` |
| `bg-tab-selected` | `#233558` | `#E3EBFE` |
| `border-tab-selected` | `#2E4D89` | `#A7C5FF` |
| `bg-tab-selected-inactive` | `#26282C` | `#E9EAEE` |
| `border-tab-selected-inactive` | `#40434A` | `#D1D3D9` |
| `border-editor-tabs` | `#26282C` | `#E9EAEE` |
| `bg-tree-hover` | `#FFFFFF10` | `#00000008` |
| `bg-tree-selected` | `#2A4371` | `#D0DFFE` |
| `bg-tree-selected-inactive` | `#33353B` | `#E9EAEE` |
| `bg-list-match` | `#BA9752` | `#FEE6B1` |
| `fg-list-match` | `#191A1C` | `#000000` |
| `bg-checkbox` | `#191A1C` | `#FFFFFF` |
| `border-checkbox` | `#5F6269` | `#A8ADBD` |
| `bg-toggle-on` | `#338555` | `#4E9D6C` |
| `fg-toggle-on` | `#FFFFFF` | `#FFFFFF` |
| `bg-toggle-off` | `#191A1C` | `#F7F8F9` |
| `fg-toggle-off` | `#73767C` | `#73767C` |
| `border-toggle` | `#5F6269` | `#C3C5CB` |
| `bg-toggle-knob` | `#5F6269` | `#C3C5CB` |
| `bg-tooltip` | `#33353B` | `#FFFFFF` |
| `fg-tooltip` | `#D1D3D9` | `#000000` |
| `border-tooltip` | `#33353B` | `#D1D3D9` |
| `fg-editor` | `#BCBEC4` | `#080808` |
| `bg-current-line` | `#1F2024` | `#F5F8FE` |
| `fg-line-number` | `#4B5059` | `#AEB3C2` |
| `fg-line-number-current` | `#A1A3AB` | `#767A8A` |
| `border-gutter` | `#26282C` | `#EBECF0` |
| `border-indent-guide` | `#323438` | `#EBECF0` |
| `border-indent-guide-active` | `#4E5157` | `#AEB3C2` |
| `bg-editor-selection` | `#214283` | `#A6D2FF` |
| `bg-editor-selection-inactive` | `#1D3460` | `#C9E3FF` |
| `bg-inlay` | `#393B40` | `#00000012` |
| `fg-inlay` | `#868A91` | `#73767C` |
| `scrollbar-thumb` | `#FFFFFF33` | `#00000033` |
| `scrollbar-thumb-hover` | `#FFFFFF59` | `#00000080` |
| `danger` | `#F57E84` | `#C54E58` |
| `warning` | `#D59637` | `#A56906` |
| `info` | `#548AF7` | `#3871E1` |
| `success` | `#6DB083` | `#338555` |
| `bg-feedback-error` | `#56272B` | `#FFF6F5` |
| `border-feedback-error` | `#80383E` | `#FFC4C5` |
| `bg-feedback-warning` | `#44321D` | `#FFF6E9` |
| `border-feedback-warning` | `#694820` | `#F4CD9A` |
| `bg-feedback-info` | `#233558` | `#F7F8FF` |
| `border-feedback-info` | `#2E4D89` | `#BDD3FF` |
| `bg-feedback-success` | `#203B2A` | `#F5FAF3` |
| `border-feedback-success` | `#29583C` | `#BBDBC2` |
| `bg-counter` | `#73767C` | `#8B8E94` |
| `fg-counter` | `#000000` | `#FFFFFF` |
| `bg-progress-track` | `#40434A` | `#DDDFE4` |
| `syn-keyword` | `#CF8E6D` | `#0033B3` |
| `syn-function` | `#56A8F5` | `#00627A` |
| `syn-string` | `#6AAB73` | `#067D17` |
| `syn-number` | `#2AACB8` | `#1750EB` |
| `syn-comment` | `#7A7E85` | `#8C8C8C` |
| `syn-type` | `#BCBEC4` | `#000000` |
| `syn-markup-heading` | `#CF8E6D` | `#871094` |
| `diff-inserted` | `#294436` | `#BEE6BE` |
| `diff-deleted` | `#484A4A` | `#D6D6D6` |
| `diff-conflict` | `#45302B` | `#FFD5CC` |
| `diff-modified` | `#385570` | `#C2D8F2` |
| `bg-stripe-tooltip` | `#33353B` | `#27282E` |
| `fg-stripe-tooltip` | `#D1D3D9` | `#FFFFFF` |
| `border-stripe-tooltip` | `#33353B` | `#383A42` |
| `bg-search-match` | `#BA9752` | `#FEE6B1` |
| `bg-search-match-current` | `#F2C55C` | `#FCD47E` |
| `fg-search-match` | `#191A1C` | `#000000` |

**映射**　`bg_window ← bg-frame`，`bg_sidebar/bg_editor ← bg-island`，`bg_canvas ← bg-frame`，`bg_elevated ← bg-elev`。另给菜单与模态独立的 bg-popup、bg-dialog，避免把三个表面压成一种。UI 正文用 fg，标题、菜单与树行用 fg-strong，源码用 fg-editor，页码与说明用 fg-muted。标题语法映射 syn-markup-heading，函数、字符串、数字、注释直接用对应 syn 项，参数与数学变量用 syn-type，运算符和关键字用 syn-keyword，引用和标签用 link。加粗和强调继承墨色，靠字重与斜体呈现。诊断沿用 danger、warning、info、success 与配套反馈底。

**Typeditor 专属**　保留品牌 `#239DAD` 仅作标记。定位青 `#70CDD5/#006A75` 只用于跳转和同步反馈。默认白纸 `#FFFFFF`，深色纸张对未指定纸墨采用底 `#191A1C`、墨 `#DFE1E5`。正文、文献、数学和导出均不得从工作台主题改写用户文件。

### AA 复核及最小差异清单

上游原色存在不满足门槛的配对。**保留上表作为截图基准，生产仅修正实际不合格的前景或必要边界**。不扩散成全局换色。装饰性细线保持原样，不能单独标识控件。状态同时有图形、选中标志或焦点反馈。下表为直接可用的 GPUI 实色，已按实际底色复算。

| 用途与底色 | 深色校正后 | 浅色校正后 | 深／浅对比度 |
| --- | --- | --- | --- |
| 行号 / 岛面 | `#7F8389` | `#737680` | 4.57／4.53 |
| 弱文字 / 岛面 | `#8C8F95` | `#6C707E` | 5.37／4.93 |
| 代码注释 / 岛面 | `#7E8289` | `#767676` | 4.51／4.54 |
| 必要字段边 / 岛面 | `#64676C` | `#929498` | 3.07／3.04 |
| 焦点环 / 岛面 | `#3871E1` | `#3871E1` | 3.83／4.55 |
| 内联提示 / inlay 底 | `#A2A5AA` | `#696B71` | 4.54／4.55 |
| 主按钮底 / 白字 | `#3871E1` | `#3871E1` | 4.55／4.55 |
| 悬停主按钮底 / 白字 | `#4774CB` | `#3061C2` | 4.54／5.81 |
| 开关开启底 / 白字 | `#338555` | `#41825A` | 4.54／4.60 |
| 可拖滑块 / 岛面 | `#666768` | `#939393` | 3.07／3.07 |

行号原为 2.15／2.09∶1，内联提示原为 3.23／3.89∶1，字段边原为 1.76／1.50∶1。主按钮悬停将 accent 与 fg-strong 按 86%／14% 在 sRGB 混合。浅色内联提示用黑色 18/255 叠白得 `#EDEDED`。

**复现算法**　先用实际承载面合成透明值，sRGB 各通道四舍五入至 8 位。归一化 c ≤ 0.04045 时线性值为 c/12.92，否则为 `((c + 0.055)/1.055)^2.4`。L = 0.2126R + 0.7152G + 0.0722B，比值为 `(L亮 + 0.05)/(L暗 + 0.05)`。以未舍入比值判定。未达标时固定底色，向黑白两端中与底色对比更高的一端按 1% 步长混合原墨，每步从原色计算并取整，取第一个通过值。白字主按钮悬停与开态开关固定白字、校正底色。滑块先合成再校正。缓存键为主题、角色与承载面。

**静态验证**　每主题 508 对，共 1,016 对，含同色不同语义的重复配对。矩阵覆盖极端组合，实际界面只消费其中适用的组合。计数不代表屏幕缺陷数。

- 20 种底色取 bg-island、bg-frame、bg-elev、bg-popup、bg-dialog、bg-field、bg-tree-hover、bg-tree-selected、bg-tree-selected-inactive、bg-tab-selected、bg-tab-selected-inactive、bg-current-line、bg-editor-selection、bg-editor-selection-inactive、diff-inserted、diff-conflict、bg-toolbar-hover、bg-toolbar-pressed、bg-toolbar-selected、bg-toolbar-selected-hover。透明底预合成到 island。
- 文字 20 项为 fg、fg-strong、fg-secondary、fg-muted、fg-faint、fg-editor、fg-line-number、fg-line-number-current、link、danger、warning、info、success、syn-keyword、syn-function、syn-string、syn-number、syn-comment、syn-type、syn-markup-heading。每主题 400 对中原始不达 4.5∶1 的有 167／182 对，校正后最低 4.50079／4.50039。
- 控件 5 项为 fg-icon、accent、border-button、border-toggle、bg-toggle-knob。每主题 100 对中原始不达 3∶1 的有 71／61 对，校正后最低 3.00103／3.00417。
- 另测提示、主按钮常态与悬停、开关开与关、工具提示、列表匹配和计数器各自前后景。8 对中原始失败 3／4 对，校正后最低 4.53319／4.52239。图像上的浮标、系统强制颜色及任意用户纸色须实屏采样，矩阵不涵盖这些场景。

## 3 · 组件原尺与工作区坐标

### 字体、间距、边界

- 依 [字体子集](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/styles/fonts.css)、[全局排版](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/styles/global.css)。Inter Variable → Inter → 系统 UI。中文 Windows 优先 Microsoft YaHei UI，macOS 用 PingFang SC，Linux 用 Noto Sans CJK SC。快捷键走系统符号字体。UI 正文 13/18.2/400，标题 13/18.2/600，辅助 12/16.8，计数与条名 11/15.4，命令查询 15/21。字号、行高、字重依次排列。源码默认 JetBrains Mono → JetBrains Mono Variable → 平台等宽，Windows 在中文回退之前优先 Consolas，用户自选时以主字体与回退链为准，13/22/400，粗体 700，默认关闭连字。计时、行列、页码启用等宽数字。按字体实际 ascent/descent 共基线，保留小数到最终绘制。
- 栅格 2、4、6、8、12、16。所有尺寸按 border-box。1 px 内描边由绘制承担，不让状态变更触发重排。固定岛外框 1 px 透明，R10，无投影。窗口最外角交给系统。仅相邻且等距的弧使用 `R外 = R内 + p`，如 R10 菜单与 R4 行的设计内缩 6、R3 开关与 R2 滑块的内缩 1。实际菜单另有 1 px 外框，量外边到行是 7，不能扣掉原 CSS 的 1。树的 12 内距、通栏导航等均遵循组件本身。
- 弹层取 [Popup](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/ui/Popup.module.css)，R10、1 px border-popup、黑影 (x 0, y 6, blur 20)，深／浅 alpha 0.45／0.12。小型内嵌弹面 R8。只读 Tooltip R6，内距 6×10，文字 13/16，图文间隔 8，黑影 0/4/12，alpha 0.40／0.12。通知影 0/8/24，0.45／0.14。对话框 R10，外边 1，外环黑 0.5、alpha 0.60／0.10，再叠黑影 0/10/24、0.35／0.10 与 0/24/72、0.45／0.20。遮挡输入但不压暗主窗口。项目识别色仅在显式设置时使用左上 600×300、22% 径向淡出，不覆盖编辑岛。
- 悬停 80 ms，常规切换 140 ms，最长 220 ms，缓动 (0.2, 0, 0, 1)。减少动态效果时即时。指针默认箭头，链接和可跳转标记才用手形。键盘焦点必须可辨，关闭菜单、弹窗后归还触发项。图标提示附当前绑定快捷键。所有界面文案、无障碍名称、提示与禁用原因从 TextKey 和 I18nBundle 取值。

| 原语 | 标准尺寸、内距、边框 | 状态与行为 |
| --- | --- | --- |
| [Button](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/ui/Button.module.css) | 高 28，最小宽 72，横内距 16，图文距 6，R4，13/13。小号高 24，横 10，不限最小宽。幽灵按钮横 8 | 默认蓝底白字，次按钮 bg-button 和 1 内边，悬停底色向强墨混入 6%。幽灵态透明，悬停与按下取 toolbar 两档。焦点外扩 1 再画 2。禁用无填充、无悬停 |
| IconButton | 小 20×20 R4，常规 24×24 R6，大 28×28 R6。默认图 16 | fg-muted → fg-strong，悬停铺满热区，按下用 pressed，切换用 selected，内环 2。小图独立居中 |
| [Input](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/ui/Input.module.css) | 高 28，左右 8，R4，13，bg-field，框内描 1 | 聚焦改 focus-ring 并向外加 1，错误改 danger 并附说明。搜索带前置图，路径走等宽。输入中不被后台刷新覆盖 |
| [Select](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/ui/Select.module.css) | 高 28，左 9 右 6，图文距 6，R4，箭头 14。无框版高 24，左 6 右 4 | 展开同聚焦。列表上下 6，最大滚动高 320，选项 24、左右外缩 6、内距 8，勾 12，图 14。搜索区内距上 4、横 6、下 6。方向键选，Enter 确认，Esc 撤销 |
| [Checkbox / Toggle](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/ui/Checkbox.module.css) | 复选框 16×16 R3、内边 1、文字间距 8。独立开关 42×18 R3，滑块 16×16 R2，距边 1，移动 24，标记栏 26，11/11/600、字距 0.02em | 关态灰框、开启绿色，标记“关／开”，滑块反向。140 ms，焦点轮廓 2 距边 1，空格切换。上游设置表单的 Toggle 实际渲染复选框，勿把所有布尔项改成开关 |
| Chip、计数与匹配 | 通用 Chip 高 22，横 6，图文距 4，R6，字 12。树中徽标 R4，横 5，字 11。行内引用另见 5.10 | 只读不跟随悬停。选中用 tab 底与内边。匹配文字用列表专用高亮，不加额外标签框 |

**紧凑模式**　显式启用才覆盖标准值。标题／工具头／标签槽 32，标题控件 26，行 22，字段／按钮／标签 24，状态 24，岛 R8、缝 4、上下边 2，树左右 8、上下 2，侧条 4+24+4、图 16，组合框 R2、左右 6，chrome 字号减 1。不可用紧凑尺寸冒充默认稿。

### 可复算的工作区

```text
y=0   ┌────────────────────── 标题与主工具栏 40 ──────────────────────────┐
y=43  │40│ 项目 240 │6│     编辑器      │6│     PDF     │6│ 助手可选 │40│
      │  │ 工具头41 │ │ 标签40 + 线1   │ │ 工具40 + 线1│ │         │  │
      │  │ 文件树   │ │ 路径24 + 正文  │ │ 画布       │ │         │  │
      │  │          │ ├────────── 缝6 + 底部工具窗 ─────┤ │         │  │
H−35  │  └──────────┘ └─────────────────────────────────┘ └─────────┘  │
H−32  └────────────────────── 状态栏 32 ─────────────────────────────────┘
```

按 [停靠网格](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/workbench/toolwindows/ToolWindows.module.css)，外框上下分别空 3，岛间 6，缝只由父布局分配一次。无遮侧条的一侧保留 6。示例按 **1440×900**、双侧图标条、左岛 240、右助手关闭、抽屉 200，使用半开区间。左岛 x=[40,280)，中央 x=[286,1400)，扣缝后 1108，按 Typeditor 55∶45 分到编辑器 609、预览 499，即 [286,895)、[901,1400)。岛 y=[43,865)，编辑和预览到 659，抽屉 [665,865)。分隔缝中心放宽 8 的透明拖区。专注写作、审阅隐藏无用轨道。窄窗优先保证编辑 400、预览 320，先收助手为覆盖，再压侧栏至 184，继而浮动，剩余不足 400+6+320 时单栏切换。阈值由实际可见轨道和缝求和，移除旧 44 宽假设。

## 4 · 欢迎页与项目选择器

参照 [WelcomeView](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/features/welcome/WelcomeView.tsx)、[欢迎页样式](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/features/welcome/Welcome.module.css)、[项目动作](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/features/welcome/ProjectsPage.tsx)、[最近项目](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/features/welcome/RecentList.tsx) 和 [个性化](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/features/welcome/CustomizePage.tsx)。主界面占满标题栏下的客户区。不要把异步加载时的居中备用画面作为首页。

| 部位 | 像素与内容 | 微交互 |
| --- | --- | --- |
| 左导航 | 宽 240，窗口 ≤560 时宽 160。bg-elev，右侧内线 1。内距上 28、横 12、下 14。品牌组横 6、下 8、间隔 6，原创标记 40，名称与版本两行各 18，说明字 11/15，下空 20 | “项目／模板／个性化”高 34，左右负外距 12，左内距 16、右 12，R0 通栏色带。悬停 tree-hover，当前 tree-selected，内焦点 2。底部横 4，齿轮图 18 打开设置，旁列语言和主题入口 |
| 有历史的右区 | bg-island。头部横外距 12、纵内距 12、横内距 4、下内线 1。搜索伸缩，与动作距 8，动作距 4。小按钮高 24 | 按项目名和路径筛选。主操作“新建 Typst 项目／打开文件夹／打开文件／更多”。右区 ≤740 只留 24 图标键，≤218 搜索独占一行。更多含新建文件、模板、管理最近项目 |
| 列表 | 内距上 8、横 12、下 12。行内距 8、间距 12、R8。项目标记 32，顶偏 2。名称 13/18，路径 12/18，行间 2，常规行高 54。分组内左距 32 | hover 用 tree-hover，选中用 70% tree-selected 混 30% island。单击或 Enter 打开，↑↓ 选项，←→ 收展组。更多按钮仅悬停、选中或聚焦时显示，点击不打开项目。右键可置顶、分组、复制路径、在文件管理器中显示、从最近移除 |
| 失效与空态 | 无匹配提示纵 8 横 10。失效项标记半透明，保留路径与“重新定位”。加载图 14，恢复进度区宽 320 | 清除筛选还原锚点。移除只清历史。打开中禁止重复提交，可取消。拖入项目显示 2 虚线、R10、88% 岛面遮罩，松开后按文件类型处理 |
| 首次启动 | 内容横 16、底 40，垂直居中，标题 18/600、说明行高 20、间距 12。操作区上距 16，列距 24、行距 16，每项宽 104。图框 48×48 R10，图 20，底 bg-elev、内线 1，图文距 8 | 新建 Typst 项目、打开文件夹、打开文件、模板。悬停只换图框底，焦点距 1 画 2。按钮整体可点，狭窗自动换行 |
| 模板与个性化 | 模板用相同两行列表，学术论文、Book3000、幻灯片、简历各有独立图标、说明和输出目录预览。个性化内距纵 28 横 32、组间 24、组内 10、标签宽 96、控件距 12 | 新建前校验目录冲突。主题、语言直接绑定设置同一字段，切换不丢筛选。最近项目弹窗高 min(460, 70vh)，内距 10/10/8，搜索与列表距 10，行内距 6×8、R4 |

## 5 · 十个工作面

### 5.1 沉浸式标题栏

依据 [TitleBar](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/workbench/TitleBar.module.css) 与 [平台窗控](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/workbench/WindowControls.tsx)。40 高，内距上 2、右 8、下 0、左 10，主组距 10，组内 4。30 的工具键上 6 下 4，R6。左区项目图 20×20 R4、项目名、下拉，控件左 10 右 6，图文距 6，箭头 16 前距 2。项目名中间省略，弹出最近项目与打开入口。Windows 无边框菜单入口按侧条左缘 5 排列。展开“文件／编辑／视图／导航／Typst／工具／帮助”，菜单标题高 28、横 7、R8、间距 2，另起菜单行时高 30。macOS 使用原生菜单和交通灯，覆盖标题栏左安全区默认至少 83。

中央后退、前进、项目路径／全局搜索。搜索入口复用无框项目控件，Ctrl+K 打开命令，Ctrl+P 限文件，历史按实际跳转入栈。右侧保留“分栏／专注写作／审阅”与侧栏、底栏、预览、助手显隐，使用同一组 28 高 R6 浮动标签和 30 工具键。余宽不足时先路径中略，再把菜单和低频切换收进更多，保留搜索及布局入口。空白可拖窗、双击最大化，交互区排除在拖区外。Windows 每个窗控宽 46、占满高度、无独立圆角，关闭悬停 `#C42B1C`、按下 `#B3271A`，保留贴靠。Linux 按系统按钮顺序，服务端装饰时不重复绘制。

### 5.2 左右工具条

纯图侧条直接落在 frame。横向 5 + 30 + 5，首项上距 6、步长 40、R6、图 20。组间分隔 24×1。左上“文件／大纲／宏包／符号”，左下固定设置。右上“预览／缩略图／助手”，底组“问题／构建日志／耗时”，与标题栏和抽屉共享动作 ID，不复制状态。开启文字时改为 58 宽键，最小高 44，内距上 6 横 2 下 5，图文距 3，标签 11/13.2，项距 4，更多键高 30。条名最多两行，容器 ≤62 时单行省略。计数角标相对图标左 10、上 −5，最小宽 13、高 13、横内距 3、R7、9/13/600，用 bg-active 与 fg-emphasis，不拦截点击。

普通 fg-muted，悬停 stripe-hover + fg-secondary，打开用 stripe-selected + fg-emphasis（深 `#D1D3D9`／浅 `#000000`），工具窗获得焦点时保持选中底并令图标继承前景。删除右下勾、贴边竖线、常驻阴影。再次点击当前工具折叠，失焦保留打开态，键盘焦点内环 2。右键切文字、移动位置、固定／悬浮或隐藏。拖入时以 18% accent 底和 1 内环标目标，放置线宽 2。

### 5.3 项目树、大纲、宏包与符号

参照 [工具头动作](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/features/project-tree/HeaderActions.tsx)、[项目行](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/features/project-tree/ProjectView.module.css)、[Tree](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/ui/Tree.module.css) 与 [缩进计算](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/ui/Tree.tsx#L394)。左岛默认 240，R10。头高 41，横 8，组距 4，标题键高 24、左 4、R4、下箭头 12。操作键 20、图 16、间距 2，悬停窗体或焦点进入时显示，菜单展开期间保持，不占用新空间。

- 原有顺序为“定位当前文件／展开所选／全部折叠”。启用“始终定位打开的文件”时隐藏定位键，无选项禁用展开。Typeditor 补“筛选／新建／固定或取消固定／更多／隐藏”。新建拆出文件、文件夹和模板。宽度不足把新建、筛选、展开放入更多，保留定位、折叠与图钉。更多提供按名称／类型／修改时间排序、文件夹优先、紧凑目录、隐藏文件、预览标签、单击打开、单击展开、跟随当前文件和全部展开。
- 列表顶部、底部各 4，左右各 12。滚动条显现时尾内距改 8，文字尾留 12。行高 24，右内距 2，R4。13/18.2，项目根 600，元数据与名称距 6，主入口徽标字 11、横 5、R4、bg-control。悬停、聚焦选中、失焦选中依次用 tree-hover、tree-selected、tree-selected-inactive。首尾与深层共享同一底板。当前章节与键盘游标分开。内联重命名高 18、横 4、R4。Esc 取消，Enter 校验，错误波线不改行高。

```text
岛左缘      12          18d         16     4    16    4   文本         2    12
           ┌──────── 行底 R4 ────┬───────┬───┬──────┬───┬──────────────┐
深度 d     │ 祖先导线与缩进       │ 展开槽│   │ 类型 │   │ 名称  ›  尾项│
           └─────────────────────┴───────┴───┴──────┴───┴──────────────┘
```

从岛左缘量，箭头起点 12+18d，图标 32+18d，文字 52+18d。叶子保留空槽。可选引导线宽 1，穿过祖先展开槽中心 20+18k，止于末子项中心。深层可横滚，尾部动作固定，路径提示显示全名。↑↓ 移动，←→ 收展，按字检索，单击预览，双击固定。多选右键保留集合，菜单目标在集合外时先更新选择。虚拟列表测量、首行恢复、命中统一使用 24。

**文件范围切换**　用标题键本身显示“主文档依赖 ▾”或“项目文件 ▾”，不另加一排筛选器。41 高头内上下居中，左距 8，键内左 4，字 13，距 4 接 12 箭头。菜单与文字键左边对齐，R10，两个 24 高选项，在当前值前画勾。Enter 或 ↓ 展开，Esc 还焦。每工程持久化范围，首次有入口选主文档依赖，未设置入口时选项目文件并在菜单解释依赖项不可用。标题和动作间至少 4，右侧 20×20 键、间隔 2。240 岛扣左右 16、标题预留 100 与间距 4，剩 120，最多 5 键（5×20 + 4×2 = 108）。按定位、全部折叠、筛选、图钉、更多保留，展开所选、新建文件与新建文件夹均可从更多到达。宽时恢复全套。菜单关闭保留各自查询、展开路径、滚动锚点与多选集合。

| 范围 | 数据与展开 | 定位、搜索、失败 |
| --- | --- | --- |
| 主文档依赖（DAG） | 唯一根为活动主入口 .typ，按真实编译依赖边显示可达的 #import、#include、#bibliography、#image 和其他编译读取。按规范文件 ID 去重节点，按父路径保留引用实例和关联类型。公共子节点用链标识，可定位首次出现。环形错误停止展开并链接诊断 | 只搜索可达节点，保留祖先。当前文件不在图中时提供“切到项目文件并定位”。缺边证据不猜父节点，编译失败显示同入口上次成功图及版本。切入口立即隔离旧图，首次编译等待或显示错误。新文件不会因新建自动进入图 |
| 项目文件 | 只异步读取根目录的一层。展开哪个目录才枚举它的直接子项，分页合并，折叠取消过期请求。禁止启动递归遍历、跟随符号链接递归或借展开全部预取整棵树 | 定位只展开已知相对路径的祖先链。展开所选只读一级，“全部展开”限已加载节点。筛选先标明“已加载范围”，完整查找作为显式可取消任务。目录变化只失效对应父级。权限错误显示可重试行 |

以工程、主入口、编译代次或目录请求序号校验回包。现有文件集合若不能证明父子关系，交给架构方补只读依赖边合同，侧栏不得用正则扫源码补图。

**Typst 工具**　大纲独立五筛选“标题／图／表／公式／标签”，首次仅标题打开。点项跳源码，点尾页码跳纸面。H1/H2/H3 按层收展，关标题时剩余类型按文序平铺，保留搜索、展开与历史页码。宏包与符号默认用标准 24 行，信息过长在说明区展开，保留本地缓存、版本、离线标识、复制与插入。符号按当前 Markup、Math、Code 上下文插入，字体预览与符号名分列。文件行“设为主入口”与右上“固定工具窗”使用不同图形和提示。

### 5.4 标签、路径与原生媒体

[Tabs 横排覆盖](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/ui/Tabs.module.css) 与 [EditorArea](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/editor/core/view/EditorArea.module.css) 的最终横排为高 40、左右 4、列距 4。标签高 28、R6，左右 8，内部间距 6，图 14，标签最大宽 260。可关闭项右留 18，关闭槽靠右 2、宽 16、高 20、R4，叉 11、钉 14。普通未保存点直径 6，悬停、选中或上下文菜单打开时换关闭键，固定脏点 4。独立无障碍名称保留脏状态。焦点组当前标签用 bg-tab-selected 与 1 内描边，失焦切 inactive 对，悬停走 toolbar-hover。上下线透明。底部结构线 1。拖动留空槽和插入线，鼠标中键关闭，Alt 单击关闭其他，脏稿先走保存确认。

溢出区左右 4，尾部动作区左 8 右 6、间距 2，提供列出标签、分栏、更多。预览标签斜体，首次编辑或双击固定。文件导航条高 26，分隔箭头 16，根图 12，其余图 16。编辑器内代码路径另按 max(24, 字号+8) 计算，左右 8，级距 2，文字按钮高 max(20, 字号+4)、横 4，当前项 tree-selected-inactive。点击父级列同级目标，长路径保留末项，支持横滚，焦点移动时滚入视野。

PNG、JPG/JPEG、WebP、SVG、PDF 均在原生标签打开。图片显示尺寸、缩放、实际大小、适宽、整图、复制路径和外部打开，透明区域不改变原图。SVG 以目标设备倍率重绘。独立 PDF 使用同款分页工具，隐藏仅编译预览可用的源码同步，保留定位、缩放和媒体历史。切换标签恢复各自滚动、倍率、焦点，不改变主入口。

### 5.5 编辑器、缩略地图与内联提示

参考 [编辑器主题](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/editor/core/cm/theme.ts#L323)、[滚动条](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/ui/Scrollbar.module.css)、[提示绘制](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/editor/lsp/theme.ts#L617)、[提示行为](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/editor/lsp/inlay.ts)、[分类预览](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/features/settings/pages/editor/InlayHintsPanel.tsx)。

| 层 | 标准与约束 |
| --- | --- |
| Gutter | 参考宽度变量 52，实际为可变列。行号字为源码字号减 1，最小 1，右对齐，左右 4，最小列宽 max(16, 源码字号)+8。折叠列 16，悬停时显可折叠箭头，已折叠常显。与文本之间 1 border-gutter。Typeditor 诊断槽保留 16，总宽取 max(52, 16 + 实测数字列 + 16 + 1)，以最长行号和折叠范围量宽 |
| 当前行 | 从行号到底文连续铺 bg-current-line，行号改 fg-line-number-current。选区优先于当前行。缩进导线 1，用 border-indent-guide，作用域活动线用 active。软换行仅首行画行号。诊断点、波浪线与行末说明互不挤占 |
| 滚动条 | 上游全局和自绘轨宽 10，透明边 2，实际色芯宽 6、CSS R6、最短 32。树与弹窗局部 R5。滑块普通／悬停见表，拖动沿用悬停。可操作滑块按实际底色验 3∶1 |
| Minimap | Typeditor 保留 64 宽图带，右接 10 轨，同源码底，无独立圆角、标题或投影。保留 512 行缓存上限、每行至多 96 字符的摘要。文字按语法角色画 1 高短线，视窗投影用 bg-tree-hover 铺底、1 control 上下沿，诊断／搜索各用 2 宽独立标记。悬停增强视窗，按空白居中定位，拖动保留抓取偏移。缩略图、滚动条与正文共用投影累计高度，折叠、变高公式、软换行后不漂移。窄窗暂隐不改偏好 |
| 公式 | 沿用 [09 的矢量投影](09-inline-vector-math-architecture.md)。行内与块级均画字形轮廓和几何路径，禁止位图代替。行高取 max(22, 共同基线以上最大值 + 以下最大值)，块级独立居中。光标、选区边缘或 IME 进入时本次事件即展开源码，离开后按代次恢复，保持顶端源锚点 |
| 引文、交叉引用与脚注 | `@key`、`#ref` 使用真实编号如 [3]、图 2，脚注用上标 [注1]。采用 R4、横 6、纵 1 的 inlay 底，引用用 link，脚注用 hint。无唯一解析结果保留源码。悬停出详情，单击回源，Ctrl/⌘ 单击跳目标。静态 `#image` 路径停留 350 ms 异步显示缩略图，最长边 256 设备像素，浮层 R10、内距 8，移开取消，不占行高 |

**Typst 内联提示。** 参数名置于位置参数前，如 `#rgb(32, 64, 96)` 对已经确证的形参显示名称。类型紧接定义名，示例 `#let n = 42` 显示 `: int`。常量值仅显示后台已有的可验证求值，标签目标只在同版快照可唯一解析时显示。已命名参数、重载不明、重复信息、未完成语法、已被公式或引用投影覆盖的跨度均跳过。禁止为了提示在 UI 线程求值。

- 实际编辑器采用 UI 字体，字号 max(1, 源码字号−1)，默认 12，行高 1 倍，基线对齐，上下 1、左右 6，R4，默认高 14，无边框、无影。按提供方左右留白标记分别加 4。保留空格，最多 50 字符，截断不破坏字素，悬停看全名。设置示例上游另用 0.9em、横内距 4、横外距 2，实际编辑区按前述样式。
- 零源长度的展示片段只占显示宽度。方向键、复制、撤销、保存及导出不包含提示。命中映射到相邻源边界，IME 期间暂隐冲突片段。Ctrl/⌘ 悬停可导航部分出现偏移 2 的下划线，单击跳定义。右键“关闭此类提示／内联提示设置…”直接作用于对应类别。
- 设置总开关下列参数名、推断类型、常量值、标签目标四类。建议默认仅开前两项，常量与标签按需开启。搜索命中时切到对应示例。关闭总开关保留子项偏好。按文件、版本、视口和配置代次投递，过期即弃，不建立第二份文本。

### 5.6 实时排版与 PDF 岛

上游提供通用工具窗、字段和弹层原语。本节将它们组合为 Typeditor 预览，缩放档位与命中由 [预览工具条](../../crates/preview/src/canvas/toolbar.rs) 和 [导航](../../crates/preview/src/canvas/navigation.rs) 持有。

- 岛 R10，工具头高 41 含 1 hairline，横 8、组内 2、组间 8、分隔 1×16。工具键 24 R6、图 16。页码 Input 和倍率 Select 高 28 R4，复用第 3 节。页码框按总页数字宽加 16，后跟“/ 总页数”。倍率输入保留 75 宽，箭头 14，选中值右对齐。输入时不覆写，Enter 应用，Esc 或无效值恢复并说明合法范围。
- 顺序为缩略图、上一页、页码、下一页、缩小、倍率与菜单、放大、适宽、整页、同步锁、深色纸张、导出与下拉、更多。倍率菜单先“实际大小 (100%)／适合页宽／适合整页”，再 50、75、100、125、150、200、300、400%。保留任意整数 1–6400% 和 Ctrl+滚轮指针锚定。首末页禁用越界键。主按钮导出 PDF，下拉含 PDF、PNG、SVG。先把适配项移入倍率菜单，再把同步、纸色、导出移入更多，最后收翻页及加减键，绝不截断页码与倍率。
- 外缘 24、纸间 16、纸边 R2，纸影 0/2/8 黑 14%。缩略条 112，仅绘可见项及缓冲，审阅净宽 ≥864 双页。缩略参考和稳定清晰图分开缓存。任意 window_scale 及缩放下，以实际布局宽高乘 window_scale 决定设备像素，不能叠乘已包含的 zoom。共享边界只取整一次。点纸、点源码使用同一页矩形和 pt 变换，跨文件、公式、标题、内部链接往返可复现。
- 按最新交互要求和两端现有测试，**显式双向跳转均为 900 ms**，从命中帧起亮度线性降至零，源码青条宽 3，预览目标外扩 3、青色细框与 12% 填充。减少动态改静态短亮。旧 600／700 ms 不再作为显式跳转截图时序。程序滚动不得触发回跳，手动滚动暂停跟随并显示“恢复跟随”。编译失效保留同入口成功稿，纸面 6% 暗层，顶栏“上次成功／查看问题”，恢复同帧替换，不闪白。深色纸张不反色照片和指定彩色元素，不影响导出。

### 5.7 底部工具窗

按 [问题视图](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/features/code-insight/ProblemsView.module.css) 与 [日志工具条](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/ui/LogPane.module.css)。右下工具组与抽屉共用选中项。横跨编辑与预览，默认收起，展开 200，最少 120，最高工作区 45%，距上岛 6，拖缝调整，重开还原。头高 41，内距横 8，底线 1。紧凑 Tabs 容器高 28，子项高度按 max(22, min(28, 容器高−6)) 得 22，横内距 10，R6、间距 2。标题“问题／构建日志／耗时”，尾部更多、固定、隐藏，打开不抢焦点。

问题树行高 24、内容距 6，按文件分组，严重程度图 16、次数、位置、说明分列，展开提示随内容增高。Enter 定位，右键复制、跳转、发送给 AI。日志条高 32、横 10、组距 12、下线 1，查找、跟尾、复制、导出日志、发送给 AI、清空。13/22 等宽，保留最近 2,000 行，上滚暂停跟尾。导出让用户选择路径并报告错误，发送前展示将附加的范围，过滤凭据与敏感路径。耗时保留 60 次，分列编译、栅格、上传和总耗时，数值可访问，选中跳同代日志。

### 5.8 状态栏和性能浮层

[状态栏 CSS](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/workbench/StatusBar.module.css) 及 [溢出算法](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/workbench/StatusBar.tsx)。高 32、左右 10、下 3，直接使用 frame，无顶边，UI 13/18.2。项外横 4，内键横 4，中间弹簧最小 8。左侧错误／警告可筛选，编译状态与耗时可开 HUD，入口可切换，内存可展开。失败时提供“查看问题／重新编译”，入口失效提供“重新选择主入口”。右侧行列、编码与语法模式、Typst 实际版本、页序、缩放。保留编译、光标与页序，低优先项按可用宽度进更多。任务进度条宽 96、任务区最大 320。HUD 以触发项为锚，宽 min(440, 窗宽−24)，按弹层原语绘制。数值缺失用“—”，展开至多 4 Hz，关闭停采样。

### 5.9 设置与模态

按 [设置壳](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/features/settings/dialog/SettingsDialog.tsx#L285)、[导航与表单布局](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/features/settings/dialog/SettingsDialog.module.css)、[分组行](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/features/settings/components/Form.module.css)、[对话框](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/ui/Dialog.module.css)。首选宽 980，高 min(720, 窗高−48)，四周安全距 24，标题栏 32，macOS 常规窗头 40。单层表面，导航与正文间 1 细线，水平方向可调。左宽初始 22.5%，最小 160，最大 40%。搜索外距上 7 横 8 下 9，树底 6，首级 600，展开箭头前 10。设置树特例为横向零留白、通栏 R0 选中底，焦点转右也保留蓝底。

右侧头最小高 28，左 16 右 12，间隔 12。前进／后退相距 2，路径父级可点击，显示当前作用域与重置。正文上 11、左右与下 16。组间 22，标题行 22、600，标题后 8 接 1 横线，下距 6。带标题行统一内缩 22，标签与控件列距 8，行最小 28，上下 2 横 6，左右外移 6，提示顶距 4、12/16.8。内容宽 ≤440 时字段移到标签下，行距 6。底栏纵 12 横 16、按钮间 12，macOS 下距 16。Windows／Linux“确定、取消、应用”，macOS“取消、应用、确定”。搜索按类别、标题与控件词过滤并定位，变更标记与恢复默认可见。应用后保持窗口，取消回退本次未应用的预览，错误聚焦字段。

| 分类与子页 | 控件与行为 |
| --- | --- |
| 外观与行为 | 主题、跟随系统、语言、密度、UI 字号、减少动态、启动恢复、工具条文字。用 Select、Checkbox 或独立 Switch，实时预览 |
| 编辑器 › 字体与排版 | 主字体单行可搜 Select，单独一组“回退字体链”每行序号、字体、上移／下移／移除，底部添加。各字体选择列沿用 220 宽，去重、提示缺字，不覆盖主字体。下面是字号、行距、连字、换行、制表宽度与中英日、数学和 Typst 等宽预览，使用实际回退链。文档字体目录独立配置 |
| 编辑器 › 显示、内联提示、源码折叠显示 | 行号、折叠、导线、Minimap。提示按 5.5。数学“全部／仅块级／关闭”，引文与交叉引用、脚注、图片悬停独立开关。展示源码和排印结果，光标进入时展开 |
| Typst › 编译与导出 | 引擎版本只读、工程根和入口、实时／保存时／手动、自动或指定防抖、typstyle 保存格式化、系统字体扫描、有序字体目录、宏包缓存与离线。PDF／PDF-A 支持项、PNG 144／300／600 DPI、SVG、默认页段、路径和冲突策略。按实有能力启用 |
| 预览与性能 | 同步锁默认值、深色纸张、默认倍率、单双页、缓存预算、栅格线程、详细 HUD。修改缓存和倍率不降低最终显示分辨率 |
| AI 助手 | AGY、Codex、DSH、OpenCode、Claude Code、自定义 ACP。可执行路径、连接检测、模型、思考等级、Fast、自动上下文、附件上限与写权限。测试与错误信息脱敏 |
| 快捷键 | 查命令及现有绑定，录入时检查冲突，支持撤销和单项重置，菜单与提示同步 |

**真实组件接线**　保留 `SelectState`、`SelectEvent::Confirm`、`InputState` 和 `Switch::on_change`。选择器使用 `Select::new`、`menu_max_h(px(320.))`，以稳定 ID 保存选择。独立开关的 GPUI 默认在 rem=16 时为 36×20，主题半径 ≥4 时内部按胶囊绘制。仅对外层调用 rounded 无法得到 42×18。使用组件可用的部件样式接口或向组件层提交可配置轨道与滑块方案，保留真实 Switch 的输入、焦点和无障碍语义，禁止覆盖第二个假开关。常规布尔行使用真实 Checkbox。命令面板、导出与确认共享弹层标准。导出明确快照版本、页数、冲突与取消，旧稿须显式选择。

### 5.10 AI 写作工作区

参考 [上游输入框](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/features/agents/Composer.module.css)、[行内引用](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/features/agents/ReferenceChip.module.css) 与 [评审栏](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/features/agents/review/Panel.module.css)，执行 [06 产品约定](06-ai-harness-product-spec.md) 与 [07 适配协议](07-ai-harness-protocol-adapters.md)。

- 助手作为右岛，沿用本地 260–620 可调宽。头高 41。会话内容最大宽 900，内距 12，消息距 12，块距 8，文字 13×1.4。正文直接排在岛面，工具结果可折叠。待授权项显示动作、目标路径与允许／拒绝，未接通时明确保留草稿。
- 输入框 R10，bg-elev，内框 1 border-popup，悬停 border-strong，聚焦 bg-field 加内外各 1。文字区上留 10，正文内距上 2 横 12 下 6，最小总高 44，13/19.5，滚动上限 280。展开时上限 min(65vh,560)。底条内距上 4 横 8 下 8、距 4，组内 2，图标按钮 24。
- `@file` 是光标所在处的行内原子。高 max(20,1.5em)，字 12，左右内距 4／6、外距各 1，图文距 4、R4，fg 的 9% 底和 14% 内线。悬停用 16% accent 底与 40% 边，选中换编辑器选区色与 50% 边。方向键跨越、退格整项删除、回车确认候选。选择文字或公式自动附到下一问，Ctrl/⌘+L 固定多个选区，支持拖文件、章节、图片和预览／诊断快问。发送前可逐项移除。
- 底部放后端／模型、思考等级、Fast、模式、发送／停止。思考菜单宽 min(356,窗宽−24)，上下 6，模型列表最大高 240。按能力显示低、中、高、极高。Fast 独立，换后端默认关，说明费用变化。窄时折行，发送始终可达。
- **Before / After** 直接进入编辑器流。删除原文在前，低饱和红底用 diff-conflict，保留贯穿原文字形的 **1 px 删除线**。新增在后，底 diff-inserted。每行 R0、无卡片或影，左 2 直色条，行号 40 右对齐，独立 20 宽列居中画 `−`／`+`，续行对齐正文。每块尾留 28，右下 13 勾叉加“接受／拒绝”，支持局部接受。评审栏 40，切前后块与文件，批量按钮用 14 图，仅处理未决项。冲突或版本变更时重算并复核，一次应用可撤销，不覆盖后续人工编辑。

## 6 · 右键菜单与键盘等价操作

依据 [Menu](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/ui/Menu.module.css)、[文件菜单](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/features/project-tree/contextMenu.ts)、[编辑区与标签菜单](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/editor/core/contextMenus.ts)。以下定义 Typeditor 各组的显示顺序，组间画一条分隔线。先按目标类型和真实能力构造菜单，删除空组与相邻分隔。临时不可用的动作置灰并解释，禁止无响应菜单项。Shift+F10 打开，↑↓ 移动，→ 展开，← 返回，Enter 提交，Esc 逐层退回，屏幕边缘翻向。右键不能悄悄切换入口或丢失选区。

**几何**　最小宽 180、常规最大宽 420，1 外框、R10，上下 6，行高 24、横外距 6、R4，左 6 右 8，图 16、间距 6，字 13，快捷键前 12、最多占一半，子菜单箭头槽 14。分隔线高 1，纵外距 4 横 14。组标题 28、横 12、600。无图也留图标列。当前行用 tree-selected，危险项用 danger。源控件在菜单存续期间保持悬停态。

| 目标 | 菜单分组，从上到下 |
| --- | --- |
| 文件／目录 ① | 新建 › Typst 文件、普通文件、文件夹、从模板新建。打开、在右侧分栏打开、在新窗口打开、跳到源码。单个 .typ 可设为主入口，当前入口打勾。依赖节点增加“查看引用来源／在项目文件中定位” |
| 文件／目录 ② | 剪切、复制、粘贴、复制路径或引用 › 绝对路径、项目相对路径、相对当前文件路径、Typst 引用。查找使用位置、在目录中查找、在目录中替换 |
| 文件／目录 ③ | 重命名、移动到、创建副本、安全删除、删除。格式化、从磁盘重新加载、与文件比较、比较选中的两个文件或目录。打开方式 › 在文件管理器中显示、系统默认应用。附加到 AI、插入图片／包含／导入。目录追加展开所选、递归折叠。空白区仅新建、粘贴、刷新与视图选项 |
| 编辑器 ① | 显示上下文操作、快速修复、查看诊断、在预览中显示。撤销、重做。剪切、复制、粘贴、特殊复制与粘贴 › 纯文本、带格式、路径、路径与行号、引用、粘贴历史。全选、列选择、查找／替换 |
| 编辑器 ② | 查找使用位置、转到 › 定义、相关符号、引用目标、行号、主入口。折叠 › 展开、折叠、全部展开、全部折叠、折叠选区。重命名符号、提取变量／函数、格式化文档／选区、插入符号、注释／取消注释 |
| 编辑器 ③ | 显示 › 内联公式、引文、脚注、图片悬停、内联提示及设置、Minimap、自动换行。右侧分栏、与文件／剪贴板比较。引用到 AI、解释选区、改写、询问诊断。提示原子优先弹出专用菜单 |
| 标签 ① | 关闭、关闭其他、全部关闭、关闭未修改、保留固定关闭其余、关闭左侧／右侧、关闭只读项、重新打开关闭的标签。固定／取消固定、保持预览标签打开 |
| 标签 ② | 复制路径、复制相对路径、复制引用、重命名、在文件管理器中显示、在项目树定位、设为主入口。右拆分／下拆分、拆分并移动、移至／打开到另一组、切换方向、最大化／还原、取消拆分、取消全部拆分、新窗口打开 |
| 标签 ③ | 跳至预览／返回源码、与文件比较、与剪贴板比较、收藏打开的标签、配置标签栏。媒体标签改为实际大小、适合、复制路径、外部打开，不出现源码重构 |
| 预览、诊断、日志 | 预览提供跳源码、复制所选、页码与缩放、同步、深色纸张、导出、就此页提问。诊断提供跳转、复制消息与位置、筛选、提问。日志提供查找、复制选择／全部、导出、发送到 AI、清空 |

删除、移动、覆盖、外发上下文均有明确对象与确认。工程根禁移动／删除，越权路径只读，目录禁移入自身子级，多选按动作可用范围求交集。仅具备可靠语义时开放自动重构。拖放与菜单复用同一命令及安全检查。

## 7 · 图标审计与交付目录

### 7.1 实物证据及旧件处理

[上游图标注册器](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/src/ui/icons.tsx#L1070) 区分单色、带主题变体的彩色与独立画板。逐文件读取 expui 833 个和 openidea 445 个 SVG 的属性，共 1,278 个。16×16 viewBox 各 667／359 个，20×20 各 82／25，14×14 各 68／16。明确写 1.5 线宽的分别为 47／18 个，openidea 另有 31 个写 1.2、17 个写 1.3。部分为填充轮廓或默认线宽。搜索、关闭、折叠用圆端，PDF 样本线宽 1.25。不存在统一的“全套 1.5”。以下是结构审计，粗细与失真风险由尺寸和路径判断，待 1× 屏截图确认。

本地 `crates/app/assets/icons/` 在基线不存在。[assets.rs](../../crates/app/src/shell/assets.rs) 用 SHAPES 动态生成 38 个 `icons/<id>.svg`。24 画板、描边 1.8，缩到 14、16、17、20 时分别为 1.05、1.20、1.275、1.50。侧栏另用 24 画板、2.25 线宽，缩至 16 为 1.50。两套在同一行相差 25%。

| 原有 ID，全量 | 可见风险与改法 |
| --- | --- |
| left-panel、bottom-panel、preview-panel、split | 小窗格分隔与预览双点缩放后拥挤。共用窗框和光学中心，左右下分隔留足空白 |
| mark、files、document、file-typst、folder、image | 入口和普通文件混淆，树与标签画法不同。品牌、文件折角、目录开合、图片符号各有独立母版 |
| assistant、pin、settings、packages、outline、symbols | 星芒副点、针脚、齿轮、箱线、列表点与求和端点在小尺寸过密。区分 20 与 16 的墨迹，工具固定和文件入口分离 |
| academic、resume、slides、review、write | 细笔画密度不一，书本既作模板又作审阅的风险。另给 Book3000 独立图形 |
| back、forward、search、copy、external、save、export | 标题与日志图标尺寸不一，搜索柄、双纸重叠、出框箭头需按 16 重新对齐 |
| window-minimize、window-maximize、window-restore、window-close | 仅作非原生窗控，跟随系统命中与笔画，禁止替代标签关闭图 |
| x、chevron-down、chevron-right、chevron-up、check、circle-x | 字符叉与 SVG 叉混用，缺左箭头和诊断全套。缩到 11 时需单独调校叉号，状态勾不能缩为角落装饰 |

还需清理下列分散来源。

- [侧栏行](../../crates/sidebar/src/panels/view/rows.rs) 的 PIN、LINK、COPY、INSERT、DOWN、RIGHT、collapse、开／闭文件夹、Typst、书目、图片、PDF、附件共 14 个局部路径，改为统一 ID。移除行内重复格式化 SVG，文件类型由扩展名和角色解析。
- [预览工具条](../../crates/preview/src/canvas/toolbar.rs) 的翻页、加减、下拉与更多仍用文本符号。[媒体栏](../../crates/app/src/shell/media.rs)、[抽屉](../../crates/app/src/shell/drawer.rs)、标签、面包屑、侧栏清除、设置增减及弹窗关闭也有文本图形。逐处换成目录图，不改真正的倍率、计数或正文符号。
- [补全](../../crates/editor/src/view/ide.rs) 当前用函数、参数、符号、标签、包、路径、字体、类型、常量、语法十类字符及彩色表情。统一改图。[折叠](../../crates/editor/src/view/paint.rs) 的 1.5 手画箭头与树箭头对齐。公式、用户原图、真实数学符号和诊断波线不属于壳图标。

### 7.2 原创绘制和颜色

目录以 `icons/` 为虚拟根，使用原创 SVG，主画板 `0 0 16 16`，内容尽量落在 [1,15]，中心 (8,8)。横竖 1 px 线对齐半像素中心，2 px 对齐整数。默认 round cap／join，纸边折角保留干净的折线。下列线宽为本项目制图交付值，上游按图逐件绘制。单色 chrome 的 16 版用 1.25，折叠和小叉用 1.5，复杂多线图用 1.2。独立 20 版用 1.5，14 版用 1.2，11 叉用 1.25，均为目标显示尺寸下的有效线宽。小图删非必要内部线，禁止用字体字符冒充。文件类型用窄描边加低饱和填充，单色经 GPUI mask 着色，双色分离轮廓与底片。缓存按图标、尺寸、主题、倍率区分。

| 代号 | 深色轮廓／填充 | 浅色轮廓／填充 | 说明 |
| --- | --- | --- | --- |
| C、V | `#CED0D6`、`#B4B8BF` | `#6C707E`、`#818594` | 常规图、展开箭头。按钮状态由 fg-muted／fg-strong 覆盖 |
| F | `#CED0D6/#43454A` | `#6C707E/#EBECF0` | 目录 |
| I | `#548AF7/#25324D` | `#3574F0/#E7EFFD` | 图片与 SVG |
| P | `#F06A6C` | `#D9383A` | PDF |
| T、品牌 | `#70CDD5`、`#239DAD` | `#006A75`、`#239DAD` | Typst 专属，小标不承载文字 |
| B、K | `#71A1FE`、`#D59637` | `#2F5EB9`、`#A56906` | 文献用 link，配置用 warning 的同色阶，靠轮廓区别 |
| E、W、N、S | `#F57E84/#D59637/#548AF7/#6DB083` | `#C54E58/#A56906/#3871E1/#338555` | 依次为错误、警告、信息、成功。必要图形按第 2 节验 3∶1 |

### 7.3 统一清单

共 **229 个唯一文件名**。其中 38 个保留壳 ID 并重绘，191 个为壳注册表缺项，含侧栏既有形状的统一命名。下列是待交付资产合同，本次未创建 SVG。尺寸以组件消费处为准，同义动作可共享绘制资源。文件树用 16、标签和输入引用用 14、侧条默认 20 紧凑 16，系统窗口优先原生。

| 用途 | 文件名 | 基准尺寸／颜色 | 图形说明 |
| --- | --- | --- | --- |
| 欢迎标记 | `mark.svg` | 40 / 品牌 | 保留原创字标比例，标题角标取 20 |
| 项目动作 | `new-project.svg` `open-folder.svg` `open-file.svg` `new-file.svg` `new-folder.svg` `templates.svg` `recent-projects.svg` `project-group.svg` `relocate.svg` | 20 / C | 加号、开文件夹、单文件、模板四宫格、时钟。项目列表缩至 16 |
| 模板 | `academic.svg` `book-3000.svg` `slides.svg` `resume.svg` | 20 / C | 学术帽、书脊、演示幕、简历页 |
| 首页外观 | `theme-light.svg` `theme-dark.svg` `language.svg` `system-theme.svg` | 16 / C | 太阳、月亮、地球与系统窗口 |
| 标题与历史 | `main-menu.svg` `back.svg` `forward.svg` `search.svg` `search-everywhere.svg` `more-horizontal.svg` `more-vertical.svg` | 20 / C | 菜单线同长，后退与前进严格镜像 |
| 面板切换 | `left-panel.svg` `bottom-panel.svg` `preview-panel.svg` `right-panel.svg` `assistant.svg` | 20 / C | 窗格负形切割，助手为独立星芒 |
| 布局 | `split.svg` `write.svg` `review.svg` | 16 / C | 分栏、笔尖、书页 |
| 系统窗控 | `window-minimize.svg` `window-maximize.svg` `window-restore.svg` `window-close.svg` | 系统 / C | 按原生标题栏优先，恢复图用双窗叠放 |
| 工具条 | `files.svg` `outline.svg` `packages.svg` `symbols.svg` `settings.svg` | 20 / C | 项目树、分级目录、包裹、求和、齿轮 |
| 范围与依赖 | `scope-dag.svg` `scope-project.svg` `link.svg` `dependency.svg` `shared-node.svg` | 16 / C | 有向分支、项目根、链条、共享节点，区别入口与依赖 |
| 树头 | `locate-current.svg` `collapse-all.svg` `expand-all.svg` `expand-selected.svg` `filter.svg` `pin.svg` `unpin.svg` `float.svg` `dock.svg` `hide.svg` `refresh.svg` | 16 / C | 靶心、双层减号／加号、漏斗、固定与浮动 |
| 树与路径 | `chevron-right.svg` `chevron-down.svg` `chevron-up.svg` `chevron-left.svg` | 16 / V | 四向同源转折，选择框显示 14 |
| 文件夹 | `folder.svg` `folder-open.svg` | 16 / F | 闭合带耳，打开态增加斜前片 |
| Typst 文件 | `file-typst.svg` `file-typst-main.svg` `main-entry.svg` | 16 / T | 同一折角纸张，主入口另带右下角实心菱形 |
| 文献与标记 | `file-bib.svg` `citation.svg` `reference.svg` `footnote.svg` `label.svg` `bookmark.svg` | 16 / B | 书页、引文框、链接、上标、挂牌、书签 |
| 图片与图形 | `image.svg` `file-png.svg` `file-jpg.svg` `file-webp.svg` `file-svg.svg` | 16 / I | 位图共享山峰，SVG 用节点折线 |
| PDF | `file-pdf.svg` | 16 / P | 折角和连续线，避免微缩字母 |
| 配置 | `file-toml.svg` `file-json.svg` | 16 / K | 方括号与花括号 |
| 文档 | `file-md.svg` `document.svg` `file-generic.svg` `attachment.svg` | 16 / C | 下箭头、通用页、附件回形针 |
| 大纲 | `heading.svg` `figure.svg` `table.svg` `equation.svg` `tag.svg` | 16 / C | 标题层级、图框、网格、等式、标签 |
| 标签及通用 | `x.svg` `check.svg` `add.svg` `remove.svg` `dirty.svg` `tab-overflow.svg` `reopen-tab.svg` `keep-tab.svg` | 16 / C | 标签关闭专用显示 11，脏点为 6 实心圆，固定脏点 4 |
| 分组操作 | `split-right.svg` `split-down.svg` `move-to-right-group.svg` `move-to-lower-group.svg` `move-group.svg` `swap-groups.svg` `unsplit.svg` `maximize-editor.svg` `restore-editor.svg` `new-window.svg` | 16 / C | 分割方向与移动箭头分开表达 |
| 编辑命令 | `undo.svg` `redo.svg` `cut.svg` `copy.svg` `paste.svg` `select-all.svg` `save.svg` `save-as.svg` `rename.svg` `move.svg` `duplicate.svg` `trash.svg` | 16 / C | 统一剪贴板和文件操作，危险项用 E |
| 路径与查找 | `external.svg` `reveal.svg` `copy-path.svg` `copy-relative-path.svg` `copy-reference.svg` `find.svg` `replace.svg` `find-usages.svg` `compare.svg` | 16 / C | 外部打开、系统定位、相对路径与搜索 |
| 编辑外观 | `fold.svg` `unfold.svg` `word-wrap.svg` `minimap.svg` `scrollbar.svg` `line-numbers.svg` `format.svg` `inline-math.svg` `inlay-hints.svg` `type-hints.svg` `conceal.svg` | 16 / C | 折叠与展开共用树箭头轮廓，提示图为基线上的短标签 |
| 补全 | `completion-function.svg` `completion-parameter.svg` `completion-symbol.svg` `completion-label.svg` `completion-package.svg` `completion-path.svg` `completion-font.svg` `completion-type.svg` `completion-constant.svg` `completion-syntax.svg` | 16 / C | 绘制原创语义字形，禁用系统彩色表情 |
| 预览导航 | `page-prev.svg` `page-next.svg` `jump-source.svg` `jump-preview.svg` `thumbnails.svg` `single-page.svg` `spread.svg` | 16 / C | 分页三角与历史箭头区别，跳转方向按两栏关系 |
| 倍率 | `zoom-out.svg` `zoom-in.svg` `zoom-actual.svg` `fit-width.svg` `fit-page.svg` | 16 / C | 加减横线等长，两侧界标与四角界标区别 |
| 同步与纸色 | `sync-lock.svg` `sync-unlock.svg` `follow-cursor.svg` `resume-follow.svg` `dark-paper.svg` | 16 / C | 锁、解除、目标光标、半明暗纸面 |
| 出图 | `export.svg` `export-pdf.svg` `export-png.svg` `export-svg.svg` `print.svg` | 16 / C | 导出用离开托盘的箭头，区分保存 |
| 抽屉 | `problems.svg` `build-log.svg` `timing.svg` `copy-log.svg` `export-log.svg` `send-to-ai.svg` `clear-log.svg` `follow-tail.svg` | 16 / C | 问题列表、文本卷、秒表、复制、导出、发送与清空 |
| 状态 | `memory.svg` `cache.svg` `compile.svg` `compiling.svg` `retry.svg` `recover.svg` `cancel.svg` | 16 / C | 内存模块、层叠页、构建、进度、重试、恢复、取消 |
| 错误 | `circle-x.svg` `error.svg` `reject.svg` `reject-all.svg` | 16 / E | 圆叉或独立叉，多块加叠页 |
| 警告 | `warning.svg` | 16 / W | 三角叹号 |
| 信息 | `info.svg` | 16 / N | 圆形信息 |
| 成功 | `success.svg` `accept.svg` `accept-all.svg` | 16 / S | 勾号，块内接受和拒绝均显示 13，批量 14 |
| 设置 | `appearance.svg` `editor.svg` `typography.svg` `compiler.svg` `preview.svg` `settings-inlay.svg` `settings-conceal.svg` `agent.svg` `keybindings.svg` | 16 / C | 半色面、编辑区、字形、引擎、页面、行间标记、显示、助手、键盘 |
| 设置操作 | `move-up.svg` `move-down.svg` `reset.svg` `apply.svg` `keyboard-record.svg` `font-add.svg` `font-remove.svg` | 16 / C | 字体排序与清除有独立名称 |
| 助手 | `new-chat.svg` `history.svg` `attach.svg` `mention.svg` `model.svg` `effort.svg` `fast.svg` `send.svg` `stop.svg` `permission.svg` `expand-input.svg` | 16 / C | 模型、思考等级、速度分别设图标，行内文件沿用文件类型图 |
| 差异 | `diff-before.svg` `diff-after.svg` `hunk-prev.svg` `hunk-next.svg` `diff-minus.svg` `diff-plus.svg` | 16 / C | 符号列固定宽，删除和新增分别用 E、S |

## 8 · 交接、范围与验收

| 责任路径 | 实施顺序与删除项 | 必须证明 |
| --- | --- | --- |
| [theme/tokens](../../crates/theme/src/tokens) | 先在 mod.rs、chrome.rs 建立双主题、密度、区域状态和控件尺寸。gpui.rs 对齐全局字段、选区、焦点与按钮。删除按 bg_window 猜主题、固定标签阴影、通用单一 active 色。locale 与键表联动 | 默认与紧凑分别测量。第 2 节矩阵可重复计算。切换语言重排，主题切换不清编辑状态 |
| [app/shell](../../crates/app/src/shell) | assets.rs 统一图形来源，title.rs 负责菜单、历史、全局搜索与窗控，chrome.rs 拆分首页、双侧条、布局、标签与路径，resize.rs 统一分配缝。drawer.rs、dialogs.rs、media.rs、export.rs、settings/ui.rs 分别实现相应工作面。删除多余边线、青色顶条、文字图标和重复按钮定义 | 菜单与快捷键同一动作。欢迎、编辑、媒体、设置四种状态可往返。验证原生窗控、键盘焦点、穿透与溢出 |
| [sidebar/panels](../../crates/sidebar/src/panels) | view.rs 统一头部动作、范围与行高，view/rows.rs 处理稳定行 ID、选中和菜单，index.rs 与 queue.rs 管理按需加载，outline.rs 管理五类开关，packages.rs 保留离线与版本能力。删除 26 高导线常量及重复 SVG | 十万项根目录不触发递归扫描。依赖共享、入口切换、旧回包、权限错误、定位范围外文件、折叠再展开均有用例 |
| [editor/view](../../crates/editor/src/view) | projection 与 shape 负责行高、提示原子和双向偏移。analysis、semantic、ide 管版本化语义和补全。paint、chrome、input 共用 gutter、缩略地图、选区、菜单及跳转。math 和 vector 继续执行 09。差异块使用独立投影层 | 中文组合输入、代理对、软换行、折叠、块公式、引文重编号、撤销及复制不混入展示字符。差异块删除线不断，局部接受可撤销 |
| [preview/canvas](../../crates/preview/src/canvas) 与 [layout](../../crates/preview/src/layout) | toolbar.rs 接入共用输入和选择控件，navigation.rs 持有倍率与锚点，viewport.rs、images.rs、thumbnails.rs 共用设备尺度和图像退休链。移除独立 25 高按钮和字体箭头 | 任意缩放清晰、点击不漂移、极速拖动不显示错页、报错保留旧稿，稳定同页零重栅格 |
| 总架构院与协议负责人 | 审批共享 token、TextKey、图标资产入口、真实编译依赖边及必要组件样式扩展。AI 由工作台接入 06／07 的薄适配器，禁止跨层直接操作文本或编译器 | 先冻结合同再并行实现。Cargo.toml、Cargo.lock、lib.rs、contracts 由合同负责人处理，未接后端不伪造成功态 |

**边界**　保留通用文本 IDE 的查找替换、导航、拆分、重构、书签、比较、右键与键盘操作。移除 Git/VCS 面板、分支状态、克隆以及 Java/JVM/Maven/Gradle 入口。本轮不引入上游调试器、数据库、HTTP 客户端和终端。所有 Typst 专属写作、预览、媒体与助手能力继续保留。

**Windows 对照流程**

1. 同一显示器、同一客户区、相同系统缩放、语言、字体与字号，固定 1440×900 逻辑尺寸。关闭个性背景、动画和项目着色。记录上游提交、本地构建号、window_scale 与字体回退结果。以窗口客户区左上角配准，禁止把整张截图拉伸到对齐。
2. 每主题各取首页空态／最近项目、固定与悬浮侧栏、两种文件范围、失焦与聚焦树、脏标签悬停、三类菜单、内联提示、三种缩放、三页抽屉、设置搜索和助手差异。额外拍 560 宽首页、740 宽首页内容区、440 宽设置正文。量标题栏、轨道、岛缝、标签、基线、首末行、菜单内距及控件轮廓。
3. 在 1×、1.25×、1.5×、1.75×、2×、2.25×、3× 和跨屏场景分别取原生截图。按共享边界 `round(x × scale)` 对齐，纵向同理。对照表记录参考坐标、实测、差值与原因。基准尺寸应精确相等，抗锯齿边界允许一个设备像素的采样差。纯色中心逐通道核对。AA 特例、原生窗控和原创图形单列，不能用全屏相似率掩盖单个错位。未经这轮实测不声明达到 99%。
4. 交互回放覆盖 3,000 页、300 章节、冷／热缓存、拖页 1 → 3000 → 1428、输入法、悬停、切入口、跨文件跳转、导出中编译失败再恢复。240 Hz 帧周期取 4.16 ms，前台 P99 ≤3.5 ms。每帧首个清晰可见 HiDPI 页即使超额仍准入，后续批量上传受 2 MiB 与 0.6 ms 双预算限制，首项超支单列。禁止用低清稳定图换预算。可见优先、64 项队列、默认 256 MiB LRU、淘汰走 cx.drop_image，后台承担编译、栅格、差异、文件访问与大快照释放。记录 P99、最大上传、超额首项、漏帧、驻留内存和焦点恢复。
5. 工程交付执行 `cargo test --locked` 和 `cargo clippy --locked -- -D warnings`，另验证启用桌面功能的真实构建。默认功能集测试不能替代上述截图和整窗性能验收。

**原创与授权**　上游声明见 [LICENSE](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/LICENSE) 和 [NOTICE](https://github.com/l0ng-ai/openidea/blob/0e5fe83eb93b0b7476eb98ab93c3f456314cea56/NOTICE)，本仓库按 [项目许可证](../../LICENSE) 管理。本文以公开尺寸、颜色和行为作参考，GPUI 组件、Rust 实现、品牌和矢量路径独立设计。不复制上游代码、图标路径、商标、字体文件或截图进发行物。新增依赖按项目 MIT／Apache 兼容性要求单独审查来源与声明。
