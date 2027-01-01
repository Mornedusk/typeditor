//! Bounded display snapshots. Keep protocol payloads used for edit review separate.
use super::{Event, Fault, Result, Ui};
use crate::{AiError, HistoryToolCall, ToolKind, ToolLocation};
use serde::{Serialize, Serializer};
use serde_json::Value;
use std::collections::HashMap;
use std::io::ErrorKind;

pub(super) const LIMIT: usize = 16 * 1024;
const REDACTED: &str = "[REDACTED]";
const IMAGE_URL: &str = "data:image/";

pub(super) fn prefix(s: &str, limit: usize) -> &str {
    &s[..s.floor_char_boundary(limit.min(s.len()))]
}

// Match keys, never arbitrary prose containing those keys. Suffixes cover
// namespaced variables (FOO_TOKEN) and camelCase JSON keys (accessToken).
fn credential_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    let key = lower.replace(['-', '_'], "");
    matches!(
        lower.rsplit(['-', '_']).next(),
        Some("auth" | "pwd" | "pass" | "sig" | "signature")
    ) || matches!(key.as_str(), "key" | "session" | "bearer")
        || [
            "password",
            "passwd",
            "passphrase",
            "token",
            "apikey",
            "accesskey",
            "authorization",
            "cookie",
            "secret",
            "privatekey",
            "credential",
            "credentials",
            "authkey",
            "sessionid",
            "xauth",
        ]
        .iter()
        .any(|suffix| key.ends_with(suffix))
}

#[derive(PartialEq)]
enum FlagValue {
    Next,
    Attached,
}

fn credential_flag(arg: &str) -> Option<FlagValue> {
    if let Some(long) = arg.strip_prefix("--") {
        let (key, value) = long
            .split_once('=')
            .map_or((long, FlagValue::Next), |(k, _)| (k, FlagValue::Attached));
        if !key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        {
            return None;
        }
        return (matches!(key, "user" | "proxy-user") || credential_key(key)).then_some(value);
    }
    if arg.starts_with("-u") || arg.starts_with("-p") {
        return Some(if arg.len() == 2 {
            FlagValue::Next
        } else {
            FlagValue::Attached
        });
    }
    None
}

fn assignment(s: &str) -> bool {
    s.match_indices(['=', ':']).any(|(i, _)| {
        let left = s[..i].trim_end().trim_end_matches(['"', '\'']);
        let key = left
            .rsplit(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))
            .next()
            .unwrap_or_default();
        !key.is_empty() && credential_key(key)
    })
}

fn authority(url: &str) -> &str {
    url.split(|c: char| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '"' | '\''))
        .next()
        .unwrap_or_default()
}

// Before an authority terminator arrives even ":123" could be a password.
// Keep the candidate out of snapshots until a path, port or '@' resolves it.
fn open_authority(s: &str) -> bool {
    s.rsplit_once("://")
        .is_some_and(|(_, rest)| rest.contains(':') && authority(rest) == rest)
}

const AUTH_MARKERS: [&str; 3] = ["basic", "bearer", "authorization"];

fn image_type(value: &str) -> bool {
    [
        "image",
        "image_url",
        "imageUrl",
        "input_image",
        "inputImage",
        "output_image",
        "outputImage",
        "image_generation",
        "imageGeneration",
    ]
    .iter()
    .any(|kind| value.eq_ignore_ascii_case(kind))
}

fn image_mime(value: &str) -> bool {
    value
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("image/"))
}

fn quoted_field(s: &str) -> Option<&str> {
    s.trim_start()
        .strip_prefix(':')?
        .trim_start()
        .strip_prefix('"')?
        .split_once('"')
        .map(|(value, _)| value)
}

// Reject the whole free-text field on credential indicators. Trying to find
// the end of a quoted shell value, PEM block or header risks exposing its tail.
fn sensitive(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.contains(IMAGE_URL)
        || lower
            .match_indices("\"type\"")
            .any(|(i, key)| quoted_field(&lower[i + key.len()..]).is_some_and(image_type))
        || ["\"mimetype\"", "\"mime_type\""].iter().any(|key| {
            lower
                .match_indices(key)
                .any(|(i, key)| quoted_field(&lower[i + key.len()..]).is_some_and(image_mime))
        })
        || lower.split("://").skip(1).any(|url| {
            let host = authority(url);
            host.contains('@')
                || (!host.starts_with('[')
                    && host
                        .split_once(':')
                        .is_some_and(|(_, port)| !port.bytes().all(|b| b.is_ascii_digit())))
        })
        || s.split(|c: char| {
            c.is_whitespace() || matches!(c, '"' | '\'' | ';' | '|' | '&' | '(' | ')')
        })
        .any(|word| credential_flag(word).is_some())
        || assignment(s)
        || lower.contains("-----begin")
        || lower
            .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))
            .filter(|word| word.len() >= 3)
            .any(|word| {
                [
                    "sk-",
                    "sk_live_",
                    "github_pat_",
                    "ghp_",
                    "gho_",
                    "ghu_",
                    "ghs_",
                    "ghr_",
                    "xoxb-",
                    "xoxp-",
                    "akia",
                    "eyj",
                    "aiza",
                    "glpat-",
                    "npm_",
                ]
                .iter()
                .any(|prefix| word.starts_with(prefix))
            })
        || s.contains("ASIA")
        || lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| AUTH_MARKERS.contains(&word))
}

fn safe(s: &str) -> &str {
    let text = prefix(s, LIMIT);
    if sensitive(text) || (text.len() < s.len() && open_authority(text)) {
        REDACTED
    } else {
        text
    }
}

pub(super) fn replay_text(text: &str, truncated: bool) -> &str {
    if truncated && open_authority(text) {
        REDACTED
    } else {
        safe(text)
    }
}

pub(super) fn header(s: &str) -> String {
    let line = safe(s)
        .split(['\r', '\n', '\u{2028}', '\u{2029}'])
        .next()
        .unwrap_or_default();
    prefix(line.trim(), 256).to_owned()
}

// Redact before serializing so nested credentials cannot escape through
// JSON quoting, while unrelated arguments and result fields remain visible.
struct DisplayJson<'a>(&'a Value);
impl Serialize for DisplayJson<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        match self.0 {
            Value::Object(map) => {
                use serde::ser::SerializeMap;
                let image = map
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(image_type)
                    || ["mimeType", "mime_type"].iter().any(|key| {
                        map.get(*key)
                            .and_then(Value::as_str)
                            .is_some_and(image_mime)
                    });
                let mut out = serializer.serialize_map(None)?;
                for (key, value) in map {
                    if key == "_meta" {
                        continue;
                    }
                    if credential_key(prefix(key, LIMIT)) || safe(key) == REDACTED {
                        out.serialize_entry(REDACTED, REDACTED)?;
                    } else if image
                        && matches!(
                            key.as_str(),
                            "data"
                                | "url"
                                | "imageUrl"
                                | "image_url"
                                | "image"
                                | "base64"
                                | "b64_json"
                                | "blob"
                                | "bytes"
                                | "result"
                                | "content"
                                | "output"
                        )
                    {
                        out.serialize_entry(key, REDACTED)?;
                    } else {
                        out.serialize_entry(prefix(key, LIMIT), &DisplayJson(value))?;
                    }
                }
                out.end()
            }
            Value::Array(a) => {
                use serde::ser::SerializeSeq;
                let mut out = serializer.serialize_seq(None)?;
                let mut hide_next = false;
                for v in a {
                    let flag = v
                        .as_str()
                        .and_then(|arg| credential_flag(prefix(arg, LIMIT)));
                    if hide_next || flag == Some(FlagValue::Attached) {
                        out.serialize_element(REDACTED)?;
                    } else if flag == Some(FlagValue::Next) {
                        out.serialize_element(v)?;
                    } else {
                        out.serialize_element(&DisplayJson(v))?;
                    }
                    hide_next = flag == Some(FlagValue::Next);
                }
                out.end()
            }
            Value::String(s) => serializer.serialize_str(safe(s)),
            v => v.serialize(serializer),
        }
    }
}

pub(super) fn snippet(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(s) => Some(safe(s).to_owned()),
        v => {
            // A fixed slice stops traversal even for a multi-megabyte result.
            let mut buf = [0; LIMIT];
            let mut writer = &mut buf[..];
            if let Err(error) = serde_json::to_writer(&mut writer, &DisplayJson(v))
                && (error.io_error_kind() != Some(ErrorKind::WriteZero) || !writer.is_empty())
            {
                return None;
            }
            let n = LIMIT - writer.len();
            let bytes = &buf[..n];
            let s = std::str::from_utf8(bytes).unwrap_or_else(|err| {
                std::str::from_utf8(&bytes[..err.valid_up_to()]).unwrap_or_default()
            });
            Some(s.to_owned())
        }
    }
}

pub(super) fn lines<'a>(parts: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let mut guard = HeaderGuard::default();
    join(parts.into_iter().map(|part| guard.display(part)))
}

pub(super) fn locations<'a>(entries: impl Iterator<Item = &'a Value>) -> Vec<ToolLocation> {
    let mut locations = Vec::new();
    let mut remaining = LIMIT;
    for entry in entries {
        let Some(path) = entry["path"].as_str() else {
            continue;
        };
        let overhead = size_of::<ToolLocation>();
        if path.len() > LIMIT - overhead
            || path.trim().is_empty()
            || path.contains(|c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
            || sensitive(path)
            || open_authority(path)
        {
            continue;
        }
        let cost = path.len() + overhead;
        if cost > remaining {
            break;
        }
        remaining -= cost;
        // Keep the peer's numeric coordinate as reported. The consumer owns
        // conversion to an editor row and validation against the document.
        locations.push(ToolLocation {
            path: path.to_owned(),
            line: entry["line"]
                .as_u64()
                .and_then(|line| u32::try_from(line).ok()),
        });
    }
    locations
}

fn join<'a>(parts: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let mut out = None;
    for part in parts {
        let s = out.get_or_insert_with(String::new);
        if !s.is_empty() && !s.ends_with('\n') {
            s.push('\n');
        }
        let room = LIMIT - s.len();
        s.push_str(prefix(part, room));
        if part.len() >= room || s.len() >= LIMIT {
            break;
        }
    }
    out
}

pub(super) fn exit_code(value: &Value) -> Option<i32> {
    value.as_i64().and_then(|n| n.try_into().ok())
}

// Carry marker prefixes across fragments so split authorization and image
// indicators cannot expose payloads in later fragments.
#[derive(Clone, Default)]
struct HeaderGuard {
    tail: String,
    image_prefix: usize,
    masked: bool,
}

impl HeaderGuard {
    fn display<'a>(&mut self, text: &'a str) -> &'a str {
        if self.masked {
            return REDACTED;
        }
        let fragment = prefix(text, LIMIT).to_ascii_lowercase();
        let image_rest = &IMAGE_URL[self.image_prefix..];
        if fragment.contains(IMAGE_URL)
            || (self.image_prefix > 0 && fragment.starts_with(image_rest))
        {
            self.masked = true;
            return REDACTED;
        }
        if self.image_prefix > 0 && image_rest.starts_with(&fragment) {
            self.image_prefix += fragment.len();
        } else {
            self.image_prefix = (1..IMAGE_URL.len())
                .rev()
                .find(|&len| fragment.ends_with(&IMAGE_URL[..len]))
                .unwrap_or_default();
        }
        let boundary = |c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_');
        let mut words = fragment.split(boundary);
        let first = words.next().unwrap_or_default();
        let mut joined = std::mem::take(&mut self.tail);
        let continued = !joined.is_empty();
        joined.push_str(first);
        let trailing = fragment.trim_end();
        let last = trailing
            .trim_end_matches([':', '='])
            .trim_end()
            .rsplit(boundary)
            .next()
            .unwrap_or_default();
        let pending =
            |key: &str, assigned| AUTH_MARKERS.contains(&key) || (assigned && credential_key(key));
        self.masked = pending(last, trailing.ends_with([':', '=']))
            || (continued
                && pending(
                    &joined,
                    fragment[first.len()..].trim_start().starts_with([':', '=']),
                ));
        if !self.masked {
            // Keep only a possible marker prefix, never a previous value.
            let tail = words.next_back().unwrap_or(&joined);
            let partial = |word: &str| {
                AUTH_MARKERS
                    .iter()
                    .chain(["x-api-key", "api_key", "cookie"].iter())
                    .any(|marker| marker.starts_with(word))
            };
            if partial(tail) {
                self.tail.push_str(tail);
            } else if partial(last) {
                self.tail.push_str(last);
            }
        }
        if self.masked { REDACTED } else { safe(text) }
    }
}

#[derive(Clone, Default)]
pub(super) struct Call {
    pub name: String,
    pub detail: String,
    pub status: Option<String>,
    pub input: Option<String>,
    pub output: Option<String>,
    pub exit_code: Option<i32>,
    pub kind: ToolKind,
    pub cwd: Option<String>,
    pub locations: Vec<ToolLocation>,
    pub diff: Option<String>,
    // ACP content is independent of rawOutput.
    pub content: Option<String>,
    output_guard: HeaderGuard,
    content_guard: HeaderGuard,
    output_full: bool,
}

impl Call {
    pub(super) fn heap_bytes(&self) -> usize {
        self.name.capacity()
            + self.detail.capacity()
            + [
                &self.status,
                &self.input,
                &self.output,
                &self.cwd,
                &self.diff,
                &self.content,
            ]
            .into_iter()
            .flatten()
            .map(String::capacity)
            .sum::<usize>()
            + locations_heap_bytes(&self.locations)
            + self.output_guard.tail.capacity()
            + self.content_guard.tail.capacity()
    }

    pub(super) fn snapshot(&self, id: Option<String>, done: bool) -> HistoryToolCall {
        HistoryToolCall {
            call_id: id,
            name: self.name.clone(),
            detail: if self.detail.is_empty() {
                self.status.clone().unwrap_or_default()
            } else {
                self.detail.clone()
            },
            status: self.status.clone(),
            input: self.input.clone(),
            output: join(
                self.displayed_output(done)
                    .into_iter()
                    .chain(self.content.as_deref()),
            ),
            exit_code: self.exit_code,
            kind: self.kind,
            cwd: self.cwd.clone(),
            locations: self.locations.clone(),
            diff: self.diff.clone(),
        }
    }

    pub fn acp_output(&mut self, value: &Value) {
        self.output = match value {
            Value::String(text) => Some(self.output_guard.display(text).to_owned()),
            _ => snippet(value),
        };
    }

    pub fn acp_content<'a>(&mut self, parts: impl Iterator<Item = &'a str>) {
        self.content = join(parts.map(|text| self.content_guard.display(text)));
    }

    fn displayed_output(&self, done: bool) -> Option<&str> {
        self.output.as_deref().map(|s| {
            if (!done || self.output_full) && open_authority(s) {
                REDACTED
            } else {
                s
            }
        })
    }

    fn delta(&mut self, delta: &str) -> bool {
        if self.output_full || delta.is_empty() {
            return false;
        }
        let s = self.output.get_or_insert_with(String::new);
        if s == REDACTED {
            return false;
        }
        let was_hidden = open_authority(s);
        let room = LIMIT - s.len();
        s.push_str(prefix(delta, room));
        self.output_full = delta.len() >= room;
        // Inspect the combined stream, including markers split across frames.
        if sensitive(s) {
            *s = REDACTED.into();
        }
        !was_hidden || self.displayed_output(false) != Some(REDACTED)
    }
}

#[derive(Default)]
pub(super) struct ToolCalls(HashMap<String, Call>);

impl ToolCalls {
    pub fn command_delta(&mut self, ui: &mut Ui, id: &str, delta: &str) -> Result<()> {
        // Detached fragments cannot be safely scanned across frame boundaries.
        if delta.is_empty() || !valid_id(id) {
            return Ok(());
        }
        self.update(ui, Some(id), false, |call| {
            if call.name.is_empty() {
                call.name = "commandExecution".into();
            }
            call.kind = ToolKind::Execute;
            call.delta(delta)
        })
    }

    pub fn update(
        &mut self,
        ui: &mut Ui,
        id: Option<&str>,
        done: bool,
        update: impl FnOnce(&mut Call) -> bool,
    ) -> Result<()> {
        // Never truncate an ID into a collision with another invocation.
        let id = id.filter(|s| valid_id(s));
        let mut detached = Call::default();
        let call = if let Some(id) = id {
            if self.0.len() >= 64 && !self.0.contains_key(id) {
                return Err(Fault::Local(AiError::TooManyTools));
            }
            self.0.entry(id.to_owned()).or_default()
        } else {
            &mut detached
        };
        if !update(call) {
            return Ok(());
        }
        let HistoryToolCall {
            call_id,
            name,
            detail,
            status,
            input,
            output,
            exit_code,
            kind,
            cwd,
            locations,
            diff,
        } = call.snapshot(id.map(str::to_owned), done);
        if done && let Some(id) = id {
            self.0.remove(id);
        }
        ui.emit(Event::ToolActivity {
            call_id,
            name,
            detail,
            done,
            status,
            input,
            output,
            exit_code,
            kind,
            cwd,
            locations,
            diff,
        })
    }
}

pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 512 && !id.contains(char::is_control) && !sensitive(id)
}

pub(super) fn locations_heap_bytes(locations: &Vec<ToolLocation>) -> usize {
    locations.capacity() * size_of::<ToolLocation>()
        + locations
            .iter()
            .map(|location| location.path.capacity())
            .sum::<usize>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bounded_structured_fields_redact_nested_credentials_and_argv() {
        let input = json!({
            "args": ["curl", "--user", "SENTINEL", "--api-key", "SENTINEL"],
            "headers": {"Authorization": "SENTINEL", "X-Api-Key": "SENTINEL"},
            "path": "task-one.typ",
            "_meta": {"internal": "SENTINEL"},
            "result": ["https://user:SENTINEL@host", "-----BEGIN PRIVATE KEY-----\nSENTINEL"],
            "text": "中".repeat(20000)
        });
        let text = snippet(&input).expect("object snippet");
        assert!(!text.contains("SENTINEL"));
        assert!(text.contains("task-one.typ") && text.contains(REDACTED));
        assert!((LIMIT - 2..=LIMIT).contains(&text.len()));
        assert_eq!(header("test\rline"), "test");
        assert_eq!(header("curl --api-key=SENTINEL"), REDACTED);
        assert!(valid_id("task-one"));
        assert!(!valid_id(&"a".repeat(513)));
        assert_eq!(exit_code(&json!(2147483648_i64)), None);
    }

    #[test]
    fn acp_header_fragments_are_isolated_by_output_field() {
        for (first, second) in [
            ("A", "Bearer "),
            ("Author", "ization: "),
            ("X-Api-", "Key: "),
            ("X-Api-K", "ey: value"),
        ] {
            let mut call = Call::default();
            for part in [first, second, "SENTINEL"] {
                call.acp_content(std::iter::once(part));
            }
            call.acp_output(&json!("token count: 27"));
            assert_eq!(call.content.as_deref(), Some(REDACTED));
            assert_eq!(call.output.as_deref(), Some("token count: 27"));
        }
    }

    #[test]
    fn port_or_numeric_password_stays_hidden_until_resolved() {
        let mut call = Call::default();
        assert!(call.delta("http://localhost:"));
        assert_eq!(call.displayed_output(false), Some(REDACTED));
        call.delta("8080");
        assert_eq!(call.displayed_output(false), Some(REDACTED));
        assert_eq!(call.displayed_output(true), Some("http://localhost:8080"));
        assert!(call.delta("/info"));
        assert_eq!(
            call.displayed_output(false),
            Some("http://localhost:8080/info")
        );

        let mut call = Call::default();
        call.delta("https://user:1234");
        assert_eq!(call.displayed_output(false), Some(REDACTED));
        call.delta("@host/path");
        assert_eq!(call.displayed_output(true), Some(REDACTED));
    }

    #[test]
    fn only_the_credential_argument_is_consumed() {
        let input = json!({
            "argv": ["--user=u:SENTINEL", "first", "-pSENTINEL", "second", "--token", "SENTINEL", "third"],
            "token_count": 27, "maxTokens": 200000, "url": "http://[::1]:8080/info",
            "text": "token count: 27, max tokens: 200000",
        });
        let text = snippet(&input).expect("argument snapshot");
        let actual: Value = serde_json::from_str(&text).expect("short JSON");
        let mut expected = input;
        for index in [0, 2, 5] {
            expected["argv"][index] = json!(REDACTED);
        }
        assert_eq!(actual, expected);
    }

    #[test]
    fn streamed_secret_detection_survives_split_and_stays_redacted() {
        for (first, second) in [
            ("Bea", "rer "),
            ("Author", "ization: "),
            ("https://user", ":"),
            ("API_", "KEY="),
            ("curl -", "u"),
        ] {
            let mut call = Call::default();
            assert!(call.delta(first));
            assert!(call.delta(second));
            assert_eq!(call.displayed_output(false), Some(REDACTED));
            assert!(!call.delta("SENTINEL"));
            assert_eq!(call.output.as_deref(), Some(REDACTED));
        }
    }

    #[test]
    fn images_are_redacted_in_strings_and_nested_objects() {
        let uri = "DATA:IMAGE/png;base64,UkFXUElYRUxT";
        let input = json!({
            "content": [
                {"type": "text", "text": "ordinary output"},
                {"type": "image", "mimeType": "image/png", "data": "UkFXUElYRUxT"},
                {"type": "inputImage", "imageUrl": uri},
                {"type": "output_image", "data": "UkFXUElYRUxT"},
                {"type": "imageGeneration", "result": "UkFXUElYRUxT", "status": "completed"},
                {"mimeType": "IMAGE/png", "data": "UkFXUElYRUxT", "height": 120},
                {"mimeType": "text/plain", "data": "plain payload"},
            ],
            "errors": [
                format!("unhandled tool output: {uri}"),
                r#"unhandled tool output: {"type": "imageGeneration", "result": "UkFXUElYRUxT"}"#,
            ],
            (uri): "hidden key value",
        });
        let display = snippet(&input).expect("object snippet");
        assert!(!display.contains("UkFXUElYRUxT"));
        assert!(!display.contains("hidden key value"));
        assert!(display.contains("ordinary output"));
        assert!(display.contains("completed") && display.contains("120"));
        assert!(display.contains("plain payload"));
        assert_eq!(header(uri), REDACTED);

        for split in 0..=IMAGE_URL.len() {
            let mut call = Call::default();
            call.delta(&uri[..split]);
            call.delta(&uri[split..]);
            assert_eq!(call.displayed_output(true), Some(REDACTED));

            let mut call = Call::default();
            call.acp_output(&json!(&uri[..split]));
            call.acp_output(&json!(&uri[split..IMAGE_URL.len()]));
            call.acp_output(&json!(&uri[IMAGE_URL.len()..]));
            assert_eq!(call.output.as_deref(), Some(REDACTED));
        }

        let display = lines(["context", "data:", "image/png;base64,", "UkFXUElYRUxT"])
            .expect("redacted diff");
        assert!(display.starts_with("context\n"));
        assert!(display.ends_with(REDACTED));
        assert!(!display.contains("UkFXUElYRUxT"));
    }

    #[test]
    fn locations_keep_valid_paths_and_only_representable_lines() {
        let entries = [
            json!({"path": "src/章节.typ", "line": 0}),
            json!({"path": "C:\\src\\file.typ", "line": u32::MAX}),
            json!({"path": "first.typ", "line": -1}),
            json!({"path": "second.typ", "line": u64::from(u32::MAX) + 1}),
            json!({"path": "third.typ", "line": "2"}),
            json!({"path": "fourth.typ", "line": 1.5}),
            json!({"path": "fifth.typ"}),
            json!({"path": " "}),
            json!({"path": "bad\0path"}),
            json!({"path": "bad\npath"}),
            json!({"path": 19}),
            json!({"line": 2}),
            json!({"path": "https://user:secret@example.test/path"}),
            json!({"path": "data:image/png;base64,UkFXUElYRUxT"}),
        ];
        let result = locations(entries.iter());
        let expected = [
            ("src/章节.typ", Some(0)),
            ("C:\\src\\file.typ", Some(u32::MAX)),
            ("first.typ", None),
            ("second.typ", None),
            ("third.typ", None),
            ("fourth.typ", None),
            ("fifth.typ", None),
        ];
        assert!(
            result
                .iter()
                .map(|loc| (loc.path.as_str(), loc.line))
                .eq(expected)
        );
    }

    #[test]
    fn location_and_diff_budgets_are_byte_based() {
        let overhead = size_of::<ToolLocation>();
        let room = LIMIT - 2 * overhead - 1;
        let exact = format!("{}{}", "中".repeat(room / 3), "a".repeat(room % 3));
        let first = json!({"path": "a"});
        let second = json!({"path": exact});
        let extra = json!({"path": "b"});
        let result = locations([&first, &second, &extra].into_iter());
        assert_eq!(result.len(), 2);
        assert_eq!(result[1].path, exact);

        let over = json!({"path": format!("{exact}b")});
        assert_eq!(locations([&first, &over].into_iter()).len(), 1);
        let oversized = json!({"path": "中".repeat(LIMIT / 3 + 1)});
        assert_eq!(locations([&oversized, &first].into_iter()).len(), 1);

        let secret = "-ACCESS_TOKEN=HIDDENVALUE";
        let start = 1 + REDACTED.len();
        let room = LIMIT - start;
        let exact = format!("{}{}", "中".repeat(room / 3), "a".repeat(room % 3));
        let display = lines([secret, &exact, "omitted"]).expect("bounded diff");
        assert_eq!(display.len(), LIMIT);
        assert_eq!(&display[..start], format!("{REDACTED}\n"));
        assert_eq!(&display[start..], exact);

        let split = format!("{}中", "a".repeat(room - 1));
        let display = lines([secret, &split]).expect("UTF-8 diff");
        assert_eq!(display.len(), LIMIT - 1);
        assert_eq!(&display[start..], &split[..room - 1]);
    }
}
