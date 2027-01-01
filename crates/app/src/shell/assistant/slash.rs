use super::*;
use typeditor_ai::{CommandKind, SessionCommand, SlashCommand};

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
        let advertised = commands.map_or(prefix == '/', |items| {
            items.iter().any(|cmd| cmd.trigger == prefix)
        });
        let query = &head[start + prefix.len_utf8()..];
        if !advertised
            || (prefix == '/' && query.contains(['/', '\\', ':']))
            || d.tokens().iter().any(|t| t.range().contains(&start))
        {
            return;
        }
        let mut rows = commands
            .unwrap_or_default()
            .iter()
            .filter(|c| {
                c.trigger == prefix
                    && (dialogs::fuzzy(c.name.trim_start_matches(prefix), query)
                        || dialogs::fuzzy(&c.description, query))
            })
            .cloned()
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
            None => self.settings.label(L::FetchingCommands),
            Some(c) if c.is_empty() => self.settings.label(L::NoCommands),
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
                                            .child(self.settings.label(
                                                if c.kind == CommandKind::Skill {
                                                    L::Skill
                                                } else {
                                                    L::CommandKind
                                                },
                                            )),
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
            self.live
                .send(SessionCommand::ListSessions, self.settings.english);
        }
        self.notify_assistant(cx)
    }
    pub(super) fn history_menu(&self, width: f32, cx: &mut Cx) -> Deferred {
        let snap = &self.live.snapshot;
        let label = if !snap.caps.supports_list_sessions {
            self.settings.label(L::HistoryUnavailable)
        } else if snap.history.is_none() {
            self.settings.label(L::Connecting)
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
