use super::redline;
use crate::{
    compiler::Compiler,
    contracts::{BuildTrigger, CompilerService, PreviewSnapshot, ProjectConfig, Severity},
    vfs::{OverlayWorld, Vfs},
};
use std::{fs, sync::Arc, time::Duration};
use tempfile::TempDir;
use typst::{
    layout::{Frame, FrameItem},
    visualize::Geometry,
};
use typst_syntax::Source;

const LIVE_MAIN: &str = "Live document";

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

fn assert_show_rule_redline(baseline: &str, current: &str) {
    let project = Project::new(&[]);
    Rendered::collect(&project.compile(current, &[], 28)).assert_contains(&["new"]);
    let diff = redline(baseline, current);
    Rendered::collect(&project.compile(&diff.typst_source, &[], 29))
        .assert_contains(&["old", "new"]);
}

#[test]
fn heading_show_rule_can_read_plain_body_text() {
    assert_show_rule_redline("= old", "#show heading: it => it.body.text\n= new");
}

#[test]
fn document_show_rule_can_read_plain_body_text() {
    assert_show_rule_redline("old", "#show: it => it.text\nnew");
}

#[test]
fn redline_does_not_trigger_users_highlight_show_rule() {
    assert_show_rule_redline("old", "#show highlight: it => panic(\"reserved\")\nnew");
}

#[test]
fn deleted_words_do_not_trigger_current_regex_show_rule() {
    assert_show_rule_redline(
        "old",
        "#show regex(\"old\"): it => panic(\"deleted word\")\nnew",
    );
}
