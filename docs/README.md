# Typeditor documentation · 文档索引

[English README](../README.md) · [简体中文 README](../README.zh-CN.md) · [Wrapped paragraph benchmark / 长行基准](../crates/bench/long-line.md) · [Workspace search benchmark / 工作区搜索基准](../crates/bench/search.md)

The design notes are in Simplified Chinese. Start with **00** for module boundaries, **05** for long documents or **19** for the current workbench. The specs describe design goals. Check the linked code and benchmark results for implementation details and measurements.

设计文档以简体中文撰写。了解模块边界从 **00** 开始，排查长文档性能看 **05**，修改工作台先读 **19**。规范中的目标与实测数据分开记录，核对实现时请参阅对应源码和基准报告。

## Architecture and workflows · 架构与工作流

| Spec · 规范 | What to look for · 阅读重点 |
| --- | --- |
| [00 · System blueprint / 总体蓝图](design/00-master-blueprint.md) | Workspace layers, module responsibilities and contracts · 工作区分层、模块职责与契约 |
| [03 · Platform feasibility / 平台可行性](design/03-gpui-typst-feasibility.md) | Windows SDK, GPU toolchain and dependency choices · Windows SDK、图形工具链与依赖选型 |
| [04 · Workflows and states / 工作流与状态](design/04-workflows-and-states.md) | Panel interactions, commands and state transitions · 面板交互、命令与状态切换 |
| [05 · Long documents / 3,000 页文档架构](design/05-industrial-3000p-architecture.md) | Incremental builds, viewport rendering and performance targets · 增量编译、视口渲染与性能目标 |

[Core / 内核](../crates/core/src/) · [Export / 导出](../crates/export/src/) · [Headless benchmarks / 无窗口基准](../crates/bench/src/)

## Editor and preview · 编辑与预览

| Spec · 规范 | What to look for · 阅读重点 |
| --- | --- |
| [02 · Editing and preview / 源码与实时预览](design/02-editor-and-preview-ux.md) | Caret, selection and source–page synchronization · 光标、选区与双向定位 |
| [09 · Inline math / 行内公式](design/09-inline-vector-math-architecture.md) | Source projection, rendering and cache invalidation · 源码投影、公式渲染与缓存失效 |
| [17 · Tinymist and IDE popups / 语言服务与弹层](design/17-intellij-ide-popups-and-tinymist-lsp-spec.md) | Completion, documentation, navigation and refactoring · 补全、文档、跳转与重构 |

[Editor / 编辑器](../crates/editor/src/view/) · [Preview / 预览](../crates/preview/src/) · [LSP client / 语言服务客户端](../crates/core/src/lsp/) · [Search tests / 搜索测试](../crates/core/src/search/tests.rs)

## Writing assistants · 写作助手

| Spec · 规范 | What to look for · 阅读重点 |
| --- | --- |
| [06 · Writing collaboration / 写作协作](design/06-ai-harness-product-spec.md) | Context selection, conversations and proposed edits · 上下文选择、对话与修改建议 |
| [07 · Protocol adapters / 协议适配器](design/07-ai-harness-protocol-adapters.md) | Session lifecycle, permissions and tool calls · 会话生命周期、权限与工具调用 |
| [15 · Sessions and review / 持久会话与审阅](design/15-universal-harness-ui-and-review-spec.md) | Streaming responses, usage and diff review · 流式回复、用量与差异审阅 |

[Adapters / 适配器](../crates/ai/src/adapters/) · [Chat / 对话](../crates/app/src/shell/chat/) · [Assistant mockup / 助手原型](design/ai-harness-mockup.html)

## Workbench and visual design · 工作台与视觉设计

For overlapping guidance, **19** updates shell geometry, surfaces and jump feedback. **18** covers color use, **16** shared controls and **17** IDE popups.

规范有重叠时，工作台几何、表面色与跳转反馈以 **19** 为准。用色规则见 **18**，通用控件见 **16**，编辑器弹层见 **17**。

| Spec · 规范 | What to look for · 阅读重点 |
| --- | --- |
| [19 · CLion-style workbench / 工作台与性能概览](design/19-clion-shell-settings-welcome-and-telemetry-spec.md) | Shell, settings, welcome screen, status and telemetry · 窗口、设置、欢迎页、状态与性能读数 |
| [18 · Color and contrast / 色彩与对比度](design/18-chromatic-restraint-and-industrial-gravitas-spec.md) | Neutral surfaces, accent rules and icon weight · 中性表面、点色规则与图标重量 |
| [16 · JetBrains New UI / 桌面控件规范](design/16-jetbrains-new-ui-industrial-craft-spec.md) | Control geometry, density and focus · 控件尺寸、信息密度与焦点 |
| [14 · Alignment and feedback / 对齐与反馈](design/14-alignment-titlebar-minimap-chat-spec.md) | Title bar, build status, minimap glyphs and chat · 标题栏、编译状态、微缩字形与对话 |
| [13 · Panes and forms / 窗格与表单](design/13-pane-minimap-forms-ai-spec.md) | Pane layout, minimap, settings and assistant · 窗格布局、小地图、设置与助手 |
| [12 · Motion and platforms / 动效与跨平台](design/12-motion-and-cross-platform-craft-spec.md) | Transitions, input and platform conventions · 过渡、输入与平台惯例 |
| [11 · Brand and surfaces / 品牌与界面](design/11-brand-icon-and-surface-system.md) | Folded mark, icon shapes and surfaces · 折页标志、图标与表面 |
| [10 · Desktop components / 桌面组件](design/10-openidea-visual-and-component-spec.md) | Island layout and component patterns · 岛式布局与组件形态 |
| [08 · Geometry audit / 几何审计](design/08-design-system-audit-and-geometry.md) | Concentric corners, spacing and alignment · 同心圆角、间距与对齐 |
| [01 · Workspace layout / 工作区布局](design/01-visual-system-and-layout.md) | Original layout and visual hierarchy · 初始布局与视觉层级 |

[Shell / 工作台](../crates/app/src/shell/) · [Sidebar / 侧栏](../crates/sidebar/src/) · [Theme / 主题](../crates/theme/src/) · [UI strings / 界面词表](../crates/theme/src/contracts/i18n.rs) · [Workspace mockup / 工作台原型](design/ui-mockup.html)

### Localization · 界面翻译

Add each shared `TextKey` with its Simplified Chinese string. `I18nBundle::from_json` accepts overrides with the same placeholder names and falls back to Simplified Chinese for missing keys.

新增共享 `TextKey` 时一并填写简体中文文案。`I18nBundle::from_json` 加载其他语言时会校验占位符名称，缺少的键沿用简体中文。
