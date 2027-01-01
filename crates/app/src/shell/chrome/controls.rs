use super::super::*;
use super::Signal;
use typeditor_theme::tokens::{PILL, icon_svg as icon};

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

fn icon_caption(
    button: Stateful<Div>,
    glyph: &'static str,
    label: SharedString,
    color: u32,
) -> Stateful<Div> {
    button
        .gap(px(6.))
        .child(icon(glyph, 16., color).flex_shrink_0())
        .when(!label.is_empty(), |d| {
            d.child(div().min_w_0().truncate().child(label))
        })
}

impl Workbench {
    pub(super) fn more_trigger(
        &self,
        id: &'static str,
        edge: f32,
    ) -> gpui_component::button::Button {
        use gpui_component::{
            FocusableExt,
            button::{Button, ButtonVariants},
        };
        let label = self.t(K::More);
        Button::new(id)
            .debug_selector(|| id.into())
            .ghost()
            .focus_ring(false)
            .map(|button| keyboard_focus(button, self.theme.mode()))
            .compact()
            .size(px(edge))
            .accessibility_label(label.clone())
            .tooltip(label)
            .child(icon("more-horizontal", 16., self.ui().text_secondary))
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
    fn action_frame(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        active: bool,
        hover: Option<u32>,
        cx: &mut Cx,
        callback: Option<impl Fn(&mut Self, &mut Window, &mut Cx) + 'static>,
    ) -> Stateful<Div> {
        let ui = self.ui();
        row()
            .id(id)
            .role(Role::Button)
            .aria_label(label.into())
            .flex_shrink_0()
            .justify_center()
            .h(px(28.))
            .px(px(7.))
            .map(|d| keyboard_focus(d, self.theme.mode()))
            .rounded(px(BUTTON_RADIUS))
            .whitespace_nowrap()
            .text_color(rgb(ui.text_secondary))
            .when(active, |d| {
                d.bg(rgb(self.theme.selected_bg()))
                    .text_color(rgb(ui.text_primary))
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .map(|button| {
                let Some(callback) = callback else {
                    return button
                        .cursor_default()
                        .text_color(rgb(ui.text_muted))
                        .aria_description(self.t(K::Disabled));
                };
                button
                    .when_some(hover.filter(|_| !active), |d, hover| {
                        d.hover(move |d| d.bg(rgb(hover)))
                    })
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, w, cx| {
                        w.prevent_default();
                        cx.stop_propagation()
                    })
                    .on_click(cx.listener(move |s, _, w, cx| {
                        cx.stop_propagation();
                        callback(s, w, cx)
                    }))
            })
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
        self.action_frame(
            id,
            label.clone(),
            active,
            Some(self.theme.toolbar_hover_bg()),
            cx,
            Some(callback),
        )
        .when(!label.is_empty(), |d| d.child(label))
    }

    pub(in crate::shell) fn outlined_action(
        &self,
        id: impl Into<ElementId>,
        glyph: Option<&'static str>,
        label: impl Into<SharedString>,
        cx: &mut Cx,
        callback: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        let label = label.into();
        let button = self.outlined_frame(id, label.clone(), cx, Some(callback));
        match glyph {
            Some(glyph) => icon_caption(button, glyph, label, self.ui().text_secondary),
            None => button.child(label),
        }
    }

    pub(in crate::shell) fn outlined_frame(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        cx: &mut Cx,
        callback: Option<impl Fn(&mut Self, &mut Window, &mut Cx) + 'static>,
    ) -> Stateful<Div> {
        let enabled = callback.is_some();
        self.action_frame(id, label, false, None, cx, callback)
            .border_color(rgb(self.theme.control_border()))
            .when(enabled, |d| control_hover(d, self.theme.mode()))
    }

    pub(in crate::shell) fn icon_button(
        &self,
        id: impl Into<ElementId>,
        glyph: &'static str,
        label: impl Into<SharedString>,
        active: bool,
        cx: &mut Cx,
        callback: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        self.action(id, "", active, cx, callback)
            .icon_hint(label)
            .tab_index(0)
            .size(px(24.))
            .p_0()
            .rounded(px(4.))
            .child(icon(glyph, 14., self.ui().text_secondary))
    }

    pub(in crate::shell) fn icon_action(
        &self,
        id: impl Into<ElementId>,
        glyph: &'static str,
        label: impl Into<SharedString>,
        active: bool,
        cx: &mut Cx,
        callback: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        let label = label.into();
        let button = self.action_frame(
            id,
            label.clone(),
            active,
            Some(self.theme.toolbar_hover_bg()),
            cx,
            Some(callback),
        );
        icon_caption(button, glyph, label, self.ui().text_secondary)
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
        let mode = self.theme.mode();
        let s = mode.surfaces();
        let enabled = callback.is_some();
        self.action_frame(id, label, false, Some(s.primary_hover), cx, callback)
            .when(enabled, |d| {
                d.text_color(rgb(s.primary_button_fg))
                    .font_weight(FontWeight::SEMIBOLD)
                    .bg(rgb(s.primary))
                    .active(move |d| d.bg(rgb(s.primary_pressed)))
                    .when_some(s.primary_border, |d, border| {
                        let edge = BoxShadow::new(px(0.), px(0.), rgb(border).into())
                            .spread_radius(px(1.))
                            .inset();
                        // GPUI replaces the entire shadow list on focus.
                        d.shadow(vec![edge.clone()]).focus_visible(move |d| {
                            d.border_color(rgb(s.focus)).shadow(vec![
                                typeditor_theme::tokens::focus_ring_shadow(mode),
                                edge,
                            ])
                        })
                    })
            })
            .when(!enabled, |d| {
                d.border_color(rgb(s.control_border))
                    .bg(rgb(self.ui().bg_canvas))
            })
    }

    pub(in crate::shell) fn primary_action_if(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        glyph: &'static str,
        cx: &mut Cx,
        callback: Option<impl Fn(&mut Self, &mut Window, &mut Cx) + 'static>,
    ) -> Stateful<Div> {
        let label = label.into();
        let ink = if callback.is_some() {
            self.theme.mode().surfaces().primary_button_fg
        } else {
            self.ui().text_muted
        };
        let button = self.primary_frame(id, label.clone(), cx, callback);
        icon_caption(button, glyph, label, ink)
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
            K::OpenFolder => "folder",
            K::OpenFile => "document",
            K::QuickOpen => "search",
            K::TogglePreview => "review",
            K::CloseDrawer | K::Close => {
                return self
                    .action(id, label, active, cx, command)
                    .rounded(px(ROW_RADIUS));
            }
            _ => return self.action(id, label, active, cx, command),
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
        let ui = self.ui();
        let style = self.theme.pill(active, false);
        let hover = self.theme.pill(active, true);
        row()
            .id(id)
            .role(Role::Tab)
            .map(|d| keyboard_focus(d, self.theme.mode()))
            .aria_selected(active)
            .cursor_pointer()
            .flex_shrink_0()
            .h(px(PILL.slot_height - 2. * PILL.padding_y))
            .gap(px(PILL.gap))
            .px(px(PILL.padding_x))
            .py(px(PILL.padding_y))
            .rounded(px(PILL.radius))
            .whitespace_nowrap()
            .text_color(rgb(style.foreground))
            .font_weight(FontWeight(style.weight as f32))
            .when_some(style.background, |d, c| d.bg(rgb(c)))
            .border_1()
            .border_color(
                style
                    .border
                    .map(rgb)
                    .map(Hsla::from)
                    .unwrap_or_else(transparent_black),
            )
            .when(active, |tab| control_hover(tab, self.theme.mode()))
            .when(!active, |tab| {
                tab.hover(move |d| {
                    d.text_color(rgb(hover.foreground))
                        .bg(rgb(hover.background.unwrap_or(ui.bg_elevated)))
                })
            })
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
        let enabled = run.is_some();
        let id = id.into();
        let assistant = matches!(&id,ElementId::Name(name) if name.as_ref()=="assistant");
        let button = self.action_frame(id, "", false, None, cx, run);
        if enabled {
            typeditor_theme::tokens::toggle_frame(
                button.tab_index(0),
                self.theme.mode(),
                host,
                active,
            )
            .when(assistant, |b| self.assistant_badge(b, active))
        } else {
            button
        }
    }
}
