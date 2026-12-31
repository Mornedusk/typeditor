//! The JSONL wire boundary. No native path or fallible JSON expression is
//! embedded in a macro. An encoding error is local to its request.
use super::*;
use serde::Serialize;

// Keep all identity fields as native paths. Serde's Path serializer uses
// Path::to_str and fails on non-Unicode names instead of aliasing U+FFFD.
#[derive(Serialize)]
pub(super) struct Response<'a> {
    cmd: Option<&'a str>,
    ok: bool,
    #[serde(flatten)]
    body: Payload,
}
impl Response<'_> {
    pub(super) fn encode(
        cmd: Option<&str>,
        result: gpui::Result<Payload>,
    ) -> serde_json::Result<String> {
        Self::serialize_reply(cmd, result).or_else(|e| Self::serialize_reply(cmd, Err(e.into())))
    }

    fn serialize_reply(
        cmd: Option<&str>,
        result: gpui::Result<Payload>,
    ) -> serde_json::Result<String> {
        let ok = result.is_ok();
        let body = result.unwrap_or_else(|e| Payload::Error {
            error: e.to_string(),
        });
        serde_json::to_string(&Response { cmd, ok, body })
    }
}

#[derive(Serialize)]
#[serde(untagged)]
pub(super) enum Payload {
    Error {
        error: String,
    },
    Status {
        root: PathBuf,
        main: PathBuf,
        build_id: BuildId,
        sequence: Option<u64>,
        outcome: Option<&'static str>,
        running: Option<BuildId>,
        pending: Option<BuildId>,
        pages: Option<usize>,
        diagnostic_count: Option<usize>,
        compile_ms: Option<f64>,
        memory: Memory,
    },
    Memory(Memory),
    Inspection {
        kind: &'static str,
        bytes: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        limit: Option<u64>,
    },
    Diagnostics {
        build_id: BuildId,
        diagnostics: Vec<Problem>,
    },
    Outline {
        build_id: BuildId,
        outline: Vec<OutlineRow>,
    },
    Positions {
        build_id: BuildId,
        positions: Vec<CursorPosition>,
    },
    Listing {
        entries: Vec<Entry>,
    },
    Read {
        rev: u64,
        text: String,
    },
    Saved {
        rev: u64,
    },
    Edited {
        rev: u64,
        build_id: BuildId,
    },
    Dependencies {
        build_id: BuildId,
        main: Option<usize>,
        nodes: Vec<Node>,
        edges: Vec<Edge>,
    },
    Jump {
        build_id: BuildId,
        target: Option<Target>,
    },
    Export {
        build_id: BuildId,
        files: Vec<PathBuf>,
    },
    Harnesses {
        harnesses: Vec<Harness>,
    },
    Quit {},
}
#[derive(Serialize)]
pub(super) struct Memory {
    rss_bytes: Option<u64>,
    pressure: &'static str,
    compile_paused: bool,
    allow_export: bool,
}
impl From<MemoryStatus> for Memory {
    fn from(m: MemoryStatus) -> Self {
        Self {
            rss_bytes: m.rss_bytes,
            pressure: match m.pressure {
                Pressure::Normal => "normal",
                Pressure::Warning => "warning",
                Pressure::Critical => "critical",
            },
            compile_paused: m.compile_paused,
            allow_export: m.allow_export(),
        }
    }
}
impl From<FileKindCheck> for Payload {
    fn from(check: FileKindCheck) -> Self {
        let (kind, bytes, limit) = match check {
            FileKindCheck::Text { bytes } => ("text", bytes, None),
            FileKindCheck::Binary { bytes } => ("binary", bytes, None),
            FileKindCheck::TooLarge { bytes, limit } => ("too_large", bytes, Some(limit)),
        };
        Self::Inspection { kind, bytes, limit }
    }
}

#[derive(Serialize)]
pub(super) struct Problem {
    pub severity: &'static str,
    pub file: Option<PathBuf>,
    pub line: Option<usize>,
    pub column: Option<usize>,
    pub range: Option<std::ops::Range<usize>>,
    pub message: String,
    pub hints: Vec<String>,
}
#[derive(Serialize)]
pub(super) struct OutlineRow {
    pub kind: &'static str,
    pub level: u32,
    pub title: String,
    pub page: Option<u32>,
    pub file: Option<PathBuf>,
    pub offset: usize,
}
#[derive(Serialize)]
pub(super) struct CursorPosition {
    pub page: u32,
    pub x_pt: f64,
    pub y_pt: f64,
}
#[derive(Serialize)]
pub(super) struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub bytes: u64,
    pub ignored: bool,
}
#[derive(Serialize)]
pub(super) struct Node {
    pub id: usize,
    pub path: PathBuf,
    pub is_main: bool,
}
#[derive(Serialize)]
pub(super) struct Edge {
    pub from: Option<usize>,
    pub to: Option<usize>,
    pub kind: &'static str,
}
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum Target {
    File {
        file: PathBuf,
        offset: usize,
        line: usize,
        column: usize,
    },
    Page {
        page: u32,
        x_pt: f64,
        y_pt: f64,
    },
    Url {
        url: String,
    },
}
#[derive(Serialize)]
pub(super) struct Harness {
    pub id: String,
    pub name: String,
    pub adapter: String,
    pub protocol: typeditor_ai::ProtocolKind,
    pub model: String,
    pub enabled: bool,
    pub effort: typeditor_ai::ThinkingEffort,
    pub fast: bool,
    pub installation: Option<Installation>,
}
#[derive(Serialize)]
pub(super) struct Installation {
    pub executable_path: PathBuf,
    pub version: Option<String>,
    pub source: String,
}
