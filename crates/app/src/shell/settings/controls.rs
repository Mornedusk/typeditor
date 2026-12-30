//! Form controls shared by all settings categories and the assistant.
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
                    if s.settings.agent.active != profile {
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
                    if s.settings.agent.field_value(f) != value.as_ref() {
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
            .p(px(2.))
            .min_w_0()
            .flex_1()
            .child(typeditor_theme::tokens::input_frame(Input::new(&state)).aria_label(self.label))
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

pub(super) fn choices() -> Div {
    hbox().flex_wrap().items_center().gap(px(4.))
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
    pub(super) fn field(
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
        .w(px(220.))
        .flex_shrink_0()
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
        col().w_full().debug_selector(|| id.into()).child(Picker {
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

    pub(super) fn toggle(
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

    pub(super) fn setting(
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

    pub(super) fn edit_field(&self, which: EditField, label: String, cx: &mut Cx) -> Stateful<Div> {
        self.icon_action(
            SharedString::from(format!("edit-{which:?}")),
            "write",
            label,
            self.settings.dialog.editing == which,
            cx,
            move |s, w, cx| s.start_edit(which, w, cx),
        )
    }
    pub(super) fn start_edit(&mut self, which: EditField, w: &mut Window, cx: &mut Cx) {
        self.settings.dialog.editing = which;
        self.settings.dialog.invalid = false;
        let value = match which {
            EditField::Primary => self.settings.primary_font.clone(),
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
                    .child(div().min_w(px(94.)).flex_1().p(px(2.)).child(
                        typeditor_theme::tokens::input_frame(Input::new(&self.overlay.input)),
                    ))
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
