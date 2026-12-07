use serde_json::{Value, json};

use crate::factors::family::FactorContext;
use crate::factors::history::StockHistoryView;
use crate::factors::manifest::{FactorManifest, build_factor_manifest};
use crate::factors::profile::{FactorProfile, factor_profile_for_method};
use crate::factors::series::FactorList;
use crate::factors::types::{FactorRow, FactorValue};
use crate::factors::writer::FactorWriter;
use crate::model::Method;

pub const REVIEW_ONLY_FACTOR_KEYS: &[&str] = &[
    "trend_structure",
    "price_position",
    "volume_behavior",
    "previous_abnormal_move",
    "weekly_daily_combo_score",
    "total_score",
    "verdict",
];

pub struct FactorPipeline {
    profile: FactorProfile,
    excluded_keys: &'static [&'static str],
}

impl FactorPipeline {
    pub fn for_method(method: Method) -> Self {
        Self {
            profile: factor_profile_for_method(method),
            excluded_keys: REVIEW_ONLY_FACTOR_KEYS,
        }
    }

    pub fn profile(&self) -> FactorProfile {
        self.profile
    }

    pub fn compute_history(
        &self,
        history: &StockHistoryView<'_>,
        ctx: &FactorContext<'_>,
    ) -> FactorWriter {
        let mut writer = FactorWriter::new();
        for family in self.profile.history_families() {
            family.compute(history, ctx, &mut writer);
        }
        writer
    }

    pub fn compute_row(
        &self,
        code: &str,
        close: f64,
        turnover_n: f64,
        signal: Option<&str>,
        environment_state: Option<&str>,
        history: &StockHistoryView<'_>,
        market_state: Option<&FactorList>,
        history_source: &str,
    ) -> FactorRow {
        let mut row = FactorRow::new(code, self.profile.method);
        row.factors.insert(
            "listing_board".to_string(),
            FactorValue::Category(infer_listing_board(code).to_string()),
        );
        row.factors
            .insert("close".to_string(), FactorValue::Number(close));
        row.factors
            .insert("turnover_n".to_string(), FactorValue::Number(turnover_n));
        if let Some(signal) = signal {
            row.factors.insert(
                "signal".to_string(),
                FactorValue::Category(signal.to_string()),
            );
        }
        if let Some(environment_state) = environment_state {
            row.factors.insert(
                "env".to_string(),
                FactorValue::Category(environment_state.to_string()),
            );
        }

        let ctx = FactorContext {
            method: self.profile.method,
            signal,
            environment_state,
        };
        let history_writer = self.compute_history(history, &ctx);
        let history_factor_count = history_writer.len();
        let (history_factors, diagnostics) = history_writer.into_parts();
        row.factors.extend(history_factors);
        row.diagnostics.extend(diagnostics);

        for key in self.excluded_keys {
            row.factors.remove(*key);
        }
        remove_review_only_factors(&mut row);

        if let Some(market_state) = market_state {
            for (key, value) in market_state {
                row.factors.insert(key.clone(), value.clone());
            }
        }

        record_factor_profile_diagnostics(&mut row, self.profile);
        row.diagnostics.insert(
            "factor_source".to_string(),
            Value::String("rust_factor_library".to_string()),
        );
        row.diagnostics.insert(
            "history_source".to_string(),
            Value::String(history_source.to_string()),
        );
        row.diagnostics.insert(
            "history_factor_count".to_string(),
            Value::Number(serde_json::Number::from(history_factor_count)),
        );
        row.diagnostics.insert(
            "factor_count".to_string(),
            Value::Number(serde_json::Number::from(row.factors.len())),
        );
        row
    }

    pub fn manifest(&self) -> FactorManifest {
        build_factor_manifest()
    }
}

pub fn infer_listing_board(ts_code: &str) -> &'static str {
    let code = ts_code.trim().to_ascii_uppercase();
    let symbol = code.split('.').next().unwrap_or("");
    let suffix = code
        .rsplit_once('.')
        .map(|(_, suffix)| suffix)
        .unwrap_or("");
    if symbol.is_empty() {
        return "unknown";
    }
    if suffix == "BJ"
        || ["43", "83", "87", "88", "92"]
            .iter()
            .any(|prefix| symbol.starts_with(prefix))
    {
        return "bse";
    }
    if symbol.starts_with("688") {
        return "star";
    }
    if symbol.starts_with("30") {
        return "chinext";
    }
    if symbol.starts_with("00") || symbol.starts_with("60") {
        return "main";
    }
    "unknown"
}

pub fn remove_review_only_factors(row: &mut FactorRow) {
    for key in REVIEW_ONLY_FACTOR_KEYS {
        row.factors.remove(*key);
    }
}

pub fn record_factor_profile_diagnostics(row: &mut FactorRow, profile: FactorProfile) {
    row.diagnostics.insert(
        "factor_profile".to_string(),
        Value::String(profile.name.to_string()),
    );
    row.diagnostics
        .insert("factor_bundles".to_string(), json!(profile.bundle_names()));
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use chrono::NaiveDate;

    use super::*;
    use crate::factors::history::StockHistoryView;
    use crate::factors::types::FactorInputRow;
    use crate::model::{Candidate, PreparedRow};

    fn input_row(offset: i64, db_factors: BTreeMap<String, f64>) -> FactorInputRow {
        let trade_date =
            NaiveDate::from_ymd_opt(2026, 1, 5).unwrap() + chrono::Duration::days(offset);
        let close = 10.0 + offset as f64 * 0.1;
        FactorInputRow {
            trade_date: Some(trade_date),
            open: close - 0.05,
            high: close + 0.1,
            low: close - 0.1,
            close,
            volume: 1000.0 + offset as f64,
            turnover_n: 1_000_000.0,
            turnover_rate: Some(1.5),
            d: Some(50.0),
            j: Some(50.0),
            ma25: None,
            ma60: None,
            zxdkx: None,
            zxdq: None,
            dif: Some(0.1),
            dea: Some(0.05),
            macd_hist: Some(0.05),
            db_factors,
        }
    }

    fn prepared_row(offset: i64, db_factors: BTreeMap<String, f64>) -> PreparedRow {
        let source = input_row(offset, db_factors);
        PreparedRow {
            ts_code: "000001.SZ".to_string(),
            trade_date: source.trade_date.unwrap(),
            open: source.open,
            high: source.high,
            low: source.low,
            close: source.close,
            volume: source.volume,
            turnover_n: source.turnover_n,
            turnover_rate: source.turnover_rate,
            chg_d: Some(0.1),
            k: 50.0,
            d: 50.0,
            j: 50.0,
            zxdq: source.zxdq,
            zxdkx: source.zxdkx,
            dif: source.dif.unwrap(),
            dea: source.dea.unwrap(),
            macd_hist: source.macd_hist.unwrap(),
            ma25: source.ma25,
            ma60: source.ma60,
            ma144: None,
            weekly_ma_bull: true,
            max_vol_not_bearish: true,
            v_shrink: false,
            safe_mode: true,
            lt_filter: true,
            db_factors: source.db_factors,
        }
    }

    #[test]
    fn compute_history_preserves_database_priority_and_ma25_fallbacks() {
        let db_factors = [
            ("close_to_20d_max_close_pct", 5.0),
            ("close_to_ma25_pct", 4.0),
            ("structure_close_to_ma25_pct", f64::NAN),
            ("rolling_ma144_qfq", 8.0),
            ("close_to_rolling_ma144_pct", 12.0),
            ("structure_zxdkx", 7.0),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
        let rows = [input_row(0, db_factors)];
        let history = StockHistoryView::from_input_rows(&rows);

        for method in [Method::B2, Method::Scm, Method::Pbm] {
            let ctx = FactorContext {
                method,
                signal: None,
                environment_state: None,
            };
            let factors = FactorPipeline::for_method(method).compute_history(&history, &ctx);
            for (key, expected) in [
                ("close_to_20d_max_close_pct", FactorValue::Number(5.0)),
                ("close_to_ma25_pct", FactorValue::Number(4.0)),
                ("structure_close_to_ma25_pct", FactorValue::Missing),
                ("close_to_rolling_ma144_pct", FactorValue::Number(12.0)),
                ("structure_zxdkx", FactorValue::Number(7.0)),
            ] {
                assert_eq!(factors.get(key), Some(&expected), "{method} {key}");
            }

            let short_history_value = match method {
                Method::B2 => FactorValue::Missing,
                Method::Scm | Method::Pbm => FactorValue::Number(0.0),
            };
            for key in [
                "close_to_zxdkx_pct",
                "structure_close_to_zxdkx_pct",
                "range_compression_40d",
                "abnormal_volume_to_ma20_ratio",
            ] {
                assert_eq!(
                    factors.get(key),
                    Some(&short_history_value),
                    "{method} {key}"
                );
            }
        }
    }

    #[test]
    fn direct_family_compute_preserves_approved_overwrites() {
        let db_factors = [
            ("rolling_ma144_qfq".to_string(), 8.0),
            ("close_to_rolling_ma144_pct".to_string(), 12.0),
        ]
        .into_iter()
        .collect();
        let rows = [input_row(0, db_factors)];
        let history = StockHistoryView::from_input_rows(&rows);
        let ctx = FactorContext {
            method: Method::Scm,
            signal: None,
            environment_state: None,
        };
        let mut writer = FactorWriter::new();
        for family in factor_profile_for_method(ctx.method).history_families() {
            family.compute(&history, &ctx, &mut writer);
        }

        assert_eq!(
            writer.get("range_compression_40d"),
            Some(&FactorValue::Number(0.0))
        );
        assert_eq!(
            writer.get("close_to_rolling_ma144_pct"),
            Some(&FactorValue::Number(12.0))
        );
    }

    #[test]
    #[should_panic(expected = "bar_close_position_pct (price_position -> schema_alias)")]
    fn history_writer_rejects_unapproved_alias_collision() {
        use crate::factors::family::{
            FactorDescriptor, FactorFamily, FactorKind, SCHEMA_ALIAS_FAMILY,
        };

        struct PricePositionWithAliasTarget;

        impl FactorFamily for PricePositionWithAliasTarget {
            fn id(&self) -> &'static str {
                "price_position"
            }

            fn descriptors(&self) -> Vec<FactorDescriptor> {
                vec![FactorDescriptor::stock(
                    "bar_close_position_pct",
                    FactorKind::Numeric,
                )]
            }

            fn write_factors(
                &self,
                _history: &StockHistoryView<'_>,
                _ctx: &FactorContext<'_>,
                out: &mut FactorWriter,
            ) {
                out.number("bar_close_position_pct", Some(25.0));
            }
        }

        let rows = [input_row(0, BTreeMap::new())];
        let history = StockHistoryView::from_input_rows(&rows);
        let ctx = FactorContext {
            method: Method::B2,
            signal: None,
            environment_state: None,
        };
        let mut writer = FactorWriter::new();
        PricePositionWithAliasTarget.compute(&history, &ctx, &mut writer);
        SCHEMA_ALIAS_FAMILY.compute(&history, &ctx, &mut writer);
    }

    #[test]
    fn compute_row_removes_review_only_keys_and_records_diagnostics() {
        let mut db_factors = BTreeMap::new();
        db_factors.insert("total_score".to_string(), 99.0);
        db_factors.insert("_czsc_snapshot_available".to_string(), 1.0);
        db_factors.insert("_czsc_status_code".to_string(), 4.0);
        let rows = [input_row(0, db_factors)];
        let history = StockHistoryView::from_input_rows(&rows);
        let market_state = vec![("market_up_ratio".to_string(), FactorValue::Number(0.65))];
        let pipeline = FactorPipeline::for_method(Method::B2);

        let row = pipeline.compute_row(
            "000001.SZ",
            10.0,
            1_000_000.0,
            Some("B2"),
            Some("neutral"),
            &history,
            Some(&market_state),
            "prepared_cache",
        );

        assert!(!row.factors.contains_key("total_score"));
        assert_eq!(
            row.factors.get("market_up_ratio"),
            Some(&FactorValue::Number(0.65))
        );
        assert_eq!(row.diagnostics["factor_profile"], "b2");
        assert_eq!(
            row.diagnostics["factor_bundles"],
            json!(["raw_common", "ma25_position", "b2_semantic"])
        );
        assert_eq!(row.diagnostics["factor_source"], "rust_factor_library");
        assert_eq!(row.diagnostics["history_source"], "prepared_cache");
        assert_eq!(
            row.diagnostics["czsc_snapshot"]["snapshot_state"],
            "structure_available"
        );
        assert_eq!(
            row.diagnostics["factor_count"].as_u64(),
            Some(row.factors.len() as u64)
        );
        assert!(row.diagnostics["history_factor_count"].as_u64().unwrap() > 0);
    }

    #[test]
    fn compute_row_matches_for_borrowed_and_owned_history_views() {
        let prepared = (0..40)
            .map(|offset| {
                let mut db_factors = BTreeMap::new();
                if offset == 39 {
                    db_factors.insert("close_to_ma25_pct".to_string(), 3.0);
                    db_factors.insert("_czsc_snapshot_available".to_string(), 1.0);
                    db_factors.insert("_czsc_status_code".to_string(), 4.0);
                }
                prepared_row(offset, db_factors)
            })
            .collect::<Vec<_>>();
        let refs = prepared.iter().collect::<Vec<_>>();
        let borrowed = StockHistoryView::from_prepared(&refs);
        let owned_rows = borrowed.as_input_rows().to_vec();
        let owned = StockHistoryView::from_input_rows(&owned_rows);
        let pipeline = FactorPipeline::for_method(Method::Scm);

        let borrowed_row = pipeline.compute_row(
            "000001.SZ",
            13.9,
            1_000_000.0,
            Some("SCM"),
            Some("neutral"),
            &borrowed,
            None,
            "prepared_cache",
        );
        let owned_row = pipeline.compute_row(
            "000001.SZ",
            13.9,
            1_000_000.0,
            Some("SCM"),
            Some("neutral"),
            &owned,
            None,
            "prepared_cache",
        );

        assert_eq!(borrowed_row, owned_row);

        let pick_date = prepared.last().unwrap().trade_date;
        let candidate = Candidate {
            code: "000001.SZ".to_string(),
            pick_date,
            close: 13.9,
            turnover_n: 1_000_000.0,
            signal: Some("SCM".to_string()),
        };
        let mut market_state = std::collections::BTreeMap::new();
        market_state.insert(
            pick_date,
            vec![("market_up_ratio".to_string(), FactorValue::Number(0.6))],
        );
        let legacy_row = crate::factors::registry::build_candidate_factor_rows_with_market_state(
            &[candidate],
            &refs,
            Method::Scm,
            Some("neutral"),
            &market_state,
        )
        .remove(0);
        let pipeline_row = pipeline.compute_row(
            "000001.SZ",
            13.9,
            1_000_000.0,
            Some("SCM"),
            Some("neutral"),
            &borrowed,
            market_state.get(&pick_date),
            "prepared_cache",
        );

        assert_eq!(pipeline_row, legacy_row);
    }

    #[test]
    fn borrowed_pipeline_avoids_input_row_materialization_and_matches_owned_for_all_methods() {
        let base_date = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
        let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
        let peak_day = (base_date + chrono::Duration::days(10) - epoch).num_days() as f64;
        let bear_day = (base_date + chrono::Duration::days(12) - epoch).num_days() as f64;
        let zs_start = (base_date + chrono::Duration::days(5) - epoch).num_days() as f64;
        let zs_end = (base_date + chrono::Duration::days(20) - epoch).num_days() as f64;

        let prepared = (0..80)
            .map(|offset| {
                let mut db_factors = BTreeMap::new();
                db_factors.insert("history_non_czsc_leak".to_string(), 99.0);
                db_factors.insert("_raw_market_amount".to_string(), 500_000.0 + offset as f64);
                if offset >= 15 {
                    db_factors.insert("_czsc_recent_peak_day".to_string(), peak_day);
                    db_factors.insert("_czsc_recent_peak_high".to_string(), 11.2);
                    db_factors.insert("_czsc_post_peak_first_bear_day".to_string(), bear_day);
                    db_factors.insert("_czsc_post_peak_first_bear_open".to_string(), 11.0);
                    db_factors.insert("_czsc_latest_zs_start_day".to_string(), zs_start);
                    db_factors.insert("_czsc_latest_zs_end_day".to_string(), zs_end);
                    db_factors.insert("_czsc_latest_zs_zg".to_string(), 11.5);
                    db_factors.insert("_czsc_latest_zs_zd".to_string(), 10.5);
                    db_factors.insert("_czsc_latest_zs_zz".to_string(), 11.0);
                }
                if offset == 79 {
                    db_factors.insert("close_to_ma25_pct".to_string(), 3.0);
                    db_factors.insert("_czsc_snapshot_available".to_string(), 1.0);
                    db_factors.insert("_czsc_status_code".to_string(), 4.0);
                    db_factors.insert("_czsc_last_bi_high".to_string(), 18.0);
                    db_factors.insert("_czsc_last_bi_low".to_string(), 10.0);
                    db_factors.insert("_czsc_last_bi_mid".to_string(), 14.0);
                    db_factors.insert("_czsc_last_bi_direction_code".to_string(), 1.0);
                }
                let mut row = prepared_row(offset, db_factors);
                row.dif = 0.05 * (offset as f64 - 20.0);
                row.dea = 0.03 * (offset as f64 - 20.0);
                row.macd_hist = (row.dif - row.dea) * 2.0;
                if offset >= 30 {
                    row.ma25 = Some(row.close - 0.3);
                    row.zxdkx = Some(row.close - 0.5);
                    row.zxdq = Some(row.close - 0.2);
                }
                row
            })
            .collect::<Vec<_>>();
        let refs = prepared.iter().collect::<Vec<_>>();
        let last_date = prepared.last().unwrap().trade_date;
        let later_pick_date = last_date + chrono::Duration::days(3);

        for pick_date in [last_date, later_pick_date] {
            for method in [Method::B2, Method::Scm, Method::Pbm] {
                let borrowed = StockHistoryView::from_prepared_for_pick_date(&refs, pick_date);
                let pipeline = FactorPipeline::for_method(method);
                let borrowed_row = pipeline.compute_row(
                    "000001.SZ",
                    17.9,
                    1_000_000.0,
                    Some(method.as_str()),
                    Some("neutral"),
                    &borrowed,
                    None,
                    "prepared_cache",
                );
                assert!(
                    !borrowed.has_materialized_input_rows(),
                    "Borrowed StockHistoryView must not materialize Vec<FactorInputRow> for {method:?} pick_date={pick_date}"
                );

                let owned_rows = StockHistoryView::from_prepared_for_pick_date(&refs, pick_date)
                    .as_input_rows()
                    .to_vec();
                let owned = StockHistoryView::from_input_rows(&owned_rows);
                let owned_row = pipeline.compute_row(
                    "000001.SZ",
                    17.9,
                    1_000_000.0,
                    Some(method.as_str()),
                    Some("neutral"),
                    &owned,
                    None,
                    "prepared_cache",
                );
                assert_eq!(
                    borrowed_row, owned_row,
                    "Borrowed and Owned must match identically for {method:?} pick_date={pick_date}"
                );
            }
        }
    }
}
