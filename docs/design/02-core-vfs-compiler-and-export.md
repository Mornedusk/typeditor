- **Scope**: 工程输入、构建发布、内存、工作区搜索、导出与 Tinymist 生命周期。
- **Authoritative Code**: `8213347` · `crates/core/src/contracts/`、`crates/core/src/vfs/`、`crates/core/src/compiler/`、`crates/core/src/search/`、`crates/core/src/lsp/`、`crates/export/src/engine/`。
- **Supersedes**: 原设计文档 04 §3–4、05 §1–2、17 核心语言服务生命周期。

# 02 · 工程快照、编译与输出

## VFS 与编辑事务

`crates/core/src/vfs/mod.rs` 的 `Vfs` 为每个入口和配置维护持久根。`Files = rpds::HashTrieMapSync<FileId, Arc<FileVersion>>`，冻结时共享未变节点。写入在 `state` 锁内串行提交。磁盘操作需要双锁时，顺序固定为 `io → state`，磁盘读取在 `state` 锁外完成。`Vfs::apply_edit` 只更新内存，解析延迟到读取 `Source` 时。

`crates/core/src/vfs/resources.rs` 按需发现系统字体元数据。`shared_font_store()` 首次访问会初始化系统和嵌入字体库。自定义路径优先，系统字型通过索引复用。`FontCache` 以 `(规范化路径, BLAKE3 指纹)` 作为文件代次（`Generation`）弱引用 `FontFile` 与 `FontStore`；同一代次下多个字型共享 `Mutex<Option<Bytes>>` 延迟读取的文件字节，读取时校验内容指纹，瞬态失败或文件被替换时不污染缓存并允许重试。关闭系统字体发现时只使用配置路径与嵌入字体。

| 操作 | 前置条件与状态变化 |
| --- | --- |
| 提交 `EditTxn` | `crates/core/src/contracts/document.rs` 与 `crates/core/src/vfs/version.rs` 要求 `new_rev > max(base_rev, current)`。正常路径 `base_rev == current`，半开字节区间有序、在界内且两端为 UTF-8 边界。同一批的文件、基线与目标版本一致，区间不重叠，按起点降序应用 |
| 版本缺口 | `base_rev < current` 拒绝。`base_rev > current` 仅能用完整的事务后 `rope_snapshot` 恢复，废弃增量序列。正常路径也可复用已校验事务的完整 Rope |
| 增量解析 | 从最后已解析的 `Source` 重放 `Source::edit`。`MAX_OPS = 64`，删除与插入累计 `MAX_BYTES = 256 KiB`。超限或重放区间失效时，`recover` 逐 Unicode 标量比较公共前后缀，仅替换中间差异。无解析基线才从全文构造 `Source` |
| 别名与代次 | `aliases` 按磁盘真实路径关联多个 `FileId`。别名共享 Rope，独立递增修订并分别解析，以保持 span 的文件身份。`dependencies` 初始含主文件，影响依赖的提交推进 `BuildId` |

`crates/core/src/vfs/watch.rs` 通过 `notify` 接收变更，工作线程等待 30 ms 合并事件。待处理路径数加新事件路径数 > 4,096、事件要求重扫、路径为空或监听出错时，转为重扫。目录树通知按项目相对路径过滤 `IGNORED_TREE_DIRS`，涵盖版本库、依赖、虚拟环境、缓存和构建目录。文件树刷新、已打开文件冲突与编译依赖失效分别通知。订阅者先订阅再取样，收到合并唤醒后重读状态，脏缓冲区不得被磁盘版本直接覆盖。

## 单次在途编译与发布

`crates/core/src/compiler/mod.rs` 的每个 `Entry` 最多持有一个 `running` 和一个可替换的 `pending`。进程调度器在到期且允许执行的入口中优先选择最近入队者，串行驱动构建，单次排版内部使用共享 Rayon 池。见 `crates/core/src/compiler/process.rs`。

| 事件 | 转移与不变量 |
| --- | --- |
| 请求 | 已关闭返回 `Stopped`。`id < newest` 返回 `Stale`。切换 epoch 清空发布、待执行请求与计时样本。相同 ID 的活动请求合并，`Refresh` 可将同 ID 的待执行请求提前 |
| 到期 | 从 `pending` 取出 ID → `running` → `freeze(id)` → `typst::compile::<PagedDocument>` → 诊断、页索引、搜索索引与依赖图。阶段间及发布前检查 `!stopped && wanted == Some(id) && cancelled != Some(id)` |
| 读集不稳定 | `ServiceError::NotReady` 且 ID 仍有效时，10 ms 后重试同 ID，保留强制刷新标志 |
| 读集冲突 | `ReadSetStatus::Conflict(next)` 禁止发布。仅在 `next > id` 且旧目标仍有效时以 `Initial` 调度新代次，不能覆盖更新的外部请求 |
| 发布 | `sequence` 递增，`ArcSwapOption<Published>` 一次替换发布、导航租约、搜索索引和图。成功创建 `PreviewSnapshot`，失败发布当前诊断并仅继承同 epoch 的 `last_success`。订阅者重读 `latest()` 并校验目标和序号 |
| 取消与关闭 | 取消清空待执行目标并标记占用中的槽位，`newest` 维持单调。同步排版可继续运行，旧结果不得提交。关闭后停止接纳并异步回收 |

`crates/core/src/compiler/index.rs` 对少于 16 页的文档串行提取尺寸与结构哈希。达到 16 页时在共享 Rayon 池中使用 `par_iter`，按物理页序收集 `PageMeta`，再由 `PageIndex::new` 串行构建前缀和。

**调度公式**　`BuildTrigger::Initial` 与 `Refresh` 延迟 0 ms，手动刷新使用 `Refresh`。`Edit` 与 `ExternalChange` 的默认延迟为 250 ms。首个有效耗时初始化 `EWMA`，其后 `EWMA ← 0.75 × EWMA + 0.25 × compile_ms`。最近成功页数 ≥ 1,000 或 `EWMA ≥ 200 ms` 时取 `clamp(0.35 × EWMA, 250, 450) ms`。`Compiler::set_debounce(Some(delay))` 覆盖此策略，`None` 恢复自适应。重算待执行期限时保留首个请求时间，`due = min(last + delay, first + MAX_WINDOW)`，`MAX_WINDOW = 1,000 ms`。期限只约束合并等待。

**读集提交点**　`crates/core/src/vfs/world.rs` 的 `validate_read_set` 在成功与失败路径均检查冻结世界归属、当前代次、文件版本指针及读取期间的新事件。确认稳定后，成功用主文件与本次读集替换依赖，失败将本次读集合入旧集合，保留修复错误所需的监听。只有成功时才清理不再依赖、未修改、未转为 Rope 的非 `.typ` 原始资源，同时重置发现缓存。冻结世界持有旧快照，移除的资源在锁外释放。

## 内存反馈与后台回收

[全局预算](01-architecture-and-baselines.md)给出基于物理 RAM 的软阈值及四个压力水位公式。`crates/core/src/compiler/memory.rs` 对有活动工程的进程每 1 s 采样 RSS。无法获取 RAM 总量时使用公式下限。

| 压力 | 进入与恢复 | `MemoryStatus` 准入策略及 `typst::comemo::evict` |
| --- | --- | --- |
| `Normal` | 初始状态。RSS 连续 10 s 低于 `normal` 可直接恢复 | 使用配置预算，编译尝试结束后 `evict(2)`。RSS ≥ `soft` 时改为 `evict(1)`，空闲向上越过软阈值时也执行一次 |
| `Warning` | 连续两次采样 ≥ `warning`，或从临界状态连续 10 s 低于 `recover` 且尚未恢复正常 | 预览预算取配置与 192 MiB 的较小值，禁用缩略图。编译结束后 `evict(1)`，空闲进入时也执行 |
| `Critical` | 单次采样 ≥ `critical` 即进入，再次处于临界水位暂停普通构建，`Refresh` 可强制执行 | 延续警告限制并禁止预取与导出。进入时 `evict(0)`，临界期间不逐次驱逐 |

缩放或改变有效密度的调整结束后，预览在工作队列排空时调用 `compiler::request_comemo_evict(1)`。`process.rs` 以原子最小值合并待处理年龄，向现有维护线程投递事件，在后台回收 `typst-render` 的 `build_texture` 等记忆化结果。调用方不创建编译器，也不等待驱逐。

`crates/core/src/compiler/retire.rs` 与维护线程持有已替换发布、文档、索引及冻结世界的引用。仍有待回收对象时至多等待 100 ms 再检查，外部租约释放后在后台析构。最后一个工程关闭且 Typst 引用排空时 `evict(0)`。`crates/editor/src/view/math.rs` 独立累计实际微编译次数，含失败和重试，每 32 次 `evict(5)`，缓存命中不计。

## 工作区搜索与替换

1. `crates/core/src/search/mod.rs`、`crates/core/src/search/files.rs` 先按路径归并所有打开缓冲区（含未修改标签），再用 `ignore::WalkParallel` 遍历未覆盖的磁盘文件。两类输入遵守同一组路径过滤。`crates/core/src/search/pattern.rs` 以 `grep-searcher` 扫描，结果保存 UTF-8 范围和完整内容的 BLAKE3 摘要。
2. `crates/core/src/search/replace.rs` 对用户选定范围重新匹配。正则替换支持编号、命名与带括号的捕获引用及 `$$` 转义。展开后按 Preserve Case 迁移全大写、全小写或首字母大写，混合及无大小写文本保持展开结果。
3. 校验根目录、重复路径、内容摘要和选中范围。打开文件通过 `updated_overlays` 返回，未打开文件先暂存，逐个改名前再校验路径及摘要后 `persist`。原子性限于单个文件，后续失败不会撤销已经提交的文件。

## 导出引擎

`crates/export/src/contracts/mod.rs` 与 `crates/export/src/engine/mod.rs` 仅接收成功快照。进程级 `ACTIVE: AtomicBool` 排除并行导出，作用域守卫在退出时释放。`ExportVersion::Current` 必须匹配快照 ID 与序号。`ConfirmedPrevious` 须显式确认同一 epoch 的旧快照，要求请求代次 ≥ 确认代次、请求序号 > 确认序号，核对确认 ID、序号、页数和 `compiled_at_unix_ms`，时间必须为正且不晚于当前时间。

| 输出 | 约束 |
| --- | --- |
| PDF | `crates/app/src/shell/export.rs` 提供 PDF 1.7、PDF/A-2b、PDF/A-3b。`crates/export/src/engine/encode.rs` 将指定标准传给 `PdfStandards`，不符合时返回错误，禁止静默降级 |
| PNG | 仅 144、300、600 DPI。每个工作线程的单页画布 ≤ 256 MiB，单边 ≤ 32,768 px，超限拒绝 |
| SVG | 按物理页输出矢量图。PNG 与 SVG 编码并发数为 `min(文件数, clamp(ceil(逻辑核数/2), 2, 6))`，按顺序发布 |

`crates/export/src/engine/output.rs` 在目标目录创建 `NamedTempFile`。覆盖已获确认的目标用 `persist`，否则用 `persist_noclobber`。编码、写入与发布间检查取消标志，取消或失败时清理未发布的临时文件，保留已完成文件。

## Tinymist 进程与语言服务边界

| 阶段 | 规则与实现 |
| --- | --- |
| 打包 | `scripts/build-tinymist.ps1`、`scripts/build-tinymist.sh` 固定 v0.15.14、提交 `6675f020fad3fd9405a172041dbc7b03ee7797e2`。生成的 `tinymist.version` 记录版本、提交与二进制 SHA-256 |
| 解析 | `crates/core/src/lsp/locate.rs` 要求非空 `override_path` 为已有文件的绝对路径，失败即 `Unavailable`。未指定时依次检查应用同目录和相邻 `bin/`。调试与测试可检查 `target/sidecar/`，测试还可指定 `TYPEDITOR_TINYMIST_PATH`。不搜索 `PATH` |
| 启动 | `crates/core/src/lsp/session.rs`、`crates/core/src/lsp/session/rpc.rs` 执行 `Starting → initialize → initialized`，握手限 15 s。核对服务名 `tinymist`，随附版本严格匹配，显式路径允许 0.15.x。协商 UTF-8 或默认 UTF-16，先打开依赖再打开主文件，固定入口后进入 `Ready` |
| 运行 | `crates/core/src/lsp/mod.rs` 的命令队列容量 128，满时立即返回 `LspError::Busy`。查询从创建起限 10 s。`crates/core/src/lsp/request.rs` 的未完成请求析构时取消。`crates/core/src/lsp/session/queries.rs` 在同文件同逻辑方法请求替换、取消或超时时对已发出的未决 ID 发送 `$/cancelRequest` |
| 功能配置 | `session/rpc.rs` 发送 `semanticTokens: "disable"` 与 `lint: {"enabled":false}`。语法着色由编辑器承担 |
| 行内提示 | `inlay_hints` 只请求 `textDocument/inlayHint`。`inferred_type_hints` 独立解析请求范围开头最多 64 KiB，最多为 24 个 `let` 绑定查询 hover 签名。类型查询使用独立取消键，避免打断光标悬停和其他文件 |
| 写入 | `crates/core/src/lsp/decode/workspace.rs` 校验服务端文档版本，将范围转换为半开 UTF-8 字节区间，并计算 `LspFileTextEdit.base_digest`。`crates/app/src/shell/lsp_panel.rs` 重新计算目标内容的 BLAKE3，摘要不符时拒绝应用 |
| 退出与恢复 | 禁用、`Failed` 或 `Unavailable` 时保留文档快照，配置更新或显式重启后重放。`shutdown` 与 `exit` 共用 900 ms 期限。`crates/core/src/lsp/process.rs`、`crates/core/src/lsp/process/windows.rs` 用 Unix 进程组或 Windows Job Object 清理进程树并等待子进程退出 |

语言补全、签名、悬停和重构经 Tinymist。`typst-ide` 的查询范围限于内存 `PagedDocument` 的双向定位与标签分析。`crates/core/src/compiler/ide.rs` 在成功租约上执行 `jump_from_click`、`jump_from_cursor`，按字形簇细化原生 span 命中并枚举重复实例，返回前复核租约。`crates/core/src/compiler/index.rs` 调用 `analyze_labels`。交互接纳条件见[编辑、预览与语言服务](03-editor-preview-and-lsp-ux.md)。
