use super::*;
use typeditor_ai::{CommandKind, SessionCommand, SlashCommand};

const LOCAL_COMMANDS: [(&str, K); 3] = [
    ("compact", K::AiCompactContext),
    ("new", K::AiStartFresh),
    ("clear", K::AiStartFresh),
];

fn local_command(text: &str) -> Option<&str> {
    let name = text.trim().strip_prefix('/')?;
    LOCAL_COMMANDS
        .iter()
        .any(|(key, _)| *key == name)
        .then_some(name)
}

fn invocation(command: &SlashCommand) -> String {
    let prefix = command.trigger;
    format!("{prefix}{}", command.name.trim_start_matches(prefix))
}

#[derive(Clone)]
pub(in crate::shell) struct SlashMenu {
    range: std::ops::Range<usize>,
    rows: Vec<SlashCommand>,
    selected: usize,
    scroll: ScrollHandle,
}

impl Workbench {
    pub(in crate::shell) fn chat_busy(&self) -> bool {
        !self.assistant.chat.waiting()
            && (self.live.connecting || self.settings.detecting() || self.assistant.chat.running())
    }

    fn supports_local_compaction(&self) -> bool {
        use typeditor_ai::ProtocolKind::{Acp, AppServerJsonl};
        self.settings
            .current_profile()
            .is_some_and(|p| matches!(p.protocol, Acp | AppServerJsonl))
    }

    pub(in crate::shell) fn handle_local_slash(&mut self, w: &mut Window, cx: &mut Cx) -> bool {
        let draft = self.assistant.draft.read(cx);
        let value = draft.value();
        let Some(name) = local_command(&value) else {
            return false;
        };
        let compact = name == "compact";
        let reason = if draft.is_composing()
            || self.live.switching
            || self.live.compacting
            || self.assistant.chat.running()
            || self.assistant.chat.images.loading()
            || self.assistant.chat.has_pending_followups()
        {
            Some(K::AiSwitchBusy)
        } else if !draft.tokens().is_empty()
            || !self.assistant.chat.images.draft.is_empty()
            || !self.assistant.review.comments.is_empty()
        {
            Some(K::AiSlashHasAttachments)
        } else if !self.live.connected() || self.assistant.origin.is_none() {
            Some(K::AiNotReady)
        } else if compact && !self.supports_local_compaction() {
            Some(K::AiUnsupportedCommand)
        } else {
            None
        };
        if let Some(reason) = reason {
            self.live.error = Some(self.t(reason));
        } else {
            let accepted = if compact {
                self.live.send(SessionCommand::CompactSession, &self.tr)
            } else {
                self.new_chat(w, cx);
                self.live.switching
            };
            if accepted {
                self.assistant
                    .draft
                    .update(cx, |d, cx| d.set_value("", w, cx));
                self.assistant.slash = None;
            }
        }
        self.notify_assistant(cx);
        true
    }

    pub(in crate::shell) fn refresh_slash(&mut self, cx: &App) {
        let old = self.assistant.slash.take();
        let d = self.assistant.draft.read(cx);
        if d.is_composing() || self.live.switching {
            return;
        }
        let text = d.value();
        let end = d.cursor();
        let Some(head) = text.get(..end) else { return };
        let start = head.trim_end_matches(|c: char| !c.is_whitespace()).len();
        let Some(prefix) = head[start..].chars().next() else {
            return;
        };
        let commands = self.live.snapshot.commands.as_deref();
        let leading =
            prefix == '/' && head[..start].trim().is_empty() && text[end..].trim().is_empty();
        let advertised = leading
            || commands.map_or(prefix == '/', |items| {
                items.iter().any(|cmd| cmd.trigger == prefix)
            });
        let query = &head[start + prefix.len_utf8()..];
        if !advertised
            || (prefix == '/' && query.contains(['/', '\\', ':']))
            || d.tokens().iter().any(|t| t.range().contains(&start))
        {
            return;
        }
        let local = LOCAL_COMMANDS
            .into_iter()
            .filter(|(name, _)| leading && (*name != "compact" || self.supports_local_compaction()))
            .map(|(name, description)| SlashCommand {
                trigger: '/',
                name: name.into(),
                description: self.t(description),
                argument_hint: None,
                kind: CommandKind::Command,
            });
        let matches = |c: &SlashCommand| {
            c.trigger == prefix
                && (dialogs::fuzzy(c.name.trim_start_matches(prefix), query)
                    || dialogs::fuzzy(&c.description, query))
        };
        let mut rows = local
            .filter(&matches)
            .chain(
                commands
                    .unwrap_or_default()
                    .iter()
                    .filter(|c| {
                        matches(c)
                            && (!leading
                                || LOCAL_COMMANDS
                                    .iter()
                                    .all(|(name, _)| *name != c.name.trim_start_matches('/')))
                    })
                    .cloned(),
            )
            .collect::<Vec<_>>();
        let q = query.to_lowercase();
        rows.sort_by_key(|c| {
            !c.name
                .trim_start_matches(prefix)
                .to_lowercase()
                .starts_with(&q)
        });
        let selected = old
            .as_ref()
            .and_then(|l| l.rows.get(l.selected))
            .and_then(|c| {
                rows.iter()
                    .position(|r| (r.trigger, r.kind, &r.name) == (c.trigger, c.kind, &c.name))
            })
            .unwrap_or_default();
        let scroll = ScrollHandle::new();
        scroll.scroll_to_item(selected);
        // A harness may advertise '@' itself. Never stack two pickers over
        // the same token or let a second menu capture its keystrokes.
        self.assistant.completion = None;
        self.assistant.slash = Some(SlashMenu {
            range: start..end,
            rows,
            selected,
            scroll,
        });
    }
    pub(super) fn slash_key(&mut self, key: &str, w: &mut Window, cx: &mut Cx) -> bool {
        if key == "enter" && local_command(&self.assistant.draft.read(cx).value()).is_some() {
            return false;
        }
        let Some(l) = self.assistant.slash.as_mut() else {
            return false;
        };
        let n = l.rows.len().max(1);
        match key {
            "up" | "down" => {
                l.selected = (l.selected + if key == "up" { n - 1 } else { 1 }) % n;
                l.scroll.scroll_to_item(l.selected);
            }
            "escape" => self.assistant.slash = None,
            "enter" | "tab" => {
                let i = l.selected;
                self.insert_command(i, w, cx);
                return true;
            }
            _ => return false,
        }
        self.notify_assistant(cx);
        true
    }
    fn insert_command(&mut self, i: usize, w: &mut Window, cx: &mut Cx) {
        let Some(list) = self.assistant.slash.as_ref() else {
            return;
        };
        let Some(cmd) = list.rows.get(i) else { return };
        let value = format!("{} ", invocation(cmd));
        let span = list.range.clone();
        self.assistant.draft.update(cx, |d, cx| {
            if !d.is_composing() && d.cursor() == span.end {
                d.set_selected_range(span, cx);
                d.replace(&value, w, cx);
            }
        });
        self.assistant.slash = None;
        self.notify_assistant(cx);
    }
    pub(super) fn composer_popup(&self, track: motion::Track) -> Div {
        let dy = motion::offset(typeditor_theme::contracts::MotionKind::Popover, track);
        typeditor_theme::tokens::popup_frame(self.theme.mode())
            .absolute()
            .bottom_full()
            .mb(px(4. - dy))
            .left_0()
            .w_full()
            .opacity(track.value())
            .rounded(px(8.))
            .occlude()
    }
    pub(super) fn slash_popup(&self, list: &SlashMenu, cx: &mut Cx) -> Deferred {
        let bg = self.theme.mode().surfaces();
        let ui = self.ui();
        let empty = match &self.live.snapshot.commands {
            None => self.t(K::FetchingCommands),
            Some(c) if c.is_empty() => self.t(K::NoCommands),
            _ => self.t(K::NoResults),
        };
        let height = (8. + 34. * list.rows.len().max(1) as f32)
            .min(240.)
            .min((self.layout.grid.workspace_size().1 - 210.).max(42.));
        let track = self.motion.slash.track;
        let popup = self
            .composer_popup(track)
            .h(px(height))
            .occlude()
            .debug_selector(|| "slash-menu".into())
            .child(
                col()
                    .size_full()
                    .id("commands")
                    .p(px(3.))
                    .aria_label(self.t(K::SlashCommands))
                    .track_scroll(&list.scroll)
                    .overflow_y_scroll()
                    .when(list.rows.is_empty(), |d| {
                        d.child(row().h(px(34.)).px_2().text_sm().child(empty))
                    })
                    .children(list.rows.iter().enumerate().map(|(i, c)| {
                        let active = list.selected == i;
                        let muted = ui.text_secondary;
                        col()
                            .id(("slash", i))
                            .h(px(34.))
                            .flex_shrink_0()
                            .rounded(px(4.))
                            .px(px(7.))
                            .py(px(1.))
                            .border_1()
                            .border_color(transparent_black())
                            .cursor_pointer()
                            .debug_selector(move || format!("slash-row-{i}"))
                            .when(active, |d| {
                                d.bg(rgb(bg.active_bg(bg.popup_bg)))
                                    .text_color(rgb(ui.text_primary))
                                    .map(|d| focus_ring(d, self.theme.mode()))
                            })
                            .when(!active, |d| d.hover(move |d| d.bg(rgb(ui.bg_editor))))
                            .child(
                                row()
                                    .h(px(16.))
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .truncate()
                                            .font_family("monospace")
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(invocation(c)),
                                    )
                                    .child(
                                        div()
                                            .rounded(px(4.))
                                            .text_size(px(12.))
                                            .px_1()
                                            .flex_shrink_0()
                                            .bg(rgb(ui.bg_elevated))
                                            .text_color(rgb(ui.text_secondary))
                                            .child(self.t(if c.kind == CommandKind::Skill {
                                                K::Skill
                                            } else {
                                                K::CommandKind
                                            })),
                                    )
                                    .when_some(c.argument_hint.clone(), |d, h| {
                                        d.child(
                                            div()
                                                .truncate()
                                                .text_size(px(12.))
                                                .text_color(rgb(muted))
                                                .child(h),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(14.))
                                    .text_color(rgb(muted))
                                    .truncate()
                                    .child(c.description.clone()),
                            )
                            .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                            .on_click(cx.listener(move |s, _, w, cx| s.insert_command(i, w, cx)))
                    })),
            );
        deferred(surface::interactive(popup, track.effectively_open())).with_priority(3)
    }
    pub(super) fn history(&mut self, _: &mut Window, cx: &mut Cx) {
        self.live.history_open = !self.live.history_open;
        if self.live.history_open && self.live.snapshot.caps.supports_list_sessions {
            self.live.snapshot.history = None;
            self.live.send(SessionCommand::ListSessions, &self.tr);
        }
        self.notify_assistant(cx)
    }
    pub(super) fn history_menu(&self, width: f32, cx: &mut Cx) -> Deferred {
        let snap = &self.live.snapshot;
        let label = if !snap.caps.supports_list_sessions {
            self.t(K::HistoryUnavailable)
        } else if snap.history.is_none() {
            self.t(K::Connecting)
        } else {
            self.t(K::NoResults)
        };
        let can = snap.caps.supports_resume_session;
        let epoch = self.live.generation;
        let popup = surface::popover(
            self.theme,
            self.motion.history,
            surface::PopoverOrigin::AnchoredTop(40.),
        )
        .right(px(8.))
        .w(px((width - 16.).min(360.)))
        .rounded(px(8.))
        .p(px(3.))
        .occlude()
        .id("session-history")
        .debug_selector(|| "session-history".into())
        .on_mouse_down_out(cx.listener(|s, _, _, cx| {
            s.live.history_open = false;
            s.notify_assistant(cx)
        }))
        .child(
            col()
                .id("history-list")
                .max_h(px(232.))
                .overflow_y_scroll()
                .when(snap.history.as_ref().is_none_or(Vec::is_empty), |d| {
                    d.child(row().h(px(34.)).text_sm().child(label))
                })
                .children(snap.history.iter().flatten().enumerate().map(|(i, h)| {
                    let id = h.session_id.clone();
                    row()
                        .id(("session", i))
                        .h(px(34.))
                        .flex_shrink_0()
                        .rounded(px(4.))
                        .px_2()
                        .gap_2()
                        .text_sm()
                        .child(div().flex_1().truncate().child(h.title.clone()))
                        .children(h.updated_at.clone())
                        .when(can, |d| {
                            keyboard_focus(d, self.theme.mode())
                                .cursor_pointer()
                                .tab_index(0)
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    if s.live.generation == epoch {
                                        s.switch_session(
                                            SessionCommand::ResumeSession {
                                                session_id: id.clone(),
                                            },
                                            cx,
                                        );
                                    }
                                }))
                        })
                })),
        );
        deferred(surface::interactive(popup, self.live.history_open)).with_priority(3)
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn local_slash_merges_leading_commands_and_sends_native_requests() {
    use typeditor_ai::{ProtocolKind, SessionEvent};

    let complete_compaction = |s: &mut Workbench, w: &mut Window, cx: &mut Cx| {
        assert!(s.live.compacting);
        s.consume(SessionEvent::TurnStarted { turn_id: None }, w, cx);
        for in_progress in [true, false] {
            s.consume(
                SessionEvent::Compaction {
                    in_progress,
                    summary: None,
                },
                w,
                cx,
            );
            s.assistant
                .draft
                .update(cx, |d, cx| d.set_value("/new", w, cx));
            s.submit_prompt(false, w, cx);
            assert!(s.live.test_commands.as_ref().unwrap().try_recv().is_err());
            assert_eq!(s.assistant.draft.read(cx).value(), "/new");
            assert!(s.live.compacting);
        }
        s.consume(SessionEvent::TurnCompleted { session_id: None }, w, cx);
        assert!(!s.live.compacting);
    };

    let _lane = tests::WORKFLOW.lock();
    let (_dir, app, mut v, shell) = tests::project_window("Hello");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant.open = true;
            s.consume(
                SessionEvent::CommandsUpdated(
                    ["compact", "review"]
                        .into_iter()
                        .map(|name| SlashCommand {
                            trigger: '/',
                            name: name.into(),
                            description: "Peer command".into(),
                            argument_hint: None,
                            kind: CommandKind::Command,
                        })
                        .collect(),
                ),
                w,
                cx,
            );
            w.focus(&s.assistant.draft.focus_handle(cx), cx);
            cx.notify();
        });
    });
    v.run_until_parked();
    v.simulate_input("/");
    v.run_until_parked();
    assert!(v.debug_bounds("slash-menu").is_some());
    v.update(|_, cx| {
        let s = shell.read(cx);
        let menu = s.assistant.slash.as_ref().unwrap();
        let names: Vec<_> = menu.rows.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["compact", "new", "clear", "review"]);
    });
    let compact = v.debug_bounds("slash-row-0").expect("visible /compact row");
    v.simulate_click(compact.center(), Default::default());
    v.update(|_, cx| {
        assert_eq!(shell.read(cx).assistant.draft.read(cx).value(), "/compact ");
    });
    v.simulate_keystrokes("backspace");
    v.run_until_parked();
    assert!(v.debug_bounds("slash-menu").is_some());
    v.simulate_keystrokes("enter");
    v.run_until_parked();
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            assert_eq!(
                s.live.test_commands.as_ref().unwrap().try_recv().unwrap(),
                SessionCommand::CompactSession
            );
            assert_eq!(s.assistant.draft.read(cx).value(), "");
            complete_compaction(s, w, cx);
            let mut settings = serde_json::to_value(&s.settings).unwrap();
            for (profile, protocol) in [("custom", ProtocolKind::Cli), ("agy", ProtocolKind::Acp)] {
                settings["agent"]["active"] = profile.into();
                s.settings = serde_json::from_value(settings.clone()).unwrap();
                let selected = s
                    .settings
                    .current_profile()
                    .expect("enabled fixture profile");
                assert_eq!(selected.id, profile);
                assert_eq!(selected.protocol, protocol);
                s.test_live(w, cx);
                let commands = s.live.test_commands.as_ref().unwrap().clone();
                s.assistant
                    .draft
                    .update(cx, |d, cx| d.set_value("/compact", w, cx));
                s.submit_prompt(false, w, cx);
                if protocol == ProtocolKind::Acp {
                    assert_eq!(commands.try_recv().unwrap(), SessionCommand::CompactSession);
                    assert_eq!(s.assistant.draft.read(cx).value(), "");
                    complete_compaction(s, w, cx);
                } else {
                    assert!(commands.try_recv().is_err());
                    assert_eq!(
                        s.live.error.as_deref(),
                        Some(s.tr.text(K::AiUnsupportedCommand))
                    );
                    assert_eq!(s.assistant.draft.read(cx).value(), "/compact");
                }
            }
            let commands = s.live.test_commands.as_ref().unwrap().clone();
            s.assistant
                .draft
                .update(cx, |d, cx| d.set_value("notes /new", w, cx));
            assert!(!s.handle_local_slash(w, cx));
            assert!(commands.try_recv().is_err());

            for command in ["/new", "/clear"] {
                s.assistant
                    .draft
                    .update(cx, |d, cx| d.set_value(command, w, cx));
                s.submit_prompt(false, w, cx);
                assert_eq!(commands.try_recv().unwrap(), SessionCommand::NewSession);
                assert_eq!(s.assistant.draft.read(cx).value(), "");
                assert!(s.live.switching);
                // Deliver the peer's acknowledgement before the next command.
                s.consume(
                    SessionEvent::Connected {
                        session_id: command.into(),
                        agent_name: "Test peer".into(),
                        capabilities: Default::default(),
                    },
                    w,
                    cx,
                );
            }
        });
    });
    app.quit();
}
