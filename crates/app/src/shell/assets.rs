use gpui::{AssetSource, SharedString};
use std::borrow::Cow;

/// The shell owns a small monochrome stroke set. GPUI tints the mask with
/// the current foreground token, including the native caption hit targets.
pub struct Assets;

const SHAPES: &[(&str, &str)] = &[
    ("left-panel", "M3 4h18v16H3zM9 4v16"),
    ("bottom-panel", "M3 4h18v16H3zM3 14h18"),
    ("preview-panel", "M3 4h18v16H3zM14 4v16M17 9h1m-1 4h1"),
    (
        "assistant",
        "M10 3q1 8 8 9-7 1-8 9-1-8-8-9 7-1 8-9ZM19 3v5m-2.5-2.5h5",
    ),
    ("back", "M20 12H4m7-7-7 7 7 7"),
    ("forward", "M4 12h16m-7-7 7 7-7 7"),
    ("copy", "M9 9h11v12H9zM15 6V3H4v12h2"),
    ("external", "M14 3h7v7M21 3 10 14M10 5H4v15h15v-6"),
    (
        "image",
        "M3 4h18v16H3zM3 16l5-5 5 5 3-3 5 5M15 9a1 1 0 1 0 2 0 1 1 0 1 0-2 0",
    ),
    ("mark", "M4 8V5h16v3M12 5v14M8 19h8M5 12h2m10 0h2"),
    ("files", "M9 3h7l4 4v11H9z M16 3v5h4 M5 7H4v14h11v-1"),
    ("document", "M5 3h9l5 5v13H5zM14 3v6h5M8 12h8M8 16h5"),
    ("academic", "M2 8l10-5 10 5-10 5zM6 10v6q6 5 12 0v-6M22 8v8"),
    (
        "resume",
        "M4 3h16v18H4zM14 9a2 2 0 1 1-4 0 2 2 0 0 1 4 0M8 16q4-6 8 0",
    ),
    ("slides", "M3 4h18v12H3zM12 16v5M8 21l4-4 4 4M8 8h8M8 12h5"),
    ("export", "M12 15V3M7 8l5-5 5 5M4 13v7h16v-7"),
    ("save", "M4 3h13l4 4v14H4zM8 3v6h8V3M8 21v-8h9v8"),
    (
        "file-typst",
        "M5 2h10l5 5v15H5zM15 2v6h5M8 11h9m-4.5 0v7M10 18h5",
    ),
    ("outline", "M4 5h2m4 0h10M4 12h2m4 0h10M4 19h2m4 0h10"),
    (
        "packages",
        "M3 7l9-5 9 5v10l-9 5-9-5z M3 7l9 5 9-5M12 12v10M7.5 4.5l9 5",
    ),
    ("symbols", "M19 7V4H5l8 8-8 8h14v-3"),
    (
        "settings",
        "M10 2h4l.6 2.7 2.4 1.4 2.7-.8 2 3.5-2 1.9v2.6l2 1.9-2 3.5-2.7-.8-2.4 1.4L14 22h-4l-.6-2.7L7 17.9l-2.7.8-2-3.5 2-1.9v-2.6l-2-1.9 2-3.5 2.7.8 2.4-1.4z M15.5 12a3.5 3.5 0 1 1-7 0 3.5 3.5 0 1 1 7 0",
    ),
    ("pin", "M8 3h8m-7 0v7l-3 4h12l-3-4V3m-3 11v7"),
    ("split", "M3 4h18v16H3z M12 4v16"),
    ("write", "M4 20l1-5L17 3l4 4-12 12z M14 6l4 4"),
    (
        "review",
        "M2 5q5-2 10 1 5-3 10-1v14q-5-2-10 1-5-3-10-1zM12 6v14",
    ),
    ("folder", "M3 6q0-2 2-2h5l2 3h7q2 0 2 2v10H3z"),
    ("search", "M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0M15 15l6 6"),
    ("window-minimize", "M4 12h16"),
    ("window-maximize", "M5 5h14v14H5z"),
    ("window-restore", "M4 8h12v12H4z M8 6V4h12v12h-2"),
    ("window-close", "M5 5l14 14M5 19L19 5"),
    ("x", "M6 6l12 12M6 18L18 6"),
    ("chevron-down", "M5 9l7 7 7-7"),
    ("chevron-right", "M9 5l7 7-7 7"),
    ("chevron-up", "M5 15l7-7 7 7"),
    ("check", "M4 12l5 5 11-11"),
    (
        "circle-x",
        "M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0M8 8l8 8M8 16l8-8",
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
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24">
                <path d="{d}" fill="none" stroke="black" stroke-width="1.8" stroke-linejoin="round" stroke-linecap="round"/>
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
