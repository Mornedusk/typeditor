//! Native keyboard, mouse, accessibility and composition all address source.
use super::*;
use gpui::{
    Bounds, ClipboardItem, Div, EntityInputHandler, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, Pixels, Point, ScrollEvent, UTF16Selection, point, px,
};
use gpui_component::input as actions;
use unicode_segmentation::GraphemeCursor;

fn boundary(text: &Rope, at: usize, forward: bool) -> usize {
    if (!forward && at == 0) || (forward && at == text.len()) {
        return at;
    }
    // Oversized clusters are looked up by horizontal() before entering
    // this bounded Unicode cursor. Never scan a paste still being indexed.
    let radius = projection::shape::MAX_CLUSTER + 4;
    let start = text.floor_char_boundary(at.saturating_sub(radius));
    let end = text.floor_char_boundary((at + radius).min(text.len()));
    let chunk = std::borrow::Cow::<str>::from(text.slice(start..end));
    let mut cursor = GraphemeCursor::new(at, text.len(), true);
    let step = if forward {
        cursor.next_boundary(&chunk, start)
    } else {
        cursor.prev_boundary(&chunk, start)
    };
    step.ok().flatten().unwrap_or(at)
}

fn byte_range(text: &Rope, units: Range<usize>) -> Option<Range<usize>> {
    if units.start > units.end {
        return None;
    }
    Some(utf16_to_byte(text, units.start)?..utf16_to_byte(text, units.end)?)
}
fn utf_range(text: &Rope, range: Range<usize>) -> Option<Range<usize>> {
    Some(byte_to_utf16(text, range.start)?..byte_to_utf16(text, range.end)?)
}
impl EntityInputHandler for EditorView {
    fn text_for_range(
        &mut self,
        r: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let text = self.text();
        let r = r.start.min(text.len_utf16())..r.end.min(text.len_utf16());
        let bytes = byte_range(text, r.clone())?;
        *adjusted = Some(r);
        Some(text.slice(bytes).to_string())
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: utf_range(self.text(), self.selected_range())?,
            reversed: self.selection.head_utf8 < self.selection.anchor_utf8,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        utf_range(self.text(), self.marked.clone()?)
    }
    fn unmark_text(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(r) = self.marked.clone() {
            let value = self.text().slice(r.clone()).to_string();
            self.ime_commit(r, &value, w, cx);
        }
    }
    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        s: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Windows reports IME cancellation as an empty implicit commit.
        // Never delete the selection the user had before composition.
        if range.is_none() && s.is_empty() && self.composing {
            self.cancel_preedit(w, cx);
        } else if let Some(r) = self.replacement(range) {
            if !self.composing && r == self.selected_range() && self.commit_character(s, w, cx) {
                return;
            }
            // Only native typing at the current selection can pair. Preedit
            // commits and replacements elsewhere must stay byte-for-byte exact.
            if self.auto_pair
                && !self.composing
                && s.len() == 1
                && r == self.selected_range()
                && let Some(action) = autopair::typed(
                    &self.committed,
                    r.clone(),
                    s,
                    &self.spans,
                    self.selection.mode,
                    self.pair.as_ref(),
                )
            {
                self.apply_pair(action, r, w, cx);
            } else {
                self.ime_commit(r, s, w, cx);
            }
        }
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        s: &str,
        selected: Option<Range<usize>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(r) = self.replacement(range) {
            self.ime_update(r, s, selected, w, cx);
        }
    }
    fn bounds_for_range(
        &mut self,
        r: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let bytes = byte_range(self.text(), r)?;
        let mut b = self.projection.bounds(bytes.start)?;
        if let Some(end) = self.projection.bounds(bytes.end)
            && b.top() == end.top()
        {
            b.size.width = (end.left() - b.left()).abs().max(px(1.));
            b.origin.x = b.left().min(end.left());
        }
        Some(b)
    }
    fn selection_bounds_for_range(
        &mut self,
        r: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        let mut rects = Vec::new();
        let Some(range) = byte_range(self.text(), r) else {
            return rects;
        };
        for (row, y) in self.projection.rows() {
            if row.source.start >= range.end {
                break;
            }
            if row.source.end <= range.start {
                continue;
            }
            for piece in &row.pieces {
                piece.segments(&range, |left, width| {
                    rects.push(Bounds::new(
                        point(self.projection.origin_x() + px(left), y),
                        gpui::size(px(width.max(1.)), px(row.height)),
                    ));
                });
            }
        }
        rects
    }
    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        byte_to_utf16(self.text(), self.projection.hit(p))
    }
    fn set_selected_text_range(&mut self, r: Range<usize>, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(r) = byte_range(self.text(), r) {
            self.select(r.start, r.end, true, w, cx);
        }
    }
    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.text().len_utf16())
    }
}

impl EditorView {
    fn apply_pair(
        &mut self,
        action: autopair::Action,
        r: Range<usize>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mid = r.start + 1;
        match action {
            autopair::Action::Skip => {
                self.goal_x = None;
                self.select(mid, mid, true, w, cx);
            }
            autopair::Action::Pair(pair) if r.is_empty() => {
                self.replace(r, pair, Some((mid, mid)), w, cx);
            }
            autopair::Action::Pair(pair) => {
                let (open, close) = pair.split_at(1);
                let wrapped = format!("{open}{}{close}", self.committed.slice(r.clone()));
                // Preserve both selection direction and source decorations
                // on the untouched inner bytes across undo and redo.
                let inner = (self.selection.anchor_utf8 + 1, self.selection.head_utf8 + 1);
                let gap = buffer::Gap {
                    before: r.start,
                    after: mid,
                    len: r.len(),
                };
                self.apply_replacement(r, &wrapped, Some(inner), Some(w), vec![gap], cx);
            }
        }
    }

    fn replacement(&self, r: Option<Range<usize>>) -> Option<Range<usize>> {
        match r {
            Some(r) => byte_range(self.text(), r),
            None => Some(self.marked.clone().unwrap_or_else(|| self.selected_range())),
        }
    }
    pub fn copy(&self, cx: &mut Context<Self>) {
        let r = self.selected_range();
        if !r.is_empty() && !self.composing {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.committed.slice(r).to_string(),
            ));
        }
    }
    pub fn cut(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.composing || self.selected_range().is_empty() {
            return;
        }
        self.copy(cx);
        self.replace(self.selected_range(), "", None, w, cx);
    }
    pub fn select_all(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.composing {
            self.select(0, self.committed.len(), true, w, cx);
        }
    }
    pub fn paste(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.composing {
            return;
        }
        if let Some(s) = cx.read_from_clipboard().and_then(|c| c.text()) {
            self.replace(self.selected_range(), &s, None, w, cx);
        }
    }
    pub(super) fn events(&self, root: Div, cx: &mut Context<Self>) -> Div {
        root.key_context("Typeditor")
            .on_action(cx.listener(|this, _: &actions::Undo, w, cx| this.history_step(true, w, cx)))
            .on_action(
                cx.listener(|this, _: &actions::Redo, w, cx| this.history_step(false, w, cx)),
            )
            .on_action(cx.listener(|this, _: &actions::Copy, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &actions::Cut, w, cx| this.cut(w, cx)))
            .on_action(cx.listener(|this, _: &actions::Paste, w, cx| this.paste(w, cx)))
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::open_context))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if std::mem::take(&mut this.dragging) {
                        cx.notify();
                    }
                    this.end_scrub(cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if std::mem::take(&mut this.dragging) {
                        cx.notify();
                    }
                    this.end_scrub(cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, w, cx| {
                let action = this.review_action(e.position);
                if this.chrome.action_hover != action {
                    this.chrome.action_hover = action;
                    cx.notify();
                }
                if action.is_some() && !this.dragging {
                    this.leave_hover(cx);
                    return;
                }
                if !this.dragging && this.rail_move(e.position, cx) {
                    return;
                }
                if this.dragging && e.dragging() {
                    let h = this.projection.hit(e.position);
                    if h != this.selection.head_utf8 {
                        this.select(this.selection.anchor_utf8, h, true, w, cx);
                    }
                } else {
                    this.pointer(e, w, cx);
                }
            }))
            .on_scroll(cx.listener(|this, e: &ScrollEvent, _, cx| {
                this.chrome.action_hover = None;
                let d = e
                    .delta
                    .pixel_delta(px(this.palette.metrics.editor_line_height));
                this.projection.scroll(-f32::from(d.x), -f32::from(d.y));
                this.ide.dismiss(cx);
                cx.stop_propagation();
                cx.notify();
            }))
    }
    fn mouse_down(&mut self, e: &MouseDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        if let Some((id, accept)) = self.review_action(e.position) {
            if accept {
                self.accept_diff_hunk(id, w, cx);
            } else {
                self.reject_diff_hunk(id, cx);
            }
            cx.stop_propagation();
            return;
        }
        if self.rail_down(e.position, cx) {
            cx.stop_propagation();
            return;
        }
        let h = self.projection.hit(e.position);
        self.focus(w, cx);
        if self.composing {
            self.unmark_text(w, cx);
        }
        self.goal_x = None;
        let h = h.min(self.committed.len());
        if (e.modifiers.secondary(cx) || e.modifiers.control)
            && self.projection.viewport.contains(&e.position)
        {
            self.definition_at(h, w, cx);
            cx.stop_propagation();
            return;
        }
        let row = self.committed.offset_to_point(h).row;
        let gutter = self.projection.viewport.left() - e.position.x;
        if gutter > px(0.)
            && gutter <= px(16.)
            && self.review.0.is_empty()
            && let Some(folded) = self.fold_state(row)
        {
            if !folded {
                let at = self.committed.line_start_offset(row);
                self.select(at, at, false, w, cx);
            }
            self.set_folded(row, !folded, cx);
            cx.stop_propagation();
            return;
        }
        let r = if e.click_count >= 3 {
            let line = self.committed.offset_to_point(h).row;
            self.committed.line_start_offset(line)..text::line_end(&self.committed, line)
        } else if e.click_count == 2 {
            self.committed.word_range(h).unwrap_or(h..h)
        } else {
            h..h
        };
        self.dragging = true;
        self.apply_selection(
            if e.modifiers.shift {
                self.selection.anchor_utf8
            } else {
                r.start
            },
            r.end,
            buffer::SelectionOrigin::Click,
            Some(w),
            cx,
        );
        cx.stop_propagation();
    }
    pub(super) fn key_down(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let key = e.keystroke.key.as_str();
        if self.composing {
            if key == "escape" {
                self.cancel_preedit(w, cx);
            }
            return;
        }
        if e.prefer_character_input {
            return;
        }
        let mods = e.keystroke.modifiers;
        let cmd = mods.secondary(cx);
        if self.ide_key(key, mods, w, cx) {
            return;
        }
        let h = self.selection.head_utf8;
        let r = self.selected_range();
        if !matches!(key, "up" | "down" | "pageup" | "pagedown") {
            self.goal_x = None
        }
        match key {
            "z" if cmd => self.history_step(!mods.shift, w, cx),
            "y" if cmd => self.history_step(false, w, cx),
            "a" if cmd => self.select_all(w, cx),
            "c" if cmd => self.copy(cx),
            "x" if cmd => self.cut(w, cx),
            "v" if cmd => self.paste(w, cx),
            "backspace" | "delete" => {
                let r = if r.is_empty()
                    && self.auto_pair
                    && key == "backspace"
                    && !cmd
                    && !mods.alt
                    && autopair::empty_pair(&self.committed, h).is_some()
                {
                    h - 1..h + 1
                } else if r.is_empty() {
                    let p = self.horizontal(h, key == "delete", cmd || mods.alt);
                    h.min(p)..h.max(p)
                } else {
                    r
                };
                self.replace(r, "", None, w, cx);
            }
            "enter" if !cmd => {
                let line = self.committed.offset_to_point(h).row;
                let start = self.committed.line_start_offset(line);
                let indent: String = self
                    .committed
                    .slice(start..h)
                    .chars()
                    .take_while(|c| matches!(c, ' ' | '\t'))
                    .collect();
                let newline = if self.committed.lines_len() > 1
                    && self.committed.line_start_offset(1) >= 2
                    && self.committed.byte(self.committed.line_start_offset(1) - 2) == b'\r'
                {
                    "\r\n"
                } else {
                    "\n"
                };
                let mut insert = format!("{newline}{indent}");
                let mut selection = None;
                if self.auto_pair
                    && r.is_empty()
                    && matches!(
                        autopair::empty_pair(&self.committed, h),
                        Some(b'(' | b'[' | b'{')
                    )
                {
                    insert.push_str(&" ".repeat(self.tab_width()));
                    let mid = h + insert.len();
                    selection = Some((mid, mid));
                    insert.push_str(newline);
                    insert.push_str(&indent);
                }
                self.replace(r, &insert, selection, w, cx);
            }
            "tab" if !cmd => {
                let n = self.tab_width();
                let p = self.committed.offset_to_point(h);
                if mods.shift {
                    let start = self.committed.line_start_offset(p.row);
                    let count = self
                        .committed
                        .slice_line(p.row)
                        .chars()
                        .take(n)
                        .take_while(|&c| c == ' ')
                        .count();
                    let end = start + count;
                    let adjust = |v: usize| v.saturating_sub(v.min(end).saturating_sub(start));
                    self.replace(
                        start..end,
                        "",
                        Some((adjust(self.selection.anchor_utf8), adjust(h))),
                        w,
                        cx,
                    );
                } else {
                    let col = self.committed.slice_line(p.row).byte_to_char_idx(p.column);
                    self.replace(r, &" ".repeat(n - col % n), None, w, cx);
                }
            }
            "left" | "right" | "up" | "down" | "home" | "end" | "pageup" | "pagedown" => {
                let target = match key {
                    "left" | "right" if !mods.shift && !r.is_empty() => {
                        if key == "left" {
                            r.start
                        } else {
                            r.end
                        }
                    }
                    "left" | "right" => self.horizontal(h, key == "right", cmd || mods.alt),
                    "home" if cmd => 0,
                    "end" if cmd => self.committed.len(),
                    "home" => self
                        .committed
                        .line_start_offset(self.committed.offset_to_point(h).row),
                    "end" => text::line_end(&self.committed, self.committed.offset_to_point(h).row),
                    _ => self.vertical(h, key),
                };
                self.select(
                    if mods.shift {
                        self.selection.anchor_utf8
                    } else {
                        target
                    },
                    target,
                    true,
                    w,
                    cx,
                )
            }
            _ => return,
        }
        w.prevent_default();
        cx.stop_propagation();
    }
    fn tab_width(&self) -> usize {
        self.typography.as_ref().map_or(2, |t| t.tab_width)
    }
    pub(super) fn horizontal(&self, h: usize, right: bool, word: bool) -> usize {
        let edge = self
            .clusters
            .edge(h, right)
            .unwrap_or_else(|| boundary(&self.committed, h, right));
        if word
            && edge != h
            && let Some(r) = self.committed.word_range(if right { h } else { edge })
        {
            return if right {
                edge.max(r.end)
            } else {
                edge.min(r.start)
            };
        }
        edge
    }
    fn vertical(&mut self, h: usize, key: &str) -> usize {
        let down = key == "down" || key == "pagedown";
        let page = key.starts_with("page");
        if let Some(bounds) = self.projection.bounds(h) {
            let x = *self.goal_x.get_or_insert(bounds.left());
            let step = if page {
                self.ide
                    .bounds
                    .map_or(bounds.size.height, |b| b.size.height)
            } else {
                px(1.)
            };
            let y = if down {
                bounds.bottom() + step
            } else {
                bounds.top() - step
            };
            let next = self.projection.hit(point(x, y));
            if next != h && !page {
                return next;
            }
        }
        let row = self.committed.offset_to_point(h);
        let n = if page {
            self.ide.bounds.map_or(1, |b| {
                (f32::from(b.size.height) / self.palette.metrics.editor_line_height.max(1.)).max(1.)
                    as usize
            })
        } else {
            1
        };
        let line = if down {
            (row.row + n).min(self.committed.lines_len() - 1)
        } else {
            row.row.saturating_sub(n)
        };
        let col = self
            .committed
            .slice_line(row.row)
            .byte_to_char_idx(row.column);
        let target = self.committed.slice_line(line);
        (self.committed.line_start_offset(line)
            + target.char_to_byte_idx(col.min(target.len_chars())))
        .min(text::line_end(&self.committed, line))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_last_pointer_placement_requests_a_beacon() {
        let (mut app, mut visual, editor) = crate::view::tests::mounted("First line\nSecond line");
        let mut events = app.events::<CursorSettled, _>(&editor);
        let point = app.read(|cx| {
            editor
                .read(cx)
                .projection
                .bounds(14)
                .expect("second line")
                .center()
        });
        let mut settle = |visual: &mut gpui::VisualTestContext| {
            visual.run_until_parked();
            visual.executor().advance_clock(Duration::from_millis(121));
            visual.run_until_parked();
            let event = events.try_recv().expect("settled cursor");
            assert!(events.try_recv().is_err(), "superseded cursor fired");
            event
        };
        for _ in 0..2 {
            visual.simulate_click(point, Default::default());
            let click = settle(&mut visual);
            assert!(click.from_click);
            assert_eq!(click.query.byte_offset, 14);
        }
        visual.simulate_click(point, Default::default());
        visual.simulate_input("x");
        let typed = settle(&mut visual);
        assert!(!typed.from_click);
        assert_eq!(typed.query.byte_offset, 15);
        visual.simulate_keystrokes("left");
        let moved = settle(&mut visual);
        assert!(!moved.from_click);
        assert_eq!(moved.query.byte_offset, 14);
        app.quit();
    }

    #[test]
    fn navigation_keeps_crlf_emoji_and_combining_clusters_whole() {
        let s = Rope::from("甲👩‍💻e\u{301}\r\n");
        let mut h = 0;
        for word in ["甲", "👩‍💻", "e\u{301}", "\r\n"] {
            let next = boundary(&s, h, true);
            assert_eq!(s.slice(h..next).to_string(), word);
            assert_eq!(boundary(&s, next, false), h);
            h = next;
        }
        assert_eq!(boundary(&s, h, true), h);
        assert_eq!(byte_range(&s, 2..3), None);
    }
}
