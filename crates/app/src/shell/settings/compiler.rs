//! Compiler, package and default export settings.
use super::*;
use Label as L;
use controls::choices;
impl Workbench {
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

    pub(super) fn compiler_control(&self, field: catalog::Field, cx: &mut Cx) -> Div {
        use catalog::Field as F;
        let cfg = &self.settings;
        match field {
            F::Trigger => self.select(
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
            ),
            F::Delay => {
                col()
                    .gap(px(6.))
                    .child(self.dropdown(
                        "debounce-mode",
                        cfg.debounce_ms.is_some(),
                        [
                            (false, cfg.label(L::Adaptive)),
                            (
                                true,
                                cfg.debounce_ms.map_or_else(
                                    || cfg.label(L::CustomDelay),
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
            F::Fonts => col()
                .gap(px(6.))
                .max_w(px(400.))
                .children(cfg.font_paths.iter().enumerate().map(|(i, path)| {
                    row()
                        .gap(px(6.))
                        .child(path_value(path, i))
                        .child(self.form_button(
                            ("remove-dir", i),
                            "minus",
                            cfg.label(L::RemoveFolder),
                            true,
                            cx,
                            move |s, w, cx| {
                                s.change_settings(w, cx, |c| {
                                    if i < c.font_paths.len() {
                                        c.font_paths.remove(i);
                                    }
                                })
                            },
                        ))
                }))
                .child(choices().child(self.form_button(
                    "add-dir",
                    "folder",
                    cfg.label(L::AddFolder),
                    true,
                    cx,
                    |s, w, cx| s.choose_folder(false, w, cx),
                ))),
            F::Cache => col()
                .gap(px(6.))
                .max_w(px(400.))
                .when_some(cfg.package_cache_path.as_ref(), |d, p| {
                    d.child(path_value(p, usize::MAX))
                })
                .child(
                    choices()
                        .child(self.form_button(
                            "set-cache",
                            "folder",
                            self.t(K::ChooseLocation),
                            true,
                            cx,
                            |s, w, cx| s.choose_folder(true, w, cx),
                        ))
                        .child(self.form_button(
                            "clear-cache-path",
                            "restore",
                            cfg.label(L::HarnessReset),
                            true,
                            cx,
                            |s, w, cx| s.change_settings(w, cx, |c| c.package_cache_path = None),
                        )),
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
fn path_value(path: &Path, index: usize) -> Stateful<Div> {
    let name = path.display().to_string();
    div()
        .id(("directory", index))
        .min_w_0()
        .flex_grow(1.)
        .truncate()
        .child(name.clone())
        .tooltip(move |w, cx| Tooltip::new(name.clone()).build(w, cx))
}
