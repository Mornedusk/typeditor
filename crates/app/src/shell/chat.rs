//! A conversation belongs to one assistant draft. Dropping or replacing the draft
//! also cancels the subprocess bridge and invalidates outstanding event batches.
use super::*;
use settings::Label as L;
use std::sync::atomic::{AtomicBool, Ordering};
use typeditor_ai::{ChatEvent, ChatTurnRequest, HarnessProfile, HarnessRegistry};
use typeditor_editor::view::InlineDiffHunk;

use gpui_component::text::{
    MarkdownExtensions, MarkdownNode, MarkdownParseContext, MarkdownPlugin, markdown_ast::Node,
};

/// Preserve source in selection/copy while separating formulas typographically
/// from code. Never evaluate model-provided Typst in the workspace.
struct MathRun {
    block: bool,
    background: u32,
}
impl MarkdownPlugin for MathRun {
    fn is_block(&self) -> bool {
        self.block
    }
    fn name(&self) -> &str {
        if self.block {
            "display-formula"
        } else {
            "inline-formula"
        }
    }
    fn parse(&self, node: &Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let formula = match node {
            Node::Math(m) if self.block => &m.value,
            Node::InlineMath(m)
                if !self.block
                    && !m.value.starts_with(char::is_whitespace)
                    && !m.value.ends_with(char::is_whitespace) =>
            {
                &m.value
            }
            _ => return None,
        };
        Some(
            MarkdownNode::new(self.name().to_owned(), ())
                .text(formula.clone())
                .markdown(cx.node_source(node)?.to_owned()),
        )
    }
    fn render(&self, node: &MarkdownNode, _: &mut Window, _: &mut App) -> impl IntoElement {
        div()
            .font_family("Cambria Math")
            .rounded(px(4.))
            .bg(rgb(self.background))
            .px(px(4.))
            .text_size(px(14.))
            .when(self.block, |d| d.w_full().py_2().text_center())
            .child(node.as_text().to_owned())
    }
}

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
            .justify_center()
            .gap_1()
            .text_xs()
            .aria_label(label.clone())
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

#[derive(Default)]
pub(super) struct Conversation {
    messages: Vec<Message>,
    session: Option<(HarnessProfile, String)>,
    active: Option<Flight>,
    pub(super) scroll: ScrollHandle,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum TurnPhase {
    Streaming,
    Cancelling,
}

struct Flight {
    phase: TurnPhase,
    cancelled: Arc<AtomicBool>,
    profile: HarnessProfile,
    target: Option<(WeakEntity<EditorView>, FileRev, PathBuf)>,
    root: PathBuf,
    pending_session: Option<String>,
    proposals: Vec<InlineDiffHunk>,
}
impl Drop for Flight {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}
#[derive(Default)]
struct Message {
    prompt: Prompt,
    summary: Block,
    expanded: bool,
    steps: Timeline,
    tools_open: bool,
    started: Option<Instant>,
    completed: Option<(Duration, SharedString)>,
    text: Block,
    error: Option<SharedString>,
}

#[derive(Default)]
struct Timeline {
    rows: Vec<ToolStep>,
    by_id: HashMap<String, usize>,
}
impl Timeline {
    fn observe(&mut self, id: Option<String>, name: String, detail: String, done: bool) {
        let step = ToolStep {
            name: name.into(),
            detail: detail.into(),
            done,
        };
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

struct ToolStep {
    done: bool,
    name: SharedString,
    detail: SharedString,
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
fn terminal(event: &ChatEvent) -> bool {
    matches!(
        event,
        ChatEvent::Completed { .. } | ChatEvent::Cancelled | ChatEvent::Failed(_)
    )
}

fn bridge(
    profile: HarnessProfile,
    request: ChatTurnRequest,
    cancelled: Arc<AtomicBool>,
    tx: async_channel::Sender<ChatEvent>,
) {
    if cancelled.load(Ordering::Acquire) {
        return;
    }
    let turn = match HarnessRegistry::with_builtins().start_turn(&profile, request) {
        Ok(turn) => turn,
        Err(e) => {
            let _ = tx.send_blocking(ChatEvent::Failed(e));
            return;
        }
    };
    forward(turn, cancelled, tx);
}
fn forward(
    turn: typeditor_ai::RunningTurn,
    cancelled: Arc<AtomicBool>,
    tx: async_channel::Sender<ChatEvent>,
) {
    use std::sync::mpsc::RecvTimeoutError;
    let mut stopping = false;
    loop {
        if !stopping && (cancelled.load(Ordering::Acquire) || tx.is_closed()) {
            stopping = true;
            turn.cancel();
        }
        let event = match turn.events.recv_timeout(Duration::from_millis(25)) {
            Ok(e) => e,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => {
                ChatEvent::Failed("Harness stream disconnected".into())
            }
        };
        let done = terminal(&event);
        if stopping && !done {
            continue;
        }
        if tx.send_blocking(event).is_err() {
            turn.cancel();
            return;
        }
        if done {
            return;
        }
    }
}

impl Conversation {
    pub fn cancelling(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|t| t.phase == TurnPhase::Cancelling)
    }
    fn stop(&mut self) {
        if let Some(active) = self.active.as_mut() {
            active.phase = TurnPhase::Cancelling;
            active.cancelled.store(true, Ordering::Release);
        }
    }
    pub fn running(&self) -> bool {
        self.active.is_some()
    }
    pub fn session_id(&self, p: &HarnessProfile) -> Option<String> {
        self.session
            .as_ref()
            .filter(|(profile, _)| p == profile)
            .map(|(_, id)| id.clone())
    }
    fn receive(&mut self, event: ChatEvent, stopped: &str, skipped: &str, cx: &mut Cx) {
        let (Some(active), Some(message)) = (&mut self.active, self.messages.last_mut()) else {
            return;
        };
        let finished = terminal(&event);
        let event = if active.phase == TurnPhase::Cancelling {
            if !finished {
                return;
            }
            ChatEvent::Cancelled
        } else {
            event
        };
        match event {
            ChatEvent::ThinkingDelta(chunk) => message.summary.tail.push_str(&chunk),
            ChatEvent::TextDelta(chunk) => message.text.tail.push_str(&chunk),
            ChatEvent::ToolActivity {
                call_id,
                name,
                detail,
                done,
            } => message.steps.observe(call_id, name, detail, done),
            ChatEvent::ProposedEdit {
                file,
                start_utf8: Some(start),
                end_utf8: Some(end),
                replacement,
            } if active
                .target
                .as_ref()
                .is_some_and(|(_, _, path)| &active.root.join(&file) == path) =>
            {
                active.proposals.push(InlineDiffHunk {
                    id: active.proposals.len() as u64 + 1,
                    replace_utf8: start..end,
                    inserted: replacement,
                });
            }
            ChatEvent::ProposedEdit { .. } => message.error = Some(skipped.into()),
            ChatEvent::Started { session_id } => active.pending_session = session_id,
            ChatEvent::Completed { session_id } => {
                if let Some(id) = session_id.or_else(|| active.pending_session.take()) {
                    self.session = Some((active.profile.clone(), id));
                }
                let count = active.proposals.len();
                if count > 0 {
                    if let Some((target, rev, _)) = &active.target
                        && let Some(editor) = target.upgrade()
                        && editor.read(cx).revision() == *rev
                        && editor.read(cx).inline_diff_count() == 0
                    {
                        editor.update(cx, |e, cx| {
                            e.set_inline_diff(std::mem::take(&mut active.proposals), cx)
                        });
                        if editor.read(cx).inline_diff_count() != count {
                            message.error = Some(skipped.into());
                        }
                    } else {
                        message.error = Some(skipped.into());
                    }
                }
            }
            ChatEvent::Failed(reason) => {
                message.error = Some(reason.into());
            }
            ChatEvent::Cancelled => {
                message.error = Some(stopped.into());
            }
        }
        if finished {
            let now = time::OffsetDateTime::now_local()
                .unwrap_or_else(|_| time::OffsetDateTime::now_utc());
            message.completed = Some((
                message
                    .started
                    .take()
                    .map(|t| t.elapsed())
                    .unwrap_or_default(),
                format!("{:02}:{:02}", now.hour(), now.minute()).into(),
            ));
            message.summary.finish();
            message.text.finish();
            self.active = None;
        }
    }
}

impl Workbench {
    pub(super) fn new_chat(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.assistant.chat.running() {
            return;
        }
        self.assistant = AssistantState::new(self.assistant.origin.clone(), w, cx);
        self.assistant.open = true;
        self.motion.reset_assistant();
        w.focus(&self.assistant.draft.focus_handle(cx), cx);
        cx.notify();
    }
    pub(super) fn send_or_stop(&mut self, w: &mut Window, cx: &mut Cx) {
        if !self.can_send_or_stop(cx) {
            return;
        }
        if self.assistant.chat.running() {
            self.assistant.chat.stop();
            cx.notify();
            return;
        }
        if self.send_unavailable().is_some() {
            return;
        }
        let Some(profile) = self.settings.current_profile().cloned() else {
            return;
        };
        let Some((prompt, request)) = self.chat_request(&profile, cx) else {
            return;
        };
        let target = self.active().map(|tab| {
            (
                tab.view.downgrade(),
                tab.view.read(cx).revision(),
                tab.path.clone(),
            )
        });
        let token = Arc::new(AtomicBool::new(false));
        let chat = &mut self.assistant.chat;
        if let Some(previous) = chat.messages.last_mut() {
            previous.expanded = self.assistant.trace_open;
        }
        chat.messages.push(Message {
            prompt,
            started: Some(Instant::now()),
            ..Default::default()
        });
        if request.session_id.is_none() {
            chat.session = None;
        }
        chat.active = Some(Flight {
            phase: TurnPhase::Streaming,
            cancelled: token.clone(),
            profile: profile.clone(),
            target,
            root: request.project_root.clone(),
            pending_session: None,
            proposals: Vec::new(),
        });
        let cancel = token.clone();
        let (tx, rx) = async_channel::bounded(64);
        if let Err(e) = std::thread::Builder::new()
            .name("typeditor-chat".into())
            .spawn(move || bridge(profile, request, cancel, tx))
        {
            chat.receive(ChatEvent::Failed(e.to_string()), "", "", cx);
            cx.notify();
            return;
        }
        chat.scroll.scroll_to_bottom();
        let original = self.assistant.draft.read(cx).content();
        self.assistant.completion = None;
        self.assistant.auto_reference = None;
        self.assistant
            .draft
            .update(cx, |input, cx| input.set_value("", w, cx));
        let pins = std::mem::take(&mut self.assistant.references);

        self.assistant.trace_open = false;
        self.assistant.refused = false;
        cx.notify();
        cx.spawn_in(w, async move |weak, cx| {
            let mut pins = Some(pins);
            loop {
                let first = rx
                    .recv()
                    .await
                    .unwrap_or_else(|_| ChatEvent::Failed("Harness stream disconnected".into()));
                let keep = weak.update_in(cx, |s, w, cx| {
                    let chat = &mut s.assistant.chat;
                    if !chat
                        .active
                        .as_ref()
                        .is_some_and(|f| Arc::ptr_eq(&token, &f.cancelled))
                    {
                        return false;
                    }
                    let stopped = s.settings.label(L::Stopped);
                    let skipped = s.settings.label(L::SkippedProposal);
                    let follow = chat.scroll.offset().y + chat.scroll.max_offset().y < px(8.);
                    for event in std::iter::once(first)
                        .chain(std::iter::from_fn(|| rx.try_recv().ok()).take(63))
                    {
                        if !chat.cancelling()
                            && matches!(&event, ChatEvent::Failed(_))
                            && s.assistant.draft.read(cx).value().is_empty()
                            && s.assistant.references.is_empty()
                        {
                            s.assistant
                                .draft
                                .update(cx, |d, cx| d.set_value(original.clone(), w, cx));
                            s.assistant.references = pins.take().unwrap_or_default();
                        }
                        chat.receive(event, &stopped, &skipped, cx);
                    }
                    if follow {
                        chat.scroll.scroll_to_bottom();
                    }
                    cx.notify();
                    chat.running()
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    fn markdown(
        &self,
        id: (&'static str, usize),
        source: SharedString,
        prompt: Option<&Prompt>,
        cx: &Cx,
    ) -> impl IntoElement + use<> {
        use gpui_component::text::{TextView, TextViewStyle};
        let ui = self.ui();
        let weak = cx.weak_entity();
        let reduced = self.settings.reduce;
        let code_label = self.t(K::CopyCode);
        let copied = self.t(K::Copied);
        let style = TextViewStyle::default()
            .paragraph_gap(rems(0.5))
            .heading_font_size(|level, _| {
                px(match level {
                    1 => 16.,
                    2 => 15.,
                    _ => 14.,
                })
            })
            .code_block(
                StyleRefinement::default()
                    .bg(rgb(ui.bg_canvas))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(ui.border_subtle))
                    .pt(px(26.))
                    .text_size(px(12.))
                    .line_height(px(19.))
                    .px(px(10.))
                    .pb_2(),
            );
        let extensions = MarkdownExtensions::default().raw_html(false);
        let extensions = if let Some(p) = prompt {
            extensions.plugin(prompt::References {
                nodes: p.nodes.clone(),
                ui,
            })
        } else {
            extensions
                .plugin(MathRun {
                    block: false,
                    background: ui.bg_elevated,
                })
                .plugin(MathRun {
                    block: true,
                    background: ui.bg_canvas,
                })
        };
        TextView::markdown(id, source)
            .markdown_extensions(extensions)
            .selectable(true)
            .scrollable(false)
            .stream_fade(!self.settings.reduce)
            .style(style)
            .inline_code_style(
                StyleRefinement::default()
                    .bg(rgb(ui.bg_elevated))
                    .rounded(px(4.))
                    .font_family("monospace")
                    .text_size(px(12.)),
            )
            .code_block_actions(move |block, _, _| {
                row()
                    .gap_1()
                    .text_xs()
                    .text_color(rgb(ui.text_secondary))
                    .child(block.lang().unwrap_or_default())
                    .child(CopyText {
                        key: "copy-code".into(),
                        text: block.code(),
                        color: ui.text_secondary,
                        label: code_label.clone(),
                        copied: copied.clone(),
                        caption: true,
                        reduced,
                    })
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
            color: self.ui().text_muted,
            label: self.t(K::Copy),
            copied: self.t(K::Copied),
            caption: false,
            reduced: self.settings.reduce,
        }
    }
    pub(super) fn conversation(&self, cx: &mut Cx) -> Div {
        let chat = &self.assistant.chat;
        let ui = self.ui();
        let mut list = col()
            .gap_2()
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
        for (i, m) in chat.messages.iter().enumerate() {
            let latest = i + 1 == chat.messages.len();
            let expanded = if latest {
                self.assistant.trace_open
            } else {
                m.expanded
            };
            let progress = if latest {
                self.motion.ai_trace.value()
            } else {
                f32::from(expanded)
            };
            let duration = m.duration_label(self.settings.english);
            list = list
                .child(
                    row()
                        .group("user-message")
                        .w_full()
                        .justify_end()
                        .gap_1()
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
                                .child(self.markdown(
                                    ("user", i),
                                    m.prompt.markup.clone(),
                                    Some(&m.prompt),
                                    cx,
                                )),
                        ),
                )
                .when(m.summary.is_empty() && m.completed.is_some(), |d| {
                    d.child(
                        div()
                            .text_xs()
                            .text_color(rgb(ui.text_muted))
                            .child(duration.clone()),
                    )
                })
                .when(!m.summary.is_empty(), |d| {
                    d.child(row().child(self.icon_action(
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
                    d.child(row().child(self.icon_action(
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
                                message.tools_open = !message.tools_open;
                                cx.notify()
                            }
                        },
                    )))
                    .when(m.tools_open, |d| {
                        d.children(m.steps.rows.iter().map(|step| {
                            row()
                                .h(px(22.))
                                .text_xs()
                                .gap_2()
                                .child(div().flex_1().min_w_0().truncate().child(step.name.clone()))
                                .child(
                                    div()
                                        .max_w(relative(0.65))
                                        .truncate()
                                        .bg(rgb(ui.bg_elevated))
                                        .px_1()
                                        .rounded(px(4.))
                                        .text_color(rgb(if step.done {
                                            ui.text_muted
                                        } else {
                                            ui.text_secondary
                                        }))
                                        .child(step.detail.clone()),
                                )
                        }))
                    })
                })
                .when(!m.text.is_empty(), |d| {
                    d.child(
                        div()
                            .debug_selector(move || format!("assistant-prose-{i}"))
                            .w_full()
                            .min_w_0()
                            .line_height(px(21.))
                            .child(self.markdown(("answer", i), m.text.display(), None, cx)),
                    )
                })
                .when_some(m.completed.as_ref(), |d, (_, stamp)| {
                    d.child(
                        row()
                            .h(px(22.))
                            .gap_1()
                            .text_xs()
                            .text_color(rgb(ui.text_muted))
                            .when(!m.text.is_empty(), |d| {
                                d.child(self.chat_copy(format!("copy-reply-{i}"), m.text.display()))
                            })
                            .child(stamp.clone()),
                    )
                })
                .when_some(m.error.as_ref(), |d, e| {
                    d.child(div().text_color(rgb(ui.diagnostic_error)).child(e.clone()))
                });
        }
        list
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn streamed_edits_are_reviewed_only_after_completion_and_never_applied_on_cancel() {
    use super::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let (_tmp, app, mut v, shell) = project_window("Original");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let editor = s.editor().unwrap();
            let profile = s.settings.current_profile().unwrap().clone();
            let root = s.assistant.origin.clone().unwrap();
            let mut chat = Conversation::default();
            for cancelled in [true, false] {
                let signal = Arc::new(AtomicBool::new(false));
                chat.active = Some(Flight {
                    phase: TurnPhase::Streaming,
                    cancelled: signal.clone(),
                    profile: profile.clone(),
                    target: Some((
                        editor.downgrade(),
                        editor.read(cx).revision(),
                        s.active().unwrap().path.clone(),
                    )),
                    root: root.clone(),
                    pending_session: None,
                    proposals: vec![],
                });
                chat.messages.push(Message::default());
                for event in [
                    ChatEvent::Started {
                        session_id: Some("turn".into()),
                    },
                    ChatEvent::ThinkingDelta("Plan".into()),
                    ChatEvent::TextDelta("Hello ".into()),
                    ChatEvent::TextDelta("world".into()),
                    ChatEvent::ProposedEdit {
                        file: "main.typ".into(),
                        start_utf8: Some(0),
                        end_utf8: Some(8),
                        replacement: "Changed".into(),
                    },
                ] {
                    chat.receive(event, "stop", "skip", cx);
                }
                assert_eq!(editor.read(cx).inline_diff_count(), 0);
                let message = chat.messages.last().unwrap();
                assert_eq!(message.summary.display().as_ref(), "Plan");
                assert_eq!(message.text.display().as_ref(), "Hello world");
                if cancelled {
                    std::mem::swap(&mut s.assistant.chat, &mut chat);
                    s.send_or_stop(w, cx);
                    s.send_or_stop(w, cx);
                    std::mem::swap(&mut s.assistant.chat, &mut chat);
                    assert!(chat.cancelling());
                    chat.receive(ChatEvent::TextDelta("late".into()), "stop", "skip", cx);
                    assert_eq!(
                        chat.messages.last().unwrap().text.display().as_ref(),
                        "Hello world"
                    );
                    assert!(signal.load(Ordering::Acquire));
                }
                chat.receive(
                    ChatEvent::Completed { session_id: None },
                    "stop",
                    "skip",
                    cx,
                );
                assert!(!chat.running());
                assert_eq!(
                    chat.session_id(&profile).as_deref(),
                    (!cancelled).then_some("turn")
                );
                assert_eq!(editor.read(cx).inline_diff_count(), usize::from(!cancelled));
                assert_eq!(editor.read(cx).snapshot().to_string(), "Original");
            }
        })
    });
    app.quit();
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn cancellation_waits_for_transport_terminal_and_discards_late_events() {
    let (sender, events) = std::sync::mpsc::channel();
    let signalled = Arc::new(AtomicBool::new(false));
    let turn = typeditor_ai::RunningTurn::new(events, signalled.clone());
    let (tx, rx) = async_channel::bounded(2);
    let stop = Arc::new(AtomicBool::new(true));
    let worker = std::thread::spawn(move || forward(turn, stop, tx));
    sender.send(ChatEvent::TextDelta("late".into())).unwrap();
    sender.send(ChatEvent::Cancelled).unwrap();
    worker.join().unwrap();
    assert!(signalled.load(Ordering::Acquire));
    assert_eq!(rx.try_recv().unwrap(), ChatEvent::Cancelled);
    assert!(rx.is_closed() && rx.is_empty());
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
    let mut single = Timeline::default();
    for done in [false, true] {
        single.observe(Some("one".into()), "read".into(), String::new(), done);
    }
    assert_eq!(single.label(true), "1 tool call");
    assert!(single.rows[0].done);
    let mut steps = Timeline::default();
    for (id, done) in [("a", false), ("b", false), ("a", true)] {
        steps.observe(Some(id.into()), "read".into(), id.into(), done);
    }
    assert_eq!(steps.label(true), "2 tool calls");
    assert_eq!(steps.rows.len(), 2);
    assert!(steps.rows[0].done && !steps.rows[1].done);
    assert_eq!(steps.rows[0].detail.as_ref(), "a");
    let mut anon = Timeline::default();
    for done in [false, true] {
        anon.observe(None, "read".into(), String::new(), done);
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
            s.settings.assistant_width = 620.;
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
            let p = s.settings.current_profile().unwrap().clone();
            let (prompt, request) = s.chat_request(&p, cx).unwrap();
            assert_eq!(request.prompt, expected);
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
