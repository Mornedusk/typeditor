use super::*;
use std::{fs, thread};

struct Workspace {
    client: LspClient,
    root: PathBuf,
}
impl Drop for Workspace {
    fn drop(&mut self) {
        self.client.shutdown();
        let start = Instant::now();
        while self.client.status() != LspStatus::Stopped && start.elapsed() < Duration::from_secs(5)
        {
            thread::sleep(Duration::from_millis(10));
        }
        for name in ["main.typ", "utils.typ"] {
            let _ = fs::remove_file(self.root.join(name));
        }
        let _ = fs::remove_dir(&self.root);
    }
}

fn wait(visual: &mut VisualTestContext, mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    loop {
        visual.executor().advance_clock(Duration::from_millis(20));
        visual.run_until_parked();
        if ready() {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(15), "no editor reply");
        thread::sleep(Duration::from_millis(10));
    }
}

fn workspace(name: &str) -> Option<Workspace> {
    let binary = std::env::var_os("TYPEDITOR_TINYMIST_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("D:/projects/typeditor/target/sidecar/tinymist.exe"));
    if !binary.is_file() {
        eprintln!(
            "Live editor test skipped, no sidecar at {}",
            binary.display()
        );
        return None;
    }
    let root = std::env::temp_dir().join(format!("typeditor-lsp-{name}-{}", std::process::id()));
    fs::create_dir(&root).expect("isolated workspace");
    Some(Workspace {
        client: LspClient::start(
            &root,
            LspConfig {
                override_path: Some(binary),
                ..Default::default()
            },
        ),
        root,
    })
}

#[test]
fn live_citation_completion_merges_tinymist_labels_and_deduplicates_the_shared_key() {
    let Some(workspace) = workspace("citations") else {
        return;
    };
    let client = &workspace.client;
    let path = workspace.root.join("main.typ");
    let source = "#set heading(numbering: \"1.\")\n\
                  = Introduction <fig:intro>\n\n\
                  #bibliography(bytes(\"@book{ABC, title={Demo Title}, author={Doe, Jane}, year={2020}}\"), full: true)\n\n\
                  @";
    fs::write(&path, source).expect("main.typ");
    client.open_document(&path, source).expect("open main");
    client.set_main_file(Some(path.clone())).expect("main");
    let caret = source.len();
    let (app, mut visual, editor) = mounted(source);

    wait(&mut visual, || {
        matches!(client.status(), LspStatus::Ready { .. })
    });
    // Wait for Tinymist to compile the fixture and expose its citation alias.
    let mut probe = client.complete(&path, caret);
    wait(&mut visual, || {
        let Some(result) = probe.try_recv() else {
            return false;
        };
        let items = result.expect("Tinymist label completion");
        if ["fig:intro", "ABC", "Demo Title"]
            .iter()
            .all(|label| items.iter().any(|item| item.label == *label))
        {
            return true;
        }
        probe = client.complete(&path, caret);
        false
    });

    visual.update(|window, cx| {
        editor.update(cx, |view, cx| {
            view.set_reduce_motion(true);
            view.set_lsp_client(Some(client.clone()), Some(path), cx);
            view.set_citations(Arc::from([
                citations::entry("ABC"),
                citations::entry("fig:paper"),
            ]));
            view.focus(window, cx);
            view.select(caret, caret, false, window, cx);
        });
    });
    visual.simulate_keystrokes(citations::completion_shortcut());
    wait(&mut visual, || {
        app.read(|cx| editor.read(cx).ide.task.is_none())
    });
    app.read(|cx| {
        let (_, items) = citations::choices(editor.read(cx));
        for label in ["fig:intro", "ABC", "fig:paper"] {
            assert_eq!(
                items.iter().filter(|item| item.label == label).count(),
                1,
                "{label}: {items:?}",
            );
        }
        assert!(!items.iter().any(|item| item.label == "Demo Title"));
        let shared = items
            .iter()
            .find(|item| item.label == "ABC")
            .expect("shared key");
        assert!(
            shared
                .documentation_markdown
                .as_deref()
                .is_some_and(|doc| doc.contains("Language and Typesetting"))
        );
        assert_eq!(editor.read(cx).snapshot(), source);
    });
}

#[test]
fn live_eager_hints_scroll_without_rpc_and_typing_refreshes_once() {
    let Some(workspace) = workspace("hints") else {
        return;
    };
    let client = &workspace.client;
    let path = workspace.root.join("main.typ");
    let call = "#calc(1, 2)\n";
    let source = format!(
        "#let calc(left, right) = left + right\n{}",
        call.repeat(100)
    );
    fs::write(&path, &source).expect("main.typ");
    client
        .open_document(&path, source.as_str())
        .expect("open main");
    client.set_main_file(Some(path.clone())).expect("main");
    let (mut app, mut visual, editor) = mounted(&source);
    let requests = |method: &str| {
        client
            .logs_since(0)
            .iter()
            .filter(|e| e.level == LspLogLevel::Request && e.method == method)
            .count()
    };
    let count = || requests("textDocument/inlayHint");
    editor.update(&mut app, |v, cx| {
        v.set_lsp_client(Some(client.clone()), Some(path.clone()), cx)
    });
    wait(&mut visual, || {
        app.read(|cx| editor.read(cx).analysis.covered.is_some())
    });
    let original = app.read(|cx| editor.read(cx).analysis.hints.clone());
    assert_eq!(count(), 1);
    assert_eq!(requests("typeditor/inferredTypeHints"), 1);
    let last = source.rfind("1, 2").unwrap();
    assert!(original.iter().any(|h| h.at == last));
    for line in [99, 40, 2] {
        editor.update(&mut app, |v, cx| {
            v.projection.seek_line(&v.committed, line);
            cx.notify();
        });
        visual.run_until_parked();
        visual.executor().advance_clock(Duration::from_millis(300));
        visual.run_until_parked();
        app.read(|cx| {
            let v = editor.read(cx);
            assert_eq!(v.analysis.hints, original);
            assert!(
                v.projection
                    .rows()
                    .flat_map(|(r, _)| &r.pieces)
                    .any(|p| matches!(p.ink, projection::Ink::Hint(..)))
            );
        });
        assert_eq!(count(), 1);
        assert_eq!(requests("typeditor/inferredTypeHints"), 1);
    }
    for i in 1..=2 {
        visual.update(|w, cx| {
            editor.update(cx, |v, cx| {
                assert!(v.insert_text(Some(0..0), " ", w, cx));
                client
                    .change_document(&path, v.snapshot())
                    .expect("didChange");
                assert_eq!(v.analysis.hints.len(), original.len());
                assert!(v.analysis.hints.iter().any(|h| h.at == last + i));
            })
        });
        visual.run_until_parked();
        visual.executor().advance_clock(Duration::from_millis(150));
        visual.run_until_parked();
        assert_eq!(count(), 1);
    }
    wait(&mut visual, || {
        count() == 2
            && client
                .logs_since(0)
                .iter()
                .filter(|e| {
                    e.level == LspLogLevel::Response && e.method == "textDocument/inlayHint"
                })
                .count()
                == 2
    });
    assert_eq!(count(), 2);
    wait(&mut visual, || requests("typeditor/inferredTypeHints") == 2);
    editor.update(&mut app, |v, cx| {
        v.set_inlay_hints(
            InlayHintsConfig {
                type_hints: false,
                ..Default::default()
            },
            cx,
        );
    });
    wait(&mut visual, || {
        count() == 3 && app.read(|cx| editor.read(cx).analysis.covered.is_some())
    });
    assert_eq!(requests("typeditor/inferredTypeHints"), 2);
}

#[test]
fn live_tinymist_editor_requests_and_events() {
    let Some(workspace) = workspace("ui") else {
        return;
    };
    let client = &workspace.client;
    let path = workspace.root.join("main.typ");
    let utils = workspace.root.join("utils.typ");
    let lib =
        "/// Adds two numbers.\n#let calc(left, right) = left + right\n#let another = calc(2, 3)\n";
    let source = "#import \"utils.typ\": calc\n#let amount = 42\n你好🙂 #calc(1, 2)\n#text()\n";
    fs::write(&path, source).expect("main.typ");
    fs::write(&utils, lib).expect("utils.typ");
    client.open_document(&utils, lib).expect("open utils");
    client.open_document(&path, source).expect("open main");
    client.set_main_file(Some(path.clone())).expect("main");
    let (mut app, mut visual, editor) = mounted(source);
    let mut events = app.events::<LspEditorEvent, _>(&editor);
    let at = source.find("#calc").expect("call") + 2;
    visual.update(|w, cx| {
        editor.update(cx, |v, cx| {
            v.set_reduce_motion(true);
            v.focus(w, cx);
            v.select(at, at, false, w, cx);
            v.set_lsp_client(Some(client.clone()), Some(path.clone()), cx);
        })
    });
    wait(&mut visual, || {
        !matches!(client.status(), LspStatus::Starting)
    });
    assert_eq!(
        client.status(),
        LspStatus::Ready {
            version: "0.15.14".into()
        }
    );
    wait(&mut visual, || {
        app.read(|cx| {
            editor
                .read(cx)
                .analysis
                .hints
                .iter()
                .any(|h| h.kind == LspInlayKind::Parameter)
        })
    });
    wait(&mut visual, || {
        app.read(|cx| {
            editor
                .read(cx)
                .analysis
                .hints
                .iter()
                .any(|h| h.kind == LspInlayKind::Type)
        })
    });
    app.read(|cx| {
        let hints = &editor.read(cx).analysis.hints;
        assert!(
            hints
                .iter()
                .any(|h| h.kind == LspInlayKind::Parameter && h.label == "left:"),
            "{hints:?}"
        );
        assert!(
            hints
                .iter()
                .any(|h| h.kind == LspInlayKind::Type && h.label == ": int"),
            "{hints:?}"
        );
    });
    let settled = || app.read(|cx| editor.read(cx).ide.task.is_none());
    visual.simulate_keystrokes("f12");
    wait(&mut visual, settled);
    let location = events.try_recv().expect("navigation");
    assert!(
        matches!(&location,LspEditorEvent::NavigateLocation(loc) if loc.path==utils && &lib[loc.range_utf8.clone()]=="calc"),
        "{location:?}"
    );
    let point = app.read(|cx| {
        editor
            .read(cx)
            .projection
            .bounds(at)
            .expect("call site")
            .center()
    });
    visual.simulate_click(
        point,
        gpui::Modifiers {
            control: true,
            ..Default::default()
        },
    );
    wait(&mut visual, settled);
    assert!(
        matches!(events.try_recv(), Ok(LspEditorEvent::NavigateLocation(loc)) if loc.path==utils)
    );
    visual.simulate_keystrokes("shift-f12");
    wait(&mut visual, settled);
    let refs = events.try_recv().expect("references");
    assert!(
        matches!(&refs,LspEditorEvent::ReferencesReady{symbol,locations} if symbol=="calc" && locations.iter().any(|l|l.path==utils)),
        "{refs:?}"
    );
    visual.simulate_keystrokes("ctrl-q");
    wait(&mut visual, settled);
    app.read(|cx| {
        assert!(matches!(
            editor.read(cx).ide.current(),
            Some(Card::Documentation(..))
        ))
    });
    visual.simulate_keystrokes("escape f2");
    wait(&mut visual, settled);
    app.read(|cx| assert!(editor.read(cx).ide.renaming()));
    visual.simulate_input("sum");
    visual.simulate_keystrokes("enter");
    wait(&mut visual, settled);
    let renamed = events.try_recv().expect("rename edit");
    assert!(
        matches!(&renamed,LspEditorEvent::ApplyWorkspaceEdit{edit,..} if edit.changes.len()==2 && edit.changes.iter().all(|f|f.edits.iter().all(|e|e.new_text=="sum"))),
        "{renamed:?}"
    );
    visual.simulate_keystrokes("alt-enter");
    wait(&mut visual, settled);
    app.read(|cx| {
        assert!(
            matches!(editor.read(cx).ide.current(),Some(Card::Completion(m)) if m.actions())
                || matches!(events.try_recv(), Ok(LspEditorEvent::LspNotice(_)))
        )
    });
    let cursor = |visual: &mut VisualTestContext, offset| {
        visual.update(|w, cx| editor.update(cx, |v, cx| v.select(offset, offset, false, w, cx)))
    };
    cursor(&mut visual, source.find("#text(").expect("text") + 6);
    visual.simulate_keystrokes("ctrl-shift-space");
    wait(&mut visual, || {
        app.read(|cx| editor.read(cx).ide.signature_task.is_none())
    });
    app.read(|cx| assert!(editor.read(cx).ide.signature.is_some()));
    cursor(&mut visual, source.find("#text(").expect("text") + 3);
    visual.simulate_keystrokes("ctrl-space");
    wait(&mut visual, settled);
    app.read(|cx| {
        assert!(
            matches!(editor.read(cx).ide.current(),Some(Card::Completion(menu)) if !menu.actions())
        )
    });
    visual.simulate_keystrokes("escape f12 escape");
    visual.run_until_parked();
    assert!(events.try_recv().is_err());
    app.read(|cx| assert_eq!(editor.read(cx).snapshot(), source));
}
