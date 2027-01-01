//! Preserve exact ACP file edits independently of redacted tool previews.
use super::DELIVERY_EVENTS;
use crate::FileEditRecord;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::hash::{BuildHasher, RandomState};

pub(super) const FIELD_LIMIT: usize = 4 * 1024 * 1024;

type EditKey = (u64, u64);
// Retain one fingerprint per distinct edit across a full delivery backlog.
const EDIT_CAPACITY: usize = DELIVERY_EVENTS;

#[derive(Default)]
pub(super) struct AcpEdits {
    fingerprints: RandomState,
    latest: HashMap<EditKey, u64>,
    order: VecDeque<EditKey>,
}

impl AcpEdits {
    pub(super) fn clear(&mut self) {
        self.latest.clear();
        self.order.clear();
    }

    pub(super) fn record(
        &mut self,
        call_id: Option<&str>,
        block: &Value,
    ) -> Option<FileEditRecord> {
        if block["type"] != "diff" {
            return None;
        }
        let path = bounded_text(&block["path"])??;
        let old_text = bounded_text(&block["oldText"])?;
        let new_text = bounded_text(&block["newText"])?;
        if path.is_empty() || (old_text.is_none() && new_text.is_none()) {
            return None;
        }
        if let Some(call_id) = call_id.filter(|id| !id.is_empty() && id.len() <= FIELD_LIMIT) {
            let key = (
                self.fingerprints.hash_one(call_id),
                self.fingerprints.hash_one(path),
            );
            let contents = self.fingerprints.hash_one((old_text, new_text));
            if let Some(previous) = self.latest.get_mut(&key) {
                if *previous == contents {
                    return None;
                }
                *previous = contents;
            } else {
                if self.order.len() == EDIT_CAPACITY
                    && let Some(oldest) = self.order.pop_front()
                {
                    self.latest.remove(&oldest);
                }
                self.order.push_back(key);
                self.latest.insert(key, contents);
            }
        }
        Some(FileEditRecord {
            path: path.to_owned(),
            old_text: old_text.map(str::to_owned),
            new_text: new_text.map(str::to_owned),
            unified_diff: None,
            created: old_text.is_none(),
        })
    }
}

// Missing and null fields represent an absent side. Other types and oversized
// strings invalidate the entire edit so a partial record cannot be emitted.
fn bounded_text(value: &Value) -> Option<Option<&str>> {
    match value {
        Value::Null => Some(None),
        Value::String(text) if text.len() <= FIELD_LIMIT => Some(Some(text)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keeps_either_side_and_preserves_exact_text() {
        let mut edits = AcpEdits::default();
        assert_eq!(
            edits.record(
                Some("call"),
                &json!({"type":"diff","path":" 甲.typ","oldText":null,"newText":"API_KEY=secret\r\n"}),
            ),
            Some(FileEditRecord {
                path: " 甲.typ".into(),
                old_text: None,
                new_text: Some("API_KEY=secret\r\n".into()),
                unified_diff: None,
                created: true,
            })
        );
        assert_eq!(
            edits.record(
                Some("call"),
                &json!({"type":"diff","path":" 甲.typ","oldText":""}),
            ),
            Some(FileEditRecord {
                path: " 甲.typ".into(),
                old_text: Some(String::new()),
                new_text: None,
                unified_diff: None,
                created: false,
            })
        );
    }

    #[test]
    fn rejects_malformed_blocks() {
        let mut edits = AcpEdits::default();
        for block in [
            json!({"type":"diff","newText":"new"}),
            json!({"type":"diff","path":"","newText":"new"}),
            json!({"type":"diff","path":42,"newText":"new"}),
            json!({"type":"diff","path":"doc.typ"}),
            json!({"type":"diff","path":"doc.typ","oldText":null,"newText":null}),
            json!({"type":"diff","path":"doc.typ","oldText":false,"newText":"new"}),
            json!({"type":"diff","path":"doc.typ","oldText":"old","newText":[]}),
            json!({"type":"content","path":"doc.typ","newText":"new"}),
        ] {
            assert_eq!(edits.record(Some("call"), &block), None, "{block}");
        }
    }

    #[test]
    fn accepts_exact_byte_limit_and_rejects_one_byte_over_in_each_field() {
        let mut edits = AcpEdits::default();
        let exact = "é".repeat(FIELD_LIMIT / 2);
        for field in ["path", "oldText", "newText"] {
            let mut block = json!({"type":"diff","path":"doc.typ","newText":"new"});
            block[field] = json!(exact);
            assert!(edits.record(Some("call"), &block).is_some(), "{field}");
            block[field] = Value::String(exact.clone() + "a");
            assert!(edits.record(Some("call"), &block).is_none(), "{field}");
        }
    }

    #[test]
    fn deduplicates_latest_pair_per_call_and_path_until_clear() {
        let mut edits = AcpEdits::default();
        let mut block = json!({"type":"diff","path":"doc.typ","newText":"first"});
        assert!(edits.record(Some("first"), &block).is_some());
        assert!(edits.record(Some("first"), &block).is_none());
        assert!(edits.record(Some("second"), &block).is_some());
        block["path"] = json!("other.typ");
        assert!(edits.record(Some("first"), &block).is_some());
        block["path"] = json!("doc.typ");
        assert!(edits.record(Some("first"), &block).is_none());
        block["oldText"] = json!("");
        assert!(edits.record(Some("first"), &block).is_some());
        block["oldText"] = Value::Null;
        assert!(edits.record(Some("first"), &block).is_some());
        assert!(edits.record(Some("first"), &block).is_none());
        assert!(edits.record(None, &block).is_some());
        edits.clear();
        assert!(edits.record(Some("first"), &block).is_some());
    }

    #[test]
    fn evicts_oldest_distinct_pair_at_capacity_without_suppressing_new_edits() {
        let mut edits = AcpEdits::default();
        let block = |index: usize| json!({"type":"diff","path":index.to_string(),"newText":"new"});
        for index in 0..EDIT_CAPACITY {
            assert!(edits.record(Some("call"), &block(index)).is_some());
        }
        assert!(edits.record(Some("call"), &block(0)).is_none());
        assert!(edits.record(Some("call"), &block(EDIT_CAPACITY)).is_some());
        assert!(edits.record(Some("call"), &block(1)).is_none());
        assert!(edits.record(Some("call"), &block(0)).is_some());
        assert_eq!(edits.latest.len(), EDIT_CAPACITY);
        assert_eq!(edits.order.len(), EDIT_CAPACITY);
    }
}
