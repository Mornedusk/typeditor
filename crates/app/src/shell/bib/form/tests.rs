use super::*;
use std::prelude::v1::test;

const SOURCE: &str = concat!(
    "@string{venue = \"IC\"}\r\n",
    "@Special{first,\r\n",
    "  title    = {Original title},\r\n",
    "  booktitle= venue # { 2027},\r\n",
    "  keywords = {old; old},\r\n",
    "  Custom   = \"a  b\" # suffix,\r\n",
    "  abstract = {a  long\r\n    abstract}\r\n",
    "}\r\n",
    "@article{second, title = {Unrelated}}\r\n",
);

fn apply(source: &str, patch: TextPatch) -> String {
    let mut result = source.to_owned();
    result.replace_range(patch.range, &patch.replacement);
    result
}

#[test]
fn unchanged_edit_and_combined_edit_preserve_source_spelling_and_untouched_values() {
    let doc = parse_bibtex(SOURCE);
    let entry = &doc.entries[0];
    let venue = stored_venue(entry);
    assert_eq!(venue, Some("booktitle"));
    let baseline = Draft::from_entry(Some(entry), venue);
    assert_eq!(baseline.entry_type.as_ref(), "special");
    assert_eq!(baseline.fields[3].as_ref(), "venue 2027");
    assert_eq!(
        baseline.patch(&baseline, SOURCE, &doc, Some(0), venue),
        Ok(Change::Unchanged),
    );

    let mut draft = baseline.clone();
    draft.key = "新的键".into();
    draft.fields[0] = "New title".into();
    draft.fields[TAG_INDEX] = "alpha, beta; alpha".into();
    let Change::Patch(patch) = draft
        .patch(&baseline, SOURCE, &doc, Some(0), venue)
        .expect("combined edit")
    else {
        panic!("expected one patch for all changes");
    };
    assert_eq!(
        apply(SOURCE, patch),
        SOURCE
            .replace("{first,", "{新的键,")
            .replace("{Original title}", "{New title}")
            .replace("{old; old}", "{alpha, beta}"),
    );
}

#[test]
fn venue_uses_the_first_nonempty_field_then_falls_back_to_an_existing_field() {
    for (source, field, card_value, draft_value) in [
        (
            "@book{key,booktitle={Book},journal={{Journal}},publisher={Press}}",
            "journal",
            "Journal",
            "{Journal}",
        ),
        (
            "@article{key,journal={{ }},booktitle={{Proceedings}},publisher={Press}}",
            "booktitle",
            "Proceedings",
            "{Proceedings}",
        ),
        (
            "@book{key,journal={},booktitle={},publisher={{Press}}}",
            "publisher",
            "Press",
            "{Press}",
        ),
        (
            "@book{key,journal={},booktitle={},publisher={}}",
            "booktitle",
            "",
            "",
        ),
        ("@book{key,journal={},publisher={}}", "journal", "", ""),
        ("@book{key,publisher={}}", "publisher", "", ""),
    ] {
        let doc = parse_bibtex(source);
        let entry = &doc.entries[0];
        let venue = stored_venue(entry);
        assert_eq!(venue, Some(field), "{source}");
        assert_eq!(entry.venue(), card_value, "{source}");
        let baseline = Draft::from_entry(Some(entry), venue);
        assert_eq!(baseline.fields[3].as_ref(), draft_value, "{source}");
        assert_eq!(
            baseline.patch(&baseline, source, &doc, Some(0), venue),
            Ok(Change::Unchanged),
            "{source}",
        );
    }
}

#[test]
fn publisher_venue_edits_write_back_to_the_original_field() {
    let source = "@book{key, Publisher = {{Original {Press}}}, year={2025}}\r\n";
    let doc = parse_bibtex(source);
    let entry = &doc.entries[0];
    let venue = stored_venue(entry);
    assert_eq!(venue, Some("publisher"));
    let baseline = Draft::from_entry(Some(entry), venue);
    assert_eq!(baseline.fields[3].as_ref(), "{Original {Press}}");
    assert_eq!(
        baseline.patch(&baseline, source, &doc, Some(0), venue),
        Ok(Change::Unchanged),
    );

    for (slot, value, before, after) in [
        (2, "2026", "{2025}", "{2026}"),
        (
            3,
            "{Revised {Press}}",
            "{{Original {Press}}}",
            "{{Revised {Press}}}",
        ),
    ] {
        let mut draft = baseline.clone();
        draft.fields[slot] = value.into();
        let Change::Patch(patch) = draft
            .patch(&baseline, source, &doc, Some(0), venue)
            .expect("venue or year edit")
        else {
            panic!("expected an edit patch");
        };
        assert_eq!(apply(source, patch), source.replace(before, after));
    }
}

#[test]
fn tags_only_save_delegates_to_the_tag_path_even_when_clearing() {
    let doc = parse_bibtex(SOURCE);
    let entry = &doc.entries[0];
    let venue = stored_venue(entry);
    let baseline = Draft::from_entry(Some(entry), venue);
    for value in ["alpha; beta, alpha", ""] {
        let mut draft = baseline.clone();
        draft.fields[TAG_INDEX] = value.into();
        let Change::Tags { index, value } = draft
            .patch(&baseline, SOURCE, &doc, Some(0), venue)
            .expect("tag-only edit")
        else {
            panic!("expected the tags-only path");
        };
        assert_eq!(index, 0);
        let tags = split_tags(&value);
        let patch = patch_set_tags(SOURCE, &doc, index, &tags).expect("valid tags");
        let new_source = apply(SOURCE, patch);
        let new_doc = parse_bibtex(&new_source);
        assert_eq!(new_doc.entries[0].tags(), tags);
        assert!(new_source.contains("  Custom   = \"a  b\" # suffix,\r\n"));
        assert!(new_source.contains("  booktitle= venue # { 2027},\r\n"));
    }
}

#[test]
fn live_key_feedback_and_patch_validation_agree() {
    let doc = parse_bibtex(SOURCE);
    let entry = &doc.entries[0];
    let venue = stored_venue(entry);
    let baseline = Draft::from_entry(Some(entry), venue);
    assert_eq!(key_issue("first", &baseline, Some(0), &doc), None);
    for (key, issue, error) in [
        ("", K::BibInvalidKey, BibEditError::EmptyKey),
        ("two keys", K::BibInvalidKey, BibEditError::InvalidKey),
        (
            "second",
            K::BibDuplicateKey,
            BibEditError::DuplicateKey("second".into()),
        ),
    ] {
        assert_eq!(key_issue(key, &baseline, Some(0), &doc), Some(issue));
        let mut draft = baseline.clone();
        draft.key = key.into();
        assert_eq!(
            draft.patch(&baseline, SOURCE, &doc, Some(0), venue),
            Err(error)
        );
    }

    let mut draft = baseline.clone();
    draft.fields[0] = "Unclosed {".into();
    assert_eq!(
        draft.patch(&baseline, SOURCE, &doc, Some(0), venue),
        Err(BibEditError::InvalidValue),
    );
    let changed = format!("% replacement\r\n{SOURCE}");
    draft.fields[0] = "Valid".into();
    assert_eq!(
        draft.patch(&baseline, &changed, &doc, Some(0), venue),
        Err(BibEditError::StaleDocument),
    );
}

#[test]
fn new_entry_uses_its_selected_type_for_venue() {
    let doc = parse_bibtex(SOURCE);
    let baseline = Draft::from_entry(None, None);
    let mut draft = baseline.clone();
    draft.entry_type = "inproceedings".into();
    draft.key = "conference".into();
    draft.fields[3] = "Proceedings".into();
    let Change::Patch(patch) = draft
        .patch(&baseline, SOURCE, &doc, None, None)
        .expect("create entry")
    else {
        panic!("expected an insertion patch");
    };
    let new_source = apply(SOURCE, patch);
    assert!(new_source.starts_with(SOURCE));
    let doc = parse_bibtex(&new_source);
    let entry = doc.entries.last().expect("new entry");
    assert_eq!(entry.key, "conference");
    assert_eq!(entry.entry_type, "inproceedings");
    assert_eq!(entry.venue(), "Proceedings");
    assert!(entry.field("booktitle").is_some());
}

#[test]
fn adding_a_venue_while_changing_type_uses_the_new_type() {
    for (source, new_type, field) in [
        ("@article{example,}\n", "inproceedings", "booktitle"),
        ("@inproceedings{example,}\n", "article", "journal"),
    ] {
        let doc = parse_bibtex(source);
        let entry = &doc.entries[0];
        let venue = stored_venue(entry);
        assert_eq!(venue, None);
        let baseline = Draft::from_entry(Some(entry), venue);
        let mut draft = baseline.clone();
        draft.entry_type = new_type.into();
        draft.fields[3] = "Venue".into();
        let Change::Patch(patch) = draft
            .patch(&baseline, source, &doc, Some(0), venue)
            .expect("update entry type and add venue")
        else {
            panic!("expected a combined patch");
        };
        let doc = parse_bibtex(&apply(source, patch));
        let entry = &doc.entries[0];
        assert_eq!(entry.entry_type, new_type);
        assert_eq!(entry.fields.len(), 1);
        assert_eq!(entry.fields[0].name, field);
        assert_eq!(entry.venue(), "Venue");
    }
}

#[cfg(all(feature = "desktop", debug_assertions))]
#[test]
fn workbench_property_sheet_accepts_valid_input_and_cancels_presets() {
    use crate::shell::tests::{WORKFLOW, project_window};
    use typeditor_core::bib::BibSidecar;

    let _lane = WORKFLOW.lock();
    let (temp, app, mut visual, shell) = project_window("Hello");
    let source = "@article{first, title={{Mixed {Case}}}, author={Ada {Lovelace}}, journal={{JMLR}}, year={2025}}\n";
    let path = temp.0.join("refs.bib");
    std::fs::write(&path, source).unwrap();
    let (editor, manager) = visual.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.settings.bib_tag_presets = "review, draft".into();
            let project = s.session.project.as_ref().unwrap();
            let project::TabContent::Document(doc) = Opened::inspect(&project.vfs, &path).unwrap()
            else {
                panic!("bibliography must open in an editor tab");
            };
            let id = doc.id;
            s.add_tab(*doc, w, cx);
            s.activate(id, w, cx);
            let tab = s.active().unwrap();
            (tab.view.clone(), tab.bib_entries().unwrap().clone())
        })
    });
    visual.run_until_parked();

    let click = |v: &mut VisualTestContext, id: &'static str| {
        let bounds = v.debug_bounds(id).expect(id);
        v.simulate_click(bounds.center(), Default::default());
        v.run_until_parked();
    };
    click(&mut visual, "bib-pin");
    visual.update(|_, cx| assert!(manager.read(cx).pinned.contains("first")));
    click(&mut visual, "bib-edit");
    visual.update(|_, cx| {
        let view = manager.read(cx);
        assert_eq!(view.doc.entries[0].title(), "Mixed Case");
        let form = view.form.as_ref().unwrap();
        assert_eq!(form.fields[0].read(cx).value().as_ref(), "{Mixed {Case}}");
        assert_eq!(form.fields[1].read(cx).value().as_ref(), "Ada {Lovelace}");
        assert_eq!(form.fields[3].read(cx).value().as_ref(), "{JMLR}");
    });
    click(&mut visual, "bib-form-year");
    let select_all = if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    };
    visual.simulate_keystrokes(select_all);
    visual.simulate_input("2026");
    visual.run_until_parked();
    click(&mut visual, "bib-form-save");
    let source = source.replace("year={2025}", "year={2026}");
    visual.update(|_, cx| {
        assert!(manager.read(cx).form.is_none());
        assert_eq!(snapshot_text(&editor.read(cx).snapshot()), source);
    });
    click(&mut visual, "bib-add");
    visual.update(|w, cx| {
        let form = manager.read(cx).form.as_ref().unwrap();
        assert!(form.key.focus_handle(cx).is_focused(w));
    });
    let fields = visual.debug_bounds("bib-form-fields").unwrap();
    let footer = visual.debug_bounds("bib-form-footer").unwrap();
    let field_x = visual.debug_bounds("bib-form-key").unwrap().left();
    assert!(fields.bottom() <= footer.top());
    for selector in [
        "bib-form-type-frame",
        "bib-form-key",
        "bib-form-title",
        "bib-form-preset-0",
    ] {
        let bounds = visual.debug_bounds(selector).expect(selector);
        assert_eq!(bounds.size.height, px(26.));
        assert_eq!(bounds.left(), field_x);
        assert!(fields.top() <= bounds.top() && bounds.bottom() <= fields.bottom());
    }
    for selector in ["bib-form-save", "bib-form-cancel"] {
        let bounds = visual.debug_bounds(selector).expect(selector);
        assert_eq!(bounds.size.height, px(26.));
        assert!(footer.top() <= bounds.top() && bounds.bottom() <= footer.bottom());
    }
    click(&mut visual, "bib-form-preset-0");
    visual.update(|_, cx| {
        let form = manager.read(cx).form.as_ref().unwrap();
        assert_eq!(form.fields[TAG_INDEX].read(cx).value().as_ref(), "review");
    });
    click(&mut visual, "bib-form-cancel");
    visual.update(|_, cx| {
        assert!(manager.read(cx).form.is_none());
        assert_eq!(snapshot_text(&editor.read(cx).snapshot()), source);
    });

    click(&mut visual, "bib-add");
    visual.simulate_input("first");
    visual.run_until_parked();
    assert!(visual.debug_bounds("bib-form-key-issue").is_some());
    click(&mut visual, "bib-form-save");
    visual.update(|_, cx| {
        let form = manager.read(cx).form.as_ref().unwrap();
        assert_eq!(form.key_issue, Some(K::BibDuplicateKey));
        assert_eq!(snapshot_text(&editor.read(cx).snapshot()), source);
    });
    click(&mut visual, "bib-form-key");
    visual.simulate_keystrokes(select_all);
    visual.simulate_input("second");
    visual.run_until_parked();
    assert!(visual.debug_bounds("bib-form-key-issue").is_none());
    click(&mut visual, "bib-form-title");
    visual.simulate_input("Second title");
    visual.run_until_parked();
    click(&mut visual, "bib-form-save");
    visual.update(|_, cx| {
        let view = manager.read(cx);
        assert!(view.form.is_none());
        assert!(view.is_current(cx));
        assert_eq!(view.doc.entries.len(), 2);
        assert_eq!(view.doc.entries[1].key, "second");
        assert_eq!(view.doc.entries[1].title(), "Second title");
        let snapshot = editor.read(cx).snapshot();
        let text = snapshot_text(&snapshot);
        assert!(text.starts_with(&source));
        assert!(text.contains("@article{second,\n  title = {Second title}"));
    });
    let metadata =
        std::fs::read_to_string(temp.0.join(".typeditor").join("bib-meta.json")).unwrap();
    let sidecar: BibSidecar = serde_json::from_str(&metadata).unwrap();
    assert_eq!(
        sidecar.get(Path::new("refs.bib")).unwrap().pinned_keys,
        ["first"]
    );
    app.quit();
}
