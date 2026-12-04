use std::borrow::Cow;
use std::collections::BTreeMap;

use serde_json::Value;

use crate::factors::series::round4;
use crate::factors::types::FactorValue;

/// Single-row factor writer with duplicate-key protection and $O(\log N)$ alias lookup.
#[derive(Debug, Clone)]
pub struct FactorWriter {
    values: BTreeMap<Cow<'static, str>, FactorValue>,
    diagnostics: BTreeMap<String, Value>,
    strict_unique: bool,
}

impl Default for FactorWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl FactorWriter {
    pub fn new() -> Self {
        Self {
            values: BTreeMap::new(),
            diagnostics: BTreeMap::new(),
            strict_unique: cfg!(any(debug_assertions, test)),
        }
    }

    pub fn with_strict_unique(strict_unique: bool) -> Self {
        Self {
            values: BTreeMap::new(),
            diagnostics: BTreeMap::new(),
            strict_unique,
        }
    }

    pub fn insert(&mut self, key: impl Into<Cow<'static, str>>, value: FactorValue) {
        let key = key.into();
        if self.strict_unique && self.values.contains_key(key.as_ref()) {
            panic!("duplicate factor key written to FactorWriter: {}", key);
        }
        self.values.insert(key, value);
    }

    pub fn insert_overwrite(&mut self, key: impl Into<Cow<'static, str>>, value: FactorValue) {
        self.values.insert(key.into(), value);
    }

    pub fn number(&mut self, key: impl Into<Cow<'static, str>>, value: Option<f64>) {
        let factor_value = value
            .filter(|v| v.is_finite())
            .map(round4)
            .map_or(FactorValue::Missing, FactorValue::Number);
        self.insert(key, factor_value);
    }

    pub fn category(&mut self, key: impl Into<Cow<'static, str>>, value: impl Into<String>) {
        self.insert(key, FactorValue::Category(value.into()));
    }

    pub fn bool_val(&mut self, key: impl Into<Cow<'static, str>>, value: Option<bool>) {
        let factor_value = value.map_or(FactorValue::Missing, FactorValue::Bool);
        self.insert(key, factor_value);
    }

    pub fn extend_unique(&mut self, items: impl IntoIterator<Item = (String, FactorValue)>) {
        for (key, value) in items {
            self.insert(Cow::Owned(key), value);
        }
    }

    pub fn extend_overwrite(&mut self, items: impl IntoIterator<Item = (String, FactorValue)>) {
        for (key, value) in items {
            self.insert_overwrite(Cow::Owned(key), value);
        }
    }

    pub fn alias(&mut self, target: impl Into<Cow<'static, str>>, source: &str) {
        let target = target.into();
        if self.values.contains_key(target.as_ref()) {
            return;
        }
        let value = self
            .values
            .get(source)
            .cloned()
            .unwrap_or(FactorValue::Missing);
        self.values.insert(target, value);
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.values.contains_key(key)
    }

    pub fn get(&self, key: &str) -> Option<&FactorValue> {
        self.values.get(key)
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn remove(&mut self, key: &str) -> Option<FactorValue> {
        self.values.remove(key)
    }

    pub fn diagnostic(&mut self, key: impl Into<String>, value: Value) {
        self.diagnostics.insert(key.into(), value);
    }

    pub fn into_parts(self) -> (BTreeMap<String, FactorValue>, BTreeMap<String, Value>) {
        let factors = self
            .values
            .into_iter()
            .map(|(k, v)| (k.into_owned(), v))
            .collect();
        (factors, self.diagnostics)
    }

    pub fn into_factor_list(self) -> Vec<(String, FactorValue)> {
        self.values
            .into_iter()
            .map(|(k, v)| (k.into_owned(), v))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writer_records_values_and_resolves_aliases_in_btree() {
        let mut writer = FactorWriter::with_strict_unique(true);
        writer.number("close_to_ma25_pct", Some(1.23456));
        writer.category("signal", "PBM");
        writer.bool_val("near_ma25_support_flag", Some(true));
        writer.alias("structure_close_to_ma25_pct", "close_to_ma25_pct");
        writer.alias("missing_alias", "nonexistent_source");

        assert_eq!(
            writer.get("close_to_ma25_pct"),
            Some(&FactorValue::Number(1.2346))
        );
        assert_eq!(
            writer.get("structure_close_to_ma25_pct"),
            Some(&FactorValue::Number(1.2346))
        );
        assert_eq!(writer.get("missing_alias"), Some(&FactorValue::Missing));
        assert_eq!(
            writer.get("signal"),
            Some(&FactorValue::Category("PBM".to_string()))
        );
        assert_eq!(
            writer.get("near_ma25_support_flag"),
            Some(&FactorValue::Bool(true))
        );
    }

    #[test]
    #[should_panic(expected = "duplicate factor key written to FactorWriter: close_to_ma25_pct")]
    fn writer_panics_on_duplicate_key_when_strict() {
        let mut writer = FactorWriter::with_strict_unique(true);
        writer.number("close_to_ma25_pct", Some(1.0));
        writer.number("close_to_ma25_pct", Some(2.0));
    }

    #[test]
    fn writer_allows_explicit_overwrite_and_non_strict_mode() {
        let mut strict = FactorWriter::with_strict_unique(true);
        strict.number("close_to_ma25_pct", Some(1.0));
        strict.insert_overwrite("close_to_ma25_pct", FactorValue::Number(2.0));
        assert_eq!(
            strict.get("close_to_ma25_pct"),
            Some(&FactorValue::Number(2.0))
        );

        let mut lenient = FactorWriter::with_strict_unique(false);
        lenient.number("close_to_ma25_pct", Some(1.0));
        lenient.number("close_to_ma25_pct", Some(2.0));
        assert_eq!(
            lenient.get("close_to_ma25_pct"),
            Some(&FactorValue::Number(2.0))
        );
    }
}
