//! Only the block-style Cordis patch subset used for model selection.
//! Never evaluate aliases, tags, expressions or file includes.
use super::super::{parse_effort, runner::effort};
use crate::{DiscoveredCatalog, DiscoveredModel, ThinkingEffort};
use serde_json::{Map, Value, json};
use std::{collections::HashMap, fs, path::Path};

struct Row<'a> {
    indent: usize,
    key: &'a str,
    value: &'a str,
}

// A list item and its first mapping key are separate nodes at different
// depths, so "- id: ..." and an indented id below "-" work identically.
fn rows(source: &str) -> Vec<Row<'_>> {
    let mut result = vec![];
    for line in source.trim_start_matches('\u{feff}').lines() {
        let mut text = line.trim_start_matches(' ');
        if text.is_empty() || text.starts_with('#') || text == "---" {
            continue;
        }
        if text == "-" || text.starts_with("- ") {
            result.push(Row {
                indent: line.len() - text.len(),
                key: "-",
                value: "",
            });
            text = text[1..].trim_start_matches(' ');
            if text.is_empty() {
                continue;
            }
        }
        let (key, value) = text.split_once(':').unwrap_or(("", ""));
        result.push(Row {
            indent: line.len() - text.len(),
            key: key.trim(),
            value: value.trim(),
        });
    }
    result
}

#[derive(Clone, Copy)]
struct Block<'a>(&'a [Row<'a>]);

impl<'a> Block<'a> {
    // Nested values are only decoded on an explicit field lookup.
    fn children(self) -> impl Iterator<Item = (&'a Row<'a>, Self)> {
        let mut rest = self.0;
        let indent = rest.first().map(|r| r.indent);
        std::iter::from_fn(move || {
            let (first, tail) = rest.split_first()?;
            if Some(first.indent) != indent {
                return None;
            }
            let n = tail
                .iter()
                .position(|r| r.indent <= first.indent)
                .unwrap_or(tail.len());
            let (nested, next) = tail.split_at(n);
            rest = next;
            Some((first, Self(nested)))
        })
    }
    fn items(self) -> impl Iterator<Item = Self> {
        self.children()
            .filter_map(|(r, b)| (r.key == "-").then_some(b))
    }
    fn block(self, key: &str) -> Self {
        self.children()
            .find_map(|(r, b)| {
                (r.key == key && (r.value.is_empty() || r.value.starts_with('#'))).then_some(b)
            })
            .unwrap_or(Self(&[]))
    }
    fn get(self, key: &str) -> Option<String> {
        scalar(self.children().find(|(r, _)| r.key == key)?.0.value)
    }
}

fn scalar(raw: &str) -> Option<String> {
    let value = if raw.starts_with('"') {
        serde_json::Deserializer::from_str(raw)
            .into_iter::<String>()
            .next()?
            .ok()?
    } else if let Some(rest) = raw.strip_prefix('\'') {
        let (quoted, tail) = rest.rsplit_once('\'')?;
        if !tail.trim().is_empty() && !tail.trim().starts_with('#') {
            return None;
        }
        quoted.replace("''", "'")
    } else {
        let s = raw.split_once(" #").map_or(raw, |(s, _)| s).trim();
        if s.eq_ignore_ascii_case("null")
            || s == "~"
            || s.starts_with(['#', '{', '[', '!', '*', '&', '|', '>'])
        {
            return None;
        }
        s.to_owned()
    };
    (!value.is_empty() && !value.contains('$') && !value.chars().any(char::is_control))
        .then_some(value)
}

struct Provider {
    key: String,
    headless: bool,
    fields: Map<String, Value>,
    models: Vec<DiscoveredModel>,
}

impl Provider {
    fn parse(key: String, block: Block<'_>, headless: bool) -> Self {
        let name = block.get("displayName").unwrap_or_else(|| key.clone());
        // Project only schema-approved fields. Never copy an arbitrary
        // provider map, request headers, embedded credentials or API keys.
        let mut fields = Map::new();
        fields.insert("displayName".into(), json!(name));
        if let Some(api) = block.get("api") {
            fields.insert("api".into(), json!(api));
        }
        if let Some(var) = block.get("apiKeyEnv")
            && var.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            fields.insert("apiKeyEnv".into(), json!(var));
        }
        if let Some(url) = block.get("baseURL")
            && (url.starts_with("https://") || url.starts_with("http://"))
            && !url.contains(['@', '?', '#'])
        {
            fields.insert("baseURL".into(), json!(url));
        }
        let mut models = vec![];
        let mut definitions = vec![];
        for item in block.block("models").items() {
            let Some(id) = item.get("id") else {
                continue;
            };
            let title = item.get("name").unwrap_or_else(|| id.clone());
            let mut config = json!({"id":id,"name":title});
            let mut supported_efforts = Vec::new();
            for (row, _) in item.block("reasoningEfforts").children() {
                if let Some(level) = parse_effort(row.key)
                    && let Some(mapping) = scalar(row.value)
                    && !supported_efforts.contains(&level)
                {
                    supported_efforts.push(level);
                    config["reasoningEfforts"][row.key] = json!(mapping);
                }
            }
            for field in ["contextWindow", "maxTokens"] {
                if let Some(n) = item.get(field).and_then(|s| s.parse::<u64>().ok()) {
                    config[field] = json!(n);
                }
            }
            definitions.push(config);
            models.push(DiscoveredModel {
                id: format!("{key}/{id}"),
                display_name: format!("{title} ({name})"),
                supported_efforts,
                default_effort: None,
                supports_fast_mode: false,
            });
        }
        fields.insert("models".into(), Value::Array(definitions));
        Self {
            key,
            headless,
            fields,
            models,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Desktop,
    Headless,
    ComposedDefault,
}

#[derive(Default)]
pub(super) struct Settings {
    pub(super) default: Option<(String, String)>,
    providers: Vec<Provider>,
}

impl Settings {
    pub(super) fn load(home: Option<&Path>) -> Self {
        let mut settings = Self::default();
        if let Some(home) = home {
            for (name, source) in [("desktop", Source::Desktop), ("headless", Source::Headless)] {
                let file = home.join("profiles").join(name).join("cordis.patch.yml");
                if file.symlink_metadata().is_ok_and(|m| m.is_file())
                    && let Ok(yaml) = fs::read_to_string(file)
                {
                    settings.merge(&yaml, source);
                }
            }
        }
        settings
    }

    pub(super) fn read_default(&mut self, source: &str) {
        self.merge(source, Source::ComposedDefault);
    }

    fn merge(&mut self, source: &str, profile: Source) {
        let rows = rows(source);
        for entry in Block(&rows).items() {
            let cfg = entry.block("config");
            match entry.get("id").as_deref() {
                Some("agent-default-model") => {
                    if let (Some(provider), Some(model)) = (cfg.get("provider"), cfg.get("model")) {
                        self.default = Some((provider, model));
                    }
                }
                Some("llm-pi-ai") if profile != Source::ComposedDefault => {
                    let headless = profile == Source::Headless;
                    for (row, body) in cfg.block("providers").children() {
                        let Some(key) = scalar(row.key) else {
                            continue;
                        };
                        self.providers.push(Provider::parse(key, body, headless));
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn catalog(self) -> DiscoveredCatalog {
        let mut catalog = DiscoveredCatalog::default();
        let mut indices = HashMap::new();
        if let Some((provider, model)) = self.default {
            let id = format!("{provider}/{model}");
            catalog.default_model = Some(id.clone());
            indices.insert(id.clone(), 0);
            catalog.models.push(DiscoveredModel {
                id,
                display_name: format!("{model} ({provider})"),
                supported_efforts: vec![],
                default_effort: None,
                supports_fast_mode: false,
            });
        }
        for model in self.providers.into_iter().flat_map(|p| p.models) {
            if let Some(index) = indices.get(&model.id) {
                catalog.models[*index] = model;
            } else {
                indices.insert(model.id.clone(), catalog.models.len());
                catalog.models.push(model);
            }
        }
        catalog
    }

    pub(super) fn overlay(&self, selection: &str, level: ThinkingEffort) -> Result<String, String> {
        let (provider, model) = selection.split_once('/').unwrap_or_else(|| {
            let key = self
                .providers
                .iter()
                .rev()
                .find(|p| {
                    p.models
                        .iter()
                        .any(|m| m.id.split_once('/').is_some_and(|(_, id)| id == selection))
                })
                .map(|p| p.key.as_str())
                .or_else(|| self.default.as_ref().map(|(p, _)| p.as_str()))
                .unwrap_or("deepseek-official");
            (key, selection)
        });
        if [provider, model]
            .iter()
            .any(|s| s.trim().is_empty() || s.chars().any(char::is_control) || s.contains('$'))
        {
            return Err("DSH 模型标识无效。".into());
        }
        let active = self.providers.iter().rev().find(|p| p.key == provider);
        let id = format!("{provider}/{model}");
        let selected = active.and_then(|p| p.models.iter().find(|m| m.id == id));
        let mut yaml = format!(
            "- id: agent-default-model\n  name: \"@deepseek-ai/dsh-agent-default-model\"\n  config:\n    provider: {}\n    model: {}\n",
            json!(provider),
            json!(model)
        );
        if selected.is_none_or(|m| m.supported_efforts.contains(&level)) {
            yaml.push_str(&format!("    reasoningEffort: {}\n", effort(level)));
        }
        if let Some(p) = active.filter(|p| !p.headless) {
            // JSON flow mappings are valid YAML. All user strings are quoted.
            yaml.push_str(&format!("- id: llm-pi-ai\n  name: \"@deepseek-ai/dsh-llm-pi-ai\"\n  config:\n    providers:\n      {}: {}\n",json!(provider),json!(p.fields)));
        }
        Ok(yaml)
    }
}
