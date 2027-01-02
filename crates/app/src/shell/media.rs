//! Read-only attachments never join the editor revision, save or compile paths.
use super::*;
use std::{io, process::Command};
use typeditor_theme::ui::{ControlSize, ToggleVariant, UiButton, UiToggle};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Image,
    Pdf,
    Binary,
    TooLarge,
}

impl Kind {
    pub fn of(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" => Some(Self::Image),
            "pdf" => Some(Self::Pdf),
            _ => None,
        }
    }
}

pub(super) struct Attachment {
    pub path: PathBuf,
    pub kind: Kind,
    pub bytes: u64,
}

pub(super) const TEXT_LIMIT: u64 = 256 << 20;
pub(super) const LARGE_TEXT_OPTIMIZE_BYTES: usize = 20 << 20;

impl Attachment {
    pub fn from_check(path: &Path, check: typeditor_core::vfs::FileKindCheck) -> Option<Self> {
        use typeditor_core::vfs::FileKindCheck;
        let (kind, bytes) = match check {
            FileKindCheck::Text { .. } => return None,
            FileKindCheck::Binary { bytes } => (Kind::Binary, bytes),
            FileKindCheck::TooLarge { bytes, .. } => (Kind::TooLarge, bytes),
        };
        Some(Self {
            path: path.into(),
            kind,
            bytes,
        })
    }

    pub fn inspect(path: &Path) -> io::Result<Option<Self>> {
        if let Some(kind) = Kind::of(path) {
            return Ok(Some(Self {
                path: path.into(),
                kind,
                bytes: path.metadata()?.len(),
            }));
        }
        let check = typeditor_core::vfs::inspect_path_for_editor(path, TEXT_LIMIT)
            .map_err(io::Error::other)?;
        Ok(Self::from_check(path, check))
    }

    fn metadata(&self) -> String {
        let format = self
            .path
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_uppercase();
        let size = format_bytes(self.bytes);
        let size = if self.bytes >= 1024 {
            format!("{size} ({} B)", self.bytes)
        } else {
            size
        };
        if format.is_empty() {
            size
        } else {
            format!("{format}   ·   {size}")
        }
    }
}

// One literal absolute argument. Never evaluate a filename through a shell.
pub(super) fn system_command(path: &Path) -> io::Result<Command> {
    if !path.is_absolute() || !path.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    #[cfg(windows)]
    let mut command = {
        let windows = std::env::var_os("SystemRoot").ok_or(io::ErrorKind::NotFound)?;
        Command::new(PathBuf::from(windows).join("explorer.exe"))
    };
    #[cfg(target_os = "macos")]
    let mut command = Command::new("/usr/bin/open");
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut command = Command::new("xdg-open");
    command.arg(path);
    Ok(command)
}

pub(super) fn open_with_system(path: &Path) -> io::Result<()> {
    let status = system_command(path)?.status()?;
    // Explorer can return 1 when handing the request to an existing process.
    if status.success() || cfg!(windows) && status.code() == Some(1) {
        Ok(())
    } else {
        Err(io::Error::other(status.to_string()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Zoom {
    Fit,
    Logical(f32),
    Pixels,
}

impl Zoom {
    fn factor(self, image: Size<DevicePixels>, viewport: Size<Pixels>, dpi: f32) -> f32 {
        match self {
            Self::Fit => (f32::from(viewport.width) / image.width.0.max(1) as f32)
                .min(f32::from(viewport.height) / image.height.0.max(1) as f32),
            Self::Logical(n) => n,
            Self::Pixels => 1. / dpi,
        }
    }
    fn step(self, image: Size<DevicePixels>, viewport: Size<Pixels>, dpi: f32, by: f32) -> Self {
        Self::Logical((self.factor(image, viewport, dpi) * by).clamp(0.01, 16.))
    }
}

#[derive(Clone, Copy)]
struct Pan(u64);

enum Content {
    Metadata,
    Loading,
    Failed,
    Image(Arc<RenderImage>),
}

pub(super) struct MediaTab {
    pub id: u64,
    pub file: Attachment,
    content: Content,
    zoom: Zoom,
    scroll: ScrollHandle,
    grab: Point<Pixels>,
}

impl MediaTab {
    pub(super) fn retire_image(self, w: Option<&mut Window>, cx: &mut App) {
        if let Content::Image(image) = self.content {
            cx.drop_image(image.clone(), w);
            cx.background_spawn(async move { drop(image) }).detach();
        }
    }
}

impl Workbench {
    pub(super) fn active_media(&self) -> Option<&MediaTab> {
        let TabId::Media(id) = self.session.active? else {
            return None;
        };
        if let Some(i) = self.layout.tab_strip.index(TabId::Media(id)) {
            return self
                .session
                .media
                .get(i.checked_sub(self.session.tabs.len())?);
        }
        self.session.media.iter().find(|tab| tab.id == id)
    }

    pub(super) fn open_attachment(&mut self, file: Attachment, w: &mut Window, cx: &mut Cx) {
        if let Some(tab) = self
            .session
            .media
            .iter()
            .find(|tab| tab.file.path == file.path)
        {
            self.select_tab(TabId::Media(tab.id), w, cx);
            return;
        }
        let id = self.nav.nav_serial;
        let content = match file.kind {
            Kind::Pdf | Kind::Binary | Kind::TooLarge => Content::Metadata,
            Kind::Image => {
                // GPUI performs its guarded local-file read, animation decoding and
                // SVG rasterization inside the future on the background executor.
                let task = ImageAssetLoader::load(file.path.clone().into(), cx);
                let job = cx.background_spawn(task);
                cx.spawn(async move |this, cx| {
                    let result = job.await;
                    let _ = this.update(cx, |s, cx| {
                        let Some(tab) = s.session.media.iter_mut().find(|t| t.id == id) else {
                            retire(result, cx);
                            return;
                        };
                        tab.content = match result {
                            Ok(image) if image.frame_count() > 0 => Content::Image(image),
                            _ => Content::Failed,
                        };
                        cx.notify()
                    });
                })
                .detach();
                Content::Loading
            }
        };
        self.layout.tab_strip.invalidate();
        self.session.media.push(MediaTab {
            id,
            file,
            content,
            zoom: Zoom::Fit,
            scroll: ScrollHandle::new(),
            grab: Point::default(),
        });
        self.select_tab(TabId::Media(id), w, cx)
    }

    pub(super) fn select_remaining(&mut self, w: &mut Window, cx: &mut Cx) {
        if let Some(previous) = self.nav.history.current() {
            self.select_tab(previous, w, cx)
        } else if let Some(tab) = self.session.media.last() {
            self.select_tab(TabId::Media(tab.id), w, cx)
        } else if let Some(tab) = self.session.tabs.last() {
            self.activate(tab.id, w, cx)
        } else {
            self.set_active_tab(None, cx);
            self.sync_search_target(w, cx);
            self.nav.nav_serial += 1;
            self.selection(cx);
            w.focus(&self.focus, cx);
        }
    }

    pub(super) fn close_selected(&mut self, selected: TabId, w: &mut Window, cx: &mut Cx) {
        match selected {
            TabId::Text(id) => self.close_tab(id, false, w, cx),
            TabId::Media(id) => {
                if let Some(i) = self.session.media.iter().position(|t| t.id == id) {
                    self.layout.tab_strip.invalidate();
                    self.session.media.remove(i).retire_image(Some(w), cx);
                    self.nav.history.remove(selected);
                    if self.session.active == Some(selected) {
                        self.select_remaining(w, cx)
                    }
                    cx.notify()
                }
            }
        }
    }
    pub(super) fn clear_media(&mut self, w: &mut Window, cx: &mut Cx) {
        self.layout.tab_strip.invalidate();
        for tab in self.session.media.drain(..) {
            tab.retire_image(Some(w), cx)
        }
    }

    fn metadata_card(&self, file: &Attachment, cx: &mut Cx) -> Stateful<Div> {
        let ui = self.ui();
        let path = file.path.clone();
        let title = name(&path);
        let (kind, explanation) = match file.kind {
            Kind::Binary => (K::BinaryFile, K::BinaryExplanation),
            Kind::TooLarge => (K::LargeFile, K::LargeExplanation),
            _ => (K::ExternalPdf, K::PdfExplanation),
        };
        let pdf = file.kind == Kind::Pdf;
        let action = if pdf {
            self.t(K::OpenPdfViewer)
        } else {
            self.t(K::SystemOpen)
        };
        let reveal = path.clone();
        let card = col()
            .p_4()
            .gap_3()
            .w(px(430.))
            .max_w_full()
            .rounded(px(POPOVER_RADIUS))
            .border_1()
            .border_color(rgb(ui.border_subtle))
            .bg(rgb(ui.bg_elevated))
            .child(
                row()
                    .gap_2()
                    .child(chrome::icon("document", 20., ui.text_primary))
                    .child(self.t(kind))
                    .child(spacer())
                    .child(file.metadata()),
            )
            .child(
                div()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(ui.text_muted))
                    .child(path.display().to_string()),
            )
            .child(
                div()
                    .text_color(rgb(ui.text_secondary))
                    .child(self.t(explanation)),
            )
            .child(
                row()
                    .child(self.primary_action(
                        "attachment-action",
                        action,
                        "external",
                        cx,
                        move |_, w, cx| {
                            let path = path.clone();
                            work(
                                w,
                                cx,
                                move || open_with_system(&path),
                                |s, result, _, cx| {
                                    if let Err(e) = result {
                                        s.notify_error(K::OpenFailed, e, cx)
                                    }
                                },
                            );
                        },
                    ))
                    .child(self.action(
                        "attachment-reveal",
                        self.t(K::RevealInFileManager),
                        false,
                        cx,
                        move |_, w, cx| {
                            let path = reveal.clone();
                            work(
                                w,
                                cx,
                                move || typeditor_sidebar::panels::reveal(&path),
                                |s, result, _, cx| {
                                    if let Err(e) = result {
                                        s.notify_error(K::OpenFailed, e, cx)
                                    }
                                },
                            );
                        },
                    )),
            );
        col()
            .id("attachment-view")
            .flex_1()
            .overflow_y_scroll()
            .child(
                col()
                    .min_h_full()
                    .items_center()
                    .justify_center()
                    .p_3()
                    .child(card),
            )
    }

    pub(super) fn media_body(&self, tab: &MediaTab, cx: &mut Cx) -> Div {
        let ui = self.ui();
        let body = col().flex_1().bg(rgb(ui.bg_canvas));
        let image = match &tab.content {
            Content::Metadata => return body.child(self.metadata_card(&tab.file, cx)),
            Content::Image(image) => image,
            Content::Loading | Content::Failed => {
                return body.items_center().justify_center().child(self.t(
                    if matches!(tab.content, Content::Loading) {
                        K::MediaLoading
                    } else {
                        K::ImageFailed
                    },
                ));
            }
        };
        let id = tab.id;
        let dims = image.size(0);
        let zoom = tab.zoom;
        let scroll = tab.scroll.clone();
        let device_scale = self.layout.scale_factor;
        let toolbar = row()
            .h(px(36.))
            .flex_shrink_0()
            .px_2()
            .gap_1()
            .bg(rgb(ui.bg_editor))
            .children(
                [
                    (String::new(), self.t(K::ZoomOut)),
                    (
                        if let Zoom::Logical(n) = zoom {
                            format!("{:.0}%", 100. * n)
                        } else {
                            "100%".into()
                        },
                        self.t(K::ResetZoom),
                    ),
                    (String::new(), self.t(K::ZoomIn)),
                    (self.t(K::MediaFit), self.t(K::MediaFit)),
                    ("1:1".into(), self.t(K::MediaPixels)),
                ]
                .into_iter()
                .enumerate()
                .map(|(i, (text, hint))| {
                    let active = matches!(
                        (i, zoom),
                        (3, Zoom::Fit) | (4, Zoom::Pixels) | (1, Zoom::Logical(_))
                    );
                    let control_id = ("image-zoom", i);
                    let mode = self.theme.mode();
                    let button = if i == 0 || i == 2 {
                        UiButton::new(control_id, mode, ui.bg_editor, hint)
                            .size(ControlSize::Lg)
                            .icon_only(if i == 0 { "zoom-out" } else { "zoom-in" })
                            .build()
                    } else {
                        UiToggle::new(control_id, mode, ui.bg_editor, text, active)
                            .size(ControlSize::Lg)
                            .variant(ToggleVariant::Segmented)
                            .build()
                            .aria_label(hint.clone())
                            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                    };
                    Self::bind_action(button, cx, move |s, w, cx| {
                        let Some(tab) = s.session.media.iter_mut().find(|t| t.id == id) else {
                            return;
                        };
                        let viewport = tab.scroll.bounds().size;
                        let old = tab.zoom.factor(dims, viewport, w.scale_factor());
                        tab.zoom = match i {
                            0 => tab.zoom.step(dims, viewport, w.scale_factor(), 0.8),
                            2 => tab.zoom.step(dims, viewport, w.scale_factor(), 1.25),
                            3 => Zoom::Fit,
                            4 => Zoom::Pixels,
                            _ => Zoom::Logical(1.),
                        };
                        let new = tab.zoom.factor(dims, viewport, w.scale_factor());
                        let off = tab.scroll.offset();
                        let center = |pos: Pixels, len: Pixels, pixels: i32| {
                            let extent = pixels as f32;
                            let half = f32::from(len) / 2.;
                            let middle = if extent * old <= half * 2. {
                                extent / 2.
                            } else {
                                (half - f32::from(pos)) / old
                            };
                            px((half - middle * new).clamp((half * 2. - extent * new).min(0.), 0.))
                        };
                        tab.scroll.set_offset(point(
                            center(off.x, viewport.width, dims.width.0),
                            center(off.y, viewport.height, dims.height.0),
                        ));
                        cx.notify();
                    })
                }),
            );
        let picture = img(image.clone())
            .id(("attachment", id))
            .object_fit(ObjectFit::Contain)
            .flex_shrink_0();
        let content = if zoom == Zoom::Fit {
            div().size_full().child(picture.size_full())
        } else {
            let factor = zoom.factor(dims, Size::default(), device_scale);
            let width = px(dims.width.0 as f32 * factor);
            let height = px(dims.height.0 as f32 * factor);
            col()
                .w(width)
                .h(height)
                .min_w_full()
                .min_h_full()
                .items_center()
                .justify_center()
                .child(picture.w(width).h(height))
        };
        let viewport = div()
            .id(("image-view", id))
            .flex_1()
            .min_h_0()
            .overflow_scroll()
            .track_scroll(&scroll)
            .cursor_grab()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, e: &MouseDownEvent, _, _| {
                    if let Some(tab) = s.session.media.iter_mut().find(|t| t.id == id) {
                        tab.grab = e.position - tab.scroll.offset()
                    }
                }),
            )
            .on_drag(Pan(id), |_, _, _, cx| cx.new(|_| Empty))
            .on_drag_move(cx.listener(move |s, e: &DragMoveEvent<Pan>, _, cx| {
                if e.drag(cx).0 == id
                    && let Some(tab) = s.session.media.iter().find(|t| t.id == id)
                {
                    tab.scroll.set_offset(e.event.position - tab.grab);
                    cx.notify()
                }
            }))
            .child(content);
        let info = row()
            .h(px(26.))
            .flex_shrink_0()
            .px_2()
            .gap_2()
            .bg(rgb(ui.bg_editor))
            .text_color(rgb(ui.text_secondary))
            .text_size(px(12.))
            .child(div().flex_1().truncate().child(name(&tab.file.path)))
            .child(format!(
                "{}   ·   {} × {} px",
                tab.file.metadata(),
                dims.width.0,
                dims.height.0
            ));
        body.child(toolbar).child(viewport).child(info)
    }
}

#[cfg(test)]
mod tests {
    use super::Zoom;
    use gpui::{DevicePixels, px, size};
    #[test]
    fn fit_zoom_respects_both_axes_and_one_to_one_uses_device_pixels() {
        let image = size(DevicePixels(800), DevicePixels(400));
        let viewport = size(px(640.), px(200.));
        assert_eq!(Zoom::Fit.factor(image, viewport, 1.), 0.5);
        assert_eq!(
            Zoom::Fit.step(image, viewport, 2., 1.25),
            Zoom::Logical(0.625)
        );
        assert_eq!(Zoom::Pixels.factor(image, viewport, 2.), 0.5);
        assert_eq!(Zoom::Logical(1.).factor(image, viewport, 2.), 1.);
        assert_eq!(
            Zoom::Logical(16.).step(image, viewport, 1., 1.25),
            Zoom::Logical(16.)
        );
        assert_eq!(
            Zoom::Logical(0.01).step(image, viewport, 1., 0.8),
            Zoom::Logical(0.01)
        );
    }
}
