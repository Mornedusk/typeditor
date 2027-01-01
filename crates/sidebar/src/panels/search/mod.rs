//! Workspace search owns its inputs and a virtual projection of the reviewed
//! matches. Only the shell knows about projects, editors and background jobs.
mod model;
mod view;

pub use view::SearchPanel;

use gpui::{prelude::*, *};
use gpui_component::{
    Sizable,
    input::{Input, InputState},
    tooltip::Tooltip,
};
use std::{path::PathBuf, sync::Arc};
use typeditor_core::search::{FileSearchResult, ReplaceSpec, SearchMatch, SearchQuery};
use typeditor_theme::{
    contracts::{BUTTON_RADIUS, I18nBundle, Locale, ThemeMode, ThemeProvider, Translator},
    tokens::Theme,
};

type File = Arc<FileSearchResult>;

#[derive(Clone)]
pub struct Replacement {
    pub files: Vec<File>,
    pub query: SearchQuery,
    pub spec: ReplaceSpec,
}

pub enum Request {
    Run { immediate: bool },
    Open(PathBuf, SearchMatch),
    Replace(Replacement),
    FocusEditor,
}

// Missing search-specific catalog entries fall back like the built-in bundle.
pub fn label(tr: &I18nBundle, zh: &str, en: &str) -> String {
    if matches!(tr.locale(), Locale::EnUs) {
        en
    } else {
        zh
    }
    .into()
}

fn strip() -> Div {
    div().flex().items_center().min_w_0().flex_shrink_0()
}

/// Resolve focus while laying out the field, including the first frame of a
/// newly mounted Find bar where the input may already hold keyboard focus.
#[derive(IntoElement)]
struct Field {
    input: Entity<InputState>,
    mode: ThemeMode,
    frame: Div,
}
impl ParentElement for Field {
    fn extend(&mut self, children: impl IntoIterator<Item = AnyElement>) {
        self.frame.extend(children);
    }
}
impl RenderOnce for Field {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        typeditor_theme::tokens::interactive_field_border(
            self.frame,
            self.input.entity_id(),
            self.mode,
            self.input.focus_handle(cx).is_focused(w),
        )
    }
}

pub fn field(
    input: &Entity<InputState>,
    mode: ThemeMode,
    selector: &'static str,
) -> impl IntoElement + ParentElement + use<> {
    let theme = Theme::new(mode);
    let frame = strip()
        .debug_selector(move || selector.into())
        .px(px(2.))
        .py(px(1.))
        .flex_1()
        .h(px(28.))
        .rounded(px(BUTTON_RADIUS))
        .bg(rgb(theme.ui().bg_elevated))
        .child(
            div().min_w_0().flex_1().overflow_hidden().child(
                Input::new(input)
                    .small()
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false)
                    .px(px(3.))
                    .py_0(),
            ),
        );
    Field {
        input: input.clone(),
        mode,
        frame,
    }
}

// Keep the shell's asset coverage test exhaustive as either search surface grows.
macro_rules! search_icons {
    ($($icon:ident => $name:literal,)+) => {
        #[derive(Clone, Copy)]
        pub enum Glyph {
            Text(&'static str),
            $($icon,)+
        }

        impl Glyph {
            pub const SVG_PATHS: &'static [&'static str] = &[$(concat!("icons/", $name, ".svg"),)+];

            fn render(self, icon_color: u32) -> AnyElement {
                let path = match self {
                    Self::Text(text) => return text_glyph(text, icon_color),
                    $(Self::$icon => concat!("icons/", $name, ".svg"),)+
                };
                svg_glyph(path, icon_color).into_any_element()
            }
        }
    };
}

search_icons! {
    Refresh => "retry",
    Clear => "clear-search",
    Tree => "tree",
    List => "list",
    ExpandAll => "expand-selected",
    CollapseAll => "collapse-all",
    ChevronRight => "chevron-right",
    ChevronDown => "chevron-down",
    Details => "more-horizontal",
    OpenEditors => "open-editors",
    Ignore => "ignore",
    Folder => "folder",
    Up => "up",
    Down => "down",
    Selection => "selection",
    Replace => "replace",
    ReplaceAll => "replace-all",
    Check => "check",
    Close => "close",
}

// GPUI skips SVG paint unless the element itself has a text color.
fn svg_glyph(path: &'static str, icon_color: u32) -> Svg {
    svg()
        .path(path)
        .size(px(14.))
        .flex_shrink_0()
        .text_color(rgb(icon_color))
}

fn text_glyph(text: &'static str, color: u32) -> AnyElement {
    div()
        .text_size(px(12.))
        .line_height(px(16.))
        .text_color(rgb(color))
        .font_weight(FontWeight::SEMIBOLD)
        .when(text == "ab", |d| d.underline())
        .child(text)
        .into_any_element()
}

pub fn button(
    id: &'static str,
    icon: Glyph,
    hint: String,
    active: bool,
    mode: ThemeMode,
) -> Stateful<Div> {
    let theme = Theme::new(mode);
    let ui = *theme.ui();
    let button = strip()
        .id(id)
        .role(Role::Button)
        .tab_index(0)
        .aria_label(hint.clone())
        .debug_selector(move || id.into())
        .size(px(22.))
        .justify_center()
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
        .rounded(px(BUTTON_RADIUS))
        .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
        .child(icon.render(ui.text_secondary));
    typeditor_theme::tokens::toggle_frame(button, mode, ui.bg_sidebar, active)
}

#[cfg(test)]
mod tests {
    #[test]
    fn svg_masks_have_explicit_ink_in_both_themes() {
        use gpui::{Styled, rgb};
        use typeditor_theme::contracts::{ThemeMode, ThemeProvider};
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = super::Theme::new(mode);
            for color in [theme.ui().text_primary, theme.ui().text_secondary] {
                for &path in super::Glyph::SVG_PATHS {
                    let mut icon = super::svg_glyph(path, color);
                    assert_eq!(icon.text_style().color, Some(rgb(color).into()), "{path}");
                }
            }
        }
    }
}
