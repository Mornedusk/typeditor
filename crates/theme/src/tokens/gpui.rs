/// Synchronize gpui-component 1.2 after its init and on theme or locale changes.
/// The app supplies GPUI and a borrowed ThemeProvider. The optional third
/// argument is a borrowed Translator for component-owned strings.
///
/// ```ignore
/// typeditor_theme::sync_gpui_theme!(cx, &theme, &bundle);
/// ```
#[macro_export]
macro_rules! sync_gpui_theme {
    ($cx:expr, $theme:expr $(, $bundle:expr)? $(,)?) => {{
        let provider: &dyn $crate::contracts::ThemeProvider = $theme;
        let cx: &mut ::gpui::App = $cx;
        $(
            let translator: &dyn $crate::contracts::Translator = $bundle;
            ::gpui_component::set_locale(match translator.locale() {
                $crate::contracts::Locale::EnUs => "en",
                locale => locale.tag(),
            });
        )?
        let mode = match provider.mode() {
            $crate::contracts::ThemeMode::Dark => ::gpui_component::ThemeMode::Dark,
            $crate::contracts::ThemeMode::Light => ::gpui_component::ThemeMode::Light,
        };
        // Changing mode loads the registered colors. Apply our palette in a
        // separate update so it reaches ThemeTokens and the Base projection.
        if ::gpui_component::Theme::global(cx).mode != mode {
            ::gpui_component::Theme::change(mode, None, cx);
        }
        let reduced = cx.reduce_motion();
        ::gpui_component::Theme::update(cx, |theme| {
            let ui = provider.ui();
            let palette = $crate::tokens::Theme::new(provider.mode());
            let color = |rgb| ::gpui::Hsla::from(::gpui::rgb(rgb));
            let c = &mut theme.colors;
            c.background = color(ui.bg_window);
            c.foreground = color(ui.text_primary);
            c.title_bar = c.background;
            c.status_bar = c.background;
            c.border = color(ui.border_subtle);
            c.title_bar_border = c.border;
            c.status_bar_border = c.border;
            c.window_border = c.border;
            c.input = color(palette.control_border());
            c.scrollbar_thumb = c.input;
            c.scrollbar_thumb_hover = color(ui.text_muted);
            c.switch = c.input;
            c.switch_thumb = color(ui.bg_editor);
            c.ring = color(ui.accent_brand);
            c.drag_border = c.ring;
            c.caret = c.ring;
            c.link = color(palette.link());
            c.link_hover = c.link;
            c.link_active = c.link;
            c.primary = color(palette.primary_button_bg(false));
            c.primary_foreground = color(provider.mode().surfaces().primary_button_fg);
            c.primary_hover = color(palette.primary_button_bg(true));
            c.primary_active = color(ui.accent_selected);
            c.button_primary = c.primary;
            c.button_primary_foreground = c.primary_foreground;
            c.button_primary_hover = c.primary_hover;
            c.button_primary_active = c.primary_active;
            c.secondary = color(ui.bg_sidebar);
            c.secondary_foreground = color(ui.text_secondary);
            c.muted = c.secondary;
            c.muted_foreground = color(ui.text_muted);
            c.accent = color(ui.accent_selected);
            c.accent_foreground = c.foreground;
            c.selection = c.accent;
            c.popover = color(palette.popup_bg());
            c.popover_foreground = c.foreground;
            c.secondary_hover = c.popover;
            c.secondary_active = c.accent;
            c.button = c.secondary;
            c.button_foreground = c.foreground;
            c.button_hover = c.popover;
            c.button_active = c.accent;
            c.sidebar = c.secondary;
            c.sidebar_border = c.border;
            c.sidebar_foreground = c.foreground;
            c.sidebar_accent = c.accent;
            c.sidebar_accent_foreground = c.foreground;
            c.sidebar_primary = c.primary;
            c.sidebar_primary_foreground = c.primary_foreground;
            c.list = c.sidebar;
            c.list_head = c.sidebar;
            c.list_even = c.sidebar;
            c.list_hover = color(palette.toolbar_hover_bg());
            c.list_active = c.accent;
            c.list_active_border = c.ring;
            c.list_highlight_foreground = c.ring;
            c.tab = theme.transparent;
            c.tab_bar = c.sidebar;
            c.tab_bar_segmented = theme.transparent;
            c.tab_foreground = c.secondary_foreground;
            c.tab_active = color(palette.tab_selected_bg());
            c.tab_active_foreground = c.foreground;
            c.danger = color(ui.diagnostic_error);
            // The component editor resolves its default error text through red.
            c.red = c.danger;
            c.warning = color(ui.diagnostic_warning);
            c.info = color(ui.diagnostic_info);
            c.success = color(ui.diagnostic_success);
            c.danger_foreground = color(ui.bg_editor);
            c.warning_foreground = c.danger_foreground;
            c.info_foreground = c.danger_foreground;
            c.success_foreground = c.danger_foreground;

            let editor = &mut ::std::sync::Arc::make_mut(&mut theme.highlight_theme).style;
            editor.editor_background = Some(color(ui.bg_editor));
            editor.editor_gutter_background = editor.editor_background;
            editor.editor_foreground = Some(color(provider.syntax().text));
            editor.editor_active_line = Some(color(provider.syntax().current_line));
            editor.editor_line_number = Some(c.muted_foreground);
            editor.editor_active_line_number = Some(c.foreground);

            theme.font_size = ::gpui::px(provider.metrics().ui_font_size);
            theme.mono_font_size = ::gpui::px(provider.metrics().editor_font_size);
            theme.radius = ::gpui::px($crate::tokens::BUTTON_RADIUS);
            theme.radius_lg = ::gpui::px($crate::tokens::DIALOG_RADIUS);
            theme.focus_ring = true;
            theme.motion.duration_fast = $crate::tokens::hover_duration(reduced);
        });
    }};
}
