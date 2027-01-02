use super::*;
use TextKey as K;
use gpui::{
    AnyElement, Entity, KeyDownEvent, Keystroke, SharedString, Subscription, div, prelude::*, px,
    rgb,
};
use gpui_component::{
    Sizable,
    button::Button,
    input::{Input, InputEvent, InputState},
    kbd::Kbd,
    popover::Popover,
    tooltip::Tooltip,
};
use typeditor_theme::{
    contracts::{MotionKind, MotionTransition, PANE_PADDING_X, ROW_RADIUS, Rgb},
    tokens::{FOCUS_CLEARANCE, METRICS, field_border, focus_ring_shadow, icon_svg},
    ui::{
        BannerStyle, BannerTone, ControlSize, Elevation, TextSize, UiBanner, UiButton,
        UiPopoverFrame, UiToggle,
    },
};
/// Only persistent control states use toggle semantics.
fn toggle_state(
    key: K,
    zoom: navigation::ZoomMode,
    thumbnails: bool,
    dark_paper: bool,
) -> Option<bool> {
    match key {
        K::FitWidth => Some(zoom == navigation::ZoomMode::FitWidth),
        K::FitPage => Some(zoom == navigation::ZoomMode::FitPage),
        K::FollowCursor => Some(true),
        K::ResumeFollowing | K::ClickOnly => Some(false),
        K::Thumbnails => Some(thumbnails),
        K::DarkPaper => Some(dark_paper),
        _ => None,
    }
}

fn control_ink(key: K, page: u32, total: u32, ui: UiColorTokens) -> (bool, u32) {
    let disabled = key == K::PreviousPage && page <= 1 || key == K::NextPage && page >= total;
    (
        disabled,
        if disabled {
            ui.text_muted
        } else {
            ui.text_secondary
        },
    )
}

const HEIGHT: f32 = 40.;
const ZOOM_WIDTH: f32 = 52.;
static ZOOM_PRESETS: &[(&str, f64)] = &[
    ("50%", 0.5),
    ("75%", 0.75),
    ("100%", 1.),
    ("125%", 1.25),
    ("150%", 1.5),
    ("200%", 2.),
    ("300%", 3.),
    ("400%", 4.),
];

fn zoom_presets(
    tr: &dyn Translator,
) -> impl Iterator<Item = (SharedString, PreviewCommand)> + use<> {
    [
        (
            format!("{} (100%)", tr.text(K::ResetZoom)).into(),
            PreviewCommand::Zoom(1.),
        ),
        (
            SharedString::new(tr.text(K::FitWidth)),
            PreviewCommand::FitWidth,
        ),
        (
            SharedString::new(tr.text(K::FitPage)),
            PreviewCommand::FitPage,
        ),
    ]
    .into_iter()
    .chain(
        ZOOM_PRESETS
            .iter()
            .map(|&(label, scale)| (SharedString::new_static(label), PreviewCommand::Zoom(scale))),
    )
}

const JUMP_SHORTCUT: &str = if cfg!(target_os = "macos") {
    "cmd-g"
} else {
    "ctrl-g"
};
const RETRY_SHORTCUT: &str = if cfg!(target_os = "macos") {
    "cmd-enter"
} else {
    "ctrl-enter"
};

struct ControlSpec {
    selector: Option<&'static str>,
    hint: Option<K>,
    shortcut: Option<&'static str>,
}

impl ControlSpec {
    const DEFAULT: Self = Self {
        selector: None,
        hint: None,
        shortcut: None,
    };

    const fn entry(
        key: K,
        selector: Option<&'static str>,
        hint: Option<K>,
        shortcut: Option<&'static str>,
    ) -> (K, Self) {
        (
            key,
            Self {
                selector,
                hint,
                shortcut,
            },
        )
    }

    fn for_key(key: K) -> &'static Self {
        CONTROL_SPECS
            .iter()
            .find(|(entry, _)| *entry == key)
            .map_or(&Self::DEFAULT, |(_, spec)| spec)
    }
}

static CONTROL_SPECS: &[(K, ControlSpec)] = &[
    ControlSpec::entry(K::JumpToPage, None, None, Some(JUMP_SHORTCUT)),
    ControlSpec::entry(K::PreviousPage, None, None, Some("pageup")),
    ControlSpec::entry(K::NextPage, Some("preview-next"), None, Some("pagedown")),
    ControlSpec::entry(
        K::RetryCompile,
        Some("preview-retry"),
        None,
        Some(RETRY_SHORTCUT),
    ),
    ControlSpec::entry(K::ViewProblems, Some("preview-problems"), None, None),
    ControlSpec::entry(K::Zoom, Some("preview-zoom"), None, None),
    ControlSpec::entry(
        K::Export,
        Some("preview-export"),
        Some(K::TooltipExport),
        None,
    ),
    ControlSpec::entry(
        K::FollowCursor,
        Some("preview-sync"),
        Some(K::TooltipSync),
        None,
    ),
    ControlSpec::entry(K::ResumeFollowing, Some("preview-sync"), None, None),
    ControlSpec::entry(K::ClickOnly, Some("preview-sync"), None, None),
    ControlSpec::entry(
        K::DarkPaper,
        Some("preview-dark"),
        Some(K::TooltipDarkPaper),
        None,
    ),
    ControlSpec::entry(K::Thumbnails, Some("preview-thumbnails"), None, None),
    ControlSpec::entry(K::FitWidth, Some("preview-fit-width"), None, None),
    ControlSpec::entry(K::FitPage, Some("preview-fit-page"), None, None),
];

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
struct ZoomList {
    scroll: gpui::ScrollHandle,
    stops: Vec<FocusHandle>,
    focused: Option<usize>,
}

impl ZoomList {
    // Move only on focus entry, so a wheel gesture can still scroll past the
    // focused row. GPUI's scroll_to_item aligns the bare row with the mask.
    fn reveal(&mut self, window: &Window, clearance: Pixels) {
        let focused = self.stops.iter().position(|stop| stop.is_focused(window));
        if focused == self.focused {
            return;
        }
        self.focused = focused;
        let Some(row) = focused.and_then(|i| self.scroll.bounds_for_item(i)) else {
            return;
        };
        let view = self.scroll.bounds();
        let mut offset = self.scroll.offset();
        offset.y = offset.y.clamp(
            view.top() + clearance - row.top(),
            view.bottom() - clearance - row.bottom(),
        );
        self.scroll.set_offset(offset);
    }
}

#[derive(Default)]
pub(super) struct Toolbar {
    zoom_open: bool,
    zoom_list: ZoomList,
    editing: Option<Editing>,
    zoom: MotionTransition,
    zoom_origin: std::rc::Rc<std::cell::Cell<Option<gpui::Point<Pixels>>>>,
    jump: Hint,
    scrub: Hint,
}

impl Toolbar {
    pub(super) fn dismiss(&mut self) {
        self.zoom_open = false;
        self.editing = None;
    }

    pub(super) fn advance(&mut self, frame: MotionFrame) -> bool {
        self.zoom.sample(
            frame.now,
            frame.reduced,
            MotionKind::Popover,
            self.zoom_open,
        )
    }
}

/// Retain the final label and anchor until the exit finishes, independently
/// of the input entity or pointer capture that owned the live hint.
#[derive(Default)]
struct Hint {
    transition: MotionTransition,
    content: Option<(SharedString, f32)>,
}

impl Hint {
    fn sample(&mut self, frame: MotionFrame, content: Option<(SharedString, f32)>) -> bool {
        let active = self.transition.sample(
            frame.now,
            frame.reduced,
            MotionKind::Popover,
            content.is_some(),
        );
        if content.is_some() || !active {
            self.content = content;
        }
        active
    }

    fn draw(&self, panel: gpui::Div) -> Option<AnyElement> {
        let (message, top) = self.content.as_ref()?;
        Some(
            panel
                .opacity(self.transition.value())
                .top(px((HEIGHT + *top - self.transition.offset()).max(0.)))
                .child(message.clone())
                .into_any_element(),
        )
    }
}

/// Cache page labels for the toolbar and scrubber.
#[derive(Default)]
pub(super) struct Captions {
    current: u32,
    total: u32,
    percent: u32,
    pages: SharedString,
    page: SharedString,
    total_label: SharedString,
    zoom: SharedString,
}

// Keep page, zoom and the three primary actions available at every width.
struct ToolbarPlan {
    navigation: bool,
    thumbnails: bool,
    fits: bool,
    divider: bool,
}
impl Captions {
    fn page_width(&self) -> f32 {
        16. + (self.total.max(1).ilog10() + 1) as f32 * 8.
    }
    fn plan(&self, width: f64) -> ToolbarPlan {
        // Page slot, zoom, preset arrow, sync, dark paper, export, six
        // gaps and two fixed pane insets. Only optional controls use spare space.
        let base = f64::from(ZOOM_WIDTH)
            + 4. * 24.
            + 12.
            + 2. * f64::from(PANE_PADDING_X)
            + 2. * f64::from(self.page_width());
        let spare = width - base;
        // Reserve the strip toggle before the navigation shortcuts. Page
        // and zoom are still directly editable when those shortcuts fold.
        let thumbs = 26.;
        let nav = thumbs + 4. * 26.;
        let fits = nav + 2. * 26.;
        // One divider adds a pixel, two margins and one gap.
        let used = [fits, nav, thumbs]
            .into_iter()
            .find(|&budget| spare >= budget)
            .unwrap_or(0.);
        let extra = (spare - used).max(0.);
        ToolbarPlan {
            navigation: spare >= nav,
            thumbnails: spare >= thumbs,
            fits: spare >= fits,
            divider: extra >= 15.,
        }
    }

    pub fn update(&mut self, current: u32, total: u32, zoom: f64, tr: &dyn Translator) {
        if self.pages.is_empty() || self.current != current || self.total != total {
            self.current = current;
            self.total = total;
            self.pages = tr.fmt_pages(current, total).into();
            self.page = current.to_string().into();
            self.total_label = format!("/ {total}").into();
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
                            this.session.bar.editing = None;
                            this.command(cmd);
                            window.focus(&this.focus, cx);
                        }
                    }
                    InputEvent::Blur => this.session.bar.editing = None,
                    _ => {}
                }
                cx.notify();
            },
        );
        input.update(cx, |state, cx| {
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        self.session.bar.zoom_open = false;
        self.session.bar.editing = Some(Editing {
            field,
            input,
            _events: events,
        });
    }

    pub(super) fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = e.keystroke.key.as_str();
        if key == "escape" && (self.session.bar.zoom_open || self.session.bar.editing.is_some()) {
            self.session.bar.dismiss();
            window.focus(&self.focus, cx);
        } else if e.keystroke.modifiers.secondary(cx) && key == "g" {
            self.edit(Field::Page, window, cx);
        } else if self.session.bar.editing.is_none() {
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
        self.session.bar.zoom_open = false;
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

    fn control(
        &self,
        key: K,
        caption: Option<SharedString>,
        icon: Option<&'static str>,
        host: Rgb,
        cx: &Context<Self>,
    ) -> AnyElement {
        let ui = self.ui;
        let toggle = toggle_state(
            key,
            self.nav.zoom_mode,
            self.strip.open,
            self.paper == PaperColorMode::DarkPaper,
        );
        let spec = ControlSpec::for_key(key);
        let page = self.captions.current;
        let total = self.total_pages();
        let (disabled, tint) = control_ink(key, page, total, ui);
        let hint = spec.hint.unwrap_or(key);
        let tr = self.tr.clone();
        let label = SharedString::new(tr.text(key));
        let id = ("preview-control", key as usize);
        let size = if matches!(key, K::Zoom | K::JumpToPage) {
            ControlSize::Lg
        } else {
            ControlSize::Sm
        };
        let frame = if let Some(active) = toggle {
            UiToggle::new(id, self.mode, host, label.clone(), active)
                .size(size)
                .text_size(TextSize::Sm)
                .frame()
        } else {
            let button = UiButton::new(id, self.mode, host, label.clone())
                .size(size)
                .text_size(TextSize::Sm);
            if disabled {
                button.disabled(format!(
                    "{} · {}",
                    tr.text(K::Disabled),
                    tr.fmt_pages(page, total)
                ))
            } else {
                button
            }
            .frame()
        };
        frame
            .when_some(spec.selector, |d, selector| {
                d.debug_selector(move || selector.into())
            })
            .when(key == K::ViewProblems, |d| d.flex_shrink_0())
            .when(key == K::RetryCompile, |d| d.flex_none())
            .when(icon.is_some(), |d| {
                d.w(px(size.height())).px_0().flex_none()
            })
            .when(icon.is_none(), |d| d.px(px(5.)).tab_stop(false))
            .when(key == K::Zoom, |d| d.w_full().justify_end())
            .when(key == K::JumpToPage, |d| d.flex_none().w_full())
            .when(key != K::Zoom, |d| d.justify_center())
            .whitespace_nowrap()
            .when(!disabled, |d| {
                d.on_click(cx.listener(move |this, _, window, cx| this.action(key, window, cx)))
            })
            .tooltip(move |window, cx| {
                Tooltip::new(if disabled {
                    SharedString::from(format!("{} · {}", tr.text(hint), tr.fmt_pages(page, total)))
                } else {
                    SharedString::new(tr.text(hint))
                })
                .key_binding(spec.shortcut.map(|shortcut| {
                    Kbd::new(Keystroke::parse(shortcut).expect("invalid preview toolbar shortcut"))
                }))
                .build(window, cx)
            })
            .child(match icon {
                Some(icon) => icon_svg(icon, 14., tint).into_any_element(),
                None => caption.unwrap_or(label).into_any_element(),
            })
            .into_any_element()
    }

    fn field(&self, field: Field, cx: &Context<Self>) -> AnyElement {
        let width = match field {
            Field::Page => self.captions.page_width(),
            Field::Zoom => ZOOM_WIDTH,
        };
        let control = if let Some(edit) = &self.session.bar.editing
            && edit.field == field
        {
            Input::new(&edit.input)
                .small()
                .h(px(28.))
                .bordered(false)
                .focus_bordered(false)
                .rounded(px(ROW_RADIUS))
                .map(|input| field_border(input, self.mode, true))
                .aria_label(SharedString::new(self.tr.text(field.key())))
                .into_any_element()
        } else {
            let caption = match field {
                Field::Page => self.captions.page.clone(),
                Field::Zoom => self.captions.zoom.clone(),
            };
            self.control(field.key(), Some(caption), None, self.ui.bg_editor, cx)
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

    fn zoom_trigger(&self) -> Button {
        let open = self.session.bar.zoom_open;
        UiButton::new(
            "preview-zoom-trigger",
            self.mode,
            self.ui.bg_editor,
            SharedString::new(self.tr.text(K::Zoom)),
        )
        .size(ControlSize::Lg)
        .icon_only("chevron-down")
        .trigger()
        .debug_selector(|| "preview-zoom-trigger".into())
        .w(px(24.))
        .aria_expanded(open)
    }

    fn zoom_clearance(&self) -> Pixels {
        let halo = focus_ring_shadow(self.mode);
        (halo.blur_radius + halo.spread_radius)
            .ceil()
            .max(px(FOCUS_CLEARANCE))
    }

    fn zoom_menu(&mut self, window: &Window, cx: &Context<Self>) -> Popover {
        let open = self.session.bar.zoom_open;
        if open {
            let clearance = self.zoom_clearance();
            let list = &mut self.session.bar.zoom_list;
            if list.stops.is_empty() {
                list.stops = zoom_presets(self.tr.as_ref())
                    .map(|_| cx.focus_handle().tab_stop(true))
                    .collect();
            }
            list.reveal(window, clearance);
        } else {
            self.session.bar.zoom_list.focused = None;
        }
        Popover::new("preview-zoom-presets")
            .trigger(self.zoom_trigger())
            .open(open)
            .on_open_change(cx.listener(|this, open: &bool, _, cx| {
                this.session.bar.zoom_open = *open;
                if *open {
                    this.session.bar.editing = None;
                    this.session
                        .bar
                        .zoom_list
                        .scroll
                        .set_offset(Default::default());
                }
                cx.notify();
            }))
            .appearance(false)
            .when(open, |menu| {
                let origin = self.session.bar.zoom_origin.clone();
                menu.child(
                    div()
                        .relative()
                        .child(
                            gpui::canvas(
                                |_, _, _| (),
                                move |bounds, _, _, _| origin.set(Some(bounds.origin)),
                            )
                            .absolute()
                            .inset_0(),
                        )
                        .child(self.zoom_surface(cx)),
                )
            })
    }

    fn zoom_surface(&self, cx: &Context<Self>) -> gpui::Div {
        let ui = self.ui;
        let open = self.session.bar.zoom_open;
        let theme = Theme::new(self.mode);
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
                let row = if open {
                    let id = ("preview-zoom-option", i);
                    let host = theme.popup_bg();
                    let control = if i == 0 {
                        UiButton::new(id, self.mode, host, label.clone())
                            .text_size(TextSize::Sm)
                            .frame()
                    } else {
                        UiToggle::new(id, self.mode, host, label.clone(), selected)
                            .text_size(TextSize::Sm)
                            .frame()
                    };
                    control
                        .debug_selector(move || format!("preview-zoom-option-{i}"))
                        .track_focus(&self.session.bar.zoom_list.stops[i])
                        .aria_selected(selected)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.session.bar.zoom_open = false;
                            this.command(cmd);
                            window.focus(&this.focus, cx);
                            cx.notify();
                        }))
                } else {
                    // Exit rows retain their paint without button semantics or focus stops.
                    div()
                        .id(("preview-zoom-option", i))
                        .border(px(METRICS.focus_ring_width))
                        .border_color(gpui::transparent_black())
                };
                row.flex()
                    .flex_none()
                    .items_center()
                    .justify_start()
                    .gap(px(0.))
                    .w_full()
                    .h(px(25.))
                    .px(px(8.))
                    .rounded(px(ROW_RADIUS))
                    .text_color(rgb(ui.text_primary))
                    .when(i == 3, |d| d.mt(px(4.)))
                    .when(selected, |d| {
                        d.font_weight(gpui::FontWeight::SEMIBOLD)
                            .when(!open, |d| d.bg(rgb(theme.selected_bg())))
                    })
                    .child(label)
                    .when(selected, |d| {
                        d.child(div().flex_1()).child(
                            gpui::svg()
                                .path("icons/check.svg")
                                .size(px(14.))
                                .text_color(rgb(ui.accent_brand)),
                        )
                    })
            });
        UiPopoverFrame::new(self.mode, Elevation::Menu)
            .build()
            .debug_selector(|| "preview-zoom-surface".into())
            .relative()
            .top(px(-self.session.bar.zoom.offset()))
            .opacity(self.session.bar.zoom.value())
            .w(px(164.))
            .text_color(rgb(ui.text_primary))
            .text_size(px(12.))
            .child(
                div()
                    .id("preview-zoom-list")
                    .debug_selector(|| "preview-zoom-list".into())
                    .track_scroll(&self.session.bar.zoom_list.scroll)
                    .p(self.zoom_clearance())
                    .max_h((self.area.paper.size.height - px(16.)).max(px(50.)))
                    .when(open, |d| d.overflow_y_scroll())
                    .when(!open, |d| d.overflow_hidden())
                    .children(rows),
            )
    }

    pub(super) fn toolbar(
        &mut self,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let zoom_menu = self.zoom_menu(window, cx);
        let width = f64::from(self.area.body.size.width);
        let plan = self.captions.plan(width);
        let icon = |key, icon| self.control(key, None, Some(icon), self.ui.bg_editor, cx);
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
            .bg(rgb(self.ui.bg_editor))
            .debug_selector(|| "preview-toolbar".into())
            .px(px(PANE_PADDING_X))
            .gap(px(2.))
            .text_size(px(12.))
            .relative()
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .w_full()
                    .h(px(1.))
                    .bg(rgb(self.ui.border_subtle)),
            )
            .when(plan.thumbnails, |d| {
                d.child(icon(K::Thumbnails, "thumbnails"))
            })
            .when(plan.navigation, |d| {
                d.child(icon(K::PreviousPage, "page-prev"))
            })
            .child(self.field(Field::Page, cx))
            .when(plan.navigation, |d| d.child(icon(K::NextPage, "page-next")))
            .when(plan.divider, |d| d.child(separator(6.)))
            .when(plan.navigation, |d| d.child(icon(K::ZoomOut, "zoom-out")))
            .child(self.field(Field::Zoom, cx))
            .child(zoom_menu)
            .when(plan.navigation, |d| d.child(icon(K::ZoomIn, "zoom-in")));
        if plan.fits {
            bar = bar
                .child(icon(K::FitWidth, "fit-width"))
                .child(icon(K::FitPage, "fit-page"));
        }
        bar.child(div().flex_1())
            .child(icon(self.sync_key(), "sync-lock"))
            .child(icon(K::DarkPaper, "dark-paper"))
            .child(icon(K::Export, "export"))
    }

    pub(super) fn overlays(
        &mut self,
        now: u64,
        frame: MotionFrame,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let mut items = Vec::new();
        let total = self.captions.total;
        let current = self.captions.current;
        let width = f64::from(self.area.body.size.width);

        // Release the component popover and its focus immediately. Only a
        // non-interactive copy at its last window anchor fades out.
        let zoom_closing = !self.session.bar.zoom_open && self.session.bar.zoom.value() > 0.;
        let zoom_fade = zoom_closing
            .then(|| self.session.bar.zoom_origin.get())
            .flatten();
        if let Some(origin) = zoom_fade {
            items.push(
                gpui::deferred(
                    gpui::anchored()
                        .position(origin)
                        .child(self.zoom_surface(cx)),
                )
                .into_any_element(),
            );
        }
        let scrub = self
            .nav
            .thumb()
            .filter(|_| self.nav.scrubbing())
            .map(|thumb| {
                (
                    self.page_hint(current),
                    f32::from(self.area.paper.top() - self.area.body.top())
                        + thumb.top
                        + thumb.height / 2.
                        - 14.,
                )
            });
        self.session.redraw |= self.session.bar.scrub.sample(frame, scrub);
        if self.session.bar.scrub.content.is_some() {
            items.extend(
                self.session.bar.scrub.draw(
                    self.hint_panel()
                        .right(px(18.))
                        .max_w(px((width - 30.).max(0.) as f32))
                        .truncate(),
                ),
            );
        }

        if let Some(notice) = self
            .compile_notice_overlay(width, cx)
            .or_else(|| self.compile_failure_overlay(cx))
        {
            items.push(notice);
        } else if total == 0 {
            items.push(
                div()
                    .absolute()
                    .top(px((f64::from(HEIGHT) + self.nav.view.height * 0.48) as f32))
                    .w_full()
                    .flex()
                    .justify_center()
                    .text_color(rgb(self.ui.text_secondary))
                    .child(SharedString::new(self.tr.text(K::Typesetting)))
                    .into_any_element(),
            );
        }
        items.extend(self.progress_bar_overlay(now, width));

        let notice = self
            .session
            .notice
            .map(|(key, _)| key)
            .or_else(|| self.images.low().then_some(K::LowResolution));
        if let Some(key) = notice {
            items.push(
                self.hint_panel()
                    .bottom(px(12.))
                    .left(px(12.))
                    .max_w(px((width - 24.).max(0.) as f32))
                    .truncate()
                    .child(SharedString::new(self.tr.text(key)))
                    .into_any_element(),
            );
        }
        items.extend(self.jump_hint_overlay(frame, width, cx));
        items
    }

    fn hint_panel(&self) -> gpui::Div {
        UiPopoverFrame::new(self.mode, Elevation::Floating)
            .build()
            .absolute()
            .text_size(px(12.))
            .px(px(8.))
            .py(px(4.))
    }

    fn page_hint(&self, page: u32) -> SharedString {
        let pages = if self.captions.current == page {
            self.captions.pages.clone()
        } else {
            self.tr.fmt_pages(page, self.captions.total).into()
        };
        if let Some(title) = self.book.as_ref().and_then(|book| book.chapter(page)) {
            format!("{pages} · {title}").into()
        } else {
            pages
        }
    }

    fn compile_notice_overlay(&self, width: f64, cx: &Context<Self>) -> Option<AnyElement> {
        const INSET: f32 = 6.;
        const GAP: f32 = 6.;
        let total = self.captions.total;
        let deferred_prompt = self.compile.deferred && total == 0 && self.builds.failure.is_none();
        let text = |key| SharedString::new(self.tr.text(key));
        let (tone, message) = match self.compile.pause {
            Some(MemoryPause {
                gib_tenths: Some(n),
            }) => (
                BannerTone::Warning,
                format!("{} · {}.{} GiB", text(K::MemoryPaused), n / 10, n % 10).into(),
            ),
            Some(_) => (BannerTone::Warning, text(K::MemoryPaused)),
            None if deferred_prompt => (BannerTone::Info, text(K::CompileDeferred)),
            None => return None,
        };
        let stacked = total == 0 || width < 490.;
        let top = if total == 0 {
            (f64::from(HEIGHT) + self.nav.view.height * 0.45 - 30.).max(47.)
        } else {
            47.
        };
        let host = self.ui.bg_editor;
        let retry = self.control(
            K::RetryCompile,
            None,
            None,
            tone.colors(self.mode, host).1,
            cx,
        );
        // Center the retry row under the full banner, including its leading icon.
        let action = div().flex_none().child(retry).when(stacked, |d| {
            d.absolute()
                .left_0()
                .right_0()
                .bottom(px(INSET))
                .flex()
                .justify_center()
        });
        let message = div()
            .flex()
            .when(stacked, |d| d.flex_col())
            .items_center()
            .gap(px(GAP))
            .when(total > 0, |d| {
                d.child(
                    div()
                        .debug_selector(|| "preview-last-success".into())
                        .child(text(K::LastSuccess)),
                )
            })
            .child(div().px(px(4.)).child(message));
        Some(
            div()
                .absolute()
                .top(px(top as f32))
                .left(px(8.))
                .right(px(8.))
                .flex()
                .justify_center()
                .child(
                    UiBanner::new(self.mode, host, tone, BannerStyle::FloatingToast)
                        .action(action)
                        .build(message)
                        .id("preview-compile-notice")
                        .relative()
                        .occlude()
                        .max_w_full()
                        .gap(px(GAP))
                        .p(px(INSET))
                        .when(stacked, |d| {
                            d.pb(px(INSET + GAP + ControlSize::Sm.height()))
                        })
                        .text_size(px(12.)),
                )
                .into_any_element(),
        )
    }

    fn compile_failure_overlay(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if self.captions.total != 0 {
            return None;
        }
        let failure = self.builds.failure.as_ref()?;
        let slot = div()
            .flex_1()
            .min_w_0()
            .when_some(failure.message.clone(), |slot, full| {
                let label = gpui::StyledText::new(full.clone());
                let layout = label.layout().clone();
                slot.truncate()
                    .debug_selector(|| "preview-failure-message".into())
                    .child(
                        gpui::InteractiveText::new("failure-message", label).tooltip(
                            move |_, window, cx| {
                                (layout.text() != full.as_str())
                                    .then(|| Tooltip::new(full.clone()).build(window, cx))
                            },
                        ),
                    )
            });
        Some(
            UiBanner::new(
                self.mode,
                self.ui.bg_editor,
                BannerTone::Error,
                BannerStyle::FloatingToast,
            )
            .action(self.control(
                K::ViewProblems,
                None,
                None,
                BannerTone::Error.colors(self.mode, self.ui.bg_editor).1,
                cx,
            ))
            .build(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_none()
                            .text_color(rgb(self.ui.diagnostic_error))
                            .child(SharedString::new(self.tr.text(K::CompileFailed))),
                    )
                    .child(div().flex_none().child(self.tr.fmt_errors(failure.count)))
                    .child(slot),
            )
            .debug_selector(|| "preview-failure".into())
            .absolute()
            .top(px(HEIGHT + 6.))
            .left(px(10.))
            .right(px(15.))
            .px(px(8.))
            .py(px(4.))
            .gap(px(6.))
            .text_size(px(12.))
            .occlude()
            .into_any_element(),
        )
    }

    fn progress_bar_overlay(&self, now: u64, width: f64) -> Option<AnyElement> {
        if now < self.compile.progress_at(&self.builds)? {
            return None;
        }
        let x = if self.nav.reduced {
            0.
        } else {
            (now % 1200) as f64 / 1200. * width * 0.75
        };
        Some(
            div()
                .debug_selector(|| "preview-compile-progress".into())
                .absolute()
                .top(px(HEIGHT))
                .left(px(x as f32))
                .w(px((width / 4.) as f32))
                .h(px(2.))
                .bg(rgb(self.ui.accent_brand))
                .into_any_element(),
        )
    }

    fn jump_hint_overlay(
        &mut self,
        frame: MotionFrame,
        width: f64,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let total = self.captions.total;
        let jump = self.session.bar.editing.as_ref().and_then(|edit| {
            let value = edit.input.read(cx).value();
            let message = match edit.field.parse(&value, total) {
                Some(PreviewCommand::Jump(pos)) => Some(self.page_hint(pos.page_1based)),
                None if edit.field == Field::Page => {
                    Some(format!("{} · 1–{total}", self.tr.text(K::InvalidPage)).into())
                }
                None => Some(format!("{} · 1–6400%", self.tr.text(K::InvalidRange)).into()),
                _ => None,
            };
            message.map(|message| (message, 4.))
        });
        self.session.redraw |= self.session.bar.jump.sample(frame, jump);
        self.session.bar.jump.content.as_ref()?;
        self.session.bar.jump.draw(
            self.hint_panel()
                .debug_selector(|| "preview-page-hint".into())
                .left(px(16.))
                .max_w(px((width - 32.).max(0.) as f32))
                .truncate(),
        )
    }
}

#[cfg(all(test, debug_assertions))]
#[path = "../../../theme/tests/support/menu_focus.rs"]
mod menu_focus;

#[cfg(test)]
mod tests {
    use super::*;
    use typeditor_theme::contracts::Locale;

    #[cfg(debug_assertions)]
    #[test]
    fn zoom_presets_reveal_the_whole_focus_halo_on_tab() {
        use crate::canvas::tests::compile_status::{frame, pending};
        use gpui::size;
        use typeditor_theme::contracts::ThemeMode;

        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            for (height, scale) in [(480., 1.), (180., 1.), (480., 1.25), (180., 1.25)] {
                let (_app, mut v, canvas) = pending();
                v.simulate_scale_factor_change(scale);
                v.simulate_resize(size(px(640.), px(height)));
                v.update(|_, cx| {
                    canvas.update(cx, |view, cx| {
                        view.set_appearance(
                            &Theme::new(mode),
                            Arc::new(I18nBundle::default()),
                            true,
                        );
                        cx.notify();
                    });
                });
                frame(&mut v);
                let trigger = v.debug_bounds("preview-zoom-trigger").unwrap();
                v.simulate_click(trigger.center(), Default::default());
                frame(&mut v);
                let mask = v.debug_bounds("preview-zoom-list").unwrap();
                let count = zoom_presets(&I18nBundle::default()).count();
                let halo = focus_ring_shadow(mode);
                for (key, i) in (0..count)
                    .map(|i| ("tab", i))
                    .chain((0..count - 1).rev().map(|i| ("shift-tab", i)))
                {
                    v.simulate_keystrokes(key);
                    v.run_until_parked();
                    v.update(|window, cx| {
                        let list = &canvas.read(cx).session.bar.zoom_list;
                        assert!(
                            list.stops[i].is_focused(window),
                            "{mode:?} {height} {key} {i}"
                        );
                        let row = list.scroll.bounds_for_item(i).unwrap() + list.scroll.offset();
                        let outer = row.dilate(halo.blur_radius + halo.spread_radius);
                        assert!(
                            mask.contains(&outer.origin) && mask.contains(&outer.bottom_right()),
                            "{mode:?} {height} {scale} {key} {i} mask {mask:?} halo {outer:?}"
                        );
                        assert_eq!(window.scale_factor(), scale);
                        assert_eq!(window.viewport_size(), size(px(640.), px(height)));
                        assert!(outer.top() >= px(0.) && outer.bottom() <= px(height));
                        let painted = Bounds::from_corners(
                            window.pixel_snap_point(row.origin).scale(scale),
                            window.pixel_snap_point(row.bottom_right()).scale(scale),
                        );
                        // Fit Width is the initial selection. Its fill and
                        // keyboard stroke must survive focus and scrolling.
                        if i == 1 {
                            let fill = Theme::new(mode).selected_bg();
                            assert!(window.painted_quads().iter().any(|q| {
                                q.bounds == painted && q.background == rgb(fill).into()
                            }));
                        }
                        assert!(
                            window.painted_quads().iter().any(|q| {
                                q.bounds == painted
                                    && q.border_color == rgb(mode.surfaces().focus).into()
                            }),
                            "missing focus border {mode:?} {height} {key} {i}"
                        );
                    });
                }
            }
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn zoom_trigger_paints_keyboard_focus() {
        use crate::canvas::tests::compile_status::pending;
        use typeditor_theme::contracts::ThemeMode;
        let (_app, mut v, canvas) = pending();
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            v.update(|_, cx| {
                canvas.update(cx, |view, cx| {
                    view.set_appearance(&Theme::new(mode), Arc::new(I18nBundle::default()), true);
                    cx.notify();
                })
            });
            for scale in [1., 1.25] {
                v.simulate_scale_factor_change(scale);
                v.run_until_parked();
                menu_focus::assert_trigger(&mut v, "preview-zoom-trigger", mode, |cx| {
                    canvas.read(cx).zoom_trigger()
                });
            }
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn zoom_controls_activate_presets_and_return_focus_to_the_canvas() {
        use crate::canvas::tests::compile_status::{frame, pending};
        use gpui::KeyUpEvent;
        use navigation::ZoomMode;

        let (app, mut visual, canvas) = pending();
        visual.update(|_, cx| {
            canvas.update(cx, |view, cx| {
                view.set_appearance(
                    &Theme::new(view.mode),
                    Arc::new(I18nBundle::default()),
                    true,
                );
                cx.notify();
            });
        });
        frame(&mut visual);
        // Start with a non-100% preset so resetting also changes the scale.
        let selectors = [
            "preview-zoom-option-0",
            "preview-zoom-option-1",
            "preview-zoom-option-2",
            "preview-zoom-option-3",
            "preview-zoom-option-4",
            "preview-zoom-option-5",
            "preview-zoom-option-6",
            "preview-zoom-option-7",
            "preview-zoom-option-8",
            "preview-zoom-option-9",
            "preview-zoom-option-10",
        ];
        let mut choices = zoom_presets(&I18nBundle::default()).collect::<Vec<_>>();
        choices.rotate_left(1);
        for (i, (_, command)) in (1..selectors.len()).chain([0]).zip(choices) {
            let trigger = visual.debug_bounds("preview-zoom-trigger").unwrap();
            visual.simulate_click(trigger.center(), Default::default());
            frame(&mut visual);
            let option = visual.debug_bounds(selectors[i]).unwrap();
            assert_eq!(option.size.height, px(25.));
            if command == PreviewCommand::FitPage {
                visual.simulate_keystrokes("tab tab tab");
                visual.update(|window, cx| {
                    assert!(canvas.read(cx).session.bar.zoom_list.stops[i].is_focused(window));
                });
                visual.simulate_keystrokes("enter");
                visual.simulate_event(KeyUpEvent {
                    keystroke: Keystroke::parse("enter").unwrap(),
                });
            } else {
                visual.simulate_click(option.center(), Default::default());
            }
            frame(&mut visual);
            visual.update(|window, cx| {
                let view = canvas.read(cx);
                assert!(!view.session.bar.zoom_open);
                assert!(view.focus.is_focused(window));
                match command {
                    PreviewCommand::FitWidth => assert!(view.nav.zoom_mode == ZoomMode::FitWidth),
                    PreviewCommand::FitPage => assert!(view.nav.zoom_mode == ZoomMode::FitPage),
                    PreviewCommand::Zoom(scale) => {
                        assert!(view.nav.zoom_mode == ZoomMode::Fixed);
                        assert_eq!(view.nav.view.zoom, scale);
                    }
                    _ => panic!("unexpected zoom preset"),
                }
            });
        }
        app.quit();
    }

    #[test]
    fn motion_zoom_and_page_hint_keep_inert_exit_content_and_go_idle() {
        use crate::canvas::tests::compile_status::{frame, pending};
        use std::time::Duration;
        let (mut app, mut visual, canvas) = pending();
        canvas.update(&mut app, |view, cx| view.set_compile_deferred(true, cx));
        visual.run_until_parked();
        frame(&mut visual);
        for zoom in [true, false] {
            for open in [true, false] {
                visual.update(|window, cx| {
                    canvas.update(cx, |view, cx| {
                        if !open {
                            view.session.bar.dismiss();
                            window.focus(&view.focus, cx);
                        } else if zoom {
                            view.session.bar.zoom_open = true;
                        } else {
                            view.edit(Field::Page, window, cx);
                        }
                        cx.notify();
                    })
                });
                visual.run_until_parked();
                app.executor().advance_clock(Duration::from_millis(16));
                assert!(frame(&mut visual) > 0);
                app.read(|cx| {
                    let bar = &canvas.read(cx).session.bar;
                    let motion = if zoom {
                        &bar.zoom
                    } else {
                        &bar.jump.transition
                    };
                    assert!(motion.value() > 0. && motion.value() < 1.);
                    assert!(motion.offset() > 0. && motion.offset() < 4.);
                    if zoom {
                        assert!(bar.zoom_origin.get().is_some());
                    } else {
                        assert!(bar.jump.content.is_some());
                    }
                });
                #[cfg(debug_assertions)]
                {
                    let surface = if zoom {
                        "preview-zoom-surface"
                    } else {
                        "preview-page-hint"
                    };
                    let actual = visual.debug_bounds(surface).unwrap().top();
                    app.read(|cx| {
                        let view = canvas.read(cx);
                        let bar = &view.session.bar;
                        let expected = if zoom {
                            bar.zoom_origin.get().unwrap().y - px(bar.zoom.offset())
                        } else {
                            view.area.body.top() + px(4. - bar.jump.transition.offset())
                        };
                        assert!(
                            (actual - expected).abs() <= px(1.),
                            "{surface} open={open} {actual:?} vs {expected:?}"
                        );
                    });
                    if zoom {
                        let reset = visual.debug_bounds("preview-zoom-option-0");
                        assert_eq!(reset.is_some(), open);
                        if !open {
                            let surface = visual.debug_bounds(surface).unwrap();
                            let first_row = surface.origin + gpui::point(px(16.), px(16.));
                            visual.simulate_click(first_row, Default::default());
                            visual.simulate_keystrokes("tab");
                            visual.update(|window, cx| {
                                let view = canvas.read(cx);
                                assert!(view.nav.zoom_mode == navigation::ZoomMode::FitWidth);
                                assert!(
                                    view.session
                                        .bar
                                        .zoom_list
                                        .stops
                                        .iter()
                                        .all(|stop| !stop.is_focused(window))
                                );
                            });
                        }
                    }
                }
                // Emulate a stalled foreground frame. Wall time wins over
                // the 32 ms integration clamp.
                app.executor().advance_clock(Duration::from_millis(185));
                frame(&mut visual);
                app.read(|cx| {
                    let bar = &canvas.read(cx).session.bar;
                    assert_eq!(
                        if zoom {
                            bar.zoom.value()
                        } else {
                            bar.jump.transition.value()
                        },
                        f32::from(open)
                    );
                    assert_eq!(bar.jump.content.is_some(), !zoom && open);
                });
                assert_eq!(frame(&mut visual), 0);
            }
        }
        canvas.update(&mut app, |view, cx| {
            cx.set_reduce_motion(true);
            view.session.bar.zoom_open = true;
            cx.notify();
        });
        visual.run_until_parked();
        app.read(|cx| assert_eq!(canvas.read(cx).session.bar.zoom.value(), 1.));
        frame(&mut visual);
        assert_eq!(frame(&mut visual), 0);
        canvas.update(&mut app, |view, cx| {
            view.session.bar.dismiss();
            cx.notify();
        });
        visual.run_until_parked();
        app.read(|cx| assert_eq!(canvas.read(cx).session.bar.zoom.value(), 0.));
        assert_eq!(frame(&mut visual), 0);
    }

    #[test]
    fn semantic_toolbar_roles() {
        use navigation::ZoomMode;
        use typeditor_theme::contracts::ThemeMode;
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let ui = *Theme::new(mode).ui();
            for key in [K::Export, K::RetryCompile, K::ZoomIn] {
                assert_eq!(toggle_state(key, ZoomMode::FitWidth, true, true), None);
                assert_eq!(control_ink(key, 1, 1, ui), (false, ui.text_secondary));
            }
            for key in [K::NextPage, K::PreviousPage] {
                assert_eq!(control_ink(key, 1, 1, ui), (true, ui.text_muted));
                assert_eq!(control_ink(key, 2, 3, ui), (false, ui.text_secondary));
            }
            for key in [K::FollowCursor, K::FitWidth, K::Thumbnails, K::DarkPaper] {
                assert_eq!(
                    toggle_state(key, ZoomMode::FitWidth, true, true),
                    Some(true)
                );
                assert_eq!(control_ink(key, 1, 1, ui), (false, ui.text_secondary));
            }
            for key in [
                K::ResumeFollowing,
                K::ClickOnly,
                K::FitPage,
                K::Thumbnails,
                K::DarkPaper,
            ] {
                assert_eq!(
                    toggle_state(key, ZoomMode::FitWidth, false, false),
                    Some(false)
                );
            }
        }
    }

    #[test]
    fn control_metadata_preserves_tooltip_hints_and_fallback() {
        for (key, hint) in [
            (K::Export, K::TooltipExport),
            (K::FollowCursor, K::TooltipSync),
            (K::DarkPaper, K::TooltipDarkPaper),
        ] {
            assert_eq!(ControlSpec::for_key(key).hint, Some(hint));
        }
        for key in [K::ClickOnly, K::ResumeFollowing] {
            let spec = ControlSpec::for_key(key);
            assert_eq!(spec.hint, None);
            assert_eq!(
                spec.selector,
                ControlSpec::for_key(K::FollowCursor).selector
            );
        }
        let fallback = ControlSpec::for_key(K::ZoomIn);
        assert_eq!(fallback.selector, None);
        assert_eq!(fallback.hint, None);
        assert_eq!(fallback.shortcut, None);
    }

    #[test]
    fn control_shortcuts_use_the_platform_modifier() {
        for (key, keystroke) in [(K::JumpToPage, "g"), (K::RetryCompile, "enter")] {
            let binding = Keystroke::parse(ControlSpec::for_key(key).shortcut.unwrap()).unwrap();
            assert_eq!(binding.key, keystroke);
            assert_eq!(binding.modifiers.platform, cfg!(target_os = "macos"));
            assert_eq!(binding.modifiers.control, !cfg!(target_os = "macos"));
            assert!(!binding.modifiers.shift && !binding.modifiers.alt);
        }
        assert_eq!(
            ControlSpec::for_key(K::PreviousPage).shortcut,
            Some("pageup")
        );
        assert_eq!(ControlSpec::for_key(K::NextPage).shortcut, Some("pagedown"));
        assert_eq!(ControlSpec::for_key(K::Export).shortcut, None);
    }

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

        let custom = I18nBundle::with_overrides(
            Locale::ZhCn,
            r#"{"FitWidth":"页面宽度","FitPage":"整个页面"}"#,
        )
        .unwrap();
        let mut labels = zoom_presets(&custom).skip(1).map(|(label, _)| label);
        assert_eq!(labels.next().unwrap().as_ref(), "页面宽度");
        assert_eq!(labels.next().unwrap().as_ref(), "整个页面");

        let custom = I18nBundle::with_overrides(
            Locale::ZhCn,
            r#"{"ResetZoom":"重置缩放","FitWidth":"适合宽度","FitPage":"整页"}"#,
        )
        .unwrap();
        let mut labels = zoom_presets(&custom).map(|(label, _)| label);
        assert_eq!(labels.next().unwrap().as_ref(), "重置缩放 (100%)");
        assert_eq!(labels.next().unwrap().as_ref(), "适合宽度");
        assert_eq!(labels.next().unwrap().as_ref(), "整页");
    }

    #[test]
    fn toolbar_reserves_digit_width_before_admitting_buttons() {
        let mut captions = Captions::default();
        let tr = I18nBundle::default();
        for (total, thumbs, nav, fits) in [
            (9, 250., 354., 406.),
            (22, 266., 370., 422.),
            (3000, 298., 402., 454.),
        ] {
            captions.update(1, total, 1., &tr);
            for width in [320., 352., 400.] {
                assert!(captions.plan(width).thumbnails);
            }
            assert!(!captions.plan(nav - 0.5).navigation);
            assert!(captions.plan(nav).navigation);
            assert!(!captions.plan(thumbs - 0.5).thumbnails);
            assert!(captions.plan(thumbs).thumbnails);
            assert!(!captions.plan(fits - 0.5).fits);
            assert!(captions.plan(fits).fits);
        }
    }
    #[test]
    fn toolbar_and_scrubber_follow_the_physical_page_even_at_fixed_zoom() {
        let mut captions = Captions::default();
        let tr = I18nBundle::default();
        captions.update(1, 3000, 1., &tr);
        captions.update(1428, 3000, 1., &tr);
        assert_eq!(captions.pages.as_ref(), "1428 / 3000");
        assert_eq!(captions.page.as_ref(), "1428");
        assert_eq!(captions.total_label.as_ref(), "/ 3000");
        assert_eq!(captions.zoom.as_ref(), "100%");
    }
}
