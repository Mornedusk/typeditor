- **Scope**: 工程输入与 Universe 模板、构建发布、差异预览、内存、工作区搜索、BibTeX、导出与 Tinymist 生命周期。
- **Authoritative Code**: `crates/core/src/{contracts,vfs,compiler,diff,search,bib,lsp}/`、`crates/process/`、`crates/export/src/{engine,latex}/`。
- **Supersedes**: 原设计文档 04 §3–4、05 §1–2、17 核心语言服务生命周期。

# 02 · 工程快照、编译与输出

## VFS 与编辑事务

`crates/core/src/vfs/mod.rs` 的 `Vfs` 为每个入口和配置维护持久根。`Files = rpds::HashTrieMapSync<FileId, Arc<FileVersion>>`，冻结时共享未变节点。写入在 `state` 锁内串行提交。磁盘操作需要双锁时，顺序固定为 `io → state`，磁盘读取在 `state` 锁外完成。`Vfs::apply_edit` 只更新内存，解析延迟到读取 `Source` 时。

`vfs/resources.rs` 通过 `shared_font_store()` 共享系统与嵌入字体。系统发现的字体只有在解析真实路径、确认属于操作系统管理的字体目录后才尝试只读映射。映射失败或来源不受信任时读取自有字节。自定义字体优先，按规范路径和 BLAKE3 指纹区分代次，延迟加载时复核指纹。

`vfs/assets.rs` 按内容摘要复用二进制资源，单工程 LRU 上限 64 MiB，超过 8 MiB 的单文件绕过缓存。冻结版本保留摘要，未命中时重新验证路径、磁盘稳定性和内容。解析 `.typ` 后释放多余的原始字节。

| 操作 | 前置条件与状态变化 |
| --- | --- |
| 提交 `EditTxn` | `crates/core/src/contracts/document.rs` 与 `crates/core/src/vfs/version.rs` 要求 `new_rev > max(base_rev, current)`。正常路径 `base_rev == current`，半开字节区间有序、在界内且两端为 UTF-8 边界。同一批的文件、基线与目标版本一致，区间不重叠，按起点降序应用 |
| 版本缺口 | `base_rev < current` 拒绝。`base_rev > current` 仅能用完整的事务后 `rope_snapshot` 恢复，废弃增量序列。正常路径也可复用已校验事务的完整 Rope |
| 增量解析 | 从最后已解析的 `Source` 重放 `Source::edit`。`MAX_OPS = 64`，删除与插入累计 `MAX_BYTES = 256 KiB`。超限或重放区间失效时，`recover` 逐 Unicode 标量比较公共前后缀，仅替换中间差异。无解析基线才从全文构造 `Source` |
| 别名与代次 | `aliases` 按磁盘真实路径关联多个 `FileId`。别名共享 Rope，独立递增修订并分别解析，以保持 span 的文件身份。`dependencies` 初始含主文件，影响依赖的提交推进 `BuildId` |
| 异步保存 | `crates/core/src/vfs/save.rs` 的 `save_async` 捕获待保存版本并交给后台线程。写入前核对磁盘读取的稳定性、路径与摘要，替换前复核磁盘探测结果。保存期间的新编辑保持未保存状态 |

`crates/core/src/vfs/watch.rs` 通过 `notify` 接收变更，工作线程等待 30 ms 合并事件。待处理路径数加新事件路径数 > 4,096、事件要求重扫、路径为空或监听出错时，转为重扫。目录树通知按项目相对路径过滤 `IGNORED_TREE_DIRS`，涵盖版本库、依赖、虚拟环境、缓存和构建目录。文件树、文件状态与编译依赖分别通知，订阅者先订阅再取样。

文件状态唤醒后，工作台在后台读取 VFS 的已验证干净快照，按 Rope 分块收集旧文本并计算 UTF-8 增量。每个标签页合并重复唤醒，应用前复核工程代次、编辑器身份和两端修订。输入法组字期间等待编辑器通知，缺失或暂不可读的快照由下一次文件状态唤醒重试。成功后原位应用增量，使用文本长度与磁盘摘要更新保存基线，并同步语言服务和引用目录。

磁盘版本与未保存编辑发生冲突时保留本地文本。用户选择重新加载磁盘版本后，后台校验修订并调用 `reload_from_disk`，通过相同的增量路径更新标签页。期间发生的本地编辑仍保留在编辑器中。若编辑事务因磁盘修订抢先而被拒绝，后续增量也不再提交到该磁盘基线。再次显式重载时，若编辑器修订已领先，先提交实际的本地快照，再尝试读取磁盘。

## Typst Universe 模板

`crates/core/src/vfs/universe.rs` 在后台读取 `@preview` 索引。缓存优先读取 `typeditor-preview-index.json`，读取或解析失败时尝试 `preview/index.json`。磁盘与网络索引均限 16 MiB，下载的索引解析成功后通过同目录临时文件原子替换主缓存。每个包选取带模板且版本有效的最高版本，按更新时间降序排列，同一时间按包名排序。

初始化在后台工作线程执行阻塞的磁盘与网络操作。获取包前校验项目名、模板路径、入口路径、`@preview/名称:版本` 和目标目录。包数据目录与缓存目录可分别配置，缺省使用 `typst-kit` 的系统路径。`SystemPackages::obtain` 优先查数据目录，再查缓存，均未命中时从 Universe 下载。数据目录命中即跳过缓存清理，否则在 `obtain` 前仅清理缺少模板目录、缺少入口或入口非普通文件且通过安全复查（拒绝符号链接与非常规条目）的缓存版本目录，保留数据目录。

模板目录与入口均按相对路径解析，跳过 `.` 段，拒绝空路径、空段、`..`、绝对路径和盘符前缀。模板目录可带一个末尾分隔符（`/` 或 `\`）。复制时拒绝源树中的符号链接与 Windows 重解析点，入口须为普通文件。目标须尚未创建或为空目录，且位于模板树之外。文件以独占方式创建，失败时尝试回滚本次创建的条目。调用方须控制源与目标目录，避免并发替换。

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

## 差异预览与独立编译

`Vfs::freeze_latest` 捕获当前构建代次、文件版本根和字体。未发现文件在首次读取时取样，发现和二进制缓存留在冻结世界。`OverlayWorld` 以 `FileId` 覆盖 `source` 和 `file` 的读取，可指定入口，其余查找委托给冻结底座。后台调用 `Compiler::compile_overlay` 返回独立诊断和可选的成功 `PreviewSnapshot`，使用冻结世界的 `BuildId` 和调用方提供的序号。此路径不提交读集、更新正式依赖或发布构建结果，也不写入工程文件和打开的缓冲区。

`crates/app/src/shell/diff.rs` 在同一冻结 VFS 构建上分别覆盖并编译原样的基线和当前源文。手动比较使用首次读取的基线和选定缓冲区快照。AI 比较按文件汇集待审阅的 `.typ` 文本，新建文件的基线侧为空，删除文件的当前侧为空。工程入口两侧均未读取任何比较目标时，以独立入口双侧重试，保留该侧的覆盖项供依赖解析。发布前检查请求代次与 `BuildId`，手动比较还核对缓冲区修订。在途排版可运行至返回。

`typeditor_core::diff::frame_diff` 比较两份排版结果，返回 `FrameDiffPlan`。纵向计划以当前页为基准，按序记录未变区与 `PageBand::Change`。变化区可含旧切片、新切片或两者，旧切片排在新切片之前。纯删除的旧切片保留在相邻未变区的接缝处。增删空白页生成单侧整页高度的变化区，标记为空，仍计入变化数。`side_by_side` 记录并排页对与两侧标记。页码从 1 开始，字形、图像和图形的矩形以各页左上角为原点，单位为点。合并同行标记时，未变字形隔开两侧的变化标记。

Typst 的 `EquationElem`、`TableElem`、`FigureElem` 标签用来识别公式、表格和插图，标签坐标不参与墨迹测量。这些内容的范围取其子 `FrameItem::Group` 经变换和裁剪后的边界与可见排版项边界的并集。Typst 会内联较小的软帧，摊平的分式仍计入分子、分数线和分母的可见边界。摊平后留下的纵向拉伸字形以 OpenType MATH 表中对应变体的纵向步进量确定高度，以数学轴定位中心，无需解析字形轮廓。无标签的页面或分栏流不据此推断为公式、表格或插图。

旧、新 `BandSlice` 分别在各自的物理页内从变化项的纵向范围求闭包，只沿直接且长度为正的纵向重叠传递，容差为 0 pt，仅端点相接或存在正间隙的范围均不吸附。只有相邻的普通段落归属明确、坐标仅经排版平移且仅有字体逻辑边缘重叠时，才查询边界行字形实际墨迹：当上下两行实际墨迹存在空隙或恰好相接（`upper_bottom <= lower_top`）时，在两者中点（相接时即公共边）分割逻辑边缘；若实际墨迹重叠或缺少轮廓度量，则保留原边界。经过显式组变换或相互叠放的文本保留原边界。切片留白最多延至与相邻未变范围之间的中点，并受页界限制。切片可以包含未变内容，切片和并排视图的标记只对应变化项。

页指纹使用固定容量内联遍历栈流式哈希原始页面帧（常规嵌套零堆分配，超出内联槽位时回退至堆上溢出栈）并先剥离相同的首尾页前缀与后缀，仅对变化窗口内的页面执行完整提取；页指纹和变化窗口内的排版项共用 250 ms 的 Myers 搜索时限。批量变化的窗口先对齐对应页内的排版项，两侧仍有相同排版项未匹配时再对齐整个窗口。跨页对齐先排除仅在一侧出现的键，再尝试在线性时间内匹配完整子序列。必要时继续使用 Myers。跨页结果的匹配数达到或超过逐页结果时采用跨页结果，以保留因重分页而移到其他页的未改内容。如果搜索超时使跨页结果的匹配数少于逐页结果，则保留逐页结果。AI 比较以 `SourceHunkRef` 提供文件路径和两侧半开 UTF-8 字节区间。各侧解析排版项的源位置与字形簇，只有同侧、同路径的两个区间内部重叠时才生成链接，空区间或仅端点相接均不匹配。纯插入只匹配当前侧的非空区间，纯删除只匹配基线侧的非空区间。调用位置对应的间接定义改动不生成链接。`BandHunkLink` 给出路径、差异块 ID 和当前侧起始字节。手动比较传入空的差异块列表。

回归测试用冻结 VFS、独立覆盖层与 Typst 自带字体编译两侧，覆盖中文模板和自动折行、公式分支、表格和矩阵单元、SVG 替换与删除、重分页、增删页及空文档。20 pt 分式和 60 pt 求和式验证两侧切片分别包住整个公式，标记仅落在改动的数字或求和上限。段间距为 2.5 pt 的紧凑段落验证字体逻辑边缘重叠时，第二段的实际墨迹仍完整留在未变区。另一个测试复制已编译的页面，比较各含 3,000 页的两份文档，逐页验证 `ABCDE` 改为 `ACE` 后仅有删除标记，且全部 9,000 个保留的 `C` 字形中心均未被删除标记覆盖。运行 `cargo test --locked -p typeditor-core --all-features diff::frame_diff::tests`。求和式基准以自带字体排版并复制两侧页面，3,000 页均修改求和上限。复现命令为 `cargo test --release --locked -p typeditor-core --all-features --lib bench_frame_diff_3000_summations -- --ignored --nocapture`。

### 带修订标记的 PDF

导出时按需调用 `redline`，在隔离覆盖层中生成并编译带标记的源文。编译失败后用 `redline_excerpt_fallback` 重试一次，以转义摘录呈现变化并保留当前正文。预检与提交绑定发起导出时的可见对照覆盖层身份及其派生的带标记快照。退出或更换对照后须重新发起导出。

`redline` 按 Typst 语法划块，匹配时统一 CRLF 与 LF。结构一致的正文按词和 Unicode 字素簇标记增删并保留强制换行。公式替换在原位先标旧式再标新式，独立公式仅当前侧参与编号。结构变更或含嵌入代码、未知名称及被显式覆盖的内置名称的旧公式使用转义摘录。遇到可覆盖数学名称的通配导入时，经过检查的旧公式在导入前绑定所需的内置名称。拼接后重解析并核对标签及其所指结构，原位拼接不安全时改用摘录，摘录仍不安全时保留当前源文。块级与行内 Myers 匹配共用 500 ms 搜索时限。

## 内存反馈与后台回收

[全局预算](01-architecture-and-baselines.md)列出物理 RAM 对应的水位。`compiler/memory.rs` 在工程打开、编译结束、语言服务 PID 变化或收到回收请求时，采样主进程与已注册 Tinymist 的 RSS 及主机可用内存。仅在确认压力或等待恢复时定时复核。预览预算为 `min(配置值, max(192 MiB, 可用内存 / 2))`，按整 MiB 向下取整。

| 压力 | 进入与恢复 | `MemoryStatus` 准入策略及 `typst::comemo::evict` |
| --- | --- | --- |
| `Normal` | 初始状态。RSS 连续 10 s 低于 `normal` 可直接恢复 | 编译结束后 `evict(10)`，RSS ≥ `soft` 时改为 `evict(2)`，空闲向上越过软阈值时也执行一次 |
| `Warning` | 连续两次采样 ≥ `warning`，或从临界状态连续 10 s 低于 `recover` 且尚未恢复正常 | 预览上限 192 MiB，禁用缩略图，VFS 二进制缓存裁至 16 MiB。编译结束后 `evict(1)`，空闲进入时也执行 |
| `Critical` | 单次采样 ≥ `critical` 即进入，再次处于临界水位暂停普通构建，`Refresh` 可强制执行 | 延续警告限制，禁止预取与导出，清空 VFS 二进制缓存。进入时和编译结束后 `evict(0)` |

预览缩放或改变有效密度后等待队列排空，PNG 与 SVG 导出等待编码线程全部退出，再请求 `request_comemo_evict(1)`。编辑器每 32 次实际公式微编译请求 `request_comemo_evict(2)`，含失败与重试。`compiler/process.rs` 按最小年龄合并请求，交由维护线程执行。

`crates/core/src/compiler/retire.rs` 与维护线程持有已替换发布、文档、索引及冻结世界的引用。仍有待回收对象时至多等待 100 ms 再检查，外部租约释放后在后台析构。最后一个工程关闭且 Typst 引用排空时 `evict(0)`。

## 工作区搜索与替换

1. `crates/core/src/search/mod.rs`、`crates/core/src/search/files.rs` 按路径归并工作台传入的未保存缓冲区，再用 `ignore::WalkParallel` 遍历未覆盖的磁盘文件。两类输入遵守同一组路径过滤。`crates/core/src/search/pattern.rs` 以 `grep-searcher` 扫描，结果保存 UTF-8 范围和完整内容的 BLAKE3 摘要。
2. `crates/core/src/search/replace.rs` 对用户选定范围重新匹配。正则替换支持编号、命名与带括号的捕获引用及 `$$` 转义。展开后按 Preserve Case 迁移全大写、全小写或首字母大写，混合及无大小写文本保持展开结果。
3. 校验根目录、重复路径、内容摘要和选中范围。打开文件通过 `updated_overlays` 返回，未打开文件先暂存，逐个改名前再校验路径及摘要后 `persist`。原子性限于单个文件，后续失败不会撤销已经提交的文件。

## BibTeX 解析、编辑与精简导出

`crates/core/src/bib/parse.rs` 按源顺序记录条目、引用键、字段、字段值与定义的半开 UTF-8 字节区间。原始值保留定界符和拼接语法，展示值折叠空白。重复键保留并附诊断，解析遇到错误后尝试从后续指令恢复。

`crates/core/src/bib/edit.rs` 将新增、修改、删除、重排和标签变更表示为 `TextPatch`，即一个字节区间及其替换文本。使用已解析文档的编辑先核对源文本摘要。补丁复用原文片段，保留未编辑内容的拼写与格式。

`crates/core/src/bib/query.rs` 的精简导出重解析源文本，按原顺序输出引用键集合命中的条目以及全部已解析的 `@string` 和 `@preamble` 定义。可选剥除预设的私有字段，保留其余字段原文；剥除路径同时将圆括号条目定界符规范化为花括号并确保引用键后的逗号存在（即使无剩余字段），以兼容 Typst。`BibSidecar` 以 `/` 分隔的相对路径为键，将每个文献文件的置顶引用键编解码为独立 JSON，由调用方负责存储。

## 导出引擎

`crates/export/src/engine/mod.rs` 的进程级 `ACTIVE: AtomicBool` 由分页和 LaTeX 导出共用，并行提交立即返回 `Busy`，工作线程在报告结果前释放名额。预检列出计划路径和既有冲突，提交时在后台重查，写入前要求确认的路径集合与当时的冲突集合完全一致。预检不占用名额或预留目标。

分页导出要求成功快照。`ExportVersion::Current` 必须匹配快照 ID 与序号。`ConfirmedPrevious` 须显式确认同一 epoch 的旧快照，要求请求代次 ≥ 确认代次、请求序号 > 确认序号，核对确认 ID、序号、页数和 `compiled_at_unix_ms`，时间必须为正且不晚于当前时间。

| 输出 | 约束 |
| --- | --- |
| PDF | `crates/app/src/shell/export.rs` 提供 PDF 1.7、PDF/A-2b、PDF/A-3b。`crates/export/src/engine/encode.rs` 将指定标准传给 `PdfStandards`，不符合时返回错误，禁止静默降级 |
| PNG | 仅 144、300、600 DPI。每个工作线程的单页画布 ≤ 256 MiB，单边 ≤ 32,768 px，超限拒绝 |
| SVG | 按物理页输出矢量图。PNG 与 SVG 编码并发数为 `min(文件数, clamp(ceil(逻辑核数/2), 2, 6))`，按顺序发布 |

`crates/export/src/engine/output.rs` 在目标目录暂存并同步文件，再以 `persist` 替换仍存在且获准覆盖的目标，其余用 `persist_noclobber` 发布。覆盖授权绑定路径，路径与文件检查无法锁定外部进程的并发修改。取消在阶段交界及分块写入时检查，在途的 Typst 编码或 `tylax` 转换可运行至返回。发布以单文件为原子单位，取消或失败会清理未发布的临时文件，已发布文件及已创建目录保留。

### LaTeX 源码导出

`crates/export/src/latex/` 通过 `tylax` 静态转换 `LatexExportRequest.main_source`，支持完整文档或片段。工作台优先捕获主文件的打开缓冲区，包括未保存编辑，否则从 VFS 读取主文件。转换范围限于该主文件，不执行 Typst，也不展开 `include`、`import` 或动态表达式。

可选打包仅解析主文件中 `image` 与 `bibliography` 的字面量路径，以主文件所在目录为基准解析，并约束在工程根下。图像按工程相对路径复制，多个 `.bib` 合为与 `.tex` 同目录的 `<stem>-slim.bib`。引用键由请求显式提供或从主文件静态提取，精简库仅保留命中条目和定义。解析诊断与跨库重复的引用键会阻止导出。规范化的工程相对路径用于查找未保存 `.bib` 文本和资源字节覆盖，覆盖优先于磁盘。

路径检查拒绝越界、链接、Windows 重解析点及输入输出重合或目标冲突，重合检测包括硬链接。工作线程在写入前复核路径，先发布依赖，再发布 `.tex`。

## Tinymist 进程与语言服务边界

| 阶段 | 规则与实现 |
| --- | --- |
| 打包 | `scripts/build-tinymist.ps1`、`scripts/build-tinymist.sh` 固定 v0.15.14、提交 `6675f020fad3fd9405a172041dbc7b03ee7797e2`。生成的 `tinymist.version` 记录版本、提交与二进制 SHA-256 |
| 解析 | `crates/core/src/lsp/locate.rs` 要求非空 `override_path` 为已有文件的绝对路径，失败即 `Unavailable`。未指定时依次检查应用同目录和相邻 `bin/`。调试与测试可检查 `target/sidecar/`，测试还可指定 `TYPEDITOR_TINYMIST_PATH`。不搜索 `PATH` |
| 启动 | `crates/core/src/lsp/session.rs`、`crates/core/src/lsp/session/rpc.rs` 执行 `Starting → initialize → initialized`，握手限 15 s。核对服务名 `tinymist`，随附版本严格匹配，显式路径允许 0.15.x。优先协商 UTF-8，默认 UTF-16，先打开依赖再打开主文件，固定入口后进入 `Ready` |
| 运行 | `crates/core/src/lsp/mod.rs` 的命令队列容量 128，满时立即返回 `LspError::Busy`。查询从创建起限 10 s。`crates/core/src/lsp/request.rs` 的未完成请求析构时取消。`crates/core/src/lsp/session/queries.rs` 在同文件同逻辑方法请求替换、取消或超时时对已发出的未决 ID 发送 `$/cancelRequest` |
| 文本同步 | `session/sync.rs` 遵循服务端 `textDocumentSync`。增量模式以先前发送的 Rope 为基准，按 UTF-8 字符边界剔除公共前后缀。区间端点无法转换为合法编码位置（包括落在 CRLF 中间）、从首行开始的变更切换了首个换行符格式，或区间开销大于省下的文本时，本次回退到全文快照。全文模式发送完整快照，禁用模式跳过变更通知 |
| 功能配置 | `session/rpc.rs` 发送 `semanticTokens: "disable"` 与 `lint: {"enabled":false}`。语法着色由编辑器承担 |
| 行内提示 | `inlay_hints` 只请求 `textDocument/inlayHint`。`inferred_type_hints` 独立解析请求范围开头最多 64 KiB，最多为 24 个 `let` 绑定查询 hover 签名。类型查询使用独立取消键，避免打断光标悬停和其他文件 |
| 写入 | `crates/core/src/lsp/decode/workspace.rs` 校验服务端文档版本，将范围转换为半开 UTF-8 字节区间，并计算 `LspFileTextEdit.base_digest`。`crates/app/src/shell/lsp/workspace_edit.rs` 重新计算目标内容的 BLAKE3，由 `check_base_digest` 在已提供的基线摘要不符时拒绝应用 |
| 退出与恢复 | 禁用、`Failed` 或 `Unavailable` 时保留文档快照，配置更新或显式重启后重放。`shutdown` 与 `exit` 共用 900 ms 期限。`crates/core/src/lsp/process.rs` 的 `spawn` 委托给 `crates/process/` 的 `ProcessTree`，后者持有 Unix 进程组或 Windows Job Object，析构时清理进程树并等待直接子进程退出 |

语言补全、签名、悬停和重构经 Tinymist。`compiler/ide.rs` 在成功租约上优先调用 `typst-ide`，按字形簇细化命中。正向定位无原生命中时才通过 `OnceLock` 构建并复用 `SyncMap`，反向回退只查点击页。返回前复核租约。交互接纳条件见[编辑、预览与语言服务](03-editor-preview-and-lsp-ux.md)。
