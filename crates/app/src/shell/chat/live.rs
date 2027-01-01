//! One owner of the non-blocking command port. The bridge alone consumes
//! events; a new connection invalidates even already-delivered batches.
use super::proposals::{Proposal, Target};
use super::*;
use gpui_component::input::InputContent;

/// A prompt may have been queued locally even though the server will reject it.
/// Keep exactly what was taken out of the editable UI until we see a real response.
pub(super) struct Backup {
    draft: Option<InputContent>,
    references: HashMap<u64, assistant::Reference>,
    quotes: HashMap<u64, QuoteAnchor>,
    comments: Arc<Vec<Comment>>,
}
impl Backup {
    // Called synchronously on successful queueing, before the UI can change.
    fn take(a: &mut AssistantState, comments_only: bool, w: &mut Window, cx: &mut Cx) -> Self {
        let mut backup = Self {
            draft: None,
            references: HashMap::new(),
            quotes: HashMap::new(),
            comments: std::mem::take(&mut a.review.comments),
        };
        a.review.expanded = false;
        if !comments_only {
            backup.draft = Some(a.draft.read(cx).content());
            backup.references = std::mem::take(&mut a.references);
            backup.quotes = std::mem::take(&mut a.review.quotes);
            a.draft.update(cx, |d, cx| d.set_value("", w, cx));
            a.completion = None;
            a.slash = None;
        }
        backup
    }
    /// A newer draft takes priority. Keep the unsuccessful row in that case
    /// so its text can still be recovered. Always requeue review comments.
    fn restore(self, a: &mut AssistantState, w: &mut Window, cx: &mut Cx) -> bool {
        if !self.comments.is_empty() {
            if a.review.comments.is_empty() {
                a.review.comments = self.comments;
            } else {
                Arc::make_mut(&mut a.review.comments)
                    .splice(..0, Arc::unwrap_or_clone(self.comments));
            }
            a.review.expanded = true;
        }
        if let Some(draft) = self.draft {
            let current = a.draft.read(cx);
            if !current.value().is_empty() || current.is_composing() {
                return false;
            }
            a.references = self.references;
            a.review.quotes = self.quotes;
            a.draft.update(cx, |d, cx| d.set_value(draft, w, cx));
        }
        true
    }
}

use SessionCommand as Cmd;
use SessionEvent as Ev;
use typeditor_ai::{
    AiError, ChatContextItem, ConfigCategory, ConfigOption, ContextUsage, HarnessProfile,
    HarnessRegistry, LiveSession, SessionCapabilities, SessionSummary, SlashCommand,
};

#[derive(Default)]
pub(in crate::shell) struct Snapshot {
    pub id: String,
    pub name: String,
    pub caps: SessionCapabilities,
    pub options: Vec<ConfigOption>,
    pub revision: u64,
    pub pending: HashMap<String, String>,
    pub commands: Option<Vec<SlashCommand>>,
    pub usage: Option<ContextUsage>,
    pub history: Option<Vec<SessionSummary>>,
    last_model: Option<String>,
    applied: std::collections::HashSet<String>,
}
impl Snapshot {
    fn confirmed_model_change<'a>(
        &mut self,
        options: &'a [ConfigOption],
        tr: &'a dyn Translator,
    ) -> Option<&'a str> {
        let model = options
            .iter()
            .find(|o| o.category == ConfigCategory::Model)?;
        if self.last_model.as_ref() == Some(&model.current_value) {
            return None;
        }
        self.last_model.replace(model.current_value.clone())?;
        Some(
            model
                .choices
                .iter()
                .find(|choice| choice.value == model.current_value)
                .map_or(model.current_value.as_str(), |choice| {
                    ai_text::choice_label(tr, &choice.label)
                }),
        )
    }
}

type SessionKey = (String, String);
type Transcript<I> = Vec<Message<Vec<cards::Request<I>>>>;

// InputContent is just text and token spans. No UI objects, subscriptions,
// pending turns or render caches can cross this boundary.
#[derive(Default)]
struct ParkedSession {
    messages: Transcript<()>,
    draft: Option<InputContent>,
    references: HashMap<u64, assistant::Reference>,
    quotes: HashMap<u64, QuoteAnchor>,
    comments: Arc<Vec<Comment>>,
    serial: u64,
    expanded: bool,
    trace_open: bool,
    handoff: bool,
}

fn settled_messages<I, O>(messages: Transcript<I>) -> Transcript<O> {
    messages
        .into_iter()
        .map(|m| {
            m.map_requests(|requests| {
                requests
                    .into_iter()
                    .map(cards::Request::settled_as)
                    .collect()
            })
        })
        .collect()
}

struct Sessions(lru::LruCache<SessionKey, ParkedSession>);
impl Default for Sessions {
    fn default() -> Self {
        Self(lru::LruCache::new(
            std::num::NonZeroUsize::new(8).expect("positive session capacity"),
        ))
    }
}

#[derive(Default)]
pub(in crate::shell) struct Connection {
    profile: Option<HarnessProfile>,
    port: Option<LiveSession>,
    epoch: u64,
    pub generation: u64,
    pub connecting: bool,
    retry_on_open: bool,
    pub switching: bool,
    pub history_open: bool,
    pub snapshot: Snapshot,
    pub error: Option<String>,
    handoff_pending: bool,
    parked: Sessions,
    #[cfg(all(test, feature = "desktop", debug_assertions))]
    pub test_commands: Option<crossbeam_channel::Receiver<Cmd>>,
    #[cfg(all(test, feature = "desktop", debug_assertions))]
    test_cancel: Option<crossbeam_channel::Receiver<()>>,
}
impl Connection {
    // Model and presentation preferences do not change the native process.
    fn targets(&self, next: Option<&HarnessProfile>) -> bool {
        match (&self.profile, next) {
            (Some(a), Some(b)) => {
                a.id == b.id
                    && a.adapter_id == b.adapter_id
                    && a.protocol == b.protocol
                    && a.executable_path == b.executable_path
                    && a.working_dir == b.working_dir
                    && a.extra_args == b.extra_args
            }
            (None, None) => true,
            _ => false,
        }
    }
    pub fn connected(&self) -> bool {
        self.port.is_some() && !self.connecting
    }
    pub fn pid(&self) -> Option<u32> {
        self.port.as_ref().and_then(LiveSession::pid)
    }
    fn settings_state(&self) -> (bool, bool, u64, u64) {
        (
            self.connected(),
            self.connecting,
            self.generation,
            self.snapshot.revision,
        )
    }
    pub fn send(&mut self, cmd: Cmd, tr: &dyn Translator) -> bool {
        match self
            .port
            .as_ref()
            .ok_or(AiError::Disconnected)
            .and_then(|p| p.send(cmd))
        {
            Ok(()) => {
                self.error = None;
                true
            }
            Err(e) => {
                self.error = Some(ai_text::error(tr, e).into_owned());
                false
            }
        }
    }
    fn choose(&mut self, generation: u64, id: String, value: String, tr: &dyn Translator) {
        if self.generation != generation
            || self.switching
            || self.snapshot.pending.contains_key(&id)
        {
            return;
        }
        if self
            .snapshot
            .options
            .iter()
            .any(|o| o.id == id && o.choices.iter().any(|c| c.value == value))
            && self.send(
                Cmd::SetConfigOption {
                    option_id: id.clone(),
                    value: value.clone(),
                },
                tr,
            )
        {
            self.snapshot.pending.insert(id, value);
        }
    }
}
pub(in crate::shell) struct Submission {
    pub prompt: Prompt,
    pub contexts: Vec<ChatContextItem>,
    pub quotes: Vec<QuoteAnchor>,
}
impl Workbench {
    pub(in crate::shell) fn choose_live(&mut self, generation: u64, id: String, value: String) {
        if !self.assistant.chat.running() {
            self.live.choose(generation, id, value, &self.tr)
        }
    }
    pub(in crate::shell) fn reset_chat(&mut self, w: &mut Window, cx: &mut Cx) {
        self.assistant.chat.math.clear(w, cx);
        self.live = Connection {
            epoch: self.live.epoch + 1,
            generation: self.live.generation + 1,
            ..Default::default()
        };
    }
    fn switch_draft(&mut self, key: SessionKey, w: &mut Window, cx: &mut Cx) {
        let next = self.live.parked.0.pop(&key).unwrap_or_default();
        let a = &mut self.assistant;
        a.collect_draft_payloads(cx);
        a.chat.math.clear(w, cx);
        a.chat.review_source = None;
        a.slash = None;
        a.completion = None;
        a.copied = false;
        let review = std::mem::take(&mut a.review);
        let messages = std::mem::take(&mut a.chat.messages);
        let references = std::mem::take(&mut a.references);
        if let Some(p) = &self.live.profile {
            let last = ParkedSession {
                messages: settled_messages(messages),
                draft: Some(a.draft.read(cx).content()),
                references,
                quotes: review.quotes,
                comments: review.comments,
                serial: review.serial,
                expanded: review.expanded,
                trace_open: a.trace_open,
                handoff: self.live.handoff_pending,
            };
            let evicted = self
                .live
                .parked
                .0
                .push((p.id.clone(), self.live.snapshot.id.clone()), last);
            if let Some(old) = evicted {
                retire(old, cx);
            }
        }
        a.chat.messages = settled_messages(next.messages);
        a.chat.scroll = ListState::new(a.chat.messages.len(), ListAlignment::Top, px(90.));
        a.chat.scroll.set_follow_mode(FollowMode::Tail);
        a.trace_open = next.trace_open;
        a.references = next.references;
        a.review.quotes = next.quotes;
        a.review.comments = next.comments;
        a.review.serial = next.serial;
        a.review.expanded = next.expanded;
        a.draft.update(cx, |d, cx| {
            d.set_value(next.draft.unwrap_or_else(|| InputContent::new("")), w, cx)
        });
        self.live.handoff_pending = next.handoff;
        self.motion.reset_assistant();
    }
    fn change_transport(&mut self, profile: Option<HarnessProfile>, w: &mut Window, cx: &mut Cx) {
        self.finish_turn(Some(self.t(K::Stopped)), w, cx);
        self.assistant.chat.math.cancel_pending();
        self.assistant.slash = None;
        let handoff_pending = !self.assistant.chat.messages.is_empty();
        if let Some(next) = &profile
            && self
                .live
                .profile
                .as_ref()
                .is_none_or(|old| old.id != next.id)
            && handoff_pending
        {
            self.assistant.chat.mark_switch(
                self.t(K::HarnessSwitched)
                    .replace("{name}", &next.display_name),
            );
        }
        self.live = Connection {
            profile,
            epoch: self.live.epoch + 1,
            generation: self.live.generation + 1,
            parked: std::mem::take(&mut self.live.parked),
            handoff_pending,
            ..Default::default()
        };
    }
    pub(in crate::shell) fn sync_chat(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.assistant.origin.is_none() || self.session.project.is_none() {
            return;
        }
        let before = self.assistant_signal();
        let settings_before = self.live.settings_state();
        let profile = self.settings.current_profile();
        let changed = !self.live.targets(profile);
        if changed {
            self.change_transport(profile.cloned(), w, cx);
        }
        // Closing the panel preserves healthy processes. A disconnected panel
        // retries once on explicit reopen, never on a timer or every repaint.
        if !self.assistant.open {
            self.live.retry_on_open =
                self.live.profile.is_some() && !self.live.connecting && !self.live.connected();
        }
        let retry = self.assistant.open && std::mem::take(&mut self.live.retry_on_open);
        if retry {
            self.live.error = None;
        }
        let start = self.assistant.open
            && !self.live.connected()
            && !self.live.connecting
            && self.send_unavailable().is_none();
        let pending = if start {
            self.settings
                .current_profile()
                .cloned()
                .zip(self.assistant.origin.clone())
        } else {
            None
        };
        if pending.is_some() {
            self.live.connecting = true;
            self.live.epoch += 1;
        }
        if changed || retry || pending.is_some() {
            self.notify_chat_change(before, cx);
        }
        if settings_before != self.live.settings_state() {
            self.notify_harness_settings(cx);
        }
        let Some((profile, root)) = pending else {
            return;
        };
        let epoch = self.live.epoch;
        work(
            w,
            cx,
            move || HarnessRegistry::with_builtins().open_session(&profile, root),
            move |s, result, w, cx| {
                if s.live.epoch != epoch {
                    return;
                }
                let before = s.assistant_signal();
                let settings_before = s.live.settings_state();
                match result {
                    Ok(port) => s.attach_transport(port, w, cx),
                    Err(e) => s.consume(Ev::Disconnected(Some(e)), w, cx),
                }
                s.notify_chat_change(before, cx);
                if settings_before != s.live.settings_state() {
                    s.notify_harness_settings(cx);
                }
            },
        );
    }
    pub(super) fn attach_transport(&mut self, mut port: LiveSession, w: &Window, cx: &mut Cx) {
        let epoch = self.live.epoch;
        let Some(events) = port.take_events() else {
            self.live.connecting = false;
            self.live.error = Some(ai_text::error(&self.tr, AiError::Communication).into_owned());
            return;
        };
        let (tx, rx) = async_channel::bounded(128);
        let result = std::thread::Builder::new()
            .name("typeditor-session-events".into())
            .spawn(move || {
                for event in events {
                    if tx.send_blocking(event).is_err() {
                        return;
                    }
                }
            });
        if result.is_err() {
            self.live.connecting = false;
            self.live.error = Some(ai_text::error(&self.tr, AiError::ThreadSpawn).into_owned());
            return;
        }
        self.live.port = Some(port);
        cx.spawn_in(w, async move |weak, cx| {
            loop {
                let first = rx.recv().await.unwrap_or(Ev::Disconnected(None));
                if !matches!(
                    weak.update_in(cx, |s, w, cx| {
                        if s.live.epoch != epoch {
                            return false;
                        }
                        let before = s.assistant_signal();
                        let settings_before = s.live.settings_state();
                        for e in std::iter::once(first)
                            .chain(std::iter::from_fn(|| rx.try_recv().ok()).take(63))
                        {
                            s.consume(e, w, cx);
                            if s.live.epoch != epoch {
                                break;
                            }
                        }
                        s.notify_chat_change(before, cx);
                        if settings_before != s.live.settings_state() {
                            s.notify_harness_settings(cx);
                        }
                        s.live.epoch == epoch
                    }),
                    Ok(true)
                ) {
                    break;
                }
            }
        })
        .detach();
    }

    pub(in crate::shell) fn consume(&mut self, event: Ev, w: &mut Window, cx: &mut Cx) {
        match event {
            Ev::Connected {
                session_id,
                agent_name,
                capabilities,
            } => {
                if self.live.switching && self.live.snapshot.id != session_id {
                    let profile = self
                        .live
                        .profile
                        .as_ref()
                        .map(|p| p.id.clone())
                        .unwrap_or_default();
                    self.finish_turn(Some(self.t(K::Stopped)), w, cx);
                    self.switch_draft((profile, session_id.clone()), w, cx);
                } else if !self.live.snapshot.id.is_empty() && self.live.snapshot.id != session_id {
                    self.live.handoff_pending = !self.assistant.chat.messages.is_empty();
                }
                self.live.generation += 1;
                self.live.connecting = false;
                self.live.switching = false;
                self.live.error = None;
                self.live.snapshot = Snapshot {
                    id: session_id,
                    name: agent_name,
                    caps: capabilities,
                    ..Default::default()
                };
                self.assistant.slash = None;
                self.assistant.chat.math.cancel_pending();
            }
            Ev::Disconnected(reason) => {
                self.finish_turn(Some(self.t(K::Stopped)), w, cx);
                self.live.epoch += 1;
                self.live.generation += 1;
                self.live.port = None;
                self.assistant.chat.math.cancel_pending();
                self.live.connecting = false;
                self.live.switching = false;
                self.live.error = Some(reason.map_or_else(
                    || self.t(K::Disconnected),
                    |error| ai_text::error(&self.tr, error).into_owned(),
                ));
                self.live.history_open = false;
                self.live.snapshot = Snapshot {
                    id: std::mem::take(&mut self.live.snapshot.id),
                    ..Default::default()
                };
                self.assistant.slash = None;
            }
            Ev::CommandError { option_id, message } => {
                if let Some(id) = option_id {
                    self.live.snapshot.pending.remove(&id);
                }
                self.live.error = Some(ai_text::error(&self.tr, message).into_owned());
            }
            Ev::SessionSwitchFailed(message) => {
                self.live.switching = false;
                self.live.error = Some(ai_text::error(&self.tr, message).into_owned());
            }
            Ev::InterruptRejected(error) => {
                let chat = &mut self.assistant.chat;
                if chat.cancelling()
                    && let Some(flight) = chat.turn.take()
                {
                    chat.turn = Turn::Streaming(flight);
                    chat.sync_request_inputs(cx);
                    self.live.error = Some(ai_text::error(&self.tr, error).into_owned());
                }
            }
            Ev::Error(e) => {
                self.live.snapshot.pending.clear();
                let message = ai_text::error(&self.tr, e).into_owned();
                self.live.error = Some(message.clone());
                self.finish_turn(Some(message), w, cx);
            }
            _ if self.live.switching => {}
            Ev::ConfigOptionsUpdated(options) => {
                let snap = &mut self.live.snapshot;
                if snap.options != options {
                    if let Some(name) = snap.confirmed_model_change(&options, &self.tr) {
                        self.assistant
                            .chat
                            .mark_switch(self.tr.text(K::ModelSwitched).replace("{name}", name));
                    }
                    snap.revision += 1;
                    snap.options = options;
                }
                snap.pending.clear();
                if self.assistant.chat.running() {
                    return;
                }
                let choices = snap
                    .options
                    .iter()
                    .filter_map(|o| {
                        let value = self.settings.live_default(o)?;
                        (snap.applied.insert(o.id.clone()) && o.current_value != value)
                            .then(|| (o.id.clone(), value.to_owned()))
                    })
                    .collect::<Vec<_>>();
                for (id, value) in choices {
                    self.choose_live(self.live.generation, id, value);
                }
            }
            Ev::CommandsUpdated(commands) => {
                self.live.snapshot.commands = Some(commands);
                self.refresh_slash(cx);
            }
            Ev::UsageUpdated(usage) => self.live.snapshot.usage = Some(usage),
            Ev::SessionsListed(history) => self.live.snapshot.history = Some(history),
            Ev::TurnStarted { .. } => self.assistant.chat.turn.started(),
            Ev::TurnCancelled => self.finish_turn(Some(self.t(K::Stopped)), w, cx),
            Ev::TurnCompleted { session_id } => {
                if let Some(id) = session_id {
                    self.live.snapshot.id = id;
                }
                let error = self.assistant.chat.cancelling().then(|| self.t(K::Stopped));
                self.finish_turn(error, w, cx)
            }
            other => self.turn_event(other, w, cx),
        }
    }
    fn turn_event(&mut self, event: Ev, w: &mut Window, cx: &mut Cx) {
        let chat = &mut self.assistant.chat;
        let disable_questions = !chat.streaming();
        let turn = chat.messages.len().saturating_sub(1);
        let is_request = matches!(&event, Ev::ApprovalRequested(_) | Ev::QuestionRequested(_));
        let f = match &mut chat.turn {
            Turn::Streaming(f) => f,
            // Requests already in the FIFO can reach the UI after Stop.
            Turn::Cancelling(f) if is_request => f,
            _ => return,
        };
        let Some(m) = chat.messages.last_mut() else {
            return;
        };
        let prior_cards = m.requests.len();
        if is_request
            || matches!(&event, Ev::TextDelta(s)|Ev::ThinkingDelta(s) if !s.is_empty())
            || matches!(&event, Ev::ToolActivity { .. } | Ev::ProposedEdit { .. })
        {
            f.pending_submission = None;
            self.live.handoff_pending = false;
        }
        match event {
            Ev::ThinkingDelta(chunk) => m.summary.tail.push_str(&chunk),
            Ev::TextDelta(chunk) => m.text.tail.push_str(&chunk),
            Ev::ToolActivity {
                call_id,
                name,
                detail,
                done,
                status,
                input,
                output,
                exit_code,
            } => m.steps.observe(
                call_id,
                ToolStep {
                    expanded: false,
                    name: name.into(),
                    detail: detail.into(),
                    done,
                    status: status.map(Into::into),
                    input: input.filter(|s| !s.is_empty()).map(Into::into),
                    output: output.filter(|s| !s.is_empty()).map(Into::into),
                    exit_code,
                },
            ),
            Ev::ProposedEdit {
                file,
                start_utf8: start,
                end_utf8: end,
                old_text: old,
                replacement,
            } if f
                .target
                .as_ref()
                .is_some_and(|t| f.root.join(&file) == t.path) =>
            {
                f.proposals.push(Proposal {
                    start,
                    end,
                    old,
                    replacement,
                });
            }
            Ev::ProposedEdit { .. } => m.error = Some(self.tr.text(K::SkippedProposal).into()),
            Ev::ApprovalRequested(r) => {
                cards::Request::approval(&mut m.requests, self.live.generation, r)
            }
            Ev::QuestionRequested(r) => cards::Request::question(
                &mut m.requests,
                self.live.generation,
                r,
                disable_questions,
                w,
                cx,
            ),
            _ => {}
        }
        if m.requests.len() > prior_cards {
            self.motion
                .cards
                .insert((turn, prior_cards), motion::Track::collapsed());
        }
    }
    fn finish_turn(&mut self, error: Option<String>, w: &mut Window, cx: &mut Cx) {
        let Some(f) = self.assistant.chat.turn.take() else {
            return;
        };
        // A queued submission is not acceptance. Leave the handoff armed
        // across rejection, cancellation or disconnect until the first
        // real response (above) or successful completion.
        if error.is_none() {
            self.live.handoff_pending = false;
        } else if let Some(backup) = f.pending_submission {
            let restored = backup.restore(&mut self.assistant, w, cx);
            let chat = &mut self.assistant.chat;
            if restored {
                chat.messages.pop();
                self.assistant.trace_open = chat.messages.last().is_some_and(|m| m.expanded);
                return;
            }
            if let Some(m) = chat.messages.last_mut() {
                m.unaccepted = true;
            }
        }
        let chat = &mut self.assistant.chat;
        let Some(m) = chat.messages.last_mut() else {
            return;
        };
        m.requests.iter_mut().for_each(cards::Request::expire);
        let resolve = error.is_none() && !f.proposals.is_empty();
        if let Some(error) = error {
            m.error = Some(error.into());
        }
        let now =
            time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc());
        m.completed = Some((
            m.started.take().map(|t| t.elapsed()).unwrap_or_default(),
            format!("{:02}:{:02}", now.hour(), now.minute()).into(),
        ));
        m.summary.finish();
        m.text.finish();
        // Preserve row identity for quotes, but keep raw tool payloads only
        // for the last four completed turns. Each turn is retired once.
        const RECENT: usize = 4;
        if let Some(i) = chat.messages.len().checked_sub(RECENT + 1) {
            let timeline = &mut chat.messages[i].steps;
            for step in &mut timeline.rows {
                step.input = None;
                step.output = None;
                step.expanded = false;
                if step.detail.len() > 256 {
                    step.detail =
                        format!("{}…", &step.detail[..step.detail.floor_char_boundary(256)]).into();
                }
            }
        }
        if resolve && let Some(target) = f.target {
            let turn = chat.messages.len() - 1;
            self.resolve_proposals(turn, target, f.proposals, w, cx);
        }
    }
    pub(in crate::shell) fn new_chat(&mut self, w: &mut Window, cx: &mut Cx) {
        let was_open = std::mem::replace(&mut self.assistant.open, true);
        self.switch_session(Cmd::NewSession, cx);
        w.focus(&self.assistant.draft.focus_handle(cx), cx);
        if !was_open {
            cx.notify();
        }
    }
    pub(in crate::shell) fn switch_session(&mut self, cmd: Cmd, cx: &mut Cx) {
        if !self.assistant.chat.running()
            && !self.live.switching
            && self.live.connected()
            && self.live.send(cmd, &self.tr)
        {
            self.live.switching = true;
            self.live.history_open = false;
            self.assistant.slash = None;
        }
        self.notify_assistant(cx);
    }
    pub(in crate::shell) fn stop_turn(&mut self, cx: &mut Cx) {
        let before = self.assistant_signal();
        let Some(port) = self.live.port.as_ref() else {
            return;
        };
        if !self.can_stop() {
            return;
        }
        let chat = &mut self.assistant.chat;
        let Some(flight) = chat.turn.take() else {
            return;
        };
        chat.turn = Turn::Cancelling(flight);
        chat.sync_request_inputs(cx);
        port.cancel_turn();
        self.notify_chat_change(before, cx);
    }
    pub(in crate::shell) fn submit_prompt(
        &mut self,
        comments_only: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if !self.live.connected() || self.live.switching || self.assistant.chat.running() {
            return;
        }
        let Some(root) = self.assistant.origin.clone() else {
            return;
        };
        let Some(send) = self.chat_request(comments_only, cx) else {
            return;
        };
        let target = self.active().map(|t| Target {
            editor: t.view.downgrade(),
            rev: t.view.read(cx).revision(),
            path: t.path.clone(),
            snapshot: t.view.read(cx).snapshot(),
        });
        let prior_context = if self.live.handoff_pending {
            handoff::prior_context(&self.assistant.chat.messages)
        } else {
            None
        };
        let before = self.assistant_signal();
        if !self.live.send(
            Cmd::SendPrompt {
                prompt: send.prompt.plain.to_string(),
                prior_context,
                contexts: send.contexts,
                quotes: send.quotes.clone(),
            },
            &self.tr,
        ) {
            self.notify_chat_change(before, cx);
            return;
        }
        let backup = Backup::take(&mut self.assistant, comments_only, w, cx);
        let chat = &mut self.assistant.chat;
        if let Some(previous) = chat.messages.last_mut() {
            previous.expanded = self.assistant.trace_open;
        }
        self.assistant.trace_open = false;
        chat.messages.push(Message {
            prompt: send.prompt,
            tools_open: true,
            quotes: send.quotes,
            started: Some(Instant::now()),
            ..Default::default()
        });
        chat.turn = Turn::Awaiting(Flight {
            pending_submission: Some(backup),
            target,
            root,
            proposals: Vec::new(),
        });
        let n = chat.messages.len();
        let prev = chat.scroll.item_count();
        chat.scroll.splice(prev..prev, n.saturating_sub(prev));
        chat.scroll.set_follow_mode(FollowMode::Tail);
        self.notify_chat_change(before, cx);
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
impl Workbench {
    pub(in crate::shell) fn test_live(&mut self, w: &mut Window, cx: &mut Cx) {
        use typeditor_ai::{ChoiceLabel, ConfigCategory, ConfigChoice, ConfigName};
        self.live.profile = self.settings.current_profile().cloned();
        let (tx, rx) = crossbeam_channel::bounded(32);
        let (_events, event_rx) = crossbeam_channel::bounded(1);
        let (cancel, cancel_rx) = crossbeam_channel::bounded(1);
        self.live.port = Some(LiveSession::new(tx, event_rx, cancel));
        self.live.test_commands = Some(rx);
        self.live.test_cancel = Some(cancel_rx);
        self.consume(
            Ev::Connected {
                session_id: "session".into(),
                agent_name: "test".into(),
                capabilities: SessionCapabilities {
                    supports_cancel: true,
                    supports_resume_session: true,
                    supports_list_sessions: true,
                    supports_images: false,
                },
            },
            w,
            cx,
        );
        self.consume(
            Ev::ConfigOptionsUpdated(
                [
                    ("model", ConfigCategory::Model),
                    ("effort", ConfigCategory::ThoughtLevel),
                    ("fast", ConfigCategory::FastMode),
                ]
                .into_iter()
                .map(|(id, category)| ConfigOption {
                    id: id.into(),
                    name: ConfigName::Peer(id.into()),
                    category,
                    current_value: "off".into(),
                    choices: ["off", "on"]
                        .into_iter()
                        .map(|v| ConfigChoice {
                            value: v.into(),
                            label: ChoiceLabel::Peer(v.into()),
                            description: None,
                            group: None,
                        })
                        .collect(),
                })
                .collect(),
            ),
            w,
            cx,
        );
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn switching_sessions_reuses_one_composer_and_bounds_inactive_data() {
    use crate::shell::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.test_live(w, cx);
            let composer = s.assistant.draft.clone();
            let compiler = s.assistant.chat.math.compiler.clone();
            let switch = |s: &mut Workbench, i: usize, w: &mut Window, cx: &mut Cx| {
                s.live.switching = true;
                s.consume(
                    Ev::Connected {
                        session_id: i.to_string(),
                        agent_name: "agent".into(),
                        capabilities: Default::default(),
                    },
                    w,
                    cx,
                );
            };
            for i in 0..12 {
                switch(s, i, w, cx);
                s.assistant
                    .draft
                    .update(cx, |d, cx| d.set_value(format!("draft {i}"), w, cx));
                let mut m = Message::default();
                m.text.frozen = format!("answer {i}").into();
                s.assistant.chat.messages.push(m);
                assert!(s.live.parked.0.len() <= 8);
                assert_eq!(s.assistant.draft, composer);
                assert!(Arc::ptr_eq(&compiler, &s.assistant.chat.math.compiler));
            }
            assert_eq!(s.live.parked.0.len(), 8);
            switch(s, 3, w, cx);
            assert_eq!(s.assistant.draft.read(cx).value(), "draft 3");
            assert_eq!(s.assistant.chat.messages[0].text.display(), "answer 3");
            switch(s, 0, w, cx);
            assert!(s.assistant.chat.messages.is_empty());
            assert!(s.assistant.draft.read(cx).value().is_empty());
        })
    });
    app.quit();
}
