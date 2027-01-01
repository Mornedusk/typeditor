//! Parse visible Markdown turns independently. Compile only clipped-in formulas
//! after paint and retire the least recently used vector images on eviction.
use super::*;
use gpui_component::text::{InlineElement, InlineRenderContext};
use lru::LruCache;
use std::{collections::HashSet, num::NonZeroUsize};
use std::{ops::Range, sync::Mutex};
use typeditor_editor::view::{
    MathDialect, MathSnippetCompiler, MathSnippetKey, RenderedMathSnippet,
};
const LIMIT: usize = 192;
// Plans are requested by the virtual list, so visiting a turn promotes
// its markup and all of its fences together.
const MAX_PLANS: usize = 64;
const MAX_TURN_HIGHLIGHT_BYTES: usize = highlight::MAX_HIGHLIGHT_CACHE_BYTES / 8;
pub(in crate::shell) struct MathCache {
    pub(super) compiler: Arc<Mutex<MathSnippetCompiler>>,
    rendered: LruCache<Arc<MathSnippetKey>, RenderedMathSnippet>,
    plans: LruCache<usize, Arc<TurnPlan>>,
    highlight_bytes: usize,
    scanning: HashSet<usize>,
    visible: HashSet<Arc<MathSnippetKey>>,
    compiling: bool,
    last_scroll: ListOffset,
    // Suppress retries only for one uninterrupted appearance on screen.
    unsupported: HashSet<Arc<MathSnippetKey>>,
}
impl Default for MathCache {
    fn default() -> Self {
        Self {
            last_scroll: Default::default(),
            compiler: Default::default(),
            rendered: LruCache::new(NonZeroUsize::new(LIMIT).expect("non-zero cache capacity")),
            plans: LruCache::new(NonZeroUsize::new(MAX_PLANS).expect("non-zero plan capacity")),
            highlight_bytes: 0,
            scanning: Default::default(),
            visible: Default::default(),
            compiling: false,
            unsupported: Default::default(),
        }
    }
}
struct Plan {
    fences: highlight::Fences,
    highlighter: Option<highlight::Highlighter>,
    source_len: usize,
    markup: SharedString,
    formulas: Arc<Vec<(Arc<MathSnippetKey>, String)>>,
}
struct TurnPlan {
    style: (u32, u32),
    source_len: usize,
    highlight_bytes: usize,
    segments: HashMap<usize, Arc<Plan>>,
}
fn code_ranges(
    node: &Node,
    out: &mut Vec<Range<usize>>,
    fences: &mut highlight::Fences,
    previous: &highlight::Fences,
    theme: Theme,
) {
    if let Node::Code(code) = node
        && let Some(lang) = code.lang.as_deref()
    {
        fences.add(previous, lang, &code.value, *theme.syntax());
    }
    if matches!(
        node,
        Node::Code(_) | Node::InlineCode(_) | Node::Link(_) | Node::Image(_)
    ) {
        if let Some(pos) = node.position() {
            out.push(pos.start.offset..pos.end.offset)
        }
    } else if let Some(children) = node.children() {
        for child in children {
            code_ranges(child, out, fences, previous, theme)
        }
    }
}
fn scan(
    source: SharedString,
    style: (u32, u32),
    theme: Theme,
    previous: highlight::Fences,
) -> Plan {
    let mut fences = highlight::Fences::default();
    use std::fmt::Write;
    let mut ranges = Vec::new();
    if let Ok(tree) = markdown::to_mdast(&source, &markdown::ParseOptions::default()) {
        code_ranges(&tree, &mut ranges, &mut fences, &previous, theme)
    }
    let mut spans = ranges.into_iter().peekable();
    let mut formulas = vec![];
    let mut markup = String::new();
    let mut i = 0;
    let mut start = 0;
    while i < source.len() {
        if let Some(range) = spans.peek()
            && range.start <= i
        {
            i = i.max(range.end);
            spans.next();
            continue;
        }
        let rest = &source[i..spans.peek().map_or(source.len(), |r| r.start)];
        let Some((open, close)) = [("$$", "$$"), (r"\[", r"\]"), (r"\(", r"\)"), ("$", "$")]
            .into_iter()
            .find(|(open, _)| rest.starts_with(open))
        else {
            i += if rest.starts_with('\\') {
                rest.chars().take(2).map(char::len_utf8).sum()
            } else {
                rest.chars().next().map_or(1, char::len_utf8)
            };
            continue;
        };
        let body = &rest[open.len()..];
        let Some((end, _)) = body.match_indices(close).find(|(j, _)| {
            body.as_bytes()[..*j]
                .iter()
                .rev()
                .take_while(|b| **b == b'\\')
                .count()
                % 2
                == 0
        }) else {
            i += open.len();
            continue;
        };
        let expr = body[..end].trim();
        let display = matches!(open, "$$" | r"\[");
        if expr.is_empty() || (!display && expr.contains('\n')) {
            i += open.len();
            continue;
        }
        let dialect = if open.starts_with('$')
            && (expr.starts_with("typst:")
                || ["frac(", "sqrt(", "mat(", "vec(", "root(", "cases("]
                    .iter()
                    .any(|s| expr.contains(s)))
        {
            MathDialect::Typst
        } else {
            MathDialect::Latex
        };
        let key = MathSnippetKey {
            dialect,
            source: expr
                .strip_prefix("typst:")
                .unwrap_or(expr)
                .trim()
                .to_owned(),
            display,
            font_size_q: 13 * 64,
            fg_rgb: style.0,
            scale_bits: style.1,
        };
        markup.push_str(&source[start..i]);
        let pad = if display { "\n\n" } else { "" };
        let _ = write!(markup, "{pad}[@](snippet:{}){pad}", formulas.len());
        start = i + open.len() + end + close.len();
        formulas.push((Arc::new(key), source[i..start].to_string()));
        i = start;
    }
    if !formulas.is_empty() {
        markup.push_str(&source[start..]);
    }
    Plan {
        highlighter: fences.callback(),
        fences,
        source_len: source.len(),
        markup: markup.into(),
        formulas: Arc::new(formulas),
    }
}
impl TurnPlan {
    fn scan(
        sources: Vec<(usize, SharedString)>,
        source_len: usize,
        style: (u32, u32),
        theme: Theme,
        previous: Option<Arc<Self>>,
    ) -> Self {
        let mut highlight_bytes = 0;
        let segments = sources
            .into_iter()
            .map(|(index, source)| {
                let prior = previous
                    .as_ref()
                    .filter(|plan| plan.style.0 == style.0)
                    .and_then(|plan| plan.segments.get(&index));
                let remaining = MAX_TURN_HIGHLIGHT_BYTES - highlight_bytes;
                let plan = if let Some(old) = prior
                    && previous.as_ref().is_some_and(|plan| plan.style == style)
                    && old.source_len == source.len()
                    && old.fences.bytes <= remaining
                {
                    old.clone()
                } else {
                    let fences = prior.map(|p| p.fences.clone()).unwrap_or_default();
                    let mut plan = scan(source, style, theme, fences);
                    if plan.fences.bytes > remaining {
                        plan.fences = Default::default();
                        plan.highlighter = None;
                    }
                    Arc::new(plan)
                };
                highlight_bytes += plan.fences.bytes;
                (index, plan)
            })
            .collect();
        Self {
            style,
            source_len,
            highlight_bytes,
            segments,
        }
    }
}
impl MathCache {
    fn remember(&mut self, i: usize, plan: TurnPlan) {
        self.highlight_bytes += plan.highlight_bytes;
        if let Some((_, old)) = self.plans.push(i, Arc::new(plan)) {
            self.highlight_bytes -= old.highlight_bytes;
        }
        while self.highlight_bytes > highlight::MAX_HIGHLIGHT_CACHE_BYTES {
            let Some((_, old)) = self.plans.pop_lru() else {
                break;
            };
            self.highlight_bytes -= old.highlight_bytes;
        }
    }
    pub(super) fn clear(&mut self, w: &mut Window, cx: &mut App) {
        self.retire(Some(w), cx)
    }
    pub(in crate::shell) fn retire(&mut self, mut w: Option<&mut Window>, cx: &mut App) {
        while let Some((_, snippet)) = self.rendered.pop_lru() {
            snippet.retire(w.as_deref_mut(), cx)
        }
        self.plans.clear();
        self.highlight_bytes = 0;
        self.cancel_pending();
    }
    pub(super) fn cancel_pending(&mut self) {
        self.scanning.clear();
        self.visible.clear();
        self.unsupported.clear();
        self.compiling = false;
    }
    fn plan(&self, i: usize, segment: usize) -> Option<&Plan> {
        Some(self.plans.peek(&i)?.segments.get(&segment)?.as_ref())
    }
    pub(super) fn highlighter(&self, i: usize, segment: usize) -> Option<highlight::Highlighter> {
        self.plan(i, segment)?.highlighter.clone()
    }
    pub(super) fn extensions(
        &self,
        i: usize,
        segment: usize,
        source: SharedString,
        weak: WeakEntity<Workbench>,
        ext: MarkdownExtensions,
    ) -> (SharedString, MarkdownExtensions) {
        let Some(plan) = self.plan(i, segment) else {
            return (source, ext);
        };
        if plan.formulas.is_empty() || source.len() < plan.source_len {
            return (source, ext);
        }
        let markup = if source.len() == plan.source_len {
            plan.markup.clone()
        } else {
            format!("{}{}", plan.markup, &source[plan.source_len..]).into()
        };
        let plugin = |block| MathRun {
            block,
            weak: weak.clone(),
            formulas: plan.formulas.clone(),
        };
        (markup, ext.plugin(plugin(false)).plugin(plugin(true)))
    }
}
impl Workbench {
    // The variable-height list asks only for visible turns plus its overdraw.
    // Coalesce delta bursts independently per turn, never walk the transcript.
    pub(super) fn prepare_math(&mut self, i: usize, w: &Window, cx: &mut Cx) {
        let style = (self.ui().text_primary, w.scale_factor().to_bits());
        let chat = &mut self.assistant.chat;
        let Some(m) = chat.messages.get(i) else {
            return;
        };
        let c = &mut chat.math;
        let source_len = m.text.tail.len() + m.text.frozen.len();
        let previous = c.plans.get(&i).cloned();
        if m.text.is_empty()
            || previous
                .as_ref()
                .is_some_and(|p| p.style == style && p.source_len == source_len)
            || !c.scanning.insert(i)
        {
            return;
        }
        let sources = m
            .segments
            .iter()
            .enumerate()
            .filter_map(|(index, segment)| match segment {
                TurnSegment::Prose(block) => Some((index, block.display())),
                _ => None,
            })
            .collect();
        let theme = self.theme;
        let generation = self.live.generation;
        work(
            w,
            cx,
            move || TurnPlan::scan(sources, source_len, style, theme, previous),
            move |s, plan, w, cx| {
                if s.live.generation == generation {
                    let c = &mut s.assistant.chat.math;
                    c.scanning.remove(&i);
                    c.remember(i, plan);
                    // Compare the finished scan with the latest tail and style.
                    // prepare_math is idempotent when no delta arrived.
                    s.prepare_math(i, w, cx);
                    s.notify_assistant(cx);
                }
            },
        );
    }
    // Batch only painted, clipped-in formulas. An evicted key is demanded again
    // on scroll-back; malformed input cannot spin a perpetual redraw loop.
    fn compile_visible(&mut self, w: &Window, cx: &mut Cx) {
        let offset = self.assistant.chat.scroll.logical_scroll_top();
        let c = &mut self.assistant.chat.math;
        if offset != c.last_scroll {
            c.unsupported.clear();
            c.last_scroll = offset;
        }
        if c.compiling {
            return;
        }
        c.unsupported.retain(|key| c.visible.contains(key));
        let missing: Vec<_> = c
            .visible
            .drain()
            .filter(|key| !c.rendered.promote(key) && !c.unsupported.contains(key))
            .collect();
        if missing.is_empty() {
            return;
        }
        let generation = self.live.generation;
        c.compiling = true;
        let compiler = c.compiler.clone();
        work(
            w,
            cx,
            move || {
                let mut compiler = compiler.lock().unwrap_or_else(|e| e.into_inner());
                missing
                    .into_iter()
                    .map(|key| {
                        let result = compiler.compile_snippet(&key);
                        (key, result)
                    })
                    .collect::<Vec<_>>()
            },
            move |s, batch, w, cx| {
                if generation != s.live.generation {
                    for snippet in batch.into_iter().filter_map(|(_, v)| v) {
                        snippet.retire(Some(w), cx)
                    }
                    return;
                }
                let c = &mut s.assistant.chat.math;
                c.compiling = false;
                for (key, result) in batch {
                    if let Some(v) = result {
                        if let Some((_, evicted)) = c.rendered.push(key, v) {
                            evicted.retire(Some(w), cx)
                        }
                    } else {
                        c.unsupported.insert(key);
                    }
                }
                if !c.visible.is_empty() {
                    s.compile_visible(w, cx);
                }
                s.notify_assistant(cx);
            },
        );
    }
}
struct MathRun {
    block: bool,
    weak: WeakEntity<Workbench>,
    formulas: Arc<Vec<(Arc<MathSnippetKey>, String)>>,
}
impl MarkdownPlugin for MathRun {
    fn is_block(&self) -> bool {
        self.block
    }
    fn name(&self) -> &str {
        if self.block {
            "display-math"
        } else {
            "inline-math"
        }
    }
    fn parse(&self, node: &Node, _: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let link = match node {
            Node::Paragraph(p) if self.block && p.children.len() == 1 => p.children.first()?,
            _ if !self.block => node,
            _ => return None,
        };
        let Node::Link(link) = link else { return None };
        let i = link.url.strip_prefix("snippet:")?.parse::<usize>().ok()?;
        let (key, raw) = self.formulas.get(i)?;
        (key.display == self.block).then(|| {
            MarkdownNode::new(self.name().to_owned(), i)
                .text(raw.clone())
                .markdown(raw.clone())
        })
    }
    fn render(&self, node: &MarkdownNode, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(shell) = self.weak.upgrade() else {
            return div().into_any_element();
        };
        let s = shell.read(cx);
        let cache = &s.assistant.chat.math;
        let i = node.data::<usize>().copied().unwrap_or_default();
        let body = if let Some(snippet) = self
            .formulas
            .get(i)
            .and_then(|(key, _)| cache.rendered.peek(key))
        {
            div().child(
                div()
                    .debug_selector(move || format!("vector-formula-{i}"))
                    .child(snippet),
            )
        } else {
            div()
                .font_family("monospace")
                .child(node.as_text().to_owned())
        };
        let formulas = self.formulas.clone();
        let generation = s.live.generation;
        let weak = self.weak.clone();
        let body = body.relative().child(
            canvas(
                |_, _, _| (),
                move |b, _, w, cx| {
                    if !b.intersects(&w.content_mask().bounds) {
                        return;
                    }
                    let Some((key, _)) = formulas.get(i) else {
                        return;
                    };
                    let first = weak
                        .update(cx, |s, _| {
                            let c = &mut s.assistant.chat.math;
                            if s.live.generation != generation || c.visible.len() >= LIMIT {
                                return false;
                            }
                            let first = c.visible.is_empty();
                            c.visible.insert(key.clone());
                            first
                        })
                        .unwrap_or(false);
                    if first {
                        let weak = weak.clone();
                        w.defer(cx, move |w, cx| {
                            let _ = weak.update(cx, |s, cx| {
                                if s.live.generation == generation {
                                    s.compile_visible(w, cx)
                                }
                            });
                        });
                    }
                },
            )
            .absolute()
            .inset_0(),
        );
        if !self.block {
            return body.px(px(prompt::INLINE_GAP)).into_any_element();
        }
        row()
            .w_full()
            .group("math")
            .my(px(8.))
            .p(px(6.))
            .relative()
            .child(
                row()
                    .id(("math-scroll", i))
                    .debug_selector(move || format!("math-viewport-{i}"))
                    .w_full()
                    .min_w_0()
                    .overflow_x_scroll()
                    .child(
                        row().min_w_full().flex_shrink_0().child(
                            body.flex_shrink_0()
                                .whitespace_nowrap()
                                .mx_auto()
                                .debug_selector(move || format!("math-content-{i}")),
                        ),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .right_0()
                    .top_0()
                    .invisible()
                    .group_hover("math", |d| d.visible())
                    .child(CopyText {
                        label: s.t(K::CopySource),
                        ..s.chat_copy(format!("copy-math-{i}"), node.as_text().to_owned().into())
                    }),
            )
            .into_any_element()
    }
    fn render_inline(
        &self,
        node: &MarkdownNode,
        _: &InlineRenderContext,
        w: &mut Window,
        cx: &mut App,
    ) -> Option<InlineElement> {
        let (key, _) = self.formulas.get(*node.data::<usize>()?)?;
        let baseline = self
            .weak
            .upgrade()?
            .read(cx)
            .assistant
            .chat
            .math
            .rendered
            .peek(key)
            .map(RenderedMathSnippet::baseline);
        let el = InlineElement::new(self.render(node, w, cx));
        Some(if let Some(b) = baseline {
            // GPUI snaps the box height to device pixels. A fractional baseline
            // below that snapped edge makes TextView discard the entire element.
            el.with_baseline(w.pixel_snap(px(b)))
        } else {
            el
        })
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
impl MathCache {
    pub(super) fn assert_rendered(&self) {
        assert_eq!(self.rendered.len(), 3);
        assert!(self.unsupported.is_empty());
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
fn math_message(body: String) -> Message {
    let now = Instant::now();
    let mut message = Message::default();
    message.observe(SessionEvent::TextDelta(body), now);
    message.settle(now);
    message.completed = Some((Duration::ZERO, "10:00".into()));
    message
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn interleaved_prose_renders_independent_formula_and_fence_plans() {
    use super::super::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Math");
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.settings.assistant_width = Some(520.);
            let mut message = Message::default();
            let now = Instant::now();
            for event in [
                SessionEvent::TextDelta("First $x + 1$\n\n~~~rust\nlet first = 1;\n~~~".into()),
                SessionEvent::ThinkingDelta("Check the second expression".into()),
                SessionEvent::TextDelta("Then $y + 2$\n\n~~~rust\nlet second = 2;\n~~~".into()),
            ] {
                message.observe(event, now);
            }
            message.settle(now);
            message.completed = Some((Duration::ZERO, "10:00".into()));
            s.assistant.chat.messages.push(message);
            cx.notify();
        })
    });
    v.run_until_parked();
    assert!(v.debug_bounds("assistant-prose-0").is_some());
    assert!(v.debug_bounds("worked-0-1").is_some());
    assert!(v.debug_bounds("assistant-prose-0-2").is_some());
    v.update(|_, cx| {
        let cache = &shell.read(cx).assistant.chat.math;
        assert_eq!(cache.plans.len(), 1);
        assert!(cache.plan(0, 1).is_none());
        for (index, expression, code) in [
            (0, "x + 1", "let first = 1;"),
            (2, "y + 2", "let second = 2;"),
        ] {
            let plan = cache.plan(0, index).unwrap();
            assert_eq!(plan.formulas.len(), 1);
            let key = &plan.formulas[0].0;
            assert_eq!(key.source, expression);
            assert!(cache.rendered.contains(key));
            let block = gpui_base::text::CodeBlock::from_code(code, Some("rust"));
            assert!(!cache.highlighter(0, index).unwrap()(&block).is_empty());
            assert!(cache.highlighter(0, 2 - index).unwrap()(&block).is_empty());
        }
    });
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn narrow_maxwell_message_renders_every_inline_field() {
    use super::super::tests::{WORKFLOW, project_window};
    const MESSAGE: &str = r"以下是麦克斯韦方程组微分形式与行内公式检查：

$$
\nabla \cdot \mathbf{E} = \frac{\rho}{\varepsilon_0}, \qquad \nabla \times \mathbf{B} = \mu_0 \mathbf{J} + \mu_0 \varepsilon_0 \frac{\partial \mathbf{E}}{\partial t}
$$

真空光速满足 $c = (\mu_0 \varepsilon_0)^{-1/2}$，其中 $\mathbf{E}$ 为电场强度，$\mathbf{B}$ 为磁感应强度。";
    let _lane = WORKFLOW.lock();
    for scale in [1.25, 1.] {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let (_dir, app, mut v, shell) = project_window("Math");
            v.simulate_scale_factor_change(scale);
            v.update(|_, cx| {
                shell.update(cx, |s, cx| {
                    s.theme = Theme::new(mode);
                    typeditor_theme::sync_gpui_theme!(cx, &s.theme);
                    s.assistant.open = true;
                    s.settings.assistant_width = Some(340.);
                    s.assistant.chat.messages.push(math_message(MESSAGE.into()));
                    cx.notify();
                })
            });
            v.run_until_parked();
            let panel = v.debug_bounds("assistant-panel").unwrap();
            assert!((panel.size.width - px(340.)).abs() <= px(0.5));
            let painted = [
                "vector-formula-0",
                "vector-formula-1",
                "vector-formula-2",
                "vector-formula-3",
            ]
            .map(|id| v.debug_bounds(id).filter(|b| !b.is_empty()));
            v.update(|w, cx| {
                let s = shell.read(cx);
                let c = &s.assistant.chat.math;
                let plan = c.plan(0, 0).unwrap();
                assert_eq!(
                    c.plans.peek(&0).unwrap().style,
                    (s.ui().text_primary, scale.to_bits())
                );
                assert_eq!(plan.formulas.len(), painted.len());
                assert!(c.unsupported.is_empty(), "{:?}", c.unsupported);
                for ((key, raw), bounds) in plan.formulas.iter().zip(painted) {
                    let snippet = c.rendered.peek(key).expect("compiled");
                    assert_eq!(
                        bounds.map(|b| b.size.height),
                        Some(w.pixel_snap(px(snippet.height()))),
                        "{mode:?} {scale}x {raw}"
                    );
                }
            });
            app.quit();
        }
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn streaming_scans_and_inflight_batches_converge_on_every_formula() {
    use super::super::tests::WORKFLOW;
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = assistant::test_window();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.settings.assistant_width = Some(600.);
            s.assistant.chat.messages.push(Message::default());
            let chunks = [
                r"$$\nabla \cdot \mathbf{E} = \rho / \varepsilon_0$$",
                "\n\n",
                r"$$\nabla \cdot \mathbf{B} = 0$$",
                "\n\n",
                r"$c = (\mu_0\varepsilon_0)^{-1/2}$",
                r" and $\mathbf{E}$",
                r" and $\mathbf{B}$",
            ];
            for chunk in chunks {
                s.assistant.chat.messages[0]
                    .observe(SessionEvent::TextDelta(chunk.into()), Instant::now());
                s.prepare_math(0, w, cx);
            }
            assert!(s.assistant.chat.math.scanning.contains(&0));
            cx.notify();
        })
    });
    v.run_until_parked();
    let parent = std::rc::Rc::new(std::cell::Cell::new(0));
    let child = std::rc::Rc::new(std::cell::Cell::new(0));
    let _subscriptions = v.update(|_, cx| {
        let view = shell.read(cx).assistant_view.clone();
        let parent = parent.clone();
        let child = child.clone();
        (
            cx.observe(&shell, move |_, _| parent.set(parent.get() + 1)),
            cx.observe(&view, move |_, _| child.set(child.get() + 1)),
        )
    });
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let c = &mut s.assistant.chat.math;
            let formulas = c.plan(0, 0).unwrap().formulas.clone();
            assert_eq!(formulas.len(), 5);
            assert_eq!(
                c.plans.peek(&0).unwrap().source_len,
                s.assistant.chat.messages[0].text.display().len()
            );
            for (k, _) in formulas.iter() {
                let c = &mut s.assistant.chat.math;
                c.rendered
                    .pop(k)
                    .expect("compiled on first paint")
                    .retire(Some(w), cx);
                c.visible.insert(k.clone());
                s.compile_visible(w, cx);
            }
            assert!(s.assistant.chat.math.compiling);
            assert_eq!(s.assistant.chat.math.visible.len(), 4);
        })
    });
    v.run_until_parked();
    assert_eq!(parent.get(), 0);
    assert!(child.get() > 0);
    for id in [
        "vector-formula-0",
        "vector-formula-1",
        "vector-formula-2",
        "vector-formula-3",
        "vector-formula-4",
    ] {
        assert!(v.debug_bounds(id).is_some(), "{id}");
    }
    v.update(|_, cx| {
        let c = &shell.read(cx).assistant.chat.math;
        assert_eq!(c.rendered.len(), 5);
        assert!(c.visible.is_empty() && !c.compiling && c.scanning.is_empty());
    });
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn visible_math_rehydrates_when_scrolling_across_capacity_dpi_and_theme() {
    use super::super::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Math");
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.settings.assistant_width = Some(520.);
            for i in 0..30 {
                let source = (i * 10..i * 10 + 10)
                    .map(|j| format!("$x + {j}$"))
                    .collect::<Vec<_>>()
                    .join(" and ");
                s.assistant.chat.messages.push(math_message(source));
            }
            cx.notify();
        })
    });
    v.run_until_parked();
    for i in (0..30).chain([0, 29, 0]) {
        v.update(|_, cx| {
            shell.update(cx, |s, cx| {
                s.assistant.chat.scroll.scroll_to(ListOffset {
                    item_ix: i,
                    offset_in_item: px(0.),
                });
                cx.notify()
            })
        });
        v.run_until_parked();
        v.update(|_, cx| {
            let c = &shell.read(cx).assistant.chat.math;
            assert!(c.rendered.len() <= LIMIT);
            assert_eq!(c.plan(i, 0).unwrap().formulas.len(), 10);
            for (k, _) in c.plan(i, 0).unwrap().formulas.iter() {
                assert!(c.rendered.contains(k), "scroll to {i}, missing {k:?}");
            }
        });
    }
    for (scale, mode) in [
        (1.25, ThemeMode::Dark),
        (1.25, ThemeMode::Light),
        (2., ThemeMode::Light),
    ] {
        v.simulate_scale_factor_change(scale);
        v.update(|_, cx| {
            shell.update(cx, |s, cx| {
                s.theme = Theme::new(mode);
                cx.notify()
            })
        });
        v.run_until_parked();
        v.update(|_, cx| {
            let s = shell.read(cx);
            let c = &s.assistant.chat.math;
            assert_eq!(
                c.plans.peek(&0).unwrap().style,
                (s.ui().text_primary, scale.to_bits())
            );
            assert!(
                c.plan(0, 0)
                    .unwrap()
                    .formulas
                    .iter()
                    .all(|(k, _)| c.rendered.contains(k))
            );
            assert!(c.rendered.len() <= LIMIT);
        });
    }
    app.quit();
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn python_fence_keeps_distinct_themed_spans() {
    let code = "def greet():\n    # note\n    return '世界', 42";
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        let theme = Theme::new(mode);
        let plan = scan(
            format!("~~~python\n{code}\n~~~").into(),
            (theme.ui().text_primary, 1f32.to_bits()),
            theme,
            Default::default(),
        );
        let block = gpui_base::text::CodeBlock::from_code(code, Some("python"));
        let spans = plan.highlighter.unwrap()(&block);
        let c = theme.syntax();
        for (token, color) in [
            ("def", c.keyword),
            ("greet", c.function),
            ("note", c.comment),
            ("世界", c.string),
            ("42", c.number),
        ] {
            let offset = code.find(token).unwrap();
            let style = spans
                .iter()
                .find(|(range, _)| range.contains(&offset))
                .unwrap()
                .1;
            assert_eq!(style.color, Some(rgb(color).into()), "{token}: {spans:?}");
        }
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn plan_lru_accounts_replacement_and_evicts_by_fence_bytes() {
    let theme = Theme::new(ThemeMode::Dark);
    let mut cache = MathCache::default();
    let style = (theme.ui().text_primary, 1f32.to_bits());
    let code = "let x = 42;\n".repeat(96);
    let block =
        gpui_base::text::CodeBlock::from_code(format!("// 0\n{}", code.trim_end()), Some("rust"));
    let mut stale = None;
    for i in 0..32 {
        let source = format!("~~~rust\n// {i}\n{code}~~~");
        let len = source.len();
        let plan = TurnPlan::scan(vec![(0, source.into())], len, style, theme, None);
        assert!(plan.highlight_bytes > 0 && plan.segments[&0].markup.is_empty());
        cache.remember(i, plan);
        if i == 0 {
            stale = cache.highlighter(0, 0);
            assert!(!stale.as_ref().unwrap()(&block).is_empty());
        }
        assert!(cache.highlight_bytes <= highlight::MAX_HIGHLIGHT_CACHE_BYTES);
    }
    assert!(!cache.plans.contains(&0));
    assert!(stale.unwrap()(&block).is_empty());
    let previous = cache.highlight_bytes;
    let cost = cache.plans.peek(&31).unwrap().highlight_bytes;
    cache.remember(
        31,
        TurnPlan::scan(vec![(0, "plain".into())], 5, style, theme, None),
    );
    assert_eq!(cache.highlight_bytes, previous - cost);
    assert!(cache.highlighter(31, 0).is_none());
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn revisiting_evicted_turn_regenerates_both_math_and_code() {
    use super::super::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Math");
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.settings.assistant_width = Some(520.);
            for i in 0..MAX_PLANS + 8 {
                s.assistant.chat.messages.push(math_message(format!(
                    "$x + {i}$\n\n~~~python\nvalue = {i}\n~~~"
                )));
            }
            cx.notify();
        })
    });
    v.run_until_parked();
    for i in (0..MAX_PLANS + 8).chain([0]) {
        v.update(|_, cx| {
            shell.update(cx, |s, cx| {
                s.assistant.chat.scroll.scroll_to(ListOffset {
                    item_ix: i,
                    offset_in_item: px(0.),
                });
                cx.notify();
            })
        });
        v.run_until_parked();
        v.update(|_, cx| {
            let c = &shell.read(cx).assistant.chat.math;
            assert!(c.plans.len() <= MAX_PLANS);
            if i == MAX_PLANS + 7 {
                assert!(!c.plans.contains(&0));
            }
            let plan = c.plan(i, 0).unwrap();
            assert_eq!(plan.formulas.len(), 1);
            assert!(c.rendered.contains(&plan.formulas[0].0));
            let block =
                gpui_base::text::CodeBlock::from_code(format!("value = {i}"), Some("python"));
            assert!(!c.highlighter(i, 0).unwrap()(&block).is_empty());
        });
    }
    app.quit();
}
