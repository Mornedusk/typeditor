use super::*;
use crate::paths::key;
use ropey::LineType::LF_CR;
use std::collections::BTreeMap;

struct Sources<'a> {
    open: &'a HashMap<PathBuf, Document>,
    disk: HashMap<PathBuf, Rope>,
}

impl<'a> Sources<'a> {
    fn new(r: &Reply<'a>) -> Self {
        Self {
            open: r.docs,
            disk: HashMap::new(),
        }
    }
    fn get(&mut self, path: &Path) -> Result<&Rope> {
        let k = key(path);
        if let Some(doc) = self.open.get(&k) {
            return Ok(&doc.text);
        }
        match self.disk.entry(k) {
            std::collections::hash_map::Entry::Occupied(e) => Ok(e.into_mut()),
            std::collections::hash_map::Entry::Vacant(e) => {
                let text = std::fs::read_to_string(path).map_err(protocol)?;
                Ok(e.insert(Rope::from(text.as_str())))
            }
        }
    }
}

pub(in crate::lsp) fn locations(r: Reply<'_>) -> Result<Vec<LspLocation>> {
    let mut sources = Sources::new(&r);
    let values = match &r.value {
        Value::Array(a) => a.as_slice(),
        Value::Null => &[],
        v => std::slice::from_ref(v),
    };
    values
        .iter()
        .map(|v| {
            let path = uri::path(
                v["uri"]
                    .as_str()
                    .or_else(|| v["targetUri"].as_str())
                    .ok_or_else(|| protocol("Missing location URI"))?,
            )?;
            let text = sources.get(&path)?;
            let range_utf8 = r
                .encoding
                .range(text, v.get("range").unwrap_or(&v["targetSelectionRange"]))?;
            let line = text.byte_to_line_idx(range_utf8.start, LF_CR);
            let start = text.line_to_byte_idx(line, LF_CR);
            let end = text.line_to_byte_idx(line + 1, LF_CR);
            let col_1based =
                text.byte_to_char_idx(range_utf8.start) - text.byte_to_char_idx(start) + 1;
            let preview_line = Some(
                text.slice(start..end)
                    .chars()
                    .take(256)
                    .collect::<String>()
                    .trim_end()
                    .into(),
            );
            Ok(LspLocation {
                path,
                range_utf8,
                line_1based: line + 1,
                col_1based,
                preview_line,
            })
        })
        .collect()
}

fn workspace(r: &Reply<'_>, v: &Value) -> Result<LspWorkspaceEdit> {
    let mut sources = Sources::new(r);
    let mut changes = BTreeMap::new();
    let mut add = |name: &str, version: Option<i64>, edits: &Value| -> Result<()> {
        let path = uri::path(name)?;
        let k = key(&path);
        if let Some(version) = version
            && r.docs.get(&k).is_none_or(|d| d.version != version)
        {
            return Err(LspError::Cancelled);
        }
        let text = sources.get(&path)?;
        let change = changes.entry(k).or_insert_with(|| LspFileTextEdit {
            path,
            version,
            edits: vec![],
        });
        for item in edits
            .as_array()
            .ok_or_else(|| protocol("Expected text edits"))?
        {
            change.edits.push(edit(r.encoding, text, item)?);
        }
        Ok(())
    };
    if let Some(files) = v["changes"].as_object() {
        for (name, edits) in files {
            add(name, None, edits)?;
        }
    }
    for doc in list(&v["documentChanges"]) {
        let target = &doc["textDocument"];
        let name = target["uri"]
            .as_str()
            .ok_or_else(|| protocol("Resource operations are not text edits"))?;
        add(name, target["version"].as_i64(), &doc["edits"])?;
    }
    for file in changes.values_mut() {
        file.edits
            .sort_by_key(|e| (e.range_utf8.start, e.range_utf8.end));
        if file
            .edits
            .windows(2)
            .any(|pair| pair[0].range_utf8.end > pair[1].range_utf8.start)
        {
            return Err(protocol("Overlapping workspace edits"));
        }
    }
    Ok(LspWorkspaceEdit {
        changes: changes.into_values().collect(),
    })
}

pub(in crate::lsp) fn rename(r: Reply<'_>) -> Result<LspWorkspaceEdit> {
    workspace(&r, &r.value)
}

pub(in crate::lsp) fn actions(r: Reply<'_>) -> Result<Vec<LspCodeAction>> {
    list(&r.value)
        .map(|v| {
            Ok(LspCodeAction {
                title: required(&v["title"])?,
                kind: string(&v["kind"]),
                is_preferred: flag(&v["isPreferred"]),
                edit: v
                    .get("edit")
                    .filter(|v| !v.is_null())
                    .map(|e| workspace(&r, e))
                    .transpose()?,
            })
        })
        .collect()
}
