//! Capability-aware menus for the compact composer footer.
use super::harnesses::{capabilities, effort_label, icon};
use super::*;
use crate::shell::assistant::{ComposerLayout, GAP, ICON_BUTTON, MENU_BUTTON};
use crate::shell::menus::{Command, ContextMenu, MenuRow};
use Label as L;
use gpui_component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
};
use typeditor_ai::ThinkingEffort as Effort;
use typeditor_theme::contracts::TAB_RADIUS;

#[derive(Clone)]
pub(in crate::shell) enum HarnessChoice {
    Profile(String),
    Model(String, String),
    Effort(String, Effort),
}

impl Workbench {
    pub(in crate::shell) fn select_harness(
        &mut self,
        choice: HarnessChoice,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.change_settings(w, cx, move |c| match choice {
            HarnessChoice::Profile(id) if c.profiles().iter().any(|p| p.id == id && p.enabled) => {
                c.reset_input();
                c.agent.active = id;
            }
            HarnessChoice::Model(id, model) if c.agent.active == id => {
                if let Some(p) = c.agent.current_mut() {
                    p.default_model = model
                }
            }
            HarnessChoice::Effort(id, effort)
                if c.agent.active == id
                    && c.agent
                        .current()
                        .and_then(capabilities)
                        .is_some_and(|caps| caps.supported_efforts.contains(&effort)) =>
            {
                if let Some(p) = c.agent.current_mut() {
                    p.effort = effort
                }
            }
            _ => {}
        });
    }

    fn model_menu(&self) -> Vec<MenuRow> {
        let a = &self.settings.agent;
        let Some(current) = a.current() else {
            return Vec::new();
        };
        let profiles = self.settings.profiles().iter().map(|p| {
            MenuRow::new(
                p.display_name.clone(),
                Some(icon(p)),
                Command::Harness(HarnessChoice::Profile(p.id.clone())),
            )
            .checked(p.id == a.active)
            .enabled(p.enabled)
        });
        let offered = capabilities(current)
            .into_iter()
            .flat_map(|caps| caps.default_models.iter().cloned());
        let models = self
            .settings
            .profiles()
            .iter()
            .filter(|v| v.enabled && v.adapter_id == current.adapter_id)
            .map(|v| v.default_model.clone())
            .chain(offered)
            .chain([String::new()])
            .collect::<std::collections::BTreeSet<_>>();
        profiles
            .chain(models.into_iter().enumerate().map(|(i, model)| {
                let label = if model.is_empty() {
                    self.settings.label(L::SystemDefault)
                } else {
                    model.clone()
                };
                let checked = model == current.default_model;
                MenuRow::new(
                    label,
                    None,
                    Command::Harness(HarnessChoice::Model(a.active.clone(), model)),
                )
                .divider(i == 0)
                .checked(checked)
            }))
            .collect()
    }
    fn effort_menu(&self) -> Vec<MenuRow> {
        let Some(current) = self.settings.agent.current() else {
            return Vec::new();
        };
        capabilities(current)
            .into_iter()
            .flat_map(|c| c.supported_efforts.iter())
            .map(|&effort| {
                MenuRow::new(
                    self.settings.label(effort_label(effort)),
                    Some("brain"),
                    Command::Harness(HarnessChoice::Effort(current.id.clone(), effort)),
                )
                .checked(current.effort == effort)
            })
            .collect()
    }

    fn assistant_menu_button(
        &self,
        id: &'static str,
        glyph: &'static str,
        width: f32,
        label: String,
        tip: String,
    ) -> Button {
        let tint = self.ui().text_secondary;
        Button::new(id)
            .ghost()
            .small()
            .compact()
            .h(px(ICON_BUTTON))
            .w(px(width))
            .px_0()
            .rounded(px(TAB_RADIUS))
            .tooltip(tip.clone())
            .accessibility_label(tip)
            .child(
                row()
                    .min_w_0()
                    .w_full()
                    .justify_center()
                    .child(chrome::icon(glyph, 16., tint).flex_shrink_0())
                    .when(width > MENU_BUTTON, |d| {
                        d.child(div().min_w_0().mx(px(4.)).truncate().child(label))
                    })
                    .child(chrome::icon("chevron-down", 12., tint).flex_shrink_0()),
            )
    }

    pub(in crate::shell) fn assistant_controls(&self, layout: &ComposerLayout, cx: &mut Cx) -> Div {
        let c = &self.settings;
        let Some(p) = c.agent.current() else {
            return div();
        };
        let caps = capabilities(p);
        let effort_enabled =
            caps.is_some_and(|a| a.supports_thinking_effort && !a.supported_efforts.is_empty());
        let fast_enabled = caps.is_some_and(|a| a.supports_fast_mode);
        let model = if p.default_model.is_empty() {
            c.label(L::SystemDefault)
        } else {
            p.default_model.clone()
        };
        let effort = c.label(effort_label(p.effort));
        let title = format!("{} · {}", p.display_name, model);
        let model_button =
            self.assistant_menu_button("assistant-model", icon(p), layout.model, model, title);
        let tip = if effort_enabled {
            format!("{} · {effort}", c.label(L::Reasoning))
        } else {
            c.label(L::UnsupportedOption)
        };
        let effort_button = self
            .assistant_menu_button("assistant-effort", "brain", layout.effort, effort, tip)
            .disabled(!effort_enabled);
        row()
            .gap(px(GAP))
            .flex_shrink_0()
            .child(
                div()
                    .debug_selector(|| "assistant-model".into())
                    .w(px(layout.model))
                    .h(px(ICON_BUTTON))
                    .child(
                        model_button.on_click(cx.listener(|s, e: &ClickEvent, w, cx| {
                            s.open_menu(
                                ContextMenu::new(e.position(), s.model_menu()).above(),
                                w,
                                cx,
                            )
                        })),
                    ),
            )
            .child(
                div()
                    .debug_selector(|| "assistant-effort".into())
                    .w(px(layout.effort))
                    .h(px(ICON_BUTTON))
                    .child(
                        effort_button.on_click(cx.listener(|s, e: &ClickEvent, w, cx| {
                            s.open_menu(
                                ContextMenu::new(e.position(), s.effort_menu()).above(),
                                w,
                                cx,
                            )
                        })),
                    ),
            )
            .child(self.fast_button(layout.fast, fast_enabled, p.fast_mode, cx))
    }

    fn fast_button(
        &self,
        width: f32,
        fast_enabled: bool,
        fast_mode: bool,
        cx: &mut Cx,
    ) -> Stateful<Div> {
        let c = &self.settings;
        let fast_tip = c.label(if fast_enabled {
            L::Fast
        } else {
            L::UnsupportedOption
        });
        self.icon_action(
            "assistant-fast",
            "bolt",
            if width > ICON_BUTTON {
                c.label(L::Fast)
            } else {
                String::new()
            },
            fast_enabled && fast_mode,
            cx,
            move |s, w, cx| {
                if fast_enabled {
                    s.change_settings(w, cx, |c| {
                        if let Some(p) = c.agent.current_mut() {
                            p.fast_mode = !p.fast_mode;
                        }
                    });
                }
            },
        )
        .debug_selector(|| "assistant-fast".into())
        .w(px(width))
        .h(px(ICON_BUTTON))
        .px(px(4.))
        .rounded(px(TAB_RADIUS))
        .when(!fast_enabled, |d| d.opacity(0.45).cursor_default())
        .aria_toggled((fast_enabled && fast_mode).into())
        .aria_label(fast_tip.clone())
        .tooltip(move |w, cx| Tooltip::new(fast_tip.clone()).build(w, cx))
    }
}
