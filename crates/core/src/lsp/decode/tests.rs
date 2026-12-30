use super::*;
use crate::paths::key;

fn reply<'a>(
    value: Value,
    text: &'a Rope,
    docs: &'a HashMap<PathBuf, Document>,
    config: &'a LspConfig,
) -> Reply<'a> {
    Reply {
        value,
        text,
        docs,
        config,
        encoding: Encoding::Utf16,
        inferred: vec![],
    }
}
fn replacement(start: usize, end: usize) -> Value {
    json!({"range":{"start":{"line":0,"character":start},"end":{"line":0,"character":end}},"newText":"x"})
}

#[test]
fn workspace_edits_are_atomic_sorted_and_version_checked() {
    let config = LspConfig::default();
    let path = std::env::temp_dir().join("never-written.typ");
    let text = Rope::from("中🙂abc");
    let docs = HashMap::from([(
        key(&path),
        Document {
            path: path.clone(),
            text: text.clone(),
            version: 4,
        },
    )]);
    let rename_with = |version: i64, edits: Vec<Value>| {
        rename(reply(
            json!({"documentChanges":[{"textDocument":{"uri":uri(&path).unwrap(),"version":version},"edits":edits}]}),
            &text,
            &docs,
            &config,
        ))
    };
    let workspace = rename_with(4, vec![replacement(3, 6), replacement(0, 1)]).unwrap();
    let edits = &workspace.changes[0].edits;
    assert_eq!(edits[0].range_utf8, 0..3);
    assert_eq!(edits[1].range_utf8, 7..10);
    assert_eq!(
        rename_with(3, vec![replacement(0, 1)]),
        Err(LspError::Cancelled)
    );
    assert!(rename_with(4, vec![replacement(1, 4), replacement(3, 5)]).is_err());
    assert!(rename_with(4, vec![replacement(0, 2)]).is_err());
}

#[test]
fn snippets_markup_and_label_offsets() {
    let config = LspConfig::default();
    let text = Rope::from("🙂te");
    let docs = HashMap::new();
    let items=completion(reply(json!({"items":[{
        "label":"text","documentation":{"kind":"markdown","value":"**text**"},
        "insertTextFormat":2,"textEdit":{"newText":"text($0)","range":replacement(2,4)["range"]},
        "additionalTextEdits":[replacement(0,0)],"commitCharacters":["("]
    }]}),&text,&docs,&config)).unwrap();
    let item = &items[0];
    assert!(item.is_snippet);
    assert!(item.insert_range_utf8.is_none());
    assert_eq!(item.insert_text, "text($0)");
    assert_eq!(item.text_edit.as_ref().unwrap().range_utf8, 4..6);
    assert_eq!(item.additional_text_edits[0].range_utf8, 0..0);
    assert_eq!(item.documentation_markdown.as_deref(), Some("**text**"));
    assert_eq!(parameter("🙂(变量)", &json!([3, 5])).unwrap(), "变量");
    assert!(parameter("🙂(变量)", &json!([1, 2])).is_err());
}

#[test]
fn completion_preserves_only_valid_single_line_insert_replace_pairs() {
    let text = Rope::from("teXY\n🙂");
    let decode = |insert: Value, replace: Value| {
        completion(reply(
            json!([{"label":"text","textEdit":{
                "newText":"text","insert":insert,"replace":replace
            }}]),
            &text,
            &HashMap::new(),
            &LspConfig::default(),
        ))
    };
    let range = |a, b| replacement(a, b)["range"].clone();
    let items = decode(range(0, 2), range(0, 4)).expect("valid pair");
    let item = &items[0];
    assert_eq!(item.insert_range_utf8, Some(0..2));
    assert_eq!(
        item.text_edit,
        Some(LspTextEdit {
            range_utf8: 0..4,
            new_text: "text".into()
        })
    );
    let mut multiline = range(0, 4);
    multiline["end"] = json!({"line":1,"character":2});
    for pair in [
        (range(1, 2), range(0, 4)),
        (range(0, 4), range(0, 2)),
        (range(0, 2), multiline),
        (Value::Null, range(0, 4)),
        (range(0, 2), range(0, 6)),
    ] {
        assert!(decode(pair.0, pair.1).is_err());
    }
}
