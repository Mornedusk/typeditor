use super::*;

#[test]
fn upload_admission_checks_bytes_and_elapsed_time() {
    let mut budget = Uploads::default();
    assert!(budget.admit(16 << 20));
    assert!(!budget.admit(1));
    budget.begin();
    assert!(budget.admit(1));
    budget.elapsed = Duration::from_micros(2500);
    assert!(!budget.admit(1));
}
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};
use typeditor_core::{
    contracts::{FrozenWorld, PagedDocument, ProjectConfig, WorldProvider},
    vfs::Vfs,
};
use typst::{
    layout::{GroupItem, Ratio},
    visualize::{Color, Curve, DashPattern, FixedStroke},
};

pub(in crate::view) struct Project {
    pub root: PathBuf,
    pub vfs: Vfs,
}

impl Project {
    pub fn new(src: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "typeditor-vector-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).expect("unique project directory");
        fs::write(root.join("main.typ"), src).expect("write project");
        let vfs = Vfs::with_system_fonts(ProjectConfig::new(&root, "main.typ"), false)
            .expect("embedded fonts");
        Self { root, vfs }
    }

    pub fn compile(&self) -> (Arc<dyn FrozenWorld>, PagedDocument) {
        let world = self.vfs.freeze(self.vfs.build_id()).expect("frozen VFS");
        let doc = typst::compile::<PagedDocument>(world.upcast())
            .output
            .expect("real Typst document");
        (world, doc)
    }

    pub fn png(&self) {
        image::RgbaImage::from_pixel(512, 256, image::Rgba([10, 20, 30, 128]))
            .save(self.root.join("test.png"))
            .expect("save PNG");
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

const SETUP: &str = "#set page(width:auto,height:auto,margin:0pt)\n#set text(size:12pt)\n";
const LEFT: &str = r##"#box(width: 1pt, height: 1pt, baseline: bottom, fill: rgb("#010203"))[]"##;
const RIGHT: &str = r##"#box(width: 1pt, height: 1pt, baseline: bottom, fill: rgb("#030201"))[]"##;

#[test]
fn fraction_is_rasterized_with_separate_numerator_and_denominator_hits() {
    let math = "$frac(a,b)$";
    let project = Project::new(&[SETUP, LEFT, math, RIGHT].concat());
    let (world, doc) = project.compile();
    let start = SETUP.len() + LEFT.len();
    let formula = start..start + math.len();
    let frame = &doc.pages()[0].frame;
    let list =
        convert(&doc, world.upcast(), formula.clone(), false, 1.25, 0).expect("valid probes");
    assert_eq!(list.ops.len(), 1);
    assert_eq!(list.images().count(), 1);
    assert!((f32::from(list.baseline.y) - 8.196 * 4. / 3.).abs() < 0.01);
    assert_eq!(list.hits.len(), 2);
    for (hit, expected) in list.hits.iter().zip([6..7, 8..9]) {
        let left = hit.bounds.left_center() - list.baseline;
        let right = hit.bounds.right_center() - list.baseline;
        assert_eq!(list.hit(left.x.into(), left.y.into()), expected.start);
        assert_eq!(list.hit(right.x.into(), right.y.into()), expected.end);
    }
    assert!(list.descent >= f32::from(list.hits[1].bounds.bottom() - list.baseline.y));
    let mut missing = Frame::soft(frame.size());
    for (p, item) in frame.items() {
        if matches!(item, FrameItem::Group(_)) {
            continue;
        }
        missing.push(*p, item.clone());
    }
    assert!(geometry(&missing, world.upcast(), formula, false, 1., Output::Raster).is_none());
}

#[test]
fn nested_transforms_and_rectangular_masks_constrain_actual_ink() {
    let project = Project::new("$ x $");
    let (world, _) = project.compile();
    let mut shape = Frame::soft(Size::splat(Abs::pt(10.)));
    let mut stroke = FixedStroke::from_pair(Color::BLUE, Abs::pt(0.5));
    stroke.dash = Some(DashPattern {
        array: vec![Abs::pt(1.), Abs::pt(2.)],
        phase: Abs::zero(),
    });
    let mut rect = Geometry::Rect(shape.size()).filled(Color::RED);
    rect.stroke = Some(stroke);
    shape.push(Point::zero(), FrameItem::Shape(rect, Span::detached()));
    let mut group = GroupItem::new(shape);
    group.transform = Transform::scale(Ratio::new(2.), Ratio::new(2.));
    group.clip = Some(Curve::rect(Size::splat(Abs::pt(5.))));
    let make = |group| {
        let mut frame = Frame::soft(Size::splat(Abs::pt(30.)));
        frame.push(Point::splat(Abs::pt(2.)), FrameItem::Group(group));
        frame.clip(Curve::rect(Size::splat(Abs::pt(9.))));
        geometry(&frame, world.upcast(), 0..5, true, 1., Output::Paths)
            .map(|measured| measured.list)
    };
    let list = make(group.clone()).expect("transformed rect with dash");
    let op = &list.ops[0];
    assert_eq!(op.ink.left(), px(2. * 4. / 3.));
    assert_eq!(op.ink.right(), px(12.));
    assert_eq!(op.ink, op.clip.expect("intersected masks"));
    let Drawing::Path(path) = &op.drawing else {
        panic!("shape must stay vector")
    };
    assert!(
        path.build(point(px(20.), px(40.)), gpui::PathBuilder::fill())
            .is_some()
    );
    group.clip = Some(Curve::ellipse(Size::splat(Abs::pt(5.))));
    assert!(make(group.clone()).is_none());
    group.clip = None;
    group.transform = Transform::scale(Ratio::new(2.), Ratio::new(3.));
    assert!(make(group).is_none());
}

#[test]
fn image_leaf_uses_device_pixels_and_straight_alpha() {
    let math = r#"$ #image("test.png",width:12pt) $"#;
    let project = Project::new(&[SETUP, math].concat());
    project.png();
    let (world, doc) = project.compile();
    let list = convert(
        &doc,
        world.upcast(),
        SETUP.len()..SETUP.len() + math.len(),
        true,
        2.,
        0,
    )
    .expect("raster leaf");
    let image = list.images().next().expect("image");
    let data = image.as_bytes(0).expect("first frame");
    assert!(data.as_chunks::<4>().0.contains(&[30, 20, 10, 128]));
    assert!(list.bytes() > data.len());
    for i in 0..100 {
        let byte = list.hit(list.advance * i as f32 / 100., 0.);
        assert!((1..math.len()).contains(&byte) && math.is_char_boundary(byte));
    }
}

#[test]
fn transparent_ink_is_snapped_at_each_physical_scale_without_clipping_or_probes() {
    let math = "$sqrt(frac(a,b))$";
    let project = Project::new(&[SETUP, LEFT, math, RIGHT].concat());
    let (world, doc) = project.compile();
    let start = SETUP.len() + LEFT.len();
    let formula = start..start + math.len();
    let frame = &doc.pages()[0].frame;
    let outline = geometry(
        frame,
        world.upcast(),
        formula.clone(),
        false,
        1.,
        Output::Paths,
    )
    .unwrap()
    .list;
    assert!(!outline.ops.is_empty());
    let measured = geometry(
        frame,
        world.upcast(),
        formula.clone(),
        false,
        1.,
        Output::Raster,
    )
    .unwrap();
    assert!(measured.list.ops.is_empty());
    let oversized = convert(&doc, world.upcast(), formula.clone(), false, 256., 0).unwrap();
    assert_eq!(oversized.ops.len(), outline.ops.len());
    assert_eq!(oversized.images().count(), 0);
    for scale in [1., 1.25, 1.5, 2.] {
        let list = convert(&doc, world.upcast(), formula.clone(), false, scale, 0).unwrap();
        assert_eq!(
            (list.advance, list.ascent, list.descent),
            (outline.advance, outline.ascent, outline.descent)
        );
        assert_eq!(list.hits.len(), outline.hits.len());
        let image = list.images().next().unwrap();
        let w = usize::from(image.size(0).width);
        let h = usize::from(image.size(0).height);
        let extent = page_point(frame.size().to_point());
        let span = |low: Pixels, high: Pixels| {
            ((f32::from(high) * scale).ceil() - (f32::from(low) * scale).floor()) as usize + 2
        };
        let bounds = outline
            .ops
            .iter()
            .fold(Rect::from_corners(P::default(), extent), |r, op| {
                r.union(&op.ink)
            });
        assert_eq!(
            (w, h),
            (
                span(bounds.left(), bounds.right()),
                span(bounds.top(), bounds.bottom())
            )
        );
        let b = snapped_image(point(px(5.37), px(-1.42)), image, scale);
        for edge in [b.left(), b.right(), b.top(), b.bottom()] {
            assert!((f32::from(edge) * scale - (f32::from(edge) * scale).round()).abs() < 0.0001);
        }
        assert_eq!((f32::from(b.size.width) * scale).round() as usize, w);
        assert_eq!((f32::from(b.size.height) * scale).round() as usize, h);
        let data = image.as_bytes(0).unwrap().as_chunks::<4>().0;
        assert!(data.iter().any(|p| p[3] > 0));
        assert!(
            data.iter().all(|p| p[..3] == [0; 3]),
            "baseline markers leaked"
        );
        assert!(
            data.iter()
                .enumerate()
                .all(|(i, p)| p[3] == 0
                    || (i / w > 0 && i / w < h - 1 && i % w > 0 && i % w < w - 1))
        );
        let alphas: std::collections::HashSet<_> = data.iter().map(|p| p[3]).collect();
        assert!(alphas.len() > 8);
    }
    let large = convert(&doc, world.upcast(), formula, false, 256., 0).unwrap();
    assert!(large.images().next().is_none());
    assert_eq!(large.hits.len(), outline.hits.len());
}

#[test]
fn straight_channels_survive_optical_weight_adjustment() {
    let mut light = [100, 50, 25, 128];
    let mut dark = light;
    straight_bgra(&mut light, Some(coverage_table(0xffffff)));
    straight_bgra(&mut dark, Some(coverage_table(0)));
    assert_eq!(&light[..3], &[50, 100, 199]);
    assert_eq!(&dark[..3], &light[..3]);
    assert!(light[3] > dark[3] && dark[3] > 128);
}
