# Typeditor

Typeditor 是一款面向长篇写作的本地 Typst 桌面 IDE，使用 Rust、GPUI 和 Typst 构建，默认界面语言为简体中文。

项目以 3,000 页书稿为设计目标。编辑器持有唯一可写文本，编译器使用冻结的项目版本，预览按视口请求页面，导出绑定用户确认的版本。当前仓库已建立工作区和共享契约，窗口、编译服务和性能验收仍在开发中。

## 开发环境

使用最新稳定版 Rust 和仓库中的 `Cargo.lock`。Windows 使用 x64 MSVC、Visual Studio 2022 C++ 构建工具和带 `fxc.exe` 的 Windows SDK。若构建脚本无法定位着色器编译器，将 `GPUI_FXC_PATH` 设为该程序的完整路径。

在仓库根目录验证基础契约。

```sh
cargo check --workspace --locked --lib --no-default-features
cargo test --locked -p typeditor-core --lib contracts::
cargo test --locked -p typeditor-theme --lib contracts::
cargo test --locked -p typeditor-preview --lib contracts::
```

## 工作区

| 层 | 包 | 职责 |
| --- | --- | --- |
| 0 | `typeditor-core` | 项目与文件版本、编译及查询接口、页面索引 |
| 0 | `typeditor-theme` | 语义颜色、布局尺寸、界面翻译 |
| 1 | `typeditor-preview` | 页面几何、光栅请求、可选 GPUI 画布 |
| 1 | `typeditor-editor` | 编辑事务、选区、语法高亮 |
| 1 | `typeditor-sidebar` | 文件、大纲、宏包和符号 |
| 1 | `typeditor-export` | PDF、PNG、SVG 导出 |
| 2 | `typeditor-app` | 桌面窗口与命令路由 |
| 3 | `bench` | 长文档样本、无窗口基准和窗口回放 |

各包的公共接口位于 `src/contracts/`。默认功能集为空，后续实现按功能启用。`typeditor` 二进制需要 `shell`，`bench` 需要 `headless`。核心、导出和无窗口基准均可独立于 GPUI 构建。

## 设计与贡献

- [总体蓝图与模块边界](docs/design/00-master-blueprint.md)
- [工作区布局](docs/design/01-visual-system-and-layout.md) · [编辑与预览](docs/design/02-editor-and-preview-ux.md) · [交互流程](docs/design/04-workflows-and-states.md)
- [平台与依赖](docs/design/03-gpui-typst-feasibility.md) · [长文档架构与验收指标](docs/design/05-industrial-3000p-architecture.md)

新增界面文案时，在 [TextKey 词表](crates/theme/src/contracts/i18n.rs) 中一并声明键和简体中文译文。其他语言可通过 `I18nBundle::from_json` 加载同名键的字符串映射。缺省键沿用简体中文，参数名称须与词表一致。

## 许可

[MIT + No Capture License (MITNC-1.1)](LICENSE) (`LicenseRef-MITNC-1.1`)
