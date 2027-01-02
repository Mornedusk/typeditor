use std::sync::{Arc, LazyLock};

use gpui::{
    AnyElement, BoxShadow, Div, FontFeatures, SharedString, black, div, prelude::*, px, rgb,
};

use super::TextSize;
use crate::{
    contracts::{BUTTON_RADIUS, CARD_RADIUS, POPOVER_RADIUS, Rgb, ThemeMode, ThemeProvider},
    tokens::{METRICS, Theme, icon_svg},
};

static TABULAR: LazyLock<FontFeatures> =
    LazyLock::new(|| FontFeatures(Arc::new(vec![("tnum".into(), 1)])));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadgeTone {
    Neutral,
    Accent,
    Info,
    Success,
    Warning,
    Danger,
    Violet,
    Outlined,
    Teal,
    Slate,
    Amber,
}

impl BadgeTone {
    /// Returns the ink shared by text and icons, followed by the opaque fill.
    pub fn colors(self, mode: ThemeMode, host: Rgb) -> (Rgb, Rgb) {
        let theme = Theme::new(mode);
        let surface = mode.surfaces();
        match self {
            Self::Neutral => (
                surface.neutral,
                theme.pair(theme.ui().bg_elevated, theme.ui().bg_window),
            ),
            Self::Accent => (theme.link(), theme.pair(0x27354D, 0xDEE9FC)),
            Self::Info => BannerTone::Info.colors(mode, host),
            Self::Success => (surface.emerald, theme.pair(0x243A30, 0xE0EFE6)),
            Self::Warning => (surface.amber, theme.pair(0x383226, 0xF5EBDA)),
            Self::Danger => BannerTone::Error.colors(mode, host),
            Self::Violet => (surface.violet, theme.pair(0x332D47, 0xEDE5FB)),
            Self::Outlined => (surface.neutral, host),
            Self::Teal => (surface.teal, theme.pair(0x213B3D, 0xDBEFEF)),
            Self::Slate => (
                theme.pair(0xBBC8DC, 0x445671),
                theme.pair(0x2B3443, 0xE4EAF3),
            ),
            Self::Amber => (surface.amber, theme.pair(0x49391F, 0xFCE5B9)),
        }
    }

    fn border(self, mode: ThemeMode) -> Option<Rgb> {
        (self == Self::Outlined || (self == Self::Neutral && mode == ThemeMode::Light))
            .then(|| Theme::new(mode).ui().border_strong)
    }
}

/// Compact metadata label with an optional leading icon.
pub struct UiBadge {
    mode: ThemeMode,
    host: Rgb,
    tone: BadgeTone,
    label: SharedString,
    text_size: TextSize,
    mono: bool,
    tnum: bool,
    icon: Option<&'static str>,
}

impl UiBadge {
    pub fn new(
        mode: ThemeMode,
        host: Rgb,
        tone: BadgeTone,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            mode,
            host,
            tone,
            label: label.into(),
            text_size: TextSize::Sm,
            mono: false,
            tnum: false,
            icon: None,
        }
    }

    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }

    pub fn tnum(mut self) -> Self {
        self.tnum = true;
        self
    }

    pub fn icon(mut self, icon: &'static str) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn text_size(mut self, text_size: TextSize) -> Self {
        self.text_size = text_size;
        self
    }

    pub fn build(self) -> Div {
        let (ink, fill) = self.tone.colors(self.mode, self.host);
        let size = self.text_size.px();
        div()
            .flex()
            .items_center()
            .gap(px(4.))
            .flex_shrink_0()
            .min_w_0()
            .h(px(20.))
            .rounded(px(BUTTON_RADIUS))
            .px(px(4.))
            .bg(rgb(fill))
            .when_some(self.tone.border(self.mode), |d, border| {
                d.border_1()
                    .border_color(rgb(border))
                    .when(self.tone == BadgeTone::Neutral, |d| d.px(px(3.)))
            })
            .text_size(px(size))
            .line_height(px(16.))
            .text_color(rgb(ink))
            .when(self.mono, |d| d.font_family("monospace"))
            .when(self.tnum, |d| d.font_features(TABULAR.clone()))
            .when_some(self.icon, |d, icon| {
                d.child(div().flex_none().child(icon_svg(icon, size, ink)))
            })
            .child(div().min_w_0().truncate().child(self.label))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BannerTone {
    Info,
    Success,
    Warning,
    Error,
}

impl BannerTone {
    /// Returns the semantic icon ink and its eight-percent wash over the host.
    pub fn colors(self, mode: ThemeMode, host: Rgb) -> (Rgb, Rgb) {
        let theme = Theme::new(mode);
        let ui = theme.ui();
        let ink = match self {
            Self::Info => ui.diagnostic_info,
            Self::Success => ui.diagnostic_success,
            Self::Warning => ui.diagnostic_warning,
            Self::Error => ui.diagnostic_error,
        };
        let wash = rgb(host).blend(rgb(ink).opacity(0.08));
        (ink, u32::from(wash) >> 8)
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Success => "check",
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BannerStyle {
    InlineStrip,
    FloatingToast,
}

/// Status message with caller-provided message, action and dismiss elements.
pub struct UiBanner {
    mode: ThemeMode,
    host: Rgb,
    tone: BannerTone,
    style: BannerStyle,
    action: Option<AnyElement>,
    dismiss: Option<AnyElement>,
}

impl UiBanner {
    pub fn new(mode: ThemeMode, host: Rgb, tone: BannerTone, style: BannerStyle) -> Self {
        Self {
            mode,
            host,
            tone,
            style,
            action: None,
            dismiss: None,
        }
    }

    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.action = Some(action.into_any_element());
        self
    }

    pub fn dismiss(mut self, dismiss: impl IntoElement) -> Self {
        self.dismiss = Some(dismiss.into_any_element());
        self
    }

    pub fn build(self, message: impl IntoElement) -> Div {
        let (ink, fill) = self.tone.colors(self.mode, self.host);
        let frame = match self.style {
            BannerStyle::InlineStrip => div().rounded(px(CARD_RADIUS)).border_1().py(px(4.)),
            BannerStyle::FloatingToast => UiPopoverFrame::new(self.mode, Elevation::Floating)
                .build()
                .py(px(8.)),
        };
        frame
            .px(px(8.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .bg(rgb(fill))
            .border_color(rgb(ink).opacity(0.35))
            .text_size(px(METRICS.ui_font_size))
            .text_color(rgb(Theme::new(self.mode).ui().text_primary))
            .child(
                div()
                    .flex_none()
                    .child(icon_svg(self.tone.icon(), 14., ink)),
            )
            .child(div().flex_1().min_w_0().child(message))
            .children(self.action)
            .children(self.dismiss)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Elevation {
    Menu,
    Floating,
}

/// Popup material and elevation. Callers supply the layout.
pub struct UiPopoverFrame {
    mode: ThemeMode,
    elevation: Elevation,
}

impl UiPopoverFrame {
    pub fn new(mode: ThemeMode, elevation: Elevation) -> Self {
        Self { mode, elevation }
    }

    pub fn build(self) -> Div {
        let (ambient, contact) = match (self.elevation, self.mode) {
            (Elevation::Menu, ThemeMode::Dark) => (0.32, Some(0.18)),
            (Elevation::Menu, ThemeMode::Light) => (0.10, Some(0.06)),
            (Elevation::Floating, ThemeMode::Dark) => (0.45, None),
            (Elevation::Floating, ThemeMode::Light) => (0.14, None),
        };
        let mut shadows =
            vec![BoxShadow::new(px(0.), px(8.), black().opacity(ambient)).blur_radius(px(24.))];
        if let Some(contact) = contact {
            shadows
                .push(BoxShadow::new(px(0.), px(2.), black().opacity(contact)).blur_radius(px(6.)));
        }
        let theme = Theme::new(self.mode);
        div()
            .rounded(px(POPOVER_RADIUS))
            .bg(rgb(theme.popup_bg()))
            .border_1()
            .border_color(rgb(theme.ui().border_strong))
            .shadow(shadows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::tests::contrast;

    fn hosts(theme: Theme) -> [Rgb; 5] {
        let ui = theme.ui();
        [
            theme.popup_bg(),
            ui.bg_editor,
            ui.bg_sidebar,
            theme.selected_bg(),
            ui.bg_elevated,
        ]
    }

    fn assert_aa(tone: impl std::fmt::Debug, mode: ThemeMode, host: Rgb, ink: Rgb, fill: Rgb) {
        let ratio = contrast(ink, fill);
        assert!(
            ratio >= 4.5,
            "{mode:?} {tone:?} on #{host:06X}: #{ink:06X} on #{fill:06X} scores {ratio:.2}"
        );
    }

    #[test]
    fn badge_text_and_icons_meet_aa() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            for host in hosts(Theme::new(mode)) {
                for tone in [
                    BadgeTone::Neutral,
                    BadgeTone::Accent,
                    BadgeTone::Info,
                    BadgeTone::Success,
                    BadgeTone::Warning,
                    BadgeTone::Danger,
                    BadgeTone::Violet,
                    BadgeTone::Outlined,
                    BadgeTone::Teal,
                    BadgeTone::Slate,
                    BadgeTone::Amber,
                ] {
                    let (ink, fill) = tone.colors(mode, host);
                    assert_aa(tone, mode, host, ink, fill);
                }
            }
        }
    }

    #[test]
    fn light_neutral_badge_fill_separates_from_bibliography_cards() {
        let mode = ThemeMode::Light;
        let theme = Theme::new(mode);
        let ui = theme.ui();
        // Bibliography uses the sidebar fill at rest and the selected wash while lifted.
        let border = BadgeTone::Neutral.border(mode).unwrap();
        assert_eq!(border, ui.border_strong);
        assert_eq!(BadgeTone::Neutral.border(ThemeMode::Dark), None);
        for card in [ui.bg_sidebar, theme.selected_bg()] {
            let (ink, fill) = BadgeTone::Neutral.colors(mode, card);
            assert_eq!(fill, ui.bg_window);
            assert_aa(BadgeTone::Neutral, mode, card, ink, fill);
            assert!(contrast(border, card) > contrast(fill, card));
        }
    }

    #[test]
    fn banner_text_and_icons_meet_aa() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = Theme::new(mode);
            for host in hosts(theme) {
                for tone in [
                    BannerTone::Info,
                    BannerTone::Success,
                    BannerTone::Warning,
                    BannerTone::Error,
                ] {
                    let (icon, fill) = tone.colors(mode, host);
                    assert_aa(tone, mode, host, icon, fill);
                    assert_aa(tone, mode, host, theme.ui().text_primary, fill);
                }
            }
        }
    }
}
