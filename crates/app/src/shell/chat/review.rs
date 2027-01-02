//! Freeze a selection before a focus transfer. Comment IDs also fence edits
//! made between queuing a prompt and the server acknowledging the turn.
use super::*;
use gpui_component::input::{InlineToken, Textarea, TextareaState};
use typeditor_ai::QuoteRole;
use typeditor_theme::ui::{Elevation, UiPopoverFrame};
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
    anchor: CommentAnchor,
    id: Option<u64>,
    restore: Option<WeakFocusHandle>,
    draft: Entity<TextareaState>,
}
#[derive(Clone)]
enum CommentAnchor {
    ChatTranscript,
    EditorHunk {
        view: WeakEntity<EditorView>,
        hunk_id: u64,
        fallback_at: Point<Pixels>,
        fallback_bounds: Bounds<Pixels>,
        _redraw: std::rc::Rc<Subscription>,
    },
}

impl CommentAnchor {
    fn editor_area(&self, cx: &App) -> Option<surface::AnchorArea> {
        let Self::EditorHunk {
            view,
            hunk_id,
            fallback_at,
            fallback_bounds,
            ..
        } = self
        else {
            return None;
        };
        let view = view.upgrade()?;
        let editor = view.read(cx);
        let (row, bounds) = editor.hunk_comment_anchor(*hunk_id).unwrap_or_else(|| {
            let mut bounds = editor.hunk_comment_viewport();
            if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
                bounds = *fallback_bounds;
            }
            let at = point(
                fallback_at.x.clamp(bounds.left(), bounds.right()),
                fallback_at.y.clamp(bounds.top(), bounds.bottom()),
            );
            (Bounds::new(at, Default::default()), bounds)
        });
        Some(surface::AnchorArea {
            first: row,
            last: row,
            bounds,
        })
    }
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
        if !self.assistant.open || self.assistant.draft.read(cx).is_composing() {
            return;
        }
        self.open_comment(
            Self::diff_excerpt(turn_index, excerpt, w.mouse_position()),
            CommentAnchor::ChatTranscript,
            w.focused(cx).map(|f| f.downgrade()),
            None,
            w,
            cx,
        );
    }

    pub(in crate::shell) fn begin_ai_hunk_comment(
        &mut self,
        view: &Editor,
        hunk_id: u64,
        excerpt: String,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if self.editor().as_ref() != Some(view) || self.assistant.draft.read(cx).is_composing() {
            return;
        }
        let editor = view.read(cx);
        let (fallback_at, fallback_bounds) = editor.hunk_comment_anchor(hunk_id).map_or_else(
            || {
                let bounds = editor.hunk_comment_viewport();
                let at = w.mouse_position();
                (
                    if bounds.contains(&at) {
                        at
                    } else {
                        bounds.center()
                    },
                    bounds,
                )
            },
            |(row, bounds)| (row.center(), bounds),
        );
        let redraw = cx.observe(view, |_, _, cx| cx.notify());
        self.open_comment(
            Self::diff_excerpt(self.session.ai_changes.turn, excerpt, fallback_at),
            CommentAnchor::EditorHunk {
                view: view.downgrade(),
                hunk_id,
                fallback_at,
                fallback_bounds,
                _redraw: std::rc::Rc::new(redraw),
            },
            Some(view.focus_handle(cx).downgrade()),
            None,
            w,
            cx,
        );
    }

    fn diff_excerpt(turn_index: usize, excerpt: String, at: Point<Pixels>) -> Excerpt {
        Excerpt {
            anchor: QuoteAnchor {
                turn_index,
                role: QuoteRole::Diff,
                excerpt,
                comment: None,
            },
            at,
            rows: None,
        }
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
        if comment {
            self.open_comment(
                x,
                CommentAnchor::ChatTranscript,
                w.focused(cx).map(|f| f.downgrade()),
                id,
                w,
                cx,
            );
        } else {
            self.assistant.review.selection = None;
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
            cx.notify()
        }
    }

    fn open_comment(
        &mut self,
        excerpt: Excerpt,
        anchor: CommentAnchor,
        restore: Option<WeakFocusHandle>,
        id: Option<u64>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if self.overlay.modal.is_some()
            || self.motion.exiting_modal.is_some()
            || self.assistant.review.editor.is_some()
        {
            return;
        }
        self.assistant.review.selection = None;
        let draft = cx.new(|cx| TextareaState::new(w, cx).auto_grow(1, 5));
        if let Some(t) = &excerpt.anchor.comment {
            draft.update(cx, |d, cx| d.set_value(t.clone(), w, cx));
        }
        cx.observe(&draft, |_, _, cx| cx.notify()).detach();
        w.focus(&draft.focus_handle(cx), cx);
        self.assistant.review.editor = Some(CommentEditor {
            excerpt,
            anchor,
            id,
            restore,
            draft,
        });
        cx.notify();
    }
    pub(in crate::shell) fn review_key(
        &mut self,
        key: &str,
        mods: Modifiers,
        w: &mut Window,
        cx: &mut Cx,
    ) -> bool {
        if self.motion.exiting_modal.is_some() {
            return false;
        }
        let Some(ed) = self.assistant.review.editor.as_ref() else {
            return self.assistant.open
                && key == "escape"
                && self.assistant.review.selection.take().is_some_and(|_| {
                    cx.notify();
                    true
                });
        };
        if !self.comment_visible(&ed.anchor)
            || !ed.draft.focus_handle(cx).is_focused(w)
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
        true
    }
    fn cancel_comment(&mut self, w: &mut Window, cx: &mut Cx) {
        self.finish_comment(false, w, cx);
    }
    fn finish_comment(&mut self, saved: bool, w: &mut Window, cx: &mut Cx) {
        let Some(ed) = self.assistant.review.editor.take() else {
            return;
        };
        let chat = matches!(ed.anchor, CommentAnchor::ChatTranscript);
        let restore = if chat && saved {
            None
        } else {
            ed.restore
                .and_then(|f| f.upgrade())
                .filter(|f| f.is_rendered(w))
        };
        if let Some(focus) = restore.or_else(|| {
            (chat && self.assistant.open).then(|| self.assistant.draft.focus_handle(cx))
        }) {
            w.focus(&focus, cx);
        }
        cx.notify();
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
        self.finish_comment(true, w, cx);
        self.notify_assistant(cx);
    }

    pub(in crate::shell) fn sync_editor_comment(&mut self) {
        if let Some(ed) = &self.assistant.review.editor
            && let CommentAnchor::EditorHunk { view, .. } = &ed.anchor
            && !self.comment_source_active(view)
        {
            self.assistant.review.editor = None;
        }
    }

    fn comment_source_active(&self, view: &WeakEntity<EditorView>) -> bool {
        view.upgrade()
            .is_some_and(|view| self.editor().as_ref() == Some(&view))
    }

    fn comment_visible(&self, anchor: &CommentAnchor) -> bool {
        use pane_grid::Center;
        match anchor {
            CommentAnchor::ChatTranscript => self.assistant.open,
            CommentAnchor::EditorHunk { view, .. } => {
                let source_mounted = match self.layout.grid.panes {
                    Center::Preview | Center::Write(None) => false,
                    Center::Switcher => !self.layout.temporary,
                    Center::Editor | Center::Pair(_) | Center::Write(Some(_)) => true,
                };
                source_mounted
                    && self.comment_source_active(view)
                    && self.active().is_some_and(|tab| tab.bib_entries().is_none())
            }
        }
    }

    pub(in crate::shell) fn review_overlay_mounted(&self) -> bool {
        self.overlay.modal.is_none()
            && self.motion.exiting_modal.is_none()
            && ((self.assistant.open && self.motion.selection.track.mounted())
                || self
                    .motion
                    .comment
                    .visible()
                    .is_some_and(|ed| self.comment_visible(&ed.anchor)))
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
        if self.assistant.open
            && let Some(x) = self.motion.selection.visible()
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
        if let Some(ed) = self.motion.comment.visible()
            && self.comment_visible(&ed.anchor)
        {
            let area = if matches!(ed.anchor, CommentAnchor::EditorHunk { .. }) {
                let Some(area) = ed.anchor.editor_area(cx) else {
                    return out;
                };
                // The editor commits projection in prepaint. Repaint once if that
                // pass changed the geometry used to build this card.
                let before = (area.first, area.bounds);
                let anchor = ed.anchor.clone();
                let owner = cx.weak_entity();
                out.push(
                    canvas(
                        |_, _, _| (),
                        move |_, (), w, cx| {
                            if anchor.editor_area(cx).map(|a| (a.first, a.bounds)) != Some(before) {
                                w.defer(cx, move |_, cx| {
                                    if let Some(owner) = owner.upgrade() {
                                        cx.notify(owner.entity_id());
                                    }
                                });
                            }
                        },
                    )
                    .absolute()
                    .size_0()
                    .into_any_element(),
                );
                area
            } else {
                area(&ed.excerpt).unwrap_or_else(|| {
                    let row = Bounds::new(ed.excerpt.at, Default::default());
                    surface::AnchorArea {
                        first: row,
                        last: row,
                        bounds,
                    }
                })
            }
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
                .outlined_action(
                    "cancel-comment",
                    Some("x"),
                    cancel_label,
                    cx,
                    Self::cancel_comment,
                )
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
            let card = UiPopoverFrame::new(self.theme.mode(), Elevation::Menu)
                .build()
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
                        Self::bind_action(
                            UiDisclosure::new(
                                "review-toggle",
                                self.theme.mode(),
                                self.ui().bg_elevated,
                                label,
                                review.expanded,
                            )
                            .size(ControlSize::Sm)
                            .text_size(TextSize::Sm)
                            .with_label()
                            .build()
                            .gap(px(4.))
                            .line_height(px(18.))
                            .debug_selector(|| "review-toggle".into()),
                            cx,
                            |s, _, cx| {
                                s.assistant.review.expanded ^= true;
                                s.notify_assistant(cx)
                            },
                        )
                        .flex_shrink(1.)
                        .min_w_0(),
                    )
                    .child(spacer())
                    .child(
                        Self::bind_action(
                            UiButton::new(
                                "submit-review",
                                self.theme.mode(),
                                self.ui().bg_elevated,
                                self.t(K::SubmitComments),
                            )
                            .size(ControlSize::Sm)
                            .text_size(TextSize::Sm)
                            .icon("send")
                            .build()
                            .gap(px(4.))
                            .line_height(px(18.)),
                            cx,
                            |s, w, cx| s.submit_prompt(true, w, cx),
                        )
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

#[cfg(test)]
mod tests {
    #[cfg(all(feature = "desktop", debug_assertions))]
    mod desktop {
        use super::super::*;
        use crate::shell::tests::{WORKFLOW, project_window};
        use typeditor_editor::view::AppliedInlineHunk;

        const SOURCE: &str = "New alpha\n\nMiddle\n\nNew omega\n";
        const BASELINE: &str = "Old alpha\n\nMiddle\n\nOld omega\n";

        fn publish_changes(v: &mut VisualTestContext, shell: &Entity<Workbench>) -> Editor {
            let hunks = typeditor_core::diff::applied_hunks(BASELINE, SOURCE)
                .into_iter()
                .enumerate()
                .map(|(i, hunk)| AppliedInlineHunk {
                    id: i as u64 + 1,
                    current_utf8: hunk.current_utf8,
                    baseline_removed: hunk.baseline_removed,
                    removed_emphasis: hunk.removed_emphasis,
                    added_emphasis: hunk.added_emphasis,
                })
                .collect::<Vec<_>>();
            assert_eq!(hunks.len(), 2);
            let editor = v.update(|w, cx| {
                shell.update(cx, |s, cx| {
                    let tab = s.active().unwrap();
                    let path = tab.path.clone();
                    let id = tab.id;
                    let editor = tab.view.clone();
                    s.session.ai_changes.files.insert(
                        path,
                        ai_review::ChangedFile {
                            baseline: Some(BASELINE.into()),
                            current: SOURCE.into(),
                            deleted: false,
                            hunks,
                            added: 2,
                            removed: 2,
                            stamp: project::DiskStamp::new(SOURCE),
                        },
                    );
                    s.project_ai_tab(id, w, cx);
                    s.notify_assistant(cx);
                    cx.notify();
                    editor
                })
            });
            v.run_until_parked();
            editor
        }

        fn click(v: &mut VisualTestContext, id: &'static str) {
            let bounds = v.debug_bounds(id).unwrap_or_else(|| panic!("missing {id}"));
            v.simulate_click(bounds.center(), Modifiers::default());
            v.run_until_parked();
        }

        fn assert_inside(card: Bounds<Pixels>, viewport: Bounds<Pixels>) {
            assert_eq!(
                card.intersect(&viewport),
                card,
                "{card:?} outside {viewport:?}"
            );
        }

        #[::core::prelude::v1::test]
        fn inline_comment_with_preview_and_closed_assistant_restores_editor_focus() {
            let _lane = WORKFLOW.lock();
            let (_dir, app, mut v, shell) = project_window(SOURCE);
            let editor = publish_changes(&mut v, &shell);
            assert!(v.debug_bounds("preview-pane").is_some());
            assert!(v.debug_bounds("assistant-panel").is_none());
            v.update(|w, cx| {
                shell.update(cx, |s, cx| s.focus_preview(w, cx));
                assert!(!editor.focus_handle(cx).is_focused(w));
            });
            v.run_until_parked();

            for (id, trigger, action) in [
                (1, "review-comment-1", "submit-comment"),
                (2, "review-comment-2", "cancel-comment"),
            ] {
                click(&mut v, trigger);
                assert!(v.debug_bounds("assistant-panel").is_none());
                let viewport = v.update(|w, cx| {
                    let s = shell.read(cx);
                    let ed = s.assistant.review.editor.as_ref().unwrap();
                    assert!(ed.draft.focus_handle(cx).is_focused(w));
                    editor.read(cx).hunk_comment_anchor(id).unwrap().1
                });
                assert_inside(v.debug_bounds("comment-entry").unwrap(), viewport);
                v.simulate_keystrokes("o k");
                v.run_until_parked();
                if id == 2 {
                    v.update(|w, cx| {
                        shell.update(cx, |s, cx| s.command(K::LayoutReview, w, cx));
                    });
                    v.run_until_parked();
                    assert!(v.debug_bounds("editor-viewport").is_none());
                    assert!(v.debug_bounds("comment-entry").is_none());
                    v.update(|w, cx| {
                        shell.update(cx, |s, cx| s.command(K::LayoutSplit, w, cx));
                    });
                    v.run_until_parked();
                    let viewport = v.update(|_, cx| {
                        let ed = shell.read(cx).assistant.review.editor.as_ref().unwrap();
                        assert_eq!(ed.draft.read(cx).value().as_str(), "ok");
                        editor.read(cx).hunk_comment_viewport()
                    });
                    assert_inside(v.debug_bounds("comment-entry").unwrap(), viewport);
                }
                click(&mut v, action);
                assert!(v.debug_bounds("comment-entry").is_none());
                assert!(v.debug_bounds("assistant-panel").is_none());
                v.update(|w, cx| {
                    let s = shell.read(cx);
                    assert!(editor.focus_handle(cx).is_focused(w));
                    assert!(!s.assistant.draft.focus_handle(cx).is_focused(w));
                    let review = &s.assistant.review;
                    let [comment] = review.comments.as_slice() else {
                        panic!("expected only the saved comment");
                    };
                    assert_eq!(comment.anchor.comment.as_deref(), Some("ok"));
                    assert!(comment.anchor.excerpt.contains("New alpha"));
                    assert!(review.expanded);
                    assert!(s.live.test_commands.as_ref().unwrap().try_recv().is_err());
                });
            }
            v.update(|w, cx| {
                shell.update(cx, |s, cx| {
                    s.menu_command(&title::MenuCommand::Assistant, w, cx)
                });
            });
            v.run_until_parked();
            assert!(v.debug_bounds("submit-review").is_some());
            assert!(v.debug_bounds("comment-entry").is_none());
            app.quit();
        }

        #[::core::prelude::v1::test]
        fn file_row_comment_stays_in_assistant_transcript_viewport() {
            let _lane = WORKFLOW.lock();
            let (_dir, app, mut v, shell) = project_window(SOURCE);
            let editor = publish_changes(&mut v, &shell);
            v.update(|w, cx| {
                shell.update(cx, |s, cx| {
                    s.menu_command(&title::MenuCommand::Assistant, w, cx)
                });
            });
            v.run_until_parked();
            click(&mut v, "ai-comment-0");
            let card = v.debug_bounds("comment-entry").unwrap();
            v.update(|_, cx| {
                let s = shell.read(cx);
                let ed = s.assistant.review.editor.as_ref().unwrap();
                assert!(matches!(ed.anchor, CommentAnchor::ChatTranscript));
                assert_inside(card, s.assistant.chat.scroll.viewport_bounds());
                let editor_bounds = editor.read(cx).hunk_comment_viewport();
                assert!(card.left() >= editor_bounds.right());
            });
            v.simulate_keystrokes("escape");
            v.run_until_parked();
            assert!(v.debug_bounds("comment-entry").is_none());

            v.update(|w, cx| {
                shell.update(cx, |s, cx| {
                    s.begin_ai_diff_comment(0, "A long excerpt to wrap. ".repeat(64), w, cx);
                });
            });
            v.run_until_parked();
            let card = v.debug_bounds("comment-entry").unwrap();
            let excerpt = v.debug_bounds("comment-excerpt").unwrap();
            let input = v.debug_bounds("comment-input-ring").unwrap();
            assert!((excerpt.size.height - px(36.)).abs() <= px(0.5));
            assert!(excerpt.bottom() < input.top());
            v.update(|w, cx| {
                let s = shell.read(cx);
                assert_inside(card, s.assistant.chat.scroll.viewport_bounds());
                let bounds = w.pixel_snap_bounds(card).scale(w.scale_factor());
                let popup = rgb(s.theme.popup_bg());
                assert!(
                    w.painted_quads()
                        .iter()
                        .any(|q| { q.bounds == bounds && q.background == popup.into() })
                );
            });
            v.simulate_keystrokes("escape");
            v.run_until_parked();
            assert!(v.debug_bounds("comment-entry").is_none());
            app.quit();
        }
    }
}
