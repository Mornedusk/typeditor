use super::*;
use typst::{
    foundations::{Bytes, Content},
    layout::{Em, GroupItem, Point},
    syntax::Span,
    text::{Font, Glyph, Lang},
};

fn embedded_font(sample: &str) -> Font {
    typst_assets::fonts()
        .find_map(|data| {
            let face = ttf_parser::Face::parse(data, 0).unwrap();
            sample
                .chars()
                .all(|ch| face.glyph_index(ch).is_some())
                .then(|| Font::new(Bytes::new(data), 0).unwrap())
        })
        .unwrap()
}

#[cfg(windows)]
fn songti() -> Option<Font> {
    if let Some(windows) = std::env::var_os("WINDIR") {
        let path = std::path::PathBuf::from(windows)
            .join("Fonts")
            .join("simsun.ttc");
        match std::fs::read(path) {
            Ok(data) => return Some(Font::new(Bytes::new(data), 0).unwrap()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("could not read the system SimSun collection: {error}"),
        }
    }
    None
}

fn text(font: Font, sample: &str, lang: Lang) -> TextItem {
    let size = Abs::pt(16.);
    let font = font.instantiate(Default::default(), size, &Default::default());
    let glyphs = sample
        .char_indices()
        .map(|(start, ch)| {
            let id = font.ttf().glyph_index(ch).unwrap();
            Glyph {
                id: id.0,
                x_advance: font.to_em(font.ttf().glyph_hor_advance(id).unwrap()),
                x_offset: Em::zero(),
                y_advance: Em::zero(),
                y_offset: Em::zero(),
                range: start as u16..(start + ch.len_utf8()) as u16,
                span: (Span::detached(), 0),
            }
        })
        .collect();
    TextItem {
        font,
        size,
        fill: Color::BLACK.into(),
        stroke: None,
        lang,
        region: None,
        text: sample.into(),
        glyphs,
    }
}

fn page() -> Page {
    Page {
        frame: Frame::hard(Size::new(Abs::pt(96.), Abs::pt(40.))),
        bleed: Default::default(),
        fill: Smart::Auto,
        numbering: None,
        supplement: Content::empty(),
        number: 1,
    }
}

fn draw(page: &Page, paper: PaperColorMode, lcd: bool) -> Pixmap {
    let rect = super::super::dimensions_at(page.frame.size(), 1.).unwrap();
    render(
        page,
        rect,
        1.,
        paper,
        lcd,
        &false.into(),
        &PdfAssetCache::new(),
    )
    .unwrap()
}

fn max_chroma(pixels: &Pixmap) -> u8 {
    pixels
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| p[0].max(p[1]).max(p[2]) - p[0].min(p[1]).min(p[2]))
        .max()
        .unwrap()
}

#[test]
fn latin_dash_has_a_continuous_stem_on_both_papers() {
    let sample = "—";
    assert_horizontal_stem(&text(embedded_font(sample), sample, Lang::ENGLISH));
}

#[cfg(windows)]
#[test]
fn songti_one_has_a_continuous_stem_on_both_papers() {
    let Some(font) = songti() else {
        eprintln!("Windows SimSun collection unavailable; skipped the Songti probe");
        return;
    };
    assert_horizontal_stem(&text(font, "一", Lang::CHINESE));
}

fn luminance(pixel: sk::PremultipliedColorU8) -> f32 {
    0.2126 * LINEAR[usize::from(pixel.red())]
        + 0.7152 * LINEAR[usize::from(pixel.green())]
        + 0.0722 * LINEAR[usize::from(pixel.blue())]
}

fn assert_horizontal_stem(text: &TextItem) {
    for paper in [PaperColorMode::Standard, PaperColorMode::DarkPaper] {
        let at_baseline = |y| {
            let mut page = page();
            page.frame.push(
                Point::new(Abs::pt(8.25), Abs::pt(y)),
                FrameItem::Text(text.clone()),
            );
            draw(&page, paper, true)
        };
        let center = at_baseline(24.);
        let chroma = max_chroma(&center);
        assert!((1..=8).contains(&chroma));
        assert_eq!(center.data(), at_baseline(23.5).data());
        assert_eq!(center.data(), at_baseline(24.375).data());
        assert_ne!(center.data(), at_baseline(24.5).data());

        let background = center.pixel(0, 0).unwrap();
        let backdrop = luminance(background);
        let columns: Vec<_> = (0..center.width())
            .filter(|&x| (0..center.height()).any(|y| center.pixel(x, y).unwrap() != background))
            .collect();
        let left = *columns.first().unwrap();
        let right = *columns.last().unwrap();
        assert!(
            right - left >= 8,
            "{:?}: stem footprint is too short",
            text.text
        );
        // Exclude glyph ends. A single isolated dark pixel cannot pass:
        // the whole middle half must maintain contrast in one device row.
        let inset = (right - left) / 4;
        let peak = (0..center.height())
            .map(|y| {
                (left + inset..=right - inset)
                    .map(|x| {
                        let ink = luminance(center.pixel(x, y).unwrap());
                        (backdrop.max(ink) + 0.05) / (backdrop.min(ink) + 0.05)
                    })
                    .fold(f32::INFINITY, f32::min)
            })
            .fold(1., f32::max);
        eprintln!(
            "{:?} {:?} {paper:?}, 16 ppem: continuous contrast {peak:.2}:1, RGB spread {chroma}",
            text.font.font().info().family,
            text.text,
        );
        assert!(peak >= 2.5, "weak horizontal stem: {peak:.2}:1");
    }
}

#[test]
fn transparent_paper_and_skewed_text_use_grayscale() {
    let text = text(embedded_font("Type"), "Type", Lang::ENGLISH);
    let mut page = page();
    let origin = Point::new(Abs::pt(8.25), Abs::pt(24.));
    page.frame.push(
        Point::zero(),
        FrameItem::Shape(
            Geometry::Rect(Size::new(Abs::pt(64.), Abs::pt(40.))).filled(Color::WHITE),
            Span::detached(),
        ),
    );
    page.frame.push(origin, FrameItem::Text(text.clone()));
    page.fill = Smart::Custom(None);
    let transparent = draw(&page, PaperColorMode::Standard, true);
    assert_eq!(transparent.pixel(95, 39).unwrap().alpha(), 0);
    assert_eq!(max_chroma(&transparent), 0);
    let gray = draw(&page, PaperColorMode::Standard, false);
    assert_eq!(gray.data(), transparent.data());

    page.fill = Smart::Auto;
    page.frame = Frame::hard(page.frame.size());
    let mut child = Frame::soft(page.frame.size());
    child.push(origin, FrameItem::Text(text));
    let mut group = GroupItem::new(child);
    group.transform = typst::layout::Transform::rotate(typst::layout::Angle::deg(5.));
    page.frame.push(Point::zero(), FrameItem::Group(group));
    let rotated = draw(&page, PaperColorMode::Standard, true);
    assert_eq!(max_chroma(&rotated), 0);
    assert!(rotated.pixels().iter().any(|pixel| pixel.green() < 128));
}

#[test]
fn padded_native_tiles_keep_lcd_and_cpu_thumbnail_uses_grayscale() {
    use super::super::{OutputPlan, render_native, thumbnail};

    let mut page = page();
    page.frame = Frame::hard(Size::new(Abs::pt(640.), Abs::pt(400.)));
    page.frame.push(
        Point::new(Abs::pt(119.875), Abs::pt(145.5)),
        FrameItem::Text(text(embedded_font("Type"), "Type", Lang::ENGLISH)),
    );
    let plan = OutputPlan::new(&page);
    let main = plan.native([0; 32], 0, 1.).unwrap().full;
    let rect = TileRect {
        x: 128,
        y: 128,
        width: 128,
        height: 96,
    };
    let paper = PaperColorMode::Standard;
    let cancel = AtomicBool::new(false);
    let (_, full) = render_native(&page, main, paper, 1., &cancel).unwrap();
    let (_, tile) = render_native(
        &page,
        crate::contracts::RasterKey {
            tile_rect: rect,
            ..main
        },
        paper,
        1.,
        &cancel,
    )
    .unwrap();
    let tile_pixels = tile.pixels().as_chunks::<4>().0;
    assert!(tile_pixels.iter().any(|p| p[0] != p[1] || p[1] != p[2]));
    for y in 0..rect.height as usize {
        let width = rect.width as usize * 4;
        let src = ((y + rect.y as usize) * full.width() as usize + rect.x as usize) * 4;
        let dst = y * width;
        assert_eq!(
            &full.pixels()[src..src + width],
            &tile.pixels()[dst..dst + width],
        );
    }

    let (_, thumb) = thumbnail::render_thumbnail(
        &page,
        plan.key([1; 32], 0, true).unwrap(),
        paper,
        plan.thumbnail(),
        &cancel,
        &PdfAssetCache::new(),
    )
    .unwrap();
    let thumb_pixels = thumb.pixels().as_chunks::<4>().0;
    assert!(thumb_pixels.iter().any(|p| p[0] < 250));
    assert!(thumb_pixels.iter().all(|p| p[0] == p[1] && p[1] == p[2]));
}

#[test]
fn fractional_density_glyph_ties_match_overlapping_crop() {
    let density = 1.35_f32;
    let points = |px| Abs::pt(px / f64::from(density));
    let paper = PaperColorMode::Standard;
    let cancel = AtomicBool::new(false);
    let assets = PdfAssetCache::new();
    let crop = TileRect {
        x: 100,
        y: 15,
        width: 24,
        height: 30,
    };
    for (x, y) in [(105.125, 24.5), (105.375, 25.5)] {
        let mut page = page();
        page.frame.push(
            Point::new(points(x), points(y)),
            FrameItem::Text(text(embedded_font("M"), "M", Lang::ENGLISH)),
        );
        let full = super::super::dimensions_at(page.frame.size(), density).unwrap();
        let original = render(&page, full, density, paper, true, &cancel, &assets).unwrap();
        let cropped = super::super::crop(&page, crop, density, paper);
        let tile = render(&cropped, crop, density, paper, true, &cancel, &assets).unwrap();
        assert!(tile.pixels().iter().any(|p| p.green() < 128));
        for y in 0..crop.height {
            let start = ((crop.y + y) * full.width + crop.x) as usize;
            let local = (y * crop.width) as usize;
            let width = crop.width as usize;
            assert_eq!(
                &tile.pixels()[local..local + width],
                &original.pixels()[start..start + width],
            );
        }
    }
}
