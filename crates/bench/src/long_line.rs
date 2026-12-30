//! Run with cargo test --release --locked -p typeditor-editor --all-features
//! --lib long_line::stress -- --ignored --nocapture --test-threads=1
//!
//! GPUI test window. Time foreground input, projection and minimap layout,
//! excluding initialization, background parsing, GPU upload and presentation.
use super::*;
use crate::view::{BuildId, EditorDocument, FileRev, Source, syntax};
use gpui::{AppContext, Context, KeyDownEvent, Keystroke, TestAppContext};
use std::time::{Duration, Instant};

const SENTENCE: &str = "在连续介质的研究中，我们把每个采样点的位移记作 $u(x,t)$，再对时间求导。由能量守恒可得 $E = m c^2$。下一步将实验数据与理论预测进行比较，讨论边界条件如何影响系统的稳定性。";

fn paragraph(kib: usize) -> String {
    let bytes = kib * 1024;
    let mut s = SENTENCE.repeat(bytes / SENTENCE.len());
    let remaining = bytes - s.len();
    s.push_str(&"文".repeat(remaining / 3));
    s.push_str(&" ".repeat(remaining % 3));
    s
}

fn percentiles(name: &str, data: &mut [Duration]) -> Duration {
    data.sort_unstable();
    let [p50, p95, p99] = [50usize, 95, 99].map(|n| data[(n * data.len()).div_ceil(100) - 1]);
    let us = |t: Duration| t.as_secs_f64() * 1e6;
    println!("{name:12} {:9.2} {:9.2} {:9.2}", us(p50), us(p95), us(p99));
    p99
}

fn layout(view: &mut EditorView, window: &Window) -> Range<usize> {
    let mut p = std::mem::take(&mut view.projection);
    let pane = Bounds::new(point(px(0.), px(0.)), size(px(840.), px(540.)));
    let visible = p.layout(view, pane, gpui::font("Consolas"), window);
    view.projection = p;
    view.update_rail(pane);
    view.chrome
        .set_projection(&view.projection, &view.committed);
    visible
}

fn exercise(
    view: &mut EditorView,
    window: &mut Window,
    cx: &mut Context<EditorView>,
    n: usize,
) -> (f64, Duration) {
    let text = &view.committed;
    let mid = text.floor_char_boundary(text.len() / 2);
    view.select(mid, mid, false, window, cx);
    view.projection.reveal(mid, true);
    let visible = layout(view, window);
    let first = view.committed.offset_to_point(visible.start).row;
    let last = view.committed.offset_to_point(visible.end).row;
    let range = super::super::analysis::analysis_range(&view.committed, &visible, first..last + 1);
    let request = syntax::Request {
        rev: view.rev,
        visible: vec![range],
        cursor: mid,
    };
    let (a, _) = view.parser.as_mut().expect("seeded parser").analyze(
        view.id,
        view.committed.clone(),
        request,
        Default::default(),
    );
    view.spans = a.spans;
    layout(view, window);
    let p = &view.projection;
    assert!(p.minimap_rows() > p.rows().count());
    let resets = p.tree.resets;
    println!(
        "{} bytes, {} projected rows, {} syntax spans, n={n}\n             P50 (us)  P95 (us)  P99 (us)",
        view.committed.len(),
        p.minimap_rows(),
        view.spans.len()
    );
    let ops = [
        "insert",
        "backspace",
        "delete",
        "undo",
        "redo",
        "left",
        "right",
        "up",
        "down",
        "scroll",
    ];
    let mut samples = ops.map(|_| Vec::with_capacity(n));
    let mut drift = 0f64;
    for _ in 0..n {
        view.select(mid, mid, false, window, cx);
        layout(view, window);
        for index in 0..9 {
            let name = ops[index];
            let before = view.projection.scroll_y;
            let head = view.selection.head_utf8;
            let event = KeyDownEvent {
                keystroke: Keystroke::parse(name).expect("key"),
                is_held: false,
                prefer_character_input: false,
            };
            let start = Instant::now();
            match name {
                "insert" => assert!(view.replace(head..head, "新", None, window, cx)),
                "undo" | "redo" => view.history_step(name == "undo", window, cx),
                _ => view.key_down(&event, window, cx),
            }
            layout(view, window);
            samples[index].push(start.elapsed());
            if index < 5 {
                drift = drift.max((view.projection.scroll_y - before).abs());
            } else {
                assert_ne!(head, view.selection.head_utf8, "{name}");
            }
            if name == "redo" {
                view.history_step(true, window, cx);
                layout(view, window);
                assert_eq!(view.selection.head_utf8, mid);
            }
        }
    }
    // 1440 logical px/s at 240 Hz. Replay exactly one frame per sample.
    let mut moved = 0;
    for i in 0..n {
        let before = view.projection.scroll_y;
        let start = Instant::now();
        view.projection
            .scroll(0., if i % 96 < 48 { 6. } else { -6. });
        let visible = layout(view, window);
        samples[9].push(start.elapsed());
        moved += usize::from(view.projection.scroll_y != before);
        assert!(!visible.is_empty());
    }
    assert!(moved > n / 2, "scroll samples clamped at the document edge");
    let tree = &mut view.projection.tree;
    assert_eq!(tree.resets, resets, "unexpected reset after warmup");
    assert_eq!(tree.edits.len(), n * 6);
    let mut worst = Duration::ZERO;
    for (op, times) in ops.iter().zip(&mut samples) {
        worst = worst.max(percentiles(op, times));
    }
    let edit = percentiles("RowTree.edit", &mut tree.edits);
    println!(
        "resets={} max |Δscroll_y|={drift:.3}px",
        tree.resets - resets
    );
    if n >= 100 {
        assert!(edit < Duration::from_millis(1));
    }
    (drift, worst)
}

fn run(text: &str, n: usize) -> (f64, Duration) {
    let mut app = TestAppContext::single();
    app.update(gpui_component::init);
    let doc = EditorDocument::from_source(
        "stress.typ",
        FileRev(1),
        BuildId::default(),
        Source::detached(text),
    );
    let mut result = None;
    app.open_window(size(px(840.), px(540.)), |w, cx| {
        let editor = cx.new(|cx| {
            let mut view = EditorView::new(doc, &typeditor_theme::tokens::Theme::default(), w, cx);
            result = Some(exercise(&mut view, w, cx, n));
            view
        });
        gpui_component::Root::new(editor, w, cx)
    });
    result.expect("test window")
}

#[test]
fn wrapped_paragraph_smoke() {
    assert!(run(&paragraph(10), 2).0 < 0.5);
}

/// One long paragraph occupies a single treap node regardless of byte size.
/// Also vary measured node count, so a linear walk cannot hide behind that.
fn check_edit_scaling() {
    for exponent in [8, 12, 16] {
        let n = 1usize << exponent;
        let old = Rope::from("段\n".repeat(n).as_str());
        let mut tree = RowTree::default();
        tree.reset(&old, 22.);
        for line in 0..n {
            tree.measure(
                &old,
                line,
                Metrics {
                    lines: 1,
                    bytes: 4,
                    rows: 2,
                    height: 44.,
                    width: 600.,
                },
            );
        }
        let mut peak = 0;
        for i in 1..=120 {
            let at = (i * 7919 % n) * 4;
            let mut new = old.clone();
            new.try_insert(at, "新").expect("source boundary");
            tree.split_visits = 0;
            tree.edit(&old, at..at, &new);
            peak = peak.max(tree.split_visits);
            tree.edit(&new, at..at + 3, &old);
        }
        assert_eq!(tree.resets, 1);
        assert_eq!(tree.total().bytes, old.len());
        assert!(
            peak <= exponent * 8,
            "{n} measured rows, {peak} split visits"
        );
        println!("measured lines={n} peak split visits={peak}");
        assert!(percentiles("RowTree.edit", &mut tree.edits) < Duration::from_millis(1));
    }
}

#[test]
#[ignore = "release foreground latency suite"]
fn stress() {
    check_edit_scaling();
    let mut worst = Duration::ZERO;
    let mut drift = 0f64;
    for kib in [10, 100, 512, 1024, 0] {
        let text = if kib == 0 {
            [
                paragraph(10),
                paragraph(100),
                paragraph(512),
                paragraph(100),
                paragraph(10),
            ]
            .join("\n\n")
        } else {
            paragraph(kib)
        };
        let (delta, p99) = run(&text, 240);
        worst = worst.max(p99);
        drift = drift.max(delta);
    }
    assert!(drift < 0.5, "scroll drift {drift}");
    assert!(worst.as_secs_f64() <= 0.0035, "foreground P99 {worst:?}");
}
