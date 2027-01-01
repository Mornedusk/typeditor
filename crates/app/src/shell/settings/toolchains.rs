//! Version labels come from the locked build or a real server handshake.
use super::*;
use crossbeam_channel::{Receiver, Sender, TryRecvError, after, bounded, select};
use typeditor_core::lsp::LspClient;

#[derive(Default)]
pub(super) struct Verification {
    generation: u64,
    server: Option<(Option<PathBuf>, LspStatus)>,
    scan: Option<(PathBuf, Option<Result<usize, String>>)>,
    cancel: Option<Sender<()>>,
}
impl Clone for Verification {
    fn clone(&self) -> Self {
        Self {
            generation: self.generation,
            // A snapshot can be restored after a rejected settings change.
            // A cancelled probe must be eligible to start again.
            server: if self.cancel.is_none() {
                self.server.clone()
            } else {
                None
            },
            scan: self.scan.clone(),
            cancel: None,
        }
    }
}
impl Verification {
    pub(super) fn invalidate(&mut self) {
        drop(self.cancel.take());
        self.generation += 1;
        self.server = None;
        self.scan = None;
    }
}

fn wait_for_probe(
    cancel: &Receiver<()>,
    events: &Receiver<()>,
    deadline: Instant,
    status: impl Fn() -> LspStatus,
) -> Option<LspStatus> {
    loop {
        if cancel.try_recv() != Err(TryRecvError::Empty) {
            return None;
        }
        let status = status();
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        if status != LspStatus::Starting {
            return Some(status);
        }
        select! {
            recv(cancel) -> _ => return None,
            recv(after(remaining)) -> _ => break,
            recv(events) -> event => if event.is_err() {
                return Some(LspStatus::Failed {
                    message: LspError::Stopped.to_string(),
                });
            },
        }
    }
    Some(LspStatus::Failed {
        message: LspError::Timeout.to_string(),
    })
}

fn locked_version(name: &str) -> Option<&'static str> {
    static VERSIONS: std::sync::LazyLock<HashMap<&str, &str>> = std::sync::LazyLock::new(|| {
        include_str!("../../../../../Cargo.lock")
            .split("[[package]]")
            .filter_map(|entry| {
                let mut lines = entry.trim().lines();
                let name = lines.next()?.strip_prefix("name = ")?.trim_matches('"');
                let version = lines.next()?.strip_prefix("version = ")?.trim_matches('"');
                Some((name, version))
            })
            .collect()
    });
    VERSIONS.get(name).copied()
}

fn restart_disabled(enabled: bool, status: Option<&LspStatus>) -> Option<K> {
    if !enabled {
        Some(K::EnableService)
    } else {
        matches!(status, None | Some(LspStatus::Starting)).then_some(K::CheckVersion)
    }
}

impl Workbench {
    pub(super) fn embedded_tool(&self, name: &str) -> Div {
        let version = locked_version(name);
        col()
            .gap(px(4.))
            .child(
                controls::property_frame(
                    row(),
                    self.theme.mode(),
                    self.theme.mode().surfaces().combo_bg,
                )
                .px(px(8.))
                .child(self.t(K::Bundled)),
            )
            .when_some(version, |d, v| {
                d.child(self.verification_row(Some(true), format!("Version: {v}")))
            })
    }
    fn probe_server(&mut self, restart: bool, w: &Window, cx: &mut Cx) {
        if self.session.project.is_some() {
            if restart && self.settings.lsp_enabled {
                cx.emit(LspSettingsChanged::Restart);
            }
            return;
        }
        let Some(sheet) = self.overlay.settings.as_ref().map(Entity::entity_id) else {
            return;
        };
        let config = self.settings.lsp_config();
        let tools = &mut self.settings.dialog.tools;
        tools.invalidate();
        let generation = tools.generation;
        tools.server = Some((
            config.override_path.clone(),
            if config.enabled {
                LspStatus::Starting
            } else {
                LspStatus::Stopped
            },
        ));
        gpui::App::notify(cx, sheet);
        if !config.enabled {
            return;
        }
        let (cancel, cancellation) = bounded(0);
        tools.cancel = Some(cancel);
        work(
            w,
            cx,
            move || {
                if cancellation.try_recv() != Err(TryRecvError::Empty) {
                    return None;
                }
                let deadline = Instant::now() + Duration::from_secs(10);
                let client = LspClient::start(std::env::temp_dir(), config);
                let events = client.subscribe_events();
                let status = wait_for_probe(&cancellation, &events, deadline, || client.status());
                client.shutdown();
                status
            },
            move |s, status, _, cx| {
                let c = &mut s.settings;
                let t = &mut c.dialog.tools;
                if s.overlay.settings.as_ref().map(Entity::entity_id) != Some(sheet) {
                    return;
                }
                if t.generation == generation
                    && t.cancel.is_some()
                    && let Some(status) = status
                    && let Some((path, result)) = &mut t.server
                {
                    drop(t.cancel.take());
                    if *path == c.lsp_override_path && c.lsp_enabled && s.session.project.is_none()
                    {
                        *result = status;
                    } else {
                        t.server = None;
                    }
                    gpui::App::notify(cx, sheet);
                }
            },
        )
    }
    pub(super) fn tinymist_field(&self, w: &Window, cx: &mut Cx) -> Div {
        let c = &self.settings;
        let version = BUNDLED_TINYMIST_VERSION;
        let bundled = format!("{} {version}", self.tr.text(K::Bundled));
        let live = self.session.project.as_ref().map(|_| self.lsp_status());
        let status = live.as_ref().or_else(|| {
            c.dialog
                .tools
                .server
                .as_ref()
                .filter(|(path, status)| {
                    *path == c.lsp_override_path && (*status != LspStatus::Stopped) == c.lsp_enabled
                })
                .map(|(_, s)| s)
        });
        if status.is_none()
            && let Some(sheet) = self.overlay.settings.as_ref().map(Entity::entity_id)
        {
            let shell = cx.weak_entity();
            let generation = c.dialog.tools.generation;
            let path = c.lsp_override_path.clone();
            let enabled = c.lsp_enabled;
            w.defer(cx, move |w, cx| {
                let _ = shell.update(cx, |s, cx| {
                    let c = &s.settings;
                    if s.overlay.settings.as_ref().map(Entity::entity_id) == Some(sheet)
                        && s.session.project.is_none()
                        && c.dialog.tools.generation == generation
                        && c.lsp_override_path == path
                        && c.lsp_enabled == enabled
                    {
                        s.probe_server(false, w, cx);
                    }
                });
            });
        }
        let disabled = restart_disabled(c.lsp_enabled, status);
        let (ok, text) = match status {
            Some(LspStatus::Ready { version: v })
                if c.lsp_override_path.is_none() && v != version =>
            {
                (
                    Some(false),
                    format!("{} ({v})", self.tr.text(K::Incompatible)),
                )
            }
            Some(LspStatus::Ready { version }) => (Some(true), format!("Version: {version}")),
            Some(LspStatus::Failed { message })
            | Some(LspStatus::Unavailable { reason: message }) => (Some(false), message.clone()),
            Some(LspStatus::Stopped) => (None, self.t(K::Disabled)),
            _ => (None, self.t(K::CheckVersion)),
        };
        col()
            .gap(px(4.))
            .child(self.path_field(
                EditField::Tinymist,
                c.lsp_override_path.as_deref(),
                bundled,
                cx,
            ))
            .child(
                self.verification_row(ok, text)
                    .debug_selector(|| "tinymist-status".into()),
            )
            .child(
                row().child(
                    self.form_button_if(
                        "settings-restart-lsp",
                        ("retry", self.t(K::Restart)),
                        true,
                        disabled,
                        cx,
                        move |s, w, cx| {
                            if s.commit_pending(w, cx) {
                                s.probe_server(true, w, cx)
                            }
                        },
                    )
                    .debug_selector(|| "settings-restart-lsp".into()),
                ),
            )
    }
    pub(super) fn scan_fonts(&mut self, w: &Window, cx: &mut Cx) {
        let Some(sheet) = self.overlay.settings.as_ref().map(Entity::entity_id) else {
            return;
        };
        let c = &mut self.settings;
        let Some(dir) = c.font_paths.get(c.dialog.font_index).cloned() else {
            return;
        };
        let t = &mut c.dialog.tools;
        t.invalidate();
        let generation = t.generation;
        t.scan = Some((dir.clone(), None));
        gpui::App::notify(cx, sheet);
        work(
            w,
            cx,
            move || count_fonts(dir).map_err(|e| e.to_string()),
            move |s, result, _, cx| {
                let c = &mut s.settings;
                let selected = c.font_paths.get(c.dialog.font_index);
                let t = &mut c.dialog.tools;
                if s.overlay.settings.as_ref().map(Entity::entity_id) == Some(sheet)
                    && t.generation == generation
                    && let Some((path, value)) = &mut t.scan
                {
                    if selected == Some(&*path) {
                        *value = Some(result);
                        gpui::App::notify(cx, sheet);
                    } else {
                        t.scan = None;
                    }
                }
            },
        )
    }
    pub(super) fn font_report(&self, path: &Path, w: &Window, cx: &mut Cx) -> Div {
        let c = &self.settings;
        let scan = c.dialog.tools.scan.as_ref().filter(|(p, _)| p == path);
        if scan.is_none()
            && let Some(sheet) = self.overlay.settings.as_ref().map(Entity::entity_id)
        {
            let shell = cx.weak_entity();
            let generation = c.dialog.tools.generation;
            let path = path.to_owned();
            w.defer(cx, move |w, cx| {
                let _ = shell.update(cx, |s, cx| {
                    let c = &s.settings;
                    if s.overlay.settings.as_ref().map(Entity::entity_id) == Some(sheet)
                        && c.dialog.tools.generation == generation
                        && c.font_paths.get(c.dialog.font_index) == Some(&path)
                    {
                        s.scan_fonts(w, cx);
                    }
                });
            });
        }
        let (ok, text) = match scan.and_then(|(_, r)| r.as_ref()) {
            Some(Ok(n)) => (Some(*n > 0), format!("{} {n}", self.tr.text(K::FileCount))),
            Some(Err(e)) => (Some(false), e.clone()),
            None => (None, self.t(K::CheckVersion)),
        };
        self.verification_row(ok, text)
    }
}
fn count_fonts(dir: PathBuf) -> io::Result<usize> {
    let mut pending = vec![dir];
    let mut count = 0;
    while let Some(dir) = pending.pop() {
        for child in fs::read_dir(dir)? {
            let child = child?;
            let kind = child.file_type()?;
            let path = child.path();
            if kind.is_dir() {
                pending.push(path)
            } else if kind.is_file()
                && path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                    ["ttf", "otf", "ttc", "otc"]
                        .iter()
                        .any(|ext| e.eq_ignore_ascii_case(ext))
                })
            {
                count += 1
            }
        }
    }
    Ok(count)
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn restart_requires_enabled_and_settled_service() {
    assert_eq!(
        restart_disabled(false, Some(&LspStatus::Stopped)),
        Some(K::EnableService)
    );
    assert_eq!(restart_disabled(true, None), Some(K::CheckVersion));
    assert_eq!(
        restart_disabled(true, Some(&LspStatus::Starting)),
        Some(K::CheckVersion)
    );
    assert_eq!(
        restart_disabled(
            true,
            Some(&LspStatus::Ready {
                version: BUNDLED_TINYMIST_VERSION.into()
            })
        ),
        None
    );
}

#[cfg(test)]
fn assert_probe_cancels_without_an_event(cancel_probe: impl FnOnce(&mut Option<AppSettings>)) {
    let (cancel, cancellation) = bounded(0);
    let (_event_sender, events) = bounded(1);
    let (started, initial_status_read) = bounded(1);
    let (done, result) = bounded(1);
    let mut settings = AppSettings::default();
    settings.dialog.tools.server = Some((None, LspStatus::Starting));
    settings.dialog.tools.cancel = Some(cancel);
    let snapshot = settings.clone();
    let generation = settings.dialog.tools.generation;
    let mut settings = Some(settings);

    let worker = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        let status = wait_for_probe(&cancellation, &events, deadline, || {
            started.send(()).expect("initial status reader");
            LspStatus::Starting
        });
        done.send(status).expect("probe result reader");
    });
    let prompt = Duration::from_secs(2);
    initial_status_read
        .recv_timeout(prompt)
        .expect("probe read the initial status");
    cancel_probe(&mut settings);
    assert_eq!(result.recv_timeout(prompt), Ok(None));
    worker.join().expect("probe worker finished");
    drop(settings);
    assert_eq!(snapshot.dialog.tools.generation, generation);
    assert!(snapshot.dialog.tools.server.is_none());
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn invalidating_a_probe_wakes_it_while_a_settings_snapshot_is_held() {
    assert_probe_cancels_without_an_event(|settings| {
        let settings = settings.as_mut().expect("live settings");
        let tools = &mut settings.dialog.tools;
        let generation = tools.generation;
        tools.invalidate();
        assert_eq!(tools.generation, generation + 1);
        assert!(tools.server.is_none());
    });
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn dropping_live_settings_wakes_the_probe_while_a_snapshot_is_held() {
    assert_probe_cancels_without_an_event(|settings| drop(settings.take()));
}
