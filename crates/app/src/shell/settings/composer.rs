//! Controls are projections of a single, replaceable protocol snapshot.
use super::*;
use crate::shell::chat::ai_text;
use crate::shell::menus::{Command, ContextMenu, MenuRow};
use Label as L;
use typeditor_ai::{ConfigCategory as Cat, ConfigOption, ContextUsage};

pub(in crate::shell) const USAGE_WIDTH: f32 = 54.;

const ICON: f32 = 14.;
const INSET: f32 = 4.;
const GAP: f32 = 2.;
const FONT: f32 = 12.;
const CHEVRON: f32 = 12.;
const TRIGGER: f32 = ICON + 2. * (INSET + METRICS.focus_ring_width);
const OPTION_GAP: f32 = 4.;

#[derive(Clone, Copy)]
enum Suffix {
    None,
    Chevron,
    Pending,
}

impl Suffix {
    fn trigger_width(self, w: &Window, label: &str) -> f32 {
        let advance = |text: &str| f32::from(surface::advance(w, text, FONT));
        let trailing = match self {
            Self::None => 0.,
            Self::Chevron => GAP + CHEVRON,
            Self::Pending => GAP + advance("…"),
        };
        // The two edges of the label can snap independently. Keep one
        // physical pixel beyond the shaped advance for their combined loss.
        let scale = w.scale_factor();
        let logical = TRIGGER + GAP + advance(label) + trailing;
        ((logical * scale).ceil() + 1.) / scale
    }
}

struct Trigger {
    label: String,
    suffix: Suffix,
    width: f32,
}

fn current(english: bool, option: &ConfigOption) -> &str {
    option
        .choices
        .iter()
        .find(|c| c.value == option.current_value)
        .map_or(option.current_value.as_str(), |c| {
            ai_text::choice_label(english, &c.label)
        })
}

fn allocation(
    width: f32,
    model: f32,
    minimum: f32,
    secondary: impl IntoIterator<Item = f32>,
) -> (f32, bool) {
    let extras = secondary.into_iter().map(|w| w + OPTION_GAP).sum::<f32>();
    let more = extras > 0. && model + extras > width;
    let available = width - if more { TRIGGER + OPTION_GAP } else { 0. };
    let primary = if available >= minimum {
        model.min(available)
    } else {
        TRIGGER
    };
    (primary, more)
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn collapse_secondary_values_before_hiding_model() {
    assert_eq!(allocation(232., 100., 100., [60., 64.]), (100., false));
    assert_eq!(allocation(231., 100., 100., [60., 64.]), (100., true));
    assert_eq!(allocation(128., 100., 100., [60., 64.]), (100., true));
    assert_eq!(allocation(127., 100., 100., [60., 64.]), (24., true));
    assert_eq!(allocation(100., 100., 100., []), (100., false));
    assert_eq!(allocation(200., 420., 115., [60., 64.]), (172., true));
    assert_eq!(allocation(142., 420., 115., [60., 64.]), (24., true));
}

fn usage_color(p: f32, ui: UiColorTokens) -> u32 {
    if p >= 95. {
        ui.diagnostic_error
    } else if p >= 80. {
        ui.diagnostic_warning
    } else {
        ui.text_secondary
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn usage_color_only_changes_at_actual_thresholds() {
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        let ui = *Theme::new(mode).ui();
        assert_eq!(usage_color(79.99, ui), ui.text_secondary);
        assert_eq!(usage_color(80., ui), ui.diagnostic_warning);
        assert_eq!(usage_color(94.99, ui), ui.diagnostic_warning);
        assert_eq!(usage_color(95., ui), ui.diagnostic_error);
    }
}

fn usage_ring(progress: Option<f64>, ui: UiColorTokens) -> Div {
    let p = progress.unwrap_or_default().clamp(0., 100.) as f32;
    let color = usage_color(p, ui);
    div()
        .debug_selector(|| "usage-ring".into())
        .size(px(14.))
        .flex_shrink_0()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, w, _| {
                    let center = bounds.center();
                    let radius = point(px(6.), px(6.));
                    let top = center - point(px(0.), radius.y);
                    let draw = |amount: f32, color: u32, w: &mut Window| {
                        let mut path = PathBuilder::stroke(px(1.75));
                        path.move_to(top);
                        if amount >= 100. {
                            path.arc_to(
                                radius,
                                px(0.),
                                false,
                                true,
                                center + point(px(0.), radius.y),
                            );
                            path.arc_to(radius, px(0.), false, true, top);
                            path.close();
                        } else {
                            let (sin, cos) = (std::f32::consts::TAU * amount / 100.).sin_cos();
                            path.arc_to(
                                radius,
                                px(0.),
                                amount > 50.,
                                true,
                                center + point(radius.x * sin, -radius.y * cos),
                            );
                        }
                        if let Ok(path) = path.build() {
                            w.paint_path(path, rgb(color));
                        }
                    };
                    draw(100., ui.border_strong, w);
                    if p > 0. {
                        draw(p, color, w);
                    }
                },
            )
            .size_full(),
        )
}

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
            HarnessChoice::Profile(id) => {
                self.change_settings(w, cx, move |c| {
                    if c.profiles().iter().any(|p| p.id == id && p.enabled) {
                        c.reset_input();
                        c.agent.active = id;
                    }
                });
                self.sync_chat(w, cx);
            }
            HarnessChoice::Option(gen_id, id, value) => {
                self.choose_live(gen_id, id, value);
                self.notify_assistant(cx);
                return;
            }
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
            rows.push(heading(
                ai_text::config_name(self.settings.english, &option.name).to_owned(),
            ));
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
                        ai_text::choice_label(self.settings.english, &choice.label).to_owned(),
                        None,
                        Command::Harness(HarnessChoice::Option(
                            self.live.generation,
                            option.id.clone(),
                            choice.value.clone(),
                        )),
                    )
                    .description(
                        choice
                            .description
                            .as_ref()
                            .filter(|d| !d.trim().is_empty())
                            .cloned(),
                    )
                    .checked(option.current_value == choice.value)
                    .enabled(
                        !self.assistant.chat.running()
                            && option.choices.len() > 1
                            && !self.live.snapshot.pending.contains_key(&option.id),
                    ),
                );
            }
        }
        rows
    }
    fn model_caption(&self) -> String {
        if !self.live.snapshot.name.is_empty() {
            return self.live.snapshot.name.clone();
        }
        self.settings
            .current_profile()
            .map_or_else(|| self.settings.label(L::Model), |p| p.display_name.clone())
    }

    fn trigger(&self, options: &[&ConfigOption], w: &Window) -> Trigger {
        let label = options.first().map_or_else(
            || self.model_caption(),
            |o| current(self.settings.english, o).to_owned(),
        );
        let suffix = if options
            .iter()
            .any(|o| self.live.snapshot.pending.contains_key(&o.id))
        {
            Suffix::Pending
        } else if options.iter().any(|o| o.choices.len() > 1) {
            Suffix::Chevron
        } else {
            Suffix::None
        };
        Trigger {
            width: suffix.trigger_width(w, &label),
            label,
            suffix,
        }
    }

    fn option_button(
        &self,
        options: &[&ConfigOption],
        model: bool,
        trigger: Option<Trigger>,
        width: f32,
        cx: &mut Cx,
    ) -> Stateful<Div> {
        let more = trigger.is_none();
        let option = options.first().copied();
        let (selector, glyph, caption) = if model {
            (
                if option.is_some() {
                    "assistant-model"
                } else {
                    "assistant-profile"
                },
                "assistant",
                self.model_caption(),
            )
        } else if more {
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
        let Trigger {
            label,
            suffix,
            width: natural,
        } = trigger.unwrap_or_else(|| Trigger {
            label: options
                .iter()
                .map(|o| {
                    format!(
                        "{} · {}",
                        ai_text::config_name(self.settings.english, &o.name),
                        current(self.settings.english, o)
                    )
                })
                .collect::<Vec<_>>()
                .join(" / "),
            suffix: Suffix::None,
            width: TRIGGER,
        });
        let title = if label == caption {
            label.clone()
        } else {
            format!("{caption} · {label}")
        };
        let mut rows = self.group_options(options);
        if model {
            rows.extend(self.settings.profiles().iter().enumerate().map(|(i, p)| {
                MenuRow::new(
                    p.display_name.clone(),
                    Some(brand_icons::harness_glyph(&p.adapter_id, &p.icon_id)),
                    Command::Harness(HarnessChoice::Profile(p.id.clone())),
                )
                .enabled(p.enabled)
                .divider(i == 0 && !options.is_empty())
                .checked(self.settings.agent.active == p.id)
            }));
        }
        // A different profile may finish the old turn, but live option
        // commands must never be issued into an in-flight turn.
        let locked = !model && self.assistant.chat.running();
        let arrow = options.iter().any(|o| o.choices.len() > 1);
        let tint = if locked {
            self.ui().text_muted
        } else {
            self.ui().text_secondary
        };
        row()
            .id(selector)
            .debug_selector(move || selector.into())
            .h(px(TRIGGER))
            .w(px(width))
            .map(|d| keyboard_focus(d, self.theme.mode()))
            .flex_shrink_0()
            .px(px(INSET))
            .rounded(px(4.))
            .gap(px(GAP))
            .text_size(px(FONT))
            .aria_label(title.clone())
            .tooltip(move |w, cx| Tooltip::new(title.clone()).build(w, cx))
            .child(if model {
                self.active_harness_icon(ICON, tint)
                    .debug_selector(|| "assistant-model-icon".into())
            } else {
                chrome::command_icon(glyph, ICON, tint)
            })
            .when(width == TRIGGER, |d| d.justify_center())
            .when(width > TRIGGER, |d| {
                let text = StyledText::new(label);
                #[cfg(test)]
                if model {
                    self.assistant
                        .trigger_layout
                        .replace(Some(text.layout().clone()));
                }
                d.child(
                    div()
                        .debug_selector(move || format!("{selector}-label"))
                        .min_w_0()
                        .whitespace_nowrap()
                        .when(width < natural, |d| d.truncate().text_ellipsis_middle())
                        .child(text),
                )
                .map(|d| match suffix {
                    Suffix::None => d,
                    Suffix::Pending => d.child(div().flex_shrink_0().child("…")),
                    Suffix::Chevron => {
                        d.child(chrome::icon("chevron-down", CHEVRON, tint).flex_shrink_0())
                    }
                })
            })
            .when(locked, |d| {
                d.text_color(rgb(tint))
                    .aria_description(self.t(K::Disabled))
                    .cursor_default()
            })
            .when(
                !locked && !rows.is_empty() && (arrow || model || more),
                |d| {
                    d.cursor_pointer()
                        .tab_index(0)
                        .hover({
                            let bg = self.ui().bg_editor;
                            move |d| d.bg(rgb(bg))
                        })
                        .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                            s.open_menu(ContextMenu::new(e.position(), rows.clone()).above(), w, cx)
                        }))
                },
            )
    }
    pub(in crate::shell) fn assistant_controls(&self, width: f32, w: &Window, cx: &mut Cx) -> Div {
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
        let model = self.trigger(&models, w);
        // Keep the family and variant visible for long custom model IDs.
        // Short names should fit in full or be available via the icon hint.
        let minimum = if model.width > width - TRIGGER - OPTION_GAP {
            use unicode_segmentation::UnicodeSegmentation;
            let parts = model.label.graphemes(true).collect::<Vec<_>>();
            if parts.len() > 12 {
                model
                    .suffix
                    .trigger_width(
                        w,
                        &format!(
                            "{}…{}",
                            parts[..6].concat(),
                            parts[parts.len() - 6..].concat()
                        ),
                    )
                    .min(model.width)
            } else {
                model.width
            }
        } else {
            model.width
        };
        let triggers = controls
            .iter()
            .map(|o| self.trigger(&[o], w))
            .collect::<Vec<_>>();
        let (primary, more) = allocation(
            width,
            model.width,
            minimum,
            triggers.iter().map(|t| t.width),
        );
        let mut bar = row()
            .gap(px(OPTION_GAP))
            .min_w_0()
            .child(self.option_button(&models, true, Some(model), primary, cx));
        if more {
            bar = bar.child(self.option_button(&controls, false, None, TRIGGER, cx));
        } else {
            for (o, trigger) in controls.into_iter().zip(triggers) {
                let width = trigger.width;
                bar = bar.child(self.option_button(&[o], false, Some(trigger), width, cx));
            }
        }
        bar
    }
    pub(in crate::shell) fn usage_pill(&self, u: ContextUsage) -> Stateful<Div> {
        let p = percent(u);
        let ui = self.ui();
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
            .w(px(USAGE_WIDTH))
            .gap(px(3.))
            .h(px(20.))
            .flex_shrink_0()
            .justify_center()
            .rounded(px(4.))
            .bg(rgb(ui.bg_elevated))
            .font_family("monospace")
            .text_size(px(11.5))
            .text_color(rgb(ui.text_secondary))
            .child(usage_ring(p, ui))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(p.map_or(used, |n| format!("{}%", n.floor()))),
            )
    }
}
