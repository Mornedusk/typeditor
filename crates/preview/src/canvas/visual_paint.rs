use super::*;
use crate::canvas::visual_layout::{Strip, VisibleDiff};
use crate::contracts::VisiblePage;
use rustc_hash::FxHashMap;
use std::collections::hash_map::Entry;
use typeditor_core::{
    contracts::PageMeta,
    diff::{RectPt, VisualMarkKind},
};

#[derive(Default)]
pub(super) struct FrameUpdate {
    pub redraw: bool,
    pub cooldown: Option<Duration>,
}

impl PreviewCanvas {
    pub(super) fn paint_visual(
        &mut self,
        bucket: i16,
        last_after_upload: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> FrameUpdate {
        let (before_mib, after_mib) = self.visual_budget_mib();
        let paper_fill = self.paper_fill();
        let loading = self.visual_diff_loading();
        let (Some(visual), Some(book)) = (&mut self.visual, &self.book) else {
            return FrameUpdate::default();
        };
        let palette = DiffPalette::for_paper(self.paper);
        let after = &book.snapshot;
        let well = self.area.paper;
        let scale = window.scale_factor();
        let epoch = self.nav.epoch;
        let interactive = self.nav.scrubbing();
        let density = (self.nav.view.scale() * self.nav.scale) as f32;
        // Give the side that admitted less last time the first share this frame.
        let before_first =
            visual.before_images.uploaded() <= last_after_upload && last_after_upload > 0;
        visual.before_images.begin();
        visual.before_engine.begin_frame();
        let VisibleDiff {
            cards,
            strips,
            hits,
        } = visual
            .index
            .visible(&visual.plan, visual.mode, &self.nav, well);
        let review_moved = visual
            .review
            .set_hits(if loading { SmallVec::new() } else { hits }, epoch);

        let pages = &mut self.session.visual_pages;
        for strip in &strips {
            pages[side(strip)].record(strip);
        }
        let demand = (epoch, interactive);
        if self.session.last_demand != Some(demand) {
            let request = |build_id, visible| RenderDemand {
                build_id,
                view_epoch: epoch,
                visible,
                target_page: None,
                bucket,
                velocity: self.nav.velocity,
                paper: self.paper,
            };
            visual.before_engine.submit_viewport(
                request(visual.before.id, pages[0].demand()),
                Default::default(),
                density,
                interactive,
            );
            self.engine.submit_viewport(
                request(after.id, pages[1].demand()),
                Default::default(),
                density,
                interactive,
            );
            self.session.last_demand = Some(demand);
        }

        for strip in &strips {
            let engine = if strip.before {
                &mut visual.before_engine
            } else {
                &mut self.engine
            };
            let whole = engine.whole_extent(strip.page).is_some();
            for key in engine.visible_tiles(strip.page) {
                if whole || overlaps(key.tile_rect, strip.region) {
                    engine.pin(key);
                }
            }
        }
        visual.before_engine.pump();
        self.engine.pump();
        let [
            (first_images, first_engine, first_id),
            (second_images, second_engine, second_id),
        ] = if before_first {
            [
                (
                    &mut visual.before_images,
                    &mut visual.before_engine,
                    visual.before.id,
                ),
                (&mut self.images, &mut self.engine, after.id),
            ]
        } else {
            [
                (&mut self.images, &mut self.engine, after.id),
                (
                    &mut visual.before_images,
                    &mut visual.before_engine,
                    visual.before.id,
                ),
            ]
        };
        first_images.promote(first_engine, first_id, epoch);
        second_images.share_frame_budget(first_images);
        second_images.promote(second_engine, second_id, epoch);

        window.with_content_mask(Some(ContentMask { bounds: well }), |window| {
            for &card in &cards {
                paint_paper(window, card, self.mode, paper_fill);
            }
            for strip in &strips {
                let (snapshot, engine, images) = if strip.before {
                    visual.before_images.share_upload_time(&self.images);
                    (
                        &*visual.before,
                        &mut visual.before_engine,
                        &mut visual.before_images,
                    )
                } else {
                    self.images.share_upload_time(&visual.before_images);
                    (&**after, &mut self.engine, &mut self.images)
                };
                window.with_content_mask(Some(ContentMask { bounds: strip.clip }), |window| {
                    let mut raster = PageRaster {
                        window,
                        engine,
                        images,
                        paper: strip.paper,
                        region: strip.region,
                        clipped: true,
                    };
                    let mut drawn = Drawn {
                        id: snapshot.id,
                        sequence: snapshot.sequence,
                        density,
                        paper: self.paper,
                        full: TileRect {
                            x: 0,
                            y: 0,
                            width: device_length(strip.paper.size.width, scale),
                            height: device_length(strip.paper.size.height, scale),
                        },
                        scaled: SmallVec::new(),
                        keys: SmallVec::new(),
                        coverage: SmallVec::new(),
                        inherited: false,
                    };
                    raster.paint_backing(strip.page, None, &mut drawn);
                    let done = raster.paint_native_strip(strip.page);
                    pages[side(strip)].painted(strip.page, done);
                    if let Some(meta) = snapshot.pages.page(strip.page as usize - 1) {
                        paint_marks(window, strip, meta, scale, &palette);
                    }
                });
            }
            for card in cards {
                paint_paper_outline(window, card);
            }
        });
        drop(strips);
        for (pages, engine) in pages
            .iter_mut()
            .zip([&mut visual.before_engine, &mut self.engine])
        {
            pages.finish(|page| engine.confirm_page(page));
            if !interactive
                && !engine.pending()
                && engine.unresolved_native_pages().next().is_some()
            {
                self.images.mark_low();
            }
        }

        visual
            .before_images
            .trim_visual(&mut visual.before_engine, before_mib);
        self.images.trim_visual(&mut self.engine, after_mib);
        visual.before_images.retire(
            &mut visual.before_engine,
            Some(window),
            cx,
            images::RETIRE_BATCH,
        );
        visual
            .before_engine
            .evict_if_idle(typeditor_core::compiler::request_comemo_evict);
        let update = FrameUpdate {
            redraw: review_moved
                || visual.before_engine.needs_frame()
                || visual.before_images.deferred(),
            cooldown: visual.before_engine.cooldown(),
        };
        self.after_visual_frame(window, cx);
        update
    }
}

impl PageRaster<'_> {
    fn paint_native_strip(&mut self, page: u32) -> bool {
        let scale = self.window.scale_factor();
        let whole = self.engine.whole_extent(page).is_some();
        let mut painted = false;
        let mut complete = true;
        for key in self.engine.visible_tiles(page) {
            if !whole && !overlaps(key.tile_rect, self.region) {
                continue;
            }
            let target = if whole {
                self.paper
            } else {
                tile_bounds(self.paper, key.tile_rect, scale)
            };
            if self.engine.pin(key)
                && self
                    .images
                    .paint_clipped(key, target, self.engine, self.window)
            {
                painted = true;
            } else {
                complete = false;
            }
        }
        painted && complete
    }
}

fn side(strip: &Strip<'_>) -> usize {
    usize::from(!strip.before)
}

#[derive(Default)]
pub(in crate::canvas) struct PageScratch {
    slots: FxHashMap<u32, usize>,
    pages: Vec<(VisiblePage, bool)>,
}

impl PageScratch {
    fn record(&mut self, strip: &Strip<'_>) {
        match self.slots.entry(strip.page) {
            Entry::Vacant(slot) => {
                slot.insert(self.pages.len());
                self.pages.push((
                    VisiblePage {
                        page_1based: strip.page,
                        region: strip.region,
                    },
                    true,
                ));
            }
            Entry::Occupied(slot) => {
                let a = &mut self.pages[*slot.get()].0.region;
                let b = strip.region;
                let x = a.x.min(b.x);
                let y = a.y.min(b.y);
                *a = TileRect {
                    x,
                    y,
                    width: (a.x + a.width).max(b.x + b.width) - x,
                    height: (a.y + a.height).max(b.y + b.height) - y,
                };
            }
        }
    }

    fn demand(&self) -> Arc<[VisiblePage]> {
        self.pages.iter().map(|&(page, _)| page).collect()
    }

    fn painted(&mut self, page: u32, done: bool) {
        self.pages[self.slots[&page]].1 &= done;
    }

    fn finish(&mut self, mut confirm: impl FnMut(u32)) {
        // Visit just this frame's pages even after a much larger viewport.
        for (page, done) in self.pages.drain(..) {
            self.slots.remove(&page.page_1based);
            if done {
                confirm(page.page_1based);
            }
        }
    }
}

fn snap_pixel(value: f64, scale: f32) -> Pixels {
    let scale = f64::from(scale);
    px(((value * scale).round() / scale) as f32)
}

fn device_length(value: Pixels, scale: f32) -> u32 {
    (f64::from(value) * f64::from(scale)).round() as u32
}

fn mark_bounds(
    rect: RectPt,
    page: PageMeta,
    paper: Bounds<Pixels>,
    scale: f32,
) -> Option<Bounds<Pixels>> {
    let x = f64::from(paper.size.width) / page.width_pt;
    let y = f64::from(paper.size.height) / page.height_pt;
    let left = f64::from(paper.left()) + rect.x * x;
    let top = f64::from(paper.top()) + rect.y * y;
    let right = left + rect.width * x;
    let bottom = top + rect.height * y;
    if ![left, top, right, bottom].into_iter().all(f64::is_finite) || left >= right || top >= bottom
    {
        return None;
    }
    let pixel = px(1. / scale);
    let x = snap_pixel(left, scale);
    let y = snap_pixel(top, scale);
    Some(Bounds::from_corners(
        point(x, y),
        point(
            snap_pixel(right, scale).max(x + pixel),
            snap_pixel(bottom, scale).max(y + pixel),
        ),
    ))
}

fn strike_bounds(bounds: Bounds<Pixels>, scale: f32) -> Bounds<Pixels> {
    let height = px((1.25 * scale).round().max(1.) / scale);
    let top = snap_pixel(
        f64::from(bounds.top() + (bounds.size.height - height) / 2.),
        scale,
    );
    Bounds::new(point(bounds.left(), top), size(bounds.size.width, height))
}

struct DiffPalette {
    removed: Hsla,
    added: Hsla,
    seam: Hsla,
    strip_opacity: f32,
    removed_glyph_opacity: f32,
}

impl DiffPalette {
    fn for_paper(paper: PaperColorMode) -> Self {
        let (mode, strip_opacity, removed_glyph_opacity) = match paper {
            PaperColorMode::Standard => (ThemeMode::Light, 0.08, 0.22),
            // A 22% red glyph fill over the 13% strip puts the strike below 4.5:1.
            PaperColorMode::DarkPaper => (ThemeMode::Dark, 0.13, 0.16),
        };
        let theme = Theme::new(mode);
        let ui = theme.ui();
        Self {
            removed: rgb(ui.diagnostic_error).into(),
            added: rgb(ui.diagnostic_success).into(),
            seam: rgb(ui.border_subtle).into(),
            strip_opacity,
            removed_glyph_opacity,
        }
    }

    fn accent(&self, before: bool) -> Hsla {
        if before { self.removed } else { self.added }
    }

    fn mark_fill(&self, before: bool, kind: VisualMarkKind) -> Hsla {
        self.accent(before).opacity(match kind {
            VisualMarkKind::Glyph if before => self.removed_glyph_opacity,
            VisualMarkKind::Glyph => 0.24,
            VisualMarkKind::Image => 0.16,
            VisualMarkKind::Shape => 0.18,
        })
    }
}

fn paint_marks(
    window: &mut Window,
    strip: &Strip<'_>,
    page: PageMeta,
    scale: f32,
    palette: &DiffPalette,
) {
    let accent = palette.accent(strip.before);
    if strip.changed {
        window.paint_quad(fill(strip.clip, accent.opacity(palette.strip_opacity)));
        let left = strip.paper.left();
        let right = snap_pixel(f64::from(left) + 2., scale);
        let bar = Bounds::from_corners(
            point(left, strip.clip.top()),
            point(right, strip.clip.bottom()),
        );
        if !bar.intersect(&strip.clip).is_empty() {
            window.paint_quad(fill(bar, accent));
        }
    }
    if strip.separator {
        let height = snap_pixel(1., scale).max(px(1. / scale));
        window.paint_quad(fill(
            Bounds::new(strip.clip.origin, size(strip.clip.size.width, height)),
            palette.seam,
        ));
    }
    for mark in strip.marks {
        let Some(bounds) = mark_bounds(mark.rect_pt, page, strip.paper, scale) else {
            continue;
        };
        if bounds.intersect(&strip.clip).is_empty() {
            continue;
        }
        let mark_fill = palette.mark_fill(strip.before, mark.kind);
        match mark.kind {
            VisualMarkKind::Glyph => {
                window.paint_quad(fill(bounds, mark_fill).corner_radii(px(2.)));
                if strip.before {
                    window.paint_quad(fill(strike_bounds(bounds, scale), accent));
                }
            }
            VisualMarkKind::Image | VisualMarkKind::Shape => {
                let border = if mark.kind == VisualMarkKind::Image {
                    1.5
                } else {
                    1.
                };
                window.paint_quad(quad(
                    bounds,
                    px(0.),
                    mark_fill,
                    snap_pixel(border, scale).max(px(1. / scale)),
                    accent,
                    Default::default(),
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Rgba;

    fn srgb(color: Rgba) -> [f64; 3] {
        [color.r, color.g, color.b].map(f64::from)
    }

    fn composite(foreground: Hsla, background: [f64; 3]) -> [f64; 3] {
        let foreground = Rgba::from(foreground);
        let alpha = f64::from(foreground.a);
        let channels = srgb(foreground);
        std::array::from_fn(|i| channels[i] * alpha + background[i] * (1. - alpha))
    }

    fn luminance(color: [f64; 3]) -> f64 {
        let [red, green, blue] = color.map(|channel| {
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * red + 0.7152 * green + 0.0722 * blue
    }

    fn contrast(accent: Hsla, background: [f64; 3]) -> f64 {
        let foreground = luminance(srgb(accent.into()));
        let background = luminance(background);
        (foreground.max(background) + 0.05) / (foreground.min(background) + 0.05)
    }

    #[test]
    fn paper_diff_accents_and_strike_meet_contrast_in_both_workbench_themes() {
        for workbench in [ThemeMode::Dark, ThemeMode::Light] {
            for (paper, paper_theme, background, strip_opacity) in [
                (
                    PaperColorMode::Standard,
                    ThemeMode::Light,
                    Theme::new(workbench).ui().bg_paper,
                    0.08,
                ),
                (
                    PaperColorMode::DarkPaper,
                    ThemeMode::Dark,
                    workbench.surfaces().dark_paper_bg,
                    0.13,
                ),
            ] {
                let theme = Theme::new(paper_theme);
                let ui = theme.ui();
                let palette = DiffPalette::for_paper(paper);
                assert_eq!(palette.strip_opacity, strip_opacity);
                // The seam is a decorative separator using the paper's hairline token.
                assert_eq!(palette.seam, Hsla::from(rgb(ui.border_subtle)));
                let background = srgb(rgb(background));

                for (before, token) in [(true, ui.diagnostic_error), (false, ui.diagnostic_success)]
                {
                    let accent = palette.accent(before);
                    assert_eq!(accent, Hsla::from(rgb(token)));
                    let strip = composite(accent.opacity(palette.strip_opacity), background);
                    let image = palette.mark_fill(before, VisualMarkKind::Image);
                    let shape = palette.mark_fill(before, VisualMarkKind::Shape);
                    let glyph = palette.mark_fill(before, VisualMarkKind::Glyph);
                    let highlighted_strip = composite(glyph, strip);
                    for (surface, adjacent) in [
                        ("paper", background),
                        ("strip", strip),
                        ("image tint", composite(image, background)),
                        ("shape tint", composite(shape, background)),
                        ("strip and image tint", composite(image, strip)),
                        ("strip and shape tint", composite(shape, strip)),
                        ("strip and glyph tint", highlighted_strip),
                    ] {
                        let ratio = contrast(accent, adjacent);
                        assert!(
                            ratio >= 3.,
                            "{workbench:?} / {paper:?}, before={before}, {surface}: {ratio:.3}:1"
                        );
                    }
                    if before {
                        let strike_ratio = contrast(accent, highlighted_strip);
                        assert!(
                            strike_ratio >= 4.5,
                            "{workbench:?} / {paper:?}, strike over strip and glyph tint: {strike_ratio:.3}:1"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn mark_edges_and_glyph_strike_snap_after_translating_the_full_paper() {
        let scale = 1.25;
        let paper = Bounds::new(point(px(20.8), px(-80.8)), size(px(201.6), px(400.8)));
        let page = PageMeta {
            width_pt: 100.,
            height_pt: 200.,
            structural_hash: 0,
        };
        let rect = RectPt {
            x: 10.,
            y: 50.,
            width: 20.,
            height: 6.,
        };
        let bounds = mark_bounds(rect, page, paper, scale).unwrap();
        assert_eq!(bounds.origin, point(px(40.8), px(19.2)));
        assert_eq!(bounds.top() + bounds.size.height, px(31.2));
        let strike = strike_bounds(bounds, scale);
        for edge in [
            bounds.left(),
            bounds.top(),
            bounds.right(),
            bounds.bottom(),
            strike.top(),
            strike.bottom(),
        ] {
            let device = f32::from(edge) * scale;
            assert!((device - device.round()).abs() < 0.001);
        }
        assert!(strike.top() >= bounds.top() && strike.bottom() <= bounds.bottom());
        assert!((f32::from(strike.size.height) * scale - 2.).abs() < 0.001);
        assert!(mark_bounds(RectPt { width: 0., ..rect }, page, paper, scale).is_none());
        assert!(
            mark_bounds(
                RectPt {
                    x: f64::NAN,
                    ..rect
                },
                page,
                paper,
                scale
            )
            .is_none()
        );
    }

    #[test]
    fn repeated_pages_merge_per_side_in_first_visible_order() {
        let strip = |before, page, x, y| Strip {
            before,
            page,
            paper: Bounds::default(),
            clip: Bounds::default(),
            region: TileRect {
                x,
                y,
                width: 4,
                height: 6,
            },
            marks: &[],
            changed: false,
            separator: false,
        };
        let [mut before, mut after] = [PageScratch::default(), PageScratch::default()];
        before.record(&strip(true, 3, 8, 20));
        after.record(&strip(false, 3, 5, 6));
        before.record(&strip(true, 1, 0, 0));
        before.record(&strip(true, 3, 5, 32));
        let before_demand = before.demand();
        let after_demand = after.demand();
        assert_eq!(
            before_demand
                .iter()
                .map(|p| p.page_1based)
                .collect::<Vec<_>>(),
            [3, 1]
        );
        assert_eq!(
            before_demand[0].region,
            TileRect {
                x: 5,
                y: 20,
                width: 7,
                height: 18
            }
        );
        assert_eq!(
            &*after_demand,
            &[VisiblePage {
                page_1based: 3,
                region: TileRect {
                    x: 5,
                    y: 6,
                    width: 4,
                    height: 6
                }
            }]
        );
        before.painted(3, false);
        before.painted(3, true);
        before.painted(1, true);
        let mut confirmed = Vec::new();
        before.finish(|page| confirmed.push(page));
        assert_eq!(confirmed, [1]);
        assert!(before.demand().is_empty());
        assert!(before.slots.is_empty());

        before.record(&strip(true, 3, 0, 0));
        before.painted(3, true);
        before.finish(|page| confirmed.push(page));
        assert_eq!(confirmed, [1, 3]);
    }
}
