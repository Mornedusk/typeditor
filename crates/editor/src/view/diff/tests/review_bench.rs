use crate::view::{AppliedInlineHunk, EditorDocument, EditorView};
use gpui::{AppContext, InputEvent, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext};
use gpui::{point, px, size};
use std::time::{Duration, Instant};
use typeditor_core::contracts::{BuildId, FileRev, Rope};
use typeditor_theme::tokens::Theme;
use typst_syntax::Source;

const LINES: usize = 50_000;
const PAGES: usize = 3_000;
const REVIEW_PAGE_STRIDE: usize = 5;
const WARMUP: usize = 20;
const SAMPLES: usize = 100;
const ADDED: &str = "The revised estimate · 校准后的结果 · résumé révisé.";
const REMOVED: &str = "The initial estimate · 校准前的结果 · résumé initial.";
const UNRELATED: &str = "Measurement notes · 東京で測定 · ملاحظات القياس";

fn document() -> (String, Vec<AppliedInlineHunk>, usize, usize) {
    let mut source = String::new();
    let mut hunks = Vec::with_capacity(PAGES / REVIEW_PAGE_STRIDE);
    let mut inside = 0;
    let mut unrelated = 0;
    for page in 0..PAGES {
        let first_line = page * LINES / PAGES;
        let line_count = (page + 1) * LINES / PAGES - first_line;
        let reviewed = page % REVIEW_PAGE_STRIDE == 0;
        for line in 0..line_count {
            if !source.is_empty() {
                source.push('\n');
            }
            let at = source.len();
            match line {
                0 => source.push_str("= Calibration · 校准 · Étalonnage"),
                1 => source.push_str("#let reference = 12.5"),
                2 => source.push_str("The reference is #reference and the error is $epsilon$."),
                3 if reviewed => {
                    source.push_str(ADDED);
                    let (removed_emphasis, added_emphasis) =
                        typeditor_core::diff::inline_emphasis(REMOVED, ADDED);
                    hunks.push(AppliedInlineHunk {
                        id: page as u64 + 1,
                        current_utf8: at..at + ADDED.len(),
                        baseline_removed: REMOVED.into(),
                        removed_emphasis,
                        added_emphasis,
                    });
                    if page == 0 {
                        inside = at + "The rev".len();
                    }
                }
                3 => source.push_str(REMOVED),
                4 => {
                    source.push_str(UNRELATED);
                    if page == 0 {
                        unrelated = at + "Measure".len();
                    }
                }
                n if n == line_count - 1 && page + 1 < PAGES => source.push_str("#pagebreak()"),
                n => source.push_str(match n % 4 {
                    0 => "- Signal amplitude · 振幅 · Amplitude du signal",
                    1 => "- Relative error: $abs(x - y) / y$",
                    2 => "#emph[Prüfung und Ergebnisse · 结果复核]",
                    _ => "Sensor status · trạng thái cảm biến · 상태 점검",
                }),
            }
        }
    }
    (source, hunks, inside, unrelated)
}

fn report(case: &str, mut samples: Vec<Duration>) {
    samples.sort_unstable();
    let count = samples.len();
    let median = (samples[(count - 1) / 2] + samples[count / 2]) / 2;
    let p95 = samples[(count * 95).div_ceil(100) - 1];
    println!(
        "{case}: median={:.2} us p95={:.2} us samples={count} warmup={WARMUP}",
        median.as_secs_f64() * 1e6,
        p95.as_secs_f64() * 1e6,
    );
}

#[gpui::test]
#[ignore = "Release microbenchmark"]
fn review_release_microbench(app: &mut TestAppContext) {
    let (source, hunks, inside, unrelated) = document();
    assert_eq!(source.lines().count(), LINES);
    assert_eq!(
        source
            .lines()
            .filter(|line| *line == "#pagebreak()")
            .count(),
        PAGES - 1
    );
    assert_eq!(hunks.len(), PAGES / REVIEW_PAGE_STRIDE);
    assert!(hunks[0].current_utf8.start < inside && inside < hunks[0].current_utf8.end);
    assert!(
        !hunks
            .iter()
            .any(|hunk| hunk.current_utf8.contains(&unrelated))
    );

    let expected = Rope::from(source.as_str());
    let doc = EditorDocument::from_source(
        "review-benchmark.typ",
        FileRev(1),
        BuildId::default(),
        Source::detached(&source),
    );
    app.update(gpui_component::init);
    let mut editor = None;
    let window = app.open_window(size(px(840.), px(540.)), |window, cx| {
        let view = cx.new(|cx| EditorView::new(doc, &Theme::default(), window, cx));
        editor = Some(view.clone());
        gpui_component::Root::new(view, window, cx)
    });
    let editor = editor.expect("mounted editor");
    let mut visual = VisualTestContext::from_window(*window, app);
    visual.update(|window, cx| {
        editor.update(cx, |view, cx| {
            view.set_applied_diff(hunks.clone(), window, cx);
        });
    });
    visual.run_until_parked();
    println!(
        "review fixture: {LINES} lines, {PAGES} logical pages, {} live hunks",
        hunks.len()
    );

    for (case, at) in [("type_in_green", inside), ("type_unrelated", unrelated)] {
        let mut samples = Vec::with_capacity(SAMPLES);
        for i in 0..WARMUP + SAMPLES {
            visual.update(|window, cx| {
                editor.update(cx, |view, cx| view.select(at, at, false, window, cx));
            });
            visual.run_until_parked();
            let elapsed = visual.update(|window, cx| {
                editor.update(cx, |view, cx| {
                    assert_eq!(view.applied_diff_hunks(), hunks.as_slice());
                    assert_eq!(view.selected_range(), at..at);
                    let start = Instant::now();
                    let replaced = view.replace(at..at, "x", None, window, cx);
                    let elapsed = start.elapsed();
                    assert!(replaced);
                    assert_eq!(view.snapshot().slice(at..at + 1), "x");
                    elapsed
                })
            });
            if i >= WARMUP {
                samples.push(elapsed);
            }
            visual.update(|window, cx| {
                editor.update(cx, |view, cx| {
                    view.history_step(true, window, cx);
                    assert_eq!(view.snapshot().len(), expected.len());
                    // The baseline can drop the touched lease. Reset the overlay
                    // in both builds so each sample starts with the same review.
                    view.set_applied_diff(Vec::new(), window, cx);
                    view.set_applied_diff(hunks.clone(), window, cx);
                });
            });
        }
        assert_eq!(app.read(|cx| editor.read(cx).snapshot()), expected);
        report(case, samples);
    }

    let mut samples = Vec::with_capacity(SAMPLES);
    for i in 0..WARMUP + SAMPLES {
        // Visit the same evenly spaced reviewed pages in warmup and measurement.
        let page =
            (i % WARMUP + 1) * (PAGES / (WARMUP + 1) / REVIEW_PAGE_STRIDE) * REVIEW_PAGE_STRIDE;
        let line = page * LINES / PAGES + 3;
        visual.update(|_, cx| {
            editor.update(cx, |view, cx| {
                view.projection.seek_line(&view.committed, line);
                cx.notify();
            });
        });
        visual.run_until_parked();
        let (before, event) = app.read(|cx| {
            let view = editor.read(cx);
            assert_eq!(view.applied_diff_hunks(), hunks.as_slice());
            (
                view.projection.scroll_metrics().0,
                ScrollEvent {
                    position: view.projection.viewport.center(),
                    delta: ScrollDelta::Pixels(point(px(0.), px(-120.))),
                    ..Default::default()
                }
                .to_platform_input(),
            )
        });
        // TestAppContext draws dirty windows during update's effect flush.
        // Time the scroll dispatch and its resulting GPUI frame together.
        let start = Instant::now();
        let dispatch = visual.update(|window, cx| window.dispatch_event(event, cx));
        let elapsed = start.elapsed();
        assert!(!dispatch.propagate, "editor handled the scroll");
        visual.update(|window, cx| {
            let view = editor.read(cx);
            assert!(view.projection.scroll_metrics().0 > before);
            assert!(!window.painted_quads().is_empty(), "GPUI painted the frame");
        });
        if i >= WARMUP {
            samples.push(elapsed);
        }
    }
    report("scroll_layout_paint", samples);
}
