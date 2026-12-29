use gpui::{AssetSource, SharedString};
use std::borrow::Cow;

/// The shell owns a small monochrome stroke set. GPUI tints the mask with
/// the current foreground token, including the native caption hit targets.
pub struct Assets;

const SHAPES: &[(&str, &str)] = &[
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
        "mark",
        "M2.5 5.5V3.5h10.5v2M8 3.5v9.5M5.5 12.5h5.5M3.5 8h1.5m6.5 0h1.5",
    ),
    (
        "files",
        "M6 2h4.5l2.5 2.5v7.5H6z M10.5 2v3.5h2.5 M3.5 4.5H2.5v9.5h7.5v-0.5",
    ),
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
    (
        "export",
        "M8 10V2M4.5 5.5l3.5-3.5 3.5 3.5M2.5 8.5v4.5h10.5v-4.5",
    ),
    (
        "save",
        "M2.5 2h8.5l2.5 2.5v9.5H2.5zM5.5 2v4h5.5V2M5.5 14v-5.5h6v5.5",
    ),
    (
        "file-typst",
        "M3.5 1.5h6.5l3.5 3.5v10H3.5zM10 1.5v4h3.5M5.5 7.5h6m-3 0v4.5M6.5 12h3.5",
    ),
    (
        "outline",
        "M2.5 3.5h1.5m2.5 0h6.5M2.5 8h1.5m2.5 0h6.5M2.5 12.5h1.5m2.5 0h6.5",
    ),
    (
        "packages",
        "M2 4.5l6-3.5 6 3.5v6.5l-6 3.5-6-3.5z M2 4.5l6 3.5 6-3.5M8 8v6.5M5 3l6 3.5",
    ),
    ("symbols", "M12.5 4.5V2.5H3.5l5.5 5.5-5.5 5.5h9.5v-2"),
    (
        "settings",
        "M6.5 1.5h3L10 3l2 1 1.5-.5L15 6l-1.5 1v2l1.5 1-1.5 2.5L12 12l-2 1-.5 1.5h-3L6 13l-2-1-1.5.5L1 10l1.5-1V7L1 6l1.5-2.5L4 4l2-1zM10.5 8a2.5 2.5 0 1 1-5 0 2.5 2.5 0 1 1 5 0",
    ),
    ("pin", "M5.5 2h5.5m-4.5 0v4.5l-2 2.5h8l-2-2.5V2m-2 7.5v4.5"),
    ("split", "M2 2.5h12v10.5H2z M8 2.5v10.5"),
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
        "M2 4q0-1.5 1.5-1.5h3.5l1.5 2h4.5q1.5 0 1.5 1.5v6.5H2z",
    ),
    (
        "search",
        "M11.5 7a4.5 4.5 0 1 1-9 0 4.5 4.5 0 1 1 9 0M10 10l4 4",
    ),
    ("window-minimize", "M2.5 8h10.5"),
    ("window-maximize", "M3.5 3.5h9.5v9.5H3.5z"),
    ("window-restore", "M2.5 5.5h8v8H2.5z M5.5 4V2.5h8v8h-1.5"),
    ("window-close", "M3.5 3.5l9.5 9.5M3.5 12.5L12.5 3.5"),
    ("x", "M4 4l8 8M4 12L12 4"),
    ("chevron-down", "M3.5 6l4.5 4.5 4.5-4.5"),
    ("chevron-right", "M6 3.5l4.5 4.5-4.5 4.5"),
    ("chevron-up", "M3.5 10l4.5-4.5 4.5 4.5"),
    ("check", "M2.5 8l3.5 3.5 7.5-7.5"),
    (
        "circle-x",
        "M14 8a6 6 0 1 1-12 0 6 6 0 1 1 12 0M6 6l4 4M6 10l4-4",
    ),
    (
        "locate-current",
        "M13 8a5 5 0 1 1-10 0 5 5 0 1 1 10 0M8 1v4m0 6v4M1 8h4m6 0h4",
    ),
    ("collapse-all", "M2 5h9v9H2zM5 2h9v9M4.5 9.5h4"),
    ("expand-selected", "M2 5h9v9H2zM5 2h9v9M4.5 9.5h4m-2-2v4"),
    ("filter", "M2 3h12l-5 6v4l-2 1V9z"),
    (
        "scope-dag",
        "M2 2h4v4H2zM4 6v6h6M4 8h7V6M9 2h5v4H9zM10 10h4v4h-4z",
    ),
    ("scope-project", "M2 4h12v10H2zM5 4V2h6v2M2 8h12"),
    ("unpin", "M2 2l12 12M6 2h5m-1 0v4l2 3M4 6l-2 3h7M7 9v5"),
    ("new-file", "M9 14H3V2h6l4 4v2M9 2v4h4M10 12h5m-2.5-2.5v5"),
    ("new-folder", "M8 13H1V3h5l2 2h6v3M9 12h6m-3-3v6"),
    ("folder-open", "M2 13V3h5l2 2h4v2M2 13l2-6h11l-2 6z"),
    (
        "file-typst-main",
        "M2 4V2h9v2M6.5 2v11M4 13h5M12 6v6m-2-6h4m-4 4h4",
    ),
    ("file-bib", "M3 2h10v12H3q-2-1 0-3h10M6 5h4M6 8h3"),
    (
        "file-pdf",
        "M3 8V2h6l4 4v2M9 2v4h4M1 14v-4h3v2H1M6 14v-4q5 2 0 4M11 14v-4h3m-3 2h2",
    ),
    ("file-svg", "M8 1l5 8-3 5H6L3 9zM8 1v7M5 12h6"),
    (
        "file-png",
        "M1.5 3h13v10h-13zM2 11l4-4 3 3 2-2 3 3M10 5.5h1",
    ),
    (
        "file-md",
        "M1 3h14v10H1zM4 10V6l2 2 2-2v4M12 6v4m-2-2 2 2 2-2",
    ),
    ("file-toml", "M5 2H2v12h3M11 2h3v12h-3M5 6h6M5 10h4"),
    (
        "file-json",
        "M6 2Q3 2 4 6L2 8l2 2q-1 4 2 4M10 2q3 0 2 4l2 2-2 2q1 4-2 4",
    ),
    ("file-generic", "M3 2h6l4 4v8H3zM9 2v4h4"),
    ("dirty", "M11 8a3 3 0 1 1-6 0 3 3 0 1 1 6 0"),
    ("completion-function", "M11 3Q7 1 7 7t-4 6M4 7h7"),
    ("completion-parameter", "M5 14V3h4a3.5 3.5 0 1 1 0 7H5"),
    ("completion-symbol", "M3 4h10M5 4v5q0 3-2 4M10 4v8h3"),
    ("completion-label", "M2 2h6l6 6-6 6-6-6zM5 5h.5"),
    ("completion-font", "M2 13l5-10 5 10M4 10h6m2-4h2v7"),
    ("completion-type", "M3 6V3h10v3M8 3v10M6 13h4"),
    ("completion-constant", "M12 4a5 5 0 1 0 0 8"),
    ("completion-syntax", "M5 4L1 8l4 4m6-8 4 4-4 4M9 2 7 14"),
    ("inlay-hints", "M1 5h3m8 0h3M5 3h6v4H5zM1 11h10"),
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
    ("more-horizontal", "M3 8h.5M8 8h.5M13 8h.5"),
    ("problems", "M2 4h2m3 0h7M2 8h2m3 0h7M2 12h2m3 0h7"),
    ("build-log", "M2 3h12v10H2zM4 6l2 2-2 2M8 10h3"),
    ("timing", "M13 9a5 5 0 1 1-10 0 5 5 0 1 1 10 0M8 9V6M6 1h4"),
    ("export-log", "M2 3h8M2 7h6M2 11h4M11 6v8m-3-3 3 3 3-3"),
    ("send-to-ai", "M1 2l14 6-14 6 3-6zM4 8h10"),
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
    ("harness-codex", "M8 1l6 4v6l-6 4-6-4V5zM5 6l2 2-2 2m4 0h2"),
    ("harness-dsh", "M2 4h6q9 0 5 6T2 12zM4 6q1 5 6 3M11 5l3-3"),
    ("harness-agy", "M1 13Q6 12 8 2q2 10 7 11M5 12l3-2 3 2"),
    ("harness-custom", "M3 5h10M3 11h10M6 3v4M10 9v4"),
    (
        "link",
        "M6 5l2-2a3 3 0 0 1 5 5l-2 2M5 6 3 8a3 3 0 0 0 5 5l2-2M6 10l4-4",
    ),
    ("trash", "M3 4h10M6 2h4M4 4l1 10h6l1-10M7 7v4m2-4v4"),
    (
        "completion-path",
        "M2 4q0-1.5 1.5-1.5h3.5l1.5 2h4.5q1.5 0 1.5 1.5v6.5H2z",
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

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let Some(id) = path
            .strip_prefix("icons/")
            .and_then(|s| s.strip_suffix(".svg"))
        else {
            return Ok(None);
        };
        Ok(SHAPES.iter().find(|(name, _)| *name == id).map(|(_, d)| {
            let stroke = if id.starts_with("chevron-") || matches!(id, "files" | "outline" | "packages" | "symbols" | "assistant" | "settings" | "preview" | "thumbnails" | "build-log" | "problems" | "timing") { 1.5 } else { 1.25 };
            let fill = if id=="dirty" { "black" } else { "none" };
            let stroke = if id=="dirty" {0.} else {stroke};
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16">
                <path d="{d}" fill="{fill}" stroke="black" stroke-width="{stroke}" stroke-linejoin="round" stroke-linecap="round"/>
                </svg>"#
            );
            Cow::Owned(svg.into_bytes())
        }))
    }
    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(SHAPES
            .iter()
            .map(|(name, _)| format!("icons/{name}.svg"))
            .filter(|s| s.starts_with(path))
            .map(Into::into)
            .collect())
    }
}

#[test]
fn optical_masks_are_addressable_and_unique() {
    let renderer = gpui::SvgRenderer::new(std::sync::Arc::new(Assets));
    let mut seen = std::collections::HashSet::new();
    for &(id, _) in SHAPES {
        assert!(seen.insert(id));
        let mask = Assets
            .load(&format!("icons/{id}.svg"))
            .expect("load")
            .expect("known id");
        let raster = renderer
            .render_single_frame(&mask, 1.)
            .expect("rasterize vector mask");
        assert!(
            raster.as_bytes(0).is_some_and(|pixels| pixels
                .as_chunks::<4>()
                .0
                .iter()
                .any(|px| px[3] > 0)),
            "empty {id}"
        );
        assert!(String::from_utf8_lossy(&mask).contains("0 0 16 16"));
    }
}
