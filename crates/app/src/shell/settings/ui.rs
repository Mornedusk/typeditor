use super::*;
use Label as L;
use std::hash::{Hash, Hasher};

use gpui_component::{
    IndexPath,
    select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState},
};

#[derive(Clone)]
struct OptionRow(usize, SharedString);
impl SelectItem for OptionRow {
    type Value = usize;
    fn title(&self) -> SharedString {
        self.1.clone()
    }
    fn value(&self) -> &usize {
        &self.0
    }
}

#[derive(Clone)]
struct Options {
    labels: Arc<[OptionRow]>,
    key: u64,
}
impl Options {
    fn new(labels: Vec<OptionRow>) -> Self {
        let mut key = std::collections::hash_map::DefaultHasher::new();
        for row in &labels {
            row.1.hash(&mut key)
        }
        Self {
            key: key.finish(),
            labels: labels.into(),
        }
    }
}

type Choices = SearchableVec<OptionRow>;
struct Binding {
    state: Entity<SelectState<Choices>>,
    _events: Subscription,
}
type ApplyChoice = Box<dyn Fn(usize, &mut Window, &mut App)>;
#[derive(IntoElement)]
struct Picker {
    id: &'static str,
    options: Options,
    selected: Option<usize>,
    placeholder: String,
    search: String,
    empty: String,
    apply: ApplyChoice,
}

impl RenderOnce for Picker {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id;
        let searchable =
            matches!(id, "primary-font" | "fallback-font") || self.options.labels.len() > 10;
        // Entity lifetime follows its panel. Switching locale or installing
        // new fonts rebuilds the delegate, ordinary frames preserve the query.
        let binding = w.use_keyed_state(
            (id, self.options.key),
            cx,
            |w, cx: &mut Context<Binding>| {
                let state = cx.new(|cx| {
                    SelectState::new(
                        SearchableVec::new(self.options.labels.to_vec()),
                        self.selected.map(IndexPath::new),
                        w,
                        cx,
                    )
                    .searchable(searchable)
                });
                let events = cx.subscribe_in(
                    &state,
                    w,
                    move |_, _, event: &SelectEvent<Choices>, w, cx| {
                        if let SelectEvent::Confirm(Some(i)) = event {
                            (self.apply)(*i, w, cx)
                        }
                    },
                );
                Binding {
                    state,
                    _events: events,
                }
            },
        );
        let state = binding.read(cx).state.clone();
        if state.read(cx).selected_value().copied() != self.selected {
            state.update(cx, |s, cx| {
                s.set_selected_index(self.selected.map(IndexPath::new), w, cx)
            });
        }
        Select::new(&state)
            .id(id)
            .w_full()
            .placeholder(self.placeholder)
            .search_placeholder(self.search)
            .menu_max_h(px(250.))
            .empty(move |_, _| div().p_2().child(self.empty.clone()))
    }
}

const TABS: [Category; 6] = [
    Category::General,
    Category::Editor,
    Category::Compiler,
    Category::Preview,
    Category::Agent,
    Category::Shortcuts,
];

impl AppSettings {
    pub fn reset_input(&mut self) {
        self.editing = EditField::None;
        self.invalid = false
    }
    fn category_name(&self, tab: Category, tr: &I18nBundle) -> String {
        match tab {
            Category::General => self.label(L::GeneralAppearance),
            Category::Editor => self.label(L::EditorFonts),
            Category::Compiler => self.label(L::TypstEngine),
            Category::Preview => tr.text(K::PreviewPerformance).into(),
            Category::Agent => self.label(L::Agent),
            Category::Shortcuts => tr.text(K::Shortcuts).into(),
        }
    }
    pub(super) fn accept(&mut self, value: &str) -> bool {
        let value = value.trim();
        match self.editing {
            EditField::Primary if valid_font(value) => self.primary_font = value.into(),
            EditField::Fallback
                if valid_font(value) && !self.primary_font.eq_ignore_ascii_case(value) =>
            {
                self.fallback_fonts.insert(0, value.into());
            }
            EditField::AgentCommand
                if value.len() <= 4096 && !value.chars().any(char::is_control) =>
            {
                self.agent.current_mut().executable_path = (!value.is_empty()).then(|| value.into())
            }
            EditField::AgentName if !value.is_empty() => {
                self.agent.current_mut().display_name = value.into()
            }
            EditField::AgentWorkDir => {
                self.agent.current_mut().working_dir = (!value.is_empty()).then(|| value.into())
            }
            EditField::AgentModel => self.agent.current_mut().default_model = value.into(),
            EditField::AgentArgs => {
                let Ok(args) = serde_json::from_str::<Vec<String>>(value) else {
                    return false;
                };
                self.agent.current_mut().extra_args = args;
            }
            EditField::Delay => {
                let Ok(ms @ 0..=400) = value.parse::<u64>() else {
                    return false;
                };
                self.debounce_ms = Some(ms)
            }
            _ => return false,
        }
        if matches!(
            self.editing,
            EditField::AgentCommand | EditField::AgentArgs | EditField::AgentWorkDir
        ) {
            self.agent.detection.remove(&self.agent.active);
        }
        self.normalize();
        self.reset_input();
        true
    }
}

fn choices() -> Div {
    hbox().flex_wrap().items_center().gap(px(4.))
}

impl Workbench {
    pub(in crate::shell::settings) fn field(
        &self,
        title: String,
        hint: L,
        controls: impl IntoElement,
        narrow: bool,
    ) -> Div {
        let ui = self.ui();
        let info = col()
            .gap(px(3.))
            .flex_1()
            .child(div().font_weight(FontWeight::MEDIUM).child(title))
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(rgb(ui.text_muted))
                    .child(self.settings.label(hint)),
            );
        let group = if narrow {
            col().gap_2().child(info.flex_none())
        } else {
            row().gap_3().child(info)
        };
        group
            .flex_shrink_0()
            .min_h(px(28.))
            .pl(px(22.))
            .py(px(2.))
            .border_b_1()
            .border_color(rgb(ui.border_subtle))
            .child(controls)
    }

    pub(in crate::shell::settings) fn dropdown<T: Clone + Eq + 'static>(
        &self,
        id: &'static str,
        selected: T,
        options: impl IntoIterator<Item = (T, String)>,
        cx: &mut Cx,
        change: impl Fn(&mut Workbench, T, &mut Window, &mut Cx) + 'static,
    ) -> Div {
        let mut labels = vec![];
        let mut values = vec![];
        for (i, (value, label)) in options.into_iter().enumerate() {
            labels.push(OptionRow(i, label.into()));
            values.push(value);
        }
        let active = values.iter().position(|value| value == &selected);
        let view = cx.weak_entity();
        col()
            .w(px(220.))
            .flex_shrink_0()
            .debug_selector(|| id.into())
            .child(Picker {
                id,
                options: Options::new(labels),
                selected: active,
                placeholder: self.settings.label(L::SystemDefault),
                search: self.t(K::Search),
                empty: self.t(K::NoResults),
                apply: Box::new(move |i, w, cx| {
                    if let Some(value) = values.get(i) {
                        let _ = view.update(cx, |s, cx| change(s, value.clone(), w, cx));
                    }
                }),
            })
    }

    pub(in crate::shell::settings) fn select<T: Clone + Eq + 'static>(
        &self,
        id: &'static str,
        value: T,
        options: impl IntoIterator<Item = (T, String)>,
        cx: &mut Cx,
        apply: impl Fn(&mut AppSettings, T) + 'static,
    ) -> Div {
        self.dropdown(id, value, options, cx, move |s, value, w, cx| {
            s.change_settings(w, cx, |c| apply(c, value))
        })
    }

    pub(in crate::shell::settings) fn toggle(
        &self,
        title: String,
        hint: L,
        on: bool,
        narrow: bool,
        cx: &mut Cx,
        apply: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Div {
        use gpui_component::switch::Switch;
        let control = Switch::new(("switch", hint as usize))
            .accessibility_label(title.clone())
            .checked(on)
            .on_change(cx.listener(move |s, _, w, cx| apply(s, w, cx)));
        self.field(title, hint, control, narrow)
    }

    pub(in crate::shell) fn settings_body(&self, w: &mut Window, cx: &mut Cx) -> Div {
        let cfg = &self.settings;
        let ui = self.ui();
        let width = f32::from(w.viewport_size().width);
        let narrow = width < 810.;
        let nav = col()
            .debug_selector(|| "settings-nav".into())
            .flex_shrink_0()
            .w(relative(0.225))
            .h_full()
            .bg(rgb(ui.bg_elevated))
            .border_r_1()
            .border_color(rgb(ui.border_strong))
            .children(TABS.into_iter().enumerate().map(|(i, cat)| {
                let active = cfg.category == cat;
                row()
                    .id(("settings-category", i))
                    .debug_selector(|| format!("settings-tab-{i}"))
                    .gap_2()
                    .role(Role::Tab)
                    .aria_selected(active)
                    .aria_label(cfg.category_name(cat, &self.tr))
                    .min_h(px(34.))
                    .px_2()
                    .py_1()
                    .cursor_pointer()
                    .text_color(rgb(ui.text_secondary))
                    .when(active, |d| {
                        d.bg(rgb(ui.accent_selected))
                            .text_color(rgb(ui.text_primary))
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(!active, |d| {
                        d.hover(move |s| s.bg(rgb(ui.bg_elevated)).text_color(rgb(ui.text_primary)))
                    })
                    .child(chrome::icon(
                        [
                            "settings",
                            "write",
                            "packages",
                            "preview-panel",
                            "assistant",
                            "outline",
                        ][i],
                        16.,
                        if active {
                            ui.text_primary
                        } else {
                            ui.text_secondary
                        },
                    ))
                    .child(cfg.category_name(cat, &self.tr))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.settings.category = cat;
                        s.settings.reset_input();
                        w.focus(&s.focus, cx);
                        cx.notify()
                    }))
            }));
        let panel = match cfg.category {
            Category::General => self.general(narrow, cx),
            Category::Editor => self.fonts(narrow, w, cx),
            Category::Compiler => self.compiler_panel(narrow, cx),
            Category::Preview => self.preview_panel(narrow, cx),
            Category::Agent => self.agent_panel(narrow, cx),
            Category::Shortcuts => self.shortcuts_panel(),
        };
        hbox()
            .debug_selector(|| "settings-columns".into())
            .size_full()
            .child(nav)
            .child(
                col()
                    .debug_selector(|| "settings-content".into())
                    .flex_1()
                    .h_full()
                    .px(px(if narrow { 6. } else { 16. }))
                    .pt(px(11.))
                    .pb(px(16.))
                    .gap(px(6.))
                    .child(
                        row()
                            .h(px(22.))
                            .gap(px(8.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(cfg.category_name(cfg.category, &self.tr))
                            .child(div().h(px(1.)).flex_1().bg(rgb(ui.border_strong))),
                    )
                    .child(
                        div()
                            .id(("settings-scroll", cfg.category as usize))
                            .min_h_0()
                            .flex_1()
                            .overflow_y_scroll()
                            .pr_2()
                            .child(panel),
                    ),
            )
    }

    fn general(&self, narrow: bool, cx: &mut Cx) -> Div {
        let c = &self.settings;
        let lang = if c.json.is_some() {
            K::Language
        } else if c.english {
            K::LanguageEnUs
        } else {
            K::LanguageZhCn
        };
        col()
            .child(self.field(
                self.t(K::Language),
                L::LanguageHint,
                self.dropdown(
                    "language-select",
                    lang,
                    [
                        (K::LanguageZhCn, self.t(K::LanguageZhCn)),
                        (K::LanguageEnUs, self.t(K::LanguageEnUs)),
                        (K::Language, c.label(L::CustomJson)),
                    ],
                    cx,
                    Self::command,
                ),
                narrow,
            ))
            .child(self.field(
                self.t(K::Appearance),
                L::ThemeHint,
                self.dropdown(
                    "theme-select",
                    if c.light { K::ThemeLight } else { K::ThemeDark },
                    [
                        (K::ThemeDark, c.label(L::Obsidian)),
                        (K::ThemeLight, self.t(K::ThemeLight)),
                    ],
                    cx,
                    Self::command,
                ),
                narrow,
            ))
            .child(self.field(
                c.label(L::SidebarDefault),
                L::SidebarHint,
                self.select(
                    "sidebar-select",
                    c.pinned,
                    [(true, c.label(L::Docked)), (false, c.label(L::Floating))],
                    cx,
                    |c, v| c.pinned = v,
                ),
                narrow,
            ))
            .child(self.toggle(
                self.t(K::ReduceMotion),
                L::MotionHint,
                c.reduce,
                narrow,
                cx,
                |s, w, cx| s.command(K::ReduceMotion, w, cx),
            ))
    }

    pub(in crate::shell::settings) fn setting(
        &self,
        id: impl Into<ElementId>,
        name: impl Into<SharedString>,
        active: bool,
        cx: &mut Cx,
        update: impl Fn(&mut AppSettings) + 'static,
    ) -> Stateful<Div> {
        self.action(id, name, active, cx, move |s, w, cx| {
            s.change_settings(w, cx, &update)
        })
    }

    pub(in crate::shell::settings) fn edit_field(
        &self,
        which: EditField,
        label: String,
        cx: &mut Cx,
    ) -> Stateful<Div> {
        self.icon_action(
            ("edit-setting", which as usize),
            "write",
            label,
            self.settings.editing == which,
            cx,
            move |s, w, cx| s.start_edit(which, w, cx),
        )
    }
    fn start_edit(&mut self, which: EditField, w: &mut Window, cx: &mut Cx) {
        self.settings.editing = which;
        self.settings.invalid = false;
        let value = match which {
            EditField::Primary => self.settings.primary_font.clone(),
            EditField::AgentCommand
            | EditField::AgentModel
            | EditField::AgentArgs
            | EditField::AgentWorkDir
            | EditField::AgentName => self.settings.agent.field_value(which),
            EditField::Delay => self.settings.debounce_ms.unwrap_or(100).to_string(),
            _ => String::new(),
        };
        self.input.update(cx, |i, cx| {
            i.set_value(value, w, cx);
            i.focus(w, cx);
            i.select_all(w, cx)
        });
        cx.notify()
    }

    pub(in crate::shell::settings) fn edit_control(&self, cx: &mut Cx) -> Div {
        col()
            .gap_1()
            .child(
                choices()
                    .child(div().min_w(px(94.)).flex_1().child(Input::new(&self.input)))
                    .child(self.primary_action(
                        "setting-commit",
                        self.t(K::Confirm),
                        "check",
                        cx,
                        Self::confirm_setting,
                    ))
                    .child(self.action(
                        "setting-cancel",
                        self.t(K::Cancel),
                        false,
                        cx,
                        |s, w, cx| {
                            s.settings.reset_input();
                            w.focus(&s.focus, cx);
                            cx.notify()
                        },
                    )),
            )
            .when(self.settings.invalid, |d| {
                d.child(
                    div()
                        .text_color(rgb(self.ui().diagnostic_error))
                        .child(self.settings.label(L::InvalidSetting)),
                )
            })
    }

    pub(in crate::shell) fn confirm_setting(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.settings.editing == EditField::None {
            return;
        }
        let value = self.input.read(cx).value().to_string();
        self.change_settings(w, cx, |c| c.invalid = !c.accept(&value));
        if !self.settings.invalid {
            w.focus(&self.focus, cx)
        }
    }

    fn fonts(&self, narrow: bool, w: &mut Window, cx: &mut Cx) -> Div {
        let cfg = &self.settings;
        let mut sample_font = font(cfg.primary_font.clone());
        sample_font.fallbacks = Some(FontFallbacks::from_fonts(cfg.fallback_fonts.clone()));
        sample_font.features = FontFeatures(Arc::new(
            ["liga", "clig", "calt"]
                .into_iter()
                .map(|tag| (tag.to_owned(), u32::from(cfg.ligatures)))
                .collect(),
        ));
        let sample = col()
            .rounded(px(POPOVER_RADIUS))
            .border_1()
            .border_color(rgb(self.ui().border_subtle))
            .bg(rgb(self.ui().bg_editor))
            .px_3()
            .py_2()
            .font(sample_font)
            .text_size(px(f32::from(cfg.font_size_px)))
            .line_height(px(cfg.editor_theme().metrics().editor_line_height))
            .child(
                div()
                    .text_color(rgb(self.theme.syntax().keyword))
                    .child("#let f = x => x + 1"),
            )
            .child(cfg.label(L::FontSample));
        let mut font_select = |which: EditField, cx: &mut Cx| {
            let primary = which == EditField::Primary;
            let current = if primary {
                Some(cfg.primary_font.clone())
            } else {
                cfg.fallback_fonts.first().cloned()
            };
            // Reuse the sorted, shared labels while a user types in the search
            // box. The immutable installed-font snapshot changes on modal open.
            let id = if primary {
                "primary-font"
            } else {
                "fallback-font"
            };
            let mut key = std::collections::hash_map::DefaultHasher::new();
            cfg.system_fonts.as_ptr().hash(&mut key);
            cfg.primary_font.hash(&mut key);
            cfg.fallback_fonts.hash(&mut key);
            primary.hash(&mut key);
            let cache = w.use_keyed_state(("font-options", key.finish()), cx, |_, _| {
                let mut names = cfg
                    .system_fonts
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>();
                names.extend(cfg.fallback_fonts.iter().map(String::as_str));
                if primary {
                    names.push(&cfg.primary_font)
                } else {
                    names.retain(|name| !name.eq_ignore_ascii_case(&cfg.primary_font));
                }
                names.sort_unstable();
                names.dedup();
                Options::new(
                    names
                        .into_iter()
                        .enumerate()
                        .map(|(i, name)| OptionRow(i, name.to_owned().into()))
                        .collect(),
                )
            });
            let options = cache.read(cx).clone();
            let labels = options.labels.clone();
            let selected = current.and_then(|name| {
                labels
                    .binary_search_by(|row| row.1.as_ref().cmp(name.as_str()))
                    .ok()
            });
            let owner = cx.weak_entity();
            let select = col().w_full().debug_selector(|| id.into()).child(Picker {
                id,
                options,
                selected,
                placeholder: cfg.label(L::SystemDefault),
                search: self.t(K::Search),
                empty: self.t(K::NoResults),
                apply: Box::new(move |i, w, cx| {
                    if let Some(row) = labels.get(i) {
                        let font = row.1.to_string();
                        let _ = owner.update(cx, |s, cx| {
                            s.change_settings(w, cx, |c| {
                                if primary {
                                    c.primary_font = font;
                                } else {
                                    c.fallback_fonts.insert(0, font);
                                }
                            })
                        });
                    }
                }),
            });
            col().gap_1().w(px(220.)).child(select).child(
                row()
                    .justify_end()
                    .child(self.edit_field(which, cfg.label(L::OtherFont), cx)),
            )
        };
        let size = self.select(
            "font-size",
            cfg.font_size_px,
            (12..=24).map(|v| (v, format!("{v} px"))),
            cx,
            |c, v| c.font_size_px = v,
        );
        let leading = choices()
            .child(
                self.setting("height-down", "", false, cx, |c| {
                    c.line_height = ((c.line_height * 100.).round() - 1.) / 100.
                })
                .child(chrome::icon("zoom-out", 16., self.ui().text_secondary)),
            )
            .child(format!("{:.2} ×", cfg.line_height))
            .child(
                self.setting("height-up", "", false, cx, |c| {
                    c.line_height = ((c.line_height * 100.).round() + 1.) / 100.
                })
                .child(chrome::icon("zoom-in", 16., self.ui().text_secondary)),
            )
            .child(self.setting("height-default", "1.57", false, cx, |c| {
                c.line_height = 1.57
            }));
        let modes = [
            (InlineMathMode::All, L::AllMath),
            (InlineMathMode::DisplayOnly, L::DisplayMath),
            (InlineMathMode::Off, L::MathOff),
        ];
        col()
            .child(sample)
            .child(self.field(
                cfg.label(L::PrimaryFont),
                L::FontHint,
                font_select(EditField::Primary, cx),
                narrow,
            ))
            .when(cfg.editing == EditField::Primary, |d| {
                d.child(self.edit_control(cx))
            })
            .child(self.field(
                cfg.label(L::FallbackFonts),
                L::FontPriority,
                font_select(EditField::Fallback, cx),
                narrow,
            ))
            .children(cfg.fallback_fonts.iter().enumerate().map(|(i, font)| {
                let mut line = row()
                    .h(px(28.))
                    .pl(px(22.))
                    .gap_1()
                    .child(
                        div()
                            .text_color(rgb(self.ui().text_muted))
                            .child((i + 1).to_string()),
                    )
                    .child(div().flex_1().truncate().child(font.clone()));
                for (op, glyph) in ["chevron-up", "chevron-down", "x"].into_iter().enumerate() {
                    if (op == 0 && i == 0) || (op == 1 && i + 1 == cfg.fallback_fonts.len()) {
                        continue;
                    }
                    line = line.child(
                        self.setting(("chain", i * 3 + op), "", false, cx, move |c| {
                            if i >= c.fallback_fonts.len() {
                                return;
                            }
                            match op {
                                0 if i > 0 => c.fallback_fonts.swap(i, i - 1),
                                1 if i + 1 < c.fallback_fonts.len() => {
                                    c.fallback_fonts.swap(i, i + 1)
                                }
                                2 => {
                                    c.fallback_fonts.remove(i);
                                }
                                _ => {}
                            }
                        })
                        .size(px(24.))
                        .px_0()
                        .aria_label(cfg.label([L::MoveEarlier, L::MoveLater, L::RemoveFont][op]))
                        .child(chrome::icon(
                            glyph,
                            14.,
                            self.ui().text_secondary,
                        )),
                    );
                }
                line
            }))
            .when(cfg.editing == EditField::Fallback, |d| {
                d.child(self.edit_control(cx))
            })
            .child(self.field(self.t(K::FontSize), L::SizeHint, size, narrow))
            .child(self.field(cfg.label(L::LineHeight), L::LeadingHint, leading, narrow))
            .child(self.toggle(
                cfg.label(L::Ligatures),
                L::LigatureHint,
                cfg.ligatures,
                narrow,
                cx,
                |s, w, cx| s.change_settings(w, cx, |c| c.ligatures = !c.ligatures),
            ))
            .child(self.toggle(
                self.t(K::WordWrap),
                L::WrapHint,
                cfg.soft_wrap,
                narrow,
                cx,
                |s, w, cx| s.change_settings(w, cx, |c| c.soft_wrap = !c.soft_wrap),
            ))
            .child(self.toggle(
                cfg.label(L::Minimap),
                L::MinimapHint,
                cfg.minimap_enabled,
                narrow,
                cx,
                |s, w, cx| s.change_settings(w, cx, |c| c.minimap_enabled = !c.minimap_enabled),
            ))
            .child(self.toggle(
                self.t(K::InlayHints),
                L::InlayHint,
                cfg.inlay,
                narrow,
                cx,
                |s, w, cx| s.change_settings(w, cx, |c| c.inlay = !c.inlay),
            ))
            .child(self.toggle(
                self.t(K::InlayParameterHints),
                L::ParamHint,
                cfg.parameters,
                narrow,
                cx,
                |s, w, cx| s.change_settings(w, cx, |c| c.parameters = !c.parameters),
            ))
            .child(self.toggle(
                self.t(K::InlayTypeHints),
                L::TypeHint,
                cfg.inferred,
                narrow,
                cx,
                |s, w, cx| s.change_settings(w, cx, |c| c.inferred = !c.inferred),
            ))
            .child(self.field(
                cfg.label(L::TabWidth),
                L::TabHint,
                self.select(
                    "tab-width",
                    cfg.tab_width,
                    [2, 4].map(|v| (v, v.to_string())),
                    cx,
                    |c, v| c.tab_width = v,
                ),
                narrow,
            ))
            .child(self.toggle(
                self.t(K::FormatOnSave),
                L::FormatHint,
                cfg.format,
                narrow,
                cx,
                |s, w, cx| s.command(K::FormatOnSave, w, cx),
            ))
            .child(
                div()
                    .mt_3()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(cfg.label(L::InlineRendering)),
            )
            .child(self.field(
                cfg.label(L::MathRendering),
                L::MathHint,
                self.select(
                    "math-mode",
                    cfg.inline_math_mode,
                    modes.map(|(v, k)| (v, cfg.label(k))),
                    cx,
                    |c, v| c.inline_math_mode = v,
                ),
                narrow,
            ))
            .child(self.toggle(
                cfg.label(L::InlineReferences),
                L::RefHint,
                cfg.inline_refs_citations,
                narrow,
                cx,
                |s, w, cx| {
                    s.change_settings(w, cx, |c| {
                        c.inline_refs_citations = !c.inline_refs_citations
                    })
                },
            ))
            .child(self.toggle(
                cfg.label(L::InlineFootnotes),
                L::FootnoteHint,
                cfg.inline_footnotes,
                narrow,
                cx,
                |s, w, cx| s.change_settings(w, cx, |c| c.inline_footnotes = !c.inline_footnotes),
            ))
            .child(self.toggle(
                cfg.label(L::ImageHover),
                L::ImageHint,
                cfg.image_hover_preview,
                narrow,
                cx,
                |s, w, cx| {
                    s.change_settings(w, cx, |c| c.image_hover_preview = !c.image_hover_preview)
                },
            ))
    }

    fn choose_folder(&mut self, cache: bool, w: &mut Window, cx: &mut Cx) {
        let label = self
            .settings
            .label(if cache { L::PackageCache } else { L::FontPaths });
        work(
            w,
            cx,
            move || rfd::FileDialog::new().set_title(label).pick_folder(),
            move |s, path, w, cx| {
                if let Some(path) = path {
                    s.change_settings(w, cx, |cfg| {
                        if cache {
                            cfg.package_cache_path = Some(path)
                        } else if !cfg.font_paths.contains(&path) {
                            cfg.font_paths.push(path)
                        }
                    })
                }
            },
        );
    }

    fn compiler_panel(&self, narrow: bool, cx: &mut Cx) -> Div {
        let cfg = &self.settings;
        let modes = self.select(
            "compile-mode",
            cfg.compile_mode,
            [
                (CompileMode::Live, L::LiveBuild),
                (CompileMode::OnSave, L::SaveBuild),
                (CompileMode::Manual, L::ManualBuild),
            ]
            .map(|(v, k)| (v, cfg.label(k))),
            cx,
            |c, v| c.compile_mode = v,
        );
        let debounce = self.dropdown(
            "debounce-mode",
            cfg.debounce_ms.is_some(),
            [
                (false, cfg.label(L::Adaptive)),
                (
                    true,
                    cfg.debounce_ms
                        .map_or_else(|| cfg.label(L::CustomDelay), |ms| format!("{ms} ms")),
                ),
            ],
            cx,
            |s, custom, w, cx| {
                if custom {
                    s.start_edit(EditField::Delay, w, cx)
                } else {
                    s.change_settings(w, cx, |c| {
                        c.debounce_ms = None;
                        c.reset_input()
                    })
                }
            },
        );
        let paths = col()
            .gap_1()
            .children(cfg.font_paths.iter().enumerate().map(|(i, p)| {
                row()
                    .gap_2()
                    .child(div().flex_1().truncate().child(p.display().to_string()))
                    .child(self.setting(
                        ("remove-dir", i),
                        cfg.label(L::RemoveFolder),
                        false,
                        cx,
                        move |c| {
                            if i < c.font_paths.len() {
                                c.font_paths.remove(i);
                            }
                        },
                    ))
            }))
            .child(choices().child(self.action(
                "add-dir",
                cfg.label(L::AddFolder),
                false,
                cx,
                |s, w, cx| s.choose_folder(false, w, cx),
            )));
        let cache = col()
            .gap_1()
            .when_some(cfg.package_cache_path.as_ref(), |d, path| {
                d.child(div().truncate().child(path.display().to_string()))
            })
            .child(
                choices()
                    .child(self.action(
                        "set-cache",
                        self.t(K::ChooseLocation),
                        false,
                        cx,
                        |s, w, cx| s.choose_folder(true, w, cx),
                    ))
                    .child(self.setting(
                        "clear-cache-path",
                        cfg.label(L::SystemDefault),
                        cfg.package_cache_path.is_none(),
                        cx,
                        |c| c.package_cache_path = None,
                    )),
            );
        let pdf = self.select(
            "pdf-standard",
            cfg.pdf_standard,
            [
                (Standard::Pdf17, "PDF 1.7".into()),
                (Standard::A2b, "PDF/A-2b".into()),
                (Standard::A3b, "PDF/A-3b".into()),
            ],
            cx,
            |c, v| c.pdf_standard = v,
        );
        let png = self.select(
            "png-dpi",
            cfg.png_dpi,
            [144, 300, 600].map(|v| (v, format!("{v} DPI"))),
            cx,
            |c, v| c.png_dpi = v,
        );
        col()
            .child(self.field(cfg.label(L::CompileMode), L::CompileHint, modes, narrow))
            .child(self.field(cfg.label(L::Debounce), L::DelayHint, debounce, narrow))
            .when(cfg.editing == EditField::Delay, |d| {
                d.child(self.edit_control(cx).child("0–400 ms"))
            })
            .child(self.field(
                cfg.label(L::FontPaths),
                L::FontsHint,
                paths.w(px(220.)),
                narrow,
            ))
            .child(self.toggle(
                cfg.label(L::SystemFonts),
                L::ScanHint,
                cfg.scan_system_fonts,
                narrow,
                cx,
                |s, w, cx| s.change_settings(w, cx, |c| c.scan_system_fonts = !c.scan_system_fonts),
            ))
            .child(self.field(
                cfg.label(L::PackageCache),
                L::CacheHint,
                cache.w(px(220.)),
                narrow,
            ))
            .child(self.field(cfg.label(L::DefaultPdf), L::PdfHint, pdf, narrow))
            .child(self.field(cfg.label(L::DefaultDpi), L::PngHint, png, narrow))
    }

    fn preview_panel(&self, narrow: bool, cx: &mut Cx) -> Div {
        let cfg = &self.settings;
        let sync = self.dropdown(
            "preview-sync",
            if cfg.click_only {
                K::ClickOnly
            } else {
                K::FollowCursor
            },
            [K::FollowCursor, K::ClickOnly].map(|k| (k, self.t(k))),
            cx,
            Self::command,
        );
        let zoom = self.select(
            "default-zoom",
            cfg.default_zoom,
            [
                (Zoom::FitWidth, self.t(K::FitWidth)),
                (Zoom::FitPage, self.t(K::FitPage)),
                (Zoom::Actual, "100%".into()),
            ],
            cx,
            |c, v| c.default_zoom = v,
        );
        let budgets = self.select(
            "preview-budget",
            cfg.budget,
            [192, 256, 384].map(|v| (v, format!("{v} MiB"))),
            cx,
            |c, v| c.budget = v,
        );
        let workers = self.select(
            "raster-workers",
            cfg.render_workers,
            typeditor_preview::layout::RenderEngine::worker_count_range()
                .map(|v| (v, v.to_string())),
            cx,
            |c, v| c.render_workers = v,
        );
        col()
            .child(self.toggle(
                self.t(K::TwoPageSpread),
                L::SpreadHint,
                cfg.spread,
                narrow,
                cx,
                |s, w, cx| s.change_settings(w, cx, |c| c.spread = !c.spread),
            ))
            .child(self.field(self.t(K::SyncLockDefault), L::SyncHint, sync, narrow))
            .child(self.toggle(
                self.t(K::ToggleDarkPaper),
                L::PaperHint,
                cfg.dark_paper,
                narrow,
                cx,
                |s, w, cx| s.command(K::ToggleDarkPaper, w, cx),
            ))
            .child(self.field(cfg.label(L::DefaultZoom), L::ZoomHint, zoom, narrow))
            .child(self.field(self.t(K::CacheBudget), L::MemoryHint, budgets, narrow))
            .child(self.field(cfg.label(L::RasterThreads), L::WorkerHint, workers, narrow))
            .child(self.toggle(
                cfg.label(L::DetailedHud),
                L::HudHint,
                cfg.hud_details,
                narrow,
                cx,
                |s, w, cx| s.change_settings(w, cx, |c| c.hud_details = !c.hud_details),
            ))
    }

    fn shortcuts_panel(&self) -> Div {
        let ui = self.ui();
        let line = |command: String, win: &str, mac: String| {
            row()
                .min_h(px(29.))
                .gap_1()
                .px(px(ROW_INSET))
                .child(div().flex_1().child(command))
                .child(div().flex_1().child(win.to_owned()))
                .child(div().flex_1().child(mac))
        };
        col()
            .gap_1()
            .child(
                line(
                    self.settings.label(L::CommandColumn),
                    "Windows / Linux",
                    "macOS".into(),
                )
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(ui.text_secondary)),
            )
            .children(
                dialogs::SHORTCUTS
                    .iter()
                    .enumerate()
                    .map(|(i, &(key, shortcut))| {
                        let mac = shortcut
                            .replace("Ctrl+", "⌘")
                            .replace("Alt+", "⌥")
                            .replace("Shift+", "⇧");
                        line(self.t(key), shortcut, mac)
                            .rounded(px(ROW_RADIUS))
                            .when(i % 2 == 0, |d| d.bg(rgb(ui.bg_sidebar)))
                    }),
            )
    }
}
