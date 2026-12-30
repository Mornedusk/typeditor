//! Solve preferred pane widths in content pixels. Each dock owns one extra gap
//! while the center always reserves both outside gutters.
use super::{LayoutPreset, METRICS, resize::Dock};
use typeditor_sidebar::panels::{Placement, SidebarModel};
use typeditor_theme::contracts::{ISLAND_GAP as GAP, ThemeProvider};

pub(super) const DEFAULT_ASSISTANT: f32 = 340.;
pub(super) const MIN_ASSISTANT: f32 = 260.;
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
    pub reset: Option<f32>,
    pub offset: f32,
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
                initial: self.dock - GAP,
                min: SidebarModel::MIN_WIDTH,
                max: self.sidebar_max,
                reset: Some(METRICS.sidebar_width),
                offset: 0.,
            },
            Dock::Assistant => Grip {
                initial: self.assistant_slot - GAP,
                min: MIN_ASSISTANT,
                max: self.assistant_max,
                reset: Some(DEFAULT_ASSISTANT),
                offset: -GRIP * 0.5,
            },
            Dock::Drawer => Grip {
                initial: self.drawer_slot - GAP,
                min: METRICS.drawer_min_height,
                max: self.drawer_max,
                reset: None,
                offset: self.drawer_slot - GRIP * 0.5,
            },
        }
    }
    pub fn fits_pair(self) -> bool {
        self.center >= PAIR_MIN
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
        self.panes = match layout.preset {
            LayoutPreset::Review => Center::Preview,
            LayoutPreset::Write => {
                let preferred = font * 48. + 110.;
                Center::Write(if !layout.temporary {
                    Some(preferred.min((self.center - 2. * GAP).max(0.)))
                } else if self.fits_pair() {
                    Some(
                        split_width(usable, METRICS.editor_fraction)
                            .min(preferred.max(METRICS.editor_min_width)),
                    )
                } else {
                    None
                })
            }
            LayoutPreset::Split if !layout.preview_visible => Center::Editor,
            LayoutPreset::Split if !self.fits_pair() => Center::Switcher,
            LayoutPreset::Split => {
                let editor = split_width(usable, layout.fraction);
                Center::Pair(Split {
                    editor,
                    usable,
                    grip: Grip {
                        initial: editor,
                        min: METRICS.editor_min_width,
                        max: usable - METRICS.preview_min_width,
                        reset: Some(usable * METRICS.editor_fraction),
                        offset: editor + 1.5 * GAP - GRIP * 0.5,
                    },
                })
            }
        };
    }
}

impl super::Workbench {
    pub(super) fn solve_grid(&mut self, w: &mut super::Window, cx: &mut super::Cx) {
        let size = w.viewport_size();
        let layout = &self.layout;
        let project = self.session.project.is_some();
        let preview = project
            && match layout.preset {
                LayoutPreset::Write => layout.temporary,
                LayoutPreset::Split => layout.preview_visible,
                LayoutPreset::Review => true,
            };
        let old = layout.grid;
        let mut grid = PaneGrid::solve(
            f32::from(size.width),
            if project {
                layout.preset
            } else {
                LayoutPreset::Split
            },
            preview,
            self.session.sidebar.read(cx).model().preferred_placement(),
            self.assistant.open.then_some(self.settings.assistant_width),
            layout.resize.and_then(super::resize::Resize::dock),
        );
        if old.sidebar_max != grid.sidebar_max || old.center == 0. {
            self.session.sidebar.update(cx, |side, cx| {
                side.update_model(cx, |m| m.fit(grid.sidebar_max))
            });
        }
        grid.assistant_docked &= project;
        if !self.assistant.open {
            grid.assistant_width = old.assistant_width;
        }
        grid.drawer_max =
            (f32::from(size.height) - METRICS.title_bar_height - METRICS.status_bar_height).max(0.)
                * METRICS.drawer_max_fraction;
        grid.drawer_height = self.session.drawer.height.min(grid.drawer_max);
        self.layout.grid = grid;
        self.sync_motion(w, cx);
        grid.allocate(
            &self.layout,
            &self.motion,
            self.settings.editor_theme().metrics().editor_font_size,
        );
        self.layout.grid = grid;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        assert_eq!((g.sidebar_max, g.assistant_max), (550., 626.));
        assert!((g.sidebar_width + g.assistant_width - 810.).abs() < 0.001);
        assert_eq!(grid(1600., Some(Dock::Sidebar)).sidebar_width, 550.);
        assert_eq!(grid(1600., Some(Dock::Assistant)).assistant_width, 626.);
        let g = grid(1234., None);
        assert_eq!(
            (g.sidebar_width, g.assistant_width, g.center),
            (184., 260., 738.)
        );
        let g = grid(1233., None);
        assert!(g.sidebar_max < 184. && g.assistant_docked);
        let g = grid(510., None);
        assert!(!g.assistant_docked);
        assert_eq!(
            (g.sidebar_width, g.assistant_width, g.center),
            (458., 458., 470.)
        );
    }
}
