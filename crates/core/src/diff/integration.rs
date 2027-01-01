use super::{redline, redline_excerpt_fallback};
use crate::{
    compiler::Compiler,
    contracts::{BuildTrigger, CompilerService, PreviewSnapshot, ProjectConfig, Severity},
    vfs::{OverlayWorld, Vfs},
};
use std::{fs, sync::Arc, time::Duration};
use tempfile::TempDir;
use typst::{
    layout::{Frame, FrameItem},
    visualize::{Color, Geometry, Paint},
};
use typst_syntax::Source;

const LIVE_MAIN: &str = "Live document";
const PAPER_TEMPLATE: &str = r#"#let paper(title: [], authors: (), date: [], abstract: [], body) = {
  align(center)[#text(size: 16pt, weight: "bold")[#title]]
  date
  abstract
  body
}
#show: paper.with(
  title: [螺旋波等离子体模式转化\ 仿真研究及能量沉积特性分析],
  authors: ("一鸣",),
  date: [2025年12月9日],
  abstract: [螺旋波等离子体可在低气压下产生高密度等离子体。],
)
= 引言
正文段落含公式 $E -> H$。
"#;
const CTEXART_TEMPLATE: &str = r#"#let ctexart(title: [], authors: (), date: [], margin: (x: 2cm, y: 2.5cm), figure-placement: auto, abstract: [], body) = {
  set page(margin: margin)
  show figure: set figure(placement: figure-placement)
  align(center)[#text(size: 16pt, weight: "bold")[#title]]
  date
  abstract
  body
}
#show: ctexart.with(
  title: [螺旋波等离子体模式转化\ 仿真研究及能量沉积特性分析],
  authors: ("一鸣",),
  date: [2025年12月9日],
  margin: (x: 2cm, y: 2.5cm),
  figure-placement: auto,
  abstract: [
    螺旋波等离子体可在低气压下产生高密度等离子体。本文研究激发过程中的模式转化，
    并比较不同放电条件下的能量沉积特性。

    模式转化过程用 $E -> H -> W_1 -> W_2 -> W_3$ 表示。仿真结果
    表明，磁场强度影响波的传播与吸收，改变轴向能量沉积分布。
  ],
)
= 引言
能量耦合效率取决于放电模式以及波与等离子体的相互作用。
"#;

struct Project {
    compiler: Compiler,
    vfs: Arc<Vfs>,
    dir: TempDir,
}

impl Project {
    fn new(files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().expect("temporary project directory");
        fs::write(dir.path().join("main.typ"), LIVE_MAIN).expect("live entrypoint");
        for (path, text) in files {
            fs::write(dir.path().join(path), text).expect("project fixture");
        }
        let vfs = Arc::new(
            Vfs::with_system_fonts(ProjectConfig::new(dir.path(), "main.typ"), false)
                .expect("open project"),
        );
        let compiler = Compiler::new(vfs.clone()).expect("start compiler");
        Self { compiler, vfs, dir }
    }

    fn compile(
        &self,
        source: &str,
        overrides: &[(&str, &str)],
        sequence: u64,
    ) -> Arc<PreviewSnapshot> {
        let main = self.vfs.main();
        let build = self.vfs.build_id();
        let live_before = self.compiler.latest();
        let updates = self.compiler.subscribe();
        let entry = Source::new(main, source.into());
        let mut replaced = vec![(main, entry)];
        for (path, text) in overrides {
            let id = self.vfs.file_id(path).expect("override file ID");
            replaced.push((id, Source::new(id, (*text).into())));
        }
        let original: Vec<_> = replaced
            .iter()
            .map(|(id, _)| {
                let (rev, source) = self.vfs.source(*id).expect("live source before compile");
                (*id, rev, source)
            })
            .collect();
        let world = OverlayWorld::new(
            self.vfs.freeze_latest(),
            replaced.into_iter().collect(),
            None,
        );
        let output = self
            .compiler
            .compile_overlay(Arc::new(world), sequence)
            .expect("compile overlay");
        assert!(
            output
                .diagnostics
                .iter()
                .all(|d| d.severity != Severity::Error),
            "{:#?}\n{}",
            output.diagnostics,
            source,
        );
        assert!(output.compile_ms.is_finite() && output.compile_ms >= 0.0);
        let snapshot = output.snapshot.expect("successful paged snapshot");
        assert_eq!(snapshot.id, build);
        assert_eq!(snapshot.sequence, sequence);
        assert!(snapshot.source_map.contains_key(&main));
        assert!(!snapshot.pages.is_empty());
        assert_eq!(snapshot.pages.len(), snapshot.doc.pages().len());
        for (index, page) in snapshot.doc.pages().iter().enumerate() {
            let meta = snapshot.pages.page(index).expect("page metadata");
            assert!(meta.width_pt.is_finite() && meta.width_pt > 0.0);
            assert!(meta.height_pt.is_finite() && meta.height_pt > 0.0);
            assert_eq!(meta.width_pt, page.frame.width().to_pt());
            assert_eq!(meta.height_pt, page.frame.height().to_pt());
        }

        assert_eq!(self.vfs.build_id(), build);
        for (id, old_rev, old_source) in original {
            let (rev, source) = self.vfs.source(id).expect("live source after compile");
            assert_eq!(rev, old_rev);
            assert_eq!(source.text(), old_source.text());
        }
        assert_eq!(
            fs::read_to_string(self.dir.path().join("main.typ")).expect("live entrypoint on disk"),
            LIVE_MAIN,
        );
        match (live_before, self.compiler.latest()) {
            (None, None) => {}
            (Some(before), Some(after)) => assert!(Arc::ptr_eq(&before, &after)),
            _ => panic!("overlay changed the live publication"),
        }
        assert!(updates.is_empty(), "overlay notified live subscribers");
        snapshot
    }
}

#[derive(Default)]
struct Rendered {
    text: String,
    lines: usize,
    red_strikes: usize,
}

impl Rendered {
    fn collect(snapshot: &PreviewSnapshot) -> Self {
        let mut rendered = Self::default();
        for page in snapshot.doc.pages() {
            rendered.visit(&page.frame);
        }
        rendered
    }

    fn visit(&mut self, frame: &Frame) {
        for (_, item) in frame.items() {
            match item {
                FrameItem::Text(run) => self.text.push_str(&run.text),
                FrameItem::Group(group) => self.visit(&group.frame),
                FrameItem::Shape(shape, _) if matches!(shape.geometry, Geometry::Line(_)) => {
                    self.lines += 1;
                    if shape.stroke.as_ref().is_some_and(|stroke| {
                        stroke.paint == Paint::Solid(Color::from_u8(0xc5, 0x3b, 0x3b, 0xff))
                    }) {
                        self.red_strikes += 1;
                    }
                }
                _ => {}
            }
        }
    }

    fn assert_contains(&self, expected: &[&str]) {
        for fragment in expected {
            assert!(
                self.text.contains(fragment),
                "missing {fragment:?} in {:?}",
                self.text
            );
        }
    }
}

fn between<'a>(source: &'a str, start: &str, end: &str) -> &'a str {
    let (_, after_start) = source
        .split_once(start)
        .expect("start of the source region");
    let (region, _) = after_start
        .split_once(end)
        .expect("end of the source region");
    region
}

fn assert_inline_change(region: &str) {
    assert!(region.contains("-del("), "missing deletion in {region:?}");
    assert!(region.contains("-add("), "missing addition in {region:?}");
}

#[test]
fn renders_title_only_edit_inside_paper_template() {
    assert_inline_template_title(PAPER_TEMPLATE, "#show: paper.with(", 30);
}

#[test]
fn renders_title_only_edit_in_ctexart_with_a_multi_paragraph_abstract() {
    assert_inline_template_title(CTEXART_TEMPLATE, "#show: ctexart.with(", 33);
}

fn assert_inline_template_title(baseline: &str, show_rule: &str, sequence: u64) {
    let project = Project::new(&[]);
    let current = baseline.replace(
        r"螺旋波等离子体模式转化\ 仿真研究及能量沉积特性分析",
        "测试标题: Bug排查验证",
    );
    let diff = redline(baseline, &current);
    assert_eq!(diff.fallback_blocks, 0, "{diff:?}");
    let source = &diff.typst_source;
    let (preamble, template) = source
        .split_once(show_rule)
        .expect("document show rule survives");
    for action in ["-del(", "-add("] {
        assert!(
            preamble
                .lines()
                .any(|line| line.starts_with("#let ") && line.contains(action))
        );
    }
    assert!(
        preamble.ends_with(
            baseline
                .split_once(show_rule)
                .expect("baseline show rule")
                .0
        )
    );
    let title = between(template, "title: [", "],\n  authors:");
    assert_inline_change(title);
    let (_, after_title) = template.split_once("],\n  authors:").expect("end of title");
    let (_, current_after_title) = current
        .split_once("],\n  authors:")
        .expect("end of current title");
    assert_eq!(after_title, current_after_title);
    for action in ["-del(", "-add("] {
        assert_eq!(
            template.matches(action).count(),
            title.matches(action).count()
        );
    }

    let rendered = Rendered::collect(&project.compile(source, &[], sequence));
    rendered.assert_contains(&[
        "螺旋波等离子体模式转化",
        "仿真研究及能量沉积特性分析",
        "测试标题",
        "Bug",
        "排查验证",
        "2025年12月9日",
        "引言",
    ]);
    assert!(rendered.red_strikes > 0, "title deletion has no red strike");
    assert!(!rendered.text.contains('\\'), "{:?}", rendered.text);
}

#[test]
fn renders_abstract_and_body_edits_around_unchanged_math() {
    let project = Project::new(&[]);
    let current = PAPER_TEMPLATE
        .replace("低气压", "高气压")
        .replace("段落含公式 $E -> H$。", "示例含公式 $E -> H$ 及推导。");
    let diff = redline(PAPER_TEMPLATE, &current);
    assert_eq!(diff.fallback_blocks, 0, "{diff:?}");
    let source = &diff.typst_source;
    assert_inline_change(between(source, "\n  abstract: [", "],\n)"));
    assert_inline_change(between(source, "= 引言\n", "$E -> H$"));
    let (_, after_math) = source.split_once("$E -> H$").expect("unchanged equation");
    assert!(after_math.contains("-add("), "{diff:?}");
    assert_eq!(source.matches("$E -> H$").count(), 1);

    let rendered = Rendered::collect(&project.compile(source, &[], 31));
    rendered.assert_contains(&["低", "高", "段落", "示例", "推导", "→"]);
    assert!(
        rendered.red_strikes > 0,
        "prose deletions have no red strike"
    );
}

#[test]
fn renders_inline_date_caption_heading_and_list_with_benign_context() {
    let project = Project::new(&[]);
    let baseline = format!(
        "{PAPER_TEMPLATE}\n- Draft item\n\n#figure(rect(width: 10pt), caption: [Draft caption]) <fig:one>\n\n#context assert(query(<fig:one>).first().func() == figure)\n#context [Context remains visible.]\n"
    );
    let current = baseline
        .replace("2025年", "2026年")
        .replace("= 引言", "= 背景")
        .replace("Draft item", "Final item")
        .replace("Draft caption", "Final caption");
    let diff = redline(&baseline, &current);
    assert_eq!(diff.fallback_blocks, 0, "{diff:?}");
    let source = &diff.typst_source;
    assert_inline_change(between(source, "\n  date: [", "],\n  abstract:"));
    assert_inline_change(between(source, "\n= ", "\n正文"));
    assert_inline_change(between(source, "\n- ", "\n\n#figure"));
    assert_inline_change(between(source, "caption: [", "]) <fig:one>\n"));
    assert!(
        source.ends_with("#context [Context remains visible.]\n"),
        "{diff:?}"
    );

    let rendered = Rendered::collect(&project.compile(source, &[], 32));
    rendered.assert_contains(&[
        "2025",
        "2026",
        "背景",
        "Final item",
        "Final caption",
        "Context remains visible.",
    ]);
}

#[test]
fn renders_inline_changes_and_preserves_typst_preamble_and_markup() {
    let project = Project::new(&[("words.typ", "#let imported = [Imported text]")]);
    let preamble = r#"#set page(width: 360pt, height: 480pt)
#show heading: set text(size: 18pt)
#import "words.typ": imported
#let local = [Local text]
"#;
    let baseline = format!(
        "{preamble}\n= Draft heading\n\nThe obsolete result. 这是旧版本。\n\n- Draft item\n- #imported\n- #local\n"
    );
    let current = format!(
        "{preamble}\n= Published heading\n\nThe revised result. 这是新版本。\n\n- Final item\n- #imported\n- #local\n"
    );
    let diff = redline(&baseline, &current);
    assert!(diff.stats.added_units > 0 && diff.stats.deleted_units > 0);
    assert!(diff.stats.changed_blocks > 0);
    let snapshot = project.compile(&diff.typst_source, &[], 17);
    let rendered = Rendered::collect(&snapshot);
    rendered.assert_contains(&[
        "Published",
        "obsolete",
        "revised",
        "Final",
        "Imported text",
        "Local text",
    ]);
    assert!(
        rendered.lines > 0,
        "redline has no rendered text decoration"
    );
    assert!(
        snapshot
            .outline
            .iter()
            .any(|entry| entry.title.contains("Published"))
    );
    let first = snapshot.pages.page(0).expect("first page");
    assert_eq!((first.width_pt, first.height_pt), (360.0, 480.0));
}

#[test]
fn compiles_structured_blocks_and_resolves_real_project_dependencies() {
    let project = Project::new(&[
        ("chapter.typ", "Original chapter"),
        (
            "references.bib",
            "@book{example, title={Reference Sample}, author={Doe, Jane}, year={2024}}",
        ),
    ]);
    let publication_events = project.compiler.subscribe();
    let live_id = project.vfs.build_id();
    project
        .compiler
        .request(live_id, BuildTrigger::Initial)
        .expect("request live build");
    publication_events
        .recv_timeout(Duration::from_secs(60))
        .expect("wait for live publication");
    let live = project.compiler.latest().expect("live publication");
    assert_eq!(live.id, live_id);
    assert!(live.last_success.is_some());

    let baseline = r#"Inline math $alpha + beta$.

$ x = 1 $

#figure(
  table(
    columns: 2,
    [Alpha], [Old cell],
  ),
  caption: [Old caption],
)

```text
old code #panic("raw")
```

#include "chapter.typ"

See @example.
#bibliography("references.bib")
"#;
    let current = baseline
        .replace("alpha + beta", "alpha + gamma")
        .replace("x = 1", "x = 2")
        .replace("Old cell", "Updated cell")
        .replace("Old caption", "Updated caption")
        .replace("old code", "new code");
    let diff = redline(baseline, &current);
    assert!(diff.stats.added_units > 0 && diff.stats.deleted_units > 0);
    assert!(diff.stats.changed_blocks > 1);

    for (sequence, overrides, chapter) in [
        (18, [].as_slice(), "Original chapter"),
        (
            19,
            [("chapter.typ", "Overlay chapter")].as_slice(),
            "Overlay chapter",
        ),
    ] {
        let snapshot = project.compile(&diff.typst_source, overrides, sequence);
        let rendered = Rendered::collect(&snapshot);
        rendered.assert_contains(&["Updated cell", "Updated caption", "new code", chapter]);
        assert!(
            rendered
                .text
                .to_ascii_lowercase()
                .contains("reference sample")
        );
        assert_eq!(
            rendered.text.contains("Original chapter"),
            overrides.is_empty()
        );
    }
}

#[test]
fn deleted_executable_and_malformed_baseline_cannot_break_current_document() {
    let project = Project::new(&[]);
    let current = r#"#let redline = [User binding]
#let typeditor-redline = [Second binding]

#redline and #typeditor-redline

Escaped \#hash and \[brackets\]; #text("quoted \"value\"")
"#;
    for (sequence, deleted) in [
        (20, r#"#panic("deleted code executed")"#),
        (21, r#"#include "missing-deleted.typ""#),
        (22, "#figure(\n  [Unclosed baseline"),
    ] {
        let baseline = format!("{current}\n{deleted}\n");
        let diff = redline(&baseline, current);
        assert!(diff.stats.deleted_units > 0 || diff.fallback_blocks > 0);
        let snapshot = project.compile(&diff.typst_source, &[], sequence);
        Rendered::collect(&snapshot).assert_contains(&[
            "User binding",
            "Second binding",
            "#hash",
            "[brackets]",
            "value",
        ]);
    }
}

#[test]
fn compiles_identical_normalized_and_empty_documents() {
    let project = Project::new(&[]);
    let body = "= Stable heading\n\nStable paragraph.\n";
    let windows = body.replace('\n', "\r\n");
    for (sequence, baseline, current) in
        [(23, body, body), (24, body, windows.as_str()), (25, "", "")]
    {
        let diff = redline(baseline, current);
        assert_eq!(diff.stats.added_units, 0);
        assert_eq!(diff.stats.deleted_units, 0);
        assert_eq!(diff.stats.changed_blocks, 0);
        assert_eq!(diff.fallback_blocks, 0);
        let snapshot = project.compile(&diff.typst_source, &[], sequence);
        let rendered = Rendered::collect(&snapshot);
        assert_eq!(rendered.lines, 0);
        if current.is_empty() {
            assert!(rendered.text.is_empty());
        } else {
            rendered.assert_contains(&["Stable heading", "Stable paragraph."]);
        }
    }

    let added = redline("", "Inserted paragraph.");
    assert!(added.stats.added_units > 0);
    assert_eq!(added.stats.deleted_units, 0);
    Rendered::collect(&project.compile(&added.typst_source, &[], 26))
        .assert_contains(&["Inserted paragraph."]);

    let deleted = redline("Removed paragraph.", "");
    assert_eq!(deleted.stats.added_units, 0);
    assert!(deleted.stats.deleted_units > 0);
    let rendered = Rendered::collect(&project.compile(&deleted.typst_source, &[], 27));
    rendered.assert_contains(&["Removed paragraph."]);
    assert!(
        rendered.lines > 0,
        "deletion has no rendered text decoration"
    );
}

fn assert_excerpt_redline(baseline: &str, current: &str) {
    let project = Project::new(&[]);
    Rendered::collect(&project.compile(current, &[], 28)).assert_contains(&["new"]);
    let diff = redline_excerpt_fallback(baseline, current);
    assert!(diff.fallback_blocks > 0);
    assert!(diff.typst_source.ends_with(current));
    Rendered::collect(&project.compile(&diff.typst_source, &[], 29))
        .assert_contains(&["old", "new"]);
}

#[test]
fn heading_show_rule_can_read_plain_body_text() {
    assert_excerpt_redline("= old", "#show heading: it => it.body.text\n= new");
}

#[test]
fn document_show_rule_can_read_plain_body_text() {
    assert_excerpt_redline("old", "#show: it => it.text\nnew");
}

#[test]
fn excerpts_do_not_trigger_users_highlight_show_rule() {
    assert_excerpt_redline("old", "#show highlight: it => panic(\"reserved\")\nnew");
}

#[test]
fn excerpted_deletions_do_not_trigger_current_regex_show_rule() {
    assert_excerpt_redline(
        "old",
        "#show regex(\"old\"): it => panic(\"deleted word\")\nnew",
    );
}

#[test]
fn contextual_query_can_read_the_current_unmarked_body_when_using_excerpts() {
    let suffix = " <subject>\n\n#context assert(query(<subject>).first().body.func() == text)";
    assert_excerpt_redline(&format!("= old{suffix}"), &format!("= new{suffix}"));
}
