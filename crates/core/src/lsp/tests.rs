#![cfg(feature = "compiler")]
use super::*;
use std::{fs, thread};
use tempfile::tempdir;

fn wait_for(client: &LspClient, predicate: impl Fn(&LspStatus) -> bool) {
    let start = Instant::now();
    while !predicate(&client.status()) {
        assert!(
            start.elapsed() < Duration::from_secs(16),
            "status: {:?}",
            client.status()
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn get<T>(request: LspRequest<T>) -> T {
    request.recv_timeout(Duration::from_secs(12)).unwrap()
}

fn alive(pid: u32) -> bool {
    use sysinfo::{Pid, ProcessesToUpdate, System};
    let mut system = System::new().unwrap();
    let pid = Pid::from_u32(pid);
    system.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
    system.process(pid).is_some()
}

#[test]
#[ignore = "build the pinned sidecar first or set TYPEDITOR_TINYMIST_PATH"]
fn live_tinymist() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("项目 #1");
    fs::create_dir(&root).unwrap();
    let main = root.join("main.typ");
    let utils = root.join("utils.typ");
    let lib =
        "/// Adds two numbers.\n#let calc(left, right) = left + right\n#let another = calc(2, 3)\n";
    let source = r#"#import "utils.typ": calc
/// Doubles a number.
#let twice(n) = n * 2
#let amount = 42
#set heading(numbering: "1.")
= A chapter <intro>
你好🙂 #calc(1, 2)
#text("test")
#twice(amount)
"#;
    fs::write(&main, source).unwrap();
    fs::write(&utils, lib).unwrap();
    let client = LspClient::start(&root, LspConfig::default());
    client.open_document(&utils, lib).unwrap();
    client.open_document(&main, source).unwrap();
    client.set_main_file(Some(main.clone())).unwrap();
    wait_for(&client, |s| !matches!(s, LspStatus::Starting));
    assert_eq!(
        client.status(),
        LspStatus::Ready {
            version: "0.15.14".into()
        }
    );
    let pid = client.process_id().unwrap();
    assert!(alive(pid));
    let calc = source.find("#calc").unwrap() + 2;
    for (word, docs) in [
        ("#text", "let text("),
        ("#twice", "Doubles a number."),
        ("#calc", "Adds two numbers."),
    ] {
        let hover = get(client.hover(&main, source.find(word).unwrap() + 2)).unwrap();
        assert!(hover.markdown.contains(docs), "{hover:?}");
        assert!(hover.signature.is_some());
    }
    let hints = get(client.inlay_hints(&main, 0..source.len()));
    assert!(
        hints.iter().any(|h| h.kind == LspInlayKind::Parameter
            && h.label == "left:"
            && h.byte_offset == source.find("1, 2").unwrap()),
        "{hints:?}"
    );
    assert!(
        hints.iter().any(|h| h.kind == LspInlayKind::Type
            && h.label == ": int"
            && h.byte_offset == source.find("amount").unwrap() + 6),
        "{hints:?}"
    );
    let defs = get(client.goto_definition(&main, calc));
    assert!(
        defs.iter()
            .any(|d| d.path == utils && &lib[d.range_utf8.clone()] == "calc")
    );
    let refs = get(client.find_references(&main, calc));
    for path in [&main, &utils] {
        assert!(refs.iter().any(|loc| &loc.path == path), "{refs:?}");
    }
    assert_eq!(
        get(client.prepare_rename(&main, calc)),
        Some(calc - 1..calc + 3)
    );
    let rename = get(client.rename(&main, calc, "sum"));
    for (path, text) in [(&main, source), (&utils, lib)] {
        let changed = rename.changes.iter().find(|f| &f.path == path).unwrap();
        let mut edited = text.to_string();
        for edit in changed.edits.iter().rev() {
            edited.replace_range(edit.range_utf8.clone(), &edit.new_text);
        }
        assert_eq!(edited, text.replace("calc", "sum"));
    }
    let _ = get(client.code_actions(&main, calc..calc + 1));
    // Label completion uses the latest successful typeset document, which
    // becomes available asynchronously after initialization.
    let text = format!("{source}@");
    client.change_document(&main, text.as_str()).unwrap();
    let start = Instant::now();
    loop {
        let items = get(client.complete(&main, text.len()));
        if items.iter().any(|i| i.label == "intro") {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "label completion: {items:?}"
        );
        thread::sleep(Duration::from_millis(50));
    }
    for (suffix, expected) in [("#te", "text"), ("#tw", "twice"), ("@in", "intro")] {
        let text = format!("{source}{suffix}");
        client.change_document(&main, text.as_str()).unwrap();
        let items = get(client.complete(&main, text.len()));
        assert!(
            items.iter().any(|i| i.label == expected),
            "missing completion for {suffix}"
        );
    }
    let text = format!("{source}#text()");
    client.change_document(&main, text.as_str()).unwrap();
    let sig = get(client.signature_help(&main, text.len() - 1)).unwrap();
    assert!(sig.signatures[0].label.starts_with("text("));
    assert!(!sig.signatures[0].parameters.is_empty());
    client.save_document(&main).unwrap();
    client.close_document(&main).unwrap();
    client.close_document(&utils).unwrap();
    client.shutdown();
    wait_for(&client, |s| *s == LspStatus::Stopped);
    assert!(!alive(pid));
}

#[test]
#[ignore = "requires the pinned sidecar"]
fn live_crash_restart_and_drop() {
    use sysinfo::{Pid, ProcessesToUpdate, System};
    let root = tempdir().unwrap();
    let main = root.path().join("unsaved.typ");
    let client = LspClient::start(root.path(), LspConfig::default());
    client.open_document(&main, "#te").unwrap();
    wait_for(&client, |s| matches!(s, LspStatus::Ready { .. }));
    let pid = client.process_id().unwrap();
    let mut system = System::new().unwrap();
    let child = Pid::from_u32(pid);
    system.refresh_processes(ProcessesToUpdate::Some(&[child]), true);
    let process = system.process(child).unwrap();
    assert_eq!(process.parent(), Some(Pid::from_u32(std::process::id())));
    assert!(process.kill());
    wait_for(&client, |s| matches!(s, LspStatus::Failed { .. }));
    assert!(!alive(pid));
    client.update_config(LspConfig::default()).unwrap();
    wait_for(&client, |s| matches!(s, LspStatus::Ready { .. }));
    let restarted = client.process_id().unwrap();
    assert!(
        get(client.complete(&main, 3))
            .iter()
            .any(|i| i.label == "text")
    );
    drop(client);
    let deadline = Instant::now() + Duration::from_secs(3);
    while alive(restarted) {
        assert!(
            Instant::now() < deadline,
            "Tinymist {restarted} survived drop"
        );
        thread::sleep(Duration::from_millis(15));
    }
}

#[test]
fn unavailable_path_can_be_disabled() {
    let root = tempdir().unwrap();
    let config = LspConfig {
        override_path: Some(root.path().join("missing")),
        ..LspConfig::default()
    };
    let client = LspClient::start(root.path(), config);
    wait_for(&client, |s| matches!(s, LspStatus::Unavailable { .. }));
    assert!(client.process_id().is_none());
    client
        .update_config(LspConfig {
            enabled: false,
            ..LspConfig::default()
        })
        .unwrap();
    wait_for(&client, |s| *s == LspStatus::Stopped);
    client.shutdown();
}
