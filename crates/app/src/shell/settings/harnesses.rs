//! Saved adapter profiles are shared by the assistant, settings and JSONL.
use super::*;
use Label as L;
use typeditor_ai::{HarnessProfile, HarnessRegistry, ProtocolKind, ThinkingEffort as Effort};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct AgentSettings {
    pub(super) active: String,
    profiles: Vec<HarnessProfile>,
    pub(super) implicit_selection: bool,
    pub(super) context_kib: usize,
    #[serde(skip)]
    pub(super) detection: HashMap<String, Option<String>>,
    #[serde(skip)]
    busy: bool,
}
impl Default for AgentSettings {
    fn default() -> Self {
        Self {
            active: "codex".into(),
            profiles: {
                let registry = HarnessRegistry::with_builtins();
                let mut profiles = registry.default_profiles();
                if let Some(custom) = registry.get("custom") {
                    profiles.push(custom.default_profile())
                }
                profiles
            },
            implicit_selection: true,
            context_kib: 32,
            detection: HashMap::new(),
            busy: false,
        }
    }
}
impl AgentSettings {
    pub(super) fn normalize(&mut self) {
        self.profiles =
            HarnessRegistry::with_builtins().reconcile_profiles(std::mem::take(&mut self.profiles));
        if !self.profiles.iter().any(|p| p.id == self.active) {
            self.active = "codex".into()
        }
    }
    fn index(&self) -> usize {
        self.profiles
            .iter()
            .position(|p| p.id == self.active)
            .unwrap_or_default()
    }
    pub(super) fn current(&self) -> &HarnessProfile {
        &self.profiles[self.index()]
    }
    pub(super) fn current_mut(&mut self) -> &mut HarnessProfile {
        let i = self.index();
        &mut self.profiles[i]
    }
    fn add(&mut self, name: String) {
        let mut n = 1;
        while self.profiles.iter().any(|p| p.id == format!("custom-{n}")) {
            n += 1;
        }
        self.active = format!("custom-{n}");
        self.profiles.push(
            HarnessRegistry::with_builtins()
                .new_custom_profile(self.active.clone(), format!("{name} {n}")),
        );
    }
    fn reset_or_remove(&mut self) {
        self.detection.remove(&self.active);
        if self.current().builtin {
            if let Some(default) = HarnessRegistry::with_builtins().get(&self.active) {
                *self.current_mut() = default.default_profile()
            }
        } else {
            self.profiles.remove(self.index());
            self.active = "codex".into()
        }
    }
    pub(super) fn field_value(&self, f: EditField) -> String {
        let p = self.current();
        match f {
            EditField::AgentName => p.display_name.clone(),
            EditField::AgentCommand => p
                .executable_path
                .as_deref()
                .unwrap_or(Path::new(""))
                .display()
                .to_string(),
            EditField::AgentWorkDir => p
                .working_dir
                .as_deref()
                .unwrap_or(Path::new(""))
                .display()
                .to_string(),
            EditField::AgentArgs => serde_json::to_string(&p.extra_args).unwrap_or_default(),
            EditField::AgentModel => p.default_model.clone(),
            _ => String::new(),
        }
    }
}
impl AppSettings {
    pub(in crate::shell) fn needs_harness_detection(&self) -> bool {
        self.agent.detection.is_empty() && !self.agent.busy
    }
    pub(in crate::shell) fn context_options(&self) -> (bool, usize) {
        (self.agent.implicit_selection, self.agent.context_kib * 1024)
    }
    pub(in crate::shell) fn profiles(&self) -> &[HarnessProfile] {
        &self.agent.profiles
    }
}
fn icon(p: &HarnessProfile) -> &'static str {
    match p.icon_id.as_str() {
        "harness-codex" => "harness-codex",
        "harness-dsh" => "harness-dsh",
        "harness-agy" => "harness-agy",
        _ => "harness-custom",
    }
}
impl Workbench {
    pub(in crate::shell) fn detect_harnesses(&mut self, explicit: bool, w: &Window, cx: &mut Cx) {
        if self.settings.agent.busy {
            return;
        }
        self.settings.agent.busy = true;
        let profiles = self.settings.profiles().to_vec();
        work(
            w,
            cx,
            move || {
                let registry = HarnessRegistry::with_builtins();
                let found: HashMap<_, _> = registry.detect_all().into_iter().collect();
                profiles
                    .into_iter()
                    .map(|p| {
                        let version = if explicit {
                            let report = registry.probe_profile(&p);
                            report.available.then(|| report.version.unwrap_or_default())
                        } else if p.executable_path.is_none() {
                            found
                                .get(&p.adapter_id)
                                .and_then(Option::as_ref)
                                .map(|v| v.version.clone().unwrap_or_default())
                        } else {
                            None
                        };
                        (p, version)
                    })
                    .collect::<Vec<_>>()
            },
            |s, rows, _, cx| {
                let a = &mut s.settings.agent;
                a.busy = false;
                for (p, v) in rows {
                    if a.profiles.contains(&p) {
                        a.detection.insert(p.id, v);
                    }
                }
                cx.notify()
            },
        );
    }
    fn profile_picker(&self, id: &'static str, cx: &mut Cx) -> Div {
        let a = &self.settings.agent;
        self.select(
            id,
            a.active.clone(),
            a.profiles
                .iter()
                .map(|p| (p.id.clone(), p.display_name.clone())),
            cx,
            |c, id| {
                c.reset_input();
                c.agent.active = id
            },
        )
    }
    fn effort_picker(&self, id: &'static str, cx: &mut Cx) -> Div {
        let c = &self.settings;
        self.select(
            id,
            c.agent.current().effort,
            [
                (Effort::Low, L::EffortLow),
                (Effort::Medium, L::EffortMedium),
                (Effort::High, L::EffortHigh),
                (Effort::XHigh, L::EffortXHigh),
            ]
            .map(|(v, l)| (v, c.label(l))),
            cx,
            |c, v| c.agent.current_mut().effort = v,
        )
    }
    pub(in crate::shell) fn assistant_controls(&self, cx: &mut Cx) -> Div {
        let c = &self.settings;
        let p = c.agent.current();
        let offered = HarnessRegistry::with_builtins()
            .get(&p.adapter_id)
            .map(|adapter| adapter.capabilities().default_models)
            .unwrap_or_default();
        let models = c
            .profiles()
            .iter()
            .filter(|v| v.adapter_id == p.adapter_id)
            .map(|v| v.default_model.clone())
            .chain(offered)
            .chain([String::new()])
            .collect::<std::collections::BTreeSet<_>>();
        // Two controls per line in narrow docks, one row when space permits.
        let compact = |control: Div, width| control.min_w_0().w(px(width)).max_w(relative(0.48));
        row()
            .flex_wrap()
            .gap_1()
            .child(compact(self.profile_picker("assistant-profile", cx), 130.))
            .child(compact(
                self.select(
                    "assistant-model",
                    p.default_model.clone(),
                    models.into_iter().map(|v| {
                        let label = if v.is_empty() {
                            c.label(L::SystemDefault)
                        } else {
                            v.clone()
                        };
                        (v, label)
                    }),
                    cx,
                    |c, v| c.agent.current_mut().default_model = v,
                ),
                160.,
            ))
            .child(compact(self.effort_picker("assistant-effort", cx), 114.))
            .child(compact(
                self.select(
                    "assistant-fast",
                    p.fast_mode,
                    [(true, c.label(L::Fast)), (false, c.label(L::SystemDefault))],
                    cx,
                    |c, v| c.agent.current_mut().fast_mode = v,
                ),
                130.,
            ))
    }
    fn harness_browser(&self, narrow: bool, cx: &mut Cx) -> Div {
        let c = &self.settings;
        let a = &c.agent;
        let p = a.current();
        let ui = self.ui();
        col()
            .debug_selector(|| "agent-settings".into())
            .gap_1()
            .child(
                row()
                    .gap_1()
                    .flex_wrap()
                    .child(self.icon_action(
                        "detect",
                        "retry",
                        self.t(K::HarnessAutoDetect),
                        a.busy,
                        cx,
                        |s, w, cx| s.detect_harnesses(true, w, cx),
                    ))
                    .child(self.setting("add", self.t(K::HarnessAdd), false, cx, |c| {
                        c.reset_input();
                        c.agent.add(c.label(L::HarnessNew))
                    }))
                    .child(self.setting(
                        "remove",
                        if p.builtin {
                            c.label(L::HarnessReset)
                        } else {
                            self.t(K::HarnessDelete)
                        },
                        false,
                        cx,
                        |c| {
                            c.reset_input();
                            c.agent.reset_or_remove()
                        },
                    )),
            )
            .child(
                col()
                    .id("harness-profiles")
                    .gap_1()
                    .aria_label(c.label(L::AgentBackend))
                    .children(a.profiles.iter().enumerate().map(|(i, profile)| {
                        let id = profile.id.clone();
                        let (status, color) = match a.detection.get(&id) {
                            Some(Some(v)) => (
                                format!("{} {v}", self.t(K::HarnessDetected)),
                                ui.diagnostic_success,
                            ),
                            None if a.busy => (c.label(L::HarnessDetecting), ui.text_secondary),
                            _ => (self.t(K::HarnessNotFound), ui.text_secondary),
                        };
                        self.setting(("profile", i), "", a.active == id, cx, move |c| {
                            c.reset_input();
                            c.agent.active.clone_from(&id)
                        })
                        .debug_selector(move || format!("harness-profile-{i}"))
                        .aria_label(profile.display_name.clone())
                        .w_full()
                        .gap(px(6.))
                        .child(chrome::icon(icon(profile), 16., ui.text_primary))
                        .child(div().truncate().child(profile.display_name.clone()))
                        .child(spacer())
                        .child(
                            row()
                                .flex_shrink_0()
                                .text_size(px(12.))
                                .text_color(rgb(color))
                                .child(chrome::icon("dirty", 16., color))
                                .child(status),
                        )
                    })),
            )
            .child(self.field(
                c.label(L::Reasoning),
                L::EffortHint,
                self.effort_picker("agent-effort", cx),
                narrow,
            ))
    }
    fn harness_fields(&self, narrow: bool, cx: &mut Cx) -> Div {
        let c = &self.settings;
        let a = &c.agent;
        let mut panel = col().gap_1();
        for (f, title) in [
            (EditField::AgentName, c.label(L::HarnessName)),
            (EditField::AgentCommand, self.t(K::HarnessExecutablePath)),
            (EditField::AgentWorkDir, self.t(K::HarnessWorkDir)),
            (EditField::AgentArgs, c.label(L::HarnessArgs)),
            (EditField::AgentModel, c.label(L::HarnessModel)),
        ] {
            let value = a.field_value(f);
            panel = panel
                .child(
                    self.field(
                        title,
                        L::PathHint,
                        self.edit_field(
                            f,
                            if value.is_empty() {
                                c.label(L::SystemDefault)
                            } else {
                                value
                            },
                            cx,
                        )
                        .w(px(220.))
                        .truncate(),
                        narrow,
                    ),
                )
                .when(c.editing == f, |d| d.child(self.edit_control(cx)));
        }
        panel
    }
    pub(super) fn agent_panel(&self, narrow: bool, cx: &mut Cx) -> Div {
        let c = &self.settings;
        let a = &c.agent;
        let p = a.current();
        col()
            .child(self.harness_browser(narrow, cx))
            .child(self.harness_fields(narrow, cx))
            .child(
                self.field(
                    c.label(L::HarnessProtocol),
                    L::BackendHint,
                    self.select(
                        "protocol",
                        p.protocol,
                        [
                            (ProtocolKind::Acp, "ACP"),
                            (ProtocolKind::Cli, "CLI"),
                            (ProtocolKind::AppServerJsonl, "App Server JSONL"),
                            (ProtocolKind::StreamJson, "Stream JSON"),
                        ]
                        .map(|(v, l)| (v, l.into())),
                        cx,
                        |c, v| c.agent.current_mut().protocol = v,
                    ),
                    narrow,
                ),
            )
            .child(self.toggle(
                c.label(L::Fast),
                L::FastHint,
                p.fast_mode,
                narrow,
                cx,
                |s, w, cx| {
                    s.change_settings(w, cx, |c| {
                        let p = c.agent.current_mut();
                        p.fast_mode = !p.fast_mode
                    })
                },
            ))
            .child(self.toggle(
                c.label(L::AutoSelection),
                L::AutoHint,
                a.implicit_selection,
                narrow,
                cx,
                |s, w, cx| {
                    s.change_settings(w, cx, |c| {
                        c.agent.implicit_selection = !c.agent.implicit_selection
                    })
                },
            ))
            .child(self.field(
                c.label(L::ContextLimit),
                L::BudgetHint,
                self.select(
                    "agent-budget",
                    a.context_kib,
                    [16, 32, 64, 128].map(|v| (v, format!("{v} KiB"))),
                    cx,
                    |c, v| c.agent.context_kib = v,
                ),
                narrow,
            ))
    }
}
#[cfg(test)]
#[::core::prelude::v1::test]
fn profiles_round_trip_reconcile_and_reset() -> gpui::Result<()> {
    let mut a = AgentSettings::default();
    let initial = a.current().clone();
    a.current_mut().fast_mode = !initial.fast_mode;
    a.reset_or_remove();
    assert_eq!(a.current(), &initial);
    a.add("写作".into());
    a.current_mut().extra_args = vec!["two words".into()];
    a.detection.insert(a.active.clone(), Some("v1".into()));
    let mut b: AgentSettings = serde_json::from_str(&serde_json::to_string(&a)?)?;
    b.normalize();
    assert!(b.detection.is_empty());
    assert_eq!(b.current(), a.current());
    b.reset_or_remove();
    assert_eq!(b.profiles.len(), 4);
    assert!(
        !HarnessRegistry::with_builtins()
            .probe_profile(
                &HarnessRegistry::with_builtins()
                    .new_custom_profile("sample".into(), "test".into())
            )
            .available
    );
    Ok(())
}
