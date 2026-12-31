use super::*;
use image::{Frame, RgbaImage};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

// Recover hairline contrast after area sampling without a powf per pixel.
pub(super) static INK: std::sync::LazyLock<[u8; 256]> = std::sync::LazyLock::new(|| {
    std::array::from_fn(|i| {
        let boosted = ((i as f32 / 255.).powf(0.58) * 1.35).min(1.);
        (boosted * 255.).round() as u8
    })
});

fn opacity(role: SyntaxRole) -> f32 {
    match role {
        SyntaxRole::Text => 0.78,
        SyntaxRole::Heading => 1.,
        _ => 0.92,
    }
}

pub(super) fn cells(
    line: &str,
    tab: usize,
    capacity: usize,
    mut visit: impl FnMut(usize, usize, usize, &str),
) {
    let mut col = 0;
    for (offset, cluster) in line.grapheme_indices(true) {
        if col >= capacity {
            break;
        }
        if cluster == "\t" {
            col = (col + 1).next_multiple_of(tab);
            continue;
        }
        let columns = cluster.width().min(2);
        if col + columns > capacity {
            break;
        }
        if columns == 0 {
            continue;
        }
        if !cluster.starts_with(char::is_whitespace) {
            visit(col, columns, offset, cluster);
        }
        col += columns;
    }
}

struct Canvas<'a> {
    image: RgbaImage,
    grid: Grid,
    top: f64,
    glyphs: &'a mut Glyphs,
}

impl Canvas<'_> {
    fn draw(
        &mut self,
        row: usize,
        col: usize,
        columns: usize,
        cluster: &str,
        ink: (u32, SyntaxRole),
    ) {
        let cell = self.grid.cell(row, col, columns);
        let left = (self.grid.x(col) - self.grid.x(0)) as usize;
        let top = (self.grid.y(row as f64) - self.top) as usize;
        let stride = self.image.width() as usize;
        let pixels: &mut [u8] = self.image.as_mut();
        let [blue, green, red, _] = ink.0.to_le_bytes();
        let factor = opacity(ink.1);
        let mut base = false;
        for ch in cluster.chars() {
            if matches!(ch, '\u{200c}' | '\u{200d}' | '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}')
            {
                continue;
            }
            let mark = ch.width() == Some(0);
            if !mark && base {
                continue;
            }
            let Some(mask) = self.glyphs.mask(ch, cell, mark) else {
                continue;
            };
            base |= !mark;
            for (y, line) in mask.chunks_exact(cell.width).enumerate() {
                let start = ((top + y) * stride + left) * 4;
                for (x, &coverage) in line.iter().take(stride - left).enumerate() {
                    if coverage == 0 {
                        continue;
                    }
                    let i = start + 4 * x;
                    let pixel = &mut pixels[i..i + 4];
                    let alpha = (f32::from(INK[usize::from(coverage)]) * factor).round() as u8;
                    pixel.copy_from_slice(&[blue, green, red, alpha.max(pixel[3])]);
                }
            }
        }
    }
}

pub(super) fn tile(
    key: &Key,
    grid: Grid,
    text: &Rope,
    parser: &syntax::Parser,
    atlas: &Mutex<Glyphs>,
) -> Arc<RenderImage> {
    let top = grid.y(key.first as f64);
    let height = grid.y((key.first + key.rows.len()) as f64) - top;
    let image = RgbaImage::new(grid.width(key.style.columns) as u32, height as u32);
    let mut spans = Vec::new();
    // Batch contiguous lines only. A fold may skip thousands of hidden lines.
    let mut at = 0;
    while at < key.rows.len() {
        let start = key.rows[at].line;
        let mut end = start + 1;
        while at < key.rows.len() && key.rows[at].line <= end {
            end = end.max(key.rows[at].line + 1);
            at += 1;
        }
        spans.extend(parser.mini_spans(text, start..end, key.style.columns));
    }
    let source = parser.source();
    // Keep allocation and syntax traversal independent across parser workers.
    let mut glyphs = atlas.lock();
    glyphs.select(&key.style.families);
    let mut canvas = Canvas {
        image,
        grid,
        top,
        glyphs: &mut glyphs,
    };
    let mut span = 0;
    for (i, row) in key.rows.iter().enumerate() {
        let base = text.line_start_offset(row.line);
        let end = text::line_end(text, row.line);
        let start = text.floor_char_boundary((base + row.start).min(end));
        let stop = text.floor_char_boundary(base.saturating_add(row.end).min(end));
        if start >= stop {
            continue;
        }
        // The parser and Rope belong to the same revision. Borrow even very
        // long lines and stop grapheme iteration at the last visible column.
        let Some(line) = source
            .as_ref()
            .and_then(|source| source.text().get(start..stop))
        else {
            continue;
        };
        cells(
            line,
            key.style.tab,
            key.style.columns,
            |col, columns, byte, cluster| {
                let byte = byte + start;
                while span < spans.len() && spans[span].range_utf8.end <= byte {
                    span += 1;
                }
                let role = spans
                    .get(span)
                    .filter(|s| s.range_utf8.start <= byte)
                    .map_or(SyntaxRole::Text, |s| s.role);
                canvas.draw(
                    key.first + i,
                    col,
                    columns,
                    cluster,
                    (projection::shape::color(key.style.colors, role), role),
                );
            },
        );
    }
    Arc::new(RenderImage::new([Frame::new(canvas.image)]))
}
