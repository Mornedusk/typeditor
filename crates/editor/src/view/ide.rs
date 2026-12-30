use super::*;
use gpui::{Bounds, Div, MouseButton, MouseMoveEvent, Pixels, div, px, rgb};

use typeditor_core::contracts::{CompletionItem, CompletionKind, ServiceError};
use typeditor_theme::contracts::{MotionKind, MotionPhase, MotionTokens, MotionTrack};

#[derive(Default)]
pub(super) struct Queries {
    pub service: Option<Arc<dyn IdeService>>,
    task: Option<Task<()>>,
    serial: u64,
    hover: Option<usize>,
    popup: Popup,
    // The application asset bundle is immutable. Probe each icon once.
    icons: std::cell::RefCell<rustc_hash::FxHashMap<&'static str, bool>>,
    pub lease: CompletionLease,
    pub bounds: Option<Bounds<Pixels>>,
}

enum Card {
    Completion(Menu),
    Documentation(usize, SharedString),
    Thumbnail(usize, Arc<gpui::RenderImage>),
}

/// Logical dismissal immediately releases input. Only the painted card and
/// its last caret rectangle outlive the query, until the exit frame.
struct Popup {
    card: Option<Card>,
    open: bool,
    anchor: Option<Bounds<Pixels>>,
    track: MotionTrack,
    times: Option<(Instant, Instant)>,
}

impl Default for Popup {
    fn default() -> Self {
        Self {
            card: None,
            open: false,
            anchor: None,
            track: MotionTrack::settled(0.),
            times: None,
        }
    }
}

impl Popup {
    fn retire(&mut self, window: Option<&mut Window>, cx: &mut App) {
        if let Some(Card::Thumbnail(_, image)) = self.card.take() {
            cx.drop_image(image, window);
        }
        self.anchor = None;
    }

    fn show(&mut self, card: Card, cx: &mut App) {
        self.retire(None, cx);
        self.card = Some(card);
        self.open = true;
    }

    fn menu(&self) -> Option<&Menu> {
        match &self.card {
            Some(Card::Completion(menu)) if self.open => Some(menu),
            _ => None,
        }
    }

    fn sample(&mut self, now: Instant, reduced: bool) -> Pixels {
        let phase = if self.open {
            MotionPhase::Enter
        } else {
            MotionPhase::Exit
        };
        let spec = MotionTokens::standard().resolve(MotionKind::Popover, phase, reduced);
        let target = f32::from(self.open);
        if self.track.target() != target {
            self.times = None;
        }
        self.track.retarget(target, spec);
        if self.track.is_active() {
            let (start, last) = self.times.get_or_insert((now, now));
            let elapsed = |t| now.saturating_duration_since(t).as_secs_f32() * 1000.;
            self.track
                .advance_with_deadline(elapsed(*last), elapsed(*start));
            *last = now;
        }
        if !self.track.is_active() {
            self.times = None;
        }
        px((1. - self.track.value()) * spec.offset_px)
    }
}

/// A publication resolves the wait once. An old last-success snapshot on a
/// failed build cannot satisfy the current query, even within the same epoch.
#[derive(Default)]
pub(super) struct CompletionLease {
    available: Option<bool>,
    retry: Option<bool>,
}

impl CompletionLease {
    fn begin(&mut self, explicit: bool) -> bool {
        self.retry = self.available.is_none().then_some(explicit);
        self.available != Some(false)
    }
    fn finish(&mut self, stale: bool) {
        if !stale {
            self.retry = None;
        }
    }
    fn resolve(&mut self, available: bool) -> Option<bool> {
        self.available = Some(available);
        self.retry.take().filter(|_| available)
    }
}

struct Menu {
    query: CursorQuery,
    items: Vec<CompletionItem>,
    selected: usize,
    rows: Vec<SharedString>,
    signature: (SharedString, Range<usize>),
    detail: Option<SharedString>,
}

impl Menu {
    fn new(query: CursorQuery, items: Vec<CompletionItem>) -> Self {
        let mut menu = Self {
            query,
            items,
            selected: 0,
            rows: Vec::with_capacity(8),
            signature: Default::default(),
            detail: None,
        };
        menu.select(0);
        menu
    }

    fn first(&self) -> usize {
        self.selected.saturating_sub(7)
    }

    fn select(&mut self, index: usize) {
        let first = self.first();
        self.selected = index;
        if self.rows.is_empty() || self.first() != first {
            self.rows.clear();
            self.rows.extend(
                self.items[self.first()..]
                    .iter()
                    .take(8)
                    .map(|item| SharedString::from(item.label.clone())),
            );
        }
        let item = &self.items[index];
        // The contract supplies the call snippet and a summary. Preserve
        // the actual parameter names when highlighting the first slot.
        let (signature, focus) = snippet(if item.insert_text.is_empty() {
            &item.label
        } else {
            &item.insert_text
        });
        self.signature = (signature.into(), focus);
        self.detail = item.detail.clone().map(Into::into);
    }
}

impl Queries {
    pub fn retire(&mut self, window: Option<&mut Window>, cx: &mut App) {
        self.popup.retire(window, cx);
    }
    pub fn intercepts(&self, k: &str) -> bool {
        self.popup.menu().is_some() && matches!(k, "up" | "down" | "tab" | "enter")
            || k == "escape" && self.active()
    }
    pub fn active(&self) -> bool {
        self.hover.is_some() || self.popup.open || self.task.is_some() || self.lease.retry.is_some()
    }
    pub fn dismiss(&mut self) {
        self.serial += 1;
        self.task = None;
        self.popup.open = false;
        self.hover = None;
        self.lease.retry = None;
    }
    pub fn new_build(&mut self) {
        let retry = self.lease.retry;
        self.dismiss();
        self.lease = CompletionLease {
            available: None,
            retry,
        };
    }
    pub fn publication(&mut self, available: bool) -> Option<bool> {
        let retry = self.lease.resolve(available);
        if !available {
            self.dismiss();
        }
        retry
    }
    fn allows_hover(&self) -> bool {
        self.popup.menu().is_none()
    }
    pub fn leave(&mut self) {
        if self.hover.is_some() {
            self.dismiss();
        }
    }
}

fn valid_query(sent: CursorQuery, current: CursorQuery, caret: usize, now: usize) -> bool {
    sent == current && caret == now
}

/// Typst snippets use named placeholders, including the empty placeholder.
/// Select the first and omit the marker syntax from all inserted text.
fn snippet(value: &str) -> (String, Range<usize>) {
    let mut rest = value;
    let mut out = String::new();
    let mut first = None;
    while let Some((prefix, tail)) = rest.split_once("${") {
        let Some((name, suffix)) = tail.split_once('}') else {
            break;
        };
        out.push_str(prefix);
        let start = out.len();
        out.push_str(name);
        first.get_or_insert(start..out.len());
        rest = suffix;
    }
    out.push_str(rest);
    let focus = first.unwrap_or(out.len()..out.len());
    (out, focus)
}

fn icon(queries: &Queries, kind: &CompletionKind, cx: &App, color: u32) -> gpui::AnyElement {
    let (path, fallback) = match kind {
        CompletionKind::Func => ("icons/completion-function.svg", "ƒ"),
        CompletionKind::Param => ("icons/completion-parameter.svg", "x:"),
        CompletionKind::Symbol(_) => ("icons/completion-symbol.svg", "∑"),
        CompletionKind::Label => ("icons/completion-label.svg", "@"),
        CompletionKind::Package => ("icons/completion-package.svg", "pkg"),
        CompletionKind::Path => ("icons/completion-path.svg", "/"),
        CompletionKind::Font => ("icons/completion-font.svg", "Aa"),
        CompletionKind::Type => ("icons/completion-type.svg", "T"),
        CompletionKind::Constant => ("icons/completion-constant.svg", "π"),
        CompletionKind::Syntax => ("icons/completion-syntax.svg", "#"),
    };
    if *queries
        .icons
        .borrow_mut()
        .entry(path)
        .or_insert_with(|| matches!(cx.asset_source().load(path), Ok(Some(_))))
    {
        gpui::svg()
            .path(path)
            .size(px(16.))
            .text_color(rgb(color))
            .into_any_element()
    } else {
        div()
            .text_color(rgb(color))
            .child(fallback)
            .into_any_element()
    }
}

impl EditorView {
    /// Explicit completion, e.g. the command palette or Ctrl+Space.
    pub fn show_completions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.schedule_completion(true, window, cx);
    }

    pub(super) fn schedule_completion(
        &mut self,
        explicit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_composing(cx) || self.ide.service.is_none() {
            return;
        }
        let head = self.selection.head_utf8;
        if !explicit {
            if head == 0 || head > self.committed.len() || !self.selected_range().is_empty() {
                return;
            }
            let ch = self
                .committed
                .char(self.committed.floor_char_boundary(head - 1));
            if !matches!(
                ch,
                '#' | '@' | '"' | '(' | ',' | ':' | '/' | '.' | ' ' | '<' | '-'
            ) && !typst_syntax::is_id_continue(ch)
            {
                return;
            }
        }
        self.ide.dismiss();
        let serial = self.ide.serial;
        if !self.ide.lease.begin(explicit) {
            return;
        }
        self.ide.task = Some(cx.spawn_in(window, async move |view, cx| {
            if !explicit {
                cx.background_executor()
                    .timer(Duration::from_millis(75))
                    .await;
            }
            // The shell advances BuildId after consuming Committed. Read the
            // wanted generation after that turn, before taking a query lease.
            let Ok(Some((service, query))) = view.update(cx, |this, cx| {
                if this.ide.serial != serial
                    || this.is_composing(cx)
                    || this.selection.head_utf8 != head
                {
                    return None;
                }
                Some((this.ide.service.clone()?, this.query(serial, head)))
            }) else {
                return;
            };
            let result = cx
                .background_spawn(async move { service.complete(query, explicit) })
                .await;
            let _ = view.update(cx, |this, cx| {
                let current = this.selection.head_utf8;
                if !valid_query(query, this.query(this.ide.serial, current), head, current)
                    || this.is_composing(cx)
                {
                    return;
                }
                this.ide.lease.finish(matches!(
                    result,
                    Err(ServiceError::Stale | ServiceError::NotReady)
                ));
                if let Ok(items) = result
                    && !items.is_empty()
                {
                    this.ide
                        .popup
                        .show(Card::Completion(Menu::new(query, items)), cx);
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    pub(super) fn pointer(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ide.allows_hover() || self.is_composing(cx) {
            return;
        }
        let byte = self.projection.hit(event.position);
        if byte > self.committed.len() || self.ide.hover == Some(byte) {
            return;
        }
        let caret = self.selection.head_utf8;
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
        if diag.is_none()
            && image.is_none()
            && (self.ide.service.is_none() || self.ide.lease.available == Some(false))
        {
            self.leave_hover(cx);
            return;
        }
        self.ide.dismiss();
        self.ide.hover = Some(byte);
        let service = self.ide.service.clone();
        let query = self.query(self.ide.serial, byte);
        self.ide.task = Some(cx.spawn_in(window, async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(280))
                .await;
            let result = cx
                .background_spawn(async move {
                    if let Some((path, provider)) = image {
                        let img = semantic::thumbnail(
                            &path,
                            query.file_id,
                            provider.as_ref(),
                            query.build_id,
                        );
                        if img.is_some() {
                            return (None, img);
                        }
                    }
                    let docs =
                        diag.or_else(|| service?.hover(query).ok().flatten().map(|h| h.text));
                    (docs, None)
                })
                .await;
            let _ = view.update(cx, |this, cx| {
                if this.ide.hover == Some(byte)
                    && !this.composing
                    && valid_query(
                        query,
                        this.query(this.ide.serial, byte),
                        caret,
                        this.selection.head_utf8,
                    )
                {
                    if let Some(img) = result.1 {
                        this.ide.popup.show(Card::Thumbnail(byte, img), cx);
                    } else if let Some(text) = result.0 {
                        this.ide
                            .popup
                            .show(Card::Documentation(byte, text.into()), cx);
                    }
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }
    pub(super) fn leave_hover(&mut self, cx: &mut Context<Self>) {
        if self.ide.hover.is_some() {
            self.ide.leave();
            cx.notify();
        }
    }
    fn diagnostic_text(&self, row: usize) -> Option<String> {
        let item = self.diagnostics.first(row..row + 1)?;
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

    fn accept(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.ide.popup.menu() else {
            return;
        };
        let head = self.selection.head_utf8;
        if self.query(self.ide.serial, head) != menu.query || self.is_composing(cx) {
            return;
        }
        let Some(item) = menu.items.get(index) else {
            return;
        };
        let range = item.replace_utf8.clone();
        let start = range.start;
        let value = if item.insert_text.is_empty() {
            &item.label
        } else {
            &item.insert_text
        };
        let (insert, selection) = snippet(value);
        self.ide.dismiss();
        self.replace(
            range,
            &insert,
            Some((start + selection.start, start + selection.end)),
            window,
            cx,
        );
        cx.notify();
    }

    pub(super) fn key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_composing(cx) {
            return;
        }
        match key {
            "space" => self.show_completions(window, cx),
            "f8" => {
                let head = self.selection.head_utf8;
                let Some(text) = self.diagnostic_text(self.committed.offset_to_point(head).row)
                else {
                    return;
                };
                self.ide.dismiss();
                self.ide
                    .popup
                    .show(Card::Documentation(head, text.into()), cx);
            }
            "escape" if self.ide.active() => self.ide.dismiss(),
            _ => {
                if !self.ide.popup.open {
                    return;
                }
                let Some(Card::Completion(menu)) = &mut self.ide.popup.card else {
                    return;
                };
                let n = menu.items.len();
                let i = menu.selected;
                match key {
                    "up" => menu.select((i + n - 1) % n),
                    "down" => menu.select((i + 1) % n),
                    "tab" | "enter" => self.accept(i, window, cx),
                    _ => return,
                }
            }
        }
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn popup(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Div> {
        let popup = &mut self.ide.popup;
        popup.card.as_ref()?;
        let open = popup.open;
        let offset_y = popup.sample(
            cx.background_executor().now(),
            self.reduced || cx.reduce_motion(),
        );
        if popup.track.is_active() {
            window.request_animation_frame();
        } else if !open {
            popup.retire(Some(window), cx);
            return None;
        }
        let room = self.ide.bounds?;
        let ui = self.palette.ui;
        let card = typeditor_theme::tokens::popup_frame(self.palette.mode)
            .absolute()
            .flex()
            .flex_col()
            .overflow_hidden()
            .text_color(rgb(ui.text_primary))
            .text_size(px(13.))
            .line_height(px(19.))
            .opacity(popup.track.value())
            .debug_selector(|| "editor-ide-popup".into())
            .when(open, |d| d.on_mouse_move(|_, _, cx| cx.stop_propagation()));
        let (offset, height, card) =
            match self.ide.popup.card.as_ref()? {
                Card::Completion(menu) => {
                    let count = menu.rows.len();
                    let first = menu.first();
                    let rows =
                        menu.rows.iter().enumerate().map(|(index, label)| {
                            let i = first + index;
                            div()
                                .id(("completion", i))
                                .flex()
                                .h(px(24.))
                                .items_center()
                                .px_2()
                                .when(i == menu.selected, |d| d.bg(rgb(ui.accent_selected)))
                                .when(open, |d| {
                                    d.cursor_pointer()
                                        .hover(move |d| d.bg(rgb(ui.accent_selected)))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, window, cx| {
                                                window.prevent_default();
                                                cx.stop_propagation();
                                                this.accept(i, window, cx);
                                            }),
                                        )
                                })
                                .child(div().w(px(28.)).text_color(rgb(ui.accent_brand)).child(
                                    icon(&self.ide, &menu.items[i].kind, cx, ui.text_secondary),
                                ))
                                .child(div().truncate().child(label.clone()))
                        });
                    let (signature, focus) = menu.signature.clone();
                    let signature = gpui::StyledText::new(signature).with_highlights(
                        (!focus.is_empty()).then_some((
                            focus,
                            gpui::HighlightStyle {
                                color: Some(rgb(ui.accent_brand).into()),
                                font_weight: Some(gpui::FontWeight::BOLD),
                                ..Default::default()
                            },
                        )),
                    );
                    let content = card.children(rows).child(
                        div()
                            .px_2()
                            .py_1()
                            .border_t_1()
                            .border_color(rgb(ui.border_subtle))
                            .child(
                                div()
                                    .truncate()
                                    .text_color(rgb(self.palette.syntax.function))
                                    .child(signature),
                            )
                            .when_some(menu.detail.clone(), |d, detail| {
                                d.child(
                                    div()
                                        .line_clamp(2)
                                        .text_color(rgb(ui.text_secondary))
                                        .child(detail),
                                )
                            }),
                    );
                    (
                        menu.query.byte_offset,
                        px(count as f32 * 24. + 70.),
                        content,
                    )
                }
                Card::Thumbnail(byte, image) => {
                    let size = image.size(0);
                    let image = image.clone();
                    let owner = cx.weak_entity();
                    let w = px(size.width.0 as f32 / self.scale.max(1.));
                    let h = px(size.height.0 as f32 / self.scale.max(1.));
                    (
                        *byte,
                        h + px(16.),
                        card.items_center().p_2().child(
                            gpui::canvas(
                                |_, _, _| (),
                                move |bounds, _, window, cx| {
                                    let _ = owner.update(cx, |editor, _| {
                                        editor.analysis.uploads.paint(bounds, &image, window)
                                    });
                                },
                            )
                            .w(w)
                            .h(h),
                        ),
                    )
                }
                Card::Documentation(byte, docs) => (
                    *byte,
                    px(174.),
                    card.child(
                        div()
                            .id("editor-documentation")
                            .p_2()
                            .max_h(px(170.))
                            .when(open, |d| d.overflow_y_scroll())
                            .child(docs.clone()),
                    ),
                ),
            };
        if open {
            self.ide.popup.anchor = self.projection.bounds(offset).or_else(|| {
                self.visible_atoms()
                    .find(|a| a.source.contains(&offset))
                    .and_then(|a| self.projection.bounds(a.source.start))
            });
        }
        let caret = self.ide.popup.anchor?;
        if !room.intersects(&caret) && !room.contains(&caret.origin) {
            return None;
        }
        let width = room.size.width.min(px(366.));
        let x = (caret.left() - room.left()).clamp(px(0.), room.size.width - width);
        let below = room.bottom() - caret.bottom();
        let above = caret.top() - room.top();
        let card = if below < height && above > below {
            card.bottom(room.bottom() - caret.top() + px(3.) - offset_y)
                .max_h(above)
        } else {
            card.top(caret.bottom() - room.top() + px(3.) - offset_y)
                .max_h(below.max(px(0.)))
        };
        Some(card.left(x).w(width))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn motion_editor_cards_stop_intercepting_at_dismissal_and_settle_without_ticks() {
        let (mut app, mut visual, editor) = crate::view::tests::mounted("example");
        let frame = |visual: &mut gpui::VisualTestContext, ms| {
            visual.executor().advance_clock(Duration::from_millis(ms));
            let n = visual.update(|window, cx| window.simulate_next_frame(cx));
            visual.run_until_parked();
            n
        };
        for completion in [false, true] {
            for open in [true, false] {
                editor.update(&mut app, |view, cx| {
                    if open {
                        let card = if completion {
                            Card::Completion(Menu::new(
                                view.query(view.ide.serial, 0),
                                vec![CompletionItem {
                                    kind: CompletionKind::Func,
                                    label: "example".into(),
                                    detail: None,
                                    insert_text: "example()".into(),
                                    replace_utf8: 0..0,
                                }],
                            ))
                        } else {
                            Card::Documentation(0, "example".into())
                        };
                        view.ide.popup.show(card, cx);
                    } else {
                        view.ide.dismiss();
                    }
                    assert_eq!(view.ide.intercepts("enter"), open && completion);
                    cx.notify();
                });
                visual.run_until_parked();
                assert!(frame(&mut visual, 16) > 0);
                app.read(|cx| {
                    let popup = &editor.read(cx).ide.popup;
                    assert!(popup.card.is_some() && popup.anchor.is_some());
                    assert!(popup.track.value() > 0. && popup.track.value() < 1.);
                });
                #[cfg(debug_assertions)]
                {
                    let actual = visual.debug_bounds("editor-ide-popup").unwrap().top();
                    app.read(|cx| {
                        let popup = &editor.read(cx).ide.popup;
                        let expected = popup.anchor.unwrap().bottom()
                            + px(3. - 4. * (1. - popup.track.value()));
                        assert!(
                            (actual - expected).abs() <= px(1.),
                            "{actual:?} vs {expected:?}"
                        );
                    });
                }
                for _ in 0..if open { 4 } else { 3 } {
                    assert!(frame(&mut visual, 25) > 0);
                }
                app.read(|cx| {
                    let popup = &editor.read(cx).ide.popup;
                    assert_eq!(popup.track.value(), f32::from(open));
                    assert_eq!(popup.card.is_some(), open);
                });
                assert_eq!(frame(&mut visual, 0), 0);
            }
        }
        for open in [true, false] {
            editor.update(&mut app, |view, cx| {
                view.set_reduce_motion(open);
                cx.set_reduce_motion(!open);
                if open {
                    view.ide
                        .popup
                        .show(Card::Documentation(0, "text".into()), cx);
                } else {
                    view.ide.dismiss();
                }
                cx.notify();
            });
            visual.run_until_parked();
            app.read(|cx| {
                let popup = &editor.read(cx).ide.popup;
                assert_eq!(popup.track.value(), f32::from(open));
                assert_eq!(popup.card.is_some(), open);
            });
            assert_eq!(frame(&mut visual, 0), 0);
        }
    }

    #[test]
    fn completion_window_tracks_keyboard_selection_and_wraparound() {
        let q = CursorQuery {
            build_id: BuildId::new(4, 1),
            query_id: 3,
            file_id: Source::detached("#").id(),
            rev: FileRev(10),
            byte_offset: 1,
        };
        let items = (0..12)
            .map(|i| CompletionItem {
                kind: CompletionKind::Func,
                label: format!("f{i}"),
                insert_text: format!("f{i}(${{文本}})"),
                detail: Some(format!("doc {i}")),
                replace_utf8: 1..1,
            })
            .collect();
        let mut menu = Menu::new(q, items);
        for index in [0, 1, 7, 8, 11, 10, 0] {
            menu.select(index);
            assert_eq!(menu.rows.len(), 8);
            assert_eq!(
                menu.rows[index - menu.first()].as_ref(),
                menu.items[index].label
            );
            assert_eq!(&menu.signature.0[menu.signature.1.clone()], "文本");
            assert_eq!(menu.detail.as_deref(), menu.items[index].detail.as_deref());
        }
    }

    #[test]
    fn failed_publication_releases_hover_and_cannot_rearm_retry() {
        let mut queries = Queries::default();
        assert!(queries.lease.begin(false));
        queries.lease.finish(true);
        assert!(queries.allows_hover());
        assert_eq!(queries.publication(false), None);
        assert!(queries.allows_hover());
        assert!(!queries.lease.begin(true));
        queries.lease.finish(true);
        assert_eq!(queries.publication(false), None);
        assert_eq!(queries.publication(true), None);
    }
    #[test]
    fn a_matching_lease_can_retry_only_once() {
        let mut queries = Queries::default();
        assert!(queries.lease.begin(true));
        queries.new_build();
        assert_eq!(queries.publication(true), Some(true));
        assert!(queries.lease.begin(true));
        queries.lease.finish(true);
        assert_eq!(queries.publication(true), None);
        assert!(queries.allows_hover());
    }
    #[test]
    fn rejects_late_query_cursor_build_and_revision() {
        let q = CursorQuery {
            build_id: BuildId::new(4, 1),
            query_id: 3,
            file_id: Source::detached("").id(),
            rev: FileRev(10),
            byte_offset: 5,
        };
        assert!(valid_query(q, q, 3, 3));
        for bad in [
            CursorQuery { query_id: 4, ..q },
            CursorQuery {
                build_id: BuildId::new(4, 2),
                ..q
            },
            CursorQuery {
                byte_offset: 1,
                ..q
            },
            CursorQuery {
                rev: FileRev(11),
                ..q
            },
        ] {
            assert!(!valid_query(q, bad, 3, 3));
        }
        assert!(!valid_query(q, q, 3, 4));
    }

    #[test]
    fn snippet_caret_is_byte_based() {
        assert_eq!(snippet("text[${中文}]${}"), ("text[中文]".into(), 5..11));
        assert_eq!(snippet("π(${})"), ("π()".into(), 3..3));
    }
}
