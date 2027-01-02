use super::*;
use crate::{
    CommandKind, ConfigOption, ContextUsage, HistoryToolCall, SessionCapabilities, SlashCommand,
};

fn assert_empty_open(s: &LiveSession, expected: E) -> io::Result<()> {
    assert_eq!(next(s)?, expected);
    assert_eq!(next(s)?, E::ConfigOptionsUpdated(vec![]));
    assert_eq!(next(s)?, E::CommandsUpdated(vec![]));
    Ok(())
}

fn assert_shutdown(dir: &TempDir, s: LiveSession) -> io::Result<()> {
    let lock = peer_lease(dir)?;
    send(&s, C::Shutdown)?;
    assert_eq!(next(&s)?, E::Disconnected(None));
    assert_eq!(s.pid(), None);
    assert!(lock.try_lock().is_ok());
    Ok(())
}

#[test]
fn acp_load_history_is_an_ordered_snapshot_before_the_next_live_turn() -> io::Result<()> {
    let dir = TempDir::new()?;
    let s = peer(
        &dir,
        DshHarness.default_profile(),
        r#"
>
{"id":1,"result":{"protocolVersion":1,"agentInfo":{"name":"History ACP"},"agentCapabilities":{"loadSession":true}}}
>
{"id":2,"result":{"sessionId":"new"}}
>
{"method":"session/update","params":{"sessionId":"foreign","update":{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"Foreign prompt"}}}}
{"method":"session/update","params":{"sessionId":"saved","update":{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"Read "}}}}
{"method":"session/update","params":{"sessionId":"saved","update":{"sessionUpdate":"user_message_chunk","content":[{"type":"text","text":"the "},{"type":"text","text":"draft"}]}}}
{"method":"session/update","params":{"sessionId":"saved","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"Check "}}}}
{"method":"session/update","params":{"sessionId":"saved","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"the source."}}}}
{"method":"session/update","params":{"sessionId":"saved","update":{"sessionUpdate":"tool_call","toolCallId":"edit","title":"Edit draft","kind":"edit","cwd":"book","rawInput":"doc.typ","rawOutput":"Bea","locations":[{"path":"doc.typ","line":4}],"status":"in_progress","content":[{"type":"diff","path":"doc.typ","oldText":"old","newText":"new"},{"type":"terminal","exitCode":7}]}}}
{"method":"session/update","params":{"sessionId":"saved","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Draft read."}}}}
{"method":"session/update","params":{"sessionId":"foreign","update":{"sessionUpdate":"tool_call_update","toolCallId":"edit","title":"Foreign tool"}}}
{"method":"session/update","params":{"sessionId":"saved","update":{"sessionUpdate":"plan","entries":[{"content":"Read draft","status":"completed","priority":"high"},{"content":"Check draft","status":"in_progress","priority":"low"}]}}}
{"method":"session/update","params":{"sessionId":"saved","update":{"sessionUpdate":"tool_call_update","toolCallId":"edit","rawOutput":"rer FAKE_SENTINEL","status":"completed"}}}
{"method":"session/update","params":{"sessionId":"saved","update":{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"Summarize it."}}}}
{"method":"session/update","params":{"sessionId":"saved","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Draft "}}}}
{"method":"session/update","params":{"sessionId":"saved","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"summary."}}}}
{"method":"session/update","params":{"sessionId":"foreign","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"foreign"}]}}}
{"method":"session/update","params":{"sessionId":"saved","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"inspect","description":"Inspect a file","input":{"hint":"path"}}]}}}
{"method":"session/update","params":{"sessionId":"saved","update":{"sessionUpdate":"current_mode_update","currentModeId":"review"}}}
{"method":"session/update","params":{"sessionId":"saved","update":{"sessionUpdate":"usage_update","used":8,"size":16}}}
{"id":3,"result":{"configOptions":[{"id":"mode","name":"Mode","currentValue":"write"}]}}
>
{"method":"session/update","params":{"sessionId":"saved","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Fresh reply"}}}}
{"id":4,"result":{"stopReason":"end_turn"}}
>
{"method":"session/update","params":{"sessionId":"missing","update":{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"Discard the prompt."}}}}
{"method":"session/update","params":{"sessionId":"missing","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Discard the reply."}}}}
{"id":5,"error":{"code":-32603,"message":"Missing session"}}
>
{"method":"session/update","params":{"sessionId":"saved","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Still here"}}}}
{"id":6,"result":{"stopReason":"end_turn"}}
"#,
    )?;
    let connected = |id: &str| E::Connected {
        session_id: id.into(),
        agent_name: "History ACP".into(),
        capabilities: SessionCapabilities {
            supports_resume_session: true,
            supports_cancel: true,
            ..SessionCapabilities::default()
        },
    };
    assert_empty_open(&s, connected("new"))?;
    send(
        &s,
        C::ResumeSession {
            session_id: "saved".into(),
        },
    )?;
    assert_eq!(next(&s)?, connected("saved"));
    let mode = |current_value: &str| {
        E::ConfigOptionsUpdated(vec![ConfigOption {
            id: "mode".into(),
            name: ConfigName::Peer("Mode".into()),
            category: ConfigCategory::Mode,
            current_value: current_value.into(),
            choices: vec![],
        }])
    };
    assert_eq!(next(&s)?, mode("write"));
    assert_eq!(
        next(&s)?,
        E::CommandsUpdated(vec![SlashCommand {
            trigger: '/',
            name: "inspect".into(),
            description: "Inspect a file".into(),
            argument_hint: Some("path".into()),
            kind: CommandKind::Command,
        }])
    );
    assert_eq!(next(&s)?, mode("review"));
    assert_eq!(
        next(&s)?,
        E::UsageUpdated(ContextUsage {
            used_tokens: 8,
            max_tokens: 16,
            percent: Some(50.0),
        })
    );
    assert_eq!(
        next(&s)?,
        E::HistoryLoaded(vec![
            HistoryTurn {
                prompt: "Read the draft".into(),
                segments: vec![
                    HistorySegment::Thinking("Check the source.".into()),
                    HistorySegment::Tool(Box::new(HistoryToolCall {
                        call_id: Some("edit".into()),
                        name: "Edit draft".into(),
                        detail: "doc.typ".into(),
                        status: Some("completed".into()),
                        input: Some("doc.typ".into()),
                        output: Some("[REDACTED]\ndoc.typ".into()),
                        exit_code: Some(7),
                        kind: ToolKind::Edit,
                        cwd: Some("book".into()),
                        locations: vec![ToolLocation {
                            path: "doc.typ".into(),
                            line: Some(4)
                        }],
                        diff: Some("doc.typ\n---\nold\n+++\nnew".into()),
                    })),
                    HistorySegment::Text("Draft read.".into()),
                    HistorySegment::Plan(vec![
                        PlanStep {
                            content: "Read draft".into(),
                            status: PlanStepStatus::Completed
                        },
                        PlanStep {
                            content: "Check draft".into(),
                            status: PlanStepStatus::InProgress
                        },
                    ]),
                ],
            },
            HistoryTurn {
                prompt: "Summarize it.".into(),
                segments: vec![HistorySegment::Text("Draft summary.".into())],
            },
        ])
    );
    send(&s, prompt("continue"))?;
    assert_eq!(next(&s)?, E::TurnStarted { turn_id: None });
    assert_eq!(next(&s)?, E::TextDelta("Fresh reply".into()));
    assert_eq!(
        next(&s)?,
        E::TurnCompleted {
            session_id: Some("saved".into())
        }
    );
    send(
        &s,
        C::ResumeSession {
            session_id: "missing".into(),
        },
    )?;
    assert_eq!(
        next(&s)?,
        super::session_status::status("Missing session", false, false)
    );
    assert_eq!(next(&s)?, E::SessionSwitchFailed(AiError::SwitchFailed));
    send(&s, prompt("retry"))?;
    assert_eq!(next(&s)?, E::TurnStarted { turn_id: None });
    assert_eq!(next(&s)?, E::TextDelta("Still here".into()));
    assert_eq!(
        next(&s)?,
        E::TurnCompleted {
            session_id: Some("saved".into())
        }
    );
    let frames = trace(&dir, &s)?;
    assert_rpc_methods(
        &frames,
        &[
            "initialize",
            "session/new",
            "session/load",
            "session/prompt",
            "session/load",
            "session/prompt",
        ],
    );
    assert_eq!(frames[2]["params"]["sessionId"], "saved");
    assert_eq!(frames[3]["params"]["sessionId"], "saved");
    assert_eq!(frames[4]["params"]["sessionId"], "missing");
    assert_eq!(frames[5]["params"]["sessionId"], "saved");
    assert_shutdown(&dir, s)
}

#[test]
fn acp_resume_history_can_begin_with_an_assistant_message() -> io::Result<()> {
    let dir = TempDir::new()?;
    let s = peer(
        &dir,
        DshHarness.default_profile(),
        r#"
>
{"id":1,"result":{"protocolVersion":1,"agentInfo":{"name":"History ACP"},"agentCapabilities":{"sessionCapabilities":{"resume":{}}}}}
>
{"id":2,"result":{"sessionId":"new"}}
>
{"method":"session/update","params":{"sessionId":"saved","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Opening note."}}}}
{"id":3,"result":{}}
"#,
    )?;
    let connected = |id: &str| E::Connected {
        session_id: id.into(),
        agent_name: "History ACP".into(),
        capabilities: SessionCapabilities {
            supports_resume_session: true,
            supports_cancel: true,
            ..SessionCapabilities::default()
        },
    };
    assert_empty_open(&s, connected("new"))?;
    send(
        &s,
        C::ResumeSession {
            session_id: "saved".into(),
        },
    )?;
    assert_empty_open(&s, connected("saved"))?;
    assert_eq!(
        next(&s)?,
        E::HistoryLoaded(vec![HistoryTurn {
            prompt: String::new(),
            segments: vec![HistorySegment::Text("Opening note.".into())],
        }])
    );
    let frames = trace(&dir, &s)?;
    assert_rpc_methods(&frames, &["initialize", "session/new", "session/resume"]);
    assert_eq!(frames[2]["params"]["sessionId"], "saved");
    assert_shutdown(&dir, s)
}

#[test]
fn codex_resume_history_keeps_steered_input_and_display_only_tools() -> io::Result<()> {
    let dir = TempDir::new()?;
    let s = peer(
        &dir,
        CodexHarness.default_profile(),
        r#"
>
{"id":1,"result":{}}
>
>
>
>
>
{"id":2,"result":{"data":[]}}
{"id":3,"result":{"data":[]}}
{"id":5,"result":{}}
{"id":4,"result":{"thread":{"id":"new","turns":[]}}}
>
{"id":6,"result":{"thread":{"id":"saved","turns":[{"id":"saved-1","status":"completed","items":[{"type":"userMessage","id":"u1","content":[{"type":"text","text":"Inspect the draft.","text_elements":[]}]},{"type":"reasoning","id":"r","summary":["Read it first."],"content":[]},{"type":"commandExecution","id":"cmd","command":"cat doc.typ","cwd":"book","status":"completed","aggregatedOutput":"old","exitCode":0},{"type":"plan","id":"steps","plan":[{"step":"Read draft","status":"completed"},{"step":"Check draft","status":"inProgress"}]},{"type":"userMessage","id":"u2","content":[{"type":"text","text":"Only the title.","text_elements":[]}]},{"type":"fileChange","id":"change","status":"pending","changes":[{"path":"doc.typ","kind":{"type":"update","move_path":null},"line":1,"diff":"@@ -1 +1 @@\n-old\n+new"}]},{"type":"agentMessage","id":"a1","text":"Here is the title."}]},{"id":"saved-2","status":"completed","items":[{"type":"userMessage","id":"u3","content":[{"type":"text","text":"What next?","text_elements":[]}]},{"type":"plan","id":"proposed","text":"Review the new title."},{"type":"webSearch","id":"web","query":"Typst title"},{"type":"agentMessage","id":"a2","text":"Review it."}]}]}}}
>
{"id":7,"result":{"turn":{"id":"live"}}}
{"method":"item/agentMessage/delta","params":{"threadId":"saved","turnId":"live","delta":"Fresh reply"}}
{"method":"turn/completed","params":{"threadId":"saved","turn":{"id":"live","status":"completed"}}}
"#,
    )?;
    let connected = |id: &str| E::Connected {
        session_id: id.into(),
        agent_name: "Codex".into(),
        capabilities: SessionCapabilities {
            supports_list_sessions: true,
            supports_resume_session: true,
            supports_cancel: true,
            supports_steer: true,
            ..SessionCapabilities::default()
        },
    };
    assert_empty_open(&s, connected("new"))?;
    send(
        &s,
        C::ResumeSession {
            session_id: "saved".into(),
        },
    )?;
    assert_empty_open(&s, connected("saved"))?;
    assert_eq!(
        next(&s)?,
        E::HistoryLoaded(vec![
            HistoryTurn {
                prompt: "Inspect the draft.\nOnly the title.".into(),
                segments: vec![
                    HistorySegment::Thinking("Read it first.".into()),
                    HistorySegment::Tool(Box::new(HistoryToolCall {
                        call_id: Some("cmd".into()),
                        name: "commandExecution".into(),
                        detail: "cat doc.typ".into(),
                        status: Some("completed".into()),
                        input: Some("cat doc.typ".into()),
                        output: Some("old".into()),
                        exit_code: Some(0),
                        kind: ToolKind::Execute,
                        cwd: Some("book".into()),
                        locations: vec![],
                        diff: None,
                    })),
                    HistorySegment::Plan(vec![
                        PlanStep {
                            content: "Read draft".into(),
                            status: PlanStepStatus::Completed
                        },
                        PlanStep {
                            content: "Check draft".into(),
                            status: PlanStepStatus::InProgress
                        },
                    ]),
                    HistorySegment::Tool(Box::new(HistoryToolCall {
                        call_id: Some("change".into()),
                        name: "fileChange".into(),
                        detail: "doc.typ".into(),
                        status: Some("pending".into()),
                        input: None,
                        output: Some(
                            json!([{
                                "path": "doc.typ",
                                "kind": {"type": "update", "move_path": null},
                                "line": 1,
                                "diff": "@@ -1 +1 @@\n-old\n+new",
                            }])
                            .to_string()
                        ),
                        exit_code: None,
                        kind: ToolKind::Edit,
                        cwd: None,
                        locations: vec![ToolLocation {
                            path: "doc.typ".into(),
                            line: Some(1)
                        }],
                        diff: Some("@@ -1 +1 @@\n-old\n+new".into()),
                    })),
                    HistorySegment::Text("Here is the title.".into()),
                ],
            },
            HistoryTurn {
                prompt: "What next?".into(),
                segments: vec![
                    HistorySegment::Plan(vec![PlanStep {
                        content: "Review the new title.".into(),
                        status: PlanStepStatus::Pending
                    },]),
                    HistorySegment::Tool(Box::new(HistoryToolCall {
                        call_id: Some("web".into()),
                        name: "webSearch".into(),
                        detail: "Typst title".into(),
                        status: None,
                        input: Some("Typst title".into()),
                        output: None,
                        exit_code: None,
                        kind: ToolKind::Web,
                        cwd: None,
                        locations: vec![],
                        diff: None,
                    })),
                    HistorySegment::Text("Review it.".into()),
                ],
            },
        ])
    );
    send(&s, prompt("continue"))?;
    assert_eq!(
        next(&s)?,
        E::TurnStarted {
            turn_id: Some("live".into())
        }
    );
    assert_eq!(next(&s)?, E::TextDelta("Fresh reply".into()));
    assert_eq!(
        next(&s)?,
        E::TurnCompleted {
            session_id: Some("saved".into())
        }
    );
    let frames = trace(&dir, &s)?;
    assert_rpc_methods(
        &frames,
        &[
            "initialize",
            "initialized",
            "model/list",
            "skills/list",
            "thread/start",
            "configRequirements/read",
            "thread/resume",
            "turn/start",
        ],
    );
    assert_eq!(frames[6]["params"]["threadId"], "saved");
    assert_eq!(frames[7]["params"]["threadId"], "saved");
    assert_shutdown(&dir, s)
}
