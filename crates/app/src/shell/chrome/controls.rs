use super::super::*;
use super::Signal;
use typeditor_theme::{
    tokens::{PILL, icon_svg as icon},
    ui::{ButtonVariant, ControlSize, TextSize, ToggleVariant, UiButton, UiToggle},
};

/// A command names the main entry without identifying a document in the tree.
pub(in crate::shell) fn command_icon(id: &'static str, size: f32, color: u32) -> Div {
    div()
        .relative()
        .flex_shrink_0()
        .size(px(size))
        .child(icon(id, size, color))
        .when(id == "file-typst-main", |d| {
            d.child(
                div()
                    .absolute()
                    .inset_0()
                    .child(icon("main-mark", size, color)),
            )
        })
}

impl Workbench {
    pub(super) fn more_trigger(
        &self,
        id: &'static str,
        edge: f32,
    ) -> gpui_component::button::Button {
        UiButton::new(id, self.theme.mode(), self.ui().bg_window, self.t(K::More))
            .size(ControlSize::Lg)
            .icon_only("more-horizontal")
            .trigger()
            .debug_selector(|| id.into())
            .size(px(edge))
    }

    pub(in crate::shell) fn more_tools<T: Copy + 'static>(
        &self,
        id: &'static str,
        edge: f32,
        items: Vec<(String, T)>,
        cx: &Cx,
        run: fn(&mut Self, T, &mut Window, &mut Cx),
    ) -> AnyElement {
        use gpui_component::menu::{DropdownMenu, PopupMenuItem};
        let weak = cx.weak_entity();
        self.more_trigger(id, edge)
            .dropdown_menu(move |mut menu, _, _| {
                for (label, value) in &items {
                    let view = weak.clone();
                    let value = *value;
                    menu =
                        menu.item(PopupMenuItem::new(label.clone()).on_click(move |_, w, cx| {
                            let _ = view.update(cx, |s, cx| run(s, value, w, cx));
                        }));
                }
                menu
            })
            .into_any_element()
    }
    pub(super) fn badge(
        &self,
        button: Stateful<Div>,
        glyph: &'static str,
        signal: Option<Signal>,
        active: bool,
        outer_inset: f32,
    ) -> Stateful<Div> {
        // Absolute children start inside the button's reserved focus border.
        let offset = px(outer_inset - METRICS.focus_ring_width);
        let host = self.ui().bg_window;
        let knockout = if active {
            self.theme.selected_bg()
        } else {
            host
        };
        let hover = self.theme.hover_surface(host);
        button.relative().when_some(signal, |d, signal| {
            d.group(glyph).child(
                div()
                    .absolute()
                    .right(offset)
                    .top(offset)
                    .size(px(8.))
                    .rounded(px(4.))
                    .p(px(1.))
                    .bg(rgb(knockout))
                    .when(!active, |d| d.group_hover(glyph, move |d| d.bg(rgb(hover))))
                    .child(
                        div()
                            .debug_selector(move || format!("status-dot-{glyph}"))
                            .size(px(6.))
                            .rounded(px(3.))
                            .bg(rgb(signal.color(self.theme))),
                    ),
            )
        })
    }
    pub(in crate::shell) fn assistant_signal(&self) -> Option<Signal> {
        Signal::assistant(
            self.assistant.chat.waiting(),
            self.assistant.chat.streaming(),
        )
    }
    pub(in crate::shell) fn assistant_badge(
        &self,
        button: Stateful<Div>,
        active: bool,
    ) -> Stateful<Div> {
        let signal = self.assistant_signal();
        let button = button.when_some(signal, |b, s| {
            b.aria_description(if s == Signal::Attention {
                self.t(K::WaitingForInput)
            } else {
                self.t(K::AssistantStreaming)
            })
        });
        self.badge(button, "assistant", signal, active, 2.)
    }
    pub(in crate::shell) fn action(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        active: bool,
        cx: &mut Cx,
        callback: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        let label = label.into();
        let mode = self.theme.mode();
        let host = self.ui().bg_window;
        let button = if active {
            UiToggle::new(id, mode, host, label.clone(), active)
                .size(ControlSize::Lg)
                .frame()
        } else {
            UiButton::new(id, mode, host, label.clone())
                .size(ControlSize::Lg)
                .frame()
        };
        Self::bind_action(button, cx, callback).when(!label.is_empty(), |d| d.child(label))
    }

    pub(in crate::shell) fn outlined_action(
        &self,
        id: impl Into<ElementId>,
        glyph: Option<&'static str>,
        label: impl Into<SharedString>,
        cx: &mut Cx,
        callback: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        let button = self.command_control(id, label, ButtonVariant::Outlined, true);
        let button = match glyph {
            Some(glyph) => button.icon(glyph),
            None => button,
        };
        Self::bind_action(button.build(), cx, callback)
    }

    pub(in crate::shell) fn outlined_frame(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        cx: &mut Cx,
        callback: Option<impl Fn(&mut Self, &mut Window, &mut Cx) + 'static>,
    ) -> Stateful<Div> {
        let button = self.command_control(id, label, ButtonVariant::Outlined, callback.is_some());
        button
            .frame()
            .when_some(callback, |button, run| Self::bind_action(button, cx, run))
    }

    pub(in crate::shell) fn icon_button(
        &self,
        id: impl Into<ElementId>,
        glyph: &'static str,
        label: impl Into<SharedString>,
        _active: bool,
        cx: &mut Cx,
        callback: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        let button = UiButton::new(id, self.theme.mode(), self.ui().bg_window, label)
            .size(ControlSize::Sm)
            .icon_only(glyph)
            .build();
        Self::bind_action(button, cx, callback)
    }

    pub(in crate::shell) fn icon_action(
        &self,
        id: impl Into<ElementId>,
        glyph: &'static str,
        label: impl Into<SharedString>,
        _active: bool,
        cx: &mut Cx,
        callback: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        let button = UiButton::new(id, self.theme.mode(), self.ui().bg_window, label)
            .size(ControlSize::Lg)
            .icon(glyph)
            .build();
        Self::bind_action(button, cx, callback)
    }

    pub(in crate::shell) fn primary_action(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        glyph: &'static str,
        cx: &mut Cx,
        callback: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        self.primary_action_if(id, label, glyph, cx, Some(callback))
    }

    pub(in crate::shell) fn primary_frame(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        cx: &mut Cx,
        callback: Option<impl Fn(&mut Self, &mut Window, &mut Cx) + 'static>,
    ) -> Stateful<Div> {
        let button = self.command_control(id, label, ButtonVariant::Primary, callback.is_some());
        button
            .frame()
            .when_some(callback, |button, run| Self::bind_action(button, cx, run))
    }

    pub(in crate::shell) fn primary_action_if(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        glyph: &'static str,
        cx: &mut Cx,
        callback: Option<impl Fn(&mut Self, &mut Window, &mut Cx) + 'static>,
    ) -> Stateful<Div> {
        let button = self.command_control(id, label, ButtonVariant::Primary, callback.is_some());
        button
            .icon(glyph)
            .build()
            .when_some(callback, |button, run| Self::bind_action(button, cx, run))
    }

    fn command_control(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        variant: ButtonVariant,
        enabled: bool,
    ) -> UiButton {
        let button = UiButton::new(id, self.theme.mode(), self.ui().bg_window, label)
            .size(ControlSize::Lg)
            .text_size(TextSize::Sm)
            .variant(variant);
        if enabled {
            button
        } else {
            button.disabled(self.t(K::Disabled))
        }
    }

    pub(in crate::shell) fn button(
        &self,
        k: K,
        label: impl Into<SharedString>,
        active: bool,
        cx: &mut Cx,
    ) -> Stateful<Div> {
        let id = ("action", k as usize);
        let command = move |s: &mut Self, w: &mut Window, cx: &mut Cx| s.command(k, w, cx);
        let glyph = match k {
            K::ThemeDark | K::ThemeLight | K::LanguageZhCn | K::LanguageEnUs => {
                let toggle =
                    UiToggle::new(id, self.theme.mode(), self.ui().bg_window, label, active)
                        .size(ControlSize::Lg);
                return Self::bind_action(toggle.build(), cx, command);
            }
            K::OpenFolder => "folder",
            K::OpenFile => "document",
            K::QuickOpen => "search",
            K::TogglePreview => "review",
            K::CloseDrawer | K::Close => {
                return self
                    .action(id, label, active, cx, command)
                    .rounded(px(ROW_RADIUS));
            }
            _ if active => {
                let button = self.command_control(id, label, ButtonVariant::Primary, true);
                return Self::bind_action(button.build(), cx, command);
            }
            _ => return self.action(id, label, false, cx, command),
        };
        if active {
            return self.primary_action(id, label, glyph, cx, command);
        }
        self.icon_action(id, glyph, label, false, cx, command)
    }
    pub(in crate::shell) fn track(&self) -> Div {
        row()
            .flex_shrink_0()
            .h(px(32.))
            .p(px(SEGMENT_TRACK_PADDING))
            .gap(px(PILL.gap))
            .rounded(px(SEGMENT_TRACK_RADIUS))
            .bg(rgb(self.ui().bg_window))
    }
    pub(in crate::shell) fn pill(&self, id: impl Into<ElementId>, active: bool) -> Stateful<Div> {
        UiToggle::new(id, self.theme.mode(), self.ui().bg_window, "", active)
            .size(ControlSize::Lg)
            .variant(ToggleVariant::Segmented)
            .frame()
            .gap(px(PILL.gap))
            .on_mouse_down(MouseButton::Left, |_, w, cx| {
                w.prevent_default();
                cx.stop_propagation()
            })
    }
    /// A selected rail or panel control keeps the shared selection fill on hover.
    pub(in crate::shell) fn panel_toggle(
        &self,
        id: impl Into<ElementId>,
        active: bool,
        host: u32,
        cx: &mut Cx,
        run: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        self.tool_toggle(id, active, host, cx, Some(run)).relative()
    }

    pub(in crate::shell) fn tool_toggle(
        &self,
        id: impl Into<ElementId>,
        active: bool,
        host: u32,
        cx: &mut Cx,
        run: Option<impl Fn(&mut Self, &mut Window, &mut Cx) + 'static>,
    ) -> Stateful<Div> {
        let id = id.into();
        let assistant = matches!(&id, ElementId::Name(name) if name.as_ref() == "assistant");
        let enabled = run.is_some();
        let toggle = UiToggle::new(id, self.theme.mode(), host, "", active).size(ControlSize::Lg);
        let toggle = if enabled {
            toggle
        } else {
            toggle.disabled(self.t(K::Disabled))
        };
        toggle
            .frame()
            .when_some(run, |button, run| Self::bind_action(button, cx, run))
            .when(assistant && enabled, |button| {
                self.assistant_badge(button, active)
            })
    }

    pub(in crate::shell) fn bind_action(
        button: Stateful<Div>,
        cx: &mut Cx,
        run: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        button
            .on_mouse_down(MouseButton::Left, |_, w, cx| {
                w.prevent_default();
                cx.stop_propagation();
            })
            .on_click(cx.listener(move |s, _, w, cx| {
                cx.stop_propagation();
                run(s, w, cx);
            }))
    }
}
