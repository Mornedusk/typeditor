use std::{collections::HashMap, fmt, sync::LazyLock};

use serde::Deserializer;
use serde::de::{Error, MapAccess, Visitor};

use crate::contracts::{CatalogError, I18nBundle, Locale, TextKey};

// Use the contract's validator for both shipped and user-supplied text.
// Parsing the English catalog once keeps switching languages an Arc clone.
static ENGLISH: LazyLock<I18nBundle> = LazyLock::new(|| {
    I18nBundle::with_overrides(Locale::EnUs, "{}").expect("invalid embedded English catalog")
});

impl I18nBundle {
    /// Custom locales start with the contract's zh-CN fallback.
    pub fn builtin(locale: Locale) -> Self {
        match locale {
            Locale::ZhCn => Self::default(),
            Locale::EnUs => ENGLISH.clone(),
            Locale::Custom(_) => Self::from_json(locale, "{}").expect("empty catalog is valid"),
        }
    }

    /// Load a flat JSON object keyed by TextKey variant names. An English
    /// override inherits English, all other locales inherit Simplified Chinese.
    /// Unknown keys, duplicate keys and invalid placeholder sets reject the file.
    pub fn with_overrides(locale: Locale, json: &str) -> Result<Self, CatalogError> {
        let mut parser = serde_json::Deserializer::from_str(json);
        let mut entries = parser.deserialize_map(Translations)?;
        parser.end()?;
        if locale == Locale::EnUs {
            for &key in TextKey::ALL {
                entries.entry(key).or_insert_with(|| key.en_us().to_owned());
            }
        }
        Self::from_json(locale, &serde_json::to_string(&entries)?)
    }

    /// Swap a complete validated snapshot. On failure the current UI remains
    /// unchanged. Notify views after success so they pick up the new strings.
    pub fn switch(&mut self, locale: Locale, json: Option<&str>) -> Result<(), CatalogError> {
        *self = match json {
            Some(json) => Self::with_overrides(locale, json)?,
            None => Self::builtin(locale),
        };
        Ok(())
    }
}

// A plain HashMap deserializer silently drops all but the last duplicate.
struct Translations;

impl<'de> Visitor<'de> for Translations {
    type Value = HashMap<TextKey, String>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON object mapping TextKey names to strings")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut entries = HashMap::new();
        while let Some((key, value)) = map.next_entry()? {
            if entries.insert(key, value).is_some() {
                return Err(A::Error::custom(format!(
                    "duplicate translation for {key:?}"
                )));
            }
        }
        Ok(entries)
    }
}
