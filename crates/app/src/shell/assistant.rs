use super::*;
use chat::prompt::{self, MessageNode, Prompt, ReferenceKind, reference_label};
use chrome::icon;
use gpui::{ClipboardEntry, ExternalPaths};
use gpui_component::input::InlineToken;
use title::MenuCommand::Assistant;
use typeditor_sidebar::panels::DraggedWorkspacePath;
use typeditor_theme::contracts::{
    ISLAND_RADIUS, MotionKind, MotionPhase, MotionTokens, SCROLLBAR_TRACK_WIDTH,
};
use typeditor_theme::ui::{
    BannerStyle, BannerTone, ButtonVariant, ControlSize, Elevation, TextSize, UiBanner, UiButton,
    UiDisclosure, UiPopoverFrame,
};

use motion::SelectionKey;
use typeditor_ai::ChatContextItem;
const PANEL_INSET: f32 = typeditor_theme::contracts::PANE_PADDING_X;
pub(super) const GAP: f32 = 4.;
pub(super) const ICON_BUTTON: f32 = 24.;
const CARD_PADDING: f32 = 6.;
// Match the ACP workspace file limit even though references only send a path.
const MAX_REFERENCE_FILE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Copy)]
enum ComposerAction {
    Copy,
    Send,
    Stop,
}

pub(super) struct AssistantView {
    owner: WeakEntity<Workbench>,
}

impl AssistantView {
    pub(super) fn new(owner: WeakEntity<Workbench>) -> Self {
        Self { owner }
    }
}

impl Render for AssistantView {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.owner
            .update(cx, |s, cx| {
                s.sync_assistant_motion(w, cx);
                s.assistant(s.layout.grid.assistant_width, w, cx)
            })
            .unwrap_or_else(|_| div())
    }
}
/// Resolve advances during layout, using the window's actual font and scale.
#[derive(IntoElement)]
struct ComposerControls {
    owner: WeakEntity<Workbench>,
    width: f32,
}

struct TailScroll {
    generation: u64,
    started: Instant,
    from: Pixels,
    anchor: ListOffset,
}

fn show_tail_button(scroll: &ListState) -> bool {
    !scroll.is_following_tail()
        && scroll.max_offset_for_scrollbar().y > -scroll.scroll_px_offset_for_scrollbar().y
}
impl RenderOnce for ComposerControls {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        self.owner
            .update(cx, |s, cx| s.assistant_controls(self.width, w, cx))
            .unwrap_or_else(|_| div())
    }
}
pub(super) struct TokenPaint {
    pub track: motion::Track,
    kind: Option<ReferenceKind>,
    label: SharedString,
    last_bounds: std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
}
impl TokenPaint {
    pub fn new(a: &AssistantState, t: &InlineToken) -> Self {
        let kind = reference_id(t.id())
            .and_then(|i| a.references.get(&i))
            .map(|r| r.kind);
        Self {
            track: motion::Track::collapsed(),
            kind,
            label: t.label().clone(),
            last_bounds: Default::default(),
        }
    }
    // The exponential curve can become visually negligible before its
    // deadline. Only the token track decides when its exit has finished.
    pub(super) fn retained(&self) -> bool {
        self.track.effectively_open() || self.track.is_active()
    }
    fn pill(&self, ui: UiColorTokens) -> Div {
        if let Some(kind) = self.kind {
            return prompt::pill(ui, kind, self.label.clone());
        }
        prompt::inline_pill()
            .border_l(px(3.))
            .border_color(rgb(ui.accent_brand))
            .bg(rgb(ui.bg_canvas))
            .child(div().min_w_0().truncate().child(self.label.clone()))
    }
}
mod slash;
pub(super) use slash::SlashMenu;
fn reference_id(id: &str) -> Option<u64> {
    id.split_once(':')?.0.parse().ok()
}

fn workspace_relative<'a>(root: &Path, path: &'a Path) -> Option<&'a Path> {
    let relative = if path.is_absolute() {
        path.strip_prefix(root).ok()?
    } else {
        path
    };
    (!relative.as_os_str().is_empty()
        && relative
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_))))
    .then_some(relative)
}

fn dropped_file(root: &Path, path: &Path) -> Option<PathBuf> {
    if !path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return None;
    }
    let canonical = typeditor_core::vfs::canonical_root(path).ok()?;
    let relative = workspace_relative(root, &canonical)?;
    relative.to_str()?;
    let metadata = canonical.metadata().ok()?;
    (metadata.is_file() && metadata.len() <= MAX_REFERENCE_FILE_BYTES).then(|| relative.to_owned())
}

impl AssistantState {
    pub(super) fn collect_draft_payloads(&mut self, cx: &App) {
        if self.references.is_empty() && self.review.quotes.is_empty() {
            return;
        }
        let mut pins = std::collections::HashSet::new();
        let mut quotes = std::collections::HashSet::new();
        for span in self.draft.read(cx).tokens() {
            let id = span.token().id();
            if let Some(i) = reference_id(id) {
                pins.insert(i);
            } else if let Some(i) = id.strip_prefix("quote:").and_then(reference_id) {
                quotes.insert(i);
            }
        }
        self.references.retain(|id, _| pins.contains(id));
        self.review.quotes.retain(|id, _| quotes.contains(id));
    }
    pub(super) fn token_id(&mut self, key: impl std::fmt::Display) -> String {
        self.token_serial += 1;
        format!("{key}:{}", self.token_serial)
    }
    pub(super) fn new(origin: Option<PathBuf>, w: &mut Window, cx: &mut Cx) -> Self {
        let draft = cx.new(|cx| gpui_component::input::TextareaState::new(w, cx).auto_grow(1, 8));
        let events = cx.subscribe_in(&draft, w, |s, entity, event: &InputEvent, _, cx| {
            if *entity != s.assistant.draft {
                return;
            }
            match event {
                InputEvent::Change => {
                    s.assistant.collect_draft_payloads(cx);
                    s.assistant.completion = s.reference_completion(cx);
                    s.refresh_slash(cx);
                    s.assistant.copied = false;
                    s.notify_assistant(cx);
                }
                InputEvent::Blur => {
                    s.assistant.completion = None;
                    s.assistant.slash = None;
                    s.assistant.copied = false;
                    s.notify_assistant(cx);
                }
                InputEvent::Focus => s.notify_assistant(cx),
                _ => {}
            }
        });
        Self {
            #[cfg(test)]
            trigger_layout: Default::default(),
            chat: Default::default(),
            slash: None,
            review: Default::default(),
            origin,
            open: false,
            token_serial: 0,
            trace_open: false,
            copied: false,
            _draft_events: events,
            references: HashMap::new(),
            completion: None,
            draft,
        }
    }
}

/// File references deliberately carry no file contents. A selection is frozen
/// once, with the same path and one-based line range used on the wire.
#[derive(Clone)]
pub(super) struct Completion {
    range: std::ops::Range<usize>,
    choices: Vec<PathBuf>,
    selected: usize,
}
pub(super) struct Reference {
    kind: ReferenceKind,
    selection: Option<SelectionKey>,
    item: ChatContextItem,
}
impl Reference {
    fn path(file: PathBuf) -> Self {
        Self {
            kind: ReferenceKind::File,
            selection: None,
            item: ChatContextItem {
                label: name(&file),
                path: Some(file),
                content: String::new(),
                line_range: None,
            },
        }
    }
}
impl Workbench {
    pub(super) fn rotate_assistant(&mut self, root: &Path, w: &mut Window, cx: &mut Cx) {
        retire(std::mem::take(&mut self.session.ai_changes), cx);
        if self.assistant.origin.as_deref() != Some(root) {
            self.reset_chat(w, cx);
            let open = self.assistant.open;
            self.assistant = AssistantState::new(Some(root.to_owned()), w, cx);
            self.assistant.open = open;
            self.motion.reset_assistant();
        }
    }
    fn capture(&self, key: SelectionKey, cx: &App) -> Option<Reference> {
        let tab = self.active()?;
        if self.selection_key(cx) != Some(key) {
            return None;
        }
        let path = tab
            .path
            .strip_prefix(self.assistant.origin.as_ref()?)
            .ok()?
            .to_owned();
        let (content, lines) = tab.view.read(cx).selected_text()?;
        Some(Reference {
            kind: ReferenceKind::Selection,
            selection: Some(key),
            item: ChatContextItem {
                label: name(&path),
                path: Some(path),
                content,
                line_range: Some(lines),
            },
        })
    }
    // Multiple inline tokens can point at one live pin.
    fn live_references<'a>(&'a self, cx: &'a App) -> impl Iterator<Item = &'a Reference> + Clone {
        let mut seen = std::collections::HashSet::new();
        self.assistant
            .draft
            .read(cx)
            .tokens()
            .iter()
            .filter_map(move |span| {
                let i = reference_id(span.token().id())?;
                if !seen.insert(i) {
                    return None;
                }
                self.assistant.references.get(&i)
            })
    }
    fn pin(&mut self, reference: Reference, w: &mut Window, cx: &mut Cx) {
        self.insert_reference(reference, None, w, cx)
    }
    fn insert_reference(
        &mut self,
        reference: Reference,
        range: Option<std::ops::Range<usize>>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(path) = &reference.item.path else {
            return;
        };
        let label = reference_label(&reference.item.label, reference.item.line_range);
        let text = reference_label(&path.to_string_lossy(), reference.item.line_range);
        let pins = &self.assistant.references;
        let id = pins
            .iter()
            .find(|(_, r)| {
                r.kind == reference.kind
                    && r.item.path == reference.item.path
                    && r.selection == reference.selection
            })
            .map(|(id, _)| *id)
            .unwrap_or(self.assistant.token_serial);
        let token = InlineToken::new(self.assistant.token_id(id), text).with_label(label);
        let result = self.assistant.draft.update(cx, |d, cx| match range {
            Some(r) => d.replace_range_with_token(r, token, w, cx),
            None => d.replace_with_token(token, w, cx),
        });
        if result.is_ok() {
            self.assistant.references.entry(id).or_insert(reference);
            if !self.assistant.open {
                self.assistant.open = true;
                cx.notify();
            }
            self.assistant.completion = None;
            self.assistant.copied = false;
            self.notify_assistant(cx);
        }
    }
    fn relative_reference(&self, path: &Path) -> Option<PathBuf> {
        workspace_relative(self.assistant.origin.as_ref()?, path).map(Path::to_owned)
    }
    fn drop_index(draft: &gpui_component::input::TextareaState, position: Point<Pixels>) -> usize {
        if draft.input_bounds().contains(&position) {
            draft.index_for_mouse_position(position).0
        } else {
            draft.cursor()
        }
    }
    pub(super) fn drop_reference(
        &mut self,
        item: &DraggedWorkspacePath,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if let Some(path) = self.relative_reference(&item.path) {
            let draft = self.assistant.draft.read(cx);
            if draft.is_composing() {
                return;
            }
            let at = Self::drop_index(draft, w.mouse_position());
            let mut reference = Reference::path(path);
            if item.is_dir {
                reference.kind = ReferenceKind::Directory;
            }
            self.insert_reference(reference, Some(at..at), w, cx);
            w.focus(&self.assistant.draft.focus_handle(cx), cx)
        }
    }

    fn drop_composer_path(&mut self, item: &DraggedWorkspacePath, w: &mut Window, cx: &mut Cx) {
        if !item.is_dir && chat::images::image_path(&item.path) {
            if !self.assistant.draft.read(cx).is_composing()
                && let Some(path) = self.relative_reference(&item.path)
                && let Some(root) = &self.assistant.origin
            {
                self.attach_chat_images(vec![root.join(path)], w, cx);
            }
        } else {
            self.drop_reference(item, w, cx);
        }
    }

    fn attach_external_paths(
        &mut self,
        paths: Vec<PathBuf>,
        at: usize,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let draft = self.assistant.draft.read(cx);
        if draft.is_composing() || self.live.switching {
            return;
        }
        let (images, files): (Vec<_>, Vec<_>) =
            paths.into_iter().partition(|p| chat::images::image_path(p));
        if !files.is_empty()
            && let Some(root) = self.assistant.origin.clone()
        {
            let generation = self.live.generation;
            let draft_id = self.assistant.draft.entity_id();
            let before = draft.value().to_string();
            work(
                w,
                cx,
                move || {
                    let mut seen = std::collections::HashSet::new();
                    let mut rejected = false;
                    let files = files
                        .into_iter()
                        .filter_map(|path| {
                            if let Some(file) = dropped_file(&root, &path) {
                                seen.insert(file.clone()).then_some(file)
                            } else {
                                rejected = true;
                                None
                            }
                        })
                        .collect::<Vec<_>>();
                    (files, rejected)
                },
                move |s, (files, rejected), w, cx| {
                    if !s.assistant.open
                        || s.live.generation != generation
                        || s.live.switching
                        || s.assistant.draft.entity_id() != draft_id
                    {
                        return;
                    }
                    let draft = s.assistant.draft.read(cx);
                    if draft.is_composing() || draft.value() != before.as_str() {
                        return;
                    }
                    let mut at = at;
                    for file in files {
                        s.insert_reference(Reference::path(file), Some(at..at), w, cx);
                        at = s.assistant.draft.read(cx).cursor();
                    }
                    if rejected {
                        s.live.error = Some(s.t(K::AiDropInvalidFile));
                        s.notify_assistant(cx);
                    }
                },
            );
        }
        if !images.is_empty() {
            self.attach_chat_images(images, w, cx);
        }
    }
    fn reference_completion(&self, cx: &App) -> Option<Completion> {
        let draft = self.assistant.draft.read(cx);
        let cursor = draft.cursor();
        let text = draft.value();
        let prefix = text.get(..cursor)?;
        let start = prefix.rfind('@')?;
        let query = &prefix[start + 1..];
        if query.chars().any(char::is_whitespace)
            || draft.tokens().iter().any(|t| t.range().contains(&start))
        {
            return None;
        }
        let mut seen = std::collections::HashSet::new();
        let choices = self
            .session
            .tabs
            .iter()
            .map(|t| &t.path)
            .chain(self.explorer()?.files())
            .filter_map(|path| self.relative_reference(path))
            .filter(|path| {
                dialogs::fuzzy(&path.to_string_lossy(), query) && seen.insert(path.clone())
            })
            .take(7)
            .collect::<Vec<_>>();
        (!choices.is_empty()).then_some(Completion {
            range: start..cursor,
            choices,
            selected: 0,
        })
    }
    pub(super) fn completion_key(&mut self, key: &str, w: &mut Window, cx: &mut Cx) -> bool {
        if self.assistant.draft.read(cx).is_composing() {
            return false;
        }
        if self.assistant.slash.is_some() {
            return self.slash_key(key, w, cx);
        }
        let Some(list) = &mut self.assistant.completion else {
            return false;
        };
        match key {
            "up" => list.selected = (list.selected + list.choices.len() - 1) % list.choices.len(),
            "down" => list.selected = (list.selected + 1) % list.choices.len(),
            "escape" => self.assistant.completion = None,
            "enter" => {
                let i = list.selected;
                self.complete_reference(i, w, cx);
                return true;
            }
            _ => return false,
        }
        self.notify_assistant(cx);
        true
    }
    fn complete_reference(&mut self, i: usize, w: &mut Window, cx: &mut Cx) {
        let Some(list) = self.assistant.completion.take() else {
            return;
        };
        if let Some(path) = list.choices.get(i)
            && self
                .reference_completion(cx)
                .is_some_and(|c| c.range == list.range)
        {
            self.insert_reference(Reference::path(path.clone()), Some(list.range), w, cx);
        }
        self.notify_assistant(cx);
    }
    fn attachment_menu(&mut self, at: Point<Pixels>, w: &mut Window, cx: &mut Cx) {
        use menus::{Command, ContextMenu, MenuRow};
        let Some(root) = self.assistant.origin.as_ref() else {
            return;
        };
        let selection = self.selection_key(cx).map(|key| {
            MenuRow::new(
                self.t(K::AttachSelection),
                Some("assistant"),
                Command::PinSelection(key),
            )
        });
        let files = self.session.tabs.iter().filter_map(|tab| {
            let file = tab.path.strip_prefix(root).ok()?;
            Some(
                MenuRow::new(
                    format!("@{}", file.display()),
                    Some("file-generic"),
                    Command::Attach(tab.id, tab.path.clone()),
                )
                .checked(
                    self.live_references(cx)
                        .any(|r| r.selection.is_none() && r.item.path.as_deref() == Some(file)),
                ),
            )
        });
        let image = MenuRow::new(
            self.t(K::ChatAttachImage),
            Some("image"),
            Command::AttachImage,
        );
        let menu = ContextMenu::new(at, selection.into_iter().chain(files).chain([image])).above();
        self.open_menu(menu, w, cx);
    }
    pub(super) fn attach_file(&mut self, id: FileId, path: PathBuf, w: &mut Window, cx: &mut Cx) {
        if self
            .session
            .tabs
            .iter()
            .any(|t| t.id == id && t.path == path)
            && let Some(root) = &self.assistant.origin
            && let Ok(file) = path.strip_prefix(root)
        {
            self.pin(Reference::path(file.to_owned()), w, cx);
            w.focus(&self.assistant.draft.focus_handle(cx), cx);
        }
    }
    fn contexts(&mut self, prompt: &str, cx: &mut Cx) -> Option<Vec<ChatContextItem>> {
        let pins = self.live_references(cx);
        if prompt.contains('\0') || pins.clone().any(|r| r.item.content.contains('\0')) {
            drop(pins);
            self.live.error = Some(self.t(K::BinaryContext));
            self.notify_assistant(cx);
            return None;
        }
        Some(pins.map(|r| r.item.clone()).collect())
    }
    pub(super) fn add_to_chat(&mut self, w: &mut Window, cx: &mut Cx) {
        self.attach_reference(w, cx);
        if self.settings.needs_harness_detection() {
            self.detect_harnesses(false, w, cx);
        }
        w.focus(&self.assistant.draft.focus_handle(cx), cx);
    }
    fn freeze_prompt(&self, cx: &App) -> Option<Prompt> {
        let draft = self.assistant.draft.read(cx);
        let value = draft.value();
        let mut nodes = Vec::new();
        let mut offset = 0;
        for span in draft.tokens() {
            let range = span.range();
            let text = value.get(offset..range.start)?;
            if !text.is_empty() {
                nodes.push(MessageNode::Text(text.to_owned()));
            }
            if span.token().id().starts_with("quote:") {
                nodes.push(MessageNode::Text(value.get(range.clone())?.to_owned()));
                offset = range.end;
                continue;
            }
            let Some(reference) = self
                .assistant
                .references
                .get(&reference_id(span.token().id())?)
            else {
                // Undo can restore a token whose private payload has been collected.
                // Keep its literal text and never attach a different selection.
                nodes.push(MessageNode::Text(value.get(range.clone())?.to_owned()));
                offset = range.end;
                continue;
            };
            let item = &reference.item;
            nodes.push(MessageNode::Reference {
                kind: reference.kind,
                path: item.path.clone()?,
                label: item.label.clone(),
                line_range: item.line_range,
            });
            offset = range.end;
        }
        if let Some(tail) = value.get(offset..).filter(|s| !s.is_empty()) {
            nodes.push(MessageNode::Text(tail.to_owned()));
        }
        Some(Prompt::new(nodes))
    }
    pub(super) fn chat_request(
        &mut self,
        comments_only: bool,
        cx: &mut Cx,
    ) -> Option<chat::Submission> {
        let (prompt, mut contexts, mut quotes) = if comments_only {
            (Prompt::default(), Vec::new(), Vec::new())
        } else {
            let prompt = self.freeze_prompt(cx)?;
            let contexts = self.contexts(&prompt.plain, cx)?;
            let quotes = self
                .assistant
                .draft
                .read(cx)
                .tokens()
                .iter()
                .filter_map(|span| {
                    let i = span.token().id().strip_prefix("quote:")?;
                    let i = reference_id(i)?;
                    self.assistant.review.quotes.get(&i).cloned()
                })
                .collect();
            (prompt, contexts, quotes)
        };
        let comments = &self.assistant.review.comments;
        let has_images = !comments_only && !self.assistant.chat.images.draft.is_empty();
        if prompt.plain.trim().is_empty() && comments.is_empty() && !has_images {
            return None;
        }
        // Implicit context is a send-time snapshot, never an editable token.
        if self.settings.implicit_selection()
            && let Some(key) = self.selection_key(cx)
            && !self.live_references(cx).any(|r| r.selection == Some(key))
            && let Some(selection) = self.capture(key, cx)
        {
            if selection.item.content.contains('\0') {
                self.live.error = Some(self.t(K::BinaryContext));
                self.notify_assistant(cx);
                return None;
            }
            contexts.push(selection.item);
        }
        quotes.extend(comments.iter().map(|r| r.anchor.clone()));
        Some(chat::Submission {
            prompt,
            contexts,
            quotes,
        })
    }
    pub(super) fn attach_reference(&mut self, w: &mut Window, cx: &mut Cx) {
        if let Some(key) = self.selection_key(cx) {
            if let Some(reference) = self.capture(key, cx) {
                self.pin(reference, w, cx);
            }
        } else if let Some(path) = self
            .active()
            .and_then(|tab| tab.path.strip_prefix(self.assistant.origin.as_ref()?).ok())
        {
            self.pin(Reference::path(path.to_owned()), w, cx);
        }
    }
    fn token_exits(&self) -> Vec<AnyElement> {
        let ui = self.ui();
        self.motion
            .tokens
            .values()
            .filter_map(|t| {
                if t.track.effectively_open() || !t.retained() {
                    return None;
                }
                let b = t.last_bounds.get()?;
                let mut pill = surface::interactive(
                    t.pill(ui)
                        .size_full()
                        .opacity(t.track.value())
                        .overflow_hidden()
                        .debug_selector(|| "exiting-token".into())
                        .child(icon("x", 12., ui.text_secondary)),
                    false,
                );
                Some(
                    deferred(
                        canvas(
                            move |_, w, cx| {
                                pill.layout_as_root(b.size.into(), w, cx);
                                pill.prepaint_at(b.origin, w, cx);
                                pill
                            },
                            |_, mut pill, w, cx| pill.paint(w, cx),
                        )
                        .absolute()
                        .size_0(),
                    )
                    .into_any_element(),
                )
            })
            .collect()
    }
    fn composer(&self, width: f32, cx: &mut Cx) -> Stateful<Div> {
        let review_height = self.review_height();
        let focus = self.motion.ai_focus.value();
        let mode = self.theme.mode();
        let accent = self.ui().accent_brand;
        let ui = self.ui();
        let draft = self.assistant.draft.clone();
        let caret = draft.clone();
        let shell = cx.weak_entity();
        let paste_owner = shell.clone();
        let paste_draft = draft.downgrade();
        let accepts_files = self.assistant.origin.is_some();
        let remove_label = SharedString::from(self.t(K::RemoveContext));
        let editor = gpui_component::input::Textarea::new(&self.assistant.draft)
            .on_paste(move |item, w, cx| {
                paste_owner
                    .update(cx, |s, cx| {
                        if paste_draft.upgrade().as_ref() != Some(&s.assistant.draft)
                            || s.assistant.draft.read(cx).is_composing()
                        {
                            return false;
                        }
                        if s.paste_chat_images(item, w, cx) {
                            return true;
                        }
                        let paths: Vec<_> = item
                            .entries
                            .iter()
                            .filter_map(|entry| match entry {
                                ClipboardEntry::ExternalPaths(paths) => Some(&paths.0),
                                _ => None,
                            })
                            .flatten()
                            .filter(|path| chat::images::image_path(path))
                            .cloned()
                            .collect();
                        if paths.is_empty() {
                            return false;
                        }
                        s.attach_chat_images(paths, w, cx);
                        true
                    })
                    .unwrap_or(false)
            })
            .token(move |token, _, cx| {
                let range = token.range();
                let pos = range.start;
                let id = token.token().id().clone();
                let tip = id
                    .strip_prefix("quote:")
                    .and_then(reference_id)
                    .and_then(|i| {
                        shell
                            .upgrade()?
                            .read(cx)
                            .assistant
                            .review
                            .quotes
                            .get(&i)
                            .map(|q| SharedString::from(q.excerpt.clone()))
                    })
                    .unwrap_or_else(|| token.token().text().clone());
                let draft = draft.clone();
                let Some(view) = shell.upgrade() else {
                    return div().id("stale-token");
                };
                let Some(state) = view.read(cx).motion.tokens.get(&id) else {
                    return div().id("missing-token");
                };
                let alpha = state.track.value();
                let last = state.last_bounds.clone();
                let remove = remove_label.clone();
                chat::prompt::inline_wrap()
                    .id(id.clone())
                    .debug_selector(move || format!("composer-wrap-{pos}"))
                    .child(
                        state
                            .pill(ui)
                            .id("token")
                            .relative()
                            .child(
                                canvas(
                                    |_, _, _| (),
                                    move |b, _, w, _| {
                                        last.set(
                                            b.intersects(&w.content_mask().bounds).then_some(b),
                                        )
                                    },
                                )
                                .absolute()
                                .inset_0(),
                            )
                            .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                            .debug_selector(move || format!("inline-reference-{pos}"))
                            .max_w(
                                (token.available_width() - px(2. * chat::prompt::INLINE_GAP))
                                    .clamp(px(0.), px(220.)),
                            )
                            .opacity(alpha)
                            .child(
                                UiButton::new(
                                    ("remove-reference", pos),
                                    mode,
                                    ui.bg_canvas,
                                    remove,
                                )
                                .size(ControlSize::Xs)
                                .icon_only("x")
                                .build()
                                .size(px(12.))
                                .on_click(move |_, w, cx| {
                                    cx.stop_propagation();
                                    draft.update(cx, |d, cx| {
                                        if d.tokens()
                                            .iter()
                                            .any(|t| t.range() == range && *t.token().id() == id)
                                        {
                                            d.set_selected_range(range.clone(), cx);
                                            d.replace("", w, cx)
                                        }
                                    });
                                }),
                            ),
                    )
            })
            .appearance(false)
            .bordered(false)
            .aria_label(self.t(K::Assistant))
            .text_size(px(13.))
            .line_height(px(21.))
            .w_full()
            .min_h(px(36.))
            .max_h(px(if review_height > 0. {
                148. - review_height
            } else {
                152.
            }));
        col()
            .id("composer-drop")
            .group("composer-drop")
            .drag_over::<DraggedWorkspacePath>(move |d, _, _, _| d.border_color(rgb(accent)))
            .on_drop(cx.listener(Self::drop_composer_path))
            .drag_over::<ExternalPaths>(move |d, paths, _, _| {
                if paths
                    .0
                    .iter()
                    .any(|p| accepts_files || chat::images::image_path(p))
                {
                    d.border_color(rgb(accent))
                } else {
                    d
                }
            })
            .can_drop(move |paths, _, _| {
                paths.downcast_ref::<ExternalPaths>().is_none_or(|paths| {
                    paths
                        .0
                        .iter()
                        .any(|p| accepts_files || chat::images::image_path(p))
                })
            })
            .on_drop::<ExternalPaths>(cx.listener(|s, paths: &ExternalPaths, w, cx| {
                let at = Self::drop_index(s.assistant.draft.read(cx), w.mouse_position());
                s.attach_external_paths(paths.paths().to_vec(), at, w, cx);
            }))
            .debug_selector(|| "assistant-composer".into())
            .relative()
            .flex_shrink_0()
            .min_h(px(72.))
            .when(self.assistant.chat.images.draft.is_empty(), |d| {
                d.max_h(px(200.))
            })
            .p(px(CARD_PADDING))
            .gap(px(GAP))
            .rounded(px(ISLAND_RADIUS))
            .map(|d| field_border(d, mode, focus >= 1.))
            .when(focus == 0., |d| control_hover(d, mode))
            .when(focus > 0. && focus < 1., |d| {
                let mut halo = typeditor_theme::tokens::focus_ring_shadow(mode);
                halo.color = halo.color.opacity(focus);
                let s = mode.surfaces();
                d.shadow(vec![halo])
                    .border_color(rgb(s.control_border).blend(rgb(s.focus).opacity(focus)))
            })
            .bg(rgb(self.ui().bg_elevated))
            .when_some(
                self.image_strip(&self.assistant.chat.images.draft, true, cx),
                |d, strip| {
                    d.child(
                        div()
                            .debug_selector(|| "assistant-draft-images".into())
                            .flex_shrink_0()
                            .child(strip),
                    )
                },
            )
            .child(editor)
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .invisible()
                    .group_drag_over::<DraggedWorkspacePath>("composer-drop", |d| d.visible())
                    .bg(rgb(ui.bg_editor).opacity(0.9))
                    .flex()
                    .justify_center()
                    .items_center()
                    .child(self.t(K::DropFilesToReference))
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |_, _, w, cx| {
                                let d = caret.read(cx);
                                let at = Self::drop_index(d, w.mouse_position());
                                if let Some(mut bounds) = d.range_to_bounds(&(at..at)) {
                                    bounds.size.width = px(1.5);
                                    w.paint_quad(fill(bounds, rgb(accent)))
                                }
                            },
                        )
                        .absolute()
                        .inset_0(),
                    ),
            )
            .when_some(self.motion.files.visible(), |d, list| {
                d.child(
                    deferred(surface::interactive(
                        self.composer_popup(self.motion.files.track)
                            .rounded(px(8.))
                            .w_full()
                            .flex()
                            .flex_col()
                            .p_1()
                            .children(list.choices.iter().enumerate().map(|(i, p)| {
                                self.action(
                                    ("attach-choice", i),
                                    p.display().to_string(),
                                    i == list.selected,
                                    cx,
                                    move |s, w, cx| s.complete_reference(i, w, cx),
                                )
                                .debug_selector(move || format!("attach-choice-{i}"))
                                .justify_start()
                                .truncate()
                                .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                            })),
                        self.motion.files.track.effectively_open(),
                    ))
                    .with_priority(2),
                )
            })
            .when(review_height > 0., |d| {
                d.child(surface::interactive(
                    self.pending_review(cx),
                    self.motion.review_mount.effectively_open(),
                ))
            })
            .when_some(self.motion.slash.visible(), |d, menu| {
                d.child(self.slash_popup(menu, cx))
            })
            .child(self.composer_actions(width - 14., cx))
    }

    pub(super) fn can_stop(&self) -> bool {
        self.live.connected()
            && self.live.snapshot.caps.supports_cancel
            && if self.live.compacting {
                !self.live.compaction_cancelling
            } else {
                self.assistant.chat.running() && !self.assistant.chat.cancelling()
            }
    }

    fn composer_action(&self, cx: &App) -> ComposerAction {
        if self.live.compacting || (self.assistant.chat.running() && !self.has_composer_draft(cx)) {
            ComposerAction::Stop
        } else if !self.assistant.chat.running() && self.send_unavailable().is_some() {
            ComposerAction::Copy
        } else {
            ComposerAction::Send
        }
    }

    fn has_composer_draft(&self, cx: &App) -> bool {
        !self.assistant.chat.images.draft.is_empty()
            || self
                .assistant
                .draft
                .read(cx)
                .text()
                .chunks()
                .any(|chunk| !chunk.trim().is_empty())
    }

    fn can_submit_composer(&self, cx: &App) -> bool {
        self.live.connected()
            && !self.live.switching
            && !self.live.compacting
            && !self.assistant.draft.read(cx).is_composing()
            && !self.assistant.chat.images.loading()
            && (self.assistant.chat.images.draft.is_empty()
                || self.live.snapshot.caps.supports_images)
            && (self.has_composer_draft(cx)
                || (!self.assistant.chat.running() && !self.assistant.review.comments.is_empty()))
    }

    pub(super) fn can_send_or_stop(&self, cx: &App) -> bool {
        match self.composer_action(cx) {
            ComposerAction::Stop => self.can_stop(),
            ComposerAction::Send => self.can_submit_composer(cx),
            ComposerAction::Copy => false,
        }
    }

    fn composer_button(
        &self,
        id: &'static str,
        label: String,
        action: ComposerAction,
        enabled: bool,
        cx: &mut Cx,
    ) -> Stateful<Div> {
        let (glyph, variant) = if matches!(action, ComposerAction::Stop) {
            ("stop", ButtonVariant::DangerSolid)
        } else {
            ("send", ButtonVariant::Primary)
        };
        let disabled = (!enabled).then(|| match action {
            ComposerAction::Stop => label.clone(),
            _ => self.t(K::Disabled),
        });
        let button = UiButton::new(id, self.theme.mode(), self.ui().bg_elevated, label)
            .size(ControlSize::Sm)
            .variant(variant)
            .icon_only(glyph);
        if let Some(reason) = disabled {
            button.disabled(reason).build()
        } else {
            Self::bind_action(button.build(), cx, move |s, w, cx| match action {
                ComposerAction::Stop => s.stop_turn(cx),
                ComposerAction::Send if s.can_submit_composer(cx) => s.submit_prompt(false, w, cx),
                _ => {}
            })
        }
    }

    fn composer_actions(&self, width: f32, cx: &mut Cx) -> Div {
        let usage = self.live.snapshot.usage;
        let running = self.assistant.chat.running();
        let action = self.composer_action(cx);
        let secondary_stop = running && matches!(action, ComposerAction::Send);
        let controls = width
            - 2. * ICON_BUTTON
            - 3. * GAP
            - if secondary_stop {
                ICON_BUTTON + GAP
            } else {
                0.
            }
            - if usage.is_some() {
                settings::USAGE_WIDTH + GAP
            } else {
                0.
            };
        let editing = self.assistant.origin.is_some();
        let attach_button = UiButton::new(
            "attach-current",
            self.theme.mode(),
            self.ui().bg_elevated,
            self.t(K::AttachFile),
        )
        .size(ControlSize::Sm)
        .icon_only("paperclip")
        .icon_size(16.);
        let attach_button = if editing {
            attach_button
                .build()
                .on_click(cx.listener(|s, e: &ClickEvent, w, cx| {
                    cx.stop_propagation();
                    s.attachment_menu(e.position(), w, cx);
                }))
        } else {
            attach_button.disabled(self.t(K::Disabled)).build()
        };
        let stop_label = self.t(
            if self.assistant.chat.cancelling() || self.live.compaction_cancelling {
                K::Stopping
            } else if !self.live.snapshot.caps.supports_cancel {
                K::NoCancel
            } else {
                K::StopGenerating
            },
        );
        row()
            .debug_selector(|| "assistant-actions".into())
            .h(px(30.))
            .w_full()
            .flex_shrink_0()
            .gap(px(GAP))
            .child(attach_button.debug_selector(|| "attach-current".into()))
            .child(spacer())
            .child(ComposerControls {
                owner: cx.weak_entity(),
                width: controls,
            })
            .when_some(usage, |d, u| d.child(self.usage_pill(u)))
            .when(secondary_stop, |d| {
                d.child(
                    self.composer_button(
                        "stop-chat",
                        stop_label.clone(),
                        ComposerAction::Stop,
                        self.can_stop(),
                        cx,
                    )
                    .debug_selector(|| "stop-chat".into()),
                )
            })
            .child(if matches!(action, ComposerAction::Copy) {
                Self::bind_action(
                    UiButton::new(
                        "copy-fallback",
                        self.theme.mode(),
                        self.ui().bg_elevated,
                        self.t(K::Copy),
                    )
                    .size(ControlSize::Sm)
                    .variant(ButtonVariant::Outlined)
                    .icon_only("copy")
                    .build(),
                    cx,
                    |s, _, cx| s.copy_with_context(cx),
                )
                .debug_selector(|| "copy-fallback".into())
            } else {
                let enabled = self.can_send_or_stop(cx);
                let (id, label) = match action {
                    ComposerAction::Stop => ("primary-stop-chat", stop_label),
                    ComposerAction::Send if running && self.can_steer() => {
                        ("send-chat", self.t(K::ChatSteer))
                    }
                    ComposerAction::Send if running => ("send-chat", self.t(K::ChatQueue)),
                    _ => ("send-chat", self.t(K::Send)),
                };
                self.composer_button(id, label, action, enabled, cx)
                    .debug_selector(|| "send-chat".into())
            })
    }

    fn copy_with_context(&mut self, cx: &mut Cx) {
        let Some(prompt) = self.freeze_prompt(cx) else {
            return;
        };
        let mut text = prompt.plain.to_string();
        let Some(items) = self.contexts(&text, cx) else {
            return;
        };
        for item in items {
            if let Some(path) = item.path {
                text.push_str(&format!("\n\n@{}\n", path.display()));
            }
            text.push_str(&item.content);
        }
        if chat::copy_verified(&text, cx) {
            self.assistant.copied = true;
            self.notify_assistant(cx);
        }
    }

    pub(super) fn ambient_strip(&self) -> Stateful<Div> {
        let cycle = self.motion.ai_ambient;
        let text = self.t(if self.assistant.chat.cancelling() {
            K::Stopping
        } else if self.assistant.chat.running() {
            K::Streaming
        } else {
            K::CheckingHarness
        });
        let count = text.chars().count().max(1) as f32;
        let fg = self.ui().text_secondary;
        row()
            .id("assistant-busy")
            .justify_start()
            .debug_selector(|| "assistant-busy".into())
            .gap(px(3.))
            .h(px(22.))
            .aria_label(text.clone())
            .child(icon("assistant", 14., fg).opacity(cycle.pulse()))
            .child(
                row()
                    .min_w_0()
                    .overflow_hidden()
                    .text_size(px(12.))
                    .children(text.chars().enumerate().map(|(i, c)| {
                        let glow = cycle.shimmer_band((i as f32 + 0.5) / count);
                        div()
                            .text_color(
                                rgb(fg).blend(rgb(self.ui().text_primary).opacity(0.18 * glow)),
                            )
                            .child(c.to_string())
                    })),
            )
            .children((0..3).map(|i| {
                div()
                    .size(px(3.))
                    .rounded(px(1.5))
                    .bg(rgb(fg))
                    .opacity(cycle.staggered_dot(i, 3))
            }))
    }

    pub(super) fn active_harness_icon(&self, size: f32, tint: u32) -> Div {
        let (adapter, glyph) = self
            .settings
            .current_profile()
            .map_or(("", "assistant"), |p| {
                (p.adapter_id.as_str(), p.icon_id.as_str())
            });
        brand_icons::harness_icon(
            adapter,
            glyph,
            size,
            tint,
            self.theme.mode() == ThemeMode::Light,
        )
    }

    fn assistant_title(&self) -> String {
        self.live
            .snapshot
            .title
            .clone()
            .unwrap_or_else(|| self.t(K::Assistant))
    }

    fn assistant_header(&self, width: f32, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let color = ui.text_secondary;
        let status = if self.live.connecting {
            K::Connecting
        } else if self.live.connected() {
            K::Connected
        } else {
            K::Disconnected
        };
        let hint = self.t(status);
        let trace_open = self.assistant.trace_open;
        let expand_work = Self::bind_action(
            UiDisclosure::new(
                "chat-expand-work",
                self.theme.mode(),
                ui.bg_editor,
                self.t(if trace_open {
                    K::ChatCollapseWork
                } else {
                    K::ChatExpandWork
                }),
                trace_open,
            )
            .size(ControlSize::Sm)
            .build(),
            cx,
            |s, _, cx| {
                s.assistant.trace_open = !s.assistant.trace_open;
                s.notify_assistant(cx);
            },
        )
        .debug_selector(|| "chat-expand-work".into());
        let busy = self.assistant.chat.running() || self.live.compacting;
        let mut control =
            |id: &'static str, glyph, key, callback: fn(&mut Workbench, &mut Window, &mut Cx)| {
                let mut hint = self.t(key);
                if busy && matches!(key, K::SessionHistory | K::NewChat) {
                    hint.push_str(" · ");
                    hint.push_str(self.tr.text(K::AiSwitchBusy));
                }
                self.icon_button(id, glyph, hint, false, cx, callback)
                    .debug_selector(move || id.into())
            };
        row()
            .relative()
            .h(px(METRICS.toolbar_height))
            .flex_shrink_0()
            .child(
                self.active_harness_icon(16., ui.text_secondary)
                    .debug_selector(|| "assistant-header-icon".into()),
            )
            .child(
                div()
                    .debug_selector(|| "assistant-title".into())
                    .ml(px(6.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(13.))
                    .min_w_0()
                    .truncate()
                    .child(self.assistant_title()),
            )
            .child(
                div()
                    .id("assistant-harness-status")
                    .relative()
                    .ml(px(6.))
                    .size(px(6.))
                    .rounded(px(3.))
                    .bg(rgb(color))
                    .when(self.live.connecting, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left(px(-3.))
                                .top(px(-3.))
                                .size(px(12.))
                                .rounded(px(6.))
                                .bg(rgb(color).opacity(0.3 * self.motion.ai_ambient.pulse())),
                        )
                    })
                    .aria_label(hint.clone())
                    .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx)),
            )
            .child(spacer())
            .when(self.motion.ai_copy_badge.value() > 0., |d| {
                d.child(
                    row()
                        .debug_selector(|| "copy-confirmed".into())
                        .opacity(self.motion.ai_copy_badge.value())
                        .child(icon("check", 14., ui.text_secondary))
                        .when(width > 440., |d| d.child(self.t(K::Copied))),
                )
            })
            .child(
                row()
                    .gap(px(2.))
                    .child(expand_work)
                    .child(control(
                        "chat-history",
                        "clock",
                        K::SessionHistory,
                        Self::history,
                    ))
                    .child(control("new-chat", "plus", K::NewChat, Self::new_chat))
                    .child(control("close-assistant", "x", K::Close, |s, w, cx| {
                        s.menu_command(&Assistant, w, cx)
                    })),
            )
            .when(self.motion.history.mounted(), |d| {
                d.child(self.history_menu(width, cx))
            })
    }
    fn assistant_thread(&self, cx: &mut Cx) -> Stateful<Div> {
        col()
            .id("assistant-thread")
            .debug_selector(|| "assistant-thread".into())
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(div().flex_1().min_h_0().child(self.conversation(cx)))
    }

    fn jump_to_chat_tail(&mut self, w: &mut Window, cx: &mut Cx) {
        let scroll = &self.assistant.chat.scroll;
        if self.settings.reduce || cx.reduce_motion() || !w.is_visible() {
            scroll.set_follow_mode(FollowMode::Tail);
            self.notify_assistant(cx);
        } else if show_tail_button(scroll) {
            self.scroll_chat_tail(
                TailScroll {
                    generation: self.live.generation,
                    started: cx.background_executor().now(),
                    from: -scroll.scroll_px_offset_for_scrollbar().y,
                    anchor: scroll.logical_scroll_top(),
                },
                w,
                cx,
            );
        }
    }

    fn scroll_chat_tail(&mut self, mut jump: TailScroll, w: &Window, cx: &Cx) {
        let owner = cx.weak_entity();
        w.on_next_frame(move |w, cx| {
            let Some(owner) = owner.upgrade() else { return };
            owner.update(cx, |s, cx| {
                let scroll = &s.assistant.chat.scroll;
                if !s.assistant.open
                    || s.live.switching
                    || jump.generation != s.live.generation
                    || scroll.is_scrollbar_dragging()
                    || jump.anchor != scroll.logical_scroll_top()
                {
                    return;
                }
                let motion = MotionTokens::standard().resolve(
                    MotionKind::Modal,
                    MotionPhase::Enter,
                    s.settings.reduce || cx.reduce_motion(),
                );
                let elapsed = cx
                    .background_executor()
                    .now()
                    .saturating_duration_since(jump.started);
                if motion.is_instant()
                    || elapsed >= Duration::from_millis(u64::from(motion.duration_ms))
                    || scroll.is_following_tail()
                {
                    scroll.set_follow_mode(FollowMode::Tail);
                } else {
                    let progress = motion
                        .curve
                        .sample(elapsed.as_secs_f32() * 1000. / f32::from(motion.duration_ms));
                    let current = -scroll.scroll_px_offset_for_scrollbar().y;
                    let end = scroll.max_offset_for_scrollbar().y;
                    scroll.scroll_by(
                        (jump.from + (end - jump.from) * progress - current).max(px(0.)),
                    );
                    jump.anchor = scroll.logical_scroll_top();
                    s.scroll_chat_tail(jump, w, cx);
                }
                s.notify_assistant(cx);
            });
        });
    }

    fn observe_chat_tail(&self, visible: bool, cx: &Cx) -> impl IntoElement + use<> {
        let owner = cx.weak_entity();
        let scroll = self.assistant.chat.scroll.clone();
        let generation = self.live.generation;
        canvas(
            |_, _, _| (),
            move |_, _, w, cx| {
                // List layout can resume following after the view computed visibility.
                if visible != show_tail_button(&scroll) {
                    w.defer(cx, move |_, cx| {
                        if let Some(owner) = owner.upgrade() {
                            owner.update(cx, |s, cx| {
                                if s.assistant.open && s.live.generation == generation {
                                    s.notify_assistant(cx);
                                }
                            });
                        }
                    });
                }
            },
        )
        .absolute()
        .size_0()
    }

    fn assistant_notice_text(&self, id: &'static str, text: String) -> Stateful<Div> {
        let text = SharedString::from(text);
        div()
            .id(id)
            .debug_selector(move || id.into())
            .flex_1()
            .min_w_0()
            .truncate()
            .text_size(px(12.))
            .text_color(rgb(self.ui().text_secondary))
            .child(text.clone())
            .tooltip(move |w, cx| Tooltip::new(text.clone()).build(w, cx))
    }
    pub(super) fn notify_assistant(&self, cx: &mut Cx) {
        App::notify(cx, self.assistant_view.entity_id());
    }

    pub(super) fn notify_chat_change(&self, before: Option<chrome::Signal>, cx: &mut Cx) {
        self.notify_assistant(cx);
        if before != self.assistant_signal() {
            cx.notify();
        }
    }

    pub(super) fn assistant_slot(&self, width: f32, slot: f32) -> Div {
        col()
            .debug_selector(|| "assistant-dock".into())
            .w(px(slot))
            .h_full()
            .flex_shrink_0()
            .when(slot < width + self.layout.grid.gap, |d| d.overflow_hidden())
            .child(surface::interactive(
                self.assistant_view.clone(),
                self.motion.assistant_dock.effectively_open(),
            ))
    }
    fn assistant(&self, width: f32, w: &mut Window, cx: &mut Cx) -> Div {
        let mode = self.theme.mode();
        let host = self.ui().bg_editor;
        let reconnect = self.can_reconnect_chat();
        let show_tail = show_tail_button(&self.assistant.chat.scroll);
        let panel = col()
            .debug_selector(|| "assistant-panel".into())
            .relative()
            .size_full()
            .occlude()
            .gap(px(PANEL_INSET))
            .pb(px(PANEL_INSET))
            .child(
                self.assistant_header(width, cx)
                    .pl(px(PANEL_INSET))
                    .pr(px(PANEL_INSET))
                    .border_b_1()
                    .border_color(rgb(self.ui().border_subtle))
                    .debug_selector(|| "assistant-header".into()),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .mx(px(PANEL_INSET))
                    .child(self.assistant_thread(cx))
                    .child(typeditor_theme::vertical_scrollbar!(
                        "chat-scroll",
                        &self.assistant.chat.scroll,
                        self.ui().text_muted
                    ))
                    .when(show_tail, |d| {
                        d.child(
                            UiPopoverFrame::new(mode, Elevation::Floating)
                                .build()
                                .absolute()
                                .bottom(px(PANEL_INSET))
                                .right(px(PANEL_INSET + SCROLLBAR_TRACK_WIDTH))
                                .debug_selector(|| "chat-jump-to-latest".into())
                                .child(Self::bind_action(
                                    UiButton::new(
                                        "chat-jump-to-latest",
                                        mode,
                                        self.theme.popup_bg(),
                                        self.t(K::AiJumpToLatest),
                                    )
                                    .size(ControlSize::Md)
                                    .icon_only("down")
                                    .icon_size(14.)
                                    .build(),
                                    cx,
                                    Self::jump_to_chat_tail,
                                )),
                        )
                    })
                    .child(self.observe_chat_tail(show_tail, cx)),
            )
            .when(!self.assistant.chat.running() && self.chat_busy(), |d| {
                d.child(self.ambient_strip().mx(px(PANEL_INSET)).flex_shrink_0())
            })
            .when_some(
                self.send_unavailable()
                    .or_else(|| reconnect.then(|| self.t(K::Disconnected)))
                    .filter(|_| !self.assistant.chat.running()),
                |d, reason| {
                    let tone = if self.live.error.as_deref() == Some(reason.as_str()) {
                        BannerTone::Error
                    } else {
                        BannerTone::Warning
                    };
                    let action_host = tone.colors(mode, host).1;
                    d.child(
                        UiBanner::new(mode, host, tone, BannerStyle::InlineStrip)
                            .action(
                                row()
                                    .flex_none()
                                    .gap(px(8.))
                                    .when(reconnect, |d| {
                                        d.child(
                                            Self::bind_action(
                                                UiButton::new(
                                                    "reconnect-chat",
                                                    mode,
                                                    action_host,
                                                    self.t(K::AiReconnect),
                                                )
                                                .text_size(TextSize::Sm)
                                                .build(),
                                                cx,
                                                Self::reconnect_chat,
                                            )
                                            .debug_selector(|| "reconnect-chat".into()),
                                        )
                                    })
                                    .child(
                                        Self::bind_action(
                                            UiButton::new(
                                                "configure-chat",
                                                mode,
                                                action_host,
                                                self.t(K::Configure),
                                            )
                                            .text_size(TextSize::Sm)
                                            .build(),
                                            cx,
                                            Self::configure_harness,
                                        )
                                        .debug_selector(|| "configure-chat".into()),
                                    ),
                            )
                            .build(
                                self.assistant_notice_text("assistant-unavailable-detail", reason),
                            )
                            .debug_selector(|| "send-unavailable".into())
                            .mx(px(PANEL_INSET)),
                    )
                },
            )
            .when_some(self.live.retry_notice.as_ref(), |d, notice| {
                d.child(
                    UiBanner::new(mode, host, BannerTone::Warning, BannerStyle::InlineStrip)
                        .build(self.assistant_notice_text("assistant-retry-detail", notice.clone()))
                        .debug_selector(|| "assistant-retry-notice".into())
                        .mx(px(PANEL_INSET)),
                )
            })
            .when(self.live.connected(), |d| {
                let notice = self
                    .live
                    .error
                    .clone()
                    .map(|error| (BannerTone::Error, error))
                    .or_else(|| {
                        (!self.live.snapshot.caps.supports_images
                            && !self.assistant.chat.images.draft.is_empty())
                        .then(|| (BannerTone::Warning, self.t(K::ChatImagesUnsupported)))
                    });
                d.when_some(notice, |d, (tone, notice)| {
                    d.child(
                        UiBanner::new(mode, host, tone, BannerStyle::InlineStrip)
                            .build(self.assistant_notice_text("assistant-session-detail", notice))
                            .debug_selector(|| "assistant-session-notice".into())
                            .mx(px(PANEL_INSET)),
                    )
                })
            })
            .children(
                self.queued_stack(w, cx)
                    .map(|card| card.mx(px(PANEL_INSET))),
            )
            .children(
                self.ai_changes_panel(w, cx)
                    .map(|card| card.mx(px(PANEL_INSET))),
            )
            .child(
                self.composer(width - 2. * PANEL_INSET, cx)
                    .mx(px(PANEL_INSET)),
            )
            .child(self.observe_chat_images(cx))
            .children(self.image_lightbox(cx));
        col()
            .relative()
            .w(px(width + self.layout.grid.gap))
            .h_full()
            .flex_shrink_0()
            .py(px(self.layout.grid.inset))
            .pr(px(self.layout.grid.gap))
            .child(super::surface::island(self.theme, panel))
            .when(self.assistant.open, |d| d.children(self.token_exits()))
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
pub(super) fn test_window() -> (
    tests::Temp,
    TestAppContext,
    VisualTestContext,
    Entity<Workbench>,
) {
    // Keep project-service notifications outside the assistant observer tests.
    let temp = tests::Temp::new();
    let mut settings = Settings::load_from(temp.0.join("settings.json"));
    settings.reduce = true;
    settings.set_probe_state(false, true);
    let (app, visual, shell) = tests::welcome_window(settings, size(px(1440.), px(900.)));
    (temp, app, visual, shell)
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn draft_input_notifies_only_assistant_and_paints_completion() {
    use std::{cell::Cell, rc::Rc};

    let _lane = tests::WORKFLOW.lock();
    let (_dir, app, mut v, shell) = test_window();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            w.focus(&s.assistant.draft.focus_handle(cx), cx);
            cx.notify();
        });
    });
    v.run_until_parked();

    let parent = Rc::new(Cell::new(0));
    let child = Rc::new(Cell::new(0));
    let _subscriptions = v.update(|_, cx| {
        let view = shell.read(cx).assistant_view.clone();
        let parent = parent.clone();
        let child = child.clone();
        (
            cx.observe(&shell, move |_, _| parent.set(parent.get() + 1)),
            cx.observe(&view, move |_, _| child.set(child.get() + 1)),
        )
    });

    v.simulate_input("/");
    v.run_until_parked();
    assert!(v.debug_bounds("slash-menu").is_some());
    assert_eq!(parent.get(), 0);
    let after_input = child.get();
    assert!(after_input > 0);

    v.simulate_keystrokes("escape");
    v.run_until_parked();
    assert!(v.debug_bounds("slash-menu").is_none());
    assert!(v.debug_bounds("assistant-panel").is_some());
    assert_eq!(parent.get(), 0);
    assert!(child.get() > after_input);
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn running_composer_keeps_send_and_stop_accessible_at_minimum_width() {
    use typeditor_ai::{ContextUsage, SessionCommand, SessionEvent};

    let _lane = tests::WORKFLOW.lock();
    let (_dir, app, mut v, shell) = tests::project_window("Hello");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.settings.assistant_width = Some(pane_grid::MIN_ASSISTANT);
            s.assistant.open = true;
            s.assistant
                .draft
                .update(cx, |d, cx| d.insert("First", w, cx));
            s.submit_prompt(false, w, cx);
        });
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(matches!(
                s.live.test_commands.as_ref().unwrap().try_recv(),
                Ok(SessionCommand::SendPrompt { prompt, .. }) if prompt == "First"
            ));
            s.consume(SessionEvent::TurnStarted { turn_id: None }, w, cx);
            s.live.snapshot.usage = Some(ContextUsage {
                used_tokens: 500,
                max_tokens: 1000,
                percent: None,
            });
            w.focus(&s.assistant.draft.focus_handle(cx), cx);
            cx.notify();
        });
    });
    v.run_until_parked();
    let primary_stop = v.debug_bounds("send-chat").unwrap();
    assert!(v.debug_bounds("stop-chat").is_none());

    v.simulate_input("Follow-up");
    v.run_until_parked();
    let send = v.debug_bounds("send-chat").unwrap();
    let stop = v.debug_bounds("stop-chat").unwrap();
    let usage = v.debug_bounds("chat-usage").unwrap();
    let actions = v.debug_bounds("assistant-actions").unwrap();
    assert_eq!(send, primary_stop);
    assert_eq!(send.right(), actions.right());
    assert_eq!(send.left() - stop.right(), px(GAP));
    assert!(usage.right() <= stop.left());
    assert!(v.debug_bounds("assistant-model").unwrap().right() <= usage.left());

    v.simulate_click(stop.center(), Default::default());
    v.run_until_parked();
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(s.assistant.chat.cancelling());
        assert_eq!(s.assistant.draft.read(cx).value(), "Follow-up");
        let commands = s.live.test_commands.as_ref().unwrap();
        assert!(matches!(
            commands.try_recv(),
            Ok(SessionCommand::CancelTurn)
        ));
        assert!(commands.try_recv().is_err());
    });

    v.simulate_keystrokes("enter");
    v.run_until_parked();
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert_eq!(s.assistant.chat.followups.len(), 1);
        assert!(s.assistant.draft.read(cx).value().is_empty());
        assert!(s.live.test_commands.as_ref().unwrap().try_recv().is_err());
    });
    assert!(v.debug_bounds("queued-0").is_some());
    assert!(v.debug_bounds("stop-chat").is_none());
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn composer_paints_accessible_send_and_stop_in_both_themes() {
    use gpui::{InputEvent as _, KeyUpEvent, Keystroke};
    use typeditor_ai::{SessionCommand, SessionEvent};

    let assert_paint = |v: &mut VisualTestContext, fill: Option<u32>, edge: Option<u32>| {
        let bounds = v.debug_bounds("send-chat").unwrap();
        v.update(|w, _| {
            let bounds = w.pixel_snap_bounds(bounds).scale(w.scale_factor());
            let quads = w.painted_quads();
            let at_button = quads.iter().filter(|q| q.bounds == bounds);
            let mut fills = at_button.clone().filter(|q| !q.background.is_transparent());
            if let Some(fill) = fill {
                assert!(
                    fills.any(|q| q.background == rgb(fill).into()),
                    "missing composer fill {fill:06x} at {bounds:?}"
                );
            } else {
                assert!(fills.next().is_none(), "unexpected composer fill");
            }
            let mut strokes = at_button.filter(|q| q.border_color.a > 0.);
            if let Some(edge) = edge {
                assert!(
                    strokes.clone().any(|q| q.border_color == rgb(edge).into()),
                    "missing composer stroke {edge:06x}"
                );
            } else {
                assert!(
                    strokes.clone().next().is_none(),
                    "unexpected composer stroke"
                );
            }
            assert!(!strokes.any(|q| q.border_color == rgb(0xffffff).into()));
        });
        bounds
    };
    let release_outside = |v: &mut VisualTestContext| {
        let outside = v.debug_bounds("assistant-title").unwrap().center();
        v.simulate_mouse_move(outside, Some(MouseButton::Left), Default::default());
        v.simulate_mouse_up(outside, MouseButton::Left, Default::default());
        v.run_until_parked();
    };
    let activate = |v: &mut VisualTestContext| {
        v.simulate_keystrokes("enter");
        v.update(|w, cx| {
            w.dispatch_event(
                KeyUpEvent {
                    keystroke: Keystroke::parse("enter").unwrap(),
                }
                .to_platform_input(),
                cx,
            );
        });
        v.run_until_parked();
    };

    let _lane = tests::WORKFLOW.lock();
    for light in [false, true] {
        let (_dir, app, mut v, shell) = tests::project_window("Hello");
        let (ui, mode) = v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.settings.light = light;
                s.apply_settings(w, cx);
                s.assistant.open = true;
                cx.notify();
                (s.ui(), s.theme.mode())
            })
        });
        v.run_until_parked();
        let host = ui.bg_elevated;
        let colors = mode.surfaces();
        let assert_stop_ink = |v: &mut VisualTestContext, expected: u32| {
            v.update(|_, cx| {
                shell.update(cx, |s, cx| {
                    let action = s.composer_action(cx);
                    assert!(matches!(action, ComposerAction::Stop));
                    let mut button = s.composer_button(
                        "primary-stop-chat",
                        s.t(K::StopGenerating),
                        action,
                        s.can_send_or_stop(cx),
                        cx,
                    );
                    assert_eq!(button.style().text.color, Some(rgb(expected).into()));
                });
            });
        };
        let send = assert_paint(&mut v, None, Some(colors.control_border));
        assert!(tests::contrast(ui.text_muted, host) >= 4.5);
        assert!(tests::contrast(colors.focus, host) >= 3.2);
        let [rest, hover, pressed] = ButtonVariant::Primary.fills(mode, host);
        for fill in [rest, hover, pressed] {
            assert!(
                tests::contrast(colors.primary_button_fg, fill) >= 4.5,
                "{mode:?} Send on #{fill:06x}"
            );
            assert!(tests::contrast(fill, host) >= 3.);
        }

        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.assistant
                    .draft
                    .update(cx, |d, cx| d.insert("First", w, cx));
                w.focus(&s.assistant.draft.focus_handle(cx), cx);
                cx.notify();
            });
        });
        v.run_until_parked();
        assert_paint(&mut v, Some(rest), None);
        v.simulate_mouse_move(send.center(), None, Default::default());
        v.run_until_parked();
        assert_paint(&mut v, Some(hover), None);
        v.simulate_mouse_down(send.center(), MouseButton::Left, Default::default());
        v.run_until_parked();
        assert_paint(&mut v, Some(pressed), None);
        release_outside(&mut v);
        // Primary uses the host-colored separator inside its outer focus ring.
        tab_to_painted_focus(&mut v, "send-chat", host, "tab");
        assert_paint(&mut v, Some(rest), Some(host));
        activate(&mut v);
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                assert!(matches!(
                    s.live.test_commands.as_ref().unwrap().try_recv(),
                    Ok(SessionCommand::SendPrompt { prompt, .. }) if prompt == "First"
                ));
                s.consume(SessionEvent::TurnStarted { turn_id: None }, w, cx);
                w.focus(&s.assistant.draft.focus_handle(cx), cx);
                cx.notify();
            });
        });
        v.run_until_parked();
        let stop_ink = 0xffffff;
        let [rest, hover, pressed] = ButtonVariant::DangerSolid.fills(mode, host);
        for fill in [rest, hover, pressed] {
            let [_, red, green, blue] = fill.to_be_bytes();
            assert!(red > green && red > blue, "{mode:?} Stop fill #{fill:06x}");
            assert!(
                tests::contrast(stop_ink, fill) >= 4.5,
                "{mode:?} Stop on #{fill:06x}"
            );
            assert!(tests::contrast(fill, host) >= 3.);
        }
        assert_stop_ink(&mut v, stop_ink);
        assert_paint(&mut v, Some(rest), None);
        v.simulate_mouse_move(send.center(), None, Default::default());
        v.run_until_parked();
        assert_paint(&mut v, Some(hover), None);
        v.simulate_mouse_down(send.center(), MouseButton::Left, Default::default());
        v.run_until_parked();
        assert_paint(&mut v, Some(pressed), None);
        release_outside(&mut v);
        assert_paint(&mut v, Some(rest), None);
        tab_to_painted_focus(&mut v, "send-chat", host, "tab");
        assert_paint(&mut v, Some(rest), Some(host));
        activate(&mut v);
        v.update(|_, cx| {
            let s = shell.read(cx);
            assert!(s.assistant.chat.cancelling());
            assert_eq!(
                s.live.test_commands.as_ref().unwrap().try_recv(),
                Ok(SessionCommand::CancelTurn)
            );
        });
        assert_paint(&mut v, None, Some(colors.control_border));
        assert_stop_ink(&mut v, ui.text_muted);
        app.quit();
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
pub(super) fn tab_to_painted_focus(
    v: &mut VisualTestContext,
    selector: &'static str,
    core: u32,
    key: &str,
) -> Bounds<Pixels> {
    let mut visited = Vec::new();
    loop {
        v.simulate_keystrokes(key);
        v.run_until_parked();
        let bounds = v.debug_bounds(selector).expect(selector);
        let (focus, painted) = v.update(|w, cx| {
            let bounds = w.pixel_snap_bounds(bounds).scale(w.scale_factor());
            (
                w.focused(cx),
                w.painted_quads()
                    .iter()
                    .any(|q| q.bounds == bounds && q.border_color == rgb(core).into()),
            )
        });
        if painted {
            return bounds;
        }
        assert!(
            !visited.contains(&focus),
            "No painted keyboard focus for {selector} at {bounds:?}"
        );
        visited.push(focus);
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn image_strip_and_expanded_review_fit_in_narrow_composer() {
    use typeditor_ai::{QuoteAnchor, QuoteRole};
    use typeditor_theme::tokens::FOCUS_CLEARANCE;

    let _lane = tests::WORKFLOW.lock();
    let (dir, app, mut v, shell) = tests::project_window("Hello");
    let image = ::image::RgbaImage::from_pixel(2, 2, ::image::Rgba([40, 60, 80, 255]));
    let paths = (0..6)
        .map(|i| {
            let path = dir.0.join(format!("attachment-{i}.png"));
            image.save(&path).unwrap();
            path
        })
        .collect();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.settings.assistant_width = Some(pane_grid::MIN_ASSISTANT);
            s.assistant.open = true;
            s.live.snapshot.caps.supports_images = true;
            s.assistant.review.expanded = true;
            s.assistant.review.comments = Arc::new(vec![chat::Comment {
                id: 1,
                anchor: QuoteAnchor {
                    turn_index: 0,
                    role: QuoteRole::Assistant,
                    excerpt: "Selected text".into(),
                    comment: Some("Review this".into()),
                },
            }]);
            s.attach_chat_images(paths, w, cx);
            cx.notify();
        });
    });
    for theme in [K::ThemeDark, K::ThemeLight] {
        v.update(|w, cx| shell.update(cx, |s, cx| s.command(theme, w, cx)));
        v.run_until_parked();
        let strip = v.debug_bounds("draft-image-strip").unwrap();
        let chip = v.debug_bounds("chat-draft-image-0").unwrap();
        let review = v.debug_bounds("pending-review").unwrap();
        let actions = v.debug_bounds("assistant-actions").unwrap();
        let composer = v.debug_bounds("assistant-composer").unwrap();
        assert_eq!(
            composer.size.width,
            px(pane_grid::MIN_ASSISTANT - 2. * PANEL_INSET)
        );
        assert_eq!(strip, v.debug_bounds("assistant-draft-images").unwrap());
        assert_eq!(strip.size.height, px(56.));
        assert!(chip.left() - strip.left() >= px(FOCUS_CLEARANCE));
        assert!(strip.right() - chip.right() >= px(FOCUS_CLEARANCE));
        assert!(chip.top() - strip.top() >= px(FOCUS_CLEARANCE));
        assert!(strip.bottom() - chip.bottom() >= px(FOCUS_CLEARANCE));
        assert!(review.top() - strip.bottom() >= px(GAP));
        assert!(actions.top() - review.bottom() >= px(GAP));
        assert!(actions.bottom() <= composer.bottom());
        chat::images::assert_chat_image_chip_focus(&mut v, &shell, chip, strip);
        let core = v.update(|_, cx| shell.read(cx).theme.mode().surfaces().focus);
        assert!(v.debug_bounds("chat-draft-image-5").unwrap().right() > strip.right());
        for (selector, key) in [
            ("chat-draft-image-5", "tab"),
            ("chat-draft-image-0", "shift-tab"),
        ] {
            let chip = tab_to_painted_focus(&mut v, selector, core, key);
            v.update(|w, _| tests::assert_field_paint(w, chip, strip, core));
        }
    }
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn workspace_image_drops_resolve_under_the_project_root() {
    let _lane = tests::WORKFLOW.lock();
    let (dir, app, mut v, shell) = tests::project_window("Hello");
    let outside = tests::Temp::new();
    let outside_image = outside.0.join("outside.png");
    let image = ::image::RgbaImage::from_pixel(2, 2, ::image::Rgba([40, 60, 80, 255]));
    image.save(&outside_image).unwrap();
    image.save(dir.0.join("src").join("inside.png")).unwrap();

    let drop_path = |path: PathBuf| DraggedWorkspacePath {
        label: name(&path),
        path,
        is_dir: false,
    };
    let source = PathBuf::from("src").join("chapter.typ");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.live.snapshot.caps.supports_images = true;
            for path in [outside_image, PathBuf::from("..").join("outside.png")] {
                s.drop_composer_path(&drop_path(path), w, cx);
            }
            assert!(!s.assistant.chat.images.loading());
            s.drop_composer_path(&drop_path(source.clone()), w, cx);
            s.drop_composer_path(&drop_path(PathBuf::from("src").join("inside.png")), w, cx);
            cx.notify();
        });
    });
    v.run_until_parked();
    v.update(|_, cx| {
        let s = shell.read(cx);
        let [photo] = s.assistant.chat.images.draft.as_slice() else {
            panic!("expected one workspace image attachment");
        };
        assert_eq!(photo.attachment().name.as_deref(), Some("inside.png"));
        let refs: Vec<_> = s.live_references(cx).collect();
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].item.path.as_deref(), Some(source.as_path()));
    });
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn assistant_shows_live_title_retry_banner_and_reconnect_action() {
    use typeditor_ai::{AiError, SessionEvent};

    let _lane = tests::WORKFLOW.lock();
    let (dir, app, mut v, shell) = tests::project_window("Hello");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.settings.assistant_width = Some(320.);
            s.assistant.open = true;
            assert_eq!(s.assistant_title(), s.t(K::Assistant));
            s.consume(
                SessionEvent::TitleUpdated("Workspace conversation".into()),
                w,
                cx,
            );
            s.consume(
                SessionEvent::PeerStatus {
                    detail: "Try again shortly".into(),
                    rate_limited: true,
                    will_retry: true,
                },
                w,
                cx,
            );
            assert_eq!(s.assistant_title(), "Workspace conversation");
            cx.notify();
        });
    });
    v.run_until_parked();
    assert!(v.debug_bounds("assistant-title").is_some());
    assert!(v.debug_bounds("assistant-retry-notice").is_some());
    assert!(v.debug_bounds("reconnect-chat").is_none());

    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let profile_id = s.settings.current_profile().unwrap().id.clone();
            let mut settings = serde_json::to_value(&s.settings).unwrap();
            let profile = settings["agent"]["profiles"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|profile| profile["id"] == profile_id)
                .unwrap();
            profile["executable_path"] =
                serde_json::to_value(dir.0.join("missing-harness.exe")).unwrap();
            s.settings = serde_json::from_value(settings).unwrap();
            s.consume(
                SessionEvent::Disconnected(Some(AiError::Communication)),
                w,
                cx,
            );
            assert!(s.can_reconnect_chat());
            s.assistant
                .draft
                .update(cx, |d, cx| d.set_value("Keep this draft", w, cx));
            cx.notify();
        });
    });
    v.run_until_parked();
    assert!(v.debug_bounds("assistant-retry-notice").is_none());
    let banner = v.debug_bounds("send-unavailable").unwrap();
    let reconnect = v.debug_bounds("reconnect-chat").unwrap();
    let configure = v.debug_bounds("configure-chat").unwrap();
    let detail = v.debug_bounds("assistant-unavailable-detail").unwrap();
    assert!(detail.size.width > px(0.) && detail.right() <= reconnect.left());
    assert!(reconnect.right() <= configure.left() && configure.right() <= banner.right());
    v.simulate_click(reconnect.center(), Default::default());
    v.run_until_parked();
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert_eq!(
            s.live.error.as_deref(),
            Some(s.tr.text(K::AiExecutableNotFound))
        );
        assert_eq!(s.assistant.draft.read(cx).value(), "Keep this draft");
    });
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn chat_tail_action_tracks_wheel_and_scrollbar_and_restores_following() {
    use typeditor_ai::{HistorySegment, HistoryTurn, SessionEvent};

    let _lane = tests::WORKFLOW.lock();
    let (_dir, app, mut v, shell) = tests::project_window("Hello");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.consume(
                SessionEvent::HistoryLoaded(
                    (1..=28)
                        .map(|i| HistoryTurn {
                            prompt: format!("Question {i}"),
                            segments: vec![HistorySegment::Text(format!("Answer {i}"))],
                        })
                        .collect(),
                ),
                w,
                cx,
            );
            cx.notify();
        });
    });
    v.run_until_parked();
    assert!(v.debug_bounds("chat-jump-to-latest").is_none());
    let thread = v.debug_bounds("assistant-thread").unwrap();
    let scroll = |delta| ScrollEvent {
        position: thread.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(delta))),
        touch_phase: TouchPhase::Moved,
        ..Default::default()
    };
    v.simulate_event(scroll(192.));
    v.run_until_parked();
    assert!(v.debug_bounds("chat-jump-to-latest").is_some());
    v.simulate_event(scroll(-384.));
    v.run_until_parked();
    assert!(v.debug_bounds("chat-jump-to-latest").is_none());

    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            let scroll = &s.assistant.chat.scroll;
            scroll.set_offset_from_scrollbar(point(px(0.), px(0.)));
            s.notify_assistant(cx);
        });
    });
    v.run_until_parked();
    let jump = v.debug_bounds("chat-jump-to-latest").unwrap();
    assert!(jump.bottom() <= thread.bottom());
    v.simulate_click(jump.center(), Default::default());
    v.run_until_parked();
    assert!(v.debug_bounds("chat-jump-to-latest").is_none());
    v.update(|_, cx| assert!(shell.read(cx).assistant.chat.scroll.is_following_tail()));

    v.update(|w, cx| {
        assert!(w.is_visible());
        cx.set_reduce_motion(false);
        shell.update(cx, |s, cx| {
            s.settings.reduce = false;
            s.notify_assistant(cx);
        });
    });
    v.simulate_event(scroll(192.));
    v.run_until_parked();
    let before = v.update(|_, cx| {
        let scroll = &shell.read(cx).assistant.chat.scroll;
        assert!(!scroll.is_following_tail());
        scroll.scroll_px_offset_for_scrollbar().y
    });
    let jump = v.debug_bounds("chat-jump-to-latest").unwrap();
    v.simulate_click(jump.center(), Default::default());
    let duration = MotionTokens::standard()
        .resolve(MotionKind::Modal, MotionPhase::Enter, false)
        .duration_ms;
    v.executor()
        .advance_clock(Duration::from_millis(u64::from(duration / 4)));
    v.update(|w, cx| {
        w.simulate_next_frame(cx);
    });
    v.run_until_parked();
    v.update(|_, cx| {
        let scroll = &shell.read(cx).assistant.chat.scroll;
        assert!(scroll.scroll_px_offset_for_scrollbar().y < before);
        assert!(!scroll.is_following_tail());
    });
    assert!(v.debug_bounds("chat-jump-to-latest").is_some());
    v.executor()
        .advance_clock(Duration::from_millis(u64::from(duration)));
    v.update(|w, cx| {
        w.simulate_next_frame(cx);
    });
    v.run_until_parked();
    v.update(|_, cx| assert!(shell.read(cx).assistant.chat.scroll.is_following_tail()));
    assert!(v.debug_bounds("chat-jump-to-latest").is_none());
    app.quit();
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn native_file_drop_keeps_images_and_ordered_workspace_references() {
    let _lane = tests::WORKFLOW.lock();
    let (dir, app, mut v, shell) = tests::project_window("Hello");
    let outside = tests::Temp::new();
    let outside_file = outside.0.join("outside.txt");
    std::fs::write(&outside_file, "outside").unwrap();
    let oversized = dir.0.join("large.bin");
    std::fs::File::create(&oversized)
        .unwrap()
        .set_len(MAX_REFERENCE_FILE_BYTES + 1)
        .unwrap();
    let image = outside.0.join("picture.png");
    ::image::RgbaImage::from_pixel(2, 2, ::image::Rgba([40, 60, 80, 255]))
        .save(&image)
        .unwrap();
    let chapter = dir.0.join("src/chapter.typ");
    let main = dir.0.join("main.typ");
    let paths = vec![
        chapter.clone(),
        image,
        outside_file,
        oversized,
        dir.0.join("src"),
        dir.0.join("missing.txt"),
        dir.0.join("src/../main.typ"),
        main,
        chapter,
    ];
    #[cfg(unix)]
    let paths = {
        let mut paths = paths;
        let escape = dir.0.join("escape.txt");
        std::os::unix::fs::symlink(outside.0.join("outside.txt"), &escape).unwrap();
        paths.push(escape);
        paths
    };

    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.live.snapshot.caps.supports_images = true;
            cx.notify();
        });
    });
    v.run_until_parked();
    let position = v.debug_bounds("assistant-composer").unwrap().center();
    v.simulate_event(FileDropEvent::Entered {
        position,
        paths: ExternalPaths(paths.into()),
    });
    v.simulate_event(FileDropEvent::Pending { position });
    v.simulate_event(FileDropEvent::Submit { position });
    v.run_until_parked();
    v.update(|_, cx| {
        let s = shell.read(cx);
        let refs: Vec<_> = s
            .live_references(cx)
            .map(|r| r.item.path.clone().unwrap())
            .collect();
        assert_eq!(
            refs,
            [
                PathBuf::from("src").join("chapter.typ"),
                PathBuf::from("main.typ")
            ]
        );
        let [photo] = s.assistant.chat.images.draft.as_slice() else {
            panic!("expected the dropped image")
        };
        assert_eq!(photo.attachment().name.as_deref(), Some("picture.png"));
        assert_eq!(
            s.live.error.as_deref(),
            Some(s.tr.text(K::AiDropInvalidFile))
        );
    });
    app.quit();
}
