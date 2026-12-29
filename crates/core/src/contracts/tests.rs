use super::*;

#[test]
fn jump_coordinates_round_trip_in_points_without_dpi_scaling() {
    use typst::introspection::PagedPosition;
    let pos = PagePosition {
        page_1based: 1428,
        x_pt: 12.125,
        y_pt: 456.5,
    };
    let native = PagedPosition::try_from(pos).unwrap();
    assert_eq!(native.page.get(), 1428);
    assert_eq!(PagePosition::try_from(native), Ok(pos));
    assert_eq!(
        PagedPosition::try_from(PagePosition {
            page_1based: 0,
            ..pos
        }),
        Err(PositionError::InvalidPage)
    );
    assert_eq!(
        PagedPosition::try_from(PagePosition {
            x_pt: f64::NAN,
            ..pos
        }),
        Err(PositionError::NonFinite)
    );
    assert_eq!(SyncLockState::default(), SyncLockState::Following);
}

fn page(height_pt: f64) -> PageMeta {
    PageMeta {
        width_pt: 595.0,
        height_pt,
        structural_hash: 0,
    }
}

#[test]
fn generations_sort_within_epochs() {
    assert!(BuildId::new(2, 0) > BuildId::new(1, u64::MAX));
    assert!(BuildId::new(1, 100) > BuildId::new(1, 99));
    assert_eq!(
        serde_json::to_value(BuildId::new(3, 42)).unwrap(),
        serde_json::json!({"project_epoch":3,"gen":42})
    );
}

#[test]
fn prefix_sum_and_half_open_boundaries() {
    let index = PageIndex::new([page(100.5), page(0.0), page(31.25)]).unwrap();
    assert_eq!(&*index.heights_prefix, &[0., 100.5, 100.5, 131.75]);
    assert_eq!(index.total_height_pt(), 131.75);
    assert_eq!(index.page_at_y(0.), Some(0));
    assert_eq!(index.page_at_y(100.5), Some(2));
    assert_eq!(index.page_at_y(131.75), None);
    assert_eq!(index.visible_range(-5., 100.5), 0..1);
    assert_eq!(index.visible_range(100.5, 200.), 2..3);
    assert!(index.visible_range(0., 0.).is_empty());
    assert!(index.visible_range(132., 200.).is_empty());
    assert!(index.visible_range(-10., -1.).is_empty());
}

#[test]
fn mixed_book_matches_linear_reference() {
    let pages: Vec<_> = (0..3000)
        .map(|i| PageMeta {
            width_pt: if i % 30 == 29 { 842. } else { 595. },
            height_pt: 400. + ((i * 173) % 3600) as f64 / 8.,
            structural_hash: i,
        })
        .collect();
    let index = PageIndex::new(&pages).unwrap();
    assert_eq!(index.max_width_pt, 842.);
    assert_eq!(index.heights_prefix.len(), 3001);
    let mut offset = 0.;
    for (i, p) in pages.iter().enumerate() {
        assert_eq!(index.page(i), Some(*p));
        assert_eq!(index.page_at_y(offset), Some(i));
        assert_eq!(index.page_at_y(offset + p.height_pt - 0.01), Some(i));
        let start = offset - 53.125;
        let end = start + 1190.5;
        let mut y = 0.;
        let expected = pages.iter().enumerate().filter_map(|(j, q)| {
            let top = y;
            y += q.height_pt;
            (y > start && top < end).then_some(j)
        });
        assert!(index.visible_range(start, end).eq(expected));
        offset += p.height_pt;
    }
    assert_eq!(index.page_at_y(offset), None);
    assert_eq!(index.page(3000), None);
    assert_eq!(index.total_height_pt(), offset);
}

#[test]
fn empty_and_degenerate_documents() {
    for index in [
        PageIndex::default(),
        PageIndex::new([]).unwrap(),
        PageIndex::new([page(0.)]).unwrap(),
    ] {
        assert_eq!(index.total_height_pt(), 0.);
        assert!(index.visible_range(-1., 1.).is_empty());
        for y in [0., -1., f64::INFINITY, f64::NAN] {
            assert_eq!(index.page_at_y(y), None);
        }
    }
}

#[test]
fn invalid_geometry_never_enters_search_index() {
    for value in [-1., f64::NAN, f64::INFINITY] {
        assert!(PageIndex::new([page(value)]).is_err());
        assert!(
            PageIndex::new([PageMeta {
                width_pt: value,
                ..page(1.)
            }])
            .is_err()
        );
    }
    assert!(PageIndex::new([page(f64::MAX), page(f64::MAX)]).is_err());
    assert!(PageIndex::new([page(f64::MAX), page(1.)]).is_err());
}

#[test]
fn physical_page_range_parsing_and_revalidation() {
    let range = PageRangeSpec::parse(" 1428 - 3000 ", 3000).unwrap();
    assert_eq!(range.resolve(3000), Ok(1428..=3000));
    assert!(range.resolve(2999).is_err());
    assert_eq!(PageRangeSpec::parse("7", 7).unwrap().resolve(7), Ok(7..=7));
    assert_eq!(PageRangeSpec::All.resolve(3), Ok(1..=3));
    assert_eq!(PageRangeSpec::Current(3).resolve(3), Ok(3..=3));
    assert!(PageRangeSpec::Current(0).resolve(3).is_err());
    assert!(PageRangeSpec::All.resolve(0).is_err());
}

#[test]
fn invalid_page_ranges_fail_closed() {
    for s in [
        "",
        " ",
        "0",
        "0-1",
        "1-0",
        "3-2",
        "+3",
        "-2",
        "1-",
        "1-2-3",
        "1,3",
        "1.5",
        "4294967296",
        "3001",
    ] {
        assert!(PageRangeSpec::parse(s, 3000).is_err(), "{s}");
    }
}

#[test]
fn utf8_edit_requires_current_revision_and_boundaries() {
    let mut edit = EditTxn {
        id: typst_syntax::Source::detached("").id(),
        base_rev: FileRev(9),
        new_rev: FileRev(10),
        range_utf8: 1..4,
        inserted: "新".into(),
        rope_snapshot: None,
    };
    assert_eq!(edit.validate(FileRev(9), "a字🙂"), Ok(()));
    assert_eq!(
        edit.validate(FileRev(8), "a字🙂"),
        Err(EditError::RevisionGap)
    );
    edit.range_utf8 = 1..6;
    assert_eq!(
        edit.validate(FileRev(9), "a字🙂"),
        Err(EditError::InvalidRange)
    );
    edit.new_rev = FileRev(9);
    assert_eq!(
        edit.validate(FileRev(9), "a字🙂"),
        Err(EditError::NonIncreasing)
    );
}

#[test]
fn service_boundaries_are_object_safe_and_thread_safe() {
    fn shared<T: ?Sized + Send + Sync>() {}
    shared::<dyn WorldProvider>();
    shared::<dyn CompilerService>();
    shared::<dyn IdeService>();
    shared::<BuildPublication>();
    shared::<IdeLease>();
    shared::<EditTxn>();
}
