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
pub(super) const MENU_BUTTON: f32 = 36.;
const PRIMARY: f32 = 52.;
const CARD_PADDING: f32 = 6.;

/// Reserve all five hit targets first. Captions disappear in reverse order,
/// so neither locale nor a custom model name can displace the send action.
pub(super) struct ComposerLayout {
    pub model: f32,
    pub effort: f32,
    pub fast: f32,
    pub managed: f32,
    send: f32,
}
impl ComposerLayout {
    const MIN_WIDTH: f32 =
        ICON_BUTTON * 2. + MENU_BUTTON * 2. + PRIMARY + GAP * 5. + 2. * (CARD_PADDING + 1.);
    fn new(width: f32, controls: (bool, bool)) -> Self {
        let (efforts, fast_mode) = controls;
        let mut spare = (width - Self::MIN_WIDTH
            + if efforts { 0. } else { MENU_BUTTON + GAP }
            + if fast_mode { 0. } else { ICON_BUTTON + GAP })
        .max(0.);

        let mut reserve = |amount| {
            spare -= amount;
            if spare >= 0. { amount } else { 0. }
        };
        let mut model = MENU_BUTTON + reserve(48.);
        let send = PRIMARY + reserve(22.);

        let effort = if efforts {
            MENU_BUTTON + reserve(58.)
        } else {
            0.
        };
        let fast = if fast_mode {
            ICON_BUTTON + reserve(76.)
        } else {
            0.
        };
        let managed = if !efforts && !fast_mode && spare >= 156. {
            spare -= 156.;
            152.
        } else {
            0.
        };
        if model > MENU_BUTTON {
            model += spare.clamp(0., 88.);
        }
        Self {
            model,
            effort,
            fast,
            managed,
            send,
        }
    }
}

impl AssistantState {
    pub(super) fn new(origin: Option<PathBuf>, w: &mut Window, cx: &mut Cx) -> Self {
        let draft = cx.new(|cx| gpui_component::input::TextareaState::new(w, cx).auto_grow(1, 8));
        let events = cx.subscribe_in(&draft, w, |s, entity, event: &InputEvent, w, cx| {
            if *entity != s.assistant.draft {
                return;
            }
            match event {
                InputEvent::Change => {
                    s.assistant.completion = s.reference_completion(cx);
                    s.assistant.refused = false;
                    s.assistant.copied = false;
                    cx.notify();
                }
                InputEvent::Blur => {
                    s.assistant.completion = None;
                    s.assistant.copied = false;
                    cx.notify();
                }
                InputEvent::Focus => {
                    s.sync_implicit(w, cx);
                    cx.notify()
                }
                _ => {}
            }
        });
        Self {
            chat: Default::default(),
            origin,
            open: false,
            refused: false,
            trace_open: false,
            copied: false,
            _draft_events: events,
            references: Vec::new(),
            completion: None,
            auto_reference: None,
            draft,
        }
    }
}

/// File references deliberately carry no file contents. A selection is frozen
/// once, with the same path and one-based line range used on the wire.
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
            // Replace the entity too, so Undo cannot resurrect another project's text.
            let open = self.assistant.open;
            self.assistant = AssistantState::new(Some(root.to_owned()), w, cx);
            self.assistant.open = open;
            self.motion.reset_assistant();
        }
    }
    // The live input is the sole source of outgoing references. Once the
    // user removes an automatic token, refocusing must not resurrect it.
    pub(super) fn sync_implicit(&mut self, w: &mut Window, cx: &mut Cx) {
        if !self.assistant.open || self.assistant.draft.read(cx).is_composing() {
            return;
        }
        let key = self
            .selection_key(cx)
            .filter(|_| self.settings.implicit_selection());
        if key == self.assistant.auto_reference {
            return;
        }
        let old = self.assistant.auto_reference.take();
        if let Some(old) = old
            && let Some(i) = self
                .assistant
                .references
                .iter()
                .position(|r| r.selection == Some(old))
        {
            self.assistant.draft.update(cx, |d, cx| {
                if let Some(t) = d
                    .tokens()
                    .iter()
                    .find(|t| t.token().id().parse::<usize>() == Ok(i))
                {
                    let range = t.range();
                    d.set_selected_range(range, cx);
                    d.replace("", w, cx);
                }
            });
        }
        if let Some(k) = key
            && !self.live_references(cx).any(|r| r.selection == Some(k))
            && let Some(r) = self.capture(k, cx)
        {
            self.pin(r, w, cx);
            self.assistant.auto_reference = Some(k);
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
    // Payloads live as long as the input's undo stack. Only live token spans are sent.
    fn live_references<'a>(&'a self, cx: &'a App) -> impl Iterator<Item = &'a Reference> + Clone {
        let mut seen = std::collections::HashSet::new();
        self.assistant
            .draft
            .read(cx)
            .tokens()
            .iter()
            .filter_map(move |span| {
                let i = span.token().id().parse::<usize>().ok()?;
                if !seen.insert(i) {
                    return None;
                }
                self.assistant.references.get(i)
            })
    }
    fn pin(&mut self, reference: Reference, w: &mut Window, cx: &mut Cx) {
        if reference.selection.is_some() && reference.selection == self.assistant.auto_reference {
            self.assistant.auto_reference = None;
            if self
                .live_references(cx)
                .any(|r| r.selection == reference.selection)
            {
                return;
            }
        }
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
        let pins = &mut self.assistant.references;
        let id = pins
            .iter()
            .position(|r| {
                r.kind == reference.kind
                    && r.item.path == reference.item.path
                    && r.selection == reference.selection
            })
            .unwrap_or(pins.len());
        let token = InlineToken::new(id.to_string(), text).with_label(label);
        let result = self.assistant.draft.update(cx, |d, cx| match range {
            Some(r) => d.replace_range_with_token(r, token, w, cx),
            None => d.replace_with_token(token, w, cx),
        });
        if result.is_ok() {
            if id == pins.len() {
                pins.push(reference)
            }
            self.assistant.open = true;
            self.assistant.completion = None;
            self.assistant.copied = false;
            self.motion.ai_chip.snap(0.);
            cx.notify();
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
        let Some(list) = &mut self.assistant.completion else {
            return false;
        };
        match key {
            "up" => list.selected = (list.selected + list.choices.len() - 1) % list.choices.len(),
            "down" => list.selected = (list.selected + 1) % list.choices.len(),
            "escape" => self.assistant.completion = None,
            "enter" => {
                let i = list.selected;
                self.complete_reference(i, w, cx)
            }
            _ => return false,
        }
        cx.notify();
        true
    }
    fn complete_reference(&mut self, i: usize, w: &mut Window, cx: &mut Cx) {
        if let Some(list) = self.assistant.completion.take()
            && let Some(path) = list.choices.get(i)
            && self
                .reference_completion(cx)
                .is_some_and(|c| c.range == list.range)
        {
            self.insert_reference(Reference::path(path.clone()), Some(list.range), w, cx);
        }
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
            self.assistant.refused = true;
            cx.notify();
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
            let reference = self
                .assistant
                .references
                .get(span.token().id().parse::<usize>().ok()?)?;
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
        profile: &typeditor_ai::HarnessProfile,
        cx: &mut Cx,
    ) -> Option<(Prompt, typeditor_ai::ChatTurnRequest)> {
        let prompt = self.freeze_prompt(cx)?;
        if prompt.plain.trim().is_empty() {
            return None;
        }
        let contexts = self.contexts(&prompt.plain, cx)?;
        let request = typeditor_ai::ChatTurnRequest {
            prompt: prompt.plain.to_string(),
            contexts,
            project_root: self.assistant.origin.clone()?,
            model: profile.default_model.clone(),
            effort: profile.effort,
            fast_mode: profile.fast_mode,
            session_id: self.assistant.chat.session_id(profile),
        };
        Some((prompt, request))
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
    pub(super) fn has_context(&self, cx: &App) -> bool {
        !self.assistant.draft.read(cx).tokens().is_empty() || self.assistant.refused
    }
    fn composer(&self, width: f32, cx: &mut Cx) -> Stateful<Div> {
        let layout = ComposerLayout::new(width, self.settings.model_controls());
        let focus = self.motion.ai_focus.value();
        let ring = self.theme.link();
        let accent = self.ui().accent_brand;
        let ui = self.ui();
        let draft = self.assistant.draft.clone();
        let alpha = self.motion.ai_chip.value();
        let caret = draft.clone();
        let shell = cx.weak_entity();
        let editor = gpui_component::input::Textarea::new(&self.assistant.draft)
            .token(move |token, _, cx| {
                let range = token.range();
                let pos = range.start;
                let id = token.token().id().clone();
                let tip = token.token().text().clone();
                let draft = draft.clone();
                let kind = shell
                    .upgrade()
                    .and_then(|shell| {
                        shell
                            .read(cx)
                            .assistant
                            .references
                            .get(id.parse::<usize>().ok()?)
                            .map(|r| r.kind)
                    })
                    .unwrap_or(ReferenceKind::File);

                prompt::pill(ui, kind, token.token().label().clone())
                    .id(("reference", pos))
                    .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                    .debug_selector(move || format!("inline-reference-{pos}"))
                    .max_w(token.available_width().min(px(220.)))
                    .opacity(alpha)
                    .child(
                        div()
                            .id(("remove-reference", pos))
                            .cursor_pointer()
                            .child(icon("x", 12., ui.text_secondary))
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
                    )
            })
            .appearance(false)
            .bordered(false)
            .aria_label(self.settings.label(L::Assistant))
            .text_size(px(13.))
            .line_height(px(21.))
            .w_full()
            .min_h(px(24.))
            .max_h(px(152.));
        col()
            .id("composer-drop")
            .group("composer-drop")
            .drag_over::<DraggedWorkspacePath>(move |d, _, _, _| {
                d.border(px(1.5)).border_color(rgb(accent))
            })
            .on_drop(cx.listener(Self::drop_reference))
            .debug_selector(|| "assistant-composer".into())
            .relative()
            .flex_shrink_0()
            .min_h(px(72.))
            .max_h(px(200.))
            .p(px(CARD_PADDING))
            .gap(px(GAP))
            .rounded(px(ISLAND_RADIUS))
            .border_1()
            .border_color(rgb(self.theme.mode().surfaces().popup_border))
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
            .when_some(self.assistant.completion.as_ref(), |d, list| {
                d.child(
                    deferred(
                        typeditor_theme::tokens::popup_frame(self.theme.mode())
                            .absolute()
                            .left_0()
                            .bottom_full()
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
                    )
                    .with_priority(2),
                )
            })
            .child(self.composer_actions(&layout, cx))
            // Paint inside the card without changing the text's available width.
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, w, _| {
                        if focus > 0. {
                            w.paint_quad(quad(
                                bounds,
                                px(ISLAND_RADIUS),
                                transparent_black(),
                                px(2.),
                                rgb(ring).opacity(focus),
                                BorderStyle::default(),
                            ));
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
    }

    pub(super) fn can_send_or_stop(&self, cx: &App) -> bool {
        if self.assistant.chat.running() {
            return !self.assistant.chat.cancelling();
        }
        self.assistant
            .draft
            .read(cx)
            .text()
            .chunks()
            .any(|chunk| !chunk.trim().is_empty())
    }

    fn composer_actions(&self, layout: &ComposerLayout, cx: &mut Cx) -> Div {
        let attach = self.settings.label(L::AttachFile);
        let editing = !self.session.tabs.is_empty();
        let running = self.assistant.chat.running();
        let cancelling = self.assistant.chat.cancelling();
        let fallback = !running && self.send_unavailable().is_some();
        let send = if cancelling {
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
                    .cursor_pointer()
                    .hover({
                        let hover = self.theme.toolbar_hover_bg();
                        move |d| d.bg(rgb(hover))
                    })
                    .child(icon("paperclip", 16., self.ui().text_secondary))
                    .when(editing, |d| {
                        d.on_click(cx.listener(|s, e: &ClickEvent, w, cx| {
                            s.attachment_menu(e.position(), w, cx)
                        }))
                    })
                    .debug_selector(|| "attach-current".into())
                    .size(px(ICON_BUTTON))
                    .px_0()
                    .rounded(px(TAB_RADIUS))
                    .when(!editing, |d| d.opacity(0.45).cursor_default())
                    .aria_label(attach.clone())
                    .tooltip(move |w, cx| Tooltip::new(attach.clone()).build(w, cx)),
            )
            .child(self.assistant_controls(layout, cx))
            .child(spacer())
            .child(if fallback {
                self.action("copy-fallback", self.t(K::Copy), false, cx, |s, _, cx| {
                    s.copy_with_context(cx)
                })
                .debug_selector(|| "copy-fallback".into())
                .w(px(layout.send))
                .h(px(28.))
                .bg(rgb(self.ui().bg_editor))
                .px_0()
            } else {
                let enabled = self.can_send_or_stop(cx);
                self.primary_action_if(
                    "send-chat",
                    if layout.send > PRIMARY {
                        send.clone()
                    } else {
                        String::new()
                    },
                    if running { "stop" } else { "send" },
                    cx,
                    enabled.then_some(Self::send_or_stop),
                )
                .debug_selector(|| "send-chat".into())
                .h(px(28.))
                .w(px(layout.send))
                .px(px(4.))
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
            cx.notify();
        }
    }

    fn review_controls(&self, count: usize, cx: &mut Cx) -> Div {
        row()
            .flex_wrap()
            .gap_1()
            .child(icon("diff", 16., self.ui().text_secondary))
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

    fn ambient_strip(&self) -> Stateful<Div> {
        let cycle = self.motion.ai_ambient;
        let text = self.settings.label(if self.assistant.chat.cancelling() {
            L::Stopping
        } else if self.assistant.chat.running() {
            L::Streaming
        } else {
            L::CheckingHarness
        });
        let count = text.chars().count().max(1) as f32;
        let fg = self.theme.link();
        row()
            .id("assistant-busy")
            .debug_selector(|| "assistant-busy".into())
            .gap(px(3.))
            .h(px(22.))
            .aria_label(text.clone())
            .child(icon("assistant", 16., fg).opacity(cycle.pulse()))
            .child(
                row()
                    .min_w_0()
                    .overflow_hidden()
                    .text_size(px(12.))
                    .children(text.chars().enumerate().map(|(i, c)| {
                        let glow = cycle.shimmer_band((i as f32 + 0.5) / count);
                        div()
                            .text_color(
                                rgb(self.ui().text_secondary).blend(rgb(fg).opacity(0.18 * glow)),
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

    fn assistant_header(&self, width: f32, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let new_chat = self.t(K::NewChat);
        row()
            .gap(px(4.))
            .h(px(METRICS.toolbar_height))
            .flex_shrink_0()
            .child(icon("assistant", 16., ui.text_primary))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(self.settings.label(L::Assistant)),
            )
            .child(self.assistant_status())
            .child(spacer())
            .when(self.motion.ai_copy_badge.value() > 0., |d| {
                d.child(
                    row()
                        .debug_selector(|| "copy-confirmed".into())
                        .opacity(self.motion.ai_copy_badge.value())
                        .child(icon("check", 14., ui.diagnostic_success))
                        .when(width > 440., |d| d.child(self.settings.label(L::Copied))),
                )
            })
            .child(
                self.icon_action(
                    "new-chat",
                    "plus",
                    if width > 350. {
                        new_chat.clone()
                    } else {
                        String::new()
                    },
                    false,
                    cx,
                    Self::new_chat,
                )
                .when(width <= 350., |d| d.size(px(24.)).px_0())
                .when(self.assistant.chat.running(), |d| {
                    d.opacity(0.5).cursor_default()
                })
                .debug_selector(|| "new-chat".into())
                .aria_label(new_chat.clone())
                .tooltip(move |w, cx| Tooltip::new(new_chat.clone()).build(w, cx)),
            )
            .child(
                self.icon_action("close-assistant", "x", "", false, cx, |s, w, cx| {
                    s.menu_command(&Assistant, w, cx)
                })
                .size(px(24.))
                .px_0()
                .aria_label(self.t(K::Close)),
            )
    }

    fn assistant_thread(&self, cx: &mut Cx) -> Stateful<Div> {
        let count = self.motion.review_count;
        col()
            .id("assistant-thread")
            .track_scroll(&self.assistant.chat.scroll)
            .debug_selector(|| "assistant-thread".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                col()
                    .flex_shrink_0()
                    .gap_2()
                    .child(self.conversation(cx))
                    .when(count > 0, |d| {
                        d.child(surface::interactive(
                            self.review_controls(count, cx)
                                .relative()
                                .opacity(self.motion.ai_diff_review.value())
                                .top(px(motion::offset(
                                    typeditor_theme::contracts::MotionKind::Popover,
                                    self.motion.ai_diff_review,
                                ))),
                            self.motion.ai_diff_review.target() > 0.,
                        ))
                    }),
            )
    }
    pub(super) fn assistant_slot(&self, width: f32, slot: f32, cx: &mut Cx) -> Div {
        col()
            .debug_selector(|| "assistant-dock".into())
            .w(px(slot))
            .h_full()
            .flex_shrink_0()
            .when(slot < width + self.layout.grid.gap, |d| d.overflow_hidden())
            .child(surface::interactive(
                self.assistant(width, cx),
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
                    .px(px(PANEL_INSET))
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
            .when(
                self.settings.detecting() || self.assistant.chat.running(),
                |d| d.child(self.ambient_strip().mx(px(PANEL_INSET)).flex_shrink_0()),
            )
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
                            .gap_1()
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
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn actions_fit_all_composer_widths() {
    assert_eq!(ComposerLayout::MIN_WIDTH, 206.);
    for w in 206..=1600 {
        let a = ComposerLayout::new(w as f32, (true, true));
        let used = a.model
            + a.effort
            + a.fast
            + a.send
            + ICON_BUTTON
            + GAP * 5.
            + 2. * (CARD_PADDING + 1.);
        assert!(used <= w as f32);
        assert!(a.fast == ICON_BUTTON || a.effort > MENU_BUTTON);
        assert!(a.effort == MENU_BUTTON || a.send > PRIMARY);
        assert!(a.send == PRIMARY || a.model > MENU_BUTTON);
    }
}
