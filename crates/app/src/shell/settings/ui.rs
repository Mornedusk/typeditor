//! Settings navigation, category layout and general preferences.
use super::*;
use Label as L;
use typeditor_theme::contracts::TAB_RADIUS;

const ROW_HEIGHT: f32 = 30.;
const ROW_GAP: f32 = 2.;
const NAV_PADDING: f32 = 10.;
const TABS: [Category; 6] = [
    Category::General,
    Category::Editor,
    Category::Compiler,
    Category::Preview,
    Category::Agent,
    Category::Shortcuts,
];

impl AppSettings {
    fn category_name(&self, tab: Category, tr: &I18nBundle) -> String {
        match tab {
            Category::General => self.label(L::GeneralAppearance),
            Category::Editor => self.label(L::EditorFonts),
            Category::Compiler => self.label(L::TypstEngine),
            Category::Preview => tr.text(K::PreviewPerformance).into(),
            Category::Agent => self.label(L::Agent),
            Category::Shortcuts => tr.text(K::Shortcuts).into(),
        }
    }
}

impl Category {
    fn icon(self) -> &'static str {
        match self {
            Self::General => "appearance",
            Self::Editor => "editor",
            Self::Compiler => "compiler",
            Self::Preview => "preview",
            Self::Agent => "agent",
            Self::Shortcuts => "keybindings",
        }
    }
}

impl Workbench {
    fn category_button(&self, i: usize, category: Category, cx: &mut Cx) -> Stateful<Div> {
        let active = self.settings.dialog.category == category;
        let label = self.settings.category_name(category, &self.tr);
        let fg = if active {
            self.theme.selected_fg()
        } else {
            self.ui().text_secondary
        };
        let hover = self.theme.mode().surfaces().toolbar_hover_rgba;
        row()
            .id(("settings-category", i))
            .debug_selector(|| format!("settings-tab-{i}"))
            .role(Role::Tab)
            .aria_selected(active)
            .aria_label(label.clone())
            .relative()
            .h(px(ROW_HEIGHT))
            .flex_shrink_0()
            .mx(px(8.))
            .pl(px(12.))
            .pr(px(8.))
            .gap(px(8.))
            .rounded(px(TAB_RADIUS))
            .cursor_pointer()
            .text_size(px(13.))
            .line_height(px(18.))
            .text_color(rgb(fg))
            .when(active, |d| {
                // Keep the resting marker relative to the row, including at fractional DPI.
                const MARK: f32 = 16.;
                let offset =
                    (self.motion.settings_indicator.value() - i as f32) * (ROW_HEIGHT + ROW_GAP);
                d.bg(rgb(self.theme.selected_bg())).child(
                    div()
                        .debug_selector(move || format!("settings-indicator-{i}"))
                        .absolute()
                        .left(px(4.))
                        .top(px((ROW_HEIGHT - MARK) * 0.5 + offset))
                        .w(px(2.))
                        .h(px(MARK))
                        .rounded(px(1.))
                        .bg(rgb(self.theme.link())),
                )
            })
            .when(!active, |d| d.hover(move |s| s.bg(rgba(hover))))
            .child(chrome::icon(category.icon(), 16., fg).flex_shrink_0())
            .child(
                div()
                    .debug_selector(|| format!("settings-label-{i}"))
                    .min_w_0()
                    .truncate()
                    .child(label),
            )
            .on_click(cx.listener(move |s, _, w, cx| {
                s.settings.dialog.category = category;
                s.settings.reset_input();
                w.focus(&s.focus, cx);
                cx.notify()
            }))
    }

    fn settings_nav(&self, cx: &mut Cx) -> Stateful<Div> {
        let ui = self.ui();
        col()
            .relative()
            .id("settings-navigation")
            .debug_selector(|| "settings-nav".into())
            .flex_shrink_0()
            .w(relative(0.225))
            .min_w(px(160.))
            .h_full()
            .py(px(NAV_PADDING))
            .gap(px(ROW_GAP))
            .overflow_y_scroll()
            .rounded_bl(px(DIALOG_RADIUS))
            .bg(rgb(ui.bg_sidebar))
            .border_r_1()
            .border_color(rgb(ui.border_subtle))
            .children(
                TABS.into_iter()
                    .enumerate()
                    .map(|(i, cat)| self.category_button(i, cat, cx)),
            )
    }

    pub(in crate::shell) fn settings_body(&self, w: &mut Window, cx: &mut Cx) -> Div {
        let cfg = &self.settings;
        let ui = self.ui();
        let width = f32::from(w.viewport_size().width);
        let narrow = width < 810.;
        let panel = match cfg.dialog.category {
            Category::General => self.general(narrow, cx),
            Category::Editor => self.fonts(narrow, w, cx),
            Category::Compiler => self.compiler_panel(narrow, cx),
            Category::Preview => self.preview_panel(narrow, cx),
            Category::Agent => self.agent_panel(narrow, cx),
            Category::Shortcuts => self.shortcuts_panel(),
        };
        hbox()
            .debug_selector(|| "settings-columns".into())
            .flex_1()
            .w_full()
            .overflow_hidden()
            .child(self.settings_nav(cx))
            .child(
                col()
                    .debug_selector(|| "settings-content".into())
                    .flex_1()
                    .h_full()
                    .rounded_br(px(DIALOG_RADIUS))
                    .bg(rgb(ui.bg_editor))
                    .px(px(if narrow { 12. } else { 24. }))
                    .pt(px(16.))
                    .pb(px(18.))
                    .gap(px(6.))
                    .child(
                        row()
                            .h(px(22.))
                            .gap(px(8.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(cfg.category_name(cfg.dialog.category, &self.tr))
                            .child(div().h(px(1.)).flex_1().bg(rgb(ui.border_strong))),
                    )
                    .child(
                        div()
                            .id(("settings-scroll", cfg.dialog.category as usize))
                            .min_h_0()
                            .flex_1()
                            .overflow_y_scroll()
                            .pr_2()
                            .child(panel),
                    ),
            )
    }

    fn general(&self, narrow: bool, cx: &mut Cx) -> Div {
        let c = &self.settings;
        let lang = if c.json.is_some() {
            K::Language
        } else if c.english {
            K::LanguageEnUs
        } else {
            K::LanguageZhCn
        };
        col()
            .child(self.field(
                self.t(K::Language),
                L::LanguageHint,
                self.dropdown(
                    "language-select",
                    lang,
                    [
                        (K::LanguageZhCn, self.t(K::LanguageZhCn)),
                        (K::LanguageEnUs, self.t(K::LanguageEnUs)),
                        (K::Language, c.label(L::CustomJson)),
                    ],
                    cx,
                    Self::command,
                ),
                narrow,
            ))
            .child(self.field(
                self.t(K::Appearance),
                L::ThemeHint,
                self.dropdown(
                    "theme-select",
                    if c.light { K::ThemeLight } else { K::ThemeDark },
                    [
                        (K::ThemeDark, c.label(L::Obsidian)),
                        (K::ThemeLight, self.t(K::ThemeLight)),
                    ],
                    cx,
                    Self::command,
                ),
                narrow,
            ))
            .child(self.field(
                c.label(L::SidebarDefault),
                L::SidebarHint,
                self.select(
                    "sidebar-select",
                    c.pinned,
                    [(true, c.label(L::Docked)), (false, c.label(L::Floating))],
                    cx,
                    |c, v| c.pinned = v,
                ),
                narrow,
            ))
            .child(self.toggle(
                self.t(K::ReduceMotion),
                L::MotionHint,
                c.reduce,
                narrow,
                cx,
                |s, w, cx| s.command(K::ReduceMotion, w, cx),
            ))
    }

    fn preview_panel(&self, narrow: bool, cx: &mut Cx) -> Div {
        let cfg = &self.settings;
        let sync = self.dropdown(
            "preview-sync",
            if cfg.click_only {
                K::ClickOnly
            } else {
                K::FollowCursor
            },
            [K::FollowCursor, K::ClickOnly].map(|k| (k, self.t(k))),
            cx,
            Self::command,
        );
        let zoom = self.select(
            "default-zoom",
            cfg.default_zoom,
            [
                (Zoom::FitWidth, self.t(K::FitWidth)),
                (Zoom::FitPage, self.t(K::FitPage)),
                (Zoom::Actual, "100%".into()),
            ],
            cx,
            |c, v| c.default_zoom = v,
        );
        let budgets = self.select(
            "preview-budget",
            cfg.budget,
            CACHE_OPTIONS.map(|v| (v, format!("{v} MiB"))),
            cx,
            |c, v| c.budget = v,
        );
        let workers = self.select(
            "raster-workers",
            cfg.render_workers,
            typeditor_preview::layout::RenderEngine::worker_count_range()
                .map(|v| (v, v.to_string())),
            cx,
            |c, v| c.render_workers = v,
        );
        col()
            .child(self.toggle(
                self.t(K::TwoPageSpread),
                L::SpreadHint,
                cfg.spread,
                narrow,
                cx,
                |s, w, cx| s.change_settings(w, cx, |c| c.spread = !c.spread),
            ))
            .child(self.field(self.t(K::SyncLockDefault), L::SyncHint, sync, narrow))
            .child(self.toggle(
                self.t(K::ToggleDarkPaper),
                L::PaperHint,
                cfg.dark_paper,
                narrow,
                cx,
                |s, w, cx| s.command(K::ToggleDarkPaper, w, cx),
            ))
            .child(self.field(cfg.label(L::DefaultZoom), L::ZoomHint, zoom, narrow))
            .child(self.field(self.t(K::CacheBudget), L::MemoryHint, budgets, narrow))
            .child(self.field(cfg.label(L::RasterThreads), L::WorkerHint, workers, narrow))
            .child(self.toggle(
                cfg.label(L::DetailedHud),
                L::HudHint,
                cfg.hud_details,
                narrow,
                cx,
                |s, w, cx| s.change_settings(w, cx, |c| c.hud_details = !c.hud_details),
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
