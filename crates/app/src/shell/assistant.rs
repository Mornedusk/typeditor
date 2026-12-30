use super::*;
use chrome::icon;
use resize::Dock;
use settings::Label as L;
use title::MenuCommand::Assistant;
use typeditor_theme::contracts::{ISLAND_GAP, ISLAND_RADIUS, TAB_RADIUS};
use typeditor_theme::tokens::FRAME_INSET_Y;

use motion::SelectionKey;
use typeditor_ai::ChatContextItem;
const PANEL_INSET: f32 = 8.;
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
    send: f32,
}
impl ComposerLayout {
    const MIN_WIDTH: f32 =
        ICON_BUTTON * 2. + MENU_BUTTON * 2. + PRIMARY + GAP * 5. + 2. * (CARD_PADDING + 1.);
    fn new(width: f32) -> Self {
        let mut spare = (width - Self::MIN_WIDTH).max(0.);
        let mut reserve = |amount| {
            spare -= amount;
            if spare >= 0. { amount } else { 0. }
        };
        let mut model = MENU_BUTTON + reserve(48.);
        let send = PRIMARY + reserve(22.);

        let effort = MENU_BUTTON + reserve(58.);
        let fast = ICON_BUTTON + reserve(76.);
        if model > MENU_BUTTON {
            let used =
                model + send + effort + fast + ICON_BUTTON + GAP * 5. + 2. * (CARD_PADDING + 1.);
            model += (width - used).clamp(0., 88.);
        }
        Self {
            model,
            effort,
            fast,
            send,
        }
    }
}

impl AssistantState {
    pub(super) fn new(origin: Option<PathBuf>, w: &mut Window, cx: &mut Cx) -> Self {
        let draft = cx.new(|cx| gpui_component::input::TextareaState::new(w, cx).auto_grow(1, 8));
        let events = cx.subscribe(&draft, |s, entity, event: &InputEvent, cx| {
            if entity != s.assistant.draft {
                return;
            }
            match event {
                InputEvent::Change => {
                    s.assistant.refused = false;
                    s.assistant.copied = false;
                    cx.notify();
                }
                InputEvent::Blur if s.assistant.copied => {
                    s.assistant.copied = false;
                    cx.notify();
                }
                InputEvent::Focus | InputEvent::Blur => cx.notify(),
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
            draft,
        }
    }
}

/// File references deliberately carry no file contents. A selection is frozen
/// once, with the same path and one-based line range used on the wire.
pub(super) struct Reference {
    selection: Option<SelectionKey>,
    item: ChatContextItem,
}
impl Reference {
    fn path(file: PathBuf) -> Self {
        Self {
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
    fn implicit(&self, cx: &App) -> Option<SelectionKey> {
        let key = self.selection_key(cx)?;
        (self.settings.implicit_selection()
            && !self
                .assistant
                .references
                .iter()
                .any(|r| r.selection == Some(key)))
        .then_some(key)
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
            selection: Some(key),
            item: ChatContextItem {
                label: name(&path),
                path: Some(path),
                content,
                line_range: Some(lines),
            },
        })
    }
    fn pin(&mut self, reference: Reference, cx: &mut Cx) {
        self.assistant.open = true;
        let pins = &mut self.assistant.references;
        if !pins
            .iter()
            .any(|r| r.item.path == reference.item.path && r.selection == reference.selection)
        {
            pins.push(reference);
            self.assistant.copied = false;
            self.motion.ai_chip.snap(0.);
        }
        cx.notify();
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
                    self.assistant
                        .references
                        .iter()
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
            self.pin(Reference::path(file.to_owned()), cx);
            w.focus(&self.assistant.draft.focus_handle(cx), cx);
        }
    }
    fn contexts(&mut self, prompt: &str, cx: &mut Cx) -> Option<Vec<ChatContextItem>> {
        let extra = match self.implicit(cx) {
            Some(key) => Some(self.capture(key, cx)?),
            None => None,
        };
        let pins = self.assistant.references.iter().chain(extra.iter());
        if prompt.contains('\0') || pins.clone().any(|r| r.item.content.contains('\0')) {
            self.assistant.refused = true;
            cx.notify();
            return None;
        }
        Some(pins.map(|r| r.item.clone()).collect())
    }
    pub(super) fn add_to_chat(&mut self, w: &mut Window, cx: &mut Cx) {
        self.attach_reference(cx);
        if self.settings.needs_harness_detection() {
            self.detect_harnesses(false, w, cx);
        }
        w.focus(&self.assistant.draft.focus_handle(cx), cx);
    }
    pub(super) fn chat_request(
        &mut self,
        profile: &typeditor_ai::HarnessProfile,
        cx: &mut Cx,
    ) -> Option<typeditor_ai::ChatTurnRequest> {
        let prompt = self.assistant.draft.read(cx).value();
        if prompt.trim().is_empty() {
            return None;
        }
        let contexts = self.contexts(&prompt, cx)?;
        Some(typeditor_ai::ChatTurnRequest {
            prompt: prompt.to_string(),
            contexts,
            project_root: self.assistant.origin.clone()?,
            model: profile.default_model.clone(),
            effort: profile.effort,
            fast_mode: profile.fast_mode,
            session_id: self.assistant.chat.session_id(profile),
        })
    }
    pub(super) fn attach_reference(&mut self, cx: &mut Cx) {
        if let Some(key) = self.selection_key(cx) {
            if let Some(reference) = self.capture(key, cx) {
                self.pin(reference, cx);
            }
        } else if let Some(path) = self
            .active()
            .and_then(|tab| tab.path.strip_prefix(self.assistant.origin.as_ref()?).ok())
        {
            self.pin(Reference::path(path.to_owned()), cx);
        }
    }
    pub(super) fn has_context(&self, cx: &App) -> bool {
        !self.assistant.references.is_empty()
            || self.implicit(cx).is_some()
            || self.assistant.refused
    }
    fn context_chips(&self, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let pinned = &self.assistant.references;
        let implicit = self
            .implicit(cx)
            .and_then(|_| self.active())
            .map(|t| name(&t.path));
        let warning = self.assistant.refused.then_some(L::BinaryContext);
        let opacity = self.motion.ai_chip.value();
        let dy = px(motion::offset(
            typeditor_theme::contracts::MotionKind::Popover,
            self.motion.ai_chip,
        ));
        let removed = self.motion.removed_chip.as_ref();
        let count = pinned.len() + usize::from(removed.is_some());
        row()
            .h(px(24.))
            .gap_1()
            .children((0..count).map(|slot| {
                let (frame, label) = if let Some((index, label)) = removed
                    && *index == slot
                {
                    let exit = self.motion.chip_exit;
                    let frame = row()
                        .id("removed-context")
                        .debug_selector(|| "context-exit".into())
                        .relative()
                        .opacity(exit.value())
                        .top(px(motion::offset(
                            typeditor_theme::contracts::MotionKind::Popover,
                            exit,
                        )));
                    (frame, label.clone())
                } else {
                    let i = slot - usize::from(removed.is_some_and(|(index, _)| slot > *index));
                    let frame = self
                        .action(("context", i), "", false, cx, move |s, _, cx| {
                            if i < s.assistant.references.len() {
                                // Keep at most one label for paint. The captured selection
                                // leaves the clipboard plan in this same input event.
                                let old = s.assistant.references.remove(i);
                                s.motion.removed_chip = Some((i, old.item.label));
                                s.motion.chip_exit.snap(1.);
                                s.assistant.copied = false;
                                s.assistant.refused = false;
                                cx.notify()
                            }
                        })
                        .when(i + 1 == pinned.len(), |d| {
                            d.relative().opacity(opacity).top(dy)
                        })
                        .debug_selector(move || format!("context-pin-{i}"))
                        .aria_label(self.settings.label(L::RemoveContext));
                    (frame, pinned[i].item.label.clone())
                };
                frame
                    .flex_shrink_0()
                    .h(px(20.))
                    .rounded(px(ROW_RADIUS))
                    .px(px(5.))
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .gap_1()
                    .text_color(rgb(ui.text_secondary))
                    .bg(rgb(ui.bg_elevated))
                    .child(div().max_w(px(140.)).truncate().child(format!("@{label}")))
                    .child(icon("x", 11., ui.text_secondary))
            }))
            .when_some(warning, |d, label| {
                d.child(
                    div()
                        .text_color(rgb(ui.diagnostic_warning))
                        .debug_selector(|| "context-warning".into())
                        .child(self.settings.label(label)),
                )
            })
            .when_some(implicit, |d, label| {
                d.child(
                    div()
                        .relative()
                        .opacity(opacity)
                        .top(dy)
                        .max_w(px(150.))
                        .truncate()
                        .rounded(px(ROW_RADIUS))
                        .h(px(20.))
                        .text_size(px(12.))
                        .line_height(px(18.))
                        .bg(rgb(self.theme.selected_bg()))
                        .text_color(rgb(self.theme.selected_fg()))
                        .px_1()
                        .child(format!("@{label}")),
                )
            })
    }

    fn composer(&self, width: f32, cx: &mut Cx) -> Div {
        let layout = ComposerLayout::new(width);
        let focus = self.motion.ai_focus.value();
        let ring = self.theme.link();
        let editor = gpui_component::input::Textarea::new(&self.assistant.draft)
            .appearance(false)
            .bordered(false)
            .aria_label(self.settings.label(L::Assistant))
            .text_size(px(13.))
            .line_height(px(20.))
            .w_full()
            .min_h(px(24.))
            .max_h(px(
                if self.has_context(cx) || self.motion.removed_chip.is_some() {
                    124.
                } else {
                    152.
                },
            ));
        col()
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
            .when(
                self.has_context(cx) || self.motion.removed_chip.is_some(),
                |d| {
                    d.child(
                        div()
                            .id("composer-chips")
                            .debug_selector(|| "composer-chips".into())
                            .h(px(24.))
                            .flex_shrink_0()
                            .overflow_x_scroll()
                            .child(self.context_chips(cx)),
                    )
                },
            )
            .child(editor)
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
        let mut text = self.assistant.draft.read(cx).value().to_string();
        let Some(items) = self.contexts(&text, cx) else {
            return;
        };
        for item in items {
            if let Some(path) = item.path {
                text.push_str(&format!("\n\n@{}\n", path.display()));
            }
            text.push_str(&item.content);
        }
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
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
            .gap(px(3.))
            .h(px(30.))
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
            .when(slot < width + ISLAND_GAP, |d| d.overflow_hidden())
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
                    .h(px(41.))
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
            .w(px(width + ISLAND_GAP))
            .h_full()
            .flex_shrink_0()
            .py(px(FRAME_INSET_Y))
            .pr(px(ISLAND_GAP))
            .child(super::surface::island(self.theme, panel))
            .when(self.motion.assistant_dock.effectively_open(), |d| {
                d.child(self.dock_handle(Dock::Assistant, cx))
            })
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn actions_fit_all_composer_widths() {
    assert_eq!(ComposerLayout::MIN_WIDTH, 206.);
    for w in 206..=1600 {
        let a = ComposerLayout::new(w as f32);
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
