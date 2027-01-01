use super::*;
use crate::view::vector::tests::Project;
use std::fs;
use typeditor_core::contracts::{PageIndex, PageMeta};

fn snapshot(project: &Project) -> (Source, PreviewSnapshot) {
    let (world, doc) = project.compile();
    let source = world.source(project.vfs.main()).expect("main");
    let pages = doc
        .pages()
        .iter()
        .map(|page| PageMeta {
            width_pt: page.frame.width().to_pt(),
            height_pt: page.frame.height().to_pt(),
            structural_hash: 0,
        })
        .collect::<Vec<_>>();
    let snapshot = PreviewSnapshot {
        compiled_at_unix_ms: 0,
        sequence: 1,
        id: project.vfs.build_id(),
        pages: Arc::new(PageIndex::new(pages).expect("valid geometry")),
        doc: Arc::new(doc),
        source_map: world.source_map(),
        outline: Arc::default(),
        diagnostics: Arc::default(),
        compile_ms: 0.,
        is_incremental: false,
    };
    (source, snapshot)
}

fn atoms(
    project: &Project,
    source: &Source,
    snap: &PreviewSnapshot,
    keys: &[&str],
) -> Vec<ConcealmentAtom> {
    let ranges = keys
        .iter()
        .map(|key| {
            let offset = source.text().find(key).expect("fixture key");
            offset..offset + key.len()
        })
        .collect::<Vec<_>>();
    resolve(
        source,
        &ranges,
        Some(&Publication::shared(Arc::new(snap.clone()))),
        Some(&project.vfs),
        project.vfs.build_id(),
        ConcealmentConfig::default(),
        &typeditor_theme::contracts::I18nBundle::default(),
    )
}

#[test]
fn tagged_reference_and_function_uses_actual_formatted_number() {
    let project = Project::new(
        "#set heading(numbering: \"1.\")\n= Intro\n= Target <sec>\n\nSee @sec or #ref(<sec>).",
    );
    let (src, snap) = snapshot(&project);
    let refs = atoms(&project, &src, &snap, &["@sec", "#ref(<sec>)"]);
    assert_eq!(refs.len(), 2);
    for atom in &refs {
        let AtomVisual::RefOrCitation { label, hover } = &atom.visual else {
            panic!("reference")
        };
        assert_eq!(label.replace('\u{a0}', " "), "Section 2");
        assert_eq!(hover.as_ref(), "Target");
    }
    assert_eq!(&src.text()[refs[1].source.clone()], "#ref(<sec>)");
}

#[test]
#[cfg(debug_assertions)]
fn mounted_reference_hover_falls_back_to_the_atom_and_yields_to_a_catalog_hit() {
    use crate::{
        CitationCatalogEntry,
        view::{EditorDocument, tests::mounted},
    };
    use std::time::Duration;

    let text = concat!(
        "#set heading(numbering: \"1.\")\n",
        "= Introduction <sec:intro>\n",
        "= Related work <known>\n\n",
        "See @sec:intro and @known.",
    );
    let project = Project::new(text);
    let (source, snap) = snapshot(&project);
    let doc = EditorDocument::from_source(
        project.root.join("main.typ"),
        snap.source_map[&source.id()].rev,
        snap.id,
        source,
    );
    let (app, mut visual, editor) = mounted("");
    visual.update(|w, cx| {
        editor.update(cx, |view, cx| {
            view.reload_document(doc, cx);
            view.set_world_provider(Some(Arc::new(project.vfs.clone())), cx);
            view.set_preview_snapshot(Some(Arc::new(snap)), cx);
            view.set_citations(Arc::from([CitationCatalogEntry {
                key: "known".into(),
                title: "Bibliography metadata".into(),
                ..Default::default()
            }]));
            view.set_reduce_motion(true);
            view.focus(w, cx);
        })
    });
    visual.run_until_parked();
    let (reference, known, prose) = app.read(|cx| {
        let view = editor.read(cx);
        let position = |byte| {
            view.projection
                .bounds(byte)
                .expect("visible source")
                .center()
        };
        let reference = text.find("@sec:intro").expect("section reference");
        let known = text.find("@known").expect("cataloged reference");
        for (start, expected) in [(reference, "Introduction"), (known, "Related work")] {
            let atom = view
                .visible_atoms()
                .find(|atom| atom.source.start == start)
                .expect("visible reference atom");
            let AtomVisual::RefOrCitation { hover, .. } = atom.visual else {
                panic!("expected a reference atom");
            };
            assert_eq!(hover.as_ref(), expected);
            assert_eq!(view.projection.hit(position(start)), start);
        }
        (
            position(reference),
            position(known),
            position(text.find("See").expect("prose")),
        )
    });

    visual.simulate_mouse_move(reference, None, Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("lsp-quickdoc").is_none());
    visual.executor().advance_clock(Duration::from_millis(280));
    visual.run_until_parked();
    assert!(visual.debug_bounds("lsp-doc-plain").is_some());

    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert!(visual.debug_bounds("lsp-quickdoc").is_none());
    visual.simulate_mouse_move(prose, None, Default::default());
    visual.simulate_mouse_move(reference, None, Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("lsp-quickdoc").is_none());
    visual.simulate_mouse_move(known, None, Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("lsp-quickdoc").is_some());
    assert!(visual.debug_bounds("lsp-doc-plain").is_none());
    visual.executor().advance_clock(Duration::from_millis(280));
    visual.run_until_parked();
    assert!(visual.debug_bounds("lsp-quickdoc").is_some());
    assert!(visual.debug_bounds("lsp-doc-plain").is_none());
}

#[test]
fn equation_and_figure_keep_the_document_supplements() {
    let project = Project::new(
        "#set math.equation(numbering: \"(1)\")\n$ x^2 $ <eq>\n\n#figure(rect(),caption: [A box]) <fig>\n\nSee @eq and @fig or #ref(<eq>).",
    );
    let (src, snap) = snapshot(&project);
    let refs = atoms(&project, &src, &snap, &["@eq", "@fig", "#ref(<eq>)"]);
    assert_eq!(refs.len(), 3);
    // Typst uses numbering.trimmed() on references.
    for (atom, expected) in refs.iter().zip(["Equation 1", "Figure 1", "Equation 1"]) {
        let AtomVisual::RefOrCitation { label, hover } = &atom.visual else {
            panic!("reference")
        };
        assert_eq!(label.replace('\u{a0}', " "), expected);
        assert!(!hover.is_empty());
    }
}

#[test]
fn footnote_uses_document_number_even_if_first_in_viewport_and_rejects_stale_build() {
    for (prefix, expected) in [
        ("", "[注1]"),
        ("A#footnote[First]\n\n#pagebreak()\n", "[注2]"),
    ] {
        let project = Project::new(&format!("{prefix}B#footnote[Needle]"));
        let (source, mut snap) = snapshot(&project);
        let result = atoms(&project, &source, &snap, &["#footnote[Needle]"]);
        assert_eq!(result.len(), 1);
        let AtomVisual::Footnote { label, hover } = &result[0].visual else {
            panic!("footnote")
        };
        assert_eq!(label.as_ref(), expected);
        assert_eq!(hover.as_ref(), "Needle");
        let mut edited = source.clone();
        edited.edit(0..0, "x");
        assert!(atoms(&project, &edited, &snap, &["#footnote[Needle]"]).is_empty());
        snap.id.r#gen += 1;
        assert!(atoms(&project, &source, &snap, &["#footnote[Needle]"]).is_empty());
    }
}

#[test]
fn citation_uses_real_bibliography_and_style_and_resolves_merged_groups() {
    for (style, expected) in [("ieee", "[1]"), ("apa", "(Doe, 2021)")] {
        let project = Project::new(&format!(
            "See @cool. Also @one @two.\n\n#bibliography(\"works.bib\",style:\"{style}\")"
        ));
        let works = concat!(
            "@book{cool, title={Example title}, author={Doe, Jane}, year={2021}}\n",
            "@book{one, title={Another title}, author={Lee, Dan}, year={2022}}\n",
            "@book{two, title={Other title}, author={Lee, Tim}, year={2024}}",
        );
        fs::write(project.root.join("works.bib"), works).expect("bibliography");
        let (source, snap) = snapshot(&project);
        let result = atoms(&project, &source, &snap, &["@cool", "@one", "@two"]);
        assert_eq!(result.len(), 2, "{style}");
        let AtomVisual::RefOrCitation {
            label: grouped,
            hover: titles,
        } = &result[1].visual
        else {
            panic!("merged")
        };
        assert_eq!(titles.as_ref(), "Another title\nOther title");
        if style == "apa" {
            assert!(grouped.contains("2022") && grouped.contains("2024"));
        }
        let AtomVisual::RefOrCitation { label, hover } = &result[0].visual else {
            panic!("citation")
        };
        assert_eq!(label.as_ref(), expected);
        assert_eq!(hover.as_ref(), "Example title");
        assert!(atoms(&project, &source, &snap, &["@one"]).is_empty());
    }
}

#[test]
fn repeated_includes_and_shadowed_calls_remain_source() {
    let project = Project::new(
        "#include \"child.typ\"\n#include \"child.typ\"\n#let footnote(x) = x\n#footnote[Shadowed]",
    );
    fs::write(project.root.join("child.typ"), "A#footnote[Repeated]").expect("include");
    let (main, snap) = snapshot(&project);
    let world = project.vfs.freeze(snap.id).expect("frozen");
    let child = snap
        .source_map
        .keys()
        .copied()
        .find(|id| *id != main.id())
        .expect("child");
    let source = world.source(child).expect("read child");
    assert!(atoms(&project, &source, &snap, &["#footnote[Repeated]"]).is_empty());
    assert!(atoms(&project, &main, &snap, &["#footnote[Shadowed]"]).is_empty());
}

#[test]
fn vfs_thumbnail_preserves_proportions_and_rejects_invalid_inputs() {
    let project = Project::new("Document");
    project.png();
    image::RgbaImage::new(8193, 1)
        .save(project.root.join("wide.png"))
        .expect("oversize PNG");
    let vfs = &project.vfs;
    let id = vfs.main();
    let build = vfs.build_id();
    let img = thumbnail("test.png", id, vfs, build).expect("decoded image");
    let data = img.as_bytes(0).expect("pixels");
    assert_eq!(data.len(), 256 * 128 * 4);
    assert_eq!(&data[..4], &[30, 20, 10, 128]);
    for invalid in ["main.typ", "missing.png", "../test.png", "wide.png"] {
        assert!(thumbnail(invalid, id, vfs, build).is_none());
    }
    assert!(
        thumbnail(
            "test.png",
            id,
            vfs,
            BuildId::new(build.project_epoch, build.r#gen + 1)
        )
        .is_none()
    );
}

#[test]
fn numeric_cite_groups_preserve_rendered_text_and_expand_at_every_caret() {
    for (seq, expected) in [("@a @b @c @d", "[1–4]"), ("@a @b", "[1,2]")] {
        let project = Project::new(&format!(
            "参见 {seq}。\n\n#bibliography(\"works.bib\",style:\"elsevier-vancouver\")"
        ));
        let bib = ["a", "b", "c", "d"]
            .map(|key| {
                format!(
                    "@book{{{key}, title={{Title {key}}}, author={{Doe, Jane}}, year={{2021}}}}"
                )
            })
            .join("\n");
        fs::write(project.root.join("works.bib"), bib).expect("bibliography");
        let (source, snap) = snapshot(&project);
        let keys = seq.split_whitespace().collect::<Vec<_>>();
        let result = atoms(&project, &source, &snap, &keys);
        assert_eq!(result.len(), 1);
        let atom = &result[0];
        assert_eq!(&source.text()[atom.source.clone()], seq);
        let AtomVisual::RefOrCitation { label, hover } = &atom.visual else {
            panic!("group")
        };
        assert_eq!(label.as_ref(), expected);
        assert_eq!(hover.lines().count(), keys.len());
        for byte in atom.source.clone() {
            assert!(crate::view::intersects(
                &crate::contracts::EditorSelection {
                    file_id: source.id(),
                    rev: Default::default(),
                    anchor_utf8: byte,
                    head_utf8: byte,
                    mode: crate::contracts::SyntaxMode::Markup
                },
                &atom.source
            ));
        }
    }
}

#[test]
fn publication_and_unclosed_equation_preserve_live_math_and_citation_leases() {
    use crate::view::{EditorDocument, tests::mounted};
    let text =
        "Text $x$ and $E -> H$ see @cool.\n\n#bibliography(\"works.bib\",style:\"ieee\")\nBody.";
    let project = Project::new(text);
    fs::write(
        project.root.join("works.bib"),
        "@book{cool, title={Example title}, author={Doe, Jane}, year={2021}}",
    )
    .unwrap();
    let (source, snap) = snapshot(&project);
    let doc = EditorDocument::from_source(
        project.root.join("main.typ"),
        snap.source_map[&source.id()].rev,
        snap.id,
        source,
    );
    let (app, mut visual, editor) = mounted("");
    visual.update(|_, cx| {
        editor.update(cx, |v, cx| {
            v.reload_document(doc, cx);
            v.set_world_provider(Some(Arc::new(project.vfs.clone())), cx);
            v.set_preview_snapshot(Some(Arc::new(snap)), cx);
        })
    });
    visual.run_until_parked();
    let check = |v: &crate::view::EditorView| {
        let mut lists = Vec::new();
        let mut citations = 0;
        for atom in v.analysis.atoms.iter() {
            match &atom.visual {
                AtomVisual::Math(list) => lists.push(Arc::as_ptr(list)),
                AtomVisual::RefOrCitation { label, .. } => {
                    assert_eq!(label.as_ref(), "[1]");
                    citations += 1;
                }
                _ => {}
            }
        }
        assert_eq!((lists.len(), citations), (2, 1));
        lists
    };
    let publication = app.read(|cx| {
        let v = editor.read(cx);
        let lease = v.analysis.snapshot_for(v.build, v.id, v.rev).unwrap();
        assert!(lease.index.get().is_some());
        Arc::downgrade(lease)
    });
    let original = app.read(|cx| check(editor.read(cx)));
    let (_, mut snap) = snapshot(&project);
    snap.sequence += 1;
    visual.update(|_, cx| {
        editor.update(cx, |v, cx| {
            v.set_preview_snapshot(Some(Arc::new(snap)), cx);
            assert_eq!(check(v), original);
        })
    });
    visual.run_until_parked();
    assert!(publication.upgrade().is_none());
    let current = app.read(|cx| {
        let v = editor.read(cx);
        Arc::downgrade(v.analysis.snapshot_for(v.build, v.id, v.rev).unwrap())
    });
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            assert_eq!(check(v), original);
            assert!(v.insert_text(Some(text.len()..text.len()), "$", w, cx));
            assert_eq!(check(v), original);
            v.set_preview_snapshot(None, cx);
            assert_eq!(check(v), original);
        })
    });
    visual.run_until_parked();
    assert!(current.upgrade().is_none());
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            assert_eq!(check(v), original);
            let offsets = v
                .analysis
                .atoms
                .iter()
                .map(|a| a.source.clone())
                .collect::<Vec<_>>();
            assert!(v.insert_text(Some(0..0), "abc", w, cx));
            assert_eq!(check(v), original);
            for (before, atom) in offsets.iter().zip(v.analysis.atoms.iter()) {
                assert_eq!(atom.source, before.start + 3..before.end + 3);
            }
        })
    });
    visual.run_until_parked();
    app.read(|cx| assert_eq!(check(editor.read(cx)), original));
}

#[test]
fn label_table_restores_shifted_groups_and_ignores_late_publications() {
    let project = Project::new("#set heading(numbering: \"1.\")\n= Hello <sec>\n\nSee @sec.");
    let (source, mut snap) = snapshot(&project);
    let refs = atoms(&project, &source, &snap, &["@sec"]);
    let mut table = SemanticLabelTable::default();
    snap.sequence = 9;
    table.update(source.text(), &snap, &refs);
    let mut old = refs.clone();
    if let AtomVisual::RefOrCitation { label, .. } = &mut old[0].visual {
        *label = "obsolete".into();
    }
    snap.sequence = 8;
    table.update(source.text(), &snap, &old);
    let mut restored = vec![];
    table.restore("new @sec.", std::slice::from_ref(&(4..8)), &mut restored);
    assert_eq!(restored.len(), 1);
    assert!(
        matches!(&restored[0].visual,AtomVisual::RefOrCitation{label,..} if label.ends_with('1'))
    );
}
