//! Freeze a selection before a focus transfer. Comment IDs also fence edits
//! made between queuing a prompt and the server acknowledging the turn.
use super::*;
use gpui_component::input::{InlineToken, Textarea, TextareaState};
use typeditor_ai::QuoteRole;
#[derive(Clone)]
pub(in crate::shell) struct Excerpt {
    pub anchor: QuoteAnchor,
    at: Point<Pixels>,
    rows: Option<(Point<Pixels>, Point<Pixels>)>,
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
            rows: None,
        }
    }
    pub(super) fn locate(&mut self, start: Option<Point<Pixels>>, item: Option<Bounds<Pixels>>) {
        if let Some(b) = item {
            self.rows = Some((start.unwrap_or(self.at) - b.origin, self.at - b.origin));
        }
    }
}
#[derive(Clone)]
pub(in crate::shell) struct CommentEditor {
    excerpt: Excerpt,
    id: Option<u64>,
    restore: Option<WeakFocusHandle>,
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
    pub(super) drag_start: Option<(usize, Point<Pixels>)>,
    pub editor: Option<CommentEditor>,
    pub comments: Arc<Vec<Comment>>,
    pub expanded: bool,
    pub quotes: HashMap<u64, QuoteAnchor>,
    pub(super) serial: u64,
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
    pub(in crate::shell) fn begin_ai_diff_comment(
        &mut self,
        turn_index: usize,
        excerpt: String,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if self.assistant.review.editor.is_some() || self.assistant.draft.read(cx).is_composing() {
            return;
        }
        if !self.assistant.open {
            self.menu_command(&title::MenuCommand::Assistant, w, cx);
        }
        self.annotate(
            Excerpt {
                anchor: QuoteAnchor {
                    turn_index,
                    role: QuoteRole::Diff,
                    excerpt,
                    comment: None,
                },
                at: w.mouse_position(),
                rows: None,
            },
            true,
            None,
            w,
            cx,
        );
    }

    pub(super) fn footer_actions(&self, i: usize, cx: &mut Cx) -> [Stateful<Div>; 3] {
        let generation = self.live.generation;
        let selected = self
            .assistant
            .review
            .selection
            .clone()
            .filter(|s| s.anchor.turn_index == i);

        [
            ("quote", "quote", self.t(K::QuoteReply)),
            ("quote-full", "document", self.t(K::QuoteAll)),
            ("comment", "comment", self.t(K::AddComment)),
        ]
        .map(|(id, glyph, label)| {
            let selected = selected.clone();
            self.icon_button((id, i), glyph, label, false, cx, move |s, w, cx| {
                if generation != s.live.generation {
                    return;
                }
                let Some(m) = s.assistant.chat.messages.get(i) else {
                    return;
                };
                let excerpt = if id == "quote-full" {
                    Excerpt::reply(i, m.text.display().to_string(), w.mouse_position())
                } else {
                    selected.clone().unwrap_or_else(|| {
                        Excerpt::reply(i, first_paragraph(&m.text.display()), w.mouse_position())
                    })
                };
                s.annotate(excerpt, id == "comment", None, w, cx)
            })
            .debug_selector(move || format!("{id}-{i}"))
        })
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
            cx.observe(&draft, |s, _, cx| s.notify_assistant(cx))
                .detach();
            let restore = w.focused(cx).map(|f| f.downgrade());
            w.focus(&draft.focus_handle(cx), cx);
            self.assistant.review.editor = Some(CommentEditor {
                excerpt: x,
                restore,
                id,
                draft,
            });
        } else {
            let id = self.assistant.token_serial;
            let key = format!("quote:{id}");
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
                self.assistant.review.quotes.insert(id, x.anchor);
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
            "escape" => self.cancel_comment(w, cx),
            "enter" => self.save_comment(w, cx),
            _ => return false,
        }
        cx.notify();
        true
    }
    fn cancel_comment(&mut self, w: &mut Window, cx: &mut Cx) {
        let focus = self
            .assistant
            .review
            .editor
            .take()
            .and_then(|ed| ed.restore?.upgrade())
            .filter(|f| f.is_rendered(w))
            .unwrap_or_else(|| self.assistant.draft.focus_handle(cx));
        w.focus(&focus, cx);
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
        let mut out = Vec::new();
        let review = &self.assistant.review;
        let scroll = &self.assistant.chat.scroll;
        let mut bounds = scroll.viewport_bounds();
        bounds.size.width -= px(typeditor_theme::contracts::SCROLLBAR_TRACK_WIDTH);
        let area = |x: &Excerpt| {
            let row =
                |p: Point<Pixels>| Bounds::new(point(p.x, p.y - px(10.5)), size(px(1.), px(21.)));
            if let Some((a, b)) = x.rows {
                let item = scroll.bounds_for_item(x.anchor.turn_index)?;
                let (a, b) = if a.y < b.y { (a, b) } else { (b, a) };
                let mut first = row(item.origin + a);
                let last = row(item.origin + b);
                if last.bottom() < bounds.top() || first.top() > bounds.bottom() {
                    return None;
                }
                if (a.y - b.y).abs() < px(10.) {
                    first.origin.x = item.left() + (a.x + b.x) * 0.5;
                }
                Some(surface::AnchorArea {
                    first,
                    last,
                    bounds,
                })
            } else {
                Some(surface::AnchorArea {
                    first: row(x.at),
                    last: row(x.at),
                    bounds,
                })
            }
        };
        if let Some(x) = self.motion.selection.visible()
            && let Some(area) = area(x)
        {
            let generation = self.live.generation;
            let button = |id, glyph, key| {
                let frozen = x.clone();
                surface::ToolbarAction::new(id, glyph, self.t(key), move |s, w, cx| {
                    if generation != s.live.generation {
                        return;
                    }
                    if key == K::Copy {
                        copy_verified(&frozen.anchor.excerpt, cx);
                    } else {
                        s.annotate(frozen.clone(), key == K::AddComment, None, w, cx)
                    }
                })
            };
            out.push(self.floating_toolbar(
                "quote-selection",
                area,
                self.motion.selection.track,
                vec![
                    button("selection-quote", "quote", K::QuoteReply),
                    button("selection-comment", "comment", K::AddComment),
                    button("selection-copy", "copy", K::Copy),
                ],
                w,
                cx,
            ));
        }
        if let Some(ed) = self.motion.comment.visible() {
            let area = area(&ed.excerpt)
                .unwrap_or_else(|| {
                    let row = Bounds::new(ed.excerpt.at, Default::default());
                    surface::AnchorArea {
                        first: row,
                        last: row,
                        bounds,
                    }
                })
                .inset(w);
            let ui = self.ui();
            let track = self.motion.comment.track;
            let width = area.bounds.size.width.min(px(360.)).max(px(0.));
            // Reserve the focus ring, input padding and the entire action row
            // before allocating complete lines to the scrolling textarea.
            let height = area.bounds.size.height;
            let gap = px(8.);
            let cancel_label = self.t(K::Cancel);
            let submit_label = self.t(K::AddComment);
            let labels = surface::advance(w, &cancel_label, 12.)
                + surface::advance(w, &submit_label, 12.)
                + px(2. * (16. + 6.));
            let pad_x = px(10.);
            let inner = width - (pad_x + px(1.)) * 2.;
            let button_pad = ((inner - gap - labels) / 4.).floor().clamp(px(4.), px(12.));
            let wraps = labels + button_pad * 4. + gap > inner;
            let button_height = px(28.);
            let actions_h = if wraps {
                button_height * 2. + gap
            } else {
                button_height
            };
            let line = px(20.);
            let input_pad = px(6.);
            let focus_width = px(METRICS.focus_ring_width);
            let input_chrome = (input_pad + focus_width) * 2.;
            let fixed = actions_h + input_chrome + gap * 2. + px(2.);
            let room = height - fixed - line;
            let excerpt_line = px(18.);
            let excerpt_lines = if room >= excerpt_line * 2. + pad_x * 2. {
                2
            } else {
                1
            };
            let excerpt_h = excerpt_line * excerpt_lines as f32;
            let pad_y = ((room - excerpt_h) * 0.5).floor().clamp(px(0.), px(10.));
            let available = height - fixed - pad_y * 2. - excerpt_h;
            let max_input = line * (available / line).floor().clamp(1., 5.);
            let can_send = !ed.draft.read(cx).value().trim().is_empty();
            let cancel = self
                .outlined_action("cancel-comment", Some("x"), cancel_label, cx, |s, w, cx| {
                    s.cancel_comment(w, cx);
                    cx.notify();
                })
                .debug_selector(|| "cancel-comment".into())
                .h(button_height)
                .px(button_pad - px(1.))
                .bg(rgb(ui.bg_elevated));
            let submit = self
                .primary_action(
                    "submit-comment",
                    submit_label,
                    "comment",
                    cx,
                    Self::save_comment,
                )
                .debug_selector(|| "submit-comment".into())
                .h(button_height)
                .px(button_pad - focus_width)
                .when(!can_send, |d| d.opacity(0.45).cursor_default());
            let focused = ed.draft.focus_handle(cx).is_focused(w);
            let card = typeditor_theme::tokens::popup_frame(self.theme.mode())
                .id("comment-entry")
                .debug_selector(|| "comment-entry".into())
                .occlude()
                .flex()
                .flex_col()
                .gap(gap)
                .px(pad_x)
                .py(pad_y)
                .max_h(height.max(px(0.)))
                .overflow_hidden()
                .w(width)
                .bg(rgb(ui.bg_canvas))
                .opacity(track.value())
                .text_size(px(12.))
                .line_height(px(18.))
                .child(
                    div()
                        .debug_selector(|| "comment-excerpt".into())
                        .line_clamp(excerpt_lines)
                        .max_h(excerpt_h)
                        .overflow_hidden()
                        .text_color(rgb(ui.text_secondary))
                        .child(ed.excerpt.anchor.excerpt.clone()),
                )
                .child(
                    div()
                        .debug_selector(|| "comment-input-ring".into())
                        .rounded(px(8.))
                        .map(|d| {
                            interactive_field_border(
                                d,
                                ed.draft.entity_id(),
                                self.theme.mode(),
                                focused,
                            )
                        })
                        .child(
                            div()
                                .rounded(px(6.))
                                .bg(rgb(ui.bg_editor))
                                .py(input_pad)
                                .px(px(6.))
                                .child(
                                    Textarea::new(&ed.draft)
                                        .appearance(false)
                                        .bordered(false)
                                        .text_size(px(13.))
                                        .line_height(line)
                                        .min_h(line)
                                        .max_h(max_input),
                                ),
                        ),
                )
                .child(
                    row()
                        .debug_selector(|| "comment-actions".into())
                        .flex_shrink_0()
                        .gap(gap)
                        .justify_end()
                        .flex_wrap()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(cancel)
                        .child(surface::interactive(submit, can_send)),
                );
            out.push(area.place(card, track, review.editor.is_some()));
        }
        out
    }
    pub(in crate::shell) fn diff_comments(&self, cx: &mut Cx) -> Vec<AnyElement> {
        let Some(e) = self.editor() else {
            return Vec::new();
        };
        let turn_index = self.assistant.chat.messages.len().saturating_sub(1);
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
                self.chat_action(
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
                                rows: None,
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
        let label = format!("{} {}", comments.len(), self.t(K::PendingReview));
        col()
            .debug_selector(|| "pending-review".into())
            .text_size(px(12.))
            .text_color(rgb(self.ui().text_secondary))
            .opacity(self.motion.review_mount.value())
            .flex_shrink_0()
            .h(px(self.review_height()))
            .overflow_hidden()
            .child(
                row()
                    .h(px(26.))
                    .flex_shrink_0()
                    .child(
                        self.chat_action(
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
                                s.notify_assistant(cx)
                            },
                        )
                        .h(px(24.))
                        .flex_shrink(1.)
                        .min_w_0(),
                    )
                    .child(spacer())
                    .child(
                        self.chat_action(
                            "submit-review",
                            "send",
                            self.t(K::SubmitComments),
                            false,
                            cx,
                            |s, w, cx| s.submit_prompt(true, w, cx),
                        )
                        .h(px(24.))
                        .debug_selector(|| "submit-review".into()),
                    ),
            )
            .when(self.motion.review.mounted(), |d| {
                d.child(surface::interactive(
                    col()
                        .id("comments")
                        .gap(px(8.))
                        .overflow_y_scroll()
                        .children(comments.iter().enumerate().map(|(i, r)| {
                            let id = r.id;
                            let ui = self.ui();
                            row()
                                .gap(px(8.))
                                .px(px(8.))
                                .py(px(6.))
                                .rounded(px(6.))
                                .bg(rgb(ui.bg_canvas))
                                .flex_shrink_0()
                                .child(
                                    col()
                                        .gap(px(4.))
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .truncate()
                                                .border_l(px(3.))
                                                .border_color(rgb(ui.accent_brand))
                                                .pl_1()
                                                .text_size(px(12.))
                                                .text_color(rgb(ui.text_secondary))
                                                .child(r.anchor.excerpt.clone()),
                                        )
                                        .child(
                                            div().truncate().child(
                                                r.anchor.comment.clone().unwrap_or_default(),
                                            ),
                                        ),
                                )
                                .child(self.icon_button(
                                    ("edit-comment", i),
                                    "editor",
                                    self.t(K::MenuEdit),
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
                                                    rows: None,
                                                },
                                                true,
                                                Some(id),
                                                w,
                                                cx,
                                            )
                                        }
                                    },
                                ))
                                .child(self.icon_button(
                                    ("delete-comment", i),
                                    "x",
                                    self.t(K::HarnessDelete),
                                    false,
                                    cx,
                                    move |s, _, cx| {
                                        let review = &mut s.assistant.review;
                                        Arc::make_mut(&mut review.comments).retain(|r| r.id != id);
                                        review.expanded = !review.comments.is_empty();
                                        s.notify_assistant(cx)
                                    },
                                ))
                        })),
                    review.expanded,
                ))
            })
    }
}
