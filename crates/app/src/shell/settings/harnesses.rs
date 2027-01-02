//! Saved adapter profiles are shared by the assistant, settings and JSONL.
use super::*;
use crate::shell::chat::ai_text;
use typeditor_ai::{
    ApprovalMode, DetectedInstallation, HarnessCapabilities, HarnessProfile, HarnessRegistry,
    ProbeReport, ProtocolKind, ThinkingEffort as Effort,
};

fn default_full_access() -> ApprovalMode {
    ApprovalMode::FullAccess
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Unverified {
    thought_level: String,
    mode: String,
}
#[derive(Clone)]
enum Detection {
    Configured,
    Installed(DetectedInstallation),
    Probed(ProbeReport),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct AgentSettings {
    pub(super) active: String,
    profiles: Vec<HarnessProfile>,
    pub(super) implicit_selection: bool,
    #[serde(default = "default_full_access")]
    approval_mode: ApprovalMode,
    #[serde(skip)]
    detection: HashMap<String, Option<Detection>>,
    #[serde(skip)]
    busy: bool,
    #[serde(skip)]
    reprobe: bool,
    #[serde(skip)]
    selected: Option<String>,
    defaults: HashMap<String, HashMap<String, String>>,
    unverified: HashMap<String, Unverified>,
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
            approval_mode: default_full_access(),
            detection: HashMap::new(),
            busy: false,
            reprobe: false,
            selected: None,
            defaults: HashMap::new(),
            unverified: HashMap::new(),
        }
    }
}
impl AgentSettings {
    pub(super) fn normalize(&mut self) {
        let registry = HarnessRegistry::with_builtins();
        self.profiles = registry.reconcile_profiles(std::mem::take(&mut self.profiles));
        for p in &mut self.profiles {
            p.approval_mode = self.approval_mode;
            if let Some(info) = metadata(p) {
                if !info.caps.supported_protocols.contains(&p.protocol) {
                    p.protocol = info.default_protocol;
                }
                if !info.caps.supported_efforts.contains(&p.effort) {
                    p.effort = info.default_effort;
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
    pub(super) fn clear_detail(&mut self) {
        self.selected = None
    }
    pub(super) fn detail_id(&self) -> &str {
        self.selected.as_deref().unwrap_or_else(|| {
            if self.active.is_empty() {
                self.profiles.first().map_or("", |p| p.id.as_str())
            } else {
                &self.active
            }
        })
    }
    pub(super) fn detail(&self) -> Option<&HarnessProfile> {
        self.profiles.iter().find(|p| p.id == self.detail_id())
    }
    fn detail_mut(&mut self) -> Option<&mut HarnessProfile> {
        let id = self.detail_id().to_owned();
        self.profiles.iter_mut().find(|p| p.id == id)
    }
    fn select_detail(&mut self, id: String) {
        if let Some(p) = self.profiles.iter().find(|p| p.id == id) {
            if p.enabled {
                self.active.clone_from(&id)
            }
            self.selected = Some(id);
        }
    }
    pub(super) fn toggle_detail(&mut self) {
        if let Some(p) = self.detail_mut() {
            p.enabled = !p.enabled;
            let id = p.id.clone();
            self.select_detail(id)
        }
    }
    pub(super) fn refresh_changed_profile(&mut self, old: &Self) {
        self.detection.retain(|id, _| {
            self.profiles.iter().find(|p| &p.id == id).is_some_and(|p| {
                if self.approval_mode == old.approval_mode {
                    old.profiles.contains(p)
                } else {
                    let mut profile = p.clone();
                    profile.approval_mode = old.approval_mode;
                    old.profiles.contains(&profile)
                }
            })
        });
    }
    pub(super) fn current(&self) -> Option<&HarnessProfile> {
        self.profiles
            .iter()
            .find(|p| p.id == self.active && p.enabled)
    }
    #[cfg(test)]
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
        self.selected = Some(self.active.clone());
        self.profiles.push(
            HarnessRegistry::with_builtins()
                .new_custom_profile(self.active.clone(), format!("{name} {n}")),
        );
    }
    fn reset_detail(&mut self) {
        let id = self.detail_id().to_owned();
        self.defaults.remove(&id);
        self.unverified.remove(&id);
        self.detection.remove(&id);
        if let Some(p) = self.detail_mut()
            && let Some(adapter) = HarnessRegistry::with_builtins().get(&p.adapter_id)
        {
            let original = p.clone();
            *p = adapter.default_profile();
            if !original.builtin {
                p.id = original.id;
                p.display_name = original.display_name;
                p.builtin = false;
            }
            self.select_detail(id);
        }
    }
    fn remove_detail(&mut self) {
        let id = self.detail_id().to_owned();
        let Some(i) = self.profiles.iter().position(|p| p.id == id && !p.builtin) else {
            return;
        };
        self.defaults.remove(&id);
        self.unverified.remove(&id);
        self.detection.remove(&id);
        self.profiles.remove(i);
        self.selected = None;
        if let Some(p) = self
            .profiles
            .get(i.min(self.profiles.len().saturating_sub(1)))
        {
            self.select_detail(p.id.clone());
        }
        self.normalize();
    }
    pub(super) fn edit_field(&mut self, field: EditField, value: &str) -> bool {
        if matches!(field, EditField::AgentReasoning | EditField::AgentMode) {
            let raw = self
                .unverified
                .entry(self.detail_id().to_owned())
                .or_default();
            if field == EditField::AgentReasoning {
                raw.thought_level = value.into()
            } else {
                raw.mode = value.into()
            }
            return true;
        }
        let Some(p) = self.detail_mut() else {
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
            EditField::AgentArg(index) if !value.contains('\0') => {
                if index == p.extra_args.len() {
                    p.extra_args.push(value.into());
                } else if let Some(arg) = p.extra_args.get_mut(index) {
                    *arg = value.into();
                } else {
                    return false;
                }
            }
            _ => return false,
        }
        if matches!(
            field,
            EditField::AgentCommand | EditField::AgentArg(_) | EditField::AgentWorkDir
        ) {
            let id = self.detail_id().to_owned();
            self.detection.remove(&id);
        }
        true
    }
    pub(super) fn field_value(&self, f: EditField) -> String {
        let Some(p) = self.detail() else {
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
            EditField::AgentArg(i) => p.extra_args.get(i).cloned().unwrap_or_default(),
            EditField::AgentModel => p.default_model.clone(),
            EditField::AgentReasoning => self
                .unverified
                .get(self.detail_id())
                .map(|r| r.thought_level.clone())
                .unwrap_or_default(),
            EditField::AgentMode => self
                .unverified
                .get(self.detail_id())
                .map(|r| r.mode.clone())
                .unwrap_or_default(),
            _ => String::new(),
        }
    }
}
impl AppSettings {
    #[cfg(all(test, feature = "desktop", debug_assertions))]
    pub(in crate::shell) fn set_probe_state(&mut self, busy: bool, available: bool) {
        self.agent.busy = busy;
        for p in &self.agent.profiles {
            self.agent.detection.entry(p.id.clone()).or_insert(None);
        }
        self.agent.detection.insert(
            self.agent.active.clone(),
            available.then(|| {
                Detection::Probed(ProbeReport {
                    available,
                    resolved_path: None,
                    version: Some("1.0".to_owned()),
                    code: typeditor_ai::ProbeCode::Available,
                })
            }),
        );
    }

    #[cfg(all(test, feature = "desktop", debug_assertions))]
    pub(in crate::shell) fn clear_probe_results(&mut self) {
        self.agent.detection.clear()
    }
    pub(in crate::shell) fn detecting(&self) -> bool {
        self.agent.busy
    }
    pub(in crate::shell) fn needs_harness_detection(&self) -> bool {
        !self.agent.busy
            && self
                .agent
                .enabled_profiles()
                .any(|p| !self.agent.detection.contains_key(&p.id))
    }
    pub(in crate::shell) fn implicit_selection(&self) -> bool {
        self.agent.implicit_selection
    }
    pub(in crate::shell) fn live_default(&self, o: &typeditor_ai::ConfigOption) -> Option<&str> {
        use typeditor_ai::ConfigCategory::*;
        let a = &self.agent;
        let raw = a.unverified.get(&a.active);
        let value = a
            .defaults
            .get(&a.active)
            .and_then(|m| m.get(&o.id))
            .map(String::as_str)
            .or_else(|| {
                Some(match o.category {
                    Model => a.current()?.default_model.as_str(),
                    ThoughtLevel => raw?.thought_level.as_str(),
                    Mode => raw?.mode.as_str(),
                    _ => return None,
                })
            })?;
        (!value.is_empty() && o.choices.iter().any(|c| c.value == value)).then_some(value)
    }
    pub(in crate::shell) fn current_profile(&self) -> Option<&HarnessProfile> {
        self.agent.current()
    }
    pub(in crate::shell) fn profiles(&self) -> &[HarnessProfile] {
        &self.agent.profiles
    }
}
// Static adapter metadata is independent of installation probes and profiles.
// A frame should not rebuild every harness and clone its model catalog.
struct Metadata {
    default_protocol: ProtocolKind,
    default_effort: Effort,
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
                    (
                        a.id(),
                        Metadata {
                            default_protocol,
                            default_effort: a.default_profile().effort,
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
        .flat_map(|m| m.caps.supported_protocols.iter())
        .map(|&v| {
            (
                v,
                match v {
                    ProtocolKind::Acp => "ACP",
                    ProtocolKind::Cli => "CLI",
                    ProtocolKind::AppServerJsonl => "App Server JSONL",
                }
                .into(),
            )
        })
}
impl Workbench {
    pub(in crate::shell) fn configure_harness(&mut self, w: &mut Window, cx: &mut Cx) {
        self.settings.dialog.category = Category::Agent;
        self.show(Modal::Settings, w, cx);
    }
    pub(in crate::shell) fn notify_harness_settings(&self, cx: &mut App) {
        if let Some(sheet) = &self.overlay.settings {
            App::notify(cx, sheet.entity_id());
        }
    }

    pub(in crate::shell) fn send_unavailable(&self) -> Option<String> {
        if self.session.project.is_none() || self.assistant.origin.is_none() {
            return Some(self.t(K::NeedProject));
        }
        let Some(p) = self.settings.current_profile() else {
            return Some(self.t(K::NoHarness));
        };
        if self.live.connected() || self.live.connecting {
            return None;
        }
        if let Some(reason) = &self.live.error {
            return Some(reason.clone());
        }
        match self.settings.agent.detection.get(&p.id) {
            Some(Some(Detection::Probed(report))) if !report.available => {
                Some(ai_text::probe(&self.tr, report.code).into_owned())
            }
            Some(Some(_)) => None,
            Some(None) => Some(self.t(K::HarnessNotFound)),
            None => Some(self.t(K::CheckingHarness)),
        }
    }
    pub(in crate::shell) fn detect_harnesses(&mut self, explicit: bool, w: &Window, cx: &mut Cx) {
        if self.settings.agent.busy {
            self.settings.agent.reprobe |= explicit;
            return;
        }
        self.settings.agent.busy = true;
        let profiles = self
            .settings
            .agent
            .enabled_profiles()
            .filter(|p| explicit || !self.settings.agent.detection.contains_key(&p.id))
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
                        let detection = if explicit {
                            Some(Detection::Probed(registry.probe_profile(&p)))
                        } else if let Some(path) = &p.executable_path {
                            (path.is_absolute() && path.is_file()).then_some(Detection::Configured)
                        } else {
                            registry
                                .get(&p.adapter_id)
                                .and_then(|adapter| adapter.detect())
                                .map(Detection::Installed)
                        };
                        (p, detection)
                    })
                    .collect::<Vec<_>>()
            },
            |s, rows, w, cx| {
                let a = &mut s.settings.agent;
                a.busy = false;
                for (mut p, v) in rows {
                    p.approval_mode = a.approval_mode;
                    if a.profiles.contains(&p) {
                        a.detection.insert(p.id, v);
                    }
                }
                a.normalize();
                let explicit = std::mem::take(&mut a.reprobe);
                if explicit || s.settings.needs_harness_detection() {
                    s.detect_harnesses(explicit, w, cx);
                }
                s.sync_chat(w, cx);
                s.notify_assistant(cx);
                s.notify_harness_settings(cx);
            },
        );
    }
    fn harness_status(&self, cx: &mut Cx) -> Div {
        let c = &self.settings;
        let id = c.agent.detail_id();
        let versioned = |status: &str, version: Option<&str>| match version {
            Some(version) if !version.is_empty() => self
                .tr
                .text(K::Version)
                .replace("{status}", status)
                .replace("{version}", version),
            _ => status.to_owned(),
        };
        let (ok, text) = match c.agent.detection.get(id) {
            Some(Some(Detection::Configured)) => (Some(true), self.t(K::HarnessDetected)),
            Some(Some(Detection::Installed(entry))) => (
                Some(true),
                versioned(
                    ai_text::installation_source(&self.tr, entry.source),
                    entry.version.as_deref(),
                ),
            ),
            Some(Some(Detection::Probed(report))) => (
                Some(report.available),
                versioned(
                    &ai_text::probe(&self.tr, report.code),
                    report.version.as_deref(),
                ),
            ),
            None if c.agent.busy => (None, self.t(K::HarnessDetecting)),
            None => (None, self.t(K::Unverified)),
            Some(None) => (Some(false), self.t(K::HarnessNotFound)),
        };
        controls::choices()
            .child(self.verification_row(ok, text))
            .when(id == c.agent.active, |d| {
                d.child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(self.ui().text_secondary))
                        .child(self.t(if self.live.connected() {
                            K::Connected
                        } else if self.live.connecting {
                            K::Connecting
                        } else {
                            K::Disconnected
                        })),
                )
            })
            .child(
                self.form_button(
                    "reset-harness",
                    "restore",
                    self.t(K::HarnessReset),
                    true,
                    cx,
                    |s, w, cx| {
                        s.change_settings(w, cx, |c| {
                            c.reset_input();
                            c.agent.reset_detail()
                        });
                        s.detect_harnesses(false, w, cx)
                    },
                )
                .debug_selector(|| "reset-harness".into()),
            )
    }
    pub(super) fn harness_browser(&self, layout: ui::SheetLayout, detail: Div, cx: &mut Cx) -> Div {
        let c = &self.settings;
        let approval = self.property_row(
            layout,
            &catalog::Entry {
                page: Category::Agent,
                section: None,
                field: catalog::Field::Profiles,
                title: self.t(K::AiApprovalMode),
                hint: self.t(K::AiApprovalMode),
                aliases: String::new(),
            },
            self.dropdown(
                "ai-approval-mode",
                c.agent.approval_mode,
                [
                    (ApprovalMode::FullAccess, self.t(K::AiFullAccess)),
                    (ApprovalMode::Ask, self.t(K::AiAsk)),
                ],
                cx,
                |s, mode, w, cx| {
                    s.change_settings(w, cx, |c| c.agent.approval_mode = mode);
                    s.sync_chat(w, cx);
                    s.notify_harness_settings(cx);
                },
            ),
        );
        let removable = c.agent.detail().is_some_and(|p| !p.builtin);
        let actions = row()
            .debug_selector(|| "harness-actions".into())
            .gap(px(2.))
            .child(
                self.form_button(
                    "add",
                    "plus",
                    self.t(K::HarnessAdd),
                    false,
                    cx,
                    |s, w, cx| {
                        let name = s.t(K::HarnessNew);
                        s.change_settings(w, cx, |c| {
                            c.reset_input();
                            c.agent.add(name)
                        })
                    },
                )
                .debug_selector(|| "harness-add".into()),
            )
            .child(
                self.form_button_if(
                    "remove",
                    ("minus", self.t(K::HarnessDelete)),
                    false,
                    (!removable).then_some(K::FixedHarness),
                    cx,
                    |s, w, cx| {
                        s.change_settings(w, cx, |c| {
                            c.reset_input();
                            c.agent.remove_detail()
                        })
                    },
                )
                .debug_selector(|| "harness-remove".into()),
            )
            .child(
                self.form_button(
                    "detect",
                    "retry",
                    self.t(K::HarnessAutoDetect),
                    false,
                    cx,
                    |s, w, cx| s.detect_harnesses(true, w, cx),
                )
                .debug_selector(|| "harness-detect".into()),
            );
        let rows = col()
            .id("harness-profiles")
            .debug_selector(|| "harness-profiles".into())
            .aria_label(self.t(K::AgentBackend))
            .min_h_0()
            .flex_1()
            .overflow_y_scroll()
            .children(c.profiles().iter().enumerate().map(|(i, p)| {
                let id = p.id.clone();
                self.master_item(
                    "harness-profile",
                    i,
                    p.display_name.clone(),
                    id == c.agent.detail_id(),
                    Some(brand_icons::harness_icon(
                        &p.adapter_id,
                        &p.icon_id,
                        14.,
                        self.ui().text_secondary,
                        self.theme.mode() == ThemeMode::Light,
                    )),
                )
                .when(!p.enabled, |d| d.text_color(rgb(self.ui().text_muted)))
                .on_click(cx.listener(move |s, _, w, cx| {
                    s.change_settings(w, cx, |c| {
                        c.reset_input();
                        c.agent.select_detail(id.clone());
                    })
                }))
            }));
        col().gap(px(12.)).child(approval).child(
            self.master_detail(layout, actions, rows, detail)
                .debug_selector(|| "agent-settings".into()),
        )
    }
    fn live_field(&self, o: &typeditor_ai::ConfigOption, cx: &mut Cx) -> Div {
        use typeditor_ai::ConfigCategory::*;
        let c = &self.settings;
        let key = o.id.clone();
        let id = match o.category {
            Model => "agent-model",
            ThoughtLevel => "agent-effort",
            Mode => "agent-mode",
            FastMode => "agent-fast",
            Other(_) => "agent-option",
        };
        let current = o
            .choices
            .iter()
            .find(|v| v.value == o.current_value)
            .map_or(o.current_value.as_str(), |v| {
                ai_text::choice_label(&self.tr, &v.label)
            });
        let options = std::iter::once((String::new(), self.t(K::SystemDefault))).chain(
            o.choices.iter().map(|v| {
                (
                    v.value.clone(),
                    ai_text::choice_label(&self.tr, &v.label).to_owned(),
                )
            }),
        );
        col()
            .gap(px(4.))
            .child(
                div()
                    .id(SharedString::from(format!(
                        "live-{}-{key}-{}",
                        self.live.generation, self.live.snapshot.revision
                    )))
                    .child(self.select(
                        id,
                        c.live_default(o).unwrap_or_default().to_owned(),
                        options,
                        cx,
                        move |cfg, v| {
                            cfg.agent
                                .defaults
                                .entry(cfg.agent.active.clone())
                                .or_default()
                                .insert(key.clone(), v);
                        },
                    )),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(rgb(self.ui().text_secondary))
                    .child(format!("{} {current}", self.t(K::CurrentValue))),
            )
    }
    pub(super) fn harness_control(&self, entry: &catalog::Entry, cx: &mut Cx) -> Div {
        use catalog::Field as F;
        let c = &self.settings;
        let Some(p) = c.agent.detail() else {
            return div();
        };
        let field = match entry.field {
            F::Name => EditField::AgentName,
            F::Command => EditField::AgentCommand,
            F::Directory => EditField::AgentWorkDir,
            F::Model => EditField::AgentModel,
            F::Reasoning => EditField::AgentReasoning,
            F::Mode => EditField::AgentMode,
            F::Detection => return self.harness_status(cx),
            F::Args => return self.argument_rows(p, cx),
            F::Live(i) => return self.live_field(&self.live.snapshot.options[i], cx),
            F::Protocol => {
                let mut protocols = protocols(p);
                if capabilities(p).is_some_and(|c| c.supported_protocols.len() > 1) {
                    return self.select("protocol", p.protocol, protocols, cx, |c, v| {
                        if let Some(p) = c.agent.detail_mut() {
                            p.protocol = v
                        }
                    });
                }
                return row().child(
                    controls::property_frame(
                        row(),
                        self.theme.mode(),
                        self.theme.mode().surfaces().combo_bg,
                    )
                    .debug_selector(|| "protocol".into())
                    .px(px(8.))
                    .text_size(px(12.))
                    .child(
                        protocols
                            .next()
                            .map_or_else(|| self.t(K::Undeclared), |(_, label)| label),
                    ),
                );
            }
            _ => unreachable!(),
        };
        let path = matches!(field, EditField::AgentCommand | EditField::AgentWorkDir);
        let raw = matches!(
            field,
            EditField::AgentModel | EditField::AgentMode | EditField::AgentReasoning
        );
        col()
            .max_w(px(400.))
            .gap(px(4.))
            .when(field == EditField::AgentModel, |d| {
                d.debug_selector(|| "agent-model".into())
            })
            .child(row().child(controls::HarnessInput {
                profile: p.id.clone(),
                field,
                value: c.agent.field_value(field),
                label: entry.title.clone(),
                shell: cx.weak_entity(),
                key: format!("harness-{}-{field:?}", p.id).into(),
                focus: false,
                mode: self.theme.mode(),
                suffix: path.then(|| {
                    self.path_suffix(field, true, cx, move |s, w, cx| {
                        s.browse_harness_path(field, w, cx)
                    })
                }),
            }))
            .when(path, |d| d.child(self.source_choices(field, cx)))
            .when(field == EditField::AgentName && c.dialog.invalid, |d| {
                d.child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(self.ui().diagnostic_error))
                        .child(self.t(K::InvalidSetting)),
                )
            })
            .when(raw, |d| {
                d.child(
                    div()
                        .text_color(rgb(self.ui().text_secondary))
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .child(self.t(K::Unverified)),
                )
            })
    }
    fn browse_harness_path(&mut self, field: EditField, w: &Window, cx: &mut Cx) {
        let id = self.settings.agent.detail_id().to_owned();
        work(
            w,
            cx,
            move || {
                let picker = rfd::FileDialog::new();
                if field == EditField::AgentCommand {
                    picker.pick_file()
                } else {
                    picker.pick_folder()
                }
            },
            move |s, path, w, cx| {
                if let Some(path) = path
                    && id == s.settings.agent.detail_id()
                {
                    s.change_settings(w, cx, move |c| {
                        c.reset_input();

                        c.agent.detection.remove(&id);
                        if let Some(p) = c.agent.detail_mut() {
                            if field == EditField::AgentCommand {
                                p.executable_path = Some(path)
                            } else {
                                p.working_dir = Some(path)
                            }
                        }
                    })
                }
            },
        );
    }
    fn argument_rows(&self, p: &HarnessProfile, cx: &mut Cx) -> Div {
        let state = &self.settings.dialog;
        col()
            .gap(px(6.))
            .max_w(px(400.))
            .children(p.extra_args.iter().enumerate().map(|(i, value)| {
                row()
                    .gap(px(6.))
                    .child(controls::HarnessInput {
                        mode: self.theme.mode(),
                        suffix: None,
                        profile: p.id.clone(),
                        field: EditField::AgentArg(i),
                        value: value.clone(),
                        label: format!("{} {}", self.t(K::HarnessArgs), i + 1),
                        shell: cx.weak_entity(),
                        key: state.arg_keys[i].clone(),
                        focus: state.focus_arg == Some(i),
                    })
                    .child(
                        self.form_button(
                            ("remove-arg", i),
                            "minus",
                            self.t(K::RemoveArg),
                            false,
                            cx,
                            move |s, w, cx| s.modify_args(Some(i), w, cx),
                        )
                        .debug_selector(move || format!("remove-arg-{i}")),
                    )
            }))
            .child(
                row().child(
                    self.form_button(
                        "add-arg",
                        "plus",
                        self.t(K::AddArg),
                        true,
                        cx,
                        |s, w, cx| s.modify_args(None, w, cx),
                    )
                    .debug_selector(|| "add-arg".into()),
                ),
            )
    }
    fn modify_args(&mut self, remove: Option<usize>, w: &mut Window, cx: &mut Cx) {
        self.change_settings(w, cx, |c| {
            let Some(p) = c.agent.detail_mut() else {
                return;
            };
            let d = &mut c.dialog;
            if let Some(i) = remove {
                if i >= p.extra_args.len() {
                    return;
                }
                p.extra_args.remove(i);
                d.arg_keys.remove(i);
                d.focus_arg = p.extra_args.len().checked_sub(1).map(|last| i.min(last));
            } else {
                d.focus_arg = Some(p.extra_args.len());
                p.extra_args.push(String::new());
                d.next_arg += 1;
                d.arg_keys
                    .push(format!("arg-{}-{}", p.id, d.next_arg).into());
            }

            let id = c.agent.detail_id().to_owned();
            c.agent.detection.remove(&id);
        });
    }
}
#[cfg(test)]
#[::core::prelude::v1::test]
fn profiles_round_trip_reconcile_and_reset() -> gpui::Result<()> {
    let mut a = AgentSettings::default();
    let initial = a.current().unwrap().clone();
    a.current_mut().unwrap().fast_mode = !initial.fast_mode;
    a.reset_detail();
    assert_eq!(a.current().unwrap(), &initial);
    a.add("写作".into());
    a.current_mut().unwrap().extra_args = vec!["two words".into()];
    a.detection
        .insert(a.active.clone(), Some(Detection::Configured));
    let mut b: AgentSettings = serde_json::from_str(&serde_json::to_string(&a)?)?;
    b.normalize();
    assert!(b.detection.is_empty());
    assert_eq!(b.current().unwrap(), a.current().unwrap());
    b.remove_detail();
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
    dsh.default_model = "unavailable".into();
    cfg.normalize();
    assert!(cfg.current().unwrap().enabled);
    let codex = cfg.profiles.iter().find(|p| p.id == "codex").unwrap();
    assert_ne!(codex.protocol, ProtocolKind::Acp);
    assert!(protocols(codex).all(|(p, _)| p != ProtocolKind::Acp));
    assert!(cfg.enabled_profiles().all(|p| p.id != "codex"));
    for (id, protocol) in [
        ("agy", ProtocolKind::Acp),
        ("dsh", ProtocolKind::Acp),
        ("custom", ProtocolKind::Cli),
        ("codex", ProtocolKind::AppServerJsonl),
    ] {
        assert_eq!(
            cfg.profiles.iter().find(|p| p.id == id).unwrap().protocol,
            protocol
        );
    }
    for p in &mut cfg.profiles {
        p.enabled = false;
    }
    cfg.normalize();
    assert!(cfg.current().is_none());
    assert_eq!(cfg.enabled_profiles().count(), 0);
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
#[::core::prelude::v1::test]
fn unavailable_chat_has_explicit_copy_and_settings_actions() {
    use crate::shell::tests::{WORKFLOW, project_window};
    let _lane = WORKFLOW.lock();
    let (tmp, app, mut v, shell) = project_window("Hello");
    v.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let a = &mut s.settings.agent;
            a.active = "dsh".into();
            a.detection.remove("dsh");
            a.current_mut().unwrap().executable_path = Some(tmp.0.join("does-not-exist"));
            s.assistant.open = true;
            s.sync_chat(w, cx);
            s.assistant
                .draft
                .update(cx, |d, cx| d.set_value("Draft", w, cx));
            cx.notify();
        })
    });
    v.run_until_parked();
    assert!(v.debug_bounds("send-unavailable").is_some());
    assert!(v.debug_bounds("send-chat").is_none());
    assert!(v.debug_bounds("assistant-model").is_none());
    assert!(v.debug_bounds("assistant-profile").is_some());
    for selector in ["copy-fallback", "configure-chat"] {
        let point = v.debug_bounds(selector).unwrap().center();
        v.simulate_click(point, Default::default());
        v.run_until_parked();
    }
    assert!(v.debug_bounds("agent-model").is_some());
    v.update(|_, cx| {
        shell.update(cx, |s, cx| {
            assert!(s.settings.dialog.category == Category::Agent);
            assert!(matches!(s.overlay.modal, Some(Modal::Settings)));
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some("Draft")
            );
            assert!(s.settings.agent.detection["dsh"].is_none());
            for p in &mut s.settings.agent.profiles {
                p.enabled = false;
            }
            s.settings.agent.normalize();
            s.tr = I18nBundle::with_overrides(
                Locale::EnUs,
                r#"{"NoHarness":"Select a harness","NeedProject":"Open a project"}"#,
            )
            .unwrap();
            assert_eq!(s.send_unavailable().as_deref(), Some("Select a harness"));
            s.assistant.origin = None;
            assert_eq!(s.send_unavailable().as_deref(), Some("Open a project"));
        })
    });
    app.quit();
}
