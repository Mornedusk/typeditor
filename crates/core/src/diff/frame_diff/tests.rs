use super::*;
use crate::{
    contracts::{FrozenWorld, ProjectConfig},
    vfs::{OverlayWorld, Vfs},
};
use std::{fs, ops::Range, path::PathBuf};
use typst::{
    World, WorldExt,
    layout::{Frame, FrameItem, Point, Rect},
};
use typst_layout::PagedDocument;
use typst_syntax::{Source, Span};

const PAGE: &str = "#set page(width: 240pt, height: 180pt, margin: 20pt)\n\
    #set text(font: \"Libertinus Serif\", fallback: false, size: 11pt)\n";

const MATH_PAGE: &str = "#set page(width: 720pt, height: 960pt, margin: 24pt)\n\
    #set text(font: \"Libertinus Serif\", fallback: false)\n";
const SUM_BEFORE: &str = "$ sum_(i=1)^N E_i $";
const SUM_AFTER: &str = "$ sum_(i=1)^M E_i $";

struct Project {
    vfs: Vfs,
    _dir: tempfile::TempDir,
}

struct Compiled {
    doc: PagedDocument,
    world: OverlayWorld,
}

impl Project {
    fn new(files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().expect("temporary project");
        fs::write(dir.path().join("main.typ"), "").expect("entrypoint");
        for (name, contents) in files {
            fs::write(dir.path().join(name), contents).expect("fixture file");
        }
        let vfs = Vfs::with_system_fonts(ProjectConfig::new(dir.path(), "main.typ"), false)
            .expect("VFS with embedded fonts");
        Self { vfs, _dir: dir }
    }

    fn compile(&self, main: &str) -> Compiled {
        self.compile_with(main, &[])
    }

    fn compile_with(&self, main: &str, files: &[(&str, &str)]) -> Compiled {
        let main_id = self.vfs.main();
        let sources = std::iter::once((main_id, Source::new(main_id, main.into())))
            .chain(files.iter().map(|(name, input)| {
                let id = self.vfs.file_id(*name).expect("fixture file ID");
                (id, Source::new(id, (*input).into()))
            }))
            .collect();
        let world = OverlayWorld::new(self.vfs.freeze_latest(), sources, None);
        let doc = typst::compile::<PagedDocument>(&world)
            .output
            .unwrap_or_else(|diagnostics| panic!("Typst fixture failed: {diagnostics:?}"));
        Compiled { doc, world }
    }
}

fn resolve(world: &OverlayWorld, span: Span) -> Option<(PathBuf, Range<usize>)> {
    Some((world.path_for(span.id()?)?, world.range(span)?))
}

fn compare(before: &Compiled, after: &Compiled, hunks: &[SourceHunkRef]) -> FrameDiffPlan {
    let plan = frame_diff(
        &before.doc,
        &after.doc,
        hunks,
        &|span| resolve(&before.world, span),
        &|span| resolve(&after.world, span),
    );
    assert_plan(&plan, &before.doc, &after.doc);
    plan
}

fn near(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 0.01, "{actual} != {expected}");
}

fn assert_plan(plan: &FrameDiffPlan, before: &PagedDocument, after: &PagedDocument) {
    let mut after_pages = Vec::new();
    let mut ids = Vec::new();
    let (mut removed, mut added) = (0, 0);
    for page in &plan.pages {
        let height = page.after_page_1based.map(|number| {
            after_pages.push(number);
            let frame = &after.pages()[number as usize - 1].frame;
            near(page.width_pt, frame.width().to_pt());
            frame.height().to_pt()
        });
        let mut next_y = 0.0;
        for band in &page.bands {
            match band {
                PageBand::Untouched {
                    after_page_1based,
                    y0_pt,
                    y1_pt,
                } => {
                    assert_eq!(Some(*after_page_1based), page.after_page_1based);
                    assert_eq!(*y0_pt, next_y);
                    assert!(y1_pt > y0_pt);
                    next_y = *y1_pt;
                }
                PageBand::Change {
                    band_id,
                    before: old,
                    after: new,
                    ..
                } => {
                    ids.push(*band_id);
                    assert!(old.is_some() || new.is_some());
                    for (slice, document) in [(old, before), (new, after)] {
                        if let Some(slice) = slice {
                            let frame = &document.pages()[slice.page_1based as usize - 1].frame;
                            assert!(slice.y0_pt >= 0.0 && slice.y1_pt <= frame.height().to_pt());
                            assert!(slice.y0_pt <= slice.y1_pt);
                            for mark in &slice.marks {
                                assert!(mark.rect_pt.x.is_finite() && mark.rect_pt.y.is_finite());
                                assert!(mark.rect_pt.width > 0.0 && mark.rect_pt.height > 0.0);
                                assert!(mark.rect_pt.y + 0.01 >= slice.y0_pt);
                                assert!(bottom(mark) <= slice.y1_pt + 0.01);
                            }
                        }
                    }
                    if let Some(slice) = old {
                        removed += slice.marks.len();
                    }
                    if let Some(slice) = new {
                        assert_eq!(Some(slice.page_1based), page.after_page_1based);
                        assert_eq!(slice.y0_pt, next_y);
                        next_y = slice.y1_pt;
                        added += slice.marks.len();
                    }
                }
            }
        }
        if let Some(height) = height {
            assert_eq!(next_y, height);
        }
    }
    assert_eq!(
        after_pages,
        (1..=after.pages().len() as u32).collect::<Vec<_>>()
    );
    assert_eq!(ids, (1..=ids.len() as u64).collect::<Vec<_>>());
    assert_eq!(plan.change_count, ids.len());
    assert_eq!((plan.deleted_marks, plan.added_marks), (removed, added));

    for (document, old_side) in [(before, true), (after, false)] {
        let mut pages = Vec::new();
        for pair in &plan.side_by_side {
            let (number, marks) = if old_side {
                (pair.before_page_1based, &pair.before_marks)
            } else {
                (pair.after_page_1based, &pair.after_marks)
            };
            if let Some(number) = number {
                pages.push(number);
                let mut remaining = marks.iter().collect::<Vec<_>>();
                for band in plan.pages.iter().flat_map(|page| &page.bands) {
                    if let PageBand::Change { before, after, .. } = band {
                        let slice = if old_side { before } else { after };
                        if let Some(slice) =
                            slice.as_ref().filter(|slice| slice.page_1based == number)
                        {
                            for mark in &slice.marks {
                                let index = remaining
                                    .iter()
                                    .position(|candidate| *candidate == mark)
                                    .expect("change-band mark is present on its side-by-side page");
                                remaining.swap_remove(index);
                            }
                        }
                    }
                }
                assert!(
                    remaining.is_empty(),
                    "extra side-by-side marks on page {number}"
                );
            } else {
                assert!(marks.is_empty());
            }
        }
        assert_eq!(
            pages,
            (1..=document.pages().len() as u32).collect::<Vec<_>>()
        );
    }
}

fn marks(plan: &FrameDiffPlan, old_side: bool) -> Vec<&VisualMark> {
    plan.side_by_side
        .iter()
        .flat_map(|pair| {
            if old_side {
                &pair.before_marks
            } else {
                &pair.after_marks
            }
        })
        .collect()
}

fn bottom(mark: &VisualMark) -> f64 {
    mark.rect_pt.y + mark.rect_pt.height
}

fn contains(mark: &VisualMark, point: Point) -> bool {
    let (x, y) = (point.x.to_pt(), point.y.to_pt());
    let rect = &mark.rect_pt;
    rect.x <= x && x <= rect.x + rect.width && rect.y <= y && y <= bottom(mark)
}

fn assert_untouched(plan: &FrameDiffPlan, after: &PagedDocument) {
    assert_eq!(
        (plan.change_count, plan.added_marks, plan.deleted_marks),
        (0, 0, 0)
    );
    assert_eq!(plan.pages.len(), after.pages().len());
    for (index, page) in plan.pages.iter().enumerate() {
        let [
            PageBand::Untouched {
                after_page_1based,
                y0_pt,
                y1_pt,
            },
        ] = page.bands.as_slice()
        else {
            panic!("page {} should have one untouched band", index + 1);
        };
        assert_eq!(*after_page_1based, index as u32 + 1);
        near(*y0_pt, 0.0);
        near(*y1_pt, after.pages()[index].frame.height().to_pt());
        assert_eq!(
            plan.side_by_side[index].before_page_1based,
            Some(*after_page_1based)
        );
        assert_eq!(
            plan.side_by_side[index].after_page_1based,
            Some(*after_page_1based)
        );
    }
}

struct GlyphProbe<'a> {
    text: &'a str,
    span: (Span, u16),
    line_y: f64,
    ink: Rect,
    logical: Rect,
}

impl GlyphProbe<'_> {
    fn center(&self) -> Point {
        (self.ink.min + self.ink.max) / 2.0
    }
}

fn positioned<'a>(frame: &'a Frame, origin: Point, visit: &mut impl FnMut(Point, &'a FrameItem)) {
    for (position, item) in frame.items() {
        let position = origin + *position;
        match item {
            FrameItem::Group(group) => {
                assert!(
                    group.transform.is_identity(),
                    "fixture must use translation-only groups"
                );
                positioned(&group.frame, position, visit);
            }
            _ => visit(position, item),
        }
    }
}

fn glyphs(page: &Frame) -> Vec<GlyphProbe<'_>> {
    let mut result = Vec::new();
    positioned(page, Point::zero(), &mut |position, item| {
        if let FrameItem::Text(run) = item {
            let mut pen = position;
            let mut single = run.clone();
            single.glyphs.clear();
            let metrics = run.font.metrics();
            for glyph in &run.glyphs {
                let text = &run.text[glyph.range()];
                if !text.chars().all(char::is_whitespace) {
                    single.glyphs.push(glyph.clone());
                    let ink = single.bbox();
                    let width = single.width();
                    single.glyphs.clear();
                    assert!(ink.min.x.to_pt().is_finite() && ink.max.y.to_pt().is_finite());
                    assert!(width.to_pt() > 0.0, "fixture uses advancing glyphs");
                    let baseline =
                        pen + Point::new(glyph.x_offset.at(run.size), -glyph.y_offset.at(run.size));
                    result.push(GlyphProbe {
                        text,
                        span: glyph.span,
                        line_y: pen.y.to_pt(),
                        ink: Rect::new(ink.min.min(ink.max) + pen, ink.min.max(ink.max) + pen),
                        logical: Rect::new(
                            Point::new(baseline.x, baseline.y - metrics.ascender.at(run.size)),
                            Point::new(
                                baseline.x + width,
                                baseline.y - metrics.descender.at(run.size),
                            ),
                        ),
                    });
                }
                pen.x += glyph.x_advance.at(run.size);
                pen.y -= glyph.y_advance.at(run.size);
            }
        }
    });
    result
}

fn assert_glyph_boxes(
    side: &[&VisualMark],
    probes: &[GlyphProbe<'_>],
    changed: impl Fn(&GlyphProbe<'_>) -> bool,
    boxes: usize,
) {
    assert_eq!(side.len(), boxes, "number of separate glyph rectangles");
    for mark in side {
        assert!(matches!(mark.kind, VisualMarkKind::Glyph));
        let covered: Vec<_> = probes
            .iter()
            .filter(|g| contains(mark, g.center()))
            .collect();
        assert!(!covered.is_empty(), "a mark must cover visible glyph ink");
        assert!(
            covered.iter().all(|g| changed(g)),
            "a mark covers an unchanged glyph"
        );
        let mut logical = covered[0].logical;
        for glyph in &covered[1..] {
            logical = Rect::new(
                logical.min.min(glyph.logical.min),
                logical.max.max(glyph.logical.max),
            );
        }
        near(mark.rect_pt.x, logical.min.x.to_pt());
        near(mark.rect_pt.y, logical.min.y.to_pt());
        near(mark.rect_pt.width, (logical.max.x - logical.min.x).to_pt());
        near(mark.rect_pt.height, (logical.max.y - logical.min.y).to_pt());
    }
    assert!(
        probes.iter().any(&changed),
        "expected glyphs exist in the fixture"
    );
    for glyph in probes.iter().filter(|g| changed(g)) {
        assert_eq!(
            side.iter().filter(|m| contains(m, glyph.center())).count(),
            1,
            "glyph {:?}",
            glyph.text
        );
    }
}

fn byte_range(text: &str, fragment: &str) -> Range<usize> {
    let start = text
        .find(fragment)
        .expect("source contains fixture fragment");
    start..start + fragment.len()
}

#[test]
fn identical_multipage_and_empty_documents_are_untouched() {
    let project = Project::new(&[]);
    for (body, pages) in [
        ("Alpha\n#pagebreak()\nBeta\n#pagebreak()\nGamma", 3),
        ("", 1),
    ] {
        let source = format!("{PAGE}{body}");
        let before = project.compile(&source);
        let after = project.compile(&source);
        assert_eq!(after.doc.pages().len(), pages);
        assert_untouched(&compare(&before, &after, &[]), &after.doc);
    }
}

#[test]
fn ctexart_show_edit_links_only_the_exact_file_and_byte_range() {
    let template = r#"#let ctexart(title: [], abstract: [], body) = {
  align(center)[#text(size: 16pt, weight: "bold")[#title]]
  v(10pt)
  abstract
  v(10pt)
  body
}

#show: ctexart.with(title: [螺旋波研究], abstract: [实验获得低密度稳定放电。])
正文比较不同运转条件。
"#;
    let revised = template.replace("低密", "高压");
    let main = format!("{PAGE}#include \"paper.typ\"");
    let project = Project::new(&[("paper.typ", template)]);
    let before = project.compile_with(&main, &[("paper.typ", template)]);
    let after = project.compile_with(&main, &[("paper.typ", &revised)]);
    let paper = project.vfs.file_id("paper.typ").expect("paper file ID");
    let path = after.world.path_for(paper).expect("paper file path");
    let old_range = byte_range(template, "低密");
    let new_range = byte_range(&revised, "高压");
    let hunks = [
        SourceHunkRef {
            path: after.world.path_for(after.world.main()).expect("main path"),
            hunk_id: 12,
            baseline_utf8: old_range.clone(),
            current_utf8: new_range.clone(),
        },
        SourceHunkRef {
            path: path.clone(),
            hunk_id: 13,
            baseline_utf8: byte_range(template, "度"),
            current_utf8: byte_range(&revised, "度"),
        },
        SourceHunkRef {
            path: path.clone(),
            hunk_id: 14,
            baseline_utf8: old_range.clone(),
            current_utf8: new_range.clone(),
        },
    ];
    let plan = compare(&before, &after, &hunks);
    let [
        PageBand::Untouched { .. },
        PageBand::Change {
            before: Some(old_slice),
            after: Some(new_slice),
            hunks,
            ..
        },
        PageBand::Untouched { .. },
    ] = plan.pages[0].bands.as_slice()
    else {
        panic!("abstract edit should remain between untouched page bands");
    };
    assert_eq!(hunks.len(), 1);
    assert_eq!(hunks[0].hunk_id, 14);
    assert_eq!(hunks[0].path, path);
    assert_eq!(hunks[0].line_hint_utf8, new_range.start);
    for (document, slice, expected, bytes) in [
        (&before, old_slice, "低密", old_range),
        (&after, new_slice, "高压", new_range),
    ] {
        let probes = glyphs(&document.doc.pages()[0].frame);
        let selected = |glyph: &GlyphProbe<'_>| expected.contains(glyph.text);
        let mut offsets = Vec::new();
        for glyph in probes.iter().filter(|glyph| selected(glyph)) {
            let (span, offset) = glyph.span;
            let (glyph_path, range) =
                resolve(&document.world, span).expect("real abstract source span");
            assert_eq!(glyph_path, path);
            offsets.push(range.start + usize::from(offset));
        }
        assert_eq!(offsets, [bytes.start, bytes.start + "低".len()]);
        let [mark] = slice.marks.as_slice() else {
            panic!("two adjacent abstract glyphs must form one mark");
        };
        assert_glyph_boxes(&[mark], &probes, selected, 1);
        near(slice.y0_pt, mark.rect_pt.y - 4.0);
        near(slice.y1_pt, bottom(mark) + 4.0);
    }
}

#[test]
fn changed_values_link_no_indirect_definition_hunks() {
    let project = Project::new(&[]);
    let before = project
        .compile("#let x = 1\n// spacer\n#let y = 3\nValue is #x\n#pagebreak()\nOther value is #y");
    let after = project
        .compile("#let x = 2\n// spacer\n#let y = 4\nValue is #x\n#pagebreak()\nOther value is #y");
    let path = after.world.path_for(after.world.main()).expect("main path");
    let hunks = [
        SourceHunkRef {
            path: path.clone(),
            hunk_id: 1,
            baseline_utf8: 0..11,
            current_utf8: 0..11,
        },
        SourceHunkRef {
            path,
            hunk_id: 2,
            baseline_utf8: 21..32,
            current_utf8: 21..32,
        },
    ];
    let plan = compare(&before, &after, &hunks);
    assert_visible_unlinked_page_one(&plan);
}

#[test]
fn changed_text_size_links_no_adjacent_definition_hunks() {
    let project = Project::new(&[]);
    let before = project.compile(
        "#let x = 10pt\n#set text(size: x)\n#let y = 3\nFirst\n#pagebreak()\nOther value is #y",
    );
    let after = project.compile(
        "#let x = 18pt\n#set text(size: x)\n#let y = 4\nFirst\n#pagebreak()\nOther value is #y",
    );
    let path = after.world.path_for(after.world.main()).expect("main path");
    let hunks = [
        SourceHunkRef {
            path: path.clone(),
            hunk_id: 1,
            baseline_utf8: 0..14,
            current_utf8: 0..14,
        },
        SourceHunkRef {
            path,
            hunk_id: 2,
            baseline_utf8: 33..44,
            current_utf8: 33..44,
        },
    ];
    let plan = compare(&before, &after, &hunks);
    assert_visible_unlinked_page_one(&plan);
}

fn assert_visible_unlinked_page_one(plan: &FrameDiffPlan) {
    let page_one = plan
        .pages
        .iter()
        .find(|page| page.after_page_1based == Some(1))
        .expect("current page one");
    let mut visible_change = false;
    for band in &page_one.bands {
        if let PageBand::Change {
            before,
            after,
            hunks,
            ..
        } = band
        {
            visible_change |= before
                .iter()
                .chain(after)
                .any(|slice| !slice.marks.is_empty());
            assert!(
                hunks.is_empty(),
                "unexpected source links on page one: {hunks:?}"
            );
        }
    }
    assert!(visible_change, "changing x must visibly change page one");
}

#[test]
fn naturally_wrapped_chinese_replacement_has_one_box_per_affected_line() {
    let project = Project::new(&[]);
    let sample = project.compile(&format!("{PAGE}#set text(lang: \"zh\")\n甲甲"));
    let sample = glyphs(&sample.doc.pages()[0].frame);
    let [first, second] = sample.as_slice() else {
        panic!("expected two embedded-font glyphs");
    };
    let advance = (second.ink.min.x - first.ink.min.x).to_pt();
    assert!(advance > 0.0);
    let prefix = "实验数据表明";
    let old = "温度变化影响表面颗粒运动速度以及气体流量还改变材料沉积速率";
    let new = "磁场强弱决定内部离子迁移方向同时压力分布能控制装置工作状态";
    let suffix = "这一结论经过多次复核确认";
    assert_eq!(old.chars().count(), 29);
    assert_eq!(new.chars().count(), 29);
    let compile = |middle| {
        project.compile(&format!(
            "{PAGE}#set text(lang: \"zh\")\n#set page(width: {}pt)\n{prefix}{middle}{suffix}",
            40.0 + advance * 12.2,
        ))
    };
    let before = compile(old);
    let after = compile(new);
    let plan = compare(&before, &after, &[]);
    for (document, old_side) in [(&before, true), (&after, false)] {
        let probes = glyphs(&document.doc.pages()[0].frame);
        let start = prefix.chars().count();
        let changed = &probes[start..start + old.chars().count()];
        let mut lines = vec![1];
        for pair in changed.windows(2) {
            if pair[1].line_y > pair[0].line_y + 0.01 {
                lines.push(1);
            } else {
                *lines.last_mut().expect("current line") += 1;
            }
        }
        assert_eq!(
            lines,
            [6, 12, 11],
            "replacement spans a half line and two subsequent lines"
        );
        let selected =
            |glyph: &GlyphProbe<'_>| changed.iter().any(|item| std::ptr::eq(item, glyph));
        assert_glyph_boxes(&marks(&plan, old_side), &probes, selected, 3);
    }
}

fn source_selects(glyph: &GlyphProbe<'_>, document: &Compiled, bytes: &Range<usize>) -> bool {
    let (span, offset) = glyph.span;
    document.world.range(span).is_some_and(|range| {
        span.id() == Some(document.world.main())
            && bytes.contains(&(range.start + usize::from(offset)))
    })
}

#[test]
fn cases_keep_separate_marks_for_each_branch_and_a_clear_gap() {
    let project = Project::new(&[]);
    let old = format!("{PAGE}$ f(x) = cases(x^2 \"if\" x >= 0, -x \"if\" x < 0) $");
    let new = old.replace("x^2", "x^3").replace("-x", "-y");
    let before = project.compile(&old);
    let after = project.compile(&new);
    let plan = compare(&before, &after, &[]);
    for (document, old_side, source, exponent, argument) in [
        (&before, true, &old, "^2", "-x"),
        (&after, false, &new, "^3", "-y"),
    ] {
        let exponent = byte_range(source, exponent);
        let exponent = exponent.start + 1..exponent.end;
        let argument = byte_range(source, argument);
        let variable = argument.start + 1..argument.end;
        let probes = glyphs(&document.doc.pages()[0].frame);
        let selected = |glyph: &GlyphProbe<'_>| {
            source_selects(glyph, document, &exponent) || source_selects(glyph, document, &variable)
        };
        let slice = replacement_slices(&plan)[usize::from(!old_side)];
        assert_math_enclosed("cases", slice, &probes, None);
        assert_eq!(probes.iter().filter(|g| selected(g)).count(), 2);
        let mut boxes = marks(&plan, old_side);
        assert_glyph_boxes(&boxes, &probes, selected, 2);
        boxes.sort_by(|a, b| a.rect_pt.y.total_cmp(&b.rect_pt.y));
        assert!(
            bottom(boxes[0]) < boxes[1].rect_pt.y,
            "cases branches must leave a vertical gap"
        );
    }
}

#[test]
fn retained_letter_keeps_deletions_and_insertions_separate() {
    let project = Project::new(&[]);
    let long = project.compile(&format!("{PAGE}ABCDE"));
    let short = project.compile(&format!("{PAGE}ACE"));
    let probes = glyphs(&long.doc.pages()[0].frame);
    let retained = probes.iter().find(|glyph| glyph.text == "C").expect("C");
    let center_x = retained.center().x.to_pt();
    for (plan, old_side) in [
        (compare(&long, &short, &[]), true),
        (compare(&short, &long, &[]), false),
    ] {
        let boxes = marks(&plan, old_side);
        assert_glyph_boxes(&boxes, &probes, |glyph| matches!(glyph.text, "B" | "D"), 2);
        assert!(boxes.iter().all(|mark| {
            let rect = mark.rect_pt;
            center_x < rect.x || center_x > rect.x + rect.width
        }));
    }
}

fn repeat_page(document: &PagedDocument, count: usize) -> PagedDocument {
    let [page] = document.pages() else {
        panic!("expected one fixture page");
    };
    PagedDocument::new(
        std::iter::repeat_n(page.clone(), count).collect(),
        Default::default(),
    )
}

#[test]
fn bulk_deletions_preserve_retained_letter_on_all_3000_pages() {
    const PAGE_COUNT: u32 = 3000;

    let project = Project::new(&[]);
    let before = project.compile(&format!("{PAGE}ABCDE#linebreak()ABCDE#linebreak()ABCDE"));
    let after = project.compile(&format!("{PAGE}ACE#linebreak()ACE#linebreak()ACE"));
    let before_doc = repeat_page(&before.doc, PAGE_COUNT as usize);
    let after_doc = repeat_page(&after.doc, PAGE_COUNT as usize);
    let plan = frame_diff(
        &before_doc,
        &after_doc,
        &[],
        &|span| resolve(&before.world, span),
        &|span| resolve(&after.world, span),
    );

    assert_eq!(plan.pages.len(), PAGE_COUNT as usize);
    assert_eq!(plan.side_by_side.len(), PAGE_COUNT as usize);
    assert!(plan.change_count > 0 && plan.deleted_marks > 0);

    // Each baseline page is a clone, so all pages share these probe positions.
    let probes = glyphs(&before.doc.pages()[0].frame);
    assert_eq!(probes.len(), 15);
    let mut retained_centers_checked = 0;
    for (page, pair) in (1..=PAGE_COUNT).zip(&plan.side_by_side) {
        assert_eq!(pair.before_page_1based, Some(page));
        assert_eq!(pair.after_page_1based, Some(page));
        assert!(
            pair.after_marks.is_empty(),
            "unexpected insertion on page {page}"
        );
        for glyph in &probes {
            let center = glyph.center();
            let marked = pair.before_marks.iter().any(|mark| contains(mark, center));
            assert_eq!(
                marked,
                matches!(glyph.text, "B" | "D"),
                "incorrect deletion coverage for {} on page {page}",
                glyph.text
            );
            retained_centers_checked += usize::from(glyph.text == "C");
        }
        assert_eq!(pair.before_marks.len(), 6, "deletion marks on page {page}");
    }
    assert_eq!(retained_centers_checked, 9000);
    assert_eq!(plan.added_marks, 0);
}

#[test]
fn retained_plus_keeps_math_operand_edits_separate_on_both_sides() {
    let project = Project::new(&[]);
    let before = project.compile(&format!("{PAGE}$ a + b $"));
    let after = project.compile(&format!("{PAGE}$ c + d $"));
    let plan = compare(&before, &after, &[]);
    for (document, old_side, changed) in [(&before, true, ["𝑎", "𝑏"]), (&after, false, ["𝑐", "𝑑"])]
    {
        let probes = glyphs(&document.doc.pages()[0].frame);
        let plus = probes.iter().find(|glyph| glyph.text == "+").expect("plus");
        let boxes = marks(&plan, old_side);
        assert_glyph_boxes(&boxes, &probes, |glyph| changed.contains(&glyph.text), 2);
        assert!(boxes.iter().all(|mark| !contains(mark, plus.center())));
    }
}

#[test]
fn retained_letter_on_another_line_does_not_split_a_same_line_edit() {
    let project = Project::new(&[]);
    let before = project.compile(&format!("{PAGE}#align(center)[C#linebreak()AA#h(8pt)AA]"));
    let after = project.compile(&format!("{PAGE}#align(center)[C#linebreak()BB#h(8pt)BB]"));
    let plan = compare(&before, &after, &[]);
    for (document, old_side) in [(&before, true), (&after, false)] {
        let probes = glyphs(&document.doc.pages()[0].frame);
        let [retained, _, left, right, _] = probes.as_slice() else {
            panic!("expected one retained glyph and four changed glyphs");
        };
        assert!(retained.line_y < left.line_y);
        assert!(
            left.logical.max.x < retained.center().x && retained.center().x < right.logical.min.x
        );
        assert_glyph_boxes(
            &marks(&plan, old_side),
            &probes,
            |glyph| glyph.text != "C",
            1,
        );
    }
}

#[test]
fn reflowed_deletions_use_retained_glyphs_from_the_original_page() {
    let project = Project::new(&[]);
    let before = project.compile(&format!("{PAGE}ABCDE #pagebreak() Tail"));
    let after = project.compile(&format!("{PAGE}Start #pagebreak() ACE\n\nTail"));
    let plan = compare(&before, &after, &[]);
    let probes = glyphs(&before.doc.pages()[0].frame);
    assert_glyph_boxes(
        &marks(&plan, true),
        &probes,
        |glyph| matches!(glyph.text, "B" | "D"),
        2,
    );
    assert_eq!(plan.side_by_side[0].before_marks.len(), 2);
    assert!(plan.side_by_side[1].before_marks.is_empty());
    assert!(plan.pages[1].bands.iter().any(|band| matches!(
        band,
        PageBand::Change {
            before: Some(BandSlice { page_1based: 1, .. }),
            after: None,
            ..
        }
    )));
}

#[test]
fn summation_marks_only_the_upper_limit() {
    let project = Project::new(&[]);
    for size in [6, 11, 60, 120] {
        let setup = math_setup(size);
        let old = format!("{setup}{SUM_BEFORE}");
        let new = format!("{setup}{SUM_AFTER}");
        let before = project.compile(&old);
        let after = project.compile(&new);
        let plan = compare(&before, &after, &[]);
        let [old_slice, new_slice] = replacement_slices(&plan);
        for (document, slice, source, limit, changed) in [
            (&before, old_slice, &old, "^N", "𝑁"),
            (&after, new_slice, &new, "^M", "𝑀"),
        ] {
            let limit = byte_range(source, limit);
            let bytes = limit.start + 1..limit.end;
            let probes = glyphs(&document.doc.pages()[0].frame);
            assert_math_enclosed(
                &format!("summation {size}pt {changed}"),
                slice,
                &probes,
                None,
            );
            let mut rendered = probes.iter().map(|glyph| glyph.text).collect::<Vec<_>>();
            rendered.sort_unstable();
            let mut expected = ["∑", "𝑖", "=", "1", "𝐸", "𝑖", changed];
            expected.sort_unstable();
            assert_eq!(rendered, expected);
            let selected = |glyph: &GlyphProbe<'_>| source_selects(glyph, document, &bytes);
            assert_eq!(
                probes
                    .iter()
                    .filter(|g| selected(g))
                    .map(|g| g.text)
                    .collect::<Vec<_>>(),
                [changed]
            );
            assert_glyph_boxes(
                &slice.marks.iter().collect::<Vec<_>>(),
                &probes,
                selected,
                1,
            );
        }
    }
}

// cargo test --release --locked -p typeditor-core --all-features --lib bench_frame_diff_3000_summations -- --ignored --nocapture
#[test]
#[ignore = "release timing probe"]
fn bench_frame_diff_3000_summations() {
    use std::{hint::black_box, time::Instant};

    const PAGES: usize = 3000;
    const WARMUPS: usize = 2;
    const RUNS: usize = 12;

    let project = Project::new(&[]);
    let before = project.compile(&format!("{PAGE}{SUM_BEFORE}"));
    let after = project.compile(&format!("{PAGE}{SUM_AFTER}"));
    let before_doc = repeat_page(&before.doc, PAGES);
    let after_doc = repeat_page(&after.doc, PAGES);
    let run = || {
        let (before, after) = black_box((&before_doc, &after_doc));
        black_box(frame_diff(before, after, &[], &|_| None, &|_| None))
    };

    for _ in 0..WARMUPS {
        drop(run());
    }
    let samples_ms: [_; RUNS] = std::array::from_fn(|_| {
        let start = Instant::now();
        drop(run());
        start.elapsed().as_secs_f64() * 1000.0
    });

    // Verify every page separately so the assertions stay outside the samples.
    let plan = run();
    assert_eq!((plan.pages.len(), plan.side_by_side.len()), (PAGES, PAGES));
    assert_eq!(
        (plan.change_count, plan.deleted_marks, plan.added_marks),
        (PAGES, PAGES, PAGES)
    );
    for (index, (page, pair)) in plan.pages.iter().zip(&plan.side_by_side).enumerate() {
        let number = index as u32 + 1;
        let [
            PageBand::Untouched { .. },
            PageBand::Change {
                before: Some(old),
                after: Some(new),
                ..
            },
            PageBand::Untouched { .. },
        ] = page.bands.as_slice()
        else {
            panic!("expected one replacement band on page {number}");
        };
        assert_eq!(page.after_page_1based, Some(number));
        assert_eq!(pair.before_page_1based, Some(number));
        assert_eq!(pair.after_page_1based, Some(number));
        assert_eq!((old.page_1based, new.page_1based), (number, number));
        assert_eq!((old.marks.len(), new.marks.len()), (1, 1));
        assert_eq!(pair.before_marks, old.marks);
        assert_eq!(pair.after_marks, new.marks);
        assert_eq!(old.marks[0].kind, VisualMarkKind::Glyph);
        assert_eq!(new.marks[0].kind, VisualMarkKind::Glyph);
    }
    drop(plan);

    let mut sorted = samples_ms;
    sorted.sort_unstable_by(f64::total_cmp);
    let median = sorted[(RUNS - 1) / 2].midpoint(sorted[RUNS / 2]);
    eprintln!(
        "frame_diff on {PAGES} repeated summation edits: median {median:.3} ms \
         ({RUNS} runs, {WARMUPS} warmups), samples {samples_ms:.3?} ms"
    );
}

fn replacement_slices(plan: &FrameDiffPlan) -> [&BandSlice; 2] {
    let [page] = plan.pages.as_slice() else {
        panic!("expected one page");
    };
    let [
        PageBand::Untouched { .. },
        PageBand::Change {
            before: Some(before),
            after: Some(after),
            ..
        },
        PageBand::Untouched { .. },
    ] = page.bands.as_slice()
    else {
        panic!(
            "expected one replacement between untouched bands, got {:?}",
            page.bands
        );
    };
    assert_eq!((before.page_1based, after.page_1based), (1, 1));
    [before, after]
}

fn math_setup(size: u32) -> String {
    if size == 11 {
        PAGE.to_owned()
    } else {
        format!("{MATH_PAGE}#set text(size: {size}pt)\n")
    }
}

fn vertical_extents(
    probes: &[GlyphProbe<'_>],
    bounds: impl Fn(&GlyphProbe<'_>) -> Rect,
) -> Range<f64> {
    assert!(!probes.is_empty(), "expected visible fixture glyphs");
    let mut top = f64::INFINITY;
    let mut bottom = f64::NEG_INFINITY;
    for rect in probes.iter().map(bounds) {
        top = top.min(rect.min.y.to_pt());
        bottom = bottom.max(rect.max.y.to_pt());
    }
    top..bottom
}

fn assert_math_enclosed(
    fixture: &str,
    slice: &BandSlice,
    probes: &[GlyphProbe<'_>],
    bar: Option<Rect>,
) {
    for (kind, text, bounds) in probes
        .iter()
        .flat_map(|glyph| {
            [
                ("ink", glyph.text, glyph.ink),
                ("logical", glyph.text, glyph.logical),
            ]
        })
        .chain(bar.map(|bounds| ("stroke", "fraction bar", bounds)))
    {
        let (top, bottom) = (bounds.min.y.to_pt(), bounds.max.y.to_pt());
        assert!(
            slice.y0_pt <= top + 0.01 && bottom <= slice.y1_pt + 0.01,
            "{fixture}: {text:?} {kind} spans {top}..{bottom}, outside band {}..{}",
            slice.y0_pt,
            slice.y1_pt
        );
    }
}

#[test]
fn fraction_band_encloses_the_numerator_bar_and_denominator() {
    use typst::visualize::Geometry;

    let project = Project::new(&[]);
    for size in [6, 11, 20, 120] {
        let setup = math_setup(size);
        let before = project.compile(&format!("{setup}$ (a + 1) / b $"));
        let after = project.compile(&format!("{setup}$ (a + 2) / b $"));
        let plan = compare(&before, &after, &[]);
        let [old, new] = replacement_slices(&plan);
        for (document, slice, changed) in [(&before, old, "1"), (&after, new, "2")] {
            let frame = &document.doc.pages()[0].frame;
            let probes = glyphs(frame);
            let mut bars = Vec::new();
            positioned(frame, Point::zero(), &mut |origin, item| {
                if let FrameItem::Shape(shape, _) = item {
                    let Geometry::Line(end) = &shape.geometry else {
                        panic!("expected the fraction bar to be a line");
                    };
                    let stroke = shape.stroke.as_ref().expect("visible fraction bar");
                    assert!(end.x.to_pt() > 0.0 && end.y.to_pt() == 0.0);
                    assert!(stroke.thickness.to_pt() > 0.0);
                    let bounds = shape.geometry.bbox(Some(stroke));
                    bars.push(Rect::new(origin + bounds.min, origin + bounds.max));
                }
            });
            let [bar] = bars.as_slice() else {
                panic!("expected exactly one fraction bar");
            };
            let [a, plus, digit, b] = probes.as_slice() else {
                panic!("expected three numerator glyphs and one denominator glyph");
            };
            assert_eq!(
                [a.text, plus.text, digit.text, b.text],
                ["𝑎", "+", changed, "𝑏"]
            );
            assert!(probes[..3].iter().all(|glyph| glyph.ink.max.y < bar.min.y));
            assert!(bar.max.y < b.ink.min.y);
            assert_math_enclosed(
                &format!("fraction {size}pt {changed}"),
                slice,
                &probes,
                Some(*bar),
            );
            assert_glyph_boxes(
                &slice.marks.iter().collect::<Vec<_>>(),
                &probes,
                |g| g.text == changed,
                1,
            );
        }
    }
}

#[test]
fn second_line_edit_keeps_the_gap_before_the_next_paragraph() {
    let project = Project::new(&[]);
    for spacing in ["", "#set par(spacing: 0.6em)\n"] {
        let old = format!("{PAGE}{spacing}A#linebreak()1\n\nZ");
        let before = project.compile(&old);
        let after = project.compile(&old.replace("linebreak()1", "linebreak()2"));
        let plan = compare(&before, &after, &[]);
        let [old, new] = replacement_slices(&plan);
        for (document, slice, changed) in [(&before, old, "1"), (&after, new, "2")] {
            let probes = glyphs(&document.doc.pages()[0].frame);
            let [first, digit, following] = probes.as_slice() else {
                panic!("expected a two-line paragraph followed by one more paragraph");
            };
            assert_eq!(
                [first.text, digit.text, following.text],
                ["A", changed, "Z"]
            );
            assert!(first.line_y < digit.line_y && digit.line_y < following.line_y);
            let edited_bottom = digit.logical.max.y.to_pt();
            let next_top = following.logical.min.y.to_pt();
            assert!(
                edited_bottom < next_top,
                "fixture must have a genuine paragraph gap"
            );
            assert!(edited_bottom <= slice.y1_pt + 0.01);
            assert!(
                slice.y1_pt < next_top,
                "the next paragraph must remain untouched"
            );
            assert_glyph_boxes(
                &slice.marks.iter().collect::<Vec<_>>(),
                &probes,
                |g| g.text == changed,
                1,
            );
        }
    }
}

#[test]
fn compact_paragraph_edit_leaves_the_second_paragraph_untouched() {
    assert_compact_paragraph_upper_edit(
        "leading: 2pt, spacing: 2.5pt",
        ["First1", "First2"],
        "Second",
    );
}

#[test]
fn compact_paragraph_descender_edit_preserves_the_next_paragraph() {
    assert_compact_paragraph_upper_edit("spacing: 2.5pt", ["Tap", "Tan"], "Next");
}

fn assert_compact_paragraph_upper_edit(par: &str, upper: [&str; 2], following: &str) {
    let project = Project::new(&[]);
    let [before, after] =
        upper.map(|text| project.compile(&format!("{PAGE}#set par({par})\n{text}\n\n{following}")));
    let plan = compare(&before, &after, &[]);
    let [old, new] = replacement_slices(&plan);
    let Some(PageBand::Untouched { y0_pt, y1_pt, .. }) = plan.pages[0].bands.last() else {
        panic!("expected an untouched band after the edited paragraph");
    };
    assert_eq!(*y0_pt, new.y1_pt);

    for (document, slice, text) in [(&before, old, upper[0]), (&after, new, upper[1])] {
        let probes = glyphs(&document.doc.pages()[0].frame);
        let (edited, following) = compact_paragraph_lines(&probes, text, following);
        let changed = edited
            .last()
            .expect("changed glyph at the end of the paragraph");
        let (upper_ink, lower_ink, seam) = compact_paragraph_gap(edited, following);
        if changed.text == "p" {
            let old_seam = vertical_extents(edited, |g| g.logical)
                .end
                .midpoint(vertical_extents(following, |g| g.logical).start);
            assert!(old_seam < changed.ink.max.y.to_pt(), "logical seam clips p");
        }
        assert!(slice.y0_pt <= upper_ink.start && upper_ink.end <= slice.y1_pt);
        assert!(slice.y1_pt < lower_ink.start);
        assert_eq!(slice.y1_pt, seam);
        assert!(*y0_pt <= lower_ink.start && lower_ink.end <= *y1_pt);

        let mark = assert_compact_paragraph_mark(slice, &probes, changed);
        near(mark.rect_pt.y, changed.logical.min.y.to_pt());
        near(bottom(mark), seam);
    }
}

#[test]
fn compact_paragraph_lower_edit_starts_in_the_gap_after_descenders() {
    let project = Project::new(&[]);
    let setup = format!("{PAGE}#set par(spacing: 4.5pt)\n");
    let lower = ["ÉÄ1", "ÉÄ2"];
    let [before, after] = lower.map(|text| project.compile(&format!("{setup}pgyq\n\n{text}")));
    let plan = compare(&before, &after, &[]);
    let [old, new] = replacement_slices(&plan);
    let Some(PageBand::Untouched { y0_pt, y1_pt, .. }) = plan.pages[0].bands.first() else {
        panic!("expected an untouched band for pgyq");
    };
    assert_eq!(*y1_pt, new.y0_pt);

    for (document, slice, text) in [(&before, old, lower[0]), (&after, new, lower[1])] {
        let probes = glyphs(&document.doc.pages()[0].frame);
        let (upper, edited) = compact_paragraph_lines(&probes, "pgyq", text);
        let (upper_ink, lower_ink, seam) = compact_paragraph_gap(upper, edited);
        assert!(upper_ink.end <= slice.y0_pt && slice.y0_pt <= lower_ink.start);
        assert!(lower_ink.end <= slice.y1_pt);
        assert_eq!(slice.y0_pt, seam);
        assert!(*y0_pt <= upper_ink.start && upper_ink.end <= *y1_pt);

        let changed = edited.last().expect("changed digit");
        let mark = assert_compact_paragraph_mark(slice, &probes, changed);
        near(mark.rect_pt.y, seam);
        near(bottom(mark), changed.logical.max.y.to_pt());
    }
}

#[test]
fn compact_paragraph_overlapping_ink_stays_in_one_band() {
    let project = Project::new(&[]);
    let setup = format!("{PAGE}#set par(spacing: 2.5pt)\n");
    let upper = ["pgyq1", "pgyq2"];
    let [before, after] = upper.map(|text| project.compile(&format!("{setup}{text}\n\nÉÄ")));
    let plan = compare(&before, &after, &[]);
    let [old, new] = replacement_slices(&plan);

    for (document, slice, text) in [(&before, old, upper[0]), (&after, new, upper[1])] {
        let probes = glyphs(&document.doc.pages()[0].frame);
        let (edited, lower) = compact_paragraph_lines(&probes, text, "ÉÄ");
        let upper_ink = vertical_extents(edited, |g| g.ink);
        let lower_ink = vertical_extents(lower, |g| g.ink);
        assert!(
            lower_ink.start < upper_ink.end,
            "accented ink overlaps descenders"
        );
        let all_ink = vertical_extents(&probes, |g| g.ink);
        assert!(slice.y0_pt <= all_ink.start && all_ink.end <= slice.y1_pt);
        let changed = edited.last().expect("changed digit");
        assert_glyph_boxes(
            &slice.marks.iter().collect::<Vec<_>>(),
            &probes,
            |glyph| std::ptr::eq(glyph, changed),
            1,
        );
    }
}

fn compact_paragraph_lines<'a, 'text>(
    probes: &'a [GlyphProbe<'text>],
    upper_text: &str,
    lower_text: &str,
) -> (&'a [GlyphProbe<'text>], &'a [GlyphProbe<'text>]) {
    let [first, ..] = probes else {
        panic!("expected visible fixture text");
    };
    let (upper, lower) = probes.split_at(probes.partition_point(|g| g.line_y == first.line_y));
    assert_eq!(upper.iter().map(|g| g.text).collect::<String>(), upper_text);
    assert_eq!(lower.iter().map(|g| g.text).collect::<String>(), lower_text);
    assert!(first.line_y < lower[0].line_y);
    assert!(lower.iter().all(|g| g.line_y == lower[0].line_y));
    (upper, lower)
}

fn compact_paragraph_gap(
    upper: &[GlyphProbe<'_>],
    lower: &[GlyphProbe<'_>],
) -> (Range<f64>, Range<f64>, f64) {
    assert!(
        vertical_extents(lower, |g| g.logical).start < vertical_extents(upper, |g| g.logical).end,
        "logical lines overlap"
    );
    let upper_ink = vertical_extents(upper, |g| g.ink);
    let lower_ink = vertical_extents(lower, |g| g.ink);
    assert!(upper_ink.end < lower_ink.start, "ink has a genuine gap");
    let seam = upper_ink.end.midpoint(lower_ink.start);
    (upper_ink, lower_ink, seam)
}

fn assert_compact_paragraph_mark<'a>(
    slice: &'a BandSlice,
    probes: &[GlyphProbe<'_>],
    changed: &GlyphProbe<'_>,
) -> &'a VisualMark {
    let [mark] = slice.marks.as_slice() else {
        panic!("expected one changed glyph mark");
    };
    assert_eq!(mark.kind, VisualMarkKind::Glyph);
    for glyph in probes {
        assert_eq!(contains(mark, glyph.center()), std::ptr::eq(glyph, changed));
    }
    near(mark.rect_pt.x, changed.logical.min.x.to_pt());
    near(
        mark.rect_pt.width,
        (changed.logical.max.x - changed.logical.min.x).to_pt(),
    );
    assert!(mark.rect_pt.y <= changed.ink.min.y.to_pt());
    assert!(changed.ink.max.y.to_pt() <= bottom(mark));
    mark
}

#[test]
fn adjacent_text_stays_outside_the_display_integral_band() {
    let project = Project::new(&[]);
    let setup = math_setup(40);
    let before = project.compile(&format!("{setup}QQQ\n\n$ integral_0^1 x $\n\nZZZ"));
    let after = project.compile(&format!("{setup}QQQ\n\n$ integral_0^2 x $\n\nZZZ"));
    let plan = compare(&before, &after, &[]);
    let [old, new] = replacement_slices(&plan);
    for (document, slice, changed) in [(&before, old, "1"), (&after, new, "2")] {
        let probes = glyphs(&document.doc.pages()[0].frame);
        let [q1, q2, q3, math @ .., z1, z2, z3] = probes.as_slice() else {
            panic!("expected display math between two text paragraphs");
        };
        assert_eq!([q1.text, q2.text, q3.text], ["Q"; 3]);
        assert_eq!([z1.text, z2.text, z3.text], ["Z"; 3]);
        let mut rendered = math.iter().map(|g| g.text).collect::<Vec<_>>();
        rendered.sort_unstable();
        let mut expected = ["∫", "0", changed, "𝑥"];
        expected.sort_unstable();
        assert_eq!(rendered, expected);

        let preceding = &probes[..3];
        let following = &probes[probes.len() - 3..];
        assert!(vertical_extents(preceding, |g| g.logical).end < slice.y0_pt);
        assert!(vertical_extents(preceding, |g| g.ink).end < slice.y0_pt);
        assert!(slice.y1_pt < vertical_extents(following, |g| g.logical).start);
        assert!(slice.y1_pt < vertical_extents(following, |g| g.ink).start);
        assert_math_enclosed("40pt integral", slice, math, None);
        assert_glyph_boxes(
            &slice.marks.iter().collect::<Vec<_>>(),
            &probes,
            |g| g.text == changed,
            1,
        );
    }
}

#[test]
fn retained_operator_connects_edits_to_both_summation_limits() {
    let project = Project::new(&[]);
    let setup = format!("{PAGE}#set text(size: 40pt)\n");
    let before = project.compile(&format!("{setup}$ sum_1^2 E_i $"));
    let after = project.compile(&format!("{setup}$ sum_3^4 E_i $"));
    let plan = compare(&before, &after, &[]);
    let [old, new] = replacement_slices(&plan);
    for (document, slice, changed) in [(&before, old, ["2", "1"]), (&after, new, ["4", "3"])] {
        let probes = glyphs(&document.doc.pages()[0].frame);
        let [operator, upper, lower, body, subscript] = probes.as_slice() else {
            panic!("expected the operator, both limits and the subscripted body");
        };
        assert_eq!(
            [
                operator.text,
                upper.text,
                lower.text,
                body.text,
                subscript.text
            ],
            ["∑", changed[0], changed[1], "𝐸", "𝑖"]
        );
        // The edited limits alone exceed the old join distance of two 4 pt
        // pads plus 10 pt. The operator remains separated from both limits.
        assert!(lower.logical.min.y.to_pt() - upper.logical.max.y.to_pt() > 18.0);
        let upper_gap = operator.ink.min.y.to_pt() - upper.logical.max.y.to_pt();
        let lower_gap = lower.logical.min.y.to_pt() - operator.ink.max.y.to_pt();
        assert!(upper_gap > 0.0);
        assert!(lower_gap > 0.0);
        assert_math_enclosed("summation 40pt, both limits", slice, &probes, None);
        assert_glyph_boxes(
            &slice.marks.iter().collect::<Vec<_>>(),
            &probes,
            |g| changed.contains(&g.text),
            2,
        );
    }
}

#[test]
fn tables_and_matrices_mark_only_the_changed_cell_glyph() {
    let project = Project::new(&[]);
    for (size, body, fixture) in [
        (
            11,
            "#table(columns: (60pt, 60pt, 60pt), [Alpha], [Beta], [Gamma], [Delta], [R7Q], [Omega])",
            "table",
        ),
        (
            11,
            "#table(columns: 2, stroke: none, row-gutter: 40pt, [Alpha], [Beta], [R7Q], [Omega])",
            "table without strokes",
        ),
        (11, "$ mat(1, 2; 7, 4) $", "matrix"),
        (120, "$ cases(1, x) $", "120pt cases"),
    ] {
        let setup = math_setup(size);
        let (old_digit, new_digit) = if size == 120 { ("1", "2") } else { ("7", "8") };
        let before = project.compile(&format!("{setup}{body}"));
        let after = project.compile(&format!("{setup}{}", body.replace(old_digit, new_digit)));
        let plan = compare(&before, &after, &[]);
        let [old, new] = replacement_slices(&plan);
        for (document, slice, expected) in [(&before, old, old_digit), (&after, new, new_digit)] {
            let probes = glyphs(&document.doc.pages()[0].frame);
            if size == 120 {
                assert!(
                    probes.iter().any(|glyph| glyph.text == "{"),
                    "visible cases brace"
                );
            }
            assert_math_enclosed(fixture, slice, &probes, None);
            assert_glyph_boxes(
                &slice.marks.iter().collect::<Vec<_>>(),
                &probes,
                |g| g.text == expected,
                1,
            );
        }
    }
}

const RED_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="32"><rect width="64" height="32" fill="red"/></svg>"#;
const BLUE_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="32"><circle cx="32" cy="16" r="15" fill="blue"/></svg>"#;

fn image_rect(document: &Compiled) -> Rect {
    let mut images = Vec::new();
    positioned(
        &document.doc.pages()[0].frame,
        Point::zero(),
        &mut |position, item| {
            if let FrameItem::Image(_, size, _) = item {
                images.push(Rect::new(position, position + Point::new(size.x, size.y)));
            }
        },
    );
    let [image] = images.as_slice() else {
        panic!("expected one real embedded image");
    };
    *image
}

fn assert_image(mark: &VisualMark, image: Rect) {
    assert!(matches!(mark.kind, VisualMarkKind::Image));
    near(mark.rect_pt.x, image.min.x.to_pt());
    near(mark.rect_pt.y, image.min.y.to_pt());
    near(mark.rect_pt.width, (image.max.x - image.min.x).to_pt());
    near(mark.rect_pt.height, (image.max.y - image.min.y).to_pt());
}

#[test]
fn embedded_svg_replacement_and_removal_keep_exact_rectangles_and_seam() {
    let project = Project::new(&[("red.svg", RED_SVG), ("blue.svg", BLUE_SVG)]);
    let red = format!("{PAGE}AAAA\n\n#image(\"red.svg\", width: 64pt)\n\nZZZZ");
    let blue = red.replace("red.svg", "blue.svg");
    let no_image = format!("{PAGE}AAAA\n\nZZZZ");
    let before = project.compile(&red);
    let after = project.compile(&blue);
    let replacement = compare(&before, &after, &[]);
    for (document, old_side) in [(&before, true), (&after, false)] {
        let side = marks(&replacement, old_side);
        let [mark] = side.as_slice() else {
            panic!("expected one image replacement mark");
        };
        assert_image(mark, image_rect(document));
    }

    let after = project.compile(&no_image);
    let deletion = compare(&before, &after, &[]);
    let [
        PageBand::Untouched { y1_pt: upper, .. },
        PageBand::Change {
            before: Some(slice),
            after: None,
            ..
        },
        PageBand::Untouched { y0_pt: lower, .. },
    ] = deletion.pages[0].bands.as_slice()
    else {
        panic!("expected a before-only image at the seam of untouched content");
    };
    let [mark] = slice.marks.as_slice() else {
        panic!("expected one deleted image");
    };
    assert_image(mark, image_rect(&before));
    assert_eq!(*upper, *lower);
    let probes = glyphs(&after.doc.pages()[0].frame);
    let preceding = probes
        .iter()
        .filter(|g| g.text == "A")
        .map(|g| g.logical.max.y.to_pt())
        .reduce(f64::max)
        .expect("preceding text");
    let following = probes
        .iter()
        .filter(|g| g.text == "Z")
        .map(|g| g.logical.min.y.to_pt())
        .reduce(f64::min)
        .expect("following text");
    assert!(preceding < following);
    near(*upper, preceding.midpoint(following));
}

#[test]
fn real_pagination_reflow_marks_only_the_inserted_paragraph() {
    let project = Project::new(&[]);
    let setup = format!(
        "{PAGE}#set page(height: 100pt, margin: 10pt)\n#set block(spacing: 0pt, breakable: false)\n"
    );
    let old = format!(
        "{setup}#block(height: 24pt)[AAAA]\n#block(height: 24pt)[BBBB]\n#block(height: 24pt)[CCCC]\n#block(height: 24pt)[DDDD]"
    );
    let new = old.replace(
        "#block(height: 24pt)[CCCC]",
        "#block(height: 24pt)[WWWW]\n#block(height: 24pt)[CCCC]",
    );
    let before = project.compile(&old);
    let after = project.compile(&new);
    let assert_text = |doc: &Compiled, page: usize, expected: &str| {
        let probes = glyphs(&doc.doc.pages()[page - 1].frame);
        assert_eq!(probes.iter().map(|g| g.text).collect::<String>(), expected);
    };
    assert_eq!(before.doc.pages().len(), 2);
    assert_eq!(after.doc.pages().len(), 2);
    assert_text(&before, 1, "AAAABBBBCCCC");
    assert_text(&before, 2, "DDDD");
    assert_text(&after, 1, "AAAABBBBWWWW");
    assert_text(&after, 2, "CCCCDDDD");

    let plan = compare(&before, &after, &[]);
    assert_eq!(plan.change_count, 1);
    assert_eq!(plan.deleted_marks, 0);
    let probes = glyphs(&after.doc.pages()[0].frame);
    assert_glyph_boxes(&marks(&plan, false), &probes, |g| g.text == "W", 1);
    assert!(matches!(
        plan.pages[1].bands.as_slice(),
        [PageBand::Untouched { .. }]
    ));
}

#[test]
fn page_insertion_deletion_and_true_zero_page_documents_are_one_sided() {
    let project = Project::new(&[]);
    let one = project.compile(&format!("{PAGE}AAAA"));
    let two = project.compile(&format!("{PAGE}AAAA\n#pagebreak()\nZZZZ"));
    let empty = project.compile(PAGE);
    let zero = Compiled {
        doc: PagedDocument::new(Default::default(), Default::default()),
        world: project.compile(PAGE).world,
    };
    assert_eq!(one.doc.pages().len(), 1);
    assert_eq!(two.doc.pages().len(), 2);
    assert_eq!(empty.doc.pages().len(), 1);
    assert!(zero.doc.pages().is_empty());
    assert_untouched(&compare(&zero, &zero, &[]), &zero.doc);
    for (base, extended, page, expected) in [
        (&one, &two, 2, "Z"),
        (&empty, &one, 1, "A"),
        (&zero, &one, 1, "A"),
    ] {
        let probes = glyphs(&extended.doc.pages()[page - 1].frame);
        for (before, after, old_side) in [(base, extended, false), (extended, base, true)] {
            let plan = compare(before, after, &[]);
            assert_eq!(plan.change_count, 1);
            assert!(marks(&plan, !old_side).is_empty());
            assert_glyph_boxes(&marks(&plan, old_side), &probes, |g| g.text == expected, 1);
            if page == 2 {
                assert!(matches!(
                    plan.pages[0].bands.as_slice(),
                    [PageBand::Untouched { .. }, ..]
                ));
                let pair = &plan.side_by_side[1];
                assert_eq!(pair.before_page_1based, old_side.then_some(2));
                assert_eq!(pair.after_page_1based, (!old_side).then_some(2));
            }
        }
    }
}

#[test]
fn trailing_blank_page_insertion_and_deletion_are_full_height() {
    let project = Project::new(&[]);
    let one = project.compile("A");
    let two = project.compile("A\n#pagebreak()");
    assert_eq!(one.doc.pages().len(), 1);
    let [first, blank] = two.doc.pages() else {
        panic!("expected a content page followed by a blank page");
    };
    assert_untouched(&compare(&two, &two, &[]), &two.doc);

    for (before, after, deleting) in [(&one, &two, false), (&two, &one, true)] {
        let plan = compare(before, after, &[]);
        assert_eq!(
            (plan.change_count, plan.added_marks, plan.deleted_marks),
            (1, 0, 0)
        );
        let expected_before = deleting.then_some(2);
        let expected_after = (!deleting).then_some(2);
        assert_eq!(
            plan.side_by_side,
            [
                SideBySidePair {
                    before_page_1based: Some(1),
                    after_page_1based: Some(1),
                    before_marks: Vec::new(),
                    after_marks: Vec::new(),
                },
                SideBySidePair {
                    before_page_1based: expected_before,
                    after_page_1based: expected_after,
                    before_marks: Vec::new(),
                    after_marks: Vec::new(),
                },
            ]
        );
        let [unchanged, changed] = plan.pages.as_slice() else {
            panic!("expected one untouched row and one changed row");
        };
        assert_eq!(
            unchanged.bands,
            [PageBand::Untouched {
                after_page_1based: 1,
                y0_pt: 0.0,
                y1_pt: first.frame.height().to_pt(),
            }]
        );
        assert_eq!(changed.after_page_1based, expected_after);
        assert_eq!(changed.width_pt, blank.frame.width().to_pt());
        let slice = || BandSlice {
            page_1based: 2,
            y0_pt: 0.0,
            y1_pt: blank.frame.height().to_pt(),
            marks: Vec::new(),
        };
        assert_eq!(
            changed.bands,
            [PageBand::Change {
                band_id: 1,
                before: deleting.then(slice),
                after: (!deleting).then(slice),
                hunks: Vec::new(),
            }]
        );
    }
}
