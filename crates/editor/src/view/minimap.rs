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

#[derive(Clone, Copy, PartialEq)]
pub(super) struct MaxWidth(f32);

impl Default for MaxWidth {
    fn default() -> Self {
        Self(88.)
    }
}

impl MaxWidth {
    pub fn new(px: f32) -> Self {
        if px.is_nan() {
            Self::default()
        } else {
            Self(px.clamp(48., 160.))
        }
    }
}

/// Solve for the columns that fit the text and its miniature side-by-side.
/// Quantize down to whole cells so the last glyph never straddles the track.
pub(super) fn columns(pane: f32, available: f32, advance: f32, limit: MaxWidth) -> usize {
    if pane < 520. {
        return 0;
    }
    let cell = COLUMN_WIDTH as f32;
    let visible = (available / (advance + cell)).floor().clamp(24., 120.);
    let width = (visible * cell).clamp(48., (pane * 0.14).clamp(48., limit.0));
    (width / cell).floor() as usize
}

pub(super) fn width(columns: usize) -> f32 {
    columns as f32 * COLUMN_WIDTH as f32
}

const CHUNK: usize = 64;
const CACHE_LEN: usize = 256;
const WARM_BATCH: usize = 16;

#[derive(PartialEq, Eq)]
struct Style {
    colors: SyntaxColorTokens,
    tab: usize,
    families: Families,
    scale: u32,
    columns: usize,
}

impl Style {
    fn same_ink(&self, other: &Self) -> bool {
        self.scale == other.scale
            && self.tab == other.tab
            && self.families == other.families
            && self.colors == other.colors
    }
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
    stale: bool,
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
            chunks.push(Chunk {
                key,
                image,
                stale: false,
            });
        }
        ResultStrip(chunks)
    }
}

pub(super) struct ResultStrip(Vec<Chunk>);

// GPUI can queue an Arc for a window currently being updated. Keep a lease
// until those GPU retirements have run, then release the full batch off-thread.
fn retire_chunks(chunks: Vec<Chunk>, mut window: Option<&mut Window>, cx: &mut App) {
    if chunks.is_empty() {
        return;
    }
    for chunk in &chunks {
        cx.drop_image(chunk.image.clone(), window.as_deref_mut());
    }
    cx.defer(move |cx| cx.background_spawn(async move { drop(chunks) }).detach());
}

#[derive(Default)]
pub(super) struct Cache {
    glyphs: Arc<Mutex<Glyphs>>,
    style: Option<Arc<Style>>,
    chunks: rustc_hash::FxHashMap<usize, Chunk>,
    warm: Vec<(usize, Arc<[Row]>)>,
    neighborhood: Range<usize>,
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

    pub fn retire(&mut self, window: Option<&mut Window>, cx: &mut App) {
        self.warm.clear();
        retire_chunks(self.chunks.drain().map(|(_, c)| c).collect(), window, cx);
    }

    pub fn edit(&mut self, old: &Rope, range: Range<usize>, next: &Rope) {
        let start = old.offset_to_point(range.start).row;
        let end = if old.lines_len() == next.lines_len() {
            old.offset_to_point(range.end).row + 1
        } else {
            usize::MAX
        };
        self.invalidate(&(start..end));
    }

    pub fn invalidate(&mut self, lines: &Range<usize>) {
        for chunk in self.chunks.values_mut() {
            chunk.stale |= chunk.key.intersects(lines);
        }
    }

    pub fn width(&self) -> f32 {
        width(self.columns)
    }

    pub fn set_geometry(&mut self, origin: Point<Pixels>, span: f32) {
        self.origin = origin;
        let columns = (span / COLUMN_WIDTH as f32).round() as usize;
        if columns != self.columns {
            self.columns = columns;
            for chunk in self.chunks.values_mut() {
                chunk.stale = true;
            }
        }
    }

    pub fn project(&mut self, p: &projection::SourceProjection, text: &Rope, height: f32) {
        if let Some(font) = p.minimap_font() {
            self.families.primary = font.family.clone();
            self.families.fallback = font.fallbacks.clone();
        }
        self.layout.update(p, text, height);
        self.warm.clear();
        let total = p.minimap_rows();
        let tiles = total.div_ceil(CHUNK);
        let first = self.layout.first / CHUNK;
        let visible = self.layout.rows.len().div_ceil(CHUNK);
        let start = first
            .saturating_sub(CACHE_LEN.saturating_sub(visible) / 2)
            .min(tiles.saturating_sub(CACHE_LEN));
        let end = tiles.min(start + CACHE_LEN);
        self.neighborhood = start * CHUNK..end * CHUNK;
        let Some(style) = self.style.as_deref() else {
            return;
        };
        // Publish the visible strip first. Once it has backing, fill outward
        // in bounded batches without rebuilding offscreen hits every draw.
        if visible == 0
            || style.columns != self.columns
            || self
                .required()
                .any(|(at, _)| self.paintable(at, style).is_none())
        {
            return;
        }
        for distance in 0..CACHE_LEN {
            let ahead = first + visible + distance;
            let behind = first.checked_sub(distance + 1);
            if ahead >= end && behind.is_none_or(|i| i < start) {
                break;
            }
            for tile in [Some(ahead), behind].into_iter().flatten() {
                let at = tile * CHUNK;
                if !self.neighborhood.contains(&at)
                    || self.paintable(at, style).is_some_and(|c| !c.stale)
                {
                    continue;
                }
                let rows = (at..total.min(at + CHUNK))
                    .map(|index| Layout::estimate(p, text, index))
                    .collect();
                self.warm.push((at, rows));
                if self.warm.len() == WARM_BATCH {
                    return;
                }
            }
        }
    }

    fn required(&self) -> impl Iterator<Item = (usize, &[Row])> {
        self.layout
            .rows
            .chunks(CHUNK)
            .enumerate()
            .map(|(i, rows)| (self.layout.first + i * CHUNK, rows))
    }

    /// One slot per document strip. The outgoing texture remains valid for
    /// presentation while its source or measured wrap descriptors refresh.
    fn paintable(&self, first: usize, style: &Style) -> Option<&Chunk> {
        self.chunks
            .get(&first)
            .filter(|c| c.key.style.same_ink(style))
    }

    fn cached(&self, first: usize, rows: &[Row], style: &Style) -> Option<&Chunk> {
        self.paintable(first, style)
            .filter(|chunk| !chunk.stale && chunk.key.matches(first, rows, self.grid, style))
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
        if self.warm.is_empty()
            && self
                .required()
                .all(|(first, rows)| self.cached(first, rows, style).is_some())
        {
            return None;
        }
        // Keep row descriptors for hits too: the parser can discover a larger
        // syntax invalidation range after this request leaves the UI thread.
        let mut jobs: Vec<_> = self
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
        jobs.extend(self.warm.drain(..).map(|(first, rows)| Job {
            key: Key {
                first,
                rows,
                phase: self.grid.phase(first),
                style: style.clone(),
            },
            cached: false,
        }));
        Some(Request {
            jobs,
            grid: self.grid,
            glyphs: self.glyphs.clone(),
        })
    }

    pub fn install(&mut self, result: ResultStrip, cx: &mut App) {
        let mut retired = Vec::new();
        let mut stale = Vec::new();
        for chunk in result.0 {
            if self.style.as_ref() != Some(&chunk.key.style) {
                stale.push(chunk);
                continue;
            }
            if let Some(old) = self.chunks.insert(chunk.key.first, chunk) {
                retired.push(old);
            }
        }
        if !stale.is_empty() {
            cx.background_spawn(async move { drop(stale) }).detach();
        }
        if self.chunks.len() > CACHE_LEN {
            let center = self.layout.first + self.layout.rows.len() / 2;
            let mut order: Vec<_> = self.chunks.keys().copied().collect();
            order.sort_unstable_by_key(|&at| {
                (
                    self.neighborhood.contains(&at),
                    std::cmp::Reverse((at + CHUNK / 2).abs_diff(center)),
                )
            });
            for at in order.into_iter().take(self.chunks.len() - CACHE_LEN) {
                if let Some(old) = self.chunks.remove(&at) {
                    retired.push(old);
                }
            }
        }
        retire_chunks(retired, None, cx);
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
        for (first, _) in self.required() {
            let Some(chunk) = self.paintable(first, style) else {
                continue;
            };
            let top = grid.y(first as f64);
            // Keep outgoing strips at native pixel size. GPUI clips them
            // against the current rail, including during a width transition.
            let pixels = chunk.image.size(0);
            let bounds = Bounds::new(
                point(logical(grid.x(0)), logical(top)),
                size(
                    logical(f64::from(pixels.width.0)),
                    logical(f64::from(pixels.height.0)),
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
