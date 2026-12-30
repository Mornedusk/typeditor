//! Headless workspace search. Search runs off-thread and streams one batch
//! per matching file. Replacement is synchronous and belongs on an I/O worker.
mod files;
mod pattern;
mod replace;
#[cfg(test)]
mod tests;

pub use crate::contracts::search::*;
pub use replace::{
    apply_preserve_case, parse_replacement_template, replace_in_files, replace_in_text,
};

use crate::paths::key;
use crossbeam_channel::{Receiver, Sender, unbounded};
use files::{Filters, buffers, root_path};
use ignore::{WalkBuilder, WalkState};
use pattern::Pattern;
use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
    time::Instant,
};

/// Supply all open buffers, including clean ones, to give them precedence
/// over disk. Set `cancel` to stop a superseded search.
pub fn search_workspace(
    root: PathBuf,
    query: SearchQuery,
    overlays: Option<HashMap<PathBuf, String>>,
    cancel: Arc<AtomicBool>,
) -> Receiver<SearchEvent> {
    let (tx, rx) = unbounded();
    std::thread::spawn(move || {
        let started = Instant::now();
        let run = Run {
            tx: Mutex::new(Some(tx)),
            cancel,
            limit: query.max_results,
            matches: AtomicUsize::new(0),
            files: AtomicUsize::new(0),
            truncated: AtomicBool::new(false),
        };
        match run.walk(&root, &query, overlays.as_ref()) {
            Err(SearchError::InvalidPattern(message)) => {
                run.emit(SearchEvent::InvalidPattern(message));
                return;
            }
            Err(e) => run.emit(SearchEvent::Error(e.to_string())),
            Ok(()) => {}
        }
        run.emit(SearchEvent::Completed {
            total_files: run.files.load(Relaxed),
            total_matches: run.matches.load(Relaxed).min(run.limit),
            elapsed_ms: started.elapsed().as_millis() as u64,
            truncated: run.truncated.load(Relaxed),
        });
    });
    rx
}

/// Search an editor buffer without applying workspace path filters.
pub fn search_in_text(text: &str, query: &SearchQuery) -> Result<Vec<SearchMatch>, SearchError> {
    let pattern = Pattern::new(query)?;
    let mut matches = Vec::new();
    pattern.scan(&mut Pattern::searcher(), text.as_bytes(), |hit| {
        if matches.len() == query.max_results {
            return false;
        }
        matches.push(hit.preview());
        true
    })?;
    Ok(matches)
}

/// Establish a stable presentation order independent of worker scheduling.
pub fn sort_results(files: &mut [FileSearchResult]) {
    files.sort_unstable_by(|a, b| {
        a.rel_path
            .cmp(&b.rel_path)
            .then_with(|| a.path.cmp(&b.path))
    });
    for file in files {
        file.matches
            .sort_unstable_by_key(|m| (m.byte_range.start, m.byte_range.end));
    }
}

struct Run {
    // Serialize publication, never matching or I/O. The first worker that
    // observes cancellation closes the stream before traversal teardown.
    tx: Mutex<Option<Sender<SearchEvent>>>,
    cancel: Arc<AtomicBool>,
    limit: usize,
    files: AtomicUsize,
    matches: AtomicUsize,
    truncated: AtomicBool,
}

impl Run {
    fn stopped(&self) -> bool {
        if self.cancel.load(Relaxed) {
            self.emit(SearchEvent::Cancelled);
            return true;
        }
        self.truncated.load(Relaxed)
    }

    fn emit(&self, event: SearchEvent) {
        let mut slot = self.tx.lock().expect("search sender poisoned");
        let Some(tx) = slot.as_ref() else { return };
        if self.cancel.load(Relaxed) {
            let _ = tx.send(SearchEvent::Cancelled);
            *slot = None;
        } else if tx.send(event).is_err() {
            self.cancel.store(true, Relaxed);
            *slot = None;
        }
    }

    fn walk(
        &self,
        root: &Path,
        query: &SearchQuery,
        overlays: Option<&HashMap<PathBuf, String>>,
    ) -> Result<(), SearchError> {
        if self.stopped() {
            return Ok(());
        }
        let pattern = Pattern::new(query)?;
        let filters = Filters::new(query)?;
        let root = root_path(root)?;
        let buffers = buffers(&root, overlays);
        let mut walker = WalkBuilder::new(&root);
        walker
            .standard_filters(query.use_ignore_files)
            .require_git(false)
            .hidden(false)
            .follow_links(false);

        if !buffers.is_empty() {
            let mut rules = walker.build_matchers().pop();
            let mut searcher = Pattern::searcher();
            for (path, text) in buffers.values() {
                if self.stopped() {
                    return Ok(());
                }
                let Ok(rel) = path.strip_prefix(&root) else {
                    continue;
                };
                if filters.accepts(rel, rules.as_mut()) {
                    self.scan(&pattern, &mut searcher, path, rel, text.as_bytes());
                }
            }
        }
        if query.only_open_files || self.stopped() {
            return Ok(());
        }

        walker.build_parallel().run(|| {
            let mut searcher = Pattern::searcher();
            let pattern = &pattern;
            let filters = &filters;
            let root = &root;
            let buffers = &buffers;
            Box::new(move |entry| {
                if self.stopped() {
                    return WalkState::Quit;
                }
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(e) => {
                        self.emit(SearchEvent::Error(e.to_string()));
                        return WalkState::Continue;
                    }
                };
                let path = entry.path();
                let Ok(rel) = path.strip_prefix(root) else {
                    return WalkState::Skip;
                };
                if entry.file_type().is_some_and(|kind| kind.is_dir()) {
                    return if filters.excluded(rel) {
                        WalkState::Skip
                    } else {
                        WalkState::Continue
                    };
                }
                if entry.file_type().is_some_and(|kind| kind.is_file())
                    && !entry.path_is_symlink()
                    && filters.accepts(rel, None)
                    && (buffers.is_empty() || !buffers.contains_key(&key(path)))
                {
                    match File::open(path) {
                        Ok(file) => self.scan(pattern, &mut searcher, path, rel, file),
                        Err(e) => self.emit(SearchEvent::Error(format!("{}: {e}", path.display()))),
                    }
                }
                WalkState::Continue
            })
        });
        Ok(())
    }

    fn scan(
        &self,
        pattern: &Pattern,
        searcher: &mut grep_searcher::Searcher,
        path: &Path,
        rel: &Path,
        input: impl Read,
    ) {
        let mut matches = Vec::new();
        let mut reader = Chunks {
            input,
            run: self,
            hasher: blake3::Hasher::new(),
        };
        let mut overflow = false;
        let result = pattern.scan(searcher, &mut reader, |hit| {
            if self.stopped() {
                return false;
            }
            // Look one match beyond the budget to distinguish exact fits.
            if matches.len() >= self.limit.saturating_sub(self.matches.load(Relaxed)) {
                overflow = true;
                return false;
            }
            matches.push(hit.preview());
            true
        });
        if self.cancel.load(Relaxed) {
            return;
        }
        // The sink may stop at the limit before the reader reaches a NUL.
        // Validate and hash the remainder without allocating more previews.
        let result = result.and_then(|()| {
            if overflow {
                io::copy(&mut reader, &mut io::sink())?;
            }
            Ok(())
        });
        if let Err(e) = result {
            if e.kind() != io::ErrorKind::InvalidData && !self.stopped() {
                self.emit(SearchEvent::Error(format!("{}: {e}", path.display())));
            }
            return;
        }
        let count = matches.len();
        if count == 0 && !overflow {
            return;
        }
        let used = self.matches.fetch_add(count, Relaxed);
        let available = self.limit.saturating_sub(used);
        if overflow || count > available {
            self.truncated.store(true, Relaxed);
            matches.truncate(available);
        }
        if !matches.is_empty() {
            self.files.fetch_add(1, Relaxed);
            self.emit(SearchEvent::File(FileSearchResult {
                path: path.to_owned(),
                rel_path: rel.to_string_lossy().replace('\\', "/"),
                content_digest: reader.hasher.finalize().into(),
                matches,
            }));
        }
    }
}

/// Check even when a file has no matching lines. A late NUL discards any
/// earlier hits from the same file before it can consume the shared budget.
struct Chunks<'a, R> {
    input: R,
    run: &'a Run,
    hasher: blake3::Hasher,
}

impl<R: Read> Read for Chunks<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.run.stopped() {
            return Err(io::Error::other("search stopped"));
        }
        let size = buf.len().min(64 * 1024);
        let n = self.input.read(&mut buf[..size])?;
        if memchr::memchr(0, &buf[..n]).is_some() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.hasher.update(&buf[..n]);
        Ok(n)
    }
}
