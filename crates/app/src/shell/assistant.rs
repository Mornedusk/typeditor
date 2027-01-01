use super::*;
use chat::prompt::{self, MessageNode, Prompt, ReferenceKind, reference_label};
use chrome::icon;
use gpui_component::input::InlineToken;
use settings::Label as L;
use title::MenuCommand::Assistant;
use typeditor_sidebar::panels::DraggedWorkspacePath;
use typeditor_theme::contracts::{ISLAND_RADIUS, TAB_RADIUS};

use motion::SelectionKey;
use typeditor_ai::ChatContextItem;
const PANEL_INSET: f32 = typeditor_theme::contracts::PANE_PADDING_X;
pub(super) const GAP: f32 = 4.;
pub(super) const ICON_BUTTON: f32 = 24.;
const CARD_PADDING: f32 = 6.;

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
                s.assistant(s.layout.grid.assistant_width, cx)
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
        let root = self.assistant.origin.as_ref()?;
        let rel = if path.is_absolute() {
            path.strip_prefix(root).ok()?
        } else {
            path
        };
        (!rel.as_os_str().is_empty()
            && rel
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_))))
        .then(|| rel.to_owned())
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
                self.settings.label(L::AttachSelection),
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
        let menu = ContextMenu::new(at, selection.into_iter().chain(files)).above();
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
            self.live.error = Some(self.settings.label(L::BinaryContext));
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
        if prompt.plain.trim().is_empty() && comments.is_empty() {
            return None;
        }
        // Implicit context is a send-time snapshot, never an editable token.
        if self.settings.implicit_selection()
            && let Some(key) = self.selection_key(cx)
            && !self.live_references(cx).any(|r| r.selection == Some(key))
            && let Some(selection) = self.capture(key, cx)
        {
            if selection.item.content.contains('\0') {
                self.live.error = Some(self.settings.label(L::BinaryContext));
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
        let remove_label = SharedString::from(self.settings.label(L::RemoveContext));
        let editor = gpui_component::input::Textarea::new(&self.assistant.draft)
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
                                div()
                                    .id(("remove-reference", pos))
                                    .icon_hint(remove)
                                    .hover(move |s| s.bg(rgb(ui.bg_elevated)))
                                    .size(px(12.))
                                    .flex_shrink_0()
                                    .rounded(px(4.))
                                    .cursor_pointer()
                                    .child(icon("x", 12., ui.text_secondary))
                                    .on_click(move |_, w, cx| {
                                        cx.stop_propagation();
                                        draft.update(cx, |d, cx| {
                                            if d.tokens().iter().any(|t| {
                                                t.range() == range && *t.token().id() == id
                                            }) {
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
            .aria_label(self.settings.label(L::Assistant))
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
            .on_drop(cx.listener(Self::drop_reference))
            .debug_selector(|| "assistant-composer".into())
            .relative()
            .flex_shrink_0()
            .min_h(px(72.))
            .max_h(px(200.))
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
            && self.assistant.chat.running()
            && !self.assistant.chat.cancelling()
    }

    pub(super) fn can_send_or_stop(&self, cx: &App) -> bool {
        if self.assistant.chat.running() {
            return self.can_stop();
        }
        if !self.live.connected() || self.live.switching {
            return false;
        }
        !self.assistant.review.comments.is_empty()
            || self
                .assistant
                .draft
                .read(cx)
                .text()
                .chunks()
                .any(|chunk| !chunk.trim().is_empty())
    }

    fn composer_actions(&self, width: f32, cx: &mut Cx) -> Div {
        let usage = self.live.snapshot.usage;
        let controls = width
            - 2. * ICON_BUTTON
            - 3. * GAP
            - if usage.is_some() {
                settings::USAGE_WIDTH + GAP
            } else {
                0.
            };
        let attach = self.settings.label(L::AttachFile);
        let editing = !self.session.tabs.is_empty();
        let running = self.assistant.chat.running();
        let cancelling = self.assistant.chat.cancelling();
        let fallback = !running && self.send_unavailable().is_some();
        let send = if running && !self.live.snapshot.caps.supports_cancel {
            self.settings.label(L::NoCancel)
        } else if cancelling {
            self.settings.label(L::Stopping)
        } else {
            self.t(if running { K::StopGenerating } else { K::Send })
                .to_string()
        };
        row()
            .debug_selector(|| "assistant-actions".into())
            .h(px(30.))
            .w_full()
            .flex_shrink_0()
            .gap(px(GAP))
            .child(
                row()
                    .id("attach-current")
                    .role(Role::Button)
                    .justify_center()
                    .child(icon(
                        "paperclip",
                        16.,
                        if editing {
                            self.ui().text_secondary
                        } else {
                            self.ui().text_muted
                        },
                    ))
                    .when(editing, |d| {
                        let hover = self.ui().bg_editor;
                        d.cursor_pointer()
                            .hover(move |d| d.bg(rgb(hover)))
                            .on_click(cx.listener(|s, e: &ClickEvent, w, cx| {
                                s.attachment_menu(e.position(), w, cx)
                            }))
                    })
                    .debug_selector(|| "attach-current".into())
                    .size(px(ICON_BUTTON))
                    .px_0()
                    .rounded(px(TAB_RADIUS))
                    .when(!editing, |d| {
                        d.aria_description(self.t(K::Disabled)).cursor_default()
                    })
                    .aria_label(attach.clone())
                    .tooltip(move |w, cx| Tooltip::new(attach.clone()).build(w, cx)),
            )
            .child(ComposerControls {
                owner: cx.weak_entity(),
                width: controls,
            })
            .child(spacer())
            .when_some(usage, |d, u| d.child(self.usage_pill(u)))
            .child(if fallback {
                self.icon_button(
                    "copy-fallback",
                    "copy",
                    self.t(K::Copy),
                    false,
                    cx,
                    |s, _, cx| s.copy_with_context(cx),
                )
                .debug_selector(|| "copy-fallback".into())
                .bg(rgb(self.ui().bg_editor))
            } else {
                let enabled = self.can_send_or_stop(cx);
                self.primary_action_if(
                    "send-chat",
                    String::new(),
                    if running { "stop" } else { "send" },
                    cx,
                    // Bind the rendered intent. A stale Stop click after
                    // cancellation must never become a new Send.
                    enabled.then_some(move |s: &mut Self, w: &mut Window, cx: &mut Cx| {
                        if running {
                            s.stop_turn(cx)
                        } else {
                            s.submit_prompt(false, w, cx)
                        }
                    }),
                )
                .debug_selector(|| "send-chat".into())
                .size(px(ICON_BUTTON))
                .p_0()
                .rounded(px(TAB_RADIUS))
                .aria_label(send.clone())
                .tooltip(move |w, cx| Tooltip::new(send.clone()).build(w, cx))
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

    fn review_controls(&self, count: usize, cx: &mut Cx) -> Div {
        row()
            .flex_wrap()
            .gap(px(8.))
            .text_size(px(12.))
            .text_color(rgb(self.ui().text_secondary))
            .child(icon("diff", 14., self.ui().text_secondary))
            .child(format!("{} · {count}", self.settings.label(L::PreviewDiff)))
            .child(
                self.action(
                    "accept-all",
                    self.settings.label(L::AcceptAll),
                    false,
                    cx,
                    |s, w, cx| {
                        if let Some(e) = s.editor() {
                            e.update(cx, |e, cx| e.accept_all_diff_hunks(w, cx));
                            cx.notify();
                        }
                    },
                )
                .debug_selector(|| "accept-all".into()),
            )
            .child(
                self.action(
                    "reject-all",
                    self.settings.label(L::RejectAll),
                    false,
                    cx,
                    |s, _, cx| {
                        if let Some(e) = s.editor() {
                            e.update(cx, |e, cx| e.reject_all_diff_hunks(cx));
                            cx.notify();
                        }
                    },
                )
                .debug_selector(|| "reject-all".into()),
            )
    }

    pub(super) fn ambient_strip(&self) -> Stateful<Div> {
        let cycle = self.motion.ai_ambient;
        let text = self.settings.label(if self.assistant.chat.cancelling() {
            L::Stopping
        } else if self.assistant.chat.running() {
            L::Streaming
        } else {
            L::CheckingHarness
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

    fn assistant_header(&self, width: f32, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let color = ui.text_secondary;
        let status = if self.live.connecting {
            L::Connecting
        } else if self.live.connected() {
            L::Connected
        } else {
            L::Disconnected
        };
        let hint = self.settings.label(status);
        let mut control =
            |id: &'static str, glyph, key, callback: fn(&mut Workbench, &mut Window, &mut Cx)| {
                self.icon_button(id, glyph, self.t(key), false, cx, callback)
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
                    .ml(px(6.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(13.))
                    .min_w_0()
                    .truncate()
                    .child(self.settings.label(L::Assistant)),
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
                        .when(width > 440., |d| d.child(self.settings.label(L::Copied))),
                )
            })
            .child(
                row()
                    .gap(px(2.))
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
        let count = self.motion.review_count;
        col()
            .id("assistant-thread")
            .debug_selector(|| "assistant-thread".into())
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(div().flex_1().min_h_0().child(self.conversation(cx)))
            .when(count > 0, |d| {
                d.child(surface::interactive(
                    col()
                        .child(self.review_controls(count, cx))
                        .children(self.diff_comments(cx))
                        .relative()
                        .opacity(self.motion.ai_diff_review.value())
                        .top(px(motion::offset(
                            typeditor_theme::contracts::MotionKind::Popover,
                            self.motion.ai_diff_review,
                        ))),
                    self.motion.ai_diff_review.target() > 0.,
                ))
            })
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
    fn assistant(&self, width: f32, cx: &mut Cx) -> Div {
        let panel = col()
            .debug_selector(|| "assistant-panel".into())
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
                    )),
            )
            .when(!self.assistant.chat.running() && self.chat_busy(), |d| {
                d.child(self.ambient_strip().mx(px(PANEL_INSET)).flex_shrink_0())
            })
            .when_some(
                self.send_unavailable()
                    .filter(|_| !self.assistant.chat.running()),
                |d, reason| {
                    d.child(
                        row()
                            .debug_selector(|| "send-unavailable".into())
                            .flex_shrink_0()
                            .mx(px(PANEL_INSET))
                            .text_size(px(12.))
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(rgb(self.ui().text_secondary))
                                    .child(reason),
                            )
                            .child(
                                self.action(
                                    "configure-chat",
                                    self.settings.label(L::Configure),
                                    false,
                                    cx,
                                    Self::configure_harness,
                                )
                                .debug_selector(|| "configure-chat".into())
                                .h(px(22.)),
                            ),
                    )
                },
            )
            .when_some(
                self.live.error.as_ref().filter(|_| self.live.connected()),
                |d, e| {
                    d.child(
                        div()
                            .debug_selector(|| "assistant-session-notice".into())
                            .mx_2()
                            .text_size(px(12.))
                            .text_color(rgb(self.ui().text_secondary))
                            .child(e.clone()),
                    )
                },
            )
            .child(
                self.composer(width - 2. * PANEL_INSET, cx)
                    .mx(px(PANEL_INSET)),
            );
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
