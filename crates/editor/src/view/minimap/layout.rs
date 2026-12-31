//! Project the visible strip and estimate only uncached nearby tiles. The editor
//! owns the row tree, including estimates for unmeasured source intervals.
use super::{
    CHUNK, COLUMN_WIDTH, FileRev, MAX_CHUNKS, PITCH, Rope, RopeExt, outline::Cell, projection,
};
use gpui::{Bounds, Pixels, Point};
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

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct Frame {
    pub rev: FileRev,
    pub scale: f32,
    pub columns: usize,
}

#[derive(PartialEq)]
struct LayoutKey {
    frame: Frame,
    height: f32,
    viewport: Bounds<Pixels>,
    origin_x: Pixels,
    scroll: (f64, f64),
    total: usize,
}

#[derive(Default)]
pub(super) struct Layout {
    key: Option<LayoutKey>,
    pub rows: Vec<Row>,
    pub first: usize,
    pub window: Range<f64>,
    viewport: Range<f64>,
}

impl Layout {
    // Reserve one slot for a partial leading strip. On unusually tall
    // displays group whole 64-row strips so all visible rows still fit.
    pub fn stride(&self) -> usize {
        let rows = (self.window.end - self.window.start).round() as usize;
        rows.div_ceil(MAX_CHUNKS - 1).max(1).next_multiple_of(CHUNK)
    }

    pub fn visible(&self) -> Range<usize> {
        self.first..self.first + self.rows.len()
    }

    pub fn invalidate(&mut self) {
        self.key = None;
    }

    pub fn update(
        &mut self,
        p: &projection::SourceProjection,
        text: &Rope,
        height: f32,
        frame: Frame,
    ) -> bool {
        let total = p.minimap_rows();
        let key = LayoutKey {
            frame,
            height,
            viewport: p.viewport,
            origin_x: p.origin_x(),
            scroll: p.scroll_metrics(),
            total,
        };
        if self.key.as_ref() == Some(&key) && !self.rows.is_empty() {
            return false;
        }
        let (scroll, extent) = key.scroll;
        self.key = Some(key);
        let n = total.min((height / PITCH as f32).floor() as usize);
        self.rows.clear();
        self.window = 0.0..0.0;
        if n == 0 || text.len() == 0 {
            return true;
        }
        let mut visible = p.rows();
        let Some((head, y)) = visible.next() else {
            return true;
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
        let progress = (scroll / (extent - f64::from(height)).max(f64::EPSILON)).clamp(0., 1.);
        let span = self.viewport.end - self.viewport.start;
        let start =
            (self.viewport.start - progress * (n as f64 - span)).clamp(0., (total - n) as f64);
        self.window = start..start + n as f64;
        let stride = self.stride();
        self.first = start as usize / stride * stride;
        let end = total.min((self.window.end.ceil() as usize).next_multiple_of(stride));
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
                Self::estimate(p, text, index)
            };
            self.rows.push(row);
        }
        true
    }

    pub fn estimate(p: &projection::SourceProjection, text: &Rope, index: usize) -> Row {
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
            // Translate the strip in whole device pixels. A fractional
            // pitch must not invalidate every cached glyph during scrolling.
            y: snap(physical(origin.y)) - snap(start * PITCH as f64 * f64::from(scale)),
        }
    }

    fn column(self, c: usize) -> f64 {
        self.x + COLUMN_WIDTH * c as f64 * f64::from(self.scale)
    }
    fn row(self, r: f64) -> f64 {
        PITCH as f64 * r * f64::from(self.scale)
    }
    pub fn x(self, c: usize) -> f64 {
        snap(self.column(c))
    }
    pub fn y(self, r: f64) -> f64 {
        self.y + snap(self.row(r))
    }
    pub fn width(self, columns: usize) -> usize {
        (self.x(columns) - self.x(0)) as usize
    }
    pub fn phase(self, row: usize) -> [u32; 2] {
        [phase(self.x), phase(self.row(row as f64))]
    }
    pub fn cell(self, row: usize, col: usize, columns: usize) -> Cell {
        Cell {
            width: (self.x(col + columns) - self.x(col)) as usize,
            height: (self.y((row + 1) as f64) - self.y(row as f64)) as usize,
            columns,
            scale: self.scale.to_bits(),
            phase: [phase(self.column(col)), phase(self.row(row as f64))],
        }
    }
}
