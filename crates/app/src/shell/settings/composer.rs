//! Controls are projections of a single, replaceable protocol snapshot.
use super::harnesses::icon;
use super::*;
use crate::shell::menus::{Command, ContextMenu, MenuRow};
use Label as L;
use typeditor_ai::{ConfigCategory as Cat, ConfigOption, ContextUsage};

#[derive(Clone)]
pub(in crate::shell) enum HarnessChoice {
    Profile(String),
    Option(u64, String, String),
    Heading,
}

fn short(n: u64) -> String {
    if n < 1000 {
        return n.to_string();
    }
    format!("{:.1}", n as f64 / 1000.)
        .trim_end_matches(".0")
        .to_owned()
        + "k"
}
fn percent(u: ContextUsage) -> Option<f64> {
    u.percent
        .filter(|v| (0.0..=100.).contains(v))
        .map(f64::from)
        .or_else(|| (u.max_tokens > 0).then_some(100. * u.used_tokens as f64 / u.max_tokens as f64))
}

impl Workbench {
    pub(in crate::shell) fn select_harness(
        &mut self,
        choice: HarnessChoice,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        match choice {
            HarnessChoice::Profile(id) => self.change_settings(w, cx, move |c| {
                if c.profiles().iter().any(|p| p.id == id && p.enabled) {
                    c.reset_input();
                    c.agent.active = id;
                }
            }),
            HarnessChoice::Option(gen_id, id, value) => self.choose_live(gen_id, id, value),
            HarnessChoice::Heading => return,
        }
        cx.notify()
    }
    fn group_options(&self, options: &[&ConfigOption]) -> Vec<MenuRow> {
        let mut rows = Vec::new();
        let heading = |s: String| {
            MenuRow::new(s, None, Command::Harness(HarnessChoice::Heading)).enabled(false)
        };
        for option in options {
            if options.len() > 1 {
                rows.push(heading(option.name.clone()));
            }
            let mut group = None;
            for choice in &option.choices {
                if group != choice.group.as_ref() {
                    group = choice.group.as_ref();
                    if let Some(label) = group {
                        rows.push(heading(label.clone()));
                    }
                }
                rows.push(
                    MenuRow::new(
                        choice.label.clone(),
                        None,
                        Command::Harness(HarnessChoice::Option(
                            self.live.generation,
                            option.id.clone(),
                            choice.value.clone(),
                        )),
                    )
                    .checked(option.current_value == choice.value)
                    .enabled(
                        option.choices.len() > 1
                            && !self.live.snapshot.pending.contains_key(&option.id),
                    ),
                );
            }
        }
        rows
    }
    fn option_button(
        &self,
        options: &[&ConfigOption],
        model: bool,
        width: f32,
        cx: &mut Cx,
    ) -> Stateful<Div> {
        let option = options.first().copied();
        let profile = self.settings.current_profile();
        let (selector, glyph, caption) = if model {
            (
                if option.is_some() {
                    "assistant-model"
                } else {
                    "assistant-profile"
                },
                profile.map_or("assistant", icon),
                profile
                    .filter(|_| self.live.snapshot.name.is_empty())
                    .map_or_else(
                        || self.live.snapshot.name.clone(),
                        |p| p.display_name.clone(),
                    ),
            )
        } else if options.len() > 1 {
            (
                "assistant-more",
                "more-horizontal",
                self.settings.label(L::Agent),
            )
        } else {
            match option.map(|o| &o.category) {
                Some(Cat::ThoughtLevel) => (
                    "assistant-effort",
                    "brain",
                    self.settings.label(L::Reasoning),
                ),
                Some(Cat::FastMode) => ("assistant-fast", "bolt", self.settings.label(L::Fast)),
                _ => ("assistant-mode", "settings", self.t(K::ExecutionMode)),
            }
        };
        let label = if options.len() == 1 {
            option
                .map(|o| {
                    o.choices
                        .iter()
                        .find(|c| c.value == o.current_value)
                        .map_or_else(|| o.current_value.clone(), |c| c.label.clone())
                })
                .unwrap_or_default()
        } else {
            caption.clone()
        };
        let pending = options
            .iter()
            .any(|o| self.live.snapshot.pending.contains_key(&o.id));
        let title = format!("{caption} · {label}");
        let mut rows = self.group_options(options);
        if model {
            rows.extend(self.settings.profiles().iter().enumerate().map(|(i, p)| {
                MenuRow::new(
                    p.display_name.clone(),
                    Some(icon(p)),
                    Command::Harness(HarnessChoice::Profile(p.id.clone())),
                )
                .enabled(p.enabled)
                .divider(i == 0 && !options.is_empty())
                .checked(self.settings.agent.active == p.id)
            }));
        }
        let locked = self.assistant.chat.running();
        let arrow = options.iter().any(|o| o.choices.len() > 1);
        let tint = self.ui().text_secondary;
        row()
            .id(selector)
            .debug_selector(move || selector.into())
            .h(px(24.))
            .max_w(px(width))
            .px(px(4.))
            .min_w(px(width.min(24.)))
            .rounded(px(4.))
            .gap(px(2.))
            .aria_label(title.clone())
            .tooltip(move |w, cx| Tooltip::new(title.clone()).build(w, cx))
            .child(chrome::icon(glyph, 14., tint).flex_shrink_0())
            .when(width > 36., |d| {
                d.child(div().min_w_0().truncate().text_size(px(12.)).child(label))
            })
            .when(pending, |d| d.child("…"))
            .when(arrow && !pending && width >= 36., |d| {
                d.child(chrome::icon("chevron-down", 12., tint).flex_shrink_0())
            })
            .when(locked, |d| d.opacity(0.55).cursor_default())
            .when(!locked && !rows.is_empty() && (arrow || model), |d| {
                d.cursor_pointer()
                    .tab_index(0)
                    .hover({
                        let bg = self.theme.toolbar_hover_bg();
                        move |d| d.bg(rgb(bg))
                    })
                    .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                        s.open_menu(ContextMenu::new(e.position(), rows.clone()).above(), w, cx)
                    }))
            })
    }
    pub(in crate::shell) fn assistant_controls(&self, width: f32, cx: &mut Cx) -> Div {
        let snap = &self.live.snapshot;
        let available = |cat| {
            snap.options
                .iter()
                .filter(move |o| o.category == cat && !o.choices.is_empty())
        };
        let models = available(Cat::Model).collect::<Vec<_>>();
        let controls = [Cat::ThoughtLevel, Cat::Mode, Cat::FastMode]
            .into_iter()
            .flat_map(available)
            .collect::<Vec<_>>();
        let space = width - 36.;
        let compact = space < 28. * controls.len() as f32;
        let n = if compact { 1 } else { controls.len() };
        let extra = ((space - 28. * n as f32) / (n + 1) as f32).max(0.);
        let mut bar = row().gap(px(4.)).min_w_0().child(self.option_button(
            &models,
            true,
            (36. + extra).min(168.),
            cx,
        ));
        if compact {
            bar = bar.child(self.option_button(&controls, false, 24., cx));
        } else {
            for o in controls {
                bar = bar.child(self.option_button(&[o], false, (24. + extra).min(94.), cx));
            }
        }
        bar
    }
    pub(in crate::shell) fn usage_pill(&self, u: ContextUsage) -> Stateful<Div> {
        let p = percent(u);
        let ui = self.ui();
        let danger = p.is_some_and(|p| p >= 95.);
        let warn = p.is_some_and(|p| p >= 80.);
        let color = if danger {
            ui.diagnostic_error
        } else {
            ui.diagnostic_warning
        };
        let used = short(u.used_tokens);
        let hint = if u.max_tokens > 0 {
            format!(
                "{} {used} / {} tokens",
                self.settings.label(L::Used),
                short(u.max_tokens)
            )
        } else {
            format!("{used} tokens · {}", self.settings.label(L::NoLimit))
        };
        row()
            .id("usage")
            .debug_selector(|| "chat-usage".into())
            .aria_label(format!("{} {hint}", self.t(K::ContextUsage)))
            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
            .w(px(40.))
            .h(px(20.))
            .flex_shrink_0()
            .justify_center()
            .rounded(px(4.))
            .bg(rgb(ui.bg_elevated))
            .font_family("monospace")
            .text_size(px(11.5))
            .text_color(rgb(
                if warn && self.theme.mode() == typeditor_theme::contracts::ThemeMode::Dark {
                    color
                } else {
                    ui.text_secondary
                },
            ))
            .when(warn, |d| d.border_b_2().border_color(rgb(color)))
            .child(p.map_or(used, |n| format!("{}%", n.floor())))
    }
}
