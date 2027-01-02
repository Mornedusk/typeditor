use super::*;

const CODEX_INIT: &str = r#"
>
{"id":1,"result":{}}
>
>
>
>
>
{"id":2,"result":{"data":[]}}
{"id":3,"result":{"data":[]}}
"#;

const CODEX_OPEN: &str = r#"{"id":4,"result":{"thread":{"id":"thread"}}}"#;

#[test]
fn codex_reports_only_pending_approvals_resolved_by_the_current_thread() -> io::Result<()> {
    let dir = TempDir::new()?;
    let steps = format!(
        r#"{CODEX_INIT}{{"id":5,"result":{{"requirements":null}}}}
{CODEX_OPEN}
>
{{"id":"approval","method":"item/commandExecution/requestApproval","params":{{"threadId":"thread","turnId":"current","command":"check"}}}}
{{"id":"question","method":"item/tool/requestUserInput","params":{{"threadId":"thread","turnId":"current","questions":[{{"id":"choice","question":"Continue?"}}]}}}}
{{"method":"serverRequest/resolved","params":{{"threadId":"thread","requestId":"question"}}}}
{{"id":6,"result":{{"turn":{{"id":"current"}}}}}}
{{"method":"serverRequest/resolved","params":{{"threadId":"foreign","requestId":"approval"}}}}
{{"method":"item/agentMessage/delta","params":{{"threadId":"thread","turnId":"current","delta":"still pending"}}}}
{{"method":"serverRequest/resolved","params":{{"threadId":"thread","requestId":"question"}}}}
{{"method":"serverRequest/resolved","params":{{"threadId":"thread","requestId":"approval"}}}}
{{"method":"serverRequest/resolved","params":{{"threadId":"thread","requestId":"approval"}}}}
{{"id":"answered","method":"item/fileChange/requestApproval","params":{{"threadId":"thread","turnId":"current"}}}}
>
>
{{"method":"serverRequest/resolved","params":{{"threadId":"thread","requestId":"answered"}}}}
{{"method":"turn/completed","params":{{"threadId":"thread","turn":{{"id":"current","status":"completed"}}}}}}
"#
    );
    let session = peer(&dir, ask(CodexHarness.default_profile()), &steps)?;
    audit_connected(&session, "thread")?;
    send(&session, prompt("resolve"))?;
    audit_started(&session, "current")?;
    let E::ApprovalRequested(approval) = next(&session)? else {
        panic!("expected open approval");
    };
    let E::QuestionRequested(question) = next(&session)? else {
        panic!("expected question before the current thread resolves approval");
    };
    assert_eq!(next(&session)?, E::TextDelta("still pending".into()));
    assert_eq!(
        next(&session)?,
        E::ApprovalResolved {
            request_id: approval.request_id.clone()
        }
    );
    let E::ApprovalRequested(answered) = next(&session)? else {
        panic!("expected a distinct approval after the duplicate resolution");
    };
    send(
        &session,
        C::RespondApproval {
            request_id: approval.request_id,
            option_id: "accept".into(),
        },
    )?;
    assert_eq!(
        next(&session)?,
        E::CommandError {
            option_id: None,
            message: AiError::ApprovalExpired
        }
    );
    send(
        &session,
        C::RespondQuestion {
            request_id: question.request_id,
            answers: vec!["yes".into()],
        },
    )?;
    send(
        &session,
        C::RespondApproval {
            request_id: answered.request_id,
            option_id: "accept".into(),
        },
    )?;
    audit_completed(&session)?;
    let frames = trace(&dir, &session)?;
    assert_eq!(
        frames[7..],
        [
            json!({"id":"question","result":{"answers":{"choice":{"answers":["yes"]}}}}),
            json!({"id":"answered","result":{"decision":"accept"}}),
        ]
    );
    verify_teardown(&dir, session)
}

#[test]
fn codex_waits_for_policy_before_enabling_full_access_on_new_turns() -> io::Result<()> {
    let dir = TempDir::new()?;
    let steps = format!(
        r#"{CODEX_INIT}{CODEX_OPEN}
>
{{"id":5,"result":{{"requirements":null}}}}
{{"id":6,"result":{{"turn":{{"id":"pending"}}}}}}
{{"id":"manual","method":"item/commandExecution/requestApproval","params":{{"threadId":"thread","turnId":"pending","command":"check"}}}}
>
{{"method":"turn/completed","params":{{"threadId":"thread","turn":{{"id":"pending","status":"completed"}}}}}}
>
{{"id":"stale","method":"item/commandExecution/requestApproval","params":{{"threadId":"thread","turnId":"pending"}}}}
{{"id":"foreign","method":"item/commandExecution/requestApproval","params":{{"threadId":"other","turnId":"current"}}}}
{{"id":"resolved","method":"item/commandExecution/requestApproval","params":{{"threadId":"thread","turnId":"current"}}}}
{{"method":"serverRequest/resolved","params":{{"threadId":"thread","requestId":"resolved"}}}}
{{"method":"item/started","params":{{"threadId":"thread","turnId":"current","item":{{"type":"contextCompaction","id":"compact"}}}}}}
{{"method":"item/completed","params":{{"threadId":"thread","turnId":"pending","item":{{"type":"contextCompaction","id":"stale"}}}}}}
{{"method":"thread/compacted","params":{{"threadId":"other","summary":"foreign"}}}}
{{"method":"thread/compacted","params":{{"threadId":"thread"}}}}
{{"id":"command","method":"item/commandExecution/requestApproval","params":{{"threadId":"thread","turnId":"current","availableDecisions":["accept"]}}}}
{{"id":7,"result":{{"turn":{{"id":"current"}}}}}}
>
>
>
{{"method":"item/completed","params":{{"threadId":"thread","turnId":"current","item":{{"type":"contextCompaction","id":"compact","summary":"Retained notes"}}}}}}
{{"method":"item/agentMessage/delta","params":{{"threadId":"thread","turnId":"current","delta":"after compaction"}}}}
{{"method":"item/started","params":{{"threadId":"thread","turnId":"current","item":{{"type":"contextCompaction","id":"compact"}}}}}}
{{"method":"item/completed","params":{{"threadId":"thread","turnId":"current","item":{{"type":"contextCompaction","id":"compact"}}}}}}
{{"id":"file","method":"item/fileChange/requestApproval","params":{{"threadId":"thread","turnId":"current"}}}}
{{"id":"permissions","method":"item/permissions/requestApproval","params":{{"threadId":"thread","turnId":"current","permissions":{{"network":{{"enabled":true}}}}}}}}
{{"id":"decline","method":"item/commandExecution/requestApproval","params":{{"threadId":"thread","turnId":"current","availableDecisions":["decline"]}}}}
{{"id":"unsupported","method":"item/commandExecution/requestApproval","params":{{"threadId":"thread","turnId":"current","availableDecisions":["acceptForSession"]}}}}
>
>
>
>
{{"method":"turn/completed","params":{{"threadId":"thread","turn":{{"id":"current","status":"completed"}}}}}}
{{"id":"idle","method":"item/fileChange/requestApproval","params":{{"threadId":"thread","turnId":"current"}}}}
>
>
{{"id":8,"result":{{"data":[]}}}}
"#
    );
    let session = peer(&dir, CodexHarness.default_profile(), &steps)?;
    audit_connected(&session, "thread")?;
    send(&session, prompt("before policy"))?;
    audit_started(&session, "pending")?;
    let E::ApprovalRequested(manual) = next(&session)? else {
        panic!("expected manual approval for the turn started before policy");
    };
    send(
        &session,
        C::RespondApproval {
            request_id: manual.request_id,
            option_id: "accept".into(),
        },
    )?;
    audit_completed(&session)?;

    send(&session, prompt("after policy"))?;
    audit_started(&session, "current")?;
    assert_eq!(
        next(&session)?,
        E::Compaction {
            in_progress: true,
            summary: None
        }
    );
    assert_eq!(
        next(&session)?,
        E::Compaction {
            in_progress: false,
            summary: None
        }
    );
    assert_eq!(
        next(&session)?,
        E::Compaction {
            in_progress: false,
            summary: Some("Retained notes".into())
        }
    );
    assert_eq!(next(&session)?, E::TextDelta("after compaction".into()));
    audit_completed(&session)?;
    audit_list(&session)?;
    let frames = trace(&dir, &session)?;
    assert!(frames[6]["params"].get("approvalPolicy").is_none());
    assert!(frames[6]["params"].get("sandboxPolicy").is_none());
    assert_eq!(frames[8]["params"]["approvalPolicy"], "never");
    assert_eq!(
        frames[8]["params"]["sandboxPolicy"],
        json!({"type":"dangerFullAccess"})
    );
    for id in ["stale", "foreign", "idle", "unsupported"] {
        assert!(frames.contains(&audit_rejection(json!(id))));
    }
    for id in ["command", "file"] {
        assert!(frames.contains(&json!({"id":id,"result":{"decision":"accept"}})));
    }
    assert!(frames.iter().all(|frame| frame["id"] != "resolved"));
    assert!(frames.contains(&json!({"id":"permissions","result":{"permissions":{"network":{"enabled":true}},"scope":"turn"}})));
    assert!(frames.contains(&json!({"id":"decline","result":{"decision":"decline"}})));
    verify_teardown(&dir, session)
}

#[test]
fn codex_full_access_respects_requirements_and_older_peers() -> io::Result<()> {
    let cases = [
        (
            json!({"result":{"requirements":{"allowedSandboxModes":[]}}}),
            false,
        ),
        (
            json!({"result":{"requirements":{"allowedSandboxModes":["future-mode"]}}}),
            false,
        ),
        (
            json!({"result":{"requirements":{"allowedApprovalPolicies":[]}}}),
            false,
        ),
        (
            json!({"result":{"requirements":{"allowedApprovalPolicies":["future-policy"]}}}),
            false,
        ),
        (
            json!({"result":{"requirements":{"allowedApprovalPolicies":["on-request"]}}}),
            false,
        ),
        (
            json!({"result":{"requirements":{"allowedPermissionProfiles":{}}}}),
            false,
        ),
        (
            json!({"result":{"requirements":{"allowedSandboxModes":["danger-full-access"],"allowedApprovalPolicies":["never"]}}}),
            true,
        ),
        (json!({"result":{}}), true),
        (
            json!({"error":{"code":-32601,"message":"unsupported"}}),
            true,
        ),
    ];
    for (mut policy, unrestricted) in cases {
        let dir = TempDir::new()?;
        policy["id"] = json!(5);
        let steps = format!(
            "{CODEX_INIT}{policy}\n{CODEX_OPEN}\n{}{}",
            audit_finish_steps(6, "current"),
            audit_list_steps(7)
        );
        let session = peer(&dir, CodexHarness.default_profile(), &steps)?;
        assert!(matches!(next(&session)?, E::Connected { .. }));
        assert!(matches!(next(&session)?, E::ConfigOptionsUpdated(_)));
        assert!(matches!(next(&session)?, E::CommandsUpdated(_)));
        audit_finish_turn(&session, "current")?;
        audit_list(&session)?;
        let frames = trace(&dir, &session)?;
        let params = &frames[6]["params"];
        assert_eq!(
            params.get("approvalPolicy"),
            unrestricted.then(|| json!("never")).as_ref(),
            "{policy}"
        );
        assert_eq!(
            params.get("sandboxPolicy"),
            unrestricted
                .then(|| json!({"type":"dangerFullAccess"}))
                .as_ref(),
            "{policy}"
        );
        verify_teardown(&dir, session)?;
    }
    Ok(())
}

#[test]
fn codex_full_access_keeps_managed_approval_interactive() -> io::Result<()> {
    let dir = TempDir::new()?;
    let steps = format!(
        r#"{CODEX_INIT}
{{"id":5,"result":{{"requirements":{{"allowedSandboxModes":["read-only","workspace-write"],"allowedApprovalPolicies":["on-request"]}}}}}}
{{"id":4,"result":{{"thread":{{"id":"thread"}},"sandbox":{{"type":"readOnly"}}}}}}
>
{{"id":6,"result":{{"turn":{{"id":"managed"}}}}}}
{{"id":"approval","method":"item/commandExecution/requestApproval","params":{{"threadId":"thread","turnId":"managed","command":"check","availableDecisions":["decline"]}}}}
>
{{"method":"turn/completed","params":{{"threadId":"thread","turn":{{"id":"managed","status":"completed"}}}}}}
"#
    );
    let session = peer(&dir, CodexHarness.default_profile(), &steps)?;
    assert!(matches!(next(&session)?, E::Connected { .. }));
    assert!(matches!(next(&session)?, E::ConfigOptionsUpdated(_)));
    assert_eq!(next(&session)?, E::CommandsUpdated(vec![]));
    send(&session, prompt("managed"))?;
    audit_started(&session, "managed")?;
    let E::ApprovalRequested(request) = next(&session)? else {
        panic!("expected managed approval to reach the user");
    };
    assert_eq!(
        request
            .options
            .iter()
            .map(|option| option.id.as_str())
            .collect::<Vec<_>>(),
        ["decline"]
    );
    send(
        &session,
        C::RespondApproval {
            request_id: request.request_id.clone(),
            option_id: "accept".into(),
        },
    )?;
    assert_eq!(
        next(&session)?,
        E::CommandError {
            option_id: None,
            message: AiError::UnknownOption
        }
    );
    send(
        &session,
        C::RespondApproval {
            request_id: request.request_id,
            option_id: "decline".into(),
        },
    )?;
    audit_completed(&session)?;
    let frames = trace(&dir, &session)?;
    assert!(frames[6]["params"].get("approvalPolicy").is_none());
    assert_eq!(
        frames[6]["params"]["sandboxPolicy"],
        json!({"type":"readOnly"})
    );
    assert_eq!(
        frames[7],
        json!({"id":"approval","result":{"decision":"decline"}})
    );
    verify_teardown(&dir, session)
}

#[test]
fn acp_full_access_selects_valid_advertised_options_and_preserves_compaction() -> io::Result<()> {
    let dir = TempDir::new()?;
    let session = peer(
        &dir,
        DshHarness.default_profile(),
        r#"
>
{"id":1,"result":{"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"list":{}}}}}
>
{"id":2,"result":{"sessionId":"s"}}
>
{"id":"permit","method":"session/request_permission","params":{"sessionId":"s","toolCall":{},"options":[{"optionId":"once","kind":"allow_once"},{"optionId":"always","kind":"allow_always"}]}}
{"id":"once","method":"session/request_permission","params":{"sessionId":"s","toolCall":{},"options":[{"optionId":"","kind":"allow_always"},{"optionId":"yes","kind":"allow_once"}]}}
{"id":"invalid","method":"session/request_permission","params":{"sessionId":"s","toolCall":{},"options":[{"optionId":"","kind":"allow_always"},{"optionId":"odd","kind":"unknown"}]}}
{"id":"duplicate","method":"session/request_permission","params":{"sessionId":"s","toolCall":{},"options":[{"optionId":"same","kind":"allow_always"},{"optionId":"same","kind":"reject_always"}]}}
{"id":"foreign","method":"session/request_permission","params":{"sessionId":"other","toolCall":{},"options":[{"optionId":"yes","kind":"allow_always"}]}}
>
>
>
>
>
{"method":"session/update","params":{"sessionId":"other","update":{"sessionUpdate":"compaction_update","compactionId":"foreign","status":"completed"}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"compaction_update","compactionId":"bad","status":"unknown"}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"compaction_summary_chunk","compactionId":"first","content":{"type":"text","text":"Retained "}}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"compaction_summary_chunk","compactionId":"wrong","content":{"type":"text","text":"wrong"}}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"compaction_summary_chunk","compactionId":"first","content":{"type":"text","text":"章节"}}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"compaction_update","compactionId":"first","status":"completed"}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"compaction_update","compactionId":"first","status":"completed","summary":"duplicate"}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"compaction_update","compactionId":"second","status":"completed","summary":[{"type":"text","text":"New summary"}]}}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"compaction_update","compactionId":"failed","status":"failed","summary":"should not publish"}}}
>
{"id":"cancel","method":"session/request_permission","params":{"sessionId":"s","toolCall":{},"options":[{"optionId":"yes","kind":"allow_always"}]}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"compaction_update","compactionId":"cancelled","status":"completed"}}}
>
{"id":3,"result":{"stopReason":"cancelled"}}
{"id":"idle","method":"session/request_permission","params":{"sessionId":"s","toolCall":{},"options":[{"optionId":"yes","kind":"allow_always"}]}}
>
>
{"id":4,"result":{"sessions":[]}}
"#,
    )?;
    assert!(matches!(next(&session)?, E::Connected { .. }));
    assert!(matches!(next(&session)?, E::ConfigOptionsUpdated(_)));
    assert_eq!(next(&session)?, E::CommandsUpdated(vec![]));
    send(&session, prompt("permissions"))?;
    assert_eq!(next(&session)?, E::TurnStarted { turn_id: None });
    assert_eq!(
        next(&session)?,
        E::Compaction {
            in_progress: true,
            summary: None
        }
    );
    assert_eq!(
        next(&session)?,
        E::Compaction {
            in_progress: false,
            summary: Some("Retained 章节".into())
        }
    );
    assert_eq!(
        next(&session)?,
        E::Compaction {
            in_progress: false,
            summary: Some("New summary".into())
        }
    );
    assert_eq!(next(&session)?, E::CompactionInterrupted);
    send(&session, C::CancelTurn)?;
    assert_eq!(next(&session)?, E::TurnCancelled);
    audit_list(&session)?;
    let frames = trace(&dir, &session)?;
    assert_eq!(
        frames[0]["params"]["clientCapabilities"]["session"]["compaction"],
        json!({})
    );
    for (id, option) in [("permit", "always"), ("once", "yes")] {
        assert!(frames.contains(&json!({"jsonrpc":"2.0","id":id,"result":{"outcome":{"outcome":"selected","optionId":option}}})));
    }
    for id in ["invalid", "duplicate", "foreign", "cancel", "idle"] {
        assert!(frames.contains(
            &json!({"jsonrpc":"2.0","id":id,"result":{"outcome":{"outcome":"cancelled"}}})
        ));
    }
    verify_teardown(&dir, session)
}
