//! Native-pixel tiles keyed by projected rows. Only the parser worker opens
//! fonts, resolves syntax or rasterizes. The UI retains independent GPUI images.
mod glyphs;
mod layout;
mod outline;
mod render;
#[cfg(test)]
mod tests;

use super::*;
use glyphs::{Families, Glyphs};
use gpui::{Bounds, Pixels, Point, RenderImage, point, px, size};
use layout::{Grid, Layout, Row};
use parking_lot::Mutex;
use typeditor_theme::tokens::scrollbar::ScrollbarThumb;

const PITCH: usize = 3;
const EM: f32 = PITCH as f32 * 0.75;
const COLUMN_WIDTH: f64 = PITCH as f64 / 2.;
/// Solve for the columns that fit the text and its miniature side-by-side.
/// Quantize down to whole cells so the last glyph never straddles the track.
pub(super) fn columns(pane: f32, available: f32, advance: f32) -> usize {
    if pane < 520. {
        return 0;
    }
    let cell = COLUMN_WIDTH as f32;
    let visible = (available / (advance + cell)).floor().clamp(24., 120.);
    let width = (visible * cell).clamp(48., (pane * 0.14).clamp(48., 128.));
    (width / cell).floor() as usize
}

pub(super) fn width(columns: usize) -> f32 {
    columns as f32 * COLUMN_WIDTH as f32
}

const CHUNK: usize = 64;
const CACHE_LEN: usize = 512 / CHUNK;

#[derive(PartialEq, Eq)]
struct Style {
    colors: SyntaxColorTokens,
    tab: usize,
    families: Families,
    scale: u32,
    columns: usize,
}

#[derive(Clone, PartialEq, Eq)]
struct Key {
    first: usize,
    rows: Arc<[Row]>,
    phase: [u32; 2],
    style: Arc<Style>,
}

impl Key {
    fn intersects(&self, lines: &Range<usize>) -> bool {
        self.rows.iter().any(|row| lines.contains(&row.line))
    }

    fn matches(&self, first: usize, rows: &[Row], grid: Grid, style: &Style) -> bool {
        self.first == first
            && self.phase == grid.phase(first)
            && self.style.as_ref() == style
            && self.rows.as_ref() == rows
    }
}

struct Chunk {
    key: Key,
    image: Arc<RenderImage>,
}

struct Job {
    key: Key,
    cached: bool,
}

pub(super) struct Request {
    jobs: Vec<Job>,
    grid: Grid,
    glyphs: Arc<Mutex<Glyphs>>,
}

impl Request {
    pub fn invalidate(&mut self, lines: &Range<usize>) {
        for job in &mut self.jobs {
            if job.key.intersects(lines) {
                job.cached = false;
            }
        }
    }

    pub fn render(self, text: &Rope, parser: &syntax::Parser) -> ResultStrip {
        let mut glyphs = self.glyphs.lock();
        let mut chunks = Vec::new();
        for Job { key, cached } in self.jobs {
            if cached {
                continue;
            }
            glyphs.select(&key.style.families);
            let image = render::tile(&key, self.grid, text, parser, &mut glyphs);
            chunks.push(Chunk { key, image });
        }
        ResultStrip(chunks)
    }
}

pub(super) struct ResultStrip(Vec<Chunk>);

#[derive(Default)]
pub(super) struct Cache {
    glyphs: Arc<Mutex<Glyphs>>,
    style: Option<Arc<Style>>,
    chunks: Vec<Chunk>,
    layout: Layout,
    grid: Grid,
    origin: Point<Pixels>,
    columns: usize,
    families: Families,
}

impl Cache {
    pub fn reset(&mut self, cx: &mut App) {
        self.retire(None, cx);
        self.style = None;
        self.layout = Layout::default();
    }

    pub fn retire(&mut self, mut window: Option<&mut Window>, cx: &mut App) {
        for chunk in self.chunks.drain(..) {
            cx.drop_image(chunk.image, window.as_deref_mut());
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
        self.chunks.retain(|chunk| {
            if chunk.key.intersects(lines) {
                cx.drop_image(chunk.image.clone(), None);
                false
            } else {
                true
            }
        });
    }

    pub fn width(&self) -> f32 {
        width(self.columns)
    }

    pub fn set_geometry(&mut self, origin: Point<Pixels>, span: f32) {
        self.origin = origin;
        self.columns = (span / COLUMN_WIDTH as f32).round() as usize;
    }

    pub fn project(&mut self, p: &projection::SourceProjection, text: &Rope, height: f32) {
        if let Some(font) = p.minimap_font() {
            self.families.primary = font.family.clone();
            self.families.fallback = font.fallbacks.clone();
        }
        self.layout.update(p, text, height);
    }

    fn required(&self) -> impl Iterator<Item = (usize, &[Row])> {
        self.layout
            .rows
            .chunks(CHUNK)
            .enumerate()
            .map(|(i, rows)| (self.layout.first + i * CHUNK, rows))
    }

    fn cached(&self, first: usize, rows: &[Row], style: &Style) -> Option<&Chunk> {
        self.chunks
            .iter()
            .find(|chunk| chunk.key.matches(first, rows, self.grid, style))
    }

    pub fn request(
        &mut self,
        scale: f32,
        colors: SyntaxColorTokens,
        tab: usize,
    ) -> Option<Request> {
        if self.columns == 0 || self.layout.rows.is_empty() {
            return None;
        }
        self.grid = Grid::new(self.origin, scale, self.layout.window.start);
        let style = Style {
            colors,
            tab: tab.max(1),
            families: self.families.clone(),
            scale: scale.to_bits(),
            columns: self.columns,
        };
        if self.style.as_deref() != Some(&style) {
            self.style = Some(Arc::new(style));
        }
        let style = self.style.as_ref()?;
        if self.chunks.len() <= CACHE_LEN.max(self.layout.rows.len().div_ceil(CHUNK))
            && self
                .required()
                .all(|(first, rows)| self.cached(first, rows, style).is_some())
        {
            return None;
        }
        // Keep row descriptors for hits too: the parser can discover a larger
        // syntax invalidation range after this request leaves the UI thread.
        let jobs = self
            .required()
            .map(|(first, rows)| {
                if let Some(chunk) = self.cached(first, rows, style) {
                    Job {
                        key: chunk.key.clone(),
                        cached: true,
                    }
                } else {
                    Job {
                        key: Key {
                            first,
                            rows: rows.into(),
                            phase: self.grid.phase(first),
                            style: style.clone(),
                        },
                        cached: false,
                    }
                }
            })
            .collect();
        Some(Request {
            jobs,
            grid: self.grid,
            glyphs: self.glyphs.clone(),
        })
    }

    pub fn install(&mut self, result: ResultStrip, cx: &mut App) {
        let Some(style) = &self.style else {
            return;
        };
        for chunk in result.0 {
            let first = chunk.key.first;
            if !self
                .required()
                .any(|(index, rows)| chunk.key.matches(index, rows, self.grid, style))
            {
                continue;
            }
            if let Some(i) = self.chunks.iter().position(|old| old.key.first == first) {
                cx.drop_image(self.chunks.swap_remove(i).image, None);
            }
            self.chunks.push(chunk);
        }
        let limit = CACHE_LEN.max(self.layout.rows.len().div_ceil(CHUNK));
        let center = self.layout.first + self.layout.rows.len() / 2;
        let required = self.layout.first..self.layout.first + self.layout.rows.len();
        self.chunks.sort_unstable_by_key(|c| {
            (
                !required.contains(&c.key.first),
                (c.key.first + CHUNK / 2).abs_diff(center),
            )
        });
        while self.chunks.len() > limit {
            if let Some(old) = self.chunks.pop() {
                cx.drop_image(old.image, None);
            }
        }
    }

    pub fn slider(&self) -> ScrollbarThumb {
        self.layout.slider(self.grid)
    }

    pub fn target(&self, y: Pixels, text: &Rope) -> Option<(usize, usize)> {
        let row = self.layout.hit(self.grid, y)?;
        let base = text.line_start_offset(row.line);
        Some((
            row.line,
            text.floor_char_boundary((base + row.start).min(text.len())),
        ))
    }

    pub fn paint(&self, b: Bounds<Pixels>, window: &mut Window) {
        let Some(style) = &self.style else {
            return;
        };
        let grid = self.grid;
        if grid.scale != window.scale_factor() {
            return;
        }
        let logical = |edge: f64| px((edge / f64::from(grid.scale)) as f32);
        let mut clip = b;
        clip.size.height = clip.size.height.min(px(((self.layout.window.end
            - self.layout.window.start)
            * PITCH as f64) as f32));
        for (first, rows) in self.required() {
            let Some(chunk) = self.cached(first, rows, style) else {
                continue;
            };
            let top = grid.y(first as f64);
            let bottom = grid.y((first + rows.len()) as f64);
            let bounds = Bounds::new(
                point(logical(grid.x(0)), logical(top)),
                size(
                    logical(grid.width(style.columns) as f64),
                    logical(bottom - top),
                ),
            );
            let _ = window.paint_image(
                clip,
                bounds,
                Default::default(),
                chunk.image.clone(),
                0,
                false,
            );
        }
    }
}
