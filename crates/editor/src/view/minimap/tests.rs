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
    cache.layout.first = lines.start;
    cache.layout.window = lines.start as f64..lines.end as f64;
    cache.layout.rows = lines
        .map(|line| Row {
            line,
            start: 0,
            end: usize::MAX,
        })
        .collect();
}

#[test]
fn e3_graphemes_use_display_columns_for_marks_emoji_and_tabs() {
    let mut ranges = Vec::new();
    render::cells(
        "\u{301}a\u{301}中👩🏽‍💻🇨🇳❤️\tＢ\u{200b}X",
        4,
        |x, w, _, _| ranges.push((x, w)),
    );
    assert_eq!(
        ranges,
        [(0, 1), (1, 2), (3, 2), (5, 2), (7, 2), (12, 2), (14, 1)]
    );
    let mut count = 0;
    render::cells(&"一".repeat(10000), 2, |_, _, _, _| count += 1);
    assert_eq!(count, 16);
}

#[test]
fn native_cells_share_edges_at_fractional_dpi_and_projected_hits() {
    for (scale, w, h) in [(1., 2, 4), (1.25, 3, 5), (1.5, 3, 6), (2., 4, 8)] {
        let grid = Grid::new(point(px(0.), px(0.)), scale, 0.);
        assert_eq!(
            (grid.cell(0, 0, 1).width, grid.cell(0, 0, 1).height),
            (w, h)
        );
        assert_eq!(grid.width(), (64. * scale) as usize);
        assert_eq!(
            (0..32).map(|i| grid.cell(0, i, 1).width).sum::<usize>(),
            grid.width()
        );
        assert_eq!(grid.cell(0, 1, 2).width, h);
        if scale == 1.25 {
            assert_eq!(grid.cell(0, 1, 1).width, 2);
            assert_eq!(grid.width(), 80);
        }
    }
    let mut cache = Cache::default();
    show(&mut cache, 0..192);
    cache.layout.window = 3.25..151.25;
    let grid = Grid::new(point(px(3.5), px(11.25)), 1.375, 3.25);
    for row in 4..151 {
        let y = ((11.25 + (row as f64 - 3.25) * 4.) * 1.375).round();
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
    // The embedded Typst fonts do not include Han. When the system has
    // CJK faces, ensure the resolved outlines have distinct stroke density.
    let wide = grid.cell(0, 0, 2);
    if let Some(first) = glyphs.mask('一', wide, false).map(<[u8]>::to_vec) {
        let second = glyphs.mask('中', wide, false).expect("CJK fallback");
        assert!(first.iter().any(|&a| a > 0) && second.iter().any(|&a| a > 0));
        assert_ne!(first, second);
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
        for y in line * 8..line * 8 + 8 {
            for x in column * 4..column * 4 + 4 {
                let i = (y * 128 + x) * 4;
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
        assert_eq!(text_a, (f32::from(alpha) * 0.46).round() as u8);
        assert_eq!(comment_a, (f32::from(alpha) * 0.85).round() as u8);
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
            assert_eq!(chunk.image.as_bytes(0).unwrap().len(), 80 * 5 * 64 * 4);
        }
        let keep = result.0[0].image.clone();
        cache.install(result, cx);
        assert!(cache.request(1.25, colors, 2).is_none());
        cache.layout.window = 0.125..210.125;
        assert!(cache.request(1.25, colors, 2).is_none());
        let byte = text.line_start_offset(110);
        let mut changed = text.clone();
        changed.replace(byte..byte + 1, "x");
        cache.edit(&text, byte..byte + 1, &changed, cx);
        let mut req = cache.request(1.25, colors, 2).unwrap();
        assert_eq!(req.jobs.iter().filter(|j| !j.cached).count(), 1);
        req.invalidate(&(127..129));
        let result = req.render(&text, &parser);
        assert_eq!(result.0.len(), 2);
        cache.install(result, cx);
        assert!(cache.chunks.iter().any(|c| Arc::ptr_eq(&keep, &c.image)));
        cache.layout.rows[65].line = 66;
        let req = cache.request(1.25, colors, 2).unwrap();
        assert_eq!(req.jobs.iter().filter(|j| !j.cached).count(), 1);
        let late = req.render(&text, &parser);
        let req = cache.request(2., colors, 2).unwrap();
        assert!(req.jobs.iter().all(|j| !j.cached));
        cache.install(late, cx);
        assert!(cache.request(2., colors, 2).is_some());
        cache.install(req.render(&text, &parser), cx);
        cache.families.primary = "Libertinus Serif".into();
        let req = cache.request(2., colors, 2).unwrap();
        assert!(req.jobs.iter().all(|j| !j.cached));
        cache.install(req.render(&text, &parser), cx);
        for base in [256, 512, 768] {
            show(&mut cache, base..base + 256);
            let next = cache.request(2., colors, 2).unwrap().render(&text, &parser);
            cache.install(next, cx);
            assert!(cache.chunks.len() <= 8);
            assert!(cache.request(2., colors, 2).is_none());
        }
        show(&mut cache, 0..640);
        let tall = cache.request(2., colors, 2).unwrap().render(&text, &parser);
        cache.install(tall, cx);
        assert_eq!(cache.chunks.len(), 10);
        assert!(cache.request(2., colors, 2).is_none());
        cache.reset(cx);
        assert!(cache.chunks.is_empty());
    });
}
