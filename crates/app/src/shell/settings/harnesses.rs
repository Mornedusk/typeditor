//! Saved adapter profiles are shared by the assistant, settings and JSONL.
use super::*;
use Label as L;
use typeditor_ai::{
    HarnessCapabilities, HarnessProfile, HarnessRegistry, ProtocolKind, ThinkingEffort as Effort,
};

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
        let registry = HarnessRegistry::with_builtins();
        self.profiles = registry.reconcile_profiles(std::mem::take(&mut self.profiles));
        for p in &mut self.profiles {
            if let Some(info) = metadata(p) {
                if !info.protocols.contains(&p.protocol) {
                    p.protocol = info.default_protocol;
                }
                let efforts = &info.caps.supported_efforts;
                if !efforts.contains(&p.effort)
                    && let Some(&first) = efforts.first()
                {
                    p.effort = first;
                }
                p.fast_mode &= info.caps.supports_fast_mode;
            }
        }
        if !self
            .profiles
            .iter()
            .any(|p| p.id == self.active && p.enabled)
        {
            self.active = self
                .profiles
                .iter()
                .find(|p| p.enabled)
                .map(|p| p.id.clone())
                .unwrap_or_default();
        }
    }
    pub(super) fn current(&self) -> Option<&HarnessProfile> {
        self.profiles
            .iter()
            .find(|p| p.id == self.active && p.enabled)
    }
    pub(super) fn current_mut(&mut self) -> Option<&mut HarnessProfile> {
        self.profiles
            .iter_mut()
            .find(|p| p.id == self.active && p.enabled)
    }
    fn enabled_profiles(&self) -> impl Iterator<Item = &HarnessProfile> {
        self.profiles.iter().filter(|p| p.enabled)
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
        let Some(p) = self.current() else { return };
        if p.builtin {
            if let Some(default) = HarnessRegistry::with_builtins().get(&p.adapter_id)
                && let Some(profile) = self.current_mut()
            {
                *profile = default.default_profile()
            }
        } else {
            self.profiles.retain(|p| p.id != self.active);
            self.normalize();
        }
    }
    pub(super) fn edit_field(&mut self, field: EditField, value: &str) -> bool {
        let Some(p) = self.current_mut() else {
            return false;
        };
        match field {
            EditField::AgentCommand
                if value.len() <= 4096 && !value.chars().any(char::is_control) =>
            {
                p.executable_path = (!value.is_empty()).then(|| value.into())
            }
            EditField::AgentName if !value.is_empty() => p.display_name = value.into(),
            EditField::AgentWorkDir => p.working_dir = (!value.is_empty()).then(|| value.into()),
            EditField::AgentModel => p.default_model = value.into(),
            EditField::AgentArgs => {
                let Ok(args) = serde_json::from_str::<Vec<String>>(value) else {
                    return false;
                };
                p.extra_args = args;
            }
            _ => return false,
        }
        if matches!(
            field,
            EditField::AgentCommand | EditField::AgentArgs | EditField::AgentWorkDir
        ) {
            self.detection.remove(&self.active);
        }
        true
    }
    pub(super) fn field_value(&self, f: EditField) -> String {
        let Some(p) = self.current() else {
            return String::new();
        };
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
    pub(in crate::shell) fn detecting(&self) -> bool {
        self.agent.busy
    }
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
// Static adapter metadata is independent of installation probes and profiles.
// A frame should not rebuild every harness and clone its model catalog.
struct Metadata {
    default_protocol: ProtocolKind,
    protocols: Vec<ProtocolKind>,
    caps: HarnessCapabilities,
}
fn metadata(profile: &HarnessProfile) -> Option<&'static Metadata> {
    static META: std::sync::LazyLock<HashMap<&'static str, Metadata>> =
        std::sync::LazyLock::new(|| {
            HarnessRegistry::with_builtins()
                .adapters()
                .iter()
                .map(|a| {
                    let caps = a.capabilities();
                    let default_protocol = a.protocol();
                    let mut protocols = if a.id() == "custom" {
                        vec![
                            ProtocolKind::Acp,
                            ProtocolKind::Cli,
                            ProtocolKind::AppServerJsonl,
                            ProtocolKind::StreamJson,
                        ]
                    } else {
                        vec![default_protocol]
                    };
                    if caps.supports_acp && !protocols.contains(&ProtocolKind::Acp) {
                        protocols.push(ProtocolKind::Acp);
                    }
                    (
                        a.id(),
                        Metadata {
                            default_protocol,
                            protocols,
                            caps,
                        },
                    )
                })
                .collect()
        });
    META.get(profile.adapter_id.as_str())
}
pub(super) fn capabilities(p: &HarnessProfile) -> Option<&'static HarnessCapabilities> {
    metadata(p).map(|info| &info.caps)
}
fn protocols(p: &HarnessProfile) -> impl Iterator<Item = (ProtocolKind, String)> {
    metadata(p)
        .into_iter()
        .flat_map(|m| m.protocols.iter())
        .map(|&v| {
            (
                v,
                match v {
                    ProtocolKind::Acp => "ACP",
                    ProtocolKind::Cli => "CLI",
                    ProtocolKind::AppServerJsonl => "App Server JSONL",
                    ProtocolKind::StreamJson => "Stream JSON",
                }
                .into(),
            )
        })
}
pub(super) fn icon(p: &HarnessProfile) -> &'static str {
    match p.icon_id.as_str() {
        "harness-codex" => "harness-codex",
        "harness-dsh" => "harness-dsh",
        "harness-agy" => "harness-agy",
        _ => "harness-custom",
    }
}
pub(super) fn effort_label(effort: Effort) -> L {
    match effort {
        Effort::Low => L::EffortLow,
        Effort::Medium => L::EffortMedium,
        Effort::High => L::EffortHigh,
        Effort::XHigh => L::EffortXHigh,
    }
}
impl Workbench {
    pub(in crate::shell) fn detect_harnesses(&mut self, explicit: bool, w: &Window, cx: &mut Cx) {
        if self.settings.agent.busy {
            return;
        }
        self.settings.agent.busy = true;
        let profiles = self
            .settings
            .agent
            .enabled_profiles()
            .cloned()
            .collect::<Vec<_>>();
        work(
            w,
            cx,
            move || {
                let registry = HarnessRegistry::with_builtins();
                profiles
                    .into_iter()
                    .map(|p| {
                        let version = if explicit {
                            let report = registry.probe_profile(&p);
                            report.available.then(|| report.version.unwrap_or_default())
                        } else if p.executable_path.is_none() {
                            registry
                                .get(&p.adapter_id)
                                .and_then(|adapter| adapter.detect())
                                .map(|v| v.version.unwrap_or_default())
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
    fn effort_picker(&self, id: &'static str, cx: &mut Cx) -> Div {
        let c = &self.settings;
        let Some(current) = c.agent.current() else {
            return div();
        };
        self.select(
            id,
            current.effort,
            capabilities(current)
                .into_iter()
                .flat_map(|m| m.supported_efforts.iter().copied())
                .map(|v| (v, c.label(effort_label(v)))),
            cx,
            |c, v| {
                if let Some(p) = c.agent.current_mut() {
                    p.effort = v
                }
            },
        )
    }
    fn harness_status(&self, id: &str) -> Div {
        let c = &self.settings;
        let ui = self.ui();
        let (status, color) = match c.agent.detection.get(id) {
            Some(Some(v)) => (
                format!("{} {v}", self.t(K::HarnessDetected)),
                ui.diagnostic_success,
            ),
            None if c.agent.busy => (c.label(L::HarnessDetecting), ui.text_secondary),
            _ => (self.t(K::HarnessNotFound), ui.text_secondary),
        };
        row()
            .flex_shrink_0()
            .text_size(px(12.))
            .text_color(rgb(color))
            .child(chrome::icon("dirty", 16., color))
            .child(status)
    }
    pub(in crate::shell) fn assistant_status(&self) -> Div {
        let a = &self.settings.agent;
        let Some(p) = a.current() else {
            return row().child(self.settings.label(L::NoHarness));
        };
        row()
            .min_w_0()
            .gap_1()
            .child(chrome::icon(icon(p), 16., self.ui().text_secondary))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(p.display_name.clone()),
            )
            .when(a.busy || a.detection.contains_key(&p.id), |d| {
                d.child(self.harness_status(&p.id))
            })
    }
    fn harness_profiles(&self, cx: &mut Cx) -> Stateful<Div> {
        let c = &self.settings;
        let a = &c.agent;
        let ui = self.ui();
        col()
            .id("harness-profiles")
            .gap_1()
            .aria_label(c.label(L::AgentBackend))
            .children(a.profiles.iter().enumerate().map(|(i, profile)| {
                let id = profile.id.clone();
                self.setting(("profile", i), "", a.active == id, cx, move |c| {
                    c.reset_input();
                    if c.profiles().iter().any(|p| p.enabled && p.id == id) {
                        c.agent.active.clone_from(&id)
                    }
                })
                .when(!profile.enabled, |d| d.opacity(0.5).cursor_default())
                .debug_selector(move || format!("harness-profile-{i}"))
                .aria_label(profile.display_name.clone())
                .w_full()
                .gap(px(6.))
                .child(chrome::icon(icon(profile), 16., ui.text_primary))
                .child(div().truncate().child(profile.display_name.clone()))
                .child(spacer())
                .child(self.harness_status(&profile.id))
            }))
    }
    fn harness_browser(&self, narrow: bool, cx: &mut Cx) -> Div {
        let c = &self.settings;
        let a = &c.agent;
        let p = a.current();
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
                    .when_some(p, |d, p| {
                        d.child(self.setting(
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
                        ))
                    }),
            )
            .child(self.harness_profiles(cx))
            .when(p.is_some(), |d| {
                d.child(self.field(
                    c.label(L::Reasoning),
                    L::EffortHint,
                    self.effort_picker("agent-effort", cx),
                    narrow,
                ))
            })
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
                .when(c.dialog.editing == f, |d| d.child(self.edit_control(cx)));
        }
        panel
    }
    pub(super) fn agent_panel(&self, narrow: bool, cx: &mut Cx) -> Div {
        let c = &self.settings;
        let a = &c.agent;
        let p = a.current();
        col()
            .child(self.harness_browser(narrow, cx))
            .when_some(p, |d, p| {
                d.child(self.harness_fields(narrow, cx))
                    .child(self.field(
                        c.label(L::HarnessProtocol),
                        L::BackendHint,
                        self.select("protocol", p.protocol, protocols(p), cx, |c, v| {
                            if let Some(p) = c.agent.current_mut() {
                                p.protocol = v
                            }
                        }),
                        narrow,
                    ))
                    .child(self.toggle(
                        c.label(L::Fast),
                        L::FastHint,
                        p.fast_mode,
                        narrow,
                        cx,
                        |s, w, cx| {
                            s.change_settings(w, cx, |c| {
                                if let Some(p) = c.agent.current_mut() {
                                    p.fast_mode = !p.fast_mode
                                }
                            })
                        },
                    ))
            })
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
    let initial = a.current().unwrap().clone();
    a.current_mut().unwrap().fast_mode = !initial.fast_mode;
    a.reset_or_remove();
    assert_eq!(a.current().unwrap(), &initial);
    a.add("写作".into());
    a.current_mut().unwrap().extra_args = vec!["two words".into()];
    a.detection.insert(a.active.clone(), Some("v1".into()));
    let mut b: AgentSettings = serde_json::from_str(&serde_json::to_string(&a)?)?;
    b.normalize();
    assert!(b.detection.is_empty());
    assert_eq!(b.current().unwrap(), a.current().unwrap());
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

#[::core::prelude::v1::test]
fn active_and_options_follow_adapter_capabilities() {
    let mut cfg = AgentSettings::default();
    cfg.current_mut().unwrap().protocol = ProtocolKind::Acp;
    cfg.current_mut().unwrap().enabled = false;
    let dsh = cfg.profiles.iter_mut().find(|p| p.id == "dsh").unwrap();
    dsh.effort = Effort::XHigh;
    cfg.normalize();
    assert!(cfg.current().unwrap().enabled);
    let codex = cfg.profiles.iter().find(|p| p.id == "codex").unwrap();
    assert_ne!(codex.protocol, ProtocolKind::Acp);
    assert!(protocols(codex).all(|(p, _)| p != ProtocolKind::Acp));
    assert_ne!(
        cfg.profiles.iter().find(|p| p.id == "dsh").unwrap().effort,
        Effort::XHigh
    );
    assert!(cfg.enabled_profiles().all(|p| p.id != "codex"));
    for p in &mut cfg.profiles {
        p.enabled = false;
    }
    cfg.normalize();
    assert!(cfg.current().is_none());
    assert_eq!(cfg.enabled_profiles().count(), 0);
}
