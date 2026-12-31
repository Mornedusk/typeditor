//! No-project view. Search and navigation live outside the workbench modals.
use super::*;
use chrome::icon;
use menus::{Command, ContextMenu, MenuRow};
use settings::Label as L;
use typeditor_sidebar::panels::search::focus_color;
use typeditor_theme::contracts::{ISLAND_RADIUS, TAB_RADIUS};
use unicode_segmentation::UnicodeSegmentation;

const ACTIONS: [(K, &str); 4] = [
    (K::NewTypstProject, "new-folder"),
    (K::OpenFolder, "folder-open"),
    (K::OpenFile, "document"),
    (K::WelcomeTemplates, "academic"),
];

const HOME_TABS: [K; 3] = [K::WelcomeProjects, K::WelcomeTemplates, K::WelcomeCustomize];

fn initials(name: &str) -> String {
    let mut words = name
        .split(|c: char| c.is_whitespace() || "-_./\\".contains(c))
        .filter(|s| !s.is_empty());
    let first = words.next().unwrap_or(name);
    let mut letters = first.graphemes(true);
    let next = words.next().and_then(|w| w.graphemes(true).next());
    [letters.next(), next.or_else(|| letters.next())]
        .into_iter()
        .flatten()
        .map(|g| g.to_uppercase())
        .collect()
}

// The original project colors form a 1 px rim. Only the letter field
// needs a darker shade of the same hue for AA contrast against white.
const AVATARS: [(u32, u32); 5] = [
    (0x7C5CFC, 0x7A5AF7),
    (0x00A3A3, 0x008484),
    (0x2970F5, 0x286EF0),
    (0x2B9E68, 0x258658),
    (0xDC5648, 0xC84E42),
];

fn avatar_colors(name: &str) -> (u32, u32) {
    // Stable across sessions, platforms and themes, including non-ASCII names.
    let hash = name.bytes().fold(0x811C9DC5_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x01000193)
    });
    AVATARS[hash as usize % AVATARS.len()]
}

pub(super) fn project_badge(name: &str, compact: bool, w: &Window) -> Div {
    let (edge, radius, font) = if compact {
        (20., 5., 10.5)
    } else {
        (28., TAB_RADIUS, 12.)
    };
    let (rim, fill) = avatar_colors(name);
    let letters = initials(name);
    let mut run = w.text_style().to_run(letters.len());
    run.font.weight = FontWeight::BOLD;
    let advance = w
        .text_system()
        .shape_line(letters.clone().into(), px(font), &[run], None)
        .width;
    // Two full-width CJK graphemes can exceed a 20 px badge even at 10.5 px.
    let font = font * ((edge - 2.) / f32::from(advance).max(1.)).min(1.);
    row()
        .flex_shrink_0()
        .size(px(edge))
        .rounded(px(radius))
        .overflow_hidden()
        .justify_center()
        .border_1()
        .border_color(rgb(rim))
        .bg(rgb(fill))
        .text_size(px(font))
        .line_height(px(edge - 2.))
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(0xFFFFFF))
        .whitespace_nowrap()
        .child(letters)
}

impl Workbench {
    fn home_label(&self, key: K) -> String {
        match key {
            K::NewTypstProject => if self.settings.english {
                "New Project"
            } else {
                "新建项目"
            }
            .into(),
            K::WelcomeCustomize if !self.settings.english => "自定义".into(),
            K::Welcome if !self.settings.english => "欢迎访问 Typeditor".into(),
            _ => self.t(key),
        }
    }

    pub(super) fn home_action(&mut self, key: K, w: &mut Window, cx: &mut Cx) {
        match key {
            K::NewTypstProject | K::WelcomeTemplates => self.home.tab = K::WelcomeTemplates,
            K::WelcomeProjects | K::WelcomeCustomize => self.home.tab = key,
            _ => self.command(key, w, cx),
        }
        cx.notify()
    }

    fn home_tab(&self, key: K, cx: &mut Cx) -> Stateful<Div> {
        let ui = self.ui();
        let focus = focus_color(self.theme.mode());
        let active = self.home.tab == key;
        let label = self.home_label(key);
        self.panel_toggle(
            ("home-tab", key as usize),
            active,
            ui.bg_sidebar,
            cx,
            move |s, w, cx| s.home_action(key, w, cx),
        )
        .debug_selector(move || format!("home-tab-{key:?}"))
        .aria_label(label.clone())
        .tab_index(0)
        .w_full()
        .justify_start()
        .h(px(30.))
        .rounded(px(ROW_RADIUS))
        .px(px(14.))
        .text_size(px(13.))
        .line_height(px(18.))
        .when(active, |d| {
            d.text_color(rgb(ui.text_primary))
                .font_weight(FontWeight::SEMIBOLD)
        })
        .focus_visible(move |d| d.border_2().border_color(rgb(focus)).px(px(12.)))
        .child(
            div()
                .debug_selector(move || format!("home-label-{key:?}"))
                .child(label),
        )
    }

    pub(super) fn welcome(&self, width: f32, w: &Window, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let focus = focus_color(self.theme.mode());
        let compact = width < 640.;
        let nav_width = if compact {
            0.
        } else {
            (width * 0.28).round().clamp(220., 240.)
        };
        let language = if self.settings.english {
            K::LanguageZhCn
        } else {
            K::LanguageEnUs
        };
        let utilities = row().flex_shrink_0().gap(px(4.)).children(
            [
                (K::Settings, "settings"),
                (K::SwitchTheme, "theme"),
                (language, "language"),
            ]
            .map(|(key, glyph)| {
                self.action(
                    ("home-utility", key as usize),
                    "",
                    false,
                    cx,
                    move |s, w, cx| s.command(key, w, cx),
                )
                .debug_selector(move || format!("home-{glyph}"))
                .icon_hint(self.t(key))
                .tab_index(0)
                .size(px(28.))
                .p_0()
                .rounded(px(TAB_RADIUS))
                .focus_visible(move |d| d.border_2().border_color(rgb(focus)))
                .child(icon(glyph, 16., ui.text_secondary))
            }),
        );
        let nav = if compact {
            row()
                .h(px(36.))
                .flex_shrink_0()
                .px(px(10.))
                .bg(rgb(ui.bg_sidebar))
                .child(
                    self.action(
                        "welcome-navigation",
                        self.home_label(self.home.tab),
                        false,
                        cx,
                        |s, w, cx| {
                            let rows = HOME_TABS.map(|key| {
                                MenuRow::new(s.home_label(key), None, Command::Welcome(key))
                                    .checked(s.home.tab == key)
                            });
                            s.open_menu(ContextMenu::new(w.mouse_position(), rows), w, cx);
                        },
                    )
                    .debug_selector(|| "compact-navigation".into())
                    .tab_index(0)
                    .gap(px(6.))
                    .child(icon("chevron-down", 12., ui.text_muted)),
                )
                .child(spacer())
                .child(utilities)
        } else {
            col()
                .debug_selector(|| "welcome-nav".into())
                .w(px(nav_width))
                .flex_shrink_0()
                .h_full()
                .px(px(10.))
                .pb(px(12.))
                .bg(rgb(ui.bg_sidebar))
                .child(
                    col()
                        .id("welcome-tabs")
                        .flex_1()
                        .overflow_y_scroll()
                        .pt(px(20.))
                        .gap(px(2.))
                        .child(
                            row()
                                .flex_shrink_0()
                                .pl(px(6.))
                                .gap(px(10.))
                                .mb(px(if w.viewport_size().height < px(400.) {
                                    10.
                                } else {
                                    18.
                                }))
                                .child(assets::BrandMark(36.))
                                .child(
                                    col()
                                        .child(
                                            div()
                                                .text_size(px(14.))
                                                .line_height(px(18.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(self.t(K::AppName)),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .line_height(px(16.))
                                                .text_color(rgb(ui.text_muted))
                                                .child(env!("CARGO_PKG_VERSION")),
                                        ),
                                ),
                        )
                        .children(HOME_TABS.map(|key| self.home_tab(key, cx))),
                )
                .child(utilities)
        };
        let body =
            match self.home.tab {
                K::WelcomeTemplates => self.templates(cx),
                K::WelcomeCustomize => col().px(px(32.)).py(px(28.)).gap(px(24.)).children(
                    [
                        (
                            K::Appearance,
                            [K::ThemeDark, K::ThemeLight],
                            self.settings.light,
                        ),
                        (
                            K::Language,
                            [K::LanguageZhCn, K::LanguageEnUs],
                            self.settings.english,
                        ),
                    ]
                    .map(|(title, keys, second)| {
                        row()
                            .flex_wrap()
                            .gap(px(12.))
                            .child(div().w(px(96.)).child(self.t(title)))
                            .children(keys.map(|k| {
                                self.button(k, self.t(k), k == keys[usize::from(second)], cx)
                            }))
                    }),
                ),
                _ if self.settings.recent.is_empty() => self.first_launch(width - nav_width, w, cx),
                _ => self.recents(width - nav_width, w, cx),
            };
        hbox()
            .when(compact, |d| d.flex_col())
            .debug_selector(|| "welcome-body".into())
            .flex_1()
            .w_full()
            .bg(rgb(ui.bg_editor))
            .child(nav)
            .child(
                div()
                    .id("welcome")
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .when(!compact, |d| d.h_full())
                    .overflow_y_scroll()
                    .child(body),
            )
    }
    fn first_launch(&self, width: f32, w: &Window, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let focus = focus_color(self.theme.mode());
        let slot = ACTIONS
            .iter()
            .map(|(key, _)| surface::advance(w, &self.home_label(*key), 12.))
            .fold(px(96.), Pixels::max)
            .min(px(width.max(0.)));
        let columns = if slot * 4. + px(36.) <= px(width) {
            4
        } else if slot * 2. + px(12.) <= px(width) {
            2
        } else {
            1
        };
        let subtitle = if self.settings.english {
            "Create a project or open an existing one."
        } else {
            "新建项目或打开已有项目。"
        };
        col()
            .w_full()
            .min_h_full()
            .items_center()
            .justify_center()
            .text_center()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(22.))
                    .line_height(px(30.))
                    .child(self.home_label(K::Welcome)),
            )
            .child(
                div()
                    .mt(px(8.))
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .text_color(rgb(ui.text_secondary))
                    .child(subtitle),
            )
            .child(
                col()
                    .mt(px(28.))
                    .gap(px(16.))
                    .children(ACTIONS.chunks(columns).map(|group| {
                        row()
                            .items_start()
                            .gap(px(12.))
                            .children(group.iter().map(|&(key, g)| {
                                let label = self.home_label(key);
                                col()
                                    .id(("first-launch", key as usize))
                                    .group("home-card")
                                    .role(Role::Button)
                                    .tab_index(0)
                                    .cursor_pointer()
                                    .w(slot)
                                    .gap(px(8.))
                                    .items_center()
                                    .aria_label(label.clone())
                                    .rounded(px(TAB_RADIUS))
                                    .focus_visible(move |d| {
                                        d.shadow(vec![
                                            BoxShadow::new(px(0.), px(0.), rgb(focus).into())
                                                .spread_radius(px(2.)),
                                        ])
                                    })
                                    .child(
                                        row()
                                            .debug_selector(move || format!("welcome-tile-{g}"))
                                            .justify_center()
                                            .size(px(52.))
                                            .rounded(px(ISLAND_RADIUS))
                                            .border_1()
                                            .border_color(rgb(ui.border_strong))
                                            .when(key == K::NewTypstProject, |d| {
                                                d.border_2().border_color(rgb(ui.accent_brand))
                                            })
                                            .bg(rgb(ui.bg_elevated))
                                            .group_hover("home-card", move |d| {
                                                d.bg(rgb(ui.bg_editor))
                                            })
                                            .child(icon(g, 22., ui.text_secondary)),
                                    )
                                    .child(
                                        div().text_size(px(12.)).line_height(px(18.)).child(label),
                                    )
                                    .on_click(
                                        cx.listener(move |s, _, w, cx| s.home_action(key, w, cx)),
                                    )
                            }))
                    })),
            )
    }
    fn templates(&self, cx: &mut Cx) -> Div {
        let ui = self.ui();
        col()
            .p_4()
            .gap_2()
            .child(self.section(K::NewFromTemplate))
            .children(
                [
                    (K::AcademicPaper, "academic", L::TemplateAcademic),
                    (K::Book3000, "review", L::TemplateBook),
                    (K::Slides, "slides", L::TemplateSlides),
                    (K::Resume, "resume", L::TemplateResume),
                ]
                .map(|(key, g, sub)| {
                    self.action(
                        ("template", key as usize),
                        "",
                        false,
                        cx,
                        move |s, w, cx| s.command(key, w, cx),
                    )
                    .aria_label(self.t(key))
                    .h(px(54.))
                    .rounded(px(TAB_RADIUS))
                    .justify_start()
                    .gap(px(12.))
                    .child(icon(g, 24., self.theme.icon_fg()))
                    .child(
                        col()
                            .child(div().text_color(rgb(ui.text_primary)).child(self.t(key)))
                            .child(div().text_size(px(12.)).child(self.settings.label(sub))),
                    )
                }),
            )
    }
    fn recents(&self, width: f32, w: &Window, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let focus = focus_color(self.theme.mode());
        let query = self.home.search.read(cx).value().trim().to_lowercase();
        let matches = self
            .settings
            .recent
            .iter()
            .enumerate()
            .filter(|(_, path)| path.display().to_string().to_lowercase().contains(&query))
            .collect::<Vec<_>>();
        let action_width = ACTIONS
            .iter()
            .map(|(key, _)| {
                // Icon, label gap, insets, border and gap before the next control.
                surface::advance(w, &self.home_label(*key), 13.) + px(16. + 6. + 12. + 2. + 4.)
            })
            .sum::<Pixels>();
        let labels = px(width) >= action_width + px(90. + 48. + 4.);
        let header = row()
            .text_size(px(13.))
            .flex_wrap()
            .mx(px(24.))
            .mt(px(16.))
            .min_h(px(36.))
            .gap(px(4.))
            .border_b_1()
            .border_color(rgb(ui.border_strong))
            .child(
                div()
                    .mr(px(4.))
                    .flex_1()
                    .min_w(px(90.))
                    .when(width <= 292., |d| d.min_w_full())
                    .child(typeditor_sidebar::panels::search_field(
                        &self.home.search,
                        self.tr.clone(),
                        self.theme.mode(),
                        self.home.search.focus_handle(cx).is_focused(w),
                    )),
            )
            .children(ACTIONS.map(|(key, g)| {
                let caption = self.home_label(key);
                let id = ("home-action", key as usize);
                let label = if labels {
                    caption.clone()
                } else {
                    String::new()
                };
                let run =
                    move |s: &mut Self, w: &mut Window, cx: &mut Cx| s.home_action(key, w, cx);
                self.icon_action(id, g, label, false, cx, run)
                    .when(key == K::NewTypstProject, |d| {
                        d.debug_selector(|| "welcome-new".into())
                    })
                    .when(key == K::OpenFolder, |d| {
                        d.debug_selector(|| "welcome-open".into())
                    })
                    .border_1()
                    .border_color(rgb(ui.border_strong))
                    .text_color(rgb(ui.text_primary))
                    .tab_index(0)
                    .focus_visible(move |d| d.border_2().border_color(rgb(focus)).px(px(5.)))
                    .h(px(26.))
                    .px(px(6.))
                    .aria_label(caption.clone())
                    .tooltip(move |w, cx| Tooltip::new(caption.clone()).build(w, cx))
            }));
        col().child(header).child(
            col()
                .pt(px(8.))
                .px(px(24.))
                .pb(px(12.))
                .when(matches.is_empty(), |d| {
                    d.child(div().p_2().child(self.t(K::NoResults)))
                })
                .children(matches.into_iter().map(|(i, path)| {
                    let open = path.clone();
                    let reveal = path.clone();
                    let remove = path.clone();
                    row()
                        .id(("recent", i))
                        .group("recent")
                        .h(px(52.))
                        .flex_shrink_0()
                        .tab_index(0)
                        .role(Role::Button)
                        .aria_label(path.display().to_string())
                        .debug_selector(move || format!("recent-row-{i}"))
                        .focus_visible(move |d| d.border_2().border_color(rgb(focus)).px(px(6.)))
                        .rounded(px(ROW_RADIUS))
                        .px(px(8.))
                        .gap(px(10.))
                        .cursor_pointer()
                        .hover(move |d| d.bg(rgb(ui.bg_elevated)))
                        .on_click(cx.listener(move |s, _, w, cx| s.open(open.clone(), w, cx)))
                        .child(
                            project_badge(&name(path), false, w)
                                .debug_selector(move || format!("recent-badge-{i}")),
                        )
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .line_height(px(18.))
                                .text_size(px(13.))
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .truncate()
                                        .text_ellipsis_middle()
                                        .child(name(path)),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_ellipsis_middle()
                                        .text_size(px(12.))
                                        .line_height(px(16.))
                                        .text_color(rgb(ui.text_muted))
                                        .child(path.display().to_string()),
                                ),
                        )
                        .child(
                            row()
                                .gap(px(4.))
                                .flex_shrink_0()
                                .child(
                                    self.action(("reveal", i), "", false, cx, move |_, w, cx| {
                                        let path = reveal.clone();
                                        work(
                                            w,
                                            cx,
                                            move || typeditor_sidebar::panels::reveal(&path),
                                            |s, r, _, cx| {
                                                if let Err(e) = r {
                                                    s.notify_error(K::OpenFailed, e, cx)
                                                }
                                            },
                                        )
                                    })
                                    .size(px(24.))
                                    .p_0()
                                    .icon_hint(self.t(K::RevealInFileManager))
                                    .child(icon("external", 14., ui.text_secondary))
                                    .tab_index(0)
                                    .invisible()
                                    .focus_visible(move |d| {
                                        d.visible().border_2().border_color(rgb(focus))
                                    })
                                    .group_hover("recent", |d| d.visible()),
                                )
                                .child(
                                    self.action(("remove", i), "", false, cx, move |s, _, cx| {
                                        if s.settings.recent.get(i) == Some(&remove) {
                                            s.settings.recent.remove(i);
                                            s.settings.persist(cx);
                                            cx.notify()
                                        }
                                    })
                                    .size(px(24.))
                                    .p_0()
                                    .icon_hint(self.t(K::RemoveRecent))
                                    .child(icon("x", 14., ui.text_secondary))
                                    .tab_index(0)
                                    .invisible()
                                    .focus_visible(move |d| {
                                        d.visible().border_2().border_color(rgb(focus))
                                    })
                                    .group_hover("recent", |d| d.visible()),
                                ),
                        )
                })),
        )
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
mod tests {
    use super::super::tests::Temp;
    use super::*;
    use std::prelude::v1::test;

    fn welcome_window(
        light: bool,
        english: bool,
    ) -> (TestAppContext, VisualTestContext, Entity<Workbench>) {
        let mut settings = Settings::default();
        settings.set_probe_state(false, true);
        settings.reduce = true;
        settings.light = light;
        settings.english = english;
        let bundle = settings.bundle();
        let theme = settings.theme();
        let mut app = TestAppContext::single();
        app.update(|cx| {
            gpui_component::init(cx);
            typeditor_theme::sync_gpui_theme!(cx, &theme, &bundle);
        });
        let mut shell = None;
        let window = app.open_window(size(px(1200.), px(720.)), |w, cx| {
            let view = cx.new(|cx| Workbench::new(settings, bundle, w, cx));
            shell = Some(view.clone());
            Root::new(view, w, cx)
        });
        let visual = VisualTestContext::from_window(*window, &app);
        visual.run_until_parked();
        (app, visual, shell.expect("welcome window"))
    }

    #[test]
    fn avatar_colors_are_stable_and_readable() {
        for (_, fill) in AVATARS {
            assert!(super::super::tests::contrast(0xFFFFFF, fill) >= 4.5);
        }
        let colors = (0..64)
            .map(|n| {
                let name = format!("论文-{n}");
                let colors = avatar_colors(&name);
                assert_eq!(colors, avatar_colors(&name));
                colors
            })
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(colors.len(), AVATARS.len());
    }

    #[test]
    fn stable_monograms_use_words_or_whole_graphemes() {
        for (name, badge) in [
            ("project-alpha", "PA"),
            ("my project", "MP"),
            ("single", "SI"),
            ("一", "一"),
            ("论文集", "论文"),
            ("a\u{301}bc", "A\u{301}B"),
        ] {
            assert_eq!(initials(name), badge);
        }
    }

    #[test]
    fn welcome_search_focus_changes_only_the_field_stroke() {
        for (light, focus) in [(false, 0x548AF7), (true, 0x285CB6)] {
            let (app, mut v, shell) = welcome_window(light, false);
            let (input, idle) = v.update(|w, cx| {
                w.blur(cx);
                shell.update(cx, |s, cx| {
                    s.settings.recent.push(PathBuf::from("Project Alpha"));
                    cx.notify();
                    (
                        s.home.search.clone(),
                        s.theme.mode().surfaces().control_border,
                    )
                })
            });
            v.run_until_parked();
            let geometry = [(1., idle), (2., focus)].map(|(width, color)| {
                if width == 2. {
                    v.update(|w, cx| w.focus(&input.focus_handle(cx), cx));
                    v.run_until_parked();
                }
                let frame = v.debug_bounds("search-field").unwrap();
                let icon = v.debug_bounds("search-prefix").unwrap();
                let text = v.update(|w, cx| {
                    let scale = w.scale_factor();
                    assert!(
                        w.painted_quads().iter().any(|q| {
                            q.bounds == frame.scale(scale)
                                && q.border_color == rgb(color).into()
                                && q.border_widths.left == px(width).scale(scale)
                        }),
                        "light={light} {width}px"
                    );
                    input.read(cx).text_bounds().expect("input text")
                });
                (frame, icon, text)
            });
            assert_eq!(geometry[0], geometry[1]);
            app.quit();
        }
    }

    #[test]
    fn welcome_tiles_reflow_and_recent_badges_keep_the_sidebar_rail() {
        for light in [false, true] {
            let (app, mut v, shell) = welcome_window(light, light);
            for (width, columns) in [(1200., 4), (640., 4), (560., 4), (419., 2), (203., 1)] {
                v.simulate_resize(size(px(width), px(720.)));
                v.run_until_parked();
                assert_eq!(v.debug_bounds("compact-navigation").is_some(), width < 640.);
                let tiles = [
                    "welcome-tile-new-folder",
                    "welcome-tile-folder-open",
                    "welcome-tile-document",
                    "welcome-tile-academic",
                ]
                .map(|id| v.debug_bounds(id).expect(id));
                for (i, tile) in tiles.iter().enumerate() {
                    assert_eq!(tile.size, size(px(52.), px(52.)));
                    assert_eq!(
                        tile.top() == tiles[0].top(),
                        i < columns,
                        "{width} {tiles:?}"
                    );
                    assert!(tile.left() >= px(0.) && tile.right() <= px(width));
                }
            }
            v.simulate_resize(size(px(1200.), px(720.)));
            v.update(|_, cx| {
                shell.update(cx, |s, cx| {
                    s.settings.recent.push(PathBuf::from("Project Alpha"));
                    cx.notify();
                })
            });
            v.run_until_parked();
            let badge = v.debug_bounds("recent-badge-0").expect("project initials");
            let row = v.debug_bounds("recent-row-0").expect("recent project");
            assert_eq!(badge.size, size(px(28.), px(28.)));
            assert_eq!(row.size.height, px(52.));
            assert_eq!(badge.center().y, row.center().y);
            assert_eq!(row.left(), px(240. + 24.));
            assert_eq!(badge.left(), row.left() + px(8.));
            app.quit();
        }
    }

    #[test]
    fn welcome_rows_share_a_rail_and_move_the_selection_on_click() {
        for (light, english) in [(false, false), (false, true), (true, false), (true, true)] {
            let (app, mut v, shell) = welcome_window(light, english);
            let theme = v.update(|_, cx| shell.read(cx).theme);
            let wash = theme.active_surface(theme.ui().bg_sidebar);
            for (width, rail) in [(640., 220.), (820., 230.), (1200., 240.), (1440., 240.)] {
                v.simulate_resize(size(px(width), px(720.)));
                v.run_until_parked();
                let nav = v.debug_bounds("welcome-nav").expect("navigation rail");
                assert_eq!(nav.size.width, px(rail));
                let rows = [
                    "home-tab-WelcomeProjects",
                    "home-tab-WelcomeTemplates",
                    "home-tab-WelcomeCustomize",
                ]
                .map(|id| v.debug_bounds(id).expect(id));
                let labels = [
                    "home-label-WelcomeProjects",
                    "home-label-WelcomeTemplates",
                    "home-label-WelcomeCustomize",
                ]
                .map(|id| v.debug_bounds(id).expect(id));
                for (row, label) in rows.into_iter().zip(labels) {
                    assert_eq!(row.left(), nav.left() + px(10.));
                    assert_eq!(row.size.width, nav.size.width - px(20.));
                    assert_eq!(row.size, size(rows[0].size.width, px(30.)));
                    assert_eq!(label.left(), row.left() + px(14.));
                    assert!(label.right() <= row.right() - px(10.));
                }
                for (active, target) in rows.iter().enumerate() {
                    v.simulate_click(target.center(), Default::default());
                    v.run_until_parked();
                    v.update(|w, cx| {
                        assert_eq!(shell.read(cx).home.tab, HOME_TABS[active]);
                        let quads = w.painted_quads();
                        for (i, row) in rows.iter().enumerate() {
                            let selected = quads.iter().any(|q| {
                                q.bounds == row.scale(w.scale_factor())
                                    && q.background == rgb(wash).into()
                            });
                            assert_eq!(selected, i == active);
                        }
                    });
                }
            }
            app.quit();
        }
    }

    #[test]
    fn opening_a_folder_keeps_only_the_row_wash_and_keyboard_focus_border() {
        let dir = Temp::new();
        std::fs::create_dir(dir.0.join("chapter")).expect("create folder");
        for light in [false, true] {
            let (app, mut v, shell) = welcome_window(light, false);
            let tree = explorer::Explorer::open(&dir.0, None).expect("read folder");
            let sidebar = v.update(|w, cx| {
                shell.update(cx, |s, cx| {
                    s.browse(tree, w, cx);
                    s.session.sidebar.clone()
                })
            });
            v.run_until_parked();
            for focused in [false, true] {
                v.update(|w, cx| {
                    if focused {
                        w.focus(&sidebar.focus_handle(cx), cx);
                    } else {
                        w.blur(cx);
                    }
                    sidebar.update(cx, |side, cx| {
                        side.update_model(cx, |model| {
                            let id = model.row(0).expect("chapter").id;
                            model.select(id);
                        });
                    });
                });
                v.run_until_parked();
                let row = v.debug_bounds("tree-file-chapter").expect("file tree row");
                v.update(|w, cx| {
                    let theme = shell.read(cx).theme;
                    let palette = theme.mode().surfaces();
                    let wash = palette.active_bg(theme.ui().bg_sidebar);
                    let scale = w.scale_factor();
                    let bounds = row.scale(scale);
                    let quads = w.painted_quads();
                    // GPUI paints the fill before children and the border after them.
                    assert!(
                        quads
                            .iter()
                            .any(|q| { q.bounds == bounds && q.background == rgb(wash).into() })
                    );
                    let has_ring = quads.iter().any(|q| {
                        q.bounds == bounds
                            && q.border_color == rgb(palette.blue).into()
                            && q.border_widths.left == px(2.).scale(scale)
                    });
                    assert_eq!(has_ring, focused);
                    assert!(!quads.iter().any(|q| {
                        bounds.contains(&q.bounds.center())
                            && q.bounds.size == size(px(2.), px(14.)).scale(scale)
                    }));
                });
            }
            app.quit();
        }
    }
}
