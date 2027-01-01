//! Compiler, package and default export settings.
use super::*;
use catalog::{Check, Entry, Field};

impl AppSettings {
    pub(super) fn replace_font_dir(&mut self, index: usize, path: PathBuf) -> bool {
        if self
            .font_paths
            .iter()
            .enumerate()
            .any(|(i, p)| i != index && *p == path)
        {
            return false;
        }
        let Some(old) = self.font_paths.get_mut(index) else {
            return false;
        };
        if let Some(p) = self.disabled_font_paths.iter_mut().find(|p| *p == old) {
            p.clone_from(&path)
        }
        *old = path;
        true
    }
}
impl Workbench {
    fn browse_path(&mut self, field: EditField, w: &Window, cx: &mut Cx) {
        if field == EditField::Tinymist && !self.settings.lsp_enabled {
            return;
        }
        let before = self.settings.font_paths.clone();
        work(
            w,
            cx,
            move || {
                let dialog = rfd::FileDialog::new();
                if field == EditField::Tinymist {
                    dialog.pick_file()
                } else {
                    dialog.pick_folder()
                }
            },
            move |s, path, w, cx| {
                if let Some(path) = path
                    && matches!(s.overlay.modal, Some(Modal::Settings))
                {
                    s.change_settings(w, cx, |c| {
                        c.dialog.source_menu = None;
                        if c.dialog.editing == field {
                            c.reset_input()
                        }
                        match field {
                            EditField::Cache => c.package_cache_path = Some(path),
                            EditField::Tinymist => c.lsp_override_path = Some(path),
                            EditField::FontPath(i) if before == c.font_paths => {
                                c.replace_font_dir(i, path);
                            }
                            EditField::None => {
                                if let Some(i) = c.font_paths.iter().position(|p| p == &path) {
                                    c.dialog.font_index = i
                                } else {
                                    c.dialog.font_index = c.font_paths.len();
                                    c.font_paths.push(path)
                                }
                            }
                            _ => {}
                        }
                    })
                }
            },
        )
    }
    pub(super) fn path_field(
        &self,
        field: EditField,
        path: Option<&Path>,
        default: String,
        cx: &mut Cx,
    ) -> Div {
        let enabled = field != EditField::Tinymist || self.settings.lsp_enabled;
        let editing = enabled && self.settings.dialog.editing == field;
        let label = path.map_or(default, |p| p.display().to_string());
        let tip = label.clone();
        let mode = self.theme.mode();
        let colors = mode.surfaces();
        let suffix = self.path_suffix(
            field,
            path.is_some() && !matches!(field, EditField::FontPath(_)),
            cx,
            move |s, w, cx| s.browse_path(field, w, cx),
        );
        col()
            .map(|column| {
                if editing {
                    column.child(
                        div().debug_selector(|| "editing-path".into()).child(
                            controls::input_frame(
                                &self.overlay.input,
                                mode,
                                cx,
                                std::convert::identity,
                            )
                            .children(Some(suffix)),
                        ),
                    )
                } else {
                    let id = SharedString::from(format!("path-{field:?}"));
                    let frame = if enabled {
                        row()
                            .id(id)
                            .tab_index(0)
                            .cursor_text()
                            .map(|d| control_hover(d, mode))
                            .focus_visible(move |d| focus_ring(d, mode))
                            .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                            .on_click(cx.listener(move |s, _, w, cx| s.start_edit(field, w, cx)))
                    } else {
                        self.disabled_control(id, Role::TextInput, label.clone(), K::EnableService)
                    };
                    let fill = if path.is_none() {
                        colors.combo_bg
                    } else {
                        colors.input_bg
                    };
                    column.child(
                        frame
                            .debug_selector(move || format!("path-{field:?}"))
                            .map(|d| controls::property_frame(d, mode, fill))
                            .text_size(px(12.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .px(px(7.))
                                    .truncate()
                                    .text_ellipsis_middle()
                                    .child(label),
                            )
                            .child(
                                suffix
                                    .id("path-actions")
                                    .on_click(|_, _, cx| cx.stop_propagation()),
                            ),
                    )
                }
            })
            .when(editing, |d| {
                d.child(
                    controls::choices()
                        .mt(px(4.))
                        .child(self.form_button(
                            "path-apply",
                            "check",
                            self.t(K::Confirm),
                            true,
                            cx,
                            Self::confirm_setting,
                        ))
                        .child(self.form_button(
                            "path-cancel",
                            "x",
                            self.t(K::Cancel),
                            true,
                            cx,
                            |s, w, cx| {
                                s.settings.reset_input();
                                w.focus(&s.focus, cx);
                                cx.notify()
                            },
                        ))
                        .when(self.settings.dialog.invalid, |d| {
                            d.child(
                                div()
                                    .debug_selector(|| "path-error".into())
                                    .text_color(rgb(self.ui().diagnostic_error))
                                    .child(self.t(K::InvalidSetting)),
                            )
                        }),
                )
            })
            .when(enabled && path.is_some(), |d| {
                d.child(self.source_choices(field, cx))
            })
    }
    pub(super) fn font_directories(
        &self,
        layout: ui::SheetLayout,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Div {
        let c = &self.settings;
        let i = c.dialog.font_index;
        let no_dir = (i >= c.font_paths.len()).then_some(K::NoFontDirectory);
        let actions = row()
            .gap(px(2.))
            .child(self.form_button(
                "add-dir",
                "plus",
                self.t(K::AddFolder),
                false,
                cx,
                |s, w, cx| s.browse_path(EditField::None, w, cx),
            ))
            .child(self.form_button_if(
                "remove-dir",
                ("minus", self.t(K::RemoveFolder)),
                false,
                no_dir,
                cx,
                move |s, w, cx| {
                    if i < s.settings.font_paths.len() {
                        s.change_settings(w, cx, |c| {
                            c.font_paths.remove(i);
                            c.reset_input()
                        })
                    }
                },
            ))
            .child(self.form_button_if(
                "scan-dir",
                ("retry", self.t(K::Scan)),
                false,
                no_dir,
                cx,
                |s, w, cx| s.scan_fonts(w, cx),
            ));
        let rows = col()
            .id("font-directories")
            .min_h_0()
            .flex_1()
            .overflow_y_scroll()
            .children(c.font_paths.iter().enumerate().map(|(j, path)| {
                let name = path
                    .file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
                    .into_owned();
                self.master_item("font-dir", j, name, i == j, None)
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if s.commit_pending(w, cx) {
                            s.settings.dialog.font_index = j;
                            cx.notify()
                        }
                    }))
            }));
        let entry = Entry {
            page: Category::Sources,
            section: None,
            field: Field::Fonts,
            title: self.t(K::FontPaths),
            hint: self.t(K::FontsHint),
            aliases: String::new(),
        };
        let detail = if let Some(path) = c.font_paths.get(i) {
            col()
                .gap(px(6.))
                .child(self.property_row(
                    layout.detail(),
                    &entry,
                    self.path_field(EditField::FontPath(i), Some(path), String::new(), cx),
                ))
                .child(self.check_row(
                    Check::FontPath,
                    &Entry {
                        title: self.t(K::Enabled),
                        field: Field::Check(Check::FontPath),
                        ..entry
                    },
                    w,
                    cx,
                ))
                .child(self.font_report(path, w, cx))
        } else {
            row().child(self.form_button(
                "choose-dir",
                "folder",
                self.t(K::AddFolder),
                true,
                cx,
                |s, w, cx| s.browse_path(EditField::None, w, cx),
            ))
        };
        self.master_detail(layout, actions, rows, detail)
    }
    pub(super) fn compiler_control(&self, field: catalog::Field, w: &Window, cx: &mut Cx) -> Div {
        use catalog::Field as F;
        let cfg = &self.settings;
        match field {
            F::Typst => self.embedded_tool("typst"),
            F::Typstyle => self.embedded_tool("typstyle-core"),
            F::Tinymist => self.tinymist_field(w, cx),
            F::Trigger => self.select(
                "compile-mode",
                cfg.compile_mode,
                [
                    (CompileMode::Live, K::LiveBuild),
                    (CompileMode::OnSave, K::SaveBuild),
                    (CompileMode::Manual, K::ManualBuild),
                ]
                .map(|(v, k)| (v, self.t(k))),
                cx,
                |c, v| c.compile_mode = v,
            ),
            F::Delay => {
                col()
                    .gap(px(6.))
                    .child(self.dropdown(
                        "debounce-mode",
                        cfg.debounce_ms.is_some(),
                        [
                            (false, self.t(K::Adaptive)),
                            (
                                true,
                                cfg.debounce_ms.map_or_else(
                                    || self.t(K::CustomDelay),
                                    |ms| format!("{ms} ms"),
                                ),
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
                    ))
                    .when(cfg.dialog.editing == EditField::Delay, |d| {
                        d.child(self.edit_control(cx).child("0–400 ms"))
                    })
            }
            F::Cache => self.path_field(
                EditField::Cache,
                cfg.package_cache_path.as_deref(),
                self.t(K::SystemDefault),
                cx,
            ),
            F::Pdf => self.select(
                "pdf-standard",
                cfg.pdf_standard,
                [
                    (Standard::Pdf17, "PDF 1.7".into()),
                    (Standard::A2b, "PDF/A-2b".into()),
                    (Standard::A3b, "PDF/A-3b".into()),
                ],
                cx,
                |c, v| c.pdf_standard = v,
            ),
            F::Png => self.select(
                "png-dpi",
                cfg.png_dpi,
                [144, 300, 600].map(|v| (v, format!("{v} DPI"))),
                cx,
                |c, v| c.png_dpi = v,
            ),
            _ => unreachable!(),
        }
    }
}
