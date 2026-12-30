//! Editor preferences, installed fonts and fallback order.
use super::*;
use Label as L;
use controls::{Options, choices};
use std::hash::{Hash, Hasher};

#[derive(Clone, Copy)]
enum FallbackAction {
    Earlier,
    Later,
    Remove,
}

impl FallbackAction {
    fn caption(self) -> (&'static str, L) {
        match self {
            Self::Earlier => ("chevron-up", L::MoveEarlier),
            Self::Later => ("chevron-down", L::MoveLater),
            Self::Remove => ("x", L::RemoveFont),
        }
    }

    fn available(self, index: usize, len: usize) -> bool {
        index < len
            && match self {
                Self::Earlier => index > 0,
                Self::Later => index + 1 < len,
                Self::Remove => true,
            }
    }

    fn apply(self, index: usize, chain: &mut Vec<String>) {
        if !self.available(index, chain.len()) {
            return;
        }
        match self {
            Self::Earlier => chain.swap(index, index - 1),
            Self::Later => chain.swap(index, index + 1),
            Self::Remove => {
                chain.remove(index);
            }
        }
    }
}

impl AppSettings {
    fn font_choices(&self, primary: bool) -> Options {
        let mut names = self
            .dialog
            .system_fonts
            .iter()
            .chain(&self.fallback_fonts)
            .map(String::as_str)
            .collect::<Vec<_>>();
        if primary {
            names.push(&self.primary_font);
        } else {
            names.retain(|name| !name.eq_ignore_ascii_case(&self.primary_font));
        }
        names.sort_unstable();
        names.dedup();
        Options::from_names(names.into_iter().map(str::to_owned))
    }

    // Hold the sorted labels only while the panel is mounted. New font
    // enumerations and edits to the fallback chain invalidate the cache.
    fn font_options(&self, primary: bool, w: &mut Window, cx: &mut Cx) -> Options {
        let mut key = std::collections::hash_map::DefaultHasher::new();
        self.dialog.system_fonts.as_ptr().hash(&mut key);
        self.primary_font.hash(&mut key);
        self.fallback_fonts.hash(&mut key);
        primary.hash(&mut key);
        let cache = w.use_keyed_state(("font-options", key.finish()), cx, |_, _| {
            self.font_choices(primary)
        });
        cache.read(cx).clone()
    }
}

impl Workbench {
    pub(super) fn fonts(&self, narrow: bool, w: &mut Window, cx: &mut Cx) -> Div {
        let cfg = &self.settings;
        col()
            .child(self.font_sample())
            .child(self.field(
                cfg.label(L::PrimaryFont),
                L::FontHint,
                self.font_select(EditField::Primary, w, cx),
                narrow,
            ))
            .when(cfg.dialog.editing == EditField::Primary, |d| {
                d.child(self.edit_control(cx))
            })
            .child(self.field(
                cfg.label(L::FallbackFonts),
                L::FontPriority,
                self.font_select(EditField::Fallback, w, cx),
                narrow,
            ))
            .children(
                cfg.fallback_fonts
                    .iter()
                    .enumerate()
                    .map(|(i, name)| self.fallback_row(i, name, cx)),
            )
            .when(cfg.dialog.editing == EditField::Fallback, |d| {
                d.child(self.edit_control(cx))
            })
            .child(self.typography(narrow, cx))
            .child(self.editor_options(narrow, cx))
            .child(self.inline_options(narrow, cx))
    }

    fn font_sample(&self) -> Div {
        let cfg = &self.settings;
        let mut sample_font = font(cfg.primary_font.clone());
        sample_font.fallbacks = Some(FontFallbacks::from_fonts(cfg.fallback_fonts.clone()));
        sample_font.features = FontFeatures(Arc::new(
            ["liga", "clig", "calt"]
                .into_iter()
                .map(|tag| (tag.to_owned(), u32::from(cfg.ligatures)))
                .collect(),
        ));
        col()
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
            .child(cfg.label(L::FontSample))
    }

    fn font_select(&self, which: EditField, w: &mut Window, cx: &mut Cx) -> Div {
        let cfg = &self.settings;
        let primary = which == EditField::Primary;
        let (id, current) = if primary {
            ("primary-font", Some(&cfg.primary_font))
        } else {
            ("fallback-font", cfg.fallback_fonts.first())
        };
        let options = cfg.font_options(primary, w, cx);
        let selected = current.and_then(|name| options.index(name));
        let select = self.picker(id, options.clone(), selected, cx, move |s, i, w, cx| {
            if let Some(font) = options.name(i) {
                s.change_settings(w, cx, |c| {
                    if primary {
                        c.primary_font = font.to_owned();
                    } else {
                        c.fallback_fonts.insert(0, font.to_owned());
                    }
                });
            }
        });
        col()
            .gap_1()
            .w(px(220.))
            .child(select)
            .child(
                row()
                    .justify_end()
                    .child(self.edit_field(which, cfg.label(L::OtherFont), cx)),
            )
    }

    fn fallback_row(&self, i: usize, font: &str, cx: &mut Cx) -> Div {
        let cfg = &self.settings;
        let mut line = row()
            .h(px(28.))
            .pl(px(22.))
            .gap_1()
            .child(
                div()
                    .text_color(rgb(self.ui().text_muted))
                    .child((i + 1).to_string()),
            )
            .child(div().flex_1().truncate().child(font.to_owned()));
        for operation in [
            FallbackAction::Earlier,
            FallbackAction::Later,
            FallbackAction::Remove,
        ] {
            if !operation.available(i, cfg.fallback_fonts.len()) {
                continue;
            }
            let (glyph, label) = operation.caption();
            line = line.child(
                self.setting((glyph, i), "", false, cx, move |c| {
                    operation.apply(i, &mut c.fallback_fonts);
                })
                .size(px(24.))
                .px_0()
                .icon_hint(cfg.label(label))
                .child(chrome::icon(glyph, 14., self.ui().text_secondary)),
            );
        }
        line
    }

    fn typography(&self, narrow: bool, cx: &mut Cx) -> Div {
        let cfg = &self.settings;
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
                .icon_hint(format!(
                    "{} · {}",
                    cfg.label(L::LineHeight),
                    self.t(K::ZoomOut)
                ))
                .child(chrome::icon("zoom-out", 16., self.ui().text_secondary)),
            )
            .child(format!("{:.2} ×", cfg.line_height))
            .child(
                self.setting("height-up", "", false, cx, |c| {
                    c.line_height = ((c.line_height * 100.).round() + 1.) / 100.
                })
                .icon_hint(format!(
                    "{} · {}",
                    cfg.label(L::LineHeight),
                    self.t(K::ZoomIn)
                ))
                .child(chrome::icon("zoom-in", 16., self.ui().text_secondary)),
            )
            .child(self.setting("height-default", "1.57", false, cx, |c| {
                c.line_height = 1.57
            }));
        col()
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
    }

    fn editor_options(&self, narrow: bool, cx: &mut Cx) -> Div {
        let cfg = &self.settings;
        col()
            .child(self.toggle(
                cfg.label(L::Minimap),
                L::MinimapHint,
                cfg.minimap_enabled,
                narrow,
                cx,
                |s, w, cx| s.change_settings(w, cx, |c| c.minimap_enabled = !c.minimap_enabled),
            ))
            .child(self.field(
                cfg.label(L::MinimapWidth),
                L::MinimapWidthHint,
                self.select(
                    "minimap-width",
                    cfg.minimap_max_width,
                    MINIMAP_WIDTHS.map(|v| (v, format!("{v} px"))),
                    cx,
                    |c, v| c.minimap_max_width = v,
                ),
                narrow,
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
                cfg.label(L::AutoSave),
                L::AutoSaveHint,
                cfg.auto_save,
                narrow,
                cx,
                |s, w, cx| s.change_settings(w, cx, |c| c.auto_save = !c.auto_save),
            ))
            .child(self.toggle(
                self.t(K::FormatOnSave),
                L::FormatHint,
                cfg.format,
                narrow,
                cx,
                |s, w, cx| s.command(K::FormatOnSave, w, cx),
            ))
    }

    fn inline_options(&self, narrow: bool, cx: &mut Cx) -> Div {
        let cfg = &self.settings;
        let modes = [
            (InlineMathMode::All, L::AllMath),
            (InlineMathMode::DisplayOnly, L::DisplayMath),
            (InlineMathMode::Off, L::MathOff),
        ];
        col()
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
}

#[cfg(test)]
mod tests {
    use super::{AppSettings, FallbackAction, SettingsDialogState};

    #[test]
    fn fallback_actions_preserve_order_and_reject_out_of_range_positions() {
        use FallbackAction::*;
        let mut fonts = vec!["A".to_owned(), "B".to_owned(), "C".to_owned()];
        Earlier.apply(0, &mut fonts);
        Later.apply(2, &mut fonts);
        Earlier.apply(1, &mut fonts);
        assert_eq!(fonts, ["B", "A", "C"]);
        Later.apply(1, &mut fonts);
        Remove.apply(1, &mut fonts);
        Remove.apply(2, &mut fonts);
        assert_eq!(fonts, ["B", "A"]);
    }

    #[test]
    fn primary_and_fallback_pickers_keep_custom_names_and_exclude_the_current_primary() {
        let cfg = AppSettings {
            primary_font: "Primary".into(),
            fallback_fonts: vec!["Custom".into(), "Other".into()],
            dialog: SettingsDialogState {
                system_fonts: vec!["Other".into(), "Primary".into(), "Installed".into()].into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let primary = cfg.font_choices(true);
        assert_eq!(primary.index("Primary"), Some(3));
        let fallback = cfg.font_choices(false);
        assert_eq!(fallback.index("Primary"), None);
        assert_eq!(fallback.name(0), Some("Custom"));
        assert_eq!(fallback.name(1), Some("Installed"));
        assert_eq!(fallback.name(2), Some("Other"));
        assert_eq!(fallback.name(3), None);
    }
}
