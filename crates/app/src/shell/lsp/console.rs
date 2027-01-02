//! Sanitized Tinymist journal and language service drawer.
use crate::shell::*;
use build_log::EventTime;
use drawer::Page;
use std::{fs, io};
use typeditor_theme::ui::UiButton;

// Retain protocol metadata only. Server logMessage, stderr and error strings
// are free-form, potentially containing document text or environment values.
fn sanitize(e: &mut LspLogEntry, root: &Path) {
    use LspLogLevel::*;
    match e.level {
        Request | Notification
            if Path::new(&e.detail).is_absolute()
                && (e.method.starts_with("textDocument/") || e.method == "setMain") =>
        {
            let path = Path::new(&e.detail);
            e.detail = path
                .strip_prefix(root)
                .map_or_else(|_| name(path), |p| p.display().to_string());
        }
        Lifecycle | Response => {}
        Warning | Error
            if matches!(
                e.detail.as_str(),
                "Request cancelled or superseded"
                    | "Tinymist request timed out"
                    | "Tinymist queue full"
                    | "Tinymist stopped"
                    | "Invalid document position or range"
            ) => {}
        Notification if e.method == "workspace/didChangeConfiguration" => {}
        _ => e.detail = "[redacted]".into(),
    }
}
/// Keep a single narrow glyph column. Speech and support logs use full names.
fn level(level: LspLogLevel) -> (&'static str, &'static str) {
    match level {
        LspLogLevel::Lifecycle => ("◆", "LIFECYCLE"),
        LspLogLevel::Request => ("→", "REQUEST"),
        LspLogLevel::Response => ("←", "RESPONSE"),
        LspLogLevel::Notification => ("i", "NOTIFICATION"),
        LspLogLevel::Warning => ("!", "WARNING"),
        LspLogLevel::Error => ("×", "ERROR"),
    }
}

pub(super) struct ServiceRecord {
    event: LspLogEntry,
    at: EventTime,
}

fn latency(e: &LspLogEntry) -> String {
    e.elapsed_ms
        .map_or_else(String::new, |v| format!("{v:.1} ms"))
}
impl ServiceRecord {
    pub(super) fn new(mut event: LspLogEntry, root: &Path) -> Option<Self> {
        sanitize(&mut event, root);
        let at = EventTime::from_epoch_ms(event.timestamp_ms)?;
        Some(Self { event, at })
    }

    fn line(&self) -> String {
        let e = &self.event;
        format!(
            "{} {} {} {} {}",
            self.at.full(),
            level(e.level).1,
            e.method,
            e.detail,
            latency(e)
        )
    }
}

fn service_log(entries: &[Arc<ServiceRecord>], exported: EventTime) -> String {
    use std::fmt::Write as _;
    let mut text = format!("Typeditor Tinymist Log\nExported: {}\n\n", exported.full());
    for record in entries {
        let _ = writeln!(text, "{}", record.line());
    }
    text
}

#[derive(Default)]
pub(in crate::shell) struct Console {
    telemetry: LspTelemetry,
    entries: VecDeque<Arc<ServiceRecord>>,
    issues: VecDeque<Arc<ServiceRecord>>,
    filtered: bool,
    selected: Option<u64>,
    unread: usize,
    pub(super) restarting: bool,
    pub(in crate::shell) notice: Option<String>,
}
impl Console {
    pub(in crate::shell) fn len(&self) -> usize {
        self.visible().len()
    }
    fn visible(&self) -> &VecDeque<Arc<ServiceRecord>> {
        if self.filtered {
            &self.issues
        } else {
            &self.entries
        }
    }
    pub(super) fn update(
        &mut self,
        t: LspTelemetry,
        entries: Vec<ServiceRecord>,
        scroll: &UniformListScrollHandle,
    ) -> bool {
        let signal_changed =
            chrome::Signal::language(&self.telemetry.status) != chrome::Signal::language(&t.status);
        if entries.iter().any(|e| e.event.method == "restart") {
            self.restarting = false
        }
        self.telemetry = t;
        let mut added = 0;
        let before = self.len();
        for entry in entries {
            let issue = matches!(entry.event.level, LspLogLevel::Warning | LspLogLevel::Error);
            let entry = Arc::new(entry);
            if issue {
                self.issues.push_back(entry.clone())
            }
            added += usize::from(!self.filtered || issue);
            self.entries.push_back(entry);
            if self.entries.len() > 1000
                && let Some(old) = self.entries.pop_front()
            {
                if self
                    .issues
                    .front()
                    .is_some_and(|e| e.event.id == old.event.id)
                {
                    self.issues.pop_front();
                }
                if self.selected == Some(old.event.id) {
                    self.selected = None
                }
            }
        }
        if scroll.is_scrolled_to_end() != Some(false) {
            scroll.scroll_to_bottom();
            self.unread = 0;
        } else {
            self.unread += added;
            let removed = before + added - self.len();
            if removed > 0 {
                let handle = &scroll.0.borrow().base_handle;
                let mut offset = handle.offset();
                offset.y = (offset.y + px(24. * removed as f32)).min(px(0.));
                handle.set_offset(offset);
            }
        }
        signal_changed
    }
}
impl Workbench {
    pub(super) fn apply_lsp_journal(
        &mut self,
        telemetry: LspTelemetry,
        entries: Vec<ServiceRecord>,
        cx: &mut Cx,
    ) {
        let visible = self.drawer_visible() && self.session.drawer.tab == Page::Lsp;
        let drawer = &mut self.session.drawer;
        let signal_changed =
            drawer
                .service
                .update(telemetry, entries, &drawer.scroll[Page::Lsp as usize]);
        if visible {
            self.notify_drawer(cx);
        }
        if signal_changed {
            cx.notify();
        }
    }

    pub(in crate::shell) fn language_label(&self, status: &LspStatus) -> String {
        match status {
            LspStatus::Ready { version } => {
                format!("{} · Tinymist v{version}", self.t(K::LspReady))
            }
            LspStatus::Starting => self.t(K::LspStarting),
            LspStatus::Stopped => self.t(K::LspStopped),
            LspStatus::Failed { message } => {
                format!("{} · {message}", self.t(K::LspFailed))
            }
            LspStatus::Unavailable { reason } => {
                format!("{} · {reason}", self.t(K::LspUnavailable))
            }
        }
    }
    pub(in crate::shell) fn lsp_actions(&self, cx: &mut Cx) -> Div {
        let active = self.session.drawer.service.filtered;
        row()
            .gap(px(2.))
            .child(
                self.tool_toggle(
                    "filter-lsp",
                    active,
                    self.ui().bg_sidebar,
                    cx,
                    Some(|s: &mut Self, _: &mut Window, cx: &mut Cx| {
                        let d = &mut s.session.drawer;
                        d.service.filtered = !d.service.filtered;
                        d.service.selected = None;
                        d.service.unread = 0;
                        d.scroll[Page::Lsp as usize].scroll_to_bottom();
                        s.notify_drawer(cx)
                    }),
                )
                .size(px(24.))
                .p_0()
                .icon_hint(self.t(K::LogIssues))
                .child(chrome::icon("warning", 14., self.ui().text_secondary)),
            )
            .children(
                [(K::CopyLog, "copy"), (K::ExportLog, "export")].map(|(key, glyph)| {
                    self.icon_button(
                        ("lsp", key as usize),
                        glyph,
                        self.t(key),
                        false,
                        cx,
                        move |s, w, cx| s.share_service(key == K::ExportLog, w, cx),
                    )
                }),
            )
            .child(self.icon_button(
                "clear-lsp",
                "clear-log",
                self.t(K::ClearLog),
                false,
                cx,
                |s, _, cx| {
                    let c = &mut s.session.drawer.service;
                    c.entries.clear();
                    c.issues.clear();
                    c.selected = None;
                    c.unread = 0;
                    s.notify_drawer(cx)
                },
            ))
    }
    fn share_service(&self, export: bool, w: &Window, cx: &mut Cx) {
        let c = &self.session.drawer.service;
        let entries: Vec<_> = c
            .visible()
            .iter()
            .filter(|e| c.selected.is_none_or(|id| id == e.event.id))
            .cloned()
            .collect();
        if entries.is_empty() {
            return;
        }
        let title = self.t(K::ExportLog);
        work(
            w,
            cx,
            move || -> io::Result<Option<String>> {
                let text = service_log(&entries, EventTime::now());
                if !export {
                    return Ok(Some(text));
                }
                if let Some(path) = rfd::FileDialog::new()
                    .set_title(title)
                    .add_filter("LOG", &["log"])
                    .set_file_name("tinymist.log")
                    .save_file()
                {
                    if !path
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("log"))
                    {
                        return Err(io::ErrorKind::InvalidInput.into());
                    }
                    fs::write(path, text)?;
                }
                Ok(None)
            },
            |s, result, _, cx| match result {
                Ok(Some(text)) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
                Ok(None) => {}
                Err(e) => s.notify_error(K::SaveFailed, e, cx),
            },
        )
    }
    pub(in crate::shell) fn lsp_summary(&self, cx: &mut Cx) -> Div {
        let console = &self.session.drawer.service;
        let t = &console.telemetry;
        let status = self.language_label(&t.status);
        let pid = t.pid.map_or_else(|| "—".into(), |p| p.to_string());
        let main = t.main_file.as_deref().map_or_else(|| "—".into(), name);
        let info = format!(
            "{} {}   OK {}   ERR {}",
            self.t(K::LspDocs),
            t.open_documents,
            t.requests_completed,
            t.requests_failed
        );
        let compact = self.layout.grid.center < 680.;
        let color = chrome::Signal::language(&t.status)
            .map_or(self.ui().text_muted, |s| s.color(self.theme));
        let enabled =
            self.settings.lsp_enabled && t.status != LspStatus::Starting && !console.restarting;
        let restart = self.t(K::RestartTinymist);
        let pid = div()
            .debug_selector(|| "lsp-pid".into())
            .flex_shrink_0()
            .text_color(rgb(self.ui().text_secondary))
            .child(format!("PID {pid}"));
        let details = div()
            .debug_selector(|| "lsp-counts".into())
            .min_w_0()
            .truncate()
            .text_color(rgb(self.ui().text_secondary))
            .child(info);
        let mut pid = Some(pid);
        let mut bar = row()
            .gap(px(12.))
            .h(px(34.))
            .flex_shrink_0()
            .child(
                div()
                    .size(px(6.))
                    .rounded(px(3.))
                    .flex_shrink_0()
                    .bg(rgb(color)),
            )
            .child(
                div()
                    .id("service-status")
                    .debug_selector(|| "lsp-status".into())
                    .min_w_0()
                    .truncate()
                    .child(status.clone())
                    .tooltip(move |w, cx| Tooltip::new(status.clone()).build(w, cx)),
            )
            .when(!compact, |bar| bar.children(pid.take()))
            .child(
                div()
                    .debug_selector(|| "lsp-main".into())
                    .flex_1()
                    .min_w_0()
                    .text_ellipsis_middle()
                    .overflow_hidden()
                    .child(main),
            )
            .when(console.unread > 0, |bar| {
                bar.child(
                    self.action(
                        "lsp-unread",
                        format!("↓ {}", console.unread),
                        false,
                        cx,
                        |s, _, cx| {
                            let d = &mut s.session.drawer;
                            d.service.unread = 0;
                            d.scroll[Page::Lsp as usize].scroll_to_bottom();
                            s.notify_drawer(cx)
                        },
                    )
                    .h(px(24.)),
                )
            });
        let mut details = Some(details);
        if !compact {
            bar = bar.children(details.take())
        }
        let button = UiButton::new(
            "restart-lsp",
            self.theme.mode(),
            self.ui().bg_sidebar,
            restart.clone(),
        );
        let button = if enabled {
            button
        } else {
            button.disabled(self.t(K::Disabled))
        };
        bar = bar.child(
            button
                .frame()
                .debug_selector(|| "restart-lsp".into())
                .size(px(26.))
                .p_0()
                .icon_hint(restart)
                .child(chrome::icon("retry", 14., self.ui().text_secondary))
                .when(enabled, |button| {
                    Self::bind_action(button, cx, |s, _, cx| s.restart_lsp(cx))
                }),
        );
        col()
            .debug_selector(|| "lsp-summary".into())
            .text_size(px(12.))
            .px(px(12.))
            .h(px(if compact { 58. } else { 34. }))
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(self.ui().border_subtle))
            .child(bar)
            .when_some(details, |d, counts| {
                d.child(row().gap(px(12.)).children(pid).child(counts))
            })
    }
    pub(in crate::shell) fn lsp_row(
        &self,
        i: usize,
        base: Stateful<Div>,
        cx: &mut Cx,
    ) -> Option<AnyElement> {
        let c = &self.session.drawer.service;
        let record = c.visible().get(i)?;
        let e = &record.event;
        let id = e.id;
        let selected = c.selected == Some(id);
        let palette = self.theme.mode().surfaces();
        let color = match e.level {
            LspLogLevel::Error => palette.crimson,
            LspLogLevel::Warning => palette.amber,
            LspLogLevel::Response => palette.emerald,
            _ => palette.neutral,
        };
        let hint = record.line();
        let compact = self.layout.grid.center < 570.;
        let time = record.at.clock();
        let (tag, _) = level(e.level);
        Some(
            base.when(i + 1 == c.len(), |row| {
                row.debug_selector(|| "lsp-tail".into())
            })
            .map(|d| keyboard_focus(d, self.theme.mode()))
            .tab_index(0)
            .role(Role::ListBoxOption)
            .aria_selected(selected)
            .aria_label(hint.clone())
            .cursor_pointer()
            .text_size(px(12.))
            .font_family("monospace")
            .gap(px(8.))
            .when(selected, |d| {
                d.bg(rgb(self.theme.active_surface(self.ui().bg_sidebar)))
            })
            .child(
                div()
                    .debug_selector(move || format!("lsp-clock-{i}"))
                    .min_w(px(96.))
                    .whitespace_nowrap()
                    .flex_shrink_0()
                    .text_color(rgb(self.ui().text_muted))
                    .child(time),
            )
            .child(
                div()
                    .text_color(rgb(color))
                    .font_weight(FontWeight::SEMIBOLD)
                    .debug_selector(move || format!("lsp-level-{i}"))
                    .w(px(20.))
                    .text_center()
                    .flex_shrink_0()
                    .child(tag),
            )
            .child(
                div()
                    .min_w_0()
                    .w(px(if compact { 92. } else { 168. }))
                    .truncate()
                    .child(e.method.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(self.ui().text_secondary))
                    .child(e.detail.clone()),
            )
            .child(div().flex_shrink_0().mr(px(10.)).child(latency(e)))
            .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
            .on_click(cx.listener(move |s, _, _, cx| {
                let c = &mut s.session.drawer.service;
                c.selected = (c.selected != Some(id)).then_some(id);
                s.notify_drawer(cx)
            }))
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn both_drawers_agree_across_midnight_and_distinguish_utc_fallback() {
        use time::{OffsetDateTime, UtcOffset};
        let east = UtcOffset::from_hms(8, 0, 0).unwrap();
        for (ms, date, clock) in [
            (57_599_999_u64, "1970-01-01", "[23:59:59.999]"),
            (57_600_000, "1970-01-02", "[00:00:00.000]"),
            (62_852_931, "1970-01-02", "[01:27:32.931]"),
        ] {
            let utc =
                OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000).unwrap();
            let at = EventTime::at_offset(utc, Some(east));
            let event = LspLogEntry {
                id: 1,
                timestamp_ms: ms,
                level: LspLogLevel::Request,
                method: "initialize".into(),
                detail: String::new(),
                elapsed_ms: None,
            };
            let record = Arc::new(ServiceRecord { event, at });
            assert!(build_log::tests::build_clock(at).starts_with(clock));
            assert_eq!(record.at.clock(), clock);
            assert!(record.line().contains("REQUEST initialize"));
            assert!(
                service_log(&[record], at).contains(&format!("Exported: {date} {clock} +08:00"))
            );
            assert!(
                !EventTime::at_offset(utc, Some(UtcOffset::UTC))
                    .full()
                    .contains("fallback")
            );
            assert!(
                EventTime::at_offset(utc, None)
                    .full()
                    .contains("UTC fallback")
            );
        }
    }

    #[::core::prelude::v1::test]
    fn console_redacts_untrusted_text_and_caps_filtered_history() {
        let mut c = Console::default();
        let entries = (1..=1100)
            .map(|id| {
                let mut e = LspLogEntry {
                    id,
                    timestamp_ms: 1234,
                    level: if id % 2 == 0 {
                        LspLogLevel::Warning
                    } else {
                        LspLogLevel::Notification
                    },
                    method: "stderr".into(),
                    detail: "TOKEN=secret".into(),
                    elapsed_ms: None,
                };
                sanitize(&mut e, Path::new("."));
                let record = ServiceRecord {
                    at: EventTime::from_epoch_ms(e.timestamp_ms).unwrap(),
                    event: e,
                };
                assert!(!record.line().contains("secret"));
                record
            })
            .collect();
        c.update(Default::default(), entries, &UniformListScrollHandle::new());
        assert_eq!(c.len(), 1000);
        c.filtered = true;
        assert_eq!(c.len(), 500);
        assert_eq!(c.visible()[0].event.id, 102);
    }

    #[::core::prelude::v1::test]
    fn journal_detects_language_signal_changes() {
        let mut console = Console::default();
        let scroll = UniformListScrollHandle::new();
        let cases = [
            (LspStatus::Stopped, false),
            (LspStatus::Starting, true),
            (
                LspStatus::Ready {
                    version: "1".into(),
                },
                true,
            ),
            (
                LspStatus::Ready {
                    version: "2".into(),
                },
                false,
            ),
            (
                LspStatus::Failed {
                    message: "failed".into(),
                },
                true,
            ),
            (
                LspStatus::Unavailable {
                    reason: "unavailable".into(),
                },
                false,
            ),
        ];
        for (index, (status, signal_changed)) in cases.into_iter().enumerate() {
            let event = LspLogEntry {
                id: index as u64 + 1,
                timestamp_ms: 1234,
                level: LspLogLevel::Lifecycle,
                method: "restart".into(),
                detail: String::new(),
                elapsed_ms: None,
            };
            let record = ServiceRecord::new(event, Path::new(".")).unwrap();
            console.restarting = true;
            assert_eq!(
                console.update(
                    LspTelemetry {
                        status: status.clone(),
                        ..Default::default()
                    },
                    vec![record],
                    &scroll,
                ),
                signal_changed,
                "journal update {index}"
            );
            assert_eq!(console.telemetry.status, status);
            assert_eq!(console.len(), index + 1);
            assert!(!console.restarting);
        }
    }

    #[cfg(all(feature = "desktop", debug_assertions))]
    mod desktop {
        use super::*;
        use crate::shell::lsp_panel::tests::sidecar;
        use crate::shell::tests::{WORKFLOW, project_window};
        use std::{cell::Cell, rc::Rc};

        #[::core::prelude::v1::test]
        fn visible_journal_notifies_drawer_and_only_signals_parent_on_change() {
            let _guard = WORKFLOW.lock();
            let (_tmp, app, mut v, shell) = project_window("Hello");
            v.update(|w, cx| shell.update(cx, |s, cx| s.show_page(Page::Lsp, w, cx)));
            v.run_until_parked();
            assert!(v.debug_bounds("lsp-summary").is_some());

            let record = |id| {
                ServiceRecord::new(
                    LspLogEntry {
                        id,
                        timestamp_ms: 1234,
                        level: LspLogLevel::Notification,
                        method: "textDocument/didOpen".into(),
                        detail: String::new(),
                        elapsed_ms: None,
                    },
                    Path::new("."),
                )
                .expect("valid journal record")
            };
            let drawer_notifications = Rc::new(Cell::new(0));
            let parent_notifications = Rc::new(Cell::new(0));
            let observers = v.update(|_, cx| {
                let drawer = shell.read(cx).drawer_view.clone();
                let drawer_count = Rc::clone(&drawer_notifications);
                let parent_count = Rc::clone(&parent_notifications);
                [
                    cx.observe(&drawer, move |_, _| {
                        drawer_count.set(drawer_count.get() + 1)
                    }),
                    cx.observe(&shell, move |_, _| parent_count.set(parent_count.get() + 1)),
                ]
            });
            v.update(|_, cx| {
                shell.update(cx, |s, cx| {
                    let console = &s.session.drawer.service;
                    let telemetry = console.telemetry.clone();
                    let len = console.len();
                    s.apply_lsp_journal(telemetry, vec![record(9_000)], cx);
                    assert_eq!(s.session.drawer.service.len(), len + 1);
                });
            });
            assert_eq!(drawer_notifications.get(), 1);
            assert_eq!(parent_notifications.get(), 0);

            v.update(|_, cx| {
                shell.update(cx, |s, cx| {
                    let mut telemetry = s.session.drawer.service.telemetry.clone();
                    telemetry.status = if telemetry.status == LspStatus::Stopped {
                        LspStatus::Starting
                    } else {
                        LspStatus::Stopped
                    };
                    s.apply_lsp_journal(telemetry, Vec::new(), cx);
                });
            });
            assert_eq!(drawer_notifications.get(), 2);
            assert_eq!(parent_notifications.get(), 1);

            for (index, version) in ["1", "2"].into_iter().enumerate() {
                v.update(|_, cx| {
                    shell.update(cx, |s, cx| {
                        let mut telemetry = s.session.drawer.service.telemetry.clone();
                        telemetry.status = LspStatus::Ready {
                            version: version.into(),
                        };
                        s.apply_lsp_journal(telemetry, Vec::new(), cx);
                    });
                });
                assert_eq!(drawer_notifications.get(), 3 + index);
                assert_eq!(parent_notifications.get(), 2);
            }

            for (visible, id) in [(true, 9_001), (false, 9_002)] {
                v.update(|w, cx| {
                    shell.update(cx, |s, cx| {
                        if visible {
                            s.show_page(Page::Build, w, cx);
                        } else {
                            s.show_drawer(K::CloseDrawer, w, cx);
                        }
                    });
                });
                let drawer_before = drawer_notifications.get();
                let parent_before = parent_notifications.get();
                v.update(|_, cx| {
                    shell.update(cx, |s, cx| {
                        let console = &s.session.drawer.service;
                        let telemetry = console.telemetry.clone();
                        let len = console.len();
                        s.apply_lsp_journal(telemetry, vec![record(id)], cx);
                        assert_eq!(s.session.drawer.service.len(), len + 1);
                    });
                });
                assert_eq!(drawer_notifications.get(), drawer_before);
                assert_eq!(parent_notifications.get(), parent_before);
            }
            drop(observers);
            app.quit();
        }

        #[::core::prelude::v1::test]
        fn service_summary_and_direction_column_preserve_order_and_full_level() {
            let _guard = WORKFLOW.lock();
            let (_tmp, app, mut v, shell) = project_window("Hello");
            v.simulate_accessibility_activation();
            v.update(|w, cx| {
                shell.update(cx, |s, cx| {
                    s.show_page(Page::Lsp, w, cx);
                    let service = &mut s.session.drawer.service;
                    service.entries.clear();
                    service.entries.push_back(Arc::new(ServiceRecord {
                        at: EventTime::from_epoch_ms(1234).unwrap(),
                        event: LspLogEntry {
                            id: 1,
                            timestamp_ms: 1234,
                            level: LspLogLevel::Response,
                            method: "initialize".into(),
                            detail: String::new(),
                            elapsed_ms: Some(2.),
                        },
                    }));
                })
            });
            v.run_until_parked();
            let status = v.debug_bounds("lsp-status").unwrap();
            let pid = v.debug_bounds("lsp-pid").unwrap();
            let main = v.debug_bounds("lsp-main").unwrap();
            let docs = v.debug_bounds("lsp-counts").unwrap();
            assert!(
                status.right() <= pid.left()
                    && pid.right() <= main.left()
                    && main.right() <= docs.left()
            );
            assert_eq!(v.debug_bounds("lsp-level-0").unwrap().size.width, px(20.));
            assert!(v.debug_bounds("lsp-clock-0").unwrap().size.width >= px(96.));
            v.update(|w, _| {
                assert!(
                    w.debug_a11y_tree_json()
                        .unwrap()
                        .contains("RESPONSE initialize")
                )
            });
            app.quit();
        }

        #[::core::prelude::v1::test]
        fn real_tinymist_reports_ready_and_reaps_process() -> gpui::Result<()> {
            let Some(binary) = sidecar() else {
                return Ok(());
            };
            let _guard = WORKFLOW.lock();
            let (temp, app, mut v, shell) = project_window("#let count = 42\n#count");
            let client = v.update(|_, cx| {
                shell
                    .read(cx)
                    .session
                    .project
                    .as_ref()
                    .and_then(|p| p.lsp.clone())
                    .expect("client")
            });
            let events = client.subscribe_events();
            let until = Instant::now() + Duration::from_secs(30);
            while client.status() == LspStatus::Starting {
                events.recv_deadline(until)?;
            }
            if !matches!(client.status(), LspStatus::Ready { .. }) {
                client.update_config(LspConfig {
                    override_path: Some(binary.canonicalize()?),
                    ..Default::default()
                })?;
            }
            while !matches!(client.status(), LspStatus::Ready { .. })
                || client.telemetry().open_documents != 1
            {
                events.recv_deadline(until)?;
            }
            let pid = client.pid().expect("live PID");
            let button = v.debug_bounds("left-tool-lsp").expect("rail");
            v.simulate_click(button.center(), Default::default());
            loop {
                v.run_until_parked();
                if v.update(|_, cx| {
                    let s = shell.read(cx);
                    let c = &s.session.drawer.service;
                    matches!(&c.telemetry.status,LspStatus::Ready{version} if version=="0.15.14")
                        && c.entries
                            .iter()
                            .any(|e| e.event.method == "textDocument/didOpen")
                }) {
                    break;
                }
                assert!(Instant::now() < until, "journal wake timed out");
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(v.debug_bounds("lsp-summary").is_some());
            assert_eq!(
                v.debug_bounds("lsp-tail")
                    .expect("live log row")
                    .size
                    .height,
                px(24.)
            );
            let dot = v.debug_bounds("status-dot-lsp").expect("ready badge");
            assert_eq!(dot.size, size(px(6.), px(6.)));
            assert_eq!(
                dot.center() - button.origin,
                point(button.size.width - px(7.), px(7.))
            );
            v.update(|_, cx| {
                let s = shell.read(cx);
                assert_eq!(s.session.drawer.tab, Page::Lsp);
                assert_eq!(
                    chrome::Signal::language(&s.lsp_status()),
                    Some(chrome::Signal::Good)
                );
                assert_eq!(s.session.drawer.service.telemetry.pid, Some(pid));
            });
            let main = temp.0.join("main.typ");
            let perf = v.debug_bounds("perf-trigger").expect("HUD button");
            v.simulate_click(perf.center(), Default::default());
            v.run_until_parked();
            assert!(v.debug_bounds("process-1").is_some());
            // The HUD groups RSS by process. Tinymist follows the app.
            assert!(v.debug_bounds("resource-segment-1").is_some());
            let close = v.debug_bounds("close-hud").expect("close HUD");
            v.simulate_click(close.center(), Default::default());
            v.run_until_parked();
            assert!(
                client
                    .hover(&main, 18)
                    .recv_timeout(Duration::from_secs(10))?
                    .is_some()
            );
            v.update(|w, cx| {
                let editor = shell.read(cx).editor().expect("editor");
                editor.update(cx, |e, cx| {
                    assert!(e.insert_text(Some(0..0), " ", w, cx));
                    e.request_save(w, cx);
                });
            });
            v.run_until_parked();
            while !client
                .logs_since(0)
                .iter()
                .any(|e| e.method == "textDocument/didSave")
            {
                events.recv_deadline(until)?;
            }
            let restart = v.debug_bounds("restart-lsp").expect("restart control");
            v.simulate_click(restart.center(), Default::default());
            v.run_until_parked();
            while client.pid().is_none_or(|current| current == pid)
                || !matches!(client.status(), LspStatus::Ready { .. })
            {
                events.recv_deadline(until)?;
            }
            assert_eq!(client.telemetry().open_documents, 1);
            assert!(client.logs_since(0).iter().any(|e| e.method == "restart"));
            v.update(|w, cx| {
                shell.update(cx, |s, cx| {
                    let id = s.active().expect("active tab").id;
                    s.remove_tab(id, w, cx);
                })
            });
            while client.telemetry().open_documents != 0 {
                events.recv_deadline(until)?;
            }
            v.update(|_, cx| shell.update(cx, |s, _| drop(s.session.project.take())));
            while client.status() != LspStatus::Stopped {
                events.recv_deadline(until)?;
            }
            assert_eq!(client.pid(), None);
            app.quit();
            Ok(())
        }
    }
}
