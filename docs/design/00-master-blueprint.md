# 00 · Typeditor 总体蓝图与十人实施计划

**状态：待批准，尚未建项或跑分。** Typeditor 是本地 Rust 桌面 IDE。用户在第 1,428 页对应的章节里输入中文时，编辑器应在下一帧绘制输入，预览允许暂时落后，但要明确显示版本，并在停笔后追上。以这条完整路径验收编辑、排版、定位、缓存与导出。

本文裁决跨篇接口与验收口径。未列出的细节沿用 [01 视觉与布局](01-visual-system-and-layout.md)、[02 编辑与预览](02-editor-and-preview-ux.md)、[03 平台与依赖](03-gpui-typst-feasibility.md)、[04 工作流与状态](04-workflows-and-states.md)、[05 工业架构](05-industrial-3000p-architecture.md)。下文命令供批准后执行。**MVP 可用**与**3,000 页工业验收通过**分别签收。

## 1 · 跨规格一致性审计

| 涉及篇目与差异 | 统一决定 | 可观察的验收结果 |
| --- | --- | --- |
| 01 的 StatusBar 只列基础字段，编译项直达日志。02 增加格式化开关，04 增加 HUD、入口和页信息 | 保留高 24 px。左侧错误、警告、编译胶囊、主入口，右侧行列、编码与语法模式、typstyle 开关、Typst 实际版本、物理页序、缓存、缩放。错误或警告直达 Problems，编译胶囊与缓存打开 HUD，再进 Build Log / Timing。失败合并重复错误数。导出时插入临时进度 | 窄窗低频项进入更多菜单，至少保留编译结果、行列和页码。HUD 可见时最多 4 Hz，未测值显示 `—`，页码每帧最多更新一次 |
| 01 写独立源码视图，02 指定自绘，03 给出组件实现，05 要求单一 Rope | 独立 `EditorView` 封装 `gpui_component::input::{Editor, EditorState}`，先以 `set_highlighter_factory` 注入 `InputHighlighter`。组件托管时以其 Rope 为唯一可写缓冲。若可视行成本、CJK 候选窗、字形命中或装饰层任一不达标，在同一接口下改用自绘 GPUI `Element`，接管测量、选区、撤销和 IME | 两条路径跑同一组跨屏公式、超长行、代理对、组合字形及跨 DPI 测试。组合提交只产生一次事务与一次撤销，取消恢复原选区。禁止维护两份可写全文 |
| 02 仅可见高亮，05 允许一屏缓冲。03 可调用语法 API | 前台只绘制可见行。后台复用 VFS 的 `Source`，可预取前后各一屏，以真实祖先恢复 Markup / Math / Code，按 `FileRev`、行块、主题缓存。未就绪先显示正文 | 从公式中部滚入仍着色正确，嵌套正文恢复 Markup。高亮回调不解析全文，不等待编译 |
| 03 提供变高列表，01/02 规定单双页，05 指定单视口 | 文件树、诊断、缩略图使用虚拟列表。书页共用一个自定义视口和两套页高索引。Split 默认单页，Review 按**画布**宽度 ≥864 px 配对 1–2、3–4，奇数尾页单独保留 | 948 / 764 px 是 Split 的**窗口**断点，分别控制侧栏与单栏切换。改变布局不重建文档、撤销栈或缓存 |
| 02 要高倍分块，03 核实整页分配，05 提出 `render_region` | [typst-render 0.15.1 发布源码](https://docs.rs/crate/typst-render/0.15.1/source/src/lib.rs)的 `render(page, opts)` 分配整页。MVP 先算尺寸，超限降桶。工业版为同版引入最小补丁 `render_region(page, opts, rect, cancel)`，按扩边区域分配并平移根变换，约束遮罩与中间缓冲 | 禁止先整页后裁切。补丁缺席时标明低清，高清分块验收留空待测。拼接需对照整页参考，覆盖渐变、透明、旋转、照片、嵌套裁剪与跨块边缘 |
| 03 以版本与页号缓存，02/05 要跨代复用。01 只改 IDE 主题，02 允许深色纸张 | 版本与页号用于定位和拒收迟到结果。像素身份取决于已核验的绘制内容、纸型、纸色、出血、渲染器及颜色策略。默认白纸或文档指定色，深色纸张独立开关，只映射纸底与文字，保留照片。无法区分图文时禁用该开关 | 局部等长修改只改变一页时，其余已缓存同桶页面新增光栅任务为 0。切 IDE 主题不重排，深色模式不污染导出或命中映射 |
| 02 沿滚动方向预取一屏并固定可见图，05 限制页数、内存与上传 | P0 优先目标和可见区，P1 上下各最多 2 页，先取方向上一屏内邻页，高倍仅邻边。P2 缩略图限可见及上下各一屏。当前帧和在途绘制短期固定 | 超过 3 视口/秒撤 P1，稳定 100 ms 恢复。空间不足先取消预取再退低清，不能因固定可见图突破预算 |
| 01/02 要求失败保留旧帧，04 细化暗层，05 拒绝旧诊断 | 同入口保留最后成功快照，顶栏显示“上次成功”、错误数及入口，纸面加 6% 暗层。首次无快照失败展示首错和源码入口。重编超过 150 ms 才显示 2 px 进度条。仅警告照常发布 | 未缓存页仍由该成功快照绘制。恢复时新图可绘制后同帧替换，旧图未换前保留版本提示。旧诊断与定位仅安全换算后使用，否则隐藏或提示等待更新 |
| 02 快捷导出，04 明示旧版导出，05 要求准确版本 | 快捷入口预选 PDF 全文，PNG / SVG 当前页，统一进入同一确认流程。锁定含未保存修改的目标版本，等待期间若被新代取代，提示重新确认，避免等待已撤销的编译。失败后仅可显式核对旧版时间与页数再选用 | 一个后台任务持一份快照，重新校验页段、文件数和覆盖冲突。PDF/A 失败不降级，取消清临时文件并报告已完成数。入口丢失暂停编译与导出 |
| 04 压测 300 个章节文件，05 基准 100 个。02 的 8.33 ms 与 04/05 的 7.8 ms 口径不同 | 保留两套具名样本。8.33 ms 是 120 Hz 帧周期，7.8 ms 是前台工作 P99 上限，另测按键到呈现及最后编辑到高清预览 | 分平台、DPI、冷/热及样本集报告，不能以编译耗时替代呈现时延，不能以低清占位或提交时间判定通过 |

## 2 · 锁定 Cargo 基线

根目录为虚拟 workspace，成员继承根依赖。以下是批准后由 W01 创建的基线，五个支撑库的补丁号是本蓝图的初始选择。Windows 首轮沿用 03 的 stable x64 MSVC、SDK、D3D11 与默认链接器，先做窗口、中文输入、单页及往返定位冒烟。

```toml
[workspace]
resolver = "3"
members = [
    "crates/theme", "crates/core", "crates/preview", "crates/editor",
    "crates/sidebar", "crates/export", "crates/app", "crates/bench",
]

[workspace.package]
edition = "2024"

[workspace.dependencies]
gpui = "=0.3.0"
gpui_platform = "=0.3.0"
gpui-component = "1.2.0"
typst = "=0.15.1"
typst-syntax = "=0.15.1"
typst-layout = "=0.15.1"
typst-render = "=0.15.1"
typst-ide = "=0.15.1"
typst-kit = "=0.15.1"
typst-pdf = "=0.15.1"
typst-svg = "=0.15.1"
typstyle-core = "0.15.4"
blake3 = "=1.8.9"
notify = "=8.2.2"
arc-swap = "=1.9.5"
rayon = "=1.12.0"
tracing = "=0.1.45"
ropey = "=2.0.0-beta.1"
```

- 按 [Cargo 版本约束规则](https://doc.rust-lang.org/cargo/reference/specifying-dependencies.html#caret-requirements)，`gpui-component` 和 `typstyle-core` 的写法允许兼容升级。首份 `Cargo.lock` 必须分别解析到 **1.2.0 / 0.15.4**，必要时用 `cargo update -p gpui-component --precise 1.2.0` 和 `cargo update -p typstyle-core --precise 0.15.4`。提交锁文件，后续构建加 `--locked`，升级时成组复核类型、来源与重复项。
- 保留 [gpui-component 1.2.0 默认 gpui-pre](https://docs.rs/crate/gpui-component/1.2.0/source/Cargo.toml)。编辑器使用其重导出的 `Rope`。无 UI 的 core 直接依赖同一版 `ropey` 以接收廉价只读快照。禁混 GPUI 分支。无内嵌 Tinymist、独立 Tree-sitter Typst 管线或第二套语法类型。
- [typst-kit 的默认功能集为空](https://docs.rs/crate/typst-kit/0.15.1/features)。core 继承时启用 `scan-fonts`、`embedded-fonts`、`system-packages`，联网安装按需加 `system-downloader`，下载在独立后台任务执行。若直接使用 `typst-library`，同锁 `=0.15.1`。PNG 编码、JSON 报告与平台采样等辅助依赖由 W01 在 A 波统一登记并锁定。
- 工业补丁仍保留上游包名和版本。W01 在独占集成窗口用根 `[patch.crates-io]` 接入受控本地源码并排除其工作区成员身份，记录来源、差异与许可。用 `cargo tree --locked -i typst-render` 和 `cargo tree --locked -d` 验证实际生效及单一类型来源。禁止在本机 registry 缓存里就地改包。

## 3 · 八个 crate 的编译边界

表中每行只允许依赖右列列出的工作区成员，方向为使用者 → 提供者。包名用于 `cargo -p`，Rust 导入时连字符换成下划线。层号严格递减，测试和可选依赖也遵守这个方向。

| 层 | 路径与 package | 直接工作区依赖 | 负责的接口 |
| --- | --- | --- | --- |
| 0 | `crates/theme` · `typeditor-theme` | 无 | 01 的语义 token、字号、尺寸、动效与 02 的语法色映射。只收语义角色 |
| 0 | `crates/core` · `typeditor-core` | 无 | 版本、VFS、World、编译、IDE 查询、快照、页面元数据、索引与指标事件。无 GPUI |
| 1 | `crates/preview` · `typeditor-preview` | core、theme（仅画布） | 纯几何、差分、光栅、预算与调度，`canvas` 功能接入 GPUI 和主题 |
| 1 | `crates/editor` · `typeditor-editor` | core、theme | 编辑视图、IME、语法跨度、诊断、补全和格式化事务 |
| 1 | `crates/sidebar` · `typeditor-sidebar` | core、theme | 四个工具面板、检索和稳定行 ID。发出打开、跳转、插入或切入口意图 |
| 1 | `crates/export` · `typeditor-export` | core | 单任务 PDF / PNG / SVG 编码、进度、取消与原子落盘。无 UI、无预览缓存依赖 |
| 2 | `crates/app` · `typeditor-app` | theme、core、preview、editor、sidebar、export | library 组合服务、路由命令和提供回放入口，二进制 `typeditor` 启动窗口 |
| 3 | `crates/bench` · `bench` | core、preview、export、app（仅窗口回放） | 固定种子生成器、无窗口基准、真实窗口回放、轨迹及 JSON 汇总 |

**消除反向依赖。** core 定义并产出以 pt 计的 `PageIndex`、源版本映射及页面结构摘要。preview 消费它们，独立维护显示几何、绘制内容校验和 `RasterKey`。core 无需调用 preview。editor 和 sidebar 只向 app 发意图，由 app 路由到目标视图。app 暴露与基准无关的动作和观测接口，bench 驱动它。校验 `cargo tree --locked -p typeditor-core` 和 `cargo tree --locked -p typeditor-export` 均无 GPUI，默认无窗口基准配置也不拉入 app。

## 4 · Wave A 必须冻结的接口与约束

### 从键入到发布

1. **单写与版本。** `ProjectConfig` 固定入口，打开章节不换入口。按项目与入口隔离快照。切根、主文件或编译配置增加 `project_epoch`。影响入口的已提交事务在防抖前递增 `BuildId { project_epoch, gen }`，文本另计 `FileRev`。滚动、缩放、DPI 只改变 `ViewEpoch`。查询再携带查询序号和光标位置。
2. **编辑与读取。** `EditTxn { id, base_rev, new_rev, range_utf8, inserted, rope_snapshot }` 按 UTF-8 字节校验，IME 边界转换 UTF-16。VFS 单写，单文件积压上限 64 操作或 256 KiB，越限或断代从最新完整快照恢复。后台 `Source::edit`，覆盖层优先，`World::source/file` 对应同一字节版本。冻结字体、日期、包映射和读取集。监听合并 30 ms，覆盖 rename 两端与缺失路径，溢出复核，外部变化不得覆盖脏缓冲。
3. **单飞与迟到。** `WorldProvider` 提供冻结与读集校验。进程默认一个编译通道，每入口最多一个运行和一个可替换待办。小稿防抖 50 ms，≥1,000 页或 EWMA ≥200 ms 时取 `clamp(0.2 × EWMA, 80, 180) ms`，新样本权重 0.25。空闲通道最长合并 400 ms，首次和显式刷新立即到期。同步编译不假设可抢占。成功替换依赖，失败保留上次成功集合并合入本次访问。读集冲突重排队。
4. **原子发布。** `PreviewSnapshot { id, doc: Arc<PagedDocument>, pages: Arc<PageIndex>, source_map: Arc<SourceMap> }` 与匹配的 `IdeWorld` 租约关联。建索引前后及 UI 应用时校验目标版本。用 `ArcSwapOption` 和容量 1 的唤醒信号发布最新值，读取后复查序号。UI 每帧读取一次。诊断、大纲、补全和查询各自校验版本。旧代大对象由后台回收，队列只存键和坐标。
5. **协同与资源。** 8 逻辑核起配编译 4、预览 2、前台与系统 2，低优先级任务借用配额。唯一后台维护通道按 05 §2.3 调用 `typst::comemo::evict`。正常每次实际编译结束用 5，连续两次 1 s 采样 RSS ≥2 GiB 或系统预警用 2 并压至 192 MiB。RSS ≥3 GiB 或严重告警进入危急态时一次用 0，停预取、缩略图与新导出，持续超限暂停新编译。按 05 的 10 s 回差恢复，末项目作业排空再清零。

### 从快照到纸面

- **几何和定位。** 物理页从 1 开始，数组从 0 开始。单页和双页行分别维护 `f64` 前缀和，行高取跨页最大值，页间 16、外边至少 24 逻辑 px。双二分仅布局可见区，复杂度为 `O(log N + 可见页 + 可见块)`。先减视口原点再转 `f32`。无出血时 `s = zoom × 96/72`，页内 pt 等于窗口逻辑点击点减已滚动纸面原点再除以 `s`，排除页间隙。DPI 仅用于光栅密度。拖动冻结索引，释放直达落点，重排按源锚点、最近同摘要页、夹紧页号恢复页内位置。
- **双向跳转。** 同代 `jump_from_click` / `jump_from_cursor` 区分文件、页内目标、URL 与未命中。多实例选最近可见处。跟随默认开，光标停稳 120 ms 且离开阅读区才跟随。人工滚动暂停，主动编辑或显式恢复后继续。程序滚动不回触发。定位失效则等待新排版。
- **像素和降级。** `RasterKey { page_digest, dpi_bucket, tile_rect }`，候选用 BLAKE3 和规范化绘制指令复核，未知项失效。密度桶 `k = round(4 × log2(s × window_scale))`，输出密度 `2^(k/4)`，捏合稳定 80 ms 再补清晰图。倍率 >2、单边超设备限值或整页 >4 MiB 任一成立即转区域路径。块为 512² 设备像素，各边扩 2 px，再裁回共享整数边界。忙时降到 256²。后台将预乘 RGBA 逐像素经 `swap_rgba_pa_to_bgra` 转为非预乘 BGRA，画布适配层封装 `RenderImage`。缺图先同摘要低清或缩略图，再等尺寸骨架。
- **准入与退休。** 最新 `Demand { build_id, view_epoch, visible, bucket, velocity }` 驱动 64 项去重优先堆，就绪队列 ≤8。分配、绘制组或每 128 项、转换、入队及上传前检查取消和版本。全进程 `reserved + ready + resident_cpu + gpu_logical + retiring ≤ B`，默认 B=256 MiB，可设 192–384 MiB，缩略图 ≤10%，工作池另限 64 MiB。每帧真实上传包括重传 ≤4 MiB，预计超过 1 ms 顺延。最后使用者退出后前台 `cx.drop_image`，绘制租约排空才返还额度。物理图集另计，缺分配钩子的平台不得宣称显存达标。

## 5 · 批准后派工单

**共 10 名 GPT-6.3-Astra worker，A × 1、B × 7、C × 2。** W08 在 C 波末尾复用同一身份做端到端验收。W01 负责全程唯一的构建文件写入。回归和修复退回原责任人，不再增加第 11 名。以下均为仓库相对路径，`/**` 仅指该目录的后代。测试随所属模块放置，输出写入 `target/` 下各自子目录。每人回报改动路径、实际命令、退出状态、非零测试数量、未测项与阻塞证据。

### Wave A · 先冻结公共边界

| ID / 工作包 | 独占可写路径 | 交付与验证命令 |
| --- | --- | --- |
| W01 · `workspace-contracts` | 根 `Cargo.toml`、`Cargo.lock`、`.gitignore`，八个成员各自的 `Cargo.toml`、`src/lib.rs`、`src/contracts/**` | 建立 §2–4、公共类型、trait、假实现、事件字段、模块声明、功能开关及 CLI 目标。执行 `cargo generate-lockfile`、`cargo metadata --locked --format-version 1`、`cargo tree --locked -d`、`cargo check --workspace --locked --lib --no-default-features`、`cargo test --locked -p typeditor-core --lib contracts::`。核实八成员、版本与 DAG，再开放 B 波 |

**并行约定。** W01 在 `lib.rs` 声明公共契约与受功能开关控制的模块，例如 `#[cfg(feature = "vfs")] pub mod vfs;`。A 波默认功能为空，成员间依赖显式关闭默认功能。各实现者自己建立目录内的 `mod.rs`，不编辑父文件。二进制显式指定路径，`typeditor` 要求 `shell`，`bench` 要求 `headless`。B 波先用契约假实现隔离同层进度，`compiler` 通过 `WorldProvider` 注入 VFS，`layout` 可无窗口构建。`headless` 启用 core 的 `vfs,compiler`、preview 的 `layout` 和 export 的 `engine`，真实样本测试等这三项就绪再跑。并行阶段只格式化责任目录，禁止工作区自动修复或改锁。

### Wave B · 七个可并行工作包

| ID / 工作包 | 独占可写路径 | 职责与验收 | 最小验证命令 |
| --- | --- | --- | --- |
| W02 · `theme` | `crates/theme/src/tokens/**`、`crates/sidebar/src/panels/**` | 实现 Dark / Light、语义色、语法色、焦点与 4.5∶1 对比度。四面板及虚拟行、分面板恢复、祖先过滤、离线包、符号意图、搜索分页每批 ≤100 | `cargo test --locked -p typeditor-theme --lib --features tokens` 和 `cargo test --locked -p typeditor-sidebar --lib --features panels` |
| W03 · `core-vfs-world` | `crates/core/src/vfs/**` | 实现覆盖层、事务恢复、字体/包、冻结 World、文件监听、读集、依赖反查及异步保存。验证断代、rename、删图恢复、同内容保存、缺失包和脏文件冲突 | `cargo test --locked -p typeditor-core --lib --features vfs vfs::` |
| W04 · `core-compiler-ide` | `crates/core/src/compiler/**` | 单飞、防抖、快照和页元数据、comemo、诊断区间、补全、双向跳转、大纲与搜索索引。注入迟到结果和读集冲突，断言无越代发布、连续 20 次编辑只留最新待办 | `cargo test --locked -p typeditor-core --lib --features compiler compiler::` |
| W05 · `preview-layout-cache` | `crates/preview/src/layout/**`、`vendor/typst-render/**` | 单双页索引、命中、可视摘要、密度桶、优先堆、字节账和纯 BGRA 输出。先交有界整页回退，再交区域补丁、深色纸张及拼接对照。随机前缀和对照朴素遍历，覆盖空页、零高、删尾和压力取消 | `cargo test --locked -p typeditor-preview --lib --features layout layout::`。补丁接入后再跑 `cargo test --locked -p typeditor-preview --lib --features layout,region layout::` |
| W06 · `editor-syntax-highlight` | `crates/editor/src/view/**` | 实施编辑器两路径决策、软换行与长行、折叠、括号、IME、可见高亮、诊断和补全。typstyle 异步差异只应用于原版本，保留选区且一步撤销，失败保存原文。提交组件取舍的实测依据 | `cargo test --locked -p typeditor-editor --lib --features view view::`，C 波联测真实 IME |
| W07 · `export-engine` | `crates/export/src/engine/**` | 版本租约、页段及覆盖校验，PDF / PDF/A、逐页 PNG（144 / 300 / 600 DPI）与 SVG。测试精确页数、并发拒绝、取消清理、写入失败、旧版显式授权及原配色 | `cargo test --locked -p typeditor-export --lib --features engine engine::` |
| W08 · `bench-3000p` | `crates/bench/src/main.rs`、`crates/bench/src/harness/**`、`crates/bench/tests/**` | 生成两种负载、无窗口校验、回放驱动、指标与 JSON。先以假事件验证统计、超时与缺样本，再接真实服务。C 波负责 §6 全量复验 | `cargo test --locked -p bench --no-default-features --features headless`，B 波汇合后执行 §6 的两条 generate 命令，加 `--no-default-features --features headless` 于 `--` 前 |

**B → C 检查点。** 先合并稳定的 MVP 接口，W01 在独占窗口跑 `cargo test --locked -p typeditor-core --lib --features vfs,compiler` 和 `cargo tree --locked -p bench --no-default-features --features headless`。W08 用真实 World 编译样本并核对页数。任何公共契约变动由 W01 一处修改，受影响者复测，其他人不改清单、锁或父模块。工业补丁接入前保持对应功能关闭。

### Wave C · 两名集成人员与原班验收

| ID / 工作包 | 独占可写路径 | 职责与验收 | 最小验证命令 |
| --- | --- | --- | --- |
| W09 · `app-shell` | `crates/app/src/main.rs`、`crates/app/src/shell/**`、`crates/app/tests/**`、`crates/app/assets/**` | `gpui_platform::application()`、Root、TitleBar、DockArea / TabGroup、活动栏、55∶45 分栏、Write / Review、欢迎与模板、抽屉、状态栏、HUD、命令与导出对话框。接通服务、错误恢复、入口切换、实际快捷键、窗口回放和呈现事件。先挂契约提供的假画布，随后注入 W10 实例 | `cargo test --locked -p typeditor-app --features shell` 和 `cargo run --locked -p typeditor-app --features shell --bin typeditor`。核对 01 的尺寸、04 的焦点和快捷键路由、日志 2,000 行与 Timing 60 条 |
| W10 · `preview-gpui-canvas` | `crates/preview/src/canvas/**`、`vendor/gpui/**`、`vendor/gpui_renderer_*/**`、`vendor/gpui_platform_*/**` | 单视口、工具栏、拖页气泡、缩略图、同步锁、缩放锚点与旧帧替换。接入 BGRA、上传、跨窗口退休、设备丢失和实际 atlas 分配钩子。验证跨 DPI 点击往返、半透明边缘、无白闪及关闭后排空 | `cargo test --locked -p typeditor-preview --lib --features canvas canvas::`，工业补丁接入后跑 `cargo test --locked -p typeditor-preview --lib --features canvas,region,atlas canvas::` |

W09 与 W10 按 A 波契约并行。`shell` 接入全部非画布服务，`desktop` 启用 `shell` 和 `canvas`，后者再启用 `layout` 与主题。W09 切到 `cargo run --locked -p typeditor-app --features desktop --bin typeditor` 验证真实窗口。W01 串行接入 W05 和 W10 的补丁并更新锁。工业版将 app 默认功能设为 `desktop` 加 preview 的 `region,atlas`，bench 默认 `window` 显式开启 `headless` 和同一组 app 工业功能。W08 最后执行以下验收，不改 app 或 preview 代码。

## 6 · 交付门槛与复现

**MVP。** W09 在真实窗口打开含未保存章节的项目，输入并撤销中文，核对 02 样稿 `area(1)` 显示 0.8862，1×/2× DPI 下定位往返，切 Write / Split / Review，制造错误、继续滚动、修复，再导出 PDF、PNG 和 SVG。必须有界回退，标出尚未接通的高清、深色纸张或显存测量能力。验收时禁止假实现代替产品服务。

**工业版。** W08 使用 05 §5 的 8 逻辑核、16 GiB RAM、SSD、2560×1440、硬件加速、120 Hz、B=256 MiB 参考配置，锁定字体和包。以下为根目录命令，`replay` 和 `soak` 按 Windows / macOS / Linux 和 1× / 2× DPI 分开运行。

```sh
cargo fmt --all -- --check
cargo check --locked --workspace --all-targets --all-features
cargo test --locked --workspace --all-features
cargo run --locked --release -p bench -- generate --seed 1428 --pages 3000 --profile mixed
cargo run --locked --release -p bench -- generate --seed 1428 --pages 3000 --profile workflow
cargo run --locked --release -p bench -- replay --profile mixed --hz 120 --rounds 10
cargo run --locked --release -p bench -- replay --profile workflow --hz 120 --rounds 10
cargo run --locked --release -p bench -- soak --minutes 60 --seed 1428
```

- `mixed` 使用 100 章 × 30 页，按 05 §5.1 布置中英文、表格、公式、图片和异型纸，断言 3,000 页、3,000 个目标锚点、无溢出。增加单文件、自然流、全局页码和跨章引用变体。`workflow` 使用 300 章 × 10 页，加万级标题与标签、五万书目。先生成成功基线，再注入千条诊断，避免破坏基线页数。
- 冷启动单测，热态预跑两轮。第 1 / 1,428 / 3,000 页等长编辑、插页、20 次/秒输入、撤销、外部变更、切入口。整书双向扫页，拖 1 → 3,000 → 跳 1,428，100% → 400% → 100%，切单双页、树和缩略图，交叠中文输入、筛选、错误修复与 PDF 导出。无关写入编译数、未变文件重读数、过期应用数均为 0。
- 用 `tracing` 关联 `input_id / FileRev / BuildId / ViewEpoch / RasterKey`。每种热操作至少 1,000 样本、滚动至少 10,000 帧，轮数不足继续采样。每组输出硬件、驱动、电源、锁文件及输入摘要、P50 / P99、最慢轨迹、峰值、漏帧、取消、超时和缺失项。仅有提交时间须标明代理指标，缺实际呈现或图集数据的门槛标为未验证。

| 判定项 | P50 / P99 | 附加条件 |
| --- | --- | --- |
| 按键至新字形，前台工作 | ≤12 / 25 ms，≤4 / 7.8 ms | 单独报告 IME 与长行。120 Hz 交互帧 ≤8.33 ms，零漏帧、无候选窗漂移 |
| 大纲跳页至可读，热搜索首批 | ≤35 / 120 ms，搜索 P99 ≤50 ms | 骨架不算可读，无焦点丢失 |
| 热编译，最后键入至同代高清 | ≤150 / 500 ms，≤350 / 1,300 ms | 前者按第 1,428 页等长修改，后者包含在途编译与防抖 |
| 整页光栅，高倍单块，停滚至清晰 | ≤6 / 22 ms，≤3 / 10 ms，≤70 / 220 ms | 另报排队和上传，100%、200%、400% 分组 |
| RSS，预览逻辑账，新增物理图集 | ≤1.5 / 2 GiB，≤224 / 256 MiB，≤128 / 192 MiB | RSS 峰值 <3 GiB，后 30 分钟增长 ≤1 MiB/min。逻辑账始终 ≤B，新增图集峰值 ≤256 MiB，排空后核对基线 |

逐提交执行确定性测试，专用机器夜间跑真实回放。错图、旧诊断覆盖、漏更新、预算越界或平台门槛失败均阻止工业签收。**本蓝图只定义验收方法和责任人，未执行 Cargo 构建、窗口回放或性能测试。**
