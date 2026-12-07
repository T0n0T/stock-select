use std::collections::{BTreeMap, BTreeSet};

use super::{
    B2_TRAINING_MACD_NUMERIC_COLUMNS, FactorManifest, MA25_EXCLUDED_RAW_COLUMNS,
    MA25_KDJ_WEEKLY_MONTHLY_MACD_RAW_COLUMNS, MA25_VALUATION_MARKET_CAP_RSI_RAW_COLUMNS,
    MACD_STATE_CATEGORICAL_ALIASES, MARKET_STATE_COLUMNS, MethodFactorManifest,
    RAW_COMMON_CYQ_COLUMNS,
};
use crate::factors::family::{FactorDescriptor, FactorFamily, FactorKind, FactorScope};
use crate::factors::pipeline::REVIEW_ONLY_FACTOR_KEYS;
use crate::factors::profile::factor_profile_for_method;
use crate::factors::writer::{FactorCollisionPolicy, family_collision_policy};
use crate::model::Method;

const ROW_COLUMNS: &[(&str, FactorKind)] = &[
    ("close", FactorKind::Numeric),
    ("turnover_n", FactorKind::Numeric),
    ("listing_board", FactorKind::Category),
    ("signal", FactorKind::Category),
    ("env", FactorKind::Category),
];

// 公开 DB 字段中保留原始价格量纲、计算输入和盘中诊断的列。
const DB_INPUT_COLUMNS_OUTSIDE_TRAINING: &[&str] = &[
    "amount",
    "boll_lower_qfq",
    "boll_mid_qfq",
    "boll_upper_qfq",
    "chip_vwap",
    "intraday_price_live_qfq",
    "intraday_structure_source_previous_eod",
    "macd_daily_dea",
    "macd_daily_dif",
    "macd_daily_hist",
    "rolling_high_120_qfq",
    "rolling_high_20_qfq",
    "rolling_high_90_qfq",
    "rolling_low_120_qfq",
    "rolling_low_90_qfq",
    "rolling_ma144_qfq",
    "rolling_ma220_qfq",
    "rolling_ma25_qfq",
    "rolling_position_120d",
    "rolling_position_90d",
    "rolling_range_compression_20d",
    "rolling_range_compression_40d",
    "rolling_turnover_rate_ma5",
    "rolling_turnover_to_ma5_ratio",
    "rolling_volume_ma20",
    "rolling_volume_ma5",
    "rolling_volume_ma5_to_ma20_ratio",
    "rolling_volume_to_ma20_ratio",
    "rolling_volume_to_ma5_ratio",
    "tushare_macd_dea_qfq",
    "tushare_macd_dif_qfq",
    "tushare_macd_qfq",
];

const RAW: &str = "raw_factor_columns";
const CATEGORICAL: &str = "training_categorical_columns";
const MACD_NUMERIC: &str = "training_macd_numeric_columns";

pub(super) fn validation_errors(manifest: &FactorManifest) -> Vec<String> {
    let mut errors = Vec::new();
    for method in [Method::B2, Method::Scm, Method::Pbm] {
        let Some(spec) = manifest.methods.get(method.as_str()) else {
            errors.push(format!("{method}: missing method manifest"));
            continue;
        };

        let mut contract = MethodContract::for_method(method);
        contract.validate_static_columns(spec, &manifest.stk_factor_pro_columns);
        contract.validate_dynamic_prefixes(manifest);
        errors.extend(contract.errors);
    }
    errors
}

struct MethodContract {
    method: Method,
    static_columns: BTreeMap<String, (FactorKind, &'static str)>,
    dynamic_prefixes: BTreeSet<&'static str>,
    public_db_input: Option<&'static str>,
    errors: Vec<String>,
}

impl MethodContract {
    fn for_method(method: Method) -> Self {
        let mut contract = Self {
            method,
            static_columns: BTreeMap::new(),
            dynamic_prefixes: BTreeSet::new(),
            public_db_input: None,
            errors: Vec::new(),
        };
        for &(name, kind) in ROW_COLUMNS {
            contract.add_static_column(name.to_string(), kind, "factor row");
        }
        for (source, columns) in [
            ("market state", MARKET_STATE_COLUMNS),
            ("CYQ enrichment", RAW_COMMON_CYQ_COLUMNS),
        ] {
            for &name in columns {
                contract.add_static_column(name.to_string(), FactorKind::Numeric, source);
            }
        }
        for family in factor_profile_for_method(method).history_families() {
            contract.add_family(family);
        }
        contract
    }

    fn add_family(&mut self, family: &dyn FactorFamily) {
        let method = self.method;
        let source = family.id();
        let descriptors = family.descriptors();
        if descriptors.is_empty() {
            self.errors
                .push(format!("{method}: {source} has no descriptors"));
        }
        for descriptor in descriptors {
            match descriptor {
                FactorDescriptor::Static { name, kind, .. } => {
                    self.add_static_column(name.into_owned(), kind, source);
                }
                FactorDescriptor::PrefixPattern {
                    prefix,
                    kind,
                    scope,
                } => {
                    if kind != FactorKind::Numeric || scope != FactorScope::DbExtra {
                        self.errors.push(format!(
                            "{method}: {source} prefix {prefix} must be a numeric DB extra"
                        ));
                    }
                    if !self.dynamic_prefixes.insert(prefix) {
                        self.errors.push(format!(
                            "{method}: duplicate dynamic prefix {prefix} in {source}"
                        ));
                    }
                }
                FactorDescriptor::PublicDbInput => {
                    if let Some(previous) = self.public_db_input.replace(source) {
                        self.errors.push(format!(
                            "{method}: public DB passthrough declared by {previous} and {source}"
                        ));
                    }
                }
            }
        }
    }

    fn add_static_column(&mut self, name: String, kind: FactorKind, source: &'static str) {
        if let Some(&(previous_kind, previous_source)) = self.static_columns.get(&name) {
            if kind != previous_kind {
                self.errors.push(format!(
                    "{}: {source} declares {name} as {kind:?}, but {previous_source} declares {previous_kind:?}",
                    self.method
                ));
                return;
            }
            let policy = if previous_source == source {
                FactorCollisionPolicy::Reject
            } else {
                family_collision_policy(previous_source, source, &name)
            };
            match policy {
                FactorCollisionPolicy::Reject => {
                    self.errors.push(format!(
                        "{}: duplicate static column {name} declared by {previous_source} and {source}",
                        self.method
                    ));
                    return;
                }
                FactorCollisionPolicy::KeepExisting => return,
                FactorCollisionPolicy::Replace => {}
            }
        }
        self.static_columns.insert(name, (kind, source));
    }

    fn validate_static_columns(&mut self, spec: &MethodFactorManifest, stk_columns: &[String]) {
        let method = self.method;
        let mut excluded: BTreeSet<_> = DB_INPUT_COLUMNS_OUTSIDE_TRAINING
            .iter()
            .copied()
            .chain(["close", "env"])
            .collect();
        if method == Method::B2 {
            excluded.extend(MA25_KDJ_WEEKLY_MONTHLY_MACD_RAW_COLUMNS);
            excluded.extend(MA25_VALUATION_MARKET_CAP_RSI_RAW_COLUMNS);
            excluded.extend(stk_columns.iter().map(String::as_str));
        } else {
            excluded.extend(MA25_EXCLUDED_RAW_COLUMNS);
            excluded.insert("listing_board");
        }
        for &column in &excluded {
            if !self.static_columns.contains_key(column) {
                self.errors.push(format!(
                    "{method}: exclusion {column} has no declared static source"
                ));
            }
        }
        if spec.method != method.as_str() {
            self.errors
                .push(format!("{method}: method field is {}", spec.method));
        }

        let mut expected = BTreeMap::new();
        for (name, &(kind, source)) in &self.static_columns {
            let column = name.as_str();
            if excluded.contains(column) || REVIEW_ONLY_FACTOR_KEYS.contains(&column) {
                continue;
            }
            let groups = if MACD_STATE_CATEGORICAL_ALIASES.contains(&column) {
                if kind != FactorKind::Category {
                    self.errors.push(format!(
                        "{method}: {source} must declare compatibility alias {column} as Category, found {kind:?}"
                    ));
                }
                // v13 raw 保留所有方法的别名，B2 训练使用没有 macd_state_ 前缀的类别。
                if method == Method::B2 {
                    &[RAW][..]
                } else {
                    &[RAW, CATEGORICAL]
                }
            } else if method == Method::B2 && B2_TRAINING_MACD_NUMERIC_COLUMNS.contains(&column) {
                if kind != FactorKind::Numeric {
                    self.errors.push(format!(
                        "{method}: {source} must declare training MACD column {column} as Numeric, found {kind:?}"
                    ));
                }
                &[MACD_NUMERIC]
            } else if kind == FactorKind::Category {
                &[CATEGORICAL]
            } else {
                &[RAW]
            };
            for &group in groups {
                expected.insert((group, column), source);
            }
        }

        for (group, columns) in [
            (RAW, &spec.raw_factor_columns),
            (CATEGORICAL, &spec.training_categorical_columns),
            (MACD_NUMERIC, &spec.training_macd_numeric_columns),
            ("context_numeric_columns", &spec.context_numeric_columns),
        ] {
            let mut seen = BTreeSet::new();
            for column in columns.iter().map(String::as_str) {
                if !seen.insert(column) {
                    self.errors
                        .push(format!("{method}: duplicate {group} entry {column}"));
                } else if expected.remove(&(group, column)).is_none() {
                    let reason = match self.static_columns.get(column) {
                        Some((kind, source))
                            if excluded.contains(column)
                                || REVIEW_ONLY_FACTOR_KEYS.contains(&column) =>
                        {
                            format!("{source} declares {kind:?}, excluded from training")
                        }
                        Some((kind, source)) => {
                            format!("{source} declares {kind:?} for another use")
                        }
                        None => "no declared static source".to_string(),
                    };
                    self.errors.push(format!(
                        "{method}: unexpected {group} entry {column} ({reason})"
                    ));
                }
            }
        }
        for ((group, column), source) in expected {
            self.errors.push(format!(
                "{method}: {source} column {column} missing from {group}"
            ));
        }
    }

    fn validate_dynamic_prefixes(&mut self, manifest: &FactorManifest) {
        let method = self.method;
        if self.public_db_input.is_none() {
            self.errors.push(format!(
                "{method}: missing public DB passthrough descriptor"
            ));
        }
        let mut remaining = self.dynamic_prefixes.clone();
        for pattern in &manifest.dynamic_prefix_patterns {
            let prefix = pattern.prefix.as_str();
            if !remaining.remove(prefix) {
                self.errors.push(format!(
                    "{method}: unexpected or duplicate dynamic prefix {prefix}"
                ));
            }
            if pattern.kind != "numeric" || pattern.excluded_substrings != ["ths"] {
                self.errors.push(format!(
                    "{method}: dynamic prefix {prefix} must be numeric with ths excluded"
                ));
            }
        }
        for prefix in remaining {
            self.errors.push(format!(
                "{method}: declared dynamic prefix {prefix} missing from manifest"
            ));
        }
        if !manifest
            .index_context_factor_prefixes
            .iter()
            .map(String::as_str)
            .eq(manifest
                .dynamic_prefix_patterns
                .iter()
                .map(|pattern| pattern.prefix.as_str()))
        {
            self.errors.push(format!(
                "{method}: index_context_factor_prefixes and dynamic_prefix_patterns differ"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::factors::history::StockHistoryView;
    use crate::factors::pipeline::FactorPipeline;
    use crate::factors::types::FactorValue;

    #[test]
    fn factor_row_metadata_matches_its_static_columns() {
        let history = StockHistoryView::from_input_rows(&[]);
        let expected: BTreeMap<_, _> = ROW_COLUMNS.iter().copied().collect();
        for method in [Method::B2, Method::Scm, Method::Pbm] {
            let row = FactorPipeline::for_method(method).compute_row(
                "000001.SZ",
                10.5,
                1000.0,
                Some("trend_start"),
                Some("neutral"),
                &history,
                None,
                "empty history fixture",
            );
            let actual: BTreeMap<_, _> = row
                .factors
                .iter()
                .map(|(name, value)| {
                    let kind = match value {
                        FactorValue::Number(_) => FactorKind::Numeric,
                        FactorValue::Category(_) => FactorKind::Category,
                        FactorValue::Bool(_) => FactorKind::Bool,
                        FactorValue::Missing => panic!("{method}: missing value for {name}"),
                    };
                    (name.as_str(), kind)
                })
                .collect();
            assert_eq!(actual, expected, "{method}");
        }
    }

    #[test]
    fn duplicate_static_declarations_require_an_explicit_collision_policy() {
        let mut contract = MethodContract::for_method(Method::B2);
        contract.add_static_column(
            "new_factor".to_string(),
            FactorKind::Numeric,
            "first_family",
        );
        contract.add_static_column(
            "new_factor".to_string(),
            FactorKind::Numeric,
            "second_family",
        );

        assert_eq!(
            contract.errors,
            ["b2: duplicate static column new_factor declared by first_family and second_family",]
        );
    }

    #[test]
    fn schema_alias_cannot_hide_a_new_static_collision() {
        let mut contract = MethodContract::for_method(Method::B2);
        let column = "bar_close_position_pct";
        contract.static_columns.remove(column);
        contract.add_static_column(column.to_string(), FactorKind::Numeric, "price_position");
        contract.add_static_column(column.to_string(), FactorKind::Numeric, "schema_alias");

        assert_eq!(
            contract.errors,
            [
                "b2: duplicate static column bar_close_position_pct declared by price_position and schema_alias"
            ],
        );
    }

    #[test]
    fn static_columns_require_manifest_entries_even_under_a_dynamic_prefix() {
        let manifest = super::super::build_factor_manifest();
        let mut contract = MethodContract::for_method(Method::B2);
        contract.add_static_column(
            "market_index_csi300_new_factor".to_string(),
            FactorKind::Numeric,
            "new_family",
        );

        contract.validate_static_columns(&manifest.methods["b2"], &manifest.stk_factor_pro_columns);

        assert_eq!(
            contract.errors,
            [
                "b2: new_family column market_index_csi300_new_factor missing from raw_factor_columns",
            ]
        );
    }

    #[test]
    fn dynamic_prefixes_require_an_explicit_numeric_pattern() {
        let mut manifest = super::super::build_factor_manifest();
        manifest.dynamic_prefix_patterns[0]
            .excluded_substrings
            .clear();
        manifest.dynamic_prefix_patterns.pop();
        let mut contract = MethodContract::for_method(Method::B2);

        contract.validate_dynamic_prefixes(&manifest);

        assert_eq!(
            contract.errors,
            [
                "b2: dynamic prefix market_index_ must be numeric with ths excluded",
                "b2: declared dynamic prefix sw_l2_main_moneyflow_ missing from manifest",
                "b2: index_context_factor_prefixes and dynamic_prefix_patterns differ",
            ]
        );
    }
}
