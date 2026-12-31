//! Scan-convert the nonzero winding fill in device space. A scanline owns
//! its lower endpoint only, so adjoining curves never double-count vertices.
use ttf_parser::{Face, GlyphId, OutlineBuilder};

const SAMPLES: usize = 8;

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
pub(super) struct Cell {
    pub width: usize,
    pub height: usize,
    pub columns: usize,
    pub scale: u32,
    pub phase: [u32; 2],
}

type Point = (f32, f32);

struct Outline {
    pen: Point,
    start: Point,
    origin: Point,
    unit: f32,
    crossings: Vec<Vec<(f32, i32)>>,
}

impl Outline {
    fn point(&self, x: f32, y: f32) -> Point {
        (self.origin.0 + x * self.unit, self.origin.1 - y * self.unit)
    }

    fn edge(&mut self, end: Point) {
        let start = std::mem::replace(&mut self.pen, end);
        let (a, b, winding) = if start.1 < end.1 {
            (start, end, 1)
        } else {
            (end, start, -1)
        };
        let first = ((a.1 - 0.5).ceil() as usize).min(self.crossings.len());
        let last = ((b.1 - 0.5).ceil() as usize).min(self.crossings.len());
        if first >= last {
            return;
        }
        let slope = (b.0 - a.0) / (b.1 - a.1);
        for (y, scanline) in self.crossings.iter_mut().enumerate().take(last).skip(first) {
            scanline.push((a.0 + (y as f32 + 0.5 - a.1) * slope, winding));
        }
    }

    fn coverage(self, cell: Cell, top: f32, bottom: f32) -> Box<[u8]> {
        let mut counts = vec![0u8; cell.width * cell.height];
        for (y, mut xs) in self.crossings.into_iter().enumerate() {
            if !(top..bottom).contains(&(y as f32 + 0.5)) {
                continue;
            }
            xs.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            let mut winding = 0;
            let mut first = 0;
            for (x, sign) in xs {
                let last = ((x - 0.5).ceil() as usize).min(cell.width * SAMPLES);
                if winding != 0 {
                    for sx in first..last {
                        counts[y / SAMPLES * cell.width + sx / SAMPLES] += 1;
                    }
                }
                winding += sign;
                first = last;
            }
        }
        let n = SAMPLES * SAMPLES;
        for count in &mut counts {
            *count = ((*count as usize * 255 + n / 2) / n) as u8;
        }
        counts.into()
    }
}

// Curvature determines subdivision in subpixel units, independent of the
// font's design grid. Bound work for malformed extreme control points.
fn steps(a: Point, b: Point, c: Point) -> usize {
    let dx = (a.0 - 2. * b.0 + c.0).abs();
    let dy = (a.1 - 2. * b.1 + c.1).abs();
    (dx.max(dy).sqrt().ceil() as usize).clamp(1, 32)
}

impl OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.start = self.point(x, y);
        self.pen = self.start;
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.edge(self.point(x, y));
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (a, b, c) = (self.pen, self.point(x1, y1), self.point(x, y));
        let n = steps(a, b, c);
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let s = 1. - t;
            let at = |a, b, c| s * s * a + 2. * s * t * b + t * t * c;
            self.edge((at(a.0, b.0, c.0), at(a.1, b.1, c.1)));
        }
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (a, b, c, d) = (
            self.pen,
            self.point(x1, y1),
            self.point(x2, y2),
            self.point(x, y),
        );
        let n = 2 * steps(a, b, c).max(steps(b, c, d));
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let s = 1. - t;
            let at = |a, b, c, d| s * s * s * a + 3. * s * t * (s * b + t * c) + t * t * t * d;
            self.edge((at(a.0, b.0, c.0, d.0), at(a.1, b.1, c.1, d.1)));
        }
    }
    fn close(&mut self) {
        self.edge(self.start);
    }
}

/// Integrate a centered ink bar over each device pixel. Leave air between
/// adjacent cells, with lighter coverage than a solid glyph bounding box.
pub(super) fn wide_bar(cell: Cell, thin: bool) -> Box<[u8]> {
    let scale = f32::from_bits(cell.scale);
    let [dx, dy] = cell.phase.map(f32::from_bits);
    let center = super::PITCH as f32 * scale * 0.5;
    let half = super::EM * scale * 0.5;
    let coverage = |i: usize, phase: f32, radius: f32| {
        let pos = center + phase - i as f32;
        ((pos + radius).min(1.) - (pos - radius).max(0.)).max(0.)
    };
    let mut pixels = Vec::with_capacity(cell.width * cell.height);
    for y in 0..cell.height {
        let height = coverage(y, dy, if thin { half * 0.25 } else { half });
        for x in 0..cell.width {
            pixels.push((coverage(x, dx, half) * height * 112.).round() as u8);
        }
    }
    pixels.into()
}

pub(super) fn raster(face: &Face<'_>, id: GlyphId, cell: Cell, mark: bool) -> Box<[u8]> {
    let scale = f32::from_bits(cell.scale) * SAMPLES as f32;
    let [dx, dy] = cell.phase.map(|v| f32::from_bits(v) * SAMPLES as f32);
    // Share one em and baseline across both cell widths. Center advances, never stretch
    // the ink box: a period must stay small even next to a full-width glyph.
    let pitch = super::PITCH as f32 * scale;
    let em = super::EM * scale;
    let top = dy + (pitch - em) * 0.5;
    let unit = em / f32::from(face.units_per_em());
    let center = if mark {
        face.glyph_bounding_box(id)
            .map_or(0., |b| (f32::from(b.x_min) + f32::from(b.x_max)) * 0.5)
    } else {
        f32::from(face.glyph_hor_advance(id).unwrap_or_default()) * 0.5
    };
    let mut path = Outline {
        pen: (0., 0.),
        start: (0., 0.),
        origin: (
            dx + cell.columns as f32 * super::COLUMN_WIDTH as f32 * scale * 0.5 - center * unit,
            top + 0.8 * em,
        ),
        unit,
        crossings: vec![Vec::new(); cell.height * SAMPLES],
    };
    face.outline_glyph(id, &mut path);
    path.coverage(cell, top, top + em)
}
