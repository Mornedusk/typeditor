use super::Command;
use crate::shell::*;

#[derive(Clone, Copy)]
struct Columns {
    icons: bool,
    checks: bool,
}

// Keep the measured and rendered menu columns in logical pixels.
const ROW_PADDING: f32 = 8.;
const MENU_INSET: f32 = 6.;
const MENU_BORDER: f32 = 1.; // supplied by popup_frame
const MENU_PADDING: f32 = MENU_INSET - MENU_BORDER;
const MENU_MARGIN: f32 = 8.;
const MENU_MAX_WIDTH: f32 = 340.;
const SCROLL_GUTTER: f32 = 10.;
const ROW_HEIGHT: f32 = 26.;
const DESCRIPTION_PADDING: f32 = 4.;
const DESCRIPTION_LINES: usize = 3;
const LABEL_LINE_HEIGHT: f32 = 18.;
const DETAIL_LINE_HEIGHT: f32 = 16.;
const DIVIDER_MARGIN: f32 = 4.;
const DIVIDER_HEIGHT: f32 = 1.;
const ICON_COLUMN: f32 = 20.;
const COLUMN_GAP: f32 = 6.;
const SHORTCUT_GAP: f32 = 16.;
const ICON_SIZE: f32 = 16.;
const CHECK_SIZE: f32 = 14.;
const LABEL_SIZE: f32 = 13.;
const DETAIL_SIZE: f32 = 12.;

// Choose the side that needs less clamping, keeping the preferred side on a tie.
fn menu_origin(preferred: Pixels, alternate: Pixels, start: Pixels, end: Pixels) -> Pixels {
    let primary = preferred.clamp(start, end);
    let fallback = alternate.clamp(start, end);
    if (primary - preferred).abs() <= (fallback - alternate).abs() {
        primary
    } else {
        fallback
    }
}

fn menu_icon(glyph: &'static str, ink: u32, theme: Theme) -> Div {
    if glyph.starts_with("harness-") {
        brand_icons::harness_icon("", glyph, ICON_SIZE, ink, theme.mode() == ThemeMode::Light)
    } else if glyph == "lightbulb" {
        const BULB: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" width="16" height="16"><path fill="none" stroke="black" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" d="M6 11c0-2-2.5-2.5-2.5-5.5a4.5 4.5 0 0 1 9 0C12.5 8.5 10 9 10 11zM6.5 13h3M7.5 15h1"/></svg>"#;
        div()
            .size(px(ICON_SIZE))
            .child(svg().data(BULB).size(px(ICON_SIZE)).text_color(rgb(ink)))
    } else {
        chrome::command_icon(glyph, ICON_SIZE, ink)
    }
}

#[derive(Clone)]
pub(in crate::shell) struct MenuRow {
    label: String,
    description: Option<String>,
    disabled_hint: Option<String>,
    glyph: Option<&'static str>,
    command: Command,
    enabled: bool,
    divider: bool,
    checked: bool,
    shortcut: Option<String>,
}

impl MenuRow {
    pub fn new(label: String, glyph: Option<&'static str>, command: Command) -> Self {
        let shortcut = match &command {
            Command::Title(op) => op.shortcut(),
            _ => None,
        };
        Self {
            shortcut,
            label,
            description: None,
            disabled_hint: None,
            glyph,
            command,
            enabled: true,
            divider: false,
            checked: false,
        }
    }
    pub(in crate::shell) fn shortcut(mut self, key: &str) -> Self {
        self.shortcut = Some(dialogs::keys(key));
        self
    }
    pub fn description(mut self, description: Option<String>) -> Self {
        self.description = description.map(|text| {
            if text.contains(['\r', '\n']) {
                text.replace("\r\n", " ").replace(['\r', '\n'], " ")
            } else {
                text
            }
        });
        self
    }
    pub(super) fn disabled_hint(mut self, hint: Option<String>) -> Self {
        self.disabled_hint = hint;
        self
    }
    pub fn enabled(mut self, yes: bool) -> Self {
        self.enabled = yes;
        self
    }
    pub fn divider(mut self, yes: bool) -> Self {
        self.divider = yes;
        self
    }

    pub fn checked(mut self, value: bool) -> Self {
        self.checked = value;
        self
    }

    fn leading_ink(&self, theme: Theme) -> u32 {
        if self.enabled {
            theme.icon_fg()
        } else {
            theme.ui().text_muted
        }
    }

    fn is_heading(&self) -> bool {
        matches!(
            self.command,
            Command::Harness(settings::HarnessChoice::Heading)
        )
    }

    fn measured_width(&self, w: &Window, cx: &App, columns: Columns) -> Pixels {
        let inset = px(2. * (MENU_INSET + ROW_PADDING));
        if self.is_heading() {
            return inset + surface::selectable_advance(w, cx, &self.label, DETAIL_SIZE);
        }
        // advance shapes the full run with the window font and rounds up.
        let mut text = surface::selectable_advance(w, cx, &self.label, LABEL_SIZE);
        if let Some(desc) = &self.description {
            text = text.max(surface::advance(w, desc, DETAIL_SIZE));
        }
        let mut width = text + inset;
        if matches!(self.command, Command::Category(..)) {
            width += px(ICON_SIZE + COLUMN_GAP);
        }
        if columns.icons {
            width += px(ICON_COLUMN + COLUMN_GAP);
        }
        if columns.checks {
            width += px(CHECK_SIZE + COLUMN_GAP);
        }
        if let Some(keys) = &self.shortcut {
            width += px(SHORTCUT_GAP) + surface::advance(w, keys, DETAIL_SIZE);
        }
        width
    }
    pub fn frame(id: impl Into<ElementId>, theme: Theme, active: bool) -> Stateful<Div> {
        Self::item_frame(id, theme, active, true).when(!active, |d| {
            d.hover(move |d| d.bg(rgb(theme.active_surface(theme.popup_bg()))))
        })
    }

    fn item_frame(
        id: impl Into<ElementId>,
        theme: Theme,
        active: bool,
        enabled: bool,
    ) -> Stateful<Div> {
        let selected = theme.active_surface(theme.popup_bg());
        row()
            .id(id)
            .h(px(ROW_HEIGHT))
            .flex_shrink_0()
            .rounded(px(ROW_RADIUS))
            .px_2()
            .gap_2()
            .when(enabled && active, |d| {
                d.bg(rgb(selected)).font_weight(FontWeight::SEMIBOLD)
            })
    }

    fn render(
        &self,
        i: usize,
        active: bool,
        interactive: bool,
        columns: Columns,
        theme: Theme,
        cx: &mut Cx,
    ) -> Stateful<Div> {
        if self.is_heading() {
            return row()
                .id(("group", i))
                .debug_selector(move || format!("menu-heading-{i}"))
                .h(px(ROW_HEIGHT))
                .px(px(ROW_PADDING))
                .pt(px(6.))
                .pb(px(4.))
                .line_height(px(DETAIL_LINE_HEIGHT))
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(DETAIL_SIZE))
                .text_color(rgb(theme.ui().text_secondary))
                .child(
                    div()
                        .debug_selector(move || format!("menu-heading-label-{i}"))
                        .min_w_0()
                        .truncate()
                        .line_clamp(1)
                        .child(self.label.clone()),
                );
        }
        if let Command::Category(label, _) = self.command {
            return Self::item_frame(("category", i), theme, active, true)
                .debug_selector(move || format!("title-menu-{}", label as usize))
                .role(Role::MenuItem)
                .aria_label(self.label.clone())
                .text_size(px(LABEL_SIZE))
                .line_height(px(LABEL_LINE_HEIGHT))
                .text_color(rgb(theme.ui().text_primary))
                .px(px(ROW_PADDING))
                .gap(px(COLUMN_GAP))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .child(self.label.clone()),
                )
                .child(
                    chrome::icon("chevron-right", ICON_SIZE, theme.ui().text_secondary)
                        .flex_shrink_0(),
                )
                .when(interactive, |d| {
                    d.cursor_pointer()
                        .on_mouse_move(cx.listener(move |s, _, _, cx| s.open_category(i, cx)))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            cx.stop_propagation();
                            s.open_category(i, cx)
                        }))
                });
        }
        let ink = self.leading_ink(theme);
        let description = self.description.as_deref();
        let hint = self.disabled_hint.as_deref().filter(|_| !self.enabled);
        let tooltip = match (description, hint) {
            (Some(text), Some(hint)) if !hint.ends_with(text) => Some(format!("{hint}\n{text}")),
            (text, hint) => hint.or(text).map(str::to_owned),
        };
        Self::item_frame(("menu-row", i), theme, active, self.enabled)
            .line_height(px(LABEL_LINE_HEIGHT))
            .text_color(rgb(theme.ui().text_primary))
            .px(px(ROW_PADDING))
            .gap(px(COLUMN_GAP))
            .text_size(px(LABEL_SIZE))
            .debug_selector(move || format!("menu-row-{i}"))
            .role(Role::MenuItem)
            .aria_label(self.label.clone())
            .when(description.is_some(), |d| {
                d.h_auto().py(px(DESCRIPTION_PADDING))
            })
            .when_some(tooltip.map(SharedString::from), |d, tooltip| {
                d.tooltip(move |w, cx| {
                    Tooltip::new(tooltip.clone())
                        .max_w(px(MENU_MAX_WIDTH).min(content_bounds(w).size.width))
                        .build(w, cx)
                })
            })
            .when(!self.enabled, |d| d.text_color(rgb(ink)))
            .when_some(hint, |d, hint| d.aria_description(hint.to_owned()))
            .when(self.enabled && interactive, |d| {
                let command = self.command.clone();
                d.cursor_pointer()
                    .on_mouse_move(cx.listener(move |s, _, _, cx| {
                        if let Some(menu) = s.overlay.menu.as_mut().map(|a| a.menu.leaf_mut())
                            && menu.selected != Some(i)
                        {
                            menu.selected = Some(i);
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        cx.stop_propagation();
                        s.finish_menu(Some(command.clone()), w, cx);
                    }))
            })
            .when(columns.icons, |d| {
                d.child(
                    row()
                        .justify_center()
                        .w(px(ICON_COLUMN))
                        .h(px(ICON_SIZE))
                        .flex_shrink_0()
                        .when_some(self.glyph, |d, g| {
                            d.debug_selector(move || format!("menu-icon-{i}"))
                                .child(menu_icon(g, ink, theme))
                        }),
                )
            })
            .child(
                col()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .debug_selector(move || format!("menu-option-label-{i}"))
                            .h(px(LABEL_LINE_HEIGHT))
                            .truncate()
                            .text_ellipsis_middle()
                            .line_clamp(1)
                            .child(self.label.clone()),
                    )
                    .when_some(description, |d, text| {
                        d.child(
                            div()
                                .debug_selector(move || format!("menu-description-{i}"))
                                .min_h(px(DETAIL_LINE_HEIGHT))
                                .text_ellipsis()
                                .line_clamp(DESCRIPTION_LINES)
                                .text_size(px(DETAIL_SIZE))
                                .line_height(px(DETAIL_LINE_HEIGHT))
                                .font_weight(FontWeight::NORMAL)
                                .text_color(rgb(ink))
                                .child(text.to_owned()),
                        )
                    }),
            )
            .when_some(self.shortcut.clone(), |d, keys| {
                d.child(
                    div()
                        .debug_selector(move || format!("menu-shortcut-{i}"))
                        .ml(px(SHORTCUT_GAP - COLUMN_GAP))
                        .min_w_0()
                        .truncate()
                        .line_height(px(DETAIL_LINE_HEIGHT))
                        .font_weight(FontWeight::NORMAL)
                        .text_size(px(DETAIL_SIZE))
                        .text_color(rgb(theme.ui().text_muted))
                        .child(keys),
                )
            })
            .when(columns.checks, |d| {
                let radio = matches!(self.command, Command::Title(op) if op.radio());
                d.child(
                    div()
                        .size(px(CHECK_SIZE))
                        .flex_shrink_0()
                        .when(self.checked, |d| {
                            d.debug_selector(move || format!("menu-checked-{i}")).child(
                                chrome::icon(
                                    if radio { "radio" } else { "check" },
                                    CHECK_SIZE,
                                    if self.enabled {
                                        theme.mode().surfaces().blue
                                    } else {
                                        ink
                                    },
                                ),
                            )
                        }),
                )
            })
    }
}

pub(in crate::shell) struct ContextMenu {
    anchor: Point<Pixels>,
    corner: Anchor,
    items: Vec<MenuRow>,
    selected: Option<usize>,
    scroll: ScrollHandle,
    flyout: Option<Box<ContextMenu>>,
}
impl ContextMenu {
    pub fn new(anchor: Point<Pixels>, items: impl IntoIterator<Item = MenuRow>) -> Self {
        Self {
            anchor,
            corner: Anchor::TopLeft,
            items: items
                .into_iter()
                .enumerate()
                .map(|(i, mut item)| {
                    item.divider &= i != 0;
                    item
                })
                .collect(),
            selected: None,
            scroll: ScrollHandle::new(),
            flyout: None,
        }
    }
    pub fn above(mut self) -> Self {
        self.corner = Anchor::BottomLeft;
        self
    }
    pub(super) fn select_first_enabled(mut self) -> Self {
        self.selected = self.items.iter().position(|row| row.enabled);
        self
    }
    fn leaf_mut(&mut self) -> &mut Self {
        match self.flyout {
            Some(ref mut child) => child,
            None => self,
        }
    }

    fn step(&mut self, down: bool) {
        let n = self.items.len();
        let mut index = self
            .selected
            .unwrap_or(if down { n.saturating_sub(1) } else { 0 });
        for _ in 0..n {
            index = (index + if down { 1 } else { n - 1 }) % n;
            if self.items[index].enabled {
                self.selected = Some(index);
                self.scroll.scroll_to_item(index);
                break;
            }
        }
    }
    pub fn render(
        &self,
        focus: Option<&FocusHandle>,
        motion: motion::Track,
        theme: Theme,
        w: &Window,
        cx: &mut Cx,
    ) -> Deferred {
        let root = div()
            .absolute()
            .size_0()
            .child(self.card(focus, motion, theme, None, w, cx));
        let Some((flyout, index)) = self.flyout.as_deref().zip(self.selected) else {
            return deferred(root).with_priority(3);
        };
        let child = flyout.card(
            focus,
            motion,
            theme,
            Some((self.scroll.clone(), index)),
            w,
            cx,
        );
        deferred(root.child(child)).with_priority(3)
    }

    fn card(
        &self,
        focus: Option<&FocusHandle>,
        motion: motion::Track,
        theme: Theme,
        parent: Option<(ScrollHandle, usize)>,
        w: &Window,
        cx: &mut Cx,
    ) -> AnyElement {
        let limits = content_bounds(w).inset(px(MENU_MARGIN));
        // Keep the fit rectangle on the device grid so GPUI's snapping cannot
        // move a clamped card into the margin.
        let scale = w.scale_factor();
        let start = (limits.origin * scale).map(|p| p.ceil()) / scale;
        let end = (limits.bottom_right() * scale).map(|p| p.floor()) / scale;
        // GPUI snaps the border and padding separately in layout.
        let inset =
            w.pixel_snap(px(MENU_BORDER)).max(px(1. / scale)) + w.pixel_snap(px(MENU_PADDING));
        let padding = inset * 2;
        if end.x - start.x <= padding || end.y - start.y <= padding {
            return div().absolute().size_0().into_any_element();
        }
        let limits = Bounds::from_corners(start, end);
        let columns = Columns {
            icons: self.items.iter().any(|item| item.glyph.is_some()),
            checks: self.items.iter().any(|item| item.checked),
        };
        // Fractional DPI snaps the card, gutters and text edges independently.
        let rounding = if w.scale_factor().fract() != 0. {
            px(8.)
        } else {
            px(0.)
        };
        let max_height = limits.size.height;
        let max_width = limits
            .size
            .width
            .min((px(MENU_MAX_WIDTH) * scale).floor() / scale);
        let gutter = px(SCROLL_GUTTER).min((max_width - padding).max(px(0.)));
        let divider = w.pixel_snap(px(DIVIDER_HEIGHT)) + w.pixel_snap(px(DIVIDER_MARGIN)) * 2;
        let description_base =
            w.pixel_snap(px(LABEL_LINE_HEIGHT)) + w.pixel_snap(px(DESCRIPTION_PADDING)) * 2;
        let (min_height, full_height) =
            self.items
                .iter()
                .fold((inset * 2, inset * 2), |(min, full), item| {
                    let separator = if item.divider { divider } else { px(0.) };
                    if item.description.is_some()
                        && !item.is_heading()
                        && !matches!(item.command, Command::Category(..))
                    {
                        (
                            min + separator
                                + description_base
                                + w.pixel_snap(px(DETAIL_LINE_HEIGHT)),
                            full + separator
                                + description_base
                                + (px(DETAIL_LINE_HEIGHT) * DESCRIPTION_LINES * scale).ceil()
                                    / scale,
                        )
                    } else {
                        let height = separator + w.pixel_snap(px(ROW_HEIGHT));
                        (min + height, full + height)
                    }
                });
        let measure_overflow = min_height <= max_height && full_height > max_height;
        let editor = self
            .items
            .first()
            .is_some_and(|row| matches!(row.command, Command::Editor(..)));
        let desired = if editor {
            let labels = self
                .items
                .iter()
                .map(|r| surface::selectable_advance(w, cx, &r.label, LABEL_SIZE))
                .max()
                .unwrap_or_default();
            let keys = self
                .items
                .iter()
                .filter_map(|r| r.shortcut.as_deref())
                .map(|k| surface::advance(w, k, DETAIL_SIZE))
                .max()
                .unwrap_or_default();
            (px(70.) + labels + keys).max(px(248.))
        } else {
            let mut desired = px(176.);
            for item in &self.items {
                if desired >= max_width {
                    break;
                }
                desired = desired.max(item.measured_width(w, cx, columns) + rounding);
            }
            desired
        };
        let mut build_card = |gutter, height_limit| {
            let width = (desired + gutter).ceil().min(max_width);
            let (ambient, contact) = match theme.mode() {
                ThemeMode::Dark => (0.32, 0.18),
                ThemeMode::Light => (0.10, 0.06),
            };
            let body = col()
                .id("menu-body")
                .debug_selector(|| "menu-body".into())
                .min_h_0()
                .overflow_hidden()
                .overflow_y_scroll()
                .pr(gutter)
                .track_scroll(&self.scroll)
                .children(self.items.iter().enumerate().map(|(i, item)| {
                    col()
                        .flex_shrink_0()
                        .when(item.divider, |d| {
                            d.child(
                                div()
                                    .debug_selector(move || format!("menu-divider-{i}"))
                                    .mx(px(8.))
                                    .my(px(DIVIDER_MARGIN))
                                    .h(px(DIVIDER_HEIGHT))
                                    .bg(rgb(theme.ui().border_subtle)),
                            )
                        })
                        .child(
                            item.render(
                                i,
                                self.selected == Some(i),
                                focus.is_some(),
                                columns,
                                theme,
                                cx,
                            )
                            .when(
                                desired + gutter >= max_width
                                    && item.enabled
                                    && item.description.is_none(),
                                |row| {
                                    let label = item.label.clone();
                                    row.tooltip(move |w, cx| {
                                        Tooltip::new(label.clone()).build(w, cx)
                                    })
                                },
                            ),
                        )
                }));
            let id = if parent.is_some() {
                "menu-flyout"
            } else {
                "workbench-menu"
            };
            let card = surface::floating_card(theme)
                .opacity(motion.value())
                .id(id)
                .when_some(focus.filter(|_| parent.is_none()), |d, focus| {
                    d.track_focus(focus)
                })
                .debug_selector(move || id.into())
                .occlude()
                .w(width)
                .when_some(height_limit, |d, height| d.max_h(height))
                .shadow(vec![
                    BoxShadow::new(px(0.), px(8.), black().opacity(ambient)).blur_radius(px(24.)),
                    BoxShadow::new(px(0.), px(2.), black().opacity(contact)).blur_radius(px(6.)),
                ])
                .p(px(MENU_PADDING))
                .when(focus.is_some() && parent.is_none(), |d| {
                    // Both cards share a focus handle and one outside-click policy.
                    d.on_mouse_down_out(cx.listener(|s, event: &MouseDownEvent, w, cx| {
                        let in_child = s
                            .overlay
                            .menu
                            .as_ref()
                            .and_then(|a| a.menu.flyout.as_ref())
                            .is_some_and(|child| {
                                child
                                    .scroll
                                    .bounds()
                                    .dilate(px(MENU_INSET))
                                    .contains(&event.position)
                            });
                        if !in_child {
                            s.dismiss_menu(w, cx)
                        }
                    }))
                })
                .child(body);
            surface::interactive(card, focus.is_some())
        };
        let (mut card, mut overflow_card) = if measure_overflow {
            // A wrapped row can straddle the height limit. Probe the natural layout
            // at the unscrolled width, then lay out the gutter only if it overflows.
            (
                build_card(px(0.), None),
                Some(build_card(gutter, Some(max_height))),
            )
        } else {
            let gutter = if min_height > max_height {
                gutter
            } else {
                px(0.)
            };
            (build_card(gutter, Some(max_height)), None)
        };
        let anchor = self.anchor;
        let above = self.corner == Anchor::BottomLeft;
        canvas(
            move |_, w, cx| {
                let available = size(AvailableSpace::MaxContent, AvailableSpace::MaxContent);
                let mut size = card.layout_as_root(available, w, cx);
                if size.height > max_height
                    && let Some(scrolling) = overflow_card.take()
                {
                    card = scrolling;
                    size = card.layout_as_root(available, w, cx);
                }
                let left = limits.left();
                let top = limits.top();
                let right = (limits.right() - size.width).max(left);
                let bottom = (limits.bottom() - size.height).max(top);
                let (x, y) = if let Some((scroll, index)) = parent {
                    // The parent card prepaints first. Its row bounds are already
                    // in window coordinates and include the parent's motion.
                    let mut row = scroll.bounds_for_item(index).unwrap_or_default();
                    row.origin = w.pixel_snap_point(row.origin + scroll.offset());
                    let x = menu_origin(
                        row.right() + inset,
                        row.left() - inset - size.width,
                        left,
                        right,
                    );
                    (x, (row.top() - inset).clamp(top, bottom))
                } else {
                    let x = menu_origin(anchor.x, anchor.x - size.width, left, right);
                    let (below, above_row) = (anchor.y, anchor.y - size.height);
                    let (preferred, alternate) = if above {
                        (above_row, below)
                    } else {
                        (below, above_row)
                    };
                    let y = menu_origin(preferred, alternate, top, bottom);
                    let shift = px(motion::offset(
                        typeditor_theme::contracts::MotionKind::Popover,
                        motion,
                    ));
                    let animated = if y < anchor.y { y + shift } else { y - shift };
                    (x, animated.clamp(top, bottom))
                };
                card.prepaint_at(point(x, y), w, cx);
                card
            },
            |_, mut card, w, cx| card.paint(w, cx),
        )
        .absolute()
        .size_0()
        .into_any_element()
    }
}

pub(in crate::shell) struct ActiveMenu {
    menu: ContextMenu,
    focus: FocusHandle,
    restore: Option<WeakFocusHandle>,
}
impl ActiveMenu {
    pub fn render(&self, theme: Theme, motion: motion::Track, w: &Window, cx: &mut Cx) -> Deferred {
        self.menu.render(Some(&self.focus), motion, theme, w, cx)
    }
}

impl Workbench {
    fn open_category(&mut self, index: usize, cx: &mut Cx) {
        let Some(active) = self.overlay.menu.as_mut() else {
            return;
        };
        let menu = &mut active.menu;
        if menu.selected == Some(index) && menu.flyout.is_some() {
            return;
        }
        let Some(Command::Category(_, rows)) = menu.items.get(index).map(|r| &r.command) else {
            return;
        };
        let mut child = ContextMenu::new(menu.anchor, rows.iter().cloned());
        child.step(true);
        menu.selected = Some(index);
        menu.flyout = Some(Box::new(child));
        cx.notify();
    }

    fn prepare_items(&self, items: &mut [MenuRow]) {
        for item in items {
            if let Command::Category(_, rows) = &mut item.command {
                self.prepare_items(rows);
            }
            if item.enabled || item.is_heading() {
                continue;
            }
            let reason = item
                .disabled_hint
                .take()
                .or_else(|| item.description.clone())
                .unwrap_or_else(|| self.t(item.command.disabled_reason(self)));
            item.disabled_hint = Some(if reason == self.t(K::Disabled) {
                reason
            } else {
                format!("{} · {reason}", self.t(K::Disabled))
            });
        }
    }

    pub(in crate::shell) fn open_menu(
        &mut self,
        mut menu: ContextMenu,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.prepare_items(&mut menu.items);
        let scope = menu
            .items
            .first()
            .is_some_and(|item| matches!(item.command, Command::Scope(_)));
        self.session
            .sidebar
            .update(cx, |side, cx| side.show_scope_menu(scope, cx));
        let restore = match self.overlay.menu.take() {
            Some(previous) if previous.focus.is_focused(w) => previous.restore,
            _ => w.focused(cx).map(|f| f.downgrade()),
        };
        let focus = cx.focus_handle();
        w.focus(&focus, cx);
        self.motion.exiting_menu = None;
        self.overlay.menu = Some(ActiveMenu {
            menu,
            focus,
            restore,
        });
        cx.notify();
    }
    pub(in crate::shell) fn dismiss_menu(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(active) = self.overlay.menu.take() else {
            return;
        };
        self.session
            .sidebar
            .update(cx, |side, cx| side.show_scope_menu(false, cx));
        self.motion.exiting_menu = Some(active.menu);
        // Outside clicks can already have focused another control. Never
        // steal focus back or revive a detached editor from an inactive tab.
        if active.focus.is_focused(w) {
            let target = active
                .restore
                .and_then(|weak| weak.upgrade())
                .filter(|f| f.is_rendered(w));
            w.focus(target.as_ref().unwrap_or(&self.focus), cx);
        }
        cx.notify();
    }
    pub(in crate::shell) fn menu_key(&mut self, key: &str, w: &mut Window, cx: &mut Cx) -> bool {
        let Some(active) = self.overlay.menu.as_mut() else {
            return false;
        };
        if !active.focus.is_focused(w) && !self.focus.is_rendered(w) {
            return false;
        }
        let menu = &mut active.menu;
        match key {
            "up" | "down" => {
                menu.leaf_mut().step(key == "down");
                cx.notify();
            }
            "left" | "escape" if menu.flyout.is_some() => {
                menu.flyout = None;
                cx.notify();
            }
            "right" | "enter"
                if menu.flyout.is_none()
                    && menu
                        .items
                        .first()
                        .is_some_and(|r| matches!(r.command, Command::Category(..))) =>
            {
                let index = menu.selected.unwrap_or(0);
                self.open_category(index, cx);
            }
            "enter" => {
                let in_flyout = menu.flyout.is_some();
                let leaf = menu.leaf_mut();
                let command = leaf.selected.map(|i| leaf.items[i].command.clone());
                if command.is_some() || !in_flyout {
                    self.finish_menu(command, w, cx);
                }
            }
            "escape" => self.finish_menu(None, w, cx),
            _ => {}
        }
        true
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn menu_commands_never_inherit_title_or_file_colors() {
    use title::MenuCommand::{Assistant, Run};
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        let theme = Theme::new(mode);
        for command in [
            Command::Title(Run(K::OpenFolder)),
            Command::Title(Run(K::Export)),
            Command::Title(Assistant),
            Command::Title(Run(K::Compile)),
            Command::Title(Run(K::StopCompile)),
            Command::Title(Run(K::SwitchMainEntry)),
            Command::Recent(PathBuf::from("main.typ")),
        ] {
            let item = MenuRow::new(String::new(), None, command).checked(true);
            assert_eq!(item.leading_ink(theme), theme.ui().text_secondary);
            assert_eq!(
                item.enabled(false).leading_ink(theme),
                theme.ui().text_muted
            );
        }
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
mod tests {
    use super::*;
    use crate::shell::tests::{WORKFLOW, project_window, welcome_window};
    use std::prelude::v1::test;
    use typeditor_editor::contracts::LspEditorEvent;

    fn click(v: &mut VisualTestContext, id: &'static str) {
        let center = v.debug_bounds(id).expect(id).center();
        v.simulate_click(center, Default::default());
        v.run_until_parked();
    }

    #[test]
    fn wide_menu_wraps_descriptions_and_keeps_the_scroll_gutter_inside_the_cap() {
        let _lane = WORKFLOW.lock();
        let mut settings = Settings::default();
        settings.reduce = true;
        let (app, mut v, shell) = welcome_window(settings, size(px(2560.), px(1080.)));
        let description = "Configure this item\n".repeat(12);
        assert_eq!(description.len(), 240);
        let anchor = point(px(2400.), px(100.));
        let window = v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                let rows = [
                    MenuRow::new("Options".into(), Some("lightbulb"), Command::LocateCurrent)
                        .description(Some(description))
                        .checked(true)
                        .shortcut("Ctrl+Enter"),
                    MenuRow::new("Next".into(), None, Command::LocateCurrent).divider(true),
                    MenuRow::new(
                        "A long heading ".repeat(20),
                        None,
                        Command::Harness(settings::HarnessChoice::Heading),
                    )
                    .enabled(false),
                ];
                s.open_menu(ContextMenu::new(anchor, rows), w, cx);
            });
            w.window_handle()
        });
        v.run_until_parked();

        for (viewport, gutter) in [
            (size(px(2560.), px(1080.)), 0.),
            (size(px(2560.), px(145.)), SCROLL_GUTTER),
            (size(px(260.), px(145.)), SCROLL_GUTTER),
        ] {
            app.simulate_window_resize(window, viewport);
            v.run_until_parked();
            let card = v.debug_bounds("workbench-menu").expect("menu card");
            let body = v.debug_bounds("menu-body").expect("menu body");
            let first = v.debug_bounds("menu-row-0").expect("described option");
            let label = v.debug_bounds("menu-option-label-0").expect("option label");
            let text = v.debug_bounds("menu-description-0").expect("description");
            let next = v.debug_bounds("menu-row-1").expect("next option");
            let divider = v.debug_bounds("menu-divider-1").expect("divider");
            let heading = v.debug_bounds("menu-heading-label-2").expect("heading");
            let icon = v.debug_bounds("menu-icon-0").expect("icon column");
            let keys = v.debug_bounds("menu-shortcut-0").expect("shortcut");
            let check = v.debug_bounds("menu-checked-0").expect("check column");
            let limits = v.update(|w, _| content_bounds(w).inset(px(MENU_MARGIN)));
            assert_eq!(card.size.width, limits.size.width.min(px(MENU_MAX_WIDTH)));
            if viewport.width == px(2560.) {
                assert_eq!(card.right(), anchor.x);
            }
            assert!(card.left() >= limits.left() && card.right() <= limits.right());
            assert!(card.top() >= limits.top() && card.bottom() <= limits.bottom());
            assert_eq!(body.right() - first.right(), px(gutter));
            assert_eq!(first.top(), body.top());
            assert_eq!(label.bottom(), text.top());
            assert!(text.size.height >= px(2. * DETAIL_LINE_HEIGHT), "{text:?}");
            assert!(text.size.height <= px(3. * DETAIL_LINE_HEIGHT), "{text:?}");
            assert_eq!(label.top() - first.top(), px(DESCRIPTION_PADDING));
            assert_eq!(first.bottom() - text.bottom(), px(DESCRIPTION_PADDING));
            assert_eq!(text.left(), label.left());
            assert_eq!(text.right(), label.right());
            assert!(icon.right() <= text.left() && text.right() <= keys.left());
            assert!(keys.right() <= check.left() && check.right() <= first.right());
            assert_eq!(divider.top() - first.bottom(), px(DIVIDER_MARGIN));
            assert_eq!(next.top() - divider.bottom(), px(DIVIDER_MARGIN));
            assert_eq!(next.size.height, px(ROW_HEIGHT));
            assert!(next.bottom() <= heading.top() && heading.right() <= next.right());
            v.update(|_, cx| {
                let menu = &shell.read(cx).overlay.menu.as_ref().expect("menu").menu;
                let last = menu.scroll.bounds_for_item(2).expect("heading row");
                let overflow = (last.bottom() - body.bottom()).max(px(0.));
                assert_eq!(menu.scroll.max_offset().y, overflow);
                assert_eq!(overflow > px(0.), gutter > 0.);
            });
        }
        v.update(|_, cx| {
            shell.update(cx, |s, cx| {
                let menu = &s.overlay.menu.as_ref().expect("menu").menu;
                menu.scroll.scroll_to_item(2);
                cx.notify();
            })
        });
        v.run_until_parked();
        let body = v.debug_bounds("menu-body").expect("menu body");
        let heading = v.debug_bounds("menu-heading-2").expect("last heading");
        assert_eq!(heading.bottom(), body.bottom());
        v.update(|_, cx| {
            let menu = &shell.read(cx).overlay.menu.as_ref().expect("menu").menu;
            assert_eq!(-menu.scroll.offset().y, menu.scroll.max_offset().y);
        });
        app.quit();
    }

    #[test]
    fn hamburger_exposes_all_six_groups_and_opens_about_from_welcome() {
        use title::MenuCommand::{About, Run};
        static FILE: std::sync::LazyLock<String> =
            std::sync::LazyLock::new(|| format!("title-menu-{}", K::MenuFile as usize));
        static HELP: std::sync::LazyLock<String> =
            std::sync::LazyLock::new(|| format!("title-menu-{}", K::MenuHelp as usize));
        let _lane = WORKFLOW.lock();
        let mut settings = Settings::default();
        settings.reduce = true;
        let (app, mut v, shell) = welcome_window(settings, size(px(1024.), px(680.)));
        click(&mut v, "main-menu");
        let root = v.debug_bounds("workbench-menu").expect("categories");
        let file = v.debug_bounds(&FILE).expect("File");
        assert_eq!(file.size.height, px(ROW_HEIGHT));
        assert!(v.debug_bounds("menu-flyout").is_none());
        v.update(|_, cx| {
            let s = shell.read(cx);
            let menu = &s.overlay.menu.as_ref().expect("main menu").menu;
            assert_eq!(menu.items.len(), 6);
            for (row, (name, count, disabled)) in menu.items.iter().zip([
                (
                    "文件",
                    11,
                    &[K::ExportLatex, K::CompareFile, K::CompareSaved][..],
                ),
                ("编辑", 4, &[]),
                ("查看", 11, &[K::ExitDiff]),
                ("转到", 7, &[]),
                ("编译", 6, &[]),
                ("帮助", 3, &[]),
            ]) {
                assert_eq!(row.label, name);
                let Command::Category(_, items) = &row.command else {
                    panic!("expected category")
                };
                assert_eq!(items.len(), count);
                assert!(items.iter().all(|r| matches!(r.command, Command::Title(_))));
                for &key in disabled {
                    let item = items
                        .iter()
                        .find(|item| matches!(item.command, Command::Title(Run(k)) if k == key))
                        .expect("contextual command");
                    assert!(!item.enabled, "{key:?} should be disabled on welcome");
                }
            }
        });
        v.simulate_mouse_move(file.center(), None, Default::default());
        v.run_until_parked();
        let child = v.debug_bounds("menu-flyout").expect("File flyout");
        assert_eq!(child.left(), root.right());
        assert_eq!(
            v.debug_bounds("menu-row-0").expect("New Project").top(),
            file.top()
        );
        v.update(|_, cx| {
            let menu = &shell.read(cx).overlay.menu.as_ref().expect("menu").menu;
            let items = &menu.flyout.as_ref().expect("File").items;
            assert!(items[0].enabled);
            assert!(matches!(
                items[0].command,
                Command::Title(Run(K::WelcomeNewProject))
            ));
            assert!(items[1].enabled);
            assert!(matches!(
                items[1].command,
                Command::Title(Run(K::OpenFolder))
            ));
            assert!(items[1].label.contains("打开文件夹"));
        });
        click(&mut v, &HELP);
        v.update(|_, cx| {
            let menu = &shell.read(cx).overlay.menu.as_ref().expect("menu").menu;
            let about = &menu.flyout.as_ref().expect("Help").items[2];
            assert!(about.enabled && matches!(about.command, Command::Title(About)));
            assert_eq!(about.label, "关于 Typeditor");
        });
        click(&mut v, "menu-row-2");
        assert!(v.debug_bounds("about-dialog").is_some());
        app.quit();
    }

    #[test]
    fn flyout_first_row_aligns_with_each_category_at_fractional_dpi() {
        use K::{MenuBuild, MenuEdit, MenuFile, MenuGo, MenuHelp, MenuView};
        static CATEGORIES: std::sync::LazyLock<[String; 6]> = std::sync::LazyLock::new(|| {
            [MenuFile, MenuEdit, MenuView, MenuGo, MenuBuild, MenuHelp]
                .map(|label| format!("title-menu-{}", label as usize))
        });
        let _lane = WORKFLOW.lock();
        let mut settings = Settings::default();
        settings.reduce = true;
        let (app, mut v, _) = welcome_window(settings, size(px(1024.), px(680.)));
        for scale in [1., 1.25, 1.5] {
            v.simulate_scale_factor_change(scale);
            v.run_until_parked();
            click(&mut v, "main-menu");
            for id in CATEGORIES.iter() {
                let parent = v.debug_bounds(id).expect("category");
                v.simulate_mouse_move(parent.center(), None, Default::default());
                v.run_until_parked();
                let top = v.debug_bounds(id).expect("active category").top();
                let first = v.debug_bounds("menu-row-0").expect("first command").top();
                let drift = f32::from((top - first).abs()) * scale;
                assert!(
                    drift <= 0.5,
                    "{id} at {scale}x: {top:?} vs {first:?} ({drift} physical px)"
                );
            }
            v.simulate_keystrokes("escape escape");
            v.run_until_parked();
        }
        app.quit();
    }

    #[test]
    fn workspace_menus_fit_asymmetric_client_decoration_edges() {
        let _lane = WORKFLOW.lock();
        let (_dir, app, mut v, shell) = project_window("Hello");
        let window = v.update(|w, _| w.window_handle());
        app.simulate_window_decorations_change(
            window,
            Decorations::Client {
                tiling: Tiling {
                    top: true,
                    left: true,
                    ..Default::default()
                },
            },
        );
        v.run_until_parked();
        let limits = v.update(|w, _| {
            let content = content_bounds(w);
            assert_eq!(content.origin, point(px(0.), px(0.)));
            assert!(content.right() < w.viewport_size().width);
            assert!(content.bottom() < w.viewport_size().height);
            content.inset(px(MENU_MARGIN))
        });

        click(&mut v, "main-menu");
        v.simulate_keystrokes("down right");
        v.run_until_parked();
        let root = v.debug_bounds("workbench-menu").expect("categories");
        let child = v.debug_bounds("menu-flyout").expect("File");
        assert_eq!(child.left(), root.right());

        // The flyout would fit the outer viewport here, but miss the content margin.
        let x = limits.right() - root.size.width - child.size.width + px(2.);
        v.update(|_, cx| {
            shell.update(cx, |s, cx| {
                s.overlay.menu.as_mut().expect("menu").menu.anchor.x = x;
                cx.notify();
            });
        });
        v.run_until_parked();
        let root = v.debug_bounds("workbench-menu").expect("moved categories");
        let child = v.debug_bounds("menu-flyout").expect("flipped File");
        assert_eq!(root.left(), x);
        assert_eq!(child.right(), root.left());

        v.update(|_, cx| {
            shell.update(cx, |s, cx| {
                s.overlay.menu.as_mut().expect("menu").menu.anchor =
                    limits.bottom_right() + point(px(2.), px(2.));
                cx.notify();
            });
        });
        v.run_until_parked();
        let root = v.debug_bounds("workbench-menu").expect("corner categories");
        let child = v.debug_bounds("menu-flyout").expect("corner File");
        assert_eq!(root.right(), limits.right());
        assert_eq!(root.bottom(), limits.bottom());
        assert_eq!(child.right(), root.left());
        assert!(child.left() >= limits.left() && child.top() >= limits.top());
        assert!(child.bottom() <= limits.bottom());
        app.quit();
    }

    #[test]
    fn workspace_flyouts_flip_and_keyboard_navigation_preserves_focus() {
        let _lane = WORKFLOW.lock();
        let (_dir, app, mut v, shell) = project_window("Hello");
        click(&mut v, "main-menu");
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                let menu = &mut s.overlay.menu.as_mut().expect("menu").menu;
                menu.anchor.x = content_bounds(w).right() - px(10.);
                cx.notify();
            })
        });
        v.run_until_parked();
        v.simulate_keystrokes("down right");
        v.run_until_parked();
        let root = v.debug_bounds("workbench-menu").expect("categories");
        let child = v.debug_bounds("menu-flyout").expect("File");
        assert_eq!(child.right(), root.left());
        v.simulate_keystrokes("left");
        v.run_until_parked();
        assert!(v.debug_bounds("menu-flyout").is_none());
        v.simulate_keystrokes("up enter escape");
        v.run_until_parked();
        assert!(v.debug_bounds("menu-flyout").is_none());
        assert!(v.debug_bounds("workbench-menu").is_some());
        v.simulate_keystrokes("right up enter");
        v.run_until_parked();
        assert!(v.debug_bounds("about-dialog").is_some());
        v.simulate_keystrokes("escape");
        v.run_until_parked();
        click(&mut v, "main-menu");
        v.simulate_keystrokes("down right enter");
        v.run_until_parked();
        let dialog = v.debug_bounds("new-project-dialog").expect("New Project");
        assert_eq!(dialog.size, size(px(700.), px(560.)));
        let header = v.debug_bounds("new-project-header").expect("dialog header");
        let content = v.debug_bounds("new-project-body").expect("wizard");
        assert_eq!(content.top(), header.bottom());
        assert!(content.bottom() <= dialog.bottom());
        v.simulate_keystrokes("escape");
        v.run_until_parked();
        v.update(|_, cx| {
            let s = shell.read(cx);
            assert!(s.overlay.modal.is_none());
            assert!(s.home.wizard.is_none());
        });
        assert!(v.debug_bounds("new-project-body").is_none());
        click(&mut v, "main-menu");
        v.simulate_keystrokes("escape");
        v.run_until_parked();
        assert!(v.debug_bounds("workbench-menu").is_none());
        v.update(|w, cx| {
            assert!(
                shell
                    .read(cx)
                    .editor()
                    .expect("editor")
                    .focus_handle(cx)
                    .is_focused(w)
            );
        });
        app.quit();
    }

    fn request(v: &mut VisualTestContext, shell: &Entity<Workbench>) {
        v.update(|_, cx| {
            let editor = shell.read(cx).editor().expect("editor");
            editor.update(cx, |_, cx| {
                cx.emit(EditorContextMenuRequested {
                    position: point(px(1438.), px(896.)),
                    has_selection: false,
                    can_paste: false,
                    has_cursor_jump: true,
                    inline_math: false,
                    minimap: false,
                })
            });
        });
        v.run_until_parked();
    }

    #[test]
    fn editor_popup_has_five_groups_and_inset_selection() {
        let _lane = WORKFLOW.lock();
        let (_dir, app, mut v, shell) = project_window("Hello");
        for light in [false, true] {
            v.update(|_, cx| {
                shell.update(cx, |s, cx| {
                    s.settings.light = light;
                    s.settings.english = light;
                    s.theme = s.settings.theme();
                    s.tr = s.settings.bundle();
                    cx.notify();
                })
            });
            request(&mut v, &shell);
            let card = v.debug_bounds("workbench-menu").expect("editor menu");
            let row = v.debug_bounds("menu-row-0").expect("quick fix");
            let icon = v.debug_bounds("menu-icon-0").expect("bulb");
            let label = v
                .debug_bounds("menu-option-label-0")
                .expect("context actions");
            let keys = v.debug_bounds("menu-shortcut-0").expect("shortcut");
            assert_eq!(card.size.height, px(308.));
            assert!(
                card.size.width >= px(248.)
                    && card.right() <= px(1432.)
                    && card.bottom() <= px(892.),
                "{card:?}"
            );
            assert_eq!(row.size.height, px(26.));
            assert_eq!(row.left() - card.left(), px(6.));
            assert_eq!(row.top() - card.top(), px(6.));
            assert_eq!(icon.left() - card.left(), px(14.));
            assert_eq!(icon.size.width, px(20.));
            assert_eq!(label.left() - card.left(), px(40.));
            assert_eq!(keys.right(), card.right() - px(14.));
            assert!(keys.left() - label.right() >= px(16.));
            v.update(|w, cx| {
                let s = shell.read(cx);
                let menu = &s.overlay.menu.as_ref().expect("active").menu;
                assert_eq!(menu.items.len(), 10);
                assert_eq!(
                    menu.items
                        .iter()
                        .enumerate()
                        .filter_map(|(i, item)| item.divider.then_some(i))
                        .collect::<Vec<_>>(),
                    [1, 4, 7, 9]
                );
                for (item, keys) in menu.items.iter().zip([
                    "Alt+Enter",
                    "Ctrl+X",
                    "Ctrl+C",
                    "Ctrl+V",
                    "F12",
                    "Shift+F12",
                    "F4",
                    "F2",
                    "Alt+Shift+F",
                    "Ctrl+L",
                ]) {
                    assert_eq!(item.shortcut, Some(dialogs::keys(keys)));
                    if item.enabled {
                        assert_eq!(item.leading_ink(s.theme), s.ui().text_secondary);
                    }
                }
                let wash = s.theme.active_surface(s.theme.popup_bg());
                assert!(
                    w.painted_quads()
                        .iter()
                        .any(|q| q.bounds == row.scale(w.scale_factor())
                            && q.corner_radii.top_left == px(4.).scale(w.scale_factor())
                            && q.background == rgb(wash).into())
                );
            });
            v.simulate_keystrokes("down");
            v.run_until_parked();
            v.update(|_, cx| {
                assert_eq!(
                    shell
                        .read(cx)
                        .overlay
                        .menu
                        .as_ref()
                        .expect("active")
                        .menu
                        .selected,
                    Some(4)
                )
            });
            v.simulate_keystrokes("escape");
            v.run_until_parked();
        }
        app.quit();
    }

    #[test]
    fn editor_menu_reaches_real_lsp_methods_and_rejects_changed_selection() {
        let _lane = WORKFLOW.lock();
        let (_dir, app, mut v, shell) = project_window("Hello");
        let notices = std::rc::Rc::new(std::cell::Cell::new(0));
        let _observer = v.update(|_, cx| {
            shell.update(cx, |s, cx| {
                let editor = s.editor().expect("editor");
                editor.update(cx, |e, cx| e.set_lsp_client(None, None, cx));
                let count = notices.clone();
                cx.subscribe(&editor, move |_, _, event: &LspEditorEvent, _| {
                    if matches!(event, LspEditorEvent::LspNotice(_)) {
                        count.set(count.get() + 1);
                    }
                })
            })
        });
        for (i, id) in ["menu-row-0", "menu-row-4", "menu-row-5", "menu-row-7"]
            .into_iter()
            .enumerate()
        {
            request(&mut v, &shell);
            let row = v.debug_bounds(id).expect(id);
            v.simulate_click(row.center(), Default::default());
            v.run_until_parked();
            assert_eq!(notices.get(), i + 1);
        }
        request(&mut v, &shell);
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                let action = s.overlay.menu.as_ref().expect("menu").menu.items[0]
                    .command
                    .clone();
                s.editor()
                    .expect("editor")
                    .update(cx, |v, cx| v.select_all(w, cx));
                s.finish_menu(Some(action), w, cx);
            })
        });
        v.run_until_parked();
        assert_eq!(notices.get(), 4);
        app.quit();
    }
}
