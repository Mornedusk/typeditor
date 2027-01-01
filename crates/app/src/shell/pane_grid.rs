//! Solve preferred pane widths in content pixels. Each dock owns one extra gap
//! while the center always reserves both outside gutters.
use super::{LayoutPreset, METRICS, content_bounds, resize::Dock};
use typeditor_sidebar::panels::{Placement, SidebarModel};
use typeditor_theme::contracts::{ISLAND_GAP as GAP, ThemeProvider};
use typeditor_theme::contracts::{PANE_PADDING_X, WORKSPACE_MIN_HEIGHT};

fn snap(x: f32, scale: f32) -> f32 {
    (x * scale).round() / scale
}

pub(super) const SWITCHER_HEIGHT: f32 = 36.;
pub(super) const WRITE_HEADER_HEIGHT: f32 = 48.;
pub(super) const MIN_ASSISTANT: f32 = 260.;

impl Dock {
    // Resolve preferences against the window content before applying the grid's
    // temporary space constraints. Only a user drag writes a pixel preference.
    fn preferred(self, settings: &super::Settings, width: f32, height: f32) -> f32 {
        match self {
            Self::Sidebar => settings
                .sidebar_width
                .unwrap_or((width * 0.165).clamp(METRICS.sidebar_width, 340.)),
            Self::Assistant => settings
                .assistant_width
                .unwrap_or((width * 0.24).clamp(320., 480.)),
            Self::Drawer => settings
                .drawer_height
                .unwrap_or((height * 0.26).clamp(METRICS.drawer_height, 320.)),
        }
    }

    pub(super) fn set_size(self, settings: &mut super::Settings, value: Option<f32>) {
        match self {
            Self::Sidebar => settings.sidebar_width = value,
            Self::Assistant => settings.assistant_width = value,
            Self::Drawer => settings.drawer_height = value,
        }
    }
}
#[derive(Clone, Copy)]
pub(super) enum Axis {
    Vertical,
    Horizontal,
}
#[derive(Clone, Copy)]
pub(super) struct Channel {
    pub axis: Axis,
    pub hit: f32,
    pub ink_offset: f32,
    pub thickness: f32,
    pub span_start: f32,
    pub span_len: f32,
    pub dock: Option<Dock>,
    pub grip: Grip,
}
impl Channel {
    fn between(
        scale: f32,
        a: f32,
        b: f32,
        start: f32,
        end: f32,
        dock: Option<Dock>,
        grip: Grip,
    ) -> Self {
        let midpoint = (a + b) * 0.5;
        let thickness = snap(2., scale);
        let hit = snap(midpoint - GRIP * 0.5, scale);
        let inset = snap(PANE_PADDING_X, scale);
        Self {
            axis: if dock == Some(Dock::Drawer) {
                Axis::Horizontal
            } else {
                Axis::Vertical
            },
            hit,
            ink_offset: snap(midpoint - thickness * 0.5, scale) - hit,
            thickness,
            span_start: start + inset,
            span_len: (end - start - 2. * inset).max(0.),
            dock,
            grip,
        }
    }
}
pub(super) const GRIP: f32 = 8.;
const PAIR_MIN: f32 = METRICS.editor_min_width + METRICS.preview_min_width + 3. * GAP;
#[derive(Clone, Copy, Default)]
pub(super) enum Center {
    #[default]
    Editor,
    Preview,
    Switcher,
    Write(Option<f32>),
    Pair(Split),
}
#[derive(Clone, Copy)]
pub(super) struct Grip {
    pub initial: f32,
    pub min: f32,
    pub max: f32,
}
#[derive(Clone, Copy)]
pub(super) struct Split {
    pub editor: f32,
    pub usable: f32,
    pub grip: Grip,
}
pub(super) fn split_width(available: f32, fraction: f32) -> f32 {
    (available * fraction).clamp(
        METRICS.editor_min_width,
        (available - METRICS.preview_min_width).max(METRICS.editor_min_width),
    )
}
#[derive(Clone, Copy, Default)]
pub(super) struct PaneGrid {
    sidebar_max: f32,
    pub sidebar_width: f32,
    assistant_max: f32,
    pub assistant_width: f32,
    pub assistant_docked: bool,
    pub center: f32,
    available: f32,
    pub dock: f32,
    pub overlay: bool,
    pub assistant_slot: f32,
    pub panes: Center,
    pub preview_slot: f32,
    height: f32,
    scale: f32,
    pub inset: f32,
    pub gap: f32,
    pub rail: f32,
    pub drawer_overlay: bool,
    drawer_max: f32,
    pub drawer_slot: f32,
    pub drawer_height: f32,
}

impl PaneGrid {
    fn solve(
        width: f32,
        preset: LayoutPreset,
        preview: bool,
        sidebar: Placement,
        assistant: Option<f32>,
        priority: Option<Dock>,
    ) -> Self {
        let split = preset == LayoutPreset::Split;
        let available = (width
            - if split {
                METRICS.activity_rail_width
            } else {
                0.
            })
        .max(0.);
        let overlay = (available - 2. * GAP).max(0.);
        let center_min = match preset {
            LayoutPreset::Review => METRICS.preview_min_width,
            LayoutPreset::Split | LayoutPreset::Write if preview => PAIR_MIN - 2. * GAP,
            _ => METRICS.editor_min_width,
        };
        let room = overlay - center_min;
        let assistant_docked = room >= MIN_ASSISTANT + GAP;
        let right = assistant.is_some() && assistant_docked;
        let mut sidebar_max = (room - GAP - if right { MIN_ASSISTANT + GAP } else { 0. }).max(0.);
        if !assistant_docked && assistant.is_some() {
            sidebar_max = 0.;
        }
        let left = split && sidebar.occupied_width() > 0. && sidebar_max >= SidebarModel::MIN_WIDTH;
        let assistant_max = if assistant_docked {
            room - GAP
                - if left {
                    SidebarModel::MIN_WIDTH + GAP
                } else {
                    0.
                }
        } else {
            overlay
        };
        let mut a = assistant.unwrap_or_default().min(assistant_max);
        let mut b = sidebar.width.min(if left { sidebar_max } else { overlay });
        if left && right {
            let excess = (a + b - (room - 2. * GAP)).max(0.);
            if excess > 0. {
                let slack = b - SidebarModel::MIN_WIDTH;
                let shrink = match priority {
                    Some(Dock::Sidebar) => 0.,
                    Some(Dock::Assistant) => excess,
                    _ => excess * slack / (slack + a - MIN_ASSISTANT).max(f32::EPSILON),
                };
                b -= shrink;
                a -= excess - shrink;
            }
        }
        let center = available - if left { b + GAP } else { 0. } - if right { a + GAP } else { 0. };
        Self {
            rail: width - available,
            sidebar_max,
            sidebar_width: b,
            assistant_max,
            assistant_width: a,
            assistant_docked,
            center,
            available,
            ..Default::default()
        }
    }
    pub fn slot(self, dock: Dock) -> f32 {
        let content = match dock {
            Dock::Assistant => self.assistant_width,
            Dock::Drawer => self.drawer_height,
            Dock::Sidebar => self.sidebar_width,
        };
        content + GAP
    }
    pub fn grip(self, dock: Dock) -> Grip {
        match dock {
            Dock::Sidebar => Grip {
                initial: self.dock - self.gap,
                min: SidebarModel::MIN_WIDTH,
                max: self.sidebar_max,
            },
            Dock::Assistant => Grip {
                initial: self.assistant_slot - self.gap,
                min: MIN_ASSISTANT,
                max: self.assistant_max,
            },
            Dock::Drawer => Grip {
                initial: self.drawer_slot - self.gap,
                min: METRICS.drawer_min_height,
                max: self.drawer_max,
            },
        }
    }
    pub fn channels(self, m: &super::motion::WorkbenchMotion) -> Vec<Channel> {
        let mut channels = Vec::with_capacity(4);
        let start = self.rail + self.dock;
        let end = start + self.center;
        let inset = self.inset;
        let top = inset
            + match self.panes {
                Center::Switcher => SWITCHER_HEIGHT,
                Center::Write(None) => WRITE_HEADER_HEIGHT,
                _ => 0.,
            };
        let bottom = self.height - inset;
        let top_bottom = bottom
            - if self.drawer_overlay {
                0.
            } else {
                self.drawer_slot
            };
        if !self.overlay
            && m.sidebar_dock.effectively_open()
            && self.dock >= snap(SidebarModel::MIN_WIDTH + GAP, self.scale)
        {
            channels.push(Channel::between(
                self.scale,
                start,
                start + self.gap,
                top,
                top_bottom,
                Some(Dock::Sidebar),
                self.grip(Dock::Sidebar),
            ));
        }
        if !self.overlay
            && m.preview_dock.effectively_open()
            && !m.preview_dock.is_active()
            && let Center::Pair(split) = self.panes
        {
            let edge = start + self.gap + split.editor;
            channels.push(Channel::between(
                self.scale,
                edge,
                edge + self.gap,
                top,
                top_bottom,
                None,
                split.grip,
            ));
        }
        if self.assistant_docked
            && m.assistant_dock.effectively_open()
            && self.assistant_slot >= snap(MIN_ASSISTANT + GAP, self.scale)
        {
            channels.push(Channel::between(
                self.scale,
                end - self.gap,
                end,
                top,
                top_bottom,
                Some(Dock::Assistant),
                self.grip(Dock::Assistant),
            ));
        }
        if !self.drawer_overlay
            && !self.overlay
            && m.drawer_dock.effectively_open()
            && self.drawer_slot >= snap(METRICS.drawer_min_height + GAP, self.scale)
        {
            channels.push(Channel::between(
                self.scale,
                top_bottom,
                top_bottom + self.gap,
                start + self.gap,
                end - self.gap,
                Some(Dock::Drawer),
                self.grip(Dock::Drawer),
            ));
        }
        channels
    }
    /// Resolve outer edges once in device pixels. All lengths used by flex layout
    /// and all channel midpoints are differences of those same boundaries.
    fn snap_edges(&mut self, scale: f32) {
        self.scale = scale;
        let snap = |value| snap(value, scale);
        self.gap = snap(GAP);
        self.inset = snap(typeditor_theme::tokens::FRAME_INSET_Y);
        self.height = snap(self.height);
        let right = snap(self.rail + self.available)
            - if self.assistant_docked {
                snap(self.assistant_slot)
            } else {
                0.
            };
        // At 125% the rail ends on a half pixel. Resolve it once so GPUI
        // and every channel share the same origin for the snapped dock.
        self.rail = snap(self.rail);
        self.dock = snap(self.dock);
        self.center = right - (self.rail + self.dock);
        self.assistant_slot = snap(self.assistant_slot);
        self.sidebar_width = (snap(self.sidebar_width + GAP) - self.gap).max(0.);
        self.assistant_width = (snap(self.assistant_width + GAP) - self.gap).max(0.);
        self.preview_slot = snap(self.preview_slot);
        self.drawer_slot = snap(self.drawer_slot);
        self.drawer_height = snap(self.drawer_height + GAP) - self.gap;
        match &mut self.panes {
            Center::Pair(split) => {
                split.editor = self.center - 2. * self.gap - self.preview_slot;
                split.usable = self.center - 3. * self.gap;
                split.grip.initial = split.editor;
            }
            Center::Write(Some(width)) => *width = snap(*width),
            _ => {}
        }
    }
    pub fn workspace_size(self) -> (f32, f32) {
        (self.rail + self.dock + self.center, self.height)
    }
    pub fn fits_pair(self) -> bool {
        self.center >= PAIR_MIN
    }
    fn preview_target(self, layout: &super::LayoutState, font: f32) -> f32 {
        let usable = self.center - 3. * GAP;
        let editor = match layout.preset {
            LayoutPreset::Split if layout.preview_visible && self.fits_pair() => {
                split_width(usable, layout.fraction)
            }
            LayoutPreset::Write if layout.temporary && self.fits_pair() => {
                split_width(usable, METRICS.editor_fraction)
                    .min((font * 48. + 110.).max(METRICS.editor_min_width))
            }
            _ => return 0.,
        };
        usable - editor + GAP
    }
    /// Solve paint and drag geometry against this frame's actual slots,
    /// independently of the preferred sizes that drive motion targets.
    fn allocate(
        &mut self,
        layout: &super::LayoutState,
        motion: &super::motion::WorkbenchMotion,
        font: f32,
    ) {
        self.drawer_slot = motion.drawer_dock.value().min(self.drawer_max + GAP);
        self.overlay = motion.sidebar_float.mounted();
        self.assistant_slot = motion.assistant_dock.value().min(self.available);
        let remaining = self.available
            - if self.assistant_docked {
                self.assistant_slot
            } else {
                0.
            };
        self.dock = motion.sidebar_dock.value().min(remaining);
        self.center = remaining - self.dock;
        let usable = self.center - 3. * GAP;
        self.preview_slot = motion
            .preview_dock
            .value()
            .min((self.center - 2. * GAP - METRICS.editor_min_width).max(0.));
        let editor = (self.center - 2. * GAP - self.preview_slot).max(0.);
        self.panes = match layout.preset {
            LayoutPreset::Review => Center::Preview,
            LayoutPreset::Write => Center::Write(if layout.temporary && !self.fits_pair() {
                None
            } else {
                Some((font * 48. + 110.).min(editor))
            }),
            LayoutPreset::Split if !self.fits_pair() && layout.preview_visible => Center::Switcher,
            LayoutPreset::Split if self.preview_slot <= 0.001 => Center::Editor,
            LayoutPreset::Split => Center::Pair(Split {
                editor,
                usable,
                grip: Grip {
                    initial: editor,
                    min: METRICS.editor_min_width,
                    max: usable - METRICS.preview_min_width,
                },
            }),
        };
    }
}

impl super::Workbench {
    pub(super) fn solve_grid(&mut self, w: &mut super::Window, cx: &mut super::Cx) {
        let size = content_bounds(w).size;
        let layout = &self.layout;
        let project = self.session.project.is_some();
        let preview = project
            && match layout.preset {
                LayoutPreset::Write => layout.temporary,
                LayoutPreset::Split => layout.preview_visible,
                LayoutPreset::Review => true,
            };
        let old = layout.grid;
        let width = f32::from(size.width);
        let height = f32::from(size.height);
        let preferred = |dock: Dock| dock.preferred(&self.settings, width, height);
        let sidebar = self.session.sidebar.read(cx).model().preferred_placement();
        let mut grid = PaneGrid::solve(
            width,
            if project {
                layout.preset
            } else {
                LayoutPreset::Split
            },
            preview,
            Placement {
                width: preferred(Dock::Sidebar),
                ..sidebar
            },
            self.assistant.open.then(|| preferred(Dock::Assistant)),
            layout.resize.and_then(super::resize::Resize::dock),
        );
        let side_width = grid.sidebar_width.max(SidebarModel::MIN_WIDTH);
        if old.sidebar_max != grid.sidebar_max || old.center == 0. || sidebar.width != side_width {
            self.session.sidebar.update(cx, |side, cx| {
                side.update_model(cx, |m| {
                    m.fit(grid.sidebar_max);
                    m.resize(side_width);
                })
            });
        }
        grid.assistant_docked &= project;
        if !self.assistant.open {
            grid.assistant_width = old.assistant_width;
        }
        grid.height = (height
            - METRICS.title_bar_height
            - if project && layout.preset == LayoutPreset::Write {
                0.
            } else {
                METRICS.status_bar_height
            }
            - if self.session.project.as_ref().is_some_and(|p| p.missing) {
                28.
            } else {
                0.
            })
        .max(0.);
        let space = grid.height - WORKSPACE_MIN_HEIGHT - GAP;
        grid.drawer_overlay = space < METRICS.drawer_min_height;
        grid.drawer_max = space.max(METRICS.drawer_min_height);
        grid.drawer_height =
            preferred(Dock::Drawer).clamp(METRICS.drawer_min_height, grid.drawer_max);
        let font = self.settings.editor_theme().metrics().editor_font_size;
        let target = if project {
            grid.preview_target(layout, font)
        } else {
            0.
        };
        let resizing =
            old.available != grid.available || old.height != grid.height || layout.resize.is_some();
        if resizing || !project || layout.preset == LayoutPreset::Review {
            self.motion.preview_dock.snap(target)
        } else {
            self.motion.preview_dock.dock(
                target,
                self.settings.reduce || cx.reduce_motion() || !w.is_visible(),
            );
        }
        self.layout.grid = grid;
        self.sync_motion(w, cx);
        grid.allocate(
            &self.layout,
            &self.motion,
            self.settings.editor_theme().metrics().editor_font_size,
        );
        grid.snap_edges(w.scale_factor());
        self.layout.grid = grid;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_dock_defaults_migrate_once_and_custom_sizes_are_preserved() {
        let dir = crate::shell::tests::Temp::new();
        let path = dir.0.join("settings.json");
        let load = || crate::shell::Settings::load_from(path.clone());
        for width in [340., 412.] {
            std::fs::write(&path, serde_json::json!({
                "sidebar_width":240., "assistant_width":width, "drawer_height":METRICS.drawer_height
            }).to_string()).unwrap();
            let mut settings = load();
            assert_eq!(
                (settings.sidebar_width, settings.drawer_height),
                (None, None)
            );
            for (w, auto) in [(1680., 403.2), (1920., 460.8), (2560., 480.)] {
                let expected = if width == 340. { auto } else { width };
                assert!((Dock::Assistant.preferred(&settings, w, 1080.) - expected).abs() < 0.001);
            }
            settings.assistant_width = Some(340.);
            std::fs::write(&path, serde_json::to_vec(&settings).unwrap()).unwrap();
            assert_eq!(load().assistant_width, Some(340.));
        }
    }

    #[test]
    fn automatic_dock_sizes_track_the_viewport_until_dragged_and_resume_on_reset() {
        let mut settings = crate::shell::Settings::default();
        let panels = [Dock::Sidebar, Dock::Assistant, Dock::Drawer];
        let windows = [
            (1280., 720., [240., 320., 187.2]),
            (1680., 1050., [277.2, 403.2, 273.]),
            (1920., 1080., [316.8, 460.8, 280.8]),
            (2560., 1440., [340., 480., 320.]),
        ];
        for manual in [None, Some([385., 540., 367.]), None] {
            for (i, dock) in panels.into_iter().enumerate() {
                dock.set_size(&mut settings, manual.map(|values| values[i]));
            }
            for (width, height, auto) in windows {
                for (dock, expected) in panels.into_iter().zip(manual.unwrap_or(auto)) {
                    let actual = dock.preferred(&settings, width, height);
                    assert!(
                        (actual - expected).abs() < 0.001,
                        "{width}×{height}: {actual} vs {expected}"
                    );
                }
            }
        }
        assert_eq!(METRICS.editor_fraction, 0.5);
    }

    #[test]
    fn four_panes_reserve_gaps_and_shrink_only_to_usable_limits() {
        let grid = |w, priority| {
            PaneGrid::solve(
                w,
                LayoutPreset::Split,
                true,
                Placement {
                    visible: true,
                    pinned: true,
                    width: 600.,
                },
                Some(700.),
                priority,
            )
        };
        let g = grid(1600., None);
        assert_eq!((g.sidebar_max, g.assistant_max), (548., 624.));
        assert!((g.sidebar_width + g.assistant_width - 808.).abs() < 0.001);
        assert_eq!(grid(1600., Some(Dock::Sidebar)).sidebar_width, 548.);
        assert_eq!(grid(1600., Some(Dock::Assistant)).assistant_width, 624.);
        let g = grid(1236., None);
        assert_eq!(
            (g.sidebar_width, g.assistant_width, g.center),
            (184., 260., 738.)
        );
        let g = grid(1235., None);
        assert!(g.sidebar_max < 184. && g.assistant_docked);
        let g = grid(510., None);
        assert!(!g.assistant_docked);
        assert_eq!(
            (g.sidebar_width, g.assistant_width, g.center),
            (456., 456., 468.)
        );
    }
}
