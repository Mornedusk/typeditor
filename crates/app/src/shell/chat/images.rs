use super::queue::reveal_scroll_item;
use super::*;
use ::image::{Frame, RgbaImage};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use typeditor_ai::ImageAttachment;
use typeditor_theme::tokens::FOCUS_CLEARANCE;

mod decode;
use decode::{MAX_BYTES, MAX_CLIPBOARD_BYTES, Source};

const MAX_IMAGES: usize = 8;
const EXTENSIONS: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];
const CHIP_SIZE: f32 = 48.;

#[derive(IntoElement)]
struct ImageStrip {
    key: (&'static str, u64),
    viewport: Stateful<Div>,
    chips: Vec<(u64, Stateful<Div>)>,
}

impl RenderOnce for ImageStrip {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        w.with_id(self.key, |w| {
            let scroll = w
                .use_keyed_state("focus-scroll", cx, |_, _| ScrollHandle::new())
                .read(cx)
                .clone();
            self.viewport
                .track_scroll(&scroll)
                .children(
                    self.chips
                        .into_iter()
                        .enumerate()
                        .map(|(index, (id, chip))| {
                            reveal_scroll_item(chip, id, index, Axis::Horizontal, &scroll, w, cx)
                        }),
                )
        })
    }
}

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone)]
pub(in crate::shell) struct Photo {
    id: u64,
    attachment: Arc<ImageAttachment>,
    thumbnail: Arc<RgbaImage>,
    history: Option<Arc<ImageAttachment>>,
}

impl Photo {
    pub(in crate::shell) fn attachment(&self) -> &ImageAttachment {
        &self.attachment
    }

    pub(in crate::shell) fn for_history(&self) -> Self {
        Self {
            id: self.id,
            attachment: self.history.as_ref().unwrap_or(&self.attachment).clone(),
            thumbnail: self.thumbnail.clone(),
            history: None,
        }
    }
}

#[derive(Clone, Copy)]
enum Problem {
    Invalid,
    Limit,
}

impl Problem {
    fn key(self) -> K {
        match self {
            Self::Invalid => K::ChatInvalidImage,
            Self::Limit => K::ChatImageLimit,
        }
    }
}

struct Pending {
    id: u64,
    count: usize,
    decoded: Option<Vec<Result<Photo, Problem>>>,
}

struct Lightbox {
    request: u64,
    photo: Photo,
    texture: Option<Arc<RenderImage>>,
}

#[derive(Default)]
pub(in crate::shell) struct ImageState {
    pub(in crate::shell) draft: Vec<Photo>,
    textures: HashMap<u64, Arc<RenderImage>>,
    visible: HashMap<u64, Arc<RgbaImage>>,
    painted: HashMap<u64, Arc<RgbaImage>>,
    pending: VecDeque<Pending>,
    picker: Option<u64>,
    cancellation: Arc<AtomicBool>,
    lightbox: Option<Lightbox>,
}

impl ImageState {
    pub(in crate::shell) fn loading(&self) -> bool {
        self.picker.is_some() || !self.pending.is_empty()
    }

    pub(in crate::shell) fn needs_sync(&self, open: bool) -> bool {
        if open {
            self.draft
                .iter()
                .any(|photo| !self.textures.contains_key(&photo.id))
        } else {
            !self.textures.is_empty()
                || !self.visible.is_empty()
                || !self.painted.is_empty()
                || self.lightbox.is_some()
        }
    }

    pub(in crate::shell) fn cancel_pending(&mut self, cx: &mut App) {
        self.cancellation.store(true, Ordering::Relaxed);
        self.cancellation = Arc::default();
        self.picker = None;
        if !self.pending.is_empty() {
            cx.background_spawn({
                let pending = std::mem::take(&mut self.pending);
                async move { drop(pending) }
            })
            .detach();
        }
    }

    fn close_lightbox(&mut self, w: Option<&mut Window>, cx: &mut App) {
        if let Some(lightbox) = self.lightbox.take()
            && let Some(texture) = lightbox.texture
        {
            retire_texture(texture, w, cx);
        }
    }

    pub(in crate::shell) fn retire(&mut self, mut w: Option<&mut Window>, cx: &mut App) {
        self.cancel_pending(cx);
        self.close_lightbox(w.as_deref_mut(), cx);
        self.visible.clear();
        self.painted.clear();
        for (_, texture) in self.textures.drain() {
            retire_texture(texture, w.as_deref_mut(), cx);
        }
        if w.is_none() && !self.draft.is_empty() {
            let draft = std::mem::take(&mut self.draft);
            cx.background_spawn(async move { drop(draft) }).detach();
        }
    }
}

fn texture(pixels: RgbaImage) -> Arc<RenderImage> {
    Arc::new(RenderImage::new([Frame::new(pixels)]))
}

fn retire_texture(texture: Arc<RenderImage>, w: Option<&mut Window>, cx: &mut App) {
    cx.drop_image(texture.clone(), w);
    cx.background_spawn(async move { drop(texture) }).detach();
}

pub(in crate::shell) fn image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| EXTENSIONS.iter().any(|kind| ext.eq_ignore_ascii_case(kind)))
}

impl Workbench {
    fn accepts_chat_images(&self) -> bool {
        self.live.connected() && !self.live.switching && self.live.snapshot.caps.supports_images
    }

    fn image_notice(&mut self, key: K, cx: &mut Cx) {
        self.overlay.notice = Some(key);
        cx.notify();
        self.notify_assistant(cx);
    }

    fn image_slots(&self) -> usize {
        let images = &self.assistant.chat.images;
        let pending = images
            .pending
            .iter()
            .map(|batch| batch.count)
            .sum::<usize>();
        MAX_IMAGES.saturating_sub(images.draft.len() + pending)
    }

    fn load_chat_images(&mut self, sources: Vec<Source>, limit: bool, w: &mut Window, cx: &mut Cx) {
        if limit {
            self.image_notice(K::ChatImageLimit, cx);
        }
        if sources.is_empty() {
            return;
        }
        let id = next_id();
        let images = &mut self.assistant.chat.images;
        images.pending.push_back(Pending {
            id,
            count: sources.len(),
            decoded: None,
        });
        let cancellation = images.cancellation.clone();
        let generation = self.live.generation;
        work(
            w,
            cx,
            move || {
                sources
                    .into_iter()
                    .take_while(|_| !cancellation.load(Ordering::Relaxed))
                    .map(Source::read)
                    .collect::<Vec<_>>()
            },
            move |s, decoded, w, cx| {
                let accepted = s.accepts_chat_images();
                let images = &mut s.assistant.chat.images;
                let Some(pending) = images.pending.iter_mut().find(|batch| batch.id == id) else {
                    retire(decoded, cx);
                    return;
                };
                if generation != s.live.generation {
                    images.cancel_pending(cx);
                    retire(decoded, cx);
                    s.notify_assistant(cx);
                    return;
                }
                pending.decoded = Some(decoded);
                let mut notice = None;
                while images
                    .pending
                    .front()
                    .is_some_and(|batch| batch.decoded.is_some())
                {
                    let Some(decoded) = images.pending.pop_front().and_then(|batch| batch.decoded)
                    else {
                        break;
                    };
                    if !accepted {
                        retire(decoded, cx);
                        notice = Some(K::ChatImagesUnsupported);
                        continue;
                    }
                    for result in decoded {
                        match result {
                            Ok(photo) => images.draft.push(photo),
                            Err(problem) => notice = Some(problem.key()),
                        }
                    }
                }
                if let Some(key) = notice {
                    s.image_notice(key, cx);
                }
                s.sync_chat_images(w, cx);
                s.notify_assistant(cx);
            },
        );
        self.notify_assistant(cx);
    }

    pub(in crate::shell) fn paste_chat_images(
        &mut self,
        item: &ClipboardItem,
        w: &mut Window,
        cx: &mut Cx,
    ) -> bool {
        let mut entries = item
            .entries
            .iter()
            .filter_map(|entry| match entry {
                ClipboardEntry::Image(image) => Some(image),
                _ => None,
            })
            .peekable();
        if entries.peek().is_none() {
            return false;
        }
        if !self.accepts_chat_images() {
            self.image_notice(K::ChatImagesUnsupported, cx);
            return true;
        }
        let slots = self.image_slots();
        let mut limit = false;
        let mut sources = Vec::new();
        for image in entries {
            if sources.len() == slots {
                limit = true;
                break;
            }
            let max = if image.format == gpui::ImageFormat::Png {
                MAX_BYTES
            } else {
                MAX_CLIPBOARD_BYTES
            };
            if image.bytes.len() > max {
                limit = true;
                continue;
            }
            sources.push(Source::Clipboard(image.bytes.clone()));
        }
        self.load_chat_images(sources, limit, w, cx);
        true
    }

    pub(in crate::shell) fn attach_chat_images(
        &mut self,
        paths: Vec<PathBuf>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if paths.is_empty() {
            return;
        }
        if !self.accepts_chat_images() {
            self.image_notice(K::ChatImagesUnsupported, cx);
            return;
        }
        let slots = self.image_slots();
        let limit = paths.len() > slots;
        let sources = paths.into_iter().take(slots).map(Source::File).collect();
        self.load_chat_images(sources, limit, w, cx);
    }

    pub(in crate::shell) fn pick_chat_images(&mut self, w: &mut Window, cx: &mut Cx) {
        if !self.accepts_chat_images() {
            self.image_notice(K::ChatImagesUnsupported, cx);
            return;
        }
        if self.image_slots() == 0 {
            self.image_notice(K::ChatImageLimit, cx);
            return;
        }
        let images = &mut self.assistant.chat.images;
        if images.picker.is_some() {
            return;
        }
        let id = next_id();
        images.picker = Some(id);
        let generation = self.live.generation;
        let label = self.t(K::ChatAttachImage);
        work(
            w,
            cx,
            move || {
                rfd::FileDialog::new()
                    .add_filter(label, &EXTENSIONS)
                    .pick_files()
            },
            move |s, paths, w, cx| {
                let images = &mut s.assistant.chat.images;
                if images.picker != Some(id) {
                    return;
                }
                images.picker = None;
                if s.live.generation == generation
                    && let Some(paths) = paths
                {
                    s.attach_chat_images(paths, w, cx);
                }
                s.notify_assistant(cx);
            },
        );
        self.notify_assistant(cx);
    }

    pub(in crate::shell) fn sync_chat_images(&mut self, w: &mut Window, cx: &mut Cx) {
        let open = self.assistant.open;
        let images = &mut self.assistant.chat.images;
        if !open {
            images.visible.clear();
            images.painted.clear();
        }
        let mut changed = false;
        let in_view = |id: u64| {
            open && (images.visible.contains_key(&id) || images.draft.iter().any(|p| p.id == id))
        };
        for (_, render) in images.textures.extract_if(|id, _| !in_view(*id)) {
            changed = true;
            retire_texture(render, Some(w), cx);
        }
        if open {
            let draft = images
                .draft
                .iter()
                .map(|photo| (photo.id, &photo.thumbnail));
            for (id, pixels) in draft.chain(images.visible.iter().map(|(&id, pixels)| (id, pixels)))
            {
                images.textures.entry(id).or_insert_with(|| {
                    changed = true;
                    texture((**pixels).clone())
                });
            }
        }
        if images
            .lightbox
            .as_ref()
            .is_some_and(|lightbox| !images.textures.contains_key(&lightbox.photo.id))
        {
            images.close_lightbox(Some(w), cx);
            changed = true;
        }
        if changed {
            self.notify_assistant(cx);
        }
    }

    pub(in crate::shell) fn observe_chat_images(&self, cx: &mut Cx) -> impl IntoElement + use<> {
        let weak = cx.weak_entity();
        let generation = self.live.generation;
        canvas(
            |_, _, _| (),
            move |_, _, w, cx| {
                w.defer(cx, move |w, cx| {
                    let Some(owner) = weak.upgrade() else {
                        return;
                    };
                    owner.update(cx, |s, cx| {
                        if s.live.generation == generation {
                            let images = &mut s.assistant.chat.images;
                            if !images.visible.is_empty() || !images.painted.is_empty() {
                                images.visible.clear();
                                std::mem::swap(&mut images.visible, &mut images.painted);
                                s.sync_chat_images(w, cx);
                            }
                        }
                    });
                });
            },
        )
        .absolute()
        .size(px(0.))
    }

    fn remove_chat_image(&mut self, id: u64, w: &mut Window, cx: &mut Cx) {
        let draft = &mut self.assistant.chat.images.draft;
        if let Some(i) = draft.iter().position(|photo| photo.id == id) {
            retire(draft.remove(i), cx);
            self.sync_chat_images(w, cx);
            self.notify_assistant(cx);
        }
    }

    fn zoom_chat_image(&mut self, photo: &Photo, w: &mut Window, cx: &mut Cx) {
        let images = &mut self.assistant.chat.images;
        if !images.textures.contains_key(&photo.id) {
            return;
        }
        images.close_lightbox(Some(w), cx);
        let request = next_id();
        images.lightbox = Some(Lightbox {
            request,
            photo: photo.clone(),
            texture: None,
        });
        let attachment = photo.attachment.clone();
        work(
            w,
            cx,
            move || decode::zoom(&attachment),
            move |s, decoded, w, cx| {
                let Some(lightbox) = &mut s.assistant.chat.images.lightbox else {
                    retire(decoded, cx);
                    return;
                };
                if lightbox.request != request {
                    retire(decoded, cx);
                    return;
                }
                match decoded {
                    Ok(pixels) => {
                        lightbox.texture = Some(texture(pixels));
                        s.notify_assistant(cx);
                    }
                    Err(problem) => {
                        s.assistant.chat.images.close_lightbox(Some(w), cx);
                        s.image_notice(problem.key(), cx);
                    }
                }
            },
        );
        self.notify_assistant(cx);
    }

    fn chat_image_chip(&self, id: u64) -> Stateful<Div> {
        let mode = self.theme.mode();
        let ui = self.ui();
        div()
            .id(("chat-image", id as usize))
            .group("chat-image")
            .relative()
            .size(px(CHIP_SIZE))
            .flex_shrink_0()
            .rounded(px(5.))
            .border_1()
            .border_color(rgb(ui.border_subtle))
            .bg(rgb(ui.bg_elevated))
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(move |d| focus_ring(d, mode))
    }

    pub(in crate::shell) fn image_strip(
        &self,
        photos: &[Photo],
        draft: bool,
        cx: &mut Cx,
    ) -> Option<AnyElement> {
        if photos.is_empty() {
            return None;
        }
        let ui = self.ui();
        let textures = &self.assistant.chat.images.textures;
        let weak = cx.weak_entity();
        let generation = self.live.generation;
        let strip_id = if draft {
            "draft-image-strip"
        } else {
            "message-image-strip"
        };
        let viewport = row()
            .id(strip_id)
            .debug_selector(move || strip_id.into())
            .w_full()
            .p(px(FOCUS_CLEARANCE))
            .h(px(CHIP_SIZE + 2. * FOCUS_CLEARANCE))
            .flex_shrink_0()
            .overflow_x_scroll()
            .gap(px(4.));
        let chips = photos.iter().enumerate().map(|(index, photo)| {
            let id = photo.id;
            let label = photo
                .attachment()
                .name
                .clone()
                .unwrap_or_else(|| self.t(K::ChatClipboardImage));
            let zoom = photo.clone();
            let weak = weak.clone();
            let thumbnail = photo.thumbnail.clone();
            let image = textures.get(&id).map(|texture| {
                img(texture.clone())
                    .size_full()
                    .object_fit(ObjectFit::Contain)
            });
            let chip = self
                .chat_image_chip(id)
                .debug_selector(move || {
                    if draft {
                        format!("chat-draft-image-{index}")
                    } else {
                        format!("chat-image-{id}")
                    }
                })
                .icon_hint(label)
                .on_click(cx.listener(move |s, _, w, cx| s.zoom_chat_image(&zoom, w, cx)))
                .child(
                    div()
                        .size_full()
                        .overflow_hidden()
                        .rounded(px(4.))
                        .children(image),
                )
                .when(!draft, |chip| {
                    chip.child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, w, cx| {
                                if bounds.intersects(&w.content_mask().bounds)
                                    && let Some(owner) = weak.upgrade()
                                {
                                    owner.update(cx, |s, _| {
                                        if s.live.generation == generation {
                                            s.assistant.chat.images.painted.insert(id, thumbnail);
                                        }
                                    });
                                }
                            },
                        )
                        .absolute()
                        .inset_0(),
                    )
                })
                .when(draft, |chip| {
                    chip.child(
                        self.icon_button(
                            ("chat-remove-image", id as usize),
                            "x",
                            self.t(K::ChatRemoveImage),
                            false,
                            cx,
                            move |s, w, cx| s.remove_chat_image(id, w, cx),
                        )
                        .debug_selector(move || format!("chat-remove-image-{index}"))
                        .absolute()
                        .top_0()
                        .right_0()
                        .invisible()
                        .group_hover("chat-image", |button| button.visible())
                        .size(px(20.))
                        .bg(rgb(ui.bg_elevated)),
                    )
                });
            (id, chip)
        });
        if photos.len() == 1 {
            return Some(
                viewport
                    .children(chips.map(|(_, chip)| chip))
                    .into_any_element(),
            );
        }
        let key = (strip_id, if draft { generation } else { photos[0].id });
        Some(
            ImageStrip {
                key,
                viewport,
                chips: chips.collect(),
            }
            .into_any_element(),
        )
    }

    pub(in crate::shell) fn image_lightbox(&self, cx: &mut Cx) -> Option<AnyElement> {
        if !self.assistant.open {
            return None;
        }
        let images = &self.assistant.chat.images;
        let lightbox = images.lightbox.as_ref()?;
        let render = lightbox
            .texture
            .as_ref()
            .or_else(|| images.textures.get(&lightbox.photo.id))?;
        let ui = self.ui();
        let label = lightbox
            .photo
            .attachment()
            .name
            .clone()
            .unwrap_or_else(|| self.t(K::ChatClipboardImage));
        let panel = div()
            .id("chat-image-lightbox")
            .debug_selector(|| "chat-image-lightbox".into())
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x00000099))
            .p_2()
            .on_click(cx.listener(|s, _, w, cx| {
                s.assistant.chat.images.close_lightbox(Some(w), cx);
                s.notify_assistant(cx);
            }))
            .child(
                col()
                    .size_full()
                    .rounded(px(8.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(rgb(ui.border_subtle))
                    .bg(rgb(ui.bg_elevated))
                    .child(
                        row()
                            .flex_shrink_0()
                            .gap_2()
                            .h(px(28.))
                            .px_2()
                            .text_size(px(12.))
                            .text_color(rgb(ui.text_primary))
                            .child(div().flex_1().truncate().child(label))
                            .child(
                                self.icon_button(
                                    "chat-image-close",
                                    "x",
                                    self.t(K::Close),
                                    false,
                                    cx,
                                    |s, w, cx| {
                                        s.assistant.chat.images.close_lightbox(Some(w), cx);
                                        s.notify_assistant(cx);
                                    },
                                )
                                .debug_selector(|| "chat-image-close".into()),
                            ),
                    )
                    .child(
                        img(render.clone())
                            .w_full()
                            .flex_1()
                            .min_h_0()
                            .object_fit(ObjectFit::Contain),
                    ),
            );
        Some(deferred(panel).with_priority(2).into_any_element())
    }
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
pub(in crate::shell) fn assert_chat_image_chip_focus(
    v: &mut VisualTestContext,
    shell: &Entity<Workbench>,
    chip_bounds: Bounds<Pixels>,
    viewport: Bounds<Pixels>,
) {
    use crate::shell::tests::assert_field_paint;
    use typeditor_theme::tokens::focus_ring_shadow;

    let mode = v.update(|_, cx| shell.read(cx).theme.mode());
    let core = mode.surfaces().focus;
    assistant::tab_to_painted_focus(v, "chat-draft-image-0", core, "tab");
    let mut chip = v.update(|w, cx| {
        assert_field_paint(w, chip_bounds, viewport, core);
        let focus = w.focused(cx).expect("keyboard focus");
        let s = shell.read(cx);
        let id = s.assistant.chat.images.draft[0].id;
        s.chat_image_chip(id).track_focus(&focus)
    });
    v.draw(point(px(0.), px(0.)), chip_bounds.size, |w, cx| {
        let style = chip.interactivity().compute_style(None, None, w, cx);
        assert_eq!(style.border_color, Some(rgb(core).into()));
        assert_eq!(style.box_shadow, [focus_ring_shadow(mode)]);
        div()
    });
}

#[cfg(all(test, feature = "desktop", debug_assertions))]
mod tests;
