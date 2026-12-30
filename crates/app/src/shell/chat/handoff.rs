//! Privacy boundary for prose automatically carried between harnesses.
//! Explicit current input and the local transcript stay byte-for-byte intact.
use super::Message;
use regex::Regex;
use std::{borrow::Cow, sync::LazyLock};

fn redact(text: &str) -> Cow<'_, str> {
    const MASK: &str = "[REDACTED]";
    // Strip multiline keys first: an assignment such as "secret=-----BEGIN ..."
    // must not consume just the header and leave the body exposed.
    static PRIVATE_KEY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?is)-----BEGIN[ \t]+(?:[a-z0-9_-]+[ \t]+)*PRIVATE[ \t]+KEY-----.*?(?:-----END[ \t]+(?:[a-z0-9_-]+[ \t]+)*PRIVATE[ \t]+KEY-----|\z)")
            .expect("static private key pattern")
    });
    static CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?ix)
            (?:
                ["'\x60]?(?-u:\b)(?:[a-z0-9]+[_-])*
                (?:api[_-]?key|(?:access|refresh|auth)[_-]?token|token|secret|password|passwd|authorization)
                ["'\x60]?\s*[:=]\s*(?:(?:bearer|basic)\s+)?
                | (?-u:\b)bearer\s+
            )
            (?:"(?:\\.|[^"\\])*(?:"|\z)|'(?:\\.|[^'\\])*(?:'|\z)|\x60[^\x60]*(?:\x60|\z)|[^\s,;]+)
            | (?-u:\b)(?:sk-|gh[po]_|github_pat_)[a-z0-9_.-]+
            | AKIA[0-9A-Z]{16}
        "#).expect("static credential pattern")
    });
    let stripped = PRIVATE_KEY.replace_all(text, MASK);
    match CREDENTIAL.replace_all(&stripped, MASK) {
        Cow::Borrowed(_) => stripped,
        Cow::Owned(clean) => Cow::Owned(clean),
    }
}

// Project only delivered prose, never tool details, reasoning, temporary
// status, or the context envelope previously sent to another transport.
pub(super) fn prior_context(messages: &[Message]) -> Option<String> {
    const OPEN: &str = "<prior_conversation_context>\n";
    const CLOSE: &str = "</prior_conversation_context>";
    const USER: &str = "[User]: ";
    const ASSISTANT: &str = "[Assistant]: ";
    let mut room = 24_576 - OPEN.len() - CLOSE.len();
    let mut recent = Vec::new();
    'turns: for m in messages.iter().rev().filter(|m| !m.unaccepted) {
        let comments = m
            .quotes
            .iter()
            .rev()
            .filter_map(|q| q.comment.as_deref())
            .map(|s| (USER, s));
        for (role, text) in [
            (ASSISTANT, m.text.frozen.as_ref()),
            (USER, m.prompt.plain.as_ref()),
        ]
        .into_iter()
        .chain(comments)
        {
            if text.is_empty() {
                continue;
            }
            let Some(space) = room.checked_sub(role.len() + 1) else {
                break 'turns;
            };
            // A cutoff inside the original value could hide its identifying prefix.
            let text = redact(text);
            let start = text.ceil_char_boundary(text.len().saturating_sub(space));
            if start == text.len() {
                break 'turns;
            }
            room = space - (text.len() - start);
            recent.push((role, text, start));
            if start != 0 {
                break 'turns;
            }
        }
    }
    if recent.is_empty() {
        return None;
    }
    let mut result = String::from(OPEN);
    for (role, text, start) in recent.into_iter().rev() {
        result.push_str(role);
        result.push_str(&text[start..]);
        result.push('\n');
    }
    result.push_str(CLOSE);
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::super::{Block, Prompt, prompt};
    use super::*;
    use typeditor_ai::{QuoteAnchor, QuoteRole};

    #[test]
    fn handoff_bounds_the_envelope_on_utf8_boundaries_and_skips_rejected_turns() {
        let prior = Message {
            text: Block {
                frozen: "📘中文".repeat(4096).into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let recent = Message {
            prompt: Prompt::new(vec![prompt::MessageNode::Text("recent".into())]),
            text: Block {
                frozen: "answer".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let rejected = Message {
            prompt: Prompt::new(vec![prompt::MessageNode::Text("unsent".into())]),
            unaccepted: true,
            ..Default::default()
        };
        let envelope = prior_context(&[prior, recent, rejected]).unwrap();
        assert!((24_573..=24_576).contains(&envelope.len()));
        assert!(envelope.starts_with("<prior_conversation_context>\n[Assistant]: "));
        assert!(
            envelope
                .ends_with("\n[User]: recent\n[Assistant]: answer\n</prior_conversation_context>")
        );
    }

    #[test]
    fn outbound_history_redacts_all_sources_without_editing_local_messages() {
        let prior = Message {
            prompt: Prompt::new(vec![prompt::MessageNode::Text("配置 apiKey=alpha".into())]),
            text: Block {
                frozen: "reply Authorization: Bearer bravo".into(),
                ..Default::default()
            },
            quotes: vec![QuoteAnchor {
                role: QuoteRole::Assistant,
                turn_index: 0,
                excerpt: "not included".into(),
                comment: Some("review ghp_charlie".into()),
            }],
            ..Default::default()
        };
        let envelope = prior_context(std::slice::from_ref(&prior)).unwrap();
        assert_eq!(
            envelope,
            "<prior_conversation_context>\n[User]: review [REDACTED]\n[User]: 配置 [REDACTED]\n[Assistant]: reply [REDACTED]\n</prior_conversation_context>"
        );
        assert_eq!(prior.prompt.plain, "配置 apiKey=alpha");
        assert_eq!(prior.text.frozen, "reply Authorization: Bearer bravo");
        assert_eq!(
            prior.quotes[0].comment.as_deref(),
            Some("review ghp_charlie")
        );
    }

    #[test]
    fn redact_before_budgeting_even_when_the_cut_would_split_a_secret() {
        let prior = Message {
            text: Block {
                frozen: format!("{} password={} safe", "文".repeat(9000), "Q".repeat(24_600))
                    .into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let envelope = prior_context(&[prior]).unwrap();
        assert!(envelope.len() <= 24_576);
        assert!(!envelope.contains('Q'));
        assert!(envelope.ends_with("文 [REDACTED] safe\n</prior_conversation_context>"));
    }

    #[test]
    fn credentials_include_quoted_assignments_headers_and_multiline_keys() {
        for value in [
            r#""api_key": "a b""#,
            "ACCESS_TOKEN=one",
            "refresh_token='two words'",
            "auth_token: three",
            "token=four",
            "CLIENT_SECRET=five",
            "passwd: six",
            "bearer abc.def+/==",
            "sk-proj-123_456",
            "gho_example",
            "github_pat_123_abc",
            "AKIA1234567890ABCDEF",
            "secret=-----BEGIN RSA PRIVATE KEY-----\nabcdef\n-----END RSA PRIVATE KEY-----",
            "-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----",
        ] {
            assert_eq!(
                redact(&format!("before {value} after")),
                "before [REDACTED] after"
            );
        }
        assert_eq!(
            redact("ordinary task-list and token count"),
            "ordinary task-list and token count"
        );
    }
}
