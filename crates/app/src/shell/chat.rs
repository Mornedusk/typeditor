//! The transcript belongs to a workspace conversation, independently of the
//! harness transport currently answering it.
use super::*;
use typeditor_ai::{QuoteAnchor, SessionCommand, SessionEvent};
pub(super) mod ai_text;
mod cards;
mod handoff;
mod highlight;
pub(super) mod images;
mod live;
mod math;
mod queue;
mod review;
mod timeline;
mod tools;
pub(super) use live::{Connection, Submission};
pub(super) use review::{Comment, CommentEditor, Excerpt, Review};
use std::collections::{HashSet, VecDeque};
use timeline::{ToolStep, TurnSegment};
use typeditor_theme::contracts::{MotionKind, MotionTransition};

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
    mode: ThemeMode,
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
            .map(|d| keyboard_focus(d, self.mode))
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
    pub(super) images: images::ImageState,
    pub(super) followups: queue::FollowUps,
    retry: VecDeque<(usize, live::RetryPrompt)>,
    selection_segment: Option<(usize, Option<usize>)>,
    pub(super) scroll: ListState,
}
impl Default for Conversation {
    fn default() -> Self {
        Self {
            messages: vec![],
            turn: Turn::Idle,
            math: Default::default(),
            images: Default::default(),
            followups: Default::default(),
            retry: VecDeque::new(),
            selection_segment: None,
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
    pending_submission: Option<live::Backup>,
    retry: live::RetryPrompt,
    retrying: bool,
    accepted: bool,
}
#[derive(Default)]
struct Message<R = Vec<cards::Request>> {
    prompt: Prompt,
    quotes: Vec<QuoteAnchor>,
    requests: R,
    segments: Vec<TurnSegment>,
    tool_indices: HashMap<String, usize>,
    images: Vec<images::Photo>,
    open_work: HashSet<usize>,
    started: Option<Instant>,
    completed: Option<(Duration, SharedString)>,
    text: Block,
    error: Option<SharedString>,
    // A boundary belongs to the preceding turn. It never consumes a turn
    // index, so quotes, tool cards, math plans and review anchors stay valid.
    divider_after: Option<SharedString>,
    unaccepted: bool,
    retry_plain: bool,
}

impl<R> Message<R> {
    fn map_requests<S>(self, map: impl FnOnce(R) -> S) -> Message<S> {
        Message {
            prompt: self.prompt,
            quotes: self.quotes,
            requests: map(self.requests),
            segments: self.segments,
            tool_indices: self.tool_indices,
            images: self.images,
            open_work: self.open_work,
            started: self.started,
            completed: self.completed,
            text: self.text,
            error: self.error,
            divider_after: self.divider_after,
            unaccepted: self.unaccepted,
            retry_plain: self.retry_plain,
        }
    }
}
/// Only the active tail is mutable. Archived blocks clone an Arc at paint.
#[derive(Default)]
struct Block {
    tail: String,
    frozen: SharedString,
    markdown: std::cell::RefCell<Option<(usize, SharedString)>>,
}
impl Block {
    fn adopt_frozen(&mut self, source: SharedString) {
        self.markdown.get_mut().take();
        self.tail = String::new();
        self.frozen = source;
    }
    fn finish(&mut self) {
        self.markdown.get_mut().take();
        if !self.tail.is_empty() {
            self.frozen = std::mem::take(&mut self.tail).into();
        }
    }
    fn display(&self) -> SharedString {
        if self.tail.is_empty() {
            self.frozen.clone()
        } else {
            self.tail.clone().into()
        }
    }
    fn markdown_display(&self) -> SharedString {
        let mut cached = self.markdown.borrow_mut();
        if self.tail.is_empty() {
            cached.take();
            return self.frozen.clone();
        }
        let len = self.tail.len();
        if let Some((size, display)) = cached.as_ref()
            && *size == len
        {
            return display.clone();
        }
        let display: SharedString = match math::stabilize_streaming_markdown(&self.tail) {
            std::borrow::Cow::Borrowed(source) => source.into(),
            std::borrow::Cow::Owned(source) => source.into(),
        };
        *cached = Some((len, display.clone()));
        display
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
    pub(in crate::shell) fn has_pending_followups(&self) -> bool {
        !self.followups.is_empty()
    }
    pub fn waiting(&self) -> bool {
        matches!(self.turn, Turn::Streaming(_))
            && self
                .messages
                .last()
                .is_some_and(|m| m.requests.iter().any(cards::Request::open))
    }
    pub(super) fn streaming(&self) -> bool {
        matches!(self.turn, Turn::Streaming(_))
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
        segment: Option<usize>,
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
        let mode = self.theme.mode();
        let hover = self.theme.toolbar_hover_bg();
        let copied = self.t(K::Copied);
        let extensions = MarkdownExtensions::default().raw_html(false);
        let answer = id.0 == "answer";
        let reasoning = id.0 == "reasoning";
        let (source, extensions) = if let Some(p) = prompt {
            (
                source,
                extensions.plugin(prompt::References {
                    nodes: p.nodes.clone(),
                    ui,
                }),
            )
        } else if answer && let Some(segment) = segment {
            self.assistant
                .chat
                .math
                .extensions(id.1, segment, source, weak.clone(), extensions)
        } else {
            (source, extensions)
        };
        let displayed = source.clone();
        let mut style = self.markdown_style(cx);
        if reasoning {
            style = style.with_foreground(rgb(ui.text_secondary).into());
        }
        TextView::markdown(id, source)
            .markdown_extensions(extensions)
            .selectable(true)
            .scrollable(false)
            .motion(
                TextViewMotion::default()
                    .with_stream_fade(Duration::from_millis(u64::from(!reduced) * 140)),
            )
            .style(style)
            .inline_code_style(self.inline_code_style())
            .when_some(
                segment
                    .filter(|_| answer)
                    .and_then(|segment| self.assistant.chat.math.highlighter(id.1, segment)),
                |view, highlighter| view.shared_code_block_highlighter(highlighter),
            )
            .code_block_actions(move |block, w, _| {
                let measure = |text: &str| surface::advance(w, text, 12.);
                // Leave the same room for the copy confirmation as the resting label.
                let copy_width =
                    px(16. + 4. + 12. + 14. + 4.) + measure(&code_label).max(measure(&copied));
                row()
                    .debug_selector(|| "code-actions".into())
                    .h(px(28.))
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
                                .child(div().w(px(1.)).h(px(14.)).bg(rgb(ui.border_subtle)))
                        },
                    )
                    .child(CopyText {
                        mode,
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
                if !answer {
                    return;
                }
                let _ = selection.update(cx, |s, cx| {
                    if s.live.generation != generation {
                        return;
                    }
                    let item = s.assistant.chat.scroll.bounds_for_item(id.1);
                    let review = &mut s.assistant.review;
                    let owner = &mut s.assistant.chat.selection_segment;
                    if sel.is_none() && *owner != Some((id.1, segment)) {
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
                    *owner = review.selection.as_ref().map(|_| (id.1, segment));
                    cx.notify();
                });
            })
            .on_link_click(move |href, _, w, cx| {
                if href == math::STREAMING_LINK {
                    return;
                }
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
            mode: self.theme.mode(),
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
        div()
            .id(("chat-transcript", self.live.generation))
            .size_full()
            .child(
                list(chat.scroll.clone(), move |i, w, cx| {
                    weak.update(cx, |s, cx| {
                        s.prepare_math(i, w, cx);
                        s.message_view(i, w, cx).into_any_element()
                    })
                    .unwrap_or_else(|_| div().into_any_element())
                })
                .size_full(),
            )
    }
    fn disclosure_progress(
        &self,
        key: &'static str,
        (turn, segment): (usize, usize),
        expanded: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) -> f32 {
        let now = cx.background_executor().now();
        let reduced = self.settings.reduce || cx.reduce_motion() || !w.is_visible();
        let generation = self.live.generation;
        let key = SharedString::from(format!("{key}-{generation}-{turn}-{segment}"));
        let state = w.use_keyed_state(key, cx, |_, _| {
            let mut motion = MotionTransition::default();
            motion.sample(now, true, MotionKind::Modal, expanded);
            motion
        });
        let (value, active) = state.update(cx, |motion, _| {
            let active = motion.sample(now, reduced, MotionKind::Modal, expanded);
            (motion.value(), active)
        });
        if active {
            w.request_animation_frame();
        }
        value
    }

    fn user_bubble(
        &self,
        turn: usize,
        segment: Option<usize>,
        prompt: &Prompt,
        quotes: &[QuoteAnchor],
        images: &[images::Photo],
        cx: &mut Cx,
    ) -> Div {
        let ui = self.ui();
        let suffix = segment.map_or_else(|| turn.to_string(), |j| format!("{turn}-{j}"));
        let copy = format!("copy-user-{suffix}");
        row()
            .group("user-message")
            .w_full()
            .justify_end()
            .gap(px(8.))
            .mt_2()
            .when(!prompt.plain.is_empty(), |d| {
                d.child(
                    div()
                        .invisible()
                        .group_hover("user-message", |d| d.visible())
                        .child(self.chat_copy(copy, prompt.plain.clone())),
                )
            })
            .child(
                div()
                    .debug_selector({
                        let suffix = suffix.clone();
                        move || format!("user-bubble-{suffix}")
                    })
                    .min_w_0()
                    .max_w(relative(0.84))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(rgb(ui.border_subtle))
                    .bg(rgb(ui.bg_elevated))
                    .px(px(12.))
                    .py(px(8.))
                    .children(quotes.iter().enumerate().map(|(j, q)| {
                        let suffix = suffix.clone();
                        col()
                            .debug_selector(move || format!("sent-quote-{suffix}-{j}"))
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
                    .children(self.image_strip(images, false, cx))
                    .when(!prompt.markup.is_empty(), |d| {
                        d.child(self.markdown(
                            ("user", turn),
                            segment,
                            prompt.markup.clone(),
                            Some(prompt),
                            cx,
                        ))
                    }),
            )
    }

    fn assistant_prose(
        &self,
        turn: usize,
        segment: usize,
        first: bool,
        block: &Block,
        cx: &mut Cx,
    ) -> Div {
        div()
            .debug_selector(move || {
                if first {
                    format!("assistant-prose-{turn}")
                } else {
                    format!("assistant-prose-{turn}-{segment}")
                }
            })
            .capture_any_mouse_down(cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                if e.button == MouseButton::Left {
                    let review = &mut s.assistant.review;
                    review.drag_start = Some((turn, e.position));
                    s.assistant.chat.selection_segment = None;
                    if review.selection.take().is_some() {
                        cx.notify();
                    }
                }
            }))
            .w_full()
            .min_w_0()
            .line_height(px(21.))
            .child(self.markdown(
                ("answer", turn),
                Some(segment),
                block.markdown_display(),
                None,
                cx,
            ))
    }

    fn segment_view(
        &self,
        turn: usize,
        index: usize,
        first_prose: Option<usize>,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Stateful<Div> {
        let chat = &self.assistant.chat;
        let message = &chat.messages[turn];
        let mut view = col().id(("segment", index)).min_w_0().w_full();
        match &message.segments[index] {
            TurnSegment::Prose(block) => {
                view = view.child(self.assistant_prose(
                    turn,
                    index,
                    first_prose == Some(index),
                    block,
                    cx,
                ));
            }
            TurnSegment::ToolCall(step) => {
                let running = turn + 1 == chat.messages.len() && chat.running();
                view = view.child(self.tool_card(turn, index, step, running, cx));
            }
            TurnSegment::Plan(steps) => {
                view = view.child(self.plan_card(turn, index, steps));
            }
            TurnSegment::Compaction(state) => {
                view = view.child(self.compaction_row(turn, index, state, w, cx));
            }
            TurnSegment::Request(request) => {
                if let Some(card) = message.requests.get(*request) {
                    view = view.child(self.request_card(turn, *request, card, w, cx));
                }
            }
            TurnSegment::Steer {
                prompt,
                quotes,
                images,
            } => {
                view = view.child(self.user_bubble(turn, Some(index), prompt, quotes, images, cx));
            }
            TurnSegment::Reasoning {
                text,
                started_at,
                completed_at,
                expanded,
            } => {
                let expanded = *expanded;
                let now = Instant::now();
                let elapsed = completed_at
                    .unwrap_or(now)
                    .saturating_duration_since(*started_at);
                let duration = timeline::duration(&self.tr, elapsed);
                let detail = self
                    .tr
                    .text(K::ChatThought)
                    .replace("{duration}", &duration);
                let progress =
                    self.disclosure_progress("reasoning-motion", (turn, index), expanded, w, cx);
                view = view
                    .child(
                        row().child(
                            self.chat_action(
                                ("thinking", index),
                                if expanded {
                                    "chevron-down"
                                } else {
                                    "chevron-right"
                                },
                                self.t(K::AiThought),
                                false,
                                cx,
                                move |s, _, cx| {
                                    if let Some(TurnSegment::Reasoning { expanded, .. }) = s
                                        .assistant
                                        .chat
                                        .messages
                                        .get_mut(turn)
                                        .and_then(|m| m.segments.get_mut(index))
                                    {
                                        *expanded = !*expanded;
                                        s.notify_assistant(cx);
                                    }
                                },
                            )
                            .debug_selector(move || format!("thinking-{turn}-{index}"))
                            .aria_expanded(expanded)
                            .tooltip(move |w, cx| Tooltip::new(detail.clone()).build(w, cx))
                            .tab_index(0),
                        ),
                    )
                    .when(progress > 0., |d| {
                        d.child(
                            div()
                                .id("reasoning-scroll")
                                .max_h(px(140. * progress))
                                .overflow_y_scroll()
                                .text_size(px(12.))
                                .text_color(rgb(self.ui().text_secondary))
                                .italic()
                                .debug_selector(move || format!("reasoning-{turn}-{index}"))
                                .child(self.markdown(
                                    ("reasoning", turn),
                                    Some(index),
                                    if completed_at.is_none() {
                                        text.markdown_display()
                                    } else {
                                        text.display()
                                    },
                                    None,
                                    cx,
                                )),
                        )
                    });
            }
        }
        view
    }

    fn work_burst(
        &self,
        turn: usize,
        range: std::ops::Range<usize>,
        elapsed: Duration,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Div {
        let index = range.start;
        let message = &self.assistant.chat.messages[turn];
        let expanded = message.open_work.contains(&index);
        let progress = self
            .disclosure_progress("work-motion", (turn, index), expanded, w, cx)
            .max(self.motion.ai_trace.value());
        let unfolded = expanded || self.assistant.trace_open;
        let detail = timeline::work_detail(&self.tr, &message.segments[range.clone()]);
        col()
            .gap(px(4.))
            .child(
                row().child(
                    self.chat_action(
                        ("worked", index),
                        if unfolded {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        timeline::work_label(&self.tr, elapsed, range.len()),
                        false,
                        cx,
                        move |s, _, cx| {
                            if let Some(message) = s.assistant.chat.messages.get_mut(turn) {
                                if s.assistant.trace_open {
                                    s.assistant.trace_open = false;
                                    message.open_work.remove(&index);
                                } else if !message.open_work.remove(&index) {
                                    message.open_work.insert(index);
                                }
                                s.notify_assistant(cx);
                            }
                        },
                    )
                    .debug_selector(move || format!("worked-{turn}-{index}"))
                    .aria_expanded(unfolded)
                    .tab_index(0)
                    .when(!detail.is_empty(), |d| {
                        d.tooltip(move |w, cx| Tooltip::new(detail.clone()).build(w, cx))
                    }),
                ),
            )
            .when(progress > 0., |d| {
                d.child(
                    col()
                        .gap(px(4.))
                        .opacity(progress)
                        .children(range.map(|index| self.segment_view(turn, index, None, w, cx))),
                )
            })
    }

    fn message_view(&self, i: usize, w: &mut Window, cx: &mut Cx) -> Stateful<Div> {
        let chat = &self.assistant.chat;
        let ui = self.ui();
        let mut list = col()
            .id(("chat-turn", i))
            .pb_2()
            .gap(px(6.))
            .min_w_0()
            .w_full()
            .text_size(px(13.))
            .line_height(px(21.));
        let Some(m) = chat.messages.get(i) else {
            return list
                .pt(px(4.))
                .px(px(4.))
                .text_size(px(12.))
                .text_color(rgb(ui.text_secondary))
                .child(self.t(K::AssistantHint));
        };
        let latest = i + 1 == chat.messages.len();
        let first_prose = m
            .segments
            .iter()
            .position(|segment| matches!(segment, TurnSegment::Prose(_)));
        list = list
            .when(
                !m.prompt.plain.is_empty() || !m.quotes.is_empty() || !m.images.is_empty(),
                |d| d.child(self.user_bubble(i, None, &m.prompt, &m.quotes, &m.images, cx)),
            )
            .when(latest && chat.running() && !chat.waiting(), |d| {
                d.child(self.ambient_strip())
            })
            .children(
                timeline::rows(&m.segments, !latest || !chat.running()).map(|row| match row {
                    timeline::Row::Segment(index) => self
                        .segment_view(i, index, first_prose, w, cx)
                        .into_any_element(),
                    timeline::Row::Work { range, elapsed } => {
                        self.work_burst(i, range, elapsed, w, cx).into_any_element()
                    }
                }),
            )
            .when_some(
                m.completed
                    .as_ref()
                    .filter(|(_, stamp)| !stamp.is_empty() || !m.text.is_empty()),
                |d, (_, stamp)| {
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
                            .when(!stamp.is_empty(), |d| {
                                d.child(
                                    div()
                                        .ml(px(4.))
                                        .font_features(FontFeatures(Arc::new(vec![(
                                            "tnum".into(),
                                            1,
                                        )])))
                                        .child(stamp.clone()),
                                )
                            }),
                    )
                },
            )
            .when_some(m.error.as_ref(), |d, e| {
                d.child(div().text_color(rgb(ui.diagnostic_error)).child(e.clone()))
            })
            .when(
                m.retry_plain || chat.retry.iter().any(|(row, _)| *row == i),
                |d| {
                    let generation = self.live.generation;
                    let label = self.t(K::AiRetry);
                    let retry = self.can_retry_prompt().then_some(
                        move |s: &mut Self, w: &mut Window, cx: &mut Cx| {
                            s.retry_prompt(i, generation, w, cx);
                        },
                    );
                    d.child(
                        row().child(
                            self.outlined_frame(("retry-turn", i), label.clone(), cx, retry)
                                .debug_selector(move || format!("retry-turn-{i}"))
                                .child(label),
                        ),
                    )
                },
            )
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
            let mut message = Message {
                prompt: Prompt::new(vec![prompt::MessageNode::Text("Ask".into())]),
                ..Default::default()
            };
            let now = Instant::now();
            message.observe(SessionEvent::TextDelta(body.into()), now);
            message.settle(now);
            message.completed = Some((Duration::from_secs(3), "12:34".into()));
            s.assistant.chat.messages.push(message);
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
