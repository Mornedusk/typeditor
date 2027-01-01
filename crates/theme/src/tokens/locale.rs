use crate::contracts::{CatalogError, I18nBundle, Locale};

impl I18nBundle {
    /// Load translation overrides using the validation and fallback rules of
    /// [`Self::from_json`].
    pub fn with_overrides(locale: Locale, json: &str) -> Result<Self, CatalogError> {
        Self::from_json(locale, json)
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
