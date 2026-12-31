use gpui::{
    App, Asset, AssetLogger, AssetSource, DevicePixels, ParsedSvg, RenderImage, SharedString,
    SvgSize, Window, div, img, prelude::*, px, size,
};
use std::{
    borrow::Cow,
    sync::{Arc, OnceLock},
};

/// These complete SVGs own their fills, unlike the tintable stroke set below.
const MARK_BRAND: &[u8] = include_str!("../../assets/icons/mark-brand.svg").as_bytes();
const MARK: &[u8] = include_str!("../../assets/icons/mark.svg").as_bytes();
const ARTWORK: &[(&str, &[u8])] = &[("mark-brand", MARK_BRAND), ("mark", MARK)];

/// GPUI deduplicates background loads and caches each physical size per app.
/// All sizes share one parsed, immutable vector, including across DPI changes.
struct BrandImage;
impl Asset for BrandImage {
    type Source = DevicePixels;
    type Output = Result<Arc<RenderImage>, String>;

    fn load(
        edge: DevicePixels,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move {
            static VECTOR: OnceLock<Result<ParsedSvg, String>> = OnceLock::new();
            let svg = VECTOR
                .get_or_init(|| renderer.parse_svg(MARK_BRAND).map_err(|e| e.to_string()))
                .as_ref()
                .map_err(Clone::clone)?;
            renderer
                .render_parsed(svg, SvgSize::ExactSize(size(edge, edge)))
                .map_err(|e| e.to_string())
        }
    }
}

#[derive(IntoElement)]
pub(super) struct BrandMark(pub(super) f32);

/// Quantize once and use the same physical extent for raster and layout.
pub(super) fn image_size(logical: f32, scale: f32) -> (DevicePixels, gpui::Pixels) {
    let edge = DevicePixels((logical * scale).round() as i32);
    (edge, px(edge.0 as f32 / scale))
}

impl RenderOnce for BrandMark {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (edge, logical) = image_size(self.0, window.scale_factor());
        match window.use_asset::<AssetLogger<BrandImage>>(&edge, cx) {
            Some(Ok(image)) => img(image).size(logical).flex_shrink_0().into_any_element(),
            _ => div().size(logical).flex_shrink_0().into_any_element(),
        }
    }
}

pub struct Assets;

// gpui-component resolves these by name at runtime, including platform
// controls that have no references in any workbench view.
const FRAMEWORK_ICONS: &[(&str, &str)] = &[
    ("window-minimize", "M3 8.5h10"),
    ("window-maximize", "M3 3h10v10H3z"),
    ("window-restore", "M5 5V2.5h8.5V11H11M2.5 5H11v8.5H2.5z"),
    ("window-close", "M3 3l10 10M13 3L3 13"),
    ("close", "M4 4l8 8M4 12L12 4"),
    (
        "search",
        "M12 6.75a5.25 5.25 0 1 1-10.5 0 5.25 5.25 0 1 1 10.5 0ZM10.5 10.5l4 4",
    ),
    ("x", "M4 4l8 8M4 12L12 4"),
    ("chevron-down", "M3.5 6l4.5 4.5 4.5-4.5"),
    ("chevron-right", "M6 3.5l4.5 4.5-4.5 4.5"),
    ("chevron-up", "M3.5 10l4.5-4.5 4.5 4.5"),
    ("check", "M2.5 8l3.5 3.5 7.5-7.5"),
    (
        "circle-x",
        "M14 8a6 6 0 1 1-12 0 6 6 0 1 1 12 0M6 6l4 4M6 10l4-4",
    ),
];

const TYPEDITOR_ICONS: &[(&str, &str)] = &[
    ("spinner", "M14 8a6 6 0 1 1-6-6"),
    ("send", "M8 14V2M2.5 7.5L8 2l5.5 5.5"),
    ("menu", "M2 3.5h12M2 8h12M2 12.5h12"),
    ("play-outline", "M4 2.5L13.5 8L4 13.5Z"),
    ("rebuild", "M13.5 6A5.75 5.75 0 1 0 13.5 10M13.5 2v4h-4"),
    ("play", "M4 2.5L13 8L4 13.5Z"),
    ("stop", "M3 3h10v10H3z"),
    (
        "save-as",
        "M6 14H2V2h9l3 3v2M5 2v4h5V2M8 14l1-3 4-4 2 2-4 4z",
    ),
    (
        "format",
        "M2 3h12M5 6.5h7M5 10h5M2 13.5h12M1.5 6.5l2 1.75-2 1.75",
    ),
    (
        "insert-package",
        "M2 4l5-2.5L12 4 7 7zM2 4v6l5 3V7M10 11h5m-2.5-2.5v5",
    ),
    ("layout-split", "M1.5 2.5h13v11h-13zM8 2.5v11"),
    ("layout-write", "M5 2h6v12H5zM1 6l2 2-2 2M15 6l-2 2 2 2"),
    (
        "layout-review",
        "M6 14H2V2h9v3M13 10a3.5 3.5 0 1 1-7 0 3.5 3.5 0 1 1 7 0M12 12.5l2.5 2",
    ),
    (
        "theme",
        "M8 2a6 6 0 1 0 0 12zM10.5 3l1.5-1M12 5.5l2-1M12 8h2.5M12 10.5l2 1M10.5 13l1.5 1",
    ),
    (
        "line-number",
        "M3 3l-1 1m1-1v4M1.5 10q3-2 2 1l-2 2h2.5M7 4h7M7 8h7M7 12h5",
    ),
    (
        "page-number",
        "M3 2h10v12H3zM7 5l-1 6m4-6-1 6M5.5 7h6M5 9h6",
    ),
    ("command", "M1.5 3h13v10h-13zM4 6l2 2-2 2M8 10h3"),
    ("radio", "M12 8a4 4 0 1 1-8 0 4 4 0 1 1 8 0"),
    (
        "cut",
        "M5 11 14 2M5 5l9 9M5.5 4a2 2 0 1 1-4 0 2 2 0 1 1 4 0M5.5 12a2 2 0 1 1-4 0 2 2 0 1 1 4 0",
    ),
    ("paste", "M5 3H2v11h12V3h-3M5 2h6v3H5zM5 8h6m-6 3h4"),
    (
        "select-all",
        "M2 5V2h3m6 0h3v3m0 6v3h-3m-6 0H2v-3M5 5h6v6H5z",
    ),
    (
        "language",
        "M1 3h8M5 1v2M7 3c0 4-2 6-6 8M3 5c1 2 2 4 5 5M8 15l3.5-9 3.5 9M9 12h5",
    ),
    ("plus", "M8 2v12M2 8h12"),
    ("minus", "M2 8h12"),
    ("left-panel", "M2 2.5h12v10.5H2zM6 2.5v10.5"),
    ("bottom-panel", "M2 2.5h12v10.5H2zM2 9.5h12"),
    (
        "preview-panel",
        "M2 2.5h12v10.5H2zM9.5 2.5v10.5M11.5 6h0.5m-0.5 2.5h0.5",
    ),
    (
        "assistant",
        "M6.5 2q0.5 5.5 5.5 6-4.5 0.5-5.5 6-0.5-5.5-5.5-6 4.5-0.5 5.5-6ZM12.5 2v3.5m-1.5-1.5h3.5",
    ),
    ("back", "M13.5 8H2.5m4.5-4.5-4.5 4.5 4.5 4.5"),
    ("forward", "M2.5 8h10.5m-4.5-4.5 4.5 4.5-4.5 4.5"),
    ("copy", "M6 6h7.5v8H6zM10 4V2H2.5v8h1.5"),
    (
        "external",
        "M9.5 2h4.5v4.5M14 2 6.5 9.5M6.5 3.5H2.5v10h10v-4",
    ),
    ("image", "M2 3h12v10H2zM2 11l4-4 3 3 2-2 3 3M10 5.5h.5"),
    (
        "clock",
        "M8 1.5a6.5 6.5 0 1 1 0 13 6.5 6.5 0 1 1 0-13M8 4v4l3 2",
    ),
    ("quote", "M2 9h4V5H2v4c0 2 1 3 2 3m6-3h4V5h-4v4c0 2 1 3 2 3"),
    ("comment", "M2 2h12v9H7l-4 3v-3H2zM5 6.5h6M8 4v5"),
    ("bolt", "M9.5 1.5 2.5 9H7l-.5 5.5L13.5 7H9z"),
    (
        "brain",
        "M8 4a2.5 2.5 0 0 0-5 0Q1 5 2 8q-1.5 2 1 4a2.5 2.5 0 0 0 5 0V4a2.5 2.5 0 0 1 5 0q2 1 1 4 1.5 2-1 4a2.5 2.5 0 0 1-5 0M3 4q2 0 2 2m8-2q-2 0-2 2M3 12q0-2 2-2m8 2q0-2-2-2",
    ),
    (
        "paperclip",
        "M13 7.5 7 13.5a3.5 3.5 0 0 1-5-5L8.5 2a2.5 2.5 0 0 1 3.5 3.5L5.5 12a1.25 1.25 0 0 1-1.75-1.75L9 5",
    ),
    (
        "heading",
        "M3.5 2.5v11M12.5 2.5v11M3.5 8h9M2 2.5h3M11 2.5h3M2 13.5h3M11 13.5h3",
    ),
    (
        "figure",
        "M2 2.5h12v11H2zM2 11.5 5.5 8l3 3L11 8.5l3 3M11.5 5.5a1 1 0 1 1-2 0 1 1 0 1 1 2 0",
    ),
    (
        "table",
        "M1.5 2.5h13v11h-13zM1.5 6h13M1.5 10h13M6 6v7.5M10 6v7.5",
    ),
    ("equation", "M12.5 4V2.5H3.5L9 8l-5.5 5.5h9V12"),
    (
        "tag",
        "M2 2h6l6.5 6.5-6 6L2 8zM6.5 5.5a1 1 0 1 1-2 0 1 1 0 1 1 2 0",
    ),
    (
        "keybindings",
        "M1.5 3.5h13v9h-13zM4 6h.2M6.5 6h.2M9 6h.2M11.5 6h.2M4 8.5h.2M6.5 8.5h.2M9 8.5h.2M11.5 8.5h.2M5.5 10.5h5",
    ),
    ("diff", "M2 2h12v12H2zM4.5 5.5h3M6 4v3M8.5 10.5h3"),
    ("files", "M5 1.5h6l3 3v7H5zM10.5 1.5V5H14M2 4.5v10h9"),
    (
        "document",
        "M3.5 2h6l3.5 3.5v8.5H3.5zM9.5 2v4h3.5M5.5 8h5.5M5.5 10.5h3.5",
    ),
    (
        "academic",
        "M1.5 5.5l6.5-3.5 6.5 3.5-6.5 3.5zM4 6.5v4q4 3.5 8 0v-4M14.5 5.5v5.5",
    ),
    (
        "resume",
        "M2 2h12v12H2zM10 6a2 2 0 1 1-4 0 2 2 0 1 1 4 0M5 11q3-4 6 0",
    ),
    (
        "slides",
        "M2 2.5h12v8H2zM8 10.5v3.5M5.5 14l2.5-2.5 2.5 2.5M5.5 5.5h5.5M5.5 8h3.5",
    ),
    ("export", "M8 10V2M4.5 5.5 8 2l3.5 3.5M2.5 9v4.5h11V9"),
    (
        "save",
        "M2.5 2h8.5l2.5 2.5v9.5H2.5zM5.5 2v4h5.5V2M5.5 14v-5.5h6v5.5",
    ),
    (
        "file-typst",
        "M3.5 1.5H9.5L12.5 4.5V14.5H3.5ZM9.5 1.5V4.5H12.5M5.5 7.5H10.5M8 7.5V12",
    ),
    (
        "outline",
        "M1.5 2v5.5M6 2v5.5M1.5 4.75H6M9 3h5.5M9 6.5h3.5M3.75 10v3.5H6M9 13.5h5.5",
    ),
    (
        "packages",
        "M1.5 5 8 1.5 14.5 5v6L8 14.5 1.5 11zM1.5 5 8 8.5 14.5 5M8 8.5v6M4.75 3.25l6.5 3.5",
    ),
    ("symbols", "M13.5 4V1.5h-11L9 8l-6.5 6.5h11V12"),
    (
        "settings",
        "M6.5 1.5h3L10 3l1.5 1 1.5-.5L14.5 6 13 7v2l1.5 1-1.5 2.5-1.5-.5-1.5 1-.5 1.5h-3L6 13l-1.5-1-1.5.5L1.5 10 3 9V7L1.5 6 3 3.5l1.5.5L6 3zM10.5 8a2.5 2.5 0 1 1-5 0 2.5 2.5 0 1 1 5 0Z",
    ),
    ("pin", "M5.5 2h5.5m-4.5 0v4.5l-2 2.5h8l-2-2.5V2m-2 7.5v4.5"),
    (
        "write",
        "M2.5 13.5l0.5-3.5L11.5 2l2.5 2.5-8 8z M9.5 4l2.5 2.5",
    ),
    (
        "review",
        "M1.5 3.5q3.5-1.5 6.5 0.5 3.5-2 6.5-0.5v9.5q-3.5-1.5-6.5 0.5-3.5-2-6.5-0.5zM8 4v9.5",
    ),
    (
        "folder",
        "M1.5 3.5a1 1 0 0 1 1-1H6l2 2h5a1.5 1.5 0 0 1 1.5 1.5v6.5a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1Z",
    ),
    (
        "locate-current",
        "M13 8a5 5 0 1 1-10 0 5 5 0 1 1 10 0M8 1v4m0 6v4M1 8h4m6 0h4",
    ),
    ("collapse-all", "M2 5h9v9H2zM5 2h9v9M4.5 9.5h4"),
    ("expand-selected", "M2 5h9v9H2zM5 2h9v9M4.5 9.5h4m-2-2v4"),
    ("clear-search", "M2 2l4 4M6 2 2 6M9 4h5M2 9h12M2 13h12"),
    ("tree", "M2 2h5v4H2zM9 10h5v4H9zM4 6v6h5"),
    ("list", "M2 3h1m3 0h8M2 8h1m3 0h8M2 13h1m3 0h8"),
    ("up", "M8 14V2M3 7l5-5 5 5"),
    ("down", "M8 2v12M3 9l5 5 5-5"),
    ("selection", "M2 3h9M2 8h12M2 13h9"),
    ("replace", "M2 2h6v4H2zM8 10h6v4H8zM2 8v4h3m-2-2 2 2-2 2"),
    (
        "replace-all",
        "M1 2h5v4H1zM9 2h5v4H9zM8 10h6v4H8zM2 8v4h3m-2-2 2 2-2 2",
    ),
    ("ignore", "M2 3h12L9 8v5l-2 1V8zM2 14 14 2"),
    (
        "open-editors",
        "M1.5 2.5H6L8 4l2-1.5h4.5v11H10L8 15l-2-1.5H1.5zM8 4v11",
    ),
    ("filter", "M2 3h12l-5 6v4l-2 1V9z"),
    ("unpin", "M2 2l12 12M6 2h5m-1 0v4l2 3M4 6l-2 3h7M7 9v5"),
    ("new-file", "M9 14H3V2h6l4 4v2M9 2v4h4M10 12h5m-2.5-2.5v5"),
    ("new-folder", "M8 13H1V3h5l2 2h6v3M9 12h6m-3-3v6"),
    (
        "folder-open",
        "M1.5 3.5a1 1 0 0 1 1-1H6l2 2h4.5a1 1 0 0 1 1 1v2H15l-2 6H2.5a1 1 0 0 1-1-1ZM1.75 13l1.75-5.5h10",
    ),
    (
        "file-typst-main",
        "M9 14.5H3.5V1.5H9.5L12.5 4.5V9M9.5 1.5V4.5H12.5M5.5 7.5H10.5M8 7.5V12",
    ),
    ("main-mark", "M12.5 10 15 12.5 12.5 15 10 12.5Z"),
    (
        "file-bib",
        "M3.5 1.5h9v13h-9zM5.5 1.5v13M8 5.5h2.5M8 8.5h2.5",
    ),
    (
        "file-pdf",
        "M3.5 1.5H9.5L12.5 4.5V14.5H3.5ZM9.5 1.5V4.5H12.5M5.5 7.5h5M5.5 10.5h4",
    ),
    (
        "file-image",
        "M3.5 2.5h9a1 1 0 0 1 1 1v9a1 1 0 0 1-1 1h-9a1 1 0 0 1-1-1v-9a1 1 0 0 1 1-1ZM2.5 10l2.5-2.5 6 6M11.25 6a1.25 1.25 0 1 1-2.5 0 1.25 1.25 0 1 1 2.5 0",
    ),
    (
        "file-md",
        "M1.5 11.5V4.5L5 8.5l3.5-4v7M12.5 4.5v7M10 9l2.5 2.5L15 9",
    ),
    (
        "file-config",
        "M5.5 3.5c-1 0-1.5.5-1.5 1.5v1.8c0 .8-.5 1.2-1.2 1.2.7 0 1.2.4 1.2 1.2V11c0 1 .5 1.5 1.5 1.5M10.5 3.5c1 0 1.5.5 1.5 1.5v1.8c0 .8.5 1.2 1.2 1.2-.7 0-1.2.4-1.2 1.2V11c0 1-.5 1.5-1.5 1.5",
    ),
    (
        "file-generic",
        "M3.5 1.5H9.5L12.5 4.5V14.5H3.5ZM9.5 1.5V4.5H12.5",
    ),
    ("dirty", "M11 8a3 3 0 1 1-6 0 3 3 0 1 1 6 0"),
    ("completion-function", "M11 3Q7 1 7 7t-4 6M4 7h7"),
    ("completion-parameter", "M5 14V3h4a3.5 3.5 0 1 1 0 7H5"),
    ("completion-symbol", "M3 4h10M5 4v5q0 3-2 4M10 4v8h3"),
    ("completion-label", "M2 2h6l6 6-6 6-6-6zM5 5h.5"),
    ("completion-font", "M2 13l5-10 5 10M4 10h6m2-4h2v7"),
    ("completion-type", "M3 6V3h10v3M8 3v10M6 13h4"),
    ("completion-constant", "M12 4a5 5 0 1 0 0 8"),
    ("completion-syntax", "M5 4L1 8l4 4m6-8 4 4-4 4M9 2 7 14"),
    ("inline-math", "M2 4l4 8m0-8-4 8M9 4h5l-5 8h5"),
    ("minimap", "M2 2h12v12H2zM9 2v12M11 5h1m-1 2h1m-1 2h1"),
    ("page-prev", "M4 10l4-4 4 4"),
    ("page-next", "M4 6l4 4 4-4"),
    ("zoom-out", "M3 8h10"),
    ("zoom-in", "M3 8h10M8 3v10"),
    ("fit-width", "M2 3v10M14 3v10M4 8h8M6 6 4 8l2 2m4-4 2 2-2 2"),
    ("fit-page", "M3 6V2h3m4 0h3v4M3 10v4h3m4 0h3v-4M6 5h4v6H6z"),
    ("thumbnails", "M2 2h4v5H2zM2 9h4v5H2zM9 2h5v12H9z"),
    ("sync-lock", "M5 7V5a3 3 0 0 1 6 0v2M3 7h10v7H3zM8 10v1"),
    ("dark-paper", "M3 2h10v12H3zM8 5a3 3 0 1 0 3 4Q7 9 8 5z"),
    (
        "clear-log",
        "M2 4h12M6 4V2h4v2M4 4l.7 10h6.6L12 4M7 7v4M9 7v4",
    ),
    (
        "more-horizontal",
        "M4.25 8a1.25 1.25 0 1 1-2.5 0 1.25 1.25 0 1 1 2.5 0ZM9.25 8a1.25 1.25 0 1 1-2.5 0 1.25 1.25 0 1 1 2.5 0ZM14.25 8a1.25 1.25 0 1 1-2.5 0 1.25 1.25 0 1 1 2.5 0Z",
    ),
    (
        "problems",
        "M8 1.5a6.5 6.5 0 1 1 0 13 6.5 6.5 0 1 1 0-13ZM8 4.5v4.25M8 11.25v.25",
    ),
    (
        "build-log",
        "M2.5 1.5H10L13.5 5v9.5h-11zM10 1.5V5h3.5M5 6h2.5M5 9h6M5 12h4.5",
    ),
    (
        "lsp",
        "M6 3.75a2.25 2.25 0 1 1-4.5 0 2.25 2.25 0 1 1 4.5 0ZM14.5 12.25a2.25 2.25 0 1 1-4.5 0 2.25 2.25 0 1 1 4.5 0ZM3.75 6v4q0 2.25 2.25 2.25h4M6 3.75h4",
    ),
    ("references", "M2 2h7v5H2zM4 7v4q0 1 1 1h3M8 9h6v5H8z"),
    ("warning", "M1 14L8 2l7 12zM8 6v3M8 11.5v.2"),
    ("info", "M14 8a6 6 0 1 1-12 0 6 6 0 1 1 12 0M8 7v4M8 5v.1"),
    ("success", "M14 8a6 6 0 1 1-12 0 6 6 0 1 1 12 0M5 8l2 2 4-4"),
    (
        "memory",
        "M3 3h10v10H3zM6 6h4v4H6zM1 6h2m10 0h2M1 10h2m10 0h2M6 1v2m0 10v2M10 1v2m0 10v2",
    ),
    ("retry", "M13 7a5 5 0 1 0 0 3M13 3v4H9"),
    (
        "appearance",
        "M8 2a6 6 0 1 0 0 12q3 0 1-3t3-2Q16 9 13 4Q11 2 8 2M5 6h.1M8 4h.1M11 6h.1",
    ),
    ("compiler", "M2 4h12v9H2zM4 7l2 2-2 2M8 11h4"),
    (
        "link",
        "M6 5l2-2a3 3 0 0 1 5 5l-2 2M5 6 3 8a3 3 0 0 0 5 5l2-2M6 10l4-4",
    ),
    (
        "completion-path",
        "M1.5 4.5Q1.5 3 3 3h3.5L8 5h5q1.5 0 1.5 1.5V13h-13z",
    ),
    (
        "completion-package",
        "M2 4.5l6-3.5 6 3.5v6.5l-6 3.5-6-3.5z M2 4.5l6 3.5 6-3.5M8 8v6.5M5 3l6 3.5",
    ),
    (
        "error",
        "M14 8a6 6 0 1 1-12 0 6 6 0 1 1 12 0M8 4.5v4M8 11h.1",
    ),
    (
        "preview",
        "M2 2.5h12v10.5H2zM9.5 2.5v10.5M11.5 6h0.5m-0.5 2.5h0.5",
    ),
    (
        "editor",
        "M2.5 13.5l0.5-3.5L11.5 2l2.5 2.5-8 8z M9.5 4l2.5 2.5",
    ),
    (
        "agent",
        "M6.5 2q0.5 5.5 5.5 6-4.5 0.5-5.5 6-0.5-5.5-5.5-6 4.5-0.5 5.5-6ZM12.5 2v3.5m-1.5-1.5h3.5",
    ),
];

fn mask_svg(id: &str, path: &str) -> Vec<u8> {
    let paint = match id {
        "folder" | "folder-open" => {
            r#"fill="black" fill-opacity=".14" stroke="black" stroke-width="1.1" stroke-linejoin="miter" stroke-linecap="butt""#
        }
        "file-generic" | "file-typst" | "file-typst-main" | "file-pdf" | "file-bib" | "file-md"
        | "file-config" | "file-image" => {
            r#"fill="none" stroke="black" stroke-width="1.1" stroke-linejoin="miter" stroke-linecap="butt""#
        }
        "dirty" | "play" | "stop" | "radio" | "more-horizontal" | "main-mark" => {
            r#"fill="black" stroke="none""#
        }
        "files" | "search" | "outline" | "packages" | "symbols" | "problems" | "build-log"
        | "lsp" | "settings" => {
            r#"fill="none" stroke="black" stroke-width="1.2" stroke-linejoin="round" stroke-linecap="round""#
        }
        _ => {
            r#"fill="none" stroke="black" stroke-width="1.5" stroke-linejoin="round" stroke-linecap="round""#
        }
    };
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16">
        <path d="{path}" {paint}/>
        </svg>"#
    )
    .into_bytes()
}

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let Some(id) = path
            .strip_prefix("icons/")
            .and_then(|s| s.strip_suffix(".svg"))
        else {
            return Ok(None);
        };
        if let Some((_, data)) = ARTWORK.iter().find(|(name, _)| *name == id) {
            return Ok(Some(Cow::Borrowed(data)));
        }
        Ok(FRAMEWORK_ICONS
            .iter()
            .chain(TYPEDITOR_ICONS)
            .find(|(name, _)| *name == id)
            .map(|(_, path)| Cow::Owned(mask_svg(id, path))))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(FRAMEWORK_ICONS
            .iter()
            .chain(TYPEDITOR_ICONS)
            .map(|(name, _)| name)
            .chain(ARTWORK.iter().map(|(name, _)| name))
            .map(|name| format!("icons/{name}.svg"))
            .filter(|s| s.starts_with(path))
            .map(Into::into)
            .collect())
    }
}

#[test]
fn search_and_find_icons_resolve_through_the_shell() -> gpui::Result<()> {
    for &path in typeditor_sidebar::panels::search::Glyph::SVG_PATHS {
        assert!(Assets.load(path)?.is_some(), "missing search icon {path}");
    }
    Ok(())
}

#[test]
fn optical_masks_are_addressable_and_unique() {
    let renderer = gpui::SvgRenderer::new(std::sync::Arc::new(Assets));
    let mut seen = std::collections::HashSet::new();
    for &(id, _) in FRAMEWORK_ICONS.iter().chain(TYPEDITOR_ICONS) {
        assert!(seen.insert(id));
        let mask = Assets
            .load(&format!("icons/{id}.svg"))
            .expect("load")
            .expect("known id");
        let rail = matches!(
            id,
            "files"
                | "search"
                | "outline"
                | "packages"
                | "symbols"
                | "problems"
                | "build-log"
                | "lsp"
                | "settings"
        );
        let edge = DevicePixels(if rail { 22 } else { 16 });
        let raster = renderer
            .render_parsed(
                &renderer.parse_svg(&mask).expect("valid SVG"),
                SvgSize::ExactSize(size(edge, edge)),
            )
            .expect("rasterize vector mask");
        assert!(
            raster.as_bytes(0).is_some_and(|pixels| pixels
                .as_chunks::<4>()
                .0
                .iter()
                .any(|px| px[3] > 0)),
            "empty {id}"
        );
        let source = String::from_utf8_lossy(&mask);
        assert!(source.contains(r#"viewBox="0 0 16 16""#));
        if matches!(
            id,
            "play" | "stop" | "radio" | "dirty" | "more-horizontal" | "main-mark"
        ) {
            assert!(source.contains(r#"fill="black" stroke="none""#), "{id}");
        } else if id.starts_with("file-") || matches!(id, "folder" | "folder-open") {
            if matches!(id, "folder" | "folder-open") {
                let pixels = raster.as_bytes(0).expect("folder mask").as_chunks::<4>().0;
                assert!((35..=37).contains(&pixels[10 * 16 + 8][3]), "{id} interior");
                assert_eq!(pixels[0][3], 0);
                assert_eq!(pixels[13 * 16 + 8][3], 255);
            } else {
                assert!(source.contains(r#"fill="none""#), "{id}");
            }
            for attr in [
                r#"stroke-width="1.1""#,
                r#"stroke-linejoin="miter""#,
                r#"stroke-linecap="butt""#,
            ] {
                assert!(source.contains(attr), "{id}: {attr}");
            }
        } else {
            let stroke = if rail {
                let [left, top, right, bottom] = mask_bounds(&raster, 22);
                assert!(
                    left > 0 && top > 0 && right < 21 && bottom < 21,
                    "{id} clipped"
                );
                assert!((right - left).max(bottom - top) >= 18, "{id} undersized");
                r#"stroke-width="1.2""#
            } else {
                r#"stroke-width="1.5""#
            };
            for attr in [
                r#"fill="none""#,
                stroke,
                r#"stroke-linejoin="round""#,
                r#"stroke-linecap="round""#,
            ] {
                assert!(source.contains(attr), "{id}: {attr}");
            }
        }
        if id == "main-mark" {
            let pixels = raster.as_bytes(0).expect("mark frame");
            for (i, px) in pixels.as_chunks::<4>().0.iter().enumerate() {
                if px[3] != 0 {
                    assert!((10..15).contains(&(i % 16)) && (10..15).contains(&(i / 16)));
                }
            }
        }
    }
}

#[test]
fn brand_artwork_retains_its_original_fills() -> gpui::Result<()> {
    let listed = Assets.list("icons/mark")?;
    assert_eq!(listed.len(), 2);
    for &(id, svg) in ARTWORK {
        let path = format!("icons/{id}.svg");
        assert!(listed.iter().any(|s| s.as_ref() == path));
        assert_eq!(Assets.load(&path)?.as_deref(), Some(svg));
    }
    let renderer = gpui::SvgRenderer::new(Arc::new(Assets));
    let edge = DevicePixels(16);
    let image = renderer.render_parsed(
        &renderer.parse_svg(MARK)?,
        SvgSize::ExactSize(size(edge, edge)),
    )?;
    assert_eq!(mask_bounds(&image, 16), [1, 2, 13, 13]);
    Ok(())
}

#[cfg(test)]
fn mask_bounds(image: &RenderImage, edge: usize) -> [usize; 4] {
    let pixels = image.as_bytes(0).expect("monochrome frame");
    let mut bounds = [edge, edge, 0, 0];
    for (i, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
        if pixel[3] >= 128 {
            let (x, y) = (i % edge, i / edge);
            bounds = [
                bounds[0].min(x),
                bounds[1].min(y),
                bounds[2].max(x),
                bounds[3].max(y),
            ];
        }
    }
    bounds
}

#[test]
fn brand_cache_reuses_physical_sizes_across_fractional_scales() {
    let app = gpui::TestAppContext::single();
    let load = |logical, scale, expected| {
        let (key, snapped) = image_size(logical, scale);
        assert_eq!(f32::from(snapped) * scale, expected as f32);
        assert_eq!(key, DevicePixels(expected));
        let fetch = |cx: &mut App| cx.fetch_asset::<AssetLogger<BrandImage>>(&key);
        app.update(fetch);
        app.run_until_parked();
        let image = app
            .update(fetch)
            .expect("completed asset")
            .expect("brand image");
        assert_eq!(image.size(0), size(key, key));
        let pixels = image.as_bytes(0).expect("BGRA frame");
        assert_eq!(pixels[3], 0, "transparent outer corner");
        assert!(
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[1].saturating_sub(p[2]) >= 60 && p[3] == 255),
            "teal sheet"
        );
        assert!(
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[0].saturating_sub(p[1]) >= 90 && p[3] == 255),
            "blue fold"
        );
        image
    };
    let welcome = load(40., 1., 40);
    assert!(Arc::ptr_eq(&welcome, &load(20., 2., 40)));
    let _compact = load(20., 1.25, 25);
    let _harness = load(14., 1.25, 18);
    let title = load(24., 1.25, 30);
    assert!(!Arc::ptr_eq(&title, &load(24., 1.5, 36)));
    for (scale, edge) in [(1., 24), (1.25, 30), (1.5, 36), (2., 48)] {
        let image = load(24., scale, edge);
        let pixels = image.as_bytes(0).expect("title frame").as_chunks::<4>().0;
        // The counter in the e must leave a dark pixel between its white strokes.
        let x = (37 * edge / 64) as usize;
        let column = |y: i32| pixels[(y * edge / 64 * edge) as usize + x][1];
        assert!(column(22) < 100, "closed counter at {edge}px");
        assert!(
            column(18) > 150 && column(25) > 150,
            "lost stroke at {edge}px"
        );
    }
    assert!(Arc::ptr_eq(&title, &load(24., 1.25, 30)));
    app.quit();
}

#[test]
fn framework_titlebar_window_control_icons_resolve() {
    for action in ["minimize", "maximize", "restore", "close"] {
        assert!(matches!(
            Assets.load(&format!("icons/window-{action}.svg")),
            Ok(Some(_))
        ));
    }
}
