//! Project only the on-screen strip and its immediate neighbours. The editor
//! owns the row tree, including estimates for unmeasured source intervals.
use super::{CACHE_LEN, CHUNK, PITCH, Rope, RopeExt, WIDTH, outline::Cell, projection};
use gpui::{Pixels, Point};
use std::ops::Range;
use typeditor_theme::tokens::scrollbar::ScrollbarThumb;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Row {
    pub line: usize,
    // Offsets relative to the source line survive unrelated upstream edits.
    pub start: usize,
    pub end: usize,
}

impl Row {
    fn full(line: usize) -> Self {
        Self {
            line,
            start: 0,
            end: usize::MAX,
        }
    }
}

#[derive(Default)]
pub(super) struct Layout {
    pub rows: Vec<Row>,
    pub first: usize,
    pub window: Range<f64>,
    viewport: Range<f64>,
}

impl Layout {
    pub fn update(&mut self, p: &projection::SourceProjection, text: &Rope, height: f32) {
        let total = p.minimap_rows();
        let n = total.min((height / PITCH as f32).floor() as usize);
        self.rows.clear();
        self.window = 0.0..0.0;
        if n == 0 || text.len() == 0 {
            return;
        }
        let mut visible = p.rows();
        let Some((head, y)) = visible.next() else {
            return;
        };
        let first = p.minimap_first(text);
        let mut count = 1;
        let mut tail = (head, y);
        for pair in visible {
            count += 1;
            tail = pair;
        }
        let clipped_top = (f32::from(p.viewport.top() - y) / head.height).clamp(0., 1.);
        let clipped_bottom =
            (1. - f32::from(p.viewport.bottom() - tail.1) / tail.0.height).clamp(0., 1.);
        self.viewport = first as f64 + f64::from(clipped_top)
            ..(first + count) as f64 - f64::from(clipped_bottom);
        let (scroll, extent) = p.scroll_metrics();
        let progress = (scroll / (extent - f64::from(height)).max(f64::EPSILON)).clamp(0., 1.);
        let span = self.viewport.end - self.viewport.start;
        let start =
            (self.viewport.start - progress * (n as f64 - span)).clamp(0., (total - n) as f64);
        self.window = start..start + n as f64;
        let first_tile = start as usize / CHUNK;
        let last_tile = (self.window.end.ceil() as usize).div_ceil(CHUNK);
        let spare = CACHE_LEN.saturating_sub(last_tile - first_tile);
        let before = usize::from(spare > 1 && first_tile > 0);
        self.first = (first_tile - before) * CHUNK;
        let end = total.min((last_tile + usize::from(spare > before)) * CHUNK);
        let mut measured = p.rows();
        for index in self.first..end {
            let row = if (first..first + count).contains(&index) {
                let (row, _) = measured.next().expect("measured viewport row");
                let line = row.lines.start;
                let base = text.line_start_offset(line);
                if row.kind != projection::RowKind::Source {
                    Row {
                        line,
                        start: 0,
                        end: 0,
                    }
                } else if row.source.start > base
                    && p.minimap_prefix(text, line) == index
                    && p.minimap_prefix(text, row.lines.end) == index + 1
                {
                    // Horizontal virtualization can start shaping well into an
                    // unwrapped line. Its overview still begins at column zero.
                    Row::full(line)
                } else {
                    Row {
                        line,
                        start: row.source.start.saturating_sub(base),
                        end: if row.end_of_line {
                            usize::MAX
                        } else {
                            row.source.end.saturating_sub(base)
                        },
                    }
                }
            } else {
                let (line, group) = p.minimap_line(text, index);
                if index == group {
                    Row::full(line)
                } else {
                    // A measured wrap may be outside the retained display
                    // list. Use its share of the line, never duplicate a row.
                    let next = p.minimap_prefix(text, line + 1);
                    let length = text.line_start_offset(line + 1) - text.line_start_offset(line);
                    let at = |i: usize| (i - group).saturating_mul(length) / (next - group).max(1);
                    Row {
                        line,
                        start: at(index).min(length),
                        end: at(index + 1).min(length),
                    }
                }
            };
            self.rows.push(row);
        }
    }

    pub fn slider(&self, grid: Grid) -> ScrollbarThumb {
        if self.rows.is_empty() {
            return ScrollbarThumb::default();
        }
        let offset = |row| (grid.y(row) - grid.y(self.window.start)) as f32 / grid.scale;
        let height = offset(self.window.end);
        let top = offset(self.viewport.start);
        let span = (offset(self.viewport.end) - top).max(8.).min(height);
        let travel = (height - span).max(0.);
        ScrollbarThumb {
            top: top.clamp(0., travel),
            height: span,
            travel,
        }
    }

    pub fn hit(&self, grid: Grid, y: Pixels) -> Option<Row> {
        if self.rows.is_empty() {
            return None;
        }
        let target = f64::from(f32::from(y) * grid.scale);
        let mut lo = self.window.start.floor() as usize;
        let mut hi = self.window.end.ceil() as usize;
        while lo + 1 < hi {
            let mid = (lo + hi) / 2;
            if grid.y(mid as f64) <= target {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        self.rows.get(lo - self.first).copied()
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct Grid {
    pub scale: f32,
    x: f64,
    y: f64,
    origin_y: f64,
}

fn phase(edge: f64) -> u32 {
    ((edge - snap(edge)) as f32).to_bits()
}

// Resolve half-pixel ties toward the same edge even for overscan above y=0.
fn snap(value: f64) -> f64 {
    (value + 0.5).floor()
}

impl Grid {
    pub fn new(origin: Point<Pixels>, scale: f32, start: f64) -> Self {
        let physical = |v: Pixels| f64::from(f32::from(v)) * f64::from(scale);
        Self {
            scale,
            x: physical(origin.x),
            y: physical(origin.y) - start * PITCH as f64 * f64::from(scale),
            origin_y: physical(origin.y),
        }
    }

    fn column(self, c: usize) -> f64 {
        self.x + 2. * c as f64 * f64::from(self.scale)
    }
    fn row(self, r: f64) -> f64 {
        self.y + PITCH as f64 * r * f64::from(self.scale)
    }
    pub fn x(self, c: usize) -> f64 {
        snap(self.column(c))
    }
    pub fn y(self, r: f64) -> f64 {
        snap(self.row(r))
    }
    pub fn width(self) -> usize {
        (self.x(WIDTH / 2) - self.x(0)) as usize
    }
    pub fn phase(self, row: usize) -> [u32; 2] {
        [phase(self.x), self.row_phase(row)]
    }
    fn row_phase(self, row: usize) -> u32 {
        // At integral device pitches scrolling translates every shared edge
        // by the same whole pixels. Keep ink fixed inside each moving tile.
        if (PITCH as f32 * self.scale).fract() == 0. {
            phase(self.origin_y)
        } else {
            phase(self.row(row as f64))
        }
    }
    pub fn cell(self, row: usize, col: usize, columns: usize) -> Cell {
        Cell {
            width: (self.x(col + columns) - self.x(col)) as usize,
            height: (self.y((row + 1) as f64) - self.y(row as f64)) as usize,
            columns,
            scale: self.scale.to_bits(),
            phase: [phase(self.column(col)), self.row_phase(row)],
        }
    }
}
