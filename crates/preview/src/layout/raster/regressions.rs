use super::*;
use std::fmt::Write;
use typst::{
    Library, LibraryExt, World,
    diag::FileResult,
    foundations::{Bytes, Datetime, Duration as TimeDelta},
    syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot},
    text::{Font, FontBook},
    utils::LazyHash,
};
use typst_layout::PagedDocument;

struct Fixture {
    library: LazyHash<Library>,
    fonts: Vec<Font>,
    book: LazyHash<FontBook>,
    source: Source,
    asset: Bytes,
}

impl World for Fixture {
    fn main(&self) -> FileId {
        self.source.id()
    }
    fn library(&self) -> &LazyHash<Library> {
        &self.library
    }
    fn book(&self) -> &LazyHash<FontBook> {
        &self.book
    }
    fn font(&self, index: usize) -> Option<Font> {
        self.fonts.get(index).cloned()
    }
    fn today(&self, _: Option<TimeDelta>) -> Option<Datetime> {
        None
    }
    fn source(&self, _: FileId) -> FileResult<Source> {
        Ok(self.source.clone())
    }
    fn file(&self, _: FileId) -> FileResult<Bytes> {
        Ok(self.asset.clone())
    }
}

pub(in crate::layout) fn compile(body: &str, asset: Vec<u8>) -> Page {
    let id = RootedPath::new(
        VirtualRoot::Project,
        VirtualPath::new("sample.typ").unwrap(),
    )
    .intern();
    let fonts: Vec<_> = typst_assets::fonts()
        .flat_map(|data| Font::iter(Bytes::new(data)))
        .collect();
    let source = Source::new(
        id,
        format!("#set page(width: 320pt, height: 240pt, margin: 0pt, fill: white)\n{body}"),
    );
    let world = Fixture {
        library: LazyHash::new(Library::default()),
        book: LazyHash::new(FontBook::from_fonts(&fonts)),
        fonts,
        source,
        asset: Bytes::new(asset),
    };
    typst::compile::<PagedDocument>(&world)
        .output
        .unwrap()
        .pages()[0]
        .clone()
}

fn native(page: &Page, paper: PaperColorMode) -> BgraBuffer {
    let key = OutputPlan::new(page).native([0; 32], 0, 1.).unwrap().full;
    render_native(page, key, paper, 1., &false.into())
        .unwrap()
        .1
}

#[test]
fn shaped_text_math_and_vector_outlines_have_ink_on_both_papers() {
    for body in [
        "The quick brown fox",
        "$ integral_0^1 x^2 dif x = 1/3 $",
        "#rotate(8deg, origin: top + left, text(size: 38pt, stroke: 0.5pt)[Type])",
    ] {
        let page = compile(body, vec![]);
        let light = native(&page, PaperColorMode::Standard);
        let dark = native(&page, PaperColorMode::DarkPaper);
        assert_eq!((light.width(), light.height()), (320, 240));
        let l = light.pixels().as_chunks::<4>().0;
        let d = dark.pixels().as_chunks::<4>().0;
        assert_eq!(l.last().unwrap(), &[255; 4]);
        assert_eq!(d.last().unwrap(), &[31, 31, 31, 255]);
        assert!(
            l.iter()
                .zip(d)
                .filter(|(a, b)| a[0] < 128 && b[0] > 128)
                .count()
                > 30,
            "{body}"
        );
        assert!(l.iter().any(|p| (10..235).contains(&p[0])));
    }
}

#[test]
fn gradient_and_dashed_stroke_obey_curved_clip() {
    use typst::layout::GroupItem;
    use typst::visualize::Curve;
    let mut page = compile(
        "#rect(width: 100pt, height: 100pt, fill: gradient.linear(red, blue), stroke: (paint: black, thickness: 3pt, dash: \"dashed\"))",
        vec![],
    );
    let mut group = GroupItem::new(page.frame);
    group.clip = Some(Curve::ellipse(Size::splat(Abs::pt(100.))));
    page.frame = Frame::hard(group.frame.size());
    page.frame
        .push(Point::splat(Abs::pt(10.)), FrameItem::Group(group));
    let image = native(&page, PaperColorMode::Standard);
    let at = |x: usize, y: usize| image.pixels().as_chunks::<4>().0[y * 320 + x];
    assert_eq!(at(12, 12), [255; 4]);
    assert!(at(32, 60)[2] > at(32, 60)[0]);
    assert!(at(88, 60)[0] > at(88, 60)[2]);
    assert!((45..75).any(|x| at(x, 11)[0] < 80 && at(x, 11)[2] < 80));
}

#[test]
fn row_resampling_matches_full_image_filters_and_alpha() {
    use image::{DynamicImage, Rgba, RgbaImage, imageops::FilterType};
    let source = DynamicImage::ImageRgba8(RgbaImage::from_fn(157, 129, |x, y| {
        Rgba([x as u8, y as u8, (x * y) as u8, (x + 3 * y) as u8])
    }));
    for (w, h, filter) in [
        (151, 301, FilterType::Nearest),
        (157, 129, FilterType::Nearest),
        (175, 287, FilterType::CatmullRom),
        (41, 59, FilterType::Lanczos3),
    ] {
        let nearest = matches!(filter, FilterType::Nearest);
        let actual = resample::resize(&source, w, h, nearest, &false.into()).unwrap();
        let reference = source.resize_exact(w, h, filter).into_rgba8();
        for (pixel, expected) in actual.pixels().iter().zip(reference.pixels()) {
            let [r, g, b, a] = expected.0;
            assert_eq!(
                *pixel,
                tiny_skia::ColorU8::from_rgba(r, g, b, a).premultiply(),
                "{filter:?}"
            );
        }
        assert!(resample::resize(&source, w, h, nearest, &true.into()).is_none());
    }
}

#[test]
fn svg_and_png_keep_color_and_size() {
    use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
    let mut png = vec![];
    PngEncoder::new(&mut png)
        .write_image(
            &[19, 80, 200, 255].repeat(16),
            4,
            4,
            ExtendedColorType::Rgba8,
        )
        .unwrap();
    let svg=br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="4" height="4" fill="rgb(19,80,200)"/></svg>"#.to_vec();
    for (ext, bytes) in [("svg", svg), ("png", png)] {
        let page = compile(&format!(r#"#image("test.{ext}",width: 70pt)"#), bytes);
        for paper in [PaperColorMode::Standard, PaperColorMode::DarkPaper] {
            let buffer = native(&page, paper);
            let pixels = buffer.pixels().as_chunks::<4>().0;
            assert_eq!(pixels[320 * 35 + 35], [200, 80, 19, 255]);
            assert_ne!(pixels[320 * 35 + 75], [200, 80, 19, 255]);
        }
    }
}

fn dense_pdf() -> Vec<u8> {
    grid_pdf(1, 0.1)
}

pub(in crate::layout) fn grid_pdf(pitch: usize, stroke: f32) -> Vec<u8> {
    let mut ops = format!("0 G {stroke} w\n");
    for x in (0..320).step_by(pitch) {
        writeln!(ops, "{x} 0 m {x} 240 l").unwrap();
    }
    ops.push_str("S\n");
    for y in (0..240).step_by(pitch) {
        writeln!(ops, "0 {y} m 320 {y} l").unwrap();
    }
    ops.push_str("S\n");
    pdf_with_content(&ops)
}

fn pdf_with_content(ops: &str) -> Vec<u8> {
    let mut pdf = "%PDF-1.4\n".to_string();
    let mut index = String::from("xref\n0 5\n0000000000 65535 f \n");
    for (i, obj) in [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /MediaBox [0 0 320 240] /Parent 2 0 R /Resources << >> /Contents 4 0 R >>",
        &format!("<< /Length {} >>\nstream\n{ops}endstream", ops.len()),
    ]
    .iter()
    .enumerate()
    {
        writeln!(index, "{:010} 00000 n ", pdf.len()).unwrap();
        writeln!(pdf, "{} 0 obj\n{obj}\nendobj", i + 1).unwrap();
    }
    let offset = pdf.len();
    write!(
        pdf,
        "{index}trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{offset}\n%%EOF"
    )
    .unwrap();
    pdf.into_bytes()
}

#[test]
fn overlay_and_body_keep_contrast_on_both_papers_at_main_and_zoom() {
    let page = compile(
        r#"#set text(size: 24pt, fill: black)
        #place(top + left, image("figure.pdf", width: 160pt))
        #place(top + left, dx: 30pt, dy: 30pt)[(a)]
        #place(top + left, dx: 190pt, dy: 30pt)[Body]"#,
        pdf_with_content("1 g 0 0 320 240 re f\n"),
    );
    for density in [1., 2.] {
        let key = OutputPlan::new(&page)
            .native([0; 32], 0, density)
            .unwrap()
            .full;
        for paper in [PaperColorMode::Standard, PaperColorMode::DarkPaper] {
            let (_, buffer) = render_native(&page, key, paper, density, &false.into()).unwrap();
            let scale = density as usize;
            let pixels = buffer.pixels().as_chunks::<4>().0;
            let at = |x, y| pixels[y * buffer.width() as usize + x];
            for (x, on_figure) in [(0, true), (160, false)] {
                let dark = paper == PaperColorMode::DarkPaper && !on_figure;
                let bg = at((x + 10) * scale, 10 * scale);
                assert_eq!(bg[0], if dark { 31 } else { 255 });
                let luminance = |c: u8| {
                    let c = f64::from(c) / 255.;
                    if c <= 0.04045 {
                        c / 12.92
                    } else {
                        ((c + 0.055) / 1.055).powf(2.4)
                    }
                };
                let background = luminance(bg[0]);
                let mut legible = 0;
                for y in 20 * scale..90 * scale {
                    for xx in (x + 20) * scale..(x + 140) * scale {
                        let pixel = at(xx, y);
                        assert_eq!([pixel[0]; 3], pixel[..3]);
                        let ink = luminance(pixel[0]);
                        let contrast = (background.max(ink) + 0.05) / (background.min(ink) + 0.05);
                        if contrast >= 10. {
                            legible += 1;
                        }
                    }
                }
                assert!(
                    legible >= 20 * scale * scale,
                    "{paper:?} {density}x figure={on_figure}, ink={legible}"
                );
            }
        }
    }
}

#[test]
fn one_cold_pdf_serves_main_zoom_and_bright_thumbnail() {
    let page = compile(
        r#"#image("mesh.pdf", width: 100%,height: 100%)"#,
        dense_pdf(),
    );
    let plan = OutputPlan::new(&page);
    let assets = PdfAssetCache::new();
    let cancel = AtomicBool::new(false);
    let draw = |p| {
        let rect = dimensions_at(page.frame.size(), p).unwrap();
        let pixels =
            frame::render(&page, rect, p, PaperColorMode::Standard, &cancel, &assets).unwrap();
        assert_eq!((pixels.width(), pixels.height()), (rect.width, rect.height));
        (pixels, rect)
    };
    for p in [96. / 72., 1.35 * 96. / 72.] {
        let (image, _) = draw(p);
        assert!(image.data().iter().any(|&v| v < 200));
    }
    let (image, source) = draw(plan.thumbnail().cold_edge() as f32 / 320.);
    let dest = plan.key([0; 32], 0, true).unwrap().tile_rect;
    let thumb = downsample(
        image.data(),
        source,
        dest,
        PaperColorMode::Standard,
        &cancel,
    )
    .unwrap();
    let mean = thumb
        .pixels()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| u64::from(p[0]))
        .sum::<u64>() as f64
        / (320. * 240. * 255.);
    assert!((0.44..0.95).contains(&mean), "dense mesh brightness {mean}");
    let stats = assets.stats();
    assert_eq!(stats.cold_pdf_renders, 1);
    assert_eq!((stats.hits, stats.misses), (2, 1));
    assert_eq!(stats.bytes, 1024 * 768 * 4);
    drop(assets.clear());
    assert_eq!(assets.stats().bytes, 0);
}

#[test]
fn dense_stroke_cancels_mid_curve_and_matches_one_pass() {
    use std::time::{Duration, Instant};
    use tiny_skia as sk;
    use typst::{
        syntax::Span,
        visualize::{Curve, FixedStroke},
    };
    let mut page = compile("", vec![]);
    let assets = PdfAssetCache::new();
    let size = Size::new(Abs::pt(1200.), Abs::pt(240.));
    let rect = dimensions_at(size, 1.).unwrap();
    for (continuous, width, alpha) in [
        (false, 0.3, 255),
        (true, 0.3, 255),
        (false, 1.5, 255),
        (true, 1.5, 255),
        (false, 3.0, 127),
    ] {
        let mut curve = Curve::new();
        let mut reference = sk::PathBuilder::new();
        for i in 0..50_000 {
            let x = f64::from(625 + i % 500);
            let y = f64::from(2 * (i / 500));
            if i == 0 || !continuous {
                curve.move_(Point::new(Abs::pt(x), Abs::pt(y)));
                reference.move_to(x as f32, y as f32);
            }
            curve.line(Point::new(Abs::pt(x + 3.), Abs::pt(y + 4.)));
            reference.line_to(x as f32 + 3., y as f32 + 4.);
        }
        if continuous {
            curve.close();
            reference.close();
        }
        page.frame = Frame::hard(size);
        page.frame.push(
            Point::zero(),
            FrameItem::Shape(
                Geometry::Curve(curve).stroked(FixedStroke::from_pair(
                    Color::from_u8(0, 0, 0, alpha),
                    Abs::pt(width),
                )),
                Span::detached(),
            ),
        );
        let draw = |cancel: &AtomicBool| {
            frame::render(&page, rect, 1., PaperColorMode::Standard, cancel, &assets)
        };
        let cancel = AtomicBool::new(false);
        let (started, observed) = crossbeam_channel::bounded(0);
        stroke::STROKE_STARTED.set(Some(started));
        std::thread::scope(|scope| {
            let observer = scope.spawn(|| {
                observed.recv_timeout(Duration::from_secs(5)).unwrap();
                let start = Instant::now();
                cancel.store(true, Ordering::Relaxed);
                start
            });
            assert!(draw(&cancel).is_none());
            let end = Instant::now();
            let elapsed = end.duration_since(observer.join().unwrap());
            eprintln!("dense stroke {width}pt continuous={continuous}, cancellation {elapsed:?}");
            assert!(elapsed < Duration::from_millis(if cfg!(debug_assertions) { 50 } else { 2 }));
        });
        let mut expected = sk::Pixmap::new(rect.width, rect.height).unwrap();
        expected.fill(sk::Color::WHITE);
        let mut paint = sk::Paint::default();
        paint.set_color_rgba8(0, 0, 0, alpha);
        expected.stroke_path(
            &reference.finish().unwrap(),
            &paint,
            &sk::Stroke {
                width: width as f32,
                ..Default::default()
            },
            sk::Transform::identity(),
            None,
        );
        let actual = draw(&false.into()).unwrap();
        assert!(expected.data().iter().any(|v| *v < 255));
        let differences = actual
            .data()
            .iter()
            .zip(expected.data())
            .filter(|(a, b)| a != b)
            .count();
        assert_eq!(differences, 0, "{width}pt continuous={continuous}");
    }
}

#[test]
fn translucent_dashed_contours_keep_round_caps_joins_and_phase() {
    use tiny_skia as sk;
    use typst::{
        syntax::Span,
        visualize::{Curve, DashPattern, FixedStroke, LineCap, LineJoin},
    };
    let mut page = compile("", vec![]);
    let mut curve = Curve::new();
    let mut reference = sk::PathBuilder::new();
    for i in 0..600 {
        let x = f64::from(i % 30) * 9.5;
        let y = f64::from(i / 30) * 10.5;
        let p = |dx, dy| Point::new(Abs::pt(x + dx), Abs::pt(y + dy));
        curve.move_(p(0., 0.));
        curve.line(p(6., 9.));
        curve.line(p(11., 1.));
        reference.move_to(x as f32, y as f32);
        reference.line_to(x as f32 + 6., y as f32 + 9.);
        reference.line_to(x as f32 + 11., y as f32 + 1.);
    }
    let style = FixedStroke {
        cap: LineCap::Round,
        join: LineJoin::Round,
        dash: Some(DashPattern {
            array: vec![Abs::pt(12.), Abs::pt(4.)],
            phase: Abs::pt(0.75),
        }),
        ..FixedStroke::from_pair(Color::from_u8(0, 0, 0, 127), Abs::pt(3.))
    };
    page.frame.push(
        Point::zero(),
        FrameItem::Shape(Geometry::Curve(curve).stroked(style), Span::detached()),
    );
    let mut expected = sk::Pixmap::new(320, 240).unwrap();
    expected.fill(sk::Color::WHITE);
    let mut paint = sk::Paint::default();
    paint.set_color_rgba8(0, 0, 0, 127);
    expected.stroke_path(
        &reference.finish().unwrap(),
        &paint,
        &sk::Stroke {
            width: 3.,
            line_cap: sk::LineCap::Round,
            line_join: sk::LineJoin::Round,
            dash: sk::StrokeDash::new(vec![12., 4.], 0.75),
            ..Default::default()
        },
        sk::Transform::identity(),
        None,
    );
    let actual = native(&page, PaperColorMode::Standard);
    assert!(actual.pixels() == expected.data());
}

#[test]
fn dense_closed_fill_and_clip_keep_winding_across_bands() {
    use tiny_skia as sk;
    use typst::{layout::GroupItem, syntax::Span, visualize::Curve};
    let mut page = compile("", vec![]);
    let size = Size::splat(Abs::pt(512.));
    let mut outline = Curve::new();
    let mut reference = sk::PathBuilder::new();
    // Opposite winding on the inner contour makes a hole spanning bands.
    for (left, right, top, bottom) in [(12, 490, 4, 510), (370, 90, 25, 460)] {
        let mut point = |x, y, first| {
            let p = Point::new(Abs::pt(f64::from(x)), Abs::pt(f64::from(y)));
            if first {
                outline.move_(p);
                reference.move_to(x as f32, y as f32);
            } else {
                outline.line(p);
                reference.line_to(x as f32, y as f32);
            }
        };
        for y in top..=bottom {
            point(left + y % 2, y, y == top);
        }
        for y in (top..=bottom).rev() {
            point(right + y % 2, y, false);
        }
        outline.close();
        reference.close();
    }
    let mut expected = sk::Pixmap::new(512, 512).unwrap();
    expected.fill(sk::Color::WHITE);
    expected.fill_path(
        &reference.finish().unwrap(),
        &sk::Paint::default(),
        sk::FillRule::Winding,
        sk::Transform::identity(),
        None,
    );
    for clip in [false, true] {
        page.frame = Frame::hard(size);
        let mut group = GroupItem::new(Frame::soft(size));
        let geometry = if clip {
            group.clip = Some(outline.clone());
            Geometry::Rect(size)
        } else {
            Geometry::Curve(outline.clone())
        };
        group.frame.push(
            Point::zero(),
            FrameItem::Shape(geometry.filled(Color::BLACK), Span::detached()),
        );
        page.frame.push(Point::zero(), FrameItem::Group(group));
        let actual = native(&page, PaperColorMode::Standard);
        let max_diff = actual
            .pixels()
            .iter()
            .zip(expected.data())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        assert!(max_diff <= 1, "clip={clip}, maximum difference {max_diff}");
    }
}

#[test]
fn native_tile_seam_matches_overlapping_vector_crop() {
    use typst::{
        layout::GroupItem,
        syntax::Span,
        visualize::{Curve, FixedStroke},
    };
    let mut page = compile("", vec![]);
    let size = Size::new(Abs::pt(3600.), Abs::pt(240.));
    page.frame = Frame::hard(size);
    let mut layer = Frame::soft(size);
    let point = |x, y| Point::new(Abs::pt(x), Abs::pt(y));
    for i in 0..100 {
        let x = 625. + f64::from(i) * 3.75;
        let mut curve = Curve::new();
        curve.move_(point(x, 0.));
        curve.line(point(x + 192.25, 131.75));
        curve.line(point(x - 97.5, 240.));
        let width = if i % 2 == 0 { 0.3 } else { 1.5 };
        layer.push(
            Point::zero(),
            FrameItem::Shape(
                Geometry::Curve(curve)
                    .stroked(FixedStroke::from_pair(Color::BLACK, Abs::pt(width))),
                Span::detached(),
            ),
        );
    }
    let mut group = GroupItem::new(layer);
    let mut clip = Curve::new();
    clip.move_(point(375., 0.));
    clip.line(point(1250., 12.));
    clip.line(point(1180., 240.));
    clip.line(point(480., 227.));
    clip.close();
    group.clip = Some(clip);
    page.frame.push(Point::zero(), FrameItem::Group(group));
    let grid = OutputPlan::new(&page).native([1; 32], 0, 1.25).unwrap();
    let full = grid.full.tile_rect;
    assert_eq!((full.width, full.height), (4500, 300));
    assert!(grid.tiled() && !grid.clipped());
    let draw = |x| {
        let key = RasterKey {
            tile_rect: TileRect {
                x,
                width: 1024,
                ..full
            },
            ..grid.full
        };
        let (actual, image) =
            render_native(&page, key, PaperColorMode::Standard, 1.25, &false.into()).unwrap();
        assert_eq!(actual, key);
        assert_eq!((image.width(), image.height()), (1024, 300));
        image
    };
    let tiles = [draw(0), draw(1024)];
    let interior = draw(512);
    let (mut count_gt8, mut max_channel_diff, mut seam_ink) = (0, 0, 0);
    for y in 0..300 {
        for x in 512..1536 {
            let offset = (y * 1024 + x % 1024) * 4;
            let reference = (y * 1024 + x - 512) * 4;
            let pixel = &tiles[x / 1024].pixels()[offset..offset + 4];
            let expected = &interior.pixels()[reference..reference + 4];
            let diff = pixel
                .iter()
                .zip(expected)
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap();
            count_gt8 += usize::from(diff > 8);
            max_channel_diff = max_channel_diff.max(diff);
            if (1023..=1024).contains(&x) && expected[0] < 255 {
                seam_ink += 1;
            }
        }
    }
    assert!(seam_ink > 0);
    assert_eq!(count_gt8, 0, "max channel diff {max_channel_diff}");
    assert!(max_channel_diff <= 1, "max channel diff {max_channel_diff}");
}

#[test]
fn cropped_tile_skips_pdf_and_retains_overflow_and_stroke() {
    use typst::{layout::GroupItem, syntax::Span, visualize::FixedStroke};
    let mut page = compile(r#"#image("mesh.pdf", width: 120pt)"#, dense_pdf());
    let size = page.frame.size();
    let mut root = Frame::hard(size);
    root.push(Point::zero(), FrameItem::Group(GroupItem::new(page.frame)));
    // Origin and nominal bounds are off tile, but the child overflows.
    let mut overflowing = Frame::soft(Size::splat(Abs::pt(10.)));
    overflowing.push(
        Point::new(Abs::pt(215.), Abs::pt(10.)),
        FrameItem::Shape(
            Geometry::Rect(Size::splat(Abs::pt(15.))).filled(Color::BLACK),
            Span::detached(),
        ),
    );
    root.push(Point::zero(), FrameItem::Group(GroupItem::new(overflowing)));
    root.push(
        Point::new(Abs::pt(198.), Abs::zero()),
        FrameItem::Shape(
            Geometry::Line(Point::new(Abs::zero(), Abs::pt(80.)))
                .stroked(FixedStroke::from_pair(Color::BLACK, Abs::pt(10.))),
            Span::detached(),
        ),
    );
    page.frame = root;
    let rect = TileRect {
        x: 200,
        y: 0,
        width: 100,
        height: 100,
    };
    let tile = crop(&page, rect, 1., PaperColorMode::Standard);
    let assets = PdfAssetCache::new();
    let image = frame::render(
        &tile,
        rect,
        1.,
        PaperColorMode::Standard,
        &false.into(),
        &assets,
    )
    .unwrap();
    assert_eq!(assets.stats().cold_pdf_renders, 0);
    assert_eq!(assets.stats().misses, 0);
    assert_eq!(image.pixel(20, 15).unwrap().red(), 0);
    assert_eq!(image.pixel(0, 15).unwrap().red(), 0);
    assert_eq!(image.pixel(80, 15).unwrap().red(), 255);
}

fn compare_with_reference(page: &Page, name: &str, paper: PaperColorMode, tolerance: f64) {
    let actual = native(page, paper);
    let mut reference = page.clone();
    if paper == PaperColorMode::DarkPaper {
        let mut fill = reference.fill_or_white();
        if let Some(paint) = &mut fill {
            darken(paint);
        }
        reference.fill = Smart::Custom(fill);
        dark_frame(&mut reference.frame, &false.into());
    }
    let reference = typst_render::render(
        &reference,
        &typst_render::RenderOptions {
            pixel_per_pt: 1.0.into(),
            render_bleed: false,
        },
    );
    assert_eq!(
        (actual.width(), actual.height()),
        (reference.width(), reference.height())
    );
    // Compare only ink. Blank margins must not hide a missing glyph or image.
    let background = if paper == PaperColorMode::DarkPaper {
        31u8
    } else {
        255
    };
    let mut delta = 0u64;
    let mut ink = 0u64;
    for (actual, expected) in actual
        .pixels()
        .as_chunks::<4>()
        .0
        .iter()
        .zip(reference.data().as_chunks::<4>().0)
    {
        for c in 0..3 {
            delta += u64::from(actual[2 - c].abs_diff(expected[c]));
            ink += u64::from(expected[c].abs_diff(background));
        }
    }
    assert!(ink > 0);
    let error = delta as f64 / ink as f64;
    eprintln!("{name} {paper:?} ink-relative pixel error {error:.5}");
    assert!(error <= tolerance, "{name}: {error} > {tolerance}");
}

#[test]
fn reference_pixel_parity_on_both_papers() {
    use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
    let mut png = vec![];
    PngEncoder::new(&mut png)
        .write_image(
            &[25, 70, 180, 255].repeat(16),
            4,
            4,
            ExtendedColorType::Rgba8,
        )
        .unwrap();
    let svg=br#"<svg xmlns="http://www.w3.org/2000/svg" width="50" height="50"><circle cx="25" cy="25" r="20" fill="green"/></svg>"#.to_vec();
    let pdf = grid_pdf(16, 2.);
    for (name, body, asset, tolerance) in [
        ("text", "#text(size: 24pt)[Native type]", vec![], 0.18),
        (
            "math",
            "#set text(size: 22pt)\n$ sum_(i=1)^n i^2 + sqrt(1+x) $",
            vec![],
            0.22,
        ),
        (
            "gradient",
            "#rect(width: 140pt,height: 80pt,fill: gradient.linear(red,blue))",
            vec![],
            0.025,
        ),
        (
            "tiling",
            "#rect(width: 120pt,height: 80pt,fill: tiling(size: (10pt,10pt), rect(width: 6pt,height: 6pt,fill: red)))",
            vec![],
            0.025,
        ),
        (
            "clip and rotation",
            "#box(width: 80pt,height: 60pt,clip: true,rotate(24deg,rect(width: 100pt,height: 60pt,fill: red,stroke: 2pt)))",
            vec![],
            0.04,
        ),
        ("svg", r#"#image("a.svg",width: 80pt)"#, svg, 0.03),
        ("png", r#"#image("a.png",width: 80pt)"#, png, 0.01),
        // The reference rasterizes two-pixel strokes at 1:1. Fractional
        // 3.2:1 area reduction redistributes coverage at both edges.
        ("pdf", r#"#image("a.pdf",width: 320pt)"#, pdf, 0.11),
    ] {
        let page = compile(body, asset);
        for paper in [PaperColorMode::Standard, PaperColorMode::DarkPaper] {
            compare_with_reference(&page, name, paper, tolerance);
        }
    }
}

#[test]
fn concurrent_pdf_requests_share_one_flight_and_probe_reports_warmth() {
    let page = compile(
        r#"#image("one.pdf", width: 100%,height: 100%)"#,
        grid_pdf(12, 1.25),
    );
    let assets = PdfAssetCache::new();
    let backend = TypstCpuBackend;
    assert!(backend.has_cold_pdf(&page, 1., &assets));
    let key = OutputPlan::new(&page).native([0; 32], 0, 1.).unwrap().full;
    let cancel = AtomicBool::new(false);
    let draw = || {
        backend
            .render(RasterRequest {
                page: &page,
                key,
                paper: PaperColorMode::Standard,
                target: RasterTarget::Main { density: 1. },
                cancel: &cancel,
                assets: &assets,
            })
            .unwrap()
            .1
    };
    std::thread::scope(|s| {
        let first = s.spawn(draw);
        let second = draw();
        assert_eq!(first.join().unwrap().pixels(), second.pixels());
        assert_eq!(second.width(), 320);
        assert!(second.pixels().iter().any(|&value| value < 200));
    });
    assert_eq!(assets.stats().cold_pdf_renders, 1);
    assert_eq!(assets.stats().hits, 1);
    assert!(!backend.has_cold_pdf(&page, 1.35, &assets));
    assert!(backend.has_cold_pdf(&page, 5., &assets));
}
