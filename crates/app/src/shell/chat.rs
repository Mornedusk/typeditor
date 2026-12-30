//! A conversation belongs to one assistant draft. Dropping or replacing the draft
//! also cancels the subprocess bridge and invalidates outstanding event batches.
use super::*;
use settings::Label as L;
use std::sync::atomic::{AtomicBool, Ordering};
use typeditor_ai::{ChatEvent, ChatTurnRequest, HarnessProfile, HarnessRegistry};
use typeditor_editor::view::InlineDiffHunk;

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
    prompt: SharedString,
    summary: Block,
    expanded: bool,
    activity: SharedString,
    text: Block,
    error: Option<SharedString>,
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
            ChatEvent::ToolActivity { name, detail } => {
                message.activity = format!("{name} · {detail}").into()
            }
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
                message.activity = stopped.into();
            }
        }
        if finished {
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
        let Some(request) = self.chat_request(&profile, cx) else {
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
            prompt: request.prompt.clone().into(),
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
        self.assistant
            .draft
            .update(cx, |input, cx| input.set_value("", w, cx));
        let pins = std::mem::take(&mut self.assistant.references);
        self.motion.removed_chip = None;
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
                            && let Some(message) = chat.messages.last()
                            && s.assistant.draft.read(cx).value().is_empty()
                            && s.assistant.references.is_empty()
                        {
                            s.assistant
                                .draft
                                .update(cx, |d, cx| d.set_value(message.prompt.clone(), w, cx));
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

    pub(super) fn conversation(&self, cx: &mut Cx) -> Div {
        let chat = &self.assistant.chat;
        let ui = self.ui();
        let mut list = col()
            .gap_2()
            .min_w_0()
            .w_full()
            .text_size(px(13.))
            .line_height(px(20.));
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
            list = list
                .child(
                    div()
                        .max_w(relative(0.88))
                        .rounded(px(8.))
                        .mt(px(8.))
                        .bg(rgb(ui.bg_elevated))
                        .p(px(10.))
                        .child(m.prompt.clone()),
                )
                .when(!m.summary.is_empty(), |d| {
                    d.child(row().child(self.icon_action(
                        ("thinking", i),
                        if expanded {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        self.t(K::ThinkingProcess),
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
                .when(!m.activity.is_empty(), |d| {
                    d.child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(rgb(ui.text_secondary))
                            .child(m.activity.clone()),
                    )
                })
                .when(!m.text.is_empty(), |d| {
                    d.child(div().child(m.text.display()))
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
