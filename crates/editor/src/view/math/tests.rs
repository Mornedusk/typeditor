use super::*;
use typeditor_core::{
    contracts::{EditTxn, FileId, FileRev, ProjectConfig},
    vfs::Vfs,
};
use typst::World;

fn range(source: &Source, equation: &str) -> Range<usize> {
    let start = source
        .text()
        .find(equation)
        .expect("fixture contains equation");
    start..start + equation.len()
}

fn standalone(
    compiler: &mut Compiler,
    text: &str,
    equation: &str,
) -> Option<Arc<VectorMathDisplayList>> {
    let source = Source::detached(text);
    compiler.compile(crate::view::math::FormulaRequest {
        source: &source,
        range: range(&source, equation),
        display: equation.starts_with("$ "),
        provider: None,
        build: BuildId::default(),
        size: 16.0,
        fg: 0xd8dee9,
        scale: 1.0,
    })
}

#[test]
fn only_fresh_typst_invocations_advance_maintenance() {
    let mut compiler = Compiler::default();
    for n in 1..=65 {
        let eq = format!("$x_{n}$");
        let list = standalone(&mut compiler, &eq, &eq).unwrap();
        assert_eq!(compiler.fresh_compiles, n % 32);
        let hit = standalone(&mut compiler, &eq, &eq).unwrap();
        assert!(Arc::ptr_eq(&list, &hit));
        assert_eq!(compiler.fresh_compiles, n % 32);
    }
    let invalid = "$missingmathidentifier$";
    assert!(standalone(&mut compiler, invalid, invalid).is_none());
    assert_eq!(compiler.fresh_compiles, 2);
}

#[test]
fn equations_inside_template_arguments_and_collections_keep_real_ink() {
    let mut compiler = Compiler::default();
    for text in [
        "#show: tpl.with(abstract: [Results: $E -> H -> W_1$])",
        "#let data = ((\"abstract\": [Results: $E -> H -> W_1$]),)",
        "#set page(header: [Results: $E -> H -> W_1$])",
    ] {
        let list = standalone(&mut compiler, text, "$E -> H -> W_1$").expect(text);
        assert!(list.advance > 0. && list.ascent > 0. && list.images().count() == 1);
    }
}
#[test]
fn inline_probes_display_and_real_ink() {
    let mut compiler = Compiler::default();
    for eq in [
        "$E -> H -> W_1$",
        "$frac(a,b)$",
        "$sqrt(x^2+1)$",
        "$mat(1,2;3,4)$",
        "$ mat(1,2;3,4) $",
        "$ x + y \n = z $",
    ] {
        let list = standalone(&mut compiler, &format!("中文 {eq} prose"), eq).expect(eq);
        assert_eq!(list.display, eq.starts_with("$ "));
        assert!(list.advance > 0.0 && list.ascent + list.descent > 0.0);
        assert!(list.images().count() == 1);
        if eq.starts_with("$E") {
            assert!(
                (list.advance - 73.325 * 4.0 / 3.0).abs() < 0.1,
                "{}",
                list.advance
            );
            assert!(list.descent > 2.0);
        }
    }
}

#[test]
fn editor_style_overrides_literal_document_page_and_text_rules() {
    let mut compiler = Compiler::default();
    let plain = standalone(&mut compiler, "$x$", "$x$").expect("plain");
    for style in [
        r#"#set text(font: "Libertinus Serif", size: 10pt)"#,
        r##"#set text(font: ("Libertinus Serif", "SimSun"), fill: rgb("#324678"), size: 24pt)"##,
    ] {
        let text = format!("#set page(paper: \"a4\", margin: 2cm)\n{style}\n中文 $x$");
        let styled = standalone(&mut compiler, &text, "$x$").expect("literal style");
        assert!(Arc::ptr_eq(&plain, &styled));
    }
    assert!(standalone(&mut compiler, "#set text(size: compute())\n$x$", "$x$").is_some());
}

#[test]
fn standalone_has_no_filesystem_access_and_reads_its_own_bytes() {
    let source = Source::detached("$x$");
    let env = world::Verification::default()
        .freeze(None, BuildId::default(), &source)
        .expect("standalone");
    let world = MicroWorld::new(source.clone(), &env);
    assert_eq!(world.main(), source.id());
    assert_eq!(
        world
            .file(world.main())
            .expect("synthetic bytes")
            .as_slice(),
        b"$x$"
    );
    assert_eq!(
        world.source(world.main()).expect("synthetic source").text(),
        "$x$"
    );
    let other = typst_syntax::RootedPath::new(
        typst_syntax::VirtualRoot::Project,
        typst_syntax::VirtualPath::new("other.typ").expect("valid path"),
    )
    .intern();
    assert!(world.source(other).is_err());
    assert!(world.file(other).is_err());
}

#[test]
fn replay_resolves_dependencies_in_lexical_order_and_omits_siblings() {
    let mut compiler = Compiler::default();
    let text = "#let unused = missing\n#let seed = 123\n#let result = seed\n#[#let seed = 9;]\n#[#let seed = 1; $result + seed$]\n#let result = 89";
    let list = standalone(&mut compiler, text, "$result + seed$").expect("local shadow");
    let literal = standalone(&mut compiler, "$123 + 1$", "$123 + 1$").expect("literal");
    assert!((list.advance - literal.advance).abs() < 0.01);
    let local =
        standalone(&mut compiler, "#{let value = 123; [$value$]}", "$value$").expect("code scope");
    let digits = standalone(&mut compiler, "$123$", "$123$").expect("digits");
    assert!((local.advance - digits.advance).abs() < 0.01);
    let closure = standalone(
        &mut compiler,
        "#let arg = missing\n#let base = 122\n#let inc(arg) = base + arg\n$#inc(1)$",
        "$#inc(1)$",
    )
    .expect("lexical capture");
    assert!((closure.advance - digits.advance).abs() < 0.01);
}

#[test]
fn invalid_dynamic_or_over_budget_inputs_keep_source_then_recover() {
    let mut compiler = Compiler::default();
    for (text, eq) in [
        ("#let f(arg) = [$arg$]", "$arg$"),
        (
            "$#context counter(page).get()$",
            "$#context counter(page).get()$",
        ),
        ("$missing$", "$missing$"),
        ("// $x$", "$x$"),
        ("$x", "$x"),
        ("$x$\n#let later = 1\n", "$x"),
    ] {
        assert!(standalone(&mut compiler, text, eq).is_none(), "{text}");
    }
    let huge = ["$", &"x".repeat(MAX_FORMULA), "$"].concat();
    assert!(standalone(&mut compiler, &huge, &huge).is_none());
    let prefix = format!("#let value = \"{}\"\n$value$", "x".repeat(17000));
    assert!(standalone(&mut compiler, &prefix, "$value$").is_none());
    assert!(standalone(&mut compiler, "#let missing = 12\n$missing$", "$missing$").is_some());
}

#[test]
fn cache_reuses_shifted_formula_and_quantized_size_at_matching_dpi() {
    let mut compiler = Compiler::default();
    let first = standalone(&mut compiler, "$x$", "$x$").expect("first");
    let source = Source::detached("中文 $x$");
    let mut render = |size, color, scale| {
        compiler
            .compile(crate::view::math::FormulaRequest {
                source: &source,
                range: range(&source, "$x$"),
                display: false,
                provider: None,
                build: BuildId::new(0, 3),
                size,
                fg: color,
                scale,
            })
            .expect("compiled")
    };
    assert!(Arc::ptr_eq(&first, &render(16.001, 0xd8dee9, 1.)));
    assert!(!Arc::ptr_eq(&first, &render(16., 0xd8dee9, 2.)));
    assert!(!Arc::ptr_eq(&first, &render(16.0, 0x123456, 1.)));
    assert!(!Arc::ptr_eq(&first, &render(17.0, 0xd8dee9, 1.)));
}

// Real, unsaved VFS overlays in a private virtual folder. No test files
// are created and imports must resolve relative to the active chapter.
fn replace(vfs: &Vfs, id: FileId, text: &str) -> BuildId {
    let base_rev = vfs.revision(id).expect("open");
    let len = vfs.source(id).map_or(0, |(_, source)| source.text().len());
    vfs.apply_edit(EditTxn {
        id,
        base_rev,
        new_rev: FileRev(base_rev.0 + 1),
        range_utf8: 0..len,
        inserted: text.into(),
        rope_snapshot: None,
    })
    .expect("apply overlay")
}

#[test]
fn frozen_chapter_rechecks_transitive_imports_and_rejects_stale_builds() {
    let folder = format!("typeditor-math-{}", std::process::id());
    let vfs = Vfs::with_system_fonts(
        ProjectConfig::new(std::env::temp_dir(), format!("{folder}/main.typ")),
        false,
    )
    .expect("VFS");
    let open = |file: &str| {
        vfs.file_id(format!("{folder}/chapters/{file}.typ"))
            .expect("file")
    };
    let chapter = open("chapter");
    let module = open("module");
    let data = open("data");
    replace(&vfs, data, "#let seed = 1");
    replace(
        &vfs,
        module,
        "#import \"data.typ\": seed\n#let value = seed",
    );
    replace(
        &vfs,
        chapter,
        "#import \"module.typ\": value as alias\n$alias$",
    );
    let build = vfs.build_id();
    let (_, source) = vfs.source(chapter).expect("chapter");
    let mut compiler = Compiler::default();
    let mut render = |source: &Source, build| {
        compiler.compile(crate::view::math::FormulaRequest {
            source,
            range: range(source, "$alias$"),
            display: false,
            provider: Some(&vfs),
            build,
            size: 16.0,
            fg: 0xd8dee9,
            scale: 1.0,
        })
    };
    let first = render(&source, build).expect("relative import");
    assert!(Arc::ptr_eq(&first, &render(&source, build).expect("hit")));
    assert_eq!(replace(&vfs, data, "#let seed = 12345"), build);
    let changed = render(&source, build).expect("recompiled");
    assert!(changed.advance > first.advance * 3.0);
    replace(&vfs, data, "#let seed = missing");
    assert!(render(&source, build).is_none());
    replace(&vfs, data, "#let seed = 1");
    assert!(render(&source, build).is_some());
    let new_build = replace(&vfs, vfs.main(), "new main");
    assert_ne!(new_build, build);
    assert!(render(&source, build).is_none());
    assert!(render(&source, new_build).is_some());
    replace(&vfs, chapter, "#let alias = 9\n$alias$");
    assert!(render(&source, new_build).is_none());
    let (_, current) = vfs.source(chapter).expect("current");
    assert!(render(&current, new_build).is_some());
}

#[test]
fn physics_paper_template_and_missing_wildcard_keep_real_math() {
    let mut compiler = Compiler::default();
    let equations = [
        "$R_p$",
        "$W_1$",
        "$E$",
        "$k_parallel sqrt(k_parallel^2 + k_perp^2) = omega mu_0 e n_e / B_0$",
        "$ frac(x, y) $",
    ];
    let paper = format!(
        "#import \"../ctexart.typ\": *\n#show: ctexart.with(title: [测试])\n#show heading: it => it\n#set math.equation(numbering: \"(1)\")\n#let unused = unknown\n中文论文 {}",
        equations.join(", ")
    );
    for eq in equations {
        let list = standalone(&mut compiler, &paper, eq).expect(eq);
        assert!(list.advance > 0. && list.ascent > 0. && list.images().count() == 1);
        assert_eq!(list.display, eq.starts_with("$ "));
    }
}

#[test]
fn wildcard_replay_revalidates_real_template_exports_and_falls_back_on_failure() {
    let root = format!("typeditor-ctex-{}", std::process::id());
    let vfs = Vfs::with_system_fonts(
        ProjectConfig::new(std::env::temp_dir(), format!("{root}/chapters/main.typ")),
        false,
    )
    .expect("VFS");
    let template = vfs
        .file_id(format!("{root}/ctexart.typ"))
        .expect("template");
    replace(
        &vfs,
        template,
        "#let ctexart(title: [], body) = body\n#let plasma = 123",
    );
    let chapter = vfs.main();
    replace(
        &vfs,
        chapter,
        "#import \"../ctexart.typ\": *\n#show: ctexart.with(title: [测试])\n#let other = 23\n$plasma$ 和 $sqrt(k_parallel^2 + k_perp^2)$",
    );
    let (_, source) = vfs.source(chapter).expect("paper");
    let mut compiler = Compiler::default();
    let mut render = |eq: &str| {
        compiler.compile(crate::view::math::FormulaRequest {
            source: &source,
            range: range(&source, eq),
            display: false,
            provider: Some(&vfs),
            build: vfs.build_id(),
            size: 16.,
            fg: 0xd8dee9,
            scale: 1.,
        })
    };
    assert!(render("$plasma$").is_some());
    let standard = "$sqrt(k_parallel^2 + k_perp^2)$";
    let advance = render(standard).expect("template").advance;
    replace(&vfs, template, "#let plasma = undefined");
    assert!(render("$plasma$").is_none());
    let restored = render(standard).expect("standard math");
    assert_eq!(restored.advance, advance);
    assert!(restored.images().count() == 1);
}

#[test]
fn cached_native_formula_texture_retires_with_last_lease() {
    let mut compiler = Compiler::default();
    let mut app = gpui::TestAppContext::single();
    let eq = "$frac(a,b)$";
    let list = standalone(&mut compiler, eq, eq).unwrap();
    let cached = standalone(&mut compiler, eq, eq).unwrap();
    let texture = Arc::downgrade(list.images().next().unwrap());
    assert_eq!(
        list.images().next().unwrap().id,
        cached.images().next().unwrap().id
    );
    let window = app.open_window(gpui::size(gpui::px(160.), gpui::px(90.)), |_, _| {
        gpui::Empty
    });
    let mut visual = gpui::VisualTestContext::from_window(*window, &app);
    visual.update(|window, cx| {
        for img in list.images() {
            cx.drop_image(img.clone(), Some(window));
        }
    });
    drop((compiler, list));
    assert!(texture.upgrade().is_some());
    drop(cached);
    assert!(texture.upgrade().is_none());
}
