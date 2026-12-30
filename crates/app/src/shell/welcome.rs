//! No-project view. Search and navigation live outside the workbench modals.
use super::*;
use chrome::icon;
use settings::Label as L;
use typeditor_theme::contracts::{ISLAND_RADIUS, TAB_RADIUS};

const ACTIONS: [(K, &str); 4] = [
    (K::NewTypstProject, "new-folder"),
    (K::OpenFolder, "folder-open"),
    (K::OpenFile, "document"),
    (K::WelcomeTemplates, "academic"),
];
impl Workbench {
    fn home_action(&mut self, key: K, w: &mut Window, cx: &mut Cx) {
        match key {
            K::NewTypstProject | K::WelcomeTemplates => self.home.tab = K::WelcomeTemplates,
            K::WelcomeProjects | K::WelcomeCustomize => self.home.tab = key,
            _ => self.command(key, w, cx),
        }
        cx.notify()
    }
    pub(super) fn welcome(&self, width: f32, w: &Window, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let nav_width = if width <= 560. { 160. } else { 240. };
        let language = if self.settings.english {
            K::LanguageZhCn
        } else {
            K::LanguageEnUs
        };
        let nav = col()
            .w(px(nav_width))
            .flex_shrink_0()
            .h_full()
            .pt(px(28.))
            .pb(px(14.))
            .border_r_1()
            .border_color(rgb(ui.border_strong))
            .bg(rgb(ui.bg_elevated))
            .child(
                row()
                    .px(px(18.))
                    .gap(px(6.))
                    .mb(px(20.))
                    .child(assets::BrandMark(40.))
                    .child(
                        col()
                            .line_height(px(18.))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(self.t(K::AppName)),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(ui.text_muted))
                                    .child(env!("CARGO_PKG_VERSION")),
                            ),
                    ),
            )
            .children(
                [K::WelcomeProjects, K::WelcomeTemplates, K::WelcomeCustomize].map(|key| {
                    self.action(
                        ("home-tab", key as usize),
                        self.t(key),
                        key == self.home.tab,
                        cx,
                        move |s, w, cx| s.home_action(key, w, cx),
                    )
                    .h(px(34.))
                    .rounded(px(TAB_RADIUS))
                    .self_center()
                    .px(px(12.))
                }),
            )
            .child(spacer())
            .child(
                row()
                    .px(px(4.))
                    .gap_1()
                    .flex_wrap()
                    .child(self.icon_button(
                        "home-settings",
                        "settings",
                        self.t(K::Settings),
                        false,
                        cx,
                        |s, w, cx| s.command(K::Settings, w, cx),
                    ))
                    .child(self.icon_button(
                        "home-appearance",
                        "appearance",
                        self.t(K::SwitchTheme),
                        false,
                        cx,
                        |s, w, cx| s.command(K::SwitchTheme, w, cx),
                    ))
                    .child(self.icon_button(
                        "home-language",
                        "language",
                        self.t(language),
                        false,
                        cx,
                        move |s, w, cx| s.command(language, w, cx),
                    )),
            );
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
                _ if self.settings.recent.is_empty() => self.first_launch(cx),
                _ => self.recents(width - nav_width, w, cx),
            };
        hbox()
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
                    .h_full()
                    .overflow_y_scroll()
                    .child(body),
            )
    }
    fn first_launch(&self, cx: &mut Cx) -> Div {
        let ui = self.ui();
        col()
            .w_full()
            .min_h_full()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .px(px(16.))
            .pb(px(40.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(18.))
                    .child(self.t(K::Welcome)),
            )
            .child(
                div()
                    .line_height(px(20.))
                    .text_color(rgb(ui.text_secondary))
                    .child(self.t(K::RecentProjectsEmpty)),
            )
            .child(
                row()
                    .mt(px(16.))
                    .flex_wrap()
                    .justify_center()
                    .gap_x(px(24.))
                    .gap_y(px(16.))
                    .children(ACTIONS.map(|(key, g)| {
                        col()
                            .id(("first-launch", key as usize))
                            .group("home-card")
                            .role(Role::Button)
                            .cursor_pointer()
                            .min_w(px(104.))
                            .px(px(6.))
                            .justify_center()
                            .gap(px(8.))
                            .items_center()
                            .aria_label(self.t(key))
                            .child(
                                row()
                                    .justify_center()
                                    .size(px(48.))
                                    .rounded(px(ISLAND_RADIUS))
                                    .border_1()
                                    .border_color(rgb(ui.border_strong))
                                    .bg(rgb(ui.bg_elevated))
                                    .group_hover("home-card", move |d| {
                                        d.bg(rgb(ui.accent_selected))
                                    })
                                    .child(icon(g, 20., ui.text_primary)),
                            )
                            .child(self.t(key))
                            .on_click(cx.listener(move |s, _, w, cx| s.home_action(key, w, cx)))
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
                    .child(icon(g, 24., self.theme.link()))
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
                surface::advance(w, &self.t(*key), 13.) + px(16. + 6. + 12. + 2. + 4.)
            })
            .sum::<Pixels>();
        let labels = px(width) >= action_width + px(90. + 32. + 4.);
        let header = row()
            .text_size(px(13.))
            .flex_wrap()
            .mx(px(12.))
            .py(px(12.))
            .px(px(4.))
            .gap(px(4.))
            .border_b_1()
            .border_color(rgb(ui.border_strong))
            .child(
                div()
                    .mr(px(4.))
                    .flex_1()
                    .min_w(px(90.))
                    .when(width <= 218., |d| d.min_w_full())
                    .child(typeditor_sidebar::panels::search_field(
                        &self.home.search,
                        self.tr.clone(),
                        self.theme.mode(),
                        self.home.search.focus_handle(cx).is_focused(w),
                    )),
            )
            .children(ACTIONS.map(|(key, g)| {
                let caption = self.t(key);
                let id = ("home-action", key as usize);
                let label = if labels {
                    caption.clone()
                } else {
                    String::new()
                };
                let run =
                    move |s: &mut Self, w: &mut Window, cx: &mut Cx| s.home_action(key, w, cx);
                let action = if key == K::NewTypstProject {
                    self.primary_action(id, label, g, cx, run)
                        .debug_selector(|| "welcome-new".into())
                } else {
                    self.icon_action(id, g, label, false, cx, run)
                        .when(key == K::OpenFolder, |d| {
                            d.debug_selector(|| "welcome-open".into())
                        })
                        .border_1()
                        .border_color(rgb(ui.border_strong))
                        .text_color(rgb(ui.text_primary))
                };
                action
                    .h(px(26.))
                    .px(px(6.))
                    .aria_label(caption.clone())
                    .tooltip(move |w, cx| Tooltip::new(caption.clone()).build(w, cx))
            }));
        col().child(header).child(
            col()
                .pt(px(8.))
                .px(px(12.))
                .pb(px(12.))
                .when(matches.is_empty(), |d| {
                    d.child(div().p_2().child(self.t(K::NoResults)))
                })
                .children(matches.into_iter().map(|(i, path)| {
                    let open = path.clone();
                    let reveal = path.clone();
                    row()
                        .id(("recent", i))
                        .group("recent")
                        .h(px(34.))
                        .rounded(px(ROW_RADIUS))
                        .px(px(8.))
                        .gap(px(6.))
                        .cursor_pointer()
                        .hover(move |d| d.bg(rgb(ui.bg_elevated)))
                        .on_click(cx.listener(move |s, _, w, cx| s.open(open.clone(), w, cx)))
                        .child(if path.extension().is_some() {
                            typeditor_sidebar::panels::FileKind::document_icon(
                                path,
                                true,
                                self.theme.mode(),
                            )
                        } else {
                            div().size(px(16.)).child(icon(
                                "folder",
                                16.,
                                self.theme.mode().surfaces().sand,
                            ))
                        })
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .line_height(px(16.))
                                .text_size(px(13.))
                                .child(div().truncate().text_ellipsis_middle().child(name(path)))
                                .child(
                                    div()
                                        .truncate()
                                        .text_ellipsis_middle()
                                        .text_size(px(11.5))
                                        .line_height(px(14.))
                                        .text_color(rgb(ui.text_secondary))
                                        .child(path.display().to_string()),
                                ),
                        )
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
                            .invisible()
                            .group_hover("recent", |d| d.visible()),
                        )
                        .child(
                            self.action(("remove", i), "", false, cx, move |s, _, cx| {
                                if i < s.settings.recent.len() {
                                    s.settings.recent.remove(i);
                                    s.settings.persist(cx);
                                    cx.notify()
                                }
                            })
                            .size(px(24.))
                            .p_0()
                            .icon_hint(self.t(K::RemoveRecent))
                            .child(icon("x", 14., ui.text_secondary))
                            .invisible()
                            .group_hover("recent", |d| d.visible()),
                        )
                })),
        )
    }
}
