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

pub(super) fn alive(pid: u32) -> bool {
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
    assert_eq!(client.pid(), Some(pid));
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
    let native = client.inlay_hints(&main, 0..source.len());
    let inferred = client.inferred_type_hints(&main, 0..source.len());
    let hints = get(native);
    assert!(
        hints.iter().any(|h| h.kind == LspInlayKind::Parameter
            && h.label == "left:"
            && h.byte_offset == source.find("1, 2").unwrap()),
        "{hints:?}"
    );
    let hints = get(inferred);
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
        let edited = apply_text_edits(text, &changed.edits).unwrap();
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
    let entries = client.logs_since(0);
    for method in [
        "completion",
        "hover",
        "signatureHelp",
        "inlayHint",
        "definition",
        "references",
        "prepareRename",
        "rename",
        "codeAction",
    ] {
        let name = format!("textDocument/{method}");
        assert!(
            entries.iter().any(|entry| entry.method == name
                && entry.level == LspLogLevel::Response
                && entry.elapsed_ms.is_some()
                && entry.detail.ends_with(" results")),
            "{name}"
        );
    }
    assert_eq!(client.telemetry().requests_failed, 0);
    client.save_document(&main).unwrap();
    client.close_document(&main).unwrap();
    client.close_document(&utils).unwrap();
    client.shutdown();
    wait_for(&client, |s| *s == LspStatus::Stopped);
    assert_eq!(client.pid(), None);
    assert!(!alive(pid));
}

#[test]
#[ignore = "requires the pinned sidecar"]
fn live_telemetry_and_restart_replay_unsaved_documents() {
    let root = tempdir().unwrap();
    let main = root.path().join("main.typ");
    let child = root.path().join("unsaved.typ");
    let client = LspClient::start(root.path(), LspConfig::default());
    let events = client.subscribe_events();
    fs::write(&main, "= Saved").unwrap();
    client.open_document(&child, "#let x = 1").unwrap();
    client.open_document(&main, "= Saved").unwrap();
    let buffer = "#let replay_me = 42\n#repl";
    client.change_document(&main, buffer).unwrap();
    client.set_main_file(Some(main.clone())).unwrap();
    let complete = || {
        assert!(
            get(client.complete(&main, buffer.len()))
                .iter()
                .any(|item| item.label == "replay_me"),
            "{:?}",
            client
                .logs_since(0)
                .into_iter()
                .filter(|e| e.method != "stderr")
                .collect::<Vec<_>>()
        )
    };
    complete();
    events.try_recv().unwrap();
    let before = client.telemetry();
    let pid = before.pid.unwrap();
    assert_eq!(before.open_documents, 2);
    assert_eq!(before.main_file.as_ref(), Some(&main));
    assert_eq!(before.requests_completed, 1);
    assert!(alive(pid));
    let cursor = client.logs_since(0).last().unwrap().id;
    client.restart().unwrap();
    // The next queued query can succeed only after replaying the changed buffer.
    complete();
    events.try_recv().unwrap();
    let after = client.telemetry();
    let new_pid = after.pid.unwrap();
    assert_ne!(new_pid, pid);
    assert!(!alive(pid) && alive(new_pid));
    assert_eq!(
        after,
        LspTelemetry {
            pid: Some(new_pid),
            requests_completed: 2,
            ..before
        }
    );
    let entries = client.logs_since(cursor);
    assert!(entries.iter().any(|e| e.method == "stderr"));
    assert!(entries.iter().any(|e| e.method == "restart"));
    assert!(
        entries
            .iter()
            .any(|e| e.method == "initialize" && e.detail == "tinymist v0.15.14")
    );
    assert_eq!(
        entries
            .iter()
            .filter(|e| e.method == "textDocument/didOpen")
            .count(),
        2
    );
    assert!(entries.iter().any(|e| e.method == "setMain"));
    client.save_document(&child).unwrap();
    client.close_document(&child).unwrap();
    assert!(matches!(
        client.hover(&child, 0).recv_timeout(Duration::from_secs(2)),
        Err(LspError::Protocol(_))
    ));
    assert_eq!(client.telemetry().open_documents, 1);
    assert_eq!(client.telemetry().requests_failed, 1);
    for method in ["textDocument/didSave", "textDocument/didClose"] {
        assert!(client.logs_since(cursor).iter().any(|e| e.method == method));
    }
    client.shutdown();
    wait_for(&client, |s| *s == LspStatus::Stopped);
    assert!(!alive(new_pid));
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
    assert_eq!(client.pid(), None);
    assert!(!alive(pid));
    client.update_config(LspConfig::default()).unwrap();
    wait_for(&client, |s| matches!(s, LspStatus::Ready { .. }));
    let restarted = client.process_id().unwrap();
    assert_eq!(client.pid(), Some(restarted));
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
    assert_eq!(client.pid(), None);
    client
        .update_config(LspConfig {
            enabled: false,
            ..LspConfig::default()
        })
        .unwrap();
    wait_for(&client, |s| *s == LspStatus::Stopped);
    client.shutdown();
}
