use super::super::{SyntaxColorTokens, SyntaxRole};
use super::{
    AtomVisual, Bounds, EditorView, Group, Ink, Metrics, Piece, Pixels, Range, Replacement, Rope,
    RopeExt, Row, ShapedLine, SyntaxSpan, Window, point, px, size,
};
use gpui::{Font, FontStyle, FontWeight, SharedString, TextRun, rgb};
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};
mod band;
use super::ReplacementKind;
pub(in crate::view) use band::{ClusterIndex, MAX_CLUSTER};
pub(super) const MAX_RUN: usize = band::MAX_RUN;

struct Cluster {
    bytes: Range<usize>,
    start: f32,
    end: f32,
}

/// Ordinary LTR text uses GPUI directly. Reordered glyphs and ligatures
/// require visual intervals for each source grapheme, including selections
/// that cross a directional boundary and have two disconnected rectangles.
#[derive(Default)]
pub(in crate::view) struct Carets(Vec<Cluster>);

impl Carets {
    fn new(line: &ShapedLine) -> Self {
        let mut glyphs = line.runs.iter().flat_map(|run| run.glyphs.iter());
        if line.text.is_ascii() && glyphs.by_ref().map(|g| g.index).eq(0..line.len()) {
            return Self::default();
        }
        let mut positions = vec![];
        for run in &line.runs {
            let rtl = run
                .glyphs
                .first()
                .zip(run.glyphs.last())
                .is_some_and(|(a, b)| a.index > b.index);
            for glyph in &run.glyphs {
                if line.text.is_char_boundary(glyph.index) && glyph.index < line.len() {
                    positions.push((glyph.index, f32::from(glyph.position.x), rtl));
                }
            }
        }
        positions.sort_by(|a, b| a.1.total_cmp(&b.1));
        positions.dedup_by_key(|g| g.0);
        let mut logical: Vec<_> = positions
            .iter()
            .enumerate()
            .map(|(i, &(b, x, rtl))| {
                let right = positions.get(i + 1).map_or(f32::from(line.width), |g| g.1);
                if rtl { (b, right, x) } else { (b, x, right) }
            })
            .collect();
        logical.sort_unstable_by_key(|&(b, ..)| b);
        logical.dedup_by_key(|g| g.0);
        if logical.is_empty() {
            return Self::default();
        }
        let mut graphemes = line.text.grapheme_indices(true).peekable();
        let mut cells: Vec<Cluster> = vec![];
        for (i, &(_, left, right)) in logical.iter().enumerate() {
            let limit = logical.get(i + 1).map_or(line.len(), |g| g.0);
            let first = cells.len();
            while let Some(&(b, s)) = graphemes.peek()
                && b < limit
            {
                cells.push(Cluster {
                    bytes: b..b + s.len(),
                    start: left,
                    end: right,
                });
                graphemes.next();
            }
            let count = cells.len() - first;
            if count == 0 {
                if let Some(previous) = cells.last_mut() {
                    previous.end = right;
                }
            } else if count > 1 {
                let width = (right - left) / count as f32;
                for (j, cell) in cells[first..].iter_mut().enumerate() {
                    cell.start = left + width * j as f32;
                    cell.end = cell.start + width;
                }
            }
        }
        Self(cells)
    }

    pub(super) fn hit(&self, line: &ShapedLine, x: f32) -> usize {
        if self.0.is_empty() {
            let i = line.closest_index_for_x(px(x));
            if i == line.len()
                && let Some(last) = line.runs.iter().rev().find_map(|run| run.glyphs.last())
                && px(x) < (last.position.x + line.width) * 0.5
            {
                return last.index;
            }
            return i;
        }
        // At a bidi boundary two different bytes can share one x. Prefer
        // the endpoint of the visual cell under the pointer.
        if let Some(cell) = self
            .0
            .iter()
            .find(|c| x >= c.start.min(c.end) && x < c.start.max(c.end))
        {
            return if (x - cell.start).abs() < (x - cell.end).abs() {
                cell.bytes.start
            } else {
                cell.bytes.end
            };
        }
        self.0
            .iter()
            .flat_map(|c| [(c.start, c.bytes.start), (c.end, c.bytes.end)])
            .min_by(|a, b| (a.0 - x).abs().total_cmp(&(b.0 - x).abs()))
            .map_or(0, |p| p.1)
    }

    pub(super) fn x(&self, line: &ShapedLine, offset: usize) -> f32 {
        if let Some(last) = self.0.last() {
            let i = self.0.partition_point(|c| c.bytes.end <= offset);
            self.0.get(i).map_or(last.end, |c| c.start)
        } else {
            f32::from(line.x_for_index(offset))
        }
    }

    pub(super) fn visual_segments(
        &self,
        range: Range<usize>,
        mut emit: impl FnMut(f32, f32),
    ) -> bool {
        if self.0.is_empty() {
            return false;
        }
        let mut pending: Option<(f32, f32)> = None;
        let first = self.0.partition_point(|c| c.bytes.end <= range.start);
        for c in &self.0[first..] {
            if c.bytes.start >= range.end {
                break;
            }
            let (a, b) = (c.start.min(c.end), c.start.max(c.end));
            match pending {
                Some((x, y)) if a <= y + 0.01 && b >= x - 0.01 => {
                    pending = Some((a.min(x), b.max(y)))
                }
                other => {
                    if let Some((x, y)) = other {
                        emit(x, y - x);
                    }
                    pending = Some((a, b));
                }
            }
        }
        if let Some((x, y)) = pending {
            emit(x, y - x);
        }
        true
    }
}

/// Skip concealed spans with a binary seek. A collapsed chapter should
/// neither duplicate its token stream nor compare it on every frame.
pub(super) fn exposed<'a>(
    mut spans: &'a [SyntaxSpan],
    mut items: &'a [Replacement],
) -> impl Iterator<Item = &'a SyntaxSpan> {
    std::iter::from_fn(move || {
        loop {
            let (span, rest) = spans.split_first()?;
            if let Some((item, remaining)) = items.split_first()
                && item.source.start <= span.range_utf8.start
            {
                items = remaining;
                let count = spans.partition_point(|s| s.range_utf8.end <= item.source.end);
                spans = &spans[count..];
                continue;
            }
            spans = rest;
            return Some(span);
        }
    })
}

pub(in crate::view) fn color(colors: SyntaxColorTokens, role: SyntaxRole) -> u32 {
    use SyntaxRole::*;
    match role {
        Text => colors.text,
        Heading => colors.heading,
        Strong => colors.strong,
        Emphasis => colors.emphasis,
        Reference => colors.reference,
        Label => colors.label,
        MathDelimiter => colors.math_delimiter,
        MathOperator => colors.math_operator,
        MathSymbol => colors.math_symbol,
        MathVariable => colors.math_variable,
        Number => colors.number,
        Keyword => colors.keyword,
        Function => colors.function,
        String => colors.string,
        Comment => colors.comment,
        Raw => colors.raw,
        Link => colors.link,
        Punctuation => colors.punctuation,
        Error => colors.error,
    }
}

pub(super) struct FontMetrics {
    size: u32,
    scale: u32,
    digit: f32,
    space: f32,
    ascent: f32,
    descent: f32,
}

impl FontMetrics {
    pub fn matches(&self, size: f32, scale: f32) -> bool {
        self.size == size.to_bits() && self.scale == scale.to_bits()
    }

    pub fn resolve(font: &Font, size: f32, window: &Window) -> Self {
        #[cfg(test)]
        super::METRIC_RESOLVES.set(super::METRIC_RESOLVES.get() + 1);
        let system = window.text_system();
        let id = system.resolve_font(font);
        let advance = |ch| f32::from(system.layout_width(id, px(size), ch));
        Self {
            size: size.to_bits(),
            scale: window.scale_factor().to_bits(),
            digit: ('0'..='9').map(advance).fold(1., f32::max),
            space: advance(' ').max(1.),
            ascent: f32::from(system.ascent(id, px(size))),
            descent: f32::from(system.descent(id, px(size))),
        }
    }
}

pub(super) struct Shaper<'a> {
    view: &'a EditorView,
    hint_cursor: super::HintCursor,
    replacements_epoch: u64,
    pub text: &'a Rope,
    pub viewport: Bounds<Pixels>,
    pub step: f32,
    review: Option<&'a super::super::diff::Review>,
    inlay_fg: u32,
    window: &'a Window,
    font: Font,
    size: f32,
    advance: f32,
    tab: f32,
    pub(super) limit: f32,
    colors: SyntaxColorTokens,
    spans: &'a [SyntaxSpan],
    items: &'a [Replacement],
    ascent: f32,
    descent: f32,
}

impl<'a> Shaper<'a> {
    pub fn baseline(&self) -> f64 {
        f64::from(geometry(self.ascent, self.descent, self.step).1)
    }

    pub fn new(
        view: &'a EditorView,
        window: &'a Window,
        bounds: Bounds<Pixels>,
        font: Font,
        metrics: &FontMetrics,
        items: &'a [Replacement],
        replacements_epoch: u64,
    ) -> Self {
        let text = view.text();
        let size_px = view.palette.metrics.editor_font_size;
        let digit = metrics.digit;
        let digits = (text.lines_len().max(1).ilog10() + 1).max(4);
        let review = (!view.ime.composing && !view.review.is_empty()).then_some(&view.review);
        let gutter = px(
            (41. + (digit * digits as f32).max(16.)).max(if review.is_some() { 80. } else { 52. }),
        );
        let rails = view.rail_width(bounds.size.width, gutter, digit);
        let width = (bounds.size.width - gutter - rails).max(px(1.));
        let viewport = Bounds::new(
            point(bounds.left() + gutter, bounds.top()),
            size(width, bounds.size.height),
        );
        Self {
            view,
            hint_cursor: Default::default(),
            replacements_epoch,
            text,
            viewport,
            review,
            inlay_fg: view.palette.surfaces.inlay_fg,
            step: view.palette.metrics.editor_line_height.max(1.),
            window,
            font,
            size: size_px,
            advance: digit,
            tab: metrics.space * view.typography.as_ref().map_or(2, |t| t.tab_width) as f32,
            limit: if view.soft_wrap {
                (f32::from(width) - 8.).max(1.)
            } else {
                f32::INFINITY
            },
            colors: view.palette.syntax,
            spans: view
                .ime
                .preedit
                .as_ref()
                .map_or(&view.decorations.spans, |p| &p.spans),
            items,
            ascent: metrics.ascent,
            descent: metrics.descent,
        }
    }

    fn parts(&self, Range { start, end }: Range<usize>) -> (&[SyntaxSpan], &[Replacement]) {
        let a = self.spans.partition_point(|s| s.range_utf8.end <= start);
        let b = self.spans.partition_point(|s| s.range_utf8.start < end);
        // Zero-width hints are merged only after this structural slice.
        let i = self.items.partition_point(|s| s.source.end <= start);
        let j = self.items.partition_point(|s| s.source.start < end);
        (&self.spans[a..b.max(a)], &self.items[i..j.max(i)])
    }

    fn run(&self, len: usize, role: SyntaxRole) -> TextRun {
        let mut font = self.font.clone();
        match role {
            SyntaxRole::Heading => font.weight = FontWeight::SEMIBOLD,
            SyntaxRole::Strong => font.weight = FontWeight::BOLD,
            SyntaxRole::Emphasis => font.style = FontStyle::Italic,
            _ => {}
        }
        TextRun {
            len,
            font,
            color: rgb(color(self.colors, role)).into(),
            underline: None,
            strikethrough: None,
            background_color: None,
        }
    }

    fn shape(&self, s: &str, base: usize) -> ShapedLine {
        #[cfg(test)]
        band::SHAPED_BYTES.with(|count| count.set(count.get() + s.len()));
        let mut runs = Vec::new();
        let mut pos = base;
        let end = base + s.len();
        let first = self.spans.partition_point(|s| s.range_utf8.end <= base);
        for span in &self.spans[first..] {
            if span.range_utf8.start >= end {
                break;
            }
            let start = span.range_utf8.start.max(pos);
            let stop = span.range_utf8.end.min(end);
            if stop <= start
                || !s.is_char_boundary(start - base)
                || !s.is_char_boundary(stop - base)
            {
                continue;
            }
            if start > pos {
                runs.push(self.run(start - pos, SyntaxRole::Text));
            }
            runs.push(self.run(stop - start, span.role));
            pos = stop;
        }
        if pos < end {
            runs.push(self.run(end - pos, SyntaxRole::Text));
        }
        self.window
            .text_system()
            .shape_line(s.to_owned().into(), px(self.size), &runs, None)
    }

    pub(super) fn review(&self) -> Option<&super::super::diff::Review> {
        self.review
    }

    pub(super) fn baseline_row_height(&self) -> f64 {
        f64::from(geometry(self.ascent, self.descent, self.step).0)
    }

    // For repeated scalars, one glyph gives a cheap bound on the probe size.
    fn deleted_repeat<'t>(&self, text: &'t str) -> Option<(usize, &'t str)> {
        let ch = text.chars().next()?;
        let scalar = &text[..ch.len_utf8()];
        let width = if ch == '\t' {
            self.tab
        } else {
            f32::from(self.shape(scalar, self.text.len()).width)
        };
        let max_probe = (self.limit / width).ceil() as usize;
        let probe = max_probe
            .saturating_add(1)
            .saturating_mul(scalar.len())
            .min(MAX_RUN);
        let end = deleted_boundary(text, probe.min(text.len())).unwrap_or(0);
        if end > scalar.len() && deleted_repeats(&text[..end], scalar) {
            let mut first = 0;
            self.deleted_breaks(&text[..end], |at| {
                if first == 0 {
                    first = at;
                }
            });
            if first > 0 {
                return Some((first, scalar));
            }
        }
        None
    }

    // Measure whole rows, leaving out the partial row at the sample edge.
    fn deleted_sample<'t>(&self, text: &'t str) -> (usize, Option<&'t str>) {
        if let Some((bytes, scalar)) = self.deleted_repeat(text) {
            return (bytes, Some(scalar));
        }
        let end = deleted_boundary(text, MAX_RUN.min(text.len())).unwrap_or(0);
        let mut last = 0;
        let mut breaks = 0;
        self.deleted_breaks(&text[..end], |at| {
            last = at;
            breaks += 1;
        });
        (
            last.checked_div(breaks)
                .unwrap_or_else(|| MAX_RUN.min(text.len()).max(1)),
            None,
        )
    }

    pub(super) fn deleted_estimate(&self, text: &str) -> usize {
        let (bytes, _) = self.deleted_sample(text);
        text.len().div_ceil(bytes).max(1)
    }

    pub(super) fn deleted_window(
        &self,
        text: &str,
        rows: Range<usize>,
        total: usize,
        anchor: Option<usize>,
    ) -> Vec<Range<usize>> {
        if rows.is_empty() {
            return Vec::new();
        }
        let anchor = anchor.filter(|&byte| text.is_char_boundary(byte));
        let (bytes, repeat) = anchor.map_or_else(
            || self.deleted_sample(text),
            |offset| {
                self.deleted_repeat(&text[offset..])
                    .map_or((0, None), |(bytes, scalar)| (bytes, Some(scalar)))
            },
        );
        if let Some(scalar) = repeat {
            let (origin, offset) = anchor.map_or((0, 0), |byte| (rows.start, byte));
            let available = (text.len() - offset).div_ceil(bytes);
            let edge = |row: usize| {
                offset
                    .saturating_add((row - origin).saturating_mul(bytes))
                    .min(text.len())
            };
            let stop = rows.end.min(origin + available);
            let (start, end) = (edge(rows.start), edge(stop));
            if start < end
                && (anchor.is_some() || total == available)
                && deleted_boundary(text, start) == Some(start)
                && deleted_boundary(text, end) == Some(end)
                && (end == text.len() || text[end..].starts_with(scalar))
                && deleted_repeats(&text[start..end], scalar)
            {
                return (rows.start..stop).map(|i| edge(i)..edge(i + 1)).collect();
            }
        }

        // The estimate locates a cold seek. A tab-heavy prefix followed
        // by CJK can have a very different byte density from the viewport.
        // As in deleted_ink, allow one full UTF-8 scalar per nominal column
        // plus context for the grapheme crossing the window's last edge.
        let columns = (self.limit / self.advance).ceil() as usize;
        let per_row = columns.saturating_mul(char::MAX.len_utf8()).min(MAX_RUN);
        let requested = rows.len();
        let seek = anchor.unwrap_or_else(|| rows.start.saturating_mul(bytes).min(text.len()));
        // One normal cluster per column is the worst case for a row of
        // monospace bases with non-advancing marks. MAX_RUN limits a single
        // shaping call, while one such row may span several calls.
        let cap = requested
            .saturating_mul(columns)
            .saturating_add(1)
            .saturating_mul(MAX_CLUSTER)
            .min(text.len());
        let mut extent = requested
            .saturating_mul(per_row)
            .saturating_add(MAX_CLUSTER)
            .min(cap);
        // Final slots in a cold seek are relative to EOF. A measured
        // anchor can cross the estimated end without changing wrap phase.
        let mut backfill = anchor.is_none() && rows.end == total && rows.start > 0;
        let mut edges = Vec::with_capacity(requested + 1);
        loop {
            let begin = if backfill { text.len() - extent } else { seek };
            let Some(start) = (if !backfill && anchor.is_some() {
                Some(begin)
            } else {
                deleted_boundary(text, begin)
            }) else {
                return Vec::new();
            };
            let limit = begin.saturating_add(extent).min(text.len());
            let end = deleted_boundary(&text[start..], limit - start).map_or_else(
                || {
                    let probe = &text[start..text.floor_char_boundary(limit)];
                    probe
                        .grapheme_indices(true)
                        .next_back()
                        .map_or(start, |(at, _)| start + at)
                },
                |end| start + end,
            );
            edges.clear();
            edges.push(start);
            self.deleted_breaks(&text[start..end], |at| edges.push(start + at));
            if end == text.len() && start < end {
                edges.push(end);
            }
            if edges.len() > requested {
                break;
            }
            if end == text.len() && !backfill {
                if anchor.is_some() || start == 0 {
                    break;
                }
                backfill = true;
                continue;
            }
            // Dense combining text may need multiple scalars per column.
            // Grow only until the measured rows fill the viewport.
            if extent == cap {
                if start == end && start < text.len() {
                    // A single exceptional grapheme spans the entire probe.
                    let sample = text[start..]
                        .char_indices()
                        .nth(8)
                        .map_or(text.len(), |(i, _)| start + i);
                    edges.push(sample);
                }
                break;
            }
            extent = extent.saturating_mul(2).min(cap);
        }
        let first = if backfill {
            edges.len().saturating_sub(requested + 1)
        } else {
            0
        };
        edges[first..]
            .windows(2)
            .take(requested)
            .map(|edge| edge[0]..edge[1])
            .collect()
    }

    pub(super) fn deleted_breaks(&self, text: &str, mut emit: impl FnMut(usize)) {
        let mut pen = 0.;
        let mut occupied = false;
        let base = self.text.len();
        // Repeated chunks (for example CJK filler text) can share their
        // advances even when they enter the row at different x positions.
        let mut cached: Option<(&str, Wrap)> = None;
        deleted_runs(text, |at, run, cluster| {
            if run == "\t" || cluster {
                let width = if cluster {
                    f32::from(self.shape(run, base).width).max(1.)
                } else {
                    self.tab_advance(pen)
                };
                if occupied && pen + width > self.limit {
                    emit(at);
                    pen = 0.;
                }
                pen += if cluster {
                    width
                } else {
                    self.tab_advance(pen)
                };
            } else {
                let wrap: &Wrap = match &mut cached {
                    Some((text, wrap)) if *text == run => wrap,
                    slot => {
                        let line = self.shape(run, base);
                        let width = f32::from(line.width);
                        if pen + width <= self.limit {
                            pen += width;
                            occupied = true;
                            return;
                        }
                        &slot.insert((run, Wrap::new(&line))).1
                    }
                };
                if pen + wrap.width > self.limit {
                    let (start, _) = wrap.breaks(run, self.limit, pen, occupied, |offset, _| {
                        emit(at + offset);
                        pen = 0.;
                    });
                    pen += if start == 0 {
                        wrap.width
                    } else if wrap.reordered {
                        f32::from(self.shape(&run[start..], base).width)
                    } else {
                        // Match the width of the source cursor's final slice.
                        let i = wrap.glyphs.partition_point(|g| g.byte < start);
                        wrap.width - wrap.glyphs.get(i).map_or(wrap.width, |g| g.x)
                    };
                } else {
                    pen += wrap.width;
                }
            }
            occupied = true;
        });
    }

    pub(super) fn deleted_ink(&self, text: &str, mut emit: impl FnMut(Ink, f32)) {
        let base = self.text.len();
        if self.limit.is_finite() {
            let mut pen = 0.;
            deleted_runs(text, |_, run, cluster| {
                if run == "\t" {
                    let width = self.tab_advance(pen);
                    pen += width;
                    emit(Ink::Tab, width);
                } else {
                    let line = self.shape(run, base);
                    let width = f32::from(line.width);
                    let width = if cluster { width.max(1.) } else { width };
                    pen += width;
                    emit(Ink::Text(Box::new(line), Carets::default()), width);
                }
            });
        } else if !text.is_empty() {
            // A baseline line without wrapping keeps its clipped fast path.
            let visible = (f32::from(self.viewport.size.width) / self.advance).ceil() as usize;
            let cap = (visible * 4 + MAX_CLUSTER).min(band::MAX_RUN);
            let clip = text.floor_char_boundary(cap.min(text.len()));
            let line = self.shape(&text[..clip], base);
            let width = f32::from(line.width);
            emit(Ink::Text(Box::new(line), Carets::default()), width);
        }
    }

    fn tab_advance(&self, pen: f32) -> f32 {
        let width = self.tab - pen.rem_euclid(self.tab);
        if pen + width == pen {
            // This stop rounds to the current pen, so advance to the following stop.
            width + self.tab
        } else {
            width
        }
    }

    fn build(&self, lines: &Range<usize>, band: Range<usize>, origin: f64, tail: usize) -> Group {
        let (spans, items) = self.parts(band.clone());
        let items = super::band_items(self.view, &self.hint_cursor, &band, items).into_owned();
        let start = band.start;
        let end = band.end;
        let first_line = if start == self.text.line_start_offset(lines.start) {
            lines.start
        } else {
            self.text.offset_to_point(start).row
        };
        let wrapped = self.limit.is_finite();
        let mut layout = Builder {
            shape: self,
            rows: vec![],
            pieces: vec![],
            start,
            line: first_line,
            first_line,
            ascent: 0.,
            descent: 0.,
            pen: if wrapped { 0. } else { origin as f32 },
            height: if wrapped { origin } else { 0. },
            width: 0.,
        };
        let mut at = start;
        for item in &items {
            layout.text(at..item.source.start);
            layout.atom(item);
            at = item.source.end;
        }
        layout.text(at..end);
        if !layout.pieces.is_empty() || layout.rows.is_empty() {
            layout.finish();
        }
        if let Some(row) = layout.rows.last_mut() {
            row.end_of_line = end == crate::view::text::line_end(self.text, lines.end - 1);
        }
        let group_start = self.text.line_start_offset(lines.start);
        if let Some(review) = self.review
            && (tail == 0 || !wrapped)
        {
            let next = self.text.line_start_offset(lines.end);
            for h in review.touching(group_start..next) {
                let range = &h.replace_utf8;
                let last = range.end.saturating_sub(usize::from(!range.is_empty()));
                if last >= group_start && (last < next || lines.end == self.text.lines_len()) {
                    layout.proposal(h, crate::view::text::line_end(self.text, lines.end - 1));
                }
            }
        }
        let skipped = if wrapped {
            (origin / f64::from(self.step)).round() as usize
        } else {
            0
        };
        let metrics = Metrics {
            bytes: self.text.line_start_offset(lines.end) - group_start,
            lines: lines.len(),
            rows: layout.rows.len() + skipped + if wrapped { tail } else { 0 },
            height: layout.height
                + if wrapped {
                    tail as f64 * f64::from(self.step)
                } else {
                    0.
                },
            width: if wrapped {
                layout.width
            } else {
                layout.width + tail as f32 * self.advance
            },
        };
        Group {
            replacements_epoch: self.replacements_epoch.into(),
            first: lines.start,
            band,
            skipped,
            reversed: false,
            metrics,
            rows: layout.rows,
            spans: exposed(spans, &items).cloned().collect(),
            items,
        }
    }
}

struct Builder<'a> {
    shape: &'a Shaper<'a>,
    rows: Vec<Row>,
    pieces: Vec<Piece>,
    start: usize,
    first_line: usize,
    line: usize,
    pen: f32,
    ascent: f32,
    descent: f32,
    height: f64,
    width: f32,
}

fn geometry(ascent: f32, descent: f32, step: f32) -> (f32, f32) {
    let height = (ascent + descent).max(step);
    (height, ascent + (height - ascent - descent) * 0.5)
}

fn deleted_repeats(text: &str, scalar: &str) -> bool {
    let chunks = text.as_bytes().chunks_exact(scalar.len());
    chunks.remainder().is_empty() && chunks.into_iter().all(|bytes| bytes == scalar.as_bytes())
}

fn deleted_boundary(text: &str, byte: usize) -> Option<usize> {
    let byte = text.floor_char_boundary(byte);
    if byte == 0 || byte == text.len() {
        return Some(byte);
    }
    // Regional indicators pair from the start of their run. Look back one
    // shaping run when checking a flag so nearby resets take precedence.
    let regional = |ch| ('\u{1f1e6}'..='\u{1f1ff}').contains(&ch);
    let lookbehind = if text[byte..].starts_with(regional) && text[..byte].ends_with(regional) {
        MAX_RUN
    } else {
        MAX_CLUSTER + 4
    };
    let start = text.floor_char_boundary(byte.saturating_sub(lookbehind));
    let end = text.floor_char_boundary(byte.saturating_add(4).min(text.len()));
    let chunk = &text[start..end];
    let mut cursor = GraphemeCursor::new(byte, text.len(), true);
    match cursor.is_boundary(chunk, start) {
        Ok(true) => Some(byte),
        Ok(false) => cursor.prev_boundary(chunk, start).ok().flatten(),
        Err(unicode_segmentation::GraphemeIncomplete::PreContext(_)) if lookbehind == MAX_RUN => {
            // A pure flag line has two four-byte indicators per flag. With
            // matching prefix and local samples, use its parity for a cold
            // estimate. A reset in the skipped middle can shift the phase.
            let scalar = '\u{1f1e6}'.len_utf8();
            let prefix = text.floor_char_boundary(start.min(MAX_CLUSTER));
            (prefix > 0
                && byte.is_multiple_of(scalar)
                && text[..prefix].chars().all(regional)
                && text[start..byte].chars().all(regional))
            .then_some(byte - byte % (2 * scalar))
        }
        Err(_) => None,
    }
}

// Shape at most one source-sized run at a time. An exceptional grapheme
// occupies one slot and uses the same bounded sample as a source cluster.
fn deleted_runs<'a>(text: &'a str, mut emit: impl FnMut(usize, &'a str, bool)) {
    if text.len() <= MAX_CLUSTER {
        deleted_text_runs(text, 0, &mut emit);
        return;
    }
    let mut start = 0;
    for (at, grapheme) in text.grapheme_indices(true) {
        let end = at + grapheme.len();
        let cluster = grapheme.len() > MAX_CLUSTER;
        if (cluster || end - start > band::MAX_RUN) && start < at {
            deleted_text_runs(&text[start..at], start, &mut emit);
            start = at;
        }
        if cluster {
            let sample_end = grapheme
                .char_indices()
                .nth(8)
                .map_or(grapheme.len(), |(i, _)| i);
            emit(at, &grapheme[..sample_end], true);
            start = end;
        }
    }
    if start < text.len() {
        deleted_text_runs(&text[start..], start, &mut emit);
    }
}

fn deleted_text_runs<'a>(
    text: &'a str,
    mut at: usize,
    emit: &mut impl FnMut(usize, &'a str, bool),
) {
    for run in text.split_inclusive('\t') {
        if let Some(prefix) = run.strip_suffix('\t') {
            if !prefix.is_empty() {
                emit(at, prefix, false);
            }
            emit(at + prefix.len(), "\t", false);
        } else {
            emit(at, run, false);
        }
        at += run.len();
    }
}

impl Builder<'_> {
    fn finish(&mut self) {
        let end = self.pieces.last().map_or(self.start, |p| p.source.end);
        if self.ascent + self.descent <= 0. {
            self.ascent = self.shape.ascent;
            self.descent = self.shape.descent;
        }
        let (height, baseline) = geometry(self.ascent, self.descent, self.shape.step);
        self.rows.push(Row {
            kind: super::RowKind::Source,
            source: self.start..end,
            pieces: std::mem::take(&mut self.pieces),
            lines: self.first_line..self.line + 1,
            top: self.height,
            height,
            baseline,
            width: self.pen,
            end_of_line: false,
            labels: Default::default(),
            sign: Default::default(),
            diagnostic: Default::default(),
        });
        self.start = end;
        self.first_line = self.line;
        self.width = self.width.max(self.pen);
        self.height += f64::from(height);
        self.pen = 0.;
        self.ascent = 0.;
        self.descent = 0.;
    }

    fn push(&mut self, source: Range<usize>, ink: Ink, width: f32, ascent: f32, descent: f32) {
        self.pieces.push(Piece {
            source,
            x: self.pen,
            width,
            ink,
        });
        self.pen += width;
        self.ascent = self.ascent.max(ascent);
        self.descent = self.descent.max(descent);
    }

    fn fit(&mut self, width: f32) {
        if !self.pieces.is_empty() && self.pen + width > self.shape.limit {
            self.finish();
        }
    }

    fn proposal(&mut self, h: &super::super::InlineDiffHunk, anchor: usize) {
        // Reuse grapheme wrapping but keep virtual lines outside the caret index.
        let first = self.rows.len();
        for line in h.inserted.lines() {
            self.fragment(line, self.shape.text.len());
            self.finish();
        }
        for row in &mut self.rows[first..] {
            row.kind = super::RowKind::Inserted;
            row.source = anchor..anchor;
            for piece in &mut row.pieces {
                piece.source = anchor..anchor;
            }
        }
        self.start = anchor;
        self.rows.push(Row {
            kind: super::RowKind::Actions(h.id),
            source: anchor..anchor,
            lines: self.line..self.line + 1,
            pieces: vec![],
            top: self.height,
            height: 28.,
            baseline: 18.,
            width: 0.,
            end_of_line: false,
            labels: Default::default(),
            sign: Default::default(),
            diagnostic: Default::default(),
        });
        self.height += 28.;
    }

    fn atom(&mut self, item: &Replacement) {
        let range = item.source.clone();
        let mut display = false;
        if matches!(item.visual, ReplacementKind::Cluster) {
            self.cluster(range);
            return;
        }
        if let ReplacementKind::Atom(AtomVisual::Hint(label, kind)) = &item.visual {
            let mut run = self.shape.window.text_style().to_run(label.len());
            let parameter = *kind == typeditor_core::lsp::LspInlayKind::Parameter;
            if parameter {
                run.font.weight = gpui::FontWeight::MEDIUM;
            }
            run.color = rgb(self.shape.inlay_fg).into();
            let line = self.shape.window.text_system().shape_line(
                label.clone(),
                px((self.shape.size - 1.5).max(10.5)),
                &[run],
                None,
            );
            let width = f32::from(line.width) + 10.;
            self.fit(width);
            // Source glyphs own row height and baseline even with a tall fallback font.
            self.push(range, Ink::Hint(Box::new(line), parameter), width, 0., 0.);
        } else if let ReplacementKind::Atom(AtomVisual::Math(list)) = &item.visual {
            display = list.display;
            if display {
                if !self.pieces.is_empty() {
                    self.finish();
                }
                self.pen =
                    ((f32::from(self.shape.viewport.size.width) - list.advance) * 0.5).max(0.);
            } else {
                self.fit(list.advance);
            }
            self.push(
                range,
                Ink::Math(list.clone()),
                list.advance,
                list.ascent,
                list.descent,
            );
        } else {
            let (label, footnote) = match &item.visual {
                ReplacementKind::Atom(AtomVisual::RefOrCitation { label, .. }) => {
                    (label.clone(), false)
                }
                ReplacementKind::Atom(AtomVisual::Footnote { label, .. }) => (label.clone(), true),
                _ => (SharedString::from("…"), false),
            };
            let label: SharedString = if label.contains(['\r', '\n']) {
                label.replace(['\r', '\n'], " ").into()
            } else {
                label
            };
            let size = self.shape.size * if footnote { 0.72 } else { 0.88 };
            let lift = if footnote { self.shape.size * 0.33 } else { 0. };
            let run = self.shape.run(label.len(), SyntaxRole::Reference);
            let line = self
                .shape
                .window
                .text_system()
                .shape_line(label, px(size), &[run], None);
            let width = f32::from(line.width) + 12.;
            self.fit(width);
            let (a, d) = (
                f32::from(line.ascent) + lift + 1.,
                f32::from(line.descent) - lift + 1.,
            );
            self.push(
                range,
                Ink::Badge {
                    line: Box::new(line),
                    lift,
                },
                width,
                a,
                d,
            );
        }
        self.line = self.shape.text.offset_to_point(item.source.end).row;
        if display {
            self.finish();
        }
    }

    fn run_text(&mut self, range: Range<usize>) {
        if range.is_empty() {
            return;
        }
        let string = self.shape.text.slice(range.clone()).to_string();
        let mut start = 0;
        for (at, _) in string.match_indices('\t') {
            self.fragment(&string[start..at], range.start + start);
            let width = self.shape.tab_advance(self.pen);
            self.fit(width);
            let b = range.start + at;
            self.push(
                b..b + 1,
                Ink::Tab,
                self.shape.tab_advance(self.pen),
                self.shape.ascent,
                self.shape.descent,
            );
            start = at + 1;
        }
        self.fragment(&string[start..], range.start + start);
    }

    fn piece(&mut self, base: usize, line: ShapedLine, direct: bool) {
        let (w, a, d) = (
            f32::from(line.width),
            f32::from(line.ascent),
            f32::from(line.descent),
        );
        let stops = if direct {
            Carets::default()
        } else {
            Carets::new(&line)
        };
        self.push(
            base..base + line.len(),
            Ink::Text(Box::new(line), stops),
            w,
            a,
            d,
        );
    }

    fn fragment(&mut self, text: &str, base: usize) {
        if text.is_empty() {
            return;
        }
        let line = self.shape.shape(text, base);
        if f32::from(line.width) + self.pen <= self.shape.limit {
            self.piece(base, line, false);
            return;
        }
        let wrap = Wrap::new(&line);
        let mut cursor = line.cursor();
        let mut start = 0;
        let (tail_start, direct) = wrap.breaks(
            text,
            self.shape.limit,
            self.pen,
            !self.pieces.is_empty(),
            |at, direct| {
                if at > start {
                    let part = if wrap.reordered {
                        self.shape.shape(&text[start..at], base + start)
                    } else {
                        cursor.take_until(at)
                    };
                    self.piece(base + start, part, direct);
                }
                self.finish();
                start = at;
            },
        );
        let tail = if wrap.reordered {
            self.shape.shape(&text[tail_start..], base + tail_start)
        } else {
            cursor.take_until(text.len())
        };
        self.piece(base + tail_start, tail, direct);
    }
}

// Break only at glyph and extended grapheme boundaries. The source builder
// uses the same decisions as the deletion index, but also needs caret stops.
struct Wrap {
    glyphs: Vec<WrapGlyph>,
    width: f32,
    reordered: bool,
    monotone: bool,
}

struct WrapGlyph {
    byte: usize,
    x: f32,
    advance: f32,
}

impl Wrap {
    fn new(line: &ShapedLine) -> Self {
        let mut glyphs: Vec<_> = line
            .runs
            .iter()
            .flat_map(|r| {
                r.glyphs.iter().map(|g| WrapGlyph {
                    byte: g.index,
                    x: f32::from(g.position.x),
                    advance: 0.,
                })
            })
            .collect();
        let reordered = !glyphs.iter().map(|g| g.byte).is_sorted();
        let width = f32::from(line.width);
        let mut x = width;
        let mut monotone = !reordered;
        for glyph in glyphs.iter_mut().rev() {
            monotone &= glyph.x <= x;
            glyph.advance = (x - glyph.x).max(0.);
            x = glyph.x;
        }
        if reordered {
            glyphs.sort_by_key(|g| g.byte);
        }
        Self {
            glyphs,
            width,
            reordered,
            monotone,
        }
    }

    fn breaks(
        &self,
        text: &str,
        limit: f32,
        mut pen: f32,
        mut occupied: bool,
        mut emit: impl FnMut(usize, bool),
    ) -> (usize, bool) {
        let glyphs = &self.glyphs;
        let mut chars = text.grapheme_indices(true).peekable();
        let mut start = 0;
        let mut width = 0.;
        let mut i = 0;
        // Wrapping already visits every grapheme. If the ordered glyphs
        // match those exact boundaries, GPUI supplies all caret stops.
        // Avoid sorting and segmenting each CJK row a second time.
        let mut direct = self.monotone;
        while let Some((at, cluster)) = chars.next() {
            let first = i;
            let end = chars.peek().map_or(text.len(), |g| g.0);
            let mut w = 0.;
            while i < glyphs.len() && glyphs[i].byte < end {
                w += glyphs[i].advance;
                i += 1;
            }
            if w > 0. && width + pen + w > limit && (start < at || occupied) {
                emit(at, direct);
                pen = 0.;
                occupied = false;
                start = at;
                width = 0.;
                direct = self.monotone;
            }
            direct &=
                i == first + 1 && glyphs[first].byte == at && cluster.chars().nth(1).is_none();
            width += w;
        }
        (start, direct)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleted_seek_backs_up_to_the_start_of_a_combining_grapheme() {
        let text = "界ae\u{301}\tאב".repeat(4096);
        let start = "界ae\u{301}\tאב".len() * 4000;
        let combined = start + "界a".len();
        let mark = combined + 1;
        let next = combined + "e\u{301}".len();
        assert_eq!(deleted_boundary(&text, start + 1), Some(start));
        assert_eq!(deleted_boundary(&text, mark), Some(combined));
        assert_eq!(deleted_boundary(&text, mark + 1), Some(combined));
        assert_eq!(deleted_boundary(&text, next), Some(next));
    }

    #[test]
    fn baseline_centers_only_unused_leading() {
        assert_eq!(geometry(15., 5., 26.), (26., 18.));
        assert_eq!(geometry(23., 11., 26.), (34., 23.));
    }

    #[test]
    fn mixed_direction_hit_and_disconnected_selection() {
        let stops = Carets(vec![
            Cluster {
                bytes: 0..1,
                start: 0.,
                end: 10.,
            },
            Cluster {
                bytes: 1..3,
                start: 30.,
                end: 20.,
            },
            Cluster {
                bytes: 3..5,
                start: 20.,
                end: 10.,
            },
        ]);
        let line = ShapedLine::default();
        assert_eq!(stops.hit(&line, 28.), 1);
        assert_eq!(stops.hit(&line, 11.), 5);
        assert_eq!(stops.hit(&line, 9.), 1);
        assert_eq!(stops.x(&line, 3), 20.);
        let mut rects = vec![];
        assert!(stops.visual_segments(0..3, |x, w| rects.push((x, w))));
        assert_eq!(rects, [(0., 10.), (20., 10.)]);
    }
}
