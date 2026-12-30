//! Request identity belongs to a connection, not a row in a transcript.
use super::*;
use typeditor_ai::{ApprovalKind, ApprovalRequest, QuestionRequest};

enum Content {
    Approval(ApprovalRequest),
    Question {
        request: QuestionRequest,
        selected: Vec<bool>,
        custom: Option<Entity<InputState>>,
    },
}
pub(super) struct Request {
    generation: u64,
    id: String,
    content: Content,
    settled: Option<String>,
}
impl Request {
    pub fn open(&self) -> bool {
        self.settled.is_none()
    }
    pub fn expire(&mut self) {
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
        w: &mut Window,
        cx: &mut Cx,
    ) {
        Self::insert(
            list,
            generation,
            r.request_id.clone(),
            Content::Question {
                selected: vec![false; r.options.len()],
                custom: r.allow_custom.then(|| cx.new(|cx| InputState::new(w, cx))),
                request: r,
            },
        )
    }
}
impl Conversation {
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
            || !matches!(self.assistant.chat.turn, Turn::Streaming(_))
            || turn + 1 != self.assistant.chat.messages.len()
        {
            return;
        }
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
                let status = self
                    .settings
                    .label(if o.allow { L::Allowed } else { L::Denied });
                (
                    SessionCommand::RespondApproval {
                        request_id,
                        option_id: o.id.clone(),
                    },
                    format!("{status} · {}", o.label),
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
                    cx.notify();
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
                let label = format!(
                    "{} · {}",
                    self.settings.label(L::Answered),
                    answers.join(", ")
                );
                (
                    SessionCommand::RespondQuestion {
                        request_id,
                        answers,
                    },
                    label,
                )
            }
        };
        if self.live.send(cmd) {
            r.settled = Some(label)
        }
        cx.notify()
    }
    pub(super) fn request_card(
        &self,
        i: usize,
        j: usize,
        r: &Request,
        cx: &mut Cx,
    ) -> impl IntoElement + use<> {
        let ui = self.ui();
        let key = format!("request-{i}-{j}");
        let p = self.motion.cards.get(&(i, j)).map_or(0., |t| t.value());
        let mut button = |choice: Option<usize>, label: String, active: bool| {
            let id = r.id.clone();
            let g = r.generation;
            let selector = format!(
                "{key}-{}",
                choice.map_or_else(|| "submit".to_string(), |i| i.to_string())
            );
            self.action(
                SharedString::from(selector.clone()),
                label,
                active,
                cx,
                move |s, w, cx| s.answer_request((g, i, &id), choice, w, cx),
            )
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
            .border_color(rgb(ui.border_strong))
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
            let body = col().gap_1().p_2().max_h(px(440. * p)).overflow_hidden();
            let body = match &r.content {
                Content::Approval(a) => body
                    .child(a.title.clone())
                    .child(
                        div()
                            .id("details")
                            .max_h(px(120.))
                            .overflow_y_scroll()
                            .font_family("monospace")
                            .bg(rgb(ui.bg_canvas))
                            .child(
                                gpui_component::text::TextView::markdown(
                                    "detail",
                                    a.detail
                                        .lines()
                                        .map(|line| format!("    {line}\n"))
                                        .collect::<String>(),
                                )
                                .selectable(true),
                            ),
                    )
                    .child(
                        row().flex_wrap().gap_1().children(
                            a.options
                                .iter()
                                .enumerate()
                                .map(|(i, o)| button(Some(i), o.label.clone(), o.allow)),
                        ),
                    ),
                Content::Question {
                    request: q,
                    selected,
                    custom,
                } => body
                    .child(q.prompt.clone())
                    .child(
                        col()
                            .id("answers")
                            .max_h(px(240.))
                            .overflow_y_scroll()
                            .children(q.options.iter().enumerate().map(|(i, o)| {
                                col()
                                    .child(
                                        row()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .size(px(14.))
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
                                                button(Some(i), o.label.clone(), selected[i])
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
                                                .text_xs()
                                                .text_color(rgb(ui.text_secondary))
                                                .child(h),
                                        )
                                    })
                            })),
                    )
                    .when_some(custom.as_ref(), |d, input| d.child(Input::new(input)))
                    .child(
                        row()
                            .justify_end()
                            .child(button(None, self.t(K::Confirm), true)),
                    ),
            };
            frame.child(surface::interactive(body.opacity(p), r.open()))
        } else {
            frame
        };
        frame.when_some(r.settled.clone(), |d, status| {
            d.child(
                div()
                    .pl_2()
                    .truncate()
                    .debug_selector(move || format!("{key}-settled"))
                    .child(if status.is_empty() {
                        self.settings.label(L::Expired)
                    } else {
                        status
                    }),
            )
        })
    }
}
