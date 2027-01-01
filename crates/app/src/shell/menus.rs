//! Native menu commands and tab operations share one floating menu.
//! Commands are typed values, so dispatch never holds a stale view or file path.
use super::*;
use typeditor_editor::contracts::EditorSelection;
use typeditor_sidebar::{
    contracts::RowId,
    panels::{Command as FileCommand, FileKind, FileScope},
};

#[derive(Clone)]
pub(super) enum Command {
    Editor(EntityId, EditorSelection, EditorAction),
    MainEntry(PathBuf, PathBuf),
    Welcome(K),
    File(RowId, FileCommand),
    Recent(PathBuf),
    Scope(FileScope),
    LocateCurrent,
    CollapseFiles,
    Create(PathBuf, bool),
    CopyPath(PathBuf),
    Category(settings::Label, Vec<MenuRow>),
    Title(title::MenuCommand),
    Tab(TabId, K),
    Harness(settings::HarnessChoice),
    Attach(FileId, PathBuf),
    PinSelection(motion::SelectionKey),
    Toolbar(surface::RunAction),
}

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
const ROW_HEIGHT: f32 = 26.;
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
pub(super) struct MenuRow {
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
    pub(super) fn shortcut(mut self, key: &str) -> Self {
        self.shortcut = Some(dialogs::keys(key));
        self
    }
    pub fn description(mut self, description: Option<String>) -> Self {
        self.description = description;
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
                .px(px(ROW_PADDING))
                .pt(px(6.))
                .pb(px(4.))
                .line_height(px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(DETAIL_SIZE))
                .text_color(rgb(theme.ui().text_secondary))
                .child(
                    div()
                        .debug_selector(move || format!("menu-heading-label-{i}"))
                        .child(self.label.clone()),
                );
        }
        if let Command::Category(label, _) = self.command {
            return Self::item_frame(("category", i), theme, active, true)
                .debug_selector(move || format!("title-menu-{}", label as usize))
                .role(Role::MenuItem)
                .aria_label(self.label.clone())
                .text_size(px(LABEL_SIZE))
                .line_height(px(18.))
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
        Self::item_frame(("menu-row", i), theme, active, self.enabled)
            .line_height(px(18.))
            .text_color(rgb(theme.ui().text_primary))
            .px(px(ROW_PADDING))
            .gap(px(COLUMN_GAP))
            .text_size(px(LABEL_SIZE))
            .debug_selector(move || format!("menu-row-{i}"))
            .role(Role::MenuItem)
            .aria_label(self.label.clone())
            .when_some(self.description.clone(), |d, description| {
                d.h(px(42.))
                    .tooltip(move |w, cx| Tooltip::new(description.clone()).build(w, cx))
            })
            .when(!self.enabled, |d| {
                d.text_color(rgb(ink))
                    .when_some(self.disabled_hint.clone(), |d, hint| {
                        d.aria_description(hint.clone())
                            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                    })
            })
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
                            .truncate()
                            .text_ellipsis_middle()
                            .child(self.label.clone()),
                    )
                    .when_some(self.description.clone(), |d, text| {
                        d.child(
                            div()
                                .debug_selector(move || format!("menu-description-{i}"))
                                .truncate()
                                .text_size(px(DETAIL_SIZE))
                                .line_height(px(16.))
                                .text_color(rgb(ink))
                                .child(text),
                        )
                    }),
            )
            .when_some(self.shortcut.clone(), |d, keys| {
                d.child(
                    div()
                        .debug_selector(move || format!("menu-shortcut-{i}"))
                        .ml(px(SHORTCUT_GAP - COLUMN_GAP))
                        .flex_shrink_0()
                        .line_height(px(16.))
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

pub(super) struct ContextMenu {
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
        let limits = super::content_bounds(w).inset(px(MENU_MARGIN));
        // Keep the fit rectangle on the device grid so GPUI's snapping cannot
        // move a clamped card into the margin.
        let scale = w.scale_factor();
        let start = (limits.origin * scale).map(|p| p.ceil()) / scale;
        let end = (limits.bottom_right() * scale).map(|p| p.floor()) / scale;
        let padding = px(2. * MENU_INSET);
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
        let height = self
            .items
            .iter()
            .map(|item| {
                let row = if item.description.is_some() {
                    42.
                } else {
                    ROW_HEIGHT
                };
                row + if item.divider { 9. } else { 0. }
            })
            .sum::<f32>()
            + 2. * MENU_INSET;
        let max_height = limits.size.height;
        let gutter = if px(height) > max_height {
            px(10.)
        } else {
            px(0.)
        };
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
            self.items
                .iter()
                .map(|item| item.measured_width(w, cx, columns) + rounding)
                .fold(px(176.), Pixels::max)
        };
        let width = (desired + gutter).ceil().min(limits.size.width);
        let (ambient, contact) = match theme.mode() {
            ThemeMode::Dark => (0.32, 0.18),
            ThemeMode::Light => (0.10, 0.06),
        };
        let body = col()
            .id("menu-body")
            .min_h_0()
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
                                .my(px(4.))
                                .h(px(1.))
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
                            width < desired + gutter && item.enabled && item.description.is_none(),
                            |row| {
                                let label = item.label.clone();
                                row.tooltip(move |w, cx| Tooltip::new(label.clone()).build(w, cx))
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
            .max_h(max_height)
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
        let anchor = self.anchor;
        let above = self.corner == Anchor::BottomLeft;
        let mut card = surface::interactive(card, focus.is_some());
        canvas(
            move |_, w, cx| {
                let available = size(AvailableSpace::MaxContent, AvailableSpace::MaxContent);
                let size = card.layout_as_root(available, w, cx);
                let left = limits.left();
                let top = limits.top();
                let right = (limits.right() - size.width).max(left);
                let bottom = (limits.bottom() - size.height).max(top);
                let (x, y) = if let Some((scroll, index)) = parent {
                    // The parent card prepaints first. Its row bounds are already
                    // in window coordinates and include the parent's motion.
                    let mut row = scroll.bounds_for_item(index).unwrap_or_default();
                    row.origin = w.pixel_snap_point(row.origin + scroll.offset());
                    // GPUI snaps the border and padding separately in layout.
                    let border = w.pixel_snap(px(MENU_BORDER)).max(px(1. / w.scale_factor()));
                    let inset = border + w.pixel_snap(px(MENU_PADDING));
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

pub(super) struct ActiveMenu {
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
    pub(super) fn scope_menu(
        &mut self,
        at: Point<Pixels>,
        scope: FileScope,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let items = [
            (FileScope::MainDag, K::ScopeMainDag),
            (FileScope::ProjectFiles, K::ScopeProjectFiles),
        ]
        .map(|(next, key)| {
            MenuRow::new(self.t(key), None, Command::Scope(next)).checked(scope == next)
        });
        let mut actions = Vec::from(items);
        actions.push(
            MenuRow::new(
                self.t(K::LocateCurrentFile),
                Some("locate-current"),
                Command::LocateCurrent,
            )
            .divider(true),
        );
        actions.push(MenuRow::new(
            self.t(K::CollapseAll),
            Some("collapse-all"),
            Command::CollapseFiles,
        ));
        self.open_menu(ContextMenu::new(at, actions), w, cx);
    }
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
                .unwrap_or_else(|| match item.command {
                    Command::Title(title::MenuCommand::Run(K::StopCompile)) => {
                        self.t(K::WaitingForBuild)
                    }
                    Command::Title(title::MenuCommand::Run(_))
                        if self.session.project.is_none() || self.active().is_none() =>
                    {
                        self.t(K::OpenFile)
                    }
                    Command::Editor(_, _, EditorAction::Preview) => self.t(K::WaitingForLayout),
                    _ => self.t(K::Disabled),
                });
            item.disabled_hint = Some(if reason == self.t(K::Disabled) {
                reason
            } else {
                format!("{} · {reason}", self.t(K::Disabled))
            });
        }
    }

    pub(super) fn open_menu(&mut self, mut menu: ContextMenu, w: &mut Window, cx: &mut Cx) {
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
    pub(super) fn dismiss_menu(&mut self, w: &mut Window, cx: &mut Cx) {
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
    fn finish_menu(&mut self, action: Option<Command>, w: &mut Window, cx: &mut Cx) {
        self.dismiss_menu(w, cx);
        match action {
            Some(Command::File(id, cmd)) => self
                .session
                .sidebar
                .update(cx, |s, cx| s.file_command(id, cmd, w, cx)),
            Some(Command::CopyPath(path)) => {
                cx.write_to_clipboard(ClipboardItem::new_string(path.display().to_string()))
            }
            Some(Command::Recent(path)) => self.open(path, w, cx),
            Some(Command::Scope(scope)) => self.change_scope(scope, cx),
            Some(Command::LocateCurrent) => self.locate_current(w, cx),
            Some(Command::CollapseFiles) => self
                .session
                .sidebar
                .update(cx, |s, cx| s.update_model(cx, |m| m.collapse_files())),
            Some(Command::Create(dir, folder)) => self.new_item(dir, folder, w, cx),
            Some(Command::Editor(id, selection, action)) => {
                self.editor_action(id, selection, action, w, cx)
            }
            Some(Command::Welcome(key)) => self.home_action(key, w, cx),
            Some(Command::MainEntry(root, path)) => {
                if self
                    .session
                    .project
                    .as_ref()
                    .is_some_and(|p| p.root() == root && root.join(p.main()) != path)
                {
                    self.intent(AppIntent::SetMainEntry(path), w, cx);
                }
            }
            Some(Command::Category(..)) => unreachable!("categories open in place"),
            Some(Command::Title(op)) => self.menu_command(&op, w, cx),
            Some(Command::Harness(choice)) => self.select_harness(choice, w, cx),
            Some(Command::Attach(id, path)) => self.attach_file(id, path, w, cx),
            Some(Command::Toolbar(run)) => run(self, w, cx),
            Some(Command::PinSelection(key)) => {
                if self.selection_key(cx) == Some(key) {
                    self.add_to_chat(w, cx)
                }
            }
            Some(Command::Tab(id, key)) => self.tab_action(id, key, w, cx),
            None => {}
        }
    }
    pub(super) fn menu_key(&mut self, key: &str, w: &mut Window, cx: &mut Cx) -> bool {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EditorAction {
    Context,
    Cut,
    Copy,
    Paste,
    Definition,
    References,
    Preview,
    Rename,
    Format,
    Chat,
}

impl EditorAction {
    const GROUPS: [&'static [Self]; 5] = [
        &[Self::Context],
        &[Self::Cut, Self::Copy, Self::Paste],
        &[Self::Definition, Self::References, Self::Preview],
        &[Self::Rename, Self::Format],
        &[Self::Chat],
    ];

    fn row(
        self,
        s: &Workbench,
        editor: EntityId,
        selection: EditorSelection,
        event: &EditorContextMenuRequested,
    ) -> MenuRow {
        let localized = |zh: &str, en: &str| {
            if s.settings.english {
                en.to_owned()
            } else {
                zh.to_owned()
            }
        };
        let (label, icon, keys) = match self {
            Self::Context => (
                localized("显示快速修复", "Show Context Actions"),
                "lightbulb",
                "Alt+Enter",
            ),
            Self::Cut => (s.t(K::Cut), "cut", "Ctrl+X"),
            Self::Copy => (s.t(K::Copy), "copy", "Ctrl+C"),
            Self::Paste => (s.t(K::Paste), "paste", "Ctrl+V"),
            Self::Definition => (localized("转到定义", "Go to Definition"), "external", "F12"),
            Self::References => (
                localized("查找引用", "Find References"),
                "link",
                "Shift+F12",
            ),
            Self::Preview => (
                localized("跳转到预览", "Jump to Preview"),
                "locate-current",
                "F4",
            ),
            Self::Rename => (localized("重命名符号", "Rename Symbol"), "write", "F2"),
            Self::Format => (s.t(K::FormatDocument), "format", "Alt+Shift+F"),
            Self::Chat => (s.t(K::AddToChat), "agent", "Ctrl+L"),
        };
        let reason = match self {
            Self::Cut | Self::Copy if !event.has_selection => {
                Some(localized("请先选择文本", "Select text first"))
            }
            Self::Paste if !event.can_paste => {
                Some(localized("剪贴板中没有可粘贴的文本", "No text to paste"))
            }
            Self::Preview if !event.has_cursor_jump => Some(s.t(K::WaitingForLayout)),
            Self::Format | Self::Cut | Self::Paste | Self::Rename | Self::Context
                if s.session.closing.is_some() =>
            {
                Some(localized("文档正在关闭", "Document is closing"))
            }
            _ => None,
        };
        let mut row = MenuRow::new(label, Some(icon), Command::Editor(editor, selection, self))
            .shortcut(keys)
            .enabled(reason.is_none());
        row.disabled_hint = reason;
        row
    }
}

impl Workbench {
    pub(super) fn editor_menu(
        &mut self,
        editor: &Editor,
        e: &EditorContextMenuRequested,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let selection = editor.read(cx).selection();
        let items = EditorAction::GROUPS.into_iter().flat_map(|group| {
            group.iter().enumerate().map(|(i, action)| {
                action
                    .row(self, editor.entity_id(), selection, e)
                    .divider(i == 0)
            })
        });
        let mut menu = ContextMenu::new(e.position, items);
        menu.selected = menu.items.iter().position(|row| row.enabled);
        self.open_menu(menu, w, cx)
    }

    fn editor_action(
        &mut self,
        id: EntityId,
        selection: EditorSelection,
        action: EditorAction,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(editor) = self
            .editor()
            .filter(|e| e.entity_id() == id && e.read(cx).selection() == selection)
        else {
            return;
        };
        if self.session.closing.is_some() || editor.read(cx).is_composing(cx) {
            return;
        }
        // EditorView owns the live LSP binding and its unavailable-service notice.
        match action {
            EditorAction::Chat => self.add_to_chat(w, cx),
            EditorAction::Context => editor.update(cx, |v, cx| v.trigger_code_actions(w, cx)),
            EditorAction::Copy => editor.update(cx, |v, cx| v.copy(cx)),
            EditorAction::Cut => editor.update(cx, |v, cx| v.cut(w, cx)),
            EditorAction::Paste => editor.update(cx, |v, cx| v.paste(w, cx)),
            EditorAction::Definition => editor.update(cx, |v, cx| v.goto_definition(w, cx)),
            EditorAction::References => editor.update(cx, |v, cx| v.find_references(w, cx)),
            EditorAction::Preview => editor.update(cx, |v, cx| v.request_jump_to_preview(cx)),
            EditorAction::Rename => editor.update(cx, |v, cx| v.start_rename(w, cx)),
            EditorAction::Format => editor.update(cx, |v, cx| {
                v.format_document(w, cx);
            }),
        }
    }
    fn creation_rows(&self, dir: &Path, divider: bool) -> [MenuRow; 2] {
        [
            (K::NewFile, "new-file", false),
            (K::NewFolder, "new-folder", true),
        ]
        .map(|(key, icon, folder)| {
            MenuRow::new(
                self.t(key),
                Some(icon),
                Command::Create(dir.to_owned(), folder),
            )
            .divider(divider && !folder)
        })
    }

    pub(super) fn create_menu(&mut self, position: Point<Pixels>, w: &mut Window, cx: &mut Cx) {
        if let Some(tree) = self.explorer() {
            let rows = self.creation_rows(&tree.root, false);
            self.open_menu(ContextMenu::new(position, rows), w, cx);
        }
    }

    pub(super) fn file_menu(
        &mut self,
        position: Point<Pixels>,
        id: RowId,
        kind: FileKind,
        path: &Path,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let folder = kind == FileKind::Folder;
        let dir = if folder {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        let row = |key, glyph, cmd| MenuRow::new(self.t(key), Some(glyph), cmd);
        let file = |key, glyph, cmd| row(key, glyph, Command::File(id, cmd));
        let mut items = vec![if folder {
            file(K::ToggleFolder, "expand-selected", FileCommand::Enter)
        } else {
            file(K::Open, "external", FileCommand::Enter)
        }];
        if kind == FileKind::Typst {
            items.push(file(K::SetMainEntry, "pin", FileCommand::SetMain));
        }
        items.extend(self.creation_rows(dir, true));
        items.extend([
            row(K::CopyPath, "copy", Command::CopyPath(path.to_owned())).divider(true),
            file(K::CopyRelativePath, "copy", FileCommand::Copy),
            file(K::RevealInFileManager, "external", FileCommand::Reveal),
            file(K::CollapseAll, "collapse-all", FileCommand::CollapseAll).divider(true),
        ]);
        self.open_menu(ContextMenu::new(position, items), w, cx)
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
    use super::super::tests::{WORKFLOW, project_window};
    use super::*;
    use std::prelude::v1::test;
    use typeditor_editor::contracts::LspEditorEvent;

    fn click(v: &mut VisualTestContext, id: &'static str) {
        let center = v.debug_bounds(id).expect(id).center();
        v.simulate_click(center, Default::default());
        v.run_until_parked();
    }

    #[test]
    fn hamburger_exposes_all_six_groups_and_opens_about_from_welcome() {
        use settings::Label;
        use title::MenuCommand::{About, Run};
        static FILE: std::sync::LazyLock<String> =
            std::sync::LazyLock::new(|| format!("title-menu-{}", Label::MenuFile as usize));
        static HELP: std::sync::LazyLock<String> =
            std::sync::LazyLock::new(|| format!("title-menu-{}", Label::MenuHelp as usize));
        let _lane = WORKFLOW.lock();
        let mut settings = Settings::default();
        settings.reduce = true;
        let (app, mut v, shell) =
            super::super::tests::welcome_window(settings, size(px(1024.), px(680.)));
        click(&mut v, "main-menu");
        let root = v.debug_bounds("workbench-menu").expect("categories");
        let file = v.debug_bounds(&FILE).expect("File");
        assert_eq!(file.size.height, px(ROW_HEIGHT));
        assert!(v.debug_bounds("menu-flyout").is_none());
        v.update(|_, cx| {
            let s = shell.read(cx);
            let menu = &s.overlay.menu.as_ref().expect("main menu").menu;
            assert_eq!(menu.items.len(), 6);
            for (row, (name, count)) in menu.items.iter().zip([
                ("文件", 7),
                ("编辑", 4),
                ("查看", 10),
                ("转到", 7),
                ("编译", 6),
                ("帮助", 3),
            ]) {
                assert_eq!(row.label, name);
                let Command::Category(_, items) = &row.command else {
                    panic!("expected category")
                };
                assert_eq!(items.len(), count);
                assert!(items.iter().all(|r| matches!(r.command, Command::Title(_))));
            }
        });
        v.simulate_mouse_move(file.center(), None, Default::default());
        v.run_until_parked();
        let child = v.debug_bounds("menu-flyout").expect("File flyout");
        assert_eq!(child.left(), root.right());
        assert_eq!(
            v.debug_bounds("menu-row-0").expect("Open folder").top(),
            file.top()
        );
        v.update(|_, cx| {
            let menu = &shell.read(cx).overlay.menu.as_ref().expect("menu").menu;
            let first = &menu.flyout.as_ref().expect("File").items[0];
            assert!(first.enabled && matches!(first.command, Command::Title(Run(K::OpenFolder))));
            assert!(first.label.contains("打开文件夹"));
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
        use settings::Label::*;
        static CATEGORIES: std::sync::LazyLock<[String; 6]> = std::sync::LazyLock::new(|| {
            [MenuFile, MenuEdit, MenuView, MenuGo, MenuBuild, MenuHelp]
                .map(|label| format!("title-menu-{}", label as usize))
        });
        let _lane = WORKFLOW.lock();
        let mut settings = Settings::default();
        settings.reduce = true;
        let (app, mut v, _) =
            super::super::tests::welcome_window(settings, size(px(1024.), px(680.)));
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
            let content = super::super::content_bounds(w);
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
                menu.anchor.x = super::super::content_bounds(w).right() - px(10.);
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
