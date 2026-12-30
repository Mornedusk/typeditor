//! Version labels come from the locked build or a real server handshake.
use super::*;
use Label as L;
use typeditor_core::lsp::LspClient;

#[derive(Clone, Default)]
pub(super) struct Verification {
    generation: u64,
    server: Option<(Option<PathBuf>, LspStatus)>,
    scan: Option<(PathBuf, Option<Result<usize, String>>)>,
}
impl Verification {
    pub(super) fn invalidate(&mut self) {
        self.generation += 1;
        self.server = None;
        self.scan = None;
    }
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

fn restart_disabled(enabled: bool, status: Option<&LspStatus>) -> Option<L> {
    if !enabled {
        Some(L::EnableService)
    } else {
        matches!(status, None | Some(LspStatus::Starting)).then_some(L::CheckVersion)
    }
}

impl Workbench {
    pub(super) fn embedded_tool(&self, name: &str) -> Div {
        let c = &self.settings;
        let version = locked_version(name);
        col()
            .gap(px(4.))
            .child(
                row()
                    .h(px(26.))
                    .px(px(8.))
                    .rounded(px(ROW_RADIUS))
                    .bg(rgb(self.well()))
                    .border_1()
                    .border_color(rgb(self.ui().border_strong))
                    .child(c.label(L::Bundled)),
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
        cx.notify();
        if !config.enabled {
            return;
        }
        work(
            w,
            cx,
            move || {
                let client = LspClient::start(std::env::temp_dir(), config);
                let start = Instant::now();
                let status = loop {
                    let status = client.status();
                    if status != LspStatus::Starting {
                        break status;
                    }
                    if start.elapsed() >= Duration::from_secs(10) {
                        break LspStatus::Failed {
                            message: LspError::Timeout.to_string(),
                        };
                    }
                    std::thread::sleep(Duration::from_millis(25))
                };
                client.shutdown();
                status
            },
            move |s, status, _, cx| {
                let c = &mut s.settings;
                let t = &mut c.dialog.tools;
                if t.generation == generation
                    && let Some((path, result)) = &mut t.server
                    && *path == c.lsp_override_path
                {
                    *result = status;
                    cx.notify()
                }
            },
        )
    }
    pub(super) fn tinymist_field(&self, w: &Window, cx: &mut Cx) -> Div {
        let c = &self.settings;
        let version = BUNDLED_TINYMIST_VERSION;
        let bundled = format!("{} {version}", c.label(L::Bundled));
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
        if status.is_none() {
            let shell = cx.weak_entity();
            w.defer(cx, move |w, cx| {
                let _ = shell.update(cx, |s, cx| s.probe_server(false, w, cx));
            });
        }
        let disabled = restart_disabled(c.lsp_enabled, status);
        let (ok, text) = match status {
            Some(LspStatus::Ready { version: v })
                if c.lsp_override_path.is_none() && v != version =>
            {
                (Some(false), format!("{} ({v})", c.label(L::Incompatible)))
            }
            Some(LspStatus::Ready { version }) => (Some(true), format!("Version: {version}")),
            Some(LspStatus::Failed { message })
            | Some(LspStatus::Unavailable { reason: message }) => (Some(false), message.clone()),
            Some(LspStatus::Stopped) => (None, self.t(K::Disabled)),
            _ => (None, c.label(L::CheckVersion)),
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
                        ("retry", c.label(L::Restart)),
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
        let c = &mut self.settings;
        let Some(dir) = c.font_paths.get(c.dialog.font_index).cloned() else {
            return;
        };
        let t = &mut c.dialog.tools;
        t.invalidate();
        let generation = t.generation;
        t.scan = Some((dir.clone(), None));
        cx.notify();
        work(
            w,
            cx,
            move || count_fonts(dir).map_err(|e| e.to_string()),
            move |s, result, _, cx| {
                let t = &mut s.settings.dialog.tools;
                if t.generation == generation
                    && let Some((_, value)) = &mut t.scan
                {
                    *value = Some(result);
                    cx.notify()
                }
            },
        )
    }
    pub(super) fn font_report(&self, path: &Path, w: &Window, cx: &mut Cx) -> Div {
        let c = &self.settings;
        let scan = c.dialog.tools.scan.as_ref().filter(|(p, _)| p == path);
        if scan.is_none() {
            let shell = cx.weak_entity();
            w.defer(cx, move |w, cx| {
                let _ = shell.update(cx, |s, cx| s.scan_fonts(w, cx));
            });
        }
        let (ok, text) = match scan.and_then(|(_, r)| r.as_ref()) {
            Some(Ok(n)) => (Some(*n > 0), format!("{} {n}", c.label(L::FileCount))),
            Some(Err(e)) => (Some(false), e.clone()),
            None => (None, c.label(L::CheckVersion)),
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
        Some(L::EnableService)
    );
    assert_eq!(restart_disabled(true, None), Some(L::CheckVersion));
    assert_eq!(
        restart_disabled(true, Some(&LspStatus::Starting)),
        Some(L::CheckVersion)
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
