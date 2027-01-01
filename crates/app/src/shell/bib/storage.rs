use super::*;
use std::{io, sync::LazyLock};
use typeditor_core::bib::export_slim_bibtex;

mod files;
#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct Storage {
    pins: Arc<parking_lot::Mutex<PinQueue>>,
    export_busy: bool,
}

#[derive(Default)]
struct PinQueue {
    pending: HashSet<String>,
    generation: u64,
    running: bool,
}

// A single permit serializes reading and updating the shared sidecar across tabs.
// Waiting for it does not occupy a thread or hold a mutex across file I/O.
struct PinUpdatePermit;

static PIN_UPDATE: LazyLock<(async_channel::Sender<()>, async_channel::Receiver<()>)> =
    LazyLock::new(|| {
        let channel = async_channel::bounded(1);
        channel
            .0
            .try_send(())
            .expect("initialize pin update permit");
        channel
    });

impl PinUpdatePermit {
    async fn acquire() -> Self {
        PIN_UPDATE
            .1
            .recv()
            .await
            .expect("pin update channel stays open");
        Self
    }
}

impl Drop for PinUpdatePermit {
    fn drop(&mut self) {
        PIN_UPDATE
            .0
            .try_send(())
            .expect("release pin update permit");
    }
}

fn flip(keys: &mut HashSet<String>, key: String) {
    if !keys.remove(&key) {
        keys.insert(key);
    }
}

async fn run_pin_updates(
    root: &Path,
    path: &Path,
    queue: &parking_lot::Mutex<PinQueue>,
) -> io::Result<HashSet<String>> {
    loop {
        let changes = std::mem::take(&mut queue.lock().pending);
        let result = {
            let _permit = PinUpdatePermit::acquire().await;
            files::update_pins(root, path, &changes)
        };
        let mut queue = queue.lock();
        let queued = !queue.pending.is_empty();
        if result.is_err() {
            for key in changes {
                flip(&mut queue.pending, key);
            }
        }
        if !queued || queue.pending.is_empty() {
            queue.running = false;
            return result;
        }
    }
}

impl BibManagerView {
    pub(super) fn load_pins(&mut self, cx: &mut Context<Self>) {
        let generation = {
            let mut queue = self.storage.pins.lock();
            if queue.running {
                return;
            }
            queue.running = true;
            queue.generation = queue.generation.wrapping_add(1);
            queue.generation
        };
        let root = self.root.clone();
        let path = self.path.clone();
        let queue = self.storage.pins.clone();
        let (send, receive) = async_channel::bounded(1);
        cx.background_spawn(async move {
            let result = run_pin_updates(&root, &path, &queue).await;
            if let Err(error) = &result {
                tracing::warn!(path = %path.display(), %error, "bibliography pins could not be saved or loaded");
            }
            // The manager can close while the independent writer finishes its queue.
            if send.try_send(result).is_err() {
                tracing::debug!("bibliography pin completion receiver closed");
            }
        })
        .detach();
        cx.spawn(async move |view, cx| {
            let Ok(result) = receive.recv().await else {
                return;
            };
            if view
                .update(cx, |this, cx| {
                    if this.storage.pins.lock().generation != generation {
                        return;
                    }
                    match result {
                        Ok(pins) if pins != this.pinned => {
                            this.pinned = pins;
                            this.refresh_cards(cx);
                        }
                        Ok(_) => (),
                        Err(_) => {
                            this.notice = Some(K::SaveFailed);
                            cx.notify();
                        }
                    }
                })
                .is_err()
            {
                tracing::debug!("bibliography pin completion could not reach its view");
            }
        })
        .detach();
    }

    pub(super) fn toggle_pin(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(entry) = self.doc.entries.get(index).filter(|_| self.is_current(cx)) else {
            self.notice = Some(K::BibStale);
            cx.notify();
            return;
        };
        let key = entry.key.clone();
        flip(&mut self.pinned, key.clone());
        flip(&mut self.storage.pins.lock().pending, key);
        self.notice = None;
        self.refresh_cards(cx);
        self.load_pins(cx);
    }

    pub(super) fn export_slim(&mut self, cx: &mut Context<Self>) {
        if self.storage.export_busy {
            return;
        }
        if !self.is_current(cx) {
            self.notice = Some(K::BibStale);
            cx.notify();
            return;
        }
        self.storage.export_busy = true;
        self.notice = None;
        cx.notify();
        let title = self.t(K::BibExportSlim);
        let original = self.path.clone();
        let stamp = self.stamp();
        let source = self.source.clone();
        let doc = self.doc.clone();
        let counts = self.counts.clone();
        let strip = self.strip;
        cx.spawn(async move |view, cx| {
            let chosen = cx
                .background_spawn(async move {
                    let mut name = original.file_stem().unwrap_or_default().to_os_string();
                    name.push("-slim.bib");
                    let mut dialog = rfd::FileDialog::new()
                        .set_title(title)
                        .set_file_name(name.to_string_lossy().into_owned())
                        .add_filter("BibTeX", &["bib"]);
                    if let Some(parent) = original.parent() {
                        dialog = dialog.set_directory(parent);
                    }
                    (original, dialog.save_file())
                })
                .await;
            let (original, destination) = chosen;
            let Ok(Some(destination)) = view.update(cx, |this, cx| {
                let Some(destination) = destination else {
                    this.storage.export_busy = false;
                    return None;
                };
                if !this.is_current(cx) || this.stamp() != stamp {
                    this.storage.export_busy = false;
                    this.notice = Some(K::BibStale);
                    cx.notify();
                    return None;
                }
                Some(destination)
            }) else {
                return;
            };
            let result = cx
                .background_spawn(async move {
                    files::write_slim(&original, &destination, &source, &doc, &counts, strip)
                })
                .await;
            let notice = match result {
                Ok(()) => None,
                Err(error) => {
                    tracing::warn!(%error, "slim bibliography export failed");
                    Some(if error.kind() == io::ErrorKind::InvalidInput {
                        K::FileChanged
                    } else {
                        K::SaveFailed
                    })
                }
            };
            if view
                .update(cx, |this, cx| {
                    this.storage.export_busy = false;
                    if let Some(notice) = notice {
                        this.notice = Some(notice);
                        cx.notify();
                    }
                })
                .is_err()
            {
                tracing::debug!("slim export completion could not reach its view");
            }
        })
        .detach();
    }
}
