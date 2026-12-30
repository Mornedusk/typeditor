//! Saved adapter profiles are shared by the assistant, settings and JSONL.
use super::*;
use Label as L;
use typeditor_ai::{
    HarnessCapabilities, HarnessProfile, HarnessRegistry, ProtocolKind, ThinkingEffort as Effort,
};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Unverified {
    thought_level: String,
    mode: String,
}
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
            detection: HashMap::new(),
            busy: false,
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
        self.defaults.remove(&self.active);
        self.unverified.remove(&self.active);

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
        if matches!(field, EditField::AgentReasoning | EditField::AgentMode) {
            let raw = self.unverified.entry(self.active.clone()).or_default();
            if field == EditField::AgentReasoning {
                raw.thought_level = value.into()
            } else {
                raw.mode = value.into()
            }
            return true;
        }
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
            EditField::AgentReasoning => self
                .unverified
                .get(&self.active)
                .map(|r| r.thought_level.clone())
                .unwrap_or_default(),
            EditField::AgentMode => self
                .unverified
                .get(&self.active)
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
pub(super) fn icon(p: &HarnessProfile) -> &'static str {
    match p.icon_id.as_str() {
        "harness-codex" => "harness-codex",
        "harness-dsh" => "harness-dsh",
        "harness-agy" => "harness-agy",
        _ => "harness-custom",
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
        if self.live.connected() || self.live.connecting {
            return None;
        }
        if let Some(reason) = &self.live.error {
            return Some(reason.clone());
        }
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
                        (p, version)
                    })
                    .collect::<Vec<_>>()
            },
            |s, rows, w, cx| {
                let a = &mut s.settings.agent;
                a.busy = false;
                for (p, v) in rows {
                    if a.profiles.contains(&p) {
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
    fn harness_status(&self, id: &str) -> Div {
        let c = &self.settings;
        let ui = self.ui();
        let status = |text: String, color| {
            row()
                .gap(px(5.))
                .text_size(px(12.))
                .text_color(rgb(color))
                .child(div().size(px(6.)).rounded(px(3.)).bg(rgb(color)))
                .child(text)
        };
        let (label, ink) = match c.agent.detection.get(id) {
            Some(Some(_)) => (self.t(K::HarnessDetected), ui.text_secondary),
            None if c.agent.busy => (c.label(L::HarnessDetecting), ui.text_secondary),
            _ => (self.t(K::HarnessNotFound), ui.text_secondary),
        };
        row()
            .gap(px(12.))
            .flex_shrink_0()
            .child(status(label, ink))
            .when(id == c.agent.active, |d| {
                let (label, ink) = if self.live.connected() {
                    (L::Connected, ui.text_secondary)
                } else if self.live.connecting {
                    (L::Connecting, ui.text_secondary)
                } else {
                    (L::Disconnected, ui.text_muted)
                };
                d.child(status(c.label(label), ink))
            })
    }

    fn harness_profiles(&self, cx: &mut Cx) -> Stateful<Div> {
        let c = &self.settings;
        let ui = self.ui();
        let s = self.theme.mode().surfaces();
        col()
            .id("harness-profiles")
            .debug_selector(|| "harness-profiles".into())
            .max_w(px(440.))
            .gap(px(2.))
            .aria_label(c.label(L::AgentBackend))
            .children(c.profiles().iter().enumerate().map(|(i, profile)| {
                let id = profile.id.clone();
                let active = c.agent.active == id;
                let version = c
                    .agent
                    .detection
                    .get(&id)
                    .and_then(Option::as_deref)
                    .unwrap_or_default();
                let hint = format!("{} {version}", profile.display_name);
                row()
                    .id(("profile", i))
                    .debug_selector(move || format!("harness-profile-{i}"))
                    .role(Role::ListBoxOption)
                    .aria_selected(active)
                    .aria_label(profile.display_name.clone())
                    .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                    .relative()
                    .h(px(26.))
                    .flex_shrink_0()
                    .px(px(8.))
                    .rounded(px(ROW_RADIUS))
                    .gap(px(6.))
                    .when(active, |d| {
                        d.bg(rgb(s.active_bg(ui.bg_editor))).child(
                            div()
                                .absolute()
                                .left(px(3.))
                                .top(px(6.))
                                .w(px(2.))
                                .h(px(14.))
                                .rounded(px(1.))
                                .bg(rgb(s.blue)),
                        )
                    })
                    .when(!active, |d| d.hover(move |d| d.bg(rgb(ui.bg_elevated))))
                    .when(profile.enabled, |d| {
                        d.tab_index(0)
                            .cursor_pointer()
                            .focus_visible(move |d| {
                                d.border_2().border_color(rgb(s.blue)).px(px(6.))
                            })
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.change_settings(w, cx, |c| {
                                    if c.profiles().iter().any(|p| p.enabled && p.id == id) {
                                        c.reset_input();
                                        c.agent.active.clone_from(&id);
                                    }
                                })
                            }))
                    })
                    .child(chrome::icon(icon(profile), 16., ui.text_secondary).flex_shrink_0())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .mr(px(6.))
                            .truncate()
                            .child(profile.display_name.clone()),
                    )
                    .child(self.harness_status(&profile.id))
            }))
    }

    pub(super) fn harness_browser(&self, layout: ui::SheetLayout, w: &Window, cx: &mut Cx) -> Div {
        let c = &self.settings;
        let builtin = c.agent.current().is_some_and(|p| p.builtin);
        let labels = [
            self.t(K::HarnessAutoDetect),
            self.t(K::HarnessAdd),
            if builtin {
                c.label(L::HarnessReset)
            } else {
                self.t(K::HarnessDelete)
            },
        ];
        let needed = labels.iter().fold(px(12.), |total, label| {
            total + px(35.) + surface::advance(w, label, 12.)
        });
        let labelled = needed <= px(layout.width);
        let [detect, add, remove] = labels;
        col()
            .debug_selector(|| "agent-settings".into())
            .gap(px(6.))
            .child(
                row()
                    .gap(px(6.))
                    .debug_selector(|| "harness-actions".into())
                    .child(
                        self.form_button("detect", "retry", detect, labelled, cx, |s, w, cx| {
                            s.detect_harnesses(true, w, cx)
                        })
                        .debug_selector(|| "harness-detect".into()),
                    )
                    .child(
                        self.form_button("add", "plus", add, labelled, cx, |s, w, cx| {
                            s.change_settings(w, cx, |c| {
                                c.reset_input();
                                c.agent.add(c.label(L::HarnessNew))
                            })
                        })
                        .debug_selector(|| "harness-add".into()),
                    )
                    .when(c.agent.current().is_some(), |d| {
                        d.child(
                            self.form_button(
                                "remove",
                                if builtin { "restore" } else { "clear-log" },
                                remove,
                                labelled,
                                cx,
                                |s, w, cx| {
                                    s.change_settings(w, cx, |c| {
                                        c.reset_input();
                                        c.agent.reset_or_remove()
                                    })
                                },
                            )
                            .debug_selector(|| "harness-remove".into()),
                        )
                    }),
            )
            .child(self.harness_profiles(cx))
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
            .map_or(&o.current_value, |v| &v.label);
        let options = std::iter::once((String::new(), c.label(L::SystemDefault)))
            .chain(o.choices.iter().map(|v| (v.value.clone(), v.label.clone())));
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
                    .child(format!("{} {current}", c.label(L::CurrentValue))),
            )
    }
    pub(super) fn harness_control(&self, entry: &catalog::Entry, cx: &mut Cx) -> Div {
        use catalog::Field as F;
        let c = &self.settings;
        let Some(p) = c.agent.current() else {
            return div();
        };
        let field = match entry.field {
            F::Name => EditField::AgentName,
            F::Command => EditField::AgentCommand,
            F::Directory => EditField::AgentWorkDir,
            F::Model => EditField::AgentModel,
            F::Reasoning => EditField::AgentReasoning,
            F::Mode => EditField::AgentMode,
            F::Args => return self.argument_rows(p, cx),
            F::Live(i) => return self.live_field(&self.live.snapshot.options[i], cx),
            F::Protocol => {
                let mut protocols = protocols(p);
                if capabilities(p).is_some_and(|c| c.supported_protocols.len() > 1) {
                    return self.select("protocol", p.protocol, protocols, cx, |c, v| {
                        if let Some(p) = c.agent.current_mut() {
                            p.protocol = v
                        }
                    });
                }
                return row().child(
                    row()
                        .debug_selector(|| "protocol".into())
                        .h(px(20.))
                        .px(px(6.))
                        .rounded(px(ROW_RADIUS))
                        .text_size(px(12.))
                        .bg(rgb(self.ui().bg_elevated))
                        .child(
                            protocols
                                .next()
                                .map_or_else(|| c.label(L::Undeclared), |(_, label)| label),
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
            .child(
                row()
                    .gap(px(6.))
                    .flex_wrap()
                    .child(div().flex_1().min_w(px(120.)).child(row().child(
                        controls::HarnessInput {
                            profile: p.id.clone(),
                            field,
                            value: c.agent.field_value(field),
                            label: entry.title.clone(),
                            shell: cx.weak_entity(),
                            key: format!("harness-{}-{field:?}", p.id).into(),
                            focus: false,
                            background: self.ui().bg_elevated,
                        },
                    )))
                    .when(path, |d| {
                        d.child(self.form_button(
                            SharedString::from(format!("browse-{field:?}")),
                            "folder",
                            self.t(K::Browse),
                            true,
                            cx,
                            move |s, w, cx| s.browse_harness_path(field, w, cx),
                        ))
                    }),
            )
            .when(raw, |d| {
                d.child(
                    div()
                        .text_color(rgb(self.ui().text_secondary))
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .child(c.label(L::Unverified)),
                )
            })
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
    fn argument_rows(&self, p: &HarnessProfile, cx: &mut Cx) -> Div {
        let state = &self.settings.dialog;
        col()
            .gap(px(6.))
            .max_w(px(400.))
            .children(p.extra_args.iter().enumerate().map(|(i, value)| {
                row()
                    .gap(px(6.))
                    .child(controls::HarnessInput {
                        background: self.ui().bg_elevated,
                        profile: p.id.clone(),
                        field: EditField::AgentArg(i),
                        value: value.clone(),
                        label: format!("{} {}", self.settings.label(L::HarnessArgs), i + 1),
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

            c.agent.detection.remove(&c.agent.active);
        });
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
            assert_eq!(s.send_unavailable(), Some(s.settings.label(L::NoHarness)));
            s.assistant.origin = None;
            assert_eq!(s.send_unavailable(), Some(s.settings.label(L::NeedProject)));
        })
    });
    app.quit();
}
