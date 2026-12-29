//! The overview shares the projection's measured scroll extent. The parser
//! builds a bounded strip of source lines off-thread, never a second document.
use super::*;
use gpui::{
    Bounds, Div, Hsla, MouseButton, MouseDownEvent, Pixels, Point, div, fill, point, px, quad, rgb,
    size,
};

const TRACK: f32 = 10.;
const MAP: f32 = 64.;
const MAX_LINES: usize = 512;

#[derive(Default)]
pub(super) struct Miniature {
    first: usize,
    rows: Vec<(u8, u8, SyntaxRole)>,
}
impl Miniature {
    pub fn new(text: &Rope, lines: Range<usize>, spans: &[SyntaxSpan]) -> Self {
        let first = lines.start;
        let rows = lines
            .map(|line| {
                let offset = text.line_start_offset(line);
                let chars = text.slice_line(line);
                let mut indent = 0;
                let mut start = offset;
                let mut pad = 0;
                let mut width = 0;
                let mut leading = true;
                for c in chars.chars().take(96) {
                    if leading && c.is_whitespace() {
                        indent += if c == '\t' { 4 } else { 1 };
                        pad = indent;
                        start += c.len_utf8();
                    } else {
                        leading = false;
                        if !c.is_whitespace() {
                            width = indent + if c.is_ascii() { 1 } else { 2 };
                        }
                        indent += if c.is_ascii() { 1 } else { 2 };
                    }
                }
                let i = spans.partition_point(|s| s.range_utf8.end <= start);
                let role = spans[i..]
                    .iter()
                    .take(12)
                    .take_while(|s| s.range_utf8.start < offset + chars.len())
                    .find(|s| !matches!(s.role, SyntaxRole::Text | SyntaxRole::Punctuation))
                    .map_or(SyntaxRole::Text, |s| s.role);
                (pad.min(80) as u8, width.min(96) as u8, role)
            })
            .collect();
        Self { first, rows }
    }
}

#[derive(Default)]
pub(super) struct Chrome {
    pub menu: Option<Point<Pixels>>,
    pub action_hover: Option<(u64, bool)>,
    disabled: bool,
    hover: bool,
    drag: Option<(bool, f32)>,
    visible: bool,
    lines: Range<usize>,
    viewport: Range<usize>,
    cached: Option<(FileRev, Miniature)>,
}

impl Chrome {
    pub fn dismiss(&mut self) {
        self.menu = None;
        self.action_hover = None;
        self.drag = None;
        self.hover = false;
    }
    pub fn request(
        &mut self,
        viewport: Range<usize>,
        total: usize,
        rev: FileRev,
    ) -> Option<Range<usize>> {
        if !self.visible {
            return None;
        }
        let n = total.min(MAX_LINES);
        let first = viewport.start;
        let visible = viewport.len();
        self.viewport = viewport;
        let progress = first as f64 / total.saturating_sub(visible).max(1) as f64;
        let start = ((total - n) as f64 * progress).round().min(first as f64) as usize;
        let start = start.min(total - n);
        self.lines = start..start + n;
        if let Some((r, m)) = &self.cached
            && *r == rev
            && m.first <= start
            && m.first + m.rows.len() >= self.lines.end
        {
            return None;
        }
        Some(start.saturating_sub(96)..(self.lines.end + 96).min(total))
    }
    pub fn over_rail(&self) -> bool {
        self.hover || self.scrubbing()
    }
    pub fn scrubbing(&self) -> bool {
        self.drag.is_some()
    }
    fn map_slider(&self, height: f32) -> Slider {
        let step = height / self.lines.len().max(1) as f32;
        let span = (self.viewport.len() as f32 * step).max(4.).min(height);
        let travel = (height - span).max(0.);
        Slider {
            top: (self.viewport.start.saturating_sub(self.lines.start) as f32 * step).min(travel),
            height: span,
            travel,
        }
    }
    pub fn install(&mut self, rev: FileRev, map: Miniature) {
        self.cached = Some((rev, map));
    }
}

#[derive(Clone, Copy)]
struct Slider {
    top: f32,
    height: f32,
    travel: f32,
}
impl Slider {
    fn new(height: f32, scroll: f64, total: f64) -> Self {
        let track = height.max(0.);
        let viewport = f64::from(track);
        let total = total.max(viewport).max(1.);
        let height = ((viewport * viewport / total) as f32).max(32.).min(track);
        let travel = track - height;
        let progress = (scroll / (total - viewport).max(f64::EPSILON)).clamp(0., 1.);
        Self {
            top: travel * progress as f32,
            height,
            travel,
        }
    }
    fn position(self, y: f32, grab: f32) -> f64 {
        if self.travel <= 0. {
            return 0.;
        }
        f64::from(((y - grab) / self.travel).clamp(0., 1.))
    }
}

const MENU: [(TextKey, &str); 9] = [
    (TextKey::JumpToPreview, "icons/jump-preview.svg"),
    (TextKey::Cut, "icons/cut.svg"),
    (TextKey::Copy, "icons/copy.svg"),
    (TextKey::Paste, "icons/paste.svg"),
    (TextKey::SelectAll, "icons/select-all.svg"),
    (TextKey::FormatDocument, "icons/format.svg"),
    (TextKey::ToggleInlineMath, "icons/inline-math.svg"),
    (TextKey::ToggleInlayHints, "icons/inlay-hints.svg"),
    (TextKey::ToggleMinimap, "icons/minimap.svg"),
];

impl EditorView {
    /// Narrow panes automatically hide the overview, retaining this preference.
    pub fn set_minimap_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.chrome.disabled == enabled {
            self.chrome.disabled = !enabled;
            self.chrome.dismiss();
            cx.notify();
        }
    }
    pub(super) fn text_room(&self, mut b: Bounds<Pixels>) -> Bounds<Pixels> {
        let map = !self.chrome.disabled && b.size.width >= px(520.);
        b.size.width = (b.size.width - px(TRACK + if map { MAP } else { 0. })).max(px(0.));
        b
    }
    pub(super) fn update_rail(&mut self, b: Bounds<Pixels>) {
        self.chrome.visible = !self.chrome.disabled && b.size.width >= px(520.);
    }
    fn slider(&self, b: Bounds<Pixels>) -> Slider {
        let (y, h) = self.projection.scroll_metrics();
        Slider::new(f32::from(b.size.height), y, h)
    }
    pub(super) fn paint_rail(&self, b: Bounds<Pixels>, window: &mut Window) {
        let ui = self.palette.ui;
        let x = b.right() - px(TRACK);
        let slider = self.slider(b);
        let strong = self.chrome.hover || self.chrome.drag.is_some();
        let rect = |left: Pixels, y: f32, w: f32, h: f32| {
            Bounds::new(point(left, b.top() + px(y)), size(px(w), px(h)))
        };
        if self.chrome.visible {
            let left = x - px(MAP);
            window.paint_quad(fill(
                rect(left, 0., MAP, f32::from(b.size.height)),
                rgb(ui.bg_editor),
            ));
            if let Some((_, map)) = &self.chrome.cached {
                let step = f32::from(b.size.height) / self.chrome.lines.len().max(1) as f32;
                for (i, line) in self.chrome.lines.clone().enumerate() {
                    let Some(&(start, end, role)) = map.rows.get(line.wrapping_sub(map.first))
                    else {
                        continue;
                    };
                    if end <= start {
                        continue;
                    }
                    let tint = Hsla::from(rgb(projection::shape::color(self.palette.syntax, role)));
                    let alpha = if role == SyntaxRole::Text { 0.46 } else { 0.85 };
                    let y = ((i as f32 + 0.5) * step).floor();
                    window.paint_quad(fill(
                        rect(
                            left + px(3. + f32::from(start) * 0.6),
                            y,
                            (f32::from(end - start) * 0.6).max(1.),
                            1.,
                        ),
                        tint.opacity(alpha),
                    ));
                }
            }
            let slider = self.chrome.map_slider(f32::from(b.size.height));
            let accent = Hsla::from(rgb(ui.accent_fg));
            window.paint_quad(quad(
                rect(left, slider.top, MAP, slider.height),
                px(3.),
                accent.opacity(if strong { 0.20 } else { 0.11 }),
                px(1.),
                accent.opacity(0.42),
                Default::default(),
            ));
        }
        if slider.travel > 0. {
            let color = Hsla::from(rgb(ui.text_muted));
            window.paint_quad(
                fill(
                    rect(x + px(2.), slider.top, TRACK - 4., slider.height),
                    color.opacity(if strong { 1. } else { 0.85 }),
                )
                .corner_radii(px(6.)),
            );
        }
        for &(fraction, severity) in &self.diagnostics.ticks {
            window.paint_quad(fill(
                rect(
                    x,
                    fraction * (f32::from(b.size.height) - 2.).max(0.),
                    TRACK,
                    2.,
                ),
                diagnostics::color(ui, severity),
            ));
        }
    }
    pub(super) fn rail_down(&mut self, p: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        let Some(b) = self.ide.bounds else {
            return false;
        };
        if p.x < self.text_room(b).right() {
            return false;
        }
        let map = p.x < b.right() - px(TRACK);
        let slider = if map {
            self.chrome.map_slider(f32::from(b.size.height))
        } else {
            self.slider(b)
        };
        let y = f32::from(p.y - b.top());
        let grab = if (slider.top..slider.top + slider.height).contains(&y) {
            y - slider.top
        } else {
            slider.height / 2.
        };
        self.chrome.drag = Some((map, grab));
        self.ide.dismiss();
        if !(slider.top..slider.top + slider.height).contains(&y) {
            self.projection.scrub(slider.position(y, grab));
        }
        cx.notify();
        true
    }
    pub(super) fn end_scrub(&mut self, cx: &mut Context<Self>) {
        if self.chrome.drag.take().is_some() {
            cx.notify();
        }
    }
    pub(super) fn leave_rail(&mut self, cx: &mut Context<Self>) {
        let action = self.chrome.action_hover.take();
        if std::mem::take(&mut self.chrome.hover) || action.is_some() {
            cx.notify();
        }
    }
    pub(super) fn rail_move(&mut self, p: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        let Some(b) = self.ide.bounds else {
            return false;
        };
        let hover = p.x >= self.text_room(b).right();
        if self.chrome.hover != hover {
            self.chrome.hover = hover;
            if hover {
                self.leave_hover(cx);
            }
            cx.notify();
        }
        if let Some((map, grab)) = self.chrome.drag {
            let slider = if map {
                self.chrome.map_slider(f32::from(b.size.height))
            } else {
                self.slider(b)
            };
            let progress = slider.position(f32::from(p.y - b.top()), grab);
            self.projection.scrub(progress);
            cx.notify();
            return true;
        }
        hover || self.chrome.menu.is_some()
    }
    pub(super) fn open_context(
        &mut self,
        e: &MouseDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(room) = self.ide.bounds else {
            return;
        };
        if self.composing {
            return;
        }
        self.focus(w, cx);
        let at = self.projection.hit(e.position).min(self.committed.len());
        if !self.selected_range().contains(&at) && e.position.x < self.text_room(room).right() {
            self.select(at, at, false, w, cx);
        }
        self.follow = None;
        self.ide.dismiss();
        self.chrome.menu = Some(e.position - room.origin);
        cx.stop_propagation();
        cx.notify();
    }
    fn menu_action(&mut self, key: TextKey, w: &mut Window, cx: &mut Context<Self>) {
        self.chrome.menu = None;
        match key {
            TextKey::JumpToPreview => {
                self.cursor_serial = self.cursor_serial.wrapping_add(1);
                cx.emit(JumpToPreview(
                    self.query(self.cursor_serial, self.selection.head_utf8),
                ));
            }
            TextKey::Cut => self.copy_selection(true, w, cx),
            TextKey::Copy => self.copy_selection(false, w, cx),
            TextKey::Paste => self.paste_clipboard(w, cx),
            TextKey::SelectAll => self.select(0, self.committed.len(), true, w, cx),
            TextKey::FormatDocument => {
                self.format_document(w, cx);
            }
            TextKey::ToggleInlineMath => {
                let mut config = self.concealment_config();
                config.math_mode = if config.math_mode == MathConcealMode::Off {
                    MathConcealMode::All
                } else {
                    MathConcealMode::Off
                };
                self.set_concealment_config(config, cx);
            }
            TextKey::ToggleInlayHints => {
                let mut config = self.inlay_hints_config();
                config.enabled = !config.enabled;
                self.set_inlay_hints(config, cx);
            }
            TextKey::ToggleMinimap => self.set_minimap_enabled(self.chrome.disabled, cx),
            _ => return,
        }
        cx.notify();
    }
    pub(super) fn context_menu(&self, cx: &Context<Self>) -> Option<Div> {
        let pos = self.chrome.menu?;
        let bounds = self.ide.bounds?;
        let ui = self.palette.ui;
        let width = px(212.).min(bounds.size.width);
        let row = px(24.).min(((bounds.size.height - px(35.)) / MENU.len() as f32).max(px(1.)));
        let height = row * MENU.len() as f32 + px(35.);
        let mut menu = div()
            .absolute()
            .w(width)
            .left(pos.x.min(bounds.size.width - width).max(px(0.)))
            .top(pos.y.min(bounds.size.height - height).max(px(0.)))
            .flex()
            .flex_col()
            .p(px(6.))
            .rounded(px(10.))
            .shadow_md()
            .border_1()
            .border_color(rgb(ui.border_strong))
            .bg(rgb(ui.bg_elevated))
            .text_color(rgb(ui.text_primary))
            .text_size(px(13.))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.chrome.menu = None;
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_move(|_, _, cx| cx.stop_propagation());
        for (index, (key, path)) in MENU.into_iter().enumerate() {
            if matches!(index, 1 | 5 | 6) {
                menu = menu.child(div().h(px(1.)).my(px(3.)).bg(rgb(ui.border_subtle)));
            }
            menu = menu.child(
                div()
                    .id(("editor-action", index))
                    .h(row)
                    .flex()
                    .items_center()
                    .px_2()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(move |d| d.bg(rgb(ui.accent_selected)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, w, cx| {
                            w.prevent_default();
                            cx.stop_propagation();
                            this.menu_action(key, w, cx);
                        }),
                    )
                    .gap(px(8.))
                    .child(
                        gpui::svg()
                            .path(path)
                            .size(px(16.))
                            .text_color(rgb(ui.text_secondary)),
                    )
                    .child(self.strings.text(key).to_owned()),
            );
        }
        Some(menu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn proportional_track_and_deep_scrub_round_trip() {
        let slider = Slider::new(800., 1_000_000., 2_000_800.);
        assert_eq!(slider.height, 32.);
        assert_eq!(slider.position(slider.top + 8., 8.), 0.5);
        assert_eq!(slider.position(-5., 1.), 0.);
        assert_eq!(slider.position(814., 1.), 1.);
        assert_eq!(Slider::new(800., 0., 1600.).height, 400.);
        assert_eq!(Slider::new(18., 0., 10.).travel, 0.);
    }
    #[test]
    fn overview_uses_typst_syntax_and_skips_blank_lines() {
        let source = Source::detached("= 标题\n  // comment\n\n普通段落\n");
        let text = Rope::from(source.text());
        let mut parser = syntax::Parser::seeded(Some(source.clone()));
        parser.analyze(
            source.id(),
            text.clone(),
            syntax::Request {
                rev: FileRev::default(),
                visible: Vec::new(),
                cursor: 0,
            },
            Default::default(),
        );
        let map = parser.miniature(&text, 0..4);
        assert_eq!(map.rows[0].2, SyntaxRole::Heading);
        assert_eq!(map.rows[1].0, 2);
        assert_eq!(map.rows[1].2, SyntaxRole::Comment);
        assert_eq!(map.rows[2].1, 0);
        assert_eq!(map.rows[3].2, SyntaxRole::Text);
    }

    #[test]
    fn deep_overview_is_bounded_and_reuses_neighbouring_rows() {
        let mut rail = Chrome {
            visible: true,
            ..Default::default()
        };
        let lines = rail
            .request(49000..49036, 50000, FileRev::default())
            .unwrap();
        let slider = rail.map_slider(1024.);
        assert_eq!(slider.height, 72.);
        assert!(slider.top > 900. && slider.top + slider.height <= 1024.);
        assert!(lines.contains(&49000) && lines.len() <= MAX_LINES + 192);
        rail.install(
            FileRev::default(),
            Miniature {
                first: lines.start,
                rows: vec![(0, 1, SyntaxRole::Text); lines.len()],
            },
        );
        assert!(
            rail.request(49010..49046, 50000, FileRev::default())
                .is_none()
        );
        assert!(rail.request(300..336, 50000, FileRev::default()).is_some());
    }
}
