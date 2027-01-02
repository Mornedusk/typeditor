use super::*;
use crate::FileEditRecord;
use std::fmt::Write as _;

fn edit(path: &str, old: Option<&str>, new: Option<&str>, diff: Option<&str>, created: bool) -> E {
    E::FileEdited(Box::new(FileEditRecord {
        path: path.into(),
        old_text: old.map(str::to_owned),
        new_text: new.map(str::to_owned),
        unified_diff: diff.map(str::to_owned),
        created,
    }))
}

fn acp_update(session: &str, update: Value) -> Value {
    json!({"method":"session/update","params":{"sessionId":session,"update":update}})
}

#[test]
fn acp_records_exact_edits_by_call_and_path_per_turn() -> io::Result<()> {
    let dir = TempDir::new()?;
    let before = "  #let token = \"old-source\"\r\n甲\r\n";
    let after = "  #let token = \"new-source\"\r\n乙";
    let original = json!({"type":"diff","path":"doc.typ","oldText":before,"newText":after});
    let mut batch = vec![
        json!({"type":"diff","path":"doc.typ","oldText":after,"newText":""}),
        json!({"type":"diff","path":"removed.typ","oldText":"removed\r\n"}),
        json!({"type":"diff","path":"","newText":"invalid path"}),
        json!({"type":"diff","path":"missing-text.typ"}),
        json!({"type":"diff","path":"invalid-text.typ","oldText":42,"newText":"invalid"}),
        json!({"type":"text","path":"not-a-diff.typ","newText":"ignore"}),
    ];
    let unopened: Vec<_> = (0..10).map(|n| format!("unopened-{n}.typ")).collect();
    batch.extend(
        unopened
            .iter()
            .map(|path| json!({"type":"diff","path":path,"newText":"#set page()\r\n"})),
    );
    let update = |session, id, content: Value| {
        acp_update(
            session,
            json!({"sessionUpdate":"tool_call_update","toolCallId":id,
                "status":"completed","applied":true,"content":content}),
        )
    };
    let initial = acp_update(
        "session",
        json!({"sessionUpdate":"tool_call","toolCallId":"edit","kind":"edit",
            "status":"completed","content":[original]}),
    );
    let repeat = update("session", "edit", json!([original]));
    let other_call = update("session", "other", json!([original]));
    let foreign = update("foreign", "foreign", json!([original]));
    let stale = update("session", "idle", json!([original]));
    let mut changed = update("session", "edit", json!(batch));
    changed["params"]["update"]["status"] = json!("in_progress");
    let completed = |id| json!({"id":id,"result":{"stopReason":"end_turn"}});
    let idle_barrier = acp_update(
        "session",
        json!({"sessionUpdate":"available_commands_update","availableCommands":[]}),
    );
    let mut steps = String::from(
        r#">
{"id":1,"result":{"protocolVersion":1}}
>
{"id":2,"result":{"sessionId":"session"}}
>
"#,
    );
    for frame in [
        &initial,
        &repeat,
        &other_call,
        &changed,
        &foreign,
        &completed(3),
        &stale,
        &idle_barrier,
    ] {
        writeln!(steps, "{frame}").expect("write to String");
    }
    writeln!(steps, ">\n{other_call}\n{}", completed(4)).expect("write to String");

    let s = peer(&dir, DshHarness.default_profile(), &steps)?;
    begin_tool_turn(&s)?;
    let exact = || edit("doc.typ", Some(before), Some(after), None, false);
    tool_snapshot(&s, "edit", true)?;
    assert_eq!(next(&s)?, exact());
    tool_snapshot(&s, "edit", true)?; // Repeated content still updates tool activity.
    tool_snapshot(&s, "other", true)?;
    assert_eq!(next(&s)?, exact());
    tool_snapshot(&s, "edit", false)?;
    assert_eq!(
        next(&s)?,
        edit("doc.typ", Some(after), Some(""), None, false)
    );
    assert_eq!(
        next(&s)?,
        edit("removed.typ", Some("removed\r\n"), None, None, false)
    );
    for path in unopened {
        assert_eq!(
            next(&s)?,
            edit(&path, None, Some("#set page()\r\n"), None, true)
        );
    }
    let done = || E::TurnCompleted {
        session_id: Some("session".into()),
    };
    assert_eq!(next(&s)?, done());
    assert_eq!(next(&s)?, E::CommandsUpdated(vec![]));

    send(&s, prompt("edit again"))?;
    assert_eq!(next(&s)?, E::TurnStarted { turn_id: None });
    tool_snapshot(&s, "other", true)?;
    assert_eq!(next(&s)?, exact());
    assert_eq!(next(&s)?, done());
    assert_rpc_methods(
        &trace(&dir, &s)?,
        &[
            "initialize",
            "session/new",
            "session/prompt",
            "session/prompt",
        ],
    );
    verify_teardown(&dir, s)
}

#[test]
fn codex_records_only_authoritative_completed_file_changes() -> io::Result<()> {
    let dir = TempDir::new()?;
    let draft = "@@ -1 +1 @@\n-old\n+draft\n";
    let saved = "--- a/chapter.typ\r\n+++ b/chapter.typ\r\n@@ -5,2 +5,2 @@\r\n unchanged\r\n-api_key=FAKE_OLD\r\n+api_key=FAKE_NEW\r\n";
    let added = "@@ -0,0 +1 @@\r\n+ #let café = 1\r\n";
    let fallback = "@@ -2 +2 @@\n-甲\n+乙\n\\ No newline at end of file\n";
    let change = |path, kind, diff| json!({"path":path,"kind":{"type":kind},"diff":diff});
    let draft_change = change("chapter.typ", "update", draft);
    let final_changes = json!([
        change("chapter.typ", "update", saved),
        change("appendix.typ", "add", added),
    ]);
    let item = |method, thread, turn, id, status, changes: Option<Value>| {
        let mut item = json!({"type":"fileChange","id":id,"status":status});
        if let Some(changes) = changes {
            item["changes"] = changes;
        }
        json!({"method":method,"params":{"threadId":thread,"turnId":turn,"item":item}})
    };
    let started = |id, changes| {
        item(
            "item/started",
            "thread",
            "active",
            id,
            "inProgress",
            Some(changes),
        )
    };
    let completed = |thread, turn, id, status, changes| {
        item("item/completed", thread, turn, id, status, changes)
    };
    let done = |turn| json!({"method":"turn/completed","params":{"threadId":"thread","turn":{"id":turn,"status":"completed"}}});
    let approval = json!({
        "id":"file-approval","method":"item/fileChange/requestApproval",
        "params":{"threadId":"thread","turnId":"active","itemId":"denied",
            "changes":[change("denied.typ","add",added)]}
    });
    let patch = json!({
        "method":"item/fileChange/patchUpdated",
        "params":{"threadId":"thread","turnId":"active","itemId":"final",
            "changes":[change("chapter.typ","update","@@ -1 +1 @@\n-old\n+pending\n")]}
    });
    let mut steps = String::from(CODEX_AUDIT_THREAD);
    let previous = done("previous");
    writeln!(
        steps,
        r#">
{{"id":6,"result":{{"turn":{{"id":"previous"}}}}}}
{previous}
>
{{"id":7,"result":{{"turn":{{"id":"active"}}}}}}"#,
    )
    .expect("write to String");
    let final_item = completed(
        "thread",
        "active",
        "final",
        "completed",
        Some(final_changes),
    );
    for frame in [
        started("final", json!([draft_change])),
        patch,
        started(
            "fallback",
            json!([change("fallback.typ", "update", fallback)]),
        ),
        completed(
            "foreign",
            "active",
            "final",
            "completed",
            Some(json!([draft_change])),
        ),
        completed(
            "thread",
            "previous",
            "fallback",
            "completed",
            Some(json!([draft_change])),
        ),
        completed(
            "thread",
            "active",
            "failed",
            "failed",
            Some(json!([draft_change])),
        ),
        approval,
    ] {
        writeln!(steps, "{frame}").expect("write to String");
    }
    writeln!(steps, ">").expect("write to String");
    for frame in [
        completed(
            "thread",
            "active",
            "denied",
            "declined",
            Some(json!([change("denied.typ", "add", added)])),
        ),
        final_item.clone(),
        final_item,
        completed("thread", "active", "fallback", "completed", None),
        done("active"),
    ] {
        writeln!(steps, "{frame}").expect("write to String");
    }

    let s = peer(&dir, ask(CodexHarness.default_profile()), &steps)?;
    begin_tool_turn(&s)?;
    audit_completed(&s)?;
    send(&s, prompt("edit chapters"))?;
    audit_started(&s, "active")?;
    tool_snapshot(&s, "final", false)?;
    tool_snapshot(&s, "final", false)?;
    tool_snapshot(&s, "fallback", false)?;
    tool_snapshot(&s, "failed", true)?;
    let event = next(&s)?;
    let E::ApprovalRequested(request) = event else {
        panic!("expected file approval, received {event:?}");
    };
    send(
        &s,
        C::RespondApproval {
            request_id: request.request_id,
            option_id: "decline".into(),
        },
    )?;
    tool_snapshot(&s, "denied", true)?;
    tool_snapshot(&s, "final", true)?;
    assert_eq!(
        next(&s)?,
        edit("chapter.typ", None, None, Some(saved), false)
    );
    assert_eq!(
        next(&s)?,
        edit("appendix.typ", None, None, Some(added), true)
    );
    // Replayed completion still updates tool activity without adding records.
    tool_snapshot(&s, "final", true)?;
    tool_snapshot(&s, "fallback", true)?;
    assert_eq!(
        next(&s)?,
        edit("fallback.typ", None, None, Some(fallback), false)
    );
    audit_completed(&s)?;
    let frames = trace(&dir, &s)?;
    assert_rpc_methods(&frames[6..8], &["turn/start", "turn/start"]);
    assert_eq!(
        &frames[8..],
        &[json!({"id":"file-approval","result":{"decision":"decline"}})]
    );
    verify_teardown(&dir, s)
}
