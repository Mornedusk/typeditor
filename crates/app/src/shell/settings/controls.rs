//! Form controls shared by all settings categories and the assistant.
use super::*;
use Label as L;
use std::hash::{Hash, Hasher};

use gpui_component::{
    ActiveTheme, FocusableExt, IndexPath, Sizable,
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
pub(super) struct Options {
    labels: Arc<[OptionRow]>,
    key: u64,
}
impl Options {
    pub(super) fn from_names(names: impl IntoIterator<Item = String>) -> Self {
        let labels = names
            .into_iter()
            .enumerate()
            .map(|(i, name)| OptionRow(i, name.into()))
            .collect();
        Self::new(labels)
    }
    pub(super) fn index(&self, name: &str) -> Option<usize> {
        self.labels
            .binary_search_by(|row| row.1.as_ref().cmp(name))
            .ok()
    }
    pub(super) fn name(&self, index: usize) -> Option<&str> {
        self.labels.get(index).map(|row| row.1.as_ref())
    }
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
/// Each argument owns an input entity so IME, selection and undo follow
/// the same row even when its neighbors are removed.
struct FormInput {
    state: Entity<InputState>,
    _events: Subscription,
}
#[derive(IntoElement)]
pub(super) struct HarnessInput {
    pub background: u32,
    pub profile: String,
    pub field: EditField,
    pub value: String,
    pub label: String,
    pub shell: WeakEntity<Workbench>,
    pub key: SharedString,
    pub focus: bool,
}
impl RenderOnce for HarnessInput {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let profile = self.profile;
        let field = self.field;
        let key = self.key;
        let shell = self.shell;
        let binding = w.use_keyed_state(key.clone(), cx, |w, cx: &mut Context<FormInput>| {
            let state = cx.new(|cx| InputState::new(w, cx).default_value(self.value.clone()));
            let events = cx.subscribe_in(&state, w, move |_, input, event: &InputEvent, w, cx| {
                if matches!(event, InputEvent::Focus) {
                    let _ = shell.update(cx, |s, _| s.settings.dialog.focus_arg = None);
                }
                if !matches!(event, InputEvent::Change) || input.read(cx).is_composing() {
                    return;
                }
                let value = input.read(cx).value();
                let _ = shell.update(cx, |s, cx| {
                    if s.settings.agent.detail_id() != profile {
                        return;
                    }
                    let f = if matches!(field, EditField::AgentArg(_)) {
                        let Some(i) = s.settings.dialog.arg_keys.iter().position(|id| *id == key)
                        else {
                            return;
                        };
                        EditField::AgentArg(i)
                    } else {
                        field
                    };
                    if s.settings.agent.field_value(f) != value.as_ref()
                        || s.settings.dialog.invalid
                    {
                        s.change_settings(w, cx, |c| {
                            c.dialog.invalid = !c.agent.edit_field(f, &value);
                        });
                    }
                });
            });
            FormInput {
                state,
                _events: events,
            }
        });
        let state = binding.read(cx).state.clone();
        if !state.read(cx).is_composing() && state.read(cx).value().as_ref() != self.value {
            state.update(cx, |i, cx| i.set_value(self.value, w, cx));
        }
        if self.focus {
            w.focus(&state.focus_handle(cx), cx);
        }
        div()
            .debug_selector(move || format!("harness-input-{field:?}"))
            .h(px(26.))
            .min_w_0()
            .flex_1()
            .child(
                input_frame(&state, self.background, 26.)
                    .aria_label(self.label)
                    .with_parts(|input| {
                        input.when(
                            matches!(field, EditField::AgentCommand | EditField::AgentWorkDir),
                            |d| d.rounded_r_none(),
                        )
                    }),
            )
    }
}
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
    background: u32,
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
        let divider = cx.theme().input;
        let select = Select::new(&state)
            .focus_ring(false)
            .when(state.focus_handle(cx).contains_focused(w, cx), |d| {
                d.shadow(focus_ring_color(cx.theme().ring))
            })
            .small()
            .h(px(26.))
            .rounded(px(ROW_RADIUS))
            .pl(px(8.))
            .pr(px(6.))
            .bg(rgb(self.background))
            .text_size(px(12.))
            .line_height(px(18.))
            .id(id)
            .w_full()
            .placeholder(self.placeholder)
            .search_placeholder(self.search)
            .menu_max_h(px(250.))
            .empty(move |_, _| div().p_2().child(self.empty.clone()));
        div().relative().size_full().child(select).child(
            div()
                .absolute()
                .right(px(24.))
                .top(px(1.))
                .bottom(px(1.))
                .w(px(1.))
                .bg(divider),
        )
    }
}

pub(super) fn choices() -> Div {
    hbox().flex_wrap().items_center().gap(px(6.))
}

impl AppSettings {
    pub fn reset_input(&mut self) {
        self.dialog.editing = EditField::None;
        self.dialog.invalid = false
    }

    pub(super) fn accept(&mut self, value: &str) -> bool {
        let value = if matches!(self.dialog.editing, EditField::AgentArg(_)) {
            value
        } else {
            value.trim()
        };
        match self.dialog.editing {
            EditField::Primary if valid_font(value) => self.primary_font = value.into(),
            EditField::Fallback
                if valid_font(value) && !self.primary_font.eq_ignore_ascii_case(value) =>
            {
                self.fallback_fonts.insert(0, value.into());
            }
            EditField::Tinymist | EditField::Cache | EditField::FontPath(_) => {
                if !value.is_empty() && !Path::new(value).is_absolute() {
                    return false;
                }
                let path = (!value.is_empty()).then(|| PathBuf::from(value));
                match self.dialog.editing {
                    EditField::Tinymist => self.lsp_override_path = path,
                    EditField::Cache => self.package_cache_path = path,
                    EditField::FontPath(i) => {
                        let Some(path) = path else { return false };
                        if !self.replace_font_dir(i, path) {
                            return false;
                        }
                    }
                    _ => unreachable!(),
                }
            }
            EditField::Delay => {
                let Ok(ms @ 0..=400) = value.parse::<u64>() else {
                    return false;
                };
                self.debounce_ms = Some(ms)
            }
            field => {
                if !self.agent.edit_field(field, value) {
                    return false;
                }
            }
        }
        self.normalize();
        self.reset_input();
        true
    }
}

impl Workbench {
    pub(super) fn dropdown<T: Clone + Eq + 'static>(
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
        self.picker(id, Options::new(labels), active, cx, move |s, i, w, cx| {
            if let Some(value) = values.get(i) {
                change(s, value.clone(), w, cx);
            }
        })
    }

    pub(super) fn picker(
        &self,
        id: &'static str,
        options: Options,
        selected: Option<usize>,
        cx: &mut Cx,
        change: impl Fn(&mut Workbench, usize, &mut Window, &mut Cx) + 'static,
    ) -> Div {
        let view = cx.weak_entity();
        let width = match id {
            "font-size" | "line-height" | "tab-width" | "minimap-width" | "raster-workers" => 76.,
            _ => 216.,
        };
        let frame = col()
            .w(px(width))
            .max_w_full()
            .h(px(26.))
            .debug_selector(|| id.into());
        if id == "minimap-width" && !self.settings.minimap_enabled {
            let value = selected
                .and_then(|i| options.labels.get(i))
                .map(|r| r.title())
                .unwrap_or_default();
            return frame.child(
                self.disabled_control(id, Role::ComboBox, value.to_string(), L::DisabledOption)
                    .size_full()
                    .px(px(6.))
                    .border_1()
                    .border_color(rgb(self.theme.control_border()))
                    .bg(rgb(self.well()))
                    .text_size(px(12.))
                    .child(value)
                    .child(spacer())
                    .child(chrome::icon("chevron-down", 12., self.ui().text_muted)),
            );
        }
        frame.child(Picker {
            background: self.well(),
            id,
            options,
            selected,
            placeholder: self.settings.label(L::SystemDefault),
            search: self.t(K::Search),
            empty: self.t(K::NoResults),
            apply: Box::new(move |i, w, cx| {
                let _ = view.update(cx, |s, cx| change(s, i, w, cx));
            }),
        })
    }

    pub(super) fn select<T: Clone + Eq + 'static>(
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

    pub(super) fn start_edit(&mut self, which: EditField, w: &mut Window, cx: &mut Cx) {
        if !self.commit_pending(w, cx) {
            return;
        }
        self.settings.dialog.source_menu = None;
        self.settings.dialog.editing = which;
        self.settings.dialog.invalid = false;
        let value = match which {
            EditField::Primary => self.settings.primary_font.clone(),
            EditField::Tinymist => self
                .settings
                .lsp_override_path
                .as_deref()
                .map_or_else(String::new, |p| p.display().to_string()),
            EditField::Cache => self
                .settings
                .package_cache_path
                .as_deref()
                .map_or_else(String::new, |p| p.display().to_string()),
            EditField::FontPath(i) => self
                .settings
                .font_paths
                .get(i)
                .map_or_else(String::new, |p| p.display().to_string()),
            EditField::Delay => self.settings.debounce_ms.unwrap_or(100).to_string(),
            _ => String::new(),
        };
        self.overlay.input.update(cx, |i, cx| {
            i.set_value(value, w, cx);
            i.focus(w, cx);
            i.select_all(w, cx)
        });
        cx.notify()
    }

    pub(super) fn edit_control(&self, cx: &mut Cx) -> Div {
        col()
            .gap_1()
            .child(
                choices()
                    .child(div().min_w(px(94.)).flex_1().child(input_frame(
                        &self.overlay.input,
                        self.well(),
                        26.,
                    )))
                    .child(self.form_button(
                        "setting-commit",
                        "check",
                        self.t(K::Confirm),
                        true,
                        cx,
                        Self::confirm_setting,
                    ))
                    .child(self.form_button(
                        "setting-cancel",
                        "x",
                        self.t(K::Cancel),
                        true,
                        cx,
                        |s, w, cx| {
                            s.settings.reset_input();
                            w.focus(&s.focus, cx);
                            cx.notify()
                        },
                    )),
            )
            .when(self.settings.dialog.invalid, |d| {
                d.child(
                    div()
                        .text_color(rgb(self.ui().diagnostic_error))
                        .child(self.settings.label(L::InvalidSetting)),
                )
            })
    }

    pub(in crate::shell) fn confirm_setting(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.settings.dialog.editing == EditField::None {
            return;
        }
        let value = self.overlay.input.read(cx).value().to_string();
        self.change_settings(w, cx, |c| c.dialog.invalid = !c.accept(&value));
        if !self.settings.dialog.invalid {
            w.focus(&self.focus, cx)
        }
    }
}

use catalog::{Check, Entry, Field};
use typeditor_theme::contracts::CHECKBOX_RADIUS;
use ui::SheetLayout;

const INDENT: f32 = 22.;
const CHECK_MARK:&[u8]=br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 13 13" width="13" height="13"><path d="M2 6.5 5 9.5 11 3.5" fill="none" stroke="black" stroke-width="1.75" stroke-linejoin="round" stroke-linecap="round"/></svg>"#;
const RESTORE:&[u8]=br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" width="16" height="16"><path d="M2 3v4h4M2 7a6 6 0 1 1 1 5" fill="none" stroke="black" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>"#;

pub(super) fn focus_ring(color: u32) -> Vec<BoxShadow> {
    focus_ring_color(rgb(color).into())
}
fn focus_ring_color(color: Hsla) -> Vec<BoxShadow> {
    vec![BoxShadow::new(px(0.), px(0.), color).spread_radius(px(METRICS.focus_ring_width))]
}

impl Check {
    pub(super) fn value(self, c: &AppSettings) -> bool {
        match self {
            Self::Motion => c.reduce,
            Self::Ligatures => c.ligatures,
            Self::Wrap => c.soft_wrap,
            Self::Pair => c.auto_pair,
            Self::Service => c.lsp_enabled,
            Self::Harness => c.agent.detail().is_some_and(|p| p.enabled),
            Self::FontPath => c
                .font_paths
                .get(c.dialog.font_index)
                .is_some_and(|p| !c.disabled_font_paths.contains(p)),
            Self::Minimap => c.minimap_enabled,
            Self::Inlay => c.inlay,
            Self::Parameters => c.parameters,
            Self::Types => c.inlay_type_hints,
            Self::AutoSave => c.auto_save,
            Self::Format => c.format,
            Self::References => c.inline_refs_citations,
            Self::Footnotes => c.inline_footnotes,
            Self::Images => c.image_hover_preview,
            Self::SystemFonts => c.scan_system_fonts,
            Self::Spread => c.spread,
            Self::Paper => c.dark_paper,
            Self::Hud => c.hud_details,
            Self::Selection => c.agent.implicit_selection,
        }
    }
    pub(super) fn enabled(self, c: &AppSettings) -> bool {
        if matches!(self, Self::Inlay | Self::Parameters | Self::Types) && !c.lsp_enabled {
            return false;
        }
        Field::Check(self)
            .parent()
            .is_none_or(|parent| parent.value(c))
    }
    fn change(self, s: &mut Workbench, w: &mut Window, cx: &mut Cx) {
        if !self.enabled(&s.settings) || !s.commit_pending(w, cx) {
            return;
        }
        let next = !self.value(&s.settings);
        match self {
            Self::Motion => s.command(K::ReduceMotion, w, cx),
            Self::Format => s.command(K::FormatOnSave, w, cx),
            Self::Paper => s.command(K::ToggleDarkPaper, w, cx),
            _ => s.change_settings(w, cx, |c| match self {
                Self::Ligatures => c.ligatures = next,
                Self::Wrap => c.soft_wrap = next,
                Self::Pair => c.auto_pair = next,
                Self::Service => c.lsp_enabled = next,
                Self::Harness => c.agent.toggle_detail(),
                Self::FontPath => {
                    if let Some(path) = c.font_paths.get(c.dialog.font_index) {
                        if next {
                            c.disabled_font_paths.retain(|p| p != path)
                        } else {
                            c.disabled_font_paths.push(path.clone())
                        }
                    }
                }
                Self::Minimap => c.minimap_enabled = next,
                Self::Inlay => c.inlay = next,
                Self::Parameters => c.parameters = next,
                Self::Types => c.inlay_type_hints = next,
                Self::AutoSave => c.auto_save = next,
                Self::References => c.inline_refs_citations = next,
                Self::Footnotes => c.inline_footnotes = next,
                Self::Images => c.image_hover_preview = next,
                Self::SystemFonts => c.scan_system_fonts = next,
                Self::Spread => c.spread = next,
                Self::Hud => c.hud_details = next,
                Self::Selection => c.agent.implicit_selection = next,
                Self::Motion | Self::Format | Self::Paper => unreachable!(),
            }),
        }
    }
}

impl Workbench {
    // A disabled control never acquires the live action's hover, click or focus
    // listeners. GPUI exposes AccessKit's disabled flag through synthetic nodes.
    pub(super) fn disabled_control(
        &self,
        id: impl Into<ElementId>,
        role: Role,
        title: String,
        reason: L,
    ) -> Stateful<Div> {
        self.disabled_field(id, role, title, reason, None)
    }

    fn disabled_field(
        &self,
        id: impl Into<ElementId>,
        role: Role,
        title: String,
        reason: L,
        toggled: Option<Toggled>,
    ) -> Stateful<Div> {
        let hint = format!("{} · {}", self.t(K::Disabled), self.settings.label(reason));
        let description = hint.clone();
        row()
            .id(id)
            .role(Role::Group)
            .a11y_synthetic_children(move |tree| {
                let mut node = accesskit::Node::new(role);
                node.set_label(title);
                node.set_description(description);
                node.set_disabled();
                if let Some(value) = toggled {
                    node.set_toggled(value);
                }
                tree.push_child(tree.synthetic_node_id("disabled"), node);
            })
            .cursor_default()
            .text_color(rgb(self.ui().text_muted))
            .rounded(px(BUTTON_RADIUS))
            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
    }

    pub(super) fn form_action(
        &self,
        id: impl Into<ElementId>,
        title: String,
        reason: Option<L>,
        cx: &mut Cx,
        run: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        if let Some(reason) = reason {
            return self
                .disabled_control(id, Role::Button, title, reason)
                .flex_shrink_0()
                .justify_center()
                .whitespace_nowrap();
        }
        let accent = self.ui().accent_brand;
        self.action(id, "", false, cx, run)
            .tab_index(0)
            .icon_hint(title)
            .focus_visible(move |d| d.shadow(focus_ring(accent)))
    }

    pub(super) fn form_button(
        &self,
        id: impl Into<ElementId>,
        glyph: &'static str,
        title: String,
        labelled: bool,
        cx: &mut Cx,
        run: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        self.form_button_if(id, (glyph, title), labelled, None, cx, run)
    }

    pub(super) fn form_button_if(
        &self,
        id: impl Into<ElementId>,
        (glyph, title): (&'static str, String),
        labelled: bool,
        reason: Option<L>,
        cx: &mut Cx,
        run: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        let ui = self.ui();
        let ink = if reason.is_some() {
            ui.text_muted
        } else {
            ui.text_secondary
        };
        let icon = if glyph == "restore" {
            svg().data(RESTORE).size(px(14.)).text_color(rgb(ink))
        } else {
            chrome::icon(glyph, 14., ink)
        };
        self.form_action(id, title.clone(), reason, cx, run)
            .h(px(26.))
            .px(px(8.))
            .gap(px(5.))
            .text_size(px(12.))
            .line_height(px(18.))
            .child(icon.flex_shrink_0())
            .map(|d| {
                if labelled {
                    d.child(title)
                } else {
                    d.size(px(24.)).p_0()
                }
            })
    }

    pub(super) fn property_row(
        &self,
        layout: SheetLayout,
        entry: &Entry,
        control: impl IntoElement,
    ) -> Div {
        let nested = entry.field.parent().is_some();
        let inset = if nested { INDENT } else { 0. };
        let field = entry.field;
        let hint = entry.hint.clone();
        let label = div()
            .id(SharedString::from(format!("label-{field:?}")))
            .aria_description(hint.clone())
            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
            .flex_shrink_0()
            .text_size(px(12.5))
            .line_height(px(18.))
            .when(!layout.stacked(), |d| {
                d.text_right()
                    .w(px(layout.label_width() - inset))
                    .pt(px(4.))
            })
            .when(nested && !self.settings.minimap_enabled, |d| {
                d.text_color(rgb(self.ui().text_muted))
            })
            .child(format!(
                "{}{}",
                entry.title,
                if self.settings.english { ":" } else { "：" }
            ));
        let group = if layout.stacked() {
            col().gap(px(4.))
        } else {
            hbox().items_start().gap(px(10.))
        };
        group
            .pl(px(inset))
            .w_full()
            .flex_shrink_0()
            .child(label)
            .child(
                col()
                    .debug_selector(move || format!("value-{field:?}"))
                    .max_w(px(layout.value_width()))
                    .when(!layout.stacked(), |d| d.flex_1())
                    .min_h(px(26.))
                    .justify_center()
                    .child(control),
            )
    }

    pub(super) fn check_row(&self, check: Check, entry: &Entry, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let s = self.theme.mode().surfaces();
        let enabled = check.enabled(&self.settings);
        let checked = check.value(&self.settings);
        let id = ("settings-check", check as usize);
        let toggled = if checked {
            Toggled::True
        } else {
            Toggled::False
        };
        let control = if enabled {
            let hint = entry.hint.clone();
            row()
                .id(id)
                .role(Role::CheckBox)
                .aria_label(entry.title.clone())
                .aria_description(hint.clone())
                .aria_toggled(toggled)
                .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                .tab_index(0)
                .cursor_pointer()
                .text_color(rgb(ui.text_primary))
                .hover(move |d| d.bg(rgb(ui.bg_elevated)))
                .focus_visible(move |d| d.shadow(focus_ring(s.blue)))
                .on_click(cx.listener(move |s, _, w, cx| check.change(s, w, cx)))
        } else {
            let reason = if !self.settings.lsp_enabled
                && matches!(check, Check::Inlay | Check::Types | Check::Parameters)
            {
                L::EnableService
            } else {
                L::DisabledOption
            };
            self.disabled_field(
                id,
                Role::CheckBox,
                entry.title.clone(),
                reason,
                Some(toggled),
            )
        };
        let square = row()
            .debug_selector(move || format!("square-{check:?}"))
            .justify_center()
            .flex_shrink_0()
            .size(px(15.))
            .rounded(px(CHECKBOX_RADIUS))
            .border_1()
            .border_color(rgb(if checked && enabled {
                s.primary_border.unwrap_or(s.primary)
            } else {
                s.control_border
            }))
            .bg(rgb(if checked && enabled {
                s.primary
            } else {
                self.well()
            }))
            .when(checked, |d| {
                d.child(
                    svg()
                        .data(CHECK_MARK)
                        .size(px(13.))
                        .text_color(rgb(if enabled {
                            s.primary_button_fg
                        } else {
                            ui.text_muted
                        })),
                )
            });
        div()
            .when(entry.field.parent().is_some(), |d| d.pl(px(INDENT)))
            .child(
                control
                    .debug_selector(move || format!("check-{check:?}"))
                    .min_h(px(26.))
                    .w_full()
                    .gap(px(7.))
                    .rounded(px(ROW_RADIUS))
                    .child(square)
                    .child(div().min_w_0().flex_1().child(entry.title.clone())),
            )
    }
}
/// GPUI's component ring is 3px and translucent. Settings reserves an
/// opaque 2px band around each actual input, outside the R4 border.
pub(super) fn input_frame(state: &Entity<InputState>, background: u32, height: f32) -> InputFrame {
    let input = Input::new(state)
        .small()
        .focus_bordered(false)
        .bg(rgb(background))
        .text_size(px(12.))
        .line_height(px(18.))
        .px(px(7.))
        .gap(px(6.))
        .rounded(px(ROW_RADIUS));
    InputFrame {
        state: state.clone(),
        input: Styled::h(input, px(height)),
    }
}

#[derive(IntoElement)]
pub(super) struct InputFrame {
    state: Entity<InputState>,
    input: Input,
}
impl InputFrame {
    pub(super) fn aria_label(self, title: String) -> Self {
        Self {
            input: self.input.aria_label(title),
            ..self
        }
    }
    pub(super) fn with_parts(self, apply: impl FnOnce(Input) -> Input) -> Self {
        Self {
            input: apply(self.input),
            ..self
        }
    }
}
impl RenderOnce for InputFrame {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        self.input
            .when(self.state.focus_handle(cx).is_focused(w), |d| {
                d.shadow(focus_ring_color(cx.theme().ring))
            })
    }
}

impl Workbench {
    pub(super) fn well(&self) -> u32 {
        if self.settings.light {
            self.ui().bg_window
        } else {
            self.ui().bg_sidebar
        }
    }
    pub(super) fn master_item(
        &self,
        prefix: &'static str,
        i: usize,
        title: String,
        active: bool,
    ) -> Stateful<Div> {
        let colors = self.theme.mode().surfaces();
        let hover = self.theme.hover_surface(self.well());
        let hint = title.clone();
        row()
            .id((prefix, i))
            .debug_selector(move || format!("{prefix}-{i}"))
            .role(Role::ListBoxOption)
            .aria_selected(active)
            .aria_label(title.clone())
            .tab_index(0)
            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
            .h(px(24.))
            .flex_shrink_0()
            .px(px(6.))
            .cursor_pointer()
            .rounded(px(ROW_RADIUS))
            .text_size(px(12.))
            .when(active, |d| {
                d.bg(rgb(colors.active_bg(self.well())))
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .when(!active, |d| d.hover(move |d| d.bg(rgb(hover))))
            .focus_visible(move |d| d.border_2().border_color(rgb(colors.blue)).px(px(4.)))
            .child(div().min_w_0().truncate().child(title))
    }
    pub(super) fn master_detail(
        &self,
        layout: SheetLayout,
        actions: Div,
        rows: Stateful<Div>,
        detail: Div,
    ) -> Div {
        let ui = self.ui();
        let narrow = layout.width < 560.;
        let master = col()
            .flex_shrink_0()
            .border_1()
            .border_color(rgb(ui.border_strong))
            .bg(rgb(self.well()))
            .rounded(px(ROW_RADIUS))
            .overflow_hidden()
            .child(
                row()
                    .h(px(30.))
                    .pl(px(4.))
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(rgb(ui.border_subtle))
                    .child(actions),
            )
            .child(rows);
        if narrow {
            col().gap(px(12.)).child(master.h(px(126.))).child(detail)
        } else {
            hbox()
                .items_start()
                .child(master.w(px(160.)).h(px(246.)))
                .child(
                    div()
                        .ml(px(6.))
                        .mr(px(6.))
                        .w(px(1.))
                        .flex_shrink_0()
                        .self_stretch()
                        .bg(rgb(ui.border_subtle)),
                )
                .child(detail.flex_1())
        }
    }
    pub(super) fn verification_row(&self, ok: Option<bool>, text: String) -> Div {
        let ui = self.ui();
        let colors = self.theme.mode().surfaces();
        hbox()
            .min_h(px(18.))
            .gap(px(4.))
            .text_size(px(12.))
            .line_height(px(18.))
            .text_color(rgb(if ok == Some(false) {
                ui.diagnostic_error
            } else {
                ui.text_secondary
            }))
            .when_some(ok, |d, success| {
                d.child(
                    chrome::icon(
                        if success { "check" } else { "x" },
                        12.,
                        if success {
                            colors.emerald
                        } else {
                            ui.diagnostic_error
                        },
                    )
                    .flex_shrink_0()
                    .mt(px(3.)),
                )
            })
            .child(div().flex_1().min_w_0().child(text))
    }
    pub(super) fn path_suffix(
        &self,
        field: EditField,
        available: bool,
        cx: &mut Cx,
        browse: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Div {
        let ui = self.ui();
        let button = |id: &str| SharedString::from(format!("{id}-{field:?}"));
        let disabled = (field == EditField::Tinymist && !self.settings.lsp_enabled)
            .then_some(L::EnableService);
        let sources = disabled.or_else(|| (!available).then_some(L::NoSources));
        let border = self.theme.control_border();
        row()
            .flex_shrink_0()
            .h(px(26.))
            .border_y_1()
            .border_r_1()
            .border_color(rgb(border))
            .rounded_r(px(ROW_RADIUS))
            .bg(rgb(self.well()))
            .child(
                self.form_button_if(
                    button("browse"),
                    ("folder", self.t(K::Browse)),
                    false,
                    disabled,
                    cx,
                    browse,
                )
                .debug_selector(move || format!("browse-{field:?}"))
                .rounded_none(),
            )
            .child(
                self.form_action(
                    button("sources"),
                    self.settings.label(L::SourceList),
                    sources,
                    cx,
                    move |s, _, cx| {
                        let menu = &mut s.settings.dialog.source_menu;
                        *menu = (*menu != Some(field)).then_some(field);
                        cx.notify()
                    },
                )
                .debug_selector(move || format!("sources-{field:?}"))
                .size(px(24.))
                .p_0()
                .rounded_l_none()
                .border_l_1()
                .border_color(rgb(border))
                .child(chrome::icon(
                    "chevron-down",
                    12.,
                    if sources.is_some() {
                        ui.text_muted
                    } else {
                        ui.text_secondary
                    },
                )),
            )
    }
    pub(super) fn source_choices(&self, field: EditField, cx: &mut Cx) -> Div {
        if self.settings.dialog.source_menu != Some(field) {
            return div();
        }
        let label = self.settings.label(if field == EditField::Tinymist {
            L::Bundled
        } else {
            L::SystemDefault
        });
        row().child(
            self.action(
                SharedString::from(format!("source-{field:?}")),
                label,
                false,
                cx,
                move |s, w, cx| {
                    s.change_settings(w, cx, |c| {
                        c.dialog.source_menu = None;
                        if c.dialog.editing == field {
                            c.reset_input()
                        }
                        match field {
                            EditField::Tinymist => c.lsp_override_path = None,
                            EditField::Cache => c.package_cache_path = None,
                            _ => {
                                c.agent.edit_field(field, "");
                            }
                        }
                    })
                },
            )
            .tab_index(0),
        )
    }
}
