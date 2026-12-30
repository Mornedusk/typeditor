//! Bounded display snapshots. Keep protocol payloads used for edit review separate.
use super::{Event, Fault, Result, Ui};
use serde::{Serialize, Serializer};
use serde_json::Value;
use std::collections::HashMap;

const LIMIT: usize = 16 * 1024;
const REDACTED: &str = "[REDACTED]";

fn prefix(s: &str, limit: usize) -> &str {
    &s[..s.floor_char_boundary(limit.min(s.len()))]
}

// Reject the whole free-text field on credential indicators. Trying to find
// the end of a quoted shell value, PEM block or header risks exposing its tail.
fn sensitive(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    // Do not wait for '@' to arrive in a later output delta before masking
    // user:password in an authority component.
    if lower.split("://").skip(1).any(|url| {
        let authority = url
            .split(['/', '?', '#', ' ', '\n'])
            .next()
            .unwrap_or_default();
        authority.contains('@') || authority.contains(':')
    }) || lower.contains("-----begin")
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
        || lower.contains("basic ")
        || lower.contains("basic\t")
        || lower.contains(" -u ")
        || lower.contains(" --user ")
        || lower.contains(" --user=")
        || lower.contains(" --auth ")
        || lower.contains(" --key ")
        || lower.contains(" --pass ")
    {
        return true;
    }
    let normalized = lower.replace(['-', '_', ' '], "");
    [
        "password",
        "passwd",
        "pass=",
        "passphrase",
        "pwd=",
        "auth=",
        "key=",
        "token",
        "apikey",
        "accesskey",
        "authorization",
        "bearer",
        "cookie",
        "secret",
        "privatekey",
        "credential",
        "authkey",
        "sessionid",
        "xauth",
        "signature=",
        "sig=",
    ]
    .iter()
    .any(|key| normalized.contains(key))
}

fn safe(s: &str) -> &str {
    let s = prefix(s, LIMIT);
    if sensitive(s) { REDACTED } else { s }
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
                    if sensitive(prefix(key, LIMIT))
                        || matches!(
                            prefix(key, LIMIT).to_ascii_lowercase().as_str(),
                            "auth" | "pwd" | "pass" | "key" | "session" | "sig" | "signature"
                        )
                    {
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
                    if hide_next {
                        out.serialize_element(REDACTED)?;
                    } else {
                        out.serialize_element(&DisplayJson(v))?;
                    }
                    // An argv array can put a flag and its value in separate entries.
                    hide_next = v.as_str().is_some_and(|arg| {
                        arg.starts_with('-')
                            && (matches!(arg, "-u" | "--user" | "--auth" | "--key" | "--pass")
                                || sensitive(prefix(arg, LIMIT)))
                    });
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
            let _ = serde_json::to_writer(&mut writer, &DisplayJson(v));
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
    output_full: bool,
}

impl Call {
    fn delta(&mut self, delta: &str) -> bool {
        if self.output_full || delta.is_empty() {
            return false;
        }
        let s = self.output.get_or_insert_with(String::new);
        if s == REDACTED {
            return false;
        }
        let room = LIMIT - s.len();
        s.push_str(prefix(delta, room));
        self.output_full = delta.len() >= room;
        // Inspect the combined stream, including markers split across frames.
        if sensitive(s) {
            *s = REDACTED.into();
        }
        true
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
                return Err(Fault::Local("助手同时调用的工具过多。"));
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
            output: join(call.output.iter().chain(&call.content).map(String::as_str)),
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
    fn streamed_secret_detection_survives_split_and_stays_redacted() {
        for (first, second) in [("Bea", "rer "), ("https://user", ":"), ("API_", "KEY=")] {
            let mut call = Call::default();
            assert!(call.delta(first));
            assert!(call.delta(second));
            assert!(!call.delta("SENTINEL"));
            assert_eq!(call.output.as_deref(), Some(REDACTED));
        }
    }
}
