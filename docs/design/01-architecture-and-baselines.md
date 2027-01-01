- **Scope**: 跨平台桌面 IDE 的依赖方向、并发边界、版本与全局预算。
- **Authoritative Code**: `Cargo.toml`、`Cargo.lock`、`crates/core/src/contracts/document.rs`、`crates/bench/src/harness/cadence.rs` 及下表所列实现。
- **Supersedes**: 原设计文档 00、03、04 总览。

# 01 · 系统架构与性能基线

## 工作区依赖图

箭头由消费者指向直接依赖。表中省略包名前缀 `typeditor-`，`bench` 为实际包名。以各包的 `Cargo.toml` 为准，功能开关只启用对应实现。

| 层 | 包 → 工作区依赖 | 职责与边界 |
| --- | --- | --- |
| 0 | `process` → ∅ | 仅使用标准库，管理启动进程和子进程树的生命周期 |
| 0 | `core` → `process` | 文档契约、VFS、编译、搜索、定位与 LSP |
| 0 | `theme` → ∅ | 主题契约、令牌与本地化。`gpui` 显式启用界面适配 |
| 1 | `editor` → `core`, `theme` | `view` 管理编辑、投影和语义交互 |
| 1 | `preview` → `core`, 可选 `theme` | `layout` 负责几何与光栅化，`canvas` 负责呈现并启用 `core/compiler` 的后台回收 |
| 1 | `sidebar` → `core`, `theme` | `panels` 提供工作区面板 |
| 1 | `export` → `core` | `engine` 从成功快照编码并发布文件 |
| 1 | `ai` → `process` | 独立协议适配器与子进程管理 |
| 2 | `app` → `ai`, `core`, `editor`, `export`, `preview`, `sidebar`, `theme` | `shell` 装配会话与工作台，`desktop` 启用预览画布 |
| 3 | `bench` → `core`, `preview`, `export` | `headless` 直接驱动引擎和基准工程 |

工作区内依赖使用路径，第三方 Rust 包来自 crates.io，按 `Cargo.lock` 锁定。核心排版与光栅化采用纯 Rust 实现，禁止本地补丁覆盖上游包。锁定版本为 GPUI 0.3.0、gpui-component 1.2.0、Typst 0.15.1。`process`、`core`、`export`、`ai`、关闭默认特性的 `theme` 以及仅启用 `layout` 的 `preview` 的普通依赖与构建依赖闭包均不得含 GPUI。分包验证，避免界面特性合并影响判读。

```sh
cargo tree --locked -e normal,build -p typeditor-process
cargo tree --locked -e normal,build -p typeditor-core --all-features
cargo tree --locked -e normal,build -p typeditor-export --all-features
cargo tree --locked -e normal,build -p typeditor-ai --all-features
cargo tree --locked -e normal,build -p typeditor-theme --no-default-features
cargo tree --locked -e normal,build -p typeditor-preview --no-default-features --features layout
```

## 进程、线程与所有权

| 执行位置 | 数据流与限制 | 实现 |
| --- | --- | --- |
| GPUI 主线程 | 输入 → 编辑事务或视口意图 → 接纳有效结果 → 布局与绘制。主线程不等待编译、文件 I/O、渲染或子进程退出 | `crates/app/src/shell/session.rs`、`crates/preview/src/canvas/viewport.rs` |
| 进程共享编译器 | `typst-scheduler` 选择到期入口，在 Rayon 池执行同步排版。线程数为可用逻辑核数整除 2 后限制在 1–4，每线程栈 16 MiB。`typst-maintenance` 采样 RSS、驱逐缓存、回收重对象 | `crates/core/src/compiler/process.rs`、`crates/core/src/compiler/memory.rs` |
| 预览与编辑后台 | 预览索引和光栅队列分离，`MAX_WORKERS = 6`。编辑器在 GPUI 后台执行器上串行复用视口公式编译器 | `crates/preview/src/layout/engine.rs`、`crates/editor/src/view/analysis.rs` |
| 语言与助手进程 | 随附 Tinymist v0.15.14 提供 LSP。ACP、Codex App-Server 使用持久双向 JSON-RPC。Windows 用 Job Object，Unix 用进程组管理子树 | `crates/core/src/lsp/process.rs`、`crates/ai/src/adapters/process/`、`crates/ai/src/adapters/protocol/` |

`vfs/resources.rs` 按路径共享字体文件，`FontStore` 按需加载字型。成功提交读集后，VFS 移除失去依赖的原始资源。`PageIndex` 从 16 页起在编译池并行计算结构哈希，再按页序累加高度。维护线程按内存水位将 `comemo::evict` 的保留年龄降为 10、2、1 或 0，预览缩放或调整大小后经 `request_comemo_evict(1)` 合并回收请求。详见[核心服务](02-core-vfs-compiler-and-export.md)。

Tinymist 关闭语义令牌和 lint（`semanticTokens = "disable"`，`lint.enabled = false`）。原生 `inlay_hints` 先显示，启用类型提示后再由 `inferred_type_hints` 补齐推断结果。

## 全局基线与预算

MiB、GiB 按二进制计。帧目标用于验收，上传时限是新任务的准入条件。各缓存、暂存区与进程 RSS 分别计量。

| 项目 | 目标、默认值或上限 | 代码依据 |
| --- | --- | --- |
| 交互与负载 | 3,000 页，240 Hz，帧周期 `1000/240` ms（截至 4.16 ms），主线程工作 P99 ≤ 3.5 ms | `crates/bench/src/harness/fixture.rs`、`crates/bench/src/harness/cadence.rs`、`AGENTS.md` |
| 编译防抖 | 初始与刷新 0 ms，编辑与外部变更默认 250 ms，自适应 250–450 ms，合并窗口 ≤ 1,000 ms | `crates/core/src/compiler/mod.rs` · `Timing`、`State::reschedule` |
| RSS 水位 | `soft = clamp(RAM/12, 320 MiB, 768 MiB)`，`warning = clamp(RAM/6, 1280 MiB, 3072 MiB)`，`critical = clamp(RAM/4, 1792 MiB, 4608 MiB)`，`recover = critical × 5/6`，`normal = warning × 17/20` | `crates/core/src/compiler/memory.rs` · `Policy` |
| 预览驻留 | 单份逻辑像素预算 192–2,048 MiB，应用按 RAM 默认 256 / 384 / 512 / 1,024 MiB，按可用 RAM 与压力动态收缩。[缩略图预算](03-editor-preview-and-lsp-ux.md#缓存提升与退役)独立受限 | `crates/preview/src/layout/cache.rs`、`crates/app/src/shell/settings/mod.rs` |
| 预览暂存与上传 | 暂存每工作线程 ≤ 64 MiB，共 ≤ 256 MiB。每帧提升预算 8 MiB，首张可单独超出。冷上传准入 1,200 µs | `crates/preview/src/layout/raster.rs`、`crates/preview/src/layout/engine.rs`、`crates/preview/src/canvas/images.rs` |
| 编辑器公式 | 缓存 ≤ 256 项且 ≤ 7.5 MiB。上传每帧 16 MiB、2.5 ms | `crates/editor/src/view/math/cache.rs`、`crates/editor/src/view/vector.rs` |
| 撤销历史 | 512 项、8 MiB。至少保留最近单项，即使该项单独超出字节预算 | `crates/editor/src/view/buffer.rs` · `History` |
| LSP | 命令队列 128，查询超时 10 s。入站头 ≤ 8 KiB，正文 ≤ 32 MiB | `crates/core/src/lsp/mod.rs`、`crates/core/src/lsp/transport.rs` |
| 助手 RPC | 入站 JSON 行含换行 ≤ 16 MiB，ACP 会话建立前通知参数累计 ≤ 16 MiB | `crates/ai/src/adapters/protocol/jsonrpc.rs`、`crates/ai/src/adapters/protocol/acp.rs` |

## 版本与接纳条件

`crates/core/src/contracts/document.rs` 定义三个正交版本。消费者在异步结果应用时重新校验相关维度。

| 标识 | 递增规则 | 接纳条件 |
| --- | --- | --- |
| `BuildId { project_epoch, gen }` | 两个 `u64` 按字典序比较，Rust 字段为 `r#gen`。切换根、入口或编译配置提升 epoch，影响构建的提交在防抖前推进代次 | 禁止跨 epoch 复用成功快照。同一 ID 的刷新由发布 `sequence` 区分 |
| `FileRev(u64)` | 同一文件版本严格递增 | 编辑基线与当前版本匹配，跳转核对成功快照的源版本 |
| `ViewEpoch(u64)` | 视口需求改变时推进 | 过滤过期交互与渲染结果，像素缓存键独立于视口代次 |

发布与读集验证见[核心服务](02-core-vfs-compiler-and-export.md)。视口接纳、图像复用与双向定位见[编辑和预览](03-editor-preview-and-lsp-ux.md)。

## 可复现验证

`crates/bench/src/main.rs` 的 `generate` 生成并验证工程，`headless` 可读取同一工程或省略 `--input` 使用临时工程。

```sh
cargo run --release --locked -p bench --features headless -- generate --pages 3000 --out target/bench/book
cargo run --release --locked -p bench --features headless -- headless --pages 3000 --hz 240 --input target/bench/book
```

`crates/bench/src/harness/headless.rs` 记录编译、编辑、光栅化、搜索与导出等测量。虚拟时钟只测视口几何，报告保留 `ui_performance = "unverified"`。实际绘制、GPU 提交和呈现须在目标设备测量。专项记录见[长行编辑](../../crates/bench/long-line.md)与[工作区搜索](../../crates/bench/search.md)。
