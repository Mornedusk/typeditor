//! Native keyboard, mouse, accessibility and composition all address source.
use super::*;
use gpui::{
    Bounds, ClipboardEntry, ClipboardItem, Div, EntityInputHandler, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, Pixels, Point, ScrollEvent, UTF16Selection, point, px,
};
use gpui_component::input as actions;
use typst_syntax::{LinkedNode, Side};
use unicode_segmentation::GraphemeCursor;

const TAB_SPACES: &str = "                ";

pub(super) fn has_paste_content(item: &ClipboardItem) -> bool {
    item.entries().iter().any(|entry| match entry {
        ClipboardEntry::ExternalPaths(paths) => paths
            .paths()
            .iter()
            .any(|path| is_supported_image_path(path)),
        ClipboardEntry::Image(_) => true,
        ClipboardEntry::String(text) => !text.text().is_empty(),
    })
}

fn plain_text(entries: impl Iterator<Item = ClipboardEntry>) -> String {
    entries
        .filter_map(|entry| match entry {
            ClipboardEntry::String(text) => Some(text.into_text()),
            _ => None,
        })
        .collect()
}

fn enter_edit(
    text: &Rope,
    head: usize,
    pair: bool,
    tab_width: usize,
) -> (String, Option<(usize, usize)>) {
    let line = text.offset_to_point(head).row;
    let start = text.line_start_offset(line);
    let newline = if text.lines_len() > 1
        && text.line_start_offset(1) >= 2
        && text.byte(text.line_start_offset(1) - 2) == b'\r'
    {
        "\r\n"
    } else {
        "\n"
    };
    let mut insert = String::from(newline);
    insert.extend(
        text.slice(start..head)
            .chars()
            .take_while(|c| matches!(c, ' ' | '\t')),
    );
    let indent = newline.len()..insert.len();
    let selection = if pair && matches!(autopair::empty_pair(text, head), Some(b'(' | b'[' | b'{'))
    {
        insert.push_str(&TAB_SPACES[..tab_width]);
        let mid = head + insert.len();
        insert.push_str(newline);
        insert.extend_from_within(indent);
        Some((mid, mid))
    } else {
        None
    };
    (insert, selection)
}

struct TabEdit {
    range: Range<usize>,
    text: &'static str,
    selection: Option<(usize, usize)>,
}

fn tab_edit(text: &Rope, anchor: usize, head: usize, shift: bool, tab_width: usize) -> TabEdit {
    let point = text.offset_to_point(head);
    let line = text.slice_line(point.row);
    if shift {
        let start = text.line_start_offset(point.row);
        let count = line
            .chars()
            .take(tab_width)
            .take_while(|&c| c == ' ')
            .count();
        let end = start + count;
        let adjust = |offset: usize| offset - offset.min(end).saturating_sub(start);
        TabEdit {
            range: start..end,
            text: "",
            selection: Some((adjust(anchor), adjust(head))),
        }
    } else {
        let column = line.byte_to_char_idx(point.column);
        TabEdit {
            range: anchor.min(head)..anchor.max(head),
            text: &TAB_SPACES[..tab_width - column % tab_width],
            selection: None,
        }
    }
}

fn delete_range(
    text: &Rope,
    selection: Range<usize>,
    pair_backspace: bool,
    adjacent: impl FnOnce() -> usize,
) -> Range<usize> {
    if !selection.is_empty() {
        return selection;
    }
    let head = selection.start;
    if pair_backspace && autopair::empty_pair(text, head).is_some() {
        return head - 1..head + 1;
    }
    let edge = adjacent();
    head.min(edge)..head.max(edge)
}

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
        utf_range(self.text(), self.ime.marked.clone()?)
    }
    fn unmark_text(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(r) = self.ime.marked.clone() {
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
        if range.is_none() && s.is_empty() && self.ime.composing {
            self.cancel_preedit(w, cx);
        } else if let Some(r) = self.replacement(range) {
            if !self.ime.composing && r == self.selected_range() && self.commit_character(s, w, cx)
            {
                return;
            }
            // Only native typing at the current selection can pair. Preedit
            // commits and replacements elsewhere must stay byte-for-byte exact.
            if self.auto_pair
                && !self.ime.composing
                && s.len() == 1
                && r == self.selected_range()
                && let Some(action) = autopair::typed(
                    &self.committed,
                    r.clone(),
                    s,
                    &self.decorations.spans,
                    self.selection.mode,
                    self.decorations.pair.as_ref(),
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
            None => Some(
                self.ime
                    .marked
                    .clone()
                    .unwrap_or_else(|| self.selected_range()),
            ),
        }
    }
    pub fn copy(&self, cx: &mut Context<Self>) {
        let r = self.selected_range();
        if !r.is_empty() && !self.ime.composing {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.committed.slice(r).to_string(),
            ));
        }
    }
    pub fn cut(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.ime.composing || self.selected_range().is_empty() {
            return;
        }
        self.copy(cx);
        self.replace(self.selected_range(), "", None, w, cx);
    }
    pub fn select_all(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.ime.composing {
            self.select(0, self.committed.len(), true, w, cx);
        }
    }
    pub(super) fn is_typst_buffer(&self) -> bool {
        self.path.as_os_str().is_empty()
            || self
                .path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("typ"))
    }

    fn paste_in_math(&self, at: usize) -> bool {
        if at == 0 {
            return false;
        }
        let math_at = |root: &typst_syntax::SyntaxNode, offset| {
            LinkedNode::new(root)
                .leaf_at(offset, Side::Before)
                .map(|before| before.mode_after() == Some(typst_syntax::SyntaxMode::Math))
        };
        if !self.dirty.is_dirty()
            && let Some(parser) = &self.parser
        {
            let (root, base) = parser.window(at..at);
            if let Some(in_math) = math_at(&root, at - base) {
                return in_math;
            }
        }
        // Start at the document boundary so open equations, strings, and
        // comments still have their original context while analysis catches up.
        let end = self
            .committed
            .floor_char_boundary(self.committed.len().min(math::MAX_FORMULA));
        if at <= end {
            let prefix = std::borrow::Cow::<str>::from(self.committed.slice(..end));
            if let Some(in_math) = math_at(&typst_syntax::parse(&prefix), at) {
                return in_math;
            }
        } else if self.committed.get_byte(at - 1) == Some(b'$')
            && self.committed.get_byte(at) == Some(b'$')
        {
            // A newly inserted dollar pair can sit beyond the parse budget.
            let escapes = self
                .committed
                .bytes_at(at - 1)
                .reversed()
                .take(math::MAX_FORMULA)
                .take_while(|&byte| byte == b'\\')
                .count();
            if escapes < math::MAX_FORMULA && escapes % 2 == 0 {
                return true;
            }
        }
        self.selection.mode == SyntaxMode::Math
    }

    /// Paste clipboard text, with conversion and image imports for Typst buffers.
    pub fn paste(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.ime.composing {
            return;
        }
        if !self.is_typst_buffer() {
            self.paste_raw(w, cx);
            return;
        }
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        let mut paths = Vec::new();
        let mut first_image = None;
        for (index, entry) in item.entries().iter().enumerate() {
            match entry {
                ClipboardEntry::ExternalPaths(files) => paths.extend(
                    files
                        .paths()
                        .iter()
                        .filter(|path| is_supported_image_path(path))
                        .cloned(),
                ),
                ClipboardEntry::Image(_) if first_image.is_none() => first_image = Some(index),
                _ => {}
            }
        }
        let range = self.selected_range();
        if !paths.is_empty() {
            cx.emit(EditorAssetDrop {
                range,
                source: AssetDropSource::Paths(paths),
            });
        } else if let Some(index) = first_image {
            if let Some(ClipboardEntry::Image(image)) = item.into_entries().nth(index) {
                cx.emit(EditorAssetDrop {
                    range,
                    source: AssetDropSource::Image {
                        format: image.format,
                        bytes: image.bytes,
                    },
                });
            }
        } else {
            let raw = plain_text(item.into_entries());
            if !raw.is_empty() {
                let converted = smart_paste::convert_clipboard_math(&raw, false, || {
                    self.paste_in_math(range.start)
                })
                .or_else(|| smart_paste::convert_table(&raw));
                self.replace(range, converted.as_deref().unwrap_or(&raw), None, w, cx);
            }
        }
    }
    /// Replace the selection when the clipboard contains convertible LaTeX math.
    pub fn paste_as_typst_math(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.ime.composing || !self.is_typst_buffer() {
            return false;
        }
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        let raw = plain_text(item.into_entries());
        let range = self.selected_range();
        let Some(converted) =
            smart_paste::convert_clipboard_math(&raw, true, || self.paste_in_math(range.start))
        else {
            return false;
        };
        self.replace(range, &converted, None, w, cx)
    }

    /// Replace the selection with the clipboard's plain text verbatim.
    pub fn paste_raw(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.ime.composing {
            return;
        }
        if let Some(item) = cx.read_from_clipboard() {
            let raw = plain_text(item.into_entries());
            if !raw.is_empty() {
                self.replace(self.selected_range(), &raw, None, w, cx);
            }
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
        if let Some(action) = self.review_action(e.position) {
            match action {
                super::diff::ReviewControl::Accept(id) => self.accept_diff_hunk(id, w, cx),
                super::diff::ReviewControl::Reject(id) => self.reject_diff_hunk(id, cx),
                super::diff::ReviewControl::Applied(action) => {
                    let changed = self.review_hunk_action(action, w, cx);
                    if changed && matches!(action, super::ReviewHunkAction::Revert(_)) {
                        self.focus(w, cx);
                    }
                    changed
                }
            };
            cx.stop_propagation();
            return;
        }
        if self.rail_down(e.position, cx) {
            cx.stop_propagation();
            return;
        }
        let h = self.projection.hit(e.position);
        self.focus(w, cx);
        if self.ime.composing {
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
            && self.review.is_empty()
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
        if self.ime.composing {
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
            "v" if cmd && mods.shift => self.paste_raw(w, cx),
            "v" if cmd && mods.alt => {
                self.paste_as_typst_math(w, cx);
            }
            "v" if cmd => self.paste(w, cx),
            "backspace" | "delete" => {
                let pair_backspace = self.auto_pair && key == "backspace" && !cmd && !mods.alt;
                let r = delete_range(&self.committed, r, pair_backspace, || {
                    self.horizontal(h, key == "delete", cmd || mods.alt)
                });
                self.replace(r, "", None, w, cx);
            }
            "enter" if !cmd => {
                let (insert, selection) = enter_edit(
                    &self.committed,
                    h,
                    self.auto_pair && r.is_empty(),
                    self.tab_width(),
                );
                self.replace(r, &insert, selection, w, cx);
            }
            "tab" if !cmd => {
                let edit = tab_edit(
                    &self.committed,
                    self.selection.anchor_utf8,
                    h,
                    mods.shift,
                    self.tab_width(),
                );
                self.replace(edit.range, edit.text, edit.selection, w, cx);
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
            let y = if down {
                bounds.bottom() + px(1.)
            } else {
                bounds.top() - px(1.)
            };
            if !page
                && let Some(next) = self.projection.vertical_hit(point(x, y), down)
                && next != h
            {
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

    #[test]
    fn enter_keeps_crlf_and_indents_delimiter_pairs() {
        let text = Rope::from("導\r\n \t{}");
        let head = "導\r\n \t{".len();
        let mid = head + "\r\n \t    ".len();
        assert_eq!(
            enter_edit(&text, head, true, 4),
            ("\r\n \t    \r\n \t".into(), Some((mid, mid)))
        );
        assert_eq!(enter_edit(&text, head, false, 4), ("\r\n \t".into(), None));
        assert_eq!(
            enter_edit(&Rope::from("  \"\""), 3, true, 4),
            ("\n  ".into(), None)
        );
    }

    #[test]
    fn enter_handles_the_start_and_end_of_the_document() {
        let text = Rope::from(" \t甲");
        assert_eq!(enter_edit(&text, 0, true, 1), ("\n".into(), None));
        assert_eq!(
            enter_edit(&text, text.len(), true, 16),
            ("\n \t".into(), None)
        );
        assert_eq!(
            enter_edit(&Rope::from("()"), 1, true, 16),
            ("\n                \n".into(), Some((18, 18)))
        );
    }

    #[test]
    fn tab_counts_unicode_scalars_and_replaces_a_reversed_selection() {
        let text = Rope::from("甲éz");
        let head = "甲é".len();
        let edit = tab_edit(&text, text.len(), head, false, 4);
        assert_eq!(edit.range, head..text.len());
        assert_eq!(edit.text, "  ");
        assert_eq!(edit.selection, None);

        let edit = tab_edit(&Rope::from(""), 0, 0, false, 16);
        assert_eq!(edit.range, 0..0);
        assert_eq!(edit.text, "                ");
        let edit = tab_edit(&text, head, head, false, 1);
        assert_eq!(edit.text, " ");
    }

    #[test]
    fn shift_tab_adjusts_each_endpoint_in_selection_order() {
        let text = Rope::from("甲\r\n    β");
        let edit = tab_edit(&text, 0, text.len(), true, 3);
        assert_eq!(edit.range, 5..8);
        assert_eq!(edit.text, "");
        assert_eq!(edit.selection, Some((0, 8)));

        let edit = tab_edit(&text, text.len(), 6, true, 3);
        assert_eq!(edit.range, 5..8);
        assert_eq!(edit.selection, Some((8, 5)));

        let edit = tab_edit(&Rope::from(" \t β"), 0, 3, true, 4);
        assert_eq!(edit.range, 0..1);
        assert_eq!(edit.selection, Some((0, 2)));
    }

    #[test]
    fn deletion_resolves_selection_and_pairs_before_seeking() {
        let text = Rope::from("甲()");
        assert_eq!(
            delete_range(&text, 0..3, true, || panic!("selection requires no seek")),
            0..3
        );
        assert_eq!(
            delete_range(&text, 4..4, true, || panic!("pair requires no seek")),
            3..5
        );
        assert_eq!(delete_range(&text, 4..4, false, || 3), 3..4);
        let escaped = Rope::from("\\()");
        assert_eq!(delete_range(&escaped, 2..2, true, || 1), 1..2);
    }

    #[test]
    fn deletion_respects_graphemes_and_document_bounds() {
        let text = Rope::from("e\u{301}\r\n");
        let end = text.len();
        assert_eq!(
            delete_range(&text, 0..0, true, || boundary(&text, 0, false)),
            0..0
        );
        assert_eq!(
            delete_range(&text, 0..0, false, || boundary(&text, 0, true)),
            0..3
        );
        assert_eq!(
            delete_range(&text, end..end, true, || boundary(&text, end, false)),
            3..end
        );
        assert_eq!(
            delete_range(&text, end..end, false, || boundary(&text, end, true)),
            end..end
        );
    }

    #[test]
    fn deletion_accepts_word_and_indexed_cluster_edges() {
        let prefix = "élan ";
        let cluster = format!("x{}", "\u{301}".repeat(projection::shape::MAX_CLUSTER));
        let source = format!("{prefix}{cluster}");
        let (app, _, editor) = crate::view::tests::mounted(&source);
        app.read(|cx| {
            let view = editor.read(cx);
            let text = &view.committed;
            let from = "é".len();
            let word_end = "élan".len();
            assert_eq!(
                delete_range(text, from..from, false, || view
                    .horizontal(from, true, true)),
                from..word_end
            );
            assert_eq!(
                delete_range(text, word_end..word_end, false, || {
                    view.horizontal(word_end, false, true)
                }),
                0..word_end
            );
            let start = prefix.len();
            let end = source.len();
            assert_eq!(
                delete_range(text, start..start, false, || view
                    .horizontal(start, true, false)),
                start..end
            );
        });
    }
}
