use std::path::Path;

use chrono::NaiveDate;

use crate::factors::cyq::{
    CyqEnrichmentReport, enrich_factor_rows_from_tushare, log_cyq_enrichment,
};
use crate::factors::cyq_chips::enrich_chip_factor_rows_from_tushare;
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

pub trait FactorEnricher: Sync {
    fn id(&self) -> &'static str;
    fn matches_feature(&self, name: &str) -> bool;
    fn enrich(&self, ctx: &EnrichContext<'_>, rows: &mut [FactorRow]) -> CyqEnrichmentReport;
}

struct CyqPerfEnricher;

impl FactorEnricher for CyqPerfEnricher {
    fn id(&self) -> &'static str {
        "cyq_perf"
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

pub struct MethodSpec {
    pub method: Method,
    pub factor_profile: FactorProfile,
    pub post_rerank: Option<&'static dyn PostRerankPolicy>,
}

pub fn method_spec(method: Method) -> MethodSpec {
    let post_rerank: Option<&dyn PostRerankPolicy> = match method {
        Method::B2 => Some(&B2_CYQ_POST_RERANK),
        Method::Scm | Method::Pbm => None,
    };

    MethodSpec {
        method,
        factor_profile: factor_profile_for_method(method),
        post_rerank,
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
}
