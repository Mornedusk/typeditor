use super::*;
use gpui_component::text::{MarkdownExtensions, TextView, TextViewStyle};
use gpui_component::{ActiveTheme, label::Label};
use lookup::Documentation;

pub(super) struct Document {
    signature: Option<(SharedString, Vec<SyntaxSpan>)>,
    body: SharedString,
    markdown: bool,
    range: Option<Range<usize>>,
    scroll: ScrollHandle,
    selecting: std::rc::Rc<std::cell::Cell<bool>>,
    copy_scope: std::cell::OnceCell<gpui::FocusHandle>,
    rail: scroll::Rail,
}

impl Document {
    fn markdown_style(v: &EditorView, w: &Window, cx: &App) -> TextViewStyle {
        let ui = v.palette.ui;
        // The component facade merges this refinement into the active base theme.
        TextViewStyle {
            paragraph_gap: gpui::rems(6. / f32::from(w.rem_size())),
            is_dark: matches!(v.palette.mode, typeditor_theme::contracts::ThemeMode::Dark),
            highlight_theme: cx.theme().highlight_theme.clone(),
            inline_code: HighlightStyle {
                color: Some(rgb(v.palette.syntax.text).into()),
                background_color: Some(rgb(ui.bg_editor).into()),
                ..Default::default()
            },
            code_block: gpui::StyleRefinement::default()
                .bg(rgb(ui.bg_editor))
                .text_color(rgb(v.palette.syntax.text))
                .font_family(v.mono(cx))
                .rounded(px(5.)),
            ..Default::default()
        }
    }

    pub fn plain(text: String) -> Self {
        Self {
            signature: None,
            body: text.into(),
            markdown: false,
            range: None,
            scroll: ScrollHandle::new(),
            selecting: Default::default(),
            copy_scope: Default::default(),
            rail: Default::default(),
        }
    }

    pub fn markdown(signature: Option<String>, mut text: String) -> Self {
        // Tinymist exposes the signature both as a field and a fenced block.
        if let Some(sig) = &signature
            && let Some((before, block)) = text.split_once("```")
            && let Some((_, rest)) = block.split_once('\n')
            && let Some((code, after)) = rest.split_once("```")
            && code.trim() == sig.trim()
        {
            text = format!("{}\n{}", before.trim(), after.trim())
                .trim()
                .to_owned();
        }
        Self {
            signature: signature.map(|s| {
                let spans = syntax::signature_spans(&s);
                (s.into(), spans)
            }),
            body: text.into(),
            markdown: true,
            range: None,
            scroll: ScrollHandle::new(),
            selecting: Default::default(),
            copy_scope: Default::default(),
            rail: Default::default(),
        }
    }

    pub fn render(&self, v: &EditorView, w: &Window, cx: &App) -> Div {
        let ui = v.palette.ui;
        let selecting = self.selecting.clone();
        let mut content = div()
            .id("editor-documentation")
            .on_mouse_down(MouseButton::Left, move |_, _, _| selecting.set(true))
            .flex()
            .flex_col()
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll);
        if let Some((sig, spans)) = &self.signature {
            let styled = StyledText::new(sig.clone()).with_highlights(spans.iter().map(|span| {
                (
                    span.range_utf8.clone(),
                    HighlightStyle {
                        color: Some(rgb(v.palette.syntax.color(span.role)).into()),
                        ..Default::default()
                    },
                )
            }));
            content = content.child(
                div()
                    .flex_shrink_0()
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .font_family(v.mono(cx))
                    .bg(rgb(ui.bg_elevated))
                    .border_b_1()
                    .border_color(rgb(ui.border_subtle))
                    .child(styled),
            );
        }
        if !self.body.is_empty() {
            let body = div()
                .w_full()
                .min_w_0()
                .flex_shrink_0()
                .px(px(10.))
                .py(px(8.))
                .text_color(rgb(ui.text_primary))
                .text_size(px(12.5))
                .line_height(px(18.125));
            content = content.child(if self.markdown {
                body.child(
                    TextView::markdown("lsp-doc-body", self.body.clone())
                        .markdown_extensions(MarkdownExtensions::default().raw_html(false))
                        .scrollable(false)
                        .selectable(true)
                        .style(Self::markdown_style(v, w, cx)),
                )
            } else {
                body.debug_selector(|| "lsp-doc-plain".into()).child(
                    Label::new(self.body.clone())
                        .id("lsp-doc-plain")
                        .selectable(true)
                        .text_color(rgb(ui.text_primary))
                        .line_height(px(18.125))
                        .w_full(),
                )
            });
        }
        div()
            .relative()
            .size_full()
            .pr(px(10.))
            .overflow_hidden()
            .debug_selector(|| "lsp-quickdoc".into())
            .child(content)
            .child(self.rail.render(self.scroll.clone(), ui.text_muted))
    }

    pub fn preferred(&self, v: &EditorView, w: &Window, cx: &App) -> gpui::Size<Pixels> {
        let signature = self
            .signature
            .as_ref()
            .map(|(s, _)| v.measure(s, 13., FontWeight::NORMAL, w, cx));
        let signature_lines = self
            .signature
            .as_ref()
            .map_or(0, |(s, _)| s.lines().count());
        let columns = self
            .body
            .lines()
            .map(unicode_width::UnicodeWidthStr::width)
            .max()
            .unwrap_or(0);
        let width = signature.unwrap_or_default().max(px(columns as f32 * 6.5)) + px(32.);
        let width = width.clamp(px(220.), px(480.));
        let available = f32::from(width) - 32.;
        let lines = self
            .body
            .lines()
            .map(|line| {
                (unicode_width::UnicodeWidthStr::width(line) as f32 * 6.5 / available)
                    .ceil()
                    .max(1.)
            })
            .sum::<f32>();
        let height =
            2. + signature.map_or(0., |s| {
                (f32::from(s) / available)
                    .ceil()
                    .max(signature_lines as f32)
                    * 18.
                    + 17.
            }) + if lines > 0. {
                16. + lines * 18.125 + 6. * (lines - 1.)
            } else {
                0.
            };
        size(width, px(height.clamp(37., 340.)))
    }
}

impl EditorView {
    /// Copy normally belongs to the source editor. Route a QuickDoc selection
    /// through the window's selection layer without moving the editing focus.
    pub(in crate::view) fn doc_copy_scope(
        &self,
        root: gpui::Stateful<Div>,
        cx: &App,
    ) -> AnyElement {
        let doc = match self.ide.current() {
            Some(Card::Documentation(_, doc)) => Some(doc),
            Some(Card::Completion(m)) if m.documentation.visible() => m.preview.as_ref(),
            _ => None,
        };
        let Some(doc) = doc else {
            return root.into_any_element();
        };
        let selecting = doc.selecting.clone();
        let scope = doc.copy_scope.get_or_init(|| cx.focus_handle()).clone();
        div()
            .size_full()
            .track_focus(&scope)
            .tab_stop(false)
            .child(
                root.capture_action(move |action: &gpui_component::input::Copy, w, cx| {
                    if selecting.get() {
                        scope.dispatch_action(action, w, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .into_any_element()
    }

    pub fn trigger_hover(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.hover_at(self.selection.head_utf8, true, w, cx);
    }
    pub(super) fn toggle_doc(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.ide.popup.open
            && let Some(Card::Completion(menu)) = &mut self.ide.popup.card
        {
            if menu.preview.is_some() {
                menu.documentation = if menu.documentation.visible() {
                    Documentation::Off
                } else {
                    Documentation::Requested
                };
            }
        } else if matches!(self.ide.current(), Some(Card::Documentation(..))) {
            self.ide.close_card(cx);
        } else {
            self.trigger_hover(w, cx);
        }
    }
    pub(super) fn doc_key(&self, key: &str, cx: &mut Context<Self>) -> bool {
        let doc = match self.ide.current() {
            Some(Card::Documentation(_, doc)) => doc,
            Some(Card::Completion(menu)) if menu.documentation == Documentation::Standalone => {
                let Some(doc) = &menu.preview else {
                    return false;
                };
                doc
            }
            _ => return false,
        };
        let sign = match key {
            "pageup" => 1.,
            "pagedown" => -1.,
            _ => return false,
        };
        let scroll = &doc.scroll;
        let y = (scroll.offset().y + scroll.bounds().size.height * sign)
            .clamp(-scroll.max_offset().y, px(0.));
        scroll.set_offset(point(px(0.), y));
        cx.notify();
        true
    }

    fn hover_at(&mut self, byte: usize, explicit: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.request(
            if explicit { 0 } else { 280 },
            w,
            cx,
            move |c, p| c.hover(p, byte),
            move |v, result, _, cx| {
                if let Some(hover) =
                    result.filter(|h| !h.markdown.trim().is_empty() || h.signature.is_some())
                {
                    let mut doc = Document::markdown(hover.signature, hover.markdown);
                    doc.range = hover.range_utf8;
                    v.ide.popup.show(Card::Documentation(byte, doc), cx);
                } else if explicit {
                    v.notice(v.strings.text(TextKey::NoResults), cx);
                }
            },
        );
        if !explicit {
            self.ide.hover = Some(byte);
        }
    }

    pub(in crate::view) fn pointer(
        &mut self,
        event: &MouseMoveEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ime.composing
            || (self.ide.hover.is_none() && (self.ide.popup.open || self.ide.task.is_some()))
        {
            return;
        }
        let byte = self.projection.hit(event.position);
        if byte > self.committed.len() {
            return;
        }
        if self.ide.hover == Some(byte)
            || matches!(self.ide.current(),Some(Card::Documentation(_,doc)) if doc.range.as_ref().is_some_and(|r|r.contains(&byte)))
        {
            self.ide.hover_exit = None;
            return;
        }
        if self.ide.popup.open {
            self.leave_hover(cx);
            return;
        }
        let line = self.committed.offset_to_point(byte).row;
        let diag = self.diagnostic_text(line).or_else(|| {
            self.visible_atoms().find_map(|atom| {
                if !atom.source.contains(&byte) {
                    return None;
                }
                match &atom.visual {
                    AtomVisual::RefOrCitation { hover, .. }
                    | AtomVisual::Footnote { hover, .. } => Some(hover.to_string()),
                    _ => None,
                }
            })
        });
        let image = self.image_request(byte);
        if image.is_none() && diag.is_none() {
            if self.ide.binding.is_some() {
                self.hover_at(byte, false, w, cx);
            } else {
                self.ide.leave(cx);
            }
            return;
        }
        self.ide.close_card(cx);
        self.ide.hover = Some(byte);
        let query = self.query(self.ide.serial, byte);
        self.ide.task = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(280))
                .await;
            let thumbnail = if let Some((path, provider)) = image {
                cx.background_spawn(async move {
                    semantic::thumbnail(&path, query.file_id, provider.as_ref(), query.build_id)
                })
                .await
            } else {
                None
            };
            let _ = view.update(cx, |v, cx| {
                if v.ide.hover != Some(byte)
                    || query != v.query(v.ide.serial, byte)
                    || v.ime.composing
                {
                    return;
                }
                v.ide.task = None;
                if let Some(img) = thumbnail {
                    v.ide.popup.show(Card::Thumbnail(byte, img), cx);
                } else if let Some(text) = diag {
                    v.ide
                        .popup
                        .show(Card::Documentation(byte, Document::plain(text)), cx);
                }
                cx.notify();
            });
        }));
    }

    pub(in crate::view) fn leave_hover(&mut self, cx: &mut Context<Self>) {
        if self.ide.hover.is_none() || self.ide.hover_exit.is_some() {
            return;
        }
        if !self.ide.popup.open {
            self.ide.leave(cx);
            return;
        }
        self.ide.hover_exit = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            let _ = view.update(cx, |v, cx| {
                v.ide.leave(cx);
                cx.notify();
            });
        }));
    }
    pub(super) fn diagnostic_text(&self, row: usize) -> Option<String> {
        let item = self.decorations.diagnostics.first(row..row + 1)?;
        let pos = item
            .byte_range
            .as_ref()
            .map(|r| self.committed.offset_to_point(r.start));
        let line = pos.map_or_else(|| item.line.unwrap_or(row), |p| p.row);
        let col = pos.map_or_else(
            || item.col.unwrap_or_default(),
            |p| self.committed.slice_line(line).byte_to_char_idx(p.column),
        );
        let at = self
            .strings
            .text(TextKey::CursorPosition)
            .replace("{line}", &(line + 1).to_string())
            .replace("{col}", &col.saturating_add(1).to_string());
        let mut message = format!("{} · {at}\n{}", self.path.display(), item.message);
        for h in &item.hints {
            message.push('\n');
            message.push_str(&h.message);
        }
        Some(message)
    }
}
