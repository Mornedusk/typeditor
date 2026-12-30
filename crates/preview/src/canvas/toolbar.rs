use super::*;
use TextKey as K;
use gpui::{
    AnyElement, Entity, KeyDownEvent, Keystroke, Role, SharedString, Subscription, div, prelude::*,
    px, rgb,
};
use gpui_component::{
    Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
    kbd::Kbd,
    popover::Popover,
    tooltip::Tooltip,
};
use smallvec::SmallVec;
use typeditor_theme::contracts::{POPOVER_RADIUS, ROW_RADIUS, TAB_RADIUS};
const HEIGHT: f32 = 41.;
const ZOOM_WIDTH: f32 = 52.;

fn zoom_presets(
    tr: &dyn Translator,
) -> impl Iterator<Item = (SharedString, PreviewCommand)> + use<> {
    // The shared toolbar keys use abbreviated Chinese labels. Expand only
    // their built-in wording here, preserving custom translations.
    let label = |key: K, expanded: &'static str| {
        let text = tr.text(key);
        if text == key.zh_cn() {
            SharedString::new_static(expanded)
        } else {
            SharedString::new(text)
        }
    };
    [
        (
            format!("{} (100%)", label(K::ResetZoom, "实际大小")).into(),
            PreviewCommand::Zoom(1.),
        ),
        (label(K::FitWidth, "适合页宽"), PreviewCommand::FitWidth),
        (label(K::FitPage, "适合整页"), PreviewCommand::FitPage),
    ]
    .into_iter()
    .chain(
        [50, 75, 100, 125, 150, 200, 300, 400]
            .into_iter()
            .map(|percent| {
                (
                    format!("{percent}%").into(),
                    PreviewCommand::Zoom(f64::from(percent) / 100.),
                )
            }),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Field {
    Page,
    Zoom,
}

impl Field {
    pub fn parse(self, text: &str, total: u32) -> Option<PreviewCommand> {
        if !text.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let n = text.parse::<u32>().ok()?;
        match self {
            Self::Page if (1..=total).contains(&n) => Some(page_top(n)),
            Self::Zoom if (1..=6400).contains(&n) => {
                Some(PreviewCommand::Zoom(f64::from(n) / 100.))
            }
            _ => None,
        }
    }

    fn key(self) -> K {
        match self {
            Self::Page => K::JumpToPage,
            Self::Zoom => K::Zoom,
        }
    }
}

struct Editing {
    field: Field,
    input: Entity<InputState>,
    _events: Subscription,
}

#[derive(Default)]
pub(super) struct Toolbar {
    zoom_open: bool,
    editing: Option<Editing>,
}

/// Share the physical page label across toolbar and pill. Formatting and
/// binary page lookup should not run once per button on animation frames.
#[derive(Default)]
pub(super) struct Captions {
    current: u32,
    total: u32,
    percent: u32,
    pages: SharedString,
    page: SharedString,
    total_label: SharedString,
    pill: SharedString,
    zoom: SharedString,
}

// Keep page, zoom and the three primary actions available at every width.
struct ToolbarPlan {
    navigation: bool,
    thumbnails: bool,
    fits: bool,
    inset: f32,
    divider: bool,
}
impl Captions {
    fn page_width(&self) -> f32 {
        16. + (self.total.max(1).ilog10() + 1) as f32 * 8.
    }
    fn plan(&self, width: f64) -> ToolbarPlan {
        // Page slot, zoom, preset arrow, sync, dark paper, export, six
        // gaps and two minimum insets. Only optional controls use spare space.
        let base = f64::from(ZOOM_WIDTH) + 4. * 24. + 16. + 2. * f64::from(self.page_width());
        let spare = width - base;
        let nav = 4. * 26.;
        let thumbs = nav + 26.;
        let fits = thumbs + 2. * 26.;
        // Only spend leftover pixels on the wider desktop insets and divider.
        let used = [fits, thumbs, nav]
            .into_iter()
            .find(|&budget| spare >= budget)
            .unwrap_or(0.);
        let extra = (spare - used).max(0.);
        ToolbarPlan {
            navigation: spare >= nav,
            thumbnails: spare >= thumbs,
            fits: spare >= fits,
            inset: 2. + (extra as f32 / 2.).min(6.),
            divider: extra >= 12. + 15.,
        }
    }

    pub fn update(&mut self, current: u32, total: u32, zoom: f64, tr: &dyn Translator) {
        if self.pages.is_empty() || self.current != current || self.total != total {
            self.current = current;
            self.total = total;
            self.pages = tr.fmt_pages(current, total).into();
            self.page = current.to_string().into();
            self.total_label = format!("/ {total}").into();
            self.pill = format!("p. {}", self.pages).into();
        }
        let percent = (zoom * 100.).round() as u32;
        if self.zoom.is_empty() || self.percent != percent {
            self.percent = percent;
            self.zoom = format!("{percent}%").into();
        }
    }
}

fn page_top(page_1based: u32) -> PreviewCommand {
    PreviewCommand::Jump(PagePosition {
        page_1based,
        x_pt: 0.,
        y_pt: 0.,
    })
}

impl PreviewCanvas {
    fn edit(&mut self, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        let value = match field {
            Field::Page => self.current_page().unwrap_or(1).to_string(),
            Field::Zoom => format!("{:.0}", self.nav.view.zoom * 100.),
        };
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(value)
                .validate(|s, _| s.len() <= 10 && s.bytes().all(|c| c.is_ascii_digit()))
        });
        let events = cx.subscribe_in(
            &input,
            window,
            move |this, input, event: &InputEvent, window, cx| {
                match event {
                    InputEvent::PressEnter { .. } => {
                        if let Some(cmd) = field.parse(&input.read(cx).value(), this.total_pages())
                        {
                            this.bar.editing = None;
                            this.command(cmd);
                            window.focus(&this.focus, cx);
                        }
                    }
                    InputEvent::Blur => this.bar.editing = None,
                    _ => {}
                }
                cx.notify();
            },
        );
        input.update(cx, |state, cx| {
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        self.bar = Toolbar {
            editing: Some(Editing {
                field,
                input,
                _events: events,
            }),
            zoom_open: false,
        };
    }

    pub(super) fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = e.keystroke.key.as_str();
        if key == "escape" && (self.bar.zoom_open || self.bar.editing.is_some()) {
            self.bar = Toolbar::default();
            window.focus(&self.focus, cx);
        } else if e.keystroke.modifiers.secondary(cx) && key == "g" {
            self.edit(Field::Page, window, cx);
        } else if self.bar.editing.is_none() {
            match key {
                "pageup" => self.action(K::PreviousPage, window, cx),
                "pagedown" => self.action(K::NextPage, window, cx),
                "home" => self.command(page_top(1)),
                "end" => self.command(page_top(self.total_pages())),
                _ => return,
            }
        } else {
            return;
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn action(&mut self, key: K, window: &mut Window, cx: &mut Context<Self>) {
        self.bar.zoom_open = false;
        let page = self.current_page().unwrap_or(1);
        let zoom = self.nav.view.zoom;
        window.focus(&self.focus, cx);
        match key {
            K::PreviousPage if page > 1 => self.command(page_top(page - 1)),
            K::NextPage if page < self.total_pages() => self.command(page_top(page + 1)),
            K::JumpToPage => self.edit(Field::Page, window, cx),
            K::Zoom => self.edit(Field::Zoom, window, cx),
            K::ZoomIn => self.command(PreviewCommand::Zoom(zoom + 0.1)),
            K::ZoomOut => self.command(PreviewCommand::Zoom((zoom - 0.1).max(0.01))),
            K::FitWidth => self.command(PreviewCommand::FitWidth),
            K::FitPage => self.command(PreviewCommand::FitPage),
            K::FollowCursor | K::ResumeFollowing | K::ClickOnly => {
                let sync = if self.nav.sync == SyncLockState::Following {
                    SyncLockState::ClickOnly
                } else {
                    SyncLockState::Following
                };
                self.command(PreviewCommand::SetSync(sync));
                cx.emit(CanvasEvent::SyncChanged(sync == SyncLockState::Following));
            }
            K::DarkPaper => {
                let paper = if self.paper == PaperColorMode::DarkPaper {
                    PaperColorMode::Standard
                } else {
                    PaperColorMode::DarkPaper
                };
                self.command(PreviewCommand::SetPaper(paper));
                cx.emit(CanvasEvent::Paper(paper));
            }
            K::ViewProblems => cx.emit(CanvasEvent::Problems),
            K::RetryCompile => cx.emit(CanvasEvent::RetryCompile),
            K::Thumbnails => self.set_thumbnails(!self.strip.open),
            K::Export => cx.emit(CanvasEvent::ExportRequested),
            _ => {}
        }
        cx.notify();
    }

    fn sync_key(&self) -> K {
        match self.nav.sync {
            SyncLockState::Following => K::FollowCursor,
            SyncLockState::PausedByScroll => K::ResumeFollowing,
            SyncLockState::ClickOnly => K::ClickOnly,
        }
    }

    fn button(&self, key: K, caption: Option<SharedString>, cx: &Context<Self>) -> AnyElement {
        self.control(key, caption, None, false, cx)
    }
    fn control(
        &self,
        key: K,
        caption: Option<SharedString>,
        icon: Option<&'static str>,
        field: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let ui = self.ui;
        let active = key == K::FitWidth && self.nav.zoom_mode == navigation::ZoomMode::FitWidth
            || key == K::FitPage && self.nav.zoom_mode == navigation::ZoomMode::FitPage
            || key == K::FollowCursor
            || key == K::Thumbnails && self.strip.open
            || key == K::DarkPaper && self.paper == PaperColorMode::DarkPaper;
        let selected = rgb(self.surfaces.toolbar_selected);
        let hover = if active {
            rgb(self.surfaces.toolbar_selected_hover)
        } else {
            gpui::rgba(self.surfaces.toolbar_hover_rgba)
        };
        let page = self.captions.current;
        let disabled =
            key == K::PreviousPage && page <= 1 || key == K::NextPage && page >= self.total_pages();
        let hint = match key {
            K::DarkPaper => K::TooltipDarkPaper,
            K::Export => K::TooltipExport,
            K::FollowCursor => K::TooltipSync,
            _ => key,
        };
        let tr = self.tr.clone();
        let label = SharedString::new(self.tr.text(key));
        let shortcut = match key {
            K::JumpToPage if cfg!(target_os = "macos") => Some("cmd-g"),
            K::JumpToPage => Some("ctrl-g"),
            K::PreviousPage => Some("pageup"),
            K::NextPage => Some("pagedown"),
            K::RetryCompile => Some("ctrl-enter"),
            _ => None,
        };
        div()
            .id((
                if field {
                    "preview-field"
                } else {
                    "preview-control"
                },
                key as usize,
            ))
            .when(key == K::RetryCompile, |d| {
                d.debug_selector(|| "preview-retry".into())
                    .flex_none()
                    .bg(rgb(ui.accent_selected))
                    .text_color(rgb(ui.accent_fg))
            })
            .role(Role::Button)
            .aria_label(label.clone())
            .h(px(24.))
            .rounded(px(TAB_RADIUS))
            .when(icon.is_some(), |d| d.w(px(24.)).flex_none())
            .when(icon.is_some(), |d| match key {
                K::NextPage => d.debug_selector(|| "preview-next".into()),
                K::Export => d.debug_selector(|| "preview-export".into()),
                K::FollowCursor | K::ResumeFollowing | K::ClickOnly => {
                    d.debug_selector(|| "preview-sync".into())
                }
                K::DarkPaper => d.debug_selector(|| "preview-dark".into()),
                K::Thumbnails => d.debug_selector(|| "preview-thumbnails".into()),
                K::FitWidth => d.debug_selector(|| "preview-fit-width".into()),
                K::FitPage => d.debug_selector(|| "preview-fit-page".into()),
                _ => d,
            })
            .when(icon.is_none(), |d| d.px(px(5.)))
            .when(matches!(key, K::Zoom | K::JumpToPage), |d| {
                d.h(px(28.)).rounded(px(ROW_RADIUS))
            })
            .when(key == K::Zoom, |d| {
                d.debug_selector(|| "preview-zoom".into())
                    .w_full()
                    .justify_end()
            })
            .when(key == K::JumpToPage, |d| d.flex_none())
            .when(key == K::JumpToPage && field, |d| d.w_full())
            .flex()
            .items_center()
            .when(key != K::Zoom, |d| d.justify_center())
            .whitespace_nowrap()
            .when(active, |d| d.bg(selected).text_color(rgb(ui.text_primary)))
            .when(disabled, |d| d.opacity(0.45))
            .when(!disabled, |d| {
                d.cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .on_click(cx.listener(move |this, _, window, cx| this.action(key, window, cx)))
            })
            .tooltip(move |window, cx| {
                Tooltip::new(SharedString::new(tr.text(hint)))
                    .key_binding(
                        shortcut
                            .and_then(|s| Keystroke::parse(s).ok())
                            .map(Kbd::new),
                    )
                    .build(window, cx)
            })
            .child(match icon {
                Some(path) => gpui::svg()
                    .path(path)
                    .size(px(16.))
                    .text_color(rgb(ui.text_primary))
                    .into_any_element(),
                None => caption.unwrap_or(label).into_any_element(),
            })
            .into_any_element()
    }

    fn field(&self, field: Field, cx: &Context<Self>) -> AnyElement {
        let width = match field {
            Field::Page => self.captions.page_width(),
            Field::Zoom => ZOOM_WIDTH,
        };
        let control = if let Some(edit) = &self.bar.editing
            && edit.field == field
        {
            Input::new(&edit.input)
                .small()
                .h(px(28.))
                .bordered(false)
                .focus_bordered(false)
                .aria_label(SharedString::new(self.tr.text(field.key())))
                .into_any_element()
        } else {
            let caption = match field {
                Field::Page => self.captions.page.clone(),
                Field::Zoom => self.captions.zoom.clone(),
            };
            self.control(field.key(), Some(caption), None, true, cx)
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(3.))
            .child(
                div()
                    .flex()
                    .justify_center()
                    .w(px(width))
                    .h(px(28.))
                    .rounded(px(ROW_RADIUS))
                    .bg(rgb(self.ui.bg_editor))
                    .child(control),
            )
            .when(field == Field::Page, |d| {
                d.w(px(2. * width)).child(self.captions.total_label.clone())
            })
            .into_any_element()
    }

    fn zoom_menu(&self, cx: &Context<Self>) -> Popover {
        let ui = self.ui;
        let open = self.bar.zoom_open;
        let label = SharedString::new(self.tr.text(K::Zoom));
        Popover::new("preview-zoom-presets")
            .trigger(
                Button::new("preview-zoom-trigger")
                    .ghost()
                    .small()
                    .compact()
                    .w(px(24.))
                    .h(px(28.))
                    .rounded(px(ROW_RADIUS))
                    .text_color(rgb(ui.text_primary))
                    .icon(
                        gpui_component::Icon::default()
                            .path("icons/chevron-down.svg")
                            .size(px(16.)),
                    )
                    .aria_expanded(open)
                    .accessibility_label(label.clone())
                    .tooltip(label),
            )
            .open(open)
            .on_open_change(cx.listener(|this, open: &bool, _, cx| {
                this.bar.zoom_open = *open;
                if *open {
                    this.bar.editing = None;
                }
                cx.notify();
            }))
            .w(px(164.))
            .rounded(px(POPOVER_RADIUS))
            .p(px(4.))
            .bg(rgb(self.surfaces.popup_bg))
            .border_color(rgb(self.surfaces.popup_border))
            .text_color(rgb(ui.text_primary))
            .text_size(px(12.))
            .when(open, |menu| {
                let rows = zoom_presets(self.tr.as_ref())
                    .enumerate()
                    .map(|(i, (label, cmd))| {
                        let selected = match self.nav.zoom_mode {
                            navigation::ZoomMode::FitWidth => cmd == PreviewCommand::FitWidth,
                            navigation::ZoomMode::FitPage => cmd == PreviewCommand::FitPage,
                            navigation::ZoomMode::Fixed => {
                                i >= 3 && cmd == PreviewCommand::Zoom(self.nav.view.zoom)
                            }
                        };
                        div()
                            .id(("preview-zoom-option", i))
                            .role(Role::Button)
                            .aria_label(label.clone())
                            .flex()
                            .flex_none()
                            .items_center()
                            .w_full()
                            .h(px(25.))
                            .px(px(8.))
                            .rounded(px(ROW_RADIUS))
                            .cursor_pointer()
                            .when(i == 3, |d| d.mt(px(4.)))
                            .when(selected, |d| {
                                d.bg(rgb(ui.accent_selected))
                                    .text_color(rgb(ui.text_primary))
                            })
                            .hover(move |s| s.bg(rgb(ui.border_subtle)))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.bar.zoom_open = false;
                                this.command(cmd);
                                window.focus(&this.focus, cx);
                                cx.notify();
                            }))
                            .child(label)
                    });
                menu.child(
                    div()
                        .id("preview-zoom-list")
                        .max_h((self.bounds.size.height - px(16.)).max(px(50.)))
                        .overflow_y_scroll()
                        .children(rows),
                )
            })
    }

    pub(super) fn toolbar(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let width = f64::from(self.bounds.size.width)
            + if self.strip.open {
                thumbnails::WIDTH
            } else {
                0.
            };
        let plan = self.captions.plan(width);
        let icon = |key, path| self.control(key, None, Some(path), false, cx);
        let separator = |margin| {
            div()
                .w(px(1.))
                .h(px(16.))
                .mx(px(margin))
                .bg(rgb(self.ui.border_subtle))
        };
        let mut bar = div()
            .flex()
            .items_center()
            .w_full()
            .flex_none()
            .h(px(HEIGHT))
            .debug_selector(|| "preview-toolbar".into())
            .px(px(plan.inset))
            .gap(px(2.))
            .text_size(px(12.))
            .border_b_1()
            .border_color(rgb(self.ui.border_subtle))
            .when(plan.thumbnails, |d| {
                d.child(icon(K::Thumbnails, "icons/thumbnails.svg"))
            })
            .when(plan.navigation, |d| {
                d.child(icon(K::PreviousPage, "icons/page-prev.svg"))
            })
            .child(self.field(Field::Page, cx))
            .when(plan.navigation, |d| {
                d.child(icon(K::NextPage, "icons/page-next.svg"))
            })
            .when(plan.divider, |d| d.child(separator(6.)))
            .when(plan.navigation, |d| {
                d.child(icon(K::ZoomOut, "icons/zoom-out.svg"))
            })
            .child(self.field(Field::Zoom, cx))
            .child(self.zoom_menu(cx))
            .when(plan.navigation, |d| {
                d.child(icon(K::ZoomIn, "icons/zoom-in.svg"))
            });
        if plan.fits {
            bar = bar
                .child(icon(K::FitWidth, "icons/fit-width.svg"))
                .child(icon(K::FitPage, "icons/fit-page.svg"));
        }
        bar.child(div().flex_1())
            .child(icon(self.sync_key(), "icons/sync-lock.svg"))
            .child(icon(K::DarkPaper, "icons/dark-paper.svg"))
            .child(icon(K::Export, "icons/export.svg"))
    }

    pub(super) fn overlays(&self, now: u64, cx: &Context<Self>) -> SmallVec<[AnyElement; 6]> {
        let mut items = SmallVec::new();
        let ui = self.ui;
        let total = self.captions.total;
        let current = self.captions.current;
        let width = f64::from(self.bounds.size.width)
            + if self.strip.open {
                thumbnails::WIDTH
            } else {
                0.
            };
        let text = |key| SharedString::new(self.tr.text(key));
        let panel = || {
            div()
                .absolute()
                .rounded(px(7.))
                .bg(rgb(self.surfaces.popup_bg))
                .border_1()
                .border_color(rgb(self.surfaces.popup_border))
                .text_size(px(12.))
                .shadow_md()
                .px(px(8.))
                .py(px(4.))
        };
        let hint = |page| {
            let pages = if current == page {
                self.captions.pages.clone()
            } else {
                self.tr.fmt_pages(page, total).into()
            };
            if let Some(title) = self.book.as_ref().and_then(|b| b.chapter(page)) {
                format!("{pages} · {title}").into()
            } else {
                pages
            }
        };
        if self.nav.scrubbing()
            && let Some(thumb) = self.nav.thumb()
        {
            items.push(
                panel()
                    .right(px(18.))
                    .max_w(px((width - 30.).max(0.) as f32))
                    .truncate()
                    .top(px(
                        (f64::from(HEIGHT) + thumb.top + thumb.height / 2. - 14.) as f32,
                    ))
                    .child(hint(current))
                    .into_any_element(),
            );
        }
        if total > 0 {
            items.push(
                div()
                    .absolute()
                    .bottom(px(16.))
                    .w_full()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .id("preview-page-pill")
                            .occlude()
                            .rounded(px(POPOVER_RADIUS))
                            .bg(rgb(self.surfaces.popup_bg))
                            .shadow_md()
                            .p(px(2.))
                            .child(self.button(
                                K::JumpToPage,
                                Some(self.captions.pill.clone()),
                                cx,
                            )),
                    )
                    .into_any_element(),
            );
        }
        let deferred_prompt = self.compile.deferred && total == 0 && self.builds.failure.is_none();
        if self.compile.pause.is_some() || deferred_prompt {
            let message = match self.compile.pause {
                Some(MemoryPause {
                    gib_tenths: Some(n),
                }) => format!("{} · {}.{} GiB", text(K::MemoryPaused), n / 10, n % 10).into(),
                Some(_) => text(K::MemoryPaused),
                None => text(K::CompileDeferred),
            };
            let stacked = total == 0 || width < 490.;
            let top = if total == 0 {
                (f64::from(HEIGHT) + self.nav.view.height * 0.45 - 30.).max(47.)
            } else {
                47.
            };
            let retry = format!("{} (Ctrl+Enter)", text(K::RetryCompile));
            items.push(
                div()
                    .absolute()
                    .top(px(top as f32))
                    .left(px(8.))
                    .right(px(8.))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .id("preview-compile-notice")
                            .occlude()
                            .flex()
                            .when(stacked, |d| d.flex_col())
                            .max_w_full()
                            .items_center()
                            .gap(px(6.))
                            .p(px(6.))
                            .rounded(px(POPOVER_RADIUS))
                            .bg(rgb(self.surfaces.popup_bg))
                            .border_1()
                            .border_color(rgb(self.surfaces.popup_border))
                            .text_size(px(12.))
                            .shadow_md()
                            .child(div().px(px(4.)).child(message))
                            .child(self.button(K::RetryCompile, Some(retry.into()), cx)),
                    )
                    .into_any_element(),
            );
        } else if let Some(failure) = &self.builds.failure {
            let state = if total == 0 {
                K::CompileFailed
            } else {
                K::LastSuccess
            };
            let mut banner = panel()
                .debug_selector(|| "preview-failure".into())
                .top(px(HEIGHT + 6.))
                .left(px(10.))
                .right(px(15.))
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .text_color(rgb(ui.diagnostic_error))
                        .child(text(state)),
                )
                .child(self.tr.fmt_errors(failure.count));
            if total == 0
                && let Some(message) = &failure.message
            {
                banner = banner.child(div().flex_1().min_w_0().truncate().child(message.clone()));
            }
            items.push(
                banner
                    .child(div().flex_1())
                    .child(self.button(K::ViewProblems, None, cx))
                    .occlude()
                    .into_any_element(),
            );
        } else if total == 0 {
            items.push(
                div()
                    .absolute()
                    .top(px((f64::from(HEIGHT) + self.nav.view.height * 0.48) as f32))
                    .w_full()
                    .flex()
                    .justify_center()
                    .text_color(rgb(ui.text_secondary))
                    .child(text(K::Typesetting))
                    .into_any_element(),
            );
        } else if self.images.stale || self.builds.wanted != self.active_build() {
            items.push(
                panel()
                    .top(px(HEIGHT + 8.))
                    .left(px(12.))
                    .child(text(K::LastSuccess))
                    .into_any_element(),
            );
        }
        if let Some(due) = self.compile.progress_at(&self.builds)
            && now >= due
        {
            let x = if self.nav.reduced {
                0.
            } else {
                (now % 1200) as f64 / 1200. * width * 0.75
            };
            items.push(
                div()
                    .absolute()
                    .top(px(HEIGHT))
                    .left(px(x as f32))
                    .w(px((width / 4.) as f32))
                    .h(px(2.))
                    .bg(rgb(ui.accent_brand))
                    .into_any_element(),
            );
        }
        let notice = self
            .notice
            .map(|(key, _)| key)
            .or_else(|| self.images.low.then_some(K::LowResolution));
        if let Some(key) = notice {
            items.push(
                panel()
                    .bottom(px(if total > 0 { 52. } else { 12. }))
                    .left(px(12.))
                    .max_w(px((width - 24.).max(0.) as f32))
                    .truncate()
                    .child(text(key))
                    .into_any_element(),
            );
        }
        if let Some(edit) = &self.bar.editing {
            let value = edit.input.read(cx).value();
            let message = match edit.field.parse(&value, total) {
                Some(PreviewCommand::Jump(pos)) => Some(hint(pos.page_1based)),
                None if edit.field == Field::Page => {
                    Some(format!("{} · 1–{total}", text(K::InvalidPage)).into())
                }
                None => Some(format!("{} · 1–6400%", text(K::InvalidRange)).into()),
                _ => None,
            };
            if let Some(message) = message {
                items.push(
                    panel()
                        .top(px(HEIGHT + 4.))
                        .left(px(16.))
                        .max_w(px((width - 32.).max(0.) as f32))
                        .truncate()
                        .child(message)
                        .into_any_element(),
                );
            }
        }
        items
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use typeditor_theme::contracts::Locale;

    #[test]
    fn zoom_menu_preserves_translations_and_dispatches_each_scale() {
        let options = zoom_presets(&I18nBundle::default()).collect::<Vec<_>>();
        assert_eq!(options.len(), 11);
        assert_eq!(
            options[0],
            ("实际大小 (100%)".into(), PreviewCommand::Zoom(1.))
        );
        assert_eq!(options[1], ("适合页宽".into(), PreviewCommand::FitWidth));
        assert_eq!(options[2], ("适合整页".into(), PreviewCommand::FitPage));
        for (option, percent) in options[3..]
            .iter()
            .zip([50, 75, 100, 125, 150, 200, 300, 400])
        {
            assert_eq!(option.0.as_ref(), format!("{percent}%"));
            assert_eq!(Some(option.1), Field::Zoom.parse(&percent.to_string(), 0));
        }
        let custom =
            I18nBundle::with_overrides(Locale::EnUs, r#"{"ResetZoom":"Actual Size"}"#).unwrap();
        let mut labels = zoom_presets(&custom).map(|(label, _)| label);
        assert_eq!(labels.next().unwrap().as_ref(), "Actual Size (100%)");
        assert_eq!(labels.next().unwrap().as_ref(), "Fit Width");
        assert_eq!(labels.next().unwrap().as_ref(), "Fit Page");
    }

    #[test]
    fn toolbar_reserves_digit_width_before_admitting_buttons() {
        let mut captions = Captions::default();
        let tr = I18nBundle::default();
        for (total, nav, thumbs, fits) in [
            (9, 316., 342., 394.),
            (22, 332., 358., 410.),
            (3000, 364., 390., 442.),
        ] {
            captions.update(1, total, 1., &tr);
            assert!(!captions.plan(nav - 0.5).navigation);
            assert!(captions.plan(nav).navigation);
            assert!(!captions.plan(thumbs - 0.5).thumbnails);
            assert!(captions.plan(thumbs).thumbnails);
            assert!(!captions.plan(fits - 0.5).fits);
            assert!(captions.plan(fits).fits);
        }
    }
    #[test]
    fn both_page_captions_follow_the_physical_page_even_at_fixed_zoom() {
        let mut captions = Captions::default();
        let tr = I18nBundle::default();
        captions.update(1, 3000, 1., &tr);
        captions.update(1428, 3000, 1., &tr);
        assert_eq!(captions.pages.as_ref(), "1428 / 3000");
        assert_eq!(captions.pill.as_ref(), "p. 1428 / 3000");
        assert_eq!(captions.zoom.as_ref(), "100%");
    }
}
