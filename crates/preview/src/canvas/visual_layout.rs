use super::*;
use crate::contracts::TileRect;
use gpui::{point, px};
use smallvec::SmallVec;
use typeditor_core::{
    contracts::{PageIndex, PageMeta},
    diff::{BandSlice, FrameDiffPlan, PageBand, SideBySidePair, VisualMark},
};

const COLUMN_GAP: f64 = 12.;

pub(super) struct VisibleDiff<'a> {
    pub cards: SmallVec<[Bounds<Pixels>; 4]>,
    pub strips: SmallVec<[Strip<'a>; 8]>,
    pub hits: SmallVec<[BandHit; 4]>,
}

pub(super) struct Strip<'a> {
    pub before: bool,
    pub page: u32,
    pub paper: Bounds<Pixels>,
    pub clip: Bounds<Pixels>,
    pub region: TileRect,
    pub marks: &'a [VisualMark],
    pub changed: bool,
    pub separator: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct BandHit {
    pub row: usize,
    pub band: usize,
    pub bounds: Bounds<Pixels>,
}

#[derive(Clone, Copy)]
struct PhysicalPage {
    number: u32,
    meta: PageMeta,
}

#[derive(Clone, Copy)]
struct Slice {
    page: PhysicalPage,
    start: f64,
    end: f64,
}

struct Band {
    id: usize,
    top: f64,
    split: f64,
    bottom: f64,
    before: Option<Slice>,
    after: Option<Slice>,
}

struct SideLink {
    row: usize,
    band: usize,
    start: f64,
    end: f64,
    max_end: f64,
}

#[derive(Default)]
struct SidePage {
    page: Option<PhysicalPage>,
    links: Vec<SideLink>,
}

pub(super) struct DiffIndex {
    stacked: LayoutIndex,
    paired: LayoutIndex,
    rows: Vec<Vec<Band>>,
    sides: Vec<[SidePage; 2]>,
    physical: [LayoutIndex; 2],
}

impl DiffIndex {
    pub fn new(plan: &FrameDiffPlan, before: &Arc<PageIndex>, after: &Arc<PageIndex>) -> Self {
        let physical_page = |pages: &PageIndex, number: Option<u32>| {
            let number = number?;
            let meta = pages.page(number.checked_sub(1)? as usize)?;
            (meta.width_pt.is_finite()
                && meta.height_pt.is_finite()
                && meta.width_pt > 0.
                && meta.height_pt > 0.)
                .then_some(PhysicalPage { number, meta })
        };
        let slice = |page: Option<PhysicalPage>, start: f64, end: f64| {
            let page = page?;
            if !start.is_finite() || !end.is_finite() {
                return None;
            }
            let start = start.max(0.);
            let end = end.min(page.meta.height_pt);
            (start < end).then_some(Slice { page, start, end })
        };
        let change_slice = |pages: &PageIndex, source: &BandSlice| {
            slice(
                physical_page(pages, Some(source.page_1based)),
                source.y0_pt,
                source.y1_pt,
            )
        };

        let mut sides = Vec::with_capacity(plan.side_by_side.len());
        let mut page_rows = [vec![None; before.len()], vec![None; after.len()]];
        let mut paired = Vec::with_capacity(plan.side_by_side.len());
        for (row, pair) in plan.side_by_side.iter().enumerate() {
            let pages = [
                physical_page(before, pair.before_page_1based),
                physical_page(after, pair.after_page_1based),
            ];
            let mut width = 0.;
            let mut height = 0.0_f64;
            for (side, page) in pages.into_iter().enumerate() {
                if let Some(page) = page {
                    page_rows[side][page.number as usize - 1].get_or_insert(row);
                    width += page.meta.width_pt;
                    height = height.max(page.meta.height_pt);
                }
            }
            if pages.iter().filter(|page| page.is_some()).count() == 1 {
                width *= 2.;
            }
            paired.push(meta(width, height));
            sides.push(pages.map(|page| SidePage {
                page,
                links: Vec::new(),
            }));
        }

        let mut rows = Vec::with_capacity(plan.pages.len());
        let mut stacked = Vec::with_capacity(plan.pages.len());
        for (row, page) in plan.pages.iter().enumerate() {
            let mut top = 0.0_f64;
            let mut width = page.width_pt;
            let mut bands = Vec::with_capacity(page.bands.len());
            for (id, band) in page.bands.iter().enumerate() {
                let (old, new, linked) = match band {
                    PageBand::Untouched {
                        after_page_1based,
                        y0_pt,
                        y1_pt,
                    } => (
                        None,
                        slice(
                            physical_page(after, Some(*after_page_1based)),
                            *y0_pt,
                            *y1_pt,
                        ),
                        false,
                    ),
                    PageBand::Change {
                        before: old,
                        after: new,
                        hunks,
                        ..
                    } => (
                        old.as_ref().and_then(|source| change_slice(before, source)),
                        new.as_ref().and_then(|source| change_slice(after, source)),
                        !hunks.is_empty(),
                    ),
                };
                for (side, source) in [old, new].into_iter().enumerate() {
                    if let Some(source) = source {
                        width = width.max(source.page.meta.width_pt);
                        if linked
                            && let Some(physical_row) =
                                page_rows[side][source.page.number as usize - 1]
                        {
                            sides[physical_row][side].links.push(SideLink {
                                row,
                                band: id,
                                start: source.start,
                                end: source.end,
                                max_end: source.end,
                            });
                        }
                    }
                }
                let height = |source: Slice| source.end - source.start;
                let split = top + old.map_or(0., height);
                let bottom = split + new.map_or(0., height);
                if bottom.is_finite() && bottom > top {
                    bands.push(Band {
                        id,
                        top,
                        split,
                        bottom,
                        before: old,
                        after: new,
                    });
                    top = bottom;
                }
            }
            stacked.push(meta(width, top));
            rows.push(bands);
        }

        for side in sides.iter_mut().flatten() {
            side.links
                .sort_unstable_by(|a, b| a.start.total_cmp(&b.start));
            index_links(&mut side.links);
        }

        Self {
            stacked: synthetic(stacked),
            paired: synthetic(paired),
            rows,
            sides,
            physical: [
                LayoutIndex::new(before.clone()),
                LayoutIndex::new(after.clone()),
            ],
        }
    }

    pub fn layout(&self, mode: DiffLayoutMode) -> LayoutIndex {
        self.index(mode).clone()
    }

    fn index(&self, mode: DiffLayoutMode) -> &LayoutIndex {
        match mode {
            DiffLayoutMode::InPlace => &self.stacked,
            DiffLayoutMode::SideBySide => &self.paired,
        }
    }

    pub fn visible<'a>(
        &self,
        plan: &'a FrameDiffPlan,
        mode: DiffLayoutMode,
        nav: &Navigation,
        well: Bounds<Pixels>,
    ) -> VisibleDiff<'a> {
        let mut output = VisibleDiff {
            cards: SmallVec::new(),
            strips: SmallVec::new(),
            hits: SmallVec::new(),
        };
        let view = Viewport {
            width: f64::from(well.size.width),
            height: f64::from(well.size.height),
            mode: PreviewViewMode::SingleContinuous,
            ..nav.view
        };
        if well.is_empty()
            || !nav.scale.is_finite()
            || nav.scale <= 0.
            || !view.scale().is_finite()
            || view.scale() <= 0.
            || !view.scroll_x.is_finite()
            || !view.scroll_y.is_finite()
        {
            return output;
        }

        let device = DeviceView::new(well, view, nav.scale);
        let layout = self.index(mode);
        for row in layout.device_candidates(view) {
            let Some(rect) = layout.rect(row, view) else {
                continue;
            };
            let x = device.left + rect.x * device.scale;
            let y = (device.top + rect.y * device.scale).round();
            let width = rect.width * device.scale;
            match mode {
                DiffLayoutMode::InPlace => {
                    if let Some(page) = plan.pages.get(row) {
                        self.stacked_row(row, &page.bands, device, [x, y, width], &mut output);
                    }
                }
                DiffLayoutMode::SideBySide => {
                    if let Some(pair) = plan.side_by_side.get(row) {
                        self.paired_row(row, pair, device, [x, y, width], &mut output);
                    }
                }
            }
        }
        output
    }

    fn native(&self, page: PhysicalPage, before: bool, device: DeviceView) -> Option<TileRect> {
        // Use the renderer's native dimensions, including its f32 half-pixel ties.
        self.physical[usize::from(!before)]
            .device_page(
                page.number as usize - 1,
                device.view,
                device.scale,
                (0., 0.),
            )
            .map(|page| page.full)
    }

    fn stacked_row<'a>(
        &self,
        row: usize,
        plan: &'a [PageBand],
        device: DeviceView,
        [x, y, width]: [f64; 3],
        output: &mut VisibleDiff<'a>,
    ) {
        let bands = &self.rows[row];
        let edge = |offset: f64| y + (offset * device.density()).round();
        let Some(last) = bands.last() else {
            return;
        };
        let card = [x.round(), y, (x + width).round(), edge(last.bottom)];
        if device.clip(card).is_none() {
            return;
        }
        output.cards.push(device.bounds(card));
        let start = bands.partition_point(|band| edge(band.bottom) <= device.top);
        let end = bands.partition_point(|band| edge(band.top) < device.bottom);
        for band in &bands[start..end.max(start)] {
            let Some(original) = plan.get(band.id) else {
                continue;
            };
            let (before_marks, after_marks, changed, linked) = match original {
                PageBand::Untouched { .. } => (&[][..], &[][..], false, false),
                PageBand::Change {
                    before,
                    after,
                    hunks,
                    ..
                } => (marks(before), marks(after), true, !hunks.is_empty()),
            };
            let mut hit: Option<[f64; 4]> = None;
            for (source, top, bottom, marks, before) in [
                (band.before, band.top, band.split, before_marks, true),
                (band.after, band.split, band.bottom, after_marks, false),
            ] {
                let Some(source) = source else {
                    continue;
                };
                let Some(full) = self.native(source.page, before, device) else {
                    continue;
                };
                let left =
                    (x + (width - source.page.meta.width_pt * device.density()) / 2.).round();
                let top = edge(top);
                let height = (edge(bottom) - top).min(f64::from(full.height));
                // Keep the stacked edges shared. At a native page edge, align the
                // crop from its far edge if the two grids round differently.
                let start = device
                    .offset(source.start)
                    .min(f64::from(full.height) - height);
                let paper = [
                    left,
                    top - start,
                    left + f64::from(full.width),
                    top - start + f64::from(full.height),
                ];
                let strip = [paper[0], top, paper[2], top + height];
                if let Some(clip) = device.clip(strip) {
                    output.strips.push(device.strip(
                        source.page.number,
                        paper,
                        clip,
                        marks,
                        StripStyle {
                            before,
                            changed,
                            separator: !before
                                && top >= device.top
                                && edge(band.split) > edge(band.top),
                        },
                    ));
                    if linked {
                        match hit.replace(clip) {
                            Some(previous)
                                if previous[0] == clip[0]
                                    && previous[2] == clip[2]
                                    && previous[3] == clip[1] =>
                            {
                                hit = Some([clip[0], previous[1], clip[2], clip[3]]);
                            }
                            Some(previous) => output.hits.push(BandHit {
                                row,
                                band: band.id,
                                bounds: device.bounds(previous),
                            }),
                            None => {}
                        }
                    }
                }
            }
            if let Some(hit) = hit {
                output.hits.push(BandHit {
                    row,
                    band: band.id,
                    bounds: device.bounds(hit),
                });
            }
        }
    }

    fn paired_row<'a>(
        &self,
        row: usize,
        pair: &'a SideBySidePair,
        device: DeviceView,
        [x, y, width]: [f64; 3],
        output: &mut VisibleDiff<'a>,
    ) {
        let sides = &self.sides[row];
        let before = sides[0]
            .page
            .and_then(|page| self.native(page, true, device));
        let after = sides[1]
            .page
            .and_then(|page| self.native(page, false, device));
        let gap = (COLUMN_GAP * device.scale).round();
        let left = (x - gap / 2.).round();
        let left_width = before
            .or(after)
            .map_or(width / 2., |full| f64::from(full.width));
        for (side, left, marks, full) in [
            (0, left, pair.before_marks.as_slice(), before),
            (
                1,
                left + left_width + gap,
                pair.after_marks.as_slice(),
                after,
            ),
        ] {
            let (Some(page), Some(full)) = (sides[side].page, full) else {
                continue;
            };
            let paper = [
                left,
                y,
                left + f64::from(full.width),
                y + f64::from(full.height),
            ];
            if let Some(clip) = device.clip(paper) {
                output.cards.push(device.bounds(paper));
                output.strips.push(device.strip(
                    page.number,
                    paper,
                    clip,
                    marks,
                    StripStyle {
                        before: side == 0,
                        changed: false,
                        separator: false,
                    },
                ));
                visit_links(&sides[side].links, device, paper, clip, &mut output.hits);
            }
        }
    }
}

fn marks(slice: &Option<BandSlice>) -> &[VisualMark] {
    slice.as_ref().map_or(&[], |slice| &slice.marks)
}

fn meta(width: f64, height: f64) -> PageMeta {
    PageMeta {
        width_pt: if width.is_finite() { width.max(0.) } else { 0. },
        height_pt: height,
        structural_hash: 0,
    }
}

fn synthetic(mut pages: Vec<PageMeta>) -> LayoutIndex {
    // Ignore a malformed height that cannot participate in a finite prefix
    // while preserving the plan's row numbering.
    let mut total = 0.;
    for page in &mut pages {
        let next = total + page.height_pt;
        if next.is_finite() && next > total {
            total = next;
        } else {
            page.height_pt = 0.;
        }
    }
    LayoutIndex::new(Arc::new(PageIndex::new(pages).unwrap_or_default()))
}

#[derive(Clone, Copy)]
struct DeviceView {
    view: Viewport,
    scale: f64,
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

struct StripStyle {
    before: bool,
    changed: bool,
    separator: bool,
}

impl DeviceView {
    fn new(well: Bounds<Pixels>, view: Viewport, scale: f64) -> Self {
        Self {
            view,
            scale,
            left: f64::from(well.left()) * scale,
            top: f64::from(well.top()) * scale,
            right: f64::from(well.right()) * scale,
            bottom: f64::from(well.bottom()) * scale,
        }
    }

    fn density(self) -> f64 {
        self.view.scale() * self.scale
    }

    fn offset(self, pt: f64) -> f64 {
        f64::from((pt as f32 * self.density() as f32).round())
    }

    fn bounds(self, [left, top, right, bottom]: [f64; 4]) -> Bounds<Pixels> {
        let pixel = |value| px((value / self.scale) as f32);
        Bounds::from_corners(
            point(pixel(left), pixel(top)),
            point(pixel(right), pixel(bottom)),
        )
    }

    fn clip(self, [left, top, right, bottom]: [f64; 4]) -> Option<[f64; 4]> {
        let clip = [
            left.max(self.left),
            top.max(self.top),
            right.min(self.right),
            bottom.min(self.bottom),
        ];
        (clip[0] < clip[2] && clip[1] < clip[3]).then_some(clip)
    }

    fn strip<'a>(
        self,
        page: u32,
        paper: [f64; 4],
        clip: [f64; 4],
        marks: &'a [VisualMark],
        style: StripStyle,
    ) -> Strip<'a> {
        let x = (clip[0] - paper[0]).floor() as u32;
        let y = (clip[1] - paper[1]).floor() as u32;
        Strip {
            before: style.before,
            page,
            paper: self.bounds(paper),
            clip: self.bounds(clip),
            region: TileRect {
                x,
                y,
                width: (clip[2] - paper[0]).ceil() as u32 - x,
                height: (clip[3] - paper[1]).ceil() as u32 - y,
            },
            marks,
            changed: style.changed,
            separator: style.separator,
        }
    }
}

// Store an interval tree in the sorted slice. Each midpoint holds its
// subtree's maximum endpoint, so overlapping intervals can be pruned.
fn index_links(links: &mut [SideLink]) -> f64 {
    let (left, rest) = links.split_at_mut(links.len() / 2);
    let Some((link, right)) = rest.split_first_mut() else {
        return 0.;
    };
    link.max_end = link.end.max(index_links(left)).max(index_links(right));
    link.max_end
}

fn visit_links(
    links: &[SideLink],
    device: DeviceView,
    paper: [f64; 4],
    clip: [f64; 4],
    hits: &mut SmallVec<[BandHit; 4]>,
) {
    let (left, rest) = links.split_at(links.len() / 2);
    let Some((link, right)) = rest.split_first() else {
        return;
    };
    let edge = |pt| (paper[1] + device.offset(pt)).min(paper[3]);
    if edge(link.max_end) <= clip[1] {
        return;
    }
    visit_links(left, device, paper, clip, hits);
    let top = edge(link.start).max(clip[1]);
    if top >= clip[3] {
        return;
    }
    let bottom = edge(link.end).min(clip[3]);
    if top < bottom {
        hits.push(BandHit {
            row: link.row,
            band: link.band,
            bounds: device.bounds([clip[0], top, clip[2], bottom]),
        });
    }
    visit_links(right, device, paper, clip, hits);
}

#[cfg(test)]
mod tests {
    use super::*;
    use typeditor_core::diff::{BandHunkLink, DiffPagePlan};

    fn pages(width: f64, heights: &[f64]) -> Arc<PageIndex> {
        Arc::new(
            PageIndex::new(
                heights
                    .iter()
                    .map(|&height| meta(width, height))
                    .collect::<Vec<_>>(),
            )
            .unwrap(),
        )
    }

    fn untouched(page: u32, start: f64, end: f64) -> PageBand {
        PageBand::Untouched {
            after_page_1based: page,
            y0_pt: start,
            y1_pt: end,
        }
    }

    fn slice(page: u32, start: f64, end: f64) -> BandSlice {
        BandSlice {
            page_1based: page,
            y0_pt: start,
            y1_pt: end,
            marks: Vec::new(),
        }
    }

    fn change(before: Option<BandSlice>, after: Option<BandSlice>, linked: bool) -> PageBand {
        PageBand::Change {
            band_id: 1,
            before,
            after,
            hunks: if linked {
                vec![BandHunkLink {
                    path: "review.typ".into(),
                    hunk_id: 1,
                    line_hint_utf8: 0,
                }]
            } else {
                Vec::new()
            },
        }
    }

    fn row(
        before: Option<u32>,
        after: Option<u32>,
        bands: Vec<PageBand>,
    ) -> (DiffPagePlan, SideBySidePair) {
        (
            DiffPagePlan {
                after_page_1based: after,
                width_pt: 100.,
                bands,
            },
            SideBySidePair {
                before_page_1based: before,
                after_page_1based: after,
                before_marks: Vec::new(),
                after_marks: Vec::new(),
            },
        )
    }

    fn plan(rows: impl IntoIterator<Item = (DiffPagePlan, SideBySidePair)>) -> FrameDiffPlan {
        let (pages, side_by_side) = rows.into_iter().unzip();
        FrameDiffPlan {
            pages,
            side_by_side,
            change_count: 0,
            added_marks: 0,
            deleted_marks: 0,
        }
    }

    fn well(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), gpui::size(px(width), px(height)))
    }

    fn navigation(width: f64, height: f64, scale: f64) -> Navigation {
        let mut nav = Navigation::default();
        nav.view.width = width;
        nav.view.height = height;
        nav.view.zoom = 0.75;
        nav.scale = scale;
        nav
    }

    #[test]
    fn stacked_offsets_are_contiguous_and_count_only_the_rendered_slices() {
        let plan = plan([
            row(
                Some(1),
                Some(1),
                vec![
                    untouched(1, 0., 10.),
                    change(Some(slice(1, 12., 18.)), Some(slice(1, 10., 20.)), true),
                    change(Some(slice(1, 22., 26.)), None, true),
                    untouched(1, 20., 30.),
                    change(None, Some(slice(1, 30., 35.)), false),
                    untouched(1, 35., 100.),
                ],
            ),
            row(
                Some(2),
                None,
                vec![change(Some(slice(2, 0., 50.)), None, true)],
            ),
        ]);
        let index = DiffIndex::new(&plan, &pages(100., &[100., 50.]), &pages(100., &[100.]));
        let nav = navigation(220., 250., 1.);
        let layout = index.layout(DiffLayoutMode::InPlace);
        assert_eq!(layout.rect(0, nav.view).unwrap().height, 110.);
        let removed = layout.rect(1, nav.view).unwrap();
        assert_eq!((removed.y, removed.height), (150., 50.));
        assert_eq!(layout.extent(nav.view).1, 224.);

        let visible = index.visible(
            &plan,
            DiffLayoutMode::InPlace,
            &nav,
            well(3., 7., 220., 250.),
        );
        let offsets: Vec<_> = visible
            .strips
            .iter()
            .map(|strip| {
                (
                    strip.clip.top(),
                    strip.clip.bottom(),
                    strip.before,
                    strip.changed,
                    strip.separator,
                )
            })
            .collect();
        assert_eq!(
            offsets,
            [
                (px(31.), px(41.), false, false, false),
                (px(41.), px(47.), true, true, false),
                (px(47.), px(57.), false, true, true),
                (px(57.), px(61.), true, true, false),
                (px(61.), px(71.), false, false, false),
                (px(71.), px(76.), false, true, false),
                (px(76.), px(141.), false, false, false),
                (px(157.), px(207.), true, true, false),
            ]
        );
        assert_eq!(visible.strips[1].region.y, 12);
        assert_eq!(visible.strips[1].paper.top(), px(29.));
        assert_eq!(visible.hits.len(), 3);
        assert_eq!((visible.hits[0].row, visible.hits[0].band), (0, 1));
        assert_eq!(
            (
                visible.hits[0].bounds.top(),
                visible.hits[0].bounds.bottom()
            ),
            (px(41.), px(57.))
        );
    }

    #[test]
    fn a_small_well_cuts_native_regions_in_a_large_virtual_page() {
        const BAND_COUNT: u32 = 50_000;
        let bands = (0..BAND_COUNT)
            .map(|id| untouched(1, f64::from(id * 10), f64::from((id + 1) * 10)))
            .collect();
        let plan = plan([row(None, Some(1), bands)]);
        let after = pages(1_000., &[f64::from(BAND_COUNT * 10)]);
        let index = DiffIndex::new(&plan, &pages(1., &[]), &after);
        let mut nav = navigation(60., 13., 1.25);
        nav.view.scroll_x = 100.;
        nav.view.scroll_y = 400_028.;
        let area = well(20., 12., 60., 13.);
        let visible = index.visible(&plan, DiffLayoutMode::InPlace, &nav, area);
        assert_eq!(visible.cards.len(), 1);
        assert!(visible.cards[0].top() < area.top());
        assert_eq!(visible.strips.len(), 2);
        assert!(!visible.strips.spilled());
        assert!(visible.hits.is_empty());
        assert_eq!(visible.strips[0].clip.left(), area.left());
        assert_eq!(visible.strips[0].clip.right(), area.right());
        assert_eq!(visible.strips[0].clip.top(), area.top());
        assert_eq!(
            visible.strips[0].clip.bottom(),
            visible.strips[1].clip.top()
        );
        assert_eq!(visible.strips[1].clip.bottom(), area.bottom());
        assert_eq!(visible.strips[0].region.x, 95);
        assert_eq!(visible.strips[0].region.width, 75);
        assert_eq!(visible.strips[0].region.y, 500_005);
        assert_eq!(visible.strips[0].region.height, 8);
        assert_eq!(visible.strips[1].region.y, 500_013);
    }

    #[test]
    fn paired_slots_keep_the_gap_and_locate_cross_row_links_at_fractional_dpi() {
        let plan = plan([
            row(Some(1), Some(1), vec![untouched(1, 0., 120.)]),
            row(
                None,
                Some(2),
                vec![change(
                    Some(slice(1, 33., 45.)),
                    Some(slice(2, 15., 28.)),
                    true,
                )],
            ),
        ]);
        let index = DiffIndex::new(&plan, &pages(100., &[100.]), &pages(120., &[120., 65.]));
        let nav = navigation(320., 250., 1.25);
        let layout = index.layout(DiffLayoutMode::SideBySide);
        assert_eq!(layout.rect(0, nav.view).unwrap().height, 120.);
        assert_eq!(layout.rect(1, nav.view).unwrap().width, 240.);
        let area = well(11.2, 8.8, 320., 250.);
        let visible = index.visible(&plan, DiffLayoutMode::SideBySide, &nav, area);
        assert_eq!(visible.cards.len(), 3);
        let [old, new, missing_before] = visible.cards[..] else {
            panic!("expected three papers")
        };
        let device_x = |value: Pixels| (f64::from(value) * nav.scale).round();
        assert_eq!(device_x(new.left()) - device_x(old.right()), 15.);
        assert!(missing_before.left() > area.center().x);
        for paper in &visible.cards {
            for edge in [paper.left(), paper.right(), paper.top(), paper.bottom()] {
                let position = f64::from(edge) * nav.scale;
                assert!((position - position.round()).abs() < 0.001);
            }
        }
        assert_eq!(visible.hits.len(), 2);
        assert!(visible.hits.iter().all(|hit| (hit.row, hit.band) == (1, 0)));
        assert!(visible.hits[0].bounds.bottom() < missing_before.top());
        assert_eq!(visible.hits[0].bounds.left(), old.left());
        assert_eq!(visible.hits[1].bounds.left(), missing_before.left());
        assert!(visible.strips.iter().all(|strip| !strip.changed
            && !strip.separator
            && strip.page > 0
            && strip.marks.is_empty()));
    }

    #[test]
    fn absent_and_out_of_range_sources_keep_row_numbers_without_emitting_strips() {
        let plan = plan([
            row(
                Some(0),
                Some(5),
                vec![change(
                    Some(slice(0, 0., 10.)),
                    Some(slice(5, 0., 10.)),
                    true,
                )],
            ),
            row(
                None,
                Some(1),
                vec![untouched(1, -2., 150.), untouched(1, f64::NAN, 20.)],
            ),
        ]);
        let index = DiffIndex::new(&plan, &pages(100., &[]), &pages(100., &[100.]));
        let nav = navigation(220., 240., 1.);
        let layout = index.layout(DiffLayoutMode::InPlace);
        assert_eq!(layout.rect(0, nav.view).unwrap().height, 0.);
        assert_eq!(layout.rect(1, nav.view).unwrap().height, 100.);
        let visible = index.visible(
            &plan,
            DiffLayoutMode::InPlace,
            &nav,
            well(0., 0., 220., 240.),
        );
        assert!(visible.hits.is_empty());
        assert_eq!(visible.strips.len(), 1);
        assert_eq!(visible.strips[0].region.height, 100);
    }

    #[test]
    fn replacement_hits_follow_each_crop_width_and_a_clipped_seam_stays_hidden() {
        let plan = plan([row(
            Some(1),
            Some(1),
            vec![change(
                Some(slice(1, 10., 20.)),
                Some(slice(1, 15., 30.)),
                true,
            )],
        )]);
        let index = DiffIndex::new(&plan, &pages(60., &[70.]), &pages(120., &[90.]));
        let mut nav = navigation(240., 90., 1.25);
        let area = well(0., 0., 240., 90.);
        let visible = index.visible(&plan, DiffLayoutMode::InPlace, &nav, area);
        assert_eq!(visible.hits.len(), 2);
        assert_eq!(visible.hits[0].bounds, visible.strips[0].clip);
        assert_eq!(visible.hits[1].bounds, visible.strips[1].clip);
        assert!(visible.hits[0].bounds.left() > visible.hits[1].bounds.left());
        assert_eq!(
            visible.hits[0].bounds.bottom(),
            visible.hits[1].bounds.top()
        );
        assert!(visible.strips[1].separator);

        nav.view.scroll_y = 37.;
        let scrolled = index.visible(&plan, DiffLayoutMode::InPlace, &nav, area);
        assert_eq!(scrolled.strips.len(), 1);
        assert!(!scrolled.strips[0].before);
        assert!(!scrolled.strips[0].separator);
        assert_eq!(scrolled.strips[0].clip.top(), area.top());
    }

    #[test]
    fn paired_rows_are_indexed_even_without_a_stacked_row() {
        let (_, extra) = row(Some(1), Some(1), Vec::new());
        let mut plan = plan([]);
        plan.side_by_side.push(extra);
        let index = DiffIndex::new(&plan, &pages(60., &[70.]), &pages(120., &[90.]));
        let nav = navigation(240., 160., 1.);
        let area = well(0., 0., 240., 160.);
        assert!(
            index
                .layout(DiffLayoutMode::InPlace)
                .rect(0, nav.view)
                .is_none()
        );
        let visible = index.visible(&plan, DiffLayoutMode::SideBySide, &nav, area);
        assert_eq!(visible.cards.len(), 2);
        assert_eq!(visible.strips.len(), 2);
    }
}
