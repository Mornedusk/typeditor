use super::*;
use Label as L;

const TABS: [Category; 5] = [
    Category::General,
    Category::Editor,
    Category::Compiler,
    Category::Preview,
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
            EditField::Delay => {
                let Ok(ms @ 0..=400) = value.parse::<u64>() else {
                    return false;
                };
                self.debounce_ms = Some(ms)
            }
            _ => return false,
        }
        self.normalize();
        self.reset_input();
        true
    }
}

fn choices() -> Div {
    hbox().flex_wrap().gap(px(4.))
}
fn field(title: String, controls: Div, narrow: bool) -> Div {
    let label = div()
        .flex_shrink_0()
        .w(px(168.))
        .font_weight(FontWeight::MEDIUM)
        .child(title);
    if narrow {
        col().gap_1().child(label).child(controls)
    } else {
        row()
            .min_h(px(34.))
            .gap_2()
            .child(label)
            .child(controls.flex_1())
    }
}

impl Workbench {
    pub(in crate::shell) fn settings_body(&self, w: &Window, cx: &mut Cx) -> Div {
        let cfg = &self.settings;
        let ui = self.ui();
        let width = f32::from(w.viewport_size().width);
        let narrow = width < 818.;
        let nav = col()
            .debug_selector(|| "settings-nav".into())
            .flex_shrink_0()
            .w(px(if width < 650. { 136. } else { 178. }))
            .h_full()
            .bg(rgb(ui.bg_sidebar))
            .rounded(px(POPOVER_RADIUS))
            .p(px(ROW_INSET))
            .gap_1()
            .children(TABS.into_iter().enumerate().map(|(i, cat)| {
                let active = cfg.category == cat;
                row()
                    .id(("settings-category", i))
                    .role(Role::Tab)
                    .aria_selected(active)
                    .aria_label(cfg.category_name(cat, &self.tr))
                    .rounded(px(ROW_RADIUS))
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
            Category::Editor => self.fonts(narrow, cx),
            Category::Compiler => self.compiler_panel(narrow, cx),
            Category::Preview => self.preview_panel(narrow, cx),
            Category::Shortcuts => self.shortcuts_panel(),
        };
        hbox()
            .debug_selector(|| "settings-columns".into())
            .size_full()
            .gap(px(16.))
            .child(nav)
            .child(
                col()
                    .debug_selector(|| "settings-content".into())
                    .flex_1()
                    .h_full()
                    .gap_3()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(15.))
                            .child(cfg.category_name(cfg.category, &self.tr)),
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
        let cfg = &self.settings;
        col()
            .gap_3()
            .child(field(
                self.t(K::Language),
                choices()
                    .child(self.button(
                        K::LanguageZhCn,
                        self.t(K::LanguageZhCn),
                        !cfg.english && cfg.json.is_none(),
                        cx,
                    ))
                    .child(self.button(
                        K::LanguageEnUs,
                        self.t(K::LanguageEnUs),
                        cfg.english && cfg.json.is_none(),
                        cx,
                    ))
                    .child(self.button(
                        K::Language,
                        cfg.label(L::CustomJson),
                        cfg.json.is_some(),
                        cx,
                    )),
                narrow,
            ))
            .child(field(
                self.t(K::Appearance),
                choices()
                    .child(self.button(K::ThemeDark, self.t(K::ThemeDark), !cfg.light, cx))
                    .child(self.button(K::ThemeLight, self.t(K::ThemeLight), cfg.light, cx)),
                narrow,
            ))
            .child(field(
                cfg.label(L::SidebarDefault),
                choices()
                    .child(
                        self.setting("dock", cfg.label(L::Docked), cfg.pinned, cx, |c| {
                            c.pinned = true
                        }),
                    )
                    .child(
                        self.setting("float", cfg.label(L::Floating), !cfg.pinned, cx, |c| {
                            c.pinned = false
                        }),
                    ),
                narrow,
            ))
            .child(self.bool_command(K::ReduceMotion, cfg.reduce, narrow, cx))
    }

    fn setting(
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

    fn enabled(&self, on: bool) -> String {
        self.t(if on { K::Enabled } else { K::Disabled })
    }
    fn bool_command(&self, key: K, on: bool, narrow: bool, cx: &mut Cx) -> Div {
        field(
            self.t(key),
            choices().child(self.button(key, self.enabled(on), on, cx)),
            narrow,
        )
    }

    fn edit_field(&self, which: EditField, label: String, cx: &mut Cx) -> Stateful<Div> {
        self.action(
            ("edit-setting", which as usize),
            label,
            self.settings.editing == which,
            cx,
            move |s, w, cx| {
                s.settings.editing = which;
                s.settings.invalid = false;
                let value = match which {
                    EditField::Primary => s.settings.primary_font.clone(),
                    EditField::Delay => s.settings.debounce_ms.unwrap_or(100).to_string(),
                    _ => String::new(),
                };
                s.input.update(cx, |i, cx| {
                    i.set_value(value, w, cx);
                    i.focus(w, cx);
                    i.select_all(w, cx)
                });
                cx.notify()
            },
        )
    }

    fn edit_control(&self, cx: &mut Cx) -> Div {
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

    fn fonts(&self, narrow: bool, cx: &mut Cx) -> Div {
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
        let mut primary = vec![
            MONO,
            "JetBrains Mono",
            "Cascadia Mono",
            "SF Mono",
            "Consolas",
        ];
        primary.sort_unstable();
        primary.dedup();
        if !primary.contains(&cfg.primary_font.as_str()) {
            primary.insert(0, &cfg.primary_font)
        }
        let mono = choices()
            .children(primary.into_iter().enumerate().map(|(i, font)| {
                let family = font.to_owned();
                self.setting(
                    ("primary", i),
                    font.to_owned(),
                    cfg.primary_font == font,
                    cx,
                    move |c| c.primary_font.clone_from(&family),
                )
            }))
            .child(self.edit_field(EditField::Primary, cfg.label(L::OtherFont), cx));
        let chain = col()
            .gap_1()
            .children(cfg.fallback_fonts.iter().enumerate().map(|(i, family)| {
                let name = format!("{}   {}", i + 1, family);
                row()
                    .gap_1()
                    .child(self.setting(("fallback", i), name, i == 0, cx, move |c| {
                        if i < c.fallback_fonts.len() {
                            c.fallback_fonts[..=i].rotate_right(1)
                        }
                    }))
                    .child(
                        self.setting(("remove-font", i), "×", false, cx, move |c| {
                            if i < c.fallback_fonts.len() {
                                c.fallback_fonts.remove(i);
                            }
                        })
                        .aria_label(cfg.label(L::RemoveFont))
                        .rounded(px(ROW_RADIUS)),
                    )
            }))
            .child(choices().child(self.edit_field(
                EditField::Fallback,
                cfg.label(L::OtherFont),
                cx,
            )))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(self.ui().text_secondary))
                    .child(cfg.label(L::FontPriority)),
            );
        let size = choices()
            .child(self.setting("size-down", "−", false, cx, |c| c.font_size_px -= 1))
            .child(format!(" {} px ", cfg.font_size_px))
            .child(self.setting("size-up", "＋", false, cx, |c| c.font_size_px += 1));
        let leading = choices()
            .child(self.setting("height-down", "−", false, cx, |c| {
                c.line_height = ((c.line_height * 100.).round() - 1.) / 100.
            }))
            .child(format!(" {:.2} × ", cfg.line_height))
            .child(self.setting("height-up", "＋", false, cx, |c| {
                c.line_height = ((c.line_height * 100.).round() + 1.) / 100.
            }))
            .child(self.setting("height-default", "1.57", false, cx, |c| {
                c.line_height = 1.57
            }));
        col()
            .gap_2()
            .child(sample)
            .child(field(cfg.label(L::PrimaryFont), mono, narrow))
            .when(cfg.editing == EditField::Primary, |d| {
                d.child(self.edit_control(cx))
            })
            .child(field(cfg.label(L::FallbackFonts), chain, narrow))
            .when(cfg.editing == EditField::Fallback, |d| {
                d.child(self.edit_control(cx))
            })
            .child(field(self.t(K::FontSize), size, narrow))
            .child(field(cfg.label(L::LineHeight), leading, narrow))
            .child(field(
                cfg.label(L::Ligatures),
                choices().child(self.setting(
                    "ligatures",
                    self.enabled(cfg.ligatures),
                    cfg.ligatures,
                    cx,
                    |c| c.ligatures = !c.ligatures,
                )),
                narrow,
            ))
            .child(field(
                self.t(K::WordWrap),
                choices().child(self.setting(
                    "wrap",
                    self.enabled(cfg.soft_wrap),
                    cfg.soft_wrap,
                    cx,
                    |c| c.soft_wrap = !c.soft_wrap,
                )),
                narrow,
            ))
            .child(field(
                cfg.label(L::TabWidth),
                choices().children([2, 4].into_iter().map(|n| {
                    self.setting(
                        ("tab-width", n),
                        n.to_string(),
                        cfg.tab_width == n,
                        cx,
                        move |c| c.tab_width = n,
                    )
                })),
                narrow,
            ))
            .child(field(
                self.t(K::FormatOnSave),
                choices().child(self.button(
                    K::FormatOnSave,
                    format!("typstyle · {}", self.enabled(cfg.format)),
                    cfg.format,
                    cx,
                )),
                narrow,
            ))
            .child(self.inline_settings(narrow, cx))
    }

    fn inline_settings(&self, narrow: bool, cx: &mut Cx) -> Div {
        let cfg = &self.settings;
        let modes = [
            (InlineMathMode::All, L::AllMath),
            (InlineMathMode::DisplayOnly, L::DisplayMath),
            (InlineMathMode::Off, L::MathOff),
        ];
        type Toggle = (L, bool, fn(&mut AppSettings));
        let toggles: [Toggle; 3] = [
            (L::InlineReferences, cfg.inline_refs_citations, |c| {
                c.inline_refs_citations = !c.inline_refs_citations
            }),
            (L::InlineFootnotes, cfg.inline_footnotes, |c| {
                c.inline_footnotes = !c.inline_footnotes
            }),
            (L::ImageHover, cfg.image_hover_preview, |c| {
                c.image_hover_preview = !c.image_hover_preview
            }),
        ];
        col()
            .gap_2()
            .child(
                div()
                    .mt_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(cfg.label(L::InlineRendering)),
            )
            .child(field(
                cfg.label(L::MathRendering),
                choices().children(modes.into_iter().map(|(mode, key)| {
                    self.setting(
                        ("math-mode", mode as usize),
                        cfg.label(key),
                        mode == cfg.inline_math_mode,
                        cx,
                        move |c| c.inline_math_mode = mode,
                    )
                    .aria_toggled((mode == cfg.inline_math_mode).into())
                })),
                narrow,
            ))
            .children(toggles.into_iter().map(|(key, on, toggle)| {
                let label = cfg.label(key);
                let button = self
                    .setting(
                        ("inline-setting", key as usize),
                        self.enabled(on),
                        on,
                        cx,
                        toggle,
                    )
                    .aria_label(label.clone())
                    .aria_toggled(on.into());
                field(label, choices().child(button), narrow)
            }))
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
        let modes = choices().children(
            [
                (CompileMode::Live, L::LiveBuild),
                (CompileMode::OnSave, L::SaveBuild),
                (CompileMode::Manual, L::ManualBuild),
            ]
            .into_iter()
            .map(|(mode, label)| {
                self.setting(
                    ("build-mode", mode as usize),
                    cfg.label(label),
                    mode == cfg.compile_mode,
                    cx,
                    move |c| c.compile_mode = mode,
                )
            }),
        );
        let debounce = choices()
            .child(self.setting(
                "adaptive",
                cfg.label(L::Adaptive),
                cfg.debounce_ms.is_none(),
                cx,
                |c| {
                    c.debounce_ms = None;
                    c.reset_input()
                },
            ))
            .child(
                self.edit_field(
                    EditField::Delay,
                    cfg.debounce_ms
                        .map_or_else(|| cfg.label(L::CustomDelay), |ms| format!("{ms} ms")),
                    cx,
                ),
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
        let pdf = choices().children(
            [
                (Standard::Pdf17, "PDF 1.7"),
                (Standard::A2b, "PDF/A-2b"),
                (Standard::A3b, "PDF/A-3b"),
            ]
            .into_iter()
            .map(|(standard, name)| {
                self.setting(
                    ("pdf-type", standard as usize),
                    name,
                    cfg.pdf_standard == standard,
                    cx,
                    move |c| c.pdf_standard = standard,
                )
            }),
        );
        let png = choices().children([144, 300, 600].into_iter().map(|dpi| {
            self.setting(
                ("png-dpi", dpi as usize),
                format!("{dpi} DPI"),
                cfg.png_dpi == dpi,
                cx,
                move |c| c.png_dpi = dpi,
            )
        }));
        col()
            .gap_3()
            .child(field(cfg.label(L::CompileMode), modes, narrow))
            .child(field(cfg.label(L::Debounce), debounce, narrow))
            .when(cfg.editing == EditField::Delay, |d| {
                d.child(self.edit_control(cx).child("0–400 ms"))
            })
            .child(field(cfg.label(L::FontPaths), paths, narrow))
            .child(field(
                cfg.label(L::SystemFonts),
                choices().child(self.setting(
                    "system-fonts",
                    self.enabled(cfg.scan_system_fonts),
                    cfg.scan_system_fonts,
                    cx,
                    |c| c.scan_system_fonts = !c.scan_system_fonts,
                )),
                narrow,
            ))
            .child(field(cfg.label(L::PackageCache), cache, narrow))
            .child(field(cfg.label(L::DefaultPdf), pdf, narrow))
            .child(field(cfg.label(L::DefaultDpi), png, narrow))
    }

    fn preview_panel(&self, narrow: bool, cx: &mut Cx) -> Div {
        let cfg = &self.settings;
        let zoom = choices().children(
            [
                (Zoom::FitWidth, self.t(K::FitWidth)),
                (Zoom::FitPage, self.t(K::FitPage)),
                (Zoom::Actual, "100%".into()),
            ]
            .into_iter()
            .map(|(z, label)| {
                self.setting(
                    ("default-zoom", z as usize),
                    label,
                    z == cfg.default_zoom,
                    cx,
                    move |c| c.default_zoom = z,
                )
            }),
        );
        let budgets = choices().children([192, 256, 384].into_iter().map(|n| {
            self.setting(
                ("budget", n),
                format!("{n} MiB"),
                cfg.budget == n,
                cx,
                move |c| c.budget = n,
            )
        }));
        let workers = choices().children(
            typeditor_preview::layout::RenderEngine::worker_count_range().map(|n| {
                self.setting(
                    ("workers", n),
                    n.to_string(),
                    cfg.render_workers == n,
                    cx,
                    move |c| c.render_workers = n,
                )
            }),
        );
        col()
            .gap_3()
            .child(field(
                self.t(K::SyncLockDefault),
                choices()
                    .child(self.button(
                        K::FollowCursor,
                        self.t(K::FollowCursor),
                        !cfg.click_only,
                        cx,
                    ))
                    .child(self.button(K::ClickOnly, self.t(K::ClickOnly), cfg.click_only, cx)),
                narrow,
            ))
            .child(self.bool_command(K::ToggleDarkPaper, cfg.dark_paper, narrow, cx))
            .child(field(cfg.label(L::DefaultZoom), zoom, narrow))
            .child(field(self.t(K::CacheBudget), budgets, narrow))
            .child(field(cfg.label(L::RasterThreads), workers, narrow))
            .child(field(
                cfg.label(L::DetailedHud),
                choices().child(self.setting(
                    "hud-detail",
                    self.enabled(cfg.hud_details),
                    cfg.hud_details,
                    cx,
                    |c| c.hud_details = !c.hud_details,
                )),
                narrow,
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
