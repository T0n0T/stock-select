use std::path::Path;

use chrono::NaiveDate;

use crate::factors::cyq::{
    CYQ_FACTOR_NAMES, CyqEnrichmentReport, enrich_factor_rows_from_tushare, log_cyq_enrichment,
};
use crate::factors::cyq_chips::{CYQ_CHIPS_FACTOR_NAMES, enrich_chip_factor_rows_from_tushare};
use crate::factors::profile::{FactorProfile, factor_profile_for_method};
use crate::factors::types::{FactorRow, FactorValue};
use crate::model::Method;

pub trait PostRerankPolicy: Sync {
    fn id(&self) -> &'static str;
    fn required_factors(&self) -> &'static [&'static str];
    fn adjust(&self, normalized_score: f64, row: &FactorRow) -> f64;
}

struct B2CyqPostRerankPolicy;

static B2_CYQ_POST_RERANK: B2CyqPostRerankPolicy = B2CyqPostRerankPolicy;

impl PostRerankPolicy for B2CyqPostRerankPolicy {
    fn id(&self) -> &'static str {
        "b2_cyq_post_rerank"
    }

    fn required_factors(&self) -> &'static [&'static str] {
        &["cyq_winner_rate", "cyq_cost_90_width_pct"]
    }

    fn adjust(&self, normalized_score: f64, row: &FactorRow) -> f64 {
        adjust_b2_cyq_post_rerank_score(normalized_score, row)
    }
}

pub struct EnrichContext<'a> {
    pub runtime_root: &'a Path,
    pub pick_date: NaiveDate,
    pub label: &'a str,
}

/// 按需因子补数器（静态注册、按需求动态执行）。
///
/// 架构约束：
/// - 补数器通过 [`registered_enrichers`] 编译期静态登记，不引入全局可变注册表、导入副作用或插件机制；
/// - 运行期由模型元数据需求与 `MethodSpec::post_rerank` 的 `required_factors()` 合并后触发；
/// - 每个补数器声明唯一 `id()` 与稳定的 `output_features()`，写入通过 `FactorWriter::merge_enricher_factors`
///   受声明白名单约束，且任意特征最多匹配预期补数器、无歧义。
pub trait FactorEnricher: Sync {
    fn id(&self) -> &'static str;
    fn output_features(&self) -> &'static [&'static str];
    fn matches_feature(&self, name: &str) -> bool;
    fn enrich(&self, ctx: &EnrichContext<'_>, rows: &mut [FactorRow]) -> CyqEnrichmentReport;
}

struct CyqPerfEnricher;

impl FactorEnricher for CyqPerfEnricher {
    fn id(&self) -> &'static str {
        "cyq_perf"
    }

    fn output_features(&self) -> &'static [&'static str] {
        &CYQ_FACTOR_NAMES
    }

    fn matches_feature(&self, name: &str) -> bool {
        name.starts_with("cyq_") && !name.starts_with("cyq_chips_")
    }

    fn enrich(&self, ctx: &EnrichContext<'_>, rows: &mut [FactorRow]) -> CyqEnrichmentReport {
        let report = enrich_factor_rows_from_tushare(ctx.runtime_root, ctx.pick_date, rows);
        log_cyq_enrichment(ctx.label, ctx.pick_date, &report);
        report
    }
}

struct CyqChipsEnricher;

impl FactorEnricher for CyqChipsEnricher {
    fn id(&self) -> &'static str {
        "cyq_chips"
    }

    fn output_features(&self) -> &'static [&'static str] {
        &CYQ_CHIPS_FACTOR_NAMES
    }

    fn matches_feature(&self, name: &str) -> bool {
        name.starts_with("cyq_chips_")
    }

    fn enrich(&self, ctx: &EnrichContext<'_>, rows: &mut [FactorRow]) -> CyqEnrichmentReport {
        let report = enrich_chip_factor_rows_from_tushare(ctx.runtime_root, ctx.pick_date, rows);
        log_cyq_enrichment(
            &format!("{} {}", self.id(), ctx.label),
            ctx.pick_date,
            &report,
        );
        report
    }
}

/// 编译期静态补数器目录，执行顺序固定为注册顺序（`cyq_perf` -> `cyq_chips`）。
pub fn registered_enrichers() -> &'static [&'static dyn FactorEnricher] {
    static ENRICHERS: &[&dyn FactorEnricher] = &[&CyqPerfEnricher, &CyqChipsEnricher];
    ENRICHERS
}

pub fn enrichers_for_required_features<'a, I>(required: I) -> Vec<&'static dyn FactorEnricher>
where
    I: IntoIterator<Item = &'a str>,
{
    let required: Vec<_> = required.into_iter().collect();
    registered_enrichers()
        .iter()
        .copied()
        .filter(|enricher| required.iter().any(|name| enricher.matches_feature(name)))
        .collect()
}

#[cfg(test)]
pub(crate) fn validate_enricher_catalog(enrichers: &[&dyn FactorEnricher]) -> Vec<String> {
    use std::collections::{BTreeMap, BTreeSet};

    let mut errors = Vec::new();
    let mut seen_ids = BTreeSet::new();
    let mut feature_owners: BTreeMap<&str, &str> = BTreeMap::new();

    for enricher in enrichers {
        let id = enricher.id();
        if id.trim().is_empty() {
            errors.push("enricher has empty id".to_string());
        } else if !seen_ids.insert(id) {
            errors.push(format!("duplicate enricher id: {id}"));
        }

        let outputs = enricher.output_features();
        if outputs.is_empty() {
            errors.push(format!("enricher {id} declares no output_features"));
        }

        let mut seen_local = BTreeSet::new();
        for &feature in outputs {
            if feature.trim().is_empty() {
                errors.push(format!("enricher {id} declares empty output feature"));
                continue;
            }
            if !seen_local.insert(feature) {
                errors.push(format!(
                    "enricher {id} declares duplicate output feature: {feature}"
                ));
            }
            if let Some(previous_owner) = feature_owners.insert(feature, id) {
                errors.push(format!(
                    "duplicate output feature ownership for {feature}: {previous_owner} and {id}"
                ));
            }
            if !enricher.matches_feature(feature) {
                errors.push(format!(
                    "enricher {id} does not match its declared output feature: {feature}"
                ));
            }
            let matched: Vec<&str> = enrichers
                .iter()
                .filter(|candidate| candidate.matches_feature(feature))
                .map(|candidate| candidate.id())
                .collect();
            if matched.len() > 1 {
                errors.push(format!(
                    "ambiguous enricher match for feature {feature}: {matched:?}"
                ));
            }
        }
    }

    errors
}

/// 模型元数据未绑定 `score_entry_policy` 时，各方法的默认开仓评估行为。
///
/// 生效优先级：用户显式 CLI 模型路径覆盖（`--model-path` / `--model-feature-metadata-path`）
/// 决定加载的模型与元数据 -> `model_metadata.json` 中的 `score_entry_policy`（校验方法与模型哈希）
/// -> 若缺失则回退至本枚举定义的方法默认行为。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryPolicyDefault {
    /// 仅当模型元数据显式绑定 `score_entry_policy` 时执行开仓评估（B2、PBM）。
    MetadataOnly,
    /// 即使模型元数据未绑定 `score_entry_policy`，仍显式标注 `观察: 模型未校准开仓门槛`（SCM）。
    ObserveWhenUncalibrated,
}

pub struct MethodSpec {
    pub method: Method,
    pub factor_profile: FactorProfile,
    pub post_rerank: Option<&'static dyn PostRerankPolicy>,
    pub entry_policy_default: EntryPolicyDefault,
}

impl MethodSpec {
    pub fn should_assess_entry(&self, has_metadata_policy: bool) -> bool {
        has_metadata_policy
            || self.entry_policy_default == EntryPolicyDefault::ObserveWhenUncalibrated
    }

    pub fn marks_uncalibrated_display(&self) -> bool {
        self.entry_policy_default == EntryPolicyDefault::ObserveWhenUncalibrated
    }
}

pub fn method_spec(method: Method) -> MethodSpec {
    let post_rerank: Option<&dyn PostRerankPolicy> = match method {
        Method::B2 => Some(&B2_CYQ_POST_RERANK),
        Method::Scm | Method::Pbm => None,
    };
    let entry_policy_default = match method {
        Method::Scm => EntryPolicyDefault::ObserveWhenUncalibrated,
        Method::B2 | Method::Pbm => EntryPolicyDefault::MetadataOnly,
    };

    MethodSpec {
        method,
        factor_profile: factor_profile_for_method(method),
        post_rerank,
        entry_policy_default,
    }
}

fn adjust_b2_cyq_post_rerank_score(score: f64, row: &FactorRow) -> f64 {
    match factor_category(row, "env") {
        Some("neutral") => {
            let penalty = factor_number(row, "cyq_winner_rate")
                .map(|winner_rate| ((winner_rate - 80.0) / 20.0).clamp(0.0, 1.0) * 0.14)
                .unwrap_or(0.0);
            score - penalty
        }
        Some("strong") => {
            let penalty = match factor_number(row, "cyq_cost_90_width_pct") {
                Some(width) if width > 25.0 => 0.35,
                _ => 0.0,
            };
            score - penalty
        }
        _ => score,
    }
}

fn factor_number(row: &FactorRow, key: &str) -> Option<f64> {
    match row.factors.get(key) {
        Some(FactorValue::Number(value)) if value.is_finite() => Some(*value),
        _ => None,
    }
}

fn factor_category<'a>(row: &'a FactorRow, key: &str) -> Option<&'a str> {
    match row.factors.get(key) {
        Some(FactorValue::Category(value)) => Some(value.as_str()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::factors::types::FactorValue;

    fn enricher_ids(required: impl IntoIterator<Item = &'static str>) -> Vec<&'static str> {
        enrichers_for_required_features(required)
            .into_iter()
            .map(|enricher| enricher.id())
            .collect()
    }

    #[test]
    fn b2_post_rerank_requests_cyq_perf_without_model_features() {
        let spec = method_spec(Method::B2);
        assert_eq!(spec.method, Method::B2);
        assert_eq!(spec.factor_profile, factor_profile_for_method(Method::B2));

        let policy = spec.post_rerank.unwrap();
        assert_eq!(policy.id(), "b2_cyq_post_rerank");
        assert_eq!(
            policy.required_factors(),
            &["cyq_winner_rate", "cyq_cost_90_width_pct"],
        );
        assert_eq!(
            enricher_ids(policy.required_factors().iter().copied()),
            vec!["cyq_perf"],
        );

        let mut row = FactorRow::new("000001.SZ", Method::B2);
        row.factors
            .insert("env".to_string(), FactorValue::Category("neutral".into()));
        row.factors
            .insert("cyq_winner_rate".to_string(), FactorValue::Number(100.0));
        assert_eq!(policy.adjust(0.8, &row), 0.8 - 0.14);
    }

    #[test]
    fn method_spec_declares_entry_policy_default_and_post_rerank_boundaries() {
        let b2 = method_spec(Method::B2);
        assert_eq!(b2.entry_policy_default, EntryPolicyDefault::MetadataOnly);
        assert!(!b2.should_assess_entry(false));
        assert!(b2.should_assess_entry(true));
        assert!(!b2.marks_uncalibrated_display());
        assert_eq!(b2.post_rerank.unwrap().id(), "b2_cyq_post_rerank");

        let scm = method_spec(Method::Scm);
        assert_eq!(
            scm.entry_policy_default,
            EntryPolicyDefault::ObserveWhenUncalibrated
        );
        assert!(scm.should_assess_entry(false));
        assert!(scm.should_assess_entry(true));
        assert!(scm.marks_uncalibrated_display());
        assert!(scm.post_rerank.is_none());

        let pbm = method_spec(Method::Pbm);
        assert_eq!(pbm.entry_policy_default, EntryPolicyDefault::MetadataOnly);
        assert!(!pbm.should_assess_entry(false));
        assert!(pbm.should_assess_entry(true));
        assert!(!pbm.marks_uncalibrated_display());
        assert!(pbm.post_rerank.is_none());
    }

    #[test]
    fn scm_and_pbm_enrich_only_when_features_require_it() {
        for method in [Method::Scm, Method::Pbm] {
            let spec = method_spec(method);
            assert_eq!(spec.method, method);
            assert_eq!(spec.factor_profile, factor_profile_for_method(method));
            assert!(spec.post_rerank.is_none());
        }

        assert!(enricher_ids([]).is_empty());
        assert!(enricher_ids(["ma25_position"]).is_empty());
        assert_eq!(enricher_ids(["cyq_cost_70_width_pct"]), vec!["cyq_perf"]);
        assert_eq!(enricher_ids(["cyq_chips_support_10pct"]), vec!["cyq_chips"]);
    }

    #[test]
    fn enricher_lookup_deduplicates_and_preserves_registration_order() {
        let ids = enricher_ids([
            "cyq_chips_near_close_5pct",
            "cyq_winner_rate",
            "cyq_chips_near_close_5pct",
            "cyq_chips_support_10pct",
            "cyq_cost_90_width_pct",
        ]);
        assert_eq!(ids, vec!["cyq_perf", "cyq_chips"]);
        assert_eq!(
            ids,
            registered_enrichers()
                .iter()
                .map(|enricher| enricher.id())
                .collect::<Vec<_>>(),
        );
    }

    fn factor_row(code: &str, env: &str) -> FactorRow {
        let mut row = FactorRow::new(code, Method::B2);
        row.factors
            .insert("env".to_string(), FactorValue::Category(env.to_string()));
        row
    }

    #[test]
    fn cyq_post_rerank_penalizes_neutral_high_winner_rate() {
        let mut row = factor_row("000001.SZ", "neutral");
        row.factors
            .insert("cyq_winner_rate".to_string(), FactorValue::Number(90.0));

        let adjusted = adjust_b2_cyq_post_rerank_score(1.0, &row);

        assert!((adjusted - 0.93).abs() < 1e-9);
    }

    #[test]
    fn cyq_post_rerank_penalizes_strong_wide_cost_distribution() {
        let mut row = factor_row("000001.SZ", "strong");
        row.factors.insert(
            "cyq_cost_90_width_pct".to_string(),
            FactorValue::Number(25.1),
        );

        let adjusted = adjust_b2_cyq_post_rerank_score(1.0, &row);

        assert!((adjusted - 0.65).abs() < 1e-9);
    }

    #[test]
    fn cyq_post_rerank_leaves_weak_environment_unchanged() {
        let mut row = factor_row("000001.SZ", "weak");
        row.factors
            .insert("cyq_winner_rate".to_string(), FactorValue::Number(100.0));
        row.factors.insert(
            "cyq_cost_90_width_pct".to_string(),
            FactorValue::Number(40.0),
        );

        let adjusted = adjust_b2_cyq_post_rerank_score(1.0, &row);

        assert_eq!(adjusted, 1.0);
    }

    #[test]
    fn registered_enricher_catalog_has_unique_ids_stable_order_and_unambiguous_matches() {
        use std::collections::BTreeSet;

        use crate::factors::cyq::CYQ_FACTOR_NAMES;
        use crate::factors::cyq_chips::CYQ_CHIPS_FACTOR_NAMES;
        use crate::factors::manifest::build_factor_manifest;

        let enrichers = registered_enrichers();
        assert_eq!(
            validate_enricher_catalog(enrichers),
            Vec::<String>::new(),
            "registered enricher catalog must pass all contract invariants"
        );
        let registered_ids: Vec<&str> = enrichers.iter().map(|enricher| enricher.id()).collect();
        assert_eq!(registered_ids, vec!["cyq_perf", "cyq_chips"]);

        let cyq_perf_set: BTreeSet<&str> = CYQ_FACTOR_NAMES.into_iter().collect();
        let cyq_chips_set: BTreeSet<&str> = CYQ_CHIPS_FACTOR_NAMES.into_iter().collect();
        assert!(cyq_perf_set.is_disjoint(&cyq_chips_set));

        assert_eq!(enrichers[0].output_features(), &CYQ_FACTOR_NAMES);
        assert_eq!(enrichers[1].output_features(), &CYQ_CHIPS_FACTOR_NAMES);

        let manifest = build_factor_manifest();
        for method in [Method::B2, Method::Scm, Method::Pbm] {
            let method_manifest = &manifest.methods[method.as_str()];
            for feature in CYQ_FACTOR_NAMES.iter().chain(CYQ_CHIPS_FACTOR_NAMES.iter()) {
                let excluded_for_ma25 = matches!(method, Method::Scm | Method::Pbm)
                    && *feature == "cyq_cost_85_to_close_pct";
                let present = method_manifest
                    .raw_factor_columns
                    .iter()
                    .any(|column| column == feature);
                assert_eq!(
                    present,
                    !excluded_for_ma25,
                    "unexpected manifest presence for enricher feature {feature} in {}",
                    method.as_str()
                );
            }
            if let Some(policy) = method_spec(method).post_rerank {
                for feature in policy.required_factors() {
                    let matched: Vec<&str> = enrichers
                        .iter()
                        .filter(|enricher| enricher.matches_feature(feature))
                        .map(|enricher| enricher.id())
                        .collect();
                    assert_eq!(
                        matched.len(),
                        1,
                        "post_rerank factor {feature} must match exactly one enricher, got {matched:?}"
                    );
                    let owner = enrichers
                        .iter()
                        .find(|enricher| enricher.id() == matched[0])
                        .unwrap();
                    assert!(
                        owner.output_features().contains(feature),
                        "post_rerank factor {feature} must be declared in {}::output_features()",
                        owner.id()
                    );
                }
            }
        }

        let mut all_manifest_columns = BTreeSet::new();
        for method_manifest in manifest.methods.values() {
            all_manifest_columns.extend(method_manifest.raw_factor_columns.iter().cloned());
            all_manifest_columns
                .extend(method_manifest.training_categorical_columns.iter().cloned());
            all_manifest_columns.extend(
                method_manifest
                    .training_macd_numeric_columns
                    .iter()
                    .cloned(),
            );
            all_manifest_columns.extend(method_manifest.context_numeric_columns.iter().cloned());
        }
        all_manifest_columns.extend(manifest.czsc_categorical_columns.iter().cloned());
        all_manifest_columns.extend(manifest.stk_factor_pro_columns.iter().cloned());
        for dynamic_sample in [
            "market_index_csi300_ret_5d_pct",
            "sw_l2_main_index_ret_5d_pct",
            "sw_l2_main_moneyflow_net_5d",
            "czsc_w_bi_available",
            "czsc_m_zs_width_pct",
            "stk_macd_dif_qfq",
        ] {
            all_manifest_columns.insert(dynamic_sample.to_string());
        }

        for column in &all_manifest_columns {
            let matched: Vec<&str> = enrichers
                .iter()
                .filter(|enricher| enricher.matches_feature(column))
                .map(|enricher| enricher.id())
                .collect();
            if cyq_perf_set.contains(column.as_str()) {
                assert_eq!(matched, vec!["cyq_perf"], "unexpected match for {column}");
            } else if cyq_chips_set.contains(column.as_str()) {
                assert_eq!(matched, vec!["cyq_chips"], "unexpected match for {column}");
            } else {
                assert!(
                    matched.is_empty(),
                    "non-CYQ manifest column {column} unexpectedly matched {matched:?}"
                );
            }
        }
    }

    #[test]
    fn enricher_catalog_validator_detects_duplicate_ids_and_matching_ambiguity() {
        struct DuplicateIdEnricher;
        impl FactorEnricher for DuplicateIdEnricher {
            fn id(&self) -> &'static str {
                "cyq_perf"
            }
            fn output_features(&self) -> &'static [&'static str] {
                &["custom_dup_metric"]
            }
            fn matches_feature(&self, name: &str) -> bool {
                name == "custom_dup_metric"
            }
            fn enrich(
                &self,
                _ctx: &EnrichContext<'_>,
                _rows: &mut [FactorRow],
            ) -> CyqEnrichmentReport {
                CyqEnrichmentReport::default()
            }
        }

        struct AmbiguousMatcherEnricher;
        impl FactorEnricher for AmbiguousMatcherEnricher {
            fn id(&self) -> &'static str {
                "cyq_shadow"
            }
            fn output_features(&self) -> &'static [&'static str] {
                &["cyq_shadow_metric"]
            }
            fn matches_feature(&self, name: &str) -> bool {
                name == "cyq_winner_rate" || name == "cyq_shadow_metric"
            }
            fn enrich(
                &self,
                _ctx: &EnrichContext<'_>,
                _rows: &mut [FactorRow],
            ) -> CyqEnrichmentReport {
                CyqEnrichmentReport::default()
            }
        }

        struct UnmatchedOutputEnricher;
        impl FactorEnricher for UnmatchedOutputEnricher {
            fn id(&self) -> &'static str {
                "broken_output"
            }
            fn output_features(&self) -> &'static [&'static str] {
                &["broken_metric"]
            }
            fn matches_feature(&self, _name: &str) -> bool {
                false
            }
            fn enrich(
                &self,
                _ctx: &EnrichContext<'_>,
                _rows: &mut [FactorRow],
            ) -> CyqEnrichmentReport {
                CyqEnrichmentReport::default()
            }
        }

        static DUP: DuplicateIdEnricher = DuplicateIdEnricher;
        static AMBIGUOUS: AmbiguousMatcherEnricher = AmbiguousMatcherEnricher;
        static UNMATCHED: UnmatchedOutputEnricher = UnmatchedOutputEnricher;

        let dup_errors = validate_enricher_catalog(&[&CyqPerfEnricher, &DUP]);
        assert!(
            dup_errors
                .iter()
                .any(|error| error.contains("duplicate enricher id: cyq_perf")),
            "expected duplicate id error, got {dup_errors:?}"
        );

        let ambiguous_errors = validate_enricher_catalog(&[&CyqPerfEnricher, &AMBIGUOUS]);
        assert!(
            ambiguous_errors
                .iter()
                .any(|error| error.contains("cyq_winner_rate") && error.contains("ambiguous")),
            "expected ambiguity error, got {ambiguous_errors:?}"
        );

        let unmatched_errors = validate_enricher_catalog(&[&UNMATCHED]);
        assert!(
            unmatched_errors
                .iter()
                .any(|error| error.contains("broken_metric") && error.contains("does not match")),
            "expected self-match error, got {unmatched_errors:?}"
        );
    }

    #[test]
    fn cyq_perf_and_cyq_chips_merge_disjoint_outputs_and_override_stale_db_cyq() {
        use crate::factors::cyq::{
            CYQ_FACTOR_NAMES, CyqPerfProvider, CyqPerfRow, enrich_factor_rows_with_provider,
        };
        use crate::factors::cyq_chips::{
            CYQ_CHIPS_FACTOR_NAMES, CyqChip, CyqChipsProvider,
            enrich_chip_factor_rows_with_provider,
        };

        struct StubPerfProvider;
        impl CyqPerfProvider for StubPerfProvider {
            fn fetch_for_date(&self, _trade_date: NaiveDate) -> anyhow::Result<Vec<CyqPerfRow>> {
                Ok(vec![CyqPerfRow {
                    ts_code: "000001.SZ".to_string(),
                    cost_5pct: Some(8.0),
                    cost_15pct: Some(9.0),
                    cost_50pct: Some(9.5),
                    cost_85pct: Some(11.0),
                    cost_95pct: Some(12.0),
                    weight_avg: Some(10.2),
                    winner_rate: Some(61.5),
                }])
            }
        }

        struct StubChipsProvider;
        impl CyqChipsProvider for StubChipsProvider {
            fn fetch_for_symbol(
                &self,
                _code: &str,
                _trade_date: NaiveDate,
            ) -> anyhow::Result<Vec<CyqChip>> {
                Ok(vec![
                    CyqChip {
                        price: 9.0,
                        percent: 25.0,
                    },
                    CyqChip {
                        price: 10.0,
                        percent: 50.0,
                    },
                    CyqChip {
                        price: 11.0,
                        percent: 25.0,
                    },
                ])
            }
        }

        let root = tempfile::tempdir().unwrap();
        let date = NaiveDate::from_ymd_opt(2026, 11, 20).unwrap();
        let mut row = FactorRow::new("000001.SZ", Method::B2);
        row.factors
            .insert("close".to_string(), FactorValue::Number(10.0));
        row.factors
            .insert("close_to_ma25_pct".to_string(), FactorValue::Number(1.5));
        row.factors
            .insert("cyq_winner_rate".to_string(), FactorValue::Number(11.1));
        row.factors.insert(
            "cyq_chips_near_close_5pct".to_string(),
            FactorValue::Number(9.9),
        );
        let mut rows = vec![row];

        let perf_report =
            enrich_factor_rows_with_provider(root.path(), date, &mut rows, &StubPerfProvider);
        let chips_report =
            enrich_chip_factor_rows_with_provider(root.path(), date, &mut rows, &StubChipsProvider);

        assert_eq!(perf_report.enriched_count, 1);
        assert_eq!(chips_report.enriched_count, 1);
        assert_eq!(rows[0].factors["close"], FactorValue::Number(10.0));
        assert_eq!(
            rows[0].factors["close_to_ma25_pct"],
            FactorValue::Number(1.5)
        );
        assert_eq!(
            rows[0].factors["cyq_winner_rate"],
            FactorValue::Number(61.5)
        );
        assert_eq!(
            rows[0].factors["cyq_chips_near_close_5pct"],
            FactorValue::Number(50.0)
        );
        for name in CYQ_FACTOR_NAMES.iter().chain(CYQ_CHIPS_FACTOR_NAMES.iter()) {
            assert!(
                rows[0].factors.contains_key(*name),
                "missing enriched key {name}"
            );
        }
        assert_eq!(rows[0].diagnostics["cyq_perf"]["status"], "available");
        assert_eq!(rows[0].diagnostics["cyq_chips"]["status"], "available");
    }
}
