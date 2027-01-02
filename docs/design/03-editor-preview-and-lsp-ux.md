- **Scope**: 编辑投影、BibTeX 源码编辑、公式与语义替换、预览画布、双向同步及语言服务浮层。
- **Authoritative Code**: `crates/editor/src/view/`、`crates/preview/src/layout/`、`crates/preview/src/canvas/`、`crates/app/src/shell/navigation.rs`。
- **Supersedes**: 原设计文档 02、05 §3–4、09、17 §1–6。

# 03 · 编辑、预览与语言服务交互

## 文本与投影

已提交的 Rope 是编辑坐标基准。语法样式、折叠、替换原子、提示和输入法预编辑只改变投影。命中测试必须能回到源文件的 UTF-8 字节位置。例如，自动配对后的行内公式为 `$|$`，竖线表示插入点。

| 机制 | 不变量与实现 |
| --- | --- |
| 行索引 | `crates/editor/src/view/projection/tree.rs` 的 `RowTree` 是以逻辑行为隐式键、SplitMix64 生成优先级的 treap。节点聚合行数、字节数、视觉行数、`f64` 高度和最大宽度。未测量区间只占一个节点，已测量节点不持有字形或图像。`RowTree::edit` 通过分裂、拼接和合并更新受影响区间，树操作期望 `O(log N)`，重排成本另计 |
| 行号与换行 | `crates/editor/src/view/projection/shape.rs` 以总行数十进制位数 `digits.max(4)` 和实测数字宽度计算行号栏。`crates/editor/src/view/projection.rs` 在宽度变化时保留旧行高估计和首个可见锚点，重测视口。正常输入与行号位数变化不调用 `tree.reset()`。整体失效、树与文本计数失配、字体或设备缩放变化可重建 |
| 塑形复用 | `Shaper` 复用按字体、字号与设备缩放解析的 `FontMetrics`。`replacements_epoch` 仅在替换内容变化时触发投影重建。行内提示按字节有序，`HintCursor` 用二分定位后顺序切片，可见范围成本 `O(log H + K_visible)` |
| 编辑提交 | `crates/editor/src/view/buffer.rs` 的 `EditShift` 根据删除区间、插入字节数、未变间隙和撤销方向原位移动语法跨度、折叠、配对、诊断及查找命中。`crates/editor/src/view/analysis.rs` 同步移动提示和原子，剔除失效项。替换 Rope、推进修订后发出 `EditorEvent::Committed` |
| 配对 | `crates/editor/src/view/autopair.rs` 按 Typst 语法模式、转义及注释、字符串、原始文本上下文处理 `$$`、`()`、`[]`、`{}`、`""`。输入开符可包围选区。解析滞后时最多回看 4,096 B，非对称闭符需有匹配开符才能跳过 |
| 输入法 | `crates/editor/src/view/input.rs` 与 `crates/editor/src/view/buffer.rs` 在 GPUI UTF-16 范围与 UTF-8 字节间转换。每次预编辑从已提交文本构造临时投影，跟随标记范围更新光标和候选窗定位。合成中抑制补全和提示请求，取消恢复原投影，提交才进入历史 |
| 回归条件 | `crates/editor/src/view/projection/typing.rs` 在文档中部的多段自动换行中文上检查输入和合成，要求滚动偏移变化绝对值 < 0.5 px 且树重置次数不增加 |

已应用修订的删除审阅行按字素簇边界换行，仅含非空白删除字形的可见视觉行绘制红色删除线。可用宽度或字体变化时，旧测量失效。同一源码组的删除基线合计 ≤ 16 KiB 时，精确测量全部删除行。超过此范围时，索引逻辑行起点并稀疏记录续行数，对占主要篇幅的长行取一次有界样本估算高度，再对有界的可见窗口及前后缓冲区精确换行。首次跳到内容不均匀的超长行内部时，先估算字节锚点，再从该位置测量窗口。

### 本地与工作区历史

`crates/editor/src/view/buffer.rs` 的 `History` 新建记录时清空重做栈，撤销队列从最早记录起裁剪至 512 项和 8 MiB，保留最后一项。`Entry::Local` 记录文本差异和前后选区。`Entry::Workspace(u64)` 为跨文件事务屏障，编辑器不能独自越过该项。

1. 遇到屏障发出 `WorkspaceHistoryRequest`，`crates/app/src/shell/lsp/mod.rs` 核对工作区栈顶事务，按撤销或重做发起回放。同目录的 `workspace_edit.rs` 核对目标文件，暂存时验证打开缓冲区和未打开文件的基线摘要。工作区历史保存各文件前后摘要及 UTF-8 差量，剔除未改动的前后缀。撤销与重做移动同一记录，最多保留 32 项、8 MiB。
2. `EditorView::apply_workspace_edits` 先检查重复视图、合成状态、版本上限及 UTF-8 边界，准备所有新 Rope。全部成功后才在同一轮提交并移动匹配的历史屏障。打开缓冲区成组提交。未打开文件预先暂存新内容及备份，逐文件复核路径和内容后改名发布。事务失败时，`DiskEdit` 仅在磁盘仍等于本次写入内容时尝试恢复备份。

### BibTeX 源码与条目

`.bib` 标签始终持有纯文本 `EditorView`。首次进入条目视图时，工作台为同一缓冲区创建 `BibManagerView`，在后台解析源码快照，按修订和重载代际接纳结果。新增、编辑、删除、改标签和重排由 `crates/core/src/bib/` 的 `patch_*` 生成 UTF-8 字节范围与替换文本。管理器校验快照后交给编辑器提交，两种视图共用撤销、重做与保存。源码编辑、撤销或重做后，条目视图从新快照同步。标签写入 BibTeX 的 `keywords` 字段。视图切换与操作入口见[工作台参考文献条目视图](06-workbench-shell-and-controls.md#参考文献条目视图)。

### 图片导入与智能粘贴

从系统文件管理器或项目侧栏拖入图片时，`drop_preview.rs` 将指针映射到编辑器的插入位置，带标签的落点在两个轴向上以阻尼动画跟随目标。启用减少动态效果时直接定位，实际插入位置取放下时的命中点。剪贴板图片文件路径优先于图像数据，粘贴使用当前选区或光标位置。

项目内的 PNG、JPG、JPEG、WebP、GIF、SVG 图片直接引用现有文件。项目内外的 BMP、TIF、TIFF 文件都转为 PNG，扩展名不区分大小写，原文件保留。拖入的图片路径若解析到项目内的其他文件，按目标扩展名决定引用、转换或拒绝。转换后的 PNG、其他受支持的外部图片和剪贴板图像数据归档到项目根目录的 `assets/`，名称冲突时另取可用名称。剪贴板中的 BMP、TIFF、ICO、PNM 图像数据也转为 PNG。导入成功后插入 `#figure`，光标落在首个题注内，一次撤销恢复插入前的文本与选区。

在 Typst 缓冲区（含未命名文档，扩展名不区分大小写），`Ctrl/Cmd+V` 的公式转换限于完整的 `$$…$$`、`\[…\]`、`\(…\)` 和首尾配对的受支持 LaTeX 公式环境。单美元定界公式和裸公式即使在数学模式内也原样粘贴，按 `Ctrl/Cmd+Alt+V` 可显式转换。显式转换在数学模式内仅插入公式内容，遇到输入法组词、无可转换文本或非 Typst 文件时不修改文档。普通粘贴仍将矩形制表符表格或带分隔行的 Markdown 表格转为 Typst 表格，首行写入 `table.header`。非 Typst 文件的普通粘贴和 `Ctrl/Cmd+Shift+V` 均原样插入文本。

## 三层公式与语义替换

`crates/editor/src/view/analysis.rs` 的 `analysis_range` 将可见字节区间按 4,096 B 块向外对齐并各扩一块，再与可见行上下各 10 行的范围相交，修正为 UTF-8 边界。增量语法分析与公式微编译各自只允许一个在途任务，后台优先处理靠近视口的候选。

| 层 | 输入、验证与降级 |
| --- | --- |
| 公式微编译 | `crates/editor/src/view/math.rs` 拒绝空公式和超过 8,192 B 的公式。`crates/editor/src/view/math/prelude.rs` 由公式反查词法作用域内的声明，按源顺序重放，预算 16 KiB、256 条声明、深度 48。行内公式两侧各置一个 1 pt × 1 pt 基线探针。微编译完成后复核环境身份和依赖读集，失败则不发布新图 |
| 语义标签 | `crates/editor/src/view/semantic.rs` 的 `SemanticLabelTable` 按成功快照的 `(BuildId, sequence)` 单调更新引用、引文和脚注。相同源码对应不同标签时标为歧义，禁止仅凭拼写恢复。表不持有整份文档 |
| 已验证原子 | `crates/editor/src/view/analysis.rs` 的 `AtomStore` 删除与编辑重叠的原子并平移后续区间。`merge_verified` 仅保留仍在窗口、与新结果不重叠且源码内容哈希一致的旧原子。语法完整时还须匹配候选。解析暂时不完整时允许复用经验证的原子，失去最后一个显示引用的图像经 `cx.drop_image` 释放 |

### 公式绘制与缓存

| 环节 | 约束 |
| --- | --- |
| 测量与输出 | `crates/editor/src/view/vector.rs` 先生成命中几何和绘制列表。边界向外对齐物理像素，留出抗锯齿边缘。去除行内探针后，以 `K = 96/72`、`p = K × scale` 调用 `typst-render`。宽高各 ≤ 4,096 px 且面积 ≤ 4,194,304 px² 时使用透明光栅图，超限保留含 `Drawing::Path` 的 GPU 矢量绘制列表 |
| 字重与上传 | 像素转换为直通 Alpha 的 BGRA。无嵌入图像时用 256 级覆盖率表增强笔画，深色前景 γ = 0.84，浅色前景 γ = 0.76。图像原点吸附到物理像素。每帧新上传受 16 MiB 和 2.5 ms 双重准入限制 |
| LRU | `crates/editor/src/view/math/cache.rs` 的 BLAKE3 键包含环境身份、前置声明、公式、量化字号、前景色、行间模式与 `scale.to_bits()`。命中须再次验证依赖。最多 256 项、7.5 MiB，已借出的项固定，无法容纳时只返回结果 |
| 独立片段 | `crates/editor/src/view/math_service.rs` 的 `MathSnippetCompiler` 独立处理 Typst 与 LaTeX。去除外层定界符后，Typst 表达式拒绝内嵌 `$` 或 `#`。LaTeX 在 MiTeX 转换前限制花括号及环境嵌套深度各 ≤ 48，转换后检查长度、数学 AST 和每处代码插值。`safe_call` 仅允许指定文本样式调用与受限 `math.equation` 参数形式 |

`crates/editor/src/view/minimap.rs` 以 64 行为块，按可见范围加 4 块余量申请，最多 24 块。窗格宽度 < 520 px 时隐藏。布局键未变时复用行布局，每帧最多冷上传 2 块。活动页可保留旧块直到新图就绪。离开文本标签时 `EditorView::set_active(false, cx)` 重置缓存、释放图集条目并拒绝迟到的结果，返回时按当前视口重建。各标签共享字形缓存，缩略图栏和公式使用 `shared_font_store()`。

## 预览几何与像素身份

`crates/core/src/contracts/pages.rs` 的 `PageIndex` 累加各页点高得到 `f64` 前缀和。`crates/preview/src/layout/geometry.rs` 的 `LayoutIndex` 另建双页前缀和，相邻两页以较高页为行高。索引构建 `O(N)`，二分定位首行后枚举相交页，查询 `O(log N + visible)`。`crates/theme/src/tokens/mod.rs` 的 `spread_min_width = 864 px` 对应 `crates/preview/src/canvas/navigation.rs` 的模式选择，宽度不足时使用连续单页，达到阈值才采用用户选择的模式。

| 环节 | 规则与代码 |
| --- | --- |
| 内容身份 | `crates/preview/src/layout/digest.rs` 以 BLAKE3 对页面绘制内容及纸张模式建立页面摘要（PageDigest，代码中为 32 字节的 `Digest`）。`crates/preview/src/contracts/mod.rs` 的 `RasterKey` 仅含 `page_digest`、`dpi_bucket`、`tile_rect`。滚动、拖动、构建和视口版本不参与像素身份 |
| 显示与采样 | 纸面绘制与反向点击共用设备像素对齐边界。显示密度 `p = (zoom × 96/72 × window_scale) as f32` 直接用于正文整页与分块，纸面尺寸按 `p` 取整。`dpi_bucket` 按 `round(4 × log₂(p))` 量化，作为密度元数据。缓存查找使用已规划的物理尺寸，正文底图按实际像素尺寸比较。正文像素摘要包含 `typeditor/native/v1`、纸张模式对应的内容摘要及 `p` 的 IEEE 位模式，缩略图另按输出尺寸查找 |
| 光栅后端 | `layout/raster/frame.rs` 逐项遍历 Typst 帧，分带绘制路径和裁剪蒙版，并检查取消。`stroke.rs` 分段处理细线、扩展宽描边，合并宽描边轮廓后统一填充，虚线按原始路径长度定位。轴对齐的纯色实线与无描边细长纯色矩形在厚度 ≤ 1 设备像素时将中心对齐像素中心，厚度 > 1 且 ≤ 2 时将一侧对齐整数像素边界。对齐时先在共享的 `f64` 页面设备坐标中取整，再减去分块绘制区域的整数原点。`resample.rs` 逐行重采样位图并检查取消。`TypstCpuBackend` 输出非预乘 BGRA |
| 整页与分块 | 整页 BGRA ≤ 32 MiB 且单边 ≤ 4,096 px 时先规划整页，超限则按纸面原点对齐的 1,024 px 网格分块，正文密度仍为 `p`。分块向纸面内的相邻区域各扩展最多 8 个设备像素，暂存预算计入扩展画布，只返回请求范围。绘制预检因暂存超限时，先裁切嵌入位图再复检。可见块累计费用逼近缓存上限时改用细网格，确定性失败时逐步细分至 128 px。无效尺寸无法规划，取消的结果丢弃。失败记录有容量上限，确定性失败按键阻止同一构建内重复排队，捕获 panic 后只在当前视口代际阻止重试 |
| 并发与优先级 | `layout/scheduler.rs` 以独立线程池隔离快道（文字、公式、驻留整页缩图、所需密度的 PDF 图像全部命中缓存的页面）和慢道（冷绘含 PDF 的页面）。两道合计默认准入 `clamp(ceil(逻辑核数/2), 2, 6)`，慢道最多 3 项，给快道留出 64 MiB 暂存，总暂存 ≤ 256 MiB。可见需求按 LIFO 入栈，最多 64 项，跳过已满的通道。在途和就绪任务合计上限 8 |

### 字形采样与混合

- `layout/raster/glyph_cache.rs` 为无描边、等比无斜切、字号不超过 96 ppem 的纯色轮廓字形缓存字形覆盖率位图，字形缓存的 16 MiB 预算分为覆盖率位图 12.5 MiB、栅格变换前的轮廓路径 0.5 MiB、字体样式映射 1 MiB、提示实例 2 MiB。同一轮廓路径可供四个 X 相位复用。字号量化到四分之一 ppem，X 原点量化到四个四分之一像素相位，Y 基线单独取最近的整数设备像素，半像素向正方向取整。`frame.rs` 在共享的 `f64` 页面设备坐标中量化 X 和 Y，再减去分块绘制区域的整数原点。沿用 Typst 排版的字形偏移和原始推进量，提示不改变横向字距。Skrifa 使用排版字体的变体坐标，在量化前的字号低于 48 ppem 时尝试 Light 自动提示。位图未命中且需要提示时，按字体实例及量化字号跨字形序列复用 `Arc<HintingInstance>`。仅在命令和点位拓扑吻合时采用提示后的 Y 坐标。提示不可用时使用未经提示的轮廓，字形位图路径不适用或生成失败时走原轮廓绘制，有字形帧的字形仍按帧绘制。不透明正文页冷绘遇到批量未命中字形时，`frame.rs` 通过既有 `rayon` 池对有界样本并行预热提示与覆盖率掩码，复用同一字形管线并保持原绘制合成顺序。
- 正文已知为不透明纯色纸张且文字不透明时，字形横向以三倍采样生成 RGB 覆盖率，按 `[1, 9, 10, 9, 1] / 30` 做五抽头 FIR 滤波。`frame/ink.rs` 在线性光下混合并编码回 sRGB。LCD 覆盖率增强以一减去未覆盖比例的幂为目标，纯黑文字取四次方，其余文字取平方。增强随字号减弱，量化字号达到 48 ppem 时回到原覆盖率。零覆盖和全覆盖保持原值。各 LCD 通道以同像素三通道平均覆盖率的结果为中心，限制在 ±4 个 8 位 sRGB 级。缩略图冷绘、透明或非纯色纸张、半透明文字用灰度覆盖率。LCD 像素遇到未完全不透明的底色或部分裁剪时，取三通道平均覆盖率走灰度混合。灰度按文字 Alpha、覆盖率与裁剪遮罩计算有效 Alpha，再做源覆盖合成。

### 缩放、缩略图与唤醒

- 窗格调整、适配缩放与缩放手势立即更新纸面；`Navigation::resize` 在已处于文首顶部（`scroll_y <= 0.5`）时保持 `scroll_y = 0`，避免宽屏或侧栏/抽屉开合把第 1 页顶部推离视口。如果已有可用正文图，交互期间可将它临时缩放至当前纸面。可见区已被热纹理完整覆盖或已有可用整页底图时，推迟该页的新密度任务。缩略图栏开合过渡、正文滚动条拖动及缩放保持期间暂停正文预热，到释放、手势结束或相应过渡结束后恢复。密度变化的保持窗口为 50 ms。快速滚动或拖动时取消过期任务，冷 PDF 正文等停止移动 50 ms 或释放后准入，未由旧图覆盖的快道任务可先按当前 `p` 处理。交互结束按最终 `p` 请求正文，纹理像素与设备像素 1∶1 对应。
- 正文底图取驻留正文整页、较粗分块或上次绘制的正文覆盖。优先复用热图和匹配当前内容的图，再按缩放代价排序。令 `s = min(位图宽/显示宽, 位图高/显示高)`，分块按其完整页面尺寸计算，缩小时的代价为 `ln(s)`，放大时为 `-2 ln(s)`。底图按缺口裁切，新覆盖绘制成功后再退役旧覆盖。请求排空后仍缺精确覆盖时，工具栏显示低分辨率状态。无可用覆盖时显示纸张底色。
- 手动设为单工作线程时，优先级更高的前台快道任务（如新目标正文页）可取消仍可见的慢道任务，直接在独立快道启动，无需等待冷 PDF 调用返回。慢道退出前仍计入在途数和暂存、缓存预算，期间只准入一个前台快道任务。退出后按当前需求重排仍可见的页。
- 正文可见页优先，随后从栏中心向外调度 `ThumbnailVisible`。前台空闲后以可见区为锚点，顺滚动方向优先、两侧交替，逐页串行预热正文，最多预测 64 页。每次完成后重查视口和预算，锚点变化即终止旧链，含新图的总费用不得超过目标预算的 70%。超大分块页只预测相邻区域。最后才调度 `ThumbnailWarm`。≤ 128 页时即使栏关闭也从当前页向外预热全部缩略图。更长文档仅在开栏时沿滚动方向多取 24 页，反向多取 8 页。换版时先取新缩略图或可复用整页，未就绪时沿用同页已绘制的驻留图。正文只使用正文纹理补位。
- 缩略图栏将 88 × 114 逻辑 px 的框换算为取整后的设备像素尺寸，再按页比例为请求和绘制计算相同的整数宽高，绘制原点也对齐设备像素。未指定目标框时长边为 320 px。`layout/raster/thumbnail.rs` 优先对长边至少为目标两倍的驻留整页做面积缩小，含 PDF 的整页来源还须达到 640 px。冷绘用三倍长边的中间图。含 PDF 时以目标长边与 320 px 的较大值为基数，依次尝试三倍、两倍和一倍，再缩至目标尺寸。栏宽 120 逻辑 px，行距 146 逻辑 px。页码塑形按页号和选中态复用。溢出时给右侧独立于正文的滚动条留 10 逻辑 px，缩略图与页码在剩余区域居中。
- 直通 BGRA 转换在 `alpha == 255` 时仅交换红蓝通道，每 4,096 个像素检查取消。索引进展与光栅完成通过事件唤醒，快速滚动冷却及缩放保持期按时唤醒，空闲时停止逐帧轮询。

### 缓存、提升与退役

每个预览引擎的正文和缩略图共享 `PdfAssetCache`。缓存键包含 PDF 内容、页号、资源长边档位。资源尺寸同时考虑目标两轴，取能覆盖目标的档位，并在允许范围内按 PDF 原尺寸约 3.2 样本/点增加采样。档位为 1,024、1,600、2,048、2,560、3,072、3,584、4,096 px，较高档驻留图可满足较低档请求。轴对齐且两轴为正向缩放的 PDF 先在共享的 `f64` 页面设备坐标中对两端取整，然后从绘制位置减去分块绘制区域的整数原点。当纹理尺寸与取整后的目标尺寸一致时，只做整数平移并以最近邻逐像素绘制。其他情况沿用原变换并按纹理尺寸缩放，默认双线性采样，显式指定像素化时用最近邻。有效预算取原始预算与压力上限的较小值，Normal 为 128 MiB，Warning 为 32 MiB 并禁用缩略图，Critical 为 0 B 并停用预取。非零预算下调时按 LRU 缩容并清理失效文档弱引用。零预算的渲染结果仅返回请求方。

同项目换版继续复用缓存。切换项目、关闭项目、销毁引擎或降到 Critical 时使旧缓存代际失效，拒绝旧代重新写入。切换和关闭项目先取消旧任务。独立通道收到通知后释放各自的 `hayro::RenderCache`，清空或缩容移出的位图引用由后台线程释放。

`crates/preview/src/layout/cache.rs` 的加权 LRU 采用[全局预算](01-architecture-and-baselines.md)中的 192–2,048 MiB 范围，默认值见[工作台设置](06-workbench-shell-and-controls.md#分层设置)。每张图只计一次，费用取 CPU 像素加 1,024 B 元数据与 GPU 按 256 B 对齐行跨度所需字节两者的较大值。`reserved + ready + resident_effective + retiring ≤ budget`，缩略图账目上限为 `min(max(64 MiB, 15% × budget), budget / 3, 256 MiB)`。缩容期间暂停新准入，待回收完成再降低生效预算。

1. 工作线程执行前预留费用，完成后进入 `ready`。`canvas/images.rs` 的 `Images::promote` 检查 `BuildId`、`ViewEpoch` 和尺寸。每帧提升预算 8 MiB，首张图可单独占用最多 32 MiB。超过 2 MiB 的图像按整行分带上传，每带最多 512 行且不超过 2 MiB，从可见带开始。带间检查累计冷上传耗时，达到 1,200 µs 后推迟其余冷上传，继续绘制已热图像。
2. `canvas/viewport.rs` 在窗口整数设备坐标上放置纸面、分块、裁切区域和上传带。相邻区域的共同边从同一整数坐标计算，再换算回逻辑坐标。临时缩放时按源图与目标的整像素尺寸映射边界。跨构建固定仍可绘制的旧覆盖，新纹理上传完成后才替换相应区域。
3. 所有页面绘制结束后核对共享引用。`RETIRE_BATCH = 4`，在 GPUI 线程分批调用 `cx.drop_image`，后台释放 `RenderImage` 像素缓冲。下一帧经 `ack_retired` 确认后才从 `retiring` 扣费。缩放结束且工作排空后，通过编译器维护线程回收纹理缓存。

### 静默预览

`crates/preview/src/canvas/mod.rs`、`crates/preview/src/canvas/toolbar.rs`、`crates/preview/src/canvas/viewport.rs` 按已有页数与编译状态独立决定纸面和提示。

| 状态 | 呈现 |
| --- | --- |
| `total > 0`，正在构建或最新构建失败 | 保留有效页，亮度 100%，允许滚动与缩放。失败不叠加错误横幅或遮罩，诊断留在编辑器与工作台 |
| 持续等待构建 | 等待 800 ms 后显示进度条。暂停或延迟编译时不显示该进度 |
| `total == 0` 且失败 | 显示失败卡片、错误数及可用的诊断信息 |
| 暂停或尚未启动 | 内存暂停使用独立提示，已有页面继续交互。延迟编译且无页面、无失败时显示启动提示 |

## 双向同步

| 意图 | 接纳条件与反馈 |
| --- | --- |
| 光标稳定 | `crates/editor/src/view/buffer.rs` 等待 120 ms，并在光标序列有效且未合成时发出 `CursorSettled`。`crates/app/src/shell/session.rs` 按 `from_click` 区分点击与自动跟随。程序触发的选区变动不回发跟随请求 |
| 输入与方向键 | `crates/app/src/shell/navigation.rs` 在后台查询当前成功快照。回到前台复核导航序号、构建及发布序号、文件、修订、光标与合成状态。`ClickOnly` 拒绝自动跟随。`Following` 通过 `Destination::Follow` 静默移动，不触发高亮 |
| 编辑区点击、F4、大纲 | 显式跳转使用 `PreviewCommand::Beacon`。`crates/app/src/shell/dialogs/shortcuts.rs` 绑定 F4。`crates/core/src/compiler/index.rs` 的 `outline_positions` 以实例 ID 保存编译坐标，`crates/sidebar/src/panels/outline.rs` 优先使用该坐标，只有页码可用时才以 `(0, 0)` 定位页首 |
| 预览反馈 | `crates/preview/src/canvas/beacon.rs` 在后台仅遍历目标页，按字形基线、变换与分栏范围解析行边界，复核目标及快照序号。`crates/preview/src/canvas/navigation.rs` 在首次显示匹配页时启动朱红色 `jump_beacon`，持续 950 ms |
| 预览点击 | `crates/preview/src/canvas/mod.rs` 将点击转换为稳定的页码与页内坐标，核对指针下最上层已绘制图块的视觉摘要。当前成功发布的原生或缩放像素、摘要相同的保留像素可立即反查，旧内容尚未替换时提示等待。返回时复核构建、发布序号与查询 ID，同一发布内的视口动画不使查询失效。命中已核对路径的源文件时，预览标记点击位置。源位置被接纳后，`crates/editor/src/view/paint.rs` 绘制 900 ms 脉冲，减少动态效果时保持静态至到期 |

重复实例按可见页距离、焦点页距离和文档顺序选择。显式定位可在源码上下文可验证时映射到保留的成功快照，自动跟随要求当前版本。底层跳转与 LSP 的职责见[核心服务](02-core-vfs-compiler-and-export.md)。

## IntelliJ 风格语言服务浮层

`crates/editor/src/view/ide/layout.rs` 共用窗口坐标碰撞算法。安全区从窗口四边内缩 8 px，距锚点 4 px，默认向下，空间不足且上方更宽裕时翻转。水平限制在安全区，列表高度按完整行取整。锚点不可用时关闭浮层并释放按键。颜色、边框与焦点环统一遵循[设计令牌与动效](05-design-system-tokens-and-motion.md)。

编辑器 IDE 浮层（`crates/editor/src/view/ide/mod.rs`）与预览工具栏和缩略图栏（`crates/preview/src/canvas/toolbar.rs`、`crates/preview/src/canvas/thumbnails.rs`）共用 `typeditor_theme::contracts::MotionTransition`。

| 表面 | 触发与约束 | 实现 |
| --- | --- | --- |
| Lookup | Ctrl+Space。按前 `n = min(候选数, 10)` 项实测，期望宽度 `clamp(测量值, 280, 560)` px，期望高度 `24n + 30` px。仅可见列表在非合成状态接管 Tab | `crates/editor/src/view/ide/lookup.rs` |
| QuickDoc | Ctrl+Q。列表高度 ≥ 74 px，侧边可用宽度 `A ≥ 281 px` 时优先右停靠，其次左侧，间隔 1 px、内容宽度 ≤ 340 px。显式请求且无法停靠时使用独立卡片 | `crates/editor/src/view/ide/layout.rs`、`crates/editor/src/view/ide/quickdoc.rs` |
| Parameter Info | Ctrl+Shift+Space 立即查询，自动触发等待 85 ms。避让已占用浮层，突出活动参数，宽度不足时优先保留该参数 | `crates/editor/src/view/ide/param_info.rs` |
| Inlay Hints | 按修订、请求范围与配置校验，编辑防抖 180 ms。忙碌或取消时从 110 ms 倍增等待，每种请求最多尝试 4 次。过滤非法偏移与多行标签，语法不完整时保留受影响区间内已平移且未被替换的提示。缓存上限 4,096 项 | `crates/editor/src/view/inlay.rs` |
| 导航与重构 | F12 转到定义，Shift+F12 查找引用，F2 重命名，Alt+Enter 打开代码操作。工作区修改遵守基线摘要和事务屏障。Esc 依次关闭附属文档、主卡片、参数提示 | `crates/editor/src/view/ide/mod.rs`、`crates/editor/src/view/ide/refactor.rs` |

### 实时引文补全与悬停

`crates/app/src/shell/bib/catalog.rs` 在后台索引工程中的 `.bib` 与 `.typ`，打开的编辑器快照覆盖同路径磁盘版本，包括未保存的修改。引用次数来自匹配已知文献键的 Typst 语法出现位置，包括 `@key`、`#cite(<key>)` 与 `#cite(label("key"))`。字符串、原始文本和注释不计入。统计以源码为准，供条目筛选、排序与精简导出共用。

工作台通过 `EditorView::set_citations` 将目录发布到打开的 `.typ` 编辑器。`citation_context.rs` 根据 Typst 语法上下文识别 `@` 补全位置和引文悬停范围，`quickdoc.rs` 从目录显示条目元数据。关闭工程时清空已发布的目录与计数，丢弃旧工程的在途结果。

### 行内提示请求与合并

启用提示时，行数 ≤ 4,000 且大小 ≤ 256 KiB 的文档在绑定时立即请求全文，同一修订内滚动不发请求。较大文档以视口向上下各扩展 400 行，按 200 行块向外对齐。可见区及上下各 150 行仍在已请求或已覆盖范围内时复用结果。

`LspClient::inlay_hints` 返回后立即显示原生提示。启用类型提示时再异步请求 `inferred_type_hints`。两类结果按来源分别更新当前范围，等待推断期间保留已平移的旧类型。相同位置的同类提示优先使用原生结果，推断超时不撤销已显示的参数。相邻窗口保留已接纳的提示，跨修订、过期范围或旧配置的回复丢弃。推断上限见[Tinymist 进程与语言服务边界](02-core-vfs-compiler-and-export.md#tinymist-进程与语言服务边界)。
