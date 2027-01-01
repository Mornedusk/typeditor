use super::*;
use typeditor_theme::contracts::{CARD_RADIUS, PANE_PADDING_X, SCROLLBAR_TRACK_WIDTH};

const REVIEW_ROW_HEIGHT: f32 = 26.;
const VISIBLE_FILE_ROWS: usize = 3;

fn review_stats(added: usize, removed: usize) -> String {
    format!("+{added} / -{removed}")
}

impl Workbench {
    pub(in crate::shell) fn ai_changes_panel(
        &self,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Option<Stateful<Div>> {
        let changes = &self.session.ai_changes;
        if changes.files.is_empty() {
            return None;
        }
        let (added, removed) = changes
            .files
            .values()
            .fold((0, 0), |(added, removed), file| {
                (added + file.added, removed + file.removed)
            });
        let files = changes.files.len();
        let count = self
            .t(if files == 1 {
                K::AiFileCountOne
            } else {
                K::AiFileCount
            })
            .replace("{count}", &files.to_string());
        let ui = self.ui();
        let expanded = !changes.collapsed;
        let label = self.t(K::AiChanges);
        let stats = review_stats(added, removed);
        let header = row()
            .h(px(REVIEW_ROW_HEIGHT))
            .flex_shrink_0()
            .gap(px(4.))
            .child(
                self.action("ai-changes-toggle", "", false, cx, |s, _, cx| {
                    s.session.ai_changes.collapsed ^= true;
                    s.notify_assistant(cx);
                })
                .icon_hint(format!("{label} · {count} · {stats}"))
                .aria_expanded(expanded)
                .tab_index(0)
                .h(px(REVIEW_ROW_HEIGHT))
                .px_1()
                .justify_start()
                .flex_1()
                .min_w_0()
                .gap(px(4.))
                .child(div().flex_shrink_0().child(chrome::icon(
                    if expanded {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    14.,
                    ui.text_secondary,
                )))
                .child(div().min_w_0().truncate().child(count)),
            )
            .child(div().flex_shrink_0().child(format!("· {stats}")))
            .child(self.ai_review_actions(None, cx));
        Some(
            col()
                .id("ai-changes-panel")
                .debug_selector(|| "ai-changes-panel".into())
                .role(Role::Group)
                .aria_label(label)
                .min_h(px(REVIEW_ROW_HEIGHT + 2.))
                .rounded(px(CARD_RADIUS))
                .border_1()
                .border_color(rgb(ui.border_subtle))
                .bg(rgb(ui.bg_canvas))
                .text_size(px(12.))
                .text_color(rgb(ui.text_secondary))
                .child(header)
                .when(expanded, |card| card.child(self.ai_changed_files(w, cx))),
        )
    }

    fn ai_changed_files(&self, w: &mut Window, cx: &mut Cx) -> Stateful<Div> {
        let len = self.session.ai_changes.files.len();
        let visible_rows = len.min(VISIBLE_FILE_ROWS);
        let scroll = w
            .use_keyed_state("ai-changes-scroll", cx, |_, _| {
                UniformListScrollHandle::new()
            })
            .read(cx)
            .clone();
        let focus = w
            .use_keyed_state("ai-changed-files-focus", cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let owner = cx.weak_entity();
        let ui = self.ui();
        let keyboard_scroll = scroll.clone();
        col()
            .id("ai-changed-files")
            .role(Role::Group)
            .aria_label(self.t(K::AiChanges))
            .aria_description(self.t(K::AiFilesNavigation))
            .track_focus(&focus)
            .tab_group()
            .tab_index(0)
            .map(|d| keyboard_focus(d, self.theme.mode()))
            .relative()
            .h(px(
                REVIEW_ROW_HEIGHT * visible_rows as f32 + 2. * METRICS.focus_ring_width
            ))
            .min_h_0()
            .on_key_down(move |event, w, cx| {
                if event.keystroke.modifiers.modified() || !keyboard_scroll.is_scrollable() {
                    return;
                }
                let first = {
                    let state = keyboard_scroll.0.borrow();
                    state
                        .deferred_scroll_to_item
                        .as_ref()
                        .map(|deferred| deferred.item_index)
                        .unwrap_or_else(|| {
                            ((-f32::from(state.base_handle.offset().y)) / REVIEW_ROW_HEIGHT)
                                .round()
                                .max(0.0) as usize
                        })
                };
                let target = match event.keystroke.key.as_str() {
                    "up" => first.saturating_sub(1),
                    "down" => first.saturating_add(1),
                    "pageup" => first.saturating_sub(visible_rows),
                    "pagedown" => first.saturating_add(visible_rows),
                    "home" => 0,
                    "end" => len.saturating_sub(1),
                    _ => return,
                };
                keyboard_scroll
                    .scroll_to_item_strict(target.min(len.saturating_sub(1)), ScrollStrategy::Top);
                w.focus(&focus, cx);
                w.refresh();
                w.prevent_default();
                cx.stop_propagation();
            })
            .child(
                uniform_list("ai-file-list", len, move |range, _, cx| {
                    owner
                        .update(cx, |s, cx| s.ai_changed_file_rows(range, cx))
                        .unwrap_or_default()
                })
                .track_scroll(&scroll)
                .pr(px(SCROLLBAR_TRACK_WIDTH))
                .min_h_0()
                .flex_1()
                .w_full(),
            )
            .child(typeditor_theme::vertical_scrollbar!(
                "ai-changes-scrollbar",
                &scroll,
                ui.text_muted
            ))
    }

    fn ai_changed_file_rows(
        &self,
        range: std::ops::Range<usize>,
        cx: &mut Cx,
    ) -> Vec<Stateful<Div>> {
        let root = self.session.project.as_ref().map(Project::root);
        let preview_available = self.diff_available(K::PreviewRedline, cx);
        self.session
            .ai_changes
            .files
            .iter()
            .enumerate()
            .skip(range.start)
            .take(range.len())
            .map(|(i, (path, file))| {
                let path: Arc<Path> = Arc::from(path.as_path());
                let relative = root
                    .and_then(|root| path.strip_prefix(root).ok())
                    .unwrap_or(&path)
                    .display()
                    .to_string();
                let stats = review_stats(file.added, file.removed);
                let count = self.ai_hunk_count(file.hunks.len());
                let hint = format!("{relative} · {count} · {stats}");
                let open_path = path.clone();
                let keep_path = path.clone();
                let revert_path = path.clone();
                let deleted = file.deleted;
                let open = if deleted && !preview_available {
                    row().id("open").aria_description(self.t(K::Disabled))
                } else {
                    self.action("open", "", false, cx, move |s, w, cx| {
                        if deleted {
                            s.preview_ai_diff(w, cx);
                        } else {
                            s.open_ai_file(open_path.to_path_buf(), w, cx);
                        }
                    })
                    .tab_index(0)
                };
                row()
                    .id(ElementId::Path(path.clone()))
                    .h(px(REVIEW_ROW_HEIGHT))
                    .flex_shrink_0()
                    .gap(px(4.))
                    .child(
                        open.debug_selector(move || format!("ai-file-{i}"))
                            .icon_hint(hint)
                            .h(px(REVIEW_ROW_HEIGHT))
                            .px_1()
                            .justify_start()
                            .flex_1()
                            .min_w_0()
                            .child(div().min_w_0().truncate().child(relative)),
                    )
                    .child(div().flex_shrink_0().child(count))
                    .child(div().flex_shrink_0().child(stats))
                    .child(
                        row()
                            .flex_shrink_0()
                            .child(
                                self.icon_button(
                                    "keep",
                                    "check",
                                    self.t(K::AiKeep),
                                    false,
                                    cx,
                                    move |s, w, cx| {
                                        s.keep_ai(Some(&keep_path), None, w, cx);
                                    },
                                )
                                .size(px(REVIEW_ROW_HEIGHT)),
                            )
                            .child(
                                self.icon_button(
                                    "revert",
                                    "rebuild",
                                    self.t(K::AiRevert),
                                    false,
                                    cx,
                                    move |s, w, cx| {
                                        s.revert_ai(Some(&revert_path), w, cx);
                                    },
                                )
                                .size(px(REVIEW_ROW_HEIGHT)),
                            )
                            .child(
                                self.icon_button(
                                    "comment",
                                    "comment",
                                    self.t(K::AiComment),
                                    false,
                                    cx,
                                    move |s, w, cx| {
                                        s.comment_ai_file(&path, w, cx);
                                    },
                                )
                                .debug_selector(move || format!("ai-comment-{i}"))
                                .size(px(REVIEW_ROW_HEIGHT)),
                            ),
                    )
            })
            .collect()
    }

    pub(in crate::shell) fn ai_review_strip(&self, cx: &mut Cx) -> Option<Stateful<Div>> {
        let tab = self.active()?;
        let file = self.session.ai_changes.files.get(&tab.path)?;
        let ui = self.ui();
        let count = self.ai_hunk_count(file.hunks.len());
        let stats = review_stats(file.added, file.removed);
        let label = format!("{} · {count} · {stats}", self.t(K::AiChanges));
        let has_applied_hunks = !tab.view.read(cx).applied_diff_hunks().is_empty();
        let mut navigate = |id, glyph, key, forward| {
            self.icon_button(id, glyph, self.t(key), false, cx, move |s, w, cx| {
                if let Some(editor) = s
                    .editor()
                    .filter(|e| !e.read(cx).applied_diff_hunks().is_empty())
                {
                    editor.update(cx, |editor, cx| {
                        editor.jump_to_next_review_hunk(forward, w, cx)
                    });
                }
            })
            .size(px(REVIEW_ROW_HEIGHT))
        };
        let navigation = row().flex_shrink_0().when(has_applied_hunks, |group| {
            group
                .child(navigate(
                    "ai-previous-hunk",
                    "chevron-up",
                    K::AiPreviousHunk,
                    false,
                ))
                .child(navigate(
                    "ai-next-hunk",
                    "chevron-down",
                    K::AiNextHunk,
                    true,
                ))
        });
        Some(
            row()
                .id("ai-review-strip")
                .debug_selector(|| "ai-review-strip".into())
                .role(Role::Group)
                .aria_label(label)
                .h(px(REVIEW_ROW_HEIGHT + 1.))
                .px(px(PANE_PADDING_X))
                .border_b_1()
                .border_color(rgb(ui.border_subtle))
                .gap(px(4.))
                .flex_shrink_0()
                .bg(rgb(ui.bg_sidebar))
                .text_size(px(12.))
                .text_color(rgb(ui.text_secondary))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(format!("{count} · {stats}")),
                )
                .child(navigation)
                .child(self.ai_review_actions(Some(&tab.path), cx)),
        )
    }

    fn ai_hunk_count(&self, count: usize) -> String {
        self.t(if count == 1 {
            K::AiHunkCountOne
        } else {
            K::AiHunkCount
        })
        .replace("{count}", &count.to_string())
    }

    fn ai_review_actions(&self, path: Option<&Path>, cx: &mut Cx) -> Div {
        let (preview, keep, revert, keep_label, revert_label) = if path.is_some() {
            (
                "ai-strip-preview-redline",
                "ai-strip-keep-all",
                "ai-strip-revert-all",
                K::AiKeepAllInFile,
                K::AiRevertAllInFile,
            )
        } else {
            (
                "ai-preview-redline",
                "ai-keep-all",
                "ai-revert-all",
                K::AiKeepAll,
                K::AiRevertAll,
            )
        };
        let path = path.map(Arc::<Path>::from);
        let keep_path = path.clone();
        let preview_label = self.t(K::PreviewRedline);
        let preview_button = if self.diff_available(K::PreviewRedline, cx) {
            self.icon_button(preview, "diff", preview_label, false, cx, |s, w, cx| {
                s.preview_ai_diff(w, cx);
            })
        } else {
            row()
                .id(preview)
                .justify_center()
                .flex_shrink_0()
                .icon_hint(preview_label)
                .aria_description(self.t(K::Disabled))
                .child(chrome::icon("diff", 14., self.ui().text_muted))
        };
        row()
            .flex_shrink_0()
            .child(
                preview_button
                    .debug_selector(move || preview.into())
                    .size(px(REVIEW_ROW_HEIGHT)),
            )
            .child(
                self.icon_button(
                    keep,
                    "check",
                    self.t(keep_label),
                    false,
                    cx,
                    move |s, w, cx| {
                        s.keep_ai(keep_path.as_deref(), None, w, cx);
                    },
                )
                .debug_selector(move || keep.into())
                .size(px(REVIEW_ROW_HEIGHT)),
            )
            .child(
                self.icon_button(
                    revert,
                    "rebuild",
                    self.t(revert_label),
                    false,
                    cx,
                    move |s, w, cx| {
                        s.revert_ai(path.as_deref(), w, cx);
                    },
                )
                .debug_selector(move || revert.into())
                .size(px(REVIEW_ROW_HEIGHT)),
            )
    }
}
