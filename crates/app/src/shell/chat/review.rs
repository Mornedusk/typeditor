//! Freeze a selection before a focus transfer. Comment IDs also fence edits
//! made between queuing a prompt and the server acknowledging the turn.
use super::*;
use gpui_component::input::{InlineToken, Textarea, TextareaState};
use typeditor_ai::QuoteRole;
#[derive(Clone)]
pub(in crate::shell) struct Excerpt {
    pub anchor: QuoteAnchor,
    at: Point<Pixels>,
}
impl Excerpt {
    pub(super) fn reply(turn_index: usize, excerpt: String, at: Point<Pixels>) -> Self {
        Self {
            anchor: QuoteAnchor {
                turn_index,
                role: QuoteRole::Assistant,
                excerpt,
                comment: None,
            },
            at,
        }
    }
}
#[derive(Clone)]
pub(in crate::shell) struct CommentEditor {
    excerpt: Excerpt,
    id: Option<u64>,
    draft: Entity<TextareaState>,
}
#[derive(Clone)]
pub(in crate::shell) struct Comment {
    pub id: u64,
    pub anchor: QuoteAnchor,
}
#[derive(Default)]
pub(in crate::shell) struct Review {
    pub selection: Option<Excerpt>,
    pub editor: Option<CommentEditor>,
    pub comments: Arc<Vec<Comment>>,
    pub expanded: bool,
    pub quotes: Vec<QuoteAnchor>,
    serial: u64,
}
fn first_paragraph(reply: &str) -> String {
    reply
        .trim()
        .lines()
        .take_while(|l| !l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}
fn quote_preview(excerpt: &str) -> String {
    use unicode_segmentation::UnicodeSegmentation;
    let mut preview = String::from("❝ ");
    let mut parts = excerpt.graphemes(true);
    for part in parts.by_ref().take(64) {
        if part.chars().all(char::is_whitespace) {
            preview.push(' ')
        } else {
            preview.push_str(part)
        }
    }
    if parts.next().is_some() {
        preview.push('…')
    }
    preview
}
impl Workbench {
    pub(super) fn full_quote_action(&self, i: usize, cx: &mut Cx) -> Stateful<Div> {
        let generation = self.live.generation;
        let label = if self.settings.english {
            "Quote all"
        } else {
            "引用全文"
        };
        self.action(("quote-full", i), label, false, cx, move |s, w, cx| {
            if generation == s.live.generation
                && let Some(m) = s.assistant.chat.messages.get(i)
            {
                let x = Excerpt::reply(i, m.text.display().to_string(), w.mouse_position());
                s.annotate(x, false, None, w, cx);
            }
        })
        .h(px(22.))
        .px_1()
        .debug_selector(move || format!("quote-full-{i}"))
    }
    pub(super) fn reply_action(&self, i: usize, comment: bool, cx: &mut Cx) -> Stateful<Div> {
        let (id, key) = if comment {
            ("comment", K::AddComment)
        } else {
            ("quote", K::QuoteReply)
        };
        let generation = self.live.generation;
        let selected = self
            .assistant
            .review
            .selection
            .clone()
            .filter(|s| s.anchor.turn_index == i);
        self.icon_action((id, i), id, self.t(key), false, cx, move |s, w, cx| {
            if generation != s.live.generation {
                return;
            }
            let Some(m) = s.assistant.chat.messages.get(i) else {
                return;
            };
            let excerpt = selected.clone().unwrap_or_else(|| {
                Excerpt::reply(i, first_paragraph(&m.text.display()), w.mouse_position())
            });
            s.annotate(excerpt, comment, None, w, cx)
        })
        .h(px(22.))
        .px_1()
        .debug_selector(move || format!("{id}-{i}"))
        .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
    }
    fn annotate(
        &mut self,
        x: Excerpt,
        comment: bool,
        id: Option<u64>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.assistant.review.selection = None;
        if comment {
            let draft = cx.new(|cx| TextareaState::new(w, cx).auto_grow(1, 5));
            if let Some(t) = &x.anchor.comment {
                draft.update(cx, |d, cx| d.set_value(t.clone(), w, cx))
            }
            w.focus(&draft.focus_handle(cx), cx);
            self.assistant.review.editor = Some(CommentEditor {
                excerpt: x,
                id,
                draft,
            });
        } else {
            let key = format!("quote:{}", self.assistant.review.quotes.len());
            let label = quote_preview(&x.anchor.excerpt);
            let token = InlineToken::new(
                self.assistant.token_id(key),
                format!("[{}]", x.anchor.turn_index + 1),
            )
            .with_label(label);
            if self
                .assistant
                .draft
                .update(cx, |d, cx| d.replace_with_token(token, w, cx))
                .is_ok()
            {
                self.assistant.review.quotes.push(x.anchor);
                w.focus(&self.assistant.draft.focus_handle(cx), cx)
            }
        }
        cx.notify()
    }
    pub(in crate::shell) fn review_key(
        &mut self,
        key: &str,
        mods: Modifiers,
        w: &mut Window,
        cx: &mut Cx,
    ) -> bool {
        let review = &mut self.assistant.review;
        let Some(ed) = review.editor.as_ref() else {
            return key == "escape"
                && review.selection.take().is_some_and(|_| {
                    cx.notify();
                    true
                });
        };
        if !ed.draft.focus_handle(cx).is_focused(w)
            || ed.draft.read(cx).is_composing()
            || mods != Modifiers::default()
        {
            return false;
        }
        match key {
            "escape" => review.editor = None,
            "enter" => self.save_comment(w, cx),
            _ => return false,
        }
        cx.notify();
        true
    }
    fn save_comment(&mut self, w: &mut Window, cx: &mut Cx) {
        let review = &mut self.assistant.review;
        let Some(ed) = review.editor.as_ref() else {
            return;
        };
        let text = ed.draft.read(cx).value();
        if text.trim().is_empty() {
            return;
        }
        let mut anchor = ed.excerpt.anchor.clone();
        anchor.comment = Some(text.trim().to_owned());
        review.serial += 1;
        let comment = Comment {
            id: review.serial,
            anchor,
        };
        let comments = Arc::make_mut(&mut review.comments);
        if let Some(r) = comments.iter_mut().find(|c| Some(c.id) == ed.id) {
            *r = comment
        } else {
            comments.push(comment)
        }
        review.expanded = true;
        review.editor = None;
        w.focus(&self.assistant.draft.focus_handle(cx), cx);
        cx.notify()
    }
    pub(in crate::shell) fn review_overlays(&self, w: &Window, cx: &mut Cx) -> Vec<AnyElement> {
        let mut out = self.token_exits();
        let frame = |p: Point<Pixels>, width: f32, height: f32, track| {
            let size = w.viewport_size();
            let right = (f32::from(size.width) - 18.).max(6.);
            let left = (right - self.layout.grid.assistant_width + 24.).clamp(6., right);
            let width = width.min(right - left);
            let x = (f32::from(p.x) - width * 0.5).clamp(left, (right - width).max(left));
            let above = f32::from(p.y) - height - 6.;
            let y = if above >= 46. {
                above
            } else {
                (f32::from(p.y) + 6.).min((f32::from(size.height) - height - 6.).max(6.))
            };
            surface::popover(self.theme, track, surface::PopoverOrigin::AnchoredTop(y))
                .w(px(width))
                .left(px(x))
                .rounded(px(8.))
        };
        let review = &self.assistant.review;
        if let Some(x) = self.motion.selection.visible() {
            let generation = self.live.generation;
            let button = |id: &'static str, glyph: &'static str, key| {
                let frozen = x.clone();
                let label = self.t(key);
                let apply = move |s: &mut Workbench, w: &mut Window, cx: &mut Cx| {
                    if generation != s.live.generation {
                        return;
                    }
                    if key == K::Copy {
                        copy_verified(&frozen.anchor.excerpt, cx);
                    } else {
                        s.annotate(frozen.clone(), key == K::AddComment, None, w, cx)
                    }
                };
                row()
                    .id(id)
                    .debug_selector(move || id.into())
                    .h(px(20.))
                    .justify_center()
                    .px_1()
                    .role(Role::Button)
                    .rounded(px(4.))
                    .tab_index(0)
                    .aria_label(label.clone())
                    .gap_1()
                    .cursor_pointer()
                    .hover({
                        let hover = self.theme.toolbar_hover_bg();
                        move |d| d.bg(rgb(hover))
                    })
                    .child(chrome::icon(glyph, 13., self.ui().text_secondary))
                    .child(label)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener({
                            let apply = apply.clone();
                            move |s, _, w, cx| {
                                w.prevent_default();
                                cx.stop_propagation();
                                apply(s, w, cx)
                            }
                        }),
                    )
                    .on_key_down(cx.listener(move |s, e: &KeyDownEvent, w, cx| {
                        if matches!(e.keystroke.key.as_str(), "enter" | "space") {
                            cx.stop_propagation();
                            apply(s, w, cx)
                        }
                    }))
            };
            let bar = frame(
                x.at,
                if self.settings.english { 286. } else { 216. },
                28.,
                self.motion.selection.track,
            )
            .id("selection-actions")
            .occlude()
            .h(px(28.))
            .text_size(px(12.))
            .debug_selector(|| "quote-selection".into())
            .child(
                row()
                    .size_full()
                    .justify_center()
                    .child(button("selection-quote", "quote", K::QuoteReply))
                    .child(button("selection-comment", "comment", K::AddComment))
                    .child(button("selection-copy", "copy", K::Copy)),
            );
            out.push(surface::interactive(bar, review.selection.is_some()));
        }
        if let Some(ed) = self.motion.comment.visible() {
            let card = frame(ed.excerpt.at, 360., 180., self.motion.comment.track)
                .flex()
                .flex_col()
                .rounded(px(6.))
                .p(px(8.))
                .bg(rgb(self.ui().bg_canvas))
                .border_color(rgb(self.ui().border_subtle))
                .debug_selector(|| "comment-entry".into())
                .child(div().truncate().child(ed.excerpt.anchor.excerpt.clone()))
                .child(
                    Textarea::new(&ed.draft)
                        .text_size(px(13.))
                        .line_height(px(20.))
                        .min_h(px(30.))
                        .max_h(px(110.)),
                )
                .child(
                    row()
                        .child(self.action(
                            "submit-comment",
                            self.t(K::AddComment),
                            true,
                            cx,
                            Self::save_comment,
                        ))
                        .child(self.action(
                            "cancel-comment",
                            self.t(K::Cancel),
                            false,
                            cx,
                            |s, _, cx| {
                                s.assistant.review.editor = None;
                                cx.notify()
                            },
                        )),
                );
            out.push(surface::interactive(card, review.editor.is_some()));
        }
        out
    }
    pub(in crate::shell) fn diff_comments(&self, cx: &mut Cx) -> Vec<AnyElement> {
        let Some(e) = self.editor() else {
            return Vec::new();
        };
        let chat = &self.assistant.chat;
        let turn_index = chat
            .review_source
            .as_ref()
            .filter(|(view, _)| view == &e.downgrade())
            .map_or_else(|| chat.messages.len().saturating_sub(1), |(_, turn)| *turn);
        let rev = e.read(cx).revision();
        let hunks = e
            .read(cx)
            .inline_diff_hunks()
            .iter()
            .map(|h| h.id)
            .collect::<Vec<_>>();
        hunks
            .into_iter()
            .enumerate()
            .map(|(i, hunk_id)| {
                let editor = e.clone();
                self.icon_action(
                    ("diff-comment", i),
                    "comment",
                    format!("{} #{}", self.t(K::AddComment), i + 1),
                    false,
                    cx,
                    move |s, w, cx| {
                        let Some(tab) = s.active().filter(|t| t.view == editor) else {
                            return;
                        };
                        let editor = editor.read(cx);
                        if editor.revision() != rev {
                            return;
                        }
                        let Some(h) = editor.inline_diff_hunks().iter().find(|h| h.id == hunk_id)
                        else {
                            return;
                        };

                        let path = tab
                            .path
                            .strip_prefix(s.assistant.origin.as_deref().unwrap_or(Path::new("")))
                            .unwrap_or(&tab.path);
                        let old = editor
                            .snapshot()
                            .try_slice(h.replace_utf8.clone())
                            .map(|t| t.to_string())
                            .unwrap_or_default();
                        let excerpt = format!(
                            "{} · {rev:?} · #{hunk_id} {:?}\n- {old}\n+ {}",
                            path.display(),
                            h.replace_utf8,
                            h.inserted
                        );
                        s.annotate(
                            Excerpt {
                                anchor: QuoteAnchor {
                                    turn_index,
                                    role: QuoteRole::Diff,
                                    excerpt,
                                    comment: None,
                                },
                                at: w.mouse_position(),
                            },
                            true,
                            None,
                            w,
                            cx,
                        );
                    },
                )
                .debug_selector(move || format!("diff-comment-{i}"))
                .into_any_element()
            })
            .collect()
    }
    pub(in crate::shell) fn review_height(&self) -> f32 {
        26. * self.motion.review_mount.value() + 98. * self.motion.review.value()
    }
    pub(in crate::shell) fn pending_review(&self, cx: &mut Cx) -> Div {
        let review = &self.assistant.review;
        let comments = &self.motion.pending_comments;
        let label = format!(
            "{} {}",
            comments.len(),
            self.settings.label(L::PendingReview)
        );
        col()
            .debug_selector(|| "pending-review".into())
            .opacity(self.motion.review_mount.value())
            .flex_shrink_0()
            .h(px(self.review_height()))
            .overflow_hidden()
            .child(
                row()
                    .h(px(26.))
                    .flex_shrink_0()
                    .child(
                        self.icon_action(
                            "review-toggle",
                            if review.expanded {
                                "chevron-down"
                            } else {
                                "chevron-right"
                            },
                            label,
                            false,
                            cx,
                            |s, _, cx| {
                                s.assistant.review.expanded ^= true;
                                cx.notify()
                            },
                        )
                        .flex_shrink(1.)
                        .min_w_0(),
                    )
                    .child(spacer())
                    .child(
                        self.action(
                            "submit-review",
                            self.t(K::SubmitComments),
                            false,
                            cx,
                            |s, w, cx| s.submit_prompt(true, w, cx),
                        )
                        .debug_selector(|| "submit-review".into()),
                    ),
            )
            .when(self.motion.review.mounted(), |d| {
                d.child(col().id("comments").overflow_y_scroll().children(
                    comments.iter().enumerate().map(|(i, r)| {
                        let id = r.id;
                        let ui = self.ui();
                        row()
                            .gap_1()
                            .px(px(8.))
                            .py(px(6.))
                            .rounded(px(6.))
                            .bg(rgb(ui.bg_canvas))
                            .flex_shrink_0()
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .truncate()
                                            .border_l(px(3.))
                                            .border_color(rgb(ui.accent_brand))
                                            .pl_1()
                                            .text_xs()
                                            .text_color(rgb(ui.text_secondary))
                                            .child(r.anchor.excerpt.clone()),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .child(r.anchor.comment.clone().unwrap_or_default()),
                                    ),
                            )
                            .child(
                                self.icon_action(
                                    ("edit-comment", i),
                                    "editor",
                                    "",
                                    false,
                                    cx,
                                    move |s, w, cx| {
                                        if let Some(r) =
                                            s.assistant.review.comments.iter().find(|r| r.id == id)
                                        {
                                            s.annotate(
                                                Excerpt {
                                                    anchor: r.anchor.clone(),
                                                    at: w.mouse_position(),
                                                },
                                                true,
                                                Some(id),
                                                w,
                                                cx,
                                            )
                                        }
                                    },
                                )
                                .size(px(20.))
                                .p_0()
                                .aria_label(self.settings.label(L::MenuEdit)),
                            )
                            .child(
                                self.icon_action(
                                    ("delete-comment", i),
                                    "x",
                                    "",
                                    false,
                                    cx,
                                    move |s, _, cx| {
                                        let review = &mut s.assistant.review;
                                        Arc::make_mut(&mut review.comments).retain(|r| r.id != id);
                                        review.expanded = !review.comments.is_empty();
                                        cx.notify()
                                    },
                                )
                                .size(px(20.))
                                .p_0()
                                .aria_label(self.t(K::HarnessDelete)),
                            )
                    }),
                ))
            })
    }
}
