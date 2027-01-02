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
    let stale_then_confirmed = format!(
        r#"{STALE_COMPACT_START}
{COMPACT_EMPTY_ACK}
{{"method":"turn/started","params":{{"threadId":"thread","turn":{{"id":"compact"}}}}}}"#
    );
    for binding in [
        r#"{"id":6,"result":{"turn":{"id":"compact"}}}"#,
        r#"{"id":6,"result":{}}
{"method":"turn/started","params":{"threadId":"thread","turn":{"id":"compact"}}}"#,
        r#"{"method":"turn/started","params":{"threadId":"thread","turn":{"id":"compact"}}}
{"id":6,"result":{}}
{"method":"turn/started","params":{"threadId":"thread","turn":{"id":"compact"}}}"#,
        &stale_then_confirmed,
    ] {
        let dir = TempDir::new()?;
        let mut steps = format!("{CODEX_AUDIT_THREAD}>\n{binding}\n");
        steps.push_str(
            r#"{"method":"thread/name/updated","params":{"threadId":"thread","threadName":"Bound"}}
>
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
        assert_eq!(next(&s)?, E::TitleUpdated("Bound".into()));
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
    let scoped_completion = r#"{"method":"thread/compacted","params":{"threadId":"thread","turnId":"correct","summary":"Retained"}}"#;
    let empty_ack = r#"{"id":6,"result":{}}"#;
    let bound_ack = r#"{"id":6,"result":{"turnId":"correct"}}"#;
    let items = r#"{"method":"item/completed","params":{"threadId":"other","turnId":"foreign","item":{"type":"contextCompaction","id":"summary","summary":"Foreign"}}}
{"method":"item/completed","params":{"threadId":"thread","turnId":"correct","item":{"type":"contextCompaction","id":"summary","summary":"Retained"}}}
{"method":"turn/completed","params":{"threadId":"other","turn":{"id":"correct","status":"failed"}}}
{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"foreign","status":"failed"}}}
{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"provisional","status":"failed"}}}"#;
    let cases: [(&str, &[&str], Option<&str>); 6] = [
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
        (
            "completion corrects provisional binding before empty acknowledgment",
            &[started, completed, empty_ack],
            None,
        ),
        (
            "scoped legacy completion corrects provisional binding",
            &[empty_ack, started, scoped_completion],
            Some("Retained"),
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
        let pid = s.pid().expect("live Codex peer");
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
        assert_eq!(s.pid(), Some(pid), "{case}");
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
{"id":8,"result":{"turnId":"compact"}}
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
{"method":"item/started","params":{"threadId":"thread","turnId":"manual","item":{"type":"contextCompaction","id":"summary"}}}
{"id":6,"result":{}}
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

const COMPACT_BOUND_ACK: &str = r#"{"id":6,"result":{"turnId":"correct"}}"#;
const COMPACT_EMPTY_ACK: &str = r#"{"id":6,"result":{}}"#;
const COMPACT_START: &str =
    r#"{"method":"turn/started","params":{"threadId":"thread","turn":{"id":"correct"}}}"#;
const COMPACT_ITEM_START: &str = r#"{"method":"item/started","params":{"threadId":"thread","turnId":"correct","item":{"type":"contextCompaction","id":"summary"}}}"#;
const COMPACT_DONE: &str = r#"{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"correct","status":"completed"}}}"#;
const COMPACT_FAILURE: &str = r#"{"method":"error","params":{"threadId":"thread","turnId":"correct","willRetry":false,"error":{"message":"Compaction failed"}}}"#;

const STALE_COMPACT_START: &str =
    r#"{"method":"turn/started","params":{"threadId":"thread","turn":{"id":"stale"}}}"#;
const STALE_COMPACT_FAILURE: &str = r#"{"method":"error","params":{"threadId":"thread","turnId":"stale","error":{"message":"Stale failure"}}}"#;

const REAL_COMPACTED: &str = r#"{"method":"thread/compacted","params":{"threadId":"thread","turnId":"correct","summary":"Real summary"}}"#;
const STALE_COMPACTED: &str = r#"{"method":"thread/compacted","params":{"threadId":"thread","turnId":"stale-0","summary":"Stale 0"}}"#;
const REAL_COMPACT_DONE: &str = r#"{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"correct","status":"completed","summary":"Real summary"}}}"#;
const OVER_REPLAY_BYTE_LIMIT: usize = 16_777_217;

#[derive(Clone, Copy, Debug)]
enum CompactionPairSize {
    Wire,
    ReplayPayload,
}

#[test]
fn codex_compaction_retains_first_scoped_completion_at_replay_capacity() -> io::Result<()> {
    assert_first_scoped_completion_survives_replay(None)
}

#[test]
fn codex_compaction_retains_first_scoped_completion_at_replay_byte_limit() -> io::Result<()> {
    for bytes in [16_777_216, OVER_REPLAY_BYTE_LIMIT] {
        assert_first_scoped_completion_survives_replay(Some((
            CompactionPairSize::ReplayPayload,
            bytes,
        )))?;
    }
    Ok(())
}

#[test]
fn codex_compaction_retains_first_scoped_completion_over_wire_pair_limit() -> io::Result<()> {
    assert_first_scoped_completion_survives_replay(Some((
        CompactionPairSize::Wire,
        OVER_REPLAY_BYTE_LIMIT,
    )))
}

#[test]
fn codex_compaction_replays_oversized_item_and_completion_after_empty_ack() -> io::Result<()> {
    for completion in [REAL_COMPACTED, REAL_COMPACT_DONE] {
        assert_oversized_compaction_pair([COMPACT_ITEM_START, completion], COMPACT_EMPTY_ACK)?;
    }
    Ok(())
}

#[test]
fn codex_compaction_replays_oversized_item_and_completion_after_bound_ack() -> io::Result<()> {
    for completion in [REAL_COMPACTED, REAL_COMPACT_DONE] {
        assert_oversized_compaction_pair([COMPACT_ITEM_START, completion], COMPACT_BOUND_ACK)?;
    }
    Ok(())
}

#[test]
fn codex_compaction_replays_correct_oversized_completion_after_stale_one() -> io::Result<()> {
    assert_oversized_compaction_pair([STALE_COMPACTED, REAL_COMPACTED], COMPACT_BOUND_ACK)
}

fn assert_oversized_compaction_pair(pair: [&str; 2], ack: &str) -> io::Result<()> {
    for size in [CompactionPairSize::Wire, CompactionPairSize::ReplayPayload] {
        assert_compaction_peer(pair, Some((size, OVER_REPLAY_BYTE_LIMIT)), "", ack)?;
    }
    Ok(())
}

fn append_padded_compaction_pair(
    steps: &mut String,
    pair: [&str; 2],
    size: CompactionPairSize,
    target: usize,
    remaining_bytes: usize,
) -> io::Result<()> {
    const PADDING_PREFIX: &str = r#","padding":""#;
    const PADDING_SUFFIX: &str = r#""}}"#;

    // Measure both encodings with empty padding. ASCII padding grows both equally.
    let empty_padding = pair.map(|frame| {
        let prefix = frame
            .strip_suffix("}}")
            .expect("notification params object");
        format!("{prefix}{PADDING_PREFIX}{PADDING_SUFFIX}")
    });
    let wire_overhead = empty_padding.iter().map(String::len).sum::<usize>();
    let mut replay_overhead = 0;
    for frame in &empty_padding {
        let frame: Value = serde_json::from_str(frame)?;
        replay_overhead += serde_json::to_vec(&(&frame["method"], &frame["params"]))?.len();
    }
    let envelope_bytes = wire_overhead - replay_overhead;
    let wire_target = match size {
        CompactionPairSize::Wire => target,
        CompactionPairSize::ReplayPayload => target + envelope_bytes,
    };
    let padding = wire_target - wire_overhead;
    steps.reserve(wire_target + 2 + remaining_bytes);

    let mut wire_bytes = 0;
    for (frame, pad_bytes) in empty_padding
        .into_iter()
        .zip([padding / 2, padding - padding / 2])
    {
        let start = steps.len();
        steps.push_str(frame.strip_suffix(PADDING_SUFFIX).expect("empty padding"));
        steps.extend(std::iter::repeat_n('x', pad_bytes));
        steps.push_str(PADDING_SUFFIX);
        wire_bytes += steps.len() - start;
        steps.push('\n');
    }
    let measured = match size {
        CompactionPairSize::Wire => wire_bytes,
        CompactionPairSize::ReplayPayload => wire_bytes - envelope_bytes,
    };
    assert_eq!(measured, target, "{size:?}");
    Ok(())
}

fn assert_first_scoped_completion_survives_replay(
    pair_size: Option<(CompactionPairSize, usize)>,
) -> io::Result<()> {
    use std::fmt::Write as _;

    let mut stale_tail = String::new();
    // MAX_PENDING_REQUESTS (128) stale completions put pressure on the first completion.
    for index in 1..128 {
        writeln!(
            stale_tail,
            "{}",
            json!({
                "method": "thread/compacted",
                "params": {
                    "threadId": "thread",
                    "turnId": format!("stale-{index}"),
                    "summary": format!("Stale {index}"),
                },
            })
        )
        .map_err(io::Error::other)?;
    }
    assert_compaction_peer(
        [REAL_COMPACTED, STALE_COMPACTED],
        pair_size,
        &stale_tail,
        COMPACT_EMPTY_ACK,
    )
}

fn assert_compaction_peer(
    pair: [&str; 2],
    pair_size: Option<(CompactionPairSize, usize)>,
    stale_tail: &str,
    ack: &str,
) -> io::Result<()> {
    use std::fmt::Write as _;

    let dir = TempDir::new()?;
    let tail = format!(
        "{stale_tail}{}{ack}\n{}{}",
        audit_list_steps(7),
        audit_finish_steps(8, "next"),
        audit_list_steps(9),
    );
    let mut steps = format!("{CODEX_AUDIT_THREAD}>\n");
    if let Some((size, bytes)) = pair_size {
        append_padded_compaction_pair(&mut steps, pair, size, bytes, tail.len())?;
    } else {
        writeln!(steps, "{}\n{}", pair[0], pair[1]).map_err(io::Error::other)?;
    }
    steps.push_str(&tail);

    let s = peer(&dir, CodexHarness.default_profile(), &steps)?;
    drop(steps);
    audit_connected(&s, "thread")?;
    let pid = s.pid().expect("live Codex peer");
    send(&s, C::CompactSession)?;
    compact_started(&s)?;
    audit_list(&s)?;
    let case = format!("{pair_size:?}, {pair:?}, {ack}");
    let event = next(&s).map_err(|error| io::Error::other(format!("{case}: {error}")))?;
    assert_eq!(
        event,
        E::Compaction {
            in_progress: false,
            summary: Some("Real summary".into())
        },
        "{case}"
    );
    audit_completed(&s)?;
    audit_finish_turn(&s, "next")?;
    audit_list(&s)?;
    assert_eq!(s.pid(), Some(pid));
    assert_rpc_methods(
        &trace(&dir, &s)?[6..],
        &[
            "thread/compact/start",
            "thread/list",
            "turn/start",
            "thread/list",
        ],
    );
    shutdown_compaction_peer(&dir, s)
}

#[test]
fn codex_compaction_cancel_retargets_after_interrupt_ack_and_retires_stale_turn() -> io::Result<()>
{
    let dir = TempDir::new()?;
    let steps = format!(
        r#"{CODEX_AUDIT_THREAD}>
{}{COMPACT_EMPTY_ACK}
{STALE_COMPACT_START}
>
{{"id":8,"result":{{}}}}
{COMPACT_ITEM_START}
>
{{"id":9,"result":{{}}}}
{{"method":"turn/completed","params":{{"threadId":"thread","turn":{{"id":"correct","status":"interrupted"}}}}}}
>
{{"id":10,"result":{{}}}}
{{"method":"thread/compacted","params":{{"threadId":"thread","turnId":"stale","summary":"Stale summary"}}}}
{}{{"method":"thread/compacted","params":{{"threadId":"thread","turnId":"fresh","summary":"Fresh summary"}}}}
{}{}"#,
        audit_list_steps(7),
        audit_list_steps(11),
        audit_finish_steps(12, "next"),
        audit_list_steps(13),
    );
    let s = peer(&dir, CodexHarness.default_profile(), &steps)?;
    audit_connected(&s, "thread")?;
    let pid = s.pid().expect("live Codex peer");
    send(&s, C::CompactSession)?;
    compact_started(&s)?;
    // The list request releases the compact ACK after the worker handles cancel.
    send(&s, C::CancelTurn)?;
    audit_list(&s)?;
    assert_eq!(next(&s)?, E::CompactionInterrupted);
    assert_eq!(next(&s)?, E::TurnCancelled);

    send(&s, C::CompactSession)?;
    compact_started(&s)?;
    // The unbound compaction would settle on the delayed completion if stale were still eligible.
    audit_list(&s)?;
    assert_eq!(
        next(&s)?,
        E::Compaction {
            in_progress: false,
            summary: Some("Fresh summary".into())
        }
    );
    audit_completed(&s)?;
    audit_finish_turn(&s, "next")?;
    audit_list(&s)?;
    assert_eq!(s.pid(), Some(pid));
    let frames = trace(&dir, &s)?;
    let frames = &frames[6..];
    assert_rpc_methods(
        frames,
        &[
            "thread/compact/start",
            "thread/list",
            "turn/interrupt",
            "turn/interrupt",
            "thread/compact/start",
            "thread/list",
            "turn/start",
            "thread/list",
        ],
    );
    for (id, frame) in (6..=13).zip(frames) {
        assert_eq!(frame["id"], id);
    }
    assert_eq!(
        frames[2]["params"],
        json!({"threadId":"thread","turnId":"stale"})
    );
    assert_eq!(
        frames[3]["params"],
        json!({"threadId":"thread","turnId":"correct"})
    );
    shutdown_compaction_peer(&dir, s)
}

#[test]
fn codex_compaction_cancel_uses_post_ack_turn_identity() -> io::Result<()> {
    for (case, start_before_cancel, start_after_cancel, confirmation, cancel_after_start) in [
        (
            "stale start before cancel, then compaction item",
            STALE_COMPACT_START,
            "",
            COMPACT_ITEM_START,
            false,
        ),
        (
            "cancel before stale start, then compaction item",
            "",
            STALE_COMPACT_START,
            COMPACT_ITEM_START,
            false,
        ),
        (
            "stale start before cancel, then correct start",
            STALE_COMPACT_START,
            "",
            COMPACT_START,
            false,
        ),
        (
            "same-ID confirmation after cancel",
            COMPACT_START,
            "",
            COMPACT_START,
            false,
        ),
        (
            "cancel before ACK and correct start",
            "",
            "",
            COMPACT_START,
            false,
        ),
        (
            "cancel after ACK and correct start",
            "",
            "",
            COMPACT_START,
            true,
        ),
    ] {
        let dir = TempDir::new()?;
        let (before_last_barrier, after_last_barrier) = if cancel_after_start {
            (confirmation, "")
        } else {
            ("", confirmation)
        };
        // Each list drains prior frames. The second witnesses queued cancel before a
        // delayed start, and the fourth separates the empty ACK from confirmation or cancel.
        let steps = format!(
            r#"{CODEX_AUDIT_THREAD}>
{start_before_cancel}
{}{}{start_after_cancel}
{}{COMPACT_EMPTY_ACK}
{before_last_barrier}
{}{after_last_barrier}
>
{{"id":11,"result":{{}}}}
{{"method":"turn/completed","params":{{"threadId":"thread","turn":{{"id":"correct","status":"interrupted"}}}}}}
{}{}"#,
            audit_list_steps(7),
            audit_list_steps(8),
            audit_list_steps(9),
            audit_list_steps(10),
            audit_finish_steps(12, "next"),
            audit_list_steps(13),
        );
        let s = peer(&dir, CodexHarness.default_profile(), &steps)?;
        audit_connected(&s, "thread")?;
        let pid = s.pid().expect("live Codex peer");
        send(&s, C::CompactSession)?;
        compact_started(&s)?;
        audit_list(&s)?;
        if !cancel_after_start {
            send(&s, C::CancelTurn)?;
        }
        for _ in 0..3 {
            audit_list(&s).map_err(|error| io::Error::other(format!("{case}: {error}")))?;
        }
        if cancel_after_start {
            send(&s, C::CancelTurn)?;
        }
        assert_eq!(next(&s)?, E::CompactionInterrupted, "{case}");
        assert_eq!(next(&s)?, E::TurnCancelled, "{case}");
        audit_finish_turn(&s, "next")?;
        audit_list(&s)?;
        assert_eq!(s.pid(), Some(pid), "{case}");
        let trace = trace(&dir, &s)?;
        let frames = &trace[6..];
        assert_rpc_methods(
            frames,
            &[
                "thread/compact/start",
                "thread/list",
                "thread/list",
                "thread/list",
                "thread/list",
                "turn/interrupt",
                "turn/start",
                "thread/list",
            ],
        );
        assert_eq!(frames[5]["id"], 11, "{case}");
        assert_eq!(
            frames[5]["params"],
            json!({"threadId":"thread","turnId":"correct"}),
            "{case}"
        );
        shutdown_compaction_peer(&dir, s)?;
    }
    Ok(())
}

#[test]
fn codex_compaction_replays_scoped_error_after_stale_start_and_empty_ack() -> io::Result<()> {
    assert_compaction_replays_error(STALE_COMPACT_START, COMPACT_EMPTY_ACK)
}

#[test]
fn codex_compaction_replays_only_the_corroborated_error_after_empty_ack() -> io::Result<()> {
    let early_events = format!("{COMPACT_START}\n{STALE_COMPACT_FAILURE}\n{COMPACT_ITEM_START}");
    assert_compaction_replays_error(&early_events, COMPACT_EMPTY_ACK)
}

#[test]
fn codex_compaction_replays_scoped_error_after_full_buffer() -> io::Result<()> {
    // MAX_PENDING_REQUESTS (128) terminal errors fill the replay buffer.
    let stale_errors = (0..128)
        .map(|index| {
            json!({
                "method": "error",
                "params": {
                    "threadId": "thread",
                    "turnId": format!("stale-{index}"),
                    "willRetry": false,
                    "error": {"message": "Stale failure"},
                },
            })
            .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert_compaction_replays_error(&stale_errors, COMPACT_BOUND_ACK)?;

    let early_events = format!("{stale_errors}\n{COMPACT_ITEM_START}");
    assert_compaction_replays_error(&early_events, COMPACT_EMPTY_ACK)
}

fn assert_compaction_replays_error(early_events: &str, ack: &str) -> io::Result<()> {
    let dir = TempDir::new()?;
    let steps = format!(
        "{CODEX_AUDIT_THREAD}>\n{early_events}\n{}{COMPACT_FAILURE}\n{ack}\n{}{}",
        audit_list_steps(7),
        audit_finish_steps(8, "next"),
        audit_list_steps(9),
    );
    let s = peer(&dir, CodexHarness.default_profile(), &steps)?;
    audit_connected(&s, "thread")?;
    let pid = s.pid().expect("live Codex peer");
    send(&s, C::CompactSession)?;
    compact_started(&s)?;
    audit_list(&s)?;
    assert_eq!(next(&s)?, E::CompactionInterrupted);
    assert_eq!(next(&s)?, status("Compaction failed", false, false));
    assert_eq!(next(&s)?, E::Error(AiError::PeerError));
    audit_finish_turn(&s, "next")?;
    audit_list(&s)?;
    assert_eq!(s.pid(), Some(pid));
    assert_rpc_methods(
        &trace(&dir, &s)?[6..],
        &[
            "thread/compact/start",
            "thread/list",
            "turn/start",
            "thread/list",
        ],
    );
    shutdown_compaction_peer(&dir, s)
}

#[test]
fn codex_compaction_discards_unretired_stale_events_before_authoritative_ack() -> io::Result<()> {
    let stale_error = STALE_COMPACT_FAILURE;
    let stale_completions = r#"{"method":"item/started","params":{"threadId":"thread","turnId":"stale","item":{"type":"contextCompaction","id":"stale-summary"}}}
{"method":"item/completed","params":{"threadId":"thread","turnId":"stale","item":{"type":"contextCompaction","id":"stale-summary","summary":"Stale item summary"}}}
{"method":"thread/compacted","params":{"threadId":"thread","turnId":"stale","summary":"Stale thread summary"}}
{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"stale","status":"completed"}}}"#;
    let thread_retry = r#"{"method":"error","params":{"threadId":"thread","willRetry":true,"error":{"message":"Compaction retry"}}}"#;
    for (case, pre_ack, cancel, expects_retry) in [
        (
            "start, then cancel",
            STALE_COMPACT_START.to_owned(),
            true,
            false,
        ),
        (
            "error, then start and cancel",
            format!("{stale_error}\n{STALE_COMPACT_START}"),
            true,
            false,
        ),
        ("error only", stale_error.to_owned(), false, false),
        (
            "stale starts exceed replay capacity before cancel",
            [STALE_COMPACT_START; 129].join("\n"), // MAX_PENDING_REQUESTS (128) plus one.
            true,
            false,
        ),
        (
            "start, error, completions, and thread-scoped retry",
            format!("{STALE_COMPACT_START}\n{stale_error}\n{stale_completions}\n{thread_retry}"),
            false,
            true,
        ),
    ] {
        let dir = TempDir::new()?;
        let mut steps = format!("{CODEX_AUDIT_THREAD}>\n{pre_ack}\n{}", audit_list_steps(7));
        let mut methods = vec!["thread/compact/start", "thread/list"];
        let next_id = if cancel {
            steps.push_str(&audit_list_steps(8));
            methods.push("thread/list");
            steps.push_str(&format!(
                "{COMPACT_BOUND_ACK}\n>\n\
                 {{\"id\":9,\"result\":{{}}}}\n\
                 {{\"method\":\"turn/completed\",\"params\":{{\"threadId\":\"thread\",\"turn\":{{\"id\":\"correct\",\"status\":\"interrupted\"}}}}}}\n"
            ));
            methods.push("turn/interrupt");
            10
        } else {
            steps.push_str(&format!("{COMPACT_BOUND_ACK}\n{COMPACT_DONE}\n"));
            8
        };
        steps.push_str(&audit_finish_steps(next_id, "next"));
        steps.push_str(&audit_list_steps(next_id + 1));
        methods.extend(["turn/start", "thread/list"]);
        let s = peer(&dir, CodexHarness.default_profile(), &steps)?;
        audit_connected(&s, "thread")?;
        let pid = s.pid().expect("live Codex peer");
        send(&s, C::CompactSession)?;
        compact_started(&s)?;
        audit_list(&s)?;
        if cancel {
            send(&s, C::CancelTurn)?;
            audit_list(&s)?;
            assert_eq!(next(&s)?, E::CompactionInterrupted, "{case}");
            assert_eq!(next(&s)?, E::TurnCancelled, "{case}");
        } else {
            if expects_retry {
                assert_eq!(next(&s)?, status("Compaction retry", false, true), "{case}");
            }
            assert_eq!(
                next(&s)?,
                E::Compaction {
                    in_progress: false,
                    summary: None
                },
                "{case}"
            );
            audit_completed(&s)?;
        }
        audit_finish_turn(&s, "next")?;
        audit_list(&s)?;
        assert_eq!(s.pid(), Some(pid), "{case}");
        let frames = trace(&dir, &s)?;
        assert_rpc_methods(&frames[6..], &methods);
        if cancel {
            assert_eq!(
                frames[9]["params"],
                json!({"threadId":"thread","turnId":"correct"})
            );
        }
        shutdown_compaction_peer(&dir, s)?;
    }
    Ok(())
}

#[test]
fn codex_compaction_settles_from_scoped_terminal_errors_in_wire_order() -> io::Result<()> {
    let provisional =
        r#"{"method":"turn/started","params":{"threadId":"thread","turn":{"id":"provisional"}}}"#;
    let retired = r#"{"method":"turn/started","params":{"threadId":"thread","turn":{"id":"retired"}}}
{"method":"error","params":{"threadId":"thread","turnId":"retired","error":{"message":"Retired failure"}}}"#;
    let foreign = r#"{"method":"error","params":{"threadId":"other","turnId":"correct","error":{"message":"Foreign"}}}"#;
    let conflicting_ids = r#"{"method":"error","params":{"threadId":"thread","turnId":"correct","turn":{"id":"other"},"error":{"message":"Conflicting IDs"}}}"#;
    let malformed_nested_id = r#"{"method":"error","params":{"threadId":"thread","turn":{"id":42},"error":{"message":"Malformed turn ID"}}}"#;
    let conflicting_turn = r#"{"method":"error","params":{"threadId":"thread","turnId":"other","error":{"message":"Conflicting turn"}}}"#;
    let failure_for_unbound_turn = r#"{"method":"error","params":{"threadId":"thread","turnId":"correct","error":{"message":"Wrong turn after provisional start"}}}"#;
    let provisional_failure = r#"{"method":"error","params":{"threadId":"thread","turnId":"provisional","error":{"message":"Compaction failed"}}}"#;
    let unrelated_retry = r#"{"method":"error","params":{"threadId":"thread","turnId":"unrelated","willRetry":true,"error":{"message":"Unrelated retry"}}}"#;
    let bound = COMPACT_BOUND_ACK;
    let empty = COMPACT_EMPTY_ACK;
    let failure = COMPACT_FAILURE;
    let retired_empty = r#"{"id":7,"result":{}}"#;
    enum FollowUp {
        Prompt,
        CancelThenPrompt,
        RetiredThenCancel,
    }
    use FollowUp::{CancelThenPrompt, Prompt, RetiredThenCancel};

    let cases: [(&str, &[&str], &[&str], FollowUp); 11] = [
        (
            "bound-error",
            &[],
            &[bound, conflicting_turn, failure],
            CancelThenPrompt,
        ),
        ("error-bound", &[failure], &[bound], CancelThenPrompt),
        (
            "empty-error",
            &[],
            &[empty, unrelated_retry, failure],
            Prompt,
        ),
        ("error-empty", &[failure], &[empty], CancelThenPrompt),
        (
            "empty-error-cancel",
            &[],
            &[empty, failure],
            CancelThenPrompt,
        ),
        (
            "provisional-error-bound",
            &[provisional, failure],
            &[bound],
            CancelThenPrompt,
        ),
        (
            "error-provisional-bound",
            &[failure, provisional],
            &[bound],
            CancelThenPrompt,
        ),
        (
            "error-provisional-empty",
            &[failure, provisional],
            &[empty],
            CancelThenPrompt,
        ),
        (
            "empty-start-error",
            &[],
            &[empty, COMPACT_START, conflicting_turn, failure],
            CancelThenPrompt,
        ),
        (
            "empty-provisional-error",
            &[],
            &[
                empty,
                provisional,
                failure_for_unbound_turn,
                provisional_failure,
            ],
            CancelThenPrompt,
        ),
        (
            "retired-start-error-empty",
            &[retired, failure],
            &[retired_empty],
            RetiredThenCancel,
        ),
    ];
    for (case, before_barrier, after_barrier, follow_up) in cases {
        let dir = TempDir::new()?;
        let mut steps = String::from(CODEX_AUDIT_THREAD);
        let has_retired_turn = matches!(follow_up, RetiredThenCancel);
        let compact_id = 6 + u64::from(has_retired_turn);
        if has_retired_turn {
            // Exercise the retired-ID guard separately from the unretired stale cases.
            steps.push_str(&audit_finish_steps(6, "retired"));
        }
        steps.push_str(&format!(
            ">\n{foreign}\n{conflicting_ids}\n{malformed_nested_id}\n"
        ));
        let mut next_id = compact_id + 1;
        let mut methods = vec!["thread/compact/start"];
        if !before_barrier.is_empty() {
            steps.push_str(&before_barrier.join("\n"));
            steps.push('\n');
            steps.push_str(&audit_list_steps(next_id));
            next_id += 1;
            methods.push("thread/list");
        }
        steps.push_str(&after_barrier.join("\n"));
        steps.push('\n');
        steps.push_str(&audit_finish_steps(next_id, "next"));
        steps.push_str(&audit_list_steps(next_id + 1));
        methods.extend(["turn/start", "thread/list"]);
        let s = peer(&dir, CodexHarness.default_profile(), &steps)?;
        audit_connected(&s, "thread")?;
        let pid = s.pid().expect("live Codex peer");
        if has_retired_turn {
            audit_finish_turn(&s, "retired")?;
        }
        send(&s, C::CompactSession)?;
        compact_started(&s)?;
        if !before_barrier.is_empty() {
            audit_list(&s)?;
        }
        for expected in [
            E::CompactionInterrupted,
            status("Compaction failed", false, false),
            E::Error(AiError::PeerError),
        ] {
            let event = next(&s).map_err(|error| io::Error::other(format!("{case}: {error}")))?;
            assert_eq!(event, expected, "{case}");
        }
        if !matches!(follow_up, Prompt) {
            send(&s, C::CancelTurn)?;
        }
        audit_finish_turn(&s, "next")?;
        audit_list(&s)?;
        assert_eq!(s.pid(), Some(pid), "{case}");
        assert_rpc_methods(
            &trace(&dir, &s)?[6 + usize::from(has_retired_turn)..],
            &methods,
        );
        shutdown_compaction_peer(&dir, s)?;
    }
    Ok(())
}

#[test]
fn codex_compaction_queued_cancel_waits_for_ack_and_respects_replayed_completion() -> io::Result<()>
{
    let summary = r#"{"method":"item/completed","params":{"threadId":"thread","turnId":"correct","item":{"type":"contextCompaction","id":"summary","summary":"Retained"}}}"#;
    let thread_summary = r#"{"method":"item/completed","params":{"threadId":"thread","item":{"type":"contextCompaction","id":"summary","summary":"Retained"}}}"#;
    let scoped =
        r#"{"method":"thread/compacted","params":{"threadId":"thread","turnId":"correct"}}"#;
    let thread_only = r#"{"method":"thread/compacted","params":{"threadId":"thread"}}"#;
    let replay_cases = [COMPACT_BOUND_ACK, COMPACT_EMPTY_ACK]
        .into_iter()
        .flat_map(|ack| {
            [scoped, thread_only, COMPACT_DONE].map(|completion| (ack, Some(completion)))
        });
    let cases = std::iter::once((COMPACT_EMPTY_ACK, None)).chain(replay_cases);
    for (ack, completion) in cases {
        let case = format!("ack {ack}, pre-ack completion {completion:?}");
        let dir = TempDir::new()?;
        let mut steps = format!(
            "{CODEX_AUDIT_THREAD}>\n{}{}",
            audit_list_steps(7),
            audit_list_steps(8)
        );
        let mut methods = vec![
            "thread/compact/start",
            "thread/list",
            "thread/list",
            "thread/list",
        ];
        let next_id = if let Some(completion) = completion {
            let summary = if ack == COMPACT_BOUND_ACK && completion == thread_only {
                thread_summary
            } else {
                summary
            };
            steps.push_str(&format!(
                "{COMPACT_START}\n{summary}\n{completion}\n{}{ack}\n",
                audit_list_steps(9)
            ));
            10
        } else {
            steps.push_str(&format!(
                "{ack}\n{}{COMPACT_START}\n>\
                 \n{{\"id\":10,\"error\":{{\"code\":-32600,\"message\":\"Turn already finished\"}}}}\n",
                audit_list_steps(9)
            ));
            methods.push("turn/interrupt");
            11
        };
        steps.push_str(&audit_finish_steps(next_id, "next"));
        steps.push_str(&audit_list_steps(next_id + 1));
        methods.extend(["turn/start", "thread/list"]);
        let s = peer(&dir, CodexHarness.default_profile(), &steps)?;
        audit_connected(&s, "thread")?;
        let pid = s.pid().expect("live Codex peer");
        send(&s, C::CompactSession)?;
        compact_started(&s)?;
        audit_list(&s)?;
        send(&s, C::CancelTurn)?;
        audit_list(&s)?;
        audit_list(&s)?;
        if completion.is_some() {
            assert_eq!(
                next(&s)?,
                E::Compaction {
                    in_progress: false,
                    summary: Some("Retained".into())
                },
                "{case}"
            );
            audit_completed(&s)?;
        } else {
            assert_eq!(next(&s)?, E::CompactionInterrupted, "{case}");
            assert_eq!(next(&s)?, E::TurnCancelled, "{case}");
        }
        audit_finish_turn(&s, "next")?;
        audit_list(&s)?;
        assert_eq!(s.pid(), Some(pid), "{case}");
        let frames = trace(&dir, &s)?;
        assert_rpc_methods(&frames[6..], &methods);
        if completion.is_none() {
            assert_eq!(
                frames[10]["params"],
                json!({"threadId":"thread","turnId":"correct"})
            );
        }
        shutdown_compaction_peer(&dir, s)?;
    }
    Ok(())
}

#[test]
fn codex_compaction_queued_cancel_interrupts_on_live_scoped_completion() -> io::Result<()> {
    let dir = TempDir::new()?;
    let steps = format!(
        r#"{CODEX_AUDIT_THREAD}>
{}{}{COMPACT_EMPTY_ACK}
{}{{"method":"thread/compacted","params":{{"threadId":"thread","turnId":"correct","summary":"Retained"}}}}
>
>
{{"id":10,"error":{{"code":-32600,"message":"Turn already finished"}}}}
{{"id":11,"result":{{"data":[]}}}}
{}{}"#,
        audit_list_steps(7),
        audit_list_steps(8),
        audit_list_steps(9),
        audit_finish_steps(12, "next"),
        audit_list_steps(13),
    );
    let s = peer(&dir, CodexHarness.default_profile(), &steps)?;
    audit_connected(&s, "thread")?;
    let pid = s.pid().expect("live Codex peer");
    send(&s, C::CompactSession)?;
    compact_started(&s)?;
    audit_list(&s)?;
    send(&s, C::CancelTurn)?;
    audit_list(&s)?;
    audit_list(&s)?;
    assert_eq!(
        next(&s)?,
        E::Compaction {
            in_progress: false,
            summary: Some("Retained".into())
        }
    );
    audit_completed(&s)?;
    // Release the interrupt rejection only after observing successful completion.
    audit_list(&s)?;
    audit_finish_turn(&s, "next")?;
    audit_list(&s)?;
    assert_eq!(s.pid(), Some(pid));
    let frames = trace(&dir, &s)?;
    assert_rpc_methods(
        &frames[6..],
        &[
            "thread/compact/start",
            "thread/list",
            "thread/list",
            "thread/list",
            "turn/interrupt",
            "thread/list",
            "turn/start",
            "thread/list",
        ],
    );
    assert_eq!(frames[10]["id"], 10);
    assert_eq!(
        frames[10]["params"],
        json!({"threadId":"thread","turnId":"correct"})
    );
    shutdown_compaction_peer(&dir, s)
}

#[test]
fn codex_compaction_settles_from_scoped_terminal_error_during_pending_cancel() -> io::Result<()> {
    let dir = TempDir::new()?;
    let steps = format!(
        r#"{CODEX_AUDIT_THREAD}>
{lists}{{"method":"error","params":{{"threadId":"thread","turnId":"correct","willRetry":true,"error":{{"message":"Retry"}}}}}}
{COMPACT_FAILURE}
{COMPACT_BOUND_ACK}
>
{{"id":6,"error":{{"message":"Late compact rejection"}}}}
{COMPACT_START}
{COMPACT_FAILURE}
{{"method":"error","params":{{"threadId":"thread","turnId":"second","error":{{"message":"Second failure"}}}}}}
{{"id":9,"result":{{"turnId":"second"}}}}
{}{}"#,
        audit_finish_steps(10, "next"),
        audit_list_steps(11),
        lists = [audit_list_steps(7), audit_list_steps(8)].concat(),
    );
    let s = peer(&dir, CodexHarness.default_profile(), &steps)?;
    audit_connected(&s, "thread")?;
    let pid = s.pid().expect("live Codex peer");
    send(&s, C::CompactSession)?;
    compact_started(&s)?;
    audit_list(&s)?;
    send(&s, C::CancelTurn)?;
    audit_list(&s)?;
    assert_eq!(next(&s)?, E::CompactionInterrupted);
    assert_eq!(next(&s)?, status("Compaction failed", false, false));
    assert_eq!(next(&s)?, E::Error(AiError::PeerError));

    send(&s, C::CompactSession)?;
    compact_started(&s)?;
    assert_eq!(next(&s)?, E::CompactionInterrupted);
    assert_eq!(next(&s)?, status("Second failure", false, false));
    assert_eq!(next(&s)?, E::Error(AiError::PeerError));
    audit_finish_turn(&s, "next")?;
    audit_list(&s)?;
    assert_eq!(s.pid(), Some(pid));
    assert_rpc_methods(
        &trace(&dir, &s)?[6..],
        &[
            "thread/compact/start",
            "thread/list",
            "thread/list",
            "thread/compact/start",
            "turn/start",
            "thread/list",
        ],
    );
    shutdown_compaction_peer(&dir, s)
}

#[test]
fn codex_normal_turn_settles_from_scoped_terminal_error_before_start_response() -> io::Result<()> {
    let dir = TempDir::new()?;
    let approval = audit_command_approval(json!("early"), "current");
    let stale_approval = audit_command_approval(json!("stale-early"), "unretired");
    let steps = format!(
        r#"{CODEX_AUDIT_THREAD}>
{{"method":"error","params":{{"threadId":"thread","turnId":"current","willRetry":true,"error":{{"message":"Retry"}}}}}}
{approval}
{{"method":"error","params":{{"threadId":"thread","turnId":"current","error":{{"message":"Prompt failed"}}}}}}
>
{{"id":6,"result":{{"turn":{{"id":"current"}}}}}}
>
{{"id":6,"error":{{"message":"Late start rejection"}}}}
{stale_approval}
{{"method":"error","params":{{"threadId":"thread","turnId":"unretired","error":{{"message":"Unretired stale failure"}}}}}}
>
{{"id":7,"result":{{"turn":{{"id":"next"}}}}}}
{{"method":"error","params":{{"threadId":"thread","turnId":"current","error":{{"message":"Stale"}}}}}}
{{"method":"error","params":{{"threadId":"thread","error":{{"message":"Unscoped"}}}}}}
{{"method":"error","params":{{"threadId":"thread","turnId":"next","error":{{"message":"Next failure"}}}}}}
{}{}"#,
        audit_finish_steps(8, "ready"),
        audit_list_steps(9),
    );
    let s = peer(&dir, ask(CodexHarness.default_profile()), &steps)?;
    audit_connected(&s, "thread")?;
    send(&s, prompt("current"))?;
    audit_started(&s, "current")?;
    assert_eq!(next(&s)?, status("Retry", false, true));
    assert_eq!(next(&s)?, status("Prompt failed", false, false));
    assert_eq!(next(&s)?, E::Error(AiError::PeerError));
    send(&s, C::CancelTurn)?;
    send(&s, prompt("next"))?;
    audit_started(&s, "next")?;
    assert_eq!(next(&s)?, status("Next failure", false, false));
    assert_eq!(next(&s)?, E::Error(AiError::PeerError));
    audit_finish_turn(&s, "ready")?;
    audit_list(&s)?;
    let frames = trace(&dir, &s)?;
    assert_rpc_methods(&frames[6..7], &["turn/start"]);
    assert_eq!(frames[7], audit_rejection(json!("early")));
    assert_rpc_methods(&frames[8..9], &["turn/start"]);
    assert_eq!(frames[9], audit_rejection(json!("stale-early")));
    assert_rpc_methods(&frames[10..], &["turn/start", "thread/list"]);
    shutdown_compaction_peer(&dir, s)
}
