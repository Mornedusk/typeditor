//! Settings navigation, category layout and general preferences.
use super::*;
use Label as L;
use catalog::{Entry, Field};

const ROW_HEIGHT: f32 = 26.;
const ROW_GAP: f32 = 2.;
const NAV_PADDING: f32 = 8.;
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

#[derive(Clone, Copy)]
pub(super) struct SheetLayout {
    pub nav: f32,
    pub width: f32,
}
impl SheetLayout {
    pub(super) fn new(window: f32) -> Self {
        let outer = (window - 32.).min(920.);
        let nav = if outer < 680. {
            0.
        } else if outer < 800. {
            184.
        } else {
            216.
        };
        Self {
            nav,
            width: (outer - 2. - nav - 50.).clamp(0., 640.),
        }
    }
    pub(super) fn stacked(self) -> bool {
        self.width < 352.
    }
    pub(super) fn label_width(self) -> f32 {
        if self.width < 480. { 140. } else { 148. }
    }
    pub(super) fn value_width(self) -> f32 {
        if self.stacked() {
            self.width
        } else {
            self.width - self.label_width() - 10.
        }
    }
}

struct Matches {
    rows: Vec<Entry>,
    pages: Vec<Category>,
    count: usize,
}
impl Matches {
    fn new(s: &Workbench, query: &str) -> Self {
        let mut rows = s.settings_catalog();
        let mut count = rows.len();
        if !query.is_empty() {
            let names = TABS.map(|p| s.settings.category_name(p, &s.tr));
            let query = query.to_lowercase();
            let hits = rows
                .iter()
                .filter(|r| {
                    let group = r.section.map(|k| s.settings.label(k)).unwrap_or_default();
                    let text = format!(
                        "{} {group} {} {} {}",
                        names[r.page as usize], r.title, r.hint, r.aliases
                    )
                    .to_lowercase();
                    query.split_whitespace().all(|word| text.contains(word))
                })
                .map(|r| r.field)
                .collect::<Vec<_>>();
            count = hits.len();
            rows.retain(|r| {
                hits.contains(&r.field)
                    || r.field
                        .parent()
                        .is_some_and(|p| hits.contains(&Field::Check(p)))
                    || matches!(r.field,Field::Check(p) if hits.iter().any(|f|f.parent()==Some(p)))
            });
        }
        let pages = TABS
            .into_iter()
            .filter(|p| rows.iter().any(|r| r.page == *p))
            .collect();
        Self { rows, pages, count }
    }
}

// This entity lives only as long as the modal. Its input never aliases the
// font/delay editor or the command palette. Filtering uses a separate scroll
// handle so switching between hits cannot move the original scroll anchor.
struct Filter {
    input: Entity<InputState>,
    query: String,
    selected: Option<Category>,
    restore: Option<FocusHandle>,
    restore_slot: Option<SharedString>,
    remount: std::cell::Cell<Option<SharedString>>,
    placeholder: String,
    menu: bool,
    mac: bool,
    root: FocusHandle,
    sheet: FocusHandle,
    pages: [ScrollHandle; 6],
    results: ScrollHandle,
    tree: ScrollHandle,
    _events: Subscription,
    _keys: Subscription,
}
impl Filter {
    fn new(
        shell: WeakEntity<Workbench>,
        placeholder: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(w, cx).placeholder(placeholder.clone()));
        let events = cx.subscribe_in(&input, w, |this, _, event: &InputEvent, w, cx| {
            if !matches!(event, InputEvent::Change) {
                return;
            }
            this.refresh_query(w, cx);
            cx.notify();
        });
        let weak = cx.weak_entity();
        let keys = cx.intercept_keystrokes(move |e, w, cx| {
            let _ = weak.update(cx, |this, cx| {
                let _ = shell.update(cx, |s, cx| {
                    if !matches!(s.overlay.modal, Some(Modal::Settings))
                        || !s.focus.contains_focused(w, cx) && !s.focus.is_focused(w)
                    {
                        return;
                    }
                    this.key(s, e, w, cx);
                });
            });
        });
        Self {
            input,
            query: String::new(),
            selected: None,
            restore: None,
            restore_slot: None,
            remount: Default::default(),
            placeholder,
            menu: false,
            mac: cfg!(target_os = "macos"),
            root: cx.focus_handle(),
            sheet: cx.focus_handle(),
            pages: Default::default(),
            results: Default::default(),
            tree: Default::default(),
            _events: events,
            _keys: keys,
        }
    }
    fn page(&self, c: &AppSettings, hits: &Matches) -> Category {
        let page = self.selected.unwrap_or(c.dialog.category);
        if hits.pages.contains(&page) {
            page
        } else {
            hits.pages.first().copied().unwrap_or(page)
        }
    }
    fn choose(&mut self, c: &mut AppSettings, page: Category) {
        if self.query.is_empty() {
            c.dialog.category = page;
        } else {
            self.selected = Some(page);
            self.results.set_offset(Default::default());
        }
        c.reset_input();
    }
    fn bookmark(&mut self, w: &Window, cx: &App) {
        if self.query.is_empty() && !self.input.focus_handle(cx).is_focused(w) {
            self.restore = w.focused(cx);
            self.restore_slot = w
                .context_stack()
                .iter()
                .find_map(|c| c.get("settings-field").cloned());
        }
    }
    fn refresh_query(&mut self, w: &mut Window, cx: &mut App) {
        self.query = self.input.read(cx).value().to_string();
        self.results.set_offset(Default::default());
        self.selected = None;
        if self.query.is_empty()
            && let Some(focus) = self.restore.take()
        {
            self.remount.set(self.restore_slot.take());
            w.focus(&focus, cx);
        }
    }
    fn clear(&mut self, w: &mut Window, cx: &mut App) {
        self.input.update(cx, |i, cx| i.set_value("", w, cx));
        // GPUI deliberately suppresses Change during a programmatic write.
        self.refresh_query(w, cx);
        w.refresh();
    }
    fn key(&mut self, s: &mut Workbench, e: &KeystrokeEvent, w: &mut Window, cx: &mut Cx) {
        let k = &e.keystroke;
        let search = self.input.focus_handle(cx).is_focused(w);
        if self.input.read(cx).is_composing() || e.context_stack.iter().any(|c| c.contains("List"))
        {
            return;
        }
        let navigation = s.focus.is_focused(w)
            || search
            || self.menu
            || self.root.is_focused(w)
            || e.context_stack.iter().any(|c| c.contains("SettingsTree"));
        match k.key.as_str() {
            "f" if k.modifiers.secondary(cx) && !k.modifiers.alt => {
                self.bookmark(w, cx);
                self.menu = false;
                self.input.update(cx, |i, cx| {
                    i.focus(w, cx);
                    i.select_all(w, cx)
                });
            }
            "escape" if self.menu => {
                self.menu = false;
                w.focus(&self.root, cx);
            }
            "escape" if !self.query.is_empty() => self.clear(w, cx),
            "escape" if self.root.contains_focused(w, cx) || self.root.is_focused(w) => {
                s.dismiss(w, cx);
            }
            "up" | "down" if navigation => {
                let hits = Matches::new(s, &self.query);
                if hits.pages.is_empty() {
                    return;
                }
                let index = hits
                    .pages
                    .iter()
                    .position(|p| *p == self.page(&s.settings, &hits))
                    .unwrap_or(0);
                let next = if k.key == "up" {
                    index.saturating_sub(1)
                } else {
                    (index + 1).min(hits.pages.len() - 1)
                };
                self.choose(&mut s.settings, hits.pages[next]);
                self.tree.scroll_to_item(next);
            }
            "enter" if navigation => {
                self.menu = false;
                w.focus(&self.sheet, cx);
                w.focus_next(cx);
            }
            "tab" => {
                if k.modifiers.shift {
                    w.focus_prev(cx)
                } else {
                    w.focus_next(cx)
                }
                if !self.root.contains_focused(w, cx) {
                    w.focus(&self.input.focus_handle(cx), cx);
                }
            }
            _ => return,
        }
        cx.notify();
        cx.stop_propagation();
        w.prevent_default();
    }
}

impl Workbench {
    fn settings_search(&self, filter: &Entity<Filter>, cx: &mut Cx) -> Div {
        let f = filter.read(cx);
        let input = f.input.clone();
        let filtered = !f.query.is_empty();
        let clear = filter.clone();
        let bookmark = filter.clone();
        let label = self.settings.label(L::SearchSettings);
        let ui = self.ui();
        div()
            .debug_selector(|| "settings-search".into())
            .capture_any_mouse_down(move |_, w, cx| bookmark.update(cx, |f, cx| f.bookmark(w, cx)))
            .min_w_0()
            .flex_1()
            .h(px(28.))
            .child(
                controls::input_frame(&input, ui.bg_elevated, 28.)
                    .aria_label(label)
                    .with_parts(|input| {
                        input
                            .prefix(chrome::icon("search", 14., ui.text_secondary))
                            .when(filtered, |d| {
                                d.suffix(
                                    self.form_button(
                                        "clear-settings",
                                        "x",
                                        self.t(K::ClearSearch),
                                        false,
                                        cx,
                                        move |_, w, cx| clear.update(cx, |f, cx| f.clear(w, cx)),
                                    )
                                    .debug_selector(|| "clear-settings".into())
                                    .size(px(18.)),
                                )
                            })
                    }),
            )
    }

    fn category_tree(
        &self,
        filter: &Entity<Filter>,
        hits: &Matches,
        page: Category,
        popup: bool,
        cx: &mut Cx,
    ) -> Stateful<Div> {
        let ui = self.ui();
        let s = self.theme.mode().surfaces();
        let base = if popup { s.popup_bg } else { ui.bg_sidebar };
        let tree = filter.read(cx).tree.clone();
        let filtered = !filter.read(cx).query.is_empty();
        col()
            .id("settings-tree")
            .key_context("SettingsTree")
            .min_h_0()
            .gap(px(ROW_GAP))
            .track_scroll(&tree)
            .overflow_y_scroll()
            .children(hits.pages.iter().map(|&category| {
                let i = category as usize;
                let active = page == category;
                let label = self.settings.category_name(category, &self.tr);
                let state = filter.clone();
                let offset = if filtered || popup {
                    0.
                } else {
                    (self.motion.settings_indicator.value() - i as f32) * (ROW_HEIGHT + ROW_GAP)
                };
                row()
                    .id(("settings-category", i))
                    .debug_selector(move || format!("settings-tab-{i}"))
                    .role(Role::Tab)
                    .aria_selected(active)
                    .aria_label(label.clone())
                    .tab_index(0)
                    .relative()
                    .min_h(px(ROW_HEIGHT))
                    .flex_shrink_0()
                    .px(px(8.))
                    .gap(px(6.))
                    .rounded(px(ROW_RADIUS))
                    .cursor_pointer()
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .text_color(rgb(if active {
                        ui.text_primary
                    } else {
                        ui.text_secondary
                    }))
                    .when(active, |d| {
                        d.bg(rgb(s.active_bg(base)))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(
                                div()
                                    .debug_selector(move || format!("settings-indicator-{i}"))
                                    .absolute()
                                    .left(px(3.))
                                    .top(px(6. + offset))
                                    .w(px(2.))
                                    .h(px(14.))
                                    .rounded(px(1.))
                                    .bg(rgb(s.blue)),
                            )
                    })
                    .when(!active, |d| {
                        d.hover(move |d| {
                            d.bg(rgb(if popup { ui.bg_editor } else { ui.bg_elevated }))
                        })
                    })
                    .focus_visible(move |d| d.border_2().border_color(rgb(s.blue)).px(px(6.)))
                    .child(chrome::icon(category.icon(), 16., ui.text_secondary).flex_shrink_0())
                    .child(
                        div()
                            .debug_selector(move || format!("settings-label-{i}"))
                            .min_w_0()
                            .flex_1()
                            .child(label),
                    )
                    .on_click(cx.listener(move |s, _, w, cx| {
                        state.update(cx, |f, cx| {
                            f.choose(&mut s.settings, category);
                            f.menu = false;
                            w.focus(&f.root, cx);
                            cx.notify()
                        });
                        cx.notify()
                    }))
            }))
    }

    pub(in crate::shell) fn settings_body(&self, w: &mut Window, cx: &mut Cx) -> Div {
        let shell = cx.weak_entity();
        let label = self.settings.label(L::SearchSettings);
        let filter = w.use_keyed_state("settings-filter", cx, |w, cx| {
            Filter::new(shell, label.clone(), w, cx)
        });
        let f = filter.read(cx);
        if f.placeholder != label {
            filter.update(cx, |f, cx| {
                f.input
                    .update(cx, |i, cx| i.set_placeholder(label.clone(), w, cx));
                f.placeholder = label;
            });
        }
        let f = filter.read(cx);
        let hits = Matches::new(self, &f.query);
        let page = f.page(&self.settings, &hits);
        let layout = SheetLayout::new(f32::from(w.viewport_size().width));
        let compact = layout.nav == 0.;
        let root = f.root.clone();
        let sheet = f.sheet.clone();
        let scroll = if f.query.is_empty() {
            f.pages[page as usize].clone()
        } else {
            f.results.clone()
        };
        let filtered = !f.query.is_empty();
        let menu = compact && f.menu;
        let ui = self.ui();
        let name = self.settings.category_name(page, &self.tr);
        let search = self.settings_search(&filter, cx);
        let state = filter.clone();
        let mut split = if compact {
            col().child(
                row()
                    .p(px(NAV_PADDING))
                    .gap(px(6.))
                    .bg(rgb(ui.bg_sidebar))
                    .child(search)
                    .child(
                        self.form_button(
                            "category-menu",
                            "chevron-down",
                            name.clone(),
                            layout.width > 400.,
                            cx,
                            move |_, w, cx| {
                                state.update(cx, |f, cx| {
                                    f.menu = !f.menu;
                                    w.focus(&f.root, cx);
                                    cx.notify()
                                })
                            },
                        )
                        .aria_expanded(menu)
                        .debug_selector(|| "category-menu".into()),
                    ),
            )
        } else {
            hbox().child(
                col()
                    .debug_selector(|| "settings-nav".into())
                    .w(px(layout.nav))
                    .h_full()
                    .flex_shrink_0()
                    .bg(rgb(ui.bg_sidebar))
                    .border_r_1()
                    .border_color(rgb(ui.border_subtle))
                    .p(px(NAV_PADDING))
                    .gap(px(8.))
                    .rounded_bl(px(DIALOG_RADIUS))
                    .child(row().flex_shrink_0().child(search))
                    .child(self.category_tree(&filter, &hits, page, false, cx)),
            )
        };
        let count = hits.count;
        let state = filter.clone();
        let body = if count == 0 {
            row()
                .gap(px(6.))
                .flex_wrap()
                .child(self.t(K::NoResults))
                .child(
                    self.form_button(
                        "clear-empty",
                        "x",
                        self.t(K::ClearSearch),
                        true,
                        cx,
                        move |_, w, cx| state.update(cx, |f, cx| f.clear(w, cx)),
                    )
                    .debug_selector(|| "clear-empty".into()),
                )
        } else {
            self.property_sheet(layout, page, &hits, &filter, w, cx)
        };
        let path = row()
            .debug_selector(|| "settings-breadcrumb".into())
            .h(px(36.))
            .flex_shrink_0()
            .pl(px(20.))
            .pr(px(30.))
            .gap(px(6.))
            .text_size(px(12.))
            .text_color(rgb(ui.text_secondary))
            .child(self.t(K::Settings))
            .child(chrome::icon("chevron-right", 12., ui.text_secondary))
            .child(
                div()
                    .truncate()
                    .min_w_0()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(14.))
                    .text_color(rgb(ui.text_primary))
                    .child(name),
            )
            .when(filtered, |d| {
                d.child(
                    div()
                        .debug_selector(|| "settings-count".into())
                        .flex_shrink_0()
                        .child(format!(
                            "{} {count}",
                            self.settings.label(L::SettingsMatches)
                        )),
                )
            });
        split = split.child(
            col()
                .debug_selector(|| "settings-content".into())
                .flex_1()
                .bg(rgb(ui.bg_editor))
                .when(!compact, |d| d.h_full())
                .rounded_br(px(DIALOG_RADIUS))
                .child(path)
                .child(
                    col()
                        .relative()
                        .flex_1()
                        .child(
                            div()
                                .id("settings-sheet")
                                .debug_selector(|| "settings-viewport".into())
                                .tab_group()
                                .track_focus(&sheet)
                                .track_scroll(&scroll)
                                .overflow_y_scroll()
                                .pl(px(20.))
                                .pr(px(30.))
                                .pt(px(8.))
                                .pb(px(16.))
                                .size_full()
                                .child(
                                    body.w(px(layout.width))
                                        .debug_selector(|| "property-sheet".into()),
                                ),
                        )
                        .child(typeditor_theme::vertical_scrollbar!(
                            "settings-bar",
                            &scroll,
                            ui.text_muted
                        )),
                ),
        );
        if menu {
            let state = filter.clone();
            split = split.child(
                typeditor_theme::tokens::popup_frame(self.theme.mode())
                    .absolute()
                    .right(px(8.))
                    .top(px(40.))
                    .w(px(216.))
                    .max_w_full()
                    .max_h(px(
                        (f32::from(w.viewport_size().height) - 132.).clamp(36., 240.)
                    ))
                    .p(px(4.))
                    .occlude()
                    .on_mouse_down_out(move |_, _, cx| {
                        state.update(cx, |f, cx| {
                            f.menu = false;
                            cx.notify()
                        })
                    })
                    .child(self.category_tree(&filter, &hits, page, true, cx)),
            );
        }
        div().flex_1().min_h_0().w_full().child(
            div()
                .id("settings-root")
                .size_full()
                .track_focus(&root)
                .tab_group()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(
                    split
                        .relative()
                        .size_full()
                        .debug_selector(|| "settings-columns".into())
                        .overflow_hidden()
                        .text_size(px(13.))
                        .line_height(px(18.)),
                ),
        )
    }

    fn property_sheet(
        &self,
        layout: SheetLayout,
        page: Category,
        hits: &Matches,
        filter: &Entity<Filter>,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Div {
        let ui = self.ui();
        let f = filter.read(cx);
        let scroll = if f.query.is_empty() {
            f.pages[page as usize].clone()
        } else {
            f.results.clone()
        };
        let remount = f.remount.take();
        let mut sheet = col();
        let mut previous = None;
        if page == Category::Shortcuts {
            sheet = sheet.child(self.shortcut_columns(layout, filter, cx));
        }
        for (index, entry) in hits.rows.iter().filter(|r| r.page == page).enumerate() {
            let heading = entry.section != previous;
            previous = entry.section;
            if heading && let Some(section) = entry.section {
                sheet = sheet.child(
                    row()
                        .min_h(px(20.))
                        .mt(px(if index == 0 { 0. } else { 16. }))
                        .mb(px(8.))
                        .gap(px(8.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .line_height(px(20.))
                        .child(self.settings.label(section))
                        .child(div().flex_1().h(px(1.)).bg(rgb(ui.border_subtle))),
                );
            }
            let content = match entry.field {
                Field::Check(c) => self.check_row(c, entry, cx),
                Field::Profiles => self.harness_browser(layout, w, cx),
                Field::Shortcut(i) => self.shortcut_line(
                    layout,
                    filter.read(cx).mac,
                    &entry.title,
                    dialogs::SHORTCUTS[i].1,
                ),
                field => {
                    let control = match page {
                        Category::General => self.appearance_control(field, cx),
                        Category::Editor => self.editor_control(field, w, cx),
                        Category::Compiler => self.compiler_control(field, cx),
                        Category::Preview => self.preview_control(field, cx),
                        Category::Agent => self.harness_control(entry, cx),
                        Category::Shortcuts => unreachable!(),
                    };
                    self.property_row(layout, entry, control)
                }
            };
            let gap = if index == 0 || heading || page == Category::Shortcuts {
                0.
            } else {
                6.
            };
            sheet = sheet.child(
                focus_slot(entry.field, &scroll, remount.as_ref(), w, cx)
                    .mt(px(gap))
                    .child(content),
            );
            if entry.field == Field::Typography {
                sheet = sheet.child(self.font_sample().mt(px(6.)));
            }
        }
        sheet
    }
    fn appearance_control(&self, field: Field, cx: &mut Cx) -> Div {
        let c = &self.settings;
        match field {
            Field::Language => self.dropdown(
                "language-select",
                if c.json.is_some() {
                    K::Language
                } else if c.english {
                    K::LanguageEnUs
                } else {
                    K::LanguageZhCn
                },
                [
                    (K::LanguageZhCn, self.t(K::LanguageZhCn)),
                    (K::LanguageEnUs, self.t(K::LanguageEnUs)),
                    (K::Language, c.label(L::CustomJson)),
                ],
                cx,
                Self::command,
            ),
            Field::Theme => self.dropdown(
                "theme-select",
                if c.light { K::ThemeLight } else { K::ThemeDark },
                [
                    (K::ThemeDark, c.label(L::Obsidian)),
                    (K::ThemeLight, self.t(K::ThemeLight)),
                ],
                cx,
                Self::command,
            ),
            Field::Sidebar => self.select(
                "sidebar-select",
                c.pinned,
                [(true, c.label(L::Docked)), (false, c.label(L::Floating))],
                cx,
                |c, v| c.pinned = v,
            ),
            _ => unreachable!(),
        }
    }
    fn preview_control(&self, field: Field, cx: &mut Cx) -> Div {
        let c = &self.settings;
        match field {
            Field::Sync => self.dropdown(
                "preview-sync",
                if c.click_only {
                    K::ClickOnly
                } else {
                    K::FollowCursor
                },
                [K::FollowCursor, K::ClickOnly].map(|k| (k, self.t(k))),
                cx,
                Self::command,
            ),
            Field::Zoom => self.select(
                "default-zoom",
                c.default_zoom,
                [
                    (Zoom::FitWidth, self.t(K::FitWidth)),
                    (Zoom::FitPage, self.t(K::FitPage)),
                    (Zoom::Actual, "100%".into()),
                ],
                cx,
                |c, v| c.default_zoom = v,
            ),
            Field::Resources => row()
                .gap(px(16.))
                .flex_wrap()
                .child(self.select(
                    "preview-budget",
                    c.budget,
                    CACHE_OPTIONS.map(|v| (v, format!("{v} MiB"))),
                    cx,
                    |c, v| c.budget = v,
                ))
                .child(
                    row()
                        .gap(px(10.))
                        .max_w_full()
                        .child(c.label(L::RasterThreads))
                        .child(
                            self.select(
                                "raster-workers",
                                c.render_workers,
                                typeditor_preview::layout::RenderEngine::worker_count_range()
                                    .map(|v| (v, v.to_string())),
                                cx,
                                |c, v| c.render_workers = v,
                            ),
                        ),
                ),
            _ => unreachable!(),
        }
    }
    fn shortcut_columns(&self, layout: SheetLayout, filter: &Entity<Filter>, cx: &mut Cx) -> Div {
        let state = filter.clone();
        let label = |mac| if mac { "macOS" } else { "Windows / Linux" };
        row()
            .min_h(px(26.))
            .text_color(rgb(self.ui().text_secondary))
            .child(div().flex_1().child(self.settings.label(L::CommandColumn)))
            .map(|d| {
                if layout.width < 480. {
                    d.child(self.form_button(
                        "shortcut-platform",
                        "retry",
                        label(filter.read(cx).mac).into(),
                        true,
                        cx,
                        move |_, _, cx| {
                            state.update(cx, |f, cx| {
                                f.mac = !f.mac;
                                cx.notify()
                            })
                        },
                    ))
                } else {
                    d.children([false, true].map(|mac| div().w(px(136.)).child(label(mac))))
                }
            })
    }
    fn shortcut_line(&self, layout: SheetLayout, mac: bool, title: &str, binding: &str) -> Div {
        let ui = self.ui();
        col().children(binding.split(" / ").enumerate().map(|(i, chord)| {
            row()
                .min_h(px(26.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .when(i == 0, |d| d.child(title.to_owned())),
                )
                .children(
                    [false, true]
                        .into_iter()
                        .filter(|m| layout.width >= 480. || *m == mac)
                        .map(|m| {
                            row().w(px(136.)).gap(px(3.)).text_size(px(12.)).children(
                                chord.split('+').map(|key| {
                                    let text = match (m, key) {
                                        (true, "Ctrl") => "⌘",
                                        (true, "Shift") => "⇧",
                                        (true, "Alt") => "⌥",
                                        _ => key,
                                    };
                                    div()
                                        .rounded(px(ROW_RADIUS))
                                        .border_1()
                                        .border_color(rgb(ui.border_strong))
                                        .bg(rgb(ui.bg_elevated))
                                        .px(px(4.))
                                        .line_height(px(17.))
                                        .child(text.to_owned())
                                }),
                            )
                        }),
                )
        }))
    }
}

// Keep the ring plus two pixels of clearance inside the viewport. Only
// entering a slot scrolls it into view, so wheel scrolling remains free.
fn focus_slot(
    field: Field,
    scroll: &ScrollHandle,
    remount: Option<&SharedString>,
    w: &mut Window,
    cx: &mut Cx,
) -> Stateful<Div> {
    let key = SharedString::from(format!("slot-{field:?}"));
    let state = w.use_keyed_state(key.clone(), cx, |_, cx| {
        (cx.focus_handle(), std::cell::Cell::new(false))
    });
    let (focus, previous) = state.read(cx);
    let focused = focus.contains_focused(w, cx);
    let reveal = !previous.replace(focused) && focused;
    let focus = focus.clone();
    let mut context = KeyContext::default();
    context.set("settings-field", key.clone());
    // A filtered-out component may have released its old focus handle.
    // Resolve the replacement only after the new tab order is available.
    if remount == Some(&key) {
        let target = focus.clone();
        w.defer(cx, move |w, cx| {
            if !target.contains_focused(w, cx) {
                w.focus(&target, cx);
                w.focus_next(cx);
            }
        });
    }

    let scroll = scroll.clone();
    div()
        .flex_shrink_0()
        .when(reveal, |d| {
            d.on_children_prepainted(move |boxes, w, cx| {
                let Some(bounds) = boxes.first() else {
                    return;
                };
                let view = scroll.bounds();
                let gap = px(METRICS.focus_ring_width + 2.);
                let delta = if bounds.top() < view.top() + gap {
                    view.top() + gap - bounds.top()
                } else if bounds.bottom() > view.bottom() - gap {
                    view.bottom() - gap - bounds.bottom()
                } else {
                    return;
                };
                scroll.set_offset(scroll.offset() + point(px(0.), delta));
                w.defer(cx, |w, _| w.refresh());
            })
        })
        .id(key)
        .key_context(context)
        .track_focus(&focus)
}
