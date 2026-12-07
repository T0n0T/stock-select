use std::borrow::Cow;
use std::collections::BTreeMap;

use serde_json::Value;

use crate::factors::series::round4;
use crate::factors::types::FactorValue;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FactorCollisionPolicy {
    Reject,
    Replace,
    KeepExisting,
}

pub(crate) fn family_collision_policy(
    previous: &str,
    next: &str,
    key: &str,
) -> FactorCollisionPolicy {
    use FactorCollisionPolicy::{KeepExisting, Reject, Replace};

    match (previous, next, key) {
        // SCM/PBM 沿用训练所用的 MA25 和 ZX 兜底值与短历史口径。
        (
            "zx_pullback",
            "ma25_semantic",
            "close_to_zxdkx_pct" | "ma25_to_zxdkx_pct" | "zxdkx_slope_5d_pct" | "zxdkx_up_1d_flag",
        )
        | ("ma_support", "ma25_semantic", "near_ma25_support_flag" | "ma_aligned_flag")
        | (
            "price_position",
            "ma25_semantic",
            "breakout_distance_120d_pct" | "range_floor_distance_120d_pct" | "price_up_1d_flag",
        )
        | ("range_compression", "ma25_semantic", "range_compression_40d")
        | ("abnormal_volume", "ma25_semantic", "abnormal_volume_to_ma20_ratio")
        | ("volume_turnover", "ma25_semantic", "volume_up_1d_flag") => Replace,
        // 当日 stk_factor_pro 快照决定输出，包括快照缺失时的 Missing。
        ("db_extras", "stk_factor_pro", key)
            if crate::factors::stk_factor_pro::output_columns()
                .iter()
                .any(|column| column == key) =>
        {
            Replace
        }
        // 兼容已有 prepared 行中与本地计算同名的公开数据库值。
        ("db_extras", "db_extras", "close_to_rolling_ma144_pct" | "close_to_rolling_ma220_pct") => {
            Replace
        }
        (previous, "db_extras", key) if previous != "db_extras" && !key.starts_with('_') => Replace,
        // 公开数据库值和 MA25 已生成的 MACD 状态优先于兼容别名。
        ("db_extras", "schema_alias", key)
            if key == "structure_zxdkx"
                || crate::factors::family::DB_NATIVE_FACTOR_ALIASES
                    .iter()
                    .any(|(target, _)| *target == key) =>
        {
            KeepExisting
        }
        (
            "ma25_semantic",
            "schema_alias",
            "macd_state_daily_phase_type"
            | "macd_state_daily_wave_index"
            | "macd_state_daily_wave_stage"
            | "macd_state_weekly_phase_type"
            | "macd_state_weekly_wave_index"
            | "macd_state_weekly_wave_stage"
            | "macd_state_weekly_daily_combo_type",
        ) => KeepExisting,
        _ => Reject,
    }
}

const STANDALONE: &str = "standalone";

#[derive(Debug, Clone)]
struct WrittenFactor {
    value: FactorValue,
    family: &'static str,
}

/// 单行因子写入，严格模式按 Family 检查重名。
#[derive(Debug, Clone)]
pub struct FactorWriter {
    values: BTreeMap<Cow<'static, str>, WrittenFactor>,
    diagnostics: BTreeMap<String, Value>,
    strict_unique: bool,
    family: &'static str,
}

impl Default for FactorWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl FactorWriter {
    /// 开发和测试构建默认开启严格模式，release 默认按写入顺序覆盖。
    pub fn new() -> Self {
        Self::with_strict_unique(cfg!(any(debug_assertions, test)))
    }

    /// 严格模式下普通重名和未批准的覆盖会触发 panic。非严格模式按写入顺序覆盖，别名保留已有键。
    pub fn with_strict_unique(strict_unique: bool) -> Self {
        Self {
            values: BTreeMap::new(),
            diagnostics: BTreeMap::new(),
            strict_unique,
            family: STANDALONE,
        }
    }

    pub(crate) fn with_family(&mut self, family: &'static str, write: impl FnOnce(&mut Self)) {
        let previous = std::mem::replace(&mut self.family, family);
        write(self);
        self.family = previous;
    }

    pub fn insert(&mut self, key: impl Into<Cow<'static, str>>, value: FactorValue) {
        self.write(key.into(), FactorCollisionPolicy::Reject, |_| value);
    }

    /// 严格模式下的重名覆盖需匹配先前 Family、当前 Family 和键的批准规则。
    pub fn insert_overwrite(&mut self, key: impl Into<Cow<'static, str>>, value: FactorValue) {
        self.write(key.into(), FactorCollisionPolicy::Replace, |_| value);
    }

    fn write(
        &mut self,
        key: Cow<'static, str>,
        policy: FactorCollisionPolicy,
        value: impl FnOnce(&Self) -> FactorValue,
    ) {
        use FactorCollisionPolicy::{KeepExisting, Reject};

        if (self.strict_unique || policy == KeepExisting)
            && let Some(previous) = self.values.get(key.as_ref())
        {
            if self.strict_unique {
                let approved = match policy {
                    Reject => false,
                    KeepExisting if self.family == STANDALONE => true,
                    _ => family_collision_policy(previous.family, self.family, &key) == policy,
                };
                assert!(
                    approved,
                    "duplicate factor key written to FactorWriter: {key} ({} -> {})",
                    previous.family, self.family
                );
            }
            if policy == KeepExisting {
                return;
            }
        }

        let value = value(self);
        self.values.insert(
            key,
            WrittenFactor {
                value,
                family: self.family,
            },
        );
    }

    pub fn number(&mut self, key: impl Into<Cow<'static, str>>, value: Option<f64>) {
        self.insert(key, Self::numeric_value(value));
    }

    pub(crate) fn number_if_absent(
        &mut self,
        key: impl Into<Cow<'static, str>>,
        value: Option<f64>,
    ) {
        self.write(key.into(), FactorCollisionPolicy::KeepExisting, |_| {
            Self::numeric_value(value)
        });
    }

    fn numeric_value(value: Option<f64>) -> FactorValue {
        value
            .filter(|v| v.is_finite())
            .map(round4)
            .map_or(FactorValue::Missing, FactorValue::Number)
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

    /// 目标键已存在时保留原值，缺失的源值写为 Missing。
    pub fn alias(&mut self, target: impl Into<Cow<'static, str>>, source: &str) {
        self.write(
            target.into(),
            FactorCollisionPolicy::KeepExisting,
            |writer| writer.get(source).cloned().unwrap_or(FactorValue::Missing),
        );
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.values.contains_key(key)
    }

    pub fn get(&self, key: &str) -> Option<&FactorValue> {
        self.values.get(key).map(|factor| &factor.value)
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn remove(&mut self, key: &str) -> Option<FactorValue> {
        self.values.remove(key).map(|factor| factor.value)
    }

    pub fn diagnostic(&mut self, key: impl Into<String>, value: Value) {
        self.diagnostics.insert(key.into(), value);
    }

    pub fn into_parts(self) -> (BTreeMap<String, FactorValue>, BTreeMap<String, Value>) {
        let factors = self
            .values
            .into_iter()
            .map(|(key, factor)| (key.into_owned(), factor.value))
            .collect();
        (factors, self.diagnostics)
    }

    pub fn into_factor_list(self) -> Vec<(String, FactorValue)> {
        self.values
            .into_iter()
            .map(|(key, factor)| (key.into_owned(), factor.value))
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
    #[should_panic(expected = "duplicate factor key written to FactorWriter: close_to_ma25_pct")]
    fn writer_rejects_unapproved_overwrite_when_strict() {
        let mut writer = FactorWriter::new();
        writer.number("close_to_ma25_pct", Some(1.0));
        writer.extend_overwrite([("close_to_ma25_pct".to_string(), FactorValue::Number(2.0))]);
    }

    #[test]
    fn writer_allows_duplicate_keys_in_non_strict_mode() {
        let mut lenient = FactorWriter::with_strict_unique(false);
        lenient.number("close_to_ma25_pct", Some(1.0));
        lenient.number("close_to_ma25_pct", Some(2.0));
        assert_eq!(
            lenient.get("close_to_ma25_pct"),
            Some(&FactorValue::Number(2.0))
        );
    }
}
