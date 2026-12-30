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

    pub(super) fn compiler_panel(&self, narrow: bool, cx: &mut Cx) -> Div {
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
        col()
            .child(self.field(cfg.label(L::CompileMode), L::CompileHint, modes, narrow))
            .child(self.field(cfg.label(L::Debounce), L::DelayHint, debounce, narrow))
            .when(cfg.dialog.editing == EditField::Delay, |d| {
                d.child(self.edit_control(cx).child("0–400 ms"))
            })
            .child(self.resource_paths(narrow, cx))
            .child(self.export_defaults(narrow, cx))
    }

    fn resource_paths(&self, narrow: bool, cx: &mut Cx) -> Div {
        let cfg = &self.settings;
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
        col()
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
    }

    fn export_defaults(&self, narrow: bool, cx: &mut Cx) -> Div {
        let cfg = &self.settings;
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
            .child(self.field(cfg.label(L::DefaultPdf), L::PdfHint, pdf, narrow))
            .child(self.field(cfg.label(L::DefaultDpi), L::PngHint, png, narrow))
    }
}
