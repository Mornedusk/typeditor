# 09 · 编辑器源投影与 GPU 矢量公式

**今晚交付目标**　同一个编辑器在光标离开时排印行内和块级公式，进入时在本次输入事件内恢复可编辑源码。数学字形、根号、分数线始终走矢量路径。引用与脚注共用投影机制。表格和独立图片留在右侧实时预览，`#image(...)` 的路径仅响应悬停。本文是实施决策，性能数字是验收门槛。

## 1　锁定版本给出的边界

本机 `Cargo.lock` 和 Cargo registry 源码核查结果如下。表中路径相对各包的 `src/`。下文的 `SourceProjection`、`ConcealmentAtom`、`MicroWorld` 等是本项目拟新增类型。

| 已核源码 | 直接影响 |
|---|---|
| `gpui-component 1.2.0/input/mod.rs` 转出 `gpui-base 1.2.0/input`。`editor/mod.rs` 定义 `EditorState = InputBaseState<EditorMode>`。`base/inline_tokens.rs` 的 `check_token_mode` 遇到 `M::CODE_EDITOR` 返回 `UnsupportedMode`，`token_api!` 仅覆盖 `InputMode`、`TextareaMode`，token 禁换行 | `Editor` 无任意宽度、独立基线的替换跨度。`base/element.rs` 按行高约束 token，`editor/spacers.rs` 插整行空白，行折叠、装饰和 inlay 也无法共同提供跨行变高替换与双向命中 |
| `gpui 0.3.0/element.rs`、`input.rs`、`window.rs` | 自有 `gpui::Element` 负责 `request_layout / prepaint / paint`，`EditorView` 实现 `EntityInputHandler`，统一布局、光标、输入法和绘制 |
| `typst 0.15.1/lib.rs`、`typst-layout 0.15.1/{lib,document,flow/mod}.rs`、`typst-library 0.15.1/layout/frame.rs` | `typst::compile::<PagedDocument>(&dyn World)` 返回 `Warned<SourceResult<PagedDocument>>`。`doc.pages()` 提供 `Page.frame`，类型为 **`typst::layout::Frame`**。`typst_layout::math` 私有，`layout_frame` 需要 `Engine/Content/Locator/StyleChain/Region`，没有公开的字符串直转数学 Frame 接口 |

**切换一次，保留一个输入内核。** 保持 `EditorView` 对工作台的文件、事件、焦点、字体、选区、格式化和跳转接口。在 `crates/editor/src/view/` 删除 `Entity<EditorState>`、`Editor` 包装、`InputEditsEvent` 桥、组件高亮适配和固定行高定位。禁止隐藏输入框、覆盖原文字、透明占位空格或保存第二份显示文本。关闭公式时仍使用同一内核。

**构建前置**　现有 `typeditor_core::contracts::{Rope, PagedDocument}` 已转出 `ropey 2.0.0-beta.1` 与 `typst-layout 0.15.1` 类型，编辑器已有 `typst-syntax`、`unicode-segmentation`、`crossbeam-channel`。桌面构建解锁后由 W01 给 editor 补直接依赖 `typst`、`blake3`、`image` 和 `ttf-parser = "=0.25.1"`，更新锁文件依赖边，保持版本。传递依赖不能直接导入。工作台注入 `Arc<dyn WorldProvider>` 和当前构建发布，独立于 `IdeService`。所有新设置、卡片和提示走 `TextKey / I18nBundle`，默认简中。

## 2　唯一源码与可逆投影

以下为拟定的模块内数据形状。`Range` 统一为 UTF-8 半开区间，坐标为逻辑 px。`InlineAtom` 是行内摆放方式，块级公式仍属于同一种数学原子。

```rust
enum AtomKind { Math, RefOrCitation, Footnote }
enum Placement { InlineAtom, DisplayBlock }
struct ConcealmentAtom {
    source: Range<usize>, kind: AtomKind, placement: Placement,
    advance: f64, ascent: f64, descent: f64,
    visual: Arc<AtomVisual>, // VectorMathDisplayList 或已解析的徽标数据
}
enum Piece { Text(Range<usize>), Atom(ConcealmentAtom), Fold(Range<usize>) }
struct SourceProjection { rev: FileRev, rows: RowTree, epoch: u64 }
struct VectorMathDisplayList {
    advance: f64, baseline: f64, height: f64,
    commands: Box<[DrawOp]>, hits: Box<[GlyphHit]>,
}
```

- `EditorView` 独占已提交 `Rope`。所有输入、粘贴、撤销、重做、自动补全、外部插入和格式化走同一替换事务，校验边界后发一次 `EditorEvent::Committed(EditTxn)`，保留 `base_rev/new_rev/range_utf8/inserted/rope_snapshot` 语义。展开、收起、主题和换行更新只改投影，不产生文件版本。搜索、复制、保存、IDE 查询及双向跳转始终用真实源码。
- `RowTree` 为可分裂合并的平衡树。叶存逻辑行片段及软换行结果，子树聚合字节数、源换行数、视觉行数、`f64` 高度。未测区间按行高估算并压成段，只测视口附近。编辑按相对长度拼接、失效交叠叶及相邻断行，不平移全文件偏移数组。`byte → row`、`scroll_y → row` 为 `O(log N)`，绘制为 `O(log N + 可见片段 + 可见曲线)`。先减视口原点再转 `f32`。
- 先应用用户折叠，再选最外层不相交且可显示的原子，编辑命中时解除覆盖该点的全部层。普通文本按 `WindowTextSystem::shape_line` 分段整形，保留语法样式、字体回退、连字、制表位、字素簇和双向文本视觉顺序。换行只能发生在原子两侧。块级占独立变高行，前后正文分别排版，沟槽展示真实起止行号，续行从原结束行恢复。超宽公式允许横向查看，禁止压扁。
- `source_to_visual(byte, affinity)` 与 `hit_test(x,y)` 共享同一代行布局。文本用 `LineLayout::x_for_index / closest_index_for_x` 与片段基址互转，双向行按视觉 run 命中，原子内部返回候选源位置。重新布局前保存 `(source_byte, affinity, screen_baseline_y)`，优先活动光标，其次首个稳定可见行。更新后令 `scroll_y = clamp(new_baseline_y − screen_baseline_y)`，手动滚动重置锚点。布局调整不触发跟随事件。

## 3　视口语法与真实微编译

1. 复用 `view/syntax.rs::Parser` 后台 `Source::edit`、前缀索引和 `LinkedNode`。查询与 `[first_visible_line − 10, last_visible_line + 10]` 相交的节点，边界向祖先回溯，包含起点在窗口外的长公式。局部节点 `range()` 加窗口基址。`SyntaxNode::cast::<ast::Equation>()` 后按 `body()` 和 `block()` 决定模式，后者检查两端空白。完整保留两个 `$` 和内部空白。跳过注释、原样文本、未闭合或有语法错误的节点。禁止正则配对和启动时遍历编译全部公式。
2. 在后台为各词法作用域建立可共享的声明前缀。按所在文件和位置从外至内只重放此前可见的 `SyntaxKind::LetBinding / ModuleImport` 及其传递依赖，保留顺序、别名、遮蔽、局部作用域和相对路径。抽取时包含相邻的 `#`，按原语法补足语句边界，嵌套域用独立内容块包裹。排除正文、后置声明和兄弟作用域。遇到依赖调用参数、动态赋值、上下文计数器、未知 `show` 规则或无法重现的环境，保持源码，禁止编造值。
3. 工作线程调用 `WorldProvider::freeze(build)`。`MicroWorld: typst::World` 令 `main()` 为当前真实 `FileId`，`source(main)` 与 `file(main)` 同时返回合成源码及其字节，其余 `source/file/library/book/font/today` 交给该冻结世界，记录读集。沿用 VFS 权限与项目包策略。独立冻结，禁止调用会替换主编译依赖集的 `validate_read_set`。返回前重验 build、源版本及外部读取摘要，无法证明一致就丢弃。`IdeLease`、大文档与字体对象不进入前台缓存。
4. 合成文件建立 `synthetic_range → original_range` 分段表。下面是无前导声明的行内样例，实际值由主题和字号生成。采用 `k = 96/72` 逻辑 px/pt，`size_pt = editor_px / k`，设备缩放只在 GPUI 绘制时生效。探针和原公式之间无空格。

```typst
#set page(width: auto, height: auto, margin: 0pt)
#set text(fill: rgb("#d8dee9"), size: 12pt)
#box(width: 1pt, height: 1pt, baseline: bottom, fill: rgb("#010203"))[]$E -> H -> W_1$#box(width: 1pt, height: 1pt, baseline: bottom, fill: rgb("#030201"))[]
```

5. 取 `typst::compile::<PagedDocument>(&world).output` 的唯一成功页面，验证探针形状、合成源 `Span`、顺序及同一基线后移除。`typst-layout/inline/box.rs` 的 `baseline: bottom` 把基线放在盒底，`inline/line.rs` 按 `top − frame.baseline()` 摆放子帧。故在页面坐标中 `B = left.bottom = right.bottom`，`X = left.right`，`advance = right.left − X`。以 `(X,B)` 为局部原点，合并排版上下界及实际墨迹含描边，令 `ascent = B − ymin`、`descent = ymax − B`，保留负侧承。探针缺失、跨行、多页或非有限值直接显示源码。禁止取页面 `baseline()` 猜测，`has_baseline()` 为假时它返回页高，行内数学本身也可能拆成多个片段。
6. 块级原样编译 `$ ... $`，移除探针、设 `#set math.equation(numbering: none)`，按自然尺寸和墨迹包围盒取高，独立居中。正文按 `gpui/text_system/line.rs` 对齐。某文本片段 `a,d` 与行高 `h` 的基线偏移为 `a + (h − a − d)/2`。整行取所有片段与原子的最大上伸和下伸，剩余目标行距上下均分得到公共基线 `Y`。`ShapedLine::paint` 的起点为 `Y − baseline_offset`，公式局部点绘于 `(pen_x + k·(x−X), Y + k·(y−B))`。中英文共用该基线，禁止经验偏移。

**已跑通的排版探针**　用本机 `typst 0.15.1 (9dfd3a08)` 经 `typst compile - - --format svg` 从标准输入验证上例、`$frac(a,b)$`、`$sqrt(x^2+1)$` 和 `$mat(1,2;3,4)$`，每例两探针等高。上例两盒底与主字形基线均为 8.196 pt，净宽 73.324933333 pt，下标基线却在 11.16 pt，已超出自动页面高度。因此必须计入真实墨迹，不可用页面矩形裁掉下标。去探针的块级矩阵也编译成功。SVG 只用于核对几何，产品直接消费 Frame，仍需 Rust 测试确认 Span 回映和 GPUI 对齐。

## 4　Frame 到 GPU 矢量路径

后台按 `Frame::items()` 绘制顺序遍历 `&(Point, FrameItem)`，变换、字形提取和命中索引均在后台完成。保留局部轮廓命令，前台只提交可见片段。

| 项 | 转换规则 |
|---|---|
| `Group(g)` | 列向量约定为 `M′ = M · T(pos) · g.transform`，递归 `g.frame`，`g.clip: Option<Curve>` 同矩阵变换后与父裁剪相交。轴对齐矩形用 `Window::with_content_mask(Some(mask), …)`。任意曲线裁剪须先做几何求交，未支持时整式回源码，不能偷换成外接矩形 |
| `Text(t)` | 使用原 `FontInstance` 的 `t.font.ttf().outline_glyph(ttf_parser::GlyphId(g.id), &mut builder)`，匹配原字体面与变体。`s = t.size.to_pt()/t.font.units_per_em()`，初始笔位置 `u=v=0`。字体点 `(fx,fy)` 映射为 `M · (pos.x+u+dx+s·fx, pos.y−v−dy−s·fy)`。`dx,dy` 为 `x_offset/y_offset.at(t.size)` 的 pt 值，随后累加 `x_advance/y_advance`，空格也推进。按 `t.fill/t.stroke` 绘制。非空可见字形无轮廓时回源码 |
| `Shape(shape, span)` | `Geometry::Line / Rect / Curve` 分别生成线段、闭矩形和 `CurveItem::{Move,Line,Cubic,Close}`。先按 `shape.fill_rule` 填充，再按 `FixedStroke` 的粗细、端帽、连接、斜接限制和虚线描边。相似变换等比缩放线宽，非均匀变换须先在局部展开描边。仅准确支持的 `Paint::Solid` 转 sRGB 保留透明度。渐变、图案、非零虚线相位等未能忠实处理时保留源码 |
| `Image(image, size, span)` | 仅 `ImageKind::Raster` 叶使用 `RasterImage::dynamic()`，后台按目标设备像素缩放、直通 RGBA 交换 R/B 得直通 BGRA，构造 `Arc<RenderImage>`，调用 `Window::paint_image(bounds, image_bounds, corners, data, 0, false)`。SVG/PDF 叶或无法准确变换时回源码。禁止把整个公式栅格化 |
| `Link / Tag` | 不绘制，保留必要命中元数据，缓存不持有整份文档 |

`ttf_parser::OutlineBuilder` 的 `quad_to(ctrl,end)`、`curve_to(c1,c2,end)` 分别落到 `gpui::PathBuilder::curve_to(end,ctrl)` 和 `cubic_bezier_to(end,c1,c2)`，其余用 `move_to / line_to / close`。字形显式用 `PathBuilder::fill().with_style(PathStyle::Fill(FillOptions { fill_rule: FillRule::NonZero }))`，GPUI 默认 `EvenOdd`。描边用 `PathBuilder::stroke(px(width))` 和 `PathStyle::Stroke`。`build()` 成功后在 paint 阶段 `window.paint_path(path, color)`。同色合并要保持填充规则、覆盖次序与透明度。

**两项硬限制**　`Window::paint_glyph(origin, FontId, GlyphId, Pixels, Hsla)` 经字形图集，`TextSystem::resolve_font(&Font)` 无法证明同名字体的文件、面索引及变体相同，禁止直传 Typst 字形编号。`gpui::Path` 可廉价克隆但无公开平移方法，`with_element_offset` 仅用于 prepaint。按局部命令加当前窗口原点后构建绝对路径，仅在位置不变时复用。`scene.rs::PaintedPath::new` 每次提交仍在 CPU 按设备比例分箱，GPU 执行路径覆盖绘制。滚动时须测重建与分箱成本，不能承诺零 CPU 或已达 240 Hz。

## 5　输入、展开与语义卡片

| 事件 | 同一事务内的结果 |
|---|---|
| 光标离开、结果就绪 | 仅当设置允许、版本匹配、无关联错误且不在组合输入时，`Source → Pending → Concealed`。Pending 始终绘制源码。`行内矢量公式预览` 有 `开启 / 仅块级公式 / 关闭` 三档，仅控制数学原子 |
| 左右、上下、单击、跳转 | 源区间 `[a,b)` 对空选区使用闭边界 `a ≤ caret ≤ b`。左右按源码字素走，垂直移动保留目标 x。单击先按旧布局取点，再展开、设置真实选区、局部重排、恢复滚动锚点并通知重绘。处理事件时同步完成，下一帧直接画可编辑源码，无中间帧、无编译等待 |
| 选区、删除、拖选 | 非空选区与源码区间相交或活动端进入边界即展开，跨越整个原子同样展开。先确定源锚点和方向再重排，邻接边界可同时展开。退格、删除、撤销遵循源码字素与事务规则 |
| 输入法 | paint 中 `window.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx)`。`text_for_range / selected_text_range / marked_text_range / replace_and_mark_text_in_range / replace_text_in_range / unmark_text` 操作源码与临时 preedit，`bounds_for_range / character_index_for_point` 使用同一投影。复用 `view/text.rs` 的 UTF-8 ↔ UTF-16 转换并拒绝拆代理对。组合期间冻结收起，候选窗跟随展开后的插入点，提交一次或取消还原。通知 `notify_text_input_changed / notify_text_selection_changed` |
| 语法错误、分析过期 | 立即保留当前源码。真实错误按原始字节范围画红色波浪线。环境不支持、超预算、取消和探针失败只回源码，不制造诊断。逆向跳转先展开再定位，保留 600 ms 脉冲和 120 ms 主动光标停稳事件，程序跳转不反向触发跟随 |

**点击公式**　生成 `GlyphHit` 时用 `glyph.span.0` 经 `WorldExt::range` 和合成映射表回到公式内相对字节，`glyph.range` 只对应 `TextItem.text`。优先命中实际字形框，分子分母先按 y 选最近行，再按 x 选字形左右侧。宏展开、连字或装饰缺少唯一映射时，按归一化 x 在正文的字素边界间估算，夹到两枚定界符内部。缓存只存相对范围，复用时加当前起点。

**引用与脚注**　`ast::Ref::target()` 识别 `@key`，`ast::FuncCall::callee()/args()` 识别未被遮蔽的 `#ref(<label>)` 和 `#footnote[...]`，调用范围含相邻 `#`。后台使用同代 `PreviewSnapshot.doc.introspector().elements()`、`query_label`、`position` 及 `source_map` 定位目标。按真实位置在相关页面关联 `Tag::Start/End`、文字跨度和链接，结合文献库解析结果建立按文件、版本、源区间索引的轻量记录。只使用能唯一归属的实际格式化串，如 `[1]`、`(Author, Year)`、`图 2`、`式 (1)`，脚注按实际标号呈上标 `[注1]`。自定义编号、重复包含、合并引文或旧快照无法确定结果时保留源码，禁止按视口顺序编号。悬停显示书目、目标或脚注内容，点击仍进入源码。

**图片**　仅悬停 `#image(...)` 静态路径后才通过冻结世界后台读取，先查尺寸和解码上限，缩至最长边 256 设备像素。移出或版本变化即取消，弹层不参与行高和命中映射。图片与表格均无投影原子。

## 6　240 Hz 预算与失效

- 后台按窗口去重，单活动编译、最多 32 个排队请求，可见优先于 ±10 行预取。仅编译新增候选，不扫描 3,000 页、不预编译 5,000 个公式。每次提取、编译前后和遍历组间检查取消。`typst::compile` 无中途抢占保证，限制输入长度、前导规模、层深、轮廓和图片尺寸。超限留源码。发布令牌含 `BuildId/FileId/FileRev/projection_epoch/style_epoch/range`，前台再次验证选区和 IME。
- BLAKE3 对带域标记、长度前缀的 `(prelude_digest, math_src, font_size_q, fg_rgb, display_mode)` 编码，字号量化为 1/64 逻辑 px 并用同一值编译。前导摘要含词法环境、相对路径基址、字体集代次、传递读取内容和模板版本。首次编译记录读集，再查时先验依赖。语义缓存与位置分离，切换 DPI 仅重建设备位图及相关绘制资源。主题变更重算颜色，局部改动允许相同表达式跨版本命中。
- 每窗口加权 LRU 上限 **256 项、7.5 MiB**。计入预留、在途结果、可见固定项、曲线容量、命中表、绝对路径估值及待释放位图，插入前预扣，无法腾挪则拒收。该额度约束应用缓存，Typst 临时堆、GPUI 内部图集与驱动内存另测。位图与右侧预览共用每窗每帧 **2 MiB / 600 µs** 上传准入，任一先到即停，淘汰或关闭时 `cx.drop_image(img, Some(window))`。同步驱动调用可能超时，必须计量。
- **4.16 ms 帧周期，整窗前台 p99 ≤ 3.5 ms**。初始分配给编辑器 1.2 ms，含投影及输入 0.25、可见文字 0.45、路径重建与提交 0.50 ms，预览和工作台共 2.3 ms。使用可复用缓冲与有界完成队列，禁止跨帧持锁。超预算先停预取和新收起，保持已显示内容稳定，不逐帧切换源码与公式。记录热滚动、首次进入、输入和 DPI 切换各自 p50/p95/p99、丢帧、路径数与缓存峰值。

## 7　今晚并行实施与发布门槛

| 顺序 | `crates/editor/src/view/` 内的职责与交接 |
|---|---|
| 先冻结内部接口 | 负责人在 `mod.rs` 定义投影、视觉数据、发布令牌和设置入口。W01 接依赖，工作台接冻结世界、构建发布、主题、上传配额和设置 |
| A · 输入与投影 | `buffer.rs / projection.rs / element.rs / text.rs` 实现事务、撤销、折叠、软换行、变高索引、命中、键鼠、剪贴板和 IME。先证明零原子编辑路径与既有操作等价 |
| B · 编译与调度 | `syntax.rs / math/{world,prelude,compile,cache}.rs` 实现视口提取、环境重放、探针、取消、去重和限额，向 C 提供有源映射的微文档 |
| C · 绘制与语义 | `math/{outline,display_list}.rs / semantic.rs / paint.rs` 实现轮廓、形状、命中图、引用与脚注卡片、图片悬停，向 A 仅交付不可变视觉数据 |
| 集成 | 负责人移除旧组件输入链，迁移 `highlight.rs / ide.rs / diagnostics.rs / format.rs`，核对保存、搜索、跟随、逆跳、折叠和主题。今晚验收包含行内与块级数学，后续版本仅扩展复杂绘制和语言上下文覆盖 |

**必须通过的证据**

1. `cargo test --locked -p typeditor-editor --lib --features view` 与 `cargo clippy --locked -p typeditor-editor --features view --lib --tests -- -D warnings`，再由工作台运行锁定桌面构建。真实冻结世界测试相对导入、同名遮蔽、外部依赖变化、错误恢复、过期结果丢弃及 5,000 式视口请求上界。
2. 真机以 1×、1.25×、2× 和深浅主题检查 `中文 $E -> H -> W_1$ prose`、根式、分式、矩阵、多行块、连续公式。记录探针与正文基线差，目标 ≤ 0.5 设备像素，普通公式位图上传为零。验证左右、上下、拖选、点击分母、中文输入、emoji、撤销、跨文件跳转和块展开锚点漂移 ≤ 1 逻辑 px（滚动边界除外）。
3. 同代文献样式变化、脚注重编号、失效引用和图片移出均有回归测试。3,000 页真实工程 release 构建持续滚动、输入、缩放并同时打开预览，采集整窗预算、缓存峰值和事件到首次可编辑帧的记录。缺测或超标须明示，不以单元测试代替实机结论。
