//! One owner of the non-blocking command port. The bridge alone consumes
//! events; a new connection invalidates even already-delivered batches.
use super::queue::{FollowUpState, FollowUps};
use super::*;
use gpui_component::input::InputContent;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

/// A prompt may have been queued locally even though the server will reject it.
/// Keep exactly what was taken out of the editable UI until we see a real response.
pub(super) struct Backup {
    draft: Option<InputContent>,
    references: HashMap<u64, assistant::Reference>,
    quotes: HashMap<u64, QuoteAnchor>,
    comments: Arc<Vec<Comment>>,
    pub(super) images: Vec<images::Photo>,
}
impl Backup {
    pub(super) fn composer_empty(a: &AssistantState, cx: &App) -> bool {
        Self::draft_empty(a, cx) && a.review.comments.is_empty() && a.review.editor.is_none()
    }

    pub(super) fn draft_empty(a: &AssistantState, cx: &App) -> bool {
        let draft = a.draft.read(cx);
        draft.value().is_empty()
            && !draft.is_composing()
            && a.chat.images.draft.is_empty()
            && !a.chat.images.loading()
    }

    // Called synchronously on successful queueing, before the UI can change.
    fn take(a: &mut AssistantState, comments_only: bool, w: &mut Window, cx: &mut Cx) -> Self {
        let mut backup = Self {
            draft: None,
            references: HashMap::new(),
            quotes: HashMap::new(),
            comments: std::mem::take(&mut a.review.comments),
            images: Vec::new(),
        };
        a.review.expanded = false;
        if !comments_only {
            backup.draft = Some(a.draft.read(cx).content());
            backup.references = std::mem::take(&mut a.references);
            backup.quotes = std::mem::take(&mut a.review.quotes);
            a.chat.images.cancel_pending(cx);
            backup.images = std::mem::take(&mut a.chat.images.draft);
            a.draft.update(cx, |d, cx| d.set_value("", w, cx));
            a.completion = None;
            a.slash = None;
        }
        backup
    }
    /// A newer draft takes priority. Keep the unsuccessful row in that case
    /// so its text can still be recovered. Always requeue review comments.
    pub(super) fn restore(&mut self, a: &mut AssistantState, w: &mut Window, cx: &mut Cx) -> bool {
        if !self.comments.is_empty() {
            if let Some(id) = self.comments.iter().map(|comment| comment.id).max() {
                a.review.serial = a.review.serial.max(id);
            }
            if a.review.comments.is_empty() {
                a.review.comments = std::mem::take(&mut self.comments);
            } else {
                Arc::make_mut(&mut a.review.comments).splice(
                    ..0,
                    Arc::unwrap_or_clone(std::mem::take(&mut self.comments)),
                );
            }
            a.review.expanded = true;
        }
        if self.draft.is_some() {
            if !Self::draft_empty(a, cx) {
                return false;
            }
            a.references = std::mem::take(&mut self.references);
            a.review.quotes = std::mem::take(&mut self.quotes);
            a.chat.images.draft = std::mem::take(&mut self.images);
            if let Some(draft) = self.draft.take() {
                a.draft.update(cx, |d, cx| d.set_value(draft, w, cx));
            }
        }
        true
    }
}

use SessionCommand as Cmd;
use SessionEvent as Ev;
use typeditor_ai::{
    AiError, ChatContextItem, ConfigCategory, ConfigOption, ContextUsage, HarnessProfile,
    HarnessRegistry, LiveSession, McpServerSpec, ProtocolKind, SessionCapabilities, SessionSummary,
    SlashCommand, ToolKind,
};

#[derive(Default)]
pub(in crate::shell) struct Snapshot {
    pub id: String,
    pub name: String,
    pub(in crate::shell) title: Option<String>,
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

#[derive(PartialEq, Eq, Hash)]
struct SessionKey {
    profile: String,
    adapter: String,
    protocol: ProtocolKind,
    executable: Option<PathBuf>,
    working_dir: Option<PathBuf>,
    args: Vec<String>,
    mcp_servers: Vec<McpServerSpec>,
    id: String,
}

impl SessionKey {
    fn new(profile: &HarnessProfile, id: &str) -> Self {
        Self {
            profile: profile.id.clone(),
            adapter: profile.adapter_id.clone(),
            protocol: profile.protocol,
            executable: profile.executable_path.clone(),
            working_dir: profile.working_dir.clone(),
            args: profile.extra_args.clone(),
            mcp_servers: profile.mcp_servers.clone(),
            id: id.to_owned(),
        }
    }
}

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
    images: Vec<images::Photo>,
    followups: FollowUps,
    retry: VecDeque<(usize, RetryPrompt)>,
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

struct Preparation {
    token: Arc<AtomicBool>,
    steer: bool,
}

struct FileRescan {
    token: Arc<()>,
    epoch: u64,
    dirty: bool,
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
    deferred_options: BTreeMap<String, String>,
    pub error: Option<String>,
    pub(in crate::shell) retry_notice: Option<String>,
    peer_failure: Option<String>,
    resume_scope: Option<String>,
    last_session: Option<String>,
    resuming: Option<String>,
    pub(in crate::shell) compacting: bool,
    pub(in crate::shell) compaction_cancelling: bool,
    compaction_row: Option<usize>,
    handoff_pending: bool,
    turn_id: Option<String>,
    preparing: Option<Preparation>,
    rescan: Option<FileRescan>,
    followup_reload: Option<u64>,
    parked: Sessions,
    #[cfg(all(test, feature = "desktop", debug_assertions))]
    pub test_commands: Option<crossbeam_channel::Receiver<Cmd>>,
    #[cfg(all(test, feature = "desktop", debug_assertions))]
    test_cancel: Option<crossbeam_channel::Receiver<()>>,
}
impl Connection {
    fn cancel_preparation(&mut self) {
        if let Some(pending) = self.preparing.take() {
            pending.token.store(true, Ordering::Relaxed);
        }
    }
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
                    && a.approval_mode == b.approval_mode
                    && a.mcp_servers == b.mcp_servers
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
        self.try_send(cmd, tr).is_ok()
    }

    fn try_send(&mut self, cmd: Cmd, tr: &dyn Translator) -> Result<(), AiError> {
        let compact = matches!(&cmd, Cmd::CompactSession);
        let result = self
            .port
            .as_ref()
            .ok_or(AiError::Disconnected)
            .and_then(|p| p.send(cmd));
        self.error = result
            .err()
            .map(|error| ai_text::error(tr, error).into_owned());
        if compact && result.is_ok() {
            self.compacting = true;
        }
        result
    }
    pub(in crate::shell) fn deferred_value(&self, id: &str) -> Option<&str> {
        self.deferred_options.get(id).map(String::as_str)
    }

    fn send_option(&mut self, id: &str, value: &str, tr: &dyn Translator) -> bool {
        if !self.snapshot.pending.contains_key(id)
            && self.send(
                Cmd::SetConfigOption {
                    option_id: id.to_owned(),
                    value: value.to_owned(),
                },
                tr,
            )
        {
            self.snapshot
                .pending
                .insert(id.to_owned(), value.to_owned());
            true
        } else {
            false
        }
    }
}
#[derive(Clone)]
pub(in crate::shell) struct Submission {
    pub prompt: Prompt,
    pub contexts: Vec<ChatContextItem>,
    pub quotes: Vec<QuoteAnchor>,
}

pub(super) struct RetryPrompt {
    submission: Submission,
    photos: Vec<images::Photo>,
}

impl Submission {
    fn command(
        &self,
        contexts: Vec<ChatContextItem>,
        images: Vec<typeditor_ai::ImageAttachment>,
        steer: bool,
        prior_context: Option<String>,
    ) -> Cmd {
        let prompt = self.prompt.plain.to_string();
        let quotes = self.quotes.clone();
        if steer {
            Cmd::SteerTurn {
                prompt,
                contexts,
                quotes,
                images,
            }
        } else {
            Cmd::SendPrompt {
                prompt,
                prior_context,
                contexts,
                quotes,
                images,
            }
        }
    }
}

fn session_scope(root: &Path, profile: &HarnessProfile) -> String {
    let mut hasher = blake3::Hasher::new();
    let mut field = |bytes: &[u8]| {
        hasher.update(&(bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    };
    field(root.as_os_str().as_encoded_bytes());
    field(profile.id.as_bytes());
    field(profile.adapter_id.as_bytes());
    field(match profile.protocol {
        ProtocolKind::Acp => b"acp",
        ProtocolKind::AppServerJsonl => b"app-server",
        ProtocolKind::Cli => b"raw",
    });
    for path in [&profile.executable_path, &profile.working_dir] {
        field(
            path.as_deref()
                .map_or(b"", |path| path.as_os_str().as_encoded_bytes()),
        );
    }
    for arg in &profile.extra_args {
        field(arg.as_bytes());
    }
    if let Ok(servers) = serde_json::to_vec(&profile.mcp_servers) {
        field(&servers);
    }
    hasher.finalize().to_hex().to_string()
}
impl Conversation {
    fn clear_retries(&mut self, cx: &mut Cx) {
        for message in &mut self.messages {
            message.retry_plain = false;
        }
        retire(std::mem::take(&mut self.retry), cx);
    }

    fn pop_unaccepted(&mut self) {
        self.messages.pop();
        if self.messages.len() < self.scroll.item_count() {
            self.scroll
                .splice(self.messages.len()..self.scroll.item_count(), 0);
        }
    }
}
impl Workbench {
    fn arm_chat_resume(&mut self, scope: String) {
        self.live.last_session = if typeditor_ai::valid_session_id(&self.live.snapshot.id) {
            Some(self.live.snapshot.id.clone())
        } else {
            self.settings.last_ai_session(&scope).map(str::to_owned)
        };
        self.live.resume_scope = Some(scope);
    }

    fn remember_chat_session(&mut self, cx: &mut Cx) {
        if self.live.snapshot.caps.supports_resume_session
            && let Some(scope) = self.live.resume_scope.clone()
        {
            self.settings
                .remember_ai_session(scope, &self.live.snapshot.id, cx);
        }
    }

    fn fresh_chat_after_resume_failure(&mut self) {
        self.live.error = None;
        self.live.peer_failure = None;
        self.live.handoff_pending = !self.assistant.chat.messages.is_empty();
        for entry in &mut self.assistant.chat.followups.waiting {
            if entry.state == FollowUpState::Waiting {
                entry.state = FollowUpState::Unconfirmed;
            }
        }
    }

    fn interrupt_compaction(&mut self) {
        self.live.compacting = false;
        self.live.compaction_cancelling = false;
        let chat = &mut self.assistant.chat;
        if let Some(row) = self.live.compaction_row.take()
            && row + 1 == chat.messages.len()
            && !matches!(
                chat.messages[row].segments.as_slice(),
                [TurnSegment::Compaction(timeline::Compaction::Completed(_))]
            )
        {
            chat.pop_unaccepted();
        }
    }

    fn standalone_compaction(&mut self, event: Ev, cx: &App) {
        let chat = &mut self.assistant.chat;
        if let Some(row) = self.live.compaction_row {
            chat.messages[row].observe(event, cx.background_executor().now());
        } else if matches!(&event, Ev::Compaction { .. }) {
            let row = chat.messages.len();
            let mut message = Message::default();
            message.observe(event, cx.background_executor().now());
            chat.messages.push(message);
            let items = chat.scroll.item_count();
            if items <= row {
                chat.scroll.splice(items..items, row + 1 - items);
            }
            self.live.compaction_row = Some(row);
        }
    }

    pub(in crate::shell) fn choose_live(&mut self, generation: u64, id: String, value: String) {
        if self.live.generation != generation
            || !self.live.connected()
            || self.live.switching
            || !self.live.targets(self.settings.current_profile())
        {
            return;
        }
        let Some(option) = self
            .live
            .snapshot
            .options
            .iter()
            .find(|o| o.id == id && o.choices.iter().any(|c| c.value == value))
        else {
            return;
        };
        let running = self.assistant.chat.running() || self.live.compacting;
        if !running && self.live.deferred_options.is_empty() {
            self.live.send_option(&id, &value, &self.tr);
            return;
        }
        let effective = self
            .live
            .snapshot
            .pending
            .get(&id)
            .unwrap_or(&option.current_value);
        // Codex resets these choices when the model changes. An explicit
        // choice can matter even when it matches the current model's value.
        let model_resets_choice = self
            .settings
            .current_profile()
            .is_some_and(|profile| profile.protocol == ProtocolKind::AppServerJsonl)
            && matches!(
                option.category,
                ConfigCategory::ThoughtLevel | ConfigCategory::FastMode
            )
            && self.live.snapshot.options.iter().any(|o| {
                o.category == ConfigCategory::Model
                    && (self.live.deferred_options.contains_key(&o.id)
                        || self.live.snapshot.pending.contains_key(&o.id))
            });
        if *effective == value && !model_resets_choice {
            self.live.deferred_options.remove(&id);
        } else {
            self.live.deferred_options.insert(id, value);
        }
        if !running {
            self.flush_deferred_options();
        }
    }

    fn flush_deferred_options(&mut self) -> bool {
        if self.live.deferred_options.is_empty() {
            return true;
        }
        if self.assistant.chat.running()
            || self.live.compacting
            || !self.live.connected()
            || self.live.switching
            || !self.live.targets(self.settings.current_profile())
        {
            return false;
        }
        for model in [true, false] {
            for index in 0..self.live.snapshot.options.len() {
                let option = &self.live.snapshot.options[index];
                if (option.category == ConfigCategory::Model) != model {
                    continue;
                }
                let Some((id, value)) = self.live.deferred_options.remove_entry(&option.id) else {
                    continue;
                };
                if !self.live.send_option(&id, &value, &self.tr) {
                    self.live.deferred_options.insert(id, value);
                    return false;
                }
                self.live.snapshot.applied.insert(id);
            }
        }
        self.live.deferred_options.is_empty()
    }
    pub(in crate::shell) fn reset_chat(&mut self, w: &mut Window, cx: &mut Cx) {
        self.live.cancel_preparation();
        retire(std::mem::take(&mut self.assistant.chat.turn), cx);
        self.assistant.chat.clear_retries(cx);
        self.assistant.chat.math.clear(w, cx);
        self.assistant.chat.images.retire(Some(w), cx);
        retire(std::mem::take(&mut self.assistant.chat.images.draft), cx);
        retire(std::mem::take(&mut self.assistant.chat.followups), cx);
        let parked = std::mem::take(&mut self.live.parked);
        retire(parked, cx);
        self.live = Connection {
            epoch: self.live.epoch + 1,
            generation: self.live.generation + 1,
            ..Default::default()
        };
    }
    fn switch_draft(&mut self, key: &SessionKey, w: &mut Window, cx: &mut Cx) {
        let next = self.live.parked.0.pop(key).unwrap_or_default();
        let a = &mut self.assistant;
        a.collect_draft_payloads(cx);
        a.chat.math.clear(w, cx);
        a.chat.images.retire(Some(w), cx);
        let images = std::mem::take(&mut a.chat.images.draft);
        let followups = std::mem::take(&mut a.chat.followups);
        let retry = std::mem::take(&mut a.chat.retry);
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
                images,
                followups,
                retry,
            };
            let evicted = self
                .live
                .parked
                .0
                .push(SessionKey::new(p, &self.live.snapshot.id), last);
            if let Some(old) = evicted {
                retire(old, cx);
            }
        }
        a.chat.messages = settled_messages(next.messages);
        a.chat.images.draft = next.images;
        a.chat.followups = next.followups;
        a.chat.retry = next.retry;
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
        self.sync_chat_images(w, cx);
    }

    fn park_followups(&mut self, w: &mut Window, cx: &mut Cx) {
        let chat = &mut self.assistant.chat;
        chat.images.retire(Some(w), cx);
        let images = std::mem::take(&mut chat.images.draft);
        let followups = std::mem::take(&mut chat.followups);
        if let Some(profile) = &self.live.profile
            && (!followups.is_empty() || !images.is_empty())
        {
            let key = SessionKey::new(profile, &self.live.snapshot.id);
            let mut parked = self.live.parked.0.pop(&key).unwrap_or_default();
            parked.images = images;
            parked.followups = followups;
            if let Some(old) = self.live.parked.0.push(key, parked) {
                retire(old, cx);
            }
        }
        self.sync_chat_images(w, cx);
    }

    fn change_transport(&mut self, profile: Option<HarnessProfile>, w: &mut Window, cx: &mut Cx) {
        self.finish_turn(Some(self.t(K::Stopped)), false, w, cx);
        self.interrupt_compaction();
        self.assistant.chat.clear_retries(cx);
        self.park_followups(w, cx);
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
            rescan: self.live.rescan.take(),
            handoff_pending,
            ..Default::default()
        };
    }
    pub(in crate::shell) fn can_reconnect_chat(&self) -> bool {
        self.assistant.origin.is_some()
            && self.session.project.is_some()
            && !self.session.loading
            && self.session.closing.is_none()
            && self.settings.current_profile().is_some()
            && !self.live.connecting
            && !self.live.connected()
    }

    pub(in crate::shell) fn reconnect_chat(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.can_reconnect_chat() {
            self.sync_chat_transport(true, w, cx);
        }
    }

    pub(in crate::shell) fn sync_chat(&mut self, w: &mut Window, cx: &mut Cx) {
        self.sync_chat_transport(false, w, cx);
    }

    fn sync_chat_transport(&mut self, reconnect: bool, w: &mut Window, cx: &mut Cx) {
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
        if self.assistant.chat.images.needs_sync(self.assistant.open) {
            self.sync_chat_images(w, cx);
        }
        if !self.assistant.open {
            self.live.retry_on_open =
                self.live.profile.is_some() && !self.live.connecting && !self.live.connected();
        }
        let retry = self.assistant.open && std::mem::take(&mut self.live.retry_on_open);
        if retry || reconnect {
            self.live.error = None;
        }
        let start = (reconnect || self.assistant.open)
            && !self.live.connected()
            && !self.live.connecting
            && (reconnect || self.send_unavailable().is_none());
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
            move || {
                let scope = session_scope(&root, &profile);
                let port = HarnessRegistry::with_builtins().open_session(&profile, root);
                (port, scope)
            },
            move |s, (result, scope), w, cx| {
                if s.live.epoch != epoch {
                    return;
                }
                let before = s.assistant_signal();
                let settings_before = s.live.settings_state();
                match result {
                    Ok(port) => {
                        s.arm_chat_resume(scope);
                        s.attach_transport(port, w, cx);
                    }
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
                self.live.followup_reload = None;
                self.live.retry_notice = None;
                self.live.peer_failure = None;
                let resuming = self.live.resuming.take().is_some();
                let previous = self.live.last_session.take();
                let bootstrap = previous.is_some();
                let key = self
                    .live
                    .profile
                    .as_ref()
                    .map(|profile| SessionKey::new(profile, &session_id));
                if self.live.switching
                    && !resuming
                    && self.live.snapshot.id != session_id
                    && let Some(key) = key.as_ref()
                {
                    self.finish_turn(Some(self.t(K::Stopped)), false, w, cx);
                    self.switch_draft(key, w, cx);
                } else if !resuming
                    && !bootstrap
                    && !self.live.snapshot.id.is_empty()
                    && self.live.snapshot.id != session_id
                {
                    self.finish_turn(Some(self.t(K::Stopped)), false, w, cx);
                    self.park_followups(w, cx);
                    self.assistant.chat.clear_retries(cx);
                    self.live.handoff_pending = !self.assistant.chat.messages.is_empty();
                }
                if !self.live.switching
                    && !bootstrap
                    && let Some(key) = key.as_ref()
                    && let Some(parked) = self.live.parked.0.get_mut(key)
                    && (!parked.followups.is_empty() || !parked.images.is_empty())
                {
                    self.assistant.chat.images.draft = std::mem::take(&mut parked.images);
                    self.assistant.chat.followups = std::mem::take(&mut parked.followups);
                    self.sync_chat_images(w, cx);
                }
                self.live.generation += 1;
                self.live.connecting = false;
                self.live.switching = false;
                self.live.deferred_options.clear();
                self.live.error = None;
                self.live.snapshot = Snapshot {
                    id: session_id,
                    name: agent_name,
                    caps: capabilities,
                    ..Default::default()
                };
                self.assistant.slash = None;
                self.assistant.chat.math.cancel_pending();
                self.assistant.chat.images.cancel_pending(cx);
                if let Some(session_id) = previous.filter(|id| *id != self.live.snapshot.id) {
                    if self.live.snapshot.caps.supports_resume_session
                        && self.live.send(
                            Cmd::ResumeSession {
                                session_id: session_id.clone(),
                            },
                            &self.tr,
                        )
                    {
                        self.live.resuming = Some(session_id);
                        self.live.switching = true;
                        return;
                    }
                    self.fresh_chat_after_resume_failure();
                }
                self.remember_chat_session(cx);
            }
            Ev::Disconnected(reason) => {
                self.live.followup_reload = None;
                self.rescan_chat_files(w, cx);
                let peer_failure = self.live.peer_failure.take();
                let keep_failed = peer_failure.is_some();
                let message = peer_failure
                    .or_else(|| reason.map(|error| ai_text::error(&self.tr, error).into_owned()))
                    .or_else(|| self.live.error.clone())
                    .unwrap_or_else(|| self.t(K::Disconnected));
                self.finish_turn(Some(message.clone()), keep_failed, w, cx);
                self.interrupt_compaction();
                self.live.epoch += 1;
                self.live.generation += 1;
                self.live.port = None;
                self.assistant.chat.math.cancel_pending();
                self.assistant.chat.images.cancel_pending(cx);
                self.live.connecting = false;
                self.live.switching = false;
                self.live.last_session = None;
                self.live.deferred_options.clear();
                self.live.error = Some(message);
                self.live.history_open = false;
                self.live.snapshot = Snapshot {
                    id: self
                        .live
                        .resuming
                        .take()
                        .unwrap_or_else(|| std::mem::take(&mut self.live.snapshot.id)),
                    title: self.live.snapshot.title.take(),
                    ..Default::default()
                };
                self.assistant.slash = None;
            }
            Ev::CommandError { option_id, message } => {
                if option_id.is_none() {
                    if self.live.compacting && self.live.compaction_row.is_none() {
                        self.interrupt_compaction();
                        self.flush_deferred_options();
                    }
                    self.live.retry_notice = None;
                }
                if let Some(id) = option_id {
                    self.live.snapshot.pending.remove(&id);
                    if !self.live.deferred_options.is_empty() {
                        if self.assistant.chat.followups.blocked {
                            self.drain_followup(w, cx);
                        } else {
                            self.flush_deferred_options();
                        }
                    }
                }
                self.live.error = Some(
                    self.live
                        .peer_failure
                        .take()
                        .unwrap_or_else(|| ai_text::error(&self.tr, message).into_owned()),
                );
            }
            Ev::SessionSwitchFailed(message) => {
                self.live.switching = false;
                if self.live.resuming.take().is_some() {
                    self.fresh_chat_after_resume_failure();
                    self.remember_chat_session(cx);
                    let options = std::mem::take(&mut self.live.snapshot.options);
                    self.consume(Ev::ConfigOptionsUpdated(options), w, cx);
                } else {
                    self.live.error = Some(
                        self.live
                            .peer_failure
                            .take()
                            .unwrap_or_else(|| ai_text::error(&self.tr, message).into_owned()),
                    );
                }
            }
            Ev::InterruptRejected(error) => {
                let detail = self.live.peer_failure.take();
                if std::mem::take(&mut self.live.compaction_cancelling) {
                    self.live.error = Some(
                        detail.unwrap_or_else(|| ai_text::error(&self.tr, error).into_owned()),
                    );
                    return;
                }
                let chat = &mut self.assistant.chat;
                if chat.cancelling()
                    && self.live.preparing.is_none()
                    && let Some(flight) = chat.turn.take()
                {
                    chat.turn = Turn::Streaming(flight);
                    chat.sync_request_inputs(cx);
                    self.live.error = Some(
                        detail.unwrap_or_else(|| ai_text::error(&self.tr, error).into_owned()),
                    );
                }
            }
            Ev::Error(e) => {
                self.live.followup_reload = None;
                let compacting = self.live.compacting;
                if self.assistant.chat.running() {
                    self.rescan_chat_files(w, cx);
                }
                self.live.snapshot.pending.clear();
                let peer_failure = self.live.peer_failure.take();
                let keep_failed = peer_failure.is_some()
                    || self.assistant.chat.streaming() && e != AiError::TurnStartFailed;
                let message =
                    peer_failure.unwrap_or_else(|| ai_text::error(&self.tr, e).into_owned());
                self.finish_turn(Some(message.clone()), keep_failed, w, cx);
                self.interrupt_compaction();
                if compacting {
                    self.flush_deferred_options();
                }
                self.live.error = Some(message);
            }
            Ev::ConfigOptionsUpdated(options) if self.live.resuming.is_some() => {
                self.live.snapshot.options = options;
            }
            Ev::CommandsUpdated(commands) if self.live.resuming.is_some() => {
                self.live.snapshot.commands = Some(commands);
            }
            Ev::TitleUpdated(title)
                if self.live.connected()
                    && (!self.live.switching || self.live.resuming.is_some()) =>
            {
                let title = title.trim();
                self.live.snapshot.title = (!title.is_empty()).then(|| title.to_owned());
            }
            Ev::PeerStatus {
                detail,
                rate_limited,
                will_retry,
            } => {
                let detail = (!detail.is_empty()).then_some(detail);
                if will_retry && !self.live.switching {
                    let label = self.t(if rate_limited {
                        K::AiRateLimited
                    } else {
                        K::AiRetrying
                    });
                    self.live.retry_notice = Some(
                        detail.map_or_else(|| label.clone(), |detail| format!("{label} {detail}")),
                    );
                } else if !will_retry {
                    self.live.retry_notice = None;
                    self.live.peer_failure =
                        if rate_limited {
                            let label = self.t(K::AiRateLimited);
                            Some(detail.map_or_else(
                                || label.clone(),
                                |detail| format!("{label} {detail}"),
                            ))
                        } else {
                            detail
                        };
                }
            }
            _ if self.live.switching => {}
            Ev::HistoryLoaded(turns) => {
                let chat = &mut self.assistant.chat;
                let replacing = !chat.messages.is_empty();
                // Rejected image recovery still refers to its local transcript row.
                if chat.running()
                    || (replacing && chat.images.loading())
                    || self.live.compacting
                    || chat.messages.iter().any(|m| m.unaccepted || m.retry_plain)
                    || !chat.retry.is_empty()
                    || chat
                        .messages
                        .iter()
                        .filter(|m| m.completed.is_some())
                        .count()
                        >= turns.len()
                {
                    retire(turns, cx);
                    return;
                }
                let now = Instant::now();
                let messages = turns
                    .into_iter()
                    .map(|turn| Message::from_history(turn, now))
                    .collect();
                let previous = std::mem::replace(&mut chat.messages, messages);
                self.live.handoff_pending = false;
                chat.scroll.reset(chat.messages.len());
                chat.scroll.set_follow_mode(FollowMode::Tail);
                if replacing {
                    retire(previous, cx);
                    // In-flight math plans and row callbacks refer to the old indices.
                    self.live.generation += 1;
                    chat.selection_segment = None;
                    self.assistant.review.selection = None;
                    self.assistant.review.drag_start = None;
                    chat.math.clear(w, cx);
                    chat.images.retire(Some(w), cx);
                    self.motion.reset_assistant();
                    self.sync_chat_images(w, cx);
                }
                // Visible rows prepare math again when the list renders.
                self.notify_assistant(cx);
            }
            Ev::FileEdited(record) => {
                if self.live.connected()
                    && self.assistant.chat.running()
                    && self
                        .live
                        .preparing
                        .as_ref()
                        .is_none_or(|pending| pending.steer)
                {
                    self.ai_file_edited(*record, w, cx);
                    self.rescan_chat_files(w, cx);
                } else {
                    retire(record, cx);
                }
            }
            Ev::ConfigOptionsUpdated(options) => {
                let retry_followup =
                    self.assistant.chat.followups.blocked && !self.live.deferred_options.is_empty();
                let snap = &mut self.live.snapshot;
                for option in &options {
                    if snap.pending.get(&option.id) == Some(&option.current_value) {
                        snap.pending.remove(&option.id);
                    }
                }
                if snap.options != options {
                    if let Some(name) = snap.confirmed_model_change(&options, &self.tr) {
                        self.assistant
                            .chat
                            .mark_switch(self.tr.text(K::ModelSwitched).replace("{name}", name));
                    }
                    snap.revision += 1;
                    snap.options = options;
                }
                self.live.deferred_options.retain(|id, value| {
                    snap.options
                        .iter()
                        .any(|o| o.id == *id && o.choices.iter().any(|c| c.value == *value))
                });
                if self.assistant.chat.running() || !self.flush_deferred_options() {
                    return;
                }
                let snap = &mut self.live.snapshot;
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
                if retry_followup {
                    self.drain_followup(w, cx);
                }
            }
            Ev::CommandsUpdated(commands) => {
                self.live.snapshot.commands = Some(commands);
                self.refresh_slash(cx);
            }
            Ev::UsageUpdated(usage) => self.live.snapshot.usage = Some(usage),
            Ev::SessionsListed(history) => self.live.snapshot.history = Some(history),
            Ev::TurnStarted { turn_id } => {
                if self.live.compacting {
                    self.standalone_compaction(
                        Ev::Compaction {
                            in_progress: true,
                            summary: None,
                        },
                        cx,
                    );
                    return;
                }
                let turn = &mut self.assistant.chat.turn;
                if self.live.preparing.is_none()
                    && matches!(turn, Turn::Awaiting(_) | Turn::Cancelling(_))
                    && self.live.turn_id.is_none()
                {
                    self.live.turn_id = turn_id;
                    turn.started();
                }
            }
            Ev::TurnCancelled => {
                if self.live.compacting {
                    self.interrupt_compaction();
                    self.flush_deferred_options();
                }
                self.live.retry_notice = None;
                self.live.peer_failure = None;
                if !self.live.connected()
                    || !self.assistant.chat.running()
                    || self.live.preparing.as_ref().is_some_and(|p| !p.steer)
                {
                    return;
                }
                self.live.followup_reload = None;
                self.rescan_chat_files(w, cx);
                self.finish_turn(Some(self.t(K::Stopped)), false, w, cx);
                self.flush_deferred_options();
            }
            Ev::TurnCompleted { session_id } => {
                if session_id.as_ref().is_some_and(|id| {
                    !self.live.snapshot.id.is_empty() && *id != self.live.snapshot.id
                }) {
                    return;
                }
                if !self.assistant.chat.running() {
                    if self.live.compacting {
                        self.interrupt_compaction();
                        self.flush_deferred_options();
                    }
                    self.live.retry_notice = None;
                    self.live.peer_failure = None;
                }
                let chat = &self.assistant.chat;
                if !self.live.connected()
                    || (!chat.streaming() && !chat.cancelling())
                    || self
                        .live
                        .preparing
                        .as_ref()
                        .is_some_and(|pending| !pending.steer)
                {
                    return;
                }
                if let Some(id) = session_id
                    && self.live.snapshot.id != id
                {
                    self.live.snapshot.id = id;
                    self.remember_chat_session(cx);
                }
                let drain = !self.assistant.chat.cancelling();
                let error = (!drain).then(|| self.t(K::Stopped));
                self.rescan_chat_files(w, cx);
                self.finish_turn(error, false, w, cx);
                self.live.peer_failure = None;
                self.flush_deferred_options();
                if drain && self.assistant.chat.followups.next_sendable().is_some() {
                    if let Some(project) = &self.session.project {
                        self.live.followup_reload = Some(project.wanted.project_epoch);
                    } else {
                        self.drain_followup(w, cx);
                    }
                }
            }
            Ev::SteerAccepted { turn_id } => {
                let chat = &mut self.assistant.chat;
                if self.live.turn_id.as_ref() == Some(&turn_id)
                    && self.live.preparing.is_none()
                    && let Some(message) = chat.messages.last_mut()
                    && let Some(entry) = chat.followups.steering.take()
                {
                    match &mut chat.turn {
                        Turn::Streaming(flight) | Turn::Cancelling(flight) => {
                            flight.accepted = true;
                            if let Some(backup) = flight.pending_submission.take() {
                                retire(backup, cx);
                            }
                        }
                        _ => {}
                    }
                    chat.followups.reserved_image = false;
                    if let Some(dispatched) = chat.followups.dispatching.take() {
                        retire(dispatched, cx);
                    }
                    self.live.handoff_pending = false;
                    message.push_segment(
                        TurnSegment::Steer {
                            prompt: entry.submission.prompt,
                            quotes: entry.submission.quotes,
                            images: entry
                                .backup
                                .images
                                .iter()
                                .map(images::Photo::for_history)
                                .collect(),
                        },
                        Instant::now(),
                    );
                    retire(entry.backup, cx);
                    retire(entry.submission.contexts, cx);
                    self.sync_chat_images(w, cx);
                }
            }
            Ev::SteerRejected(error) => {
                let detail = self.live.peer_failure.take();
                let queue = &mut self.assistant.chat.followups;
                if self.live.preparing.is_none()
                    && let Some(entry) = queue.steering.take()
                {
                    queue.retry(entry);
                    self.live.error = Some(
                        detail.unwrap_or_else(|| ai_text::error(&self.tr, error).into_owned()),
                    );
                }
            }
            event @ (Ev::Compaction { .. } | Ev::CompactionInterrupted)
                if self.live.compacting && !self.assistant.chat.running() =>
            {
                self.standalone_compaction(event, cx);
            }
            event => {
                if matches!(&event, Ev::TextDelta(s) | Ev::ThinkingDelta(s) if !s.is_empty()) {
                    self.live.retry_notice = None;
                }
                if let Ev::ToolActivity {
                    kind,
                    done,
                    locations,
                    diff,
                    ..
                } = &event
                    && (self.assistant.chat.streaming() || self.assistant.chat.cancelling())
                {
                    if (*kind == ToolKind::Edit || diff.is_some())
                        && self
                            .live
                            .preparing
                            .as_ref()
                            .is_none_or(|pending| pending.steer)
                    {
                        self.ai_tool_paths(locations, diff.as_deref(), w, cx);
                    }
                    if *done && matches!(kind, ToolKind::Edit | ToolKind::Execute) {
                        self.rescan_chat_files(w, cx);
                    }
                }
                self.turn_event(event, w, cx);
            }
        }
    }

    pub(in crate::shell) fn rescan_chat_files(&mut self, w: &Window, cx: &mut Cx) {
        let Some(project) = self.session.project.as_ref() else {
            return;
        };
        let epoch = project.wanted.project_epoch;
        if let Some(scan) = &mut self.live.rescan
            && scan.epoch == epoch
        {
            scan.dirty = true;
            return;
        }
        let vfs = project.vfs.clone();
        let token = Arc::new(());
        self.live.rescan = Some(FileRescan {
            token: token.clone(),
            epoch,
            dirty: false,
        });
        work(
            w,
            cx,
            move || vfs.rescan(),
            move |s, _, w, cx| {
                if !s
                    .live
                    .rescan
                    .as_ref()
                    .is_some_and(|scan| Arc::ptr_eq(&scan.token, &token))
                {
                    return;
                }
                let trailing = s.live.rescan.take().is_some_and(|scan| scan.dirty);
                if !s
                    .session
                    .project
                    .as_ref()
                    .is_some_and(|p| p.wanted.project_epoch == epoch)
                {
                    return;
                }
                s.refresh_file_state(w, cx);
                if trailing {
                    s.rescan_chat_files(w, cx);
                } else {
                    s.resume_followup_after_reload(w, cx);
                }
            },
        );
    }

    pub(in crate::shell) fn defer_followup_after_reload(&self, w: &Window, cx: &mut Cx) {
        if self.live.followup_reload.is_some() {
            cx.defer_in(w, Self::resume_followup_after_reload);
        }
    }

    fn resume_followup_after_reload(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(epoch) = self.live.followup_reload else {
            return;
        };
        let Some(project) = self
            .session
            .project
            .as_ref()
            .filter(|p| p.wanted.project_epoch == epoch)
        else {
            self.live.followup_reload = None;
            return;
        };
        if self
            .live
            .rescan
            .as_ref()
            .is_some_and(|scan| scan.epoch == epoch)
        {
            return;
        }
        if self.session.tabs.iter().any(|tab| {
            matches!(tab.reload, session::FileReload::Running { .. })
                && !tab.dirty(cx)
                && project
                    .vfs
                    .revision(tab.id)
                    .is_some_and(|rev| rev != tab.view.read(cx).revision())
        }) {
            return;
        }
        self.live.followup_reload = None;
        let before = self.assistant_signal();
        self.drain_followup(w, cx);
        self.notify_chat_change(before, cx);
    }
    fn turn_event(&mut self, event: Ev, w: &mut Window, cx: &mut Cx) {
        let chat = &mut self.assistant.chat;
        let disable_questions = !chat.streaming();
        let turn = chat.messages.len().saturating_sub(1);
        let is_request = matches!(&event, Ev::ApprovalRequested(_) | Ev::QuestionRequested(_));
        let f = match &mut chat.turn {
            Turn::Streaming(f) => f,
            // Requests and their resolutions can reach the UI after Stop.
            Turn::Cancelling(f)
                if is_request
                    || matches!(
                        event,
                        Ev::CompactionInterrupted | Ev::ApprovalResolved { .. }
                    ) =>
            {
                f
            }
            _ => return,
        };
        let Some(m) = chat.messages.last_mut() else {
            return;
        };
        let prior_cards = m.requests.len();
        if is_request
            || matches!(&event, Ev::TextDelta(s)|Ev::ThinkingDelta(s) if !s.is_empty())
            || matches!(
                &event,
                Ev::ToolActivity { .. } | Ev::PlanUpdated(_) | Ev::Compaction { .. }
            )
        {
            f.accepted = true;
            if let Some(backup) = f.pending_submission.take() {
                retire(backup, cx);
            }
            chat.followups.reserved_image = false;
            if let Some(dispatched) = chat.followups.dispatching.take() {
                retire(dispatched, cx);
            }
            self.live.handoff_pending = false;
        }
        match event {
            Ev::ThinkingDelta(_)
            | Ev::ThinkingCompleted
            | Ev::TextDelta(_)
            | Ev::ToolActivity { .. }
            | Ev::PlanUpdated(_) => m.observe(event, Instant::now()),
            Ev::Compaction { .. } => m.observe(event, cx.background_executor().now()),
            Ev::CompactionInterrupted => m.observe(event, Instant::now()),
            Ev::ApprovalRequested(r) => {
                cards::Request::approval(&mut m.requests, self.live.generation, r)
            }
            Ev::ApprovalResolved { request_id } => {
                cards::Request::resolve_approval(&mut m.requests, self.live.generation, &request_id)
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
            m.push_segment(TurnSegment::Request(prior_cards), Instant::now());
            self.motion
                .cards
                .insert((turn, prior_cards), motion::Track::collapsed());
        }
    }
    fn finish_turn(
        &mut self,
        error: Option<String>,
        peer_failed: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.live.retry_notice = None;
        let chat = &mut self.assistant.chat;
        let cancelled = chat.cancelling();
        let unsent = self.live.preparing.as_ref().is_some_and(|p| !p.steer);
        let discard = error.is_some()
            && (unsent || matches!(chat.turn, Turn::Awaiting(_)))
            && (chat.followups.dispatching.is_some()
                || matches!(&chat.turn, Turn::Awaiting(f) | Turn::Cancelling(f)
                    if f.pending_submission.is_some()));
        let turn = chat.messages.len().saturating_sub(1);
        let Some(f) = chat.turn.take() else {
            return;
        };
        self.live.turn_id = None;
        self.live.cancel_preparation();
        if discard {
            self.ai_discard_checkpoint(turn, cx);
        }
        let chat = &mut self.assistant.chat;
        chat.followups.blocked = false;
        chat.followups.reserved_image = false;
        if let Some(mut entry) = chat.followups.steering.take() {
            entry.state = FollowUpState::Unconfirmed;
            chat.followups.retry(entry);
        }
        let queued = chat.followups.dispatching.take();
        let preserve_failure = error.is_some()
            && (f.retrying
                || !cancelled
                    && (peer_failed || f.pending_submission.is_none() && queued.is_none()));
        if preserve_failure {
            // Keep recent failed submissions without retaining full image payloads
            // for every historical row.
            const RETAINED_FAILURES: usize = 4;
            let m = &mut chat.messages[turn];
            m.unaccepted = !f.accepted;
            if f.retry.submission.contexts.is_empty()
                && f.retry.submission.quotes.is_empty()
                && f.retry.photos.is_empty()
            {
                m.retry_plain = true;
                retire(f.retry, cx);
            } else {
                if chat.retry.len() >= RETAINED_FAILURES {
                    retire(chat.retry.pop_front(), cx);
                }
                chat.retry.push_back((turn, f.retry));
            }
            retire((f.pending_submission, queued), cx);
        } else {
            retire(f.retry, cx);
            // A queued submission is not acceptance. Leave the handoff armed
            // across rejection, cancellation or disconnect until the first
            // real response (above) or successful completion.
            if error.is_none() {
                self.live.handoff_pending = false;
                if let Some(backup) = f.pending_submission {
                    retire(backup, cx);
                }
                if let Some(entry) = queued {
                    retire(entry, cx);
                }
            } else if let Some(entry) = queued {
                chat.followups.retry(entry);
                chat.pop_unaccepted();
                self.sync_chat_images(w, cx);
                return;
            } else if let Some(mut backup) = f.pending_submission {
                let restored = backup.restore(&mut self.assistant, w, cx);
                let chat = &mut self.assistant.chat;
                if restored {
                    chat.pop_unaccepted();
                    self.sync_chat_images(w, cx);
                    return;
                }
                let turn = chat.messages.len().saturating_sub(1);
                if let Some(m) = chat.messages.last_mut() {
                    m.unaccepted = true;
                    if unsent || !backup.images.is_empty() {
                        m.images = backup.images.clone();
                        let submission = Submission {
                            prompt: m.prompt.clone(),
                            contexts: Vec::new(),
                            quotes: Vec::new(),
                        };
                        let mut recovery = chat.followups.capture(submission, backup);
                        recovery.state = FollowUpState::RejectedImage(turn);
                        chat.followups.waiting.push_back(recovery);
                    }
                }
            }
        }
        let chat = &mut self.assistant.chat;
        let Some(m) = chat.messages.last_mut() else {
            return;
        };
        m.requests.iter_mut().for_each(cards::Request::expire);
        if let Some(error) = error {
            m.error = Some(error.into());
        }
        m.settle(Instant::now());
        let now =
            time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc());
        m.completed = Some((
            m.started.take().map(|t| t.elapsed()).unwrap_or_default(),
            format!("{:02}:{:02}", now.hour(), now.minute()).into(),
        ));
        // Preserve row identity for quotes, but keep raw tool payloads only
        // for the last four completed turns. Each turn is retired once.
        const RECENT: usize = 4;
        if let Some(i) = chat.messages.len().checked_sub(RECENT + 1) {
            chat.messages[i].retire_tools();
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
        if self.assistant.chat.running() || self.live.compacting {
            self.live.error = Some(ai_text::error(&self.tr, AiError::SwitchBusy).into_owned());
        } else if !self.live.switching && self.live.connected() && self.live.send(cmd, &self.tr) {
            self.live.followup_reload = None;
            self.live.switching = true;
            self.live.retry_notice = None;
            self.live.peer_failure = None;
            self.live.deferred_options.clear();
            self.live.history_open = false;
            self.assistant.slash = None;
        }
        self.notify_assistant(cx);
    }
    pub(in crate::shell) fn stop_turn(&mut self, cx: &mut Cx) {
        let before = self.assistant_signal();
        if self.live.compacting {
            if self.can_stop() {
                self.live.compaction_cancelling = self.live.send(Cmd::CancelTurn, &self.tr);
                self.notify_chat_change(before, cx);
            }
            return;
        }
        if self.live.followup_reload.take().is_some() {
            self.notify_chat_change(before, cx);
            return;
        }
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
        if let Some(pending) = &self.live.preparing {
            pending.token.store(true, Ordering::Relaxed);
            if !pending.steer {
                self.notify_chat_change(before, cx);
                return;
            }
            self.live.preparing = None;
            if let Some(entry) = chat.followups.steering.take() {
                chat.followups.retry(entry);
            }
        }
        port.cancel_turn();
        self.notify_chat_change(before, cx);
    }
    pub(in crate::shell) fn submit_prompt(
        &mut self,
        comments_only: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if !self.live.connected()
            || self.live.switching
            || self.assistant.chat.images.loading()
            || (!comments_only && self.assistant.draft.read(cx).is_composing())
        {
            return;
        }
        if self.assistant.origin.is_none() {
            return;
        }
        if !comments_only && self.handle_local_slash(w, cx) {
            return;
        }
        if self.live.compacting {
            return;
        }
        let before = self.assistant_signal();
        if self.assistant.chat.followups.blocked
            && (self.assistant.chat.running() || self.drain_followup(w, cx))
        {
            self.notify_chat_change(before, cx);
            return;
        }
        let has_images = !comments_only && !self.assistant.chat.images.draft.is_empty();
        if has_images && !self.live.snapshot.caps.supports_images {
            self.live.error = Some(self.t(K::ChatImagesUnsupported));
            self.notify_chat_change(before, cx);
            return;
        }
        let running = self.assistant.chat.running() || self.live.followup_reload.is_some();
        if !running && !self.flush_deferred_options() {
            self.notify_chat_change(before, cx);
            return;
        }
        if (running || has_images || self.session.project.is_some())
            && self.assistant.chat.followups.full()
        {
            self.live.error = Some(self.t(K::ChatQueueFull));
            self.notify_chat_change(before, cx);
            return;
        }
        let Some(send) = self.chat_request(comments_only, cx) else {
            return;
        };
        let steer = self.can_steer();
        let prior_context = (!running && self.live.handoff_pending)
            .then(|| handoff::prior_context(&self.assistant.chat.messages))
            .flatten();
        let backup = Backup::take(&mut self.assistant, comments_only, w, cx);
        let preparation = (!running || steer).then(|| (send.clone(), backup.images.clone()));
        if running {
            let queue = &mut self.assistant.chat.followups;
            let entry = queue.capture(send, backup);
            if steer {
                queue.steering = Some(entry);
            } else {
                queue.waiting.push_back(entry);
                self.live.error = None;
            }
        } else {
            let retry = RetryPrompt {
                submission: send,
                photos: backup.images.clone(),
            };
            self.begin_prompt(retry, Some(backup), false);
        }
        if let Some((submission, photos)) = preparation {
            self.prepare_prompt(submission, photos, steer, prior_context, w, cx);
        }
        self.sync_chat_images(w, cx);
        self.notify_chat_change(before, cx);
    }

    pub(super) fn can_retry_prompt(&self) -> bool {
        self.live.connected()
            && self.live.targets(self.settings.current_profile())
            && !self.assistant.chat.running()
            && !self.live.switching
            && !self.live.compacting
            && self.live.followup_reload.is_none()
            && self.assistant.origin.is_some()
            && !self.session.loading
            && self.session.closing.is_none()
    }

    pub(super) fn retry_prompt(
        &mut self,
        row: usize,
        generation: u64,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if self.live.generation != generation || !self.can_retry_prompt() {
            return;
        }
        let chat = &self.assistant.chat;
        let Some(message) = chat.messages.get(row) else {
            return;
        };
        let index = chat.retry.iter().position(|(i, _)| *i == row);
        if index.is_none() && !message.retry_plain {
            return;
        }
        if index.is_some_and(|index| !chat.retry[index].1.photos.is_empty())
            && !self.live.snapshot.caps.supports_images
        {
            self.live.error = Some(self.t(K::ChatImagesUnsupported));
            self.notify_assistant(cx);
            return;
        }
        let before = self.assistant_signal();
        if !self.flush_deferred_options() {
            self.notify_chat_change(before, cx);
            return;
        }
        let chat = &mut self.assistant.chat;
        let retry = match index {
            Some(index) => {
                let Some((_, retry)) = chat.retry.remove(index) else {
                    return;
                };
                retry
            }
            None => {
                let message = &mut chat.messages[row];
                message.retry_plain = false;
                RetryPrompt {
                    submission: Submission {
                        prompt: message.prompt.clone(),
                        contexts: Vec::new(),
                        quotes: Vec::new(),
                    },
                    photos: Vec::new(),
                }
            }
        };
        let prior_context = self
            .live
            .handoff_pending
            .then(|| handoff::prior_context(&chat.messages))
            .flatten();
        let submission = retry.submission.clone();
        let photos = retry.photos.clone();
        self.begin_prompt(retry, None, true);
        self.prepare_prompt(submission, photos, false, prior_context, w, cx);
        self.sync_chat_images(w, cx);
        self.notify_chat_change(before, cx);
    }

    pub(in crate::shell) fn can_steer(&self) -> bool {
        let chat = &self.assistant.chat;
        self.live.connected()
            && !self.live.switching
            && self.live.snapshot.caps.supports_steer
            && self.live.turn_id.is_some()
            && chat.streaming()
            && self.live.preparing.is_none()
            && chat.followups.steering.is_none()
    }

    fn prepare_prompt(
        &mut self,
        mut submission: Submission,
        photos: Vec<images::Photo>,
        steer: bool,
        prior_context: Option<String>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let token = Arc::new(AtomicBool::new(false));
        let generation = self.live.generation;
        let project_epoch = self
            .session
            .project
            .as_ref()
            .map(|p| p.wanted.project_epoch);
        self.live.preparing = Some(Preparation {
            token: token.clone(),
            steer,
        });
        let cancelled = token.clone();
        let has_images = !photos.is_empty();
        let build = move || {
            let mut attachments = Vec::with_capacity(photos.len());
            for photo in photos {
                if cancelled.load(Ordering::Relaxed) {
                    return None;
                }
                attachments.push(photo.attachment().clone());
            }
            let contexts = std::mem::take(&mut submission.contexts);
            Some(submission.command(contexts, attachments, steer, prior_context))
        };
        let done = move |s: &mut Self, cmd, w: &mut Window, cx: &mut Cx| {
            let expected = token.clone();
            let current = move |s: &Self| {
                s.live.generation == generation
                    && s.session.project.as_ref().map(|p| p.wanted.project_epoch) == project_epoch
                    && s.live.connected()
                    && !s.live.switching
                    && !s.session.loading
                    && s.session.closing.is_none()
                    && s.live.targets(s.settings.current_profile())
                    && s.live
                        .preparing
                        .as_ref()
                        .is_some_and(|p| Arc::ptr_eq(&p.token, &expected))
            };
            let still_current = current.clone();
            let should_save =
                current(s) && !token.load(Ordering::Relaxed) && s.chat_save_pending(cx);
            let saving = token.clone();
            let finish = move |s: &mut Self, _saved: bool, w: &mut Window, cx: &mut Cx| {
                s.dispatch_prepared(&token, cmd, still_current(s), w, cx);
            };
            if should_save {
                s.flush_for_chat(
                    move |s| current(s) && !saving.load(Ordering::Relaxed),
                    finish,
                    w,
                    cx,
                );
            } else if !steer && project_epoch.is_some() {
                cx.defer_in(w, move |s, w, cx| finish(s, true, w, cx));
            } else {
                finish(s, true, w, cx);
            }
        };
        if !has_images {
            done(self, build(), w, cx);
        } else {
            work(w, cx, build, done);
        }
    }

    fn dispatch_prepared(
        &mut self,
        token: &Arc<AtomicBool>,
        cmd: Option<Cmd>,
        ready: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(pending) = self
            .live
            .preparing
            .as_ref()
            .filter(|p| Arc::ptr_eq(&p.token, token))
        else {
            if let Some(cmd) = cmd {
                retire(cmd, cx);
            }
            return;
        };
        let steer = pending.steer;
        let stopped = token.load(Ordering::Relaxed);
        let before = self.assistant_signal();
        let result = if ready && !stopped {
            cmd.map(|cmd| {
                if !steer {
                    self.ai_checkpoint(self.assistant.chat.messages.len() - 1, w, cx);
                }
                self.live.try_send(cmd, &self.tr)
            })
        } else {
            if let Some(cmd) = cmd {
                retire(cmd, cx);
            }
            self.live.error = Some(self.t(K::Stopped));
            None
        };
        if result == Some(Ok(())) {
            self.live.preparing = None;
            if !steer {
                let chat = &mut self.assistant.chat;
                chat.followups.blocked = false;
                chat.followups.reserved_image &=
                    chat.messages.last().is_some_and(|m| !m.images.is_empty());
            }
        } else if steer {
            self.live.preparing = None;
            let queue = &mut self.assistant.chat.followups;
            if let Some(entry) = queue.steering.take() {
                queue.retry(entry);
            }
        } else {
            let blocked = result == Some(Err(AiError::QueueFull))
                && self.assistant.chat.followups.dispatching.is_some();
            let error = self
                .live
                .error
                .clone()
                .unwrap_or_else(|| self.t(K::Stopped));
            self.finish_turn(Some(error), false, w, cx);
            self.assistant.chat.followups.blocked = blocked;
            if ready {
                self.flush_deferred_options();
            }
        }
        self.notify_chat_change(before, cx);
    }

    pub(super) fn drain_followup(&mut self, w: &mut Window, cx: &mut Cx) -> bool {
        if !self.live.connected()
            || self.live.switching
            || self.live.compacting
            || self.live.followup_reload.is_some()
            || self.assistant.chat.running()
            || !self.live.targets(self.settings.current_profile())
        {
            return false;
        }
        if self.assistant.origin.is_none() {
            return false;
        }
        let Some(index) = self.assistant.chat.followups.next_sendable() else {
            self.assistant.chat.followups.blocked = false;
            return false;
        };
        if !self.flush_deferred_options() {
            self.assistant.chat.followups.blocked = true;
            return true;
        }
        let chat = &mut self.assistant.chat;
        let entry = &chat.followups.waiting[index];
        if !entry.backup.images.is_empty() && !self.live.snapshot.caps.supports_images {
            self.live.error = Some(self.t(K::ChatImagesUnsupported));
            return true;
        }
        let prior_context = self
            .live
            .handoff_pending
            .then(|| handoff::prior_context(&chat.messages))
            .flatten();
        let Some(entry) = chat.followups.waiting.remove(index) else {
            return false;
        };
        let submission = entry.submission.clone();
        let photos = entry.backup.images.clone();
        chat.followups.dispatching = Some(entry);
        self.begin_prompt(
            RetryPrompt {
                submission: submission.clone(),
                photos: photos.clone(),
            },
            None,
            false,
        );
        self.prepare_prompt(submission, photos, false, prior_context, w, cx);
        self.sync_chat_images(w, cx);
        true
    }

    fn begin_prompt(&mut self, retry: RetryPrompt, backup: Option<Backup>, retrying: bool) {
        let reserve_recovery =
            backup.is_some() && (!retry.photos.is_empty() || self.session.project.is_some());
        let chat = &mut self.assistant.chat;
        chat.followups.reserved_image = reserve_recovery;
        chat.messages.push(Message {
            prompt: retry.submission.prompt.clone(),
            quotes: retry.submission.quotes.clone(),
            images: retry
                .photos
                .iter()
                .map(images::Photo::for_history)
                .collect(),
            started: Some(Instant::now()),
            ..Default::default()
        });
        chat.turn = Turn::Awaiting(Flight {
            pending_submission: backup,
            retry,
            retrying,
            accepted: false,
        });
        let n = chat.messages.len();
        let prev = chat.scroll.item_count();
        chat.scroll.splice(prev..prev, n.saturating_sub(prev));
        chat.scroll.set_follow_mode(FollowMode::Tail);
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
impl Workbench {
    fn test_open_chat_port(&mut self) {
        let (tx, rx) = crossbeam_channel::bounded(32);
        let (_events, event_rx) = crossbeam_channel::bounded(1);
        let (cancel, cancel_rx) = crossbeam_channel::bounded(1);
        self.live.port = Some(LiveSession::new(tx, event_rx, cancel));
        self.live.test_commands = Some(rx);
        self.live.test_cancel = Some(cancel_rx);
    }

    pub(in crate::shell) fn test_live(&mut self, w: &mut Window, cx: &mut Cx) {
        use typeditor_ai::{ChoiceLabel, ConfigCategory, ConfigChoice, ConfigName};
        self.live.profile = self.settings.current_profile().cloned();
        self.test_open_chat_port();
        self.consume(
            Ev::Connected {
                session_id: "session".into(),
                agent_name: "test".into(),
                capabilities: SessionCapabilities {
                    supports_cancel: true,
                    supports_resume_session: true,
                    supports_list_sessions: true,
                    supports_images: false,
                    supports_steer: false,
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
fn manual_compaction_stop_recovers_from_rejection_and_keeps_the_draft() {
    use crate::shell::tests::{WORKFLOW, project_window};

    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    let rx = v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.test_live(w, cx);
            s.assistant.open = true;
            assert!(s.live.send(Cmd::CompactSession, &s.tr));
            let rx = s.live.test_commands.as_ref().expect("test port").clone();
            assert_eq!(rx.try_recv(), Ok(Cmd::CompactSession));
            s.consume(Ev::TurnStarted { turn_id: None }, w, cx);
            submit_test_prompt(s, "Keep editing", w, cx);
            assert!(rx.is_empty());
            assert!(!s.assistant.chat.running());
            s.live.snapshot.caps.supports_cancel = false;
            assert!(!s.can_stop());
            s.live.snapshot.caps.supports_cancel = true;
            for _ in 0..rx.capacity().expect("bounded test port") {
                assert!(s.live.send(Cmd::ListSessions, &s.tr));
            }
            s.stop_turn(cx);
            let queue_full = ai_text::error(&s.tr, AiError::QueueFull);
            assert_eq!(s.live.error.as_deref(), Some(queue_full.as_ref()));
            assert!(s.live.compacting);
            assert!(s.can_stop());
            assert!(rx.try_iter().all(|cmd| cmd == Cmd::ListSessions));
            s.notify_assistant(cx);
            cx.notify();
            rx
        })
    });
    v.run_until_parked();
    let stop = v.debug_bounds("send-chat").expect("primary stop").center();
    v.simulate_click(stop, Default::default());
    v.run_until_parked();
    v.simulate_click(stop, Default::default());
    v.run_until_parked();
    assert_eq!(rx.try_recv(), Ok(Cmd::CancelTurn));
    assert!(rx.is_empty());
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(s.live.compacting);
            assert!(s.live.compaction_cancelling);
            assert!(!s.can_stop());
            s.consume(Ev::InterruptRejected(AiError::RequestFailed), w, cx);
            assert!(s.can_stop());
            s.stop_turn(cx);
            assert_eq!(rx.try_recv(), Ok(Cmd::CancelTurn));
            s.consume(Ev::CompactionInterrupted, w, cx);
            assert!(s.live.compacting);
            assert!(!s.can_stop());
            s.consume(Ev::TurnCancelled, w, cx);
            assert!(!s.live.compacting);
            assert!(!s.live.compaction_cancelling);

            assert!(s.live.send(Cmd::CompactSession, &s.tr));
            assert_eq!(rx.try_recv(), Ok(Cmd::CompactSession));
            s.choose_live(s.live.generation, "effort".into(), "on".into());
            assert_eq!(s.live.deferred_value("effort"), Some("on"));
            assert!(rx.is_empty());
            s.consume(Ev::Error(AiError::TurnFailed), w, cx);
            assert_eq!(
                rx.try_recv(),
                Ok(Cmd::SetConfigOption {
                    option_id: "effort".into(),
                    value: "on".into(),
                })
            );
            assert!(!s.live.compacting);
            assert_eq!(s.live.deferred_value("effort"), None);
            assert_eq!(s.assistant.draft.read(cx).value(), "Keep editing");
        })
    });
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn persisted_session_resume_attempts_once_and_keeps_a_fresh_fallback() {
    use crate::shell::tests::{WORKFLOW, project_window};

    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("Hello");
    let path = dir.0.join(".cache/test-config/settings.json");
    let connected = |id: &str| Ev::Connected {
        session_id: id.into(),
        agent_name: "Test peer".into(),
        capabilities: SessionCapabilities {
            supports_resume_session: true,
            ..Default::default()
        },
    };
    let scope = v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let root = s.assistant.origin.as_deref().expect("project root");
            let profile = s.settings.current_profile().expect("selected profile");
            let scope = session_scope(root, profile);
            let mut another = profile.clone();
            another.extra_args.push("--other-transport".to_owned());
            assert_ne!(scope, session_scope(root, &another));
            assert_ne!(scope, session_scope(&root.join("other-workspace"), profile));
            s.arm_chat_resume(scope.clone());
            s.consume(connected("session"), w, cx);
            scope
        })
    });
    v.run_until_parked();
    let restored = Settings::load_from(path.clone());
    assert_eq!(restored.last_ai_session(&scope), Some("session"));
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.settings = restored;
            s.live.snapshot = Snapshot::default();
            s.test_open_chat_port();
            s.arm_chat_resume(scope.clone());
            s.consume(connected("bootstrap"), w, cx);
            assert!(s.live.switching);
            assert_eq!(
                s.live.test_commands.as_ref().expect("test port").try_recv(),
                Ok(Cmd::ResumeSession {
                    session_id: "session".into()
                })
            );
            s.consume(
                Ev::PeerStatus {
                    detail: "Old session missing".into(),
                    rate_limited: false,
                    will_retry: false,
                },
                w,
                cx,
            );
            s.consume(Ev::SessionSwitchFailed(AiError::SwitchFailed), w, cx);
            assert!(s.live.connected());
            assert!(!s.live.switching);
            assert_eq!(s.live.snapshot.id, "bootstrap");
            assert!(s.live.error.is_none());
            assert!(s.live.peer_failure.is_none());
            assert!(
                s.live
                    .test_commands
                    .as_ref()
                    .expect("test port")
                    .try_recv()
                    .is_err()
            );
            s.consume(
                Ev::PeerStatus {
                    detail: String::new(),
                    rate_limited: true,
                    will_retry: false,
                },
                w,
                cx,
            );
            s.consume(
                Ev::CommandError {
                    option_id: None,
                    message: AiError::PeerError,
                },
                w,
                cx,
            );
            let rate_limit = s.t(K::AiRateLimited);
            assert_eq!(s.live.error.as_deref(), Some(rate_limit.as_str()));
            s.consume(Ev::Disconnected(None), w, cx);
            assert!(s.can_reconnect_chat());
            assert_eq!(s.live.error.as_deref(), Some(rate_limit.as_str()));
            s.test_open_chat_port();
            s.arm_chat_resume(scope.clone());
            s.consume(connected("second-bootstrap"), w, cx);
            assert_eq!(
                s.live.test_commands.as_ref().expect("test port").try_recv(),
                Ok(Cmd::ResumeSession {
                    session_id: "bootstrap".into()
                })
            );
            s.consume(connected("bootstrap"), w, cx);
            assert!(!s.live.switching);
            assert_eq!(s.live.snapshot.id, "bootstrap");
            assert!(
                s.live
                    .test_commands
                    .as_ref()
                    .expect("test port")
                    .try_recv()
                    .is_err()
            );
        })
    });
    v.run_until_parked();
    assert_eq!(
        Settings::load_from(path.clone()).last_ai_session(&scope),
        Some("bootstrap")
    );
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            for n in 0..65 {
                s.settings
                    .remember_ai_session(format!("{n:064x}"), "valid-session", cx);
            }
            let bad_scope = format!("{:064x}", 65);
            for id in ["", "bad\nid", "token=fake-secret", &"x".repeat(513)] {
                s.settings.remember_ai_session(bad_scope.clone(), id, cx);
                assert!(s.settings.last_ai_session(&bad_scope).is_none());
            }
        })
    });
    v.run_until_parked();
    let stored = std::fs::read(&path).expect("saved app settings");
    let mut json: serde_json::Value =
        serde_json::from_slice(&stored).expect("saved app settings JSON");
    let ids = json["last_ai_sessions"]
        .as_array_mut()
        .expect("session LRU");
    assert_eq!(ids.len(), 64);
    assert_eq!(ids[0][0], format!("{:064x}", 64));
    assert_eq!(ids[63][0], format!("{:064x}", 1));
    let invalid_id_scope = format!("{:064x}", 65);
    ids.insert(
        0,
        serde_json::json!([invalid_id_scope, "password=fake-secret"]),
    );
    ids.insert(0, serde_json::json!(["invalid-scope", "injected-session"]));
    std::fs::write(&path, serde_json::to_vec(&json).expect("settings JSON"))
        .expect("write fixture");
    let normalized = Settings::load_from(path);
    assert!(normalized.last_ai_session("invalid-scope").is_none());
    assert!(normalized.last_ai_session(&invalid_id_scope).is_none());
    assert_eq!(
        normalized.last_ai_session(&format!("{:064x}", 1)),
        Some("valid-session")
    );
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn failed_start_retry_excludes_rejected_prompts_from_handoff_context() {
    use crate::shell::tests::{WORKFLOW, project_window};

    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    v.update(|w, cx| shell.update(cx, |s, cx| submit_test_prompt(s, "Earlier prompt", w, cx)));
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(matches!(
                s.live.test_commands.as_ref().expect("test port").try_recv(),
                Ok(Cmd::SendPrompt { .. })
            ));
            s.consume(Ev::TurnStarted { turn_id: None }, w, cx);
            s.consume(Ev::TextDelta("Earlier answer".into()), w, cx);
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
            s.live.handoff_pending = true;
        })
    });
    let expected = "<prior_conversation_context>\n[User]: Earlier prompt\n[Assistant]: Earlier answer\n</prior_conversation_context>";
    for n in 0..5 {
        let prompt = format!("Rejected {n}");
        v.update(|w, cx| shell.update(cx, |s, cx| submit_test_prompt(s, &prompt, w, cx)));
        v.run_until_parked();
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                assert!(
                    matches!(s.live.test_commands.as_ref().expect("test port").try_recv(),
                    Ok(Cmd::SendPrompt { prompt: sent, prior_context, .. })
                    if sent == prompt && prior_context.as_deref() == Some(expected))
                );
                s.consume(
                    Ev::PeerStatus {
                        detail: "Rejected before response".into(),
                        rate_limited: false,
                        will_retry: false,
                    },
                    w,
                    cx,
                );
                s.consume(Ev::Error(AiError::TurnStartFailed), w, cx);
                assert!(s.assistant.chat.messages[n + 1].unaccepted);
                assert!(s.assistant.chat.messages[n + 1].retry_plain);
                assert!(s.assistant.draft.read(cx).value().is_empty());
            })
        });
    }
    v.update(|w, cx| shell.update(cx, |s, cx| s.retry_prompt(1, s.live.generation, w, cx)));
    v.run_until_parked();
    v.update(|_, cx| {
        let s = shell.read(cx);
        let rx = s.live.test_commands.as_ref().expect("test port");
        assert!(matches!(rx.try_recv(),
            Ok(Cmd::SendPrompt { prompt, prior_context, .. })
            if prompt == "Rejected 0" && prior_context.as_deref() == Some(expected)));
        assert!(rx.try_recv().is_err());
    });
    app.quit();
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

#[cfg(all(test, feature = "desktop", debug_assertions))]
fn submit_test_prompt(s: &mut Workbench, text: &str, w: &mut Window, cx: &mut Cx) {
    s.assistant
        .draft
        .update(cx, |d, cx| d.set_value(text.to_owned(), w, cx));
    s.submit_prompt(false, w, cx);
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn deferred_options_flush_model_first_before_the_queued_prompt() {
    use crate::shell::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    let rx = v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.test_live(w, cx);
            let rx = s.live.test_commands.as_ref().unwrap().clone();
            s.choose_live(s.live.generation, "fast".into(), "on".into());
            assert!(
                matches!(rx.try_recv(), Ok(Cmd::SetConfigOption { option_id, value })
                if option_id == "fast" && value == "on")
            );
            assert_eq!(s.live.deferred_value("fast"), None);
            assert_eq!(s.live.snapshot.pending["fast"], "on");
            let options = s.live.snapshot.options.clone();
            let mut acknowledged = options.clone();
            acknowledged
                .iter_mut()
                .find(|o| o.id == "fast")
                .unwrap()
                .current_value = "on".into();
            s.consume(Ev::ConfigOptionsUpdated(acknowledged), w, cx);
            // Restore the peer's initial value for the choices made during the turn.
            s.consume(Ev::ConfigOptionsUpdated(options), w, cx);
            submit_test_prompt(s, "first", w, cx);
            rx
        })
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(
                matches!(rx.try_recv(), Ok(Cmd::SendPrompt { prompt, .. }) if prompt == "first")
            );
            s.consume(Ev::TurnStarted { turn_id: None }, w, cx);
            let generation = s.live.generation;
            for value in ["on", "off", "on", "off"] {
                s.choose_live(generation, "fast".into(), value.into());
                assert_eq!(
                    s.live.deferred_value("fast"),
                    (value == "on").then_some(value)
                );
            }
            s.choose_live(generation, "effort".into(), "on".into());
            s.choose_live(generation, "model".into(), "on".into());
            assert_eq!(
                s.settings.current_profile().map(|p| p.protocol),
                Some(ProtocolKind::AppServerJsonl)
            );
            s.choose_live(generation, "effort".into(), "off".into());
            assert_eq!(s.live.deferred_value("effort"), Some("off"));
            s.choose_live(generation - 1, "model".into(), "off".into());
            s.choose_live(generation, "model".into(), "invalid".into());
            assert_eq!(s.live.deferred_value("model"), Some("on"));
            assert!(s.live.snapshot.pending.is_empty());
            assert!(
                s.live
                    .snapshot
                    .options
                    .iter()
                    .all(|o| o.current_value == "off")
            );
            s.switch_session(Cmd::NewSession, cx);
            let busy = ai_text::error(&s.tr, AiError::SwitchBusy);
            assert_eq!(s.live.error.as_deref(), Some(busy.as_ref()));
            submit_test_prompt(s, "queued", w, cx);
            s.consume(
                Ev::TurnCompleted {
                    session_id: Some("old session".into()),
                },
                w,
                cx,
            );
            assert!(s.assistant.chat.streaming());
            assert!(rx.is_empty());

            let options = s.live.snapshot.options.clone();
            s.consume(Ev::ConfigOptionsUpdated(options), w, cx);
            assert_eq!(s.live.deferred_value("effort"), Some("off"));
            s.consume(
                Ev::TurnCompleted {
                    session_id: Some("session".into()),
                },
                w,
                cx,
            );
            assert!(
                matches!(rx.try_recv(), Ok(Cmd::SetConfigOption { option_id, value })
                if option_id == "model" && value == "on")
            );
            assert!(
                matches!(rx.try_recv(), Ok(Cmd::SetConfigOption { option_id, value })
                if option_id == "effort" && value == "off")
            );
            assert!(s.live.deferred_options.is_empty());
            assert!(rx.is_empty());
        })
    });
    v.run_until_parked();
    assert!(matches!(rx.try_recv(), Ok(Cmd::SendPrompt { prompt, .. }) if prompt == "queued"));
    assert!(rx.is_empty());
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn cancelled_turn_keeps_unsent_options_until_the_queue_has_capacity() {
    use crate::shell::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    let rx = v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.test_live(w, cx);
            submit_test_prompt(s, "first", w, cx);
            s.live.test_commands.as_ref().unwrap().clone()
        })
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(matches!(rx.try_recv(), Ok(Cmd::SendPrompt { .. })));
            s.consume(Ev::TurnStarted { turn_id: None }, w, cx);
            let generation = s.live.generation;
            s.choose_live(generation, "effort".into(), "on".into());
            s.choose_live(generation, "fast".into(), "on".into());
            let mut options = s.live.snapshot.options.clone();
            options
                .iter_mut()
                .find(|o| o.id == "fast")
                .unwrap()
                .choices
                .retain(|c| c.value == "off");
            s.consume(Ev::ConfigOptionsUpdated(options), w, cx);
            assert_eq!(s.live.deferred_value("fast"), None);
            assert_eq!(s.live.deferred_value("effort"), Some("on"));
            submit_test_prompt(s, "queued", w, cx);
            s.stop_turn(cx);
            assert_eq!(rx.try_recv(), Ok(Cmd::CancelTurn));
            for _ in 0..rx.capacity().unwrap() {
                assert_eq!(s.live.try_send(Cmd::ListSessions, &s.tr), Ok(()));
            }
            s.consume(Ev::TurnCancelled, w, cx);
            assert!(!s.assistant.chat.running());
            assert_eq!(s.assistant.chat.followups.len(), 1);
            assert_eq!(s.live.deferred_value("effort"), Some("on"));
            assert!(s.drain_followup(w, cx));
            assert!(s.assistant.chat.followups.blocked);
            assert_eq!(rx.len(), rx.capacity().unwrap());
            assert!(rx.try_iter().all(|cmd| cmd == Cmd::ListSessions));
            // A duplicate cancellation cannot flush options or dispatch the queue.
            s.consume(Ev::TurnCancelled, w, cx);
            assert!(rx.is_empty());
            assert!(s.drain_followup(w, cx));
            assert!(
                matches!(rx.try_recv(), Ok(Cmd::SetConfigOption { option_id, value })
                if option_id == "effort" && value == "on")
            );
            assert!(rx.is_empty());
        })
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(
                matches!(rx.try_recv(), Ok(Cmd::SendPrompt { prompt, .. }) if prompt == "queued")
            );
            let generation = s.live.generation;
            s.choose_live(generation, "model".into(), "on".into());
            assert_eq!(s.live.deferred_value("model"), Some("on"));
            s.consume(Ev::Disconnected(None), w, cx);
            s.choose_live(s.live.generation, "model".into(), "on".into());
            assert!(s.live.deferred_options.is_empty());
            assert_eq!(rx.try_recv(), Ok(Cmd::Shutdown));
            assert!(rx.is_empty());
        })
    });
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn local_stop_keeps_a_staged_option_until_the_pending_choice_is_acknowledged() {
    use crate::shell::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    let rx = v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.test_live(w, cx);
            let rx = s.live.test_commands.as_ref().unwrap().clone();
            s.choose_live(s.live.generation, "model".into(), "off".into());
            assert!(
                matches!(rx.try_recv(), Ok(Cmd::SetConfigOption { option_id, value })
                if option_id == "model" && value == "off")
            );
            submit_test_prompt(s, "preparing", w, cx);
            assert!(s.live.preparing.is_some());
            s.choose_live(s.live.generation, "model".into(), "on".into());
            s.stop_turn(cx);
            s.consume(Ev::TurnCancelled, w, cx);
            assert!(s.live.preparing.is_some());
            assert!(rx.is_empty());
            rx
        })
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(!s.assistant.chat.running());
            assert_eq!(s.assistant.draft.read(cx).value(), "preparing");
            assert_eq!(s.live.snapshot.pending["model"], "off");
            assert_eq!(s.live.deferred_value("model"), Some("on"));
            assert!(rx.is_empty());
            let options = s.live.snapshot.options.clone();
            s.consume(Ev::ConfigOptionsUpdated(options), w, cx);
            assert!(
                matches!(rx.try_recv(), Ok(Cmd::SetConfigOption { option_id, value })
                if option_id == "model" && value == "on")
            );
            assert!(s.live.deferred_options.is_empty());
            assert!(rx.is_empty());
        })
    });
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn config_snapshot_only_acknowledges_matching_pending_choices() {
    use crate::shell::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.test_live(w, cx);
            let rx = s.live.test_commands.as_ref().unwrap().clone();
            let generation = s.live.generation;
            for id in ["model", "effort"] {
                s.choose_live(generation, id.into(), "on".into());
                assert!(
                    matches!(rx.try_recv(), Ok(Cmd::SetConfigOption { option_id, value })
                    if option_id == id && value == "on")
                );
                assert_eq!(s.live.snapshot.pending[id], "on");
            }

            let mut options = s.live.snapshot.options.clone();
            options
                .iter_mut()
                .find(|o| o.id == "model")
                .unwrap()
                .current_value = "on".into();
            s.consume(Ev::ConfigOptionsUpdated(options.clone()), w, cx);
            assert!(!s.live.snapshot.pending.contains_key("model"));
            assert_eq!(s.live.snapshot.pending["effort"], "on");
            s.choose_live(generation, "effort".into(), "off".into());
            assert!(rx.is_empty());

            let mut without_effort = options.clone();
            without_effort.retain(|o| o.id != "effort");
            s.consume(Ev::ConfigOptionsUpdated(without_effort), w, cx);
            assert_eq!(s.live.snapshot.pending["effort"], "on");

            options
                .iter_mut()
                .find(|o| o.id == "effort")
                .unwrap()
                .current_value = "on".into();
            s.consume(Ev::ConfigOptionsUpdated(options), w, cx);
            assert!(s.live.snapshot.pending.is_empty());
            assert!(rx.is_empty());
            s.choose_live(generation, "effort".into(), "off".into());
            assert!(
                matches!(rx.try_recv(), Ok(Cmd::SetConfigOption { option_id, value })
                if option_id == "effort" && value == "off")
            );
            assert_eq!(s.live.snapshot.pending["effort"], "off");
        })
    });
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn followups_survive_session_switch_and_rejection_without_cross_session_dispatch() {
    use crate::shell::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("Hello");
    let path = dir.0.join("main.typ");
    let connect = |s: &mut Workbench, id: &str, w: &mut Window, cx: &mut Cx| {
        s.consume(
            Ev::Connected {
                session_id: id.into(),
                agent_name: "test".into(),
                capabilities: Default::default(),
            },
            w,
            cx,
        );
    };
    let rx = v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.test_live(w, cx);
            s.settings.auto_save = false;
            let editor = s.editor().unwrap();
            editor.update(cx, |v, cx| {
                assert!(v.insert_text(Some(0..0), "Saved ", w, cx))
            });
            s.live.test_commands.as_ref().unwrap().clone()
        })
    });
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(s.active().unwrap().dirty(cx));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "Hello");
            submit_test_prompt(s, "initial", w, cx);
            assert!(rx.try_recv().is_err());
        })
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(matches!(rx.try_recv(), Ok(Cmd::SendPrompt { .. })));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "Saved Hello");
            assert!(!s.active().unwrap().dirty(cx));
            submit_test_prompt(s, "keep me", w, cx);
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
            assert_eq!(s.assistant.chat.followups.len(), 1);
            assert!(rx.try_recv().is_err());
            s.consume(Ev::TurnStarted { turn_id: None }, w, cx);
            s.consume(Ev::TurnCancelled, w, cx);

            s.switch_session(Cmd::NewSession, cx);
            assert_eq!(rx.try_recv().unwrap(), Cmd::NewSession);
            connect(s, "new", w, cx);
            assert!(s.assistant.chat.followups.is_empty());
            submit_test_prompt(s, "other session", w, cx);
        });
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(matches!(rx.try_recv(), Ok(Cmd::SendPrompt { .. })));
            s.consume(Ev::TurnStarted { turn_id: None }, w, cx);
            s.consume(
                Ev::TurnCompleted {
                    session_id: Some("session".into()),
                },
                w,
                cx,
            );
            assert!(s.assistant.chat.streaming());
            s.consume(
                Ev::TurnCompleted {
                    session_id: Some("new".into()),
                },
                w,
                cx,
            );
            assert!(rx.try_recv().is_err());

            let resume = Cmd::ResumeSession {
                session_id: "session".into(),
            };
            s.switch_session(resume.clone(), cx);
            assert_eq!(rx.try_recv().unwrap(), resume);
            connect(s, "session", w, cx);
            assert_eq!(s.assistant.chat.followups.len(), 1);
            assert!(rx.try_recv().is_err());
            submit_test_prompt(s, "resume", w, cx);
        });
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(matches!(rx.try_recv(), Ok(Cmd::SendPrompt { .. })));
            s.consume(Ev::TurnStarted { turn_id: None }, w, cx);
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
            assert!(rx.try_recv().is_err());
        });
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(
                matches!(rx.try_recv(), Ok(Cmd::SendPrompt { prompt, .. }) if prompt == "keep me")
            );
            s.assistant
                .draft
                .update(cx, |d, cx| d.set_value("new draft", w, cx));
            s.consume(Ev::Error(AiError::TurnStartFailed), w, cx);
            assert_eq!(s.assistant.chat.followups.len(), 1);
            assert_eq!(s.assistant.draft.read(cx).value(), "new draft");
            assert!(rx.try_recv().is_err());
        });
    });
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn completion_skips_unconfirmed_steer_and_retries_fifo_on_backpressure() {
    use crate::shell::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("Hello");
    let path = dir.0.join("main.typ");
    let rx = v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.test_live(w, cx);
            s.settings.auto_save = false;
            s.live.snapshot.caps.supports_steer = true;
            submit_test_prompt(s, "initial", w, cx);
            s.live.test_commands.as_ref().unwrap().clone()
        })
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(matches!(rx.try_recv(), Ok(Cmd::SendPrompt { .. })));
            s.consume(
                Ev::TurnStarted {
                    turn_id: Some("first".into()),
                },
                w,
                cx,
            );
            let editor = s.editor().unwrap();
            editor.update(cx, |v, cx| {
                assert!(v.insert_text(Some(0..0), "Steer ", w, cx))
            });
        })
    });
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            submit_test_prompt(s, "uncertain", w, cx);
            assert!(rx.try_recv().is_err());
        })
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(matches!(rx.try_recv(), Ok(Cmd::SteerTurn { .. })));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "Steer Hello");
            submit_test_prompt(s, "first queued", w, cx);
            submit_test_prompt(s, "second queued", w, cx);
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
            assert!(rx.try_recv().is_err());
        });
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(matches!(rx.try_recv(), Ok(Cmd::SendPrompt { prompt, .. }) if prompt == "first queued"));
            s.consume(Ev::TurnStarted { turn_id: Some("second".into()) }, w, cx);
            s.consume(Ev::SteerAccepted { turn_id: "first".into() }, w, cx);
            assert!(s.assistant.chat.followups.waiting[0].state == FollowUpState::Unconfirmed);
            for _ in 0..rx.capacity().unwrap() {
                assert_eq!(s.live.try_send(Cmd::ListSessions, &s.tr), Ok(()));
            }
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
        });
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(!s.assistant.chat.running());
            assert!(s.assistant.chat.followups.blocked);
            submit_test_prompt(s, "new draft", w, cx);
            assert_eq!(s.assistant.draft.read(cx).value(), "new draft");
        });
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(s.assistant.chat.followups.blocked);
            assert_eq!(rx.len(), rx.capacity().unwrap());
            assert!(rx.try_iter().all(|cmd| cmd == Cmd::ListSessions));
            s.submit_prompt(false, w, cx);
            assert_eq!(s.assistant.draft.read(cx).value(), "new draft");
            assert!(rx.try_recv().is_err());
        });
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(matches!(rx.try_recv(), Ok(Cmd::SendPrompt { prompt, .. }) if prompt == "second queued"));
            assert!(rx.try_recv().is_err());
            s.consume(Ev::TurnStarted { turn_id: None }, w, cx);
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
            assert!(!s.assistant.chat.running());
            assert_eq!(s.assistant.chat.followups.len(), 1);
            assert!(rx.try_recv().is_err());
        });
    });
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn completed_turn_reloads_disk_before_sending_queued_followup() {
    use crate::shell::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("Before");
    let main = dir.0.join("main.typ");
    let rx = v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.test_live(w, cx);
            submit_test_prompt(s, "first", w, cx);
            s.live.test_commands.as_ref().unwrap().clone()
        })
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(
                matches!(rx.try_recv(), Ok(Cmd::SendPrompt { prompt, .. }) if prompt == "first")
            );
            s.consume(Ev::TurnStarted { turn_id: None }, w, cx);
            submit_test_prompt(s, "second", w, cx);
            assert_eq!(s.assistant.chat.followups.len(), 1);
            std::fs::write(&main, "After").unwrap();
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
            assert!(rx.try_recv().is_err());
        })
    });
    v.run_until_parked();
    v.update(|_, cx| {
        let s = shell.read(cx);
        let tab = s.active().unwrap();
        assert_eq!(tab.view.read(cx).snapshot().to_string(), "After");
        assert!(!tab.dirty(cx));
        assert!(matches!(rx.try_recv(), Ok(Cmd::SendPrompt { prompt, .. }) if prompt == "second"));
        assert!(rx.try_recv().is_err());
        let change = &s.session.ai_changes.files[&tab.path];
        assert_eq!(change.current.as_ref(), "After");
        assert!(!change.hunks.is_empty());
    });
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn completed_turn_sends_queued_followup_while_clean_reload_waits_for_ime() {
    use crate::shell::tests::{WORKFLOW, project_window};
    use gpui::EntityInputHandler;

    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("Before");
    let main = dir.0.join("main.typ");
    let rx = v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.test_live(w, cx);
            submit_test_prompt(s, "first", w, cx);
            s.live.test_commands.as_ref().unwrap().clone()
        })
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(
                matches!(rx.try_recv(), Ok(Cmd::SendPrompt { prompt, .. }) if prompt == "first")
            );
            s.consume(Ev::TurnStarted { turn_id: None }, w, cx);
            submit_test_prompt(s, "second", w, cx);
            assert_eq!(s.assistant.chat.followups.len(), 1);

            let editor = s.active().unwrap().view.clone();
            editor.update(cx, |view, cx| {
                view.replace_and_mark_text_in_range(Some(0..0), "拼", None, w, cx);
                assert!(view.is_composing(cx));
            });
            std::fs::write(&main, "After").unwrap();
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
            assert!(rx.try_recv().is_err());
        })
    });
    v.run_until_parked();
    v.update(|_, cx| {
        let s = shell.read(cx);
        let tab = s.active().unwrap();
        let editor = tab.view.read(cx);
        let project = s.session.project.as_ref().unwrap();
        assert!(matches!(
            tab.reload,
            session::FileReload::WaitingForIme { .. }
        ));
        assert!(!tab.dirty(cx));
        assert!(editor.is_composing(cx));
        assert_eq!(editor.snapshot(), "Before");
        assert!(project.vfs.revision(tab.id).unwrap() > editor.revision());
        assert!(matches!(rx.try_recv(), Ok(Cmd::SendPrompt { prompt, .. }) if prompt == "second"));
        assert!(rx.try_recv().is_err());
        assert!(s.live.error.is_none());
        assert!(!s.assistant.chat.followups.blocked);
    });
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn newer_editor_revision_during_save_allows_dispatch_and_preserves_both_drafts() {
    use crate::shell::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    let editor = v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.test_live(w, cx);
            s.settings.auto_save = false;
            let editor = s.editor().unwrap();
            editor.update(cx, |v, cx| {
                assert!(v.insert_text(Some(0..0), "First ", w, cx));
            });
            editor
        })
    });
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            submit_test_prompt(s, "original draft", w, cx);
            assert!(s.live.preparing.is_some());
            editor.update(cx, |v, cx| {
                assert!(v.insert_text(Some(0..0), "Second ", w, cx));
            });
            s.assistant
                .draft
                .update(cx, |d, cx| d.set_value("newer draft", w, cx));
        })
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let commands = s.live.test_commands.as_ref().unwrap();
            assert!(matches!(
                commands.try_recv(),
                Ok(Cmd::SendPrompt { prompt, .. }) if prompt == "original draft"
            ));
            assert!(commands.try_recv().is_err());
            assert!(s.assistant.chat.running());
            assert!(s.active().unwrap().dirty(cx));
            assert_eq!(editor.read(cx).snapshot(), "Second First Hello");
            assert_eq!(s.assistant.draft.read(cx).value(), "newer draft");

            s.consume(Ev::Error(AiError::TurnStartFailed), w, cx);
            assert!(!s.assistant.chat.running());
            assert!(s.active().unwrap().dirty(cx));
            assert_eq!(s.assistant.draft.read(cx).value(), "newer draft");
            let row = s.assistant.chat.messages.last().unwrap();
            assert!(row.unaccepted);
            assert_eq!(row.prompt.plain.as_ref(), "original draft");
            assert!(s.assistant.chat.followups.is_empty());
        });
    });
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn history_replay_preserves_pending_and_decoded_draft_images() {
    use crate::shell::tests::{WORKFLOW, project_window};
    use typeditor_ai::{HistorySegment, HistoryTurn};

    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("Hello");
    let first = dir.0.join("first.png");
    let second = dir.0.join("second.png");
    for (path, color) in [(&first, [20, 30, 40, 255]), (&second, [50, 60, 70, 255])] {
        ::image::RgbaImage::from_pixel(4, 4, ::image::Rgba(color))
            .save(path)
            .unwrap();
    }
    let history = |len| {
        Ev::HistoryLoaded(
            (0..len)
                .map(|i| HistoryTurn {
                    prompt: format!("Prompt {i}"),
                    segments: vec![HistorySegment::Text(format!("Reply {i}"))],
                })
                .collect(),
        )
    };
    let generation = v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.test_live(w, cx);
            s.assistant.open = true;
            s.live.snapshot.caps.supports_images = true;
            let generation = s.live.generation;
            assert!(s.assistant.chat.messages.is_empty());
            s.attach_chat_images(vec![first], w, cx);
            assert!(s.assistant.chat.images.loading());
            s.consume(history(1), w, cx);
            assert_eq!(s.live.generation, generation);
            assert_eq!(s.assistant.chat.messages.len(), 1);
            assert!(s.assistant.chat.images.loading());
            generation
        })
    });
    v.run_until_parked();
    let first_attachment = v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert_eq!(s.assistant.chat.images.draft.len(), 1);
            let first_attachment = s.assistant.chat.images.draft[0].attachment().clone();
            s.attach_chat_images(vec![second], w, cx);
            assert!(s.assistant.chat.images.loading());
            s.consume(history(2), w, cx);
            assert_eq!(s.live.generation, generation);
            assert_eq!(s.assistant.chat.messages.len(), 1);
            assert!(s.assistant.chat.images.loading());
            first_attachment
        })
    });
    v.run_until_parked();
    let second_attachment = v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let draft = &s.assistant.chat.images.draft;
            assert_eq!(draft.len(), 2);
            assert_eq!(draft[0].attachment(), &first_attachment);
            let second_attachment = draft[1].attachment().clone();
            assert_ne!(first_attachment.bytes, second_attachment.bytes);
            assert!(!s.assistant.chat.images.loading());
            s.consume(history(2), w, cx);
            assert_eq!(s.live.generation, generation + 1);
            assert_eq!(s.assistant.chat.messages.len(), 2);
            second_attachment
        })
    });
    v.run_until_parked();
    v.update(|_, cx| {
        let draft = &shell.read(cx).assistant.chat.images.draft;
        assert_eq!(draft.len(), 2);
        assert_eq!(draft[0].attachment(), &first_attachment);
        assert_eq!(draft[1].attachment(), &second_attachment);
    });
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn rejected_image_prompt_recovers_original_attachment_after_new_draft_is_cleared() {
    use crate::shell::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    let mut state = 1_u32;
    let pixels = ::image::RgbaImage::from_fn(1536, 96, |_, _| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        ::image::Rgba(state.to_le_bytes())
    });
    let mut data = std::io::Cursor::new(Vec::new());
    pixels
        .write_to(&mut data, ::image::ImageFormat::Png)
        .unwrap();
    let png = data.into_inner();
    let image = gpui::Image::from_bytes(gpui::ImageFormat::Png, png.clone());
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.test_live(w, cx);
            s.assistant.open = true;
            s.settings.assistant_width = Some(520.);
            s.live.snapshot.caps.supports_images = true;
            assert!(s.paste_chat_images(&ClipboardItem::new_image(&image), w, cx));
        });
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant
                .draft
                .update(cx, |d, cx| d.set_value("original", w, cx));
            s.submit_prompt(false, w, cx);
            assert!(s.live.preparing.is_some());
            s.stop_turn(cx);
            assert!(s.assistant.chat.cancelling());
        });
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(s.live.test_commands.as_ref().unwrap().try_recv().is_err());
            assert!(s.live.test_cancel.as_ref().unwrap().try_recv().is_err());
            assert!(!s.assistant.chat.running());
            assert_eq!(s.assistant.draft.read(cx).value(), "original");
            s.submit_prompt(false, w, cx);
        });
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(matches!(s.live.test_commands.as_ref().unwrap().try_recv(),
                Ok(Cmd::SendPrompt { images, .. }) if images[0].bytes == png));
            assert!(
                s.assistant.chat.messages[0].images[0]
                    .attachment()
                    .bytes
                    .len()
                    < png.len()
            );
            s.assistant
                .draft
                .update(cx, |d, cx| d.set_value("new draft", w, cx));
            s.consume(Ev::Error(AiError::TurnStartFailed), w, cx);
            assert!(s.assistant.chat.messages[0].images[0].attachment().bytes == png);
            assert_eq!(s.assistant.draft.read(cx).value(), "new draft");
            cx.notify();
        });
    });
    v.run_until_parked();
    let edit = v.debug_bounds("edit-queued-0").unwrap();
    v.simulate_click(edit.center(), Default::default());
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert_eq!(s.assistant.draft.read(cx).value(), "new draft");
            assert!(s.assistant.chat.images.draft.is_empty());
            s.assistant.draft.update(cx, |d, cx| d.set_value("", w, cx));
        });
    });
    v.run_until_parked();
    let edit = v.debug_bounds("edit-queued-0").unwrap();
    v.simulate_click(edit.center(), Default::default());
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert_eq!(s.assistant.draft.read(cx).value(), "original");
        assert!(s.assistant.chat.images.draft[0].attachment().bytes == png);
        assert!(
            s.assistant.chat.messages[0].images[0]
                .attachment()
                .bytes
                .len()
                < png.len()
        );
    });
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let full_photo = s.assistant.chat.images.draft[0].clone();
            s.submit_prompt(false, w, cx);
            for n in 0..15 {
                s.assistant
                    .draft
                    .update(cx, |d, cx| d.set_value(format!("Queued {n}"), w, cx));
                s.submit_prompt(false, w, cx);
            }
            assert_eq!(s.assistant.chat.followups.len(), 15);
            s.assistant
                .draft
                .update(cx, |d, cx| d.set_value("Overflow", w, cx));
            s.submit_prompt(false, w, cx);
            assert_eq!(s.assistant.draft.read(cx).value(), "Overflow");
            s.consume(Ev::Error(AiError::TurnStartFailed), w, cx);
            assert_eq!(s.assistant.chat.followups.len(), 16);
            s.assistant.chat.images.draft.push(full_photo);
            s.submit_prompt(false, w, cx);
            assert!(!s.assistant.chat.running());
            assert_eq!(s.assistant.chat.followups.len(), 16);
            assert_eq!(s.assistant.draft.read(cx).value(), "Overflow");
            assert!(s.assistant.chat.images.draft[0].attachment().bytes == png);
        });
    });
    v.run_until_parked();
    v.update(|_, cx| {
        assert!(
            shell
                .read(cx)
                .live
                .test_commands
                .as_ref()
                .unwrap()
                .try_recv()
                .is_err()
        )
    });
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn terminal_during_image_steer_preparation_leaves_it_for_manual_recovery() {
    use crate::shell::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    let mut data = std::io::Cursor::new(Vec::new());
    ::image::RgbaImage::from_pixel(4, 4, ::image::Rgba([10, 20, 30, 255]))
        .write_to(&mut data, ::image::ImageFormat::Png)
        .unwrap();
    let png = data.into_inner();
    let image = gpui::Image::from_bytes(gpui::ImageFormat::Png, png.clone());
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.test_live(w, cx);
            s.assistant.open = true;
            s.settings.assistant_width = Some(520.);
            s.live.snapshot.caps.supports_images = true;
            s.live.snapshot.caps.supports_steer = true;
            s.assistant
                .draft
                .update(cx, |d, cx| d.set_value("initial", w, cx));
            s.submit_prompt(false, w, cx);
            assert!(s.live.test_commands.as_ref().unwrap().try_recv().is_err());
        });
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(matches!(
                s.live.test_commands.as_ref().unwrap().try_recv(),
                Ok(Cmd::SendPrompt { .. })
            ));
            s.consume(
                Ev::TurnStarted {
                    turn_id: Some("first".into()),
                },
                w,
                cx,
            );
            assert!(s.paste_chat_images(&ClipboardItem::new_image(&image), w, cx));
        });
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.submit_prompt(false, w, cx);
            assert!(
                s.live
                    .preparing
                    .as_ref()
                    .is_some_and(|pending| pending.steer)
            );
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
            let queue = &s.assistant.chat.followups;
            assert_eq!(queue.len(), 1);
            assert!(queue.waiting[0].state == FollowUpState::Unconfirmed);
            assert!(queue.waiting[0].backup.images[0].attachment().bytes == png);
            assert!(!s.assistant.chat.running());
            cx.notify();
        });
    });
    v.run_until_parked();
    let edit = v.debug_bounds("edit-queued-0").unwrap();
    v.simulate_click(edit.center(), Default::default());
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(s.live.test_commands.as_ref().unwrap().try_recv().is_err());
        assert!(s.assistant.chat.followups.is_empty());
        assert!(s.assistant.chat.images.draft[0].attachment().bytes == png);
    });
    app.quit();
}
