use super::*;
use crate::FileEditRecord;
use std::{fmt::Write as _, path::Path};

const SESSION: &str = "workspace";
const EXISTING: &str = "旧稿\r\nβeta\n終稿";
const REPLACEMENT: &str = "新稿\r\ntext\n";
const NEW_FILE: &str = "第一行\n第二行\r\n";

fn acp_peer(dir: &TempDir, steps: &str) -> io::Result<LiveSession> {
    let steps = format!(
        r#"
>
{{"id":1,"result":{{"protocolVersion":1}}}}
>
{{"id":2,"result":{{"sessionId":"{SESSION}"}}}}
{steps}"#
    );
    let session = peer(dir, DshHarness.default_profile(), &steps)?;
    assert!(matches!(next(&session)?, E::Connected { session_id, .. } if session_id == SESSION));
    assert_eq!(next(&session)?, E::ConfigOptionsUpdated(vec![]));
    assert_eq!(next(&session)?, E::CommandsUpdated(vec![]));
    Ok(session)
}

fn request(steps: &mut String, id: &str, method: &str, params: Value) {
    writeln!(
        steps,
        "{}\n>",
        json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
    )
    .expect("write to String");
}

fn read(steps: &mut String, id: &str, path: &Path) {
    request(
        steps,
        id,
        "fs/read_text_file",
        json!({"sessionId":SESSION,"path":path}),
    );
}

fn write(steps: &mut String, id: &str, path: &Path, content: &str) {
    request(
        steps,
        id,
        "fs/write_text_file",
        json!({"sessionId":SESSION,"path":path,"content":content}),
    );
}

fn barrier(steps: &mut String) {
    // The peer emits this only after reading all preceding RPC replies.
    writeln!(
        steps,
        "{}",
        json!({"method":"session/update","params":{
            "sessionId":SESSION,"update":{
                "sessionUpdate":"available_commands_update","availableCommands":[]
            }
        }})
    )
    .expect("write to String");
}

fn assert_reply(frame: &Value, id: &str, result: Value) {
    assert_eq!(frame, &json!({"jsonrpc":"2.0","id":id,"result":result}));
}

fn assert_rejected(frame: &Value, id: &str) {
    assert_eq!(frame["jsonrpc"], "2.0");
    assert_eq!(frame["id"], id);
    assert!(frame.get("result").is_none(), "unexpected result for {id}");
    assert!(
        matches!(frame["error"]["code"].as_i64(), Some(-32602 | -32000)),
        "{id}: {frame}"
    );
}

fn edit(path: &Path, before: Option<&str>, after: &str) -> io::Result<E> {
    Ok(E::FileEdited(Box::new(FileEditRecord {
        path: path
            .canonicalize()?
            .into_os_string()
            .into_string()
            .expect("UTF-8 fixture path"),
        old_text: before.map(str::to_owned),
        new_text: Some(after.to_owned()),
        unified_diff: None,
        created: before.is_none(),
    })))
}

#[test]
fn acp_file_reads_preserve_utf8_and_original_line_endings() -> io::Result<()> {
    let dir = TempDir::new()?;
    let path = dir.0.join("稿件.typ");
    fs::write(&path, EXISTING)?;
    let mut steps = String::new();
    read(&mut steps, "whole", &path);
    for (id, line, limit) in [
        ("first-two", json!(1), json!(2)),
        ("second", json!(2), json!(1)),
        ("last", json!(3), json!(10)),
        ("zero-line", json!(0), json!(1)),
        ("negative-line", json!(-1), json!(1)),
        ("non-integer-line", json!(1.5), json!(1)),
        ("string-line", json!("2"), json!(1)),
        ("past-end", json!(4), json!(1)),
    ] {
        request(
            &mut steps,
            id,
            "fs/read_text_file",
            json!({"sessionId":SESSION,"path":path,"line":line,"limit":limit}),
        );
    }
    barrier(&mut steps);
    let session = acp_peer(&dir, &steps)?;
    assert_eq!(next(&session)?, E::CommandsUpdated(vec![]));
    let frames = trace(&dir, &session)?;
    assert_eq!(frames.len(), 11);
    assert_eq!(frames[0]["method"], "initialize");
    assert_eq!(
        frames[0]["params"]["clientCapabilities"],
        json!({"fs":{"readTextFile":true,"writeTextFile":true},"terminal":false,"session":{"compaction":{}}})
    );
    for (frame, (id, content)) in frames[2..6].iter().zip([
        ("whole", EXISTING),
        ("first-two", "旧稿\r\nβeta\n"),
        ("second", "βeta\n"),
        ("last", "終稿"),
    ]) {
        assert_reply(frame, id, json!({"content":content}));
    }
    for (frame, id) in frames[6..].iter().zip([
        "zero-line",
        "negative-line",
        "non-integer-line",
        "string-line",
        "past-end",
    ]) {
        assert_rejected(frame, id);
    }
    verify_teardown(&dir, session)
}

#[test]
fn acp_file_writes_replace_atomically_and_report_exact_records_in_each_phase() -> io::Result<()> {
    let dir = TempDir::new()?;
    let path = dir.0.join("unopened.typ");
    let old_link = dir.0.join("old-inode.typ");
    let nested = dir.0.join("chapter").join("drafts").join("new.typ");
    fs::write(&path, EXISTING)?;
    fs::hard_link(&path, &old_link)?;
    assert!(!dir.0.join("chapter").try_exists()?);

    let mut steps = String::new();
    write(&mut steps, "idle", &path, REPLACEMENT);
    read(&mut steps, "idle-read", &path);
    barrier(&mut steps);
    steps.push_str(">\n"); // session/prompt, with no update before the first write.
    read(&mut steps, "awaiting-read", &path);
    write(&mut steps, "awaiting", &nested, NEW_FILE);
    read(&mut steps, "streaming-read", &nested);
    write(&mut steps, "streaming", &nested, EXISTING);
    steps.push_str("{\"id\":3,\"result\":{\"stopReason\":\"end_turn\"}}\n");

    let session = acp_peer(&dir, &steps)?;
    assert_eq!(next(&session)?, edit(&path, Some(EXISTING), REPLACEMENT)?);
    assert_eq!(next(&session)?, E::CommandsUpdated(vec![]));
    assert_eq!(fs::read(&old_link)?, EXISTING.as_bytes());
    assert_eq!(fs::read(&path)?, REPLACEMENT.as_bytes());
    send(&session, prompt("create and update a file"))?;
    assert_eq!(next(&session)?, E::TurnStarted { turn_id: None });
    assert_eq!(next(&session)?, edit(&nested, None, NEW_FILE)?);
    assert_eq!(next(&session)?, edit(&nested, Some(NEW_FILE), EXISTING)?);
    assert_eq!(
        next(&session)?,
        E::TurnCompleted {
            session_id: Some(SESSION.into())
        }
    );
    assert_eq!(fs::read(&nested)?, EXISTING.as_bytes());
    let frames = trace(&dir, &session)?;
    assert_eq!(frames.len(), 9);
    assert_reply(&frames[2], "idle", json!({}));
    assert_reply(&frames[3], "idle-read", json!({"content":REPLACEMENT}));
    assert_eq!(frames[4]["method"], "session/prompt");
    assert_reply(&frames[5], "awaiting-read", json!({"content":REPLACEMENT}));
    assert_reply(&frames[6], "awaiting", json!({}));
    assert_reply(&frames[7], "streaming-read", json!({"content":NEW_FILE}));
    assert_reply(&frames[8], "streaming", json!({}));
    verify_teardown(&dir, session)
}

#[cfg(unix)]
fn outside_link(target: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn outside_link(target: &Path, link: &Path) -> io::Result<()> {
    if std::os::windows::fs::symlink_dir(target, link).is_ok() {
        return Ok(());
    }
    let output = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$ErrorActionPreference = 'Stop'; New-Item -ItemType Junction -Path $env:TYPEDITOR_TEST_JUNCTION -Target $env:TYPEDITOR_TEST_OUTSIDE | Out-Null",
        ])
        .env("TYPEDITOR_TEST_JUNCTION", link)
        .env("TYPEDITOR_TEST_OUTSIDE", target)
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }
    Ok(())
}

#[test]
fn acp_file_requests_reject_escaped_foreign_and_cancelling_access() -> io::Result<()> {
    let fixture = TempDir::new()?;
    let dir = TempDir(fixture.0.join("workspace"));
    fs::create_dir(&dir.0)?;
    let path = dir.0.join("local.typ");
    let escape = fixture.0.join("escape.typ");
    let outside = fixture.0.join("outside");
    let link = dir.0.join("link");
    let outside_file = outside.join("secret.typ");
    fs::create_dir(&outside)?;
    fs::write(&path, EXISTING)?;
    fs::write(&escape, "parent content")?;
    fs::write(&outside_file, "outside content")?;
    outside_link(&outside, &link)?;
    assert_eq!(
        fs::read_to_string(link.join("secret.typ"))?,
        "outside content"
    );

    let mut steps = String::new();
    let cases = [
        ("parent", SESSION, PathBuf::from("..").join("escape.typ")),
        ("foreign", "other-session", path.clone()),
        ("link", SESSION, link.join("secret.typ")),
        ("cancelling", SESSION, path.clone()),
    ];
    for (case, sid, path) in &cases {
        if *case == "cancelling" {
            barrier(&mut steps);
            // The request can only arrive once the peer received session/cancel.
            steps.push_str(">\n>\n");
        }
        request(
            &mut steps,
            &format!("{case}-read"),
            "fs/read_text_file",
            json!({"sessionId":sid,"path":path}),
        );
        request(
            &mut steps,
            &format!("{case}-write"),
            "fs/write_text_file",
            json!({"sessionId":sid,"path":path,"content":"unexpected edit"}),
        );
    }
    steps.push_str("{\"id\":3,\"result\":{\"stopReason\":\"cancelled\"}}\n");
    read(&mut steps, "after-cancel", &path);
    barrier(&mut steps);

    let session = acp_peer(&dir, &steps)?;
    assert_eq!(next(&session)?, E::CommandsUpdated(vec![]));
    send(&session, prompt("cancel before edits"))?;
    send(&session, C::CancelTurn)?;
    assert_eq!(next(&session)?, E::TurnCancelled);
    assert_eq!(next(&session)?, E::CommandsUpdated(vec![]));
    let frames = trace(&dir, &session)?;
    assert_eq!(frames.len(), 13);
    for (index, (case, _, _)) in cases.iter().enumerate() {
        let index = if *case == "cancelling" {
            10
        } else {
            2 + 2 * index
        };
        assert_rejected(&frames[index], &format!("{case}-read"));
        assert_rejected(&frames[index + 1], &format!("{case}-write"));
    }
    assert_eq!(frames[8]["method"], "session/prompt");
    assert_eq!(
        frames[9],
        json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":SESSION}})
    );
    assert_reply(&frames[12], "after-cancel", json!({"content":EXISTING}));
    assert_eq!(fs::read_to_string(&path)?, EXISTING);
    assert_eq!(fs::read_to_string(&escape)?, "parent content");
    assert_eq!(fs::read_to_string(&outside_file)?, "outside content");
    verify_teardown(&dir, session)
}

#[test]
fn acp_file_write_text_limit_accepts_exact_bytes_and_rejects_one_more() -> io::Result<()> {
    const LIMIT: usize = 16 * 1024 * 1024;
    let dir = TempDir::new()?;
    let path = dir.0.join("large.typ");
    let control = dir.0.join("control.typ");
    fs::write(&path, EXISTING)?;
    fs::write(&control, EXISTING)?;
    let mut content = "界".repeat(LIMIT / '界'.len_utf8());
    content.push('x');
    assert_eq!(content.len(), LIMIT);
    let mut steps = String::new();
    write(&mut steps, "exact-limit", &path, &content);
    content.push('y');
    write(&mut steps, "over-limit", &path, &content);
    content.truncate(LIMIT);
    read(&mut steps, "after-over-limit", &control);
    barrier(&mut steps);

    let session = acp_peer(&dir, &steps)?;
    drop(steps);
    let E::FileEdited(record) = next(&session)? else {
        panic!("expected an edit at the text byte limit");
    };
    assert!(!record.created);
    assert_eq!(record.old_text.as_deref(), Some(EXISTING));
    assert!(record.new_text.as_deref() == Some(content.as_str()));
    assert_eq!(record.unified_diff, None);
    drop(record);
    assert_eq!(next(&session)?, E::CommandsUpdated(vec![]));
    let frames = trace(&dir, &session)?;
    assert_eq!(frames.len(), 5);
    assert_reply(&frames[2], "exact-limit", json!({}));
    assert_rejected(&frames[3], "over-limit");
    assert_reply(&frames[4], "after-over-limit", json!({"content":EXISTING}));
    assert!(fs::read(&path)? == content.as_bytes());
    verify_teardown(&dir, session)
}
