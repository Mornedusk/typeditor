//! The transcript belongs to a workspace conversation, independently of the
//! harness transport currently answering it.
use super::*;
use settings::Label as L;
use typeditor_ai::{QuoteAnchor, SessionCommand, SessionEvent};
mod cards;
mod handoff;
mod highlight;
mod live;
mod math;
mod proposals;
mod review;
pub(super) use live::{Connection, Submission};
pub(super) use review::{Comment, CommentEditor, Excerpt, Review};
use typeditor_editor::view::InlineDiffHunk;

use gpui_component::text::{
    MarkdownExtensions, MarkdownNode, MarkdownParseContext, MarkdownPlugin, markdown_ast::Node,
};

pub(super) mod prompt;
use prompt::Prompt;
type FileLink = (PathBuf, Option<(usize, usize)>);
fn local_link(href: &str) -> Option<FileLink> {
    let url = url::Url::parse(href).ok()?;
    if url.scheme() != "file" || url.host().is_some() || url.query().is_some() {
        return None;
    }
    let path = url.to_file_path().ok()?;
    let lines = if let Some(f) = url.fragment() {
        let (a, b) = f.split_once('-').unwrap_or((f, f));
        let start = a.strip_prefix('L')?.parse::<usize>().ok()?.checked_sub(1)?;
        let end = b.strip_prefix('L')?.parse::<usize>().ok()?.checked_sub(1)?;
        if end < start {
            return None;
        }
        Some((start, end))
    } else {
        None
    };
    Some((path, lines))
}

pub(super) fn copy_verified(text: &str, cx: &mut App) -> bool {
    if text.is_empty() {
        return false;
    }
    cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
    cx.read_from_clipboard()
        .and_then(|item| item.text())
        .as_deref()
        == Some(text)
}

#[derive(IntoElement)]
struct CopyText {
    key: SharedString,
    text: SharedString,
    label: String,
    copied: String,
    color: u32,
    code: bool,
    hover: u32,
    caption: bool,
    reduced: bool,
}
impl RenderOnce for CopyText {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let latch = w.use_keyed_state(self.key.clone(), cx, |_, _| motion::CopyFeedback::default());
        let done = latch.read(cx).confirmed.is_some();
        let reduced = self.reduced || cx.reduce_motion() || !w.is_visible();
        let (p, active) = latch.update(cx, |feedback, _| feedback.sample(Instant::now(), reduced));
        if active {
            w.request_animation_frame();
        }
        let label = if done { self.copied } else { self.label };
        let selector = self.key.clone();
        row()
            .id(self.key)
            .debug_selector(move || selector.to_string())
            .tab_index(0)
            .cursor_pointer()
            .h(px(20.))
            .min_w(px(20.))
            .rounded(px(4.))
            .when(!self.code, |d| d.size(px(24.)))
            .hover(move |d| d.bg(rgb(self.hover)))
            .when(self.caption, |d| d.px(px(6.)))
            .justify_center()
            .gap(px(4.))
            .text_size(px(12.))
            .text_color(rgb(self.color))
            .icon_hint(label.clone())
            .child(
                div()
                    .relative()
                    .size(px(14.))
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .opacity(1. - p)
                            .child(chrome::icon("copy", 14., self.color)),
                    )
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .opacity(p)
                            .child(chrome::icon("check", 14., self.color)),
                    ),
            )
            .when(self.caption, |d| d.child(label))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                if !copy_verified(&self.text, cx) {
                    return;
                }
                latch.update(cx, |at, cx| {
                    let now = Instant::now();
                    at.confirmed = Some(now);
                    cx.notify();
                    cx.spawn(async move |weak, cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(1200))
                            .await;
                        let _ = weak.update(cx, |at, cx| {
                            if at.confirmed == Some(now) {
                                at.confirmed = None;
                                cx.notify()
                            }
                        });
                    })
                    .detach()
                });
            })
    }
}

pub(super) struct Conversation {
    messages: Vec<Message>,
    turn: Turn,
    pub(super) math: math::MathCache,
    review_source: Option<(WeakEntity<EditorView>, usize)>,
    pub(super) scroll: ListState,
}
impl Default for Conversation {
    fn default() -> Self {
        Self {
            messages: vec![],
            turn: Turn::Idle,
            review_source: None,
            math: Default::default(),
            scroll: ListState::new(0, ListAlignment::Top, px(90.)),
        }
    }
}
/// A submitted turn owns its optimistic transcript row and the rollback
/// data until the peer provides content or confirms completion.
#[derive(Default)]
enum Turn {
    #[default]
    Idle,
    Awaiting(Flight),
    Streaming(Flight),
    Cancelling(Flight),
}

impl Turn {
    fn take(&mut self) -> Option<Flight> {
        match std::mem::take(self) {
            Self::Streaming(f) | Self::Cancelling(f) | Self::Awaiting(f) => Some(f),
            Self::Idle => None,
        }
    }
    fn started(&mut self) {
        if matches!(self, Self::Awaiting(_))
            && let Some(f) = self.take()
        {
            *self = Self::Streaming(f);
        }
    }
}

struct Flight {
    target: Option<proposals::Target>,
    pending_submission: Option<live::Backup>,
    root: PathBuf,

    proposals: Vec<proposals::Proposal>,
}
#[derive(Default)]
struct Message {
    prompt: Prompt,
    quotes: Vec<QuoteAnchor>,
    requests: Vec<cards::Request>,
    summary: Block,
    expanded: bool,
    steps: Timeline,
    tools_open: bool,
    started: Option<Instant>,
    completed: Option<(Duration, SharedString)>,
    text: Block,
    error: Option<SharedString>,
    // A boundary belongs to the preceding turn. It never consumes a turn
    // index, so quotes, tool cards, math plans and review anchors stay valid.
    divider_after: Option<SharedString>,
    unaccepted: bool,
}

#[derive(Default)]
struct Timeline {
    rows: Vec<ToolStep>,
    by_id: HashMap<String, usize>,
}
impl Timeline {
    fn observe(&mut self, id: Option<String>, step: ToolStep) {
        let index = id.map(|key| *self.by_id.entry(key).or_insert(self.rows.len()));
        if let Some(row) = index.and_then(|i| self.rows.get_mut(i)) {
            *row = step;
        } else {
            self.rows.push(step);
        }
    }
    fn label(&self, en: bool) -> String {
        let calls = self.by_id.len();
        let events = self.rows.len() - calls;
        let mut parts = Vec::new();
        if calls > 0 {
            parts.push(if en {
                format!("{calls} tool call{}", if calls == 1 { "" } else { "s" })
            } else {
                format!("已调用 {calls} 次工具")
            });
        }
        if events > 0 {
            parts.push(if en {
                format!("{events} event{}", if events == 1 { "" } else { "s" })
            } else {
                format!("{events} 条事件")
            });
        }
        parts.join(" · ")
    }
}

#[derive(Default)]
struct ToolStep {
    done: bool,
    name: SharedString,
    detail: SharedString,
    status: Option<SharedString>,
    input: Option<SharedString>,
    output: Option<SharedString>,
    exit_code: Option<i32>,
}

impl ToolStep {
    fn summary(&self) -> SharedString {
        if !self.detail.is_empty() {
            return self.detail.clone();
        }
        if let Some(code) = self.exit_code {
            return format!("{} ({code})", self.status.as_deref().unwrap_or(&self.name)).into();
        }
        self.status
            .as_ref()
            .or(self.output.as_ref())
            .or(self.input.as_ref())
            .cloned()
            .unwrap_or_default()
    }
}
impl Message {
    fn duration_label(&self, en: bool) -> String {
        let secs = self
            .completed
            .as_ref()
            .map(|(t, _)| *t)
            .or_else(|| self.started.map(|t| t.elapsed()))
            .unwrap_or_default()
            .as_secs();
        let duration = match (en, secs >= 60) {
            (true, true) => format!("{}m {}s", secs / 60, secs % 60),
            (true, false) => format!("{secs}s"),
            (false, true) => format!("{} 分 {} 秒", secs / 60, secs % 60),
            (false, false) => format!("{secs} 秒"),
        };
        let action = match (en, self.summary.is_empty()) {
            (true, true) => "Worked for",
            (true, false) => "Thought for",
            (false, true) => "工作了",
            (false, false) => "思考了",
        };
        format!("{action} {duration}")
    }
}
/// Only the active tail is mutable. Archived blocks clone an Arc at paint.
#[derive(Default)]
struct Block {
    tail: String,
    frozen: SharedString,
}
impl Block {
    fn finish(&mut self) {
        self.frozen = std::mem::take(&mut self.tail).into();
    }
    fn display(&self) -> SharedString {
        if self.tail.is_empty() {
            self.frozen.clone()
        } else {
            self.tail.clone().into()
        }
    }
    fn is_empty(&self) -> bool {
        self.tail.is_empty() && self.frozen.is_empty()
    }
}
impl Conversation {
    fn mark_switch(&mut self, label: String) {
        if let Some(message) = self.messages.last_mut() {
            message.divider_after = Some(label.into());
            self.scroll.set_follow_mode(FollowMode::Tail);
        }
    }
    pub fn cancelling(&self) -> bool {
        matches!(self.turn, Turn::Cancelling(_))
    }
    pub fn running(&self) -> bool {
        !matches!(self.turn, Turn::Idle)
    }
    pub fn waiting(&self) -> bool {
        matches!(self.turn, Turn::Streaming(_))
            && self
                .messages
                .last()
                .is_some_and(|m| m.requests.iter().any(cards::Request::open))
    }
}
impl Workbench {
    fn chat_action(
        &self,
        id: impl Into<ElementId>,
        glyph: &'static str,
        label: impl Into<SharedString>,
        active: bool,
        cx: &mut Cx,
        callback: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        let label = label.into();
        self.action(id, "", active, cx, callback)
            .aria_label(label.clone())
            .text_size(px(12.))
            .text_color(rgb(self.ui().text_secondary))
            .gap(px(4.))
            .h(px(24.))
            .line_height(px(18.))
            .rounded(px(4.))
            .child(chrome::icon(glyph, 14., self.ui().text_secondary).flex_shrink_0())
            .when(!label.is_empty(), |d| {
                d.child(div().min_w_0().truncate().child(label))
            })
    }

    fn chat_width(&self) -> Pixels {
        px(
            (self.layout.grid.assistant_width - 2. * typeditor_theme::contracts::PANE_PADDING_X)
                .max(0.),
        )
    }

    fn inline_code_style(&self) -> StyleRefinement {
        // TextView paints the whole padded code fragment, ignoring margins.
        // A solid, zero-blur inset plate leaves real transparent edges without
        // inserting spacer characters or replacing selectable text with objects.
        let gap = px(prompt::INLINE_GAP);
        StyleRefinement::default()
            .px(px(4.) + gap)
            .py(gap)
            .bg(transparent_black())
            .shadow(vec![
                BoxShadow::new(px(0.), px(0.), rgb(self.ui().bg_elevated).into())
                    .spread_radius(-gap),
            ])
            .rounded(px(4.))
            .font_family("monospace")
            .text_size(px(12.))
    }

    fn markdown_style(&self, cx: &App) -> gpui_base::text::TextViewStyle {
        let ui = self.ui();
        gpui_base::text::TextViewStyle::from_theme(cx.global::<gpui_base::Theme>())
            .with_code_background(transparent_black())
            .with_paragraph_gap(rems(0.5))
            .with_foreground(rgb(ui.text_primary).into())
            .with_muted_foreground(rgb(ui.text_secondary).into())
            .with_link(rgb(self.theme.link()).into())
            .with_border(rgb(ui.border_subtle).into())
            .with_heading(|level| {
                StyleRefinement::default()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(match level {
                        1 => 16.,
                        2 => 15.,
                        _ => 14.,
                    }))
            })
            .with_code_block(
                StyleRefinement::default()
                    .bg(rgb(ui.bg_canvas))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(ui.border_subtle))
                    .pt(px(38.))
                    .text_size(px(12.))
                    .line_height(px(19.))
                    .px(px(10.))
                    .pb_2(),
            )
    }

    fn markdown(
        &self,
        id: (&'static str, usize),
        source: SharedString,
        prompt: Option<&Prompt>,
        cx: &Cx,
    ) -> impl IntoElement + use<> {
        use gpui_base::text::{TextView, TextViewMotion};
        let ui = self.ui();
        let weak = cx.weak_entity();
        let selection = weak.clone();
        let generation = self.live.generation;
        let reduced = self.settings.reduce;
        let code_label = self.t(K::CopyCode);
        let border = self.theme.action_border();
        let column = self.chat_width();
        let hover = self.theme.toolbar_hover_bg();
        let copied = self.t(K::Copied);
        let extensions = MarkdownExtensions::default().raw_html(false);
        let (source, extensions) = if let Some(p) = prompt {
            (
                source,
                extensions.plugin(prompt::References {
                    nodes: p.nodes.clone(),
                    ui,
                }),
            )
        } else {
            self.assistant
                .chat
                .math
                .extensions(id.1, source, weak.clone(), extensions)
        };
        let displayed = source.clone();
        TextView::markdown(id, source)
            .markdown_extensions(extensions)
            .selectable(true)
            .scrollable(false)
            .motion(
                TextViewMotion::default()
                    .with_stream_fade(Duration::from_millis(u64::from(!self.settings.reduce) * 90)),
            )
            .style(self.markdown_style(cx))
            .inline_code_style(self.inline_code_style())
            .when_some(
                prompt
                    .is_none()
                    .then(|| self.assistant.chat.math.highlighter(id.1))
                    .flatten(),
                |view, highlighter| view.shared_code_block_highlighter(highlighter),
            )
            .code_block_actions(move |block, w, _| {
                let measure = |text: &str| surface::advance(w, text, 12.);
                // Leave the same room for the copy confirmation as the resting label.
                let copy_width =
                    px(16. + 4. + 12. + 14. + 4.) + measure(&code_label).max(measure(&copied));
                row()
                    .debug_selector(|| "code-actions".into())
                    .h(px(24.))
                    .p(px(1.))
                    .rounded(px(6.))
                    .bg(rgb(ui.bg_elevated))
                    .border_1()
                    .border_color(rgb(border))
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(rgb(ui.text_secondary))
                    .when_some(
                        block.lang().filter(|lang| {
                            !lang.is_empty() && column >= copy_width + px(13.) + measure(lang)
                        }),
                        |bar, lang| {
                            bar.child(div().flex_shrink_0().px(px(6.)).child(lang))
                                .child(div().w(px(1.)).h(px(14.)).bg(rgb(border)))
                        },
                    )
                    .child(CopyText {
                        key: "copy-code".into(),
                        hover,
                        code: true,
                        text: block.code(),
                        color: ui.text_secondary,
                        label: code_label.clone(),
                        copied: copied.clone(),
                        caption: column >= copy_width,
                        reduced,
                    })
            })
            .on_selection_change(move |sel, w, cx| {
                if id.0 != "answer" {
                    return;
                }
                let _ = selection.update(cx, |s, cx| {
                    if s.live.generation != generation {
                        return;
                    }
                    let item = s.assistant.chat.scroll.bounds_for_item(id.1);
                    let review = &mut s.assistant.review;
                    if sel.is_none()
                        && review
                            .selection
                            .as_ref()
                            .is_none_or(|x| x.anchor.turn_index != id.1)
                    {
                        return;
                    }
                    review.selection = sel.filter(|sel| !sel.text.is_empty()).map(|sel| {
                        let mut excerpt = Excerpt::reply(
                            id.1,
                            sel.source_range
                                .as_ref()
                                .and_then(|r| displayed.get(r.clone()))
                                .filter(|raw| raw.trim() == sel.text)
                                .map_or_else(|| sel.text.clone(), str::to_owned),
                            sel.position.unwrap_or_else(|| w.mouse_position()),
                        );
                        excerpt.locate(
                            review
                                .drag_start
                                .filter(|(i, _)| *i == id.1)
                                .map(|(_, p)| p),
                            item,
                        );
                        excerpt
                    });
                    cx.notify();
                });
            })
            .on_link_click(move |href, _, w, cx| {
                if let Some((path, lines)) = local_link(href) {
                    let _ = weak.update(cx, |s, cx| {
                        let Some(root) = s.assistant.origin.clone() else {
                            return;
                        };
                        work(
                            w,
                            cx,
                            move || {
                                let path = typeditor_core::vfs::canonical_root(&path).ok()?;
                                (path.is_file() && path.starts_with(&root)).then_some((path, root))
                            },
                            move |s, res, w, cx| {
                                if let Some((path, root)) = res {
                                    if s.assistant.origin.as_ref() == Some(&root) {
                                        s.navigate_target(path, None, lines, w, cx)
                                    }
                                } else {
                                    s.notify_error(K::OpenFailed, "Invalid workspace file link", cx)
                                }
                            },
                        );
                    });
                } else if url::Url::parse(href)
                    .is_ok_and(|u| matches!(u.scheme(), "https" | "http"))
                {
                    cx.open_url(href)
                }
            })
    }
    fn chat_copy(&self, id: String, text: SharedString) -> CopyText {
        CopyText {
            key: id.into(),
            text,
            color: self.ui().text_secondary,
            label: self.t(K::Copy),
            copied: self.t(K::Copied),
            code: false,
            hover: self.theme.toolbar_hover_bg(),
            caption: false,
            reduced: self.settings.reduce,
        }
    }
    pub(super) fn conversation(&self, cx: &mut Cx) -> impl IntoElement + use<> {
        let chat = &self.assistant.chat;
        let n = chat.messages.len().max(1);
        let prev = chat.scroll.item_count();
        if n != prev {
            chat.scroll
                .splice(n.min(prev)..prev, n.saturating_sub(prev));
        }
        let weak = cx.weak_entity();
        list(chat.scroll.clone(), move |i, w, cx| {
            weak.update(cx, |s, cx| {
                s.prepare_math(i, w, cx);
                s.message_view(i, w, cx).into_any_element()
            })
            .unwrap_or_else(|_| div().into_any_element())
        })
        .size_full()
    }
    fn message_view(&self, i: usize, w: &mut Window, cx: &mut Cx) -> Div {
        let chat = &self.assistant.chat;
        let ui = self.ui();
        let mut list = col()
            .pb_2()
            .gap(px(6.))
            .min_w_0()
            .w_full()
            .text_size(px(13.))
            .line_height(px(21.));
        if chat.messages.is_empty() {
            return list
                .text_size(px(12.))
                .text_color(rgb(ui.text_secondary))
                .child(self.settings.label(L::AssistantHint));
        }
        if let Some(m) = chat.messages.get(i) {
            let tools = self
                .motion
                .tools
                .get(&i)
                .map_or(f32::from(m.tools_open), |t| t.value());
            let latest = i + 1 == chat.messages.len();
            let expanded = if latest {
                self.assistant.trace_open
            } else {
                m.expanded
            };
            let progress = if latest {
                self.motion.ai_trace.value()
            } else {
                self.motion
                    .summaries
                    .get(&i)
                    .map_or(f32::from(m.expanded), |t| t.value())
            };
            let duration = m.duration_label(self.settings.english);
            list = list
                .child(
                    row()
                        .group("user-message")
                        .w_full()
                        .justify_end()
                        .gap(px(8.))
                        .mt_2()
                        .child(
                            div()
                                .invisible()
                                .group_hover("user-message", |d| d.visible())
                                .child(
                                    self.chat_copy(
                                        format!("copy-user-{i}"),
                                        m.prompt.plain.clone(),
                                    ),
                                ),
                        )
                        .child(
                            div()
                                .debug_selector(move || format!("user-bubble-{i}"))
                                .min_w_0()
                                .max_w(relative(0.84))
                                .rounded(px(8.))
                                .border_1()
                                .border_color(rgb(ui.border_subtle))
                                .bg(rgb(ui.bg_elevated))
                                .px(px(12.))
                                .py(px(8.))
                                .children(m.quotes.iter().enumerate().map(|(j, q)| {
                                    col()
                                        .debug_selector(move || format!("sent-quote-{i}-{j}"))
                                        .border_l(px(3.))
                                        .border_color(rgb(ui.accent_brand))
                                        .pl_2()
                                        .child(
                                            div()
                                                .text_color(rgb(ui.text_secondary))
                                                .child(q.excerpt.clone()),
                                        )
                                        .children(q.comment.clone())
                                }))
                                .child(self.markdown(
                                    ("user", i),
                                    m.prompt.markup.clone(),
                                    Some(&m.prompt),
                                    cx,
                                )),
                        ),
                )
                .when(latest && chat.running() && !chat.waiting(), |d| {
                    d.child(self.ambient_strip())
                })
                .when(m.summary.is_empty() && m.completed.is_some(), |d| {
                    d.child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(ui.text_secondary))
                            .h(px(24.))
                            .line_height(px(18.))
                            .flex()
                            .items_center()
                            .child(duration.clone()),
                    )
                })
                .when(!m.summary.is_empty(), |d| {
                    d.child(row().child(self.chat_action(
                        ("thinking", i),
                        if expanded {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        duration,
                        expanded,
                        cx,
                        move |s, _, cx| {
                            if i + 1 == s.assistant.chat.messages.len() {
                                s.assistant.trace_open = !s.assistant.trace_open;
                            } else if let Some(old) = s.assistant.chat.messages.get_mut(i) {
                                s.motion
                                    .summaries
                                    .entry(i)
                                    .or_insert_with(|| motion::Track::at(old.expanded));
                                old.expanded = !old.expanded;
                            }
                            cx.notify();
                        },
                    )))
                    .when(progress > 0., |d| {
                        d.child(
                            div()
                                .id(("progress", i))
                                .max_h(px(140. * progress))
                                .overflow_y_scroll()
                                .text_size(px(12.))
                                .text_color(rgb(ui.text_secondary))
                                .child(m.summary.display()),
                        )
                    })
                })
                .when(!m.steps.rows.is_empty(), |d| {
                    let label = m.steps.label(self.settings.english);
                    d.child(row().child(self.chat_action(
                        ("tool-toggle", i),
                        if m.tools_open {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        label,
                        m.tools_open,
                        cx,
                        move |s, _, cx| {
                            if let Some(message) = s.assistant.chat.messages.get_mut(i) {
                                s.motion
                                    .tools
                                    .entry(i)
                                    .or_insert_with(|| motion::Track::at(message.tools_open));
                                message.tools_open = !message.tools_open;
                                cx.notify()
                            }
                        },
                    )))
                    .when(tools > 0., |d| {
                        d.children(m.steps.rows.iter().map(|step| {
                            row()
                                .opacity(tools)
                                .h(px(24. * tools))
                                .line_height(px(18.))
                                .overflow_hidden()
                                .text_size(px(12.))
                                .gap(px(8.))
                                .text_color(rgb(ui.text_secondary))
                                .child(div().flex_1().min_w_0().truncate().child(step.name.clone()))
                                .child(
                                    div()
                                        .max_w(relative(0.65))
                                        .truncate()
                                        .bg(rgb(ui.bg_elevated))
                                        .px_1()
                                        .rounded(px(4.))
                                        .text_color(rgb(if step.done {
                                            ui.text_secondary
                                        } else {
                                            ui.accent_fg
                                        }))
                                        .child(step.summary()),
                                )
                        }))
                    })
                })
                .children(
                    m.requests
                        .iter()
                        .enumerate()
                        .map(|(j, r)| self.request_card(i, j, r, w, cx)),
                )
                .when(!m.text.is_empty(), |d| {
                    d.child(
                        div()
                            .debug_selector(move || format!("assistant-prose-{i}"))
                            .capture_any_mouse_down(cx.listener(
                                move |s, e: &MouseDownEvent, _, cx| {
                                    if e.button == MouseButton::Left {
                                        let r = &mut s.assistant.review;
                                        r.drag_start = Some((i, e.position));
                                        if r.selection.take().is_some() {
                                            cx.notify();
                                        }
                                    }
                                },
                            ))
                            .w_full()
                            .min_w_0()
                            .line_height(px(21.))
                            .child(self.markdown(("answer", i), m.text.display(), None, cx)),
                    )
                })
                .when_some(m.completed.as_ref(), |d, (_, stamp)| {
                    d.child(
                        row()
                            .h(px(24.))
                            .line_height(px(18.))
                            .gap(px(4.))
                            .text_size(px(12.))
                            .text_color(rgb(ui.text_secondary))
                            .when(!m.text.is_empty(), |d| {
                                d.child(self.chat_copy(format!("copy-reply-{i}"), m.text.display()))
                                    .children(self.footer_actions(i, cx))
                            })
                            .child(
                                div()
                                    .ml(px(4.))
                                    .font_features(FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
                                    .child(stamp.clone()),
                            ),
                    )
                })
                .when_some(m.error.as_ref(), |d, e| {
                    d.child(div().text_color(rgb(ui.diagnostic_error)).child(e.clone()))
                })
                .children(m.divider_after.iter().map(|label| {
                    let rule = || div().flex_1().h(px(1.)).bg(rgb(ui.border_subtle));
                    row()
                        .debug_selector(move || format!("chat-divider-{i}-0"))
                        .w_full()
                        .gap(px(8.))
                        .justify_center()
                        .child(rule())
                        .child(
                            div()
                                .debug_selector(move || format!("chat-divider-label-{i}-0"))
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(rgb(ui.text_secondary))
                                .px(px(6.))
                                .rounded(px(4.))
                                .bg(rgb(ui.bg_elevated))
                                .child(label.clone()),
                        )
                        .child(rule())
                }));
        }
        list
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn wave6_chat_renders_selectable_markdown_copies_and_opens_local_lines() {
    use super::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("One\nSecond\nLast");
    let body = "**Answer**\n\nA paragraph with $x+y$ and `code`.\n\n```rust\nlet x = 1;\n```";
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.assistant.chat.messages.push(Message {
                prompt: Prompt::new(vec![prompt::MessageNode::Text("Ask".into())]),
                text: Block {
                    frozen: body.into(),
                    ..Default::default()
                },
                completed: Some((Duration::from_secs(3), "12:34".into())),
                ..Default::default()
            });
            cx.notify()
        })
    });
    v.run_until_parked();
    let user = v.debug_bounds("user-bubble-0").unwrap();
    let answer = v.debug_bounds("assistant-prose-0").unwrap();
    assert!(user.left() > answer.left() && user.right() <= answer.right() + px(1.));
    let copy = v.debug_bounds("copy-reply-0").unwrap();
    v.simulate_click(copy.center(), Default::default());
    v.run_until_parked();
    v.update(|w, cx| {
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some(body)
        );
        assert!(!copy_verified("", cx));
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some(body)
        );
        let path = dir.0.join("main.typ");
        let href = format!("{}#L2-L3", url::Url::from_file_path(&path).unwrap());
        let (file, lines) = local_link(&href).unwrap();
        assert_eq!(file, path);
        assert_eq!(lines, Some((1, 2)));
        shell.update(cx, |s, cx| s.navigate_target(file, None, lines, w, cx));
    });
    v.run_until_parked();
    v.update(|_, cx| {
        assert_eq!(
            shell
                .read(cx)
                .editor()
                .unwrap()
                .read(cx)
                .selected_text()
                .unwrap()
                .0,
            "Second\nLast"
        )
    });
    assert!(local_link("file://remote.example/project.typ#L1").is_none());
    assert!(local_link("file:///C:/main.typ#L0").is_none());
    app.quit();
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn wave6_tool_calls_keep_order_across_parallel_updates() {
    let read = |detail: &str, done| ToolStep {
        name: "read".into(),
        detail: detail.to_owned().into(),
        done,
        input: Some("main.typ".into()),
        output: done.then(|| "hello".into()),
        status: Some(if done { "completed" } else { "running" }.into()),
        exit_code: done.then_some(0),
    };
    let mut single = Timeline::default();
    for done in [false, true] {
        single.observe(Some("one".into()), read("", done));
    }
    assert_eq!(single.label(true), "1 tool call");
    assert!(single.rows[0].done);
    assert_eq!(single.rows[0].summary().as_ref(), "completed (0)");
    assert_eq!(single.rows[0].input.as_deref(), Some("main.typ"));
    assert_eq!(single.rows[0].output.as_deref(), Some("hello"));
    let mut steps = Timeline::default();
    for (id, done) in [("a", false), ("b", false), ("a", true)] {
        steps.observe(Some(id.into()), read(id, done));
    }
    assert_eq!(steps.label(true), "2 tool calls");
    assert_eq!(steps.rows.len(), 2);
    assert!(steps.rows[0].done && !steps.rows[1].done);
    assert_eq!(steps.rows[0].detail.as_ref(), "a");
    let mut anon = Timeline::default();
    for done in [false, true] {
        anon.observe(None, read("", done));
    }
    assert_eq!(anon.label(true), "2 events");
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn wave6_copy_feedback_respects_reduced_motion_and_sleeps_during_hold() {
    let mut state = motion::CopyFeedback::default();
    let now = Instant::now();
    state.confirmed = Some(now);
    assert_eq!(state.sample(now, false), (0., true));
    let at = |ms| now + Duration::from_millis(ms);
    for ms in [30, 60] {
        let (p, active) = state.sample(at(ms), false);
        assert!(p > 0. && p < 1. && active);
    }
    assert_eq!(state.sample(at(90), false), (1., false));
    assert_eq!(state.sample(at(1199), false), (1., false));
    state.confirmed = None;
    assert!(state.sample(at(1200), false).1);
    assert_eq!(state.sample(at(1201), true), (0., false));
    state.confirmed = Some(at(1202));
    assert_eq!(state.sample(at(1202), true), (1., false));
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn wave6_frozen_references_distinguish_literals_folders_duplicate_names_and_selections() {
    use super::tests::{WORKFLOW, project_window};
    use typeditor_sidebar::panels::DraggedWorkspacePath;
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("First\nLast");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.settings.assistant_width = Some(620.);
            s.assistant
                .draft
                .update(cx, |d, cx| d.insert("@main.typ ", w, cx));
            for (path, is_dir) in [("a/main.typ", false), ("b/main.typ", false), ("docs", true)] {
                s.drop_reference(
                    &DraggedWorkspacePath {
                        path: path.into(),
                        is_dir,
                        label: path.into(),
                    },
                    w,
                    cx,
                );
            }
            s.editor().unwrap().update(cx, |e, cx| e.select_all(w, cx));
            s.attach_reference(w, cx);
            cx.notify();
        })
    });
    v.run_until_parked();
    assert!(v.debug_bounds("inline-reference-10").is_some());
    let expected = "@main.typ @a/main.typ@b/main.typ@docs@main.typ:L1-2";
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let request = s.chat_request(false, cx).unwrap();
            let prompt = request.prompt;
            assert_eq!(prompt.plain.as_ref(), expected);
            assert_eq!(request.contexts.len(), 4);
            assert_eq!(request.contexts[3].content, "First\nLast");
            s.assistant.chat.messages.push(Message {
                prompt,
                ..Default::default()
            });
            s.assistant.draft.update(cx, |d, cx| d.set_value("", w, cx));
            s.assistant.references.clear();
            s.editor()
                .unwrap()
                .update(cx, |e, cx| e.select_range(0..5, w, cx));
            cx.notify();
        })
    });
    v.run_until_parked();
    assert!(v.debug_bounds("history-file-generic-0").is_none());
    let wrap = v.debug_bounds("history-wrap-1").unwrap();
    let pill = v.debug_bounds("history-file-generic-1").unwrap();
    assert_eq!(pill.left() - wrap.left(), px(3.));
    assert_eq!(wrap.right() - pill.right(), px(3.));
    for id in [
        "history-file-generic-1",
        "history-file-generic-2",
        "history-folder-3",
        "history-file-typst-4",
    ] {
        assert!(v.debug_bounds(id).is_some(), "{id}");
    }
    v.update(|_, cx| {
        assert_eq!(
            shell.read(cx).assistant.chat.messages[0]
                .prompt
                .plain
                .as_ref(),
            expected
        )
    });
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
mod tests;
