//! Translate wire data against the exact open snapshots. Session mutations
//! cancel outstanding requests before replacing any document.
use super::*;
use session::Document;
use std::collections::HashMap;

mod workspace;
pub(super) use workspace::{actions, locations, rename};

pub(super) struct Reply<'a> {
    pub value: Value,
    pub text: &'a Rope,
    pub encoding: Encoding,
    pub docs: &'a HashMap<PathBuf, Document>,
    pub config: &'a LspConfig,
    pub inferred: Vec<LspInlayHint>,
}

fn string(v: &Value) -> Option<String> {
    v.as_str().map(str::to_owned)
}
fn required(v: &Value) -> Result<String> {
    string(v).ok_or_else(|| protocol("Missing LSP string"))
}
fn list(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}
fn flag(v: &Value) -> bool {
    v.as_bool() == Some(true)
}

pub(super) fn markdown(v: &Value) -> Option<String> {
    if v.is_array() {
        return Some(
            list(v)
                .filter_map(markdown)
                .collect::<Vec<_>>()
                .join("\n\n"),
        );
    }
    if let Some(lang) = v["language"].as_str() {
        return Some(format!("```{lang}\n{}\n```", v["value"].as_str()?));
    }
    string(v).or_else(|| string(&v["value"]))
}
pub(super) fn signature_block(markdown: &str) -> Option<&str> {
    let (_, block) = markdown.split_once("```")?;
    let (_, body) = block.split_once('\n')?;
    Some(body.split_once("```")?.0.trim())
}

pub(super) fn hover(r: Reply<'_>) -> Result<Option<LspHover>> {
    let Some(markdown) = markdown(&r.value["contents"]) else {
        return Ok(None);
    };
    Ok(Some(LspHover {
        signature: signature_block(&markdown).map(str::to_owned),
        markdown,
        range_utf8: r
            .value
            .get("range")
            .filter(|v| !v.is_null())
            .map(|v| r.encoding.range(r.text, v))
            .transpose()?,
    }))
}

fn edit(enc: Encoding, text: &Rope, v: &Value) -> Result<LspTextEdit> {
    Ok(LspTextEdit {
        range_utf8: enc.range(text, &v["range"])?,
        new_text: required(&v["newText"])?,
    })
}
pub(super) fn completion(r: Reply<'_>) -> Result<Vec<LspCompletionItem>> {
    list(r.value.get("items").unwrap_or(&r.value))
        .map(|v| {
            let label = required(&v["label"])?;
            let (text_edit, insert_range_utf8) = match &v["textEdit"] {
                Value::Null => (None, None),
                e if e.get("range").is_some() => (Some(edit(r.encoding, r.text, e)?), None),
                e => {
                    let insert = r.encoding.range(r.text, &e["insert"])?;
                    let replace = r.encoding.range(r.text, &e["replace"])?;
                    if insert.start != replace.start
                        || insert.end > replace.end
                        || e["replace"]["start"]["line"] != e["replace"]["end"]["line"]
                    {
                        return Err(LspError::InvalidRange);
                    }
                    (
                        Some(LspTextEdit {
                            range_utf8: replace,
                            new_text: required(&e["newText"])?,
                        }),
                        Some(insert),
                    )
                }
            };
            let insert_text = text_edit
                .as_ref()
                .map(|e| e.new_text.clone())
                .or_else(|| string(&v["insertText"]))
                .unwrap_or_else(|| label.clone());
            Ok(LspCompletionItem {
                label,
                kind: index(&v["kind"]).and_then(|n| n.try_into().ok()),
                detail: string(&v["detail"]),
                documentation_markdown: markdown(&v["documentation"]),
                filter_text: string(&v["filterText"]),
                sort_text: string(&v["sortText"]),
                insert_text,
                is_snippet: v["insertTextFormat"] == 2,
                text_edit,
                insert_range_utf8,
                additional_text_edits: list(&v["additionalTextEdits"])
                    .map(|v| edit(r.encoding, r.text, v))
                    .collect::<Result<_>>()?,
                commit_characters: list(&v["commitCharacters"]).filter_map(string).collect(),
            })
        })
        .collect()
}

fn parameter(label: &str, v: &Value) -> Result<String> {
    if let Some(s) = string(v) {
        return Ok(s);
    }
    // ParameterInformation label offsets are UTF-16 even in UTF-8 sessions.
    let units = label.encode_utf16().collect::<Vec<_>>();
    let a = index(&v[0]).ok_or(LspError::InvalidRange)?;
    let b = index(&v[1]).ok_or(LspError::InvalidRange)?;
    String::from_utf16(units.get(a..b).ok_or(LspError::InvalidRange)?).map_err(protocol)
}

pub(super) fn signature(r: Reply<'_>) -> Result<Option<LspSignatureHelp>> {
    let v = &r.value;
    if v.is_null() {
        return Ok(None);
    }
    let signatures = list(&v["signatures"])
        .map(|s| {
            let label = required(&s["label"])?;
            let parameters = list(&s["parameters"])
                .map(|p| parameter(&label, &p["label"]))
                .collect::<Result<_>>()?;
            Ok(LspSignatureInfo {
                label,
                parameters,
                documentation_markdown: markdown(&s["documentation"]),
                active_parameter: index(&s["activeParameter"]),
            })
        })
        .collect::<Result<_>>()?;
    Ok(Some(LspSignatureHelp {
        signatures,
        active_signature: index(&v["activeSignature"]),
        active_parameter: index(&v["activeParameter"]),
    }))
}

pub(super) fn hints(r: Reply<'_>) -> Result<Vec<LspInlayHint>> {
    let mut hints = vec![];
    for v in list(&r.value) {
        let kind = match index(&v["kind"]) {
            Some(1) if !r.config.inlay_type_hints => continue,
            Some(2) if !r.config.inlay_parameter_hints => continue,
            Some(1) => LspInlayKind::Type,
            Some(2) => LspInlayKind::Parameter,
            _ => LspInlayKind::Other,
        };
        let label = string(&v["label"]).unwrap_or_else(|| {
            list(&v["label"])
                .filter_map(|part| part["value"].as_str())
                .collect()
        });
        hints.push(LspInlayHint {
            byte_offset: r.encoding.offset(r.text, &v["position"])?,
            label,
            kind,
            padding_left: flag(&v["paddingLeft"]),
            padding_right: flag(&v["paddingRight"]),
            tooltip: markdown(&v["tooltip"]),
        });
    }
    hints.extend(r.inferred);
    hints.sort_by_key(|h| h.byte_offset);
    hints.dedup_by_key(|h| (h.byte_offset, h.kind));
    Ok(hints)
}

pub(super) fn prepare(r: Reply<'_>) -> Result<Option<Range<usize>>> {
    if r.value.is_null() || flag(&r.value["defaultBehavior"]) {
        return Ok(None);
    }
    r.encoding
        .range(r.text, r.value.get("range").unwrap_or(&r.value))
        .map(Some)
}

#[cfg(test)]
mod tests;
