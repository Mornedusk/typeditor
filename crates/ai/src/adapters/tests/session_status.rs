use super::*;

pub(super) fn status(detail: &str, rate_limited: bool, will_retry: bool) -> E {
    E::PeerStatus {
        detail: detail.into(),
        rate_limited,
        will_retry,
    }
}

#[test]
fn session_id_validation_rejects_unsafe_peer_ids() {
    use crate::valid_session_id;

    assert!(valid_session_id("thread-2027_01.abc"));
    assert!(valid_session_id(&"a".repeat(512)));
    for id in ["", "thread\nsecond", "thread\0tail", "apiKey=private-value"] {
        assert!(!valid_session_id(id));
    }
    assert!(!valid_session_id(&"a".repeat(513)));
}

fn compact_started(s: &LiveSession) -> io::Result<()> {
    assert_eq!(next(s)?, E::TurnStarted { turn_id: None });
    assert_eq!(
        next(s)?,
        E::Compaction {
            in_progress: true,
            summary: None
        }
    );
    Ok(())
}

fn shutdown_compaction_peer(dir: &TempDir, s: LiveSession) -> io::Result<()> {
    let lease = peer_lease(dir)?;
    send(&s, C::Shutdown)?;
    assert_eq!(next(&s)?, E::Disconnected(None));
    assert_eq!(s.pid(), None);
    let deadline = Instant::now() + Duration::from_secs(3);
    while lease.try_lock().is_err() {
        assert!(
            Instant::now() < deadline,
            "peer descendant survived shutdown"
        );
        std::thread::yield_now();
    }
    Ok(())
}

#[test]
fn codex_compaction_ignores_a_delayed_start_for_a_completed_turn() -> io::Result<()> {
    let dir = TempDir::new()?;
    let mut steps = String::from(CODEX_AUDIT_THREAD);
    steps.push_str(&audit_finish_steps(6, "old"));
    steps.push_str(
        r#">
{"method":"turn/started","params":{"threadId":"thread","turn":{"id":"old"}}}
{"id":7,"result":{"turn":{"id":"correct"}}}
{"method":"item/started","params":{"threadId":"thread","turnId":"correct","item":{"type":"contextCompaction","id":"summary"}}}
{"method":"item/completed","params":{"threadId":"thread","turnId":"correct","item":{"type":"contextCompaction","id":"summary","summary":"Retained"}}}
{"method":"thread/compacted","params":{"threadId":"thread","turnId":"correct","summary":"Retained"}}
{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"correct","status":"completed"}}}
{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"old","status":"completed"}}}
{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"correct","status":"completed"}}}
"#,
    );
    steps.push_str(&audit_finish_steps(8, "next"));
    steps.push_str(&audit_list_steps(9));
    let s = peer(&dir, CodexHarness.default_profile(), &steps)?;
    audit_connected(&s, "thread")?;
    audit_finish_turn(&s, "old")?;

    // The application's /compact action sends CompactSession.
    send(&s, C::CompactSession)?;
    compact_started(&s)?;
    assert_eq!(
        next(&s)?,
        E::Compaction {
            in_progress: false,
            summary: Some("Retained".into())
        }
    );
    audit_completed(&s)?;
    send(&s, C::CancelTurn)?;
    audit_finish_turn(&s, "next")?;
    audit_list(&s)?;

    let frames = trace(&dir, &s)?;
    assert_rpc_methods(
        &frames[6..],
        &[
            "turn/start",
            "thread/compact/start",
            "turn/start",
            "thread/list",
        ],
    );
    assert_eq!(frames[7]["params"], json!({"threadId":"thread"}));
    assert_eq!(frames[8]["params"]["threadId"], "thread");
    shutdown_compaction_peer(&dir, s)
}

#[test]
fn codex_compaction_settles_from_scoped_thread_notification_after_empty_ack() -> io::Result<()> {
    let dir = TempDir::new()?;
    let mut steps = String::from(CODEX_AUDIT_THREAD);
    steps.push_str(
        r#">
{"id":6,"result":{}}
{"method":"thread/compacted","params":{"threadId":"other","turnId":"compact","summary":"Foreign"}}
{"method":"thread/compacted","params":{"threadId":"thread","turnId":"compact","summary":"Compacted"}}
"#,
    );
    steps.push_str(&audit_finish_steps(7, "next"));
    steps.push_str(&audit_list_steps(8));
    let s = peer(&dir, CodexHarness.default_profile(), &steps)?;
    audit_connected(&s, "thread")?;

    send(&s, C::CompactSession)?;
    compact_started(&s)?;
    assert_eq!(
        next(&s)?,
        E::Compaction {
            in_progress: false,
            summary: Some("Compacted".into())
        }
    );
    audit_completed(&s)?;
    send(&s, C::CancelTurn)?;
    audit_finish_turn(&s, "next")?;
    audit_list(&s)?;

    let frames = trace(&dir, &s)?;
    assert_rpc_methods(
        &frames[6..],
        &["thread/compact/start", "turn/start", "thread/list"],
    );
    assert_eq!(frames[6]["params"], json!({"threadId":"thread"}));
    assert_eq!(frames[7]["params"]["threadId"], "thread");
    shutdown_compaction_peer(&dir, s)
}

#[test]
fn codex_compaction_queued_cancel_targets_only_the_authoritative_turn() -> io::Result<()> {
    let dir = TempDir::new()?;
    let mut steps = String::from(CODEX_AUDIT_THREAD);
    steps.push_str(&audit_finish_steps(6, "old"));
    steps.push_str(
        r#">
{"method":"turn/started","params":{"threadId":"thread","turn":{"id":"old"}}}
"#,
    );
    steps.push_str(&audit_list_steps(8));
    steps.push_str(&audit_list_steps(9));
    steps.push_str(
        r#"{"id":7,"result":{"turn":{"id":"correct"}}}
>
{"id":10,"result":{}}
{"method":"thread/compacted","params":{"threadId":"thread","turnId":"correct","summary":"Retained"}}
{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"correct","status":"completed"}}}
"#,
    );
    steps.push_str(&audit_finish_steps(11, "next"));
    steps.push_str(&audit_list_steps(12));
    let s = peer(&dir, CodexHarness.default_profile(), &steps)?;
    audit_connected(&s, "thread")?;
    audit_finish_turn(&s, "old")?;
    send(&s, C::CompactSession)?;
    compact_started(&s)?;

    // Drain the delayed start before cancelling, then release the compact acknowledgement.
    audit_list(&s)?;
    send(&s, C::CancelTurn)?;
    audit_list(&s)?;
    assert_eq!(
        next(&s)?,
        E::Compaction {
            in_progress: false,
            summary: Some("Retained".into())
        }
    );
    audit_completed(&s)?;
    audit_finish_turn(&s, "next")?;
    audit_list(&s)?;

    let frames = trace(&dir, &s)?;
    assert_rpc_methods(
        &frames[6..],
        &[
            "turn/start",
            "thread/compact/start",
            "thread/list",
            "thread/list",
            "turn/interrupt",
            "turn/start",
            "thread/list",
        ],
    );
    assert_eq!(
        frames[10]["params"],
        json!({"threadId":"thread","turnId":"correct"})
    );
    assert_eq!(frames[11]["params"]["threadId"], "thread");
    shutdown_compaction_peer(&dir, s)
}

#[test]
fn codex_compaction_recovers_only_when_interrupt_reports_an_unknown_turn() -> io::Result<()> {
    for binding in [
        r#"{"id":6,"result":{"turn":{"id":"compact"}}}"#,
        r#"{"id":6,"result":{}}
{"method":"turn/started","params":{"threadId":"thread","turn":{"id":"compact"}}}"#,
        r#"{"method":"turn/started","params":{"threadId":"thread","turn":{"id":"compact"}}}"#,
    ] {
        let dir = TempDir::new()?;
        let mut steps = format!("{CODEX_AUDIT_THREAD}>\n{binding}\n");
        steps.push_str(
            r#">
{"id":7,"error":{"code":-32603,"message":"interrupt failed"}}
>
{"id":8,"error":{"code":-32600,"message":"Unknown turn: compact"}}
"#,
        );
        steps.push_str(&audit_finish_steps(9, "next"));
        steps.push_str(&audit_list_steps(10));
        let s = peer(&dir, CodexHarness.default_profile(), &steps)?;
        audit_connected(&s, "thread")?;

        send(&s, C::CompactSession)?;
        compact_started(&s)?;
        send(&s, C::CancelTurn)?;
        assert_eq!(next(&s)?, status("interrupt failed", false, false));
        assert_eq!(next(&s)?, E::InterruptRejected(AiError::RequestFailed));
        send(&s, C::CompactSession)?;
        assert_eq!(
            next(&s)?,
            E::CommandError {
                option_id: None,
                message: AiError::TurnBusy
            }
        );

        send(&s, C::CancelTurn)?;
        let event = next(&s).map_err(|error| io::Error::other(format!("{binding}: {error}")))?;
        assert_eq!(event, E::CompactionInterrupted, "{binding}");
        assert_eq!(next(&s)?, E::TurnCancelled);
        audit_finish_turn(&s, "next")?;
        audit_list(&s)?;

        let frames = trace(&dir, &s)?;
        assert_rpc_methods(
            &frames[6..],
            &[
                "thread/compact/start",
                "turn/interrupt",
                "turn/interrupt",
                "turn/start",
                "thread/list",
            ],
        );
        for frame in &frames[7..=8] {
            assert_eq!(
                frame["params"],
                json!({"threadId":"thread","turnId":"compact"})
            );
        }
        assert_eq!(frames[9]["params"]["threadId"], "thread");
        shutdown_compaction_peer(&dir, s)?;
    }
    Ok(())
}

#[test]
fn codex_compaction_establishes_the_turn_over_a_missing_or_provisional_binding() -> io::Result<()> {
    let started =
        r#"{"method":"turn/started","params":{"threadId":"thread","turn":{"id":"provisional"}}}"#;
    let completed = r#"{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"correct","status":"completed"}}}"#;
    let empty_ack = r#"{"id":6,"result":{}}"#;
    let bound_ack = r#"{"id":6,"result":{"turnId":"correct"}}"#;
    let items = r#"{"method":"item/completed","params":{"threadId":"other","turnId":"foreign","item":{"type":"contextCompaction","id":"summary","summary":"Foreign"}}}
{"method":"item/completed","params":{"threadId":"thread","turnId":"correct","item":{"type":"contextCompaction","id":"summary","summary":"Retained"}}}
{"method":"turn/completed","params":{"threadId":"other","turn":{"id":"correct","status":"failed"}}}
{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"foreign","status":"failed"}}}
{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"provisional","status":"failed"}}}"#;
    let cases: [(&str, &[&str], Option<&str>); 4] = [
        (
            "item creates binding",
            &[empty_ack, items, completed],
            Some("Retained"),
        ),
        (
            "item corrects binding",
            &[started, empty_ack, items, completed],
            Some("Retained"),
        ),
        (
            "RPC corrects binding",
            &[started, bound_ack, completed],
            None,
        ),
        (
            "completion precedes empty acknowledgment",
            &[completed, empty_ack],
            None,
        ),
    ];
    for (case, frames, summary) in cases {
        let dir = TempDir::new()?;
        let steps = format!(
            "{CODEX_AUDIT_THREAD}>\n{}\n{}{}",
            frames.join("\n"),
            audit_finish_steps(7, "next"),
            audit_list_steps(8)
        );
        let s = peer(&dir, CodexHarness.default_profile(), &steps)?;
        audit_connected(&s, "thread")?;
        send(&s, C::CompactSession)?;
        compact_started(&s)?;
        let event = next(&s).map_err(|error| io::Error::other(format!("{case}: {error}")))?;
        assert_eq!(
            event,
            E::Compaction {
                in_progress: false,
                summary: summary.map(str::to_owned)
            },
            "{case}"
        );
        audit_completed(&s)?;
        audit_finish_turn(&s, "next")?;
        audit_list(&s)?;
        assert_rpc_methods(
            &trace(&dir, &s)?[6..],
            &["thread/compact/start", "turn/start", "thread/list"],
        );
        shutdown_compaction_peer(&dir, s)?;
    }
    Ok(())
}

#[test]
fn codex_compaction_releases_turn_on_legacy_completion_and_modern_failure() -> io::Result<()> {
    let dir = TempDir::new()?;
    let steps = format!(
        "{CODEX_AUDIT_THREAD}{}",
        r#"
>
{"id":6,"result":{}}
{"method":"thread/compacted","params":{"threadId":"other","summary":"foreign"}}
>
{"id":7,"result":{"data":[]}}
{"method":"thread/compacted","params":{"threadId":"thread","summary":"legacy summary"}}
>
{"method":"error","params":{"threadId":"thread","turnId":"stale","error":{"message":"old"}}}
{"method":"error","params":{"threadId":"thread","turnId":"compact","willRetry":true,"error":{"message":"Rate limit reached"}}}
{"method":"turn/started","params":{"threadId":"thread","turn":{"id":"compact"}}}
{"id":8,"result":{}}
{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"stale","status":"failed","error":{"message":"old"}}}}
{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"compact","status":"failed","error":{"message":"Quota exceeded","codexErrorInfo":"usageLimitExceeded"}}}}
>
{"id":9,"error":{"code":429,"message":"Try later"}}
>
{"id":10,"result":{"turn":{"id":"ready"}}}
{"method":"item/agentMessage/delta","params":{"threadId":"thread","turnId":"ready","delta":"real ready"}}
{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"ready","status":"completed"}}}
"#
    );
    let s = peer(&dir, CodexHarness.default_profile(), &steps)?;
    audit_connected(&s, "thread")?;
    send(&s, C::CompactSession)?;
    compact_started(&s)?;
    send(&s, C::CompactSession)?;
    assert_eq!(
        next(&s)?,
        E::CommandError {
            option_id: None,
            message: AiError::TurnBusy
        }
    );
    audit_list(&s)?;
    assert_eq!(
        next(&s)?,
        E::Compaction {
            in_progress: false,
            summary: Some("legacy summary".into())
        }
    );
    audit_completed(&s)?;
    send(&s, C::CompactSession)?;
    compact_started(&s)?;
    assert_eq!(next(&s)?, status("Rate limit reached", true, true));
    assert_eq!(next(&s)?, E::CompactionInterrupted);
    assert_eq!(next(&s)?, status("Quota exceeded", true, false));
    assert_eq!(next(&s)?, E::Error(AiError::TurnFailed));
    send(&s, C::CompactSession)?;
    compact_started(&s)?;
    assert_eq!(next(&s)?, E::CompactionInterrupted);
    assert_eq!(next(&s)?, status("Try later", true, false));
    assert_eq!(next(&s)?, E::Error(AiError::TurnStartFailed));
    audit_finish_turn(&s, "ready")?;
    let frames = trace(&dir, &s)?;
    for index in [6, 8, 9] {
        assert_eq!(frames[index]["method"], "thread/compact/start");
        assert_eq!(frames[index]["params"], json!({"threadId":"thread"}));
    }
    verify_teardown(&dir, s)
}

#[test]
fn codex_title_and_multiselect_aliases_are_scoped_to_the_open_thread() -> io::Result<()> {
    let dir = TempDir::new()?;
    let steps =
        CODEX_AUDIT_THREAD.replace(r#"{"id":"thread"}"#, r#"{"id":"thread","name":"Saved"}"#);
    let steps = format!(
        "{steps}{}",
        r#"
>
{"id":6,"result":{"turn":{"id":"turn"}}}
{"method":"thread/name/updated","params":{"threadId":"foreign","name":"Wrong"}}
{"method":"thread/name/updated","params":{"threadId":"thread","threadName":"Renamed"}}
{"method":"thread/name/updated","params":{"threadId":"thread","title":null}}
{"id":"ask","method":"item/tool/requestUserInput","params":{"threadId":"thread","turnId":"turn","questions":[{"id":"first","question":"First?","multiSelect":true},{"id":"second","question":"Second?","isMultiSelect":true},{"id":"third","question":"Third?"}]}}
>
{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"turn","status":"completed"}}}
"#
    );
    let s = peer(&dir, CodexHarness.default_profile(), &steps)?;
    assert!(matches!(next(&s)?, E::Connected { .. }));
    assert_eq!(next(&s)?, E::TitleUpdated("Saved".into()));
    assert_eq!(next(&s)?, E::ConfigOptionsUpdated(vec![]));
    assert_eq!(next(&s)?, E::CommandsUpdated(vec![]));
    send(&s, prompt("Ask me"))?;
    audit_started(&s, "turn")?;
    assert_eq!(next(&s)?, E::TitleUpdated("Renamed".into()));
    assert_eq!(next(&s)?, E::TitleUpdated(String::new()));
    for (prompt, multi_select, answers) in [
        ("First?", true, vec!["one", "two"]),
        ("Second?", true, vec!["three", "four"]),
        ("Third?", false, vec!["five"]),
    ] {
        let E::QuestionRequested(question) = next(&s)? else {
            panic!("expected question")
        };
        assert_eq!(question.prompt, prompt);
        assert_eq!(question.multi_select, multi_select);
        send(
            &s,
            C::RespondQuestion {
                request_id: question.request_id,
                answers: answers.into_iter().map(str::to_owned).collect(),
            },
        )?;
    }
    audit_completed(&s)?;
    assert_eq!(
        trace(&dir, &s)?[7]["result"]["answers"]["first"]["answers"],
        json!(["one", "two"])
    );
    verify_teardown(&dir, s)
}

#[test]
fn codex_manual_compaction_cancels_after_turn_binding_and_ignores_late_ack() -> io::Result<()> {
    let dir = TempDir::new()?;
    let steps = format!(
        "{CODEX_AUDIT_THREAD}{}",
        r#"
>
>
{"id":7,"result":{"data":[]}}
{"method":"turn/started","params":{"threadId":"thread","turn":{"id":"manual"}}}
>
{"id":8,"result":{}}
{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"manual","status":"interrupted"}}}
>
{"id":6,"error":{"message":"late error from cancelled compaction"}}
{"id":9,"result":{}}
{"method":"turn/started","params":{"threadId":"thread","turn":{"id":"next"}}}
{"method":"thread/compacted","params":{"threadId":"thread","turnId":"manual","summary":"stale summary"}}
{"method":"item/completed","params":{"threadId":"thread","turnId":"next","item":{"type":"contextCompaction","id":"summary","summary":"Retained"}}}
{"method":"thread/compacted","params":{"threadId":"thread","turnId":"next","summary":"Retained"}}
{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"next","status":"completed"}}}
"#
    );
    let s = peer(&dir, CodexHarness.default_profile(), &steps)?;
    audit_connected(&s, "thread")?;
    send(&s, C::CompactSession)?;
    compact_started(&s)?;
    send(&s, C::CancelTurn)?;
    audit_list(&s)?;
    assert_eq!(next(&s)?, E::CompactionInterrupted);
    assert_eq!(next(&s)?, E::TurnCancelled);
    send(&s, C::CompactSession)?;
    compact_started(&s)?;
    assert_eq!(
        next(&s)?,
        E::Compaction {
            in_progress: false,
            summary: Some("Retained".into())
        }
    );
    audit_completed(&s)?;
    let frames = trace(&dir, &s)?;
    assert_eq!(frames[8]["method"], "turn/interrupt");
    assert_eq!(
        frames[8]["params"],
        json!({"threadId":"thread","turnId":"manual"})
    );
    verify_teardown(&dir, s)
}

#[test]
fn codex_compaction_settles_from_terminal_rpc_result_without_notifications() -> io::Result<()> {
    let dir = TempDir::new()?;
    let steps = format!(
        "{CODEX_AUDIT_THREAD}{}",
        r#"
>
{"id":6,"result":{"turn":{"id":"done","status":"completed","summary":"Compacted"}}}
>
{"id":7,"result":{"turn":{"id":"failed","status":"failed","error":{"message":"Try again","codexErrorInfo":"usageLimitExceeded"}}}}
>
{"id":8,"result":{"status":"cancelled"}}
>
{"id":9,"result":{"turn":{"id":"ready","status":"completed"}}}
"#
    );
    let s = peer(&dir, CodexHarness.default_profile(), &steps)?;
    audit_connected(&s, "thread")?;

    send(&s, C::CompactSession)?;
    compact_started(&s)?;
    assert_eq!(
        next(&s)?,
        E::Compaction {
            in_progress: false,
            summary: Some("Compacted".into())
        }
    );
    audit_completed(&s)?;

    send(&s, C::CompactSession)?;
    compact_started(&s)?;
    assert_eq!(next(&s)?, E::CompactionInterrupted);
    assert_eq!(next(&s)?, status("Try again", true, false));
    assert_eq!(next(&s)?, E::Error(AiError::TurnFailed));

    send(&s, C::CompactSession)?;
    compact_started(&s)?;
    assert_eq!(next(&s)?, E::CompactionInterrupted);
    assert_eq!(next(&s)?, E::TurnCancelled);

    send(&s, prompt("ready"))?;
    audit_started(&s, "ready")?;
    audit_completed(&s)?;
    verify_teardown(&dir, s)
}

#[test]
fn acp_passes_mcp_servers_through_each_open_and_redacts_rejected_compaction() -> io::Result<()> {
    let servers = json!([
        {"name":"local","command":"my-server","args":["--stdio"],"env":[{"name":"CUSTOM","value":"hidden-value"}]},
        {"type":"http","name":"http","url":"https://example.invalid/mcp","headers":[{"name":"X-Other","value":"another-hidden-value"}]},
        {"type":"sse","name":"sse","url":"https://example.invalid/events","headers":[]}
    ]);
    let mut profile = DshHarness.default_profile();
    let legacy = serde_json::to_value(&profile)?;
    assert!(legacy.get("mcp_servers").is_none());
    assert!(
        serde_json::from_value::<HarnessProfile>(legacy.clone())?
            .mcp_servers
            .is_empty()
    );
    let mut saved = legacy;
    saved["mcp_servers"] = servers.clone();
    profile = serde_json::from_value(saved)?;
    assert_eq!(serde_json::to_value(&profile)?["mcp_servers"], servers);
    assert!(!format!("{profile:?}").contains("hidden-value"));
    for load in [false, true] {
        let dir = TempDir::new()?;
        let init = json!({
            "id": 1,
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": {
                    "loadSession": load,
                    "sessionCapabilities": {"resume": {}}
                }
            }
        });
        let steps = format!(
            ">\n{init}\n{}",
            r#"
>
{"id":2,"result":{"sessionId":"first"}}
>
{"method":"session/update","params":{"sessionId":"foreign","update":{"sessionUpdate":"session_info_update","title":"Wrong"}}}
{"method":"session/update","params":{"sessionId":"saved","update":{"sessionUpdate":"session_info_update","title":"Saved ACP"}}}
{"id":3,"result":{}}
>
{"method":"session/update","params":{"sessionId":"foreign","update":{"sessionUpdate":"error","message":"stale"}}}
{"method":"session/update","params":{"sessionId":"saved","update":{"sessionUpdate":"error","message":"Too many requests","willRetry":true}}}
{"id":4,"error":{"code":429,"message":"Rate limited while using hidden-value"}}
>
{"id":5,"result":{"stopReason":"end_turn","summary":"ACP summary"}}
>
{"id":6,"result":{"sessionId":"fresh"}}
"#
        );
        let s = peer(&dir, profile.clone(), &steps)?;
        audit_connected(&s, "first")?;
        send(
            &s,
            C::ResumeSession {
                session_id: "saved".into(),
            },
        )?;
        audit_connected(&s, "saved")?;
        assert_eq!(next(&s)?, E::TitleUpdated("Saved ACP".into()));
        send(&s, C::CompactSession)?;
        compact_started(&s)?;
        assert_eq!(next(&s)?, status("Too many requests", true, true));
        assert_eq!(next(&s)?, E::CompactionInterrupted);
        assert_eq!(next(&s)?, status("[redacted]", true, false));
        assert_eq!(next(&s)?, E::Error(AiError::TurnFailed));
        send(&s, C::CompactSession)?;
        compact_started(&s)?;
        assert_eq!(
            next(&s)?,
            E::Compaction {
                in_progress: false,
                summary: Some("ACP summary".into())
            }
        );
        assert_eq!(
            next(&s)?,
            E::TurnCompleted {
                session_id: Some("saved".into())
            }
        );
        send(&s, C::NewSession)?;
        audit_connected(&s, "fresh")?;
        let frames = trace(&dir, &s)?;
        for (index, method) in [
            (1, "session/new"),
            (
                2,
                if load {
                    "session/load"
                } else {
                    "session/resume"
                },
            ),
            (5, "session/new"),
        ] {
            assert_eq!(frames[index]["method"], method);
            assert_eq!(frames[index]["params"]["mcpServers"], servers);
        }
        assert_eq!(frames[3]["method"], "session/prompt");
        assert_eq!(
            frames[3]["params"]["prompt"],
            json!([{"type":"text","text":"/compact"}])
        );
        verify_teardown(&dir, s)?;
    }
    Ok(())
}
