//! The build summary and acknowledgments share one set of version numbers.
use super::*;
use settings::Label as L;
use typeditor_theme::contracts::SCROLLBAR_TRACK_WIDTH;

const VERSION: &str = concat!("v", env!("CARGO_PKG_VERSION"));
const LICENSE: &str = "MITNC-1.1";
const REPOSITORY: &str = "github.com/Mornedusk/typeditor";
const INSET: f32 = 16.;
const CREDIT_HEIGHT: f32 = 48.;
const NAME_SIZE: f32 = 13.;

struct Library {
    name: &'static str,
    version: &'static str,
    license: &'static str,
    role: L,
}

const fn library(
    name: &'static str,
    version: &'static str,
    license: &'static str,
    role: L,
) -> Library {
    Library {
        name,
        version,
        license,
        role,
    }
}

const TYPST: Library = library("Typst", "0.15.1", "Apache-2.0", L::CreditTypst);
const GPUI: Library = library("GPUI (Zed)", "0.3.0", "Apache-2.0", L::CreditGpui);
const COMPONENT: Library = library("gpui-component", "1.2.0", "Apache-2.0", L::CreditComponents);
const TYPSTYLE: Library = library("Typstyle", "0.15.4", "Apache-2.0", L::CreditTypstyle);
const MITEX: Library = library("MiTeX", "0.2.4", "Apache-2.0", L::CreditMitex);
const SYNTECT: Library = library("Syntect", "5.3.0", "MIT", L::CreditSyntect);

const TINYMIST: Library = library(
    "Tinymist",
    BUNDLED_TINYMIST_VERSION,
    "Apache-2.0",
    L::CreditTinymist,
);
const CREDITS: &[Library] = &[
    TYPST,
    GPUI,
    COMPONENT,
    TYPSTYLE,
    MITEX,
    TINYMIST,
    library("ripgrep", "", "Unlicense / MIT", L::CreditRipgrep),
    library("Ropey", "2.0.0-beta.1", "MIT / Apache-2.0", L::CreditRopey),
    SYNTECT,
    library("Rayon", "1.12.0", "Apache-2.0 / MIT", L::CreditRayon),
    library("BLAKE3", "1.8.9", "CC0-1.0 / Apache-2.0", L::CreditBlake3),
    library("Notify", "8.2.2", "CC0-1.0", L::CreditNotify),
    library("ttf-parser", "0.25.1", "Apache-2.0 / MIT", L::CreditFonts),
    library(
        "Lucide & Codicons",
        "",
        "ISC / MIT / CC BY 4.0",
        L::CreditIcons,
    ),
];

fn engine_components() -> [String; 3] {
    [
        format!(
            "Typst {} · GPUI {} · gpui-component {}",
            TYPST.version, GPUI.version, COMPONENT.version
        ),
        format!("{} {}", TINYMIST.name, TINYMIST.version),
        format!(
            "Typstyle {} · MiTeX {} · Syntect {}",
            TYPSTYLE.version, MITEX.version, SYNTECT.version
        ),
    ]
}

fn engine_lines() -> [String; 2] {
    let [ui, server, tools] = engine_components();
    [format!("{ui} · {server}"), tools]
}

fn version_info() -> String {
    let [ui, server, tools] = engine_components();
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    format!(
        "Typeditor {VERSION}\nSystem: {os} ({arch})\nEngine: {ui}\nTools: {server} · {tools}\nLicense: {LICENSE}\nhttps://{REPOSITORY}"
    )
}

#[derive(Default)]
pub(super) struct AboutState {
    scroll: ScrollHandle,
    feedback: Option<Task<()>>,
}

impl AboutState {
    pub(super) fn scroll_key(&self, key: &str) -> bool {
        let max = self.scroll.max_offset().y;
        let page = self.scroll.bounds().size.height;
        let line = px(METRICS.ui_line_height);
        let y = self.scroll.offset().y;
        let next = match key {
            "home" => px(0.),
            "end" => -max,
            "pageup" => y + page,
            "pagedown" => y - page,
            "up" => y + line,
            "down" => y - line,
            _ => return false,
        };
        self.scroll
            .set_offset(point(px(0.), next.clamp(-max, px(0.))));
        true
    }
}

impl Workbench {
    fn copy_version_info(&mut self, _: &mut Window, cx: &mut Cx) {
        if chat::copy_verified(&version_info(), cx) {
            self.overlay.about.feedback = Some(cx.spawn(async move |weak, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(1200))
                    .await;
                let _ = weak.update(cx, |s, cx| {
                    s.overlay.about.feedback = None;
                    cx.notify();
                });
            }));
            cx.notify();
        }
    }

    fn about_identity(&self, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let copied = self.overlay.about.feedback.is_some();
        let copy = self
            .icon_action(
                "copy-version",
                if copied { "check" } else { "copy" },
                self.settings.label(if copied {
                    L::Copied
                } else {
                    L::CopyVersionInfo
                }),
                false,
                cx,
                Self::copy_version_info,
            )
            .debug_selector(|| "copy-version".into())
            .tab_index(0)
            .h(px(26.))
            .border_1()
            .border_color(rgb(ui.border_strong))
            .focus_visible(move |d| d.border_color(rgb(ui.accent_brand)))
            .bg(rgb(ui.bg_elevated));
        let name = row()
            .gap(px(8.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(16.))
                    .child(self.t(K::AppName)),
            )
            .child(
                div()
                    .debug_selector(|| format!("about-{VERSION}"))
                    .font_family("monospace")
                    .child(VERSION),
            );
        let details = col()
            .flex_1()
            .child(row().flex_wrap().justify_between().child(name).child(copy))
            .child(
                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(self.settings.label(L::AboutSubtitle))
                    .child(
                        div()
                            .debug_selector(|| format!("about-{LICENSE}"))
                            .child(LICENSE),
                    ),
            )
            .child(REPOSITORY)
            .child(
                col()
                    .mt(px(6.))
                    .text_color(rgb(ui.text_muted))
                    .children(engine_lines().map(|line| div().child(line))),
            );
        row()
            .debug_selector(|| "about-identity".into())
            .flex_shrink_0()
            .items_start()
            .gap(px(12.))
            .px(px(INSET))
            .py(px(8.))
            .child(assets::BrandMark(44.))
            .child(details)
    }

    fn about_badge(&self, text: impl Into<SharedString>) -> Div {
        let ui = self.ui();
        div()
            .flex_shrink_0()
            .rounded(px(BUTTON_RADIUS))
            .px(px(6.))
            .bg(rgb(ui.bg_window))
            .text_size(px(11.5))
            .line_height(px(18.))
            .text_color(rgb(ui.text_secondary))
            .child(text.into())
    }

    fn about_credit(&self, lib: &'static Library, name_width: Pixels) -> Div {
        let ui = self.ui();
        col()
            .debug_selector(move || format!("credit-{}", lib.name))
            .min_h(px(CREDIT_HEIGHT))
            .justify_center()
            .child(
                row()
                    .gap(px(8.))
                    .flex_wrap()
                    .child(
                        div()
                            .min_w(name_width)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(NAME_SIZE))
                            .child(lib.name),
                    )
                    .when(!lib.version.is_empty(), |d| {
                        d.child(
                            div()
                                .debug_selector(move || format!("credit-version-{}", lib.name))
                                .font_family("monospace")
                                .text_color(rgb(ui.text_muted))
                                .child(lib.version),
                        )
                    })
                    .child(spacer())
                    .child(self.about_badge(lib.license)),
            )
            .child(
                div()
                    .text_color(rgb(ui.text_secondary))
                    .child(self.settings.label(lib.role)),
            )
    }

    pub(super) fn about_body(&self, w: &Window, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let scroll = &self.overlay.about.scroll;
        let name_width = CREDITS
            .iter()
            .map(|lib| surface::selectable_advance(w, cx, lib.name, NAME_SIZE))
            .fold(px(0.), Pixels::max);
        let heading = row()
            .debug_selector(|| "about-credits".into())
            .flex_shrink_0()
            .gap(px(8.))
            .px(px(INSET))
            .h(px(36.))
            .border_t_1()
            .border_color(rgb(ui.border_subtle))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(13.))
                    .child(self.settings.label(L::Acknowledgments)),
            )
            .child(self.about_badge(CREDITS.len().to_string()));
        let list = div()
            .id("about-libraries")
            .debug_selector(|| "about-viewport".into())
            .size_full()
            .max_h(px(7. * CREDIT_HEIGHT))
            .track_scroll(scroll)
            .overflow_y_scroll()
            .pl(px(INSET))
            .pr(px(INSET.max(SCROLLBAR_TRACK_WIDTH + 4.)))
            .children(CREDITS.iter().map(|lib| self.about_credit(lib, name_width)));
        col()
            .flex_1()
            .text_size(px(12.))
            .line_height(px(18.))
            .text_color(rgb(ui.text_primary))
            .child(self.about_identity(cx))
            .child(heading)
            .child(
                col()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .pb(px(4.))
                    .rounded_bl(px(DIALOG_RADIUS - 1.))
                    .rounded_br(px(DIALOG_RADIUS - 1.))
                    .bg(rgb(ui.bg_editor))
                    .child(list)
                    .child(typeditor_theme::vertical_scrollbar!(
                        "about-scroll",
                        scroll,
                        ui.text_muted
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{CREDITS, LICENSE, Theme, ThemeMode, ThemeProvider, version_info};

    #[test]
    fn credits_match_workspace_dependencies_and_locked_versions() {
        let manifest = include_str!("../../../../Cargo.toml");
        let lock = include_str!("../../../../Cargo.lock").replace("\r\n", "\n");
        assert!(include_str!("../../../../LICENSE").contains(LICENSE));
        assert_eq!(CREDITS.len(), 14);
        for lib in CREDITS.iter().filter(|lib| !lib.version.is_empty()) {
            if lib.name == "Tinymist" {
                assert_eq!(lib.version, super::BUNDLED_TINYMIST_VERSION);
                let ps = include_str!("../../../../scripts/build-tinymist.ps1");
                let sh = include_str!("../../../../scripts/build-tinymist.sh");
                assert!(
                    ps.lines()
                        .any(|l| l.trim() == format!("$version = '{}'", lib.version))
                );
                assert!(
                    sh.lines()
                        .any(|l| l.trim() == format!("version={}", lib.version))
                );
                continue;
            }
            let name = match lib.name {
                "Typstyle" => "typstyle-core".to_owned(),
                "GPUI (Zed)" => "gpui".to_owned(),
                name => name.to_ascii_lowercase(),
            };
            assert!(
                manifest
                    .lines()
                    .any(|line| line.starts_with(&format!("{name} = "))
                        && line.contains(lib.version)),
                "{name}"
            );
            assert!(
                lock.contains(&format!("name = \"{name}\"\nversion = \"{}\"", lib.version)),
                "{name}"
            );
        }
        for name in ["grep-searcher", "grep-regex", "ignore", "globset"] {
            assert!(manifest.contains(&format!("\n{name} = ")));
        }
        assert!(super::engine_lines()[0].contains("Tinymist 0.15.14"));
        let summary = version_info();
        for value in [
            env!("CARGO_PKG_VERSION"),
            LICENSE,
            std::env::consts::OS,
            std::env::consts::ARCH,
            "Typst 0.15.1",
            "GPUI 0.3.0",
            "gpui-component 1.2.0",
            "Tools: Tinymist 0.15.14",
            "Typstyle 0.15.4",
            "MiTeX 0.2.4",
            "Syntect 5.3.0",
        ] {
            assert!(summary.contains(value), "{value}");
        }
    }

    #[test]
    fn dialog_text_meets_aa_in_both_themes() {
        fn luminance(rgb: u32) -> f64 {
            let channel = |shift: u32| {
                let c = f64::from((rgb >> shift) & 255) / 255.;
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
        }
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = Theme::new(mode);
            let ui = theme.ui();
            for bg in [
                theme.dialog_bg(),
                ui.bg_window,
                ui.bg_editor,
                ui.bg_elevated,
            ] {
                for ink in [ui.text_primary, ui.text_secondary, ui.text_muted] {
                    let (a, b) = (luminance(bg), luminance(ink));
                    assert!((a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5);
                }
            }
        }
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
mod layout_tests {
    use super::{L, Modal, SCROLLBAR_TRACK_WIDTH, Settings, version_info};
    use crate::shell::{
        tests::{WORKFLOW, project_window, welcome_window},
        title::MenuCommand,
    };
    use gpui::{Bounds, Focusable, Pixels, VisualTestContext, point, px, size};
    use std::time::Duration;

    fn bounds(v: &mut VisualTestContext, id: &'static str) -> Bounds<Pixels> {
        v.debug_bounds(id).unwrap_or_else(|| panic!("missing {id}"))
    }

    fn click(v: &mut VisualTestContext, id: &'static str) {
        let at = bounds(v, id).center();
        v.simulate_click(at, Default::default());
        v.run_until_parked();
    }

    #[test]
    fn welcome_help_opens_about_and_copies_build_information() {
        let _lane = WORKFLOW.lock();
        let mut settings = Settings::default();
        settings.reduce = true;
        let (app, mut v, shell) = welcome_window(settings, size(px(1280.), px(800.)));
        assert!(v.debug_bounds("welcome-body").is_some());
        if cfg!(target_os = "macos") {
            v.update(|w, cx| shell.update(cx, |s, cx| s.menu_command(&MenuCommand::About, w, cx)));
            v.run_until_parked();
        } else {
            static HELP: std::sync::LazyLock<String> =
                std::sync::LazyLock::new(|| format!("title-menu-{}", L::MenuHelp as usize));
            click(&mut v, "main-menu");
            click(&mut v, &HELP);
            assert_eq!(bounds(&mut v, "menu-divider-2").size.height, px(1.));
            assert!(v.debug_bounds("menu-icon-2").is_some());
            click(&mut v, "menu-row-2");
        }
        click(&mut v, "copy-version");
        assert_eq!(
            app.read_from_clipboard().and_then(|i| i.text()),
            Some(version_info())
        );
        assert!(v.update(|_, cx| shell.read(cx).overlay.about.feedback.is_some()));
        v.executor().advance_clock(Duration::from_millis(1250));
        v.run_until_parked();
        assert!(v.update(|_, cx| shell.read(cx).overlay.about.feedback.is_none()));
        v.simulate_click(point(px(12.), px(60.)), Default::default());
        v.run_until_parked();
        assert!(v.debug_bounds("about-dialog").is_none());
        app.quit();
    }

    #[test]
    fn workspace_about_fits_both_viewports_scrolls_and_restores_editor_focus() {
        let _lane = WORKFLOW.lock();
        let (_dir, app, mut v, shell) = project_window("Hello");
        for light in [false, true] {
            let scale = if light { 1.25 } else { 1. };
            v.simulate_scale_factor_change(scale);
            for (width, height) in [(1280., 800.), (760., 480.)] {
                v.simulate_resize(size(px(width), px(height)));
                let focus = v.update(|w, cx| {
                    shell.update(cx, |s, cx| {
                        s.settings.light = light;
                        s.settings.english = light;
                        s.apply_settings(w, cx);
                        let focus = s.editor().expect("open editor").focus_handle(cx);
                        w.focus(&focus, cx);
                        s.menu_command(&MenuCommand::About, w, cx);
                        focus
                    })
                });
                v.run_until_parked();
                let dialog = bounds(&mut v, "about-dialog");
                let header = bounds(&mut v, "about-header");
                let identity = bounds(&mut v, "about-identity");
                let copy = bounds(&mut v, "copy-version");
                let heading = bounds(&mut v, "about-credits");
                let list = bounds(&mut v, "about-viewport");
                let first = bounds(&mut v, "credit-Typst");
                assert_eq!(dialog.size, size(px(620.), px((height - 32.).min(540.))));
                assert!(dialog.left() >= px(16.) && dialog.right() <= px(width - 16.));
                assert!(dialog.top() >= px(16.) && dialog.bottom() <= px(height - 16.));
                assert_eq!(header.size.height, px(40.));
                // A 26px control is 32.5 physical pixels at 125% DPI.
                assert!(((copy.size.height - px(26.)) * scale).abs() <= px(0.5));
                assert!(header.bottom() <= identity.top() && identity.bottom() <= heading.top());
                assert!(heading.bottom() <= list.top() && list.bottom() < dialog.bottom());
                let version = bounds(&mut v, concat!("about-v", env!("CARGO_PKG_VERSION")));
                let license = bounds(&mut v, "about-MITNC-1.1");
                assert!(version.right() < copy.left() && copy.right() < dialog.right());
                assert!(license.top() >= version.bottom() && license.bottom() < heading.top());
                assert!(first.top() >= list.top() && first.bottom() < list.bottom());
                assert!(first.right() <= list.right() - px(SCROLLBAR_TRACK_WIDTH));
                assert_eq!(
                    bounds(&mut v, "credit-version-Typst").left(),
                    bounds(&mut v, "credit-version-gpui-component").left()
                );
                let server = bounds(&mut v, "credit-version-Tinymist");
                assert_eq!(server.left(), bounds(&mut v, "credit-version-Typst").left());
                let role = v.update(|_, cx| shell.read(cx).settings.label(L::CreditTinymist));
                assert_eq!(
                    role,
                    if light {
                        "Bundled Typst language server (LSP)"
                    } else {
                        "随附的 Typst 语言服务器（LSP）"
                    }
                );
                if height == 800. {
                    assert!(
                        bounds(&mut v, "credit-ripgrep").bottom() <= list.bottom(),
                        "{list:?}"
                    );
                    assert!(bounds(&mut v, "credit-Ropey").top() >= list.bottom());
                }
                v.simulate_keystrokes("end");
                v.run_until_parked();
                let last = bounds(&mut v, "credit-Lucide & Codicons");
                assert!(last.top() >= list.top() && last.bottom() <= list.bottom());
                v.simulate_keystrokes("escape");
                v.run_until_parked();
                assert!(v.debug_bounds("about-dialog").is_none());
                assert!(v.update(|w, _| focus.is_focused(w)));
            }
        }
        v.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-k"
        } else {
            "ctrl-k"
        });
        v.run_until_parked();
        v.simulate_input("about");
        v.run_until_parked();
        v.simulate_keystrokes("enter");
        v.run_until_parked();
        assert!(v.update(|_, cx| matches!(shell.read(cx).overlay.modal, Some(Modal::About))));
        app.quit();
    }
}
