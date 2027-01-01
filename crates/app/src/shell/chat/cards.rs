//! Request identity belongs to a connection, not a row in a transcript.
use super::*;
use typeditor_ai::{ApprovalKind, ApprovalRequest, QuestionRequest};

enum Content<I = Entity<InputState>> {
    Approval(ApprovalRequest),
    Question {
        request: QuestionRequest,
        selected: Vec<bool>,
        custom: Option<I>,
    },
}
pub(super) struct Request<I = Entity<InputState>> {
    generation: u64,
    id: String,
    content: Content<I>,
    settled: Option<String>,
}
impl<I> Request<I> {
    // Strip all UI handles at the archive boundary, even on a forced switch.
    pub fn settled_as<J>(self) -> Request<J> {
        let content = match self.content {
            Content::Approval(a) => Content::Approval(a),
            Content::Question {
                request, selected, ..
            } => Content::Question {
                request,
                selected,
                custom: None,
            },
        };
        Request {
            generation: self.generation,
            id: self.id,
            content,
            settled: Some(self.settled.unwrap_or_default()),
        }
    }
}

impl Request {
    #[cfg(all(test, feature = "desktop", debug_assertions))]
    pub fn has_custom(&self) -> bool {
        self.custom_input().is_some()
    }
    pub(super) fn custom_input(&self) -> Option<&Entity<InputState>> {
        match &self.content {
            Content::Question { custom, .. } => custom.as_ref(),
            Content::Approval(_) => None,
        }
    }
    pub fn open(&self) -> bool {
        self.settled.is_none()
    }
    pub fn expire(&mut self) {
        if let Content::Question { custom, .. } = &mut self.content {
            *custom = None;
        }
        self.settled.get_or_insert_with(String::new);
    }
    fn insert(list: &mut Vec<Self>, generation: u64, id: String, content: Content) {
        if list
            .iter()
            .all(|r| r.generation != generation || r.id != id)
        {
            list.push(Self {
                generation,
                id,
                content,
                settled: None,
            })
        }
    }
    pub fn approval(list: &mut Vec<Self>, generation: u64, r: ApprovalRequest) {
        Self::insert(list, generation, r.request_id.clone(), Content::Approval(r))
    }
    pub fn question(
        list: &mut Vec<Self>,
        generation: u64,
        r: QuestionRequest,
        disabled: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        Self::insert(
            list,
            generation,
            r.request_id.clone(),
            Content::Question {
                selected: vec![false; r.options.len()],
                custom: r.allow_custom.then(|| {
                    cx.new(|cx| {
                        let mut input = InputState::new(w, cx);
                        input.set_disabled(disabled, cx);
                        input
                    })
                }),
                request: r,
            },
        )
    }
}
impl Conversation {
    pub(super) fn sync_request_inputs(&self, cx: &mut Cx) {
        // A focused field can receive input before the card repaints.
        let disabled = !self.streaming();
        if let Some(message) = self.messages.last() {
            for input in message.requests.iter().filter_map(Request::custom_input) {
                input.update(cx, |input, cx| input.set_disabled(disabled, cx));
            }
        }
    }

    pub(in crate::shell) fn animate(&self, m: &mut motion::WorkbenchMotion, reduced: bool) {
        // Only the active turn can receive requests. Completed rows keep their
        // final expansion flags; only moving toggles need a track.
        for (&(i, j), track) in &mut m.cards {
            let open = self
                .messages
                .get(i)
                .and_then(|msg| msg.requests.get(j))
                .is_some_and(Request::open);
            track.expand(open, reduced);
        }
        for (&i, t) in &mut m.tools {
            t.expand(self.messages.get(i).is_some_and(|r| r.tools_open), reduced)
        }
        for (&i, t) in &mut m.summaries {
            t.expand(self.messages.get(i).is_some_and(|r| r.expanded), reduced)
        }
    }
}
impl Workbench {
    fn answer_request(
        &mut self,
        identity: (u64, usize, &str),
        choice: Option<usize>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let (generation, turn, id) = identity;
        if generation != self.live.generation
            || self.live.switching
            || !self.assistant.chat.streaming()
            || turn + 1 != self.assistant.chat.messages.len()
        {
            return;
        }
        let before = self.assistant_signal();
        let Some(r) = self.assistant.chat.messages.last_mut().and_then(|m| {
            m.requests
                .iter_mut()
                .find(|r| r.id == id && r.generation == generation && r.open())
        }) else {
            return;
        };
        let request_id = r.id.clone();
        let (cmd, label) = match &mut r.content {
            Content::Approval(a) => {
                let Some(o) = choice.and_then(|idx| a.options.get(idx)) else {
                    return;
                };
                let status = self.tr.text(if o.allow { K::Allowed } else { K::Denied });
                (
                    SessionCommand::RespondApproval {
                        request_id,
                        option_id: o.id.clone(),
                    },
                    format!(
                        "{status} · {}",
                        ai_text::approval_action(&self.tr, &o.label)
                    ),
                )
            }
            Content::Question {
                request: q,
                selected,
                custom,
            } => {
                if let Some(i) = choice {
                    if i >= selected.len() {
                        return;
                    }
                    if !q.multi_select {
                        selected.fill(false);
                        if let Some(field) = custom {
                            field.update(cx, |field, cx| field.set_value("", w, cx));
                        }
                    }
                    selected[i] = !selected[i];
                    self.notify_assistant(cx);
                    return;
                }
                let mut answers: Vec<_> = q
                    .options
                    .iter()
                    .zip(selected)
                    .filter(|(_, s)| **s)
                    .map(|(o, _)| o.value.clone())
                    .collect();
                if let Some(input) = custom {
                    let text = input.read(cx).value();
                    if !text.trim().is_empty() {
                        if !q.multi_select {
                            answers.clear()
                        }
                        answers.push(text.to_string())
                    }
                }
                if answers.is_empty() {
                    return;
                }
                let label = format!("{} · {}", self.tr.text(K::Answered), answers.join(", "));
                (
                    SessionCommand::RespondQuestion {
                        request_id,
                        answers,
                    },
                    label,
                )
            }
        };
        if self.live.send(cmd, &self.tr) {
            r.settled = Some(label);
            r.expire();
        }
        self.notify_chat_change(before, cx)
    }
    pub(super) fn request_card(
        &self,
        i: usize,
        j: usize,
        r: &Request,
        w: &mut Window,
        cx: &mut Cx,
    ) -> impl IntoElement + use<> {
        let ui = self.ui();
        let key = format!("request-{i}-{j}");
        let p = self.motion.cards.get(&(i, j)).map_or(0., |t| t.value());
        let button = |choice: Option<usize>, label: String, active: bool, cx: &mut Cx| {
            let id = r.id.clone();
            let g = r.generation;
            let selector = format!(
                "{key}-{}",
                choice.map_or_else(|| "submit".to_string(), |i| i.to_string())
            );
            let run = move |s: &mut Workbench, w: &mut Window, cx: &mut Cx| {
                s.answer_request((g, i, &id), choice, w, cx)
            };
            let id = SharedString::from(selector.clone());
            let action = match (&r.content, choice) {
                (Content::Approval(a), Some(index)) => {
                    let option = &a.options[index];
                    let glyph = if option.allow {
                        match a.kind {
                            ApprovalKind::Command => "play",
                            ApprovalKind::FileChange => "diff",
                            ApprovalKind::Permission => "check",
                        }
                    } else if matches!(
                        option.id.as_str(),
                        "decline" | "deny" | "cancel" | "reject_once" | "reject_always"
                    ) {
                        "x"
                    } else {
                        "chevron-right"
                    };
                    self.icon_action(id, glyph, label, active, cx, run)
                        .h(px(28.))
                }
                (_, None) => self.primary_action(id, label, "check", cx, run).h(px(28.)),
                _ => self.action(id, label, active, cx, run),
            };
            action
                .text_size(px(12.))
                .debug_selector(move || selector.clone())
                .tab_index(0)
        };
        let accent = if matches!(&r.content,Content::Approval(a) if a.kind==ApprovalKind::Permission)
        {
            ui.diagnostic_warning
        } else {
            ui.accent_brand
        };
        let frame = col()
            .relative()
            .id(SharedString::from(key.clone()))
            .w_full()
            .rounded(px(8.))
            .bg(rgb(ui.bg_elevated))
            .border_1()
            .border_color(rgb(self.theme.action_border()))
            .when(r.open(), |d| d.opacity(p))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(5.))
                    .bottom(px(5.))
                    .w(px(3.))
                    .bg(rgb(accent)),
            );
        let frame = if p > 0. {
            let interactive = r.open() && self.assistant.chat.streaming();
            let body = col().w_full().gap(px(8.)).p(px(10.));
            let body = match &r.content {
                Content::Approval(a) => {
                    let title = ai_text::approval_title(&self.tr, &a.title);
                    body.when(!title.is_empty(), |d| d.child(title.to_owned()))
                        .when(!a.detail.trim().is_empty(), |d| {
                            d.child(
                                div()
                                    .p(px(8.))
                                    .rounded(px(4.))
                                    .id("details")
                                    .max_h(px(120.))
                                    .overflow_y_scroll()
                                    .font_family("monospace")
                                    .bg(rgb(ui.bg_canvas))
                                    .child(
                                        gpui_component::text::TextView::markdown(
                                            SharedString::from(format!("detail-{i}-{j}")),
                                            a.detail
                                                .lines()
                                                .map(|line| format!("    {line}\n"))
                                                .collect::<String>(),
                                        )
                                        .selectable(true),
                                    ),
                            )
                        })
                        .when(!a.options.is_empty(), |d| {
                            d.child(row().justify_end().flex_wrap().gap(px(8.)).children(
                                a.options.iter().enumerate().map(|(i, o)| {
                                    button(
                                        Some(i),
                                        ai_text::approval_action(&self.tr, &o.label).to_owned(),
                                        o.allow,
                                        cx,
                                    )
                                }),
                            ))
                        })
                }
                Content::Question {
                    request: q,
                    selected,
                    custom,
                } => body
                    .when(!q.prompt.trim().is_empty(), |d| d.child(q.prompt.clone()))
                    .when(!q.options.is_empty(), |d| {
                        d.child(
                            col()
                                .gap(px(4.))
                                .id("answers")
                                .max_h(px(120.))
                                .overflow_y_scroll()
                                .children(q.options.iter().enumerate().map(|(i, o)| {
                                    col()
                                        .min_h(px(32.))
                                        .flex_shrink_0()
                                        .p(px(6.))
                                        .gap(px(4.))
                                        .rounded(px(6.))
                                        .child(
                                            row()
                                                .gap(px(8.))
                                                .child(
                                                    div()
                                                        .size(px(16.))
                                                        .flex_shrink_0()
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .rounded(px(if q.multi_select {
                                                            4.
                                                        } else {
                                                            7.
                                                        }))
                                                        .border_1()
                                                        .border_color(rgb(ui.text_secondary))
                                                        .when(selected[i], |d| {
                                                            d.child(chrome::icon(
                                                                "check",
                                                                12.,
                                                                ui.text_primary,
                                                            ))
                                                        }),
                                                )
                                                .child(
                                                    button(
                                                        Some(i),
                                                        o.label.clone(),
                                                        selected[i],
                                                        cx,
                                                    )
                                                    .min_w_0()
                                                    .flex_shrink(1.)
                                                    .h_auto()
                                                    .min_h(px(20.))
                                                    .py_0()
                                                    .px_0()
                                                    .whitespace_normal()
                                                    .role(if q.multi_select {
                                                        Role::CheckBox
                                                    } else {
                                                        Role::RadioButton
                                                    })
                                                    .aria_toggled(selected[i].into()),
                                                ),
                                        )
                                        .when_some(o.description.clone(), |d, h| {
                                            d.child(
                                                div()
                                                    .pl(px(24.))
                                                    .text_size(px(12.))
                                                    .text_color(rgb(ui.text_secondary))
                                                    .child(h),
                                            )
                                        })
                                })),
                        )
                    })
                    .when_some(custom.as_ref(), |d, input| {
                        d.child(div().p(px(typeditor_theme::tokens::FOCUS_CLEARANCE)).child(
                            surface::text_field_with_disabled(
                                input,
                                self.theme.mode(),
                                !interactive,
                                cx,
                            ),
                        ))
                    })
                    .child(
                        row()
                            .justify_end()
                            .child(button(None, self.t(K::Confirm), true, cx)),
                    ),
            };
            if p >= 1. {
                frame.child(surface::interactive(body, interactive))
            } else {
                // Measure at the same column width used by the settled card.
                // Only the moving window clips; the controls keep their full size.
                let mut content = surface::interactive(body.opacity(p), interactive);
                let width = (self.chat_width() - px(2.)).max(px(0.));
                let full = content.layout_as_root(
                    size(AvailableSpace::Definite(width), AvailableSpace::MaxContent),
                    w,
                    cx,
                );
                frame.child(
                    div().h(full.height * p).overflow_hidden().child(
                        canvas(
                            move |bounds, w, cx| {
                                content.prepaint_at(bounds.origin, w, cx);
                                content
                            },
                            |_, mut content, w, cx| content.paint(w, cx),
                        )
                        .size_full(),
                    ),
                )
            }
        } else {
            frame
        };
        frame.when_some(r.settled.clone(), |d, status| {
            d.child(
                div()
                    .pl_2()
                    .text_size(px(12.))
                    .text_color(rgb(ui.text_secondary))
                    .truncate()
                    .debug_selector(move || format!("{key}-settled"))
                    .child(if status.is_empty() {
                        self.t(K::Expired)
                    } else {
                        status
                    }),
            )
        })
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn settling_the_last_request_refreshes_the_workbench_badge() {
    use crate::shell::{
        chrome::Signal,
        tests::{WORKFLOW, project_window},
    };
    use std::{cell::Cell, rc::Rc};
    use typeditor_ai::{ApprovalAction, ApprovalOption, ApprovalTitle};

    let _lane = WORKFLOW.lock();
    let (_dir, app, mut v, shell) = project_window("Hello");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.assistant
                .draft
                .update(cx, |d, cx| d.insert("Hello", w, cx));
            s.submit_prompt(false, w, cx);
            s.consume(SessionEvent::TurnStarted { turn_id: None }, w, cx);
            for request_id in ["first", "last"] {
                s.consume(
                    SessionEvent::ApprovalRequested(ApprovalRequest {
                        request_id: request_id.into(),
                        kind: ApprovalKind::Command,
                        title: ApprovalTitle::Command,
                        detail: String::new(),
                        options: vec![ApprovalOption {
                            id: "allow".into(),
                            label: ApprovalAction::Allow,
                            allow: true,
                        }],
                    }),
                    w,
                    cx,
                );
            }
            assert_eq!(s.assistant_signal(), Some(Signal::Attention));
        })
    });
    v.run_until_parked();

    let parent = Rc::new(Cell::new(0));
    let _observation = v.update(|_, cx| {
        let parent = parent.clone();
        cx.observe(&shell, move |_, _| parent.set(parent.get() + 1))
    });
    for (request, signal, notifications) in
        [("first", Signal::Attention, 0), ("last", Signal::Good, 1)]
    {
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.answer_request((s.live.generation, 0, request), Some(0), w, cx);
                assert_eq!(s.assistant_signal(), Some(signal));
            })
        });
        v.run_until_parked();
        assert_eq!(parent.get(), notifications);
    }
    app.quit();
}
