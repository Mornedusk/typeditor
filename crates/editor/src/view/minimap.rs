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
use layout::{Frame, Grid, Layout, Row};
use parking_lot::Mutex;
use std::cell::Cell;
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
const OVERSCAN: usize = 4;
const MAX_CHUNKS: usize = 24;
const COLD_UPLOADS_PER_FRAME: usize = 2;

static GLYPHS: std::sync::LazyLock<Arc<Mutex<Glyphs>>> = std::sync::LazyLock::new(Arc::default);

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
    last_paint: Cell<u64>,
}

#[cfg(debug_assertions)]
impl EditorView {
    /// Inspect actual image leases in cross-crate GPUI atlas regressions.
    pub fn debug_minimap_images(&self) -> impl Iterator<Item = &Arc<RenderImage>> {
        self.chrome.map.chunks.values().map(|chunk| &chunk.image)
    }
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
        let mut chunks = Vec::new();
        for Job { key, cached } in self.jobs {
            if cached {
                continue;
            }
            let image = render::tile(&key, self.grid, text, parser, &self.glyphs);
            chunks.push(Chunk {
                key,
                image,
                stale: false,
                last_paint: Cell::default(),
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

// A distant jump can miss every tile. Keep the last complete strip in the
// same slots until the worker can supply a full replacement.
struct Backing {
    rows: Range<usize>,
    stride: usize,
    grid: Grid,
}

#[derive(Default)]
pub(super) struct Cache {
    backing: Option<Backing>,
    style: Option<Arc<Style>>,
    chunks: rustc_hash::FxHashMap<usize, Chunk>,
    warm: Vec<(usize, Arc<[Row]>)>,
    neighborhood: Range<usize>,
    layout: Layout,
    frame: Frame,
    projection_changes: Option<Subscription>,
    paint_id: Cell<u64>,
    grid: Grid,
    origin: Point<Pixels>,
    columns: usize,
    families: Families,
}

impl Cache {
    pub fn prepare(&mut self, rev: FileRev, scale: f32, cx: &mut Context<EditorView>) {
        self.frame = Frame {
            rev,
            scale,
            columns: self.columns,
        };
        // A local reflow (folds, inlays, inline review) can redistribute rows
        // without changing their total. Parent-only redraws need no such fence.
        self.projection_changes
            .get_or_insert_with(|| cx.observe_self(|view, _| view.chrome.map.layout.invalidate()));
    }

    pub fn reset(&mut self, cx: &mut App) {
        self.retire(None, cx);
        self.layout = Layout::default();
    }

    pub fn retire(&mut self, window: Option<&mut Window>, cx: &mut App) {
        self.backing = None;
        self.style = None;
        self.neighborhood = 0..0;
        self.warm.clear();
        retire_chunks(self.chunks.drain().map(|(_, c)| c).collect(), window, cx);
    }

    pub fn edit(&mut self, old: &Rope, range: Range<usize>, next: &Rope) {
        self.layout.invalidate();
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

    fn neighborhood(&self, total: usize) -> Range<usize> {
        let stride = self.layout.stride();
        let visible = self.layout.rows.len().div_ceil(stride);
        if visible == 0 {
            return 0..0;
        }
        let tiles = total.div_ceil(stride);
        let count = (visible + OVERSCAN).min(MAX_CHUNKS).min(tiles);
        let first = self.layout.first / stride;
        let start = first
            .saturating_sub(count.saturating_sub(visible) / 2)
            .min(tiles - count);
        start * stride..(start + count) * stride
    }

    fn covered(&self) -> bool {
        self.style.as_deref().is_some_and(|style| {
            !self.layout.rows.is_empty()
                && self
                    .required()
                    .all(|(at, _)| self.paintable(at, style).is_some())
        })
    }

    fn retain_backing(&mut self) {
        if self.covered() {
            self.backing = Some(Backing {
                rows: self.layout.visible(),
                stride: self.layout.stride(),
                grid: self.grid,
            });
        }
    }

    pub fn trim(&mut self, cx: &mut App) {
        let stride = self.layout.stride();
        let limit = self.neighborhood.len() / stride;
        if limit == 0 || self.covered() {
            self.backing = None;
        }
        // A viewport shrink can produce only hits, with no install callback.
        let (keep, step) = if let Some(old) = &mut self.backing {
            old.rows.end = old.rows.end.min(old.rows.start + limit * old.stride);
            (&old.rows, old.stride)
        } else {
            (&self.neighborhood, stride)
        };
        let retired = self
            .chunks
            .extract_if(|at, _| !keep.contains(at) || !at.is_multiple_of(step))
            .map(|(_, chunk)| chunk)
            .collect();
        retire_chunks(retired, None, cx);
    }

    pub fn project(&mut self, p: &projection::SourceProjection, text: &Rope, height: f32) {
        if let Some(font) = p.minimap_font()
            && (self.families.primary != font.family || self.families.fallback != font.fallbacks)
        {
            self.families.primary = font.family.clone();
            self.families.fallback = font.fallbacks.clone();
            self.layout.invalidate();
        }
        self.retain_backing();
        self.warm.clear();
        let total = p.minimap_rows();
        if self.layout.update(p, text, height, self.frame) {
            self.neighborhood = self.neighborhood(total);
        }
        let Some(style) = self.style.as_deref() else {
            return;
        };
        // Fill at most four neighbors after the visible strip has backing.
        if style.columns != self.columns || !self.covered() {
            return;
        }
        let visible = self.layout.visible();
        let stride = self.layout.stride();
        for at in self.neighborhood.clone().step_by(stride) {
            if visible.contains(&at) || self.paintable(at, style).is_some_and(|c| !c.stale) {
                continue;
            }
            let rows = (at..total.min(at + stride))
                .map(|index| Layout::estimate(p, text, index))
                .collect();
            self.warm.push((at, rows));
        }
    }

    fn required(&self) -> impl Iterator<Item = (usize, &[Row])> {
        let stride = self.layout.stride();
        self.layout
            .rows
            .chunks(stride)
            .enumerate()
            .map(move |(i, rows)| (self.layout.first + i * stride, rows))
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
            glyphs: GLYPHS.clone(),
        })
    }

    pub fn install(&mut self, result: ResultStrip, cx: &mut App) {
        let mut retired = Vec::new();
        let mut stale = Vec::new();
        for chunk in result.0 {
            if !self.neighborhood.contains(&chunk.key.first)
                // Reset discards this lease even if a reactivated tab
                // immediately requests identical colors and dimensions.
                || self.style.as_ref().is_none_or(|style| !Arc::ptr_eq(style, &chunk.key.style))
            {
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
        retire_chunks(retired, None, cx);
        self.trim(cx);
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
        let (rows, stride, grid) = match &self.backing {
            Some(old) => (old.rows.clone(), old.stride, old.grid),
            None => (self.layout.visible(), self.layout.stride(), self.grid),
        };
        if grid.scale != window.scale_factor() {
            return;
        }
        let logical = |edge: f64| px((edge / f64::from(grid.scale)) as f32);
        let mut clip = b;
        clip.size.height = clip.size.height.min(px(((self.layout.window.end
            - self.layout.window.start)
            * PITCH as f64) as f32));
        // GPUI can evict inactive atlas entries. Count a returning chunk as
        // cold unless it was actually drawn in the previous paint pass.
        let previous = self.paint_id.get();
        let current = previous.wrapping_add(1);
        self.paint_id.set(current);
        let mut uploads = 0;
        let mut deferred = false;
        for first in rows.step_by(stride) {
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
            let visible = clip.intersect(&bounds);
            if visible.size.width <= px(0.) || visible.size.height <= px(0.) {
                continue;
            }
            if previous == 0 || chunk.last_paint.get() != previous {
                if uploads == COLD_UPLOADS_PER_FRAME {
                    deferred = true;
                    continue;
                }
                uploads += 1;
            }
            match window.paint_image(
                clip,
                bounds,
                Default::default(),
                chunk.image.clone(),
                0,
                false,
            ) {
                Ok(()) => chunk.last_paint.set(current),
                Err(error) => tracing::warn!(%error, "failed to paint minimap chunk"),
            }
        }
        if deferred {
            window.request_animation_frame();
        }
    }
}
