use super::*;
use chrome::icon;
use resize::{Axis, ResizableEdge};
use settings::Label as L;
use title::MenuCommand::Assistant;
/// A captured selection stores bounded text, never a lease on an entire file.
#[derive(PartialEq, Eq)]
pub(super) struct Reference {
    selection: (FileId, FileRev, usize, usize),
    file: PathBuf,
    text: String,
}
impl Workbench {
    fn selection_reference(&self, cx: &App, implicit: bool) -> Option<Reference> {
        let tab = self.active()?;
        let v = tab.view.read(cx);
        let sel = v.selection();
        let start = sel.anchor_utf8.min(sel.head_utf8);
        let end = sel.anchor_utf8.max(sel.head_utf8);
        let (automatic, budget) = self.settings.context_options();
        if implicit && (!automatic || start == end) {
            return None;
        }
        let file = tab
            .path
            .strip_prefix(self.project.as_ref()?.root())
            .unwrap_or(&tab.path)
            .to_owned();
        let text = if end - start <= budget {
            v.snapshot().slice(start..end).to_string()
        } else {
            String::new()
        };
        Some(Reference {
            file,
            text,
            selection: (sel.file_id, sel.rev, start, end),
        })
    }
    pub(super) fn attach_reference(&mut self, cx: &mut Cx) {
        if let Some(item) = self.selection_reference(cx, false)
            && !self.references.contains(&item)
        {
            let (_, limit) = self.settings.context_options();
            if self.references.len() < 24
                && self.references.iter().map(|r| r.text.len()).sum::<usize>() + item.text.len()
                    <= limit
            {
                self.references.push(item)
            }
        }
        self.assistant_open = true;
        cx.notify()
    }
    fn composer(&self, cx: &mut Cx) -> Div {
        let ui = self.ui();
        // Do not materialize selected text on the render path.
        let auto = self.active().filter(|tab| {
            let sel = tab.view.read(cx).selection();
            let key = (
                sel.file_id,
                sel.rev,
                sel.anchor_utf8.min(sel.head_utf8),
                sel.anchor_utf8.max(sel.head_utf8),
            );
            self.settings.context_options().0
                && key.2 < key.3
                && !self.references.iter().any(|r| r.selection == key)
        });
        col()
            .flex_1()
            .min_h_0()
            .rounded(px(10.))
            .p_2()
            .bg(rgb(ui.bg_elevated))
            .child(
                row()
                    .flex_wrap()
                    .gap_1()
                    .children(self.references.iter().enumerate().map(|(i, r)| {
                        self.action(("context", i), "", false, cx, move |s, _, cx| {
                            if i < s.references.len() {
                                s.references.remove(i);
                                cx.notify()
                            }
                        })
                        .aria_label(self.settings.label(L::RemoveContext))
                        .h(px(24.))
                        .gap_1()
                        .bg(rgb(ui.bg_sidebar))
                        .child(
                            div()
                                .max_w(px(140.))
                                .truncate()
                                .child(format!("@{}", name(&r.file))),
                        )
                        .child(icon("x", 11., ui.text_secondary))
                    }))
                    .when_some(auto, |d, item| {
                        d.child(
                            div()
                                .max_w(px(150.))
                                .truncate()
                                .rounded(px(4.))
                                .bg(rgb(ui.accent_selected))
                                .px_1()
                                .child(format!("@{}", name(&item.path))),
                        )
                    })
                    .when(self.active().is_some(), |d| {
                        d.child(
                            self.action("attach-current", "", false, cx, |s, _, cx| {
                                s.attach_reference(cx)
                            })
                            .aria_label(self.settings.label(L::AttachSelection))
                            .child(icon(
                                "new-file",
                                16.,
                                ui.text_secondary,
                            )),
                        )
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(gpui_component::input::Textarea::new(&self.draft).h_full()),
            )
    }
    fn copy_with_context(&self, cx: &mut Cx) {
        let mut text = self.draft.read(cx).value().to_string();
        let (_, mut remaining) = self.settings.context_options();
        let auto = self
            .selection_reference(cx, true)
            .filter(|r| !self.references.contains(r));
        for item in self.references.iter().chain(auto.as_ref()) {
            let part = format!("\n\n@{}\n{}", item.file.display(), item.text);
            if part.len() <= remaining {
                text.push_str(&part);
                remaining -= part.len()
            }
        }
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text))
        }
    }

    fn review_controls(&self, cx: &mut Cx) -> Div {
        col().when_some(self.editor(), |d, editor| {
            let reviewing = editor.read(cx).inline_diff_count() > 0;
            if reviewing {
                d.child(
                    row()
                        .child(
                            self.action(
                                "accept-all",
                                self.t(K::AcceptHunk),
                                false,
                                cx,
                                |s, w, cx| {
                                    if let Some(e) = s.editor() {
                                        e.update(cx, |e, cx| e.accept_all_diff_hunks(w, cx));
                                        cx.notify()
                                    }
                                },
                            )
                            .debug_selector(|| "accept-all".into()),
                        )
                        .child(
                            self.action(
                                "reject-all",
                                self.t(K::RejectHunk),
                                false,
                                cx,
                                |s, _, cx| {
                                    if let Some(e) = s.editor() {
                                        e.update(cx, |e, cx| e.reject_all_diff_hunks(cx));
                                        cx.notify()
                                    }
                                },
                            )
                            .debug_selector(|| "reject-all".into()),
                        ),
                )
            } else {
                d.child(
                    self.action(
                        "preview-edit",
                        self.settings.label(L::PreviewEdit),
                        false,
                        cx,
                        |s, _, cx| {
                            let inserted = s.draft.read(cx).value().to_string();
                            if !inserted.is_empty()
                                && let Some(e) = s.editor()
                            {
                                e.update(cx, |e, cx| {
                                    let v = e.selection();
                                    let replace_utf8 = v.anchor_utf8.min(v.head_utf8)
                                        ..v.anchor_utf8.max(v.head_utf8);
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
                        },
                    )
                    .debug_selector(|| "preview-edit".into()),
                )
            }
        })
    }
    pub(super) fn assistant(&self, width: f32, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let panel = col()
            .debug_selector(|| "assistant-panel".into())
            .size_full()
            .occlude()
            .rounded(px(POPOVER_RADIUS))
            .bg(rgb(ui.bg_sidebar))
            .gap_3()
            .p_3()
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
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(ui.text_secondary))
                    .child(self.settings.label(L::AssistantHint)),
            )
            .child(self.composer(cx))
            .child(self.assistant_controls(cx))
            .child(self.review_controls(cx))
            .child(row().justify_end().child(self.primary_action(
                "copy-draft",
                self.settings.label(L::CopyDraft),
                "copy",
                cx,
                |s, _, cx| s.copy_with_context(cx),
            )));
        col()
            .relative()
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .py(px(3.))
            .pr(px(6.))
            .child(panel)
            .child(
                ResizableEdge::new("assistant-resize", Axis::X, 260., 620.)
                    .reversed()
                    .reset(340.)
                    .handle(width, cx, |s, value| {
                        s.settings.assistant_width = value;
                        s.width_dirty = true;
                    })
                    .top_0()
                    .left(px(-4.)),
            )
    }
}
