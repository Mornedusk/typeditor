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

fn compile(body: &str, asset: Vec<u8>) -> Page {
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

fn grid_pdf(pitch: usize, stroke: f32) -> Vec<u8> {
    let mut ops = format!("0 G {stroke} w\n");
    for x in (0..320).step_by(pitch) {
        writeln!(ops, "{x} 0 m {x} 240 l").unwrap();
    }
    ops.push_str("S\n");
    for y in (0..240).step_by(pitch) {
        writeln!(ops, "0 {y} m 320 {y} l").unwrap();
    }
    ops.push_str("S\n");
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
fn one_cold_pdf_serves_main_zoom_and_bright_thumbnail() {
    let page = compile(
        r#"#image("mesh.pdf", width: 100%,height: 100%)"#,
        dense_pdf(),
    );
    let plan = OutputPlan::new(&page);
    let assets = pdf_assets::PdfAssetCache::new();
    assets.reset_for_tests();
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
    assets.reset_for_tests();
    assert_eq!(assets.stats().bytes, 0);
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
    let assets = pdf_assets::PdfAssetCache::new();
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
    let assets = pdf_assets::PdfAssetCache::new();
    assert!(TypstCpuBackend.has_cold_pdf(&page, 1.));
    let rect = dimensions_at(page.frame.size(), 1.).unwrap();
    let draw = || {
        frame::render(
            &page,
            rect,
            1.,
            PaperColorMode::Standard,
            &false.into(),
            &assets,
        )
        .unwrap()
    };
    std::thread::scope(|s| {
        let first = s.spawn(draw);
        let second = draw();
        assert_eq!(first.join().unwrap().data(), second.data());
    });
    assert_eq!(assets.stats().cold_pdf_renders, 1);
    assert_eq!(assets.stats().hits, 1);
    let standard = native(&page, PaperColorMode::Standard);
    assert_eq!(standard.width(), 320);
    assert!(!TypstCpuBackend.has_cold_pdf(&page, 1.35));
    assert!(TypstCpuBackend.has_cold_pdf(&page, 5.));
}
