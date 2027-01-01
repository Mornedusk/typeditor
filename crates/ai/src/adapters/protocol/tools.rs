//! Bounded display snapshots. Keep protocol payloads used for edit review separate.
use super::{Event, Fault, Result, Ui};
use crate::AiError;
use serde::{Serialize, Serializer};
use serde_json::Value;
use std::collections::HashMap;
use std::io::ErrorKind;

const LIMIT: usize = 16 * 1024;
const REDACTED: &str = "[REDACTED]";

fn prefix(s: &str, limit: usize) -> &str {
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

// Reject the whole free-text field on credential indicators. Trying to find
// the end of a quoted shell value, PEM block or header risks exposing its tail.
fn sensitive(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.split("://").skip(1).any(|url| {
        let host = authority(url);
        host.contains('@')
            || (!host.starts_with('[')
                && host
                    .split_once(':')
                    .is_some_and(|(_, port)| !port.bytes().all(|b| b.is_ascii_digit())))
    }) || s
        .split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ';' | '|' | '&' | '(' | ')'))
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
                let mut out = serializer.serialize_map(None)?;
                for (key, value) in map {
                    if key == "_meta" {
                        continue;
                    }
                    if credential_key(prefix(key, LIMIT)) || sensitive(prefix(key, LIMIT)) {
                        out.serialize_entry(REDACTED, REDACTED)?;
                    } else {
                        out.serialize_entry(key, &DisplayJson(value))?;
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
    join(parts.into_iter().map(safe))
}

pub(super) fn command_input(command: &Value, cwd: Option<&str>) -> Option<String> {
    let command = snippet(command);
    join(command.as_deref().into_iter().chain(cwd.map(safe)))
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

// ACP fields replace their previous snapshot. Carry just the trailing word
// across text fragments so a split authorization marker cannot expose its value.
#[derive(Default)]
struct HeaderGuard {
    tail: String,
    masked: bool,
}

impl HeaderGuard {
    fn display<'a>(&mut self, text: &'a str) -> &'a str {
        if self.masked {
            return REDACTED;
        }
        let fragment = prefix(text, LIMIT).to_ascii_lowercase();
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

#[derive(Default)]
pub(super) struct Call {
    pub name: String,
    pub detail: String,
    pub status: Option<String>,
    pub input: Option<String>,
    pub output: Option<String>,
    pub exit_code: Option<i32>,
    // ACP updates replace these arrays independently of rawInput/rawOutput.
    pub locations: Option<String>,
    pub content: Option<String>,
    output_guard: HeaderGuard,
    content_guard: HeaderGuard,
    output_full: bool,
}

impl Call {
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
        let event = Event::ToolActivity {
            call_id: id.map(str::to_owned),
            name: call.name.clone(),
            detail: if call.detail.is_empty() {
                call.status.clone().unwrap_or_default()
            } else {
                call.detail.clone()
            },
            done,
            status: call.status.clone(),
            input: join(call.input.iter().chain(&call.locations).map(String::as_str)),
            output: join(
                call.displayed_output(done)
                    .into_iter()
                    .chain(call.content.as_deref()),
            ),
            exit_code: call.exit_code,
        };
        if done && let Some(id) = id {
            self.0.remove(id);
        }
        ui.emit(event)
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 512 && !id.contains(char::is_control) && !sensitive(id)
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
}
