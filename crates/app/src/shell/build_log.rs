//! Immutable log records shared by the virtual list, support log and fix draft.
//! Never retain a publication (and its paged document) in history.
use super::*;
use std::fmt::Write as _;
use time::{OffsetDateTime, UtcOffset};

const LOG_LIMIT: usize = 4000;
const DIAGNOSTIC_LIMIT: usize = 50;

/// Resolve the event's offset at ingestion (including DST), never during paint.
/// A real zero offset and a failed local-zone lookup have distinct provenance.
#[derive(Clone, Copy)]
pub(super) struct EventTime {
    local: OffsetDateTime,
    fallback: bool,
}

impl EventTime {
    pub(super) fn now() -> Self {
        Self::localize(OffsetDateTime::now_utc())
    }

    pub(super) fn from_epoch_ms(ms: u64) -> Option<Self> {
        OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
            .ok()
            .map(Self::localize)
    }

    fn localize(utc: OffsetDateTime) -> Self {
        Self::at_offset(utc, UtcOffset::local_offset_at(utc).ok())
    }

    pub(super) fn at_offset(utc: OffsetDateTime, offset: Option<UtcOffset>) -> Self {
        let local = offset.and_then(|zone| utc.checked_to_offset(zone));
        Self {
            local: local.unwrap_or(utc),
            fallback: local.is_none(),
        }
    }

    pub(super) fn clock(self) -> String {
        let at = self.local;
        format!(
            "[{:02}:{:02}:{:02}.{:03}]{}",
            at.hour(),
            at.minute(),
            at.second(),
            at.millisecond(),
            if self.fallback { " UTC" } else { "" }
        )
    }

    pub(super) fn full(self) -> String {
        format!(
            "{} {} {}{}",
            self.local.date(),
            self.clock(),
            self.local.offset(),
            if self.fallback { " (UTC fallback)" } else { "" }
        )
    }
}

fn relative(root: &Path, file: &Path) -> String {
    file.strip_prefix(root)
        .unwrap_or(file)
        .to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/")
}

fn diagnostic(root: &Path, d: &DiagnosticItem) -> String {
    let mut text = String::new();
    if let Some(path) = &d.file_path {
        text.push_str(&relative(root, path));
        if let Some(line) = d.line {
            let _ = write!(text, ":{}", line + 1);
            if let Some(col) = d.col {
                let _ = write!(text, ":{}", col + 1);
            }
        }
        text.push_str("  ");
    }
    text.push_str(&d.message);
    text
}

fn hint(root: &Path, h: &DiagnosticHint) -> String {
    let mut text = "↳ hint: ".to_string();
    if let Some(loc) = &h.location {
        let _ = write!(
            text,
            "{}:{}:{}  ",
            relative(root, &loc.path),
            loc.line + 1,
            loc.col + 1
        );
    }
    text.push_str(&h.message);
    text
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Level {
    Ok,
    Warning,
    Error,
    Info,
}

impl Level {
    fn style(self, ui: UiColorTokens) -> (&'static str, u32) {
        match self {
            Self::Ok => ("success", ui.text_secondary),
            Self::Warning => ("warning", ui.diagnostic_warning),
            Self::Error => ("error", ui.diagnostic_error),
            Self::Info => ("info", ui.text_secondary),
        }
    }

    fn tag(self) -> &'static str {
        match self {
            Self::Error => "[ERROR]",
            Self::Warning => "[WARN]",
            Self::Info => "[INFO]",
            Self::Ok => "[OK]",
        }
    }
}

impl From<Severity> for Level {
    fn from(severity: Severity) -> Self {
        match severity {
            Severity::Error => Self::Error,
            Severity::Warning => Self::Warning,
            Severity::Info => Self::Info,
        }
    }
}

struct Summary {
    main: String,
    pages: usize,
    retained: bool,
    files: usize,
    errors: usize,
    warnings: usize,
    ms: f64,
}

enum Line {
    Build(Summary),
    Detail {
        text: String,
        target: Option<(PathBuf, usize)>,
        hint: bool,
    },
    Omitted(usize),
    Export {
        format: Option<ExportFormat>,
        filename: String,
        phase: ExportPhase,
    },
    Compiler(String),
}

pub(super) enum ExportPhase {
    Started,
    Completed {
        files: usize,
        pages: u32,
        elapsed: Duration,
    },
    Failed(String),
    Cancelled(u32),
}

fn format_name(format: Option<ExportFormat>) -> String {
    let Some(format) = format else {
        return "LaTeX".into();
    };
    match format {
        ExportFormat::Pdf { pdf_standard: None } => "PDF".into(),
        ExportFormat::Pdf {
            pdf_standard: Some(PdfStandard::V_1_7),
        } => "PDF 1.7".into(),
        ExportFormat::Pdf {
            pdf_standard: Some(standard),
        } => format!("PDF/{standard:?}").replace('_', "-"),
        ExportFormat::Png { dpi } => format!("PNG {dpi} DPI"),
        ExportFormat::Svg => "SVG".into(),
    }
}

/// Reserve the timestamp and order at publication, before background sorting.
#[derive(Clone, Copy)]
pub(super) struct Stamp {
    order: u64,
    at: EventTime,
    build: BuildId,
}

struct Record {
    stamp: Stamp,
    level: Level,
    line: Line,
}

impl Record {
    fn header(&self) -> bool {
        !matches!(self.line, Line::Detail { .. } | Line::Omitted(_))
    }

    fn label(&self, tr: &I18nBundle) -> String {
        match self.line {
            Line::Build(_) => tr
                .text(match self.level {
                    Level::Ok => K::LogSuccess,
                    Level::Warning => K::LogWarning,
                    _ => K::LogFailure,
                })
                .to_owned(),
            Line::Detail { hint: true, .. } | Line::Omitted(_) => String::new(),
            _ => self.level.tag().into(),
        }
    }

    fn message(&self, tr: &I18nBundle) -> String {
        let build = self.stamp.build;
        let id = format!("#{}.{}", build.project_epoch, build.r#gen);
        match &self.line {
            Line::Build(summary) => {
                let pages = tr
                    .text(if summary.retained {
                        K::LogKept
                    } else {
                        K::LogPages
                    })
                    .replace("{pages}", &summary.pages.to_string());
                let counts = tr
                    .text(K::LogCounts)
                    .replace("{files}", &summary.files.to_string())
                    .replace("{errors}", &summary.errors.to_string())
                    .replace("{warnings}", &summary.warnings.to_string());
                format!(
                    "{id}  {}  ·  {pages}  ·  {counts}  ·  {:.0} ms",
                    summary.main, summary.ms
                )
            }
            Line::Detail { text, .. } => text.clone(),
            Line::Omitted(count) => tr
                .text(K::LogOmitted)
                .replace("{count}", &count.to_string()),
            Line::Compiler(message) => format!(
                "{id}  Typst  ·  {}  ·  {message}",
                tr.text(K::CompileFailed)
            ),
            Line::Export {
                format,
                filename,
                phase,
            } => {
                let status = match phase {
                    ExportPhase::Started => tr.text(K::LogStarted).to_owned(),
                    ExportPhase::Completed {
                        files,
                        pages,
                        elapsed,
                    } => {
                        let mut written = tr
                            .text(K::LogProduced)
                            .replace("{count}", &files.to_string());
                        if format.is_some() {
                            written.push_str("  ·  ");
                            written.push_str(
                                &tr.text(K::LogPages).replace("{pages}", &pages.to_string()),
                            );
                        }
                        format!("{written}  ·  {} ms", elapsed.as_millis())
                    }
                    ExportPhase::Failed(message) => {
                        format!("{}  ·  {message}", tr.text(K::ExportFailed))
                    }
                    ExportPhase::Cancelled(files) => tr
                        .text(K::ExportCancelled)
                        .replace("{count}", &files.to_string()),
                };
                format!("{id}  {}  ·  {filename}  ·  {status}", format_name(*format))
            }
        }
    }

    fn message_ink(&self, ui: UiColorTokens) -> u32 {
        match self.line {
            Line::Build(_) | Line::Omitted(_) | Line::Detail { hint: true, .. } => {
                ui.text_secondary
            }
            Line::Detail { .. } if self.level == Level::Error => ui.diagnostic_error,
            _ if self.level == Level::Error => ui.text_secondary,
            _ => ui.text_primary,
        }
    }

    fn plain(&self, tr: &I18nBundle) -> String {
        let message = self.message(tr);
        let label = self.label(tr);
        if self.header() {
            format!("{} {label}  {message}", self.stamp.at.clock())
        } else if label.is_empty() {
            format!("    {message}")
        } else {
            format!("  {label} {message}")
        }
    }
}

pub(super) struct Batch(Vec<Arc<Record>>);

impl Stamp {
    pub(super) fn publication(
        self,
        root: &Path,
        main: &Path,
        next: &BuildPublication,
        problems: &drawer::Problems,
    ) -> Batch {
        let items = &problems.items;
        let errors = problems.errors;
        let warnings = problems.warnings;
        let failed = next.outcome == CompileOutcome::Failure;
        let level = if failed {
            Level::Error
        } else if warnings > 0 {
            Level::Warning
        } else {
            Level::Ok
        };
        let mut rows = vec![Arc::new(Record {
            stamp: self,
            level,
            line: Line::Build(Summary {
                main: relative(root, main),
                pages: next.last_success.as_ref().map_or(0, |s| s.pages.len()),
                retained: failed && next.last_success.is_some(),
                files: next.source_map.len(),
                errors,
                warnings,
                ms: next.compile_ms,
            }),
        })];
        for (i, item) in items.iter().enumerate() {
            // Always leave space to explain truncation, even for a huge hint list.
            if i == DIAGNOSTIC_LIMIT || item.hints.len() + rows.len() + 1 >= LOG_LIMIT {
                rows.push(Arc::new(Record {
                    stamp: self,
                    level,
                    line: Line::Omitted(items.len() - i),
                }));
                break;
            }
            let mut detail = |text, target, hint| {
                rows.push(Arc::new(Record {
                    stamp: self,
                    level: item.severity.into(),
                    line: Line::Detail { text, target, hint },
                }));
            };
            detail(
                diagnostic(root, item),
                item.file_path
                    .clone()
                    .zip(item.byte_range.as_ref().map(|r| r.start)),
                false,
            );
            for h in &item.hints {
                detail(
                    hint(root, h),
                    h.location
                        .as_ref()
                        .map(|loc| (loc.path.clone(), loc.byte_offset)),
                    true,
                );
            }
        }
        Batch(rows)
    }
}

#[derive(Default)]
pub(super) struct BuildLog {
    all: VecDeque<Arc<Record>>,
    issues: VecDeque<Arc<Record>>,
    pub(super) filtered: bool,
    next: u64,
    cleared: u64,
}

impl BuildLog {
    pub(super) fn reserve(&mut self, build: BuildId) -> Stamp {
        self.next += 1;
        Stamp {
            order: self.next,
            at: EventTime::now(),
            build,
        }
    }

    fn visible(&self) -> &VecDeque<Arc<Record>> {
        if self.filtered {
            &self.issues
        } else {
            &self.all
        }
    }

    pub(super) fn len(&self) -> usize {
        self.visible().len()
    }

    pub(super) fn clear(&mut self) {
        self.cleared = self.next;
        self.all.clear();
        self.issues.clear();
    }

    // Most batches append. Only out-of-order worker completions require insertion.
    // Evict whole publications so a hint never loses its owning diagnostic.
    fn insert(&mut self, Batch(rows): Batch) {
        let order = rows[0].stamp.order;
        if order <= self.cleared {
            return;
        }
        let issue = matches!(rows[0].level, Level::Error | Level::Warning);
        for list in std::iter::once(&mut self.all).chain(issue.then_some(&mut self.issues)) {
            let start = list.partition_point(|r| r.stamp.order < order);
            for (i, record) in rows.iter().enumerate() {
                list.insert(start + i, record.clone());
            }
        }
        while self.all.len() > LOG_LIMIT {
            if let Some(row) = self.all.pop_front() {
                self.cleared = row.stamp.order;
                while self
                    .all
                    .front()
                    .is_some_and(|r| r.stamp.order == self.cleared)
                {
                    self.all.pop_front();
                }
                while self
                    .issues
                    .front()
                    .is_some_and(|r| r.stamp.order <= self.cleared)
                {
                    self.issues.pop_front();
                }
            }
        }
    }
}

impl Drawer {
    pub(super) fn record(&mut self, batch: Batch) {
        let scroll = &self.scroll[drawer::Page::Build as usize];
        let follow = scroll.is_scrolled_to_end() != Some(false);
        self.logs.insert(batch);
        if follow {
            scroll.scroll_to_bottom()
        }
    }

    fn event(&mut self, id: BuildId, level: Level, line: Line) {
        let stamp = self.logs.reserve(id);
        self.record(Batch(vec![Arc::new(Record { stamp, level, line })]));
    }

    pub(super) fn compiler_failure(&mut self, id: BuildId, error: impl ToString) {
        self.feedback.cancel();
        self.event(id, Level::Error, Line::Compiler(error.to_string()));
    }

    pub(super) fn export_event(
        &mut self,
        id: BuildId,
        format: impl Into<Option<ExportFormat>>,
        path: &Path,
        phase: ExportPhase,
    ) {
        let level = match phase {
            ExportPhase::Failed(_) => Level::Error,
            ExportPhase::Completed { .. } => Level::Ok,
            _ => Level::Info,
        };
        self.event(
            id,
            level,
            Line::Export {
                format: format.into(),
                filename: name(path),
                phase,
            },
        );
    }
}

fn support_log(root: &Path, main: &Path, rows: &VecDeque<Arc<Record>>, tr: &I18nBundle) -> String {
    let at = EventTime::now();
    let mut text = format!(
        "Typeditor Build Log\nProject: {}\nRoot: {}\nMain: {}\nExported: {}\nHistory: all retained rows\n\n",
        name(root),
        root.display(),
        relative(root, main),
        at.full()
    );
    for row in rows {
        let _ = writeln!(text, "{}", row.plain(tr));
    }
    text
}

impl Workbench {
    pub(super) fn log_row(
        &self,
        i: usize,
        mut base: Stateful<Div>,
        cx: &mut Cx,
    ) -> Option<AnyElement> {
        let record = self.session.drawer.logs.visible().get(i)?;
        let ui = self.ui();
        let (glyph, color) = record.level.style(ui);
        let label = record.label(&self.tr);
        let message = record.message(&self.tr);
        let build = record.stamp.build;
        let tooltip = if record.header() {
            format!("{} {label}  {message}", record.stamp.at.full())
        } else {
            format!(
                "{label} {message}\n{} #{}.{}  {}",
                self.t(K::BuildVersion),
                build.project_epoch,
                build.r#gen,
                record.stamp.at.full()
            )
        };
        base = base
            .text_size(px(12.))
            .text_color(rgb(ui.text_secondary))
            .font_family("monospace")
            .gap_1()
            .tooltip(move |w, cx| {
                Tooltip::new(tooltip.clone())
                    .max_w(content_bounds(w).size.width.min(px(640.)) - px(32.))
                    .build(w, cx)
            });
        if record.header() {
            base = base.child(record.stamp.at.clock());
        } else {
            base = base.pl(px(if label.is_empty() { 48. } else { 24. }));
        }
        if let Line::Detail {
            target: Some((path, byte)),
            ..
        } = &record.line
        {
            let path = path.clone();
            let byte = *byte;
            base = base
                .debug_selector(move || format!("log-location-{i}"))
                .cursor_pointer()
                .on_click(cx.listener(move |s, _, w, cx| {
                    if s.session
                        .project
                        .as_ref()
                        .is_some_and(|p| p.vfs.build_id() == build)
                    {
                        s.navigate(path.clone(), Some(byte), w, cx)
                    } else {
                        s.notify_error(K::WaitingForBuild, "", cx)
                    }
                }));
        }
        let ink = record.message_ink(ui);
        let error = match &record.line {
            Line::Compiler(error)
            | Line::Export {
                phase: ExportPhase::Failed(error),
                ..
            } => Some(error),
            _ => None,
        };
        let accent = error.filter(|e| !e.is_empty()).map(|e| {
            (
                message.len() - e.len()..message.len(),
                HighlightStyle {
                    color: Some(rgb(ui.diagnostic_error).into()),
                    ..Default::default()
                },
            )
        });
        let message = StyledText::new(message.replace(['\n', '\r'], " ")).with_highlights(accent);
        Some(
            base.when(!label.is_empty(), |row| {
                row.child(chrome::icon(glyph, 14., color)).child(
                    div()
                        .flex_shrink_0()
                        .min_w(px(if record.header() { 30. } else { 50. }))
                        .text_color(rgb(color))
                        .child(label),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(ink))
                    .child(message),
            )
            .into_any_element(),
        )
    }

    pub(super) fn share_log(&mut self, export: bool, w: &mut Window, cx: &mut Cx) {
        let Some(project) = &self.session.project else {
            return;
        };
        let logs = self.session.drawer.logs.all.clone();
        if logs.is_empty() {
            return;
        }
        let root = project.root().to_owned();
        let main = project.main().to_owned();
        let tr = self.tr.clone();
        work(
            w,
            cx,
            move || -> std::io::Result<Option<String>> {
                let text = support_log(&root, &main, &logs, &tr);
                if !export {
                    return Ok(Some(text));
                }
                if let Some(path) = rfd::FileDialog::new()
                    .set_title(tr.text(K::ExportLog))
                    .set_file_name("typeditor.log")
                    .add_filter("LOG", &["log"])
                    .save_file()
                {
                    if !path
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("log"))
                    {
                        return Err(std::io::ErrorKind::InvalidInput.into());
                    }
                    std::fs::write(path, text)?;
                }
                Ok(None)
            },
            |s, result, _, cx| match result {
                Ok(Some(text)) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
                Ok(None) => {}
                Err(err) => s.notify_error(K::SaveFailed, err, cx),
            },
        );
    }
}

// The VFS contains committed, unsaved editor buffers too. Resolve only project
// paths in the compiler's read set, and never quote a different file revision.
fn excerpt(vfs: &Vfs, sources: &SourceMap, d: &DiagnosticItem) -> Option<String> {
    let path = vfs.config().root.join(d.file_path.as_ref()?);
    let line = d.line?;
    let id = vfs.file_id(path).ok()?;
    let version = sources.get(&id)?;
    let (rev, source) = vfs.source(id).ok()?;
    if rev != version.rev || line >= source.lines().len_lines() {
        return None;
    }
    let mut out = String::new();
    for n in line.saturating_sub(2)..=line.saturating_add(2).min(source.lines().len_lines() - 1) {
        let range = source.lines().line_to_range(n)?;
        let line_text = source
            .text()
            .get(range.clone())?
            .trim_end_matches(['\r', '\n']);
        let marker = if n == line { '>' } else { ' ' };
        let _ = write!(out, "\n{marker} {:>4} | ", n + 1);
        // Keep the actual error in view on long wrapped lines.
        let offset = d
            .byte_range
            .as_ref()
            .filter(|_| n == line)
            .map_or(0, |r| r.start.saturating_sub(range.start))
            .min(line_text.len());
        let start = line_text.floor_char_boundary(offset.saturating_sub(160));
        if start > 0 {
            out.push('…');
        }
        bounded(&mut out, &line_text[start..], 360);
    }
    Some(out)
}

fn bounded(out: &mut String, text: &str, limit: usize) {
    let end = text.floor_char_boundary(limit.min(text.len()));
    out.push_str(&text[..end]);
    if end < text.len() {
        out.push('…');
    }
}

struct FixContext {
    vfs: Vfs,
    sources: Arc<SourceMap>,
    diagnostics: Arc<[DiagnosticItem]>,
    index: Option<usize>,
    history: VecDeque<Arc<Record>>,
}

impl FixContext {
    fn fix_context(&self, tr: &I18nBundle) -> String {
        let project = self.vfs.config();
        let root = &project.root;
        let mut text = tr.text(K::FixPrompt).to_owned();
        let _ = write!(text, "\nMain: {}", relative(root, &project.main));
        let latest = self
            .history
            .iter()
            .rev()
            .find(|r| r.header() && r.level == Level::Error);
        if let Some(row) = latest {
            text.push('\n');
            bounded(&mut text, &row.plain(tr), 2048);
        }
        let items = &self.diagnostics;
        let selected = match self.index {
            Some(i) => items.get(i).map_or(&[][..], std::slice::from_ref),
            None => items.as_ref(),
        };
        let severity = if selected.iter().any(|d| d.severity == Severity::Error) {
            Severity::Error
        } else {
            Severity::Warning
        };
        for d in selected.iter().filter(|d| d.severity == severity).take(8) {
            let _ = write!(text, "\n{} ", Level::from(d.severity).tag());
            bounded(&mut text, &diagnostic(root, d), 4096);
            for h in d.hints.iter().take(3) {
                text.push_str("\n  ");
                bounded(&mut text, &hint(root, h), 1024);
            }
            if let Some(source) = excerpt(&self.vfs, &self.sources, d) {
                text.push_str(&source);
            }
        }
        let mut recent = self
            .history
            .iter()
            .rev()
            .filter(|r| {
                (r.header()
                    || (selected.is_empty() && matches!(r.line, Line::Detail { hint: false, .. })))
                    && latest.is_none_or(|last| !Arc::ptr_eq(last, r))
            })
            .take(5)
            .collect::<Vec<_>>();
        if !recent.is_empty() {
            text.push_str("\n\nTypeditor Build Log");
            recent.reverse();
            for row in recent {
                text.push('\n');
                bounded(&mut text, &row.plain(tr), 1024);
            }
        }
        text
    }
}

impl Workbench {
    pub(super) fn prepare_fix(&mut self, index: Option<usize>, w: &mut Window, cx: &mut Cx) {
        let Some(p) = &self.session.project else {
            return;
        };
        let build = p.vfs.build_id();
        let d = &self.session.drawer;
        let active = p
            .current()
            .filter(|publication| d.publication == Some((build, publication.sequence)));
        if index.is_some() && active.is_none() {
            self.notify_error(K::WaitingForBuild, "", cx);
            return;
        }
        let context = FixContext {
            vfs: p.vfs.clone(),
            sources: active.map(|p| p.source_map.clone()).unwrap_or_default(),
            diagnostics: active.map(|_| d.problems.items.clone()).unwrap_or_default(),
            index,
            history: d.logs.issues.clone(),
        };
        let tr = self.tr.clone();
        work(
            w,
            cx,
            move || context.fix_context(&tr),
            move |s, mut text, w, cx| {
                if s.session
                    .project
                    .as_ref()
                    .is_none_or(|p| p.vfs.build_id() != build)
                {
                    return;
                }
                s.assistant.open = true;
                s.assistant.copied = false;
                s.assistant.draft.update(cx, |draft, cx| {
                    let current = draft.value().to_string();
                    if !current.trim().is_empty() {
                        text = format!("{current}\n\n{text}")
                    }
                    draft.set_value(text, w, cx);
                    draft.focus(w, cx)
                });
                cx.notify()
            },
        );
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::shell::tests::{Temp, WORKFLOW, wait};
    use drawer::Problems;
    use std::prelude::v1::test;

    #[test]
    fn history_only_colors_errors_and_warnings() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let ui = *Theme::new(mode).ui();
            assert_eq!(Level::Ok.style(ui), ("success", ui.text_secondary));
            assert_eq!(Level::Info.style(ui), ("info", ui.text_secondary));
            assert_eq!(Level::Error.style(ui), ("error", ui.diagnostic_error));
            assert_eq!(Level::Warning.style(ui), ("warning", ui.diagnostic_warning));
        }
    }

    #[test]
    fn failed_summary_is_neutral_but_error_and_tag_are_crimson() {
        let mut log = BuildLog::default();
        record(
            &mut log,
            &publication(CompileOutcome::Failure, vec![item(Severity::Error, 2)]),
        );
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let ui = *Theme::new(mode).ui();
            assert_eq!(log.all[0].level.style(ui).1, ui.diagnostic_error);
            assert_eq!(log.all[0].message_ink(ui), ui.text_secondary);
            assert_eq!(log.all[1].message_ink(ui), ui.diagnostic_error);
        }
    }

    pub(in crate::shell) fn build_clock(at: EventTime) -> String {
        let mut log = BuildLog::default();
        let p = publication(CompileOutcome::Failure, vec![]);
        let mut stamp = log.reserve(p.id);
        stamp.at = at;
        log.insert(stamp.publication(
            Path::new("project"),
            Path::new("main.typ"),
            &p,
            &Problems::new(&p.diagnostics),
        ));
        log.all[0].plain(&english())
    }

    fn english() -> I18nBundle {
        I18nBundle::builtin(Locale::EnUs)
    }

    #[test]
    fn latex_export_log_labels_each_phase_and_omits_page_counts() {
        let mut drawer = Drawer::default();
        let id = BuildId::new(2, 7);
        let latex_path = Path::new("output").join("book.tex");
        let completed = || ExportPhase::Completed {
            files: 1,
            pages: 18,
            elapsed: Duration::from_millis(42),
        };
        drawer.export_event(id, None, &latex_path, ExportPhase::Started);
        drawer.export_event(id, None, &latex_path, completed());
        drawer.export_event(
            id,
            None,
            &latex_path,
            ExportPhase::Failed("permission denied".into()),
        );
        drawer.export_event(
            id,
            Some(ExportFormat::Svg),
            Path::new("book.svg"),
            completed(),
        );

        let tr = english();
        let expected = [
            "[INFO]  #2.7  LaTeX  ·  book.tex  ·  Export started",
            "[OK]  #2.7  LaTeX  ·  book.tex  ·  Files written 1  ·  42 ms",
            "[ERROR]  #2.7  LaTeX  ·  book.tex  ·  Export failed  ·  permission denied",
            "[OK]  #2.7  SVG  ·  book.svg  ·  Files written 1  ·  18p  ·  42 ms",
        ];
        assert_eq!(drawer.logs.len(), expected.len());
        for (row, expected) in drawer.logs.visible().iter().zip(expected) {
            assert_eq!(
                row.plain(&tr),
                format!("{} {expected}", row.stamp.at.clock())
            );
        }
    }

    fn publication(outcome: CompileOutcome, diagnostics: Vec<DiagnosticItem>) -> BuildPublication {
        BuildPublication {
            sequence: 3,
            request_ticket: 0,
            id: BuildId::new(2, 7),
            outcome,
            last_success: None,
            source_map: Arc::default(),
            diagnostics: diagnostics.into(),
            compile_ms: 27.,
        }
    }

    fn item(severity: Severity, n: usize) -> DiagnosticItem {
        DiagnosticItem {
            file_path: Some("main.typ".into()),
            severity,
            line: Some(n),
            col: Some(1),
            byte_range: Some(n..n + 1),
            message: format!("test {n}"),
            hints: vec![],
        }
    }

    fn record(log: &mut BuildLog, p: &BuildPublication) {
        let stamp = log.reserve(p.id);
        log.insert(stamp.publication(
            Path::new("project"),
            Path::new("main.typ"),
            p,
            &Problems::new(&p.diagnostics),
        ));
    }

    #[test]
    fn truncation_and_eviction_keep_complete_groups_and_clear_fences_pending_results() {
        let p = publication(
            CompileOutcome::Failure,
            (0..53).map(|i| item(Severity::Error, i)).collect(),
        );
        let mut log = BuildLog::default();
        record(&mut log, &p);
        assert_eq!(log.len(), 52);
        assert!(
            log.all[0]
                .plain(&english())
                .contains("0p  ·  Files 0 · Errors 53")
        );
        assert!(matches!(log.all[51].line, Line::Omitted(3)));
        let pending = log.reserve(p.id);
        let clean = publication(CompileOutcome::Success, vec![]);
        for _ in 0..LOG_LIMIT {
            record(&mut log, &clean);
        }
        assert_eq!(log.len(), LOG_LIMIT);
        assert!(log.issues.is_empty());
        let finish = |stamp: Stamp| {
            stamp.publication(
                Path::new(""),
                Path::new("main.typ"),
                &p,
                &Problems::new(&p.diagnostics),
            )
        };
        log.insert(finish(pending));
        assert_eq!(log.len(), LOG_LIMIT);
        assert!(log.issues.is_empty());
        let earlier = log.reserve(p.id);
        record(&mut log, &clean);
        log.insert(finish(earlier));
        assert_eq!(log.issues.len(), 52);
        assert_eq!(log.all[LOG_LIMIT - 53].stamp.order, earlier.order);
        let pending = log.reserve(p.id);
        log.clear();
        log.insert(finish(pending));
        assert_eq!(log.len(), 0);
        assert!(log.issues.is_empty());
    }

    #[test]
    fn issues_filter_includes_warning_groups_and_runtime_failures_without_losing_successes() {
        let mut d = Drawer::default();
        let clean = publication(CompileOutcome::Success, vec![]);
        record(&mut d.logs, &clean);
        let mut warning = item(Severity::Warning, 2);
        warning.hints.push(DiagnosticHint {
            message: "use a local font".into(),
            location: None,
        });
        record(
            &mut d.logs,
            &publication(CompileOutcome::Success, vec![warning.clone(), warning]),
        );
        let path = Path::new("book.pdf");
        let format = ExportFormat::Pdf {
            pdf_standard: Some(PdfStandard::A_2b),
        };
        d.export_event(clean.id, format, path, ExportPhase::Started);
        d.export_event(
            clean.id,
            format,
            path,
            ExportPhase::Completed {
                files: 1,
                pages: 18,
                elapsed: Duration::from_millis(42),
            },
        );
        d.export_event(
            clean.id,
            format,
            path,
            ExportPhase::Failed("PDF/A compliance failure".into()),
        );
        d.compiler_failure(clean.id, ServiceError::Stopped);
        assert_eq!(d.logs.len(), 8);
        d.logs.filtered = true;
        let rows = d
            .logs
            .visible()
            .iter()
            .map(|r| r.plain(&english()))
            .collect::<Vec<_>>();
        assert_eq!(rows.len(), 5);
        assert!(rows[0].contains("WARN  #2.7"));
        assert!(rows[1].contains("[WARN] main.typ:3:2"));
        assert!(rows[2].contains("↳ hint: use a local font"));
        assert!(
            rows[3]
                .contains("PDF/A-2b  ·  book.pdf  ·  Export failed  ·  PDF/A compliance failure"),
            "{rows:?}"
        );
        assert!(rows[4].contains("service stopped"));
        let text = support_log(
            Path::new("project"),
            Path::new("main.typ"),
            &d.logs.all,
            &english(),
        );
        for expected in [
            "Typeditor Build Log",
            "Project: project",
            "Root: project",
            "Main: main.typ",
            "Exported:",
            "OK  #2.7",
            "Export started",
            "Files written 1  ·  18p  ·  42 ms",
            "PDF/A compliance failure",
        ] {
            assert!(text.contains(expected), "{text}");
        }
        assert_eq!(
            d.logs.all[0]
                .stamp
                .at
                .clock()
                .trim_end_matches(" UTC")
                .len(),
            14
        );
        d.logs.filtered = false;
        assert_eq!(d.logs.len(), 8);
    }

    #[test]
    fn failed_build_shares_problems_counts_paths_hints_and_revision_matched_unsaved_excerpt() {
        let _lane = WORKFLOW.lock();
        let temp = Temp::new();
        let path = temp.0.join("main.typ");
        std::fs::write(&path, "Last page").expect("write main");
        let project = temp.open();
        let success = wait(&project, project.wanted);
        let id = project.vfs.main();
        let source = "Outside\n日本語\nBefore\n#unknown_variable\nAfter\nSix\nOutside\n";
        let build = project
            .vfs
            .apply_edit(EditTxn {
                id,
                base_rev: FileRev(0),
                new_rev: FileRev(1),
                range_utf8: 0..0,
                inserted: source.into(),
                rope_snapshot: None,
            })
            .expect("unsaved edit");
        project
            .compiler
            .request(build, BuildTrigger::Refresh)
            .expect("compile");
        let mut failed = (*wait(&project, build)).clone();
        assert_eq!(failed.outcome, CompileOutcome::Failure);
        let mut error = failed.diagnostics[0].clone();
        error.hints = vec![DiagnosticHint {
            message: "define the variable".into(),
            location: Some(SourceLocation {
                file_id: id,
                path: path.clone(),
                byte_offset: 0,
                line: 0,
                col: 0,
            }),
        }];
        let mut warning = item(Severity::Warning, 4);
        warning.file_path = error.file_path.clone();
        let mut info = item(Severity::Info, 5);
        info.file_path = error.file_path.clone();
        failed.diagnostics =
            vec![warning.clone(), info, error.clone(), warning, error.clone()].into();
        let problems = Problems::new(&failed.diagnostics);
        let mut d = Drawer::default();
        record(&mut d.logs, &success);
        let stamp = d.logs.reserve(build);
        d.record(stamp.publication(project.root(), project.main(), &failed, &problems));
        d.logs.filtered = true;
        assert_eq!(d.logs.len(), 5);
        let tr = english();
        let text = support_log(project.root(), project.main(), &d.logs.all, &tr);
        let build_id = format!("#{}.{}", build.project_epoch, build.r#gen);
        for expected in [
            &format!("{} FAIL  {build_id}", stamp.at.clock()),
            "kept 1p  ·  Files 1 · Errors 1 · Warnings 1",
            "[ERROR] main.typ:4:2",
            "↳ hint: main.typ:1:1  define the variable",
            "[WARN] main.typ:5:2",
            "[INFO] main.typ:6:2",
        ] {
            assert!(text.contains(expected), "missing {expected} in {text}");
        }
        assert_eq!(text.matches("[ERROR]").count(), 1);
        assert_eq!(text.matches("[WARN]").count(), 1);
        assert!(matches!(
            d.logs.issues[2].line,
            Line::Detail {
                target: Some((_, 0)),
                hint: true,
                ..
            }
        ));
        d.export_event(
            build,
            ExportFormat::Svg,
            Path::new("output.svg"),
            ExportPhase::Failed("permission denied".into()),
        );
        let mut context = FixContext {
            vfs: project.vfs.clone(),
            sources: failed.source_map.clone(),
            diagnostics: problems.items,
            index: None,
            history: d.logs.issues.clone(),
        };
        let draft = context.fix_context(&tr);
        for expected in [
            "Main: main.typ",
            &build_id,
            "main.typ:4:2",
            &error.message,
            "define the variable",
            "2 | 日本語",
            ">    4 | #unknown_variable",
            "6 | Six",
            "output.svg",
            "permission denied",
        ] {
            assert!(draft.contains(expected), "missing {expected} in {draft}");
        }
        assert!(!draft.contains("Outside") && !draft.contains(" OK "));
        let mut errors = (0..10)
            .map(|n| item(Severity::Error, n))
            .collect::<Vec<_>>();
        errors[1].hints = (0..4)
            .map(|i| DiagnosticHint {
                message: format!("advice {i}"),
                location: None,
            })
            .collect();
        context.diagnostics = errors.into();
        let all = context.fix_context(&tr);
        assert!(all.contains("test 7") && !all.contains("test 8"));
        context.index = Some(1);
        let one = context.fix_context(&tr);
        assert!(one.contains("test 1") && !one.contains("test 0"));
        assert!(one.contains("advice 2") && !one.contains("advice 3"));
        project
            .vfs
            .apply_edit(EditTxn {
                id,
                base_rev: FileRev(1),
                new_rev: FileRev(2),
                range_utf8: 0..0,
                inserted: "Later".into(),
                rope_snapshot: None,
            })
            .expect("subsequent edit");
        assert!(excerpt(&project.vfs, &failed.source_map, &error).is_none());
    }

    #[cfg(all(feature = "desktop", debug_assertions))]
    #[test]
    fn log_click_navigates_to_compiler_byte_and_copy_and_fix_use_real_buffers() {
        let _lane = WORKFLOW.lock();
        let (_temp, app, mut v, shell) = crate::shell::tests::project_window(
            "标题\nA\n#set text(font: \"NoSuchTypeditorFont\")\nB\nC",
        );
        let (path, offset) = v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.show_drawer(K::DrawerBuildLog, w, cx);
                let warning = &s.session.drawer.problems.items[0];
                (
                    warning.file_path.clone().expect("path"),
                    warning.byte_range.clone().expect("range").start,
                )
            })
        });
        v.run_until_parked();
        for selector in ["filter-log", "log-location-1"] {
            let target = v.debug_bounds(selector).expect("visible action");
            assert_eq!(target.size.height, px(24.));
            v.simulate_click(target.center(), Default::default());
            v.run_until_parked();
        }
        v.update(|w, cx| {
            shell.update(cx, |s, cx| {
                let tab = s.active().expect("active tab");
                assert_eq!(tab.path, path);
                assert_ne!(offset, 0);
                assert_eq!(tab.view.read(cx).selection().head_utf8, offset);
                assert!(s.session.drawer.logs.filtered);
                s.share_log(false, w, cx);
                s.prepare_fix(None, w, cx);
            })
        });
        v.run_until_parked();
        v.update(|_, cx| {
            let clipboard = cx
                .read_from_clipboard()
                .and_then(|item| item.text())
                .expect("clipboard log");
            assert!(
                clipboard.contains("Typeditor Build Log")
                    && clipboard.contains("[WARN] main.typ:3:")
            );
            let s = shell.read(cx);
            assert!(s.assistant.open);
            let draft = s.assistant.draft.read(cx).value().to_string();
            assert!(
                draft.contains(">    3 | #set text") && draft.contains("main.typ:3:"),
                "{draft}"
            );
        });
        app.quit();
    }

    #[cfg(all(feature = "desktop", debug_assertions))]
    #[test]
    fn export_pipeline_records_real_output_and_preflight_error() {
        let _lane = WORKFLOW.lock();
        let (_temp, app, mut v, shell) = crate::shell::tests::project_window("Hello");
        for format in [ExportFormat::Svg, ExportFormat::Png { dpi: 145 }] {
            v.update(|w, cx| {
                shell.update(cx, |s, cx| {
                    s.start_export(format, PageRangeSpec::All, w, cx);
                    s.submit_export(w, cx);
                })
            });
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                v.run_until_parked();
                if !v.update(|w, cx| {
                    shell.update(cx, |s, cx| {
                        s.poll_export(w, cx);
                        s.session.export.busy()
                    })
                }) {
                    break;
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        v.update(|_, cx| {
            let log = &shell.read(cx).session.drawer.logs;
            let text = support_log(
                Path::new("project"),
                Path::new("main.typ"),
                &log.all,
                &english(),
            );
            assert!(text.contains("main-1.svg  ·  Export started"), "{text}");
            assert!(
                text.contains("main-1.svg  ·  Files written 1  ·  1p"),
                "{text}"
            );
            assert_eq!(log.issues.len(), 1);
            assert!(
                log.issues[0]
                    .plain(&english())
                    .contains("unsupported PNG resolution 145 DPI"),
                "{text}"
            );
        });
        app.quit();
    }
}
