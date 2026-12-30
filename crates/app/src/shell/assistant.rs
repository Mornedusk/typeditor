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
        Self {
            origin,
            open: false,
            refused: false,
            references: Vec::new(),
            draft: cx.new(|cx| gpui_component::input::TextareaState::new(w, cx).auto_grow(1, 8)),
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
            self.assistant.references.push(reference);
        }
        self.assistant.refused = excluded;
        self.assistant.open = true;
        cx.notify()
    }
    fn context_chips(&self, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let plan = self.context_plan(cx, true);
        let warning = match plan.exclusion {
            Some(Exclusion::PinsOverBudget) => Some(L::PinsOverBudget),
            Some(Exclusion::Candidate) => Some(L::ExcludedContext),
            None => self.assistant.refused.then_some(L::ExcludedContext),
        };
        row()
            .flex_wrap()
            .gap_1()
            .children(plan.pinned.iter().enumerate().map(|(i, r)| {
                self.action(("context", i), "", false, cx, move |s, _, cx| {
                    if i < s.assistant.references.len() {
                        s.assistant.references.remove(i);
                        s.assistant.refused = false;
                        cx.notify()
                    }
                })
                .debug_selector(move || format!("context-pin-{i}"))
                .aria_label(self.settings.label(L::RemoveContext))
                .h(px(18.))
                .rounded(px(ROW_RADIUS))
                .px(px(5.))
                .text_size(px(12.))
                .line_height(px(18.))
                .gap_1()
                .bg(rgb(ui.bg_elevated))
                .child(
                    div()
                        .max_w(px(140.))
                        .truncate()
                        .child(format!("@{}", name(&r.item.file))),
                )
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
        let focus = self.assistant.draft.focus_handle(cx);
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
                        if focus.is_focused(w) {
                            w.paint_quad(quad(
                                bounds,
                                px(ISLAND_RADIUS),
                                transparent_black(),
                                px(2.),
                                rgb(ring),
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
                    |s, _, cx| s.preview_draft(cx),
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

    fn preview_draft(&mut self, cx: &mut Cx) {
        let Some(editor) = self.editor() else { return };
        if editor.read(cx).inline_diff_count() > 0 {
            return;
        }
        let inserted = self.assistant.draft.read(cx).value().to_string();
        if inserted.is_empty() {
            return;
        }
        editor.update(cx, |e, cx| {
            let v = e.selection();
            let replace_utf8 = v.anchor_utf8.min(v.head_utf8)..v.anchor_utf8.max(v.head_utf8);
            e.set_inline_diff(
                vec![typeditor_editor::view::InlineDiffHunk {
                    id: 1,
                    replace_utf8,
                    inserted,
                }],
                cx,
            )
        });
        cx.notify()
    }

    fn copy_with_context(&self, cx: &mut Cx) {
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
            cx.write_to_clipboard(ClipboardItem::new_string(text))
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

    fn assistant_thread(&self, cx: &mut Cx) -> Stateful<Div> {
        let count = self.editor().map_or(0, |e| e.read(cx).inline_diff_count());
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
                    .when(count > 0, |d| d.child(self.review_controls(count, cx)))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(self.ui().text_secondary))
                            .child(self.settings.label(L::AssistantHint)),
                    )
                    .child(self.assistant_status())
                    .child(self.context_chips(cx)),
            )
    }
    pub(super) fn assistant(&self, width: f32, cx: &mut Cx) -> Div {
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
            .child(self.composer(width - ISLAND_GAP - 2. * PANEL_INSET, cx));
        col()
            .relative()
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .py(px(FRAME_INSET_Y))
            .pr(px(ISLAND_GAP))
            .child(super::surface::island(self.theme, panel))
            .child(
                ResizableEdge::new("assistant-resize", Axis::X, 260., 620.)
                    .reversed()
                    .reset(340.)
                    .handle(self.theme, width, cx, |s, value| {
                        s.settings.assistant_width = value;
                        s.layout.width_dirty = true;
                    })
                    .top_0()
                    .left(px(-4.)),
            )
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
