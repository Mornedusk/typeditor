use super::*;
use TextKey as K;
use gpui::{
    AnyElement, Entity, FontWeight, KeyDownEvent, Keystroke, Role, SharedString, Subscription, div,
    prelude::*, px, rgb,
};
use gpui_component::{
    FocusableExt, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
    kbd::Kbd,
    popover::Popover,
    tooltip::Tooltip,
};
use smallvec::SmallVec;
use typeditor_theme::{
    contracts::{MotionKind, MotionTransition, PANE_PADDING_X, ROW_RADIUS},
    tokens::{
        FOCUS_CLEARANCE, IconHint, METRICS, SEGMENT_TRACK_PADDING, field_border, focus_ring_shadow,
        keyboard_focus, popup_frame, toggle_frame,
    },
};
/// One-shot actions never acquire a pressed shape or toggle semantics.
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
const BANNER_STROKE: f32 = 1.;
const BANNER_GAP: f32 = FOCUS_CLEARANCE;
const BANNER_BUTTON: f32 = 26.;
const BANNER_ICON: f32 = 14.;
const BANNER_TEXT: f32 = 12.;
const BANNER_INSET: f32 = FOCUS_CLEARANCE + BANNER_STROKE;
const BANNER_HEIGHT: f32 = BANNER_BUTTON + 2. * BANNER_INSET;
const DIFF_LAYOUT_TRACK_INSET: f32 = SEGMENT_TRACK_PADDING + BANNER_STROKE;
const DIFF_LAYOUT_TRACK_HEIGHT: f32 = BANNER_BUTTON + 2. * DIFF_LAYOUT_TRACK_INSET;
const DIFF_LAYOUT_SEGMENT_INSET: f32 = BANNER_GAP + METRICS.focus_ring_width;
const BANNER_INLINE_LAYOUT_HEIGHT: f32 = DIFF_LAYOUT_TRACK_HEIGHT + 2. * BANNER_INSET;
const BANNER_STACKED_HEIGHT: f32 = BANNER_HEIGHT + BANNER_GAP + DIFF_LAYOUT_TRACK_HEIGHT;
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

struct BannerWidths {
    labels: SmallVec<[SharedString; 6]>,
    font: gpui::Font,
    scale: f32,
    widths: BannerLabelWidths,
}

#[derive(Clone, Copy)]
struct BannerLabelWidths {
    actions_and_badges: Pixels,
    layout: [Pixels; 2],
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
    banner_widths: Option<BannerWidths>,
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

    fn banner_label_width(
        &mut self,
        banner: &DiffOverlayBanner,
        layout_labels: Option<&[SharedString; 2]>,
        window: &Window,
    ) -> BannerLabelWidths {
        let base_labels = [
            &banner.added_label,
            &banner.deleted_label,
            &banner.export_pdf_label,
            &banner.exit_label,
        ];
        let labels = base_labels
            .into_iter()
            .chain(layout_labels.into_iter().flatten());
        let style = window.text_style();
        let font = style.font();
        let scale = window.scale_factor();
        if let Some(cached) = &self.banner_widths
            && cached.labels.iter().eq(labels.clone())
            && cached.font == font
            && cached.scale == scale
        {
            return cached.widths;
        }
        let measure = |label: &SharedString, run: &gpui::TextRun| {
            window
                .text_system()
                .shape_line(
                    label.clone(),
                    px(BANNER_TEXT),
                    std::slice::from_ref(run),
                    None,
                )
                .width
                .ceil()
        };
        let widths = BannerLabelWidths {
            actions_and_badges: base_labels
                .into_iter()
                .map(|label| measure(label, &style.to_run(label.len())))
                .sum(),
            layout: layout_labels.map_or([px(0.); 2], |labels| {
                std::array::from_fn(|index| {
                    let label = &labels[index];
                    let mut run = style.to_run(label.len());
                    run.font.weight = FontWeight::NORMAL;
                    let normal = measure(label, &run);
                    run.font.weight = FontWeight::SEMIBOLD;
                    normal.max(measure(label, &run))
                })
            }),
        };
        self.banner_widths = Some(BannerWidths {
            labels: labels.cloned().collect(),
            font,
            scale,
            widths,
        });
        widths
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

    fn draw(&self, panel: gpui::Div, dock_height: f32) -> Option<AnyElement> {
        let (message, top) = self.content.as_ref()?;
        let body_top = HEIGHT + dock_height;
        let min_top = if dock_height > 0. {
            body_top + BANNER_GAP
        } else {
            0.
        };
        Some(
            panel
                .opacity(self.transition.value())
                .top(px((body_top + *top - self.transition.offset()).max(min_top)))
                .child(message.clone())
                .into_any_element(),
        )
    }
}

/// Cache page or comparison row labels for the toolbar and scrubber.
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
        if key == K::Thumbnails && self.visual_diff_active() {
            return;
        }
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
        let hover = if matches!(key, K::RetryCompile | K::ViewProblems) {
            ui.bg_editor
        } else {
            ui.bg_elevated
        };
        let page = self.captions.current;
        let total = self.total_pages();
        let (disabled, tint) = control_ink(key, page, total, ui);
        let hint = spec.hint.unwrap_or(key);
        let tr = self.tr.clone();
        let label = SharedString::new(tr.text(key));
        div()
            .id(("preview-control", key as usize))
            .when_some(spec.selector, |d, selector| {
                d.debug_selector(move || selector.into())
            })
            .when(key == K::ViewProblems, |d| d.flex_shrink_0())
            .when(key == K::RetryCompile, |d| d.flex_none())
            .role(Role::Button)
            .aria_label(label.clone())
            .h(px(24.))
            .rounded(px(ROW_RADIUS))
            .when(icon.is_some(), |d| d.w(px(24.)).flex_none())
            .when(icon.is_none(), |d| d.px(px(5.)))
            .when(matches!(key, K::Zoom | K::JumpToPage), |d| d.h(px(28.)))
            .when(key == K::Zoom, |d| d.w_full().justify_end())
            .when(key == K::JumpToPage, |d| d.flex_none().w_full())
            .flex()
            .items_center()
            .when(key != K::Zoom, |d| d.justify_center())
            .whitespace_nowrap()
            .text_color(rgb(if disabled {
                ui.text_muted
            } else {
                ui.text_primary
            }))
            .when(disabled, |d| {
                d.cursor_default().aria_description(format!(
                    "{} · {}",
                    tr.text(K::Disabled),
                    tr.fmt_pages(page, total)
                ))
            })
            .when(!disabled, |d| {
                let d = if let Some(active) = toggle {
                    toggle_frame(d, self.mode, ui.bg_editor, active)
                } else {
                    keyboard_focus(d, self.mode).hover(move |d| d.bg(rgb(hover)))
                };
                d.cursor_pointer()
                    .when(icon.is_some(), |d| d.tab_index(0))
                    .on_click(cx.listener(move |this, _, window, cx| this.action(key, window, cx)))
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
                Some(path) => gpui::svg()
                    .path(path)
                    .size(px(14.))
                    .text_color(rgb(tint))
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
            self.control(field.key(), Some(caption), None, cx)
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
        let ui = self.ui;
        let open = self.session.bar.zoom_open;
        let label = SharedString::new(self.tr.text(K::Zoom));
        Button::new("preview-zoom-trigger")
            .debug_selector(|| "preview-zoom-trigger".into())
            .ghost()
            .focus_ring(false)
            .map(|button| keyboard_focus(button, self.mode))
            .small()
            .compact()
            .w(px(24.))
            .h(px(28.))
            .rounded(px(ROW_RADIUS))
            .text_color(rgb(ui.text_secondary))
            .icon(
                gpui_component::Icon::default()
                    .path("icons/chevron-down.svg")
                    .size(px(16.)),
            )
            .aria_expanded(open)
            .accessibility_label(label.clone())
            .tooltip(label)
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
                    .flex()
                    .flex_none()
                    .items_center()
                    .w_full()
                    .h(px(25.))
                    .px(px(8.))
                    .rounded(px(ROW_RADIUS))
                    .map(|row| keyboard_focus(row, self.mode))
                    .when(i == 3, |d| d.mt(px(4.)))
                    .when(selected, |d| {
                        d.bg(rgb(Theme::new(self.mode).selected_bg()))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(ui.text_primary))
                    })
                    .when(open, |d| {
                        d.role(Role::Button)
                            .track_focus(&self.session.bar.zoom_list.stops[i])
                            .aria_label(label.clone())
                            .cursor_pointer()
                            .aria_selected(selected)
                            .when(!selected, |d| d.hover(move |s| s.bg(rgb(ui.bg_editor))))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.session.bar.zoom_open = false;
                                this.command(cmd);
                                window.focus(&this.focus, cx);
                                cx.notify();
                            }))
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
        popup_frame(self.mode)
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
        let icon = |key, path| self.control(key, None, Some(path), cx);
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
            .when(plan.thumbnails && !self.visual_diff_active(), |d| {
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
            .child(zoom_menu)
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

    pub(super) fn overlays(
        &mut self,
        now: u64,
        frame: MotionFrame,
        window: &Window,
        cx: &Context<Self>,
    ) -> (Option<gpui::Div>, SmallVec<[AnyElement; 4]>) {
        let mut items = SmallVec::new();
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
        let (dock, dock_height) = if let Some(overlay) = &self.overlay {
            let layout_labels = self.visual_diff_active().then(|| {
                [K::DiffLayoutInPlace, K::DiffLayoutSideBySide]
                    .map(|key| SharedString::new(self.tr.text(key)))
            });
            let labels = self.session.bar.banner_label_width(
                &overlay.banner,
                layout_labels.as_ref(),
                window,
            );
            let hidden = self.session.bar.zoom_open || zoom_closing;
            let (element, height) =
                self.overlay_banner(&overlay.banner, layout_labels, labels, hidden, cx);
            (Some(element), height)
        } else {
            self.session.bar.banner_widths = None;
            (None, 0.)
        };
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
                    dock_height,
                ),
            );
        }

        if !self.is_overlay_active() {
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
        }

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
        items.extend(self.jump_hint_overlay(frame, width, dock_height, cx));
        (dock, items)
    }

    fn overlay_banner(
        &self,
        banner: &DiffOverlayBanner,
        layout_labels: Option<[SharedString; 2]>,
        label_widths: BannerLabelWidths,
        hidden: bool,
        cx: &Context<Self>,
    ) -> (gpui::Div, f32) {
        let available = self.area.body.size.width - px(2. * PANE_PADDING_X);
        let button_chrome = BANNER_ICON + BANNER_GAP + 2. * (BANNER_GAP + BANNER_STROKE);
        let badge_chrome = 2. * BANNER_GAP;
        // Leave at least two icon slots' worth of title alongside the labels.
        let fixed_width = 2. * (button_chrome + badge_chrome + BANNER_ICON)
            + 4. * BANNER_GAP
            + if banner.compiling {
                BANNER_ICON + BANNER_GAP
            } else {
                0.
            };
        let layout_width = if layout_labels.is_some() {
            // The switch adds a gap between segments and another in the banner row.
            label_widths.layout.into_iter().sum::<Pixels>()
                + px(4. * DIFF_LAYOUT_SEGMENT_INSET
                    + 2. * DIFF_LAYOUT_TRACK_INSET
                    + 2. * BANNER_GAP)
        } else {
            px(0.)
        };
        let show_labels =
            available >= px(fixed_width) + label_widths.actions_and_badges + layout_width;
        let stack_layout = layout_labels.is_some() && !show_labels;
        let height = match (layout_labels.is_some(), stack_layout) {
            (_, true) => BANNER_STACKED_HEIGHT,
            (true, false) => BANNER_INLINE_LAYOUT_HEIGHT,
            (false, false) => BANNER_HEIGHT,
        };
        let dock = div().flex_none().w_full().h(px(height));
        // Keep the paper viewport fixed while the zoom menu owns focus.
        if hidden {
            return (dock.bg(rgb(self.ui.bg_editor)), height);
        }
        let mut layout =
            layout_labels.map(|labels| self.diff_layout_toggle(labels, label_widths.layout, cx));
        let inline_layout = if stack_layout { None } else { layout.take() };
        let content_height = if inline_layout.is_some() {
            DIFF_LAYOUT_TRACK_HEIGHT
        } else {
            BANNER_BUTTON
        };

        let badge = |id: &'static str, label: &SharedString, fill| {
            div()
                .debug_selector(move || id.into())
                .min_w_0()
                .truncate()
                .rounded(px(ROW_RADIUS))
                .px(px(BANNER_GAP))
                .bg(rgb(fill))
                .child(label.clone())
        };
        let hover = Theme::new(self.mode).hover_surface(self.ui.bg_sidebar);
        let action = |id: &'static str, icon: &'static str, label: &SharedString| {
            let button = keyboard_focus(div().id(id), self.mode)
                .debug_selector(move || id.into())
                .tab_index(0)
                .cursor_pointer()
                .h(px(BANNER_BUTTON))
                .min_w_0()
                .rounded(px(ROW_RADIUS))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(BANNER_GAP))
                .hover(move |d| d.bg(rgb(hover)))
                .child(
                    gpui::svg()
                        .path(icon)
                        .size(px(BANNER_ICON))
                        .flex_none()
                        .text_color(rgb(self.ui.text_primary)),
                );
            if show_labels {
                button
                    .role(Role::Button)
                    .aria_label(label.clone())
                    .px(px(BANNER_GAP))
                    .child(div().min_w_0().truncate().child(label.clone()))
            } else {
                button
                    .w(px(BANNER_BUTTON))
                    .flex_none()
                    .icon_hint(label.clone())
            }
        };
        let content = div()
            .flex()
            .items_center()
            .h(px(content_height))
            .flex_none()
            .gap(px(BANNER_GAP))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(BANNER_GAP))
                    .overflow_hidden()
                    .when(banner.compiling, |d| {
                        d.child(
                            gpui::svg()
                                .path("icons/clock.svg")
                                .size(px(BANNER_ICON))
                                .flex_none()
                                .text_color(rgb(self.ui.text_secondary)),
                        )
                    })
                    .child(
                        div()
                            .debug_selector(|| "preview-overlay-title".into())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(banner.title.clone()),
                    )
                    .child(badge(
                        "preview-overlay-added",
                        &banner.added_label,
                        self.surfaces.diff_inserted,
                    ))
                    .child(badge(
                        "preview-overlay-deleted",
                        &banner.deleted_label,
                        self.surfaces.diff_deleted,
                    )),
            )
            .children(inline_layout)
            .child(
                action(
                    "preview-overlay-export",
                    "icons/export.svg",
                    &banner.export_pdf_label,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.is_overlay_active() {
                        cx.emit(CanvasEvent::ExportOverlayPdf);
                    }
                })),
            )
            .child(
                action(
                    "preview-overlay-exit",
                    "icons/close.svg",
                    &banner.exit_label,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus, cx);
                    this.exit_overlay(cx);
                })),
            );
        let element = dock
            .debug_selector(|| "preview-overlay-banner".into())
            .bg(rgb(self.ui.bg_sidebar))
            .border_b_1()
            .border_color(rgb(self.ui.border_subtle))
            .px(px(PANE_PADDING_X))
            .py(px(FOCUS_CLEARANCE))
            .flex()
            .flex_col()
            .gap(px(BANNER_GAP))
            .text_size(px(BANNER_TEXT))
            .text_color(rgb(self.ui.text_primary))
            .block_mouse_except_scroll()
            .child(content)
            .children(layout);
        (element, height)
    }

    fn diff_layout_toggle(
        &self,
        labels: [SharedString; 2],
        label_widths: [Pixels; 2],
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let options = [
            (DiffLayoutMode::InPlace, "preview-diff-in-place"),
            (DiffLayoutMode::SideBySide, "preview-diff-side-by-side"),
        ];
        div()
            .id("preview-diff-layout")
            .debug_selector(|| "preview-diff-layout".into())
            .role(Role::RadioGroup)
            .aria_label(SharedString::new(self.tr.text(K::PreviewDiff)))
            .flex()
            .flex_none()
            .self_start()
            .h(px(DIFF_LAYOUT_TRACK_HEIGHT))
            .gap(px(BANNER_GAP))
            .p(px(SEGMENT_TRACK_PADDING))
            .rounded(px(ROW_RADIUS + SEGMENT_TRACK_PADDING))
            .border_1()
            .border_color(rgb(self.surfaces.control_border))
            .bg(rgb(self.ui.bg_editor))
            .children(options.into_iter().zip(labels).zip(label_widths).map(
                |(((mode, id), label), width)| {
                    let active = self.diff_layout_mode() == mode;
                    toggle_frame(div().id(id), self.mode, self.ui.bg_editor, active)
                        .when(active, |d| {
                            d.border_color(rgb(self.surfaces.control_border))
                                .text_color(rgb(self.ui.text_primary))
                                .font_weight(FontWeight::SEMIBOLD)
                        })
                        .when(!active, |d| {
                            d.text_color(rgb(self.ui.text_secondary))
                                .font_weight(FontWeight::NORMAL)
                        })
                        .debug_selector(move || id.into())
                        .role(Role::RadioButton)
                        .aria_label(label.clone())
                        .tab_index(0)
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .h(px(BANNER_BUTTON))
                        .w(width + px(2. * DIFF_LAYOUT_SEGMENT_INSET))
                        .px(px(BANNER_GAP))
                        .rounded(px(ROW_RADIUS))
                        .whitespace_nowrap()
                        .cursor_pointer()
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_diff_layout_mode(mode, cx);
                        }))
                },
            ))
    }

    fn hint_panel(&self) -> gpui::Div {
        popup_frame(self.mode)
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
        if !self.visual_diff_active()
            && let Some(title) = self.book.as_ref().and_then(|book| book.chapter(page))
        {
            format!("{pages} · {title}").into()
        } else {
            pages
        }
    }

    fn compile_notice_overlay(&self, width: f64, cx: &Context<Self>) -> Option<AnyElement> {
        let total = self.captions.total;
        let deferred_prompt = self.compile.deferred && total == 0 && self.builds.failure.is_none();
        let text = |key| SharedString::new(self.tr.text(key));
        let message = match self.compile.pause {
            Some(MemoryPause {
                gib_tenths: Some(n),
            }) => format!("{} · {}.{} GiB", text(K::MemoryPaused), n / 10, n % 10).into(),
            Some(_) => text(K::MemoryPaused),
            None if deferred_prompt => text(K::CompileDeferred),
            None => return None,
        };
        let stacked = total == 0 || width < 490.;
        let top = if total == 0 {
            (f64::from(HEIGHT) + self.nav.view.height * 0.45 - 30.).max(47.)
        } else {
            47.
        };
        Some(
            div()
                .absolute()
                .top(px(top as f32))
                .left(px(8.))
                .right(px(8.))
                .flex()
                .justify_center()
                .child(
                    popup_frame(self.mode)
                        .id("preview-compile-notice")
                        .occlude()
                        .flex()
                        .when(stacked, |d| d.flex_col())
                        .max_w_full()
                        .items_center()
                        .gap(px(6.))
                        .p(px(6.))
                        .text_size(px(12.))
                        .when(total > 0, |d| {
                            d.child(
                                div()
                                    .debug_selector(|| "preview-last-success".into())
                                    .child(text(K::LastSuccess)),
                            )
                        })
                        .child(div().px(px(4.)).child(message))
                        .child(self.control(K::RetryCompile, None, None, cx)),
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
            self.hint_panel()
                .debug_selector(|| "preview-failure".into())
                .top(px(HEIGHT + 6.))
                .left(px(10.))
                .right(px(15.))
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .text_color(rgb(self.ui.diagnostic_error))
                        .child(SharedString::new(self.tr.text(K::CompileFailed))),
                )
                .child(self.tr.fmt_errors(failure.count))
                .child(slot)
                .child(self.control(K::ViewProblems, None, None, cx))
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
        dock_height: f32,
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
            dock_height,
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
    fn visual_diff_layout_controls_fit_the_minimum_width_in_both_locales() {
        use crate::canvas::tests::{
            compile_status::{frame, overlay_banner, pending},
            snapshot,
        };
        use typeditor_core::diff::frame_diff;

        for locale in [Locale::EnUs, Locale::ZhCn] {
            let tr = Arc::new(I18nBundle::builtin(locale));
            let (mut app, mut visual, canvas) = pending();
            let mut events = app.events::<CanvasEvent, _>(&canvas);
            let snapshot = snapshot();
            let plan = frame_diff(&snapshot.doc, &snapshot.doc, &[], &|_| None, &|_| None);
            let mut banner = overlay_banner("Changes to a long document title", true);
            banner.export_pdf_label = SharedString::new(tr.text(K::DiffExportPdf));
            banner.exit_label = SharedString::new(tr.text(K::ExitDiff));
            canvas.update(&mut app, |view, cx| {
                view.set_appearance(&Theme::new(view.mode), tr.clone(), true);
                view.enter_visual_diff(
                    VisualDiffInput {
                        before: snapshot.clone(),
                        after: snapshot,
                        plan: Arc::new(plan),
                        banner,
                    },
                    cx,
                );
            });
            frame(&mut visual);
            assert!(visual.debug_bounds("preview-thumbnails").is_none());
            let bounds =
                |visual: &mut gpui::VisualTestContext, id| visual.debug_bounds(id).unwrap();
            for (width, stacked) in [(800., false), (METRICS.preview_min_width, true)] {
                canvas.update(&mut app, |view, cx| {
                    view.set_diff_layout_mode(DiffLayoutMode::InPlace, cx);
                });
                visual.simulate_resize(gpui::size(px(width), px(480.)));
                frame(&mut visual);
                frame(&mut visual);

                let banner = bounds(&mut visual, "preview-overlay-banner");
                let title = bounds(&mut visual, "preview-overlay-title");
                let added = bounds(&mut visual, "preview-overlay-added");
                let deleted = bounds(&mut visual, "preview-overlay-deleted");
                let export = bounds(&mut visual, "preview-overlay-export");
                let exit = bounds(&mut visual, "preview-overlay-exit");
                let track = bounds(&mut visual, "preview-diff-layout");
                let in_place = bounds(&mut visual, "preview-diff-in-place");
                let side_by_side = bounds(&mut visual, "preview-diff-side-by-side");
                let clearance = px(FOCUS_CLEARANCE);
                assert!(title.size.width > px(0.) && title.right() <= added.left());
                assert!(added.right() <= deleted.left());
                assert!(exit.left() - export.right() >= clearance);
                assert!(banner.right() - exit.right() >= clearance);
                assert!(track.left() - banner.left() >= clearance);
                assert!(banner.right() - track.right() >= clearance);
                assert!(track.top() - banner.top() >= clearance);
                assert!(banner.bottom() - track.bottom() >= clearance);
                assert!(side_by_side.left() - in_place.right() >= clearance);
                assert_eq!(track.size.height, px(DIFF_LAYOUT_TRACK_HEIGHT));
                let track_inset = px(DIFF_LAYOUT_TRACK_INSET);
                assert_eq!(in_place.left() - track.left(), track_inset);
                assert_eq!(track.right() - side_by_side.right(), track_inset);
                if stacked {
                    assert!(deleted.right() <= export.left());
                    assert!(track.top() - export.bottom() >= clearance);
                    assert!(track.top() - exit.bottom() >= clearance);
                    assert_eq!(banner.size.height, px(BANNER_STACKED_HEIGHT));
                } else {
                    assert!(deleted.right() <= track.left());
                    assert!(export.left() - track.right() >= clearance);
                    assert_eq!(export.center().y, track.center().y);
                    assert_eq!(banner.size.height, px(BANNER_INLINE_LAYOUT_HEIGHT));
                }
                let assert_selection = |window: &Window, mode, in_place_selected: bool| {
                    let theme = Theme::new(mode);
                    let fill = rgb(theme.selected_bg()).into();
                    let border = rgb(theme.control_border()).into();
                    let scale = window.scale_factor();
                    let quads = window.painted_quads();
                    for (segment, selected) in [
                        (in_place, in_place_selected),
                        (side_by_side, !in_place_selected),
                    ] {
                        let painted = window.pixel_snap_bounds(segment).scale(scale);
                        let mut matching = quads.iter().filter(|q| q.bounds == painted);
                        assert_eq!(
                            matching.clone().any(|q| q.background == fill),
                            selected,
                            "{:?} {width}px segment {segment:?} selection fill",
                            tr.locale()
                        );
                        assert_eq!(
                            matching.any(|q| q.border_color == border),
                            selected,
                            "{:?} {width}px segment {segment:?} selection border",
                            tr.locale()
                        );
                    }
                };
                visual.update(|window, cx| {
                    let view = canvas.read(cx);
                    assert_eq!(view.diff_layout_mode(), DiffLayoutMode::InPlace);
                    assert_selection(window, view.mode, true);
                    assert_eq!(banner.bottom(), view.area.body.top());
                    assert_eq!(banner.bottom(), view.area.paper.top());
                    let style = window.text_style();
                    for (key, segment) in [
                        (K::DiffLayoutInPlace, in_place),
                        (K::DiffLayoutSideBySide, side_by_side),
                    ] {
                        let label = SharedString::new(tr.text(key));
                        assert_eq!(segment.size.height, px(BANNER_BUTTON));
                        assert_eq!(segment.top() - track.top(), track_inset);
                        assert_eq!(track.bottom() - segment.bottom(), track_inset);
                        for weight in [FontWeight::NORMAL, FontWeight::SEMIBOLD] {
                            let mut run = style.to_run(label.len());
                            run.font.weight = weight;
                            let width = window
                                .text_system()
                                .shape_line(label.clone(), px(BANNER_TEXT), &[run], None)
                                .width;
                            let inset = px(BANNER_GAP + METRICS.focus_ring_width);
                            assert!(segment.size.width + px(1.) >= width + 2. * inset);
                        }
                    }
                });
                visual.simulate_click(side_by_side.center(), Default::default());
                frame(&mut visual);
                assert_eq!(bounds(&mut visual, "preview-diff-layout"), track);
                assert_eq!(bounds(&mut visual, "preview-diff-in-place"), in_place);
                assert_eq!(
                    bounds(&mut visual, "preview-diff-side-by-side"),
                    side_by_side
                );
                visual.update(|window, cx| {
                    let view = canvas.read(cx);
                    assert_eq!(view.diff_layout_mode(), DiffLayoutMode::SideBySide);
                    assert_selection(window, view.mode, false);
                });
                visual.simulate_click(export.center(), Default::default());
                frame(&mut visual);
                assert_eq!(events.try_recv().unwrap(), CanvasEvent::ExportOverlayPdf);
                if stacked {
                    visual.simulate_click(exit.center(), Default::default());
                    frame(&mut visual);
                    assert_eq!(events.try_recv().unwrap(), CanvasEvent::OverlayExited);
                }
            }
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn diff_overlay_banner_keeps_both_actions_clickable_at_the_minimum_preview_width() {
        use crate::canvas::tests::{
            compile_status::{frame, overlay_banner, pending},
            snapshot,
        };
        use typeditor_theme::{contracts::ThemeMode, tokens::METRICS};

        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let (mut app, mut visual, canvas) = pending();
            let mut events = app.events::<CanvasEvent, _>(&canvas);
            assert!(visual.debug_bounds("preview-compile-progress").is_some());
            let toolbar = visual.debug_bounds("preview-toolbar").unwrap();
            app.read(|cx| assert_eq!(canvas.read(cx).area.body.top(), toolbar.bottom()));
            let banner = overlay_banner(
                "Changes to an exceptionally long document title that cannot fit",
                true,
            );
            canvas.update(&mut app, |view, cx| {
                view.set_appearance(&Theme::new(mode), Arc::new(I18nBundle::default()), true);
                view.enter_overlay(snapshot(), banner.clone(), cx);
                view.set_thumbnails(true);
            });
            frame(&mut visual);
            assert!(visual.debug_bounds("preview-compile-progress").is_none());

            for (width, scale, compact) in [
                (600., 1., false),
                (400., 1., false),
                (METRICS.preview_min_width, 1.25, true),
                (METRICS.preview_min_width, 1.5, true),
            ] {
                visual.simulate_resize(gpui::size(px(width), px(480.)));
                visual.simulate_scale_factor_change(scale);
                frame(&mut visual);
                frame(&mut visual);
                let assert_control_span = |span: Pixels| {
                    // GPUI snaps the two edges independently. At 125%,
                    // a 26 px control spans either 32 or 33 device pixels.
                    let measured = f32::from(span) * scale;
                    let snapped = measured.round();
                    let target = BANNER_BUTTON * scale;
                    assert!((measured - snapped).abs() < 0.001);
                    assert!((target.floor()..=target.ceil()).contains(&snapped));
                    assert!((span - px(BANNER_BUTTON)).abs() <= px(0.5));
                };
                let toolbar = visual.debug_bounds("preview-toolbar").unwrap();
                let banner = visual.debug_bounds("preview-overlay-banner").unwrap();
                let title = visual.debug_bounds("preview-overlay-title").unwrap();
                let added = visual.debug_bounds("preview-overlay-added").unwrap();
                let deleted = visual.debug_bounds("preview-overlay-deleted").unwrap();
                let export = visual.debug_bounds("preview-overlay-export").unwrap();
                let exit = visual.debug_bounds("preview-overlay-exit").unwrap();
                assert_eq!(banner.left(), toolbar.left());
                assert_eq!(banner.right(), toolbar.right());
                assert_eq!(banner.top(), toolbar.bottom());
                assert_eq!(banner.size.height, px(BANNER_HEIGHT));
                visual.update(|window, cx| {
                    let view = canvas.read(cx);
                    let area = view.area;
                    assert!(area.strip.size.width > px(0.));
                    assert_eq!(banner.bottom(), area.body.top());
                    assert!((area.paper.top() - banner.bottom()).abs() <= px(0.5));
                    if scale == 1. {
                        let painted = window.pixel_snap_bounds(banner).scale(scale);
                        let bottom = gpui::Bounds::from_corners(
                            gpui::point(painted.left(), painted.bottom() - px(1.).scale(scale)),
                            painted.bottom_right(),
                        );
                        let quads = window.painted_quads();
                        for (color, bounds) in [
                            (view.ui.bg_sidebar, painted),
                            (view.ui.border_subtle, bottom),
                        ] {
                            assert!(quads.iter().any(|quad| {
                                quad.background == rgb(color).into()
                                    && quad.bounds.intersect(&quad.content_mask.bounds) == bounds
                            }));
                        }
                    }
                });
                assert!(title.right() <= added.left() && added.right() <= deleted.left());
                assert!(deleted.right() <= export.left());
                assert!(added.size.width > px(2. * BANNER_GAP));
                assert!(deleted.size.width > px(2. * BANNER_GAP));
                assert!(export.right() <= exit.left());
                assert_eq!(banner.right() - exit.right(), px(PANE_PADDING_X));
                for button in [export, exit] {
                    assert_control_span(button.size.height);
                    assert!(button.top() > banner.top() && button.bottom() < banner.bottom());
                    if compact {
                        assert_control_span(button.size.width);
                    } else {
                        assert!(button.size.width > px(BANNER_BUTTON));
                    }
                }
                visual.simulate_click(export.center(), Default::default());
                frame(&mut visual);
                assert_eq!(events.try_recv().unwrap(), CanvasEvent::ExportOverlayPdf);
                app.read(|cx| assert!(canvas.read(cx).is_overlay_active()));
            }
            let geometry = |cx: &App| {
                let view = canvas.read(cx);
                (view.area.body, view.area.paper, view.nav.view)
            };
            let before_zoom = app.read(geometry);
            canvas.update(&mut app, |view, cx| {
                view.update_overlay_banner(
                    DiffOverlayBanner {
                        compiling: false,
                        ..banner
                    },
                    cx,
                );
            });
            frame(&mut visual);
            assert_eq!(app.read(geometry), before_zoom);
            let zoom = visual.debug_bounds("preview-zoom-trigger").unwrap();
            visual.simulate_click(zoom.center(), Default::default());
            frame(&mut visual);
            assert!(visual.debug_bounds("preview-zoom-surface").is_some());
            assert!(visual.debug_bounds("preview-overlay-banner").is_none());
            assert_eq!(app.read(geometry), before_zoom);
            visual.simulate_keystrokes("escape");
            frame(&mut visual);
            assert!(visual.debug_bounds("preview-zoom-surface").is_none());
            assert!(visual.debug_bounds("preview-overlay-banner").is_some());
            assert_eq!(app.read(geometry), before_zoom);

            visual.update(|window, cx| {
                canvas.update(cx, |view, cx| view.edit(Field::Page, window, cx));
            });
            frame(&mut visual);
            let banner = visual.debug_bounds("preview-overlay-banner").unwrap();
            let jump = visual.debug_bounds("preview-page-hint").unwrap();
            assert!(jump.top() > banner.bottom());
            visual.simulate_keystrokes("escape");
            frame(&mut visual);

            let exit = visual.debug_bounds("preview-overlay-exit").unwrap();
            visual.simulate_click(exit.center(), Default::default());
            frame(&mut visual);
            assert!(visual.debug_bounds("preview-overlay-banner").is_none());
            let toolbar = visual.debug_bounds("preview-toolbar").unwrap();
            app.read(|cx| assert_eq!(canvas.read(cx).area.body.top(), toolbar.bottom()));
            assert_eq!(events.try_recv().unwrap(), CanvasEvent::OverlayExited);
            assert!(events.try_recv().is_err());
            app.read(|cx| assert!(canvas.read(cx).session.bar.banner_widths.is_none()));
        }
    }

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
