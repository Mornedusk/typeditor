//! Editor preferences, installed fonts and fallback order.
use super::*;
use controls::{Options, choices};
use std::hash::{Hash, Hasher};

#[derive(Clone, Copy)]
enum FallbackAction {
    Earlier,
    Later,
    Remove,
}

impl FallbackAction {
    fn caption(self) -> (&'static str, K) {
        match self {
            Self::Earlier => ("chevron-up", K::MoveEarlier),
            Self::Later => ("chevron-down", K::MoveLater),
            Self::Remove => ("x", K::RemoveFont),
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
        let catalog = self.dialog.system_fonts.upgrade().unwrap_or_default();
        let mut names = catalog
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
    pub(super) fn editor_control(&self, field: catalog::Field, w: &mut Window, cx: &mut Cx) -> Div {
        use catalog::Field as F;
        let c = &self.settings;
        match field {
            F::Primary | F::Fallback => {
                let which = if field == F::Primary {
                    EditField::Primary
                } else {
                    EditField::Fallback
                };
                col()
                    .gap(px(6.))
                    .child(self.font_select(which, w, cx))
                    .when(c.dialog.editing == which, |d| {
                        d.child(self.edit_control(cx))
                    })
                    .when(field == F::Fallback && !c.fallback_fonts.is_empty(), |d| {
                        d.child(
                            col().max_w(px(400.)).children(
                                c.fallback_fonts
                                    .iter()
                                    .enumerate()
                                    .map(|(i, name)| self.fallback_row(i, name, cx)),
                            ),
                        )
                    })
            }
            F::Typography => self.typography(w, cx),
            F::MinimapWidth => self.select(
                "minimap-width",
                c.minimap_max_width,
                MINIMAP_WIDTHS.map(|v| (v, format!("{v} px"))),
                cx,
                |c, v| {
                    if c.minimap_enabled {
                        c.minimap_max_width = v
                    }
                },
            ),
            F::Tab => self.select(
                "tab-width",
                c.tab_width,
                [2, 4].map(|v| (v, v.to_string())),
                cx,
                |c, v| c.tab_width = v,
            ),
            F::Math => self.select(
                "math-mode",
                c.inline_math_mode,
                [
                    (InlineMathMode::All, K::AllMath),
                    (InlineMathMode::DisplayOnly, K::DisplayMath),
                    (InlineMathMode::Off, K::MathOff),
                ]
                .map(|(v, k)| (v, self.t(k))),
                cx,
                |c, v| c.inline_math_mode = v,
            ),
            _ => unreachable!(),
        }
    }

    pub(super) fn font_sample(&self) -> Div {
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
            .debug_selector(|| "font-sample".into())
            .h(px(60.))
            .flex_shrink_0()
            .justify_center()
            .overflow_hidden()
            .whitespace_nowrap()
            .rounded(px(typeditor_theme::contracts::CARD_RADIUS))
            .border_1()
            .border_color(rgb(self.ui().border_subtle))
            .bg(rgb(self.ui().bg_canvas))
            .px_3()
            .font(sample_font)
            .text_size(px(f32::from(cfg.font_size_px)))
            .line_height(px(cfg.editor_theme().metrics().editor_line_height))
            .child(
                div()
                    .text_color(rgb(self.theme.syntax().keyword))
                    .child("#let f = x => x + 1"),
            )
            .child(self.t(K::FontSample))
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
        choices().child(select).child(
            self.form_button(
                SharedString::from(format!("edit-{which:?}")),
                "write",
                self.t(K::OtherFont),
                true,
                cx,
                move |s, w, cx| s.start_edit(which, w, cx),
            )
            .debug_selector(move || format!("other-{which:?}")),
        )
    }

    fn fallback_row(&self, i: usize, font: &str, cx: &mut Cx) -> Div {
        let cfg = &self.settings;
        let mut line = row()
            .h(px(26.))
            .flex_shrink_0()
            .gap(px(2.))
            .child(
                div()
                    .w(px(20.))
                    .text_color(rgb(self.ui().text_muted))
                    .child((i + 1).to_string()),
            )
            .child(div().min_w_0().flex_1().truncate().child(font.to_owned()));
        for op in [
            FallbackAction::Earlier,
            FallbackAction::Later,
            FallbackAction::Remove,
        ] {
            let (glyph, label) = op.caption();
            let reason = (!op.available(i, cfg.fallback_fonts.len())).then_some(
                if i == 0 && matches!(op, FallbackAction::Earlier) {
                    K::FirstFont
                } else {
                    K::LastFont
                },
            );
            line = line.child(
                self.form_button_if(
                    (glyph, i),
                    (glyph, self.t(label)),
                    false,
                    reason,
                    cx,
                    move |s, w, cx| {
                        s.change_settings(w, cx, |c| op.apply(i, &mut c.fallback_fonts))
                    },
                )
                .debug_selector(move || format!("fallback-{glyph}-{i}")),
            );
        }
        line
    }

    fn typography(&self, w: &mut Window, cx: &mut Cx) -> Div {
        let c = &self.settings;
        let size = self.select(
            "font-size",
            c.font_size_px,
            (12..=24).map(|v| (v, format!("{v} px"))),
            cx,
            |c, v| c.font_size_px = v,
        );
        let owner = cx.weak_entity();
        let current = format!("{:.2}", c.line_height);
        let binding = w.use_keyed_state("line-height-input", cx, |w, cx: &mut Context<Leading>| {
            let input = cx.new(|cx| InputState::new(w, cx).default_value(current.clone()));
            let events = cx.subscribe_in(&input, w, move |_, input, event: &InputEvent, w, cx| {
                let _ = owner.update(cx, |s, cx| {
                    if matches!(event, InputEvent::Change)
                        && !input.read(cx).is_composing()
                        && let Some(v) = parse_leading(&input.read(cx).value())
                        && s.settings.line_height != v
                    {
                        s.change_settings(w, cx, |c| c.line_height = v);
                    }
                    if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                        let text = format!("{:.2}", s.settings.line_height);
                        input.update(cx, |i, cx| i.set_value(text, w, cx));
                    }
                });
            });
            Leading {
                input,
                _events: events,
            }
        });
        let input = binding.read(cx).input.clone();
        if !input.focus_handle(cx).is_focused(w) && input.read(cx).value().as_ref() != current {
            input.update(cx, |i, cx| i.set_value(current, w, cx));
        }
        let label = self.t(K::LineHeight);
        let leading = row()
            .gap(px(6.))
            .max_w_full()
            .child(label.clone())
            .child(
                div()
                    .debug_selector(|| "line-height".into())
                    .w(px(76.))
                    .h(px(26.))
                    .flex_shrink_0()
                    .child(controls::input_frame(
                        &input,
                        self.theme.mode(),
                        cx,
                        |input| input.aria_label(label),
                    )),
            )
            .child(
                self.form_button(
                    "height-default",
                    "restore",
                    self.t(K::ResetHeight),
                    false,
                    cx,
                    move |s, w, cx| {
                        s.change_settings(w, cx, |c| {
                            c.line_height = AppSettings::default().line_height
                        });
                        input.update(cx, |i, cx| {
                            i.set_value(format!("{:.2}", s.settings.line_height), w, cx)
                        });
                    },
                )
                .debug_selector(|| "height-default".into()),
            );
        row().gap(px(16.)).flex_wrap().child(size).child(leading)
    }
}

struct Leading {
    input: Entity<InputState>,
    _events: Subscription,
}

fn parse_leading(text: &str) -> Option<f32> {
    text.trim()
        .parse::<f32>()
        .ok()
        .filter(|v| (1.2..=2.).contains(v))
        .map(|v| (v * 100.).round() / 100.)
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
        let fonts = std::sync::Arc::new(vec!["Other".into(), "Primary".into(), "Installed".into()]);
        let cfg = AppSettings {
            primary_font: "Primary".into(),
            fallback_fonts: vec!["Custom".into(), "Other".into()],
            dialog: SettingsDialogState {
                system_fonts: std::sync::Arc::downgrade(&fonts),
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
