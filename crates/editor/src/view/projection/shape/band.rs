//! Keep one contiguous shaping window per logical group. The rope supplies
//! random-access estimates for cold seeks. While scrolling, actual row
//! boundaries and advances in the previous window supersede those estimates.
use super::{Group, Range, Replacement, Rope, Shaper, exposed};
use crate::view::{RopeExt, text::line_end};
use std::rc::Rc;
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

#[cfg(test)]
thread_local! {
    pub(super) static SHAPED_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The loader and incremental parser own unbounded Unicode segmentation.
/// Only exceptional clusters need an entry. Ordinary text keeps the direct
/// rope-to-shaper path, with a fixed amount of context at band boundaries.
pub(in crate::view) const MAX_CLUSTER: usize = 256;
pub(super) const MAX_RUN: usize = 4096;

#[derive(Default)]
pub(in crate::view) struct ClusterIndex {
    pub ranges: Vec<Range<usize>>,
    pub pending: Option<Range<usize>>,
}

impl ClusterIndex {
    pub fn scan(text: &str, base: usize) -> Self {
        let mut index = Self::default();
        let mut offset = base;
        for line in text.split_inclusive('\n') {
            if line.len() > MAX_CLUSTER && !line.is_ascii() {
                index
                    .ranges
                    .extend(line.grapheme_indices(true).filter_map(|(i, g)| {
                        (g.len() > MAX_CLUSTER).then_some(offset + i..offset + i + g.len())
                    }));
            }
            offset += line.len();
        }
        index
    }

    // Preserve disjoint clusters immediately. Recheck whole touched lines
    // on the parser worker: combining edits can join two previous clusters.
    pub fn edit(&mut self, range: Range<usize>, inserted: usize, text: &Rope) {
        let shift = |byte: usize| byte - range.len() + inserted;
        let first = self.ranges.partition_point(|r| r.end <= range.start);
        let end = first + self.ranges[first..].partition_point(|r| r.start < range.end);
        self.ranges.drain(first..end);
        for r in &mut self.ranges[first..] {
            *r = shift(r.start)..shift(r.end);
        }
        let mut start = range.start;
        let mut end = start + inserted;
        if let Some(old) = self.pending.take() {
            start = start.min(old.start);
            end = end.max(shift(old.end.max(range.end)));
        }
        let start = text.line_start_offset(text.offset_to_point(start).row);
        let end = text.line_start_offset(text.offset_to_point(end).row + 1);
        self.pending = Some(start..end);
    }

    pub fn install(&mut self, update: Self) {
        let Some(range) = self.pending.take() else {
            return;
        };
        let first = self.ranges.partition_point(|r| r.end <= range.start);
        let end = first + self.ranges[first..].partition_point(|r| r.start < range.end);
        self.ranges.splice(first..end, update.ranges);
    }

    pub fn edge(&self, byte: usize, forward: bool) -> Option<usize> {
        let i = self
            .ranges
            .partition_point(|r| r.end < byte || forward && r.end == byte);
        let r = self.ranges.get(i)?;
        (byte > r.start || forward && byte == r.start).then_some(if forward {
            r.end
        } else {
            r.start
        })
    }
}

// Never follow a PreContext request into an unbounded run of marks.
// Indexed clusters are slots, so a normal seek needs only one cluster of
// lookbehind. A just-pasted run can still await the next parser publication.
fn boundary(text: &Rope, byte: usize) -> Option<usize> {
    if byte == 0 || byte == text.len() {
        return Some(byte);
    }
    let start = text.floor_char_boundary(byte.saturating_sub(MAX_CLUSTER + 4));
    let end = text.floor_char_boundary((byte + 4).min(text.len()));
    let context = text.slice(start..end);
    let chunk = std::borrow::Cow::<str>::from(context);
    let mut cursor = GraphemeCursor::new(byte, text.len(), true);
    if cursor.is_boundary(&chunk, start).ok()? {
        return Some(byte);
    }
    cursor.prev_boundary(&chunk, start).ok().flatten()
}

/// Scalar ordinals ignore concealed source. Each nonempty fold/atom is one
/// indivisible slot. Neither counting nor seeking walks the source prefix.
struct Slots<'a> {
    text: &'a Rope,
    range: Range<usize>,
    base: usize,
    items: &'a [Replacement],
}

impl Slots<'_> {
    fn index(&self, byte: usize) -> usize {
        let mut at = self
            .text
            .byte_to_char_idx(byte.clamp(self.range.start, self.range.end));
        for item in self.items {
            if item.source.start >= byte {
                break;
            }
            if !item.source.is_empty() {
                let end = self.text.byte_to_char_idx(item.source.end.min(byte));
                at -= end - self.text.byte_to_char_idx(item.source.start) - 1;
            }
        }
        at - self.base
    }

    fn byte(&self, index: usize, upper: bool) -> usize {
        let mut at = self.base + index;
        for item in self.items {
            let start = self.text.byte_to_char_idx(item.source.start);
            if start >= at {
                break;
            }
            if !item.source.is_empty() {
                at += self.text.byte_to_char_idx(item.source.end) - start - 1;
            }
        }
        let b = self.text.char_to_byte_idx(at);
        if b >= self.range.end {
            return self.range.end;
        }
        let i = self.items.partition_point(|item| item.source.end < b);
        if let Some(item) = self.items.get(i)
            && item.source.start <= b
            && !item.source.is_empty()
        {
            return if b == item.source.end {
                b
            } else {
                item.source.start
            };
        }
        // The parser may still be indexing a paste. If the seek landed
        // deep inside an unknown cluster, do not invent a caret stop.
        let Some(b) = boundary(self.text, b) else {
            return if upper {
                self.items
                    .get(i)
                    .map_or(self.range.end, |item| item.source.start)
            } else {
                self.items[..i]
                    .last()
                    .map_or(self.range.start, |item| item.source.end)
            };
        };
        let b = b.max(self.range.start);
        let i = self.items.partition_point(|item| item.source.end <= b);
        self.items.get(i).map_or(b, |item| b.min(item.source.start))
    }
}

impl super::Builder<'_> {
    /// The shaped prefix has its own display length. Both hit testing and
    /// selection use the original cluster length, including omitted marks.
    pub(super) fn cluster(&mut self, range: Range<usize>) {
        let text = self.shape.text;
        let end = text.floor_char_boundary((range.start + MAX_CLUSTER).min(range.end));
        // Even fallback fonts that advance combining marks must not make a
        // single cluster wider than a typical viewport.
        let prefix: String = text.slice(range.start..end).chars().take(8).collect();
        let line = self.shape.shape(&prefix, range.start);
        let width = f32::from(line.width).max(1.);
        let stops = super::Carets(vec![super::Cluster {
            bytes: 0..range.len(),
            start: 0.,
            end: width,
        }]);
        self.fit(width);
        let ascent = f32::from(line.ascent);
        let descent = f32::from(line.descent);
        self.push(
            range,
            super::Ink::Text(Box::new(line), stops),
            width,
            ascent,
            descent,
        );
    }

    pub(super) fn text(&mut self, mut range: Range<usize>) {
        let text = self.shape.text;
        while range.len() > MAX_RUN {
            let next = text.floor_char_boundary(range.start + MAX_RUN);
            let Some(end) = boundary(text, next) else {
                // An unindexed span cannot be split here. Keep its leading
                // text and represent the unresolved suffix atomically until
                // the parser returns exact stops for this revision.
                let sample = std::borrow::Cow::<str>::from(text.slice(range.start..next));
                let at = sample
                    .grapheme_indices(true)
                    .next_back()
                    .map_or(0, |(i, _)| i);
                self.run_text(range.start..range.start + at);
                self.cluster(range.start + at..range.end);
                return;
            };
            self.run_text(range.start..end);
            range.start = end;
        }
        self.run_text(range);
    }
}

impl Shaper<'_> {
    // Let the active platform shaper resolve the direction, including
    // explicit bidi controls. Never reverse glyphs or split visual runs
    // ourselves. This only maps horizontal seeks to logical rope offsets.
    fn reversed(&self, slots: &Slots, count: usize) -> bool {
        let start = slots.range.start;
        let end = slots.byte(count.min(32), false);
        if end <= start || end - start > 128 {
            return false;
        }
        let sample = self.text.slice(start..end).to_string();
        if sample.is_ascii() || sample.contains(['\n', '\t']) {
            return false;
        }
        let line = self.shape(&sample, start);
        let glyphs = line.runs.iter().flat_map(|run| run.glyphs.iter());
        glyphs
            .clone()
            .next()
            .zip(glyphs.last())
            .is_some_and(|(first, last)| first.index > last.index)
    }

    pub(in crate::view::projection) fn group(
        &self,
        lines: Range<usize>,
        previous: Option<&Rc<Group>>,
        scroll_x: f32,
        y: f64,
        focus: Option<(usize, Option<f64>)>,
    ) -> Rc<Group> {
        let range = self.text.line_start_offset(lines.start)..line_end(self.text, lines.end - 1);
        let wrapped = self.limit.is_finite();
        let (scroll, step, viewport, cols, guard) = if wrapped {
            (
                y,
                self.step,
                self.viewport.size.height,
                (self.limit / self.advance).floor().max(1.) as usize,
                3,
            )
        } else {
            (
                f64::from(scroll_x),
                self.advance,
                self.viewport.size.width,
                1,
                24,
            )
        };
        let step = f64::from(step);
        let target = focus.map(|(byte, _)| byte);
        let align = focus.and_then(|(_, y)| y).filter(|_| wrapped);
        let size = f64::from(viewport).max(1.);
        let length = (size / step).ceil() as usize;
        let old = previous.filter(|g| {
            let (spans, items) = self.parts(g.band.clone());
            if g.replacements_epoch.get() != self.replacements_epoch {
                if g.items
                    != super::super::band_items(self.view, &self.hint_cursor, &g.band, items)
                        .as_ref()
                {
                    return false;
                }
                g.replacements_epoch.set(self.replacements_epoch);
            }
            g.spans.iter().eq(exposed(spans, &g.items))
        });
        if let Some(g) = old {
            let (lo, hi) = extent(g, wrapped);
            let (left, right) = if g.reversed {
                (g.band.end == range.end, g.band.start == range.start)
            } else {
                (g.band.start == range.start, g.band.end == range.end)
            };
            let end = if wrapped {
                g.metrics.height
            } else {
                f64::from(g.metrics.width)
            };
            let top = target
                .zip(align)
                .map_or(scroll, |(b, y)| position(g, wrapped, b) - y)
                .clamp(0., (end - size).max(0.));
            let within = target.is_none_or(|b| {
                if b < g.band.start || b > g.band.end {
                    return false;
                }
                let p = position(g, wrapped, b);
                (left || p >= top) && (right || p + step <= top + size)
            });
            if within && (left || lo + step <= top) && (right || hi >= top + size + step) {
                return g.clone();
            }
        }
        if range.len() <= (length + guard).saturating_mul(cols) {
            return Rc::new(self.build(&lines, range, 0., 0));
        }
        let slots = Slots {
            text: self.text,
            base: self.text.byte_to_char_idx(range.start),
            items: self.parts(range.clone()).1,
            range: range.clone(),
        };
        let count = slots.index(range.end);
        let reversed = !wrapped && old.map_or_else(|| self.reversed(&slots, count), |g| g.reversed);
        let flip = |n: usize| if reversed { count - n } else { n };
        let byte_at = |n, upper| slots.byte(flip(n), upper != reversed);
        let index_at = |byte| flip(slots.index(byte));
        let total = count.div_ceil(cols);
        let last = total.saturating_sub(length);
        let mut first = ((scroll / step).floor() as usize).min(last);
        if let Some(byte) = target {
            let focus = index_at(byte) / cols;
            first = align
                .map_or(first, |y| focus.saturating_sub((y / step) as usize))
                .min(focus)
                .max(focus.saturating_sub(length.saturating_sub(1)))
                .min(last);
        }
        let mut start = first.saturating_sub(guard);
        let mut stop = (first + length + guard).min(total);
        let mut from = byte_at(start * cols, false);
        // A bounded seek can reach the beginning of the logical line
        // even when the initial scalar estimate was many screens away.
        if index_at(from) == 0 {
            start = 0;
        }
        let mut origin = start as f64 * step;
        // Keep the same wrap phase and subpixel x when extending a measured
        // window. A new line break is never inferred inside a shaped cluster.
        if let Some(g) = old {
            let (lo, hi) = extent(g, wrapped);
            if origin >= lo && origin + step < hi && target.is_none_or(|b| g.band.contains(&b)) {
                if wrapped {
                    let i = g
                        .rows
                        .partition_point(|r| r.top <= origin)
                        .saturating_sub(1);
                    from = g.rows[i].source.start;
                    origin = g.rows[i].top;
                } else {
                    from = g.rows[0].hit(origin as f32, 0.);
                    origin = f64::from(g.rows[0].caret(from));
                }
                start = index_at(from) / cols;
                stop = (start + length + 2 * guard).min(total);
            }
        }
        loop {
            let end = byte_at((stop * cols).min(count), true);
            let tail = (count - index_at(end)).div_ceil(cols);
            let band = if reversed { end..from } else { from..end };
            let mut group = self.build(&lines, band, origin, tail);
            group.reversed = reversed;
            let (lo, hi) = extent(&group, wrapped);
            let focus = target.map(|b| position(&group, wrapped, b));
            let top = scroll.max(0.);
            let want = focus.map_or(top, |p| {
                align.map_or_else(|| top.min(p).max(p + step - size), |y| p - y)
            });
            let need_left = start > 0
                && index_at(from) > 0
                && (lo > want - step
                    || (tail == 0 && hi - lo < size + step)
                    || target.is_some_and(|b| if reversed { b >= from } else { b <= from }));
            let need_right = stop < total
                && tail != 0
                && (hi < want + size + step
                    || target.is_some_and(|b| if reversed { b <= end } else { b >= end }));
            if !need_left && !need_right {
                return Rc::new(group);
            }
            // A band of combining characters, narrow glyphs or ligatures
            // can cover less space than its estimate. Grow geometrically
            // until actual shaped advances cover the requested area.
            let grow = (stop - start).max(1);
            if need_left {
                start = start.saturating_sub(grow);
                from = byte_at(start * cols, false);
                start = start.min(index_at(from).div_ceil(cols));
                origin = start as f64 * step;
            }
            if need_right {
                stop = (stop + grow).min(total);
            }
        }
    }
}

fn extent(g: &Group, wrapped: bool) -> (f64, f64) {
    let first = &g.rows[0];
    if wrapped {
        let last = &g.rows[g.rows.len() - 1];
        (first.top, last.top + f64::from(last.height))
    } else {
        (
            first.pieces.first().map_or(0., |p| f64::from(p.x)),
            f64::from(first.width),
        )
    }
}

fn position(g: &Group, wrapped: bool, byte: usize) -> f64 {
    let row = g.row(byte, false);
    if wrapped {
        row.top
    } else {
        f64::from(row.caret(byte))
    }
}

#[cfg(test)]
mod tests;
