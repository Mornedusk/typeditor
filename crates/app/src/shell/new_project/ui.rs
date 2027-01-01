use super::*;
use typeditor_theme::tokens::FocusInputFrame;

const FIELD_HEIGHT: f32 = 26.;
const PROPERTY_WIDTH: f32 = 148.;
const TEMPLATE_HEIGHT: f32 = 44.;

fn field(
    input: &Entity<InputState>,
    label: String,
    selector: &'static str,
    mode: ThemeMode,
    disabled: bool,
    cx: &App,
) -> FocusInputFrame {
    FocusInputFrame {
        field: input.entity_id(),
        focus: input.focus_handle(cx),
        mode,
        frame: div()
            .debug_selector(move || selector.into())
            .w_full()
            .min_w_0()
            .h(px(FIELD_HEIGHT))
            .rounded(px(BUTTON_RADIUS))
            .bg(rgb(mode.surfaces().input_bg))
            .child(
                Input::new(input)
                    .aria_label(label)
                    .appearance(false)
                    .disabled(disabled)
                    .h_full(),
            ),
    }
}

fn property(label: String, value: impl IntoElement) -> Div {
    row()
        .flex_shrink_0()
        .gap_2()
        .child(
            div()
                .w(px(PROPERTY_WIDTH))
                .flex_shrink_0()
                .truncate()
                .child(label),
        )
        .child(div().flex_1().min_w_0().child(value))
}

// Keep the scroll handle with the view so keyboard navigation can reveal rows
// outside the viewport without giving each virtual row its own focus handle.
#[derive(IntoElement)]
struct TemplateList {
    list: UniformList,
    workbench: WeakEntity<Workbench>,
    mode: ThemeMode,
    label: String,
    creating: bool,
}

impl RenderOnce for TemplateList {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let scroll = w
            .use_keyed_state("project-template-scroll", cx, |_, _| {
                UniformListScrollHandle::new()
            })
            .read(cx)
            .clone();
        div()
            .id("project-template-list-box")
            .debug_selector(|| "project-template-list".into())
            .role(Role::ListBox)
            .aria_label(self.label)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .rounded(px(ROW_RADIUS))
            .map(|d| keyboard_focus(d, self.mode))
            .child(self.list.track_scroll(&scroll))
            .when(!self.creating, |d| {
                d.tab_index(0)
                    .on_key_down(move |event: &KeyDownEvent, w, cx| {
                        if let Some(workbench) = self.workbench.upgrade() {
                            workbench.update(cx, |s, cx| {
                                s.move_template_selection(event, &scroll, w, cx)
                            });
                        }
                    })
            })
    }
}

impl Workbench {
    fn wizard_for_paint(&self) -> Option<&Wizard> {
        self.home
            .wizard
            .as_ref()
            .or(self.motion.exiting_wizard.as_deref())
    }

    pub(in crate::shell) fn new_project_body(&self, cx: &mut Cx) -> Div {
        let body = col()
            .debug_selector(|| "new-project-body".into())
            .w_full()
            .flex_1()
            .min_h_0();
        let Some(wizard) = self.wizard_for_paint() else {
            return body;
        };
        let ui = self.ui();
        let mode = self.theme.mode();
        let creating = wizard.creating;
        let name = self.t(K::ProjectName);
        let location = self.t(K::ProjectLocation);
        let name_value = wizard.name.read(cx).value();
        let location_value = wizard.location.read(cx).value();
        let validation = if !name_value.is_empty() && validate_project_name(&name_value).is_err() {
            Some(K::InvalidProjectName)
        } else if wizard.checked_location.as_ref() == Some(&location_value)
            && !wizard.location_valid
        {
            Some(K::InvalidProjectLocation)
        } else {
            None
        };
        let error = wizard
            .error
            .clone()
            .or_else(|| validation.map(|key| self.t(key)));
        let target = wizard
            .target(cx)
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "—".into());
        let browse_disabled = creating || wizard.picking_location;
        let browse_label = SharedString::from(self.t(K::Browse));
        let browse = self
            .outlined_frame(
                "project-browse",
                browse_label.clone(),
                cx,
                (!browse_disabled).then_some(Self::browse_project_location),
            )
            .debug_selector(|| "project-browse".into())
            .when(!browse_disabled, |d| d.tab_index(0))
            .h(px(FIELD_HEIGHT))
            .px_2()
            .child(browse_label);
        let refresh_label = self.t(K::Refresh);
        let refresh = if creating || wizard.loading {
            row()
                .id("project-refresh-disabled")
                .role(Role::Button)
                .aria_description(self.t(K::Disabled))
                .icon_hint(refresh_label)
                .child(chrome::icon("rebuild", 14., ui.text_muted))
        } else {
            self.icon_button(
                "project-refresh",
                "rebuild",
                refresh_label,
                false,
                cx,
                Self::refresh_templates,
            )
        };
        let status = if wizard.loading {
            Some(K::TemplatesLoading)
        } else if wizard.offline {
            Some(K::TemplatesOffline)
        } else {
            None
        };
        let empty = wizard.selected.is_none();
        let empty_label = self.t(K::EmptyProject);
        let empty_row = row()
            .id("project-empty-template")
            .debug_selector(|| "project-empty-template".into())
            .role(Role::Button)
            .aria_label(empty_label.clone())
            .aria_toggled(empty.into())
            .h(px(FIELD_HEIGHT))
            .flex_shrink_0()
            .gap_2()
            .px_2()
            .rounded(px(ROW_RADIUS))
            .map(|d| keyboard_focus(d, mode))
            .when(empty, |d| d.bg(rgb(self.theme.selected_bg())))
            .when(!creating, |d| {
                let hover = self.theme.toolbar_hover_bg();
                d.tab_index(0)
                    .cursor_pointer()
                    .when(!empty, |d| d.hover(move |d| d.bg(rgb(hover))))
                    .on_click(cx.listener(|s, _, _, cx| s.select_template(None, cx)))
            })
            .child(chrome::icon("document", 14., ui.text_secondary))
            .child(div().flex_1().truncate().child(empty_label))
            .when(empty, |d| {
                d.child(chrome::icon("check", 14., ui.text_primary))
            });

        let universe = self.t(K::UniverseTemplates);
        let count = wizard.filtered(cx).len();
        let can_create = wizard.can_create(cx);
        let create_label = self.t(if creating {
            K::CreatingProject
        } else {
            K::CreateProject
        });
        body.px(px(12.))
            .py(px(8.))
            .gap_2()
            .text_size(px(12.))
            .line_height(px(16.))
            .text_color(rgb(ui.text_primary))
            .child(property(
                name.clone(),
                field(&wizard.name, name, "project-name-field", mode, creating, cx),
            ))
            .child(property(
                location.clone(),
                row()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(field(
                        &wizard.location,
                        location,
                        "project-location-field",
                        mode,
                        creating,
                        cx,
                    )))
                    .child(browse),
            ))
            .child(property(
                self.t(K::ProjectTarget),
                div()
                    .id("project-target-path")
                    .debug_selector(|| "project-target-path".into())
                    .text_color(rgb(ui.text_secondary))
                    .tooltip({
                        let target = SharedString::from(target.clone());
                        move |w, cx| Tooltip::new(target.clone()).build(w, cx)
                    })
                    .child(div().truncate().child(target)),
            ))
            .when_some(error, |d, error| {
                d.child(
                    div()
                        .id("project-validation")
                        .role(Role::Alert)
                        .aria_label(error.clone())
                        .debug_selector(|| "project-validation".into())
                        .flex_shrink_0()
                        .h(px(16.))
                        .overflow_hidden()
                        .text_color(rgb(ui.diagnostic_error))
                        .tooltip({
                            let message = SharedString::from(error.clone());
                            move |w, cx| Tooltip::new(message.clone()).build(w, cx)
                        })
                        .child(div().truncate().child(error)),
                )
            })
            .child(empty_row)
            .child(
                row()
                    .h(px(26.))
                    .flex_shrink_0()
                    .gap_2()
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(universe.clone()),
                    )
                    .child(div().flex_1().min_w_0().when_some(status, |d, key| {
                        let hint = SharedString::from(self.t(key));
                        d.child(
                            div()
                                .id("project-template-status")
                                .tooltip({
                                    let hint = hint.clone();
                                    move |w, cx| Tooltip::new(hint.clone()).build(w, cx)
                                })
                                .child(
                                    div()
                                        .truncate()
                                        .text_color(rgb(ui.text_secondary))
                                        .child(hint),
                                ),
                        )
                    }))
                    .child(refresh.size(px(26.)).flex_shrink_0().justify_center().p_0()),
            )
            .child(div().flex_shrink_0().child(field(
                &wizard.search,
                self.t(K::SearchTemplates),
                "project-template-search",
                mode,
                creating,
                cx,
            )))
            .when_else(
                count == 0,
                |d| {
                    d.child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .text_color(rgb(ui.text_secondary))
                            .when(status.is_none(), |d| d.child(self.t(K::NoResults))),
                    )
                },
                |d| {
                    d.child(TemplateList {
                        list: uniform_list(
                            "project-template-rows",
                            count,
                            cx.processor(Self::template_rows),
                        )
                        .with_sizing_behavior(ListSizingBehavior::Auto)
                        .w_full()
                        .flex_1()
                        .min_h_0(),
                        workbench: cx.weak_entity(),
                        mode,
                        label: universe,
                        creating,
                    })
                },
            )
            .child(
                row().justify_end().flex_shrink_0().child(
                    self.primary_frame(
                        "project-create",
                        create_label.clone(),
                        cx,
                        can_create.then_some(Self::create_project),
                    )
                    .debug_selector(|| "project-create".into())
                    .when(can_create, |d| d.tab_index(0))
                    .h(px(FIELD_HEIGHT))
                    .px(px(12.))
                    .child(create_label),
                ),
            )
    }

    fn move_template_selection(
        &mut self,
        event: &KeyDownEvent,
        scroll: &UniformListScrollHandle,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(wizard) = self.home.wizard.as_ref().filter(|wizard| !wizard.creating) else {
            return;
        };
        let filtered = wizard.filtered(cx);
        let Some(last) = filtered.len().checked_sub(1) else {
            return;
        };
        let current = wizard.selected.as_ref().and_then(|selected| {
            filtered.iter().position(|&index| {
                let template = &wizard.templates[index];
                template.name == selected.name && template.version == selected.version
            })
        });
        let next = match event.keystroke.key.as_str() {
            "up" => current.map_or(last, |index| index.saturating_sub(1)),
            "down" => current.map_or(0, |index| (index + 1).min(last)),
            "home" => 0,
            "end" => last,
            _ => return,
        };
        let index = filtered[next];
        w.prevent_default();
        cx.stop_propagation();
        self.select_template(Some(index), cx);
        // Changing the selection can remove the former selection from a filtered list.
        if let Some(position) = self
            .home
            .wizard
            .as_ref()
            .and_then(|wizard| wizard.filtered(cx).iter().position(|&item| item == index))
        {
            scroll.scroll_to_item(position, ScrollStrategy::Nearest);
        }
    }

    fn template_rows(
        &mut self,
        range: std::ops::Range<usize>,
        _: &mut Window,
        cx: &mut Cx,
    ) -> Vec<Stateful<Div>> {
        let Some(wizard) = self.wizard_for_paint() else {
            return Vec::new();
        };
        let ui = self.ui();
        let hover = self.theme.toolbar_hover_bg();
        let filtered = wizard.filtered(cx);
        range
            .filter_map(|position| {
                let &index = filtered.get(position)?;
                let template = wizard.templates.get(index)?;
                let selected = wizard.selected.as_ref().is_some_and(|current| {
                    current.name == template.name && current.version == template.version
                });
                let package = format!("@preview/{}:{}", template.name, template.version);
                let description = template.description.clone().unwrap_or_default();
                let authors = template.authors.join(", ");
                let category = template.categories.first();
                let detail = [
                    Some(description.as_str()),
                    Some(authors.as_str()),
                    category.map(String::as_str),
                ]
                .into_iter()
                .flatten()
                .filter(|value| !value.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
                let detail = SharedString::from(detail);
                Some(
                    row()
                        .id(("project-template", index))
                        .debug_selector(move || format!("project-template-row-{index}"))
                        .role(Role::ListBoxOption)
                        .aria_label(package.clone())
                        .aria_description(detail.clone())
                        .aria_selected(selected)
                        .aria_position_in_set(position + 1)
                        .aria_size_of_set(filtered.len())
                        .when(selected, |d| {
                            d.aria_active_descendant().bg(rgb(self.theme.selected_bg()))
                        })
                        .when(!wizard.creating, |d| {
                            d.cursor_pointer()
                                .when(!selected, |d| d.hover(move |d| d.bg(rgb(hover))))
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    s.select_template(Some(index), cx)
                                }))
                        })
                        .when(!detail.is_empty(), |d| {
                            d.tooltip(move |w, cx| Tooltip::new(detail.clone()).build(w, cx))
                        })
                        .h(px(TEMPLATE_HEIGHT))
                        .w_full()
                        .rounded(px(ROW_RADIUS))
                        .px_2()
                        .gap_2()
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .truncate()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(package),
                                )
                                .child(
                                    row()
                                        .min_w_0()
                                        .gap_2()
                                        .text_color(rgb(ui.text_secondary))
                                        .when(!description.is_empty(), |d| {
                                            d.child(
                                                div()
                                                    .min_w_0()
                                                    .flex_1()
                                                    .truncate()
                                                    .child(description),
                                            )
                                        })
                                        .when(!authors.is_empty(), |d| {
                                            d.child(
                                                div()
                                                    .min_w_0()
                                                    .max_w(relative(0.4))
                                                    .truncate()
                                                    .child(authors),
                                            )
                                        }),
                                ),
                        )
                        .when_some(category, |d, category| {
                            d.child(
                                div()
                                    .max_w(px(92.))
                                    .truncate()
                                    .px_1()
                                    .rounded(px(BUTTON_RADIUS))
                                    .bg(rgb(ui.bg_elevated))
                                    .text_color(rgb(ui.text_secondary))
                                    .child(category.clone()),
                            )
                        })
                        .child(div().w(px(14.)).flex_shrink_0().when(selected, |d| {
                            d.child(chrome::icon("check", 14., ui.text_primary))
                        })),
                )
            })
            .collect()
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
mod tests {
    use super::*;
    use crate::shell::tests::{WORKFLOW, contrast, project_window, welcome_window};
    use gpui::{Corners, Edges};

    fn seed_templates(shell: &Entity<Workbench>, v: &mut VisualTestContext) {
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                let wizard = s.home.wizard.as_mut().expect("project wizard");
                let templates = (0..80)
                    .map(|index| UniverseTemplate {
                        name: format!("template-{index:02}"),
                        version: "1.0.0".into(),
                        description: Some("A Typst project template".into()),
                        authors: vec!["Template Author".into()],
                        categories: vec!["paper".into()],
                        disciplines: Vec::new(),
                        template_path: "template".into(),
                        entrypoint: "main.typ".into(),
                        updated_at: None,
                    })
                    .collect();
                wizard.replace_catalog(Catalog::new(templates), cx);
                wizard
                    .name
                    .update(cx, |input, cx| input.set_value(":", w, cx));
                cx.notify();
            });
        });
        v.run_until_parked();
    }

    fn assert_wizard_geometry(
        v: &mut VisualTestContext,
        host: Bounds<Pixels>,
    ) -> (Bounds<Pixels>, Bounds<Pixels>) {
        let [
            name,
            location,
            browse,
            target,
            validation,
            empty,
            search,
            list,
            create,
        ] = [
            "project-name-field",
            "project-location-field",
            "project-browse",
            "project-target-path",
            "project-validation",
            "project-empty-template",
            "project-template-search",
            "project-template-list",
            "project-create",
        ]
        .map(|selector| v.debug_bounds(selector).expect(selector));
        for control in [name, location, browse, empty, search, create] {
            assert_eq!(control.size.height, px(26.), "{control:?}");
        }
        assert_eq!(location.top(), browse.top());
        assert!(location.right() < browse.left() && browse.right() <= host.right());
        for pair in [
            name, location, target, validation, empty, search, list, create,
        ]
        .windows(2)
        {
            assert!(pair[0].bottom() <= pair[1].top(), "overlap: {pair:?}");
        }
        assert!(list.size.height >= px(TEMPLATE_HEIGHT));
        assert!(host.top() <= name.top() && create.bottom() <= host.bottom());
        assert!(host.left() <= search.left() && search.right() <= host.right());
        assert!(v.debug_bounds("project-template-row-0").is_some());
        assert!(v.debug_bounds("project-template-row-79").is_none());
        (location, browse)
    }

    #[::core::prelude::v1::test]
    fn new_project_welcome_fits_minimum_viewport_in_both_themes() {
        let _lane = WORKFLOW.lock();
        for light in [false, true] {
            let mut settings = Settings::default();
            settings.set_probe_state(false, true);
            settings.reduce = true;
            settings.light = light;
            settings.english = light;
            let (app, mut v, shell) = welcome_window(settings, size(px(510.), px(400.)));
            v.update(|w, cx| shell.update(cx, |s, cx| s.begin_new_project(w, cx)));
            v.run_until_parked();
            seed_templates(&shell, &mut v);
            let host = v
                .debug_bounds("welcome-viewport")
                .expect("Welcome viewport");
            let resting = assert_wizard_geometry(&mut v, host);
            for (picking, creating) in [(true, false), (false, true), (false, false)] {
                // Render the pending states without opening the native picker or
                // starting a filesystem operation.
                v.update(|_, cx| {
                    shell.update(cx, |s, cx| {
                        let wizard = s.home.wizard.as_mut().expect("project wizard");
                        wizard.picking_location = picking;
                        wizard.creating = creating;
                        cx.notify();
                    });
                });
                v.run_until_parked();
                let (location, browse) = assert_wizard_geometry(&mut v, host);
                assert_eq!((location, browse), resting);
                let create = v.debug_bounds("project-create").expect("Create button");
                v.update(|w, cx| {
                    let workbench = shell.read(cx);
                    let ui = workbench.ui();
                    let border = workbench.theme.control_border();
                    assert!(contrast(ui.text_muted, ui.bg_canvas) >= 4.5);
                    assert!(contrast(ui.text_muted, ui.bg_editor) >= 4.5);
                    let scale = w.scale_factor();
                    let quads = w.painted_quads();
                    for frame in [browse, create] {
                        let rect = w.pixel_snap_bounds(frame).scale(scale);
                        assert!(
                            quads.iter().any(|q| {
                                q.bounds == rect
                                    && q.border_color == rgb(border).into()
                                    && q.border_widths == Edges::all(px(1.).scale(scale))
                                    && q.corner_radii == Corners::all(px(4.).scale(scale))
                            }),
                            "wrong button paint at {rect:?} (light={light}, picking={picking}, creating={creating})"
                        );
                    }
                    let rect = w.pixel_snap_bounds(create).scale(scale);
                    assert!(
                        quads.iter().any(|q| q.bounds == rect
                            && q.background == rgb(ui.bg_canvas).into()),
                        "wrong disabled Create fill (light={light})"
                    );
                });
            }

            v.update(|w, cx| {
                let search = shell
                    .read(cx)
                    .home
                    .wizard
                    .as_ref()
                    .expect("project wizard")
                    .search
                    .clone();
                search.update(cx, |input, cx| {
                    input.replace_all("unmatched template", w, cx)
                });
            });
            v.run_until_parked();
            v.update(|_, cx| {
                let wizard = shell.read(cx).home.wizard.as_ref().expect("project wizard");
                assert!(wizard.filtered(cx).is_empty());
            });
            assert!(v.debug_bounds("project-empty-template").is_some());
            assert!(v.debug_bounds("project-template-list").is_none());
            app.quit();
        }
    }

    #[::core::prelude::v1::test]
    fn new_project_modal_keeps_the_shared_form_painted_during_exit() {
        let _lane = WORKFLOW.lock();
        let (_project, app, mut v, shell) = project_window("= Existing project");
        v.update(|w, cx| shell.update(cx, |s, cx| s.begin_new_project(w, cx)));
        v.run_until_parked();
        seed_templates(&shell, &mut v);
        let dialog = v
            .debug_bounds("new-project-dialog")
            .expect("new project dialog");
        let header = v.debug_bounds("new-project-header").expect("modal header");
        let body = v.debug_bounds("new-project-body").expect("shared form");
        assert_eq!(dialog.size, size(px(700.), px(560.)));
        assert!(header.bottom() <= body.top() && body.bottom() <= dialog.bottom());
        assert_wizard_geometry(&mut v, body);

        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.settings.reduce = false;
                s.dismiss(w, cx);
                assert!(s.home.wizard.is_none());
                assert!(s.motion.exiting_wizard.is_some());
            });
        });
        v.run_until_parked();
        let frame = |v: &mut VisualTestContext, millis| {
            v.executor().advance_clock(Duration::from_millis(millis));
            v.update(|w, cx| w.simulate_next_frame(cx));
            v.run_until_parked();
        };
        frame(&mut v, 16);
        let row = v
            .debug_bounds("project-template-row-0")
            .expect("template painted during dismissal");
        assert!(v.debug_bounds("project-name-field").is_some());
        v.simulate_click(row.center(), Default::default());
        v.update(|_, cx| {
            let state = shell.read(cx);
            assert!(state.home.wizard.is_none());
            let snapshot = state.motion.exiting_wizard.as_ref().expect("exit snapshot");
            assert!(snapshot.selected.is_none());
        });
        frame(&mut v, 500);
        v.update(|_, cx| assert!(shell.read(cx).motion.exiting_wizard.is_none()));
        assert!(v.debug_bounds("new-project-dialog").is_none());
        app.quit();
    }
}
