# Typeditor documentation · 文档索引

[English README](../README.md) · [简体中文 README](../README.zh-CN.md)

## Design specifications · 设计规范

六份规范按职责划分。先读 01 了解跨模块约束，再按任务查表。每篇开头的 **Authoritative Code** 标明核对实现时使用的提交与源码路径。

| 规范 | 查阅内容 |
| --- | --- |
| [01 · 系统架构与性能基线](design/01-architecture-and-baselines.md) | crate 依赖、线程归属、版本、性能预算与验证命令 |
| [02 · 工程快照、编译与输出](design/02-core-vfs-compiler-and-export.md) | VFS、编译调度、内存回收、搜索与替换、导出、Tinymist 进程 |
| [03 · 编辑、预览与语言服务交互](design/03-editor-preview-and-lsp-ux.md) | 文本投影、行内公式、页面渲染与缓存、双向定位、LSP 浮层 |
| [04 · AI 会话与审阅](design/04-ai-harnesses-and-review.md) | ACP、Codex App-Server、会话状态、权限与隐私、聊天、行内审阅 |
| [05 · 设计系统与动效](design/05-design-system-tokens-and-motion.md) | 深浅主题色值、语义令牌、尺寸、排版、图标与动效 |
| [06 · 工作台与控件](design/06-workbench-shell-and-controls.md) | 窗格布局、工具栏、侧栏、抽屉、欢迎页、设置、菜单与性能 HUD |

## Benchmarks · 基准实测

- [长行换行与编辑](../crates/bench/long-line.md)
- [工作区搜索](../crates/bench/search.md)
