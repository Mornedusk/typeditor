use super::*;
use chrome::icon;
use resize::{Axis, ResizableEdge};
use settings::Label as L;
use title::MenuCommand::Assistant;
use typeditor_theme::contracts::{ISLAND_GAP, ISLAND_RADIUS, TAB_RADIUS};
use typeditor_theme::tokens::FRAME_INSET_Y;

const PANEL_INSET: f32 = 8.;
pub(super) const GAP: f32 = 4.;
pub(super) const ICON_BUTTON: f32 = 24.;
pub(super) const MENU_BUTTON: f32 = 36.;
const PRIMARY: f32 = 28.;
const CARD_PADDING: f32 = 6.;

/// Reserve all six hit targets first. Captions disappear in reverse order,
/// so neither locale nor a custom model name can displace the copy action.
pub(super) struct ComposerLayout {
    pub model: f32,
    pub effort: f32,
    pub fast: f32,
    preview: f32,
    copy: f32,
}
impl ComposerLayout {
    const MIN_WIDTH: f32 =
        ICON_BUTTON * 3. + MENU_BUTTON * 2. + PRIMARY + GAP * 6. + 2. * (CARD_PADDING + 1.);
    fn new(width: f32) -> Self {
        let mut spare = (width - Self::MIN_WIDTH).max(0.);
        let mut reserve = |amount| {
            spare -= amount;
            if spare >= 0. { amount } else { 0. }
        };
        let mut model = MENU_BUTTON + reserve(48.);
        let copy = PRIMARY + reserve(40.);
        let preview = ICON_BUTTON + reserve(78.);
        let effort = MENU_BUTTON + reserve(58.);
        let fast = ICON_BUTTON + reserve(76.);
        if model > MENU_BUTTON {
            let used = model
                + copy
                + preview
                + effort
                + fast
                + ICON_BUTTON
                + GAP * 6.
                + 2. * (CARD_PADDING + 1.);
            model += (width - used).clamp(0., 88.);
        }
        Self {
            model,
            effort,
            fast,
            preview,
            copy,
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
                InputEvent::Blur | InputEvent::Change if s.assistant.copied => {
                    s.assistant.copied = false;
                    cx.notify();
                }
                InputEvent::Focus | InputEvent::Blur => cx.notify(),
                _ => {}
            }
        });
        Self {
            origin,
            open: false,
            refused: false,
            trace_open: false,
            preparing: false,
            copied: false,
            _draft_events: events,
            references: Vec::new(),
            draft,
        }
    }
}

type SelectionKey = (FileId, FileRev, usize, usize);
struct Candidate {
    selection: SelectionKey,
    file: PathBuf,
}
impl Candidate {
    fn header(&self) -> String {
        format!("\n\n@{}\n", self.file.display())
    }
    fn cost(&self) -> usize {
        let (_, _, start, end) = self.selection;
        self.header().len().saturating_add(end - start)
    }
}

/// No rope leases are retained in the draft. Only admitted text is captured.
pub(super) struct Reference {
    item: Candidate,
    encoded: String,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Exclusion {
    PinsOverBudget,
    Candidate,
}
struct ContextPlan<'a> {
    pinned: &'a [Reference],
    candidate: Option<Candidate>,
    exclusion: Option<Exclusion>,
}
impl<'a> ContextPlan<'a> {
    fn build(pinned: &'a [Reference], candidate: Option<Candidate>, budget: usize) -> Self {
        // Pins are an atomic commitment. Keep every one removable even if
        // a newly reduced limit no longer admits their combined payload.
        let remaining = pinned
            .iter()
            .try_fold(budget, |left, r| left.checked_sub(r.encoded.len()));
        let Some(remaining) = remaining else {
            return Self {
                pinned,
                candidate: None,
                exclusion: Some(Exclusion::PinsOverBudget),
            };
        };
        let candidate =
            candidate.filter(|item| !pinned.iter().any(|r| r.item.selection == item.selection));
        let excluded = candidate
            .as_ref()
            .is_some_and(|item| pinned.len() >= 24 || item.cost() > remaining);
        Self {
            pinned,
            candidate: candidate.filter(|_| !excluded),
            exclusion: excluded.then_some(Exclusion::Candidate),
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
    fn candidate(&self, cx: &App, implicit: bool) -> Option<Candidate> {
        let tab = self.active()?;
        let sel = tab.view.read(cx).selection();
        let start = sel.anchor_utf8.min(sel.head_utf8);
        let end = sel.anchor_utf8.max(sel.head_utf8);
        if implicit && (!self.settings.context_options().0 || start == end) {
            return None;
        }
        let file = tab
            .path
            .strip_prefix(self.session.project.as_ref()?.root())
            .ok()?
            .to_owned();
        Some(Candidate {
            file,
            selection: (sel.file_id, sel.rev, start, end),
        })
    }
    fn context_plan(&self, cx: &App, implicit: bool) -> ContextPlan<'_> {
        ContextPlan::build(
            &self.assistant.references,
            self.candidate(cx, implicit),
            self.settings.context_options().1,
        )
    }
    fn capture(&self, item: Candidate, cx: &App) -> Option<Reference> {
        let (_, _, start, end) = item.selection;
        let mut encoded = item.header();
        encoded.push_str(
            &self
                .active()?
                .view
                .read(cx)
                .snapshot()
                .slice(start..end)
                .to_string(),
        );
        Some(Reference { item, encoded })
    }
    pub(super) fn attach_reference(&mut self, cx: &mut Cx) {
        let plan = self.context_plan(cx, false);
        let excluded = matches!(plan.exclusion, Some(Exclusion::Candidate));
        if let Some(item) = plan.candidate
            && let Some(reference) = self.capture(item, cx)
        {
            self.assistant.copied = false;
            self.assistant.references.push(reference);
            self.motion.ai_chip.snap(0.);
        }
        self.assistant.refused = excluded;
        self.assistant.open = true;
        cx.notify()
    }
    pub(super) fn has_context(&self, cx: &App) -> bool {
        !self.assistant.references.is_empty()
            || self.candidate(cx, true).is_some()
            || self.assistant.refused
    }
    fn context_chips(&self, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let plan = self.context_plan(cx, true);
        let warning = match plan.exclusion {
            Some(Exclusion::PinsOverBudget) => Some(L::PinsOverBudget),
            Some(Exclusion::Candidate) => Some(L::ExcludedContext),
            None => self.assistant.refused.then_some(L::ExcludedContext),
        };
        let opacity = self.motion.ai_chip.value();
        let dy = px(motion::offset(
            typeditor_theme::contracts::MotionKind::Popover,
            self.motion.ai_chip,
        ));
        let removed = self.motion.removed_chip.as_ref();
        let count = plan.pinned.len() + usize::from(removed.is_some());
        row()
            .flex_wrap()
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
                                s.motion.removed_chip = Some((i, name(&old.item.file)));
                                s.motion.chip_exit.snap(1.);
                                s.assistant.copied = false;
                                s.assistant.refused = false;
                                cx.notify()
                            }
                        })
                        .when(i + 1 == plan.pinned.len(), |d| {
                            d.relative().opacity(opacity).top(dy)
                        })
                        .debug_selector(move || format!("context-pin-{i}"))
                        .aria_label(self.settings.label(L::RemoveContext));
                    (frame, name(&plan.pinned[i].item.file))
                };
                frame
                    .flex_shrink_0()
                    .h(px(18.))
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
            .when_some(plan.candidate, |d, item| {
                d.child(
                    div()
                        .relative()
                        .opacity(opacity)
                        .top(dy)
                        .max_w(px(150.))
                        .truncate()
                        .rounded(px(ROW_RADIUS))
                        .h(px(18.))
                        .text_size(px(12.))
                        .line_height(px(18.))
                        .bg(rgb(self.theme.selected_bg()))
                        .text_color(rgb(self.theme.selected_fg()))
                        .px_1()
                        .child(format!("@{}", name(&item.file))),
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
            .max_h(px(152.));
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

    fn composer_actions(&self, layout: &ComposerLayout, cx: &mut Cx) -> Div {
        let attach = self.settings.label(L::AttachSelection);
        let preview = self.settings.label(L::PreviewDiff);
        let copy = self.settings.label(L::CopyDraft);
        let editing = self.editor().is_some();
        let reviewing = self
            .editor()
            .is_some_and(|e| e.read(cx).inline_diff_count() > 0);
        row()
            .debug_selector(|| "assistant-actions".into())
            .h(px(30.))
            .w_full()
            .flex_shrink_0()
            .gap(px(GAP))
            .child(
                self.icon_action("attach-current", "paperclip", "", false, cx, |s, _, cx| {
                    s.attach_reference(cx)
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
            .child(
                self.icon_action(
                    "preview-edit",
                    "diff",
                    if layout.preview > ICON_BUTTON {
                        preview.clone()
                    } else {
                        String::new()
                    },
                    false,
                    cx,
                    |s, w, cx| s.preview_draft(w, cx),
                )
                .debug_selector(|| "preview-edit".into())
                .h(px(ICON_BUTTON))
                .w(px(layout.preview))
                .px(px(4.))
                .rounded(px(TAB_RADIUS))
                .when(!editing || reviewing, |d| d.opacity(0.45).cursor_default())
                .aria_label(preview.clone())
                .tooltip(move |w, cx| Tooltip::new(preview.clone()).build(w, cx)),
            )
            .child(
                self.primary_action(
                    "copy-draft",
                    if layout.copy > PRIMARY {
                        self.t(K::Copy)
                    } else {
                        String::new()
                    },
                    "copy",
                    cx,
                    |s, _, cx| s.copy_with_context(cx),
                )
                .debug_selector(|| "copy-draft".into())
                .h(px(PRIMARY))
                .w(px(layout.copy))
                .px(px(4.))
                .rounded(px(TAB_RADIUS))
                .aria_label(copy.clone())
                .tooltip(move |w, cx| Tooltip::new(copy.clone()).build(w, cx)),
            )
    }

    fn preview_draft(&mut self, w: &Window, cx: &mut Cx) {
        let Some(editor) = self.editor() else { return };
        if self.assistant.preparing || editor.read(cx).inline_diff_count() > 0 {
            return;
        }
        let draft = self.assistant.draft.clone();
        let text = draft.read(cx).value();
        if text.is_empty() {
            return;
        }
        let selection = editor.read(cx).selection();
        let original = editor.read(cx).snapshot();
        self.assistant.preparing = true;
        cx.notify();
        work(
            w,
            cx,
            move || {
                let replace_utf8 = selection.anchor_utf8.min(selection.head_utf8)
                    ..selection.anchor_utf8.max(selection.head_utf8);
                let inserted = text.to_string();
                let changed = original.slice(replace_utf8.clone()) != inserted.as_str();
                (
                    text,
                    changed.then_some(typeditor_editor::view::InlineDiffHunk {
                        id: 1,
                        replace_utf8,
                        inserted,
                    }),
                )
            },
            move |s, (text, hunk), _, cx| {
                if s.assistant.draft != draft {
                    return;
                }
                s.assistant.preparing = false;
                cx.notify();
                if let Some(hunk) = hunk
                    && s.editor().as_ref() == Some(&editor)
                    && editor.read(cx).selection() == selection
                    && editor.read(cx).inline_diff_count() == 0
                    && draft.read(cx).value() == text
                {
                    editor.update(cx, |e, cx| e.set_inline_diff(vec![hunk], cx));
                }
            },
        );
    }

    fn copy_with_context(&mut self, cx: &mut Cx) {
        let plan = self.context_plan(cx, true);
        if matches!(plan.exclusion, Some(Exclusion::PinsOverBudget)) {
            return;
        }
        let mut text = self.assistant.draft.read(cx).value().to_string();
        for r in plan.pinned {
            text.push_str(&r.encoded);
        }
        if let Some(item) = plan.candidate
            && let Some(reference) = self.capture(item, cx)
        {
            text.push_str(&reference.encoded);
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
        let text = self.settings.label(if self.assistant.preparing {
            L::PreparingDiff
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

    fn context_trace(&self, cx: &mut Cx) -> Div {
        let progress = self.motion.ai_trace.value();
        let open = self.assistant.trace_open;
        let label = self.settings.label(L::ContextDetails);
        col()
            .child(
                self.icon_action(
                    "context-details",
                    if open {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    label,
                    false,
                    cx,
                    |s, _, cx| {
                        s.assistant.trace_open = !s.assistant.trace_open;
                        cx.notify();
                    },
                )
                .debug_selector(|| "context-details".into())
                .aria_expanded(open),
            )
            .when(progress > 0., |d| {
                let bytes = self
                    .assistant
                    .references
                    .iter()
                    .map(|r| r.encoded.len())
                    .sum::<usize>();
                d.child(
                    col()
                        .debug_selector(|| "context-trace".into())
                        .h(px(48. * progress))
                        .opacity(progress)
                        .overflow_hidden()
                        .px_2()
                        .text_size(px(12.))
                        .text_color(rgb(self.ui().text_secondary))
                        .child(self.assistant_status())
                        .child(div().truncate().child(format!(
                            "{} · {} / {}",
                            self.settings.label(L::PinnedBytes),
                            format_bytes(bytes as u64),
                            format_bytes(self.settings.context_options().1 as u64)
                        ))),
                )
            })
    }

    fn assistant_thread(&self, cx: &mut Cx) -> Stateful<Div> {
        let count = self.motion.review_count;
        col()
            .id("assistant-thread")
            .debug_selector(|| "assistant-thread".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                col()
                    .flex_shrink_0()
                    .gap_2()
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
                    })
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(self.ui().text_secondary))
                            .child(self.settings.label(L::AssistantHint)),
                    )
                    .child(self.context_chips(cx))
                    .child(self.context_trace(cx)),
            )
    }
    pub(super) fn assistant_slot(&self, width: f32, slot: f32, cx: &mut Cx) -> Div {
        col()
            .debug_selector(|| "assistant-dock".into())
            .w(px(slot))
            .h_full()
            .flex_shrink_0()
            .when(slot < width, |d| d.overflow_hidden())
            .child(surface::interactive(
                self.assistant(width, cx),
                self.motion.assistant_dock.effectively_open(),
            ))
    }
    fn assistant(&self, width: f32, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let panel = col()
            .debug_selector(|| "assistant-panel".into())
            .size_full()
            .occlude()
            .gap(px(PANEL_INSET))
            .p(px(PANEL_INSET))
            .child(
                row()
                    .gap_2()
                    .child(icon("assistant", 16., ui.text_primary))
                    .child(self.settings.label(L::Assistant))
                    .child(spacer())
                    .when(self.motion.ai_copy_badge.value() > 0., |d| {
                        let p = self.motion.ai_copy_badge.value();
                        d.child(
                            row()
                                .debug_selector(|| "copy-confirmed".into())
                                .gap_1()
                                .opacity(p)
                                .text_size(px(12.))
                                .text_color(rgb(ui.diagnostic_success))
                                .child(icon("check", 14., ui.diagnostic_success))
                                .child(self.settings.label(L::Copied)),
                        )
                    })
                    .child(
                        self.action("close-assistant", "", false, cx, |s, w, cx| {
                            s.menu_command(&Assistant, w, cx)
                        })
                        .child(icon("x", 14., ui.text_secondary))
                        .rounded(px(ROW_RADIUS))
                        .aria_label(self.t(K::Close)),
                    ),
            )
            .child(self.assistant_thread(cx))
            .when(self.settings.detecting() || self.assistant.preparing, |d| {
                d.child(self.ambient_strip().flex_shrink_0())
            })
            .child(self.composer(width - ISLAND_GAP - 2. * PANEL_INSET, cx));
        col()
            .relative()
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .py(px(FRAME_INSET_Y))
            .pr(px(ISLAND_GAP))
            .child(super::surface::island(self.theme, panel))
            .when(self.motion.assistant_dock.effectively_open(), |d| {
                d.child(
                    ResizableEdge::new("assistant-resize", Axis::X, 260., 620.)
                        .reversed()
                        .dock(resize::Dock::Assistant)
                        .reset(340.)
                        .handle(
                            self.theme,
                            self.motion.assistant_dock.value(),
                            cx,
                            |s, value, _| {
                                s.settings.assistant_width = value;
                            },
                        )
                        .top_0()
                        .left(px(-4.)),
                )
            })
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn actions_fit_all_composer_widths() {
    assert_eq!(ComposerLayout::MIN_WIDTH, 210.);
    for w in 210..=620 {
        let a = ComposerLayout::new(w as f32);
        let used = a.model
            + a.effort
            + a.fast
            + a.preview
            + a.copy
            + ICON_BUTTON
            + GAP * 6.
            + 2. * (CARD_PADDING + 1.);
        assert!(used <= w as f32);
        assert!(a.fast == ICON_BUTTON || a.effort > MENU_BUTTON);
        assert!(a.effort == MENU_BUTTON || a.preview > ICON_BUTTON);
        assert!(a.preview == ICON_BUTTON || a.copy > PRIMARY);
        assert!(a.copy == PRIMARY || a.model > MENU_BUTTON);
    }
}

#[::core::prelude::v1::test]
fn context_budget_includes_utf8_path_headers_before_capture() {
    let id = typst_syntax::Source::detached("").id();
    let candidate = || Candidate {
        file: "章节.typ".into(),
        selection: (id, FileRev(0), 0, 6),
    };
    let encoded = "\n\n@章节.typ\n标题";
    let exact = ContextPlan::build(&[], Some(candidate()), encoded.len());
    assert!(exact.candidate.is_some() && exact.exclusion.is_none());
    let over = ContextPlan::build(&[], Some(candidate()), encoded.len() - 1);
    assert!(over.candidate.is_none() && over.exclusion.is_some());
    let pinned = [Reference {
        item: candidate(),
        encoded: encoded.into(),
    }];
    let unique = ContextPlan::build(&pinned, Some(candidate()), encoded.len());
    assert_eq!(unique.pinned.len(), 1);
    assert!(unique.candidate.is_none() && unique.exclusion.is_none());
}
