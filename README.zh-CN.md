<p align="center">
  <a href="README.md">English</a> · <strong>简体中文</strong>
</p>
<p align="center">
  <a href="#功能">功能</a> ·
  <a href="#构建">构建</a> ·
  <a href="#设计与致谢">设计与致谢</a> ·
  <a href="docs/README.md">文档</a> ·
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
- **跨章节重构。** 内置 **Tinymist** 语言服务集成，提供 IntelliJ 风格语义补全、快速文档、参数信息、类型推断行内提示和跨文件跳转。一次重命名可修改多个文件，也可以一步撤销。
- **搜索尚未保存的内容。** 工作区沿用 VS Code 的搜索与替换交互，利用 ripgrep 的 `grep-searcher` 和 `ignore::WalkParallel` 并行扫描。已打开的文件优先读取编辑器缓冲区。可使用正则捕获组、保留大小写（`AB`）并勾选替换范围。写入前用 BLAKE3 排除过期结果，每个文件单独原子替换。
- **逐段审阅 AI 修改。** 用 `@file` 或选区标签附上上下文。Antigravity（AGY）和 DSH 通过 ACP 接入，Codex 使用 App-Server，Custom 可接入命令行工具。持久双向 JSON-RPC 会话传递请求、工具调用与审批。对话支持流式公式、Markdown 推理内容和 Syntect 内置的 75 套语法高亮，可展开工具调用卡片、逐块审阅行内差异。
- **定位错误并导出。** 构建日志将 `[ERROR]` 与 `↳ hint:` 配对展示。点击诊断位置可跳转到源码，交给 AI 修复时可附上错误行及上下各两行。分段式性能概览浮层显示编译耗时、内存、工作线程与缓存用量。通过 `typstyle-core` 在进程内格式化源码，导出 PDF、PDF/A、PNG 或 SVG 时逐个原子写入文件。

## 构建

在仓库根目录执行下列命令。请先安装 Git、最新稳定版 Rust（2024 版次）及系统原生构建工具。Windows 使用 x64 MSVC、Visual Studio 2022 C++ 构建工具和包含 `rc.exe`、`fxc.exe` 的 Windows SDK。若 GPUI 找不到着色器编译器，请将 `GPUI_FXC_PATH` 设为 `fxc.exe` 的完整路径。

**Windows · PowerShell**

```powershell
.\scripts\build-tinymist.ps1 -OutDir .\target\release
cargo build --release --locked -p typeditor-app --all-features
.\target\release\typeditor.exe
```

**macOS · Linux**

> [!NOTE]
> Typeditor 在架构与图形层设计上是原生跨平台（Windows / macOS / Linux）的，但由于作者目前没有 macOS 设备，暂无法在 macOS 上实际编译与测试。欢迎拥有 macOS 设备的社区开发者协助验证与反馈。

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
