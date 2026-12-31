use super::*;
use std::{io, thread};

struct Peer {
    client: LspClient,
    from_client: Receiver<Value>,
    to_client: Sender<io::Result<Value>>,
    join: thread::JoinHandle<std::result::Result<bool, LspStatus>>,
}

impl Peer {
    fn new() -> Self {
        Self::with_config(LspConfig::default(), None)
    }
    fn with_config(config: LspConfig, replay: Option<PathBuf>) -> Self {
        let (commands, rx) = bounded(8);
        let (stop, shutdown) = bounded(1);
        let (wake, cancel) = bounded(1);
        let state = Arc::new(State::default());
        let client = LspClient {
            state: state.clone(),
            commands,
            stop,
            wake,
        };
        let mut session = Session::new(std::env::temp_dir(), config, state, rx, shutdown, cancel);
        if let Some(path) = replay {
            session
                .document(Command::Open(path, Rope::from("unsaved")), None)
                .unwrap();
        }
        let (outgoing, from_client) = bounded(64);
        let (to_client, incoming) = bounded(64);
        let join = thread::spawn(move || session.serve(&Transport { outgoing, incoming }));
        Self {
            client,
            from_client,
            to_client,
            join,
        }
    }
    fn next(&self) -> Value {
        self.from_client
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
    }
    fn send(&self, msg: Value) {
        self.to_client.send(Ok(msg)).unwrap()
    }
    fn init(&self, version: &str) {
        let msg = self.next();
        assert_eq!(msg["method"], "initialize");
        assert_eq!(
            msg["params"]["capabilities"]["textDocument"]["completion"]["completionItem"]["insertReplaceSupport"],
            true
        );
        let opts = &msg["params"]["initializationOptions"];
        assert_eq!(opts["exportPdf"], "never");
        assert_eq!(opts["formatterMode"], "disable");
        assert_eq!(opts["semanticTokens"], "disable");
        assert_eq!(opts["lint"], json!({"enabled":false}));
        self.send(json!({"jsonrpc":"2.0","id":msg["id"],"result":{
            "capabilities":{"positionEncoding":"utf-8"},"serverInfo":{"name":"tinymist","version":version}}}));
    }
}

#[test]
fn native_hints_complete_while_type_hovers_and_another_tab_are_pending() {
    let peer = Peer::new();
    peer.init("0.15.14");
    assert_eq!(peer.next()["method"], "initialized");
    let main = std::env::temp_dir().join("main.typ");
    let other = main.with_file_name("other.typ");
    let text = "#let amount = 42\n#f(1)";
    for path in [&main, &other] {
        peer.client.open_document(path, text).unwrap();
        assert_eq!(peer.next()["method"], "textDocument/didOpen");
    }
    let types = peer.client.inferred_type_hints(&main, 0..text.len());
    let inferred = peer.next();
    assert_eq!(inferred["method"], "textDocument/hover");
    let hover = peer.client.hover(&main, 5);
    let cursor = peer.next();
    assert_eq!(cursor["method"], "textDocument/hover");
    let other_hints = peer.client.inlay_hints(&other, 0..text.len());
    let tab = peer.next();
    assert_eq!(tab["method"], "textDocument/inlayHint");
    let params = peer.client.inlay_hints(&main, 0..text.len());
    let native = peer.next();
    assert_eq!(native["method"], "textDocument/inlayHint");
    peer.send(json!({"id":native["id"],"result":[{"kind":2,"label":"x:","position":{"line":1,"character":3}}]}));
    let wait = Duration::from_secs(2);
    assert_eq!(params.recv_timeout(wait).unwrap()[0].label, "x:");
    assert!(types.try_recv().is_none() && hover.try_recv().is_none());
    peer.client.change_document(&other, "changed").unwrap();
    assert_eq!(peer.next()["params"]["id"], tab["id"]);
    assert_eq!(other_hints.recv_timeout(wait), Err(LspError::Cancelled));
    assert_eq!(peer.next()["method"], "textDocument/didChange");
    peer.send(json!({"id":cursor["id"],"result":null}));
    assert!(hover.recv_timeout(wait).unwrap().is_none());
    peer.send(
        json!({"id":inferred["id"],"result":{"contents":"```typst\nlet amount = int;\n```"}}),
    );
    let hints = types.recv_timeout(wait).unwrap();
    assert_eq!(hints[0].label, ": int");
    assert_eq!(hints[0].byte_offset, 11);
    assert!(
        peer.client
            .inferred_type_hints(&other, 0..7)
            .recv_timeout(wait)
            .unwrap()
            .is_empty()
    );
    assert!(peer.from_client.is_empty());
    drop(peer.to_client);
    assert!(peer.join.join().unwrap().is_err());
}

#[test]
fn event_subscribers_coalesce_independently_and_cursors_survive_clear() {
    let peer = Peer::new();
    let a = peer.client.subscribe_events();
    let b = peer.client.subscribe_events();
    assert_eq!(a.capacity(), Some(1));
    peer.init("0.15.14");
    assert_eq!(peer.next()["method"], "initialized");
    a.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(matches!(
        peer.client.telemetry().status,
        LspStatus::Ready { .. }
    ));
    peer.send(json!({"method":"window/logMessage","params":{"type":2,"message":"first\nsecond"}}));
    peer.send(json!({"id":8,"method":"client/registerCapability"}));
    assert_eq!(peer.next()["id"], 8);
    a.try_recv().unwrap();
    b.try_recv().unwrap();
    assert!(a.is_empty() && b.is_empty());
    let entries = peer.client.logs_since(0);
    assert_eq!(entries[1].level, LspLogLevel::Warning);
    assert_eq!(entries[1].detail, "first");
    assert_eq!(entries[2].detail, "second");
    assert_eq!(entries[2].method, "window/logMessage");
    let cursor = entries[2].id;
    peer.client.clear_logs();
    assert!(peer.client.logs_since(0).is_empty());
    a.try_recv().unwrap();
    drop(b);
    for _ in 0..1005 {
        peer.client
            .state
            .log(LspLogLevel::Notification, "test", "event");
    }
    let recent = peer.client.logs_since(cursor);
    assert_eq!(recent.len(), 1000);
    assert_eq!(recent[0].id, cursor + 6);
    assert_eq!(peer.client.logs_since(cursor + 1004), recent[999..]);
    assert_eq!(a.len(), 1);
    drop(peer.to_client);
    assert!(peer.join.join().unwrap().is_err());
}

#[test]
fn configuration_supersession_explicit_cancel_and_shutdown() {
    let peer = Peer::new();
    peer.init("0.15.14");
    assert_eq!(peer.next()["method"], "initialized");
    peer.send(json!({"jsonrpc":"2.0","id":"config","method":"workspace/configuration",
        "params":{"items":[{"section":"tinymist.exportPdf"},{"section":"tinymist.systemFonts"},{"section":"unknown"}]}}));
    let config = peer.next();
    assert_eq!(config["id"], "config");
    assert_eq!(config["result"], json!(["never", true, null]));
    for method in [
        "client/registerCapability",
        "window/workDoneProgress/create",
    ] {
        peer.send(json!({"id":7,"method":method}));
        assert_eq!(peer.next(), json!({"jsonrpc":"2.0","id":7,"result":null}));
    }
    let path = std::env::temp_dir().join("稿.typ");
    peer.client.open_document(&path, "中🙂").unwrap();
    assert_eq!(peer.next()["method"], "textDocument/didOpen");
    let first = peer.client.hover(&path, 7);
    let msg = peer.next();
    assert_eq!(msg["params"]["position"]["character"], 7);
    let second = peer.client.hover(&path, 3);
    let cancel = peer.next();
    assert_eq!(cancel["method"], "$/cancelRequest");
    assert_eq!(cancel["params"]["id"], msg["id"]);
    assert_eq!(
        first.recv_timeout(Duration::from_secs(1)),
        Err(LspError::Cancelled)
    );
    let next = peer.next();
    assert!(next["id"].as_u64() > msg["id"].as_u64());
    peer.send(json!({"id":msg["id"],"result":{"contents":"stale"}}));
    second.cancel();
    assert_eq!(peer.next()["params"]["id"], next["id"]);
    assert_eq!(
        second.recv_timeout(Duration::from_secs(1)),
        Err(LspError::Cancelled)
    );
    let stale = peer.client.complete(&path, 7);
    let id = peer.next()["id"].clone();
    peer.client.change_document(&path, "abc").unwrap();
    assert_eq!(peer.next()["params"]["id"], id);
    assert_eq!(peer.next()["params"]["textDocument"]["version"], 2);
    assert_eq!(
        stale.recv_timeout(Duration::from_secs(1)),
        Err(LspError::Cancelled)
    );
    assert_eq!(peer.client.telemetry().requests_failed, 3);
    assert_eq!(
        peer.client
            .logs_since(0)
            .iter()
            .filter(|e| e.level == LspLogLevel::Warning
                && e.elapsed_ms.is_some()
                && e.detail.contains("cancelled"))
            .count(),
        3
    );
    peer.client.shutdown();
    let shutdown = peer.next();
    assert_eq!(shutdown["method"], "shutdown");
    peer.send(json!({"id":shutdown["id"],"result":null}));
    assert_eq!(peer.next()["method"], "exit");
    drop(peer.to_client);
    assert_eq!(peer.join.join().unwrap(), Ok(true));
}

#[test]
fn bundled_patch_is_checked_before_initialized_replay_and_ready() {
    let custom = Some(std::env::current_exe().unwrap());
    for (override_path, version, accepted) in [
        (None, "0.15.13", false),
        (Some(PathBuf::new()), "0.15.13", false),
        (None, "0.15.14", true),
        (custom.clone(), "0.15.13", true),
        (custom, "0.14.0", false),
    ] {
        let peer = Peer::with_config(
            LspConfig {
                override_path,
                ..Default::default()
            },
            Some(std::env::temp_dir().join("main.typ")),
        );
        peer.init(version);
        if accepted {
            assert_eq!(peer.next()["method"], "initialized");
            assert_eq!(peer.next()["method"], "textDocument/didOpen");
            peer.client.shutdown();
        }
        let shutdown = peer.next();
        assert_eq!(shutdown["method"], "shutdown");
        peer.send(json!({"id":shutdown["id"],"result":null}));
        assert_eq!(peer.next()["method"], "exit");
        drop(peer.to_client);
        let result = peer.join.join().unwrap();
        if accepted {
            assert_eq!(result, Ok(true));
            assert_eq!(
                peer.client.status(),
                LspStatus::Ready {
                    version: version.into()
                }
            );
        } else {
            assert!(
                matches!(result, Err(LspStatus::Unavailable { reason }) if reason.contains(version))
            );
            assert!(!matches!(peer.client.status(), LspStatus::Ready { .. }));
        }
    }
}

#[test]
fn detects_crash() {
    let peer = Peer::new();
    peer.init("0.15.14");
    assert_eq!(peer.next()["method"], "initialized");
    peer.to_client
        .send(Err(io::ErrorKind::BrokenPipe.into()))
        .unwrap();
    assert!(matches!(
        peer.join.join().unwrap(),
        Err(LspStatus::Failed { .. })
    ));
}

#[test]
fn request_deadline_cancels_unresponsive_peer() {
    let peer = Peer::new();
    peer.init("0.15.14");
    let _ = peer.next();
    let path = std::env::temp_dir().join("main.typ");
    peer.client.open_document(&path, "test").unwrap();
    let _ = peer.next();
    let (tx, rx) = bounded(1);
    peer.client
        .send(Command::Query(Query {
            path,
            method: "textDocument/hover",
            scope: Scope::Cursor(0),
            cancelled: Arc::default(),
            deadline: Instant::now() + Duration::from_millis(100),
            finish: Box::new(move |r| tx.send(r.err()).unwrap()),
        }))
        .unwrap();
    let msg = peer.next();
    assert_eq!(peer.next()["params"]["id"], msg["id"]);
    assert_eq!(rx.recv().unwrap(), Some(LspError::Timeout));
    drop(peer.to_client);
    assert!(peer.join.join().unwrap().is_err());
}
