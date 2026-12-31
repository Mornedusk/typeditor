<p align="center">
  <a href="README.md">English</a> · <strong>简体中文</strong>
</p>
<p align="center">
  <a href="#功能">功能</a> ·
  <a href="#架构">架构</a> ·
  <a href="#构建">构建</a> ·
  <a href="#tinymist-lsp">Tinymist LSP</a> ·
  <a href="#基准测试">基准测试</a> ·
  <a href="#设计与致谢">设计与致谢</a> ·
  <a href="#许可">许可</a>
</p>

<h1 align="center">
  <img src="docs/assets/readme-hero.svg" width="960" alt="Typeditor — 纯 Rust、GPU 加速、本地优先的 Typst IDE">
</h1>

<p align="center">
  <img src="https://img.shields.io/badge/Rust-2024-994522?style=flat-square&amp;labelColor=292B32" alt="Rust 2024">
  <img src="https://img.shields.io/badge/GPUI-0.3.0-285CB6?style=flat-square&amp;labelColor=292B32" alt="GPUI 0.3.0">
  <img src="https://img.shields.io/badge/Typst-0.15.1-006D78?style=flat-square&amp;labelColor=292B32" alt="Typst 0.15.1">
  <img src="https://img.shields.io/badge/Tinymist-0.15.14-285CB6?style=flat-square&amp;labelColor=292B32" alt="Tinymist 0.15.14">
  <img src="https://img.shields.io/badge/Platform-Windows%20%C2%B7%20macOS%20%C2%B7%20Linux-454C59?style=flat-square&amp;labelColor=292B32" alt="Platform Windows · macOS · Linux">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MITNC--1.1-454C59?style=flat-square&amp;labelColor=292B32" alt="License MITNC-1.1"></a>
</p>

**Typeditor** 是一款本地优先的 Typst 集成开发环境，面向科研论文、学位论文和长篇书稿，以流畅编辑 3,000 页文档为设计目标。它以纯 Rust 编写，使用 **GPUI 0.3.0** 构建 GPU 加速的原生桌面界面，在进程内运行 **Typst 0.15.1** 编译器。文稿以普通 `.typ` 文件保存在本地，界面不依赖 Electron、WebView 或浏览器 DOM。

<p align="center">
  <img src="docs/assets/demo.gif" width="960" alt="Typeditor 操作演示 · 编辑论文并同步查看排版预览">
</p>

## 功能

- **在正文里读公式和引文。** 行内直接显示矢量公式、`@cite` 文献标记、`@label` 交叉引用和 `#footnote` 脚注，编辑时展开源码。输入 `$` 时按 Typst 语境自动配对，光标落在中间（`$|$`）。中英文混输时，输入法预编辑文本与高亮、行内提示和折叠区域保持对齐。
- **在长文档中双向定位。** 点击编辑器正文或按 **F4** 跳到光标对应的纸面位置，朱红色标记持续 950 ms。点击预览可返回源码，输入时自动跟随不闪烁。借鉴 Tinymist 的静默预览会在编译出错时保留上一次有效页面，亮度不变。
- **跨章节重构。** [Tinymist](#tinymist-lsp) 提供补全、文档、类型推断提示和跨文件跳转。一次重命名可修改多个文件，也可以一步撤销。
- **搜索尚未保存的内容。** 工作区沿用 VS Code 的搜索与替换交互，利用 ripgrep 的 `grep-searcher` 和 `ignore::WalkParallel` 并行扫描。已打开的文件优先读取编辑器缓冲区。可使用正则捕获组、保留大小写（`AB`）并勾选替换范围。写入前用 BLAKE3 排除过期结果，每个文件单独原子替换。
- **逐段审阅 AI 修改。** 用 `@file` 或选区标签附上上下文。Antigravity（AGY）和 DSH 通过 ACP 接入，Codex 使用 App-Server，Custom 可接入命令行工具。持久双向 JSON-RPC 会话传递请求、工具调用与审批。对话支持流式公式、Markdown 推理内容和 Syntect 内置的 75 套语法高亮，可展开工具调用卡片、逐块审阅行内差异。
- **定位错误并导出。** 构建日志将 `[ERROR]` 与 `↳ hint:` 配对展示。点击诊断位置可跳转到源码，交给 AI 修复时可附上错误行及上下各两行。分段式性能概览浮层显示编译耗时、内存、工作线程与缓存用量。通过 `typstyle-core` 在进程内格式化源码，导出 PDF、PDF/A、PNG 或 SVG 时逐个原子写入文件。

## 架构

编辑器持有唯一可写文本。Typst 编译冻结的项目快照，预览按视口请求页面，导出使用选定的成功编译版本。Tinymist 作为独立进程提供语言服务。

```text
第 0 层   core · theme
             │
第 1 层   editor · preview · sidebar · export · ai
             │
第 2 层   app (GPUI) ── core LSP 客户端 ⇄ Tinymist v0.15.14
```

| 环节 | 实现方式 |
| --- | --- |
| [编辑](crates/editor/src/view/projection/tree.rs) | 持久化 Rope 保存文本，平衡行树记录源码行与折行之间的对应关系。局部编辑通过 `RowTree::edit` 拼接，期望时间复杂度为 O(log N)。 |
| [行内渲染](docs/design/09-inline-vector-math-architecture.md) | 三层机制减少刷新闪烁。编辑器保留 `typst-render` 渲染的有效公式，维护语义标签表，并逐段校验隐藏的源码。MiTeX 将 LaTeX 公式转换为 Typst。 |
| [编译](crates/core/src/compiler/) | 同一时刻只执行一次编译，用单调递增的版本号拦截过期结果。Typst 通过 `comemo` 复用计算。连续输入时自适应防抖 250–450 ms，旧的 `Arc<PagedDocument>` 交给后台线程回收。 |
| [预览](crates/preview/src/layout/) | 后台线程按原生 DPI 光栅化，由 GPU 合成。页面不超过 32 MiB 且单边不超过 4,096 px 时整页替换，更大的页面分块渲染。LRU 缓存默认 1 GiB，可调至 2 GiB。 |

**240 Hz** 是设计目标，每帧约 4.17 ms，其中前台工作耗时的 P99 预算为 3.5 ms。CPU 实测见[基准测试](#基准测试)，架构、视觉规范和贡献入口见[文档索引](docs/README.md)。

## 构建

在仓库根目录执行下列命令。请先安装 Git、最新稳定版 Rust（2024 版次）及系统原生构建工具。Windows 使用 x64 MSVC、Visual Studio 2022 C++ 构建工具和包含 `rc.exe`、`fxc.exe` 的 Windows SDK。若 GPUI 找不到着色器编译器，请将 `GPUI_FXC_PATH` 设为 `fxc.exe` 的完整路径。

**Windows · PowerShell**

```powershell
.\scripts\build-tinymist.ps1 -OutDir .\target\release
cargo build --release --locked -p typeditor-app --all-features
.\target\release\typeditor.exe
```

**macOS · Linux**

```sh
sh scripts/build-tinymist.sh --out-dir target/release
cargo build --release --locked -p typeditor-app --all-features
./target/release/typeditor
```

启动后可在欢迎页打开 `.typ` 文件或项目文件夹，也可在启动命令后附加路径，或用 `--root ./book --main chapters/main.typ` 指定项目根目录和入口文件。界面默认为简体中文。

启用全部功能运行工作区测试。

```sh
cargo test --locked --workspace --all-features
```

## Tinymist LSP

[PowerShell 脚本](scripts/build-tinymist.ps1)和 [Shell 脚本](scripts/build-tinymist.sh)从上游固定提交 `6675f020fad3` 构建 **v0.15.14**，使用上游锁文件。脚本将二进制文件的 SHA-256 写入 `tinymist.version`，复用缓存前重新校验。上述输出参数将语言服务器复制到 Release 主程序旁。若设置了 `CARGO_TARGET_DIR`，请同步调整输出路径与启动路径。

Typeditor 启动语言服务时核对内置版本，通过 Windows 作业对象或 Unix 进程组管理整个进程树。底部 **Tinymist LSP** 面板显示实时日志。若找不到服务，请检查 **设置 → 工具链与 Tinymist LSP**。路径留空使用内置版本，也可指定兼容的 0.15.x 可执行文件绝对路径。

| 操作 | 快捷键 |
| --- | --- |
| IntelliJ 风格 Lookup 补全，支持 `InsertReplaceEdit` | Ctrl+Space |
| 快速文档（QuickDoc） | 悬停或 Ctrl+Q |
| 参数信息（Parameter Info） | Ctrl+Shift+Space |
| 转到定义 / 查找引用 | F12 / Shift+F12 |
| 重命名 / 撤销跨文件重命名 | F2 / Ctrl+Z |
| 代码操作 | Alt+Enter |

行内提示显示推断类型和参数名。跨文件重命名在暂存修改前核对 BLAKE3 摘要，逐个原子替换文件，并将全部变更合并为一次可撤销事务。

## 基准测试

[长行基准报告](crates/bench/long-line.md)记录了中文“以行代段”文稿的编辑开销。测试在含行内公式的 **1 MiB** 单段中部进行，开启自动折行和小地图。环境为 Windows、Intel Core i7-13790F、rustc 1.101.0、Release 构建，每项操作采样 240 次。

| 前台耗时 P99 | 插入 | 退格 | 滚动 |
| --- | ---: | ---: | ---: |
| 首轮 | 319.0 µs | 324.2 µs | 257.9 µs |
| 复测 | 342.3 µs | 421.9 µs | 256.8 µs |

两轮插入和退格耗时的 P99 约为 **0.32–0.42 ms**。首轮全部五组样本预热后行树重置 **0** 次，最大绝对滚动偏移 **0.000 px**。计时包含前台命令、排版和小地图几何计算，不含绘制、GPU 上传、屏幕呈现或输入法端到端延迟。

[工作区搜索测试](crates/core/src/search/tests.rs)使用两组不同样本，分别测量搜索与取消操作。表中各项均为单次耗时。

| 搜索操作 | 既有参考值 | Windows 调试构建实测 |
| --- | ---: | ---: |
| 搜索 500 个 Typst 文件，命中 10,000 次 | **22.47 ms** | 18.27 ms |
| 100 个文件，从取消到结果流关闭 | **8.9 µs** | 9.3 µs |

长行基准使用 Release 构建，搜索测试使用默认测试配置。比较耗时时请避开并行构建。

```sh
cargo test --release --locked -p typeditor-editor --all-features --lib long_line::stress -- --ignored --nocapture --test-threads=1
cargo test --locked -p typeditor-core --lib search::tests -- --nocapture --test-threads=1
```

## 设计与致谢

Typeditor 的桌面控件直接借鉴 **CLion** 与 **IntelliJ IDEA** 的 **JetBrains New UI**。曜石深色主题（Obsidian Dark）的底色从 `#111215` 到 `#292B32`，搭配沉稳的深铅灰静息边框（`#4E525B`），让超过 95% 的界面框架保持中性色，将点色克制地集中在四角对称呼应（确定性彩色项目图标、空心绿至实心绿编译按钮、状态栏诊断与编译延迟信号）、活动栏 6 px 状态点、全彩 AI 助手品牌图标和几何 [Te_ 徽标](crates/app/assets/icons/mark-brand.svg)上。☰ 菜单折叠为级联弹出菜单以留出正文空间，设置项按可折叠树结构分组并支持实时搜索。

编辑与搜索交互借鉴 **VS Code**，GPU 原生架构受到 **Zed / GPUI** 启发，资源监控浮层参考 **Orca**。

### 开源致谢

下表与[关于窗口](crates/app/src/shell/about.rs)的致谢项目对应。版本以 [Cargo.lock](Cargo.lock) 和语言服务器构建脚本为准。

| 项目 | 版本 | 用途 | 许可 |
| --- | --- | --- | --- |
| [Typst](https://github.com/typst/typst) | 0.15.1 | 排版与导出 | Apache-2.0 |
| [GPUI (Zed)](https://github.com/zed-industries/gpui) | 0.3.0 | 原生 GPU 界面 | Apache-2.0 |
| [gpui-component](https://github.com/longbridge/gpui-kit) | 1.2.0 | 桌面控件 | Apache-2.0 |
| [Typstyle](https://github.com/typstyle-rs/typstyle) | 0.15.4 | 源码格式化 | Apache-2.0 |
| [MiTeX](https://github.com/mitex-rs/mitex) | 0.2.4 | LaTeX 公式转 Typst | Apache-2.0 |
| [Tinymist](https://github.com/Myriad-Dreamin/tinymist) | 0.15.14 | 语言服务器 | Apache-2.0 |
| [ripgrep](https://github.com/BurntSushi/ripgrep) | grep-searcher 0.1.18, grep-regex 0.1.15, grep-matcher 0.1.10, ignore 0.4.35, globset 0.4.22 | 并行搜索 | Unlicense / MIT |
| [Ropey](https://github.com/cessen/ropey) | 2.0.0-beta.1 | 文本缓冲区 | MIT / Apache-2.0 |
| [Syntect](https://github.com/trishume/syntect) | 5.3.0 | 代码高亮 | MIT |
| [Rayon](https://github.com/rayon-rs/rayon) | 1.12.0 | 并行计算 | Apache-2.0 / MIT |
| [BLAKE3](https://github.com/BLAKE3-team/BLAKE3) | 1.8.9 | 内容哈希 | CC0-1.0 / Apache-2.0 |
| [Notify](https://github.com/notify-rs/notify) | 8.2.2 | 文件监听 | CC0-1.0 |
| [ttf-parser](https://github.com/harfbuzz/ttf-parser) | 0.25.1 | 字体度量 | Apache-2.0 / MIT |
| [Lucide](https://github.com/lucide-icons/lucide) & [Codicons](https://github.com/microsoft/vscode-codicons) | — | 图标设计参考 | ISC / MIT / CC BY 4.0 |

## 许可

[MIT + No Capture License（MITNC-1.1）](LICENSE) · `LicenseRef-MITNC-1.1`。Typeditor 采用源码可用许可，不属于 OSI 定义的开源许可。使用、修改和再分发须遵守声明保留、署名与下游许可条款。第 2 节规定了不适用授权的主体，具体定义与例外请参阅许可全文。
