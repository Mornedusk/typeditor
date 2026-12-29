# 03 · Windows 上的 GPUI 与 Typst 可行性

**2026-12-29（上海）结论**　可以进入原型验证。建议以 GPUI 0.3.0、gpui-component 1.2.0 和 Typst 0.15.1 为基线。本机有 x64 MSVC、Windows SDK 和着色器编译器。以下结论来自只读检查和发布包源码，未初始化项目、解析完整依赖图、编译或运行窗口。第 02 篇的 3,000 页、120 Hz 仍是验收目标。

## 1. 本机实测

当前 PowerShell 的命令与输出如下。

```text
> rustc --version
rustc 1.101.0 (4fe83d837 2026-12-22)
> cargo --version
cargo 1.101.0 (6b5fa4792 2026-12-16)
> rustup target list --installed
x86_64-pc-windows-msvc
> rustup show active-toolchain
stable-x86_64-pc-windows-msvc (default)
> git --version
git version 2.56.1.windows.2
> where.exe cl.exe
INFO: Could not find files for the given pattern(s).
> where.exe cmake
INFO: Could not find files for the given pattern(s).
```

用 VS Installer 的 `vswhere.exe -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath` 找到 **`C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools`**。再用 `-find` 定位程序并按完整路径调用。下表路径相对于该安装目录，版本行摘自实际输出。

| 程序 | 版本行或检查结果 |
| --- | --- |
| `VC\Tools\MSVC\14.44.35207\bin\Hostx64\x64\cl.exe` | `用于 x64 的 Microsoft (R) C/C++ 优化编译器 19.44.35230 版`，同目录存在 `link.exe` |
| `Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe --version` | `cmake version 3.31.6-msvc6` |

Windows SDK 的 `Lib\10.0.26100.0\um\x64\d3d11.lib` 和 `C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64\fxc.exe` 均存在。显卡查询返回 `NVIDIA GeForce RTX 4060`，驱动 `32.0.16.1088`。若原生依赖找不到工具，先用 VS 2022 的 x64 Native Tools 命令行，必要时显式指定 CMake 路径。

## 2. crates.io 版本与许可

逐个执行 `cargo search <包名> --limit 1 --registry crates-io`，14 次均命中同名包。表中保留结果的名称与版本字段，省略描述和提示。归属、SPDX 和依赖约束另从对应版本发布包的 `Cargo.toml` 核对。许可只覆盖表中包自身，分发前须另查传递依赖、字体与资源。

| 查询结果 | 来源与用途 | 许可证 |
| --- | --- | --- |
| `typst = "0.15.1"`、`typst-library = "0.15.1"` | [Typst 官方工作区](https://github.com/typst/typst/blob/v0.15.1/Cargo.toml) · 编译入口、标准库与共用类型 | Apache-2.0 |
| `typst-syntax = "0.15.1"`、`typst-ide = "0.15.1"` | 官方 · 解析、高亮、补全与跳转 | Apache-2.0 |
| `typst-kit = "0.15.1"` | 官方 · 字体、文件及包工具，[默认功能集为空](https://docs.rs/crate/typst-kit/0.15.1/features)，按需开启 `scan-fonts` 等 | Apache-2.0 |
| `typst-render = "0.15.1"`、`typst-pdf = "0.15.1"`、`typst-svg = "0.15.1"` | 官方 · 栅格预览、PDF 与 SVG 导出 | Apache-2.0 |
| `typstyle = "0.15.4"`、`typstyle-core = "0.15.4"` | 社区 [Typstyle](https://github.com/typstyle-rs/typstyle) · 格式化 CLI 和库 | Apache-2.0 |
| `tinymist = "0.15.2"` | 社区 [Tinymist](https://github.com/Myriad-Dreamin/tinymist) · 语言服务 | Apache-2.0 |
| `gpui = "0.3.0"` | [Zed Industries](https://docs.rs/crate/gpui/0.3.0) · UI 框架 | Apache-2.0 |
| `gpui-component = "1.2.0"` | [Longbridge GPUI Kit](https://github.com/longbridge/gpui-kit) · 桌面组件 | Apache-2.0 |
| `ropey = "2.0.0-beta.1"` | [Ropey](https://docs.rs/crate/ropey/2.0.0-beta.1/source/Cargo.toml) · 文本缓冲，搜索首项为预发布版 | MIT OR Apache-2.0 |

**版本对齐建议**

- [Typst 清单](https://docs.rs/crate/typst/0.15.1/source/Cargo.toml)声明 Rust 1.92，本机满足。官方依赖中的 `"0.15.1"` 按 [Cargo 规则](https://doc.rust-lang.org/cargo/reference/specifying-dependencies.html#caret-requirements)允许 `>=0.15.1, <0.16.0`。建议工作区直接依赖统一锁 `=0.15.1`，提交应用的 `Cargo.lock` 并成组升级。显式使用 `PagedDocument` 时加同版官方 [typst-layout](https://docs.rs/typst-layout/0.15.1/typst_layout/struct.PagedDocument.html)。避免混用 Git 和 registry 来源造成同名类型不兼容。
- [组件清单](https://docs.rs/crate/gpui-component/1.2.0/source/Cargo.toml)默认 `gpui-pre` 精确依赖 `gpui = "=0.3.0"`，并锁定 `ropey = "=2.0.0-beta.1"`。优先用组件重导出的 `Rope`。桌面入口可用同版 [gpui_platform::application()](https://docs.rs/crate/gpui_platform/0.3.0/source/src/gpui_platform.rs)，避免混接其他 GPUI 分支。
- [typstyle-core 0.15.4](https://docs.rs/crate/typstyle-core/0.15.4/source/Cargo.toml) 依赖 `typst-syntax ^0.15.1`，可直接集成。[Tinymist 0.15.2](https://docs.rs/crate/tinymist/0.15.2/source/Cargo.toml) 的 `typst ^0.15.0` 可容纳 0.15.1，但同时引用 `typstyle-core ^0.14.4`，可能带入第二套语法类型。需要完整语言服务时建议独立 LSP 进程。建项后用 `cargo tree -d` 复查。

## 3. UI 实现边界

**工作台与编辑器。** 复用组件的 Dock、标签、树、可拖动分栏、菜单和弹窗。搜索、页码用 `Input`。1.2.0 的[公开代码编辑控件](https://docs.rs/crate/gpui-component/1.2.0/source/src/input/mod.rs)叫 `Editor` / `EditorState`，可复用选区、撤销、行号、折叠、诊断和补全接口。默认未启用 Tree-sitter 或 Syntect，内置 Tree-sitter 语言列表也无 Typst。

- **必须实现 Typst 适配。** 通过 `set_highlighter_factory` 注入 [InputHighlighter](https://docs.rs/crate/gpui-base/1.2.0/source/src/input/editor/highlighting.rs)。按 UTF-8 字节范围调用 `Source::edit`，从语法树恢复标记、代码和数学上下文，用 [highlight](https://docs.rs/typst-syntax/0.15.1/typst_syntax/fn.highlight.html) 映射样式，给请求区间补齐有序、无重叠的样式段。另接诊断、补全与 UTF-16 坐标转换。
- **先验证再决定自绘范围。** 用同一中文输入法、跨行公式和长文档对照第 02 篇。若可见行布局、组合输入定位或装饰层无法满足要求，再自绘 GPUI `Element`，届时须自行处理字形测量、选区命中、IME 组合文本和候选窗位置。

**预览必须自建页面逻辑。** 可复用[变高虚拟列表](https://docs.rs/crate/gpui-base/1.2.0/source/src/virtual_list.rs)与滚动条。单页或双页行按实际纸型算尺寸，记录各页绘制矩形。后台以同一份 `World` 快照编译 `PagedDocument`，仅对可见页及邻页调用 [render(&page, &options)](https://docs.rs/typst-render/0.15.1/typst_render/fn.render.html)。将预乘 RGBA 用 [swap_rgba_pa_to_bgra](https://docs.rs/crate/gpui/0.3.0/source/src/color.rs) 转为非预乘 BGRA，封装为 [RenderImage](https://docs.rs/crate/gpui/0.3.0/source/src/assets.rs)，经 `img` 或自绘画布显示。按版本、页、缩放与 DPI 限额缓存，丢弃过期结果。**[0.15.1 公开渲染接口](https://docs.rs/crate/typst-render/0.15.1/source/src/lib.rs)按整页分配像素缓冲**，事后切片仍有整页内存峰值。首版应限制单页像素数，高倍率真分块需另做裁剪渲染验证。

**点击定位。** 关闭出血时，以实际纸面左上角为原点，排除页间隙。令 `s = 纸面逻辑宽度 / 页面宽度(pt)`，则 `pixel_per_pt = s × 窗口缩放因子`。鼠标与已滚动的纸面矩形均用窗口逻辑 px，`页内点(pt) = (鼠标位置 − 纸面原点) / s`，无需再扣滚动量或乘 DPI。用从 1 开始的页号构造 `PagedPosition`，向同版本的 [jump_from_click](https://docs.rs/typst-ide/0.15.1/typst_ide/fn.jump_from_click.html) 传入 `IdeWorld`、文档与位置，区分文件字节偏移、页内目标、URL 和未命中。反向用 `jump_from_cursor`，多结果优先最近可见位置。

## 4. Windows 构建与验收

[Windows 平台包](https://docs.rs/crate/gpui_platform_windows/0.3.0/source/Cargo.toml)默认启用 Direct3D 11，使用 `windows` 0.62（windows-rs），无需按旧版 Blade 路线配置。其[构建脚本](https://docs.rs/crate/gpui_renderer_d3d11/0.3.0/source/build.rs)自动从 SDK 找 `fxc.exe`，失败时可将 `GPUI_FXC_PATH` 指向上文完整路径。当前注册表 `LongPathsEnabled` 返回 `0`，建议保留短工作路径，必要时用短 `CARGO_TARGET_DIR`，注意 [Windows 长路径还要求应用声明支持](https://learn.microsoft.com/en-us/windows/win32/fileio/maximum-file-path-limitation)。

建项后先用默认 MSVC 链接器跑通窗口、中文输入、单页渲染和 1×/2× DPI 点击往返，再测长文档。将 UI 与编译服务拆为工作区包，迭代时单独 `cargo check -p <包名>`。本机 `where.exe lld-link.exe` 未命中，仅在测得链接瓶颈后再评估 LLD。
