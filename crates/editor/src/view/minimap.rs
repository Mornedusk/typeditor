//! The parser worker paints source-aligned BGRA chunks. Only the current
//! sliding window is uploaded, as one physical-pixel image with overscan.
use super::*;
use gpui::{Bounds, Pixels, RenderImage, point, px, size};
use image::{Frame, RgbaImage};
use std::collections::VecDeque;

pub(super) const WIDTH: usize = 64;
pub(super) const PITCH: usize = 4;
const CHUNK: usize = 256;
const CACHE_LEN: usize = 8;
const STRIDE: usize = WIDTH * 4;
const ROW_BYTES: usize = STRIDE * PITCH;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Style {
    colors: SyntaxColorTokens,
    tab: usize,
}

#[derive(Clone)]
struct Chunk {
    index: usize,
    pixels: Arc<[u8]>,
}

fn wide(ch: char) -> bool {
    matches!(ch as u32, 0x1100..=0x115f | 0x2329..=0x232a | 0x2e80..=0xa4cf |
        0xac00..=0xd7a3 | 0xf900..=0xfaff | 0xfe10..=0xfe19 | 0xfe30..=0xfe6f |
        0xff01..=0xff60 | 0xffe0..=0xffe6 | 0x1f300..=0x1faff | 0x20000..=0x3ffff)
}

// Each row samples a different part of the codepoint hash. Favor caps
// and feet on the outside rows, split stems or crossbars in the middle.
// Most masks leave the rightmost pixel clear for inter-character space.
fn wide_strokes(ch: char) -> [u8; 3] {
    const TOP: [u8; 8] = [4, 6, 10, 12, 14, 14, 9, 5];
    const MIDDLE: [u8; 8] = [4, 10, 14, 6, 9, 10, 13, 14];
    const BOTTOM: [u8; 8] = [2, 6, 10, 12, 14, 10, 9, 5];
    let bits = (ch as u32).wrapping_mul(2_654_435_769) as usize;
    [
        TOP[bits >> 29],
        MIDDLE[(bits >> 26) & 7],
        BOTTOM[(bits >> 23) & 7],
    ]
}

// Three rows of coverage. The fourth scanline separates baselines.
// Narrow strokes intentionally leave air between neighboring letters.
fn glyph(ch: char) -> ([u8; 3], usize) {
    if wide(ch) {
        let rows = match ch {
            '。' | '，' | '、' => [0, 0, 4],
            '：' | '；' => [4, 0, 4],
            '（' | '《' => [2, 4, 2],
            '）' | '》' => [4, 2, 4],
            '一' => [0, 14, 0],
            '二' => [14, 0, 14],
            '三' => [14, 14, 14],
            '十' | '中' => [4, 14, 4],
            '口' => [14, 10, 14],
            _ => wide_strokes(ch),
        };
        return (rows, 4);
    }
    let rows = match ch {
        '.' | ',' => [0, 0, 2],
        ':' | ';' => [2, 0, 2],
        '\'' | '"' | '`' => [2, 0, 0],
        '-' | '~' => [0, 3, 0],
        '_' => [0, 0, 3],
        '=' => [3, 0, 3],
        '/' | '(' | ']' | '}' | '<' => [1, 2, 1],
        '\\' | ')' | '[' | '{' | '>' => [2, 1, 2],
        '+' | '*' | '#' | '$' => [2, 3, 2],
        '!' | 'i' | 'l' | 'I' | '1' | '|' => [2, 2, 2],
        '0' | '8' | 'O' => [3, 2, 3],
        '2' | '3' | '7' | '9' => [3, 1, 2],
        '4'..='6' => [2, 3, 1],
        'j' | 'g' | 'y' | 'q' => [0, 3, 1],
        'f' | 't' | 'r' => [1, 3, 2],
        'b' | 'h' | 'k' | 'p' => [2, 3, 2],
        'd' | 'A' | 'M' | 'N' => [1, 3, 3],
        'e' | 'c' | 'o' | 's' => [0, 2, 3],
        'm' | 'w' | 'u' | 'v' => [0, 3, 3],
        c if c.is_uppercase() => [3, 3, 2],
        c if c.is_alphabetic() => [0, 3, 2],
        _ => [1, 2, 1],
    };
    (rows, 2)
}

impl Chunk {
    fn intersects(&self, lines: &Range<usize>) -> bool {
        self.index >= lines.start / CHUNK && self.index < lines.end.div_ceil(CHUNK)
    }

    fn build(index: usize, text: &Rope, parser: &syntax::Parser, style: Style) -> Self {
        let start = index * CHUNK;
        let lines = start..(start + CHUNK).min(text.lines_len());
        let spans = parser.mini_spans(text, lines.clone());
        let mut pixels = vec![0; lines.len() * ROW_BYTES];
        for (row, line) in lines.enumerate() {
            let mut byte = text.line_start_offset(line);
            let mut col = 0usize;
            let mut at = spans.partition_point(|s| s.range_utf8.end <= byte);
            for ch in text.slice_line(line).chars().take(WIDTH * 2) {
                if col >= WIDTH {
                    break;
                }
                while at < spans.len() && spans[at].range_utf8.end <= byte {
                    at += 1;
                }
                let role = spans
                    .get(at)
                    .filter(|s| s.range_utf8.start <= byte)
                    .map_or(SyntaxRole::Text, |s| s.role);
                byte += ch.len_utf8();
                if ch == '\t' {
                    col = (col + 1).next_multiple_of(style.tab * 2);
                    continue;
                }
                if matches!(ch as u32,0x300..=0x36f|0xfe00..=0xfe0f|0x200b..=0x200f) {
                    continue;
                }
                let (rows, width) = glyph(ch);
                if !ch.is_whitespace() {
                    let color = projection::shape::color(style.colors, role);
                    let alpha = match role {
                        SyntaxRole::Heading | SyntaxRole::Strong => 255,
                        SyntaxRole::Text => 164,
                        SyntaxRole::Punctuation => 144,
                        _ => 214,
                    };
                    let [blue, green, red, _] = color.to_le_bytes();
                    for (y, mask) in rows.into_iter().enumerate() {
                        for x in 0..width.min(WIDTH - col) {
                            if mask & (1 << (width - x - 1)) != 0 {
                                let i = row * ROW_BYTES + y * STRIDE + (col + x) * 4;
                                pixels[i..i + 4].copy_from_slice(&[blue, green, red, alpha]);
                            }
                        }
                    }
                }
                col += width;
            }
        }
        Self {
            index,
            pixels: pixels.into(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Grid {
    width: usize,
    pitch: usize,
}
impl Grid {
    fn new(scale: f32) -> Self {
        let scale = scale.clamp(1., 4.);
        Self {
            width: (WIDTH as f32 * scale).round() as usize,
            pitch: (PITCH as f32 * scale).round() as usize,
        }
    }
}

pub(super) struct Request {
    lines: Range<usize>,
    style: Style,
    grid: Grid,
    chunks: Vec<Chunk>,
}

struct Strip {
    lines: Range<usize>,
    grid: Grid,
    image: Arc<RenderImage>,
}

pub(super) struct ResultStrip {
    chunks: Vec<Chunk>,
    style: Style,
    strip: Strip,
}

impl Request {
    pub fn invalidate(&mut self, lines: &Range<usize>) {
        self.chunks.retain(|chunk| !chunk.intersects(lines));
    }

    pub fn render(mut self, text: &Rope, parser: &syntax::Parser) -> ResultStrip {
        let mut src = RgbaImage::new(WIDTH as u32, (self.lines.len() * PITCH) as u32);
        for index in self.lines.start / CHUNK..self.lines.end.div_ceil(CHUNK) {
            let chunk = if let Some(chunk) = self.chunks.iter().find(|c| c.index == index) {
                chunk
            } else {
                self.chunks
                    .push(Chunk::build(index, text, parser, self.style));
                &self.chunks[self.chunks.len() - 1]
            };
            let base = index * CHUNK;
            let start = self.lines.start.saturating_sub(base);
            let end = (self.lines.end - base).min(CHUNK);
            let offset = base.saturating_sub(self.lines.start) * ROW_BYTES;
            let rows = &chunk.pixels[start * ROW_BYTES..end * ROW_BYTES];
            src.as_mut()[offset..offset + rows.len()].copy_from_slice(rows);
        }
        let image = if self.grid == Grid::new(1.) {
            src
        } else {
            image::imageops::resize(
                &src,
                self.grid.width as u32,
                (self.grid.pitch * self.lines.len()) as u32,
                image::imageops::FilterType::Nearest,
            )
        };
        ResultStrip {
            style: self.style,
            chunks: self.chunks,
            strip: Strip {
                lines: self.lines,
                grid: self.grid,
                image: Arc::new(RenderImage::new([Frame::new(image)])),
            },
        }
    }
}

#[derive(Default)]
pub(super) struct Cache {
    style: Option<Style>,
    chunks: VecDeque<Chunk>,
    strip: Option<Strip>,
    lines: Range<usize>,
}

impl Cache {
    pub fn reset(&mut self, cx: &mut App) {
        self.retire(None, cx);
        *self = Self::default();
    }
    pub fn retire(&mut self, window: Option<&mut Window>, cx: &mut App) {
        if let Some(old) = self.strip.take() {
            cx.drop_image(old.image, window);
        }
    }

    pub fn edit(&mut self, old: &Rope, range: Range<usize>, next: &Rope, cx: &mut App) {
        let start = old.offset_to_point(range.start).row;
        let end = if old.lines_len() == next.lines_len() {
            old.offset_to_point(range.end).row + 1
        } else {
            usize::MAX
        };
        self.invalidate(&(start..end), cx);
    }

    pub fn invalidate(&mut self, lines: &Range<usize>, cx: &mut App) {
        self.chunks.retain(|chunk| !chunk.intersects(lines));
        if self
            .strip
            .as_ref()
            .is_some_and(|s| s.lines.start < lines.end && lines.start < s.lines.end)
        {
            self.retire(None, cx);
        }
    }

    pub fn request(
        &mut self,
        view: Range<usize>,
        total: usize,
        height: f32,
        scale: f32,
        colors: SyntaxColorTokens,
        tab: usize,
    ) -> Option<Request> {
        let style = Style { colors, tab };
        if self.style != Some(style) {
            self.chunks.clear();
            self.style = Some(style);
        }
        let grid = Grid::new(scale);
        let capacity = (4096 / grid.pitch).min((2 << 20) / (4 * grid.pitch * grid.width));
        let n = total
            .min(capacity)
            .min((height * scale / grid.pitch as f32).ceil() as usize);
        if n == 0 {
            return None;
        }
        let progress = (view.start as f64 / total.saturating_sub(view.len()).max(1) as f64).min(1.);
        let start = ((total - n) as f64 * progress).round() as usize;
        self.lines = start..start + n;
        if self
            .strip
            .as_ref()
            .is_some_and(|s| s.grid == grid && s.lines.start <= start && s.lines.end >= start + n)
        {
            return None;
        }
        let ahead = ((capacity - n) / 2).min(32);
        let lines = start.saturating_sub(ahead)..(start + n + ahead).min(total);
        let indices = lines.start / CHUNK..lines.end.div_ceil(CHUNK);
        let chunks = self
            .chunks
            .iter()
            .filter(|c| indices.contains(&c.index))
            .cloned()
            .collect();
        Some(Request {
            style,
            grid,
            lines,
            chunks,
        })
    }

    pub fn install(&mut self, result: ResultStrip, cx: &mut App) {
        if self.style != Some(result.style) {
            return;
        }
        self.retire(None, cx);
        for chunk in result.chunks {
            self.chunks.retain(|c| c.index != chunk.index);
            self.chunks.push_back(chunk);
        }
        while self.chunks.len() > CACHE_LEN {
            self.chunks.pop_front();
        }
        self.strip = Some(result.strip);
    }

    /// Use the same snapped row origin and physical pitch as paint.
    pub fn line_at(&self, top: Pixels, y: Pixels, scale: f32) -> Option<usize> {
        if self.lines.is_empty() {
            return None;
        }
        let origin = (f32::from(top) * scale).round();
        let dy = f32::from(y) * scale - origin;
        let row = (dy / Grid::new(scale).pitch as f32).floor() as usize;
        Some(self.lines.start + row.min(self.lines.len() - 1))
    }

    pub fn lines(&self) -> Range<usize> {
        self.lines.clone()
    }

    pub fn paint(&self, b: Bounds<Pixels>, window: &mut Window) {
        let Some(strip) = &self.strip else {
            return;
        };
        if strip.lines.start >= self.lines.end || strip.lines.end <= self.lines.start {
            return;
        }
        let scale = window.scale_factor();
        let x = (f32::from(b.left()) * scale).round();
        let y = (f32::from(b.top()) * scale).round()
            + (strip.lines.start as f32 - self.lines.start as f32) * strip.grid.pitch as f32;
        let image_bounds = Bounds::new(
            point(px(x / scale), px(y / scale)),
            size(
                px(strip.grid.width as f32 / scale),
                px((strip.grid.pitch * strip.lines.len()) as f32 / scale),
            ),
        );
        let _ = window.paint_image(
            b,
            image_bounds,
            Default::default(),
            strip.image.clone(),
            0,
            false,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(text: &str) -> (Rope, syntax::Parser, Style) {
        let source = Source::detached(text);
        let rope = Rope::from(source.text());
        let mut parser = syntax::Parser::seeded(Some(source.clone()));
        parser.analyze(
            source.id(),
            rope.clone(),
            syntax::Request {
                rev: FileRev(1),
                visible: Vec::new(),
                cursor: 0,
            },
            Default::default(),
        );
        let style = Style {
            colors: *typeditor_theme::tokens::Theme::default().syntax(),
            tab: 2,
        };
        (rope, parser, style)
    }

    #[test]
    fn cjk_microglyphs_vary_stroke_layout_and_density_within_two_cells() {
        let masks = "一螺旋波等离子体"
            .chars()
            .map(|ch| {
                let (rows, width) = glyph(ch);
                assert_eq!(width, 4);
                assert!(rows.iter().all(|&row| row < 16));
                rows
            })
            .collect::<std::collections::HashSet<_>>();
        assert!(masks.len() >= 6);
        let densities = masks
            .iter()
            .map(|mask| mask.iter().map(|row| row.count_ones()).sum::<u32>())
            .collect::<std::collections::HashSet<_>>();
        assert!(densities.len() >= 3);
    }

    #[test]
    fn microglyphs_preserve_source_spacing_cjk_and_token_colors() {
        let (text, parser, style) = setup("  i \u{4e2d}i\n= Heading\n\t// comment\n#let n = 1\n");
        let chunk = Chunk::build(0, &text, &parser, style);
        let occupied = |line: usize, x: usize| {
            (0..PITCH).find_map(|y| {
                let i = line * ROW_BYTES + y * STRIDE + x * 4;
                (chunk.pixels[i + 3] != 0).then(|| {
                    u32::from_le_bytes([
                        chunk.pixels[i],
                        chunk.pixels[i + 1],
                        chunk.pixels[i + 2],
                        0,
                    ])
                })
            })
        };
        assert!((0..4).all(|x| occupied(0, x).is_none()));
        assert_eq!(occupied(0, 4), Some(style.colors.text));
        assert!(occupied(0, 6).is_none() && occupied(0, 7).is_none());
        assert!(occupied(0, 9).is_some());
        assert!(occupied(0, 11).is_none());
        assert_eq!(occupied(0, 12), Some(style.colors.text));
        assert_eq!(occupied(1, 4), Some(style.colors.heading));
        assert!((0..4).all(|x| occupied(2, x).is_none()));
        assert_eq!(occupied(2, 4), Some(style.colors.comment));
        assert_eq!(occupied(3, 2), Some(style.colors.keyword));
        assert_eq!(occupied(3, 18), Some(style.colors.number));
        assert!(
            chunk
                .pixels
                .as_chunks::<ROW_BYTES>()
                .0
                .iter()
                .all(|row| row[STRIDE * 3..].iter().all(|&b| b == 0))
        );
    }

    #[test]
    fn strip_overscan_chunk_reuse_and_local_edit_invalidation() {
        let app = gpui::TestAppContext::single();
        let (text, parser, style) = setup(&"abc\n".repeat(1200));
        app.update(|cx| {
            let mut cache = Cache::default();
            let request = |map: &mut Cache, first| {
                map.request(
                    first..first + 25,
                    text.lines_len(),
                    800.,
                    1.5,
                    style.colors,
                    style.tab,
                )
            };
            let initial = request(&mut cache, 0).unwrap().render(&text, &parser);
            let retained = initial.chunks[0].pixels.clone();
            cache.install(initial, cx);
            assert!(request(&mut cache, 10).is_none());
            let next = request(&mut cache, 100).unwrap().render(&text, &parser);
            assert!(Arc::ptr_eq(&retained, &next.chunks[0].pixels));
            assert_eq!(next.chunks.len(), 2);
            cache.install(next, cx);
            let byte = text.line_start_offset(270);
            let mut changed = text.clone();
            changed.replace(byte..byte + 1, "x");
            cache.edit(&text, byte..byte + 1, &changed, cx);
            assert!(cache.strip.is_none());
            let dirty = request(&mut cache, 100).unwrap();
            assert_eq!(dirty.chunks.len(), 1);
            assert!(Arc::ptr_eq(&retained, &dirty.chunks[0].pixels));
            cache.install(dirty.render(&changed, &parser), cx);
            cache.reset(cx);
            assert!(cache.strip.is_none() && cache.chunks.is_empty());
        });
    }

    #[test]
    fn seeking_uses_the_local_strip_on_first_middle_and_last_screens() {
        let mut cache = Cache::default();
        let colors = *typeditor_theme::tokens::Theme::default().syntax();
        for first in [0, 50000, 100000] {
            let _ = cache.request(first..first + 25, 100025, 800., 1.5, colors, 2);
            let start = cache.lines.start;
            assert_eq!(cache.line_at(px(10.), px(10.), 1.5), Some(start));
            assert_eq!(cache.line_at(px(10.), px(411.), 1.5), Some(start + 100));
            assert_eq!(cache.line_at(px(10.), px(810.), 1.5), Some(start + 199));
        }
        assert_eq!(cache.lines.end, 100025);
    }
}
