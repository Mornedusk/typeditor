use super::*;
use std::prelude::v1::test;

const DATA: &str = "
@article{z, title={中文 Alpha}, author={Zhou}, year={2024}, keywords={study; 搜索}}
@book{b, title={beta}, author={Bauer}, year={2022}, keywords={study}}
@article{a, title={alpha}, author={Adams}, year={2023}, keywords={other}}
@book{p, title={Zebra}, author={Zed}, year={1995}}
@article{c, title={Charter}, author={Clark}, year={2023}}
";

#[test]
fn source_indices_follow_filters_and_all_sort_orders_with_pins_first() {
    let doc = typeditor_core::bib::parse_bibtex(DATA);
    let counts = HashMap::from([
        ("z".to_owned(), 2),
        ("a".to_owned(), 4),
        ("b".to_owned(), 2),
    ]);
    let pinned = HashSet::from(["p".to_owned()]);
    let project =
        |filter: &Filter, sort| Projection::build(&doc.entries, &pinned, &counts, filter, sort);
    let all = Filter::default();
    for (sort, expected) in [
        (BibSort::Source, [3, 0, 1, 2, 4]),
        (BibSort::Year, [3, 0, 2, 4, 1]),
        (BibSort::Author, [3, 2, 1, 4, 0]),
        (BibSort::Title, [3, 2, 1, 4, 0]),
        (BibSort::Citations, [3, 2, 0, 1, 4]),
    ] {
        assert_eq!(project(&all, sort).indices, expected);
    }
    let mut filter = Filter {
        query: "中文 ALPHA 搜索".into(),
        status: Status::Cited,
        kind: Some("article".into()),
        tag: Some("study".into()),
    };
    assert!(filter.active());
    assert_eq!(project(&filter, BibSort::Source).indices, [0]);
    filter.tag = Some("stud".into());
    assert!(project(&filter, BibSort::Source).indices.is_empty());
    filter.tag = Some("study".into());
    filter.kind = Some("book".into());
    assert!(project(&filter, BibSort::Source).indices.is_empty());
    filter = Filter {
        status: Status::Uncited,
        ..Filter::default()
    };
    assert_eq!(project(&filter, BibSort::Source).indices, [3, 4]);
    assert_eq!(project(&all, BibSort::Source).kinds, ["article", "book"]);
    assert!(
        !Filter {
            query: "　 \t".into(),
            ..Filter::default()
        }
        .active()
    );
}

#[test]
fn reorder_requires_live_owner_revision_and_a_different_slot_in_the_same_group() {
    let scope = DragScope {
        owner: EntityId::from(4),
        stamp: (5, FileRev(6)),
    };
    let key = DragKey {
        scope,
        slot: 1,
        index: 3,
    };
    let order = Projection {
        indices: vec![1, 3, 0, 2, 4],
        pinned_len: 2,
        ..Projection::default()
    };
    assert_eq!(key.reorder(scope, true, &order, Some(0)), Some((3, 1)));
    assert_eq!(key.reorder(scope, true, &order, Some(1)), None);
    assert_eq!(key.reorder(scope, true, &order, Some(2)), None);
    assert_eq!(key.reorder(scope, true, &order, Some(5)), None);
    assert_eq!(key.reorder(scope, true, &order, None), None);
    assert_eq!(key.reorder(scope, false, &order, Some(0)), None);
    for stale in [
        DragScope {
            owner: EntityId::from(9),
            ..scope
        },
        DragScope {
            stamp: (5, FileRev(7)),
            ..scope
        },
        DragScope {
            stamp: (6, FileRev(6)),
            ..scope
        },
    ] {
        assert_eq!(key.reorder(stale, true, &order, Some(0)), None);
    }
    let changed = Projection {
        indices: vec![3, 1, 0, 2, 4],
        ..order
    };
    assert_eq!(key.reorder(scope, true, &changed, Some(0)), None);
}

#[test]
fn neighbor_motion_retargets_continuously_and_stops_requesting_frames() {
    assert_eq!(
        (0..5)
            .map(|slot| displacement(slot, 1, 3))
            .collect::<Vec<_>>(),
        [0., 0., -1., -1., 0.]
    );
    assert_eq!(
        (0..5)
            .map(|slot| displacement(slot, 3, 1))
            .collect::<Vec<_>>(),
        [0., 1., 1., 0., 0.]
    );
    let now = Instant::now();
    let frame = |n: u64| now + Duration::from_millis(n * 16);
    let mut slide = Slide::default();
    assert!(slide.sample(frame(0), false, -1.));
    assert!(slide.sample(frame(1), false, -1.));
    let before_retarget = slide.value();
    assert!((-1. ..0.).contains(&before_retarget));
    assert!(slide.sample(frame(1), false, 0.));
    assert_eq!(slide.value(), before_retarget);
    for i in 2..11 {
        assert!(slide.sample(frame(i), false, 0.));
    }
    assert!(!slide.sample(frame(11), false, 0.));
    assert_eq!(slide.value(), 0.);
    assert!(!slide.sample(frame(12), false, 0.));
    assert!(!slide.sample(frame(12), true, 1.));
    assert_eq!(slide.value(), 1.);
    assert!(!slide.sample(frame(12), true, 0.));
}
