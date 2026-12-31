use super::*;

fn setup(value: &str) -> (Rope, syntax::Parser, SyntaxColorTokens) {
    let source = Source::detached(value);
    let text = Rope::from(value);
    let mut parser = syntax::Parser::seeded(Some(source.clone()));
    parser.analyze(
        source.id(),
        text.clone(),
        syntax::Request {
            rev: FileRev(1),
            visible: Vec::new(),
            cursor: 0,
        },
        Default::default(),
    );
    (
        text,
        parser,
        *typeditor_theme::tokens::Theme::default().syntax(),
    )
}

fn show(cache: &mut Cache, lines: Range<usize>) {
    if cache.columns == 0 {
        cache.columns = 56;
    }
    let lines_end = lines.end;
    cache.layout.first = lines.start;
    cache.layout.window = lines.start as f64..lines.end as f64;
    cache.layout.rows = lines
        .map(|line| Row {
            line,
            start: 0,
            end: usize::MAX,
        })
        .collect();
    cache.neighborhood = cache.neighborhood(lines_end);
}

#[test]
fn layout_reuses_warm_rows_and_invalidates_each_projection_input() {
    let (_, mut visual, editor) = crate::view::tests::mounted(&"abc\n".repeat(2000));
    visual.update(|_, cx| {
        editor.update(cx, |view, _| {
            let mut layout = Layout::default();
            let mut frame = view.chrome.map.frame;
            let p = &mut view.projection;
            let text = &view.committed;
            let height = f32::from(p.viewport.size.height);
            assert!(layout.update(p, text, height, frame));
            assert!(!layout.rows.is_empty());
            assert!(!layout.update(p, text, height, frame));
            let initial = layout.window.clone();
            p.scroll(0., 0.5);
            assert!(layout.update(p, text, height, frame));
            assert_ne!(layout.window, initial);
            let height = height - 1.;
            assert!(layout.update(p, text, height, frame));
            frame.scale += 0.25;
            assert!(layout.update(p, text, height, frame));
            frame.rev.0 += 1;
            assert!(layout.update(p, text, height, frame));
            frame.columns += 1;
            assert!(layout.update(p, text, height, frame));
            assert!(!layout.update(p, text, height, frame));
            layout.invalidate();
            assert!(layout.update(p, text, height, frame));
            layout.rows.clear();
            assert!(layout.update(p, text, height, frame));
        });
    });
}

#[test]
fn exchanging_equal_sized_folds_invalidates_an_otherwise_identical_layout() {
    let source = format!(
        "{}= First\ninside\n= Other\ninside\n= Last\n",
        "abc\n".repeat(80)
    );
    let (app, mut visual, editor) = crate::view::tests::mounted(&source);
    let mut fold = |line| {
        visual.update(|_, cx| {
            editor.update(cx, |view, cx| {
                if line == 82 {
                    assert!(view.set_folded(80, false, cx));
                }
                assert!(view.set_folded(line, true, cx));
            });
        });
        visual.run_until_parked();
        app.read(|cx| {
            let view = editor.read(cx);
            let rows = &view.chrome.map.layout.rows;
            assert!(!rows.iter().any(|row| row.line == line + 1));
            let other = if line == 80 { 83 } else { 81 };
            assert!(rows.iter().any(|row| row.line == other));
            (
                view.projection.minimap_rows(),
                view.projection.scroll_metrics(),
            )
        })
    };
    assert_eq!(fold(80), fold(82));
}

#[test]
fn six_cold_chunks_upload_two_per_frame_then_stop_requesting_frames() {
    use std::rc::Rc;

    struct Strip(Rc<Cache>);
    impl Render for Strip {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let cache = self.0.clone();
            gpui::canvas(
                |_, _, _| (),
                move |bounds, _, window, _| cache.paint(bounds, window),
            )
            .size_full()
        }
    }

    let mut app = gpui::TestAppContext::single();
    let rows = 6 * CHUNK;
    let (text, parser, colors) = setup(&"abc\n".repeat(rows));
    let mut cache = Cache::default();
    show(&mut cache, 0..rows);
    let window = app.open_window(
        size(px(cache.width()), px((rows * PITCH) as f32)),
        |window, cx| {
            let strip = cache
                .request(window.scale_factor(), colors, 2)
                .unwrap()
                .render(&text, &parser);
            cache.install(strip, cx);
            Strip(Rc::new(cache))
        },
    );
    let root = window.root(&mut app).unwrap();
    let cache = app.read(|cx| root.read(cx).0.clone());
    let mut visual = gpui::VisualTestContext::from_window(*window, &app);
    for count in [2, 4, 6] {
        visual.run_until_parked();
        visual.update(|window, cx| {
            let drawn = cache.paint_id.get();
            for (index, (first, _)) in cache.required().enumerate() {
                let chunk = &cache.chunks[&first];
                assert_eq!(
                    window.has_image_atlas_entry(&chunk.image),
                    index < count,
                    "paint {drawn}, chunk {index}"
                );
                assert_eq!(chunk.last_paint.get() == drawn, index < count);
            }
            assert_eq!(window.simulate_next_frame(cx) > 0, count < 6);
        });
    }
}

#[test]
fn e3_graphemes_use_display_columns_for_marks_emoji_and_tabs() {
    let mut ranges = Vec::new();
    render::cells(
        "\u{301}a\u{301}中👩🏽‍💻🇨🇳❤️\tＢ\u{200b}X",
        4,
        56,
        |x, w, _, _| ranges.push((x, w)),
    );
    assert_eq!(
        ranges,
        [(0, 1), (1, 2), (3, 2), (5, 2), (7, 2), (12, 2), (14, 1)]
    );
    let mut count = 0;
    render::cells(&"一".repeat(10000), 2, 56, |_, _, _, _| count += 1);
    assert_eq!(count, 28);
    let mut count = 0;
    render::cells(&"A".repeat(100), 2, 56, |_, _, _, _| count += 1);
    assert_eq!(count, 56);
}

#[test]
fn overview_follows_measured_columns_without_crowding_the_editor() {
    let budget = |pane, advance| columns(pane, pane - 84., advance, MaxWidth::default());
    assert_eq!(budget(519., 9.), 0);
    assert_eq!(budget(520., 20.), 32);
    assert_eq!(budget(672., 9.), 56);
    assert!(budget(850., 9.) > budget(672., 9.));
    assert!(budget(850., 16.) < budget(850., 9.));
    for pane in 520..=1800 {
        let pane = pane as f32;
        let w = width(budget(pane, 6.));
        assert!((48. ..=(pane * 0.14).min(88.)).contains(&w));
    }
}

#[test]
fn changing_max_width_reflows_and_replaces_cached_minimap_tiles() {
    let (app, mut visual, editor) = crate::view::tests::mounted(&"text\n".repeat(80));
    let wide_pane = |v: &EditorView| {
        f32::from(v.rail_width(px(1800.), px(60.), 8.))
            - typeditor_theme::contracts::SCROLLBAR_TRACK_WIDTH
    };
    app.read(|cx| {
        let v = editor.read(cx);
        assert_eq!(wide_pane(v), 87.);
        assert!(v.chrome.map.width() > 48.);
        assert!(!v.chrome.map.chunks.is_empty());
    });
    for (limit, width) in [(8., 48.), (72., 72.), (200., 159.), (f32::NAN, 87.)] {
        visual.update(|_, cx| {
            editor.update(cx, |v, cx| {
                v.set_minimap_max_width(limit, cx);
                assert!(!v.chrome.map.chunks.is_empty());
                assert_eq!(wide_pane(v), width);
            })
        });
        visual.run_until_parked();
        app.read(|cx| {
            let map = &editor.read(cx).chrome.map;
            assert!(map.width() <= width);
            assert!(!map.chunks.is_empty());
            assert!(
                map.chunks
                    .values()
                    .all(|c| c.key.style.columns == map.columns)
            );
        });
    }
}

#[test]
fn same_effective_width_keeps_every_texture_without_rerasterizing() {
    let (app, mut visual, editor) = crate::view::tests::mounted(&"text\n".repeat(300));
    let textures = || {
        app.read(|cx| {
            let map = &editor.read(cx).chrome.map;
            assert_eq!(map.chunks.len(), 5);
            assert!(map.chunks.values().all(|chunk| !chunk.stale));
            (0..5)
                .map(|i| map.chunks[&(i * CHUNK)].image.id)
                .collect::<Vec<_>>()
        })
    };
    let mut change = |limit| {
        visual.update(|_, cx| {
            editor.update(cx, |view, cx| {
                view.set_minimap_max_width(limit, cx);
                assert_eq!(view.chrome.map.chunks.len(), 5);
            });
        });
        visual.run_until_parked();
    };
    change(140.);
    let prior = textures();
    // The mounted pane is 840px wide. Both limits exceed its proportional cap.
    change(128.);
    assert_eq!(textures(), prior);
}

#[test]
fn resized_strip_retains_native_backing_until_new_columns_are_installed() {
    let app = gpui::TestAppContext::single();
    let (text, parser, colors) = setup("abc\ntext\n");
    let mut cache = Cache::default();
    show(&mut cache, 0..text.lines_len());
    for width in [87., 117., 75.] {
        let previous = cache.chunks.get(&0).map(|c| Arc::downgrade(&c.image));
        app.update(|cx| {
            cache.set_geometry(point(px(0.), px(0.)), width);
            let request = cache.request(1., colors, 2).unwrap();
            let style = cache.style.clone().unwrap();
            if let Some(old) = &previous {
                let backing = cache.paintable(0, &style).unwrap();
                assert!(backing.stale);
                assert!(Arc::ptr_eq(&old.upgrade().unwrap(), &backing.image));
                assert!(cache.cached(0, &cache.layout.rows, &style).is_none());
            }
            cache.install(request.render(&text, &parser), cx);
            assert!(previous.as_ref().is_none_or(|old| old.upgrade().is_some()));
            let fresh = cache.cached(0, &cache.layout.rows, &style).unwrap();
            assert_eq!(fresh.image.size(0).width.0, width as i32);
        });
        app.run_until_parked();
        assert!(previous.is_none_or(|old| old.upgrade().is_none()));
    }
}

#[test]
fn ink_boost_keeps_spaces_clear_and_restores_fine_strokes() {
    let ink = &*render::INK;
    assert_eq!((ink[0], ink[255]), (0, 255));
    assert!(ink.windows(2).all(|pair| pair[0] <= pair[1]));
    assert!((200..=205).contains(&ink[102]));
}

#[test]
fn native_cells_share_edges_at_fractional_dpi_and_projected_hits() {
    for (scale, w, h) in [(1., 2, 3), (1.25, 2, 4), (1.5, 2, 5), (2., 3, 6)] {
        let grid = Grid::new(point(px(0.), px(0.)), scale, 0.);
        assert_eq!(
            (grid.cell(0, 0, 1).width, grid.cell(0, 0, 1).height),
            (w, h)
        );
        assert_eq!(grid.width(56), (84. * scale) as usize);
        assert_eq!(
            (0..56).map(|i| grid.cell(0, i, 1).width).sum::<usize>(),
            grid.width(56)
        );
        assert_eq!(grid.cell(0, 0, 2).width, h);
        if scale == 1.25 {
            assert_eq!(grid.cell(0, 1, 1).width, 2);
            assert_eq!(grid.width(56), 105);
        }
    }
    let mut cache = Cache::default();
    show(&mut cache, 0..192);
    cache.layout.window = 3.25..151.25;
    let grid = Grid::new(point(px(3.5), px(11.25)), 1.375, 3.25);
    for row in 4..151 {
        let y = (11.25_f64 * 1.375).round() + (row as f64 * 3. * 1.375).round()
            - (3.25_f64 * 3. * 1.375).round();
        assert_eq!(grid.y(row as f64), y);
        let hit = |delta: f64| {
            cache
                .layout
                .hit(grid, px(((y + delta) / 1.375) as f32))
                .unwrap()
                .line
        };
        assert_eq!(hit(-0.25), row - 1);
        assert_eq!(hit(0.25), row);
    }
}

#[test]
fn loaded_faces_follow_the_user_font_and_ordered_fallbacks() {
    let mut glyphs = Glyphs::default();
    let grid = Grid::new(point(px(0.), px(0.)), 2., 0.);
    let cell = grid.cell(0, 0, 1);
    let mut families = Families {
        primary: "DejaVu Sans Mono".into(),
        fallback: Some(FontFallbacks::from_fonts(vec![
            "Libertinus Serif".to_owned(),
        ])),
    };
    glyphs.select(&families);
    let mono = glyphs
        .mask('M', cell, false)
        .expect("embedded monospace")
        .to_vec();
    families.primary = "typeditor missing font".into();
    glyphs.select(&families);
    let fallback = glyphs
        .mask('M', cell, false)
        .expect("embedded fallback")
        .to_vec();
    assert_ne!(mono, fallback);
    families.primary = "Libertinus Serif".into();
    glyphs.select(&families);
    assert_eq!(fallback, glyphs.mask('M', cell, false).unwrap());
    for scale in [1., 1.25, 1.5, 2.] {
        let wide = Grid::new(point(px(0.), px(0.)), scale, 0.).cell(0, 0, 2);
        let first = glyphs
            .mask('一', wide, false)
            .expect("thin stroke")
            .to_vec();
        let second = glyphs.mask('中', wide, false).expect("CJK fallback");
        assert_eq!(second.len(), wide.width * wide.height);
        let ink = |pixels: &[u8]| pixels.iter().map(|&a| usize::from(a)).sum::<usize>();
        assert!(ink(&first) > 0 && ink(&first) < ink(second));
        let peak = second.iter().copied().max().expect("coverage");
        assert!(second.iter().any(|&a| a > 0 && a < peak));
    }
}

#[test]
fn real_contours_preserve_gray_coverage_spacing_and_token_alpha() {
    let (text, parser, colors) = setup("  A A\n= A\n\t// A\n#let a = 1\na\na\u{301}\n");
    let mut cache = Cache::default();
    show(&mut cache, 0..text.lines_len());
    let result = cache.request(2., colors, 2).unwrap().render(&text, &parser);
    let image = &result.0[0].image;
    let data = image.as_bytes(0).unwrap();
    let pixels = |line: usize, column: usize| {
        let mut out = Vec::new();
        for y in line * 6..line * 6 + 6 {
            for x in column * 3..column * 3 + 3 {
                let i = (y * 168 + x) * 4;
                out.push((
                    u32::from_le_bytes([data[i], data[i + 1], data[i + 2], 0]),
                    data[i + 3],
                ));
            }
        }
        out
    };
    for (line, col) in [(0, 0), (0, 1), (0, 3), (2, 0), (2, 1)] {
        assert!(pixels(line, col).iter().all(|p| p.1 == 0));
    }
    let plain = pixels(0, 2);
    assert_eq!(plain, pixels(0, 4));
    let heading = pixels(1, 2);
    let comment = pixels(2, 5);
    assert!(heading.iter().any(|p| p.1 > 0 && p.1 < 255));
    for (((text_rgb, text_a), (heading_rgb, alpha)), (comment_rgb, comment_a)) in
        plain.into_iter().zip(heading).zip(comment)
    {
        if alpha > 0 {
            assert_eq!(
                (text_rgb, heading_rgb, comment_rgb),
                (colors.text, colors.heading, colors.comment)
            );
        }
        assert_eq!(text_a, (f32::from(alpha) * 0.78).round() as u8);
        assert_eq!(comment_a, (f32::from(alpha) * 0.92).round() as u8);
    }
    assert!(
        pixels(3, 1)
            .iter()
            .any(|p| p.0 == colors.keyword && p.1 > 0)
    );
    assert!(pixels(3, 9).iter().any(|p| p.0 == colors.number && p.1 > 0));
    assert_ne!(pixels(4, 0), pixels(5, 0));
}

#[test]
fn tiles_survive_unrelated_edits_and_reject_obsolete_dpi_fonts_and_projection() {
    let app = gpui::TestAppContext::single();
    let (text, parser, colors) = setup(&"abc\n".repeat(1300));
    app.update(|cx| {
        let mut cache = Cache::default();
        show(&mut cache, 0..256);
        let result = cache
            .request(1.25, colors, 2)
            .unwrap()
            .render(&text, &parser);
        assert_eq!(result.0.len(), 4);
        for chunk in &result.0 {
            assert_eq!(chunk.image.as_bytes(0).unwrap().len(), 105 * 240 * 4);
        }
        let keep = result.0[0].image.clone();
        cache.install(result, cx);
        assert!(cache.request(1.25, colors, 2).is_none());
        cache.layout.window = 0.125..210.125;
        assert!(cache.request(1.25, colors, 2).is_none());
        let byte = text.line_start_offset(110);
        let mut changed = text.clone();
        changed.replace(byte..byte + 1, "x");
        cache.edit(&text, byte..byte + 1, &changed);
        let mut req = cache.request(1.25, colors, 2).unwrap();
        assert_eq!(req.jobs.iter().filter(|j| !j.cached).count(), 1);
        req.invalidate(&(127..129));
        let result = req.render(&text, &parser);
        assert_eq!(result.0.len(), 2);
        cache.install(result, cx);
        assert!(cache.chunks.values().any(|c| Arc::ptr_eq(&keep, &c.image)));
        cache.layout.rows[65].line = 66;
        let req = cache.request(1.25, colors, 2).unwrap();
        assert_eq!(req.jobs.iter().filter(|j| !j.cached).count(), 1);
        let late = req.render(&text, &parser);
        let req = cache.request(2., colors, 2).unwrap();
        assert!(req.jobs.iter().all(|j| !j.cached));
        cache.install(late, cx);
        assert!(cache.request(2., colors, 2).is_some());
        cache.install(req.render(&text, &parser), cx);
        cache.columns = 72;
        let wider = cache.request(2., colors, 2).unwrap();
        assert!(wider.jobs.iter().all(|j| !j.cached));
        let wider = wider.render(&text, &parser);
        assert_eq!(wider.0[0].image.as_bytes(0).unwrap().len(), 216 * 384 * 4);
        cache.install(wider, cx);
        assert!(cache.request(2., colors, 2).is_none());
        cache.families.primary = "Libertinus Serif".into();
        let req = cache.request(2., colors, 2).unwrap();
        assert!(req.jobs.iter().all(|j| !j.cached));
        cache.install(req.render(&text, &parser), cx);
        for base in [256, 512, 768] {
            show(&mut cache, base..base + 256);
            cache.neighborhood = cache.neighborhood(text.lines_len());
            cache.trim(cx);
            let next = cache.request(2., colors, 2).unwrap().render(&text, &parser);
            cache.install(next, cx);
            assert!(cache.chunks.len() <= 4 + OVERSCAN);
            assert!(cache.request(2., colors, 2).is_none());
        }
        show(&mut cache, 0..640);
        cache.neighborhood = cache.neighborhood(text.lines_len());
        cache.trim(cx);
        let update = cache.request(2., colors, 2).unwrap().render(&text, &parser);
        assert!(update.0.iter().any(|chunk| chunk.key.first == CHUNK));
        cache.install(update, cx);
        assert!(cache.request(2., colors, 2).is_none());
        cache.reset(cx);
        assert!(cache.chunks.is_empty());
    });
}

#[test]
fn edited_strip_remains_paintable_until_replacement_and_releases_the_old_image() {
    let app = gpui::TestAppContext::single();
    let (old, parser, colors) = setup("abc\ntext\n");
    let (next, changed, _) = setup("xyz\ntext\n");
    let mut cache = Cache::default();
    show(&mut cache, 0..old.lines_len());
    let retired = app.update(|cx| {
        let first = cache.request(1., colors, 2).unwrap().render(&old, &parser);
        let retired = Arc::downgrade(&first.0[0].image);
        cache.install(first, cx);
        let style = cache.style.clone().unwrap();
        let id = cache.paintable(0, &style).unwrap().image.id;
        cache.edit(&old, 0..3, &next);
        cache.invalidate(&(0..2));
        let pending = cache
            .request(1., colors, 2)
            .unwrap()
            .render(&next, &changed);
        let stale = cache.paintable(0, &style).unwrap();
        assert!(stale.stale);
        assert_eq!(stale.image.id, id);
        assert!(cache.cached(0, &cache.layout.rows, &style).is_none());
        cache.install(pending, cx);
        assert!(retired.upgrade().is_some());
        let fresh = cache.cached(0, &cache.layout.rows, &style).unwrap();
        assert_ne!(fresh.image.id, id);
        assert!(!fresh.stale);
        cache.layout.rows[0].end = 1;
        assert!(cache.cached(0, &cache.layout.rows, &style).is_none());
        assert!(cache.paintable(0, &style).is_some());
        retired
    });
    app.run_until_parked();
    assert!(retired.upgrade().is_none());
}

#[test]
fn reopening_with_identical_style_rejects_the_previous_worker_result() {
    let app = gpui::TestAppContext::single();
    let (text, parser, colors) = setup(&"abc\n".repeat(256));
    app.update(|cx| {
        let mut cache = Cache::default();
        show(&mut cache, 0..128);
        let late = cache.request(1., colors, 2).unwrap().render(&text, &parser);
        cache.reset(cx);
        show(&mut cache, 0..128);
        let current = cache.request(1., colors, 2).unwrap();
        cache.install(late, cx);
        assert!(cache.chunks.is_empty());
        cache.install(current.render(&text, &parser), cx);
        assert!(cache.covered());
    });
}

#[test]
fn late_offscreen_tiles_are_rejected_but_keep_document_phase() {
    let app = gpui::TestAppContext::single();
    let (text, parser, colors) = setup(&"abc\n".repeat(1024));
    let mut cache = Cache::default();
    show(&mut cache, 0..128);
    cache.set_geometry(point(px(0.), px(5.3)), 84.);
    let first = cache
        .request(1.375, colors, 2)
        .unwrap()
        .render(&text, &parser);
    let original = first.0[0].image.id;
    show(&mut cache, 768..896);
    cache.layout.window = 770.65..880.65;
    let later = cache
        .request(1.375, colors, 2)
        .unwrap()
        .render(&text, &parser);
    assert_eq!(first.0[0].key.phase, cache.grid.phase(0));
    app.update(|cx| {
        cache.install(first, cx);
        cache.install(later, cx);
        assert_eq!(cache.chunks.len(), 2);
        assert!(
            cache
                .chunks
                .values()
                .all(|chunk| chunk.image.id != original)
        );
        show(&mut cache, 0..128);
        assert!(cache.request(1.375, colors, 2).is_some());
    });
}

#[test]
fn large_jump_keeps_the_outgoing_strip_until_replacement_and_resize_trims_hits() {
    let app = gpui::TestAppContext::single();
    let (text, parser, colors) = setup(&"abc\n".repeat(2000));
    app.update(|cx| {
        let mut cache = Cache::default();
        show(&mut cache, 0..640);
        let first = cache.request(1., colors, 2).unwrap().render(&text, &parser);
        cache.install(first, cx);
        show(&mut cache, 0..128);
        cache.neighborhood = cache.neighborhood(text.lines_len());
        cache.trim(cx);
        assert!(cache.request(1., colors, 2).is_none());
        assert_eq!(cache.chunks.len(), 2 + OVERSCAN);
        cache.retain_backing();
        show(&mut cache, 1024..1152);
        cache.trim(cx);
        let next = cache.request(1., colors, 2).unwrap();
        let old = cache.backing.as_ref().unwrap();
        assert!(
            old.rows
                .clone()
                .step_by(old.stride)
                .all(|row| cache.chunks.contains_key(&row))
        );
        cache.install(next.render(&text, &parser), cx);
        assert!(cache.backing.is_none());
        assert!(cache.covered());
        assert!(!cache.chunks.contains_key(&0));
    });
}

#[test]
fn tall_viewports_group_strips_instead_of_clipping_visible_rows() {
    let mut cache = Cache::default();
    for n in [1472, 1473, 1536, 4096, 8192] {
        show(&mut cache, 0..n);
        let visible = cache.required().count();
        assert!(visible <= MAX_CHUNKS);
        assert_eq!(
            cache.required().map(|(_, rows)| rows.len()).sum::<usize>(),
            n
        );
        assert!(cache.neighborhood(20_000).len() / cache.layout.stride() <= MAX_CHUNKS);
    }
}

#[test]
fn twenty_thousand_lines_keep_only_the_visible_strip_and_four_neighbors() {
    let source = "Scientific paper text\n".repeat(20_000);
    let (app, mut visual, editor) = crate::view::tests::mounted(&source);
    for line in [0, 64, 10_000, 19_990, 25, 550, 970, 0] {
        visual.update(|_, cx| {
            editor.update(cx, |view, cx| {
                view.projection
                    .reveal(view.committed.line_start_offset(line), true);
                cx.notify();
            });
        });
        visual.run_until_parked();
        app.read(|cx| {
            let cache = &editor.read(cx).chrome.map;
            let visible = cache.required().count();
            assert!(cache.layout.window.contains(&(line as f64)));
            assert_eq!(cache.chunks.len(), visible + OVERSCAN);
            assert!(cache.chunks.len() <= MAX_CHUNKS);
            assert!(
                cache
                    .chunks
                    .keys()
                    .all(|at| cache.neighborhood.contains(at))
            );
            let style = cache.style.as_ref().unwrap();
            for (first, rows) in cache.required() {
                let chunk = cache
                    .cached(first, rows, style)
                    .expect("fresh visible strip");
                assert!(
                    chunk
                        .image
                        .as_bytes(0)
                        .unwrap()
                        .iter()
                        .any(|value| *value != 0)
                );
            }
        });
    }
}

#[test]
fn tabs_share_glyphs_and_hidden_tab_rejects_late_tiles_until_reactivated() {
    let source = "text\n".repeat(500);
    let (app, mut visual, editor) = crate::view::tests::mounted(&source);
    let (_, parser, _) = setup(&source);
    let images = visual.update(|window, cx| {
        let doc = EditorDocument::from_source(
            "second.typ",
            FileRev(1),
            BuildId::default(),
            Source::detached(source.as_str()),
        );
        let other = cx
            .new(|cx| EditorView::new(doc, &typeditor_theme::tokens::Theme::default(), window, cx));
        let atlas = other.update(cx, |v, _| {
            show(&mut v.chrome.map, 0..64);
            v.chrome
                .map
                .request(1., v.palette.syntax, 2)
                .unwrap()
                .glyphs
        });
        editor.update(cx, |view, cx| {
            let map = &mut view.chrome.map;
            let images = map
                .chunks
                .values()
                .map(|chunk| chunk.image.clone())
                .collect::<Vec<_>>();
            assert!(images.iter().any(|img| window.has_image_atlas_entry(img)));
            map.invalidate(&(0..100));
            let pending = map.request(view.scale, view.palette.syntax, 2).unwrap();
            assert!(Arc::ptr_eq(&atlas, &pending.glyphs));
            view.set_active(false, cx);
            assert!(view.chrome.map.chunks.is_empty());
            view.chrome
                .map
                .install(pending.render(&view.committed, &parser), cx);
            assert!(view.chrome.map.chunks.is_empty());
            images
        })
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        assert!(images.iter().all(|img| !window.has_image_atlas_entry(img)));
        editor.update(cx, |view, cx| {
            assert!(view.chrome.map.chunks.is_empty());
            view.set_active(true, cx);
        });
    });
    visual.run_until_parked();
    app.read(|cx| {
        let cache = &editor.read(cx).chrome.map;
        assert!(!cache.chunks.is_empty());
        for (first, rows) in cache.required() {
            let fresh = cache
                .cached(first, rows, cache.style.as_ref().unwrap())
                .unwrap();
            assert!(images.iter().all(|img| img.id != fresh.image.id));
        }
    });
}
