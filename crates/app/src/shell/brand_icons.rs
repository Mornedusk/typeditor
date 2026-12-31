//! Harness artwork owns its colors. Only the generic assistant glyph is tinted.
use super::chrome;
use gpui::{
    App, Asset, AssetLogger, DevicePixels, Div, ParsedSvg, RenderImage, SvgSize, Window, div, img,
    prelude::*, px, size,
};
use std::sync::{Arc, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Mark {
    Antigravity,
    Codex,
    CodexLight,
    Dsh,
    DshDark,
}

impl Mark {
    // The switcher has only a glyph key. A profile's adapter, when present,
    // takes precedence over any stale or user-supplied icon metadata.
    fn lookup(adapter_id: &str, icon_id: &str) -> Option<Self> {
        match (adapter_id, icon_id) {
            ("agy" | "antigravity", _) | ("", "harness-agy") => Some(Self::Antigravity),
            ("codex", _) | ("", "harness-codex") => Some(Self::Codex),
            ("dsh", _) | ("", "harness-dsh") => Some(Self::Dsh),
            _ => None,
        }
    }

    fn for_theme(self, is_light: bool) -> Self {
        match self {
            Self::Codex if is_light => Self::CodexLight,
            Self::Dsh if !is_light => Self::DshDark,
            _ => self,
        }
    }

    fn artwork(self) -> (&'static [u8], &'static OnceLock<Result<ParsedSvg, String>>) {
        static AGY: OnceLock<Result<ParsedSvg, String>> = OnceLock::new();
        static CODEX: OnceLock<Result<ParsedSvg, String>> = OnceLock::new();
        static CODEX_LIGHT: OnceLock<Result<ParsedSvg, String>> = OnceLock::new();
        static DSH: OnceLock<Result<ParsedSvg, String>> = OnceLock::new();
        static DSH_DARK: OnceLock<Result<ParsedSvg, String>> = OnceLock::new();
        const WHALE: &str = include_str!("../../assets/icons/brand-dsh.svg");
        match self {
            Self::Antigravity => (include_bytes!("../../assets/icons/brand-agy.svg"), &AGY),
            Self::Codex => (include_bytes!("../../assets/icons/brand-codex.svg"), &CODEX),
            Self::CodexLight => (
                include_bytes!("../../assets/icons/brand-codex-light.svg"),
                &CODEX_LIGHT,
            ),
            Self::Dsh => (WHALE.as_bytes(), &DSH),
            Self::DshDark => {
                // Keep one silhouette. The selected dark row needs a brighter cobalt.
                static NIGHT: OnceLock<String> = OnceLock::new();
                let svg = NIGHT.get_or_init(|| WHALE.replace("url(#cobalt)", "url(#night)"));
                (svg.as_bytes(), &DSH_DARK)
            }
        }
    }
}

/// GPUI caches by artwork and physical size, sharing unchanged marks across themes.
impl Asset for Mark {
    type Source = (Self, DevicePixels);
    type Output = Result<Arc<RenderImage>, String>;

    fn load(
        (mark, edge): Self::Source,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move {
            let (bytes, cache) = mark.artwork();
            let svg = cache
                .get_or_init(|| renderer.parse_svg(bytes).map_err(|e| e.to_string()))
                .as_ref()
                .map_err(Clone::clone)?;
            renderer
                .render_parsed(svg, SvgSize::ExactSize(size(edge, edge)))
                .map_err(|e| e.to_string())
        }
    }
}

#[derive(IntoElement)]
struct HarnessMark(Mark, f32);

impl RenderOnce for HarnessMark {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let (edge, logical) = super::assets::image_size(self.1, w.scale_factor());
        match w.use_asset::<AssetLogger<Mark>>(&(self.0, edge), cx) {
            Some(Ok(image)) => img(image)
                .debug_selector(|| format!("harness-image-{:?}", self.0))
                .size(logical)
                .flex_shrink_0()
                .into_any_element(),
            _ => div().size(logical).flex_shrink_0().into_any_element(),
        }
    }
}

pub(super) fn harness_glyph(adapter_id: &str, icon_id: &str) -> &'static str {
    match Mark::lookup(adapter_id, icon_id) {
        Some(Mark::Antigravity) => "harness-agy",
        Some(Mark::Codex | Mark::CodexLight) => "harness-codex",
        Some(Mark::Dsh | Mark::DshDark) => "harness-dsh",
        None => "harness-custom",
    }
}

pub(super) fn harness_icon(
    adapter_id: &str,
    icon_id: &str,
    size_px: f32,
    fallback_color: u32,
    is_light: bool,
) -> Div {
    match Mark::lookup(adapter_id, icon_id) {
        Some(mark) => div()
            .size(px(size_px))
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .child(HarnessMark(mark.for_theme(is_light), size_px)),
        None => chrome::command_icon("assistant", size_px, fallback_color),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_and_glyph_only_menu_use_the_same_artwork() {
        for (id, glyph, mark) in [
            ("agy", "harness-agy", Mark::Antigravity),
            ("antigravity", "harness-agy", Mark::Antigravity),
            ("codex", "harness-codex", Mark::Codex),
            ("dsh", "harness-dsh", Mark::Dsh),
        ] {
            assert_eq!(Mark::lookup(id, ""), Some(mark));
            assert_eq!(harness_glyph(id, ""), glyph);
            assert_eq!(Mark::lookup("", glyph), Some(mark));
        }
        assert_eq!(harness_glyph("custom", "harness-agy"), "harness-custom");
        assert_eq!(Mark::lookup("custom", "harness-agy"), None);
        assert_eq!(Mark::lookup("other", "harness-codex"), None);
        assert_eq!(Mark::lookup("", "harness-custom"), None);
    }

    #[cfg(all(feature = "desktop", debug_assertions))]
    #[test]
    fn switcher_and_settings_render_full_color_harness_images() {
        use crate::shell::{
            K,
            tests::{WORKFLOW, project_window},
        };
        let _lane = WORKFLOW.lock();
        let (_dir, app, mut visual, shell) = project_window("= Heading");
        visual.update(|w, cx| shell.update(cx, |s, cx| s.attach_reference(w, cx)));
        for key in [K::ThemeDark, K::ThemeLight] {
            visual.update(|w, cx| shell.update(cx, |s, cx| s.command(key, w, cx)));
            visual.run_until_parked();
            let trigger = visual.debug_bounds("assistant-model").expect("switcher");
            visual.simulate_click(trigger.center(), Default::default());
            for (host, edge) in [("workbench-menu", px(16.)), ("harness-profiles", px(14.))] {
                visual.run_until_parked();
                let bounds = visual.debug_bounds(host).expect(host);
                // Only a successfully rasterized, unmasked image has this selector.
                for id in [
                    "harness-image-Antigravity",
                    if key == K::ThemeLight {
                        "harness-image-CodexLight"
                    } else {
                        "harness-image-Codex"
                    },
                    if key == K::ThemeLight {
                        "harness-image-Dsh"
                    } else {
                        "harness-image-DshDark"
                    },
                ] {
                    let image = visual.debug_bounds(id).expect(id);
                    assert_eq!(image.size, size(edge, edge));
                    assert!(bounds.contains(&image.center()), "{id} outside {host}");
                }
                visual.simulate_keystrokes("escape");
                visual.run_until_parked();
                if host == "workbench-menu" {
                    visual.update(|w, cx| shell.update(cx, |s, cx| s.configure_harness(w, cx)));
                }
            }
        }
        app.quit();
    }

    #[cfg(all(feature = "desktop", debug_assertions))]
    #[test]
    fn header_and_composer_keep_the_complete_icon_box_in_both_themes() {
        use crate::shell::{
            K,
            tests::{WORKFLOW, project_window},
        };
        let _lane = WORKFLOW.lock();
        let (_dir, app, mut visual, shell) = project_window("= Heading");
        visual.update(|w, cx| shell.update(cx, |s, cx| s.attach_reference(w, cx)));
        for key in [K::ThemeDark, K::ThemeLight] {
            visual.update(|w, cx| shell.update(cx, |s, cx| s.command(key, w, cx)));
            visual.run_until_parked();
            for (host, icon, edge) in [
                ("assistant-header", "assistant-header-icon", px(16.)),
                ("assistant-model", "assistant-model-icon", px(14.)),
            ] {
                let bounds = visual.debug_bounds(host).expect("control");
                let mark = visual.debug_bounds(icon).expect("harness icon");
                assert_eq!(mark.size, size(edge, edge));
                assert!(mark.left() >= bounds.left() && mark.right() <= bounds.right());
                assert!(mark.top() >= bounds.top() && mark.bottom() <= bounds.bottom());
                // The header's bottom hairline occupies one logical pixel.
                assert!((mark.center().y - bounds.center().y).abs() <= px(0.5));
            }
        }
        app.quit();
    }

    #[test]
    fn codex_ink_contrasts_with_hosts_and_selected_rows() {
        use crate::shell::{Theme, ThemeMode, ThemeProvider, tests::contrast};
        let app = gpui::TestAppContext::single();
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let light = mode == ThemeMode::Light;
            let theme = Theme::new(mode);
            let ui = theme.ui();
            let well = if light { ui.bg_window } else { ui.bg_sidebar };
            let mark = Mark::Codex.for_theme(light);
            for n in [14, 16, 18, 20, 21, 24, 28, 32] {
                let fetch =
                    |cx: &mut App| cx.fetch_asset::<AssetLogger<Mark>>(&(mark, DevicePixels(n)));
                app.update(fetch);
                app.run_until_parked();
                let image = app
                    .update(fetch)
                    .expect("loaded")
                    .expect("valid Codex artwork");
                let pixels = image.as_bytes(0).expect("BGRA frame").as_chunks::<4>().0;
                // Only fully covered pixels measure the ink itself, excluding AA edges.
                let ink = pixels.iter().filter_map(|&[b, g, r, a]| {
                    (a == 255).then_some(u32::from_be_bytes([0, r, g, b]))
                });
                for (bg, minimum) in [
                    (ui.bg_editor, if light { 4.5 } else { 3. }),
                    (ui.bg_elevated, if light { 4.5 } else { 3. }),
                    (well, 3.),
                    (theme.active_surface(well), if light { 3.6 } else { 3. }),
                    (theme.popup_bg(), 3.),
                    (theme.selected_bg(), 3.),
                ] {
                    let ratio = ink
                        .clone()
                        .map(|color| contrast(color, bg))
                        .reduce(f64::min)
                        .expect("solid ink");
                    assert!(ratio >= minimum, "{mark:?} at {n}px on #{bg:06X}: {ratio}");
                }
            }
        }
        app.quit();
    }

    #[test]
    fn whale_silhouette_contrasts_on_hosts_and_selected_rows() {
        use crate::shell::{Theme, ThemeMode, ThemeProvider, tests::contrast};
        let app = gpui::TestAppContext::single();
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = Theme::new(mode);
            let ui = theme.ui();
            let light = mode == ThemeMode::Light;
            let well = if light { ui.bg_window } else { ui.bg_sidebar };
            let mark = Mark::Dsh.for_theme(light);
            for n in [14usize, 16, 24, 32] {
                let edge = DevicePixels(n as i32);
                let fetch = |cx: &mut App| cx.fetch_asset::<AssetLogger<Mark>>(&(mark, edge));
                app.update(fetch);
                app.run_until_parked();
                let image = app.update(fetch).expect("loaded").expect("valid whale");
                let pixels = image.as_bytes(0).expect("BGRA frame").as_chunks::<4>().0;
                let mut body = 0;
                let mut eye = false;
                for (i, &[b, g, r, a]) in pixels.iter().enumerate() {
                    if a != 255 {
                        continue;
                    }
                    // Exclude pixels touching the white eye from the silhouette.
                    let step = 24. / n as f32;
                    let x = (i % n) as f32 * step;
                    let y = (i / n) as f32 * step;
                    if x + step > 4.2 && x < 7.8 && y + step > 9.8 && y < 13.4 {
                        eye |= r > 135 && g > 135;
                        continue;
                    }
                    body += 1;
                    let ink = u32::from_be_bytes([0, r, g, b]);
                    for bg in [
                        ui.bg_editor,
                        ui.bg_elevated,
                        well,
                        theme.active_surface(well),
                        theme.popup_bg(),
                        theme.selected_bg(),
                    ] {
                        let ratio = contrast(ink, bg);
                        assert!(
                            ratio >= 3.,
                            "{mark:?} {n}px #{ink:06X} on #{bg:06X}: {ratio}"
                        );
                    }
                }
                assert!(
                    body > n * n / 5 && eye,
                    "{mark:?} {n}px body={body} eye={eye}"
                );
            }
        }
        app.quit();
    }

    #[test]
    fn small_marks_preserve_color_and_fit_both_surfaces() {
        let app = gpui::TestAppContext::single();
        for mark in [Mark::Antigravity, Mark::Codex, Mark::Dsh, Mark::DshDark] {
            for n in [14usize, 16, 21, 24, 28, 32] {
                let edge = DevicePixels(n as i32);
                let fetch = |cx: &mut App| cx.fetch_asset::<AssetLogger<Mark>>(&(mark, edge));
                app.update(fetch);
                app.run_until_parked();
                let image = app.update(fetch).expect("loaded").expect("valid artwork");
                assert_eq!(image.size(0), size(edge, edge));
                let pixels = image.as_bytes(0).expect("BGRA frame").as_chunks::<4>().0;
                for (i, pixel) in pixels.iter().enumerate() {
                    if i % n == 0 || i % n == n - 1 || i / n == 0 || i / n == n - 1 {
                        assert!(pixel[3] < 128, "{mark:?} at {n}px touches edge at {i}");
                    }
                }
                for bg in [[34u8, 31, 30], [255; 3]] {
                    let visible = pixels
                        .iter()
                        .filter(|p| {
                            let [b, g, r, a] = **p;
                            let contrast = [b, g, r]
                                .into_iter()
                                .zip(bg)
                                .map(|(c, bg)| u16::from(c.abs_diff(bg)) * u16::from(a) / 255)
                                .max()
                                .expect("channels");
                            contrast >= 75 && b.max(r).max(g) - b.min(r).min(g) >= 60
                        })
                        .count();
                    assert!(
                        visible > n * n / 5,
                        "{mark:?} at {n}px on {bg:?}: {visible}"
                    );
                }
            }
        }
        app.quit();
    }
}
