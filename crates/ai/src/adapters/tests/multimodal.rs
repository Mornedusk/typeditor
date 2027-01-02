use super::*;
use crate::ImageAttachment;

fn image(mime_type: &str, bytes: &[u8]) -> ImageAttachment {
    ImageAttachment {
        mime_type: mime_type.into(),
        bytes: bytes.into(),
        name: Some("attachment".into()),
        local_path: None,
    }
}

fn image_prompt(text: &str, images: Vec<ImageAttachment>) -> C {
    C::SendPrompt {
        prompt: text.into(),
        prior_context: None,
        contexts: vec![],
        quotes: vec![],
        images,
    }
}

fn steer(text: &str, images: Vec<ImageAttachment>) -> C {
    C::SteerTurn {
        prompt: text.into(),
        contexts: vec![],
        quotes: vec![],
        images,
    }
}

fn connected(s: &LiveSession, expected_id: &str, images: bool, steer: bool) -> io::Result<()> {
    let E::Connected {
        session_id,
        capabilities,
        ..
    } = next(s)?
    else {
        panic!("expected session capabilities");
    };
    assert_eq!(session_id, expected_id);
    assert_eq!(capabilities.supports_images, images);
    assert_eq!(capabilities.supports_steer, steer);
    Ok(())
}

#[test]
fn acp_image_prompt_is_ordered_and_invalid_batches_leave_no_wire_frames() -> io::Result<()> {
    let dir = TempDir::new()?;
    let s = peer(
        &dir,
        DshHarness.default_profile(),
        r#"
>
{"id":1,"result":{"protocolVersion":1,"agentCapabilities":{"promptCapabilities":{"image":true},"sessionCapabilities":{"list":{}}}}}
>
{"id":2,"result":{"sessionId":"s"}}
>
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"text":"first"}}}}
>
{"id":4,"result":{"sessions":[]}}
{"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"text":"second"}}}}
{"id":3,"result":{"stopReason":"end_turn"}}
>
{"id":5,"result":{"stopReason":"end_turn"}}
"#,
    )?;
    connected(&s, "s", true, false)?;
    assert_eq!(next(&s)?, E::ConfigOptionsUpdated(vec![]));
    assert_eq!(next(&s)?, E::CommandsUpdated(vec![]));
    let pid = s.pid().expect("live ACP peer");
    send(&s, steer("idle", vec![]))?;
    assert_eq!(next(&s)?, E::SteerRejected(AiError::UnsupportedCommand));
    for invalid in [
        image("image/svg+xml", b"f"),
        image("image/png", b""),
        ImageAttachment {
            bytes: vec![0; 10 * 1024 * 1024 + 1],
            ..image("image/png", b"")
        },
    ] {
        send(
            &s,
            image_prompt("bad batch", vec![image("image/png", b"f"), invalid]),
        )?;
        assert_eq!(next(&s)?, E::Error(AiError::InvalidImage));
    }
    send(
        &s,
        image_prompt(
            "review these",
            vec![
                image("image/png", b"f"),
                image("image/jpeg", b"fo"),
                image("image/webp", &[251, 255, 239]),
            ],
        ),
    )?;
    assert_eq!(next(&s)?, E::TurnStarted { turn_id: None });
    assert_eq!(next(&s)?, E::TextDelta("first".into()));
    send(&s, steer("active", vec![image("image/gif", b"f")]))?;
    assert_eq!(next(&s)?, E::SteerRejected(AiError::UnsupportedCommand));
    send(&s, C::ListSessions)?;
    assert_eq!(next(&s)?, E::SessionsListed(vec![]));
    assert_eq!(next(&s)?, E::TextDelta("second".into()));
    let completed = E::TurnCompleted {
        session_id: Some("s".into()),
    };
    assert_eq!(next(&s)?, completed);
    send(&s, image_prompt("again", vec![]))?;
    assert_eq!(next(&s)?, E::TurnStarted { turn_id: None });
    assert_eq!(next(&s)?, completed);
    assert_eq!(s.pid(), Some(pid));
    let frames = trace(&dir, &s)?;
    assert_rpc_methods(
        &frames,
        &[
            "initialize",
            "session/new",
            "session/prompt",
            "session/list",
            "session/prompt",
        ],
    );
    assert_eq!(
        frames[2]["params"],
        json!({"sessionId":"s","prompt":[
            {"type":"text","text":"review these"},
            {"type":"image","data":"Zg==","mimeType":"image/png"},
            {"type":"image","data":"Zm8=","mimeType":"image/jpeg"},
            {"type":"image","data":"+//v","mimeType":"image/webp"}
        ]})
    );
    assert_eq!(
        frames[4]["params"],
        json!({"sessionId":"s","prompt":[{"type":"text","text":"again"}]})
    );
    verify_teardown(&dir, s)
}

#[test]
fn acp_unsupported_image_prompt_leaves_session_reusable() -> io::Result<()> {
    let dir = TempDir::new()?;
    let s = peer(
        &dir,
        DshHarness.default_profile(),
        r#"
>
{"id":1,"result":{"protocolVersion":1}}
>
{"id":2,"result":{"sessionId":"s"}}
>
{"id":3,"result":{"stopReason":"end_turn"}}
"#,
    )?;
    connected(&s, "s", false, false)?;
    assert_eq!(next(&s)?, E::ConfigOptionsUpdated(vec![]));
    assert_eq!(next(&s)?, E::CommandsUpdated(vec![]));
    let pid = s.pid().expect("live ACP peer");
    send(
        &s,
        image_prompt("unsupported", vec![image("image/png", b"f")]),
    )?;
    assert_eq!(next(&s)?, E::Error(AiError::ImagesUnsupported));
    send(&s, image_prompt("reuse", vec![]))?;
    assert_eq!(next(&s)?, E::TurnStarted { turn_id: None });
    assert_eq!(
        next(&s)?,
        E::TurnCompleted {
            session_id: Some("s".into())
        }
    );
    assert_eq!(s.pid(), Some(pid));
    let frames = trace(&dir, &s)?;
    assert_rpc_methods(&frames, &["initialize", "session/new", "session/prompt"]);
    assert_eq!(
        frames[2]["params"]["prompt"],
        json!([{"type":"text","text":"reuse"}])
    );
    verify_teardown(&dir, s)
}

fn codex_peer(dir: &TempDir, modalities: &[&str], turns: &str) -> io::Result<LiveSession> {
    let models =
        json!({"id":2,"result":{"data":[{"id":"m","model":"m","inputModalities":modalities}]}});
    peer(
        dir,
        ask(CodexHarness.default_profile()),
        &format!(
            r#"
>
{{"id":1,"result":{{}}}}
>
>
>
>
>
{models}
{{"id":3,"result":{{"data":[]}}}}
{{"id":5,"result":{{"requirements":null}}}}
{{"id":4,"result":{{"thread":{{"id":"thread"}},"model":"m"}}}}
{turns}"#
        ),
    )
}

fn codex_connected(s: &LiveSession, supports_images: bool) -> io::Result<()> {
    connected(s, "thread", supports_images, true)?;
    assert!(
        matches!(next(s)?, E::ConfigOptionsUpdated(options) if options.iter().any(|option| option.id == "model" && option.current_value == "m"))
    );
    assert_eq!(next(s)?, E::CommandsUpdated(vec![]));
    Ok(())
}

#[test]
fn codex_image_prompt_uses_local_file_then_inline_data() -> io::Result<()> {
    let dir = TempDir::new()?;
    let path = dir.0.join("local image.png");
    fs::write(&path, b"foo")?;
    let s = codex_peer(&dir, &["text", "image"], &audit_finish_steps(6, "images"))?;
    codex_connected(&s, true)?;
    send(
        &s,
        image_prompt(
            "inspect",
            vec![
                ImageAttachment {
                    local_path: Some(path.clone()),
                    ..image("image/png", b"foo")
                },
                ImageAttachment {
                    local_path: Some(dir.0.join("missing.gif")),
                    ..image("image/gif", b"f")
                },
            ],
        ),
    )?;
    audit_started(&s, "images")?;
    assert_eq!(next(&s)?, E::TextDelta("real images".into()));
    audit_completed(&s)?;
    let frames = trace(&dir, &s)?;
    assert_rpc_methods(&frames[6..], &["turn/start"]);
    assert_eq!(
        frames[6]["params"]["input"],
        json!([
            {"type":"text","text":"inspect"},
            {"type":"localImage","path":path.to_str().expect("UTF-8 test path")},
            {"type":"image","url":"data:image/gif;base64,Zg=="}
        ])
    );
    verify_teardown(&dir, s)
}

#[test]
fn codex_text_model_rejects_images_without_writing_and_reuses_thread() -> io::Result<()> {
    let dir = TempDir::new()?;
    let s = codex_peer(&dir, &["text"], &audit_finish_steps(6, "reuse"))?;
    codex_connected(&s, false)?;
    let pid = s.pid().expect("live Codex peer");
    send(
        &s,
        image_prompt("unsupported", vec![image("image/png", b"f")]),
    )?;
    assert_eq!(next(&s)?, E::Error(AiError::ImagesUnsupported));
    audit_finish_turn(&s, "reuse")?;
    assert_eq!(s.pid(), Some(pid));
    let frames = trace(&dir, &s)?;
    assert_rpc_methods(&frames[6..], &["turn/start"]);
    assert_eq!(frames[6]["params"]["threadId"], "thread");
    assert_prompt(&frames[6]["params"]["input"][0]["text"]);
    verify_teardown(&dir, s)
}

#[test]
fn raw_cli_rejects_images_and_steering_without_spawning_or_interrupting() -> io::Result<()> {
    let dir = TempDir::new()?;
    let profile = script(
        &dir,
        if cfg!(windows) {
            "echo spawn>>invocations\nset /p q=\ntype first\n:wait\nif not exist exit-go goto wait\ntype second"
        } else {
            "echo spawn >> invocations\ncat >/dev/null\ncat first\nwhile [ ! -f exit-go ]; do :; done\ncat second"
        },
    )?;
    fs::write(dir.0.join("first"), "before")?;
    fs::write(dir.0.join("second"), "after")?;
    let s = open(&profile, &dir)?;
    connected(&s, "", false, false)?;
    send(
        &s,
        image_prompt("unsupported", vec![image("image/png", b"f")]),
    )?;
    assert_eq!(next(&s)?, E::Error(AiError::ImagesUnsupported));
    send(&s, steer("idle", vec![]))?;
    assert_eq!(next(&s)?, E::SteerRejected(AiError::UnsupportedCommand));
    assert_eq!(s.pid(), None);
    let invocations = dir.0.join("invocations");
    assert!(!invocations.try_exists()?);
    send(&s, image_prompt("plain prompt", vec![]))?;
    assert_eq!(next(&s)?, E::TurnStarted { turn_id: None });
    assert_eq!(next(&s)?, E::TextDelta("before".into()));
    let pid = s.pid().expect("active raw CLI process");
    send(&s, steer("active", vec![image("image/png", b"f")]))?;
    assert_eq!(next(&s)?, E::SteerRejected(AiError::UnsupportedCommand));
    assert_eq!(s.pid(), Some(pid));
    fs::write(dir.0.join("exit-go"), [])?;
    assert_eq!(next(&s)?, E::TextDelta("after".into()));
    assert_eq!(next(&s)?, E::TurnCompleted { session_id: None });
    assert_eq!(s.pid(), None);
    assert_eq!(
        fs::read_to_string(invocations)?.lines().collect::<Vec<_>>(),
        ["spawn"]
    );
    Ok(())
}

#[test]
fn codex_steer_replies_preserve_stream_approval_and_question() -> io::Result<()> {
    let dir = TempDir::new()?;
    let s = codex_peer(
        &dir,
        &["text", "image"],
        r#"
>
>
{"id":7,"result":{"data":[]}}
{"id":6,"result":{"turn":{"id":"current"}}}
{"method":"item/agentMessage/delta","params":{"threadId":"thread","turnId":"current","delta":"before"}}
{"id":"approval","method":"item/commandExecution/requestApproval","params":{"threadId":"thread","turnId":"current","command":"check"}}
{"id":"ask","method":"item/tool/requestUserInput","params":{"threadId":"thread","turnId":"current","questions":[{"id":"title","question":"Title?"}]}}
>
{"id":8,"result":{"turnId":"current","secret":"PRIVATE_RESULT"}}
>
{"id":9,"error":{"code":-32603,"message":"PRIVATE_ERROR","data":{"secret":"PRIVATE_ERROR_DATA"}}}
>
>
{"method":"item/agentMessage/delta","params":{"threadId":"thread","turnId":"current","delta":"after"}}
{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"current","status":"completed"}}}
>
{"id":10,"result":{"data":[]}}
"#,
    )?;
    codex_connected(&s, true)?;
    let pid = s.pid().expect("live Codex peer");
    send(&s, steer("idle", vec![]))?;
    assert_eq!(next(&s)?, E::SteerRejected(AiError::TurnNotActive));
    send(&s, image_prompt("start", vec![]))?;
    // The peer cannot confirm the turn until it reads our list request.
    send(&s, steer("starting", vec![]))?;
    assert_eq!(next(&s)?, E::SteerRejected(AiError::TurnNotActive));
    audit_list(&s)?;
    audit_started(&s, "current")?;
    assert_eq!(next(&s)?, E::TextDelta("before".into()));
    let E::ApprovalRequested(approval) = next(&s)? else {
        panic!("expected pending approval");
    };
    let E::QuestionRequested(question) = next(&s)? else {
        panic!("expected pending question");
    };
    send(&s, steer("invalid", vec![image("image/png", b"")]))?;
    assert_eq!(next(&s)?, E::SteerRejected(AiError::InvalidImage));
    send(&s, steer("use this too", vec![image("image/png", b"fo")]))?;
    assert_eq!(
        next(&s)?,
        E::SteerAccepted {
            turn_id: "current".into()
        }
    );
    send(&s, steer("follow up", vec![]))?;
    assert_eq!(next(&s)?, E::SteerRejected(AiError::RequestFailed));
    send(
        &s,
        C::RespondApproval {
            request_id: approval.request_id,
            option_id: "accept".into(),
        },
    )?;
    send(
        &s,
        C::RespondQuestion {
            request_id: question.request_id,
            answers: vec!["book".into()],
        },
    )?;
    assert_eq!(next(&s)?, E::TextDelta("after".into()));
    audit_completed(&s)?;
    audit_list(&s)?;
    assert_eq!(s.pid(), Some(pid));
    let frames = trace(&dir, &s)?;
    assert_rpc_methods(
        &frames[6..10],
        &["turn/start", "thread/list", "turn/steer", "turn/steer"],
    );
    assert!(frames[6]["params"].get("approvalPolicy").is_none());
    assert!(frames[6]["params"].get("sandboxPolicy").is_none());
    assert_eq!(
        frames[8],
        json!({"id":8,"method":"turn/steer","params":{
            "threadId":"thread","expectedTurnId":"current","input":[
                {"type":"text","text":"use this too"},
                {"type":"image","url":"data:image/png;base64,Zm8="}
            ]
        }})
    );
    assert_eq!(
        frames[9],
        json!({"id":9,"method":"turn/steer","params":{
            "threadId":"thread","expectedTurnId":"current","input":[{"type":"text","text":"follow up"}]
        }})
    );
    assert_eq!(
        frames[10],
        json!({"id":"approval","result":{"decision":"accept"}})
    );
    assert_eq!(
        frames[11],
        json!({"id":"ask","result":{"answers":{"title":{"answers":["book"]}}}})
    );
    assert_rpc_methods(&frames[12..], &["thread/list"]);
    verify_teardown(&dir, s)
}

#[test]
fn codex_steer_saturation_preserves_interrupt_slot_and_ignores_stale_replies() -> io::Result<()> {
    const STEER_LIMIT: usize = 127;
    let dir = TempDir::new()?;
    let steer_reads = ">\n".repeat(STEER_LIMIT);
    let interrupt_id = 7 + STEER_LIMIT;
    let next_id = interrupt_id + 1;
    let new_steer_id = next_id + 1;
    let steps = format!(
        r#"
>
{{"id":6,"result":{{"turn":{{"id":"old"}}}}}}
{steer_reads}>
{{"id":{interrupt_id},"result":{{}}}}
{{"method":"turn/completed","params":{{"threadId":"thread","turn":{{"id":"old","status":"interrupted"}}}}}}
>
{{"id":{next_id},"result":{{"turn":{{"id":"new"}}}}}}
>
{{"id":7,"result":{{"turnId":"new"}}}}
{{"id":8,"error":{{"code":-32603,"message":"PRIVATE_STALE_ERROR"}}}}
{{"id":{new_steer_id},"result":{{"turnId":"new"}}}}
{{"method":"item/agentMessage/delta","params":{{"threadId":"thread","turnId":"new","delta":"new output"}}}}
{{"method":"turn/completed","params":{{"threadId":"thread","turn":{{"id":"new","status":"completed"}}}}}}
"#
    );
    let s = codex_peer(&dir, &["text"], &steps)?;
    codex_connected(&s, false)?;
    let pid = s.pid().expect("live Codex peer");
    send(&s, image_prompt("first", vec![]))?;
    audit_started(&s, "old")?;
    let deadline = Instant::now() + Duration::from_secs(5);
    for i in 0..=STEER_LIMIT {
        let text = format!("steer {i}");
        loop {
            match s.send(steer(&text, vec![])) {
                Ok(()) => break,
                Err(AiError::QueueFull) if Instant::now() < deadline => std::thread::yield_now(),
                Err(error) => return Err(io::Error::other(error)),
            }
        }
    }
    assert_eq!(next(&s)?, E::SteerRejected(AiError::TooManyRequests));
    send(&s, C::CancelTurn)?;
    assert_eq!(next(&s)?, E::TurnCancelled);
    send(&s, image_prompt("second", vec![]))?;
    audit_started(&s, "new")?;
    send(&s, steer("unsupported", vec![image("image/png", b"f")]))?;
    assert_eq!(next(&s)?, E::SteerRejected(AiError::ImagesUnsupported));
    // The peer withholds every old steer reply until it reads this new steer.
    send(&s, steer("new guidance", vec![]))?;
    assert_eq!(
        next(&s)?,
        E::SteerAccepted {
            turn_id: "new".into()
        }
    );
    assert_eq!(next(&s)?, E::TextDelta("new output".into()));
    audit_completed(&s)?;
    assert_eq!(s.pid(), Some(pid));
    let frames = trace(&dir, &s)?;
    assert_rpc_methods(&frames[6..7], &["turn/start"]);
    for (i, frame) in frames[7..interrupt_id].iter().enumerate() {
        assert_eq!(
            frame,
            &json!({"id":7 + i,"method":"turn/steer","params":{
                "threadId":"thread","expectedTurnId":"old","input":[{"type":"text","text":format!("steer {i}")}]
            }})
        );
    }
    assert_eq!(
        frames[interrupt_id],
        json!({"id":interrupt_id,"method":"turn/interrupt","params":{"threadId":"thread","turnId":"old"}})
    );
    assert_rpc_methods(&frames[next_id..], &["turn/start", "turn/steer"]);
    assert_eq!(frames[next_id]["id"], next_id);
    assert_eq!(
        frames[new_steer_id],
        json!({"id":new_steer_id,"method":"turn/steer","params":{
            "threadId":"thread","expectedTurnId":"new","input":[{"type":"text","text":"new guidance"}]
        }})
    );
    verify_teardown(&dir, s)
}
