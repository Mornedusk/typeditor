use super::*;
use crate::view::{projection::Ink, tests::mounted};

fn hint(at: usize) -> Hint {
    Hint {
        at,
        label: "red:".into(),
        kind: LspInlayKind::Parameter,
    }
}

#[test]
fn one_eager_fetch_covers_every_scroll_and_an_edit_keeps_shifted_ink() {
    let line = "#rgb(1, 2, 3)\n";
    let text = line.repeat(3999);
    let (app, mut visual, editor) = mounted(&text);
    let mut fetch = Fetch::default();
    let mut requests = Vec::new();
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            let request = fetch.plan(&v.committed, v.rev, 0..20, None).expect("open");
            assert_eq!(request, (0..text.len(), Duration::ZERO));
            requests.push(request.clone());
            // Scroll before the server replies. Do not replace the open request.
            assert!(fetch.plan(&v.committed, v.rev, 2000..2020, None).is_none());
            let all = (0..3999).map(|i| hint(i * line.len() + 5)).collect();
            assert!(v.analysis.merge_hints(request.0, all));
            v.projection.replacements_changed();
            let mut p = std::mem::take(&mut v.projection);
            for row in [0, 1, 250, 2300, 3998, 1400, 0] {
                p.seek_line(&v.committed, row);
                // Check the very first layout, before analysis can issue any RPC.
                let visible = p.layout(
                    v,
                    v.ide.bounds.unwrap(),
                    p.minimap_font().cloned().unwrap(),
                    w,
                );
                let anchor = row * line.len() + 5;
                assert!(
                    p.rows()
                        .flat_map(|(r, _)| &r.pieces)
                        .any(|piece| piece.source.start == anchor
                            && matches!(piece.ink, Ink::Hint(..))),
                    "row {row}"
                );
                assert_eq!(v.analysis.hints.len(), 3999);
                let lines = v.committed.offset_to_point(visible.start).row
                    ..v.committed.offset_to_point(visible.end).row + 1;
                requests.extend(fetch.plan(
                    &v.committed,
                    v.rev,
                    lines,
                    v.analysis.covered.as_ref(),
                ));
            }
            assert_eq!(requests.len(), 1);
            v.projection = p;
            let before = v.analysis.hints.as_ptr();
            assert!(v.insert_text(Some(2..2), "字", w, cx));
            assert_eq!(v.analysis.hints.as_ptr(), before);
            assert_eq!(v.analysis.hints.len(), 3999);
            assert_eq!(v.analysis.hints[0], hint(8));
            assert_eq!(v.analysis.covered, Some(0..text.len() + 3));
            for row in [0, 12, 40, 250, 0] {
                requests.extend(fetch.plan(
                    &v.committed,
                    v.rev,
                    row..row + 20,
                    v.analysis.covered.as_ref(),
                ));
            }
            assert_eq!(requests.len(), 2);
            assert_eq!(requests[1], (0..text.len() + 3, Duration::from_millis(180)));
            v.analysis.incomplete.push(0..10);
            assert!(v.analysis.merge_hints(0..text.len() + 3, vec![]));
            assert_eq!(v.analysis.hints, [hint(8)]);
        })
    });
    visual.run_until_parked();
    app.read(|cx| assert_eq!(editor.read(cx).analysis.hints, [hint(8)]));
}

#[test]
fn large_windows_overscan_and_splice_without_losing_neighbors() {
    let text = Rope::from("中\n".repeat(5000));
    let mut fetch = Fetch::default();
    let mut state = analysis::State::default();
    let rev = FileRev(1);
    let plan = |fetch: &mut Fetch, state: &analysis::State, lines| {
        fetch.plan(&text, rev, lines, state.covered.as_ref())
    };
    let (first, delay) = plan(&mut fetch, &state, 0..20).expect("initial window");
    assert_eq!(first, 0..600 * 4);
    assert!(delay.is_zero());
    assert!(plan(&mut fetch, &state, 430..450).is_none());
    state.merge_hints(first, vec![hint(0), hint(200 * 4), hint(600 * 4)]);
    fetch.current_coverage = true;
    let (second, delay) = plan(&mut fetch, &state, 630..650).expect("next window");
    assert_eq!(second, 200 * 4..1200 * 4);
    assert!(delay.is_zero());
    assert!(plan(&mut fetch, &state, 801..821).is_none());
    state.merge_hints(second, vec![hint(800 * 4), hint(1200 * 4)]);
    assert_eq!(state.covered, Some(0..1200 * 4));
    assert!(plan(&mut fetch, &state, 0..20).is_none());
    assert!(plan(&mut fetch, &state, 1031..1051).is_some());
    let (last, _) = plan(&mut fetch, &state, 4980..5001).expect("distant window");
    assert_eq!(last, 4400 * 4..text.len());
    state.merge_hints(last, vec![hint(4900 * 4)]);
    assert_eq!(
        state.hints,
        [hint(0), hint(800 * 4), hint(1200 * 4), hint(4900 * 4)]
    );
    state.merge_hints(800 * 4..1200 * 4, vec![hint(900 * 4)]);
    assert_eq!(state.hints, [hint(0), hint(900 * 4), hint(4900 * 4)]);
}

#[test]
fn byte_cutoff_and_cap_keep_the_newly_requested_end() {
    assert!(whole(&Rope::from("x".repeat(256 * 1024))));
    assert!(!whole(&Rope::from("x".repeat(256 * 1024 + 1))));
    assert!(!whole(&Rope::from("\n".repeat(4000))));
    let mut state = analysis::State::default();
    state.merge_hints(0..LIMIT, (0..LIMIT).map(hint).collect());
    state.merge_hints(LIMIT..LIMIT + 10, vec![hint(LIMIT + 2)]);
    assert_eq!(state.hints.len(), LIMIT);
    assert_eq!(state.hints.last(), Some(&hint(LIMIT + 2)));
    state.merge_hints(0..1, vec![hint(0), hint(1)]);
    assert_eq!(state.hints.len(), LIMIT);
    assert_eq!(state.hints.first(), Some(&hint(0)));
    assert!(state.hints.is_sorted_by_key(|h| h.at));
}
