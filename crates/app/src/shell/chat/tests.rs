use super::{
    super::tests::{WORKFLOW, assert_surface_paint, project_window},
    *,
};
use typeditor_ai::{SessionCommand as Cmd, SessionEvent as Ev, *};

#[::core::prelude::v1::test]
fn failed_turn_retry_click_replays_original_attachment_and_keeps_new_draft() {
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("Hello");
    let image = dir.0.join("retry.png");
    ::image::RgbaImage::from_pixel(12, 12, ::image::Rgba([31, 61, 91, 255]))
        .save(&image)
        .expect("write image attachment");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.live.snapshot.caps.supports_images = true;
            s.assistant
                .draft
                .update(cx, |d, cx| d.set_value("Original", w, cx));
            s.attach_reference(w, cx);
            s.attach_chat_images(vec![image], w, cx);
            cx.notify();
        })
    });
    v.run_until_parked();
    v.update(|w, cx| shell.update(cx, |s, cx| s.submit_prompt(false, w, cx)));
    v.run_until_parked();
    let original = v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let original = s
                .live
                .test_commands
                .as_ref()
                .expect("test port")
                .try_recv()
                .expect("original prompt");
            assert!(matches!(&original, Cmd::SendPrompt { prompt, images, .. }
                if prompt.contains("@main.typ") && images.len() == 1));
            s.consume(Ev::TurnStarted { turn_id: None }, w, cx);
            s.consume(Ev::TitleUpdated("Peer title".into()), w, cx);
            assert_eq!(s.live.snapshot.title.as_deref(), Some("Peer title"));
            s.consume(
                Ev::PeerStatus {
                    detail: "Temporary limit".into(),
                    rate_limited: true,
                    will_retry: true,
                },
                w,
                cx,
            );
            assert!(s.live.retry_notice.as_deref().is_some_and(|notice| {
                notice.contains(&s.t(K::AiRateLimited)) && notice.contains("Temporary limit")
            }));
            assert!(s.assistant.chat.running());
            s.consume(Ev::TextDelta("Partial reply".into()), w, cx);
            assert!(s.live.retry_notice.is_none());
            s.consume(
                Ev::PeerStatus {
                    detail: "Redacted peer failure".into(),
                    rate_limited: false,
                    will_retry: false,
                },
                w,
                cx,
            );
            s.consume(Ev::Error(AiError::PeerError), w, cx);
            assert_eq!(
                s.assistant.chat.messages[0].error.as_deref(),
                Some("Redacted peer failure")
            );
            s.assistant
                .draft
                .update(cx, |d, cx| d.set_value("Another prompt", w, cx));
            s.submit_prompt(false, w, cx);
            original
        })
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(
                matches!(s.live.test_commands.as_ref().expect("test port").try_recv(),
                Ok(Cmd::SendPrompt { prompt, .. }) if prompt == "Another prompt")
            );
            s.consume(Ev::TurnStarted { turn_id: None }, w, cx);
            s.consume(Ev::Error(AiError::TurnFailed), w, cx);
            assert_eq!(s.assistant.chat.retry.len(), 1);
            assert!(s.assistant.chat.messages[1].retry_plain);
            s.consume(Ev::Disconnected(None), w, cx);
            assert_eq!(
                s.live.error.as_deref(),
                s.assistant.chat.messages[1].error.as_deref()
            );
            assert!(!s.can_retry_prompt());
            assert!(s.can_reconnect_chat());
            s.assistant
                .draft
                .update(cx, |d, cx| d.set_value("Newer draft", w, cx));
            s.test_live(w, cx);
            s.live.snapshot.caps.supports_images = true;
            s.notify_assistant(cx);
        })
    });
    click_chat(&mut v, "retry-turn-0");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let rx = s.live.test_commands.as_ref().expect("test port");
            assert_eq!(rx.try_recv().expect("retried prompt"), original);
            assert!(rx.try_recv().is_err());
            assert_eq!(s.assistant.draft.read(cx).value(), "Newer draft");
            assert!(s.assistant.chat.retry.is_empty());
            assert!(s.assistant.chat.messages[1].retry_plain);
            s.consume(Ev::TurnStarted { turn_id: None }, w, cx);
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
            assert!(s.assistant.chat.retry.is_empty());
            assert!(s.assistant.chat.messages[1].retry_plain);
        })
    });
    app.quit();
}

#[::core::prelude::v1::test]
fn requested_compaction_blocks_prompt_until_terminal_and_recovers_after_rejection() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.assistant
                .draft
                .update(cx, |d, cx| d.set_value("/compact", w, cx));
            s.submit_prompt(false, w, cx);
            assert!(matches!(
                s.live.test_commands.as_ref().expect("test port").try_recv(),
                Ok(Cmd::CompactSession)
            ));
            assert!(s.live.compacting);
            assert!(!s.assistant.chat.running());
            s.consume(Ev::TurnStarted { turn_id: None }, w, cx);
            s.consume(
                Ev::Compaction {
                    in_progress: true,
                    summary: None,
                },
                w,
                cx,
            );
            s.consume(
                Ev::CommandError {
                    option_id: None,
                    message: AiError::RequestFailed,
                },
                w,
                cx,
            );
            assert!(s.live.compacting);
            assert_eq!(s.assistant.chat.scroll.item_count(), 1);
            s.assistant
                .draft
                .update(cx, |d, cx| d.set_value("Still editing", w, cx));
            s.submit_prompt(false, w, cx);
            assert!(
                s.live
                    .test_commands
                    .as_ref()
                    .expect("test port")
                    .try_recv()
                    .is_err()
            );
            assert_eq!(s.assistant.draft.read(cx).value(), "Still editing");
            cx.notify();
        })
    });
    v.run_until_parked();
    assert!(v.debug_bounds("compaction-running-0-0").is_some());
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.consume(Ev::Compaction { in_progress: false, summary: Some("Summary".into()) }, w, cx);
            assert!(s.live.compacting);
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
            assert!(!s.live.compacting);
            assert!(matches!(&s.assistant.chat.messages[0].segments[0],
                TurnSegment::Compaction(timeline::Compaction::Completed(Some(text))) if text.as_ref() == "Summary"));
            assert!(s.live.send(Cmd::CompactSession, &s.tr));
            assert!(matches!(s.live.test_commands.as_ref().expect("test port").try_recv(), Ok(Cmd::CompactSession)));
            s.consume(Ev::CommandError { option_id: None, message: AiError::TurnBusy }, w, cx);
            assert!(!s.live.compacting);
            assert!(s.live.send(Cmd::CompactSession, &s.tr));
            assert!(matches!(s.live.test_commands.as_ref().expect("test port").try_recv(), Ok(Cmd::CompactSession)));
            s.consume(Ev::Compaction { in_progress: true, summary: None }, w, cx);
            s.consume(Ev::CompactionInterrupted, w, cx);
            s.consume(Ev::TurnCancelled, w, cx);
            assert!(!s.live.compacting);
            assert_eq!(s.assistant.chat.messages.len(), 1);
            s.submit_prompt(false, w, cx);
        })
    });
    v.run_until_parked();
    v.update(|_, cx| {
        assert!(matches!(
            shell.read(cx).live.test_commands.as_ref().expect("test port").try_recv(),
            Ok(Cmd::SendPrompt { prompt, .. }) if prompt == "Still editing"
        ))
    });
    app.quit();
}

#[::core::prelude::v1::test]
fn compaction_renders_in_place_and_unfinished_rows_disappear_at_turn_end() {
    let _lane = WORKFLOW.lock();
    for cancelled in [false, true] {
        let (_dir, app, mut v, shell) = project_window("Hi");
        start(&mut v, &shell);
        let compaction = |in_progress, summary: Option<&str>| Ev::Compaction {
            in_progress,
            summary: summary.map(str::to_owned),
        };
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.settings.reduce = true;
                s.consume(Ev::TextDelta("前文".into()), w, cx);
                s.consume(compaction(true, None), w, cx);
                s.consume(compaction(true, None), w, cx);
                s.consume(Ev::TextDelta("后文".into()), w, cx);
                cx.notify();
            })
        });
        v.run_until_parked();
        assert!(v.debug_bounds("compaction-running-0-1").is_some());
        assert!(v.debug_bounds("compaction-completed-0-1").is_none());
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                if cancelled {
                    s.consume(Ev::CompactionInterrupted, w, cx);
                    assert!(s.assistant.chat.streaming());
                    assert!(matches!(
                        s.assistant.chat.messages[0].segments[1],
                        TurnSegment::Compaction(timeline::Compaction::Interrupted)
                    ));
                    s.consume(compaction(false, None), w, cx);
                    s.consume(Ev::TurnCancelled, w, cx);
                } else {
                    s.consume(compaction(false, None), w, cx);
                    s.consume(compaction(false, Some("摘要 📝")), w, cx);
                    s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
                }
                // A replay after the terminal event must never add a row.
                s.consume(compaction(true, None), w, cx);
                s.consume(compaction(false, Some("过时")), w, cx);
                let message = &s.assistant.chat.messages[0];
                let [TurnSegment::Prose(before), TurnSegment::Compaction(state), TurnSegment::Prose(after)] =
                    message.segments.as_slice()
                else {
                    panic!("expected one compaction between the two prose segments");
                };
                assert_eq!(before.display().as_ref(), "前文");
                assert_eq!(after.display().as_ref(), "后文");
                assert!(if cancelled {
                    matches!(state, timeline::Compaction::Interrupted)
                } else {
                    matches!(state, timeline::Compaction::Completed(Some(summary)) if summary.as_ref() == "摘要 📝")
                });
                cx.notify();
            })
        });
        v.run_until_parked();
        assert!(v.debug_bounds("compaction-running-0-1").is_none());
        assert_eq!(
            v.debug_bounds("compaction-completed-0-1").is_some(),
            !cancelled
        );
        app.quit();
    }
}

#[::core::prelude::v1::test]
fn expanded_ai_disclosures_only_paint_a_background_on_hover() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hi");
    start(&mut v, &shell);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.settings.reduce = true;
            s.consume(Ev::ThinkingDelta("Check the heading".into()), w, cx);
            s.consume(Ev::TextDelta("Here is the reply".into()), w, cx);
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
            cx.notify();
        })
    });
    v.run_until_parked();
    click_chat(&mut v, "worked-0-0");
    click_chat(&mut v, "thinking-0-0");
    click_chat(&mut v, "chat-expand-work");
    assert!(v.debug_bounds("reasoning-0-0").is_some());
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.begin_ai_diff_comment(0, "Revised heading".into(), w, cx);
        })
    });
    v.run_until_parked();
    v.simulate_keystrokes("o k enter");
    v.run_until_parked();
    v.update(|_, cx| assert!(shell.read(cx).assistant.review.expanded));

    for selector in [
        "worked-0-0",
        "thinking-0-0",
        "chat-expand-work",
        "review-toggle",
    ] {
        let bounds = v.debug_bounds(selector).expect(selector);
        for hovered in [true, false] {
            let pointer = if hovered {
                bounds.center()
            } else {
                point(px(0.), px(0.))
            };
            v.simulate_mouse_move(pointer, None, Default::default());
            v.run_until_parked();
            v.update(|w, cx| {
                let theme = &shell.read(cx).theme;
                let ui = theme.ui();
                let host = if selector == "review-toggle" {
                    ui.bg_elevated
                } else {
                    ui.bg_editor
                };
                let rect = w.pixel_snap_bounds(bounds).scale(w.scale_factor());
                let quads = w.painted_quads();
                let paints = |color| {
                    quads
                        .iter()
                        .any(|quad| quad.bounds == rect && quad.background == rgb(color).into())
                };
                assert_eq!(paints(theme.hover_surface(host)), hovered, "{selector}");
                assert!(!paints(host), "{selector}");
                assert!(!paints(theme.selected_bg()), "{selector}");
            });
        }
    }
    assert!(v.debug_bounds("reasoning-0-0").is_some());
    v.update(|_, cx| {
        let assistant = &shell.read(cx).assistant;
        assert!(assistant.trace_open);
        assert!(assistant.review.expanded);
    });
    click_chat(&mut v, "review-toggle");
    v.update(|_, cx| assert!(!shell.read(cx).assistant.review.expanded));
    click_chat(&mut v, "review-toggle");
    v.update(|_, cx| assert!(shell.read(cx).assistant.review.expanded));
    app.quit();
}

#[::core::prelude::v1::test]
fn tool_cards_preserve_disclosure_and_replace_streamed_output_by_call_id() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hi");
    let snapshot = |id: &str, output: &str, exit_code: Option<i32>| Ev::ToolActivity {
        call_id: Some(id.into()),
        name: "shell".into(),
        detail: "cargo test\nsecond line".into(),
        input: Some("cargo test".into()),
        output: Some(output.into()),
        status: Some(
            if exit_code.is_some() {
                "completed"
            } else {
                "running"
            }
            .into(),
        ),
        done: exit_code.is_some(),
        exit_code,
        kind: ToolKind::Execute,
        cwd: None,
        locations: Vec::new(),
        diff: None,
    };
    start(&mut v, &shell);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.consume(snapshot("a", "first", None), w, cx);
            s.consume(snapshot("b", "ok", Some(0)), w, cx);
            cx.notify();
        })
    });
    v.run_until_parked();
    assert_eq!(
        v.debug_bounds("tool-header-0-0").unwrap().size.height,
        px(26.)
    );
    assert!(v.debug_bounds("tool-details-0-0").is_none());
    click_chat(&mut v, "tool-header-0-0");
    click_chat(&mut v, "tool-copy-input-0-0");
    click_chat(&mut v, "tool-output-toggle-0-0");
    v.update(|w, cx| {
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("cargo test")
        );
        shell.update(cx, |s, cx| {
            s.consume(snapshot("a", "first\nsecond", None), w, cx);
            s.consume(
                snapshot("a", &"first\nsecond\n".repeat(40), Some(17)),
                w,
                cx,
            );
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
            let message = &s.assistant.chat.messages[0];
            assert_eq!(message.segments.len(), 2);
            let first = tool_at(message, 0);
            let second = tool_at(message, 1);
            assert_eq!(first.detail.as_ref(), "cargo test\nsecond line");
            assert_eq!(first.summary().as_ref(), "cargo test");
            assert!(first.expanded && first.failed());
            assert!(!first.output_open);
            assert!(!second.expanded && !second.failed());
            assert_eq!(second.completed_at, Some(second.started_at));
            assert!(message.completed.is_some());
            let rows = timeline::rows(&message.segments, true).collect::<Vec<_>>();
            let [timeline::Row::Work { range, elapsed }] = rows.as_slice() else {
                panic!("expected one completed work burst");
            };
            assert_eq!(*range, 0..2);
            assert_eq!(
                *elapsed,
                first.completed_at.unwrap().max(second.started_at)
                    - first.started_at.min(second.started_at)
            );
            assert!(
                timeline::work_label(&I18nBundle::default(), *elapsed, 2).starts_with("工作了 ")
            );
            cx.notify();
        })
    });
    v.run_until_parked();
    assert!(v.debug_bounds("worked-0-0").is_some());
    assert!(v.debug_bounds("thinking-0-0").is_none());
    assert!(v.debug_bounds("tool-header-0-0").is_none());
    click_chat(&mut v, "worked-0-0");
    assert!(v.debug_bounds("tool-exit-0-0-17").is_some());
    assert!(v.debug_bounds("tool-exit-0-1-0").is_some());
    assert!(v.debug_bounds("tool-details-0-1").is_none());
    click_chat(&mut v, "tool-output-toggle-0-0");
    assert_eq!(
        v.debug_bounds("tool-details-0-0").unwrap().size.height,
        px(180.)
    );
    click_chat(&mut v, "tool-copy-output-0-0");
    v.update(|_, cx| {
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("first\nsecond\n".repeat(40))
        )
    });
    click_chat(&mut v, "tool-header-0-0");
    assert!(v.debug_bounds("tool-details-0-0").is_none());
    click_chat(&mut v, "tool-header-0-1");
    assert!(v.debug_bounds("tool-details-0-1").is_some());
    app.quit();
}

#[::core::prelude::v1::test]
fn thinking_uses_themed_markdown_and_its_own_code_actions() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hi");
    start(&mut v, &shell);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.consume(
                Ev::ThinkingDelta("**Plan**\n\n~~~rust\nlet count = 3;\n~~~".into()),
                w,
                cx,
            );
            s.consume(Ev::TextDelta("Reply $x$".into()), w, cx);
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
            cx.notify();
        })
    });
    v.run_until_parked();
    assert!(v.debug_bounds("worked-0-0").is_some());
    assert!(v.debug_bounds("thinking-0-0").is_none());
    click_chat(&mut v, "worked-0-0");
    assert!(v.debug_bounds("thinking-0-0").is_some());
    assert!(v.debug_bounds("reasoning-0-0").is_none());
    click_chat(&mut v, "thinking-0-0");
    assert!(v.debug_bounds("reasoning-0-0").is_some());
    assert!(v.debug_bounds("copy-code").is_some());
    click_chat(&mut v, "thinking-0-0");
    assert!(v.debug_bounds("reasoning-0-0").is_none());
    app.quit();
}

#[::core::prelude::v1::test]
fn interleaved_work_and_prose_keep_their_chronology_and_tool_links() {
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("First line\nSecond line");
    let chapter_path = Path::new("src").join("chapter.typ");
    std::fs::write(dir.0.join(&chapter_path), "= Intro\n= Findings\n").unwrap();
    let outside = super::super::tests::Temp::new();
    let outside_path = outside.0.join("outside.typ");
    std::fs::write(&outside_path, "Outside the project").unwrap();
    let plan = |content: &str, status| PlanStep {
        content: content.into(),
        status,
    };
    let final_plan = vec![plan("Review findings", PlanStepStatus::Completed)];
    let diff = "-= Intro\n+= Replaced";
    start(&mut v, &shell);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            for event in [
                Ev::ThinkingDelta("Read the ".into()),
                Ev::ThinkingDelta("document".into()),
                Ev::ThinkingCompleted,
                Ev::ToolActivity {
                    call_id: Some("command".into()),
                    name: "shell".into(),
                    detail: "read main.typ".into(),
                    input: Some("read main.typ".into()),
                    output: Some("First line".into()),
                    status: None,
                    done: true,
                    exit_code: Some(0),
                    kind: ToolKind::Execute,
                    cwd: Some(dir.0.display().to_string()),
                    locations: vec![ToolLocation {
                        path: chapter_path.display().to_string(),
                        line: Some(2),
                    }],
                    diff: None,
                },
                Ev::TextDelta("Found the introduction.".into()),
                Ev::PlanUpdated(vec![plan("Read chapter", PlanStepStatus::InProgress)]),
                Ev::ThinkingDelta("Check the chapter".into()),
                Ev::ToolActivity {
                    call_id: Some("edit".into()),
                    name: "edit".into(),
                    detail: "main.typ".into(),
                    input: None,
                    output: None,
                    status: None,
                    done: true,
                    exit_code: None,
                    kind: ToolKind::Edit,
                    cwd: None,
                    locations: vec![
                        ToolLocation {
                            path: "main.typ".into(),
                            line: Some(2),
                        },
                        ToolLocation {
                            path: outside_path.display().to_string(),
                            line: Some(1),
                        },
                    ],
                    diff: Some(diff.into()),
                },
                Ev::TextDelta("Found the chapter.".into()),
                Ev::PlanUpdated(final_plan.clone()),
            ] {
                s.consume(event, w, cx);
            }
            let message = &s.assistant.chat.messages[0];
            let [
                TurnSegment::Reasoning {
                    text: first,
                    started_at,
                    completed_at,
                    expanded: false,
                },
                TurnSegment::ToolCall(command),
                TurnSegment::Prose(intro),
                TurnSegment::Plan(steps),
                TurnSegment::Reasoning {
                    text: second,
                    started_at: second_start,
                    completed_at: second_end,
                    expanded: false,
                },
                TurnSegment::ToolCall(edit),
                TurnSegment::Prose(chapter),
            ] = message.segments.as_slice()
            else {
                panic!("expected two work bursts separated by prose and the updated plan");
            };
            assert_eq!(first.display(), "Read the document");
            assert_eq!(second.display(), "Check the chapter");
            assert!(*started_at <= completed_at.unwrap());
            assert!(completed_at.unwrap() <= command.started_at);
            assert!(*second_start >= command.completed_at.unwrap());
            assert_eq!(*second_end, Some(edit.started_at));
            assert_eq!(command.kind, ToolKind::Execute);
            assert_eq!(edit.kind, ToolKind::Edit);
            assert_eq!(edit.diff.as_deref(), Some(diff));
            assert_eq!(intro.display(), "Found the introduction.");
            assert_eq!(chapter.display(), "Found the chapter.");
            assert_eq!(steps, &final_plan);
            assert_eq!(
                message.text.display(),
                "Found the introduction.Found the chapter."
            );
            cx.notify();
        })
    });
    v.run_until_parked();
    for selector in ["worked-0-0", "worked-0-4", "plan-0-3"] {
        assert!(v.debug_bounds(selector).is_some(), "{selector}");
    }
    for selector in [
        "thinking-0-0",
        "thinking-0-4",
        "tool-header-0-1",
        "tool-header-0-5",
    ] {
        assert!(v.debug_bounds(selector).is_none(), "{selector}");
    }
    let first = v.debug_bounds("worked-0-0").unwrap();
    let intro = v.debug_bounds("assistant-prose-0").unwrap();
    let plan_bounds = v.debug_bounds("plan-0-3").unwrap();
    let second = v.debug_bounds("worked-0-4").unwrap();
    let chapter = v.debug_bounds("assistant-prose-0-6").unwrap();
    assert!(first.bottom() <= intro.top());
    assert!(intro.bottom() <= plan_bounds.top());
    assert!(plan_bounds.bottom() <= second.top());
    assert!(second.bottom() <= chapter.top());
    click_chat(&mut v, "chat-expand-work");
    assert!(v.debug_bounds("thinking-0-0").is_some());
    assert!(v.debug_bounds("thinking-0-4").is_some());

    click_chat(&mut v, "tool-header-0-1");
    assert!(v.debug_bounds("tool-cwd-0-1").is_some());
    click_chat(&mut v, "tool-location-0-1-0");
    wait_for_chat_peer(&mut v, &shell, "command location opened", |s| {
        s.active()
            .is_some_and(|tab| tab.path.ends_with(&chapter_path))
    });
    v.update(|_, cx| {
        let s = shell.read(cx);
        let editor = s.editor().unwrap();
        let (text, lines) = editor.read(cx).selected_text().unwrap();
        assert_eq!(text.trim_end(), "= Findings");
        assert_eq!(lines, (2, 2));
    });
    click_chat(&mut v, "tool-header-0-1");
    click_chat(&mut v, "tool-header-0-5");
    assert!(v.debug_bounds("tool-diff-0-5").is_some());
    click_chat(&mut v, "tool-location-0-5-0");
    wait_for_chat_peer(&mut v, &shell, "edit location opened", |s| {
        s.active().is_some_and(|tab| tab.path.ends_with("main.typ"))
    });
    click_chat(&mut v, "tool-location-0-5-1");
    wait_for_chat_peer(&mut v, &shell, "outside location rejected", |s| {
        s.overlay.notice == Some(K::OpenFailed)
    });
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(s.active().unwrap().path.ends_with("main.typ"));
            let editor = s.editor().unwrap();
            let (text, lines) = editor.read(cx).selected_text().unwrap();
            assert_eq!(text, "Second line");
            assert_eq!(lines, (2, 2));
            assert_eq!(
                editor.read(cx).snapshot().to_string(),
                "First line\nSecond line"
            );
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
            assert!(s.assistant.chat.messages[0].completed.is_some());
        })
    });
    app.quit();
}

#[::core::prelude::v1::test]
fn narrow_composer_keeps_the_active_model_and_exposes_secondary_choices() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hi");
    let label = "GPT-6.3 Astra";
    let needed = v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.settings.assistant_width = Some(260.);
            s.live.snapshot.options[0].choices[0].label = ChoiceLabel::Peer(label.into());
            cx.notify();
            surface::advance(w, label, 12.) + px(38.)
        })
    });
    v.run_until_parked();
    assert!(v.debug_bounds("assistant-model").unwrap().size.width >= needed);
    assert!(
        v.debug_bounds("assistant-effort").is_none() && v.debug_bounds("assistant-fast").is_none()
    );
    click_chat(&mut v, "assistant-more");
    assert!(
        v.debug_bounds("menu-heading-0").is_some() && v.debug_bounds("menu-heading-3").is_some()
    );
    v.simulate_keystrokes("escape");
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.settings.assistant_width = Some(600.);
            cx.notify();
        })
    });
    v.run_until_parked();
    assert!(
        v.debug_bounds("assistant-effort").is_some() && v.debug_bounds("assistant-fast").is_some()
    );
    assert!(v.debug_bounds("assistant-more").is_none());
    app.quit();
}

#[::core::prelude::v1::test]
fn live_commands_use_advertised_prefixes_and_utf8_cursor_ranges() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.settings.assistant_width = Some(520.);
            w.focus(&s.assistant.draft.focus_handle(cx), cx);
            let commands = [('/', "/review"), ('$', "$skill_name"), ('※', "总结")]
                .into_iter()
                .map(|(trigger, name)| SlashCommand {
                    trigger,
                    name: name.into(),
                    description: "helper".into(),
                    argument_hint: None,
                    kind: if trigger == '/' {
                        CommandKind::Command
                    } else {
                        CommandKind::Skill
                    },
                })
                .collect();
            s.consume(Ev::CommandsUpdated(commands), w, cx);
            cx.notify();
        })
    });
    for (token, inserted) in [("$", "$skill_name "), ("/", "/review "), ("※总", "※总结 ")] {
        v.update(|w, cx| {
            shell
                .read(cx)
                .assistant
                .draft
                .clone()
                .update(cx, |d, cx| d.insert(token, w, cx));
        });
        v.run_until_parked();
        assert!(v.debug_bounds("slash-row-0").is_some(), "{token}");
        assert!(v.debug_bounds("slash-row-1").is_none());
        v.simulate_keystrokes("tab");
        v.run_until_parked();
        v.update(|_, cx| {
            assert!(
                shell
                    .read(cx)
                    .assistant
                    .draft
                    .read(cx)
                    .value()
                    .ends_with(inserted)
            )
        });
    }
    for text in ["x$skill", "$ ", "/src/file", "/C:", "never!"] {
        v.update(|w, cx| {
            shell
                .read(cx)
                .assistant
                .draft
                .clone()
                .update(cx, |d, cx| d.set_value(text, w, cx));
        });
        v.run_until_parked();
        assert!(v.debug_bounds("slash-menu").is_none(), "{text}");
    }
    app.quit();
}

fn completed_chat(v: &mut VisualTestContext, shell: &Entity<Workbench>) {
    start(v, shell);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.consume(Ev::ThinkingDelta("private reasoning".into()), w, cx);
            s.consume(Ev::TextDelta("Answer 世界".into()), w, cx);
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
        })
    });
    v.run_until_parked();
}

fn assert_centered_divider(v: &mut VisualTestContext) {
    v.run_until_parked();
    let row = v.debug_bounds("chat-divider-0-0").unwrap();
    let label = v.debug_bounds("chat-divider-label-0-0").unwrap();
    assert!((f32::from(row.center().x - label.center().x)).abs() <= 0.5);
    assert!(v.debug_bounds("user-bubble-0").is_some());
    assert!(v.debug_bounds("user-bubble-1").is_none());
}

#[::core::prelude::v1::test]
fn confirmed_model_change_adds_one_divider_without_restarting_the_thread() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    completed_chat(&mut v, &shell);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let generation = s.live.generation;
            s.choose_live(generation, "model".into(), "on".into());
            assert!(matches!(
                s.live.test_commands.as_ref().unwrap().try_recv(),
                Ok(Cmd::SetConfigOption { .. })
            ));
            assert!(s.assistant.chat.messages[0].divider_after.is_none());
            let mut opts = s.live.snapshot.options.clone();
            opts[0].current_value = "on".into();
            opts[0].choices[1].label = ChoiceLabel::Peer("Live Model".into());
            s.consume(Ev::ConfigOptionsUpdated(opts.clone()), w, cx);
            opts[1].current_value = "on".into();
            s.consume(Ev::ConfigOptionsUpdated(opts), w, cx);
            assert_eq!(s.live.generation, generation);
            assert_eq!(s.assistant.chat.messages.len(), 1);
            let m = &s.assistant.chat.messages[0];
            assert_eq!(m.prompt.plain, "Hello");
            assert_eq!(m.text.display(), "Answer 世界");
            assert!(m.divider_after.as_ref().unwrap().contains("Live Model"));
            cx.notify();
        })
    });
    assert_centered_divider(&mut v);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant
                .draft
                .update(cx, |d, cx| d.insert("Follow up", w, cx));
            s.submit_prompt(false, w, cx);
        })
    });
    v.run_until_parked();
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(matches!(s.live.test_commands.as_ref().unwrap().try_recv(), Ok(Cmd::SendPrompt{prompt,..}) if prompt == "Follow up"));
    });
    app.quit();
}

#[::core::prelude::v1::test]
fn harness_change_keeps_history_and_retries_wire_only_handoff_until_accepted() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    completed_chat(&mut v, &shell);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            compose_with_comment(s, w, cx);
            let generation = s.live.generation;
            s.assistant.chat.mark_switch("Previous switch".into());
            s.select_harness(settings::HarnessChoice::Profile("dsh".into()), w, cx);
            s.sync_chat(w, cx);
            assert!(s.live.generation > generation && !s.live.connected());
            let name = &s.settings.current_profile().unwrap().display_name;
            assert_eq!(s.assistant.chat.messages.len(), 1);
            let m = &s.assistant.chat.messages[0];
            assert_eq!(m.text.display(), "Answer 世界");
            let expected = s.tr.text(K::HarnessSwitched).replace("{name}", name);
            assert_eq!(m.divider_after.as_deref(), Some(expected.as_str()));
            s.test_live(w, cx);
            assert_unsent(s, cx);
            cx.notify();
        })
    });
    assert_centered_divider(&mut v);
    for reject in [true, false] {
        let current = if reject {
            "Continue"
        } else {
            "/skill Continue"
        };
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                if !reject {
                    s.assistant
                        .draft
                        .update(cx, |d, cx| d.set_value(current, w, cx));
                }
                s.submit_prompt(false, w, cx);
            })
        });
        v.run_until_parked();
        v.update(|w, cx| shell.update(cx, |s, cx| {
            let Cmd::SendPrompt {prompt, prior_context, quotes, ..} = s.live.test_commands.as_ref().unwrap().try_recv().unwrap() else {panic!()};
            assert_eq!(prompt, current);
            assert_eq!(prior_context.as_deref(), Some("<prior_conversation_context>\n[User]: Hello\n[Assistant]: Answer 世界\n</prior_conversation_context>"));
            assert_eq!(quotes[0].comment.as_deref(), Some("Clarify"));
            assert_eq!(s.assistant.chat.messages[1].prompt.plain, current);
            s.consume(Ev::TurnStarted {turn_id:None},w,cx);
            if reject {
                s.consume(Ev::Error(AiError::TurnStartFailed), w,cx);
                assert_unsent(s,cx);
                assert_eq!(s.assistant.chat.messages.len(), 1);
            }
        }));
    }
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.consume(Ev::TextDelta("Accepted".into()), w, cx);
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
            s.assistant
                .draft
                .update(cx, |d, cx| d.insert("Next", w, cx));
            s.submit_prompt(false, w, cx);
        })
    });
    v.run_until_parked();
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(matches!(s.live.test_commands.as_ref().unwrap().try_recv(), Ok(Cmd::SendPrompt{prompt,prior_context: None,..}) if prompt == "Next"));
    });
    app.quit();
}

#[::core::prelude::v1::test]
fn switching_during_generation_preserves_inline_draft_until_explicit_new_session() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    start(&mut v, &shell);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.consume(Ev::TextDelta("Partial".into()), w, cx);
            compose_with_comment(s, w, cx);
            s.attach_reference(w, cx);
            let draft = s.assistant.draft.read(cx).content();
            let expected = s.chat_request(false, cx).unwrap();
            assert!(!expected.contexts.is_empty());
            s.select_harness(settings::HarnessChoice::Profile("agy".into()), w, cx);
            assert!(!s.assistant.chat.running());
            assert_eq!(s.assistant.chat.messages[0].text.display(), "Partial");
            assert_eq!(s.assistant.draft.read(cx).content(), draft);
            let actual = s.chat_request(false, cx).unwrap();
            assert_eq!(actual.contexts, expected.contexts);
            assert_eq!(actual.quotes, expected.quotes);
            s.test_live(w, cx);
            s.new_chat(w, cx);
            s.consume(
                Ev::Connected {
                    session_id: "fresh".into(),
                    agent_name: "agent".into(),
                    capabilities: Default::default(),
                },
                w,
                cx,
            );
            assert!(s.assistant.chat.messages.is_empty());
            assert!(s.assistant.draft.read(cx).value().is_empty());
            s.assistant.draft.update(cx, |d, cx| d.insert("New", w, cx));
            s.submit_prompt(false, w, cx);
        })
    });
    v.run_until_parked();
    v.update(|_, cx| {
        let s = shell.read(cx);
        let rx = s.live.test_commands.as_ref().unwrap();
        assert_eq!(rx.try_recv().unwrap(), Cmd::NewSession);
        assert!(matches!(rx.try_recv(),Ok(Cmd::SendPrompt{prompt,..}) if prompt == "New"));
    });
    app.quit();
}

#[::core::prelude::v1::test]
fn chat_math_selection_is_translucent_after_theme_changes() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Math");
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            for (mode, alpha) in [(ThemeMode::Dark, 0.32), (ThemeMode::Light, 0.24)] {
                s.theme = Theme::new(mode);
                typeditor_theme::sync_gpui_theme!(cx, &s.theme);
                let selection = gpui_base::Theme::global(cx).tokens.colors.selection;
                assert!(
                    selection.a > 0.15 && selection.a < 0.5,
                    "{mode:?}: {selection:?}"
                );
                assert_eq!(
                    selection,
                    Hsla::from(rgb(s.ui().accent_brand)).opacity(alpha)
                );
                assert_eq!(s.markdown_style(cx).selection(), selection);
                assert_eq!(s.markdown_style(cx).code_background(), transparent_black());
                let code = s.inline_code_style();
                let plate = &code.box_shadow.as_ref().unwrap()[0];
                assert_eq!(plate.color, Hsla::from(rgb(s.ui().bg_elevated)));
                assert_eq!(plate.blur_radius, px(0.));
                assert_eq!(plate.spread_radius, px(-3.));
                assert_eq!(code.padding.left, Some(px(7.).into()));
                assert_eq!(code.padding.right, code.padding.left);
            }
        });
    });
    app.quit();
}

#[::core::prelude::v1::test]
fn wave7_live_slash_options_usage_and_session_fence() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.settings.assistant_width = Some(480.);
            s.consume(
                Ev::UsageUpdated(ContextUsage {
                    used_tokens: 950,
                    max_tokens: 1000,
                    percent: None,
                }),
                w,
                cx,
            );
            s.consume(
                Ev::CommandsUpdated(
                    vec!["old", "diagram", "diff"]
                        .into_iter()
                        .map(|name| SlashCommand {
                            trigger: '/',
                            name: name.into(),
                            description: "helper".into(),
                            argument_hint: None,
                            kind: CommandKind::Skill,
                        })
                        .collect(),
                ),
                w,
                cx,
            );
            w.focus(&s.assistant.draft.focus_handle(cx), cx);
            s.assistant
                .draft
                .update(cx, |d, cx| d.insert("https://host/d", w, cx));
            cx.notify();
        })
    });
    v.run_until_parked();
    assert!(v.debug_bounds("chat-usage").is_some());
    assert_eq!(
        v.debug_bounds("usage-ring").unwrap().size,
        size(px(14.), px(14.))
    );
    assert!(v.debug_bounds("assistant-model").is_some());
    assert!(v.debug_bounds("slash-menu").is_none());
    v.simulate_keystrokes("space / d i");
    v.run_until_parked();
    assert!(v.debug_bounds("slash-row-1").is_some());
    assert!(v.debug_bounds("slash-row-2").is_none());
    v.simulate_keystrokes("down tab");
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert_eq!(s.assistant.draft.read(cx).value(), "https://host/d /diff ");
            let g = s.live.generation;
            s.choose_live(g, "model".into(), "on".into());
            let command = s.live.test_commands.as_ref().unwrap().try_recv().unwrap();
            assert!(matches!(command,Cmd::SetConfigOption{value,..} if value=="on"));
            s.switch_session(Cmd::NewSession, cx);
            s.consume(
                Ev::Connected {
                    session_id: "two".into(),
                    agent_name: "agent".into(),
                    capabilities: Default::default(),
                },
                w,
                cx,
            );
            assert!(
                s.live.snapshot.usage.is_none()
                    && s.live.snapshot.options.is_empty()
                    && s.live.snapshot.commands.is_none()
            );
            assert!(g < s.live.generation);
        });
    });
    app.quit();
}
#[::core::prelude::v1::test]
fn wave7_interactive_requests_review_and_vector_math() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.settings.assistant_width = Some(520.);
            s.assistant.open = true;
            s.settings.reduce = true;
            s.assistant.draft.update(cx, |d, cx| d.insert("Hi", w, cx));
            s.submit_prompt(false, w, cx);
        })
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let command = s.live.test_commands.as_ref().unwrap().try_recv().unwrap();
            assert!(matches!(command,Cmd::SendPrompt{prompt,..}if prompt=="Hi"));
            s.consume(Ev::TurnStarted { turn_id: None }, w, cx);
            s.consume(
                Ev::ApprovalRequested(ApprovalRequest {
                    request_id: "1".into(),
                    title: ApprovalTitle::Peer("Test".into()),
                    kind: ApprovalKind::Permission,
                    detail: "read".into(),
                    options: vec![ApprovalOption {
                        id: "ok".into(),
                        label: ApprovalAction::Allow,
                        allow: true,
                    }],
                }),
                w,
                cx,
            );
            s.consume(
                Ev::QuestionRequested(QuestionRequest {
                    request_id: "2".into(),
                    prompt: "Choose".into(),
                    options: ["foo", "bar"]
                        .into_iter()
                        .map(|value| QuestionOption {
                            label: value.into(),
                            value: value.into(),
                            description: None,
                        })
                        .collect(),
                    multi_select: true,
                    allow_custom: true,
                }),
                w,
                cx,
            );
            cx.notify()
        });
    });
    let click = |v: &mut VisualTestContext, id: &'static str| {
        v.run_until_parked();
        let b = v.debug_bounds(id).unwrap_or_else(|| panic!("missing {id}"));
        v.simulate_click(b.center(), Default::default());
        v.run_until_parked();
    };
    v.run_until_parked();
    for id in ["request-0-0-0", "request-0-1-submit"] {
        assert_eq!(v.debug_bounds(id).unwrap().size.height, px(28.));
    }
    for id in [
        "request-0-0-0",
        "request-0-1-0",
        "request-0-1-1",
        "request-0-1-submit",
    ] {
        click(&mut v, id)
    }
    for id in ["request-0-0-settled", "request-0-1-settled"] {
        assert!(v.debug_bounds(id).is_some(), "{id}")
    }
    let body =
        "Answer\n\n$\\frac{1}{2}$ and \\(x^2\\) and $$frac(1, 2)$$\n\n`$code$`\n\n```typ\n$x$\n```";
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let rx = s.live.test_commands.as_ref().unwrap();
            let command = rx.try_recv().unwrap();
            assert!(matches!(command,Cmd::RespondApproval{option_id,..} if option_id=="ok"));
            let command = rx.try_recv().unwrap();
            assert!(matches!(command,Cmd::RespondQuestion{answers,..} if answers==["foo", "bar"]));
            assert!(!s.assistant.chat.messages[0].requests[1].has_custom());
            s.consume(Ev::TextDelta(body.into()), w, cx);
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
            cx.notify();
        });
    });
    v.run_until_parked();
    v.update(|_, cx| shell.read(cx).assistant.chat.math.assert_rendered());
    for id in ["vector-formula-0", "vector-formula-1", "vector-formula-2"] {
        assert!(v.debug_bounds(id).is_some(), "{id}")
    }
    click(&mut v, "quote-0");
    assert_eq!(
        v.debug_bounds("inline-reference-0").unwrap().size.height,
        px(18.)
    );
    click(&mut v, "comment-0");
    let card = v.debug_bounds("comment-entry").unwrap();
    assert_surface_paint(&mut v, &shell, &["comment-entry"], &[]);
    let excerpt = v.debug_bounds("comment-excerpt").unwrap();
    let input = v.debug_bounds("comment-input-ring").unwrap();
    let actions = v.debug_bounds("comment-actions").unwrap();
    assert!(input.top() - excerpt.bottom() >= px(8.));
    assert!(actions.top() - input.bottom() >= px(8.));
    assert_eq!(card.bottom() - actions.bottom(), px(11.));
    assert!(
        v.debug_bounds("submit-comment").unwrap().left()
            > v.debug_bounds("cancel-comment").unwrap().right()
    );
    v.simulate_keystrokes("a b enter");
    v.run_until_parked();
    assert!(v.debug_bounds("pending-review").is_some());
    click(&mut v, "send-chat");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let Cmd::SendPrompt { quotes, .. } =
                s.live.test_commands.as_ref().unwrap().try_recv().unwrap()
            else {
                panic!()
            };
            assert_eq!(quotes.len(), 2);
            assert_eq!(quotes[0].excerpt, "Answer");
            assert_eq!(quotes[1].comment.as_deref(), Some("ab"));
            s.consume(Ev::TurnStarted { turn_id: None }, w, cx);
            cx.notify();
        })
    });
    v.run_until_parked();
    assert!(v.debug_bounds("sent-quote-1-1").is_some());
    assert!(v.debug_bounds("pending-review").is_none());
    app.quit();
}

#[::core::prelude::v1::test]
fn comment_with_six_lines_stays_inside_short_chat_viewport() {
    let _lane = WORKFLOW.lock();
    for (english, width, scale) in [(true, 260., 1.), (false, 320., 1.5)] {
        let (_dir, app, mut v, shell) = project_window("Hi");
        v.simulate_scale_factor_change(scale);
        v.simulate_resize(size(px(1440.), px(400.)));
        let body = if english {
            "This excerpt wraps to a second line in the narrow assistant panel."
        } else {
            "这是一个较长的回复段落， 需要在窄面板中显示为两行， 以供用户批注并检查输入框周围的间距。 此处为第二行摘录。"
        };
        start(&mut v, &shell);
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.settings.english = english;
                s.tr = s.settings.bundle();
                s.settings.assistant_width = Some(width);
                s.consume(Ev::TextDelta(body.into()), w, cx);
                s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
                cx.notify();
            })
        });
        click_chat(&mut v, "comment-0");
        v.simulate_keystrokes(
            "a shift-enter b shift-enter c shift-enter d shift-enter e shift-enter f",
        );
        v.run_until_parked();
        let viewport = v.update(|_, cx| shell.read(cx).assistant.chat.scroll.viewport_bounds());
        let card = v.debug_bounds("comment-entry").unwrap();
        let excerpt = v.debug_bounds("comment-excerpt").unwrap();
        let ring = v.debug_bounds("comment-input-ring").unwrap();
        let actions = v.debug_bounds("comment-actions").unwrap();
        let composer = v.debug_bounds("assistant-composer").unwrap();
        assert!(
            card.top() >= viewport.top() && card.bottom() <= viewport.bottom(),
            "{scale} {card:?} {viewport:?}"
        );
        assert!(excerpt.size.height >= px(35.), "{scale} {excerpt:?}");
        assert!(ring.size.height >= px(34.) && ring.size.height < px(114.));
        eprintln!(
            "{scale}× width {width}, viewport {viewport:?}, card {card:?}, ring {ring:?}, actions {actions:?}"
        );
        assert!(
            ring.top() - excerpt.bottom() >= px(8.) && actions.top() - ring.bottom() >= px(8.),
            "{scale} {excerpt:?} {ring:?} {actions:?}"
        );
        for id in ["submit-comment", "cancel-comment"] {
            let button = v.debug_bounds(id).unwrap();
            assert!(
                button.bottom() <= composer.top()
                    && button.bottom() <= card.bottom()
                    && button.top() >= actions.top(),
                "{scale} {card:?} {button:?} {composer:?}"
            );
        }
        click_chat(&mut v, "submit-comment");
        v.update(|_, cx| {
            assert_eq!(
                shell.read(cx).assistant.review.comments[0]
                    .anchor
                    .comment
                    .as_deref(),
                Some("a\nb\nc\nd\ne\nf")
            )
        });
        app.quit();
    }
}

#[::core::prelude::v1::test]
fn wave7_selection_popover_freezes_only_the_highlighted_excerpt() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            s.settings.reduce = true;
            s.assistant.open = true;
            let mut message = Message::default();
            let now = Instant::now();
            message.observe(Ev::TextDelta("Alpha beta gamma delta".into()), now);
            message.settle(now);
            message.completed = Some((Duration::from_secs(3), "10:00".into()));
            s.assistant.chat.messages.push(message);
            cx.notify()
        })
    });
    v.run_until_parked();
    let box_ = v.debug_bounds("assistant-prose-0").unwrap();
    let a = point(box_.left() + px(1.), box_.top() + px(9.));
    let b = point(a.x + px(43.), a.y);
    v.simulate_mouse_down(a, MouseButton::Left, Default::default());
    v.simulate_mouse_move(b, MouseButton::Left, Default::default());
    v.simulate_mouse_up(b, MouseButton::Left, Default::default());
    v.run_until_parked();
    let selected = v.update(|_, cx| {
        shell
            .read(cx)
            .assistant
            .review
            .selection
            .as_ref()
            .unwrap()
            .anchor
            .excerpt
            .clone()
    });
    assert!(!selected.is_empty() && !selected.contains("delta"));
    let bar = v.debug_bounds("quote-selection").unwrap();
    assert_surface_paint(
        &mut v,
        &shell,
        &["quote-selection"],
        &["quote-selection-divider-1", "quote-selection-divider-2"],
    );
    let button = v.debug_bounds("selection-quote").unwrap();
    let end = v.debug_bounds("selection-copy").unwrap();
    let middle = v.debug_bounds("selection-comment").unwrap();
    let labelled = v.debug_bounds("selection-comment-label").is_some();
    for id in ["selection-copy-label", "selection-quote-label"] {
        assert_eq!(v.debug_bounds(id).is_some(), labelled);
    }
    assert_eq!(button.left() - bar.left(), px(3.));
    assert_eq!(bar.right() - end.right(), px(3.));
    assert_eq!(middle.left() - button.right(), px(1.));
    assert_eq!(end.left() - middle.right(), px(1.));
    assert_eq!(middle.top() - bar.top(), px(3.));
    assert_eq!(bar.bottom() - middle.bottom(), px(3.));
    assert!(bar.contains(&button.center()));
    v.simulate_click(button.center(), Default::default());
    v.run_until_parked();
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            let request = s.chat_request(false, cx).unwrap();
            assert_eq!(request.quotes[0].excerpt, selected);
        })
    });
    app.quit()
}

#[::core::prelude::v1::test]
fn wave7_cancel_expires_questions_and_keeps_the_session_for_the_next_prompt() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Test");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.consume(
                Ev::Connected {
                    session_id: String::new(),
                    agent_name: "script".into(),
                    capabilities: SessionCapabilities {
                        supports_cancel: true,
                        ..Default::default()
                    },
                },
                w,
                cx,
            );
            assert!(s.live.connected());
            s.assistant.draft.update(cx, |d, cx| d.insert("One", w, cx));
            s.submit_prompt(false, w, cx);
        })
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.consume(Ev::TurnStarted { turn_id: None }, w, cx);
            s.consume(custom_question("a"), w, cx);
            assert!(s.assistant.chat.waiting());
            assert!(s.assistant.chat.messages[0].requests[0].has_custom());
            s.stop_turn(cx);
            assert!(
                !s.assistant.chat.messages[0].requests[0]
                    .custom_input()
                    .unwrap()
                    .read(cx)
                    .is_editable()
            );
            s.stop_turn(cx);
            assert!(s.assistant.chat.cancelling() && !s.assistant.chat.waiting());
            s.assistant.draft.update(cx, |d, cx| d.insert("Two", w, cx));
            s.submit_prompt(false, w, cx);
            assert_eq!(s.assistant.chat.followups.len(), 1);
            s.consume(Ev::TextDelta("late".into()), w, cx);
            assert!(s.assistant.chat.messages[0].text.is_empty());
            s.consume(custom_question("queued"), w, cx);
            assert!(
                !s.assistant.chat.messages[0].requests[1]
                    .custom_input()
                    .unwrap()
                    .read(cx)
                    .is_editable()
            );
            s.consume(
                Ev::CommandError {
                    option_id: None,
                    message: AiError::RequestFailed,
                },
                w,
                cx,
            );
            assert!(s.assistant.chat.cancelling() && !s.assistant.chat.waiting());
            assert!(s.assistant.chat.messages[0].requests[0].open());
            s.consume(Ev::InterruptRejected(AiError::RequestFailed), w, cx);
            assert!(s.assistant.chat.streaming() && s.assistant.chat.waiting());
            let requests = &s.assistant.chat.messages[0].requests;
            assert_eq!(requests.len(), 2);
            assert!(requests.iter().all(cards::Request::open));
            assert!(
                requests
                    .iter()
                    .all(|r| r.custom_input().unwrap().read(cx).is_editable())
            );
            s.stop_turn(cx);
            assert!(s.assistant.chat.cancelling());
            assert!(s.assistant.chat.messages[0].requests[0].has_custom());
            s.consume(Ev::TurnCancelled, w, cx);
            assert!(
                s.assistant.chat.messages[0]
                    .requests
                    .iter()
                    .all(|r| !r.open() && !r.has_custom())
            );
            s.live.error = None;
            s.consume(Ev::InterruptRejected(AiError::RequestFailed), w, cx);
            assert!(!s.assistant.chat.running());
            assert!(s.live.error.is_none());
            assert_eq!(s.assistant.chat.followups.len(), 1);
            cx.notify();
        })
    });
    click_chat(&mut v, "edit-queued-0");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert_eq!(s.assistant.draft.read(cx).value(), "Two");
            assert_eq!(s.assistant.chat.followups.len(), 0);
            s.submit_prompt(false, w, cx);
        })
    });
    v.run_until_parked();
    v.update(|_, cx| {
        let s = shell.read(cx);
        let rx = s.live.test_commands.as_ref().unwrap();
        assert!(matches!(rx.try_recv(),Ok(Cmd::SendPrompt{prompt,..})if prompt=="One"));
        assert!(matches!(rx.try_recv(), Ok(Cmd::CancelTurn)));
        assert!(matches!(rx.try_recv(), Ok(Cmd::CancelTurn)));
        assert!(matches!(rx.try_recv(),Ok(Cmd::SendPrompt{prompt,..})if prompt=="Two"));
        assert!(rx.try_recv().is_err())
    });
    app.quit()
}

fn tool_at(message: &Message, index: usize) -> &ToolStep {
    let TurnSegment::ToolCall(tool) = &message.segments[index] else {
        panic!("expected tool call at segment {index}");
    };
    tool
}

fn start(v: &mut VisualTestContext, shell: &Entity<Workbench>) {
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.settings.assistant_width = Some(520.);
            s.assistant
                .draft
                .update(cx, |d, cx| d.insert("Hello", w, cx));
            s.submit_prompt(false, w, cx);
        })
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(matches!(
                s.live.test_commands.as_ref().unwrap().try_recv(),
                Ok(Cmd::SendPrompt { prompt, images, .. }) if prompt == "Hello" && images.is_empty()
            ));
            s.consume(Ev::TurnStarted { turn_id: None }, w, cx);
            cx.notify();
        })
    });
}

#[::core::prelude::v1::test]
fn enter_steers_only_confirmed_turns_and_stop_keeps_the_composer_draft() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    v.update(|_, cx| shell.update(cx, |s, _| s.live.snapshot.caps.supports_steer = true));
    start(&mut v, &shell);
    v.update(|_, cx| assert!(!shell.read(cx).can_steer()));
    v.run_until_parked();
    assert!(v.debug_bounds("stop-chat").is_none());
    click_chat(&mut v, "send-chat");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(s.assistant.chat.cancelling());
            let rx = s.live.test_commands.as_ref().unwrap();
            assert_eq!(rx.try_recv().unwrap(), Cmd::CancelTurn);
            s.consume(Ev::TurnCancelled, w, cx);
            assert!(s.assistant.chat.messages.is_empty());
            s.assistant.draft.update(cx, |d, cx| {
                d.set_value("Start", w, cx);
                d.focus(w, cx);
            });
            s.submit_prompt(false, w, cx);
        })
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(matches!(
                s.live.test_commands.as_ref().unwrap().try_recv(),
                Ok(Cmd::SendPrompt { prompt, .. }) if prompt == "Start"
            ));
            assert!(!s.can_steer());
            s.consume(
                Ev::TurnStarted {
                    turn_id: Some("active".into()),
                },
                w,
                cx,
            );
            s.consume(Ev::TextDelta("Before steering.".into()), w, cx);
            assert!(s.can_steer());
            cx.notify();
        })
    });
    v.run_until_parked();
    assert!(v.debug_bounds("send-chat").is_some());
    assert!(v.debug_bounds("stop-chat").is_none());
    v.simulate_keystrokes("s h o r t e r");
    v.run_until_parked();
    assert!(v.debug_bounds("stop-chat").is_some());
    v.simulate_keystrokes("enter");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(matches!(
                s.live.test_commands.as_ref().unwrap().try_recv(),
                Ok(Cmd::SteerTurn { prompt, contexts, quotes, images })
                    if prompt == "shorter" && contexts.is_empty() && quotes.is_empty() && images.is_empty()
            ));
            assert_eq!(s.assistant.chat.followups.len(), 1);
            let message = s.assistant.chat.messages.last().unwrap();
            assert!(matches!(message.segments.as_slice(), [TurnSegment::Prose(_)]));
            s.consume(Ev::SteerAccepted { turn_id: "stale".into() }, w, cx);
            assert_eq!(s.assistant.chat.followups.len(), 1);
            assert_eq!(s.assistant.chat.messages.last().unwrap().segments.len(), 1);
            s.consume(Ev::SteerAccepted { turn_id: "active".into() }, w, cx);
            s.consume(Ev::TextDelta("After steering.".into()), w, cx);
            assert_eq!(s.assistant.chat.followups.len(), 0);
            let message = s.assistant.chat.messages.last().unwrap();
            assert!(matches!(
                message.segments.as_slice(),
                [TurnSegment::Prose(before), TurnSegment::Steer { prompt, quotes, images }, TurnSegment::Prose(after)]
                    if before.display() == "Before steering." && prompt.plain == "shorter"
                        && quotes.is_empty() && images.is_empty() && after.display() == "After steering."
            ));
            cx.notify();
        })
    });
    v.run_until_parked();
    let before = v.debug_bounds("assistant-prose-0").unwrap();
    let steer = v.debug_bounds("user-bubble-0-1").unwrap();
    let after = v.debug_bounds("assistant-prose-0-2").unwrap();
    assert!(before.bottom() <= steer.top());
    assert!(steer.bottom() <= after.top());
    v.simulate_keystrokes("r e t r y");
    click_chat(&mut v, "send-chat");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(matches!(
                s.live.test_commands.as_ref().unwrap().try_recv(),
                Ok(Cmd::SteerTurn { prompt, .. }) if prompt == "retry"
            ));
            s.assistant
                .draft
                .update(cx, |d, cx| d.set_value("New draft", w, cx));
            s.consume(Ev::SteerRejected(AiError::RequestFailed), w, cx);
            assert_eq!(s.assistant.chat.followups.len(), 1);
            assert_eq!(s.assistant.chat.messages.last().unwrap().segments.len(), 3);
            assert_eq!(s.assistant.draft.read(cx).value(), "New draft");
            assert!(s.assistant.chat.streaming());
            cx.notify();
        })
    });
    v.run_until_parked();
    assert!(v.debug_bounds("queued-0").is_some());
    click_chat(&mut v, "stop-chat");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert_eq!(
                s.live.test_commands.as_ref().unwrap().try_recv().unwrap(),
                Cmd::CancelTurn
            );
            assert!(s.assistant.chat.cancelling());
            s.consume(Ev::TurnCancelled, w, cx);
            assert!(!s.assistant.chat.running());
            assert_eq!(s.assistant.draft.read(cx).value(), "New draft");
            assert_eq!(s.assistant.chat.followups.len(), 1);
            assert!(s.live.test_commands.as_ref().unwrap().try_recv().is_err());
            cx.notify();
        })
    });
    v.run_until_parked();
    assert!(v.debug_bounds("stop-chat").is_none());
    app.quit();
}

#[::core::prelude::v1::test]
fn starting_and_nonsteer_turns_queue_editable_followups_and_drain_in_order() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.settings.assistant_width = Some(520.);
            s.live.snapshot.caps.supports_steer = true;
            s.assistant.draft.update(cx, |d, cx| {
                d.set_value("Start", w, cx);
                d.focus(w, cx);
            });
            s.submit_prompt(false, w, cx);
        })
    });
    v.run_until_parked();
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            assert!(matches!(
                s.live.test_commands.as_ref().unwrap().try_recv(),
                Ok(Cmd::SendPrompt { prompt, .. }) if prompt == "Start"
            ));
            assert!(!s.can_steer());
            cx.notify();
        })
    });
    v.run_until_parked();
    v.simulate_keystrokes("o n e enter");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert_eq!(s.assistant.chat.followups.len(), 1);
            assert!(s.live.test_commands.as_ref().unwrap().try_recv().is_err());
            s.live.snapshot.caps.supports_steer = false;
            s.consume(
                Ev::TurnStarted {
                    turn_id: Some("initial".into()),
                },
                w,
                cx,
            );
            assert!(!s.can_steer());
            cx.notify();
        })
    });
    v.simulate_keystrokes("t w o enter d e l e t e enter");
    v.run_until_parked();
    for selector in [
        "queued-0",
        "queued-1",
        "queued-2",
        "edit-queued-1",
        "remove-queued-2",
    ] {
        assert!(v.debug_bounds(selector).is_some(), "{selector}");
    }
    click_chat(&mut v, "remove-queued-2");
    click_chat(&mut v, "edit-queued-1");
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert_eq!(s.assistant.draft.read(cx).value(), "two");
        assert_eq!(s.assistant.chat.followups.len(), 1);
        assert!(s.live.test_commands.as_ref().unwrap().try_recv().is_err());
    });
    v.simulate_keystrokes("end backspace x enter");
    v.update(|_, cx| assert_eq!(shell.read(cx).assistant.chat.followups.len(), 2));
    for (id, expected) in [("first", "one"), ("second", "twx")] {
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
            })
        });
        v.run_until_parked();
        v.update(|w, cx| shell.update(cx, |s, cx| {
                let rx = s.live.test_commands.as_ref().unwrap();
                assert!(matches!(
                    rx.try_recv(),
                    Ok(Cmd::SendPrompt { prompt, images, .. }) if prompt == expected && images.is_empty()
                ));
                assert!(rx.try_recv().is_err());
                s.consume(Ev::TurnStarted { turn_id: Some(id.into()) }, w, cx);
        }));
    }
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
            assert!(!s.assistant.chat.running());
            assert_eq!(s.assistant.chat.followups.len(), 0);
            assert!(s.live.test_commands.as_ref().unwrap().try_recv().is_err());
        })
    });
    app.quit();
}

#[::core::prelude::v1::test]
fn full_followup_queue_keeps_overflow_draft_and_does_not_drain_after_error() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    start(&mut v, &shell);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            for n in 0..16 {
                s.assistant
                    .draft
                    .update(cx, |d, cx| d.set_value(format!("Queued {n}"), w, cx));
                s.submit_prompt(false, w, cx);
                assert_eq!(s.assistant.chat.followups.len(), n + 1);
                assert!(s.assistant.draft.read(cx).value().is_empty());
            }
            s.assistant
                .draft
                .update(cx, |d, cx| d.set_value("Overflow", w, cx));
            s.submit_prompt(false, w, cx);
            assert_eq!(s.assistant.chat.followups.len(), 16);
            assert_eq!(s.assistant.draft.read(cx).value(), "Overflow");
            assert!(s.live.test_commands.as_ref().unwrap().try_recv().is_err());
            s.consume(Ev::Error(AiError::TurnFailed), w, cx);
            assert!(!s.assistant.chat.running());
            assert_eq!(s.assistant.chat.followups.len(), 16);
            assert_eq!(s.assistant.draft.read(cx).value(), "Overflow");
            assert!(s.live.test_commands.as_ref().unwrap().try_recv().is_err());
        })
    });
    app.quit();
}

fn question(id: &str) -> Ev {
    Ev::QuestionRequested(QuestionRequest {
        request_id: id.into(),
        prompt: "Choose".into(),
        options: vec![QuestionOption {
            label: "Yes".into(),
            value: "yes".into(),
            description: None,
        }],
        multi_select: false,
        allow_custom: false,
    })
}
fn custom_question(id: &str) -> Ev {
    Ev::QuestionRequested(QuestionRequest {
        request_id: id.into(),
        prompt: "Name?".into(),
        options: Vec::new(),
        multi_select: false,
        allow_custom: true,
    })
}
fn click_chat(v: &mut VisualTestContext, selector: &'static str) {
    v.run_until_parked();
    let b = v
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector}"));
    v.simulate_click(b.center(), Default::default());
    v.run_until_parked();
}

#[::core::prelude::v1::test]
fn stop_freezes_focused_custom_answer_until_interrupt_is_rejected() {
    use gpui::EntityInputHandler;

    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    start(&mut v, &shell);
    let input = v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.consume(custom_question("custom"), w, cx);
            s.assistant.chat.messages[0].requests[0]
                .custom_input()
                .unwrap()
                .clone()
        })
    });
    v.run_until_parked();
    v.update(|w, cx| w.focus(&input.focus_handle(cx), cx));
    v.run_until_parked();
    v.simulate_keystrokes("b o o k");
    v.update(|w, cx| {
        assert!(input.focus_handle(cx).is_focused(w));
        assert_eq!(input.read(cx).value(), "book");
    });

    click_chat(&mut v, "send-chat");
    v.update(|w, cx| {
        let s = shell.read(cx);
        assert!(s.assistant.chat.cancelling());
        assert!(matches!(
            s.live.test_commands.as_ref().unwrap().try_recv(),
            Ok(Cmd::CancelTurn)
        ));
        assert!(input.focus_handle(cx).is_focused(w));
    });
    v.simulate_keystrokes("x");
    v.update(|w, cx| {
        assert!(input.focus_handle(cx).is_focused(w));
        input.update(cx, |input, cx| {
            assert_eq!(input.value(), "book");
            input.replace_and_mark_text_in_range(Some(4..4), "あ", Some(1..1), w, cx);
            assert_eq!(input.value(), "book");
            assert!(!input.is_composing());
            input.replace_text_in_range(Some(4..4), "あ", w, cx);
            assert_eq!(input.value(), "book");
        });
        shell.update(cx, |s, cx| {
            let before = s.assistant_signal();
            s.consume(Ev::InterruptRejected(AiError::RequestFailed), w, cx);
            assert!(s.assistant.chat.streaming());
            assert!(input.read(cx).is_editable());
            assert_eq!(input.read(cx).value(), "book");
            s.notify_chat_change(before, cx);
        });
    });

    v.run_until_parked();
    v.simulate_keystrokes("x");
    v.update(|w, cx| {
        assert!(input.focus_handle(cx).is_focused(w));
        assert_eq!(input.read(cx).value(), "bookx");
    });
    v.simulate_keystrokes("backspace");
    click_chat(&mut v, "request-0-0-submit");
    v.update(|_, cx| {
        let rx = shell.read(cx).live.test_commands.as_ref().unwrap();
        assert!(matches!(
            rx.try_recv(),
            Ok(Cmd::RespondQuestion { request_id, answers })
                if request_id == "custom" && answers == ["book"]
        ));
        assert!(rx.try_recv().is_err());
    });
    app.quit();
}

#[::core::prelude::v1::test]
fn independent_subquestions_survive_option_failure_and_expire_on_stop() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    start(&mut v, &shell);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.consume(Ev::TextDelta("before".into()), w, cx);
            s.choose_live(s.live.generation, "model".into(), "on".into());
            assert!(s.live.test_commands.as_ref().unwrap().try_recv().is_err());
            s.consume(question("ask#q0"), w, cx);
            s.consume(question("ask#q0"), w, cx);
            for id in ["model", "mode"] {
                s.live.snapshot.pending.insert(id.into(), "test".into());
            }
            s.consume(
                Ev::CommandError {
                    option_id: Some("model".into()),
                    message: AiError::ConfigRejected,
                },
                w,
                cx,
            );
            s.consume(Ev::TextDelta(" after".into()), w, cx);
            assert!(s.assistant.chat.running() && s.assistant.chat.waiting());
            assert_eq!(s.assistant.chat.messages[0].text.display(), "before after");
            assert!(
                !s.live.snapshot.pending.contains_key("model")
                    && s.live.snapshot.pending.contains_key("mode")
            );
            let expected = ai_text::error(&s.tr, AiError::ConfigRejected);
            assert_eq!(s.live.error.as_deref(), Some(expected.as_ref()));
        })
    });
    for (id, option, submit) in [
        ("ask#q0", "request-0-0-0", "request-0-0-submit"),
        ("ask#q1", "request-0-1-0", "request-0-1-submit"),
    ] {
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.consume(question(id), w, cx);
                cx.notify()
            })
        });
        click_chat(&mut v, option);
        click_chat(&mut v, submit);
        v.update(|w,cx|shell.update(cx,|s,cx|{
            assert!(matches!(s.live.test_commands.as_ref().unwrap().try_recv(),Ok(Cmd::RespondQuestion{request_id,answers})if request_id==id && answers==["yes"]));
            s.consume(question(id),w,cx);
            assert!(!s.assistant.chat.waiting());
        }));
    }
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert_eq!(s.assistant.chat.messages[0].requests.len(), 2);
            s.consume(question("ask#q2"), w, cx);
            s.consume(Ev::TurnCancelled, w, cx);
            assert!(!s.assistant.chat.waiting());
            cx.notify()
        })
    });
    v.run_until_parked();
    assert!(v.debug_bounds("request-0-2-settled").is_some());
    app.quit();
}

#[::core::prelude::v1::test]
fn transport_invalidates_workbench_only_when_the_assistant_badge_changes() {
    use crate::shell::chrome::Signal;
    use std::{cell::Cell, rc::Rc};

    let _lane = WORKFLOW.lock();
    let (tx, events) = crossbeam_channel::bounded(16);
    let (commands, rx) = crossbeam_channel::bounded(16);
    let (cancel, _cancel_rx) = crossbeam_channel::bounded(1);
    let (dir, app, mut v, shell) = assistant::test_window();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.rotate_assistant(&dir.0, w, cx);
            s.assistant.open = true;
            s.settings.assistant_width = Some(500.);
            s.test_live(w, cx);
            s.attach_transport(LiveSession::new(commands, events, cancel), w, cx);
            s.assistant
                .draft
                .update(cx, |d, cx| d.insert("Hello", w, cx));
            s.submit_prompt(false, w, cx);
        })
    });
    v.run_until_parked();
    assert!(matches!(rx.try_recv(), Ok(Cmd::SendPrompt { .. })));

    let wait_for = |v: &mut VisualTestContext, condition: fn(&Workbench) -> bool, message: &str| {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            v.run_until_parked();
            if v.update(|_, cx| condition(shell.read(cx))) {
                break;
            }
            assert!(Instant::now() < until, "{message}");
            std::thread::yield_now();
        }
    };
    tx.send(Ev::TurnStarted { turn_id: None }).unwrap();
    wait_for(
        &mut v,
        |s| s.assistant_signal() == Some(Signal::Good),
        "turn start did not reach the Workbench",
    );
    assert!(v.debug_bounds("assistant-panel").is_some());

    let parent = Rc::new(Cell::new(0));
    let assistant = Rc::new(Cell::new(0));
    let _observations = v.update(|_, cx| {
        let view = shell.read(cx).assistant_view.clone();
        let parent = parent.clone();
        let assistant = assistant.clone();
        [
            cx.observe(&shell, move |_, _| parent.set(parent.get() + 1)),
            cx.observe(&view, move |_, _| assistant.set(assistant.get() + 1)),
        ]
    });

    tx.send(Ev::TextDelta("delta".into())).unwrap();
    wait_for(
        &mut v,
        |s| s.assistant.chat.messages[0].text.display() == "delta",
        "streaming delta was not delivered",
    );
    assert_eq!(parent.get(), 0);
    let after_delta = assistant.get();
    assert!(after_delta > 0);

    tx.send(Ev::TurnCompleted { session_id: None }).unwrap();
    wait_for(
        &mut v,
        |s| s.assistant_signal().is_none(),
        "turn completion did not clear the badge",
    );
    assert!(assistant.get() > after_delta);
    assert_eq!(parent.get(), 1);
    app.quit();
}

#[::core::prelude::v1::test]
fn clean_disk_reload_preserves_selection_viewport_and_undo() {
    let _lane = WORKFLOW.lock();
    let source = (0..180).map(|n| format!("Line {n}\n")).collect::<String>();
    let (dir, app, mut v, shell) = project_window(&source);
    let path = dir.0.join("main.typ");
    let selected = "Line 130";
    let byte = source.find(selected).unwrap();
    let editor = v.update(|w, cx| {
        shell.update(cx, |s, _| s.settings.auto_save = false);
        let editor = shell.read(cx).editor().unwrap();
        editor.update(cx, |e, cx| {
            e.select_range(byte..byte + selected.len(), w, cx)
        });
        editor
    });
    v.run_until_parked();
    let before = v.update(|_, cx| editor.read(cx).selection_pill_anchor().unwrap());
    let latest = source.replace("Line 2\n", "Latest disk line\n");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let vfs = s.session.project.as_ref().unwrap().vfs.clone();
            for contents in [
                source.replace("Line 2\n", "Superseded disk line\n"),
                latest.clone(),
            ] {
                std::fs::write(&path, contents).unwrap();
                vfs.rescan();
                s.refresh_file_state(w, cx);
            }
        })
    });
    v.run_until_parked();
    v.update(|_, cx| {
        let tab = shell.read(cx).active().unwrap();
        assert_eq!(tab.view, editor);
        assert!(!tab.dirty(cx) && !tab.conflict);
        let current = editor.read(cx);
        assert_eq!(current.snapshot(), latest.as_str());
        assert_eq!(current.selected_text().unwrap().0, selected);
        let after = current.selection_pill_anchor().unwrap();
        assert!((f32::from(after.first_row.top() - before.first_row.top())).abs() <= 0.5);
    });
    assert!(v.debug_bounds("reload-disk").is_none());
    v.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    });
    v.run_until_parked();
    v.update(|_, cx| {
        let tab = shell.read(cx).active().unwrap();
        assert_eq!(tab.view.read(cx).snapshot(), source.as_str());
        assert!(tab.dirty(cx) && !tab.conflict);
    });
    assert_eq!(std::fs::read_to_string(path).unwrap(), latest);
    app.quit();
}

#[::core::prelude::v1::test]
fn reload_disk_resolves_real_conflict_without_closing_the_editor() {
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("Saved");
    let path = dir.0.join("main.typ");
    let (editor, id, vfs) = v.update(|w, cx| {
        shell.update(cx, |s, _| s.settings.auto_save = false);
        let s = shell.read(cx);
        let tab = s.active().unwrap();
        let (editor, id) = (tab.view.clone(), tab.id);
        let vfs = s.session.project.as_ref().unwrap().vfs.clone();
        editor.update(cx, |e, cx| {
            assert!(e.insert_text(Some(0..5), "Local edit", w, cx))
        });
        (editor, id, vfs)
    });
    v.run_until_parked();
    assert!(vfs.is_dirty(id));
    std::fs::write(&path, "External edit").unwrap();
    vfs.rescan();
    v.update(|w, cx| shell.update(cx, |s, cx| s.refresh_file_state(w, cx)));
    v.run_until_parked();
    assert!(vfs.has_conflict(id));
    v.update(|_, cx| {
        let tab = shell.read(cx).active().unwrap();
        assert!(tab.dirty(cx) && tab.conflict);
        assert_eq!(tab.view.read(cx).snapshot(), "Local edit");
    });
    click_chat(&mut v, "reload-disk");
    v.update(|_, cx| {
        let s = shell.read(cx);
        let tab = s.active().unwrap();
        assert_eq!((tab.id, &tab.view), (id, &editor));
        assert_eq!(s.session.tabs.len(), 1);
        assert!(s.overlay.modal.is_none());
        assert!(!tab.dirty(cx) && !tab.conflict);
        assert_eq!(tab.view.read(cx).snapshot(), "External edit");
        assert_eq!(vfs.revision(id), Some(tab.saved));
    });
    assert!(!vfs.is_dirty(id) && !vfs.has_conflict(id));
    assert!(v.debug_bounds("reload-disk").is_none());
    assert_eq!(std::fs::read_to_string(path).unwrap(), "External edit");
    app.quit();
}

fn compiled_page_text(snapshot: &typeditor_core::contracts::PreviewSnapshot) -> String {
    use typst::layout::{Frame, FrameItem};
    fn collect(frame: &Frame, text: &mut String) {
        for (_, item) in frame.items() {
            match item {
                FrameItem::Text(run) => text.push_str(&run.text),
                FrameItem::Group(group) => collect(&group.frame, text),
                _ => {}
            }
        }
    }
    let mut text = String::new();
    for page in snapshot.doc.pages() {
        collect(&page.frame, &mut text);
    }
    text
}

fn begin_review(v: &mut VisualTestContext, shell: &Entity<Workbench>) {
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.settings.auto_save = false;
            s.assistant.open = true;
            s.settings.assistant_width = Some(420.);
            let started = Instant::now();
            s.ai_checkpoint(0, w, cx);
            eprintln!("Pre-turn AI review capture: {:?}", started.elapsed());
            s.notify_assistant(cx);
            cx.notify();
        });
    });
}

fn rescan_review(v: &mut VisualTestContext, shell: &Entity<Workbench>) {
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.session.project.as_ref().unwrap().vfs.rescan();
            s.refresh_file_state(w, cx);
        });
    });
    wait_for_chat_peer(v, shell, "AI rescan", |s| !s.ai_review_pending());
}

fn submit_checkpoint_prompt(s: &mut Workbench, prompt: &str, w: &mut Window, cx: &mut Cx) {
    s.assistant
        .draft
        .update(cx, |draft, cx| draft.set_value(prompt, w, cx));
    s.submit_prompt(false, w, cx);
}

fn expect_checkpoint_prompt(s: &Workbench, expected: &str) {
    assert_eq!(s.live.error, None, "composer error after checkpoint");
    let rx = s.live.test_commands.as_ref().unwrap();
    let command = rx
        .try_recv()
        .expect("prompt sent in the deferred submission pass");
    assert!(matches!(command, Cmd::SendPrompt { prompt, .. } if prompt == expected));
    assert_eq!(
        rx.try_recv().unwrap_err(),
        crossbeam_channel::TryRecvError::Empty
    );
}

#[::core::prelude::v1::test]
fn ai_checkpoint_prompt_excludes_unreadable_binary_and_oversized_files() {
    use std::fs;

    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("#include \"src/chapter.typ\"");
    let chapter = dir.0.join("src").join("chapter.typ");
    let unrelated = dir.0.join("src").join("deeper").join("part.typ");
    let locked = dir.0.join("locked.txt");
    let pdf = dir.0.join("paper.pdf");
    let oversized = dir.0.join("oversized.txt");
    fs::write(&locked, "Ordinary text").unwrap();
    fs::write(&pdf, "Text bytes in a PDF asset").unwrap();
    let mut large_text = vec![b'a'; (4 << 20) + 1];
    fs::write(&oversized, &large_text).unwrap();
    #[cfg(windows)]
    let _lock = {
        use std::os::windows::fs::OpenOptionsExt;

        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&locked)
            .unwrap();
        assert_eq!(
            fs::File::open(&locked).unwrap_err().raw_os_error(),
            Some(32)
        );
        lock
    };

    let prompt = "Edit a source file";
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(s.session.tabs.iter().all(|tab| tab.path != chapter));
            assert_eq!(fs::read_to_string(&unrelated).unwrap(), "= Later");
            submit_checkpoint_prompt(s, prompt, w, cx);
            let chapter = chapter.clone();
            let unrelated = unrelated.clone();
            cx.defer_in(w, move |s, _, _| {
                expect_checkpoint_prompt(s, prompt);
                fs::write(&chapter, "= Revised chapter").unwrap();
                fs::write(&unrelated, "= Unrelated edit").unwrap();
            });
        })
    });

    fs::write(&pdf, "Updated PDF asset text bytes").unwrap();
    large_text[0] = b'b';
    fs::write(&oversized, &large_text).unwrap();
    rescan_review(&mut v, &shell);
    wait_for_chat_peer(&mut v, &shell, "closed dependency edit reviewed", |s| {
        s.session.ai_changes.files.contains_key(&chapter) && !s.ai_review_pending()
    });

    v.update(|_, cx| {
        let s = shell.read(cx);
        let rows = &s.session.ai_changes.files;
        for path in [&locked, &pdf, &oversized, &unrelated] {
            assert!(
                !rows.contains_key(path),
                "excluded file in review: {path:?}"
            );
        }
        assert_eq!(rows.len(), 1);
        let row = &rows[&chapter];
        assert_eq!(row.baseline.as_deref(), Some("= Nested"));
        assert_eq!(row.current.as_ref(), "= Revised chapter");
        assert!(s.live.test_commands.as_ref().unwrap().is_empty());
    });
    app.quit();
}

#[::core::prelude::v1::test]
fn active_file_edit_events_review_ten_unopened_files_and_revert_every_byte() {
    use std::fs;

    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("Main");
    let files: Vec<_> = (0..10)
        .map(|i| {
            let ext = if i % 2 == 0 { "typ" } else { "txt" };
            let name = format!("edit-{i:02}.{ext}");
            let path = dir.0.join(&name);
            let before = format!("Header {i}\r\n旧 line {i}\r\nFooter {i}");
            let after = format!("Header {i}\r\nNew line {i}\r\nExtra {i}\r\nFooter {i}");
            fs::write(&path, &before).unwrap();
            (name, path, before, after)
        })
        .collect();
    let locked = dir.0.join("unrelated.txt");
    let binary = dir.0.join("unrelated.bin");
    fs::write(&locked, "Unrelated text").unwrap();
    fs::write(&binary, [0, 255, 1]).unwrap();
    #[cfg(windows)]
    let file_lock = {
        use std::os::windows::fs::OpenOptionsExt;

        fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&locked)
            .unwrap()
    };
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert_eq!(s.session.tabs.len(), 1);
        assert!(s.session.ai_changes.files.is_empty());
    });
    wait_for_review_fixture_paths(
        &mut v,
        &shell,
        &files
            .iter()
            .map(|(_, path, _, _)| path.as_path())
            .collect::<Vec<_>>(),
    );
    start(&mut v, &shell);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            for (name, path, before, after) in &files {
                fs::write(path, after).unwrap();
                s.consume(
                    file_edited(name, Some(before), Some(after), None, false),
                    w,
                    cx,
                );
            }
        });
    });
    wait_for_chat_peer(&mut v, &shell, "all ten reported edits", |s| {
        !s.ai_review_pending() && s.session.ai_changes.files.len() >= files.len()
    });
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(s.assistant.chat.running());
        assert_eq!(s.session.tabs.len(), 1);
        let rows = &s.session.ai_changes.files;
        assert_eq!(rows.len(), files.len());
        for (i, (_, path, before, after)) in files.iter().enumerate() {
            let row = &rows[path];
            assert_eq!(row.baseline.as_deref(), Some(before.as_str()), "{path:?}");
            assert_eq!(row.current.as_ref(), after, "{path:?}");
            assert!(!row.deleted, "{path:?}");
            assert_eq!((row.added, row.removed), (2, 1), "{path:?}");
            let [hunk] = row.hunks.as_slice() else {
                panic!("expected one hunk for {path:?}");
            };
            let start = format!("Header {i}\r\n").len();
            let end = after.find("Footer").unwrap();
            assert_eq!(hunk.current_utf8, start..end, "{path:?}");
            assert_eq!(hunk.baseline_removed, format!("旧 line {i}\r\n"));
        }
        assert!(!rows.contains_key(&locked) && !rows.contains_key(&binary));
    });
    assert!(v.debug_bounds("ai-changes-panel").is_some());
    click_chat(&mut v, "ai-file-0");
    expect_reported_edit_in_editor(&mut v, &shell, &files[0].1, &files[0].3);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx)
        });
    });
    wait_for_chat_peer(&mut v, &shell, "completed batch review settled", |s| {
        !s.ai_review_pending()
    });
    click_chat(&mut v, "ai-revert-all");
    wait_for_chat_peer(&mut v, &shell, "all ten originals restored", |s| {
        !s.ai_review_pending()
            && s.session.ai_changes.files.is_empty()
            && files.iter().all(|(_, path, before, _)| {
                fs::read(path).is_ok_and(|bytes| bytes == before.as_bytes())
            })
    });
    for (_, path, before, _) in &files {
        assert_eq!(fs::read(path).unwrap(), before.as_bytes(), "{path:?}");
    }
    assert_eq!(fs::read(&binary).unwrap(), [0, 255, 1]);
    #[cfg(windows)]
    drop(file_lock);
    assert_eq!(fs::read(&locked).unwrap(), b"Unrelated text");
    assert!(v.debug_bounds("ai-changes-panel").is_none());
    app.quit();
}

fn file_edited(
    path: &str,
    old_text: Option<&str>,
    new_text: Option<&str>,
    unified_diff: Option<&str>,
    created: bool,
) -> Ev {
    Ev::FileEdited(Box::new(FileEditRecord {
        path: path.into(),
        old_text: old_text.map(str::to_owned),
        new_text: new_text.map(str::to_owned),
        unified_diff: unified_diff.map(str::to_owned),
        created,
    }))
}

fn wait_for_review_fixture_paths(
    v: &mut VisualTestContext,
    shell: &Entity<Workbench>,
    paths: &[&Path],
) {
    // These files already exist when the checkpoint captures its creation cursor.
    wait_for_chat_peer(v, shell, "fixture files observed before checkpoint", |s| {
        let vfs = &s.session.project.as_ref().unwrap().vfs;
        let (_, seen) = vfs.created_paths_since(0);
        paths
            .iter()
            .all(|path| seen.iter().any(|seen| seen == *path))
    });
}

fn expect_reported_edit_in_editor(
    v: &mut VisualTestContext,
    shell: &Entity<Workbench>,
    path: &Path,
    text: &str,
) {
    let expected_stamp = project::DiskStamp::new(text);
    wait_for_chat_peer(v, shell, "reported file loaded in the editor", |s| {
        !s.ai_review_pending()
            && s.active()
                .is_some_and(|tab| tab.path == path && tab.disk == expected_stamp)
    });
    v.update(|_, cx| {
        let s = shell.read(cx);
        let tab = s.active().unwrap();
        let editor = tab.view.read(cx);
        assert_eq!(editor.snapshot(), text);
        assert_eq!(
            editor.applied_diff_hunks(),
            s.session.ai_changes.files[path].hunks.as_slice()
        );
        assert!(!tab.dirty(cx) && !tab.conflict);
    });
    assert!(v.debug_bounds("ai-review-strip").is_some());
}

#[::core::prelude::v1::test]
fn active_codex_patch_recovers_unopened_baseline_and_reverts_that_file() {
    use std::fs;

    const BEFORE: &str = "Intro\n旧 text\nMiddle\nRemove me\nEnd\n";
    const AFTER: &str = "Intro\nNew text\nMiddle\nEnd\n";
    const PATCH: &str = concat!(
        "diff --git a/codex.typ b/codex.typ\n",
        "--- a/codex.typ\n+++ b/codex.typ\n",
        "@@ -1,5 +1,4 @@\n",
        " Intro\n-旧 text\n+New text\n Middle\n-Remove me\n End\n",
    );
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("Main");
    let path = dir.0.join("codex.typ");
    fs::write(&path, BEFORE).unwrap();
    wait_for_review_fixture_paths(&mut v, &shell, &[&path]);
    start(&mut v, &shell);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(s.session.tabs.iter().all(|tab| tab.path != path));
            fs::write(&path, AFTER).unwrap();
            s.consume(
                file_edited("codex.typ", None, None, Some(PATCH), false),
                w,
                cx,
            );
        });
    });
    wait_for_chat_peer(&mut v, &shell, "reverse patch reviewed", |s| {
        !s.ai_review_pending() && s.session.ai_changes.files.contains_key(&path)
    });
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(s.assistant.chat.running());
        let rows = &s.session.ai_changes.files;
        assert_eq!(rows.len(), 1);
        let row = &rows[&path];
        assert_eq!(row.baseline.as_deref(), Some(BEFORE));
        assert_eq!(row.current.as_ref(), AFTER);
        assert!(!row.deleted);
        assert_eq!((row.added, row.removed), (1, 2));
        let [replace, delete] = row.hunks.as_slice() else {
            panic!("expected one replacement and one deletion");
        };
        assert_eq!(replace.current_utf8, 6..15);
        assert_eq!(replace.baseline_removed, "旧 text\n");
        assert_eq!(delete.current_utf8, 22..22);
        assert_eq!(delete.baseline_removed, "Remove me\n");
    });
    click_chat(&mut v, "ai-file-0");
    expect_reported_edit_in_editor(&mut v, &shell, &path, AFTER);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx)
        });
    });
    wait_for_chat_peer(&mut v, &shell, "completed patch review settled", |s| {
        !s.ai_review_pending()
    });
    click_chat(&mut v, "ai-strip-revert-all");
    wait_for_chat_peer(&mut v, &shell, "original Codex file restored", |s| {
        !s.ai_review_pending()
            && s.session.ai_changes.files.is_empty()
            && fs::read(&path).is_ok_and(|bytes| bytes == BEFORE.as_bytes())
    });
    v.update(|_, cx| {
        let editor = shell.read(cx).editor().unwrap();
        assert_eq!(editor.read(cx).snapshot(), BEFORE);
        assert!(editor.read(cx).applied_diff_hunks().is_empty());
    });
    assert!(v.debug_bounds("ai-review-strip").is_none());
    app.quit();
}

#[::core::prelude::v1::test]
fn ai_revert_all_preserves_unopened_empty_file_and_removes_created_file() {
    use std::{fs, io::ErrorKind};

    const AFTER: &str = "Agent text\n";
    const PATCH: &str = "@@ -0,0 +1 @@\n+Agent text\n";
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("Main");
    let original = dir.0.join("empty.txt");
    let created = dir.0.join("created.txt");
    fs::write(&original, b"").unwrap();
    assert_eq!(
        fs::symlink_metadata(&created).unwrap_err().kind(),
        ErrorKind::NotFound
    );
    wait_for_review_fixture_paths(&mut v, &shell, &[&original]);
    start(&mut v, &shell);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            fs::write(&original, AFTER).unwrap();
            fs::write(&created, AFTER).unwrap();
            s.consume(
                file_edited("empty.txt", None, None, Some(PATCH), false),
                w,
                cx,
            );
            s.consume(
                file_edited("created.txt", None, None, Some(PATCH), true),
                w,
                cx,
            );
        });
    });
    wait_for_chat_peer(&mut v, &shell, "both reported edits reviewed", |s| {
        let rows = &s.session.ai_changes.files;
        !s.ai_review_pending() && rows.contains_key(&original) && rows.contains_key(&created)
    });
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(s.assistant.chat.running());
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
        });
    });
    wait_for_chat_peer(&mut v, &shell, "completed review settled", |s| {
        !s.ai_review_pending() && !s.assistant.chat.running()
    });
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(
            s.session
                .tabs
                .iter()
                .all(|tab| tab.path != original && tab.path != created)
        );
        let rows = &s.session.ai_changes.files;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[&original].baseline.as_deref(), Some(""));
        assert!(rows[&created].baseline.is_none());
        for path in [&original, &created] {
            assert_eq!(rows[path].current.as_ref(), AFTER);
            assert!(!rows[path].deleted);
        }
    });
    click_chat(&mut v, "ai-revert-all");
    wait_for_chat_peer(&mut v, &shell, "revert all settled", |s| {
        !s.ai_review_pending() && s.session.ai_changes.files.is_empty()
    });
    let metadata = fs::symlink_metadata(&original).unwrap();
    assert!(metadata.is_file());
    assert_eq!(metadata.len(), 0);
    assert_eq!(
        fs::symlink_metadata(&created).unwrap_err().kind(),
        ErrorKind::NotFound
    );
    assert!(v.debug_bounds("ai-changes-panel").is_none());
    app.quit();
}

#[::core::prelude::v1::test]
fn file_edit_review_keeps_the_first_original_across_queued_edits_and_rejects_invalid_evidence() {
    use std::fs;

    const OPEN_BEFORE: &str = "Original open text\n";
    const OPEN_AFTER: &str = "Updated open text\n";
    const FIRST: &str = "First original\n";
    const SECOND: &str = "Second version\n";
    const THIRD: &str = "Third version\n";
    const FINAL: &str = "Final version\n";
    const CREATED: &str = "Created by the agent\n";
    const BAD_PATCH: &str = concat!(
        "--- a/bad.typ\n+++ b/bad.typ\n",
        "@@ -1,2 +1,2 @@\n",
        " Context that does not match disk\n-Original\n+Changed\n",
    );
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window(OPEN_BEFORE);
    let external = super::super::tests::Temp::new();
    let outside = external.0.join("outside.typ");
    fs::write(&outside, "Outside bytes").unwrap();
    let traversal = Path::new("..")
        .join(external.0.file_name().unwrap())
        .join("outside.typ");
    let draft = dir.0.join("draft.typ");
    let main = dir.0.join("main.typ");
    let created = dir.0.join("created.txt");
    let malformed = dir.0.join("bad.typ");
    let idle = dir.0.join("idle.txt");
    for (path, text) in [
        (&draft, FIRST),
        (&malformed, "Real context\nOriginal\n"),
        (&idle, "Original idle bytes"),
    ] {
        fs::write(path, text).unwrap();
    }
    wait_for_review_fixture_paths(&mut v, &shell, &[&draft, &malformed, &idle]);
    let original_tab = v.update(|_, cx| shell.read(cx).active().unwrap().id);
    start(&mut v, &shell);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            fs::write(&draft, SECOND).unwrap();
            s.consume(
                file_edited("draft.typ", Some(FIRST), Some(SECOND), None, false),
                w,
                cx,
            );
            fs::write(&draft, THIRD).unwrap();
            s.consume(
                file_edited("draft.typ", Some(SECOND), Some(THIRD), None, false),
                w,
                cx,
            );
        });
    });
    wait_for_chat_peer(
        &mut v,
        &shell,
        "queued edits reached the third version",
        |s| {
            !s.ai_review_pending()
                && s.session
                    .ai_changes
                    .files
                    .get(&draft)
                    .is_some_and(|row| row.current.as_ref() == THIRD)
        },
    );
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert_eq!(
                s.session.ai_changes.files[&draft].baseline.as_deref(),
                Some(FIRST)
            );
            assert!(s.session.tabs.iter().all(|tab| tab.path != draft));
            fs::write(&draft, FINAL).unwrap();
            fs::write(&main, OPEN_AFTER).unwrap();
            fs::write(&created, CREATED).unwrap();
            fs::write(&malformed, "Real context\nChanged\n").unwrap();
            for event in [
                file_edited("draft.typ", Some(THIRD), Some(FINAL), None, false),
                file_edited("main.typ", Some(OPEN_BEFORE), Some(OPEN_AFTER), None, false),
                file_edited("created.txt", None, Some(CREATED), None, true),
                file_edited("bad.typ", None, None, Some(BAD_PATCH), false),
                file_edited(
                    outside.to_str().unwrap(),
                    Some("Forged baseline"),
                    None,
                    None,
                    false,
                ),
                file_edited(
                    traversal.to_str().unwrap(),
                    Some("Forged baseline"),
                    None,
                    None,
                    false,
                ),
            ] {
                s.consume(event, w, cx);
            }
        });
    });
    wait_for_chat_peer(
        &mut v,
        &shell,
        "closed, created, and clean open edits reviewed",
        |s| {
            let rows = &s.session.ai_changes.files;
            !s.ai_review_pending()
                && rows.contains_key(&created)
                && rows.contains_key(&main)
                && rows
                    .get(&draft)
                    .is_some_and(|row| row.current.as_ref() == FINAL)
        },
    );
    expect_reported_edit_in_editor(&mut v, &shell, &main, OPEN_AFTER);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let rows = &s.session.ai_changes.files;
            assert_eq!(rows.len(), 3);
            assert_eq!(rows[&draft].baseline.as_deref(), Some(FIRST));
            assert_eq!(rows[&main].baseline.as_deref(), Some(OPEN_BEFORE));
            assert!(rows[&created].baseline.is_none() && !rows[&created].deleted);
            assert_eq!(rows[&created].current.as_ref(), CREATED);
            assert!(!rows.contains_key(&malformed) && !rows.contains_key(&outside));
            assert_eq!(s.active().unwrap().id, original_tab);
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
        });
    });
    wait_for_chat_peer(&mut v, &shell, "turn finished before idle event", |s| {
        !s.ai_review_pending() && !s.assistant.chat.running()
    });
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            fs::write(&idle, "Idle change on disk").unwrap();
            s.consume(
                file_edited(
                    "idle.txt",
                    Some("Original idle bytes"),
                    Some("Idle change on disk"),
                    None,
                    false,
                ),
                w,
                cx,
            );
        });
    });
    wait_for_chat_peer(&mut v, &shell, "review stable after idle edit", |s| {
        !s.ai_review_pending()
    });
    v.update(|_, cx| {
        let rows = &shell.read(cx).session.ai_changes.files;
        assert_eq!(rows.len(), 3);
        assert!(!rows.contains_key(&idle));
    });
    click_chat(&mut v, "ai-revert-all");
    wait_for_chat_peer(&mut v, &shell, "only accepted edits reverted", |s| {
        !s.ai_review_pending()
            && s.session.ai_changes.files.is_empty()
            && !created.exists()
            && fs::read(&draft).is_ok_and(|bytes| bytes == FIRST.as_bytes())
            && fs::read(&main).is_ok_and(|bytes| bytes == OPEN_BEFORE.as_bytes())
    });
    assert_eq!(fs::read(&idle).unwrap(), b"Idle change on disk");
    assert_eq!(fs::read(&outside).unwrap(), b"Outside bytes");
    assert_eq!(fs::read(&malformed).unwrap(), b"Real context\nChanged\n");
    app.quit();
}

#[::core::prelude::v1::test]
fn ai_checkpoint_prompt_sends_with_a_clean_tab_whose_disk_text_changed() {
    use std::fs;

    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("Original editor text");
    let path = dir.0.join("main.typ");
    let prompt = "Read the external change";
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            // Keep the watcher from reloading the tab before checkpoint admission.
            fs::write(&path, "External disk text").unwrap();
            let tab = s.active().unwrap();
            assert_eq!(tab.path, path);
            assert!(!tab.dirty(cx));
            assert_eq!(tab.view.read(cx).snapshot(), "Original editor text");
            assert_eq!(fs::read_to_string(&path).unwrap(), "External disk text");
            submit_checkpoint_prompt(s, prompt, w, cx);
            cx.defer_in(w, move |s, _, _| expect_checkpoint_prompt(s, prompt));
        })
    });
    app.quit();
}

#[::core::prelude::v1::test]
fn ai_checkpoint_prompt_sends_with_a_conflicted_dirty_tab_and_freezes_its_draft() {
    use std::fs;

    const ORIGINAL: &str = "= Original";
    const LOCAL: &str = "= Original\n\nUnsaved draft";
    const CONFLICTING: &str = "= Conflicting disk version";
    const SUBSEQUENT: &str = "= Subsequent disk version";
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window(ORIGINAL);
    let main = dir.0.join("main.typ");
    let editor = v.update(|w, cx| {
        let editor = shell.update(cx, |s, _| {
            s.settings.auto_save = false;
            s.editor().unwrap()
        });
        editor.update(cx, |e, cx| {
            let end = ORIGINAL.len();
            assert!(e.insert_text(Some(end..end), "\n\nUnsaved draft", w, cx));
        });
        editor
    });
    fs::write(&main, CONFLICTING).unwrap();
    rescan_review(&mut v, &shell);
    wait_for_chat_peer(&mut v, &shell, "real disk conflict", |s| {
        s.active().is_some_and(|tab| tab.conflict)
    });

    let prompt = "Review the conflicted file";
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let tab = s.active().unwrap();
            let vfs = &s.session.project.as_ref().unwrap().vfs;
            assert!(tab.dirty(cx) && tab.conflict && vfs.has_conflict(tab.id));
            assert!(!s.chat_save_pending(cx));
            assert_eq!(editor.read(cx).snapshot(), LOCAL);
            assert_eq!(fs::read_to_string(&main).unwrap(), CONFLICTING);
            submit_checkpoint_prompt(s, prompt, w, cx);
            cx.defer_in(w, move |s, _, _| expect_checkpoint_prompt(s, prompt));
        })
    });
    assert_eq!(fs::read_to_string(&main).unwrap(), CONFLICTING);
    v.update(|_, cx| assert_eq!(editor.read(cx).snapshot(), LOCAL));

    fs::write(&main, SUBSEQUENT).unwrap();
    rescan_review(&mut v, &shell);
    wait_for_chat_peer(&mut v, &shell, "subsequent disk edit reviewed", |s| {
        !s.ai_review_pending()
            && s.session
                .ai_changes
                .files
                .get(&main)
                .is_some_and(|row| row.current.as_ref() == SUBSEQUENT)
    });
    v.update(|_, cx| {
        let s = shell.read(cx);
        let tab = s.active().unwrap();
        assert!(tab.dirty(cx) && tab.conflict);
        assert_eq!(editor.read(cx).snapshot(), LOCAL);
        assert_eq!(fs::read_to_string(&main).unwrap(), SUBSEQUENT);
        assert_eq!(
            s.session.ai_changes.files[&main].baseline.as_deref(),
            Some(LOCAL)
        );
        assert!(s.live.test_commands.as_ref().unwrap().is_empty());
    });
    app.quit();
}

#[::core::prelude::v1::test]
fn ai_checkpoint_prompt_sends_with_the_workspace_root_missing() {
    use std::fs;
    use typeditor_core::contracts::LspStatus;

    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("Main");
    let parking = super::super::tests::Temp::new();
    let moved_root = parking.0.join("moved-workspace");
    let prompt = "Continue with the workspace unavailable";
    v.update(|_, cx| {
        let project = shell.read(cx).session.project.as_ref().unwrap();
        if let Some(client) = &project.lsp {
            client.shutdown();
        }
    });
    // Tinymist can hold the workspace directory open until the child is reaped.
    wait_for_chat_peer(&mut v, &shell, "Tinymist stopped", |s| {
        s.lsp_status() == LspStatus::Stopped
    });
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            fs::rename(&dir.0, &moved_root).expect("move the watched workspace root");
            assert_eq!(
                fs::metadata(&dir.0).unwrap_err().kind(),
                std::io::ErrorKind::NotFound
            );
            assert_eq!(s.session.project.as_ref().unwrap().root(), dir.0);
            submit_checkpoint_prompt(s, prompt, w, cx);
            cx.defer_in(w, move |s, _, _| expect_checkpoint_prompt(s, prompt));
        })
    });

    fs::rename(&moved_root, &dir.0).expect("restore the workspace root");
    app.quit();
}

#[::core::prelude::v1::test]
fn ai_checkpoint_prompt_stopped_during_dirty_flush_does_not_send_or_track() {
    use std::fs;

    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("Main");
    let main = dir.0.join("main.typ");
    let editor = v.update(|_, cx| shell.read(cx).editor().unwrap());
    let edited = v.update(|w, cx| {
        shell.update(cx, |s, _| s.settings.auto_save = false);
        editor.update(cx, |e, cx| {
            assert!(e.insert_text(Some(0..0), "Edited ", w, cx));
            e.revision()
        })
    });
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(s.active().unwrap().dirty(cx));
            assert_eq!(fs::read_to_string(&main).unwrap(), "Main");
            submit_checkpoint_prompt(s, "Stop before sending", w, cx);
            assert!(s.chat_save_pending(cx));
            assert!(s.live.test_commands.as_ref().unwrap().is_empty());
            assert!(s.can_stop());
            s.stop_turn(cx);
            assert!(s.assistant.chat.cancelling());
        })
    });
    wait_for_chat_peer(&mut v, &shell, "stopped flush settled", |s| {
        !s.ai_review_pending() && !s.assistant.chat.running()
    });

    assert_eq!(fs::read_to_string(&main).unwrap(), "Edited Main");
    fs::write(&main, "= External edit after Stop").unwrap();
    rescan_review(&mut v, &shell);
    wait_for_chat_peer(&mut v, &shell, "post-stop file edit reloaded", |s| {
        !s.ai_review_pending() && s.active().is_some_and(|tab| tab.saved != edited)
    });
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert_eq!(editor.read(cx).snapshot(), "= External edit after Stop");
        assert_eq!(s.live.error, Some(s.t(K::Stopped)));
        assert_eq!(s.assistant.draft.read(cx).value(), "Stop before sending");
        assert!(s.live.test_commands.as_ref().unwrap().is_empty());
        assert!(s.session.ai_changes.files.is_empty());
    });
    app.quit();
}

#[::core::prelude::v1::test]
fn ai_checkpoint_prompt_tracks_tool_edits_and_closed_bibliography_dependencies() {
    use std::fs;

    const SOURCE: &str = "A citation @paper.\n#bibliography(\"refs.bib\")";
    const BEFORE: &str = "@article{paper, title={Original title}, author={Doe, Jane}, year={2023}}";
    const AFTER: &str = "@article{paper, title={Updated title}, author={Doe, Jane}, year={2023}}";
    const DIFF: &str = concat!(
        "diff --git a/tool-created.typ b/tool-created.typ\n",
        "--- /dev/null\n+++ b/tool-created.typ\n",
        "@@ -0,0 +1 @@\n+= Created by tool\n",
    );
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("Main");
    let external = super::super::tests::Temp::new();
    let outside = external.0.join("outside.typ");
    let bibliography = dir.0.join("refs.bib");
    let created = dir.0.join("tool-created.typ");
    let editor = v.update(|_, cx| shell.read(cx).editor().unwrap());
    let (previous, previous_revision) = v.update(|_, cx| {
        let s = shell.read(cx);
        let build = s.session.project.as_ref().unwrap().current().unwrap();
        (build.sequence, s.active().unwrap().saved)
    });
    fs::write(&bibliography, BEFORE).unwrap();
    fs::write(dir.0.join("main.typ"), SOURCE).unwrap();
    rescan_review(&mut v, &shell);
    wait_for_chat_peer(
        &mut v,
        &shell,
        "main compiled with closed bibliography",
        |s| {
            let project = s.session.project.as_ref().unwrap();
            s.active().is_some_and(|tab| tab.saved != previous_revision)
                && project.current().is_some_and(|build| {
                    build.sequence > previous
                        && build.id == project.vfs.build_id()
                        && build
                            .last_success
                            .as_ref()
                            .is_some_and(|snapshot| snapshot.sequence == build.sequence)
                })
        },
    );
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert_eq!(editor.read(cx).snapshot(), SOURCE);
        assert!(s.session.tabs.iter().all(|tab| tab.path != bibliography));
    });
    start(&mut v, &shell);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            fs::write(&created, "= Created by tool\n").unwrap();
            fs::write(&outside, "= Outside the workspace\n").unwrap();
            fs::write(&bibliography, AFTER).unwrap();
            s.consume(
                Ev::ToolActivity {
                    call_id: Some("write-review-files".into()),
                    name: "Edit".into(),
                    detail: "Write review files".into(),
                    input: None,
                    output: None,
                    status: Some("completed".into()),
                    done: true,
                    exit_code: None,
                    kind: ToolKind::Edit,
                    cwd: None,
                    locations: vec![
                        ToolLocation {
                            path: "tool-created.typ".into(),
                            line: Some(1),
                        },
                        ToolLocation {
                            path: outside.to_str().unwrap().into(),
                            line: Some(1),
                        },
                    ],
                    diff: Some(DIFF.into()),
                },
                w,
                cx,
            );
        })
    });
    rescan_review(&mut v, &shell);
    wait_for_chat_peer(
        &mut v,
        &shell,
        "tool creation and bibliography edit reviewed",
        |s| {
            let rows = &s.session.ai_changes.files;
            !s.ai_review_pending()
                && rows.contains_key(&created)
                && rows.contains_key(&bibliography)
        },
    );
    v.update(|_, cx| {
        let rows = &shell.read(cx).session.ai_changes.files;
        assert_eq!(rows.len(), 2);
        assert!(!rows.contains_key(&outside));
        assert_eq!(rows[&created].baseline, None);
        assert_eq!(rows[&created].current.as_ref(), "= Created by tool\n");
        assert_eq!(rows[&bibliography].baseline.as_deref(), Some(BEFORE));
        assert_eq!(rows[&bibliography].current.as_ref(), AFTER);
    });
    app.quit();
}

fn insert_review_text(v: &mut VisualTestContext, editor: &Editor, text: &str) {
    v.update(|w, cx| {
        editor.update(cx, |e, cx| assert!(e.insert_text(Some(0..0), text, w, cx)));
    });
    v.run_until_parked();
}

#[::core::prelude::v1::test]
fn ai_review_regression_inline_revert_preserves_undo_and_unopened_review() {
    use std::fs;
    use typeditor_editor::view::ReviewHunkAction;

    const BEFORE: &str = r#"OldCopper

First anchor
#pagebreak()
OldSilver

Second anchor
#pagebreak()
#include "src/chapter.typ""#;
    const AFTER: &str = r#"NewCopper

First anchor
#pagebreak()
NewSilver

Second anchor
#pagebreak()
#include "src/chapter.typ""#;
    const PARTIAL: &str = r#"NewCopper

First anchor
#pagebreak()
OldSilver

Second anchor
#pagebreak()
#include "src/chapter.typ""#;
    const CHAPTER_BEFORE: &str = "Chapter lead

OldJade

Third anchor
#pagebreak()
Fourth anchor

OldAmber";
    const CHAPTER_AFTER: &str = "Chapter lead

NewJade

Third anchor
#pagebreak()
Fourth anchor

NewAmber";
    const CHAPTER_PARTIAL: &str = "Chapter lead

OldJade

Third anchor
#pagebreak()
Fourth anchor

NewAmber";

    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window(BEFORE);
    let root = project::canonical_or_clean(&dir.0).unwrap();
    let main = root.join("main.typ");
    let chapter = root.join("src").join("chapter.typ");
    fs::write(&chapter, CHAPTER_BEFORE).unwrap();
    rescan_review(&mut v, &shell);
    begin_review(&mut v, &shell);
    wait_for_chat_peer(&mut v, &shell, "review baseline captured", |s| {
        !s.ai_review_pending()
    });
    fs::write(&main, AFTER).unwrap();
    fs::write(&chapter, CHAPTER_AFTER).unwrap();
    rescan_review(&mut v, &shell);

    let (editor, copper, silver, jade, amber) = v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(s.session.tabs.iter().all(|tab| tab.path != chapter));
        let files = &s.session.ai_changes.files;
        let [copper, silver] = files[&main].hunks.as_slice() else {
            panic!("expected two main hunks");
        };
        assert_eq!(files[&chapter].baseline.as_deref(), Some(CHAPTER_BEFORE));
        let [jade, amber] = files[&chapter].hunks.as_slice() else {
            panic!("expected two chapter hunks");
        };
        let editor = s.editor().unwrap();
        assert_eq!(
            editor.read(cx).applied_diff_hunks(),
            files[&main].hunks.as_slice()
        );
        (
            editor,
            copper.clone(),
            silver.clone(),
            jade.clone(),
            amber.clone(),
        )
    });
    v.update(|_, cx| editor.update(cx, |e, cx| e.set_format_on_save(false, cx)));
    v.update(|w, cx| {
        editor.update(cx, |e, cx| {
            assert!(e.review_hunk_action(ReviewHunkAction::Keep(copper.id), w, cx));
        });
    });
    wait_for_chat_peer(&mut v, &shell, "inline keep settled", |s| {
        !s.ai_review_pending()
    });
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert_eq!(
            s.session.ai_changes.files[&main].hunks.as_slice(),
            std::slice::from_ref(&silver)
        );
        assert_eq!(
            editor.read(cx).applied_diff_hunks(),
            std::slice::from_ref(&silver)
        );
        assert_eq!(editor.read(cx).snapshot(), AFTER);
    });
    v.update(|w, cx| {
        editor.update(cx, |e, cx| {
            assert!(!e.review_hunk_action(ReviewHunkAction::Revert(copper.id), w, cx));
        });
    });
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert_eq!(
            s.session.ai_changes.files[&main].hunks.as_slice(),
            std::slice::from_ref(&silver)
        );
        assert_eq!(editor.read(cx).snapshot(), AFTER);
        assert_eq!(
            editor.read(cx).applied_diff_hunks(),
            std::slice::from_ref(&silver)
        );
    });
    v.update(|w, cx| {
        editor.update(cx, |e, cx| {
            assert!(e.review_hunk_action(ReviewHunkAction::Revert(silver.id), w, cx));
        });
    });
    wait_for_chat_peer(&mut v, &shell, "clean inline revert saved to disk", |s| {
        !s.ai_review_pending()
            && fs::read_to_string(&main)
                .as_deref()
                .is_ok_and(|text| text == PARTIAL)
    });
    v.update(|w, cx| {
        let s = shell.read(cx);
        assert!(!s.session.ai_changes.files.contains_key(&main));
        let tab = s.active().unwrap();
        assert!(!tab.dirty(cx) && !tab.conflict);
        assert!(editor.read(cx).applied_diff_hunks().is_empty());
        assert_eq!(editor.read(cx).snapshot(), PARTIAL);
        editor.focus_handle(cx).focus(w, cx);
    });
    v.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    });
    v.run_until_parked();
    wait_for_chat_peer(&mut v, &shell, "editor undo projected", |s| {
        !s.ai_review_pending()
    });
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert_eq!(editor.read(cx).snapshot(), AFTER);
        assert!(s.active().unwrap().dirty(cx));
        assert!(editor.read(cx).applied_diff_hunks().is_empty());
        assert!(!s.session.ai_changes.files.contains_key(&main));
    });
    assert_eq!(fs::read_to_string(&main).unwrap(), PARTIAL);
    let expected_excerpt = v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(s.session.tabs.iter().all(|tab| tab.path != chapter));
        let file = &s.session.ai_changes.files[&chapter];
        assert!(file.hunks.iter().eq([&jade, &amber]));
        assert_eq!(file.current.as_ref(), CHAPTER_AFTER);
        let path = s
            .assistant
            .origin
            .as_deref()
            .and_then(|root| chapter.strip_prefix(root).ok())
            .unwrap_or(&chapter);
        format!("{}\n+2 −2", path.display())
    });
    click_chat(&mut v, "ai-comment-0");
    assert!(v.debug_bounds("comment-entry").is_some());
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(s.session.tabs.iter().all(|tab| tab.path != chapter));
        assert!(s.assistant.review.editor.is_some());
    });
    v.simulate_keystrokes("o k enter");
    v.run_until_parked();
    v.update(|_, cx| {
        let comments = &shell.read(cx).assistant.review.comments;
        let [comment] = comments.as_slice() else {
            panic!("expected one file comment");
        };
        assert_eq!(comment.anchor.role, QuoteRole::Diff);
        assert_eq!(comment.anchor.comment.as_deref(), Some("ok"));
        assert_eq!(comment.anchor.excerpt, expected_excerpt);
    });
    click_chat(&mut v, "ai-file-0");
    wait_for_chat_peer(&mut v, &shell, "review panel opened chapter", |s| {
        s.active().is_some_and(|tab| tab.path == chapter)
            && s.session.ai_changes.pending_jump.is_none()
    });
    v.update(|w, cx| {
        let tab = shell.read(cx).active().unwrap();
        let editor = tab.view.read(cx);
        assert_eq!(editor.snapshot(), CHAPTER_AFTER);
        assert!(editor.applied_diff_hunks().iter().eq([&jade, &amber]));
        assert_eq!(editor.selection().head_utf8, jade.current_utf8.start);
        assert!(tab.view.focus_handle(cx).is_focused(w));
    });
    v.update(|w, cx| {
        let chapter_editor = shell.read(cx).editor().expect("chapter editor");
        chapter_editor.update(cx, |e, cx| {
            e.set_format_on_save(false, cx);
            assert!(e.review_hunk_action(ReviewHunkAction::Revert(jade.id), w, cx));
        });
    });
    wait_for_chat_peer(&mut v, &shell, "chapter partially reverted", |s| {
        !s.ai_review_pending()
            && s.session.ai_changes.files[&chapter].hunks.len() == 1
            && fs::read_to_string(&chapter)
                .as_deref()
                .is_ok_and(|text| text == CHAPTER_PARTIAL)
    });
    v.update(|_, cx| {
        let s = shell.read(cx);
        let row = &s.session.ai_changes.files[&chapter];
        let [remaining] = row.hunks.as_slice() else {
            panic!("expected remaining Amber hunk");
        };
        assert_eq!(remaining.id, amber.id);
        assert_eq!(&row.current[remaining.current_utf8.clone()], "NewAmber");
        let tab = s.active().expect("chapter tab");
        assert!(!tab.dirty(cx) && !tab.conflict);
        assert_eq!(tab.view.read(cx).snapshot(), CHAPTER_PARTIAL);
        assert_eq!(tab.view.read(cx).applied_diff_hunks(), row.hunks.as_slice());
    });
    app.quit();
}

#[::core::prelude::v1::test]
fn ai_review_regression_inline_revert_deletes_a_created_file() {
    use std::fs;
    use typeditor_editor::view::ReviewHunkAction;

    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("Main");
    let created = project::canonical_or_clean(&dir.0)
        .unwrap()
        .join("created.typ");
    begin_review(&mut v, &shell);
    wait_for_chat_peer(&mut v, &shell, "created file baseline captured", |s| {
        !s.ai_review_pending()
    });
    fs::write(&created, "= Created by agent").unwrap();
    rescan_review(&mut v, &shell);
    let id = v.update(|_, cx| {
        let s = shell.read(cx);
        let file = &s.session.ai_changes.files[&created];
        assert!(file.baseline.is_none());
        let [hunk] = file.hunks.as_slice() else {
            panic!("expected one creation hunk");
        };
        hunk.id
    });
    click_chat(&mut v, "ai-file-0");
    wait_for_chat_peer(&mut v, &shell, "created file opened from review", |s| {
        s.active().is_some_and(|tab| tab.path == created)
    });
    let editor = v.update(|_, cx| {
        let tab = shell.read(cx).active().unwrap();
        assert_eq!(tab.view.read(cx).snapshot(), "= Created by agent");
        assert_eq!(tab.view.read(cx).applied_diff_hunks()[0].id, id);
        assert!(!tab.dirty(cx) && !tab.conflict);
        tab.view.clone()
    });
    v.update(|w, cx| {
        editor.update(cx, |e, cx| {
            assert!(e.review_hunk_action(ReviewHunkAction::Revert(id), w, cx));
        });
    });
    wait_for_chat_peer(&mut v, &shell, "clean creation reverted", |s| {
        !s.ai_review_pending() && s.session.ai_changes.files.is_empty()
    });
    assert!(!created.exists());
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(s.session.tabs.iter().all(|tab| tab.path != created));
    });
    app.quit();
}

#[::core::prelude::v1::test]
fn ai_review_regression_pending_inline_hunk_survives_later_edits_and_checkpoint() {
    use std::fs;
    use typeditor_editor::view::ReviewHunkAction;

    const ORIGINAL: &str = "OldKeep\n\nFirst divider\n\nOldRevert\n\nSecond divider\n\nOldPending";
    const CHANGED: &str = "NewKeep\n\nFirst divider\n\nNewRevert\n\nSecond divider\n\nNewPending";
    const PARTIAL: &str = "NewKeep\n\nFirst divider\n\nOldRevert\n\nSecond divider\n\nNewPending";
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window(ORIGINAL);
    let main = project::canonical_or_clean(&dir.0)
        .expect("resolve review fixture root")
        .join("main.typ");
    begin_review(&mut v, &shell);
    let canvas = v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(s.preview_shown());
        let canvas = s.session.canvas.clone().expect("preview canvas");
        assert!(canvas.read(cx).displayed_build().is_some());
        canvas
    });

    fs::write(&main, CHANGED).expect("write three AI hunks");
    rescan_review(&mut v, &shell);
    let editor = v.update(|_, cx| {
        let s = shell.read(cx);
        let editor = s.editor().expect("main editor");
        editor.update(cx, |e, cx| {
            assert_eq!(e.snapshot(), CHANGED);
            assert_eq!(e.applied_diff_hunks().len(), 3);
            e.set_format_on_save(false, cx);
        });
        editor
    });

    let hunk_count = |s: &Workbench| {
        s.session
            .ai_changes
            .files
            .get(&main)
            .map_or(0, |file| file.hunks.len())
    };
    let decide = |v: &mut VisualTestContext, action: fn(u64) -> ReviewHunkAction, pending| {
        v.update(|w, cx| {
            editor.update(cx, |e, cx| {
                let first = e.applied_diff_hunks()[0].id;
                assert!(e.review_hunk_action(action(first), w, cx));
            });
        });
        wait_for_chat_peer(v, &shell, "review decision settled", |s| {
            !s.ai_review_pending() && hunk_count(s) == pending
        });
    };

    decide(&mut v, ReviewHunkAction::Keep, 2);
    decide(&mut v, ReviewHunkAction::Revert, 1);
    assert_eq!(
        fs::read_to_string(&main).expect("read partial revert"),
        PARTIAL
    );
    rescan_review(&mut v, &shell);
    v.update(|_, cx| assert_eq!(hunk_count(shell.read(cx)), 1));

    let fresh = PARTIAL.replace("NewPending", "FreshPending");
    fs::write(&main, &fresh).expect("write new AI content to the pending file");
    rescan_review(&mut v, &shell);
    v.update(|_, cx| {
        let s = shell.read(cx);
        let row = &s.session.ai_changes.files[&main];
        assert_eq!(
            row.baseline.as_deref(),
            Some("NewKeep\n\nFirst divider\n\nOldRevert\n\nSecond divider\n\nOldPending")
        );
        assert_eq!(row.current.as_ref(), fresh.as_str());
        assert_eq!(row.hunks.len(), 1);
        assert_eq!(editor.read(cx).applied_diff_hunks(), row.hunks.as_slice());
    });

    v.update(|w, cx| shell.update(cx, |s, cx| s.ai_checkpoint(1, w, cx)));
    wait_for_chat_peer(&mut v, &shell, "next checkpoint settled", |s| {
        !s.ai_review_pending()
    });
    v.update(|_, cx| assert_eq!(hunk_count(shell.read(cx)), 1));
    let next_turn = PARTIAL.replace("NewPending", "NextTurnPending");
    fs::write(&main, &next_turn).expect("write AI content in the next turn");
    rescan_review(&mut v, &shell);
    v.update(|_, cx| {
        let row = &shell.read(cx).session.ai_changes.files[&main];
        assert_eq!(row.current.as_ref(), next_turn.as_str());
        assert_eq!(row.hunks.len(), 1);
        assert_eq!(editor.read(cx).applied_diff_hunks(), row.hunks.as_slice());
    });

    decide(&mut v, ReviewHunkAction::Keep, 0);
    let live = v.update(|w, cx| {
        shell.update(cx, |s, cx| s.refresh_project(w, cx));
        let p = shell
            .read(cx)
            .session
            .project
            .as_ref()
            .expect("review project");
        let publication = super::super::tests::wait(p, p.vfs.build_id());
        shell.update(cx, |s, cx| s.refresh_project(w, cx));
        publication
            .last_success
            .as_ref()
            .expect("latest live compile")
            .id
    });
    v.run_until_parked();
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(s.session.ai_changes.files.is_empty());
        assert_eq!(canvas.read(cx).displayed_build(), Some(live));
        assert_eq!(editor.read(cx).snapshot(), next_turn.as_str());
    });
    app.quit();
}

#[::core::prelude::v1::test]
fn ai_review_regression_inline_hunks_remain_available_with_preview_hidden() {
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("HiddenBefore");
    let main = project::canonical_or_clean(&dir.0)
        .expect("resolve hidden preview fixture root")
        .join("main.typ");
    v.update(|w, cx| shell.update(cx, |s, cx| s.layout(LayoutPreset::Write, w, cx)));
    begin_review(&mut v, &shell);
    std::fs::write(&main, "HiddenAfter").expect("write AI edit with preview hidden");
    rescan_review(&mut v, &shell);
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert_eq!(s.session.ai_changes.files[&main].hunks.len(), 1);
        assert!(!s.preview_shown());
        let editor = s.editor().expect("main editor");
        assert_eq!(editor.read(cx).snapshot(), "HiddenAfter");
        assert_eq!(
            editor.read(cx).applied_diff_hunks(),
            s.session.ai_changes.files[&main].hunks.as_slice()
        );
    });
    app.quit();
}

#[::core::prelude::v1::test]
fn ai_review_regression_reloading_disk_restores_hidden_inline_hunk() {
    use std::fs;

    const BEFORE: &str = "MainBefore\n\n#include \"src/chapter.typ\"";
    const AFTER: &str = "MainAfter\n\n#include \"src/chapter.typ\"";
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window(BEFORE);
    let root = project::canonical_or_clean(&dir.0).expect("resolve reload fixture root");
    let main = root.join("main.typ");
    let chapter = root.join("src").join("chapter.typ");
    begin_review(&mut v, &shell);
    fs::write(&main, AFTER).expect("write AI main edit");
    fs::write(&chapter, "= ChapterAfter").expect("write AI chapter edit");
    rescan_review(&mut v, &shell);
    let (id, editor, hunk) = v.update(|_, cx| {
        let tab = shell.read(cx).active().expect("main tab");
        let hunks = tab.view.read(cx).applied_diff_hunks();
        assert_eq!(hunks.len(), 1);
        (tab.id, tab.view.clone(), hunks[0].id)
    });
    let assert_chapter_pending = |v: &mut VisualTestContext| {
        v.update(|_, cx| {
            let s = shell.read(cx);
            assert_eq!(s.session.ai_changes.files[&chapter].hunks.len(), 1);
        });
    };
    assert_chapter_pending(&mut v);
    v.update(|w, cx| {
        editor.update(cx, |e, cx| {
            assert_eq!(e.snapshot(), AFTER);
            assert!(e.insert_text(Some(0.."MainAfter".len()), "MainBefore", w, cx));
        });
    });
    wait_for_chat_peer(&mut v, &shell, "local edit hides the main hunk", |s| {
        !s.ai_review_pending() && !s.session.ai_changes.files.contains_key(&main)
    });
    assert_chapter_pending(&mut v);
    v.update(|w, cx| shell.update(cx, |s, cx| s.reload_disk(id, w, cx)));
    wait_for_chat_peer(&mut v, &shell, "disk reload restores the main hunk", |s| {
        !s.ai_review_pending() && s.session.ai_changes.files.contains_key(&main)
    });
    assert_chapter_pending(&mut v);
    v.update(|_, cx| {
        let s = shell.read(cx);
        let row = &s.session.ai_changes.files[&main];
        assert_eq!(row.hunks.len(), 1);
        assert_eq!(row.hunks[0].id, hunk);
        assert_eq!(editor.read(cx).applied_diff_hunks(), row.hunks.as_slice());
        assert_eq!(editor.read(cx).snapshot(), AFTER);
    });
    app.quit();
}

#[::core::prelude::v1::test]
fn ai_review_regression_ai_overwrite_after_editor_save_preserves_baseline() {
    assert_ai_overwrite_after_editor_save(false);
}

#[::core::prelude::v1::test]
fn ai_review_regression_concurrent_save_preserves_ai_overwrite_on_retry() {
    assert_ai_overwrite_after_editor_save(true);
}

fn assert_ai_overwrite_after_editor_save(concurrent_save: bool) {
    use std::fs;

    const BASELINE: &str = "BeforeAgent";
    const SAVED: &str = "EditorPrelude\n\nFirstAgentEdit";
    const LATER: &str = "EditorPrelude\n\nLaterAgentEdit";
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("BeforeAgent");
    let root = project::canonical_or_clean(&dir.0).expect("resolve save race fixture root");
    let main = root.join("main.typ");
    let chapter = root.join("src").join("chapter.typ");
    if concurrent_save {
        for path in [&chapter, &main] {
            v.update(|w, cx| shell.update(cx, |s, cx| s.navigate(path.clone(), None, w, cx)));
            wait_for_chat_peer(&mut v, &shell, "save race fixture tab active", |s| {
                s.active().is_some_and(|tab| &tab.path == path)
            });
        }
    }
    begin_review(&mut v, &shell);
    fs::write(&main, "FirstAgentEdit").expect("write initial AI edit");
    rescan_review(&mut v, &shell);

    let editor = v.update(|_, cx| shell.read(cx).editor().expect("main editor"));
    insert_review_text(&mut v, &editor, "EditorPrelude\n\n");
    wait_for_chat_peer(&mut v, &shell, "local save snapshot projected", |s| {
        !s.ai_review_pending() && s.session.ai_changes.files[&main].current.as_ref() == SAVED
    });
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let id = s.active().expect("main tab").id;
            let snapshot = editor.read(cx).snapshot();
            assert_eq!(snapshot, SAVED);
            let token = s.ai_tab_saving(id, snapshot).expect("tracked editor save");
            fs::write(&main, SAVED).expect("complete the editor save");
            fs::write(&main, LATER).expect("AI overwrites the saved file before its scan");
            s.ai_tab_save_finished(id, Some(token), true, w, cx);
            if concurrent_save {
                assert!(s.ai_review_pending());
                let tab = s
                    .session
                    .tabs
                    .iter()
                    .find(|tab| tab.path == chapter)
                    .expect("open chapter tab");
                let chapter_id = tab.id;
                let snapshot = tab.view.read(cx).snapshot();
                assert_eq!(snapshot, "= Nested");
                let token = s
                    .ai_tab_saving(chapter_id, snapshot)
                    .expect("tracked chapter save");
                fs::write(&chapter, "= Nested").expect("complete the chapter save");
                // Both acknowledgements run before the first scan can publish.
                s.ai_tab_save_finished(chapter_id, Some(token), true, w, cx);
            }
        });
    });
    rescan_review(&mut v, &shell);
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(!s.session.ai_changes.files.contains_key(&chapter));
        let row = &s.session.ai_changes.files[&main];
        assert_eq!(row.baseline.as_deref(), Some(BASELINE));
        assert_eq!(row.current.as_ref(), LATER);
        assert_eq!(row.hunks.len(), 1);
        assert!(row.current[row.hunks[0].current_utf8.clone()].contains("LaterAgentEdit"));
        assert_eq!(editor.read(cx).snapshot(), SAVED);
    });
    assert_eq!(fs::read_to_string(&main).unwrap(), LATER);
    app.quit();
}

#[::core::prelude::v1::test]
fn ai_review_regression_ai_write_matching_local_text_uses_disk_baseline() {
    const BEFORE: &str = "Divider\n\nBeforeAgent";
    const AI_EDIT: &str = "Divider\n\nAfterAgent";
    const PROJECTED: &str = "LocalPrefix\n\nDivider\n\nAfterAgent";
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window(BEFORE);
    let main = project::canonical_or_clean(&dir.0)
        .expect("resolve projected text fixture root")
        .join("main.typ");
    begin_review(&mut v, &shell);
    std::fs::write(&main, AI_EDIT).expect("write initial AI edit");
    rescan_review(&mut v, &shell);
    let editor = v.update(|_, cx| shell.read(cx).editor().expect("main editor"));
    insert_review_text(&mut v, &editor, "LocalPrefix\n\n");
    wait_for_chat_peer(&mut v, &shell, "local prefix projected", |s| {
        !s.ai_review_pending() && s.session.ai_changes.files[&main].current.as_ref() == PROJECTED
    });
    v.update(|_, cx| {
        let s = shell.read(cx);
        let row = &s.session.ai_changes.files[&main];
        assert_eq!(row.baseline.as_deref(), Some(BEFORE));
        assert_eq!(row.hunks.len(), 2);
    });

    std::fs::write(&main, PROJECTED).expect("AI writes the same bytes as the unsaved editor");
    rescan_review(&mut v, &shell);
    v.update(|_, cx| {
        let row = &shell.read(cx).session.ai_changes.files[&main];
        assert_eq!(row.current.as_ref(), PROJECTED);
        assert_eq!(row.baseline.as_deref(), Some(BEFORE));
        assert_eq!(row.hunks.len(), 2);
    });
    app.quit();
}

#[::core::prelude::v1::test]
fn ai_review_regression_invalid_ai_source_keeps_last_good_live_preview() {
    use std::fs;
    use typeditor_core::contracts::CompileOutcome;

    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("WorkingBefore");
    let main = project::canonical_or_clean(&dir.0)
        .expect("resolve failed preview fixture root")
        .join("main.typ");
    begin_review(&mut v, &shell);
    let (canvas, live) = v.update(|_, cx| {
        let s = shell.read(cx);
        let canvas = s.session.canvas.clone().expect("preview canvas");
        let live = canvas
            .read(cx)
            .displayed_build()
            .expect("initial live build");
        (canvas, live)
    });

    fs::write(&main, "#assert(false)").expect("write invalid AI content");
    rescan_review(&mut v, &shell);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| s.refresh_project(w, cx));
        let s = shell.read(cx);
        assert!(s.session.ai_changes.files.contains_key(&main));
        let p = s.session.project.as_ref().unwrap();
        let publication = super::super::tests::wait(p, p.vfs.build_id());
        assert_ne!(publication.id, live);
        assert_eq!(publication.outcome, CompileOutcome::Failure);
        assert_eq!(publication.last_success.as_ref().unwrap().id, live);
        shell.update(cx, |s, cx| s.refresh_project(w, cx));
    });
    v.run_until_parked();
    v.update(|_, cx| assert_eq!(canvas.read(cx).displayed_build(), Some(live)));

    fs::write(&main, "WorkingAfter").expect("write valid AI content");
    rescan_review(&mut v, &shell);
    let recovered = v.update(|w, cx| {
        shell.update(cx, |s, cx| s.refresh_project(w, cx));
        let p = shell.read(cx).session.project.as_ref().unwrap();
        let publication = super::super::tests::wait(p, p.vfs.build_id());
        assert_eq!(publication.outcome, CompileOutcome::Success);
        let snapshot = publication
            .last_success
            .as_ref()
            .expect("recovered live build");
        assert_eq!(snapshot.id, publication.id);
        assert!(compiled_page_text(snapshot).contains("WorkingAfter"));
        shell.update(cx, |s, cx| s.refresh_project(w, cx));
        publication.id
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        v.run_until_parked();
        let displayed = v.update(|_, cx| canvas.read(cx).displayed_build());
        if displayed == Some(recovered) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "recovered build {recovered:?} did not reach the canvas; displaying {displayed:?}"
        );
        std::thread::yield_now();
    }

    app.quit();
}

#[::core::prelude::v1::test]
fn ai_review_regression_discarded_chapter_edit_does_not_reach_clean_export() {
    use std::fs;

    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("#include \"src/chapter.typ\"");
    let chapter = project::canonical_or_clean(&dir.0)
        .expect("resolve chapter fixture root")
        .join("src")
        .join("chapter.typ");
    v.update(|w, cx| shell.update(cx, |s, cx| s.navigate(chapter.clone(), None, w, cx)));
    wait_for_chat_peer(&mut v, &shell, "included chapter open", |s| {
        s.active().is_some_and(|tab| tab.path == chapter)
    });
    begin_review(&mut v, &shell);
    fs::write(&chapter, "= Changed").expect("write AI chapter edit");
    rescan_review(&mut v, &shell);
    let (id, editor) = v.update(|_, cx| {
        let s = shell.read(cx);
        let tab = s.active().unwrap();
        assert_eq!(tab.view.read(cx).snapshot(), "= Changed");
        assert_eq!(
            s.session.ai_changes.files[&chapter].baseline.as_deref(),
            Some("= Nested")
        );
        (tab.id, tab.view.clone())
    });
    insert_review_text(&mut v, &editor, "DiscardMe\n\n");
    wait_for_chat_peer(&mut v, &shell, "local insertion projected", |s| {
        !s.ai_review_pending()
    });
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(s.active().unwrap().dirty(cx));
        let row = &s.session.ai_changes.files[&chapter];
        assert_eq!(row.baseline.as_deref(), Some("= Nested"));
        assert_eq!(row.current.as_ref(), "DiscardMe\n\n= Changed");
    });

    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.close_selected(TabId::Text(id), w, cx);
            assert!(matches!(s.overlay.modal, Some(Modal::Unsaved(Some(target))) if target == id));
            // Invoke the same close path as the Discard button in the unsaved dialog.
            s.dismiss(w, cx);
            s.close_tab(id, true, w, cx);
        });
    });
    wait_for_chat_peer(
        &mut v,
        &shell,
        "discarded tab closed and review reset",
        |s| s.session.tabs.iter().all(|tab| tab.id != id) && !s.ai_review_pending(),
    );
    let check_corrected = |v: &mut VisualTestContext| {
        v.update(|_, cx| {
            let s = shell.read(cx);
            let row = &s.session.ai_changes.files[&chapter];
            let baseline = row.baseline.as_deref().expect("restored chapter baseline");
            assert_eq!(baseline, "= Nested");
            assert_eq!(row.current.as_ref(), "= Changed");
            let vfs = &s.session.project.as_ref().unwrap().vfs;
            assert!(!vfs.is_dirty(id));
            let (_, source) = vfs.source(id).expect("clean chapter VFS source");
            assert_eq!(source.text(), "= Changed");
        });
    };
    check_corrected(&mut v);
    rescan_review(&mut v, &shell);
    check_corrected(&mut v);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.refresh_project(w, cx);
            let p = s.session.project.as_ref().unwrap();
            let publication = super::super::tests::wait(p, p.vfs.build_id());
            let snapshot = publication
                .last_success
                .as_ref()
                .expect("clean export build");
            assert_eq!(snapshot.id, publication.id);
            let text = compiled_page_text(snapshot);
            assert!(text.contains("Changed"), "{text:?}");
            assert!(
                !text.contains("Nested") && !text.contains("DiscardMe"),
                "{text:?}"
            );
            s.refresh_project(w, cx);
            s.command(K::ExportPdf, w, cx);
            assert!(matches!(s.overlay.modal, Some(Modal::Export)));
            s.submit_export(w, cx);
        });
    });
    let output = dir.0.join("main.pdf");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        v.run_until_parked();
        let complete = v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.poll_export(w, cx);
                s.export_caption().as_deref() == Some(s.t(K::ExportComplete).as_str())
            })
        });
        if complete {
            break;
        }
        assert!(Instant::now() < deadline, "clean PDF export timed out");
        std::thread::yield_now();
    }
    assert!(
        fs::read(output)
            .expect("read clean PDF")
            .starts_with(b"%PDF-")
    );
    v.update(|w, cx| shell.update(cx, |s, cx| s.dismiss(w, cx)));
    click_chat(&mut v, "ai-revert-all");
    wait_for_chat_peer(&mut v, &shell, "true chapter baseline restored", |s| {
        s.session.ai_changes.files.is_empty()
    });
    assert_eq!(
        fs::read_to_string(chapter).expect("read reverted chapter"),
        "= Nested"
    );
    app.quit();
}

#[::core::prelude::v1::test]
fn ai_review_regression_reload_disk_rebases_hunk_and_revert_preserves_new_edit() {
    use std::fs;
    use typeditor_editor::view::ReviewHunkAction;

    const INITIAL: &str = "Lead\n\n= First AI!";
    const CHANGED: &str = "Lead\n\n= Changed!!";
    const INSERTION: &str = "LocalKeep\n";
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("Lead\n\n= Nested");
    let main = project::canonical_or_clean(&dir.0)
        .expect("resolve reload fixture root")
        .join("main.typ");
    begin_review(&mut v, &shell);
    fs::write(&main, INITIAL).expect("write initial AI edit");
    rescan_review(&mut v, &shell);
    let (editor, id) = v.update(|_, cx| {
        let tab = shell.read(cx).active().unwrap();
        assert_eq!(tab.view.read(cx).snapshot(), INITIAL);
        (tab.view.clone(), tab.id)
    });
    insert_review_text(&mut v, &editor, "Abandoned\n");
    wait_for_chat_peer(&mut v, &shell, "old dirty text projected", |s| {
        !s.ai_review_pending()
    });
    v.update(|_, cx| {
        let row = &shell.read(cx).session.ai_changes.files[&main];
        assert_eq!(row.current.as_ref(), "Abandoned\nLead\n\n= First AI!");
    });

    fs::write(&main, CHANGED).expect("write conflicting disk edit");
    rescan_review(&mut v, &shell);
    v.update(|_, cx| {
        let s = shell.read(cx);
        let tab = s.active().unwrap();
        assert!(tab.dirty(cx) && tab.conflict);
        assert!(s.session.project.as_ref().unwrap().vfs.has_conflict(id));
        assert_eq!(editor.read(cx).snapshot(), "Abandoned\nLead\n\n= First AI!");
    });
    click_chat(&mut v, "reload-disk");
    wait_for_chat_peer(&mut v, &shell, "explicit disk reload", |s| {
        !s.ai_review_pending() && s.active().is_some_and(|tab| !tab.conflict)
    });
    v.update(|_, cx| {
        let s = shell.read(cx);
        let tab = s.active().unwrap();
        assert_eq!((&tab.view, tab.id), (&editor, id));
        assert!(!tab.dirty(cx));
        assert_eq!(editor.read(cx).snapshot(), CHANGED);
    });
    v.update(|_, cx| {
        let row = &shell.read(cx).session.ai_changes.files[&main];
        assert_eq!(row.baseline.as_deref(), Some("Lead\n\n= Nested"));
        assert_eq!(row.current.as_ref(), CHANGED);
        assert_eq!(row.hunks.len(), 1);
        assert_eq!(editor.read(cx).applied_diff_hunks(), row.hunks.as_slice());
    });

    insert_review_text(&mut v, &editor, INSERTION);
    wait_for_chat_peer(&mut v, &shell, "new insertion projected", |s| {
        !s.ai_review_pending()
    });
    v.update(|_, cx| {
        let s = shell.read(cx);
        let row = &s.session.ai_changes.files[&main];
        assert_eq!(row.current.as_ref(), "LocalKeep\nLead\n\n= Changed!!");
        assert_eq!(row.baseline.as_deref(), Some("Lead\n\n= Nested"));
        assert_eq!(row.hunks.len(), 2);
        assert_eq!(row.hunks[1].current_utf8, 16..27);
        assert_eq!(editor.read(cx).applied_diff_hunks(), row.hunks.as_slice());
    });
    v.update(|w, cx| {
        editor.update(cx, |e, cx| {
            let id = e.applied_diff_hunks()[1].id;
            assert!(e.review_hunk_action(ReviewHunkAction::Revert(id), w, cx));
        })
    });
    wait_for_chat_peer(
        &mut v,
        &shell,
        "AI hunk reverted with local edit intact",
        |s| !s.ai_review_pending() && s.session.ai_changes.files[&main].hunks.len() == 1,
    );
    v.update(|_, cx| {
        let s = shell.read(cx);
        let tab = s.active().unwrap();
        assert_eq!(tab.view, editor);
        assert!(tab.dirty(cx) && !tab.conflict);
        assert_eq!(editor.read(cx).snapshot(), "LocalKeep\nLead\n\n= Nested");
        assert_eq!(editor.read(cx).applied_diff_hunks()[0].current_utf8, 0..10);
        assert_ne!(s.overlay.notice, Some(K::FileChanged));
    });
    assert_eq!(
        fs::read_to_string(main).expect("read main file after revert"),
        CHANGED
    );
    app.quit();
}

#[::core::prelude::v1::test]
fn ai_review_rapid_tweak_decisions_use_live_bytes_while_scan_is_pending() {
    use typeditor_editor::view::ReviewHunkAction;

    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("Old alpha\n\nDivider\n\nOld omega\n");
    let main = project::canonical_or_clean(&dir.0)
        .unwrap()
        .join("main.typ");
    begin_review(&mut v, &shell);
    let disk = "New alpha\n\nDivider\n\nNew omega\n";
    std::fs::write(&main, disk).unwrap();
    rescan_review(&mut v, &shell);
    let editor = v.update(|_, cx| shell.read(cx).editor().unwrap());

    let (file_id, save_token, first) = v.update(|w, cx| {
        let (file_id, save_token) = shell.update(cx, |s, _| {
            let file_id = s.active().unwrap().id;
            let save_token = s.ai_tab_saving(file_id, Rope::from(disk)).unwrap();
            (file_id, save_token)
        });
        let first = editor.update(cx, |e, cx| {
            let id = e.applied_diff_hunks()[0].id;
            assert!(e.insert_text(Some(4..9), "alpha tuned", w, cx));
            assert!(e.review_hunk_action(ReviewHunkAction::Comment(id), w, cx));
            id
        });
        (file_id, save_token, first)
    });
    v.run_until_parked();
    v.update(|_, cx| {
        assert!(shell.read(cx).assistant.review.editor.is_some());
        assert!(shell.read(cx).ai_review_pending());
    });
    v.simulate_keystrokes("o k enter");
    v.run_until_parked();
    v.update(|w, cx| {
        let comments = &shell.read(cx).assistant.review.comments;
        assert_eq!(comments.len(), 1);
        assert!(comments[0].anchor.excerpt.contains("\n+ New alpha tuned\n"));
        editor.update(cx, |e, cx| {
            assert!(e.review_hunk_action(ReviewHunkAction::Keep(first), w, cx));
        });
        shell.update(cx, |s, cx| {
            s.ai_tab_save_finished(file_id, Some(save_token), false, w, cx);
        });
    });
    wait_for_chat_peer(&mut v, &shell, "rapid Keep projected", |s| {
        !s.ai_review_pending() && s.session.ai_changes.files[&main].hunks.len() == 1
    });
    v.update(|_, cx| {
        let row = &shell.read(cx).session.ai_changes.files[&main];
        assert_eq!(
            row.baseline.as_deref(),
            Some("New alpha tuned\n\nDivider\n\nOld omega\n")
        );
        assert_eq!(editor.read(cx).applied_diff_hunks(), row.hunks.as_slice());
    });

    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.ai_files_changed(w, cx);
            assert!(s.ai_review_pending());
        });
        editor.update(cx, |e, cx| {
            let hunk = &e.applied_diff_hunks()[0];
            let (id, start) = (hunk.id, hunk.current_utf8.start);
            assert!(e.insert_text(Some(start + 4..start + 9), "omega tuned", w, cx));
            assert!(e.review_hunk_action(ReviewHunkAction::Revert(id), w, cx));
        });
    });
    wait_for_chat_peer(&mut v, &shell, "rapid Revert projected", |s| {
        !s.ai_review_pending() && !s.session.ai_changes.files.contains_key(&main)
    });
    v.update(|_, cx| {
        let e = editor.read(cx);
        assert_eq!(e.snapshot(), "New alpha tuned\n\nDivider\n\nOld omega\n");
        assert!(e.applied_diff_hunks().is_empty());
    });
    assert_eq!(std::fs::read_to_string(main).unwrap(), disk);
    app.quit();
}

#[::core::prelude::v1::test]
fn ai_review_regression_keeping_a_merged_hunk_survives_saves_and_revert_all() {
    use std::{fs, sync::OnceLock};

    const ORIGINAL: &str = "Old alpha\n\nDivider\n\nOld omega\n\n#include \"src/chapter.typ\"\n";
    const EDITED: &str = "New alpha\n\nDivider\n\nNew omega\n\n#include \"src/chapter.typ\"\n";
    const JOINED: &str = "New joined omega\n\n#include \"src/chapter.typ\"\n";
    const MORE: &str = "More typing\n\n";
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window(ORIGINAL);
    let root = project::canonical_or_clean(&dir.0).expect("resolve merged hunk fixture root");
    let main = root.join("main.typ");
    let chapter = root.join("src").join("chapter.typ");
    begin_review(&mut v, &shell);
    wait_for_chat_peer(&mut v, &shell, "review baseline captured", |s| {
        !s.ai_review_pending()
    });
    fs::write(&main, EDITED).expect("write two separated AI edits");
    fs::write(&chapter, "= Changed").expect("write pending chapter edit");
    rescan_review(&mut v, &shell);

    let (editor, original_ids, chapter_id) = v.update(|w, cx| {
        let s = shell.read(cx);
        let editor = s.editor().expect("main editor");
        let chapter_id = s.session.ai_changes.files[&chapter].hunks[0].id;
        let original_ids = editor.update(cx, |e, cx| {
            assert_eq!(e.snapshot(), EDITED);
            let [first, second] = e.applied_diff_hunks() else {
                panic!("expected two separated AI hunks");
            };
            let ids = [first.id, second.id];
            e.set_format_on_save(false, cx);
            assert!(e.insert_text(Some(4..EDITED.find("omega").unwrap()), "joined ", w, cx));
            ids
        });
        (editor, original_ids, chapter_id)
    });
    wait_for_chat_peer(&mut v, &shell, "merged local hunk projected", |s| {
        !s.ai_review_pending()
            && s.session.ai_changes.files.get(&main).is_some_and(|row| {
                row.current.as_ref() == JOINED
                    && row.hunks.len() == 1
                    && !original_ids.contains(&row.hunks[0].id)
            })
    });
    let id = v.update(|_, cx| {
        let row = &shell.read(cx).session.ai_changes.files[&main];
        assert_eq!(row.baseline.as_deref(), Some(ORIGINAL));
        assert_eq!(editor.read(cx).applied_diff_hunks(), row.hunks.as_slice());
        row.hunks[0].id
    });
    static KEEP_BUTTON: OnceLock<String> = OnceLock::new();
    click_chat(
        &mut v,
        KEEP_BUTTON.get_or_init(|| format!("review-keep-{id}")),
    );
    wait_for_chat_peer(&mut v, &shell, "merged hunk kept", |s| {
        !s.ai_review_pending() && !s.session.ai_changes.files.contains_key(&main)
    });
    assert_eq!(fs::read_to_string(&main).expect("read before Save"), EDITED);

    let assert_kept = |v: &mut VisualTestContext, expected: &str| {
        v.update(|_, cx| {
            let s = shell.read(cx);
            let tab = s.active().expect("active main tab");
            assert_eq!((&tab.path, &tab.view), (&main, &editor));
            assert!(!tab.dirty(cx) && !tab.conflict);
            let e = editor.read(cx);
            assert_eq!(e.snapshot(), expected);
            assert!(e.applied_diff_hunks().is_empty());
            assert!(!s.session.ai_changes.files.contains_key(&main));
        });
        assert_eq!(
            fs::read_to_string(&main).expect("read saved main"),
            expected
        );
    };
    let save = |v: &mut VisualTestContext, expected: &str| {
        v.update(|w, cx| shell.update(cx, |s, cx| s.command(K::Save, w, cx)));
        let stamp = project::DiskStamp::new(expected);
        wait_for_chat_peer(v, &shell, "save acknowledged and review settled", |s| {
            !s.ai_review_pending() && s.active().is_some_and(|tab| tab.disk == stamp)
        });
        rescan_review(v, &shell);
        assert_kept(v, expected);
        v.update(|_, cx| {
            let files = &shell.read(cx).session.ai_changes.files;
            assert_eq!(files.len(), 1);
            assert_eq!(files[&chapter].hunks[0].id, chapter_id);
        });
    };
    save(&mut v, JOINED);
    insert_review_text(&mut v, &editor, MORE);
    let later = format!("{MORE}{JOINED}");
    wait_for_chat_peer(&mut v, &shell, "typing after Keep settled", |s| {
        !s.ai_review_pending()
    });
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(s.active().expect("active main tab").dirty(cx));
        assert!(!s.session.ai_changes.files.contains_key(&main));
        let e = editor.read(cx);
        assert_eq!(e.snapshot(), later.as_str());
        assert!(e.applied_diff_hunks().is_empty());
    });
    save(&mut v, &later);

    click_chat(&mut v, "ai-revert-all");
    wait_for_chat_peer(&mut v, &shell, "pending chapter reverted", |s| {
        !s.ai_review_pending() && s.session.ai_changes.files.is_empty()
    });
    assert_eq!(
        fs::read_to_string(chapter).expect("read reverted chapter"),
        "= Nested"
    );
    assert_kept(&mut v, &later);
    app.quit();
}

#[::core::prelude::v1::test]
fn ai_review_delete_all_and_actual_undo_restore_the_published_disk_hunk() {
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("Old text");
    let main = project::canonical_or_clean(&dir.0)
        .unwrap()
        .join("main.typ");
    begin_review(&mut v, &shell);
    std::fs::write(&main, "New text").unwrap();
    rescan_review(&mut v, &shell);
    let (editor, disk_hunk) = v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.focus_editor(w, cx);
            let editor = s.editor().unwrap();
            (
                editor.clone(),
                editor.read(cx).applied_diff_hunks()[0].clone(),
            )
        })
    });
    let undo = if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    };

    v.update(|w, cx| {
        editor.update(cx, |e, cx| {
            assert!(e.insert_text(Some(0..8), "", w, cx));
        })
    });
    wait_for_chat_peer(&mut v, &shell, "pure deletion projected", |s| {
        !s.ai_review_pending() && s.session.ai_changes.files[&main].current.is_empty()
    });
    v.update(|_, cx| {
        let s = shell.read(cx);
        let row = &s.session.ai_changes.files[&main];
        assert!(!row.deleted);
        assert_eq!((row.added, row.removed), (0, 1));
        assert_eq!(row.hunks[0].current_utf8, 0..0);
        assert_eq!(row.hunks[0].baseline_removed, "Old text");
        assert_eq!(editor.read(cx).applied_diff_hunks(), row.hunks.as_slice());
    });
    v.simulate_keystrokes(undo);
    wait_for_chat_peer(
        &mut v,
        &shell,
        "disk hunk restored after deletion Undo",
        |s| {
            !s.ai_review_pending()
                && s.session.ai_changes.files[&main].current.as_ref() == "New text"
        },
    );

    v.update(|w, cx| {
        editor.update(cx, |e, cx| {
            assert_eq!(e.applied_diff_hunks(), std::slice::from_ref(&disk_hunk));
            assert!(e.insert_text(Some(0..8), "Old text", w, cx));
        })
    });
    wait_for_chat_peer(&mut v, &shell, "last hunk vanished", |s| {
        !s.ai_review_pending() && !s.session.ai_changes.files.contains_key(&main)
    });
    v.update(|_, cx| assert!(editor.read(cx).applied_diff_hunks().is_empty()));
    v.simulate_keystrokes(undo);
    wait_for_chat_peer(&mut v, &shell, "disk hunk restored after clean Undo", |s| {
        !s.ai_review_pending() && s.session.ai_changes.files.contains_key(&main)
    });
    v.update(|_, cx| {
        let e = editor.read(cx);
        assert_eq!(e.snapshot(), "New text");
        assert_eq!(e.applied_diff_hunks(), std::slice::from_ref(&disk_hunk));
    });
    assert_eq!(std::fs::read_to_string(main).unwrap(), "New text");
    app.quit();
}

#[::core::prelude::v1::test]
fn ai_review_regression_empty_created_files_have_actions_without_navigable_hunks() {
    use std::fs;

    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("Main");
    let root = project::canonical_or_clean(&dir.0).expect("resolve empty-file fixture root");
    let keep = root.join("keep.typ");
    let revert = root.join("revert.typ");
    begin_review(&mut v, &shell);
    wait_for_chat_peer(&mut v, &shell, "empty-file checkpoint settled", |s| {
        !s.ai_review_pending()
    });
    fs::write(&keep, "").expect("create empty file to keep");
    fs::write(&revert, "").expect("create empty file to revert");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let p = s
                .session
                .project
                .as_ref()
                .expect("empty-file fixture project");
            p.vfs.rescan();
            s.refresh_file_state(w, cx);
            assert!(s.ai_review_pending());
            // The second wake lands before the first scan can publish on the UI thread.
            s.ai_files_changed(w, cx);
        });
    });
    wait_for_chat_peer(&mut v, &shell, "both empty creations reviewed", |s| {
        let rows = &s.session.ai_changes.files;
        !s.ai_review_pending() && rows.contains_key(&keep) && rows.contains_key(&revert)
    });
    assert!(v.debug_bounds("ai-file-1").is_some());

    for (path, control) in [
        (&keep, "ai-strip-keep-all"),
        (&revert, "ai-strip-revert-all"),
    ] {
        click_chat(&mut v, "ai-file-0");
        wait_for_chat_peer(&mut v, &shell, "empty file opened from review", |s| {
            s.active().is_some_and(|tab| &tab.path == path)
        });
        assert!(v.debug_bounds("ai-review-strip").is_some());
        v.update(|w, cx| {
            let s = shell.read(cx);
            assert!(s.session.ai_changes.pending_jump.is_none());
            let row = &s.session.ai_changes.files[path];
            assert!(row.baseline.is_none() && !row.deleted);
            assert_eq!(row.current.as_ref(), "");
            assert_eq!((row.hunks.len(), row.added, row.removed), (0, 0, 0));
            let editor = s.editor().unwrap();
            editor.update(cx, |e, cx| {
                assert_eq!(e.snapshot(), "");
                assert!(e.applied_diff_hunks().is_empty());
                assert!(!e.jump_to_next_review_hunk(true, w, cx));
                assert!(!e.jump_to_next_review_hunk(false, w, cx));
            });
        });
        click_chat(&mut v, control);
        wait_for_chat_peer(&mut v, &shell, "file action completed", |s| {
            !s.ai_review_pending() && !s.session.ai_changes.files.contains_key(path)
        });
        assert_eq!(fs::read(&keep).expect("read kept empty file"), b"");
    }
    assert!(!revert.exists());
    assert!(v.debug_bounds("ai-changes-panel").is_none());
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(s.session.tabs.iter().all(|tab| tab.path != revert));
        assert_ne!(s.overlay.notice, Some(K::FileChanged));
    });
    app.quit();
}

#[::core::prelude::v1::test]
fn ai_review_regression_inline_decisions_preserve_other_tabs_and_local_edits() {
    use std::fs;
    use typeditor_editor::view::ReviewHunkAction;

    const ORIGINAL: &str = "OldKeep\n\nDivider\n\nOldRevert\n\n#include \"src/chapter.typ\"";
    const CHANGED: &str = "NewKeep\n\nDivider\n\nNewRevert\n\n#include \"src/chapter.typ\"";
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window(ORIGINAL);
    let root = project::canonical_or_clean(&dir.0).expect("resolve inline review fixture root");
    let main = root.join("main.typ");
    let chapter = root.join("src").join("chapter.typ");
    begin_review(&mut v, &shell);
    fs::write(&main, CHANGED).expect("write two main file review hunks");
    fs::write(&chapter, "= Changed").expect("write pending chapter review hunk");
    rescan_review(&mut v, &shell);
    let editor = v.update(|_, cx| {
        let editor = shell.read(cx).editor().unwrap();
        editor.update(cx, |e, cx| {
            assert_eq!(e.snapshot(), CHANGED);
            assert_eq!(e.applied_diff_hunks().len(), 2);
            e.set_format_on_save(false, cx);
        });
        editor
    });
    let chapter_hunk =
        v.update(|_, cx| shell.read(cx).session.ai_changes.files[&chapter].hunks[0].id);

    let decide = |v: &mut VisualTestContext, action: fn(u64) -> ReviewHunkAction| {
        v.update(|w, cx| {
            editor.update(cx, |e, cx| {
                let id = e.applied_diff_hunks()[0].id;
                assert!(e.review_hunk_action(action(id), w, cx));
            });
        });
        v.run_until_parked();
    };
    decide(&mut v, ReviewHunkAction::Keep);
    wait_for_chat_peer(&mut v, &shell, "first inline hunk kept", |s| {
        !s.ai_review_pending() && s.session.ai_changes.files[&main].hunks.len() == 1
    });

    decide(&mut v, ReviewHunkAction::Revert);
    wait_for_chat_peer(&mut v, &shell, "second inline hunk reverted", |s| {
        !s.ai_review_pending() && !s.session.ai_changes.files.contains_key(&main)
    });
    v.update(|_, cx| {
        let files = &shell.read(cx).session.ai_changes.files;
        assert_eq!(files.len(), 1);
        assert_eq!(files[&chapter].hunks.len(), 1);
    });

    insert_review_text(&mut v, &editor, "FirstTyping\n\n");
    insert_review_text(&mut v, &editor, "SecondTyping\n\n");
    let expected = CHANGED.replace("NewRevert", "OldRevert");
    let expected = format!("SecondTyping\n\nFirstTyping\n\n{expected}");
    v.update(|_, cx| {
        let e = editor.read(cx);
        assert_eq!(e.snapshot(), expected.as_str());
        assert!(e.applied_diff_hunks().is_empty());
    });

    v.update(|w, cx| shell.update(cx, |s, cx| s.navigate(chapter, None, w, cx)));
    wait_for_chat_peer(
        &mut v,
        &shell,
        "chapter opened for final editor decision",
        |s| {
            s.active()
                .is_some_and(|tab| tab.path.ends_with("chapter.typ"))
        },
    );
    v.update(|w, cx| {
        let chapter_editor = shell.read(cx).editor().unwrap();
        chapter_editor.update(cx, |e, cx| {
            assert!(e.review_hunk_action(ReviewHunkAction::Keep(chapter_hunk), w, cx));
        });
    });
    v.run_until_parked();
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(s.session.ai_changes.files.is_empty());
        let e = editor.read(cx);
        assert_eq!(e.snapshot(), expected.as_str());
        assert!(e.applied_diff_hunks().is_empty());
    });
    app.quit();
}

#[::core::prelude::v1::test]
fn disk_agent_changes_are_live_and_reviewable_across_the_workspace() {
    use typeditor_editor::view::ReviewHunkAction;

    const BASELINE: &str = "Owner kept\n\nOldAlpha\n\nUnchanged paragraph\n\nOldOmega\n\n#include \"src/chapter.typ\"\n";
    const APPLIED: &str = "Owner kept\n\nNewAlpha\n\nUnchanged paragraph\n\nNewOmega\n\n#include \"src/chapter.typ\"\n";
    const PARTIAL: &str = "Owner kept\n\nNewAlpha\n\nUnchanged paragraph\n\nOldOmega\n\n#include \"src/chapter.typ\"\n";

    let peer_dir = super::super::tests::Temp::new();
    let exe = compile_chat_peer(
        &peer_dir.0,
        &format!(
            r#"
use std::{{fs, io::{{self, Read}}}};

fn main() -> io::Result<()> {{
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    if input.trim() == "Update these sources" {{
        assert_eq!(fs::read_to_string("main.typ")?, {BASELINE:?});
        assert_eq!(fs::read_to_string("src/chapter.typ")?, "= Nested");
        fs::write("main.typ", {APPLIED:?})?;
        fs::write("src/chapter.typ", "= Updated")?;
        fs::write("src/added.typ", "= Created")?;
        println!("Updated sources");
    }} else {{
        fs::write(std::env::args_os().nth(1).expect("comment receipt path"), &input)?;
        println!("Read review comment");
    }}
    Ok(())
}}
"#
        ),
    );
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window(&BASELINE.replace("Owner kept", "Owner disk"));
    let root = project::canonical_or_clean(&dir.0).unwrap();
    let main = root.join("main.typ");
    let chapter = root.join("src").join("chapter.typ");
    let added = root.join("src").join("added.typ");
    let registry = HarnessRegistry::with_builtins();
    let mut profile = registry.new_custom_profile("disk-fixture".into(), "Disk fixture".into());
    profile.enabled = true;
    profile.executable_path = Some(exe);
    let receipt = peer_dir.0.join("comment-received.txt");
    profile.extra_args.push(receipt.to_str().unwrap().into());
    let peer = registry.open_session(&profile, root.clone()).unwrap();
    let editor = v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let editor = s.editor().unwrap();
            s.navigate(chapter.clone(), None, w, cx);
            s.assistant.open = true;
            s.settings.assistant_width = Some(420.);
            s.attach_transport(peer, w, cx);
            cx.notify();
            editor
        })
    });
    wait_for_chat_peer(&mut v, &shell, "chapter opened and CLI connected", |s| {
        s.live.connected()
            && s.live.snapshot.id.is_empty()
            && s.active().is_some_and(|t| t.path == chapter)
    });
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.settings.auto_save = false;
            let id = s.session.tabs.iter().find(|t| t.path == main).unwrap().id;
            s.activate(id, w, cx);
            editor.update(cx, |e, cx| {
                e.set_format_on_save(false, cx);
                assert!(e.insert_text(Some(6..10), "kept", w, cx));
            });
            s.assistant
                .draft
                .update(cx, |d, cx| d.set_value("Update these sources", w, cx));
            s.notify_assistant(cx);
        })
    });
    v.run_until_parked();
    assert!(
        std::fs::read_to_string(&main)
            .unwrap()
            .starts_with("Owner disk")
    );
    click_chat(&mut v, "send-chat");
    wait_for_chat_peer(
        &mut v,
        &shell,
        "terminal workspace scan published changes",
        |s| !s.assistant.chat.running() && s.session.ai_changes.files.len() == 3,
    );
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert_eq!(s.active().unwrap().view, editor);
        assert_eq!(s.session.tabs.len(), 2);
        let vfs = &s.session.project.as_ref().unwrap().vfs;
        let files = &s.session.ai_changes.files;
        for (path, baseline, current, stats) in [
            (&main, Some(BASELINE), APPLIED, (2, 2)),
            (&chapter, Some("= Nested"), "= Updated", (1, 1)),
            (&added, None, "= Created", (1, 0)),
        ] {
            let change = &files[path];
            assert_eq!(change.baseline.as_deref(), baseline);
            assert_eq!(&*change.current, current);
            assert!(!change.deleted);
            assert_eq!((change.added, change.removed), stats);
            assert_eq!(std::fs::read_to_string(path).unwrap(), current);
            if let Some(tab) = s.session.tabs.iter().find(|t| &t.path == path) {
                assert!(!tab.dirty(cx) && !tab.conflict);
                assert!(!vfs.is_dirty(tab.id) && !vfs.has_conflict(tab.id));
                assert_eq!(vfs.revision(tab.id), Some(tab.saved));
                assert_eq!(tab.view.read(cx).snapshot(), current);
                assert_eq!(
                    tab.view.read(cx).applied_diff_hunks(),
                    change.hunks.as_slice()
                );
            }
        }
        assert_eq!(files[&main].hunks.len(), 2);
        assert_eq!(
            s.assistant.chat.messages[0].text.display().trim_end(),
            "Updated sources"
        );
    });
    for selector in [
        "ai-changes-panel",
        "ai-review-strip",
        "ai-keep-all",
        "ai-revert-all",
        "ai-file-0",
        "ai-file-1",
        "ai-file-2",
        "ai-comment-0",
    ] {
        assert!(v.debug_bounds(selector).is_some(), "{selector}");
    }

    click_chat(&mut v, "ai-comment-0");
    assert!(v.debug_bounds("comment-entry").is_some());
    v.simulate_keystrokes("escape");
    v.run_until_parked();
    assert!(v.debug_bounds("comment-entry").is_none());

    let review_first_hunk = |v: &mut VisualTestContext, action: fn(u64) -> ReviewHunkAction| {
        let id = v.update(|w, cx| {
            editor.update(cx, |e, cx| {
                let id = e.applied_diff_hunks()[0].id;
                assert!(e.review_hunk_action(action(id), w, cx));
                id
            })
        });
        v.run_until_parked();
        id
    };
    review_first_hunk(&mut v, ReviewHunkAction::Comment);
    assert!(v.debug_bounds("comment-entry").is_some());
    v.simulate_keystrokes("o k enter");
    v.run_until_parked();
    assert!(v.debug_bounds("pending-review").is_some());
    v.update(|_, cx| {
        let comments = &shell.read(cx).assistant.review.comments;
        assert_eq!(comments.len(), 1);
        assert_eq!(comments[0].anchor.role, QuoteRole::Diff);
        assert_eq!(comments[0].anchor.comment.as_deref(), Some("ok"));
        assert!(comments[0].anchor.excerpt.contains("\n- OldAlpha\n"));
        assert!(comments[0].anchor.excerpt.contains("\n+ NewAlpha\n"));
    });
    click_chat(&mut v, "submit-review");
    wait_for_chat_peer(
        &mut v,
        &shell,
        "review comment received and completed",
        |s| {
            !s.assistant.chat.running()
                && s.assistant
                    .chat
                    .messages
                    .last()
                    .is_some_and(|m| m.text.display().contains("Read review comment"))
        },
    );
    let input = std::fs::read_to_string(receipt).unwrap();
    for expected in [
        "**Quote** · Diff · #0",
        "**Comment** ok",
        "\n- OldAlpha\n",
        "\n+ NewAlpha\n",
    ] {
        assert!(input.contains(expected), "{expected}: {input}");
    }

    let kept = review_first_hunk(&mut v, ReviewHunkAction::Keep);
    assert!(v.debug_bounds("ai-review-strip").is_some());
    wait_for_chat_peer(&mut v, &shell, "first main hunk kept", |s| {
        !s.ai_review_pending() && s.session.ai_changes.files[&main].hunks.len() == 1
    });
    v.update(|_, cx| {
        let change = &shell.read(cx).session.ai_changes.files[&main];
        assert_eq!(change.hunks.len(), 1);
        assert_eq!(
            editor.read(cx).applied_diff_hunks(),
            change.hunks.as_slice()
        );
        assert_eq!(editor.read(cx).snapshot(), APPLIED);
    });
    v.update(|w, cx| {
        editor.update(cx, |e, cx| {
            assert!(!e.review_hunk_action(ReviewHunkAction::Revert(kept), w, cx));
        })
    });
    review_first_hunk(&mut v, ReviewHunkAction::Revert);
    wait_for_chat_peer(&mut v, &shell, "second main hunk reverted", |s| {
        !s.ai_review_pending() && !s.session.ai_changes.files.contains_key(&main)
    });
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(!s.session.ai_changes.files.contains_key(&main));
        assert!(editor.read(cx).applied_diff_hunks().is_empty());
        assert_eq!(editor.read(cx).snapshot(), PARTIAL);
        assert!(s.session.ai_changes.files.contains_key(&chapter));
    });
    assert!(v.debug_bounds("ai-review-strip").is_none());
    assert!(v.debug_bounds("ai-changes-panel").is_some());
    click_chat(&mut v, "ai-file-0");
    wait_for_chat_peer(&mut v, &shell, "new file opened from review panel", |s| {
        s.active().is_some_and(|tab| tab.path == added)
    });
    v.update(|_, cx| {
        let s = shell.read(cx);
        let tab = s.active().unwrap();
        let change = &s.session.ai_changes.files[&added];
        assert_eq!(tab.view.read(cx).snapshot(), "= Created");
        assert_eq!(
            tab.view.read(cx).applied_diff_hunks(),
            change.hunks.as_slice()
        );
        assert!(!tab.dirty(cx) && !tab.conflict);
    });
    assert!(v.debug_bounds("ai-review-strip").is_some());
    click_chat(&mut v, "ai-revert-all");
    wait_for_chat_peer(&mut v, &shell, "remaining files reverted", |s| {
        s.session.ai_changes.files.is_empty()
            && !added.exists()
            && std::fs::read_to_string(&chapter)
                .as_deref()
                .is_ok_and(|text| text == "= Nested")
    });
    assert_eq!(std::fs::read_to_string(chapter).unwrap(), "= Nested");
    assert!(!added.exists());
    assert_eq!(std::fs::read_to_string(main).unwrap(), PARTIAL);
    assert!(v.debug_bounds("ai-changes-panel").is_none());
    app.quit();
}

#[::core::prelude::v1::test]
fn rejected_comments_and_inline_draft_remain_editable_without_overwriting_newer_work() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hi");
    let comment = Comment {
        id: 42,
        anchor: QuoteAnchor {
            turn_index: 0,
            role: QuoteRole::Diff,
            excerpt: "change".into(),
            comment: Some("why".into()),
        },
    };
    v.update(|_, cx| {
        shell.update(cx, |s, _| {
            s.assistant.open = true;
            s.assistant.review.comments = Arc::new(vec![comment.clone()]);
        })
    });
    for comments_only in [true, false, true] {
        let draft = v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                if !comments_only {
                    s.attach_reference(w, cx);
                    s.assistant
                        .draft
                        .update(cx, |d, cx| d.insert("prompt", w, cx));
                }
                let draft = s.assistant.draft.read(cx).content();
                s.submit_prompt(comments_only, w, cx);
                draft
            })
        });
        v.run_until_parked();
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                let Cmd::SendPrompt { quotes, .. } =
                    s.live.test_commands.as_ref().unwrap().try_recv().unwrap()
                else {
                    panic!()
                };
                assert_eq!(quotes, std::slice::from_ref(&comment.anchor));
                s.consume(Ev::TurnStarted { turn_id: None }, w, cx);
                assert!(s.assistant.review.comments.is_empty());
                s.consume(Ev::Error(AiError::TurnStartFailed), w, cx);
                assert_eq!(s.assistant.draft.read(cx).content(), draft);
                assert_eq!(s.assistant.review.comments.len(), 1);
            })
        });
    }
    v.update(|w, cx| shell.update(cx, |s, cx| s.submit_prompt(false, w, cx)));
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.consume(Ev::TurnStarted { turn_id: None }, w, cx);
            s.assistant
                .draft
                .update(cx, |d, cx| d.insert("newer", w, cx));
            s.consume(Ev::Disconnected(None), w, cx);
            assert_eq!(s.assistant.review.comments[0].anchor, comment.anchor);
            assert_eq!(s.assistant.draft.read(cx).value(), "newer");
            assert!(!s.assistant.chat.running());
            cx.notify()
        })
    });
    v.run_until_parked();
    assert!(v.debug_bounds("pending-review").is_some());
    app.quit()
}

#[::core::prelude::v1::test]
fn quote_keeps_long_first_paragraph_and_offers_full_reply() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hi");
    let paragraph = "e\u{301}".repeat(145);
    let body = format!("{paragraph}\n\nNext");
    start(&mut v, &shell);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.consume(Ev::TextDelta(body.clone()), w, cx);
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
        })
    });
    click_chat(&mut v, "quote-0");
    click_chat(&mut v, "quote-full-0");
    click_chat(&mut v, "send-chat");
    v.update(|_, cx| {
        let rx = shell.read(cx).live.test_commands.as_ref().unwrap();
        let Cmd::SendPrompt { quotes, .. } = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(quotes[0].excerpt, paragraph);
        assert_eq!(quotes[1].excerpt, body);
    });
    app.quit();
}

#[::core::prelude::v1::test]
fn compact_footer_keeps_full_quote_available_and_code_controls_inside_header() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hi");
    let reply = "First\n\n~~~python\nprint(42)\n~~~";
    start(&mut v, &shell);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.settings.english = true;
            s.tr = s.settings.bundle();
            s.settings.assistant_width = Some(260.);
            s.consume(Ev::TextDelta(reply.into()), w, cx);
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
            cx.notify();
        })
    });
    v.run_until_parked();
    let bar = v.debug_bounds("code-actions").unwrap();
    let copy = v.debug_bounds("copy-code").unwrap();
    assert_eq!(bar.size.height, px(28.));
    assert_eq!(copy.size.height, px(20.));
    assert_eq!(bar.center().y, copy.center().y);
    assert!(v.debug_bounds("quote-0").is_some());
    assert!(v.debug_bounds("comment-0").is_some());
    let mut end = None;
    for (name, tip) in [
        ("copy-reply-0", "icon-hint-Copy"),
        ("quote-0", "icon-hint-Quote"),
        ("quote-full-0", "icon-hint-Quote all"),
        ("comment-0", "icon-hint-Add comment"),
    ] {
        let b = v.debug_bounds(name).unwrap();
        assert_eq!(b.size, size(px(24.), px(24.)), "{name}");
        if let Some(x) = end {
            assert_eq!(b.left() - x, px(4.));
        }
        end = Some(b.right());
        v.simulate_mouse_move(b.center(), None, Default::default());
        v.run_until_parked();
        v.executor().advance_clock(Duration::from_millis(1));
        v.run_until_parked();
        assert!(v.debug_bounds(tip).is_some(), "{name} shows {tip}");
    }
    click_chat(&mut v, "quote-full-0");
    v.update(|_, cx| {
        assert_eq!(
            shell
                .read(cx)
                .assistant
                .review
                .quotes
                .values()
                .next()
                .unwrap()
                .excerpt,
            reply
        )
    });
    app.quit();
}

fn compose_with_comment(s: &mut Workbench, w: &mut Window, cx: &mut Cx) {
    s.assistant.open = true;
    s.settings.assistant_width = Some(520.);
    s.assistant
        .draft
        .update(cx, |d, cx| d.set_value("Continue", w, cx));
    s.assistant.review.comments = Arc::new(vec![Comment {
        id: 1,
        anchor: QuoteAnchor {
            turn_index: 0,
            role: QuoteRole::Assistant,
            excerpt: "Prior response".into(),
            comment: Some("Clarify".into()),
        },
    }]);
    cx.notify();
}

fn assert_pending(s: &Workbench, cx: &App) {
    assert!(s.assistant.draft.read(cx).value().is_empty());
    assert!(s.assistant.review.comments.is_empty());
    let chat = &s.assistant.chat;
    assert_eq!(chat.messages.len(), 1);
    assert_eq!(chat.messages[0].prompt.plain.as_ref(), "Continue");
    assert_eq!(
        chat.messages[0].quotes[0].comment.as_deref(),
        Some("Clarify")
    );
}

fn assert_unsent(s: &Workbench, cx: &App) {
    assert_eq!(s.assistant.draft.read(cx).value(), "Continue");
    assert_eq!(s.assistant.review.comments.len(), 1);
    assert_eq!(
        s.assistant.review.comments[0].anchor.comment.as_deref(),
        Some("Clarify")
    );
}

#[::core::prelude::v1::test]
fn rejected_switch_restores_the_prior_session_and_allows_sending() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hi");
    for switch in [
        Cmd::NewSession,
        Cmd::ResumeSession {
            session_id: "missing".into(),
        },
    ] {
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                compose_with_comment(s, w, cx);
                let generation = s.live.generation;
                s.switch_session(switch.clone(), cx);
                assert_eq!(
                    s.live.test_commands.as_ref().unwrap().try_recv().unwrap(),
                    switch
                );
                s.consume(
                    Ev::CommandError {
                        option_id: None,
                        message: AiError::RequestFailed,
                    },
                    w,
                    cx,
                );
                assert!(s.live.switching && !s.can_send_or_stop(cx));
                s.consume(Ev::SessionSwitchFailed(AiError::SwitchFailed), w, cx);
                assert!(s.live.connected() && !s.live.switching && s.can_send_or_stop(cx));
                assert_eq!(s.live.snapshot.id, "session");
                assert_eq!(s.live.generation, generation);
                let expected = ai_text::error(&s.tr, AiError::SwitchFailed);
                assert_eq!(s.live.error.as_deref(), Some(expected.as_ref()));
                assert_unsent(s, cx);
            })
        });
        v.run_until_parked();
        assert!(v.debug_bounds("assistant-session-notice").is_some());
        click_chat(&mut v, "send-chat");
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                let cmd = s.live.test_commands.as_ref().unwrap().try_recv().unwrap();
                let Cmd::SendPrompt { prompt, quotes, .. } = cmd else {
                    panic!("Expected follow-up prompt");
                };
                assert_eq!(prompt, "Continue");
                assert_eq!(quotes.len(), 1);
                s.consume(Ev::TurnStarted { turn_id: None }, w, cx);
                s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
                assert!(!s.assistant.chat.running());
            })
        });
    }
    app.quit();
}

#[::core::prelude::v1::test]
fn resumed_history_renders_settled_turns_and_preserves_richer_parked_state() {
    const FIRST: &str = "**Restored overview**\n\n$$x^2$$";
    const SECOND: &str = "## Restored answer\n\nSee the `main.typ` source.";
    const REASONING: &str = "Checked the workspace";
    let _lane = WORKFLOW.lock();
    let (dir, app, mut v, shell) = project_window("Hi");
    let image = dir.0.join("diagram.png");
    ::image::RgbaImage::from_pixel(4, 4, ::image::Rgba([10, 20, 30, 255]))
        .save(&image)
        .unwrap();
    let tool = HistoryToolCall {
        call_id: Some("call-1".into()),
        name: "Review source".into(),
        detail: "read main.typ".into(),
        status: Some("completed".into()),
        input: Some("main.typ".into()),
        output: Some("Hi".into()),
        exit_code: Some(0),
        kind: ToolKind::Read,
        cwd: Some(dir.0.to_string_lossy().into_owned()),
        locations: vec![ToolLocation {
            path: "main.typ".into(),
            line: Some(1),
        }],
        diff: Some("@@ -1 +1 @@\n-Old\n+Hi\n".into()),
    };
    let plan = vec![
        PlanStep {
            content: "Read source".into(),
            status: PlanStepStatus::Completed,
        },
        PlanStep {
            content: "Explain the result".into(),
            status: PlanStepStatus::Pending,
        },
    ];
    let history: Vec<_> = [("", FIRST), ("Explain the result", SECOND)]
        .into_iter()
        .map(|(prompt, prose)| HistoryTurn {
            prompt: prompt.into(),
            segments: vec![
                HistorySegment::Thinking(REASONING.into()),
                HistorySegment::Tool(Box::new(tool.clone())),
                HistorySegment::Plan(plan.clone()),
                HistorySegment::Text(prose.into()),
            ],
        })
        .collect();
    let update_connection = |id: &str| Ev::Connected {
        session_id: id.into(),
        agent_name: "test".into(),
        capabilities: SessionCapabilities {
            supports_resume_session: true,
            supports_images: true,
            ..Default::default()
        },
    };
    let resumed = Cmd::ResumeSession {
        session_id: "restored".into(),
    };
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.settings.assistant_width = Some(520.);
            s.switch_session(resumed.clone(), cx);
            assert!(s.live.switching);
            assert_eq!(
                s.live.test_commands.as_ref().unwrap().try_recv().unwrap(),
                resumed
            );
            s.consume(update_connection("restored"), w, cx);
            s.consume(Ev::HistoryLoaded(history.clone()), w, cx);
            cx.notify();
        });
    });
    v.run_until_parked();
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(s.live.connected() && !s.live.switching);
        assert_eq!(s.live.snapshot.id, "restored");
        let chat = &s.assistant.chat;
        assert!(!chat.running());
        assert_eq!(chat.messages.len(), 2);
        assert_eq!(chat.scroll.item_count(), 2);
        assert!(chat.scroll.is_following_tail());
        for ((message, turn), prose) in chat.messages.iter().zip(&history).zip([FIRST, SECOND]) {
            assert_eq!(message.prompt.plain.as_ref(), turn.prompt);
            assert!(message.started.is_none() && message.completed.is_some());
            assert!(message.error.is_none() && message.requests.is_empty());
            assert!(message.text.tail.is_empty() && message.open_work.is_empty());
            assert_eq!(message.text.frozen.as_ref(), prose);
            let [
                TurnSegment::Reasoning {
                    text,
                    completed_at: Some(_),
                    ..
                },
                TurnSegment::ToolCall(step),
                TurnSegment::Plan(steps),
                TurnSegment::Prose(block),
            ] = message.segments.as_slice()
            else {
                panic!("expected settled reasoning, tool, plan, and prose in transcript order");
            };
            assert_eq!(text.frozen.as_ref(), REASONING);
            assert!(text.tail.is_empty());
            assert_eq!(*steps, plan);
            assert_eq!(block.frozen.as_ref(), prose);
            assert!(block.tail.is_empty());
            assert_eq!(step.call_id, tool.call_id);
            assert_eq!(step.name.as_ref(), tool.name);
            assert_eq!(step.detail.as_ref(), tool.detail);
            assert_eq!(step.status.as_deref(), tool.status.as_deref());
            assert_eq!(step.input.as_deref(), tool.input.as_deref());
            assert_eq!(step.output.as_deref(), tool.output.as_deref());
            assert_eq!(step.exit_code, tool.exit_code);
            assert_eq!(step.kind, tool.kind);
            assert_eq!(step.cwd.as_deref(), tool.cwd.as_deref());
            assert_eq!(step.locations, tool.locations);
            assert_eq!(step.diff.as_deref(), tool.diff.as_deref());
            assert!(step.done && !step.expanded);
            assert_eq!(step.completed_at, Some(step.started_at));
        }
    });
    let viewport = v.debug_bounds("assistant-thread").unwrap();
    for selector in [
        "assistant-prose-0",
        "assistant-prose-1",
        "worked-0-0",
        "worked-1-0",
        "plan-0-2",
        "plan-1-2",
        "math-viewport-0",
        "vector-formula-0",
        "user-bubble-1",
    ] {
        let bounds = v
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector}"));
        assert!(bounds.size.height > px(0.), "{selector}");
        assert!(viewport.top() <= bounds.center().y && bounds.center().y < viewport.bottom());
    }
    for selector in ["user-bubble-0", "tool-header-0-1", "thinking-0-0"] {
        assert!(v.debug_bounds(selector).is_none(), "{selector}");
    }
    click_chat(&mut v, "worked-0-0");
    click_chat(&mut v, "tool-header-0-1");
    assert!(v.debug_bounds("tool-details-0-1").is_some());
    click_chat(&mut v, "worked-0-0");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.draft.update(cx, |d, cx| {
                d.set_value("Continue with the restored result", w, cx)
            });
            s.attach_chat_images(vec![image], w, cx);
        });
    });
    wait_for_chat_peer(&mut v, &shell, "draft image decoded", |s| {
        s.assistant.chat.images.draft.len() == 1
    });
    click_chat(&mut v, "quote-full-1");
    let (draft, quotes, photo) = v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let draft = s.assistant.draft.read(cx).content();
            let quotes = s.assistant.review.quotes.clone();
            let photo = s.assistant.chat.images.draft[0].attachment().clone();
            assert_eq!(quotes.len(), 1);
            assert_eq!(quotes.values().next().unwrap().excerpt, SECOND);
            s.switch_session(Cmd::NewSession, cx);
            assert_eq!(
                s.live.test_commands.as_ref().unwrap().try_recv().unwrap(),
                Cmd::NewSession
            );
            s.consume(update_connection("other"), w, cx);
            assert!(s.assistant.chat.messages.is_empty());
            assert!(s.assistant.draft.read(cx).value().is_empty());
            assert!(s.assistant.review.quotes.is_empty());
            assert!(s.assistant.chat.images.draft.is_empty());
            (draft, quotes, photo)
        })
    });
    let lean_history: Vec<_> = history
        .iter()
        .map(|turn| HistoryTurn {
            prompt: turn.prompt.clone(),
            segments: vec![HistorySegment::Text("Shorter peer snapshot".into())],
        })
        .collect();
    let expected_prompt = v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.switch_session(resumed.clone(), cx);
            assert_eq!(
                s.live.test_commands.as_ref().unwrap().try_recv().unwrap(),
                resumed
            );
            s.consume(update_connection("restored"), w, cx);
            s.consume(Ev::HistoryLoaded(lean_history.clone()), w, cx);
            assert_eq!(s.assistant.draft.read(cx).content(), draft);
            assert_eq!(s.assistant.review.quotes, quotes);
            assert_eq!(s.assistant.chat.images.draft.len(), 1);
            assert_eq!(s.assistant.chat.images.draft[0].attachment(), &photo);
            assert_eq!(s.assistant.chat.messages.len(), 2);
            assert_eq!(s.assistant.chat.messages[0].text.frozen.as_ref(), FIRST);
            assert_eq!(s.assistant.chat.messages[1].text.frozen.as_ref(), SECOND);
            assert!(tool_at(&s.assistant.chat.messages[0], 1).expanded);
            let prompt = s.assistant.draft.read(cx).value().to_string();
            assert!(prompt.contains("Continue with the restored result"));
            prompt
        })
    });
    let continuation = "\n\nFollow-up detail.".repeat(36) + "\n\nFollow-up complete.";
    click_chat(&mut v, "send-chat");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let before = s.assistant_signal();
            let command = s.live.test_commands.as_ref().unwrap().try_recv().unwrap();
            let Cmd::SendPrompt {
                prompt,
                quotes,
                images,
                prior_context,
                ..
            } = command
            else {
                panic!("expected the resumed connection to receive a follow-up");
            };
            assert_eq!(prompt, expected_prompt);
            assert_eq!(quotes.len(), 1);
            assert_eq!(quotes[0].excerpt, SECOND);
            assert_eq!(images, [photo]);
            assert!(prior_context.is_none());
            s.consume(
                Ev::TurnStarted {
                    turn_id: Some("follow-up".into()),
                },
                w,
                cx,
            );
            s.consume(Ev::TextDelta("Live partial.".into()), w, cx);
            let mut late_history = lean_history;
            late_history.extend(history);
            s.consume(Ev::HistoryLoaded(late_history), w, cx);
            let chat = &s.assistant.chat;
            assert!(chat.streaming());
            assert_eq!(chat.messages.len(), 3);
            assert_eq!(chat.messages[2].text.display().as_ref(), "Live partial.");
            s.consume(Ev::TextDelta(continuation.clone()), w, cx);
            s.consume(
                Ev::TurnCompleted {
                    session_id: Some("restored".into()),
                },
                w,
                cx,
            );
            s.notify_chat_change(before, cx);
        });
    });
    v.run_until_parked();
    v.update(|_, cx| {
        let s = shell.read(cx);
        let chat = &s.assistant.chat;
        assert_eq!(s.live.snapshot.id, "restored");
        assert!(!chat.running());
        assert_eq!(chat.scroll.item_count(), 3);
        assert!(chat.scroll.max_offset_for_scrollbar().y > px(0.));
        assert!(chat.scroll.is_following_tail());
        assert_eq!(chat.scroll.is_scrolled_to_end(), Some(true));
        assert_eq!(chat.messages.len(), 3);
        assert!(chat.messages[2].completed.is_some());
        assert_eq!(
            chat.messages[2].text.frozen.as_ref(),
            format!("Live partial.{continuation}")
        );
    });
    let viewport = v.debug_bounds("assistant-thread").unwrap();
    let footer = v.debug_bounds("copy-reply-2").unwrap();
    assert!(viewport.top() <= footer.top() && footer.bottom() <= viewport.bottom());
    app.quit();
}

#[::core::prelude::v1::test]
fn racing_first_delta_does_not_accept_or_resubmit_a_cancelled_prompt() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hi");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            compose_with_comment(s, w, cx);
            s.submit_prompt(false, w, cx);
        })
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.live.snapshot.caps.supports_cancel = false;
            assert!(!s.can_send_or_stop(cx));
            s.stop_turn(cx);
            s.live.snapshot.caps.supports_cancel = true;
            s.stop_turn(cx);
            s.consume(Ev::TurnStarted { turn_id: None }, w, cx);
            s.consume(Ev::TextDelta("late".into()), w, cx);
            assert!(s.assistant.chat.cancelling());
            assert!(!s.can_send_or_stop(cx));
            assert_pending(s, cx);
            s.stop_turn(cx);
            s.consume(Ev::TurnCancelled, w, cx);
            s.stop_turn(cx);
            assert_unsent(s, cx);
            assert!(s.assistant.chat.messages.is_empty());
            assert!(!s.assistant.chat.running());
            let rx = s.live.test_commands.as_ref().unwrap();
            assert!(matches!(rx.try_recv(), Ok(Cmd::SendPrompt { .. })));
            assert_eq!(rx.try_recv().unwrap(), Cmd::CancelTurn);
            assert!(rx.try_recv().is_err());
        })
    });
    app.quit();
}

fn compile_chat_peer(root: &Path, script: &str) -> PathBuf {
    let src = root.join("peer.rs");
    let exe = root.join(format!("peer{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&src, script).unwrap();
    assert!(
        std::process::Command::new("rustc")
            .arg("--edition=2024")
            .arg(src)
            .arg("-o")
            .arg(&exe)
            .status()
            .unwrap()
            .success()
    );
    exe
}

fn wait_for_chat_peer(
    v: &mut VisualTestContext,
    shell: &Entity<Workbench>,
    phase: &str,
    ready: impl Fn(&Workbench) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        v.run_until_parked();
        if v.update(|_, cx| ready(shell.read(cx))) {
            return;
        }
        assert!(Instant::now() < deadline, "Chat peer timed out: {phase}");
        std::thread::yield_now();
    }
}

// Exercise the actual ACP wire. Withhold the first response until a cancel
// arrives, then gate its acknowledgement so the test can click Stop twice.
fn silent_peer(root: &Path) -> LiveSession {
    let exe = compile_chat_peer(
        root,
        r##"
use std::{fs, io::{self, BufRead, Write}, path::Path, time::Duration};
fn main() -> io::Result<()> {
    let mut trace = fs::File::create("trace")?;
    for line in io::stdin().lock().lines() {
        let line = line?;
        writeln!(trace, "{line}")?;
        let reply = if line.contains("initialize") {
            r#"{"id":1,"result":{"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"list":{}}}}}"#
        } else if line.contains("session/new") {
            r#"{"id":2,"result":{"sessionId":"silent"}}"#
        } else if line.contains("session/prompt") {
            fs::write("waiting", [])?;
            continue;
        } else if line.contains("session/cancel") {
            fs::write("cancelled", [])?;
            while !Path::new("ack").exists() {
                std::thread::sleep(Duration::from_millis(2));
            }
            r#"{"id":3,"result":{"stopReason":"cancelled"}}"#
        } else if line.contains("session/list") {
            r#"{"id":4,"result":{"sessions":[]}}"#
        } else {
            panic!("unexpected frame");
        };
        println!("{reply}");
    }
    Ok(())
}
"##,
    );
    let registry = HarnessRegistry::with_builtins();
    let mut profile = registry.new_custom_profile("silent".into(), "Silent".into());
    profile.enabled = true;
    profile.protocol = ProtocolKind::Acp;
    profile.executable_path = Some(exe);
    registry.open_session(&profile, root.to_owned()).unwrap()
}

#[::core::prelude::v1::test]
fn stop_reaches_a_silent_acp_peer_once_before_acceptance() {
    let peer_dir = super::super::tests::Temp::new();
    let peer = silent_peer(&peer_dir.0);
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hi");
    v.update(|w, cx| shell.update(cx, |s, cx| s.attach_transport(peer, w, cx)));
    wait_for_chat_peer(&mut v, &shell, "ACP connected", |s| {
        s.live.snapshot.id == "silent"
    });
    v.update(|w, cx| shell.update(cx, |s, cx| compose_with_comment(s, w, cx)));
    click_chat(&mut v, "send-chat");
    let bubble = v.debug_bounds("user-bubble-0").unwrap();
    let strip = v.debug_bounds("assistant-busy").unwrap();
    assert_eq!(
        strip.left(),
        v.debug_bounds("assistant-thread").unwrap().left()
    );
    assert!(
        strip.top() >= bubble.bottom()
            && strip.bottom() <= v.debug_bounds("assistant-composer").unwrap().top()
    );
    assert!(v.debug_bounds("sent-quote-0-0").is_some());
    wait_for_chat_peer(&mut v, &shell, "ACP prompt received", |_| {
        peer_dir.0.join("waiting").exists()
    });
    v.executor().advance_clock(Duration::from_millis(240));
    v.update(|w, cx| {
        w.simulate_next_frame(cx);
        let s = shell.read(cx);
        assert!(matches!(s.assistant.chat.turn, Turn::Awaiting(_)));
        assert!(s.can_send_or_stop(cx));
        assert_pending(s, cx);
    });
    click_chat(&mut v, "send-chat");
    wait_for_chat_peer(&mut v, &shell, "ACP cancel received", |_| {
        peer_dir.0.join("cancelled").exists()
    });
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(s.assistant.chat.cancelling() && !s.can_send_or_stop(cx));
        assert_pending(s, cx);
    });
    click_chat(&mut v, "send-chat");
    std::fs::write(peer_dir.0.join("ack"), []).unwrap();
    wait_for_chat_peer(&mut v, &shell, "ACP turn cancelled", |s| {
        !s.assistant.chat.running()
    });
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            assert_unsent(s, cx);
            assert!(s.assistant.chat.messages.is_empty() && s.can_send_or_stop(cx));
            assert!(s.live.send(Cmd::ListSessions, &s.tr));
        })
    });
    wait_for_chat_peer(&mut v, &shell, "ACP session listed", |s| {
        s.live.snapshot.history.is_some()
    });
    // Wait for process teardown before dropping the temporary executable on Windows.
    v.update(|_, cx| shell.update(cx, |s, _| assert!(s.live.send(Cmd::Shutdown, &s.tr))));
    wait_for_chat_peer(&mut v, &shell, "ACP disconnected", |s| !s.live.connected());
    let frames = std::fs::read_to_string(peer_dir.0.join("trace")).unwrap();
    let methods = frames
        .lines()
        .map(|line| {
            serde_json::from_str::<serde_json::Value>(line).unwrap()["method"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect::<Vec<_>>();
    assert_eq!(
        methods,
        [
            "initialize",
            "session/new",
            "session/prompt",
            "session/cancel",
            "session/list"
        ]
    );
    app.quit();
}

#[::core::prelude::v1::test]
fn rejected_interrupt_restores_streaming_and_pending_requests() {
    use serde_json::{Value, json};
    use std::fs;
    use typeditor_ai::adapters::CodexHarness;

    let peer_dir = super::super::tests::Temp::new();
    let root = &peer_dir.0;
    fs::write(
        root.join("steps"),
        r#"
>initialize
{"id":1,"result":{}}
>initialized
>model/list
>skills/list
>thread/start
>configRequirements/read
{"id":2,"result":{"data":[]}}
{"id":3,"result":{"data":[]}}
{"id":5,"result":{"requirements":{"allowedSandboxModes":[]}}}
{"id":4,"result":{"thread":{"id":"thread"}}}
>turn/start
{"id":6,"result":{"turn":{"id":"current"}}}
{"method":"item/agentMessage/delta","params":{"threadId":"thread","turnId":"current","delta":"Before"}}
{"id":"approval","method":"item/commandExecution/requestApproval","params":{"threadId":"thread","turnId":"current","command":"check"}}
{"id":"ask","method":"item/tool/requestUserInput","params":{"threadId":"thread","turnId":"current","questions":[{"id":"title","question":"Title?","isOther":true,"options":[{"label":"Book"}]}]}}
>turn/interrupt
>thread/list
{"id":7,"error":{"code":-32603,"message":"interrupt failed"}}
{"id":8,"result":{"data":[]}}
{"method":"item/agentMessage/delta","params":{"threadId":"thread","turnId":"current","delta":" and after"}}
{"method":"item/reasoning/summaryTextDelta","params":{"threadId":"thread","turnId":"current","itemId":"r","summaryIndex":0,"delta":"Resumed thinking"}}
>
>
{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"current","status":"completed"}}}
>turn/start
{"id":9,"result":{"turn":{"id":"next"}}}
{"method":"item/agentMessage/delta","params":{"threadId":"thread","turnId":"next","delta":"Next response"}}
{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"next","status":"completed"}}}
"#,
    )
    .unwrap();
    // A leading > consumes one client frame. A named method must match before
    // the script advances, so thread/list can release the interrupt reply.
    let exe = compile_chat_peer(
        root,
        r#"
use std::{fs::File, io::{self, BufRead, Write}};
fn main() -> io::Result<()> {
    let mut trace = File::create("trace")?;
    let mut input = io::stdin().lock().lines();
    for step in include_str!("steps").lines().filter(|line| !line.is_empty()) {
        if let Some(method) = step.strip_prefix('>') {
            let frame = input.next().expect("expected client frame")?;
            assert!(method.is_empty() || frame.contains(&format!("\"method\":\"{method}\"")));
            writeln!(trace, "{frame}")?;
        } else {
            println!("{step}");
        }
    }
    assert!(input.next().is_none());
    Ok(())
}
"#,
    );
    let mut profile = CodexHarness.default_profile();
    profile.executable_path = Some(exe);
    let peer = CodexHarness
        .open_session(&profile, root.to_owned())
        .unwrap();
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hi");
    let send_prompt = |v: &mut VisualTestContext, prompt: &str| {
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.assistant
                    .draft
                    .update(cx, |d, cx| d.set_value(prompt, w, cx));
                s.notify_assistant(cx);
            })
        });
        click_chat(v, "send-chat");
    };
    let send_control = |v: &mut VisualTestContext, command: Cmd| {
        v.update(|_, cx| shell.update(cx, |s, _| assert!(s.live.send(command, &s.tr))));
    };
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.settings.assistant_width = Some(520.);
            s.attach_transport(peer, w, cx);
            cx.notify();
        })
    });
    wait_for_chat_peer(&mut v, &shell, "Codex connected", |s| {
        s.live.connected() && s.live.snapshot.id == "thread"
    });
    let pid = v.update(|_, cx| shell.read(cx).live.pid().unwrap());

    send_prompt(&mut v, "Check the input");
    wait_for_chat_peer(&mut v, &shell, "Codex approval and question", |s| {
        s.assistant.chat.waiting() && s.assistant.chat.messages[0].requests.len() == 2
    });
    let approval = "request-0-0-0";
    let option = "request-0-1-0";
    let submit = "request-0-1-submit";
    let assert_open = |s: &Workbench| {
        let requests = &s.assistant.chat.messages[0].requests;
        assert_eq!(requests.len(), 2);
        assert!(requests.iter().all(cards::Request::open));
        assert!(requests[1].has_custom());
    };
    // Give Confirm an answer it could send if it were enabled during Stop.
    click_chat(&mut v, option);
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(s.can_send_or_stop(cx) && s.assistant.chat.waiting());
        assert_open(s);
    });
    click_chat(&mut v, "send-chat");
    for selector in ["send-chat", approval, submit] {
        click_chat(&mut v, selector);
    }
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(s.assistant.chat.cancelling());
        assert!(!s.can_send_or_stop(cx) && !s.assistant.chat.waiting());
        assert_open(s);
    });

    send_control(&mut v, Cmd::ListSessions);
    wait_for_chat_peer(&mut v, &shell, "Codex streaming resumed", |s| {
        let message = &s.assistant.chat.messages[0];
        s.assistant.chat.streaming()
            && message.text.display() == "Before and after"
            && message.segments.iter().any(|segment| matches!(
                segment, TurnSegment::Reasoning { text, .. } if text.display() == "Resumed thinking"
            ))
    });
    v.update(|_, cx| {
        let s = shell.read(cx);
        assert!(s.can_send_or_stop(cx) && s.assistant.chat.waiting());
        assert_open(s);
    });
    click_chat(&mut v, approval);
    v.update(|_, cx| {
        let chat = &shell.read(cx).assistant.chat;
        assert!(chat.waiting());
        assert!(!chat.messages[0].requests[0].open() && chat.messages[0].requests[1].open());
    });
    click_chat(&mut v, submit);
    wait_for_chat_peer(&mut v, &shell, "Codex first turn completed", |s| {
        !s.assistant.chat.running()
    });
    v.update(|_, cx| {
        let s = shell.read(cx);
        let message = &s.assistant.chat.messages[0];
        assert!(message.error.is_none());
        assert!(message.requests.iter().all(|request| !request.open()));
        assert_eq!(s.live.pid(), Some(pid));
    });

    send_prompt(&mut v, "Check again");
    wait_for_chat_peer(&mut v, &shell, "Codex next turn completed", |s| {
        !s.assistant.chat.running() && s.assistant.chat.messages.len() == 2
    });
    v.update(|_, cx| {
        let s = shell.read(cx);
        let message = &s.assistant.chat.messages[1];
        assert_eq!(message.text.display(), "Next response");
        assert!(message.error.is_none());
        assert_eq!(s.live.snapshot.id, "thread");
        assert_eq!(s.live.pid(), Some(pid));
    });

    send_control(&mut v, Cmd::Shutdown);
    wait_for_chat_peer(&mut v, &shell, "Codex disconnected", |s| {
        !s.live.connected() && s.live.pid().is_none()
    });
    let trace = fs::read_to_string(root.join("trace")).unwrap();
    let frames = trace
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect::<Vec<Value>>();
    assert_eq!(frames.len(), 12);
    assert_eq!(
        frames[7]["params"],
        json!({"threadId":"thread","turnId":"current"})
    );
    assert_eq!(
        frames[9],
        json!({"id":"approval","result":{"decision":"accept"}})
    );
    assert_eq!(
        frames[10],
        json!({"id":"ask","result":{"answers":{"title":{"answers":["Book"]}}}})
    );
    for (frame, prompt) in [(6, "Check the input"), (11, "Check again")] {
        assert_eq!(frames[frame]["params"]["threadId"], "thread");
        assert_eq!(frames[frame]["params"]["input"][0]["text"], prompt);
    }
    app.quit();
}

#[::core::prelude::v1::test]
fn implicit_selection_is_send_only_and_deduplicated() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Private\nOther");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            assert!(s.settings.implicit_selection());
            s.editor()
                .unwrap()
                .update(cx, |e, cx| e.select_range(0..7, w, cx));
            s.assistant.draft.update(cx, |d, cx| {
                d.focus(w, cx);
                d.insert("Ask", w, cx)
            });
            cx.notify();
        })
    });
    v.run_until_parked();
    assert!(v.debug_bounds("inline-reference-0").is_none());
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert!(s.assistant.draft.read(cx).tokens().is_empty());
            s.submit_prompt(false, w, cx);
        })
    });
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let Cmd::SendPrompt {
                prompt, contexts, ..
            } = s.live.test_commands.as_ref().unwrap().try_recv().unwrap()
            else {
                panic!()
            };
            assert_eq!(prompt, "Ask");
            assert_eq!(contexts.len(), 1);
            assert_eq!(contexts[0].content, "Private");
            s.consume(Ev::Error(AiError::TurnFailed), w, cx);
            assert_eq!(s.assistant.draft.read(cx).value(), "Ask");
            assert!(s.assistant.chat.messages.is_empty());
            s.add_to_chat(w, cx);
            assert_eq!(s.assistant.draft.read(cx).tokens().len(), 1);
            assert_eq!(s.chat_request(false, cx).unwrap().contexts.len(), 1);
        })
    });
    app.quit();
}

#[::core::prelude::v1::test]
fn display_math_preserves_the_left_edge_and_centers_short_expressions() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hi");
    start(&mut v, &shell);
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let wide = "x+".repeat(44);
            let body = format!("$$x^2$$\n\n$$ {wide}x $$\n\n$$typst: frac({wide}$$");
            s.consume(Ev::TextDelta(body), w, cx);
            s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
            cx.notify();
        })
    });
    v.run_until_parked();
    let viewport = v.debug_bounds("math-viewport-0").unwrap();
    let short = v.debug_bounds("math-content-0").unwrap();
    assert!(
        short.size.width < viewport.size.width
            && (short.center().x - viewport.center().x).abs() <= px(1.),
        "{short:?} {viewport:?}"
    );
    assert!(v.debug_bounds("vector-formula-1").is_some());
    assert!(v.debug_bounds("vector-formula-2").is_none());
    for (view, content) in [
        ("math-viewport-1", "math-content-1"),
        ("math-viewport-2", "math-content-2"),
    ] {
        let view = v.debug_bounds(view).unwrap();
        let content = v.debug_bounds(content).unwrap();
        assert_eq!(content.left(), view.left());
        assert!(content.size.width > view.size.width, "{content:?} {view:?}");
    }
    app.quit();
}

#[::core::prelude::v1::test]
fn composer_effort_menu_has_a_noninteractive_heading_and_choice_descriptions() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hi");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.settings.assistant_width = Some(540.);
            let choices = [
                ("medium", "Default", None),
                ("high", "High", None),
                ("custom", "Other", Some("Harness-provided description")),
                ("auto", "自动", Some("  ")),
            ]
            .into_iter()
            .map(|(value, name, description)| ConfigChoice {
                label: ChoiceLabel::Peer(name.into()),
                value: value.into(),
                group: None,
                description: description.map(String::from),
            })
            .collect();
            s.consume(
                Ev::ConfigOptionsUpdated(vec![
                    ConfigOption {
                        name: ConfigName::Peer("Reasoning".into()),
                        id: "effort".into(),
                        category: ConfigCategory::ThoughtLevel,
                        choices,
                        current_value: "medium".into(),
                    },
                    ConfigOption {
                        name: ConfigName::Mode,
                        id: "mode".into(),
                        category: ConfigCategory::Mode,
                        choices: vec![ConfigChoice {
                            label: ChoiceLabel::Peer("Default".into()),
                            value: "allow_all".into(),
                            group: None,
                            description: None,
                        }],
                        current_value: "allow_all".into(),
                    },
                ]),
                w,
                cx,
            );
            cx.notify();
        })
    });
    v.run_until_parked();
    assert!(v.debug_bounds("assistant-mode").is_none());
    click_chat(&mut v, "assistant-effort");
    let heading = v.debug_bounds("menu-heading-0").unwrap();
    let label = v.debug_bounds("menu-heading-label-0").unwrap();
    assert_eq!(label.left(), heading.left() + px(8.));
    assert_eq!(
        label.left(),
        v.debug_bounds("menu-option-label-1").unwrap().left()
    );
    assert!(v.debug_bounds("menu-row-0").is_none());
    assert!(v.debug_bounds("menu-description-1").is_none());
    assert!(v.debug_bounds("menu-description-2").is_none());
    assert!(v.debug_bounds("menu-description-3").is_some());
    assert!(v.debug_bounds("menu-description-4").is_none());
    click_chat(&mut v, "menu-row-2");
    v.update(|_, cx| {
        let rx = shell.read(cx).live.test_commands.as_ref().unwrap();
        assert_eq!(
            rx.try_recv().unwrap(),
            Cmd::SetConfigOption {
                option_id: "effort".into(),
                value: "high".into()
            }
        );
    });
    app.quit();
}

#[::core::prelude::v1::test]
fn old_tool_bodies_are_released_and_deleted_composer_tokens_drop_payloads() {
    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hi");
    for _ in 0..5 {
        start(&mut v, &shell);
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.consume(
                    Ev::ToolActivity {
                        call_id: Some("tool".into()),
                        name: "shell".into(),
                        detail: "界".repeat(200),
                        input: Some("in".repeat(2048)),
                        output: Some("out".repeat(2048)),
                        status: None,
                        done: true,
                        exit_code: Some(0),
                        kind: ToolKind::Execute,
                        cwd: None,
                        locations: Vec::new(),
                        diff: None,
                    },
                    w,
                    cx,
                );
                s.consume(Ev::TextDelta("Answer".into()), w, cx);
                s.consume(Ev::TurnCompleted { session_id: None }, w, cx);
            })
        });
        v.run_until_parked();
    }
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let messages = &s.assistant.chat.messages;
            assert!(!tool_at(&messages[0], 0).has_details());
            assert!(tool_at(&messages[1], 0).has_details());
            assert_eq!(messages[0].text.display(), "Answer");
            s.attach_reference(w, cx);
        })
    });
    v.run_until_parked();
    click_chat(&mut v, "quote-full-4");
    v.update(|_, cx| {
        let a = &shell.read(cx).assistant;
        assert_eq!(a.references.len(), 1);
        assert_eq!(a.review.quotes.len(), 1);
    });
    v.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a backspace"
    } else {
        "ctrl-a backspace"
    });
    v.run_until_parked();
    v.update(|_, cx| {
        let a = &shell.read(cx).assistant;
        assert!(a.draft.read(cx).value().is_empty());
        assert!(a.references.is_empty() && a.review.quotes.is_empty());
    });
    app.quit();
}
