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
    #[serde(skip)]
    pub(super) detection: HashMap<String, Option<String>>,
    #[serde(skip)]
    busy: bool,
    #[serde(skip)]
    pub(super) catalogs: HashMap<String, Arc<typeditor_ai::DiscoveredCatalog>>,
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
            detection: HashMap::new(),
            busy: false,
            catalogs: HashMap::new(),
        }
    }
}
fn selected_model<'a>(
    catalog: Option<&'a Arc<typeditor_ai::DiscoveredCatalog>>,
    p: &HarnessProfile,
) -> Option<&'a typeditor_ai::DiscoveredModel> {
    let cat = catalog?;
    let id = if p.default_model.is_empty() {
        cat.default_model.as_deref()?
    } else {
        &p.default_model
    };
    cat.models.iter().find(|m| m.id == id)
}
impl AgentSettings {
    pub(super) fn model(&self, p: &HarnessProfile) -> Option<&typeditor_ai::DiscoveredModel> {
        selected_model(self.catalogs.get(&p.id), p)
    }
    pub(super) fn has_models(&self, p: &HarnessProfile) -> bool {
        self.catalogs
            .get(&p.id)
            .is_some_and(|c| !c.models.is_empty())
    }
    pub(super) fn models(&self, p: &HarnessProfile, default: String) -> Vec<(String, String)> {
        std::iter::once((String::new(), default))
            .chain(
                self.catalogs
                    .get(&p.id)
                    .into_iter()
                    .flat_map(|c| &c.models)
                    .map(|m| (m.id.clone(), m.display_name.clone())),
            )
            .collect()
    }
    pub(super) fn efforts(&self, p: &HarnessProfile) -> &[Effort] {
        let Some(caps) = capabilities(p).filter(|c| c.supports_thinking_effort) else {
            return &[];
        };
        self.model(p)
            .map_or(&caps.supported_efforts, |m| &m.supported_efforts)
    }
    pub(super) fn fast(&self, p: &HarnessProfile) -> bool {
        capabilities(p).is_some_and(|c| c.supports_fast_mode)
            && self.model(p).is_none_or(|m| m.supports_fast_mode)
    }

    pub(super) fn normalize(&mut self) {
        let registry = HarnessRegistry::with_builtins();
        self.profiles = registry.reconcile_profiles(std::mem::take(&mut self.profiles));
        for p in &mut self.profiles {
            if let Some(info) = metadata(p) {
                if !info.caps.supported_protocols.contains(&p.protocol) {
                    p.protocol = info.default_protocol;
                }
                let model = selected_model(self.catalogs.get(&p.id), p);
                let efforts = model.map_or(&info.caps.supported_efforts, |m| &m.supported_efforts);
                if !efforts.contains(&p.effort) {
                    p.effort = model
                        .and_then(|m| m.default_effort)
                        .or_else(|| efforts.first().copied())
                        .unwrap_or(info.default_effort);
                }
                p.fast_mode &=
                    info.caps.supports_fast_mode && model.is_none_or(|m| m.supports_fast_mode);
                if !info.caps.supports_model_selection {
                    p.default_model.clear();
                }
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
    pub(super) fn refresh_changed_profile(&mut self, old: &Self) {
        let Some(p) = self.current() else { return };
        if old.current() != Some(p) {
            let id = p.id.clone();
            self.detection.remove(&id);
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
        self.catalogs.remove(&self.active);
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
            self.catalogs.remove(&self.active);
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
            EditField::AgentArg(i) => p.extra_args.get(i).cloned().unwrap_or_default(),
            EditField::AgentModel => p.default_model.clone(),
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
            available.then(|| "1.0".to_owned()),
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
    pub(in crate::shell) fn model_controls(&self) -> (bool, bool) {
        self.agent.current().map_or((false, false), |p| {
            (!self.agent.efforts(p).is_empty(), self.agent.fast(p))
        })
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
    pub(in crate::shell) fn configure_harness(&mut self, w: &mut Window, cx: &mut Cx) {
        self.settings.dialog.category = Category::Agent;
        self.show(Modal::Settings, w, cx);
    }
    pub(in crate::shell) fn send_unavailable(&self) -> Option<String> {
        if self.session.project.is_none() || self.assistant.origin.is_none() {
            return Some(self.settings.label(L::NeedProject));
        }
        let Some(p) = self.settings.current_profile() else {
            return Some(self.settings.label(L::NoHarness));
        };
        match self.settings.agent.detection.get(&p.id) {
            Some(Some(_)) => None,
            Some(None) => Some(self.t(K::HarnessNotFound).to_string()),
            None => Some(self.settings.label(L::CheckingHarness)),
        }
    }
    pub(in crate::shell) fn detect_harnesses(&mut self, explicit: bool, w: &Window, cx: &mut Cx) {
        if self.settings.agent.busy {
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
                        let version = if explicit {
                            let report = registry.probe_profile(&p);
                            report.available.then(|| report.version.unwrap_or_default())
                        } else if let Some(path) = &p.executable_path {
                            (path.is_absolute() && path.is_file()).then(String::new)
                        } else {
                            registry
                                .get(&p.adapter_id)
                                .and_then(|adapter| adapter.detect())
                                .map(|v| v.version.unwrap_or_default())
                        };
                        {
                            let catalog = if version.is_some() {
                                registry.discover_catalog(&p)
                            } else {
                                Default::default()
                            };
                            (p, version, Arc::new(catalog))
                        }
                    })
                    .collect::<Vec<_>>()
            },
            |s, rows, w, cx| {
                let a = &mut s.settings.agent;
                a.busy = false;
                for (p, v, catalog) in rows {
                    if a.profiles.contains(&p) {
                        a.catalogs.insert(p.id.clone(), catalog);
                        a.detection.insert(p.id, v);
                    }
                }
                a.normalize();
                if s.settings.needs_harness_detection() {
                    s.detect_harnesses(false, w, cx);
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
            c.agent
                .efforts(current)
                .iter()
                .copied()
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
                if id == c.agent.active {
                    self.theme.success_on_selection()
                } else {
                    ui.diagnostic_success
                },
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
    pub(in crate::shell) fn assistant_status(&self) -> Stateful<Div> {
        let a = &self.settings.agent;
        let Some(p) = a.current() else {
            return row()
                .id("no-harness")
                .child(self.settings.label(L::NoHarness));
        };
        let color = if a.detection.get(&p.id).is_some_and(Option::is_some) {
            self.ui().diagnostic_success
        } else {
            self.ui().text_muted
        };
        let status = match a.detection.get(&p.id) {
            Some(Some(version)) => format!("{} {version}", self.t(K::HarnessDetected)),
            None if a.busy => self.settings.label(L::HarnessDetecting),
            _ => self.t(K::HarnessNotFound),
        };
        let hint = format!("{} · {status}", p.display_name);
        row()
            .id("assistant-harness-status")
            .aria_label(hint.clone())
            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
            .child(chrome::icon(icon(p), 16., self.ui().text_primary))
            .child(chrome::icon("dirty", 12., color))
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
            .when(p.is_some_and(|p| !c.agent.efforts(p).is_empty()), |d| {
                d.child(self.field(
                    c.label(L::Reasoning),
                    L::EffortHint,
                    self.effort_picker("agent-effort", cx),
                    narrow,
                ))
            })
    }
    fn harness_column(narrow: bool) -> Pixels {
        px(if narrow { 226. } else { 280. })
    }

    fn harness_fields(&self, narrow: bool, cx: &mut Cx) -> Div {
        let c = &self.settings;
        let mut panel = col().gap_1();
        for (f, title, hint) in [
            (EditField::AgentName, c.label(L::HarnessName), L::NameHint),
            (
                EditField::AgentCommand,
                self.t(K::HarnessExecutablePath),
                L::PathHint,
            ),
            (
                EditField::AgentWorkDir,
                self.t(K::HarnessWorkDir),
                L::PathHint,
            ),
            (
                EditField::AgentModel,
                c.label(L::HarnessModel),
                L::ModelHint,
            ),
        ] {
            if f == EditField::AgentModel
                && !c
                    .agent
                    .current()
                    .and_then(capabilities)
                    .is_some_and(|caps| caps.supports_model_selection)
            {
                continue;
            }
            if f == EditField::AgentModel
                && let Some(p) = c.agent.current()
            {
                let models = c.agent.models(p, c.label(L::SystemDefault));
                let picker = self.select(
                    "catalog-model",
                    p.default_model.clone(),
                    models,
                    cx,
                    |c, v| {
                        if let Some(p) = c.agent.current_mut() {
                            p.default_model = v
                        }
                    },
                );
                panel = panel.child(
                    self.field(
                        title.clone(),
                        hint,
                        col()
                            .debug_selector(|| "agent-model".into())
                            .child(picker)
                            .when(c.agent.busy, |d| {
                                d.child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(self.ui().text_muted))
                                        .child(self.t(K::DiscoveringModels)),
                                )
                            }),
                        narrow,
                    ),
                );
                if p.adapter_id != "custom" {
                    continue;
                }
            }
            let path = matches!(f, EditField::AgentCommand | EditField::AgentWorkDir);
            let controls = row()
                .w(Self::harness_column(narrow))
                .gap_2()
                .child(controls::HarnessInput {
                    profile: c.agent.active.clone(),
                    field: f,
                    value: c.agent.field_value(f),
                    label: title.clone(),
                    shell: cx.weak_entity(),
                    key: format!("harness-{}-{f:?}", c.agent.active).into(),
                    focus: false,
                })
                .when(path, |d| {
                    d.child(
                        self.icon_action(
                            SharedString::from(format!("browse-{f:?}")),
                            "folder",
                            self.t(K::Browse),
                            false,
                            cx,
                            move |s, w, cx| s.browse_harness_path(f, w, cx),
                        )
                        .h(px(30.))
                        .flex_shrink_0(),
                    )
                });
            panel = panel.child(self.field(title, hint, controls, narrow));
        }
        panel
    }
    fn browse_harness_path(&mut self, field: EditField, w: &Window, cx: &mut Cx) {
        let id = self.settings.agent.active.clone();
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
                    && id == s.settings.agent.active
                {
                    s.change_settings(w, cx, move |c| {
                        c.reset_input();
                        c.agent.catalogs.remove(&id);
                        c.agent.detection.remove(&id);
                        if let Some(p) = c.agent.current_mut() {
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
    fn argument_rows(&self, p: &HarnessProfile, narrow: bool, cx: &mut Cx) -> Div {
        let mut list = col().gap_1().w(Self::harness_column(narrow));
        let state = &self.settings.dialog;
        for (i, value) in p.extra_args.iter().enumerate() {
            let key = state.arg_keys[i].clone();
            let label = self.t(K::RemoveArg);
            list = list.child(
                row()
                    .gap(px(6.))
                    .child(controls::HarnessInput {
                        profile: p.id.clone(),
                        field: EditField::AgentArg(i),
                        value: value.clone(),
                        label: format!("{} {}", self.settings.label(L::HarnessArgs), i + 1),
                        shell: cx.weak_entity(),
                        key,
                        focus: state.focus_arg == Some(i),
                    })
                    .child(
                        self.icon_action(
                            ("remove-arg", i),
                            "minus",
                            "",
                            false,
                            cx,
                            move |s, w, cx| s.modify_args(Some(i), w, cx),
                        )
                        .debug_selector(move || format!("remove-arg-{i}"))
                        .size(px(24.))
                        .px_0()
                        .aria_label(label.clone())
                        .tooltip(move |w, cx| Tooltip::new(label.clone()).build(w, cx)),
                    ),
            );
        }
        let controls = list.child(
            row().child(
                self.icon_action(
                    "add-arg",
                    "plus",
                    self.t(K::AddArg),
                    false,
                    cx,
                    |s, w, cx| s.modify_args(None, w, cx),
                )
                .debug_selector(|| "add-arg".into()),
            ),
        );
        self.field(
            self.settings.label(L::HarnessArgs),
            L::ArgsHint,
            controls,
            narrow,
        )
    }
    fn modify_args(&mut self, remove: Option<usize>, w: &mut Window, cx: &mut Cx) {
        self.change_settings(w, cx, |c| {
            let Some(p) = c.agent.current_mut() else {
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
            c.agent.catalogs.remove(&c.agent.active);
            c.agent.detection.remove(&c.agent.active);
        });
    }
    pub(super) fn agent_panel(&self, narrow: bool, cx: &mut Cx) -> Div {
        let c = &self.settings;
        let a = &c.agent;
        let p = a.current();
        col()
            .child(self.harness_browser(narrow, cx))
            .when_some(p, |d, p| {
                let Some(caps) = capabilities(p) else {
                    return d;
                };
                d.child(self.harness_fields(narrow, cx))
                    .child(self.argument_rows(p, narrow, cx))
                    .child(self.field(
                        c.label(L::HarnessProtocol),
                        L::ProtocolHint,
                        if caps.supported_protocols.len() <= 1 {
                            div()
                                .px_2()
                                .py_1()
                                .rounded(px(ROW_RADIUS))
                                .bg(rgb(self.ui().bg_elevated))
                                .child(
                                    protocols(p)
                                        .next()
                                        .map(|(_, label)| label)
                                        .unwrap_or_else(|| c.label(L::Undeclared)),
                                )
                        } else {
                            self.select("protocol", p.protocol, protocols(p), cx, |c, v| {
                                if let Some(p) = c.agent.current_mut() {
                                    p.protocol = v
                                }
                            })
                        },
                        narrow,
                    ))
                    .when(c.agent.fast(p), |d| {
                        d.child(self.toggle(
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
    dsh.default_model = "unavailable".into();
    cfg.normalize();
    assert!(cfg.current().unwrap().enabled);
    let codex = cfg.profiles.iter().find(|p| p.id == "codex").unwrap();
    assert_ne!(codex.protocol, ProtocolKind::Acp);
    assert!(protocols(codex).all(|(p, _)| p != ProtocolKind::Acp));
    assert!(cfg.enabled_profiles().all(|p| p.id != "codex"));
    let p = cfg.profiles.iter().find(|p| p.id == "dsh").unwrap();
    assert!(capabilities(p).unwrap().supports_model_selection);
    cfg.catalogs.insert(
        "dsh".into(),
        Arc::new(typeditor_ai::DiscoveredCatalog {
            models: vec![typeditor_ai::DiscoveredModel {
                id: p.default_model.clone(),
                display_name: "Test".into(),
                supported_efforts: vec![Effort::Medium],
                default_effort: Some(Effort::Medium),
                supports_fast_mode: false,
            }],
            ..Default::default()
        }),
    );
    cfg.normalize();
    let dsh = cfg.profiles.iter().find(|p| p.id == "dsh").unwrap();
    assert_eq!(dsh.effort, Effort::Medium);
    assert!(!cfg.fast(dsh));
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
            s.assistant
                .draft
                .update(cx, |d, cx| d.set_value("Draft", w, cx));
            cx.notify();
        })
    });
    v.run_until_parked();
    assert!(v.debug_bounds("send-unavailable").is_some());
    assert!(v.debug_bounds("send-chat").is_none());
    assert!(v.debug_bounds("assistant-model").is_some());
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
            assert_eq!(s.send_unavailable(), Some(s.settings.label(L::NoHarness)));
            s.assistant.origin = None;
            assert_eq!(s.send_unavailable(), Some(s.settings.label(L::NeedProject)));
        })
    });
    app.quit();
}
