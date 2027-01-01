//! Cancellable stroke expansion and band-local path simplification.
use super::frame::{CHUNK, Renderer, State, pt};
use sk::{Mask, Path, PathBuilder, Transform};
use std::{
    borrow::Cow,
    sync::atomic::{AtomicBool, Ordering},
};
use tiny_skia as sk;
use typst_library::visualize::{FixedStroke, LineCap, LineJoin};

pub(super) const PATH_LIMIT: usize = 512;

fn push_segment(b: &mut PathBuilder, segment: sk::PathSegment) {
    use sk::PathSegment::*;
    match segment {
        MoveTo(p) => b.move_to(p.x, p.y),
        LineTo(p) => b.line_to(p.x, p.y),
        QuadTo(a, p) => b.quad_to(a.x, a.y, p.x, p.y),
        CubicTo(a, c, p) => b.cubic_to(a.x, a.y, c.x, c.y, p.x, p.y),
        Close => b.close(),
    }
}

// Miter limits are multiples of the half-width. Two radii also cover
// square caps at any angle. Include the outer antialiasing pixel.
fn stroke_pad(stroke: Option<&sk::Stroke>, a: f32, b: f32) -> f32 {
    1. + stroke.map_or(0., |s| {
        0.5 * s.width * s.miter_limit.max(2.) * (a.abs() + b.abs())
    })
}

// A narrow destination alone does not bound the path stroker's input.
// Collapse runs wholly above or below this band to their chord. The convex
// hull stays on the same side, so this preserves winding and every join
// that can reach the band. Dashed contours need their original arc length.
pub(super) fn band_path<'p>(
    path: &'p Path,
    ts: Transform,
    height: u32,
    stroke: Option<&sk::Stroke>,
    clip_point: Option<sk::Point>,
    cancel: &AtomicBool,
) -> Option<Option<Cow<'p, Path>>> {
    use sk::PathSegment::*;
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    if path.len() <= PATH_LIMIT {
        return Some(Some(Cow::Borrowed(path)));
    }
    let pad = stroke_pad(stroke, ts.ky, ts.sy);
    let side = |p: sk::Point| {
        let y = ts.ky * p.x + ts.sy * p.y + ts.ty;
        if y < -pad {
            -1
        } else if y > height as f32 + pad {
            1
        } else {
            0
        }
    };
    let mut b = PathBuilder::new();
    let mut last = sk::Point::from_xy(0., 0.);
    let mut start = last;
    let mut emitted = false;
    let mut skipped = false;
    for (i, seg) in path.segments().enumerate() {
        if i % CHUNK == 0 && cancel.load(Ordering::Relaxed) {
            return None;
        }
        if matches!(seg, MoveTo(_) | Close) {
            if emitted && skipped {
                push_segment(&mut b, LineTo(last));
            }
            if emitted && matches!(seg, Close) {
                b.close();
            }
            if let MoveTo(p) = seg {
                start = p;
            }
            last = start;
            emitted = false;
            skipped = false;
            continue;
        }
        let from = side(last);
        let (end, controls_outside) = match seg {
            LineTo(p) => (p, true),
            QuadTo(a, p) => (p, side(a) == from),
            CubicTo(a, c, p) => (p, side(a) == from && side(c) == from),
            _ => unreachable!(),
        };
        if from != 0 && controls_outside && side(end) == from {
            skipped = true;
        } else {
            if !emitted {
                push_segment(&mut b, MoveTo(start));
                emitted = true;
            }
            if skipped {
                push_segment(&mut b, LineTo(last));
            }
            push_segment(&mut b, seg);
            skipped = false;
        }
        last = end;
    }
    if emitted && skipped {
        push_segment(&mut b, LineTo(last));
    }
    // A move without an edge preserves the original clip decision without
    // adding coverage or changing the winding number.
    if let Some(p) = clip_point {
        b.move_to(p.x, p.y);
    }
    let local = b.finish();
    (!cancel.load(Ordering::Relaxed)).then(|| local.map(Cow::Owned))
}

#[cfg(test)]
thread_local! {
    pub(super) static STROKE_STARTED: std::cell::RefCell<Option<crossbeam_channel::Sender<()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn stroke_started() {
    if let Some(started) = STROKE_STARTED.take() {
        started.send(()).expect("cancellation observer");
    }
}

pub(super) fn stroke_style(s: &FixedStroke) -> sk::Stroke {
    sk::Stroke {
        width: pt(s.thickness),
        miter_limit: s.miter_limit.get() as f32,
        line_cap: match s.cap {
            LineCap::Round => sk::LineCap::Round,
            LineCap::Square => sk::LineCap::Square,
            LineCap::Butt => sk::LineCap::Butt,
        },
        line_join: match s.join {
            LineJoin::Miter => sk::LineJoin::Miter,
            LineJoin::Bevel => sk::LineJoin::Bevel,
            LineJoin::Round => sk::LineJoin::Round,
        },
        dash: s.dash.as_ref().and_then(|d| {
            let mut intervals: Vec<_> = d.array.iter().copied().map(pt).collect();
            if intervals.len() % 2 == 1 {
                intervals.extend_from_within(..);
            }
            sk::StrokeDash::new(intervals, pt(d.phase))
        }),
    }
}

impl Renderer<'_> {
    // Hairlines are composited segment by segment. For wider strokes,
    // expand complete contours in batches, then fill the union with one
    // winding calculation per strip, including for translucent paints.
    pub(super) fn stroke_chunks(
        &mut self,
        state: State,
        path: &Path,
        paint: &sk::Paint<'_>,
        stroke: &sk::Stroke,
    ) -> Option<bool> {
        use sk::PathSegment::*;
        let ts = state.ts;
        // Match tiny-skia's device-axis hairline test under skew/rotation.
        let length = |x: f32, y: f32| {
            let (x, y) = ((stroke.width * x).abs(), (stroke.width * y).abs());
            x.max(y) + 0.5 * x.min(y)
        };
        let hairline = paint.anti_alias && length(ts.sx, ts.ky).max(length(ts.kx, ts.sy)) <= 1.;
        if !hairline && path.len() <= PATH_LIMIT {
            return Some(false);
        }
        let split_lines = hairline && stroke.line_cap == sk::LineCap::Butt && stroke.dash.is_none();
        let scale = sk::PathStroker::compute_resolution_scale(&ts);
        if !split_lines {
            let mut count = 0;
            for (i, segment) in path.segments().enumerate() {
                if i % CHUNK == 0 {
                    self.active()?;
                }
                if matches!(segment, MoveTo(_)) {
                    count = 0;
                }
                count += 1;
                if count > CHUNK {
                    // Compute dash positions before hull culling changes arc lengths.
                    if let Some(dash) = &stroke.dash {
                        if let Some(dashed) = path.dash(dash, scale) {
                            let solid = sk::Stroke {
                                dash: None,
                                ..stroke.clone()
                            };
                            self.stroke_strips(state, &dashed, paint, Some(&solid))?;
                        }
                    } else {
                        self.stroke_strips(state, path, paint, Some(stroke))?;
                    }
                    return Some(true);
                }
            }
        }
        let mut outlines = PathBuilder::new();
        let mut stroker = sk::PathStroker::new();
        let mut draw = |chunk: &Path| -> Option<()> {
            self.active()?;
            if hairline {
                self.pixels
                    .stroke_path(chunk, paint, stroke, ts, state.clip);
            } else {
                let dashed;
                let input = if let Some(dash) = &stroke.dash {
                    dashed = chunk.dash(dash, scale);
                    dashed.as_ref()
                } else {
                    Some(chunk)
                };
                if let Some(outline) = input.and_then(|p| stroker.stroke(p, stroke, scale)) {
                    outlines.push_path(&outline);
                }
            }
            #[cfg(test)]
            if hairline {
                stroke_started();
            }
            self.active()
        };
        let mut builder = PathBuilder::new();
        let mut origin = sk::Point::from_xy(0., 0.);
        for segment in path.segments() {
            let at_move = matches!(segment, MoveTo(_));
            if builder.len() >= CHUNK && (at_move || split_lines) {
                let chunk = builder.finish()?;
                draw(&chunk)?;
                let last = *chunk.points().last()?;
                builder = chunk.clear();
                if !at_move {
                    builder.move_to(last.x, last.y);
                }
            }
            if let MoveTo(p) = segment {
                origin = p;
            }
            push_segment(
                &mut builder,
                if split_lines && matches!(segment, Close) {
                    LineTo(origin)
                } else {
                    segment
                },
            );
        }
        if let Some(chunk) = builder.finish() {
            draw(&chunk)?;
        }
        if let Some(outlines) = outlines.finish() {
            self.stroke_strips(state, &outlines, paint, None)?;
        }
        Some(true)
    }

    fn stroke_strips(
        &mut self,
        state: State,
        path: &Path,
        paint: &sk::Paint<'_>,
        stroke: Option<&sk::Stroke>,
    ) -> Option<()> {
        let (w, h) = (self.pixels.width(), self.pixels.height());
        // Keep the original coordinates even at strip edges. Clipping the
        // destination changes the fixed-point slope of diagonal edges.
        let mut mask = Mask::new(w, h)?;
        let ts = state.ts;
        // Tiny-skia flattens curves differently when the full outline extends
        // beyond the canvas. Keep one such control point in each culled fill.
        let mut clip_point = None;
        if stroke.is_none() {
            for points in path.points().chunks(CHUNK) {
                self.active()?;
                clip_point = points.iter().copied().find(|&point| {
                    let mut p = point;
                    ts.map_point(&mut p);
                    p.x < 0. || p.y < 0. || p.x > w as f32 || p.y > h as f32
                });
                if clip_point.is_some() {
                    break;
                }
            }
        }
        // Tighten the cell when the join halo alone covers a half strip.
        let pad = stroke_pad(stroke, ts.sx, ts.kx);
        let rows = if pad.max(stroke_pad(stroke, ts.ky, ts.sy)) >= 8. {
            8
        } else {
            16
        };
        for top in (0..h).step_by(rows as usize) {
            let bottom = h.min(top + rows);
            let down = ts.post_translate(0., -(top as f32));
            let Some(strip) = band_path(path, down, bottom - top, stroke, clip_point, self.cancel)?
            else {
                continue;
            };
            // Apply the same hull test along x, using the strip's verb
            // density to choose a width no smaller than its height.
            let (left, right) = strip.bounds().transform(ts).map_or((0, w), |r| {
                (
                    ((r.left() - pad) as u32).min(w),
                    ((r.right() + pad).ceil() as u32).min(w),
                )
            });
            let columns = ((right - left) as usize * PATH_LIMIT / strip.len()).max(rows as usize);
            for x in (left..right).step_by(columns) {
                let end = right.min(x + columns as u32);
                let across = Transform::from_row(0., ts.sx, 0., ts.kx, 0., ts.tx - x as f32);
                let Some(local) =
                    band_path(&strip, across, end - x, stroke, clip_point, self.cancel)?
                else {
                    continue;
                };
                let spans = (top..bottom).map(|y| (y * w + x) as usize..(y * w + end) as usize);
                for range in spans.clone() {
                    if let Some(clip) = state.clip {
                        mask.data_mut()[range.clone()].copy_from_slice(&clip.data()[range]);
                    } else {
                        mask.data_mut()[range].fill(255);
                    }
                }
                match stroke {
                    Some(style) => self
                        .pixels
                        .stroke_path(&local, paint, style, ts, Some(&mask)),
                    None => {
                        self.pixels
                            .fill_path(&local, paint, sk::FillRule::Winding, ts, Some(&mask))
                    }
                }
                #[cfg(test)]
                stroke_started();
                for range in spans {
                    mask.data_mut()[range].fill(0);
                }
            }
        }
        self.active()
    }
}
