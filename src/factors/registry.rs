use std::collections::BTreeMap;

use chrono::NaiveDate;

use crate::factors::family::FactorContext;
use crate::factors::history::StockHistoryView;
use crate::factors::market_state::market_state_factors_by_date;
use crate::factors::pipeline::FactorPipeline;
use crate::factors::series::FactorList;
use crate::factors::types::{FactorInputRow, FactorRow};
use crate::model::{Candidate, Method, PreparedRow};

pub use crate::factors::artifact::{
    FACTOR_ARTIFACT_VERSION, FACTOR_LIBRARY_VERSION, FactorArtifactWriter, factor_artifact_dir,
    write_factor_artifact, write_factor_artifact_with_db_data_gaps,
};
pub use crate::factors::history::RAW_MARKET_AMOUNT_FACTOR;
pub use crate::factors::market_state::MarketStateByDateAccumulator;
pub use crate::factors::pipeline::{
    infer_listing_board, record_factor_profile_diagnostics, remove_review_only_factors,
};
pub use crate::factors::profile::{FactorBundle, FactorProfile, factor_profile_for_method};

pub fn history_raw_factors(history: &[FactorInputRow]) -> FactorList {
    history_factor_fields(history, None, None)
}

pub fn history_factor_fields(
    history: &[FactorInputRow],
    signal: Option<&str>,
    environment_state: Option<&str>,
) -> FactorList {
    history_factor_fields_for_method(Method::B2, history, signal, environment_state)
}

pub fn history_factor_fields_for_method(
    method: Method,
    history: &[FactorInputRow],
    signal: Option<&str>,
    environment_state: Option<&str>,
) -> FactorList {
    if history.is_empty() {
        return Vec::new();
    }
    let view = StockHistoryView::from_input_rows(history);
    let ctx = FactorContext {
        method,
        signal,
        environment_state,
    };
    FactorPipeline::for_method(method)
        .compute_history(&view, &ctx)
        .into_factor_list()
}

pub fn build_candidate_factor_rows(
    candidates: &[Candidate],
    prepared_rows: &[PreparedRow],
    method: Method,
    environment_state: Option<&str>,
) -> Vec<FactorRow> {
    let refs = prepared_rows.iter().collect::<Vec<_>>();
    build_candidate_factor_rows_from_refs(candidates, &refs, method, environment_state)
}

pub fn build_candidate_factor_rows_from_refs(
    candidates: &[Candidate],
    prepared_rows: &[&PreparedRow],
    method: Method,
    environment_state: Option<&str>,
) -> Vec<FactorRow> {
    let market_state_by_date = market_state_factors_by_date(prepared_rows);
    build_candidate_factor_rows_with_market_state(
        candidates,
        prepared_rows,
        method,
        environment_state,
        &market_state_by_date,
    )
}

/// 用预先聚合好的市场状态因子构建候选股因子行。
///
/// 流式路径只需要传入候选股历史行（`candidate_prepared_rows`）和提前由
/// [`MarketStateByDateAccumulator`] 聚合好的 `market_state_by_date`，无需保留
/// 全市场窗口行。
pub fn build_candidate_factor_rows_with_market_state(
    candidates: &[Candidate],
    candidate_prepared_rows: &[&PreparedRow],
    method: Method,
    environment_state: Option<&str>,
    market_state_by_date: &BTreeMap<NaiveDate, FactorList>,
) -> Vec<FactorRow> {
    let candidate_pick_dates = candidates
        .iter()
        .map(|candidate| (candidate.code.as_str(), candidate.pick_date))
        .collect::<BTreeMap<_, _>>();
    let rows_by_code =
        candidate_prepared_refs_by_code(candidate_prepared_rows, &candidate_pick_dates);
    let pipeline = FactorPipeline::for_method(method);

    candidates
        .iter()
        .map(|candidate| {
            let history_refs = rows_by_code
                .get(candidate.code.as_str())
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let view =
                StockHistoryView::from_prepared_for_pick_date(history_refs, candidate.pick_date);
            pipeline.compute_row(
                &candidate.code,
                candidate.close,
                candidate.turnover_n,
                candidate.signal.as_deref(),
                environment_state,
                &view,
                market_state_by_date.get(&candidate.pick_date),
                "prepared_cache",
            )
        })
        .collect()
}

fn candidate_prepared_refs_by_code<'a>(
    prepared_rows: &[&'a PreparedRow],
    candidate_pick_dates: &BTreeMap<&'a str, NaiveDate>,
) -> BTreeMap<&'a str, Vec<&'a PreparedRow>> {
    let mut prepared_by_code: BTreeMap<&str, Vec<&PreparedRow>> = BTreeMap::new();
    for row in prepared_rows.iter().copied() {
        let Some(pick_date) = candidate_pick_dates.get(row.ts_code.as_str()).copied() else {
            continue;
        };
        if row.trade_date > pick_date {
            continue;
        }
        prepared_by_code
            .entry(row.ts_code.as_str())
            .or_default()
            .push(row);
    }

    prepared_by_code
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::factors::market_state::market_state_factors_by_date_with_accumulators;
    use crate::factors::types::FactorValue;
    use chrono::{Duration, NaiveDate};
    use serde_json::{Value, json};

    fn epoch_day(date: NaiveDate) -> f64 {
        (date - NaiveDate::from_ymd_opt(1970, 1, 1).unwrap()).num_days() as f64
    }

    fn test_prepared_row(
        ts_code: &str,
        trade_date: NaiveDate,
        close: f64,
        volume: f64,
        chg_d: Option<f64>,
    ) -> PreparedRow {
        PreparedRow {
            ts_code: ts_code.to_string(),
            trade_date,
            open: close - 0.5,
            high: close + 1.0,
            low: close - 1.0,
            close,
            volume,
            turnover_n: 12.0,
            turnover_rate: Some(0.2),
            k: 50.0,
            d: 40.0,
            j: 60.0,
            zxdq: Some(close - 0.2),
            zxdkx: Some(close - 0.4),
            dif: 0.3,
            dea: 0.2,
            macd_hist: 0.1,
            ma25: Some(close - 0.5),
            ma60: Some(close - 1.0),
            ma144: Some(close - 1.5),
            chg_d,
            weekly_ma_bull: true,
            max_vol_not_bearish: true,
            v_shrink: true,
            safe_mode: true,
            lt_filter: true,
            db_factors: BTreeMap::new(),
        }
    }

    #[test]
    fn czsc_snapshot_exports_shared_percentage_structure_factors_without_raw_anchors() {
        let first_date = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let mut prepared = (0..7)
            .map(|offset| {
                test_prepared_row(
                    "000001.SZ",
                    first_date + Duration::days(offset),
                    10.0 + offset as f64 / 6.0,
                    1_000.0,
                    None,
                )
            })
            .collect::<Vec<_>>();
        let latest = prepared.last_mut().unwrap();
        latest.close = 11.0;
        latest.db_factors = BTreeMap::from([
            ("_czsc_snapshot_available".to_string(), 1.0),
            ("_czsc_source_bar_valid".to_string(), 1.0),
            ("_czsc_status_code".to_string(), 4.0),
            ("_czsc_available_finished_bi_count".to_string(), 9.0),
            ("_czsc_recent_bi_count".to_string(), 7.0),
            ("_czsc_last_bi_direction_code".to_string(), 1.0),
            (
                "_czsc_last_bi_start_day".to_string(),
                epoch_day(first_date + Duration::days(2)),
            ),
            (
                "_czsc_last_bi_end_day".to_string(),
                epoch_day(first_date + Duration::days(6)),
            ),
            ("_czsc_last_bi_high".to_string(), 12.0),
            ("_czsc_last_bi_low".to_string(), 8.0),
            ("_czsc_last_bi_mid".to_string(), 10.0),
            (
                "_czsc_latest_zs_start_day".to_string(),
                epoch_day(first_date + Duration::days(1)),
            ),
            (
                "_czsc_latest_zs_end_day".to_string(),
                epoch_day(first_date + Duration::days(5)),
            ),
            ("_czsc_latest_zs_bi_count".to_string(), 3.0),
            ("_czsc_latest_zs_zg".to_string(), 10.0),
            ("_czsc_latest_zs_zd".to_string(), 8.0),
            ("_czsc_latest_zs_zz".to_string(), 9.0),
            (
                "_czsc_recent_peak_day".to_string(),
                epoch_day(first_date + Duration::days(3)),
            ),
            ("_czsc_recent_peak_high".to_string(), 12.0),
            (
                "_czsc_post_peak_first_bear_day".to_string(),
                epoch_day(first_date + Duration::days(4)),
            ),
            ("_czsc_post_peak_first_bear_open".to_string(), 11.5),
            ("_czsc_post_peak_first_bear_high".to_string(), 12.0),
            ("_czsc_post_peak_first_bear_low".to_string(), 10.5),
            ("_czsc_post_peak_first_bear_close".to_string(), 11.0),
            ("_czsc_post_peak_first_bear_missing".to_string(), 0.0),
        ]);
        let candidate = Candidate {
            code: "000001.SZ".to_string(),
            pick_date: latest.trade_date,
            close: latest.close,
            turnover_n: latest.turnover_n,
            signal: Some("B2".to_string()),
        };

        for method in [Method::B2, Method::Scm, Method::Pbm] {
            let rows = build_candidate_factor_rows(
                std::slice::from_ref(&candidate),
                &prepared,
                method,
                None,
            );
            let factors = &rows[0].factors;
            assert_eq!(
                factors.get("czsc_status"),
                Some(&FactorValue::Category("ok".to_string()))
            );
            assert_eq!(
                factors.get("czsc_bi_available"),
                Some(&FactorValue::Bool(true))
            );
            assert_eq!(
                factors.get("czsc_zs_available"),
                Some(&FactorValue::Bool(true))
            );
            assert_eq!(
                factors.get("czsc_pricing_line_available"),
                Some(&FactorValue::Bool(true))
            );
            assert_eq!(
                factors.get("czsc_last_bi_direction"),
                Some(&FactorValue::Category("up".to_string()))
            );
            assert_eq!(
                factors.get("czsc_close_to_last_bi_mid_pct"),
                Some(&FactorValue::Number(10.0))
            );
            assert_eq!(
                factors.get("czsc_last_bi_range_width_pct"),
                Some(&FactorValue::Number(50.0))
            );
            assert_eq!(
                factors.get("czsc_close_to_zs_zg_pct"),
                Some(&FactorValue::Number(10.0))
            );
            assert_eq!(
                factors.get("czsc_close_to_zs_zd_pct"),
                Some(&FactorValue::Number(37.5))
            );
            assert_eq!(
                factors.get("czsc_close_to_zs_zz_pct"),
                Some(&FactorValue::Number(22.2222))
            );
            assert_eq!(
                factors.get("czsc_zs_width_pct"),
                Some(&FactorValue::Number(25.0))
            );
            assert_eq!(
                factors.get("czsc_zs_region"),
                Some(&FactorValue::Category("above_zg".to_string()))
            );
            assert_eq!(
                factors.get("czsc_close_to_recent_peak_pct"),
                Some(&FactorValue::Number(-8.3333))
            );
            assert_eq!(
                factors.get("czsc_close_to_pricing_line_pct"),
                Some(&FactorValue::Number(-4.3478))
            );
            assert_eq!(rows[0].diagnostics["czsc_snapshot"]["status"], "ok");
            assert_eq!(rows[0].diagnostics["czsc_snapshot"]["latest_zs_zg"], 10.0);
            assert_eq!(rows[0].diagnostics["czsc_snapshot"]["latest_zs_zd"], 8.0);
            assert_eq!(rows[0].diagnostics["czsc_snapshot"]["latest_zs_zz"], 9.0);
            assert_eq!(
                rows[0].diagnostics["czsc_snapshot"]["recent_peak_high"],
                12.0
            );
            assert_eq!(
                rows[0].diagnostics["czsc_snapshot"]["post_peak_first_bear_open"],
                11.5
            );
            for retained in [
                "box_position_120d_pct",
                "box_mid_position_120d_pct",
                "close_to_120d_max_pct",
                "close_to_120d_min_pct",
                "close_to_120d_range_center_pct",
                "breakout_distance_120d_pct",
                "range_floor_distance_120d_pct",
                "range_width_120d_pct",
                "close_to_20d_max_close_pct",
                "range_compression_20d",
                "range_compression_40d",
            ] {
                assert!(
                    factors.contains_key(retained),
                    "missing retained factor {retained}"
                );
            }
            for removed in [
                "midline_state",
                "price_vs_90d_high",
                "price_vs_90d_low",
                "price_vs_90d_mid",
                "hl90_position",
                "hl90_range_pct",
                "close_to_hl90_mid_pct",
                "structure_hl90_position",
                "structure_hl90_range_pct",
            ] {
                assert!(
                    !factors.contains_key(removed),
                    "legacy factor leaked: {removed}"
                );
            }
            assert!(!factors.keys().any(|key| key.starts_with("left_peak_")));
            assert!(!factors.keys().any(|key| key.starts_with("_czsc_")));
        }
    }

    #[test]
    fn czsc_snapshot_diagnostics_classifies_snapshot_and_structure_state() {
        let trade_date = NaiveDate::from_ymd_opt(2026, 6, 23).unwrap();
        let cases = [
            (None, "missing_snapshot"),
            (Some(0.0), "calculation_error"),
            (Some(2.0), "snapshot_without_structure"),
            (Some(4.0), "structure_available"),
        ];

        for (status_code, expected) in cases {
            let mut prepared = test_prepared_row("000001.SZ", trade_date, 10.0, 1_000.0, None);
            if let Some(status_code) = status_code {
                prepared
                    .db_factors
                    .insert("_czsc_snapshot_available".to_string(), 1.0);
                prepared
                    .db_factors
                    .insert("_czsc_status_code".to_string(), status_code);
            }
            let candidate = Candidate {
                code: "000001.SZ".to_string(),
                pick_date: trade_date,
                close: prepared.close,
                turnover_n: prepared.turnover_n,
                signal: Some("B2".to_string()),
            };

            let rows = build_candidate_factor_rows(&[candidate], &[prepared], Method::B2, None);
            assert_eq!(
                rows[0].diagnostics["czsc_snapshot"]["snapshot_state"],
                expected
            );
        }
    }

    #[test]
    fn czsc_pricing_line_lifecycle_detects_confirmed_shrink_pullback_after_peak_breakout() {
        let first_date = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let closes = [11.0, 11.2, 11.4, 11.6, 11.8, 12.2, 11.55];
        let volumes = [1_000.0, 1_000.0, 1_000.0, 1_000.0, 1_000.0, 2_000.0, 700.0];
        let prepared = closes
            .into_iter()
            .zip(volumes)
            .enumerate()
            .map(|(offset, (close, volume))| {
                let date = first_date + Duration::days(offset as i64);
                let mut row = test_prepared_row("000001.SZ", date, close, volume, None);
                row.low = if offset == 6 { 11.45 } else { close - 0.2 };
                row.db_factors = BTreeMap::from([
                    ("_czsc_snapshot_available".to_string(), 1.0),
                    ("_czsc_source_bar_valid".to_string(), 1.0),
                    ("_czsc_status_code".to_string(), 4.0),
                    ("_czsc_recent_peak_day".to_string(), epoch_day(first_date)),
                    ("_czsc_recent_peak_high".to_string(), 12.0),
                    (
                        "_czsc_post_peak_first_bear_day".to_string(),
                        epoch_day(first_date + Duration::days(1)),
                    ),
                    ("_czsc_post_peak_first_bear_open".to_string(), 11.5),
                    ("_czsc_post_peak_first_bear_high".to_string(), 11.8),
                    ("_czsc_post_peak_first_bear_low".to_string(), 11.2),
                    ("_czsc_post_peak_first_bear_close".to_string(), 11.3),
                    ("_czsc_post_peak_first_bear_missing".to_string(), 0.0),
                ]);
                row
            })
            .collect::<Vec<_>>();
        let latest = prepared.last().unwrap();
        let candidate = Candidate {
            code: "000001.SZ".to_string(),
            pick_date: latest.trade_date,
            close: latest.close,
            turnover_n: latest.turnover_n,
            signal: Some("B2".to_string()),
        };

        let rows = build_candidate_factor_rows(&[candidate], &prepared, Method::B2, None);
        let factors = &rows[0].factors;

        assert_eq!(
            factors.get("czsc_pricing_lifecycle_state"),
            Some(&FactorValue::Category("active".to_string()))
        );
        assert_eq!(
            factors.get("czsc_pricing_line_active_flag"),
            Some(&FactorValue::Bool(true))
        );
        assert_eq!(
            factors.get("czsc_pricing_cycle_count"),
            Some(&FactorValue::Number(1.0))
        );
        assert_eq!(
            factors.get("czsc_pricing_pullback_count"),
            Some(&FactorValue::Number(1.0))
        );
        assert_eq!(
            factors.get("czsc_pricing_days_since_breakout"),
            Some(&FactorValue::Number(1.0))
        );
        assert_eq!(
            factors.get("czsc_pricing_latest_pullback_distance_pct"),
            Some(&FactorValue::Number(-0.4348))
        );
        assert_eq!(
            factors.get("czsc_pricing_latest_pullback_volume_to_breakout"),
            Some(&FactorValue::Number(0.35))
        );
        assert_eq!(
            factors.get("czsc_pricing_latest_pullback_volume_to_prev5"),
            Some(&FactorValue::Number(0.5833))
        );
        assert_eq!(
            factors.get("czsc_pricing_latest_pullback_shrink_flag"),
            Some(&FactorValue::Bool(true))
        );
        assert_eq!(
            factors.get("czsc_pricing_pullback_today_flag"),
            Some(&FactorValue::Bool(true))
        );
    }

    #[test]
    fn czsc_zs_lifecycle_restarts_after_failure_and_rebreakout() {
        let first_date = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let closes = [9.5, 9.7, 9.8, 9.9, 10.0, 10.2, 10.05, 9.8, 9.9, 10.2, 10.05];
        let volumes = [
            1_000.0, 1_000.0, 1_000.0, 1_000.0, 1_000.0, 2_000.0, 700.0, 900.0, 1_000.0, 2_000.0,
            700.0,
        ];
        let prepared = closes
            .into_iter()
            .zip(volumes)
            .enumerate()
            .map(|(offset, (close, volume))| {
                let date = first_date + Duration::days(offset as i64);
                let mut row = test_prepared_row("000001.SZ", date, close, volume, None);
                row.low = if offset == 6 || offset == 10 {
                    9.95
                } else {
                    close - 0.1
                };
                row.db_factors = BTreeMap::from([
                    ("_czsc_snapshot_available".to_string(), 1.0),
                    ("_czsc_source_bar_valid".to_string(), 1.0),
                    ("_czsc_status_code".to_string(), 4.0),
                    (
                        "_czsc_latest_zs_start_day".to_string(),
                        epoch_day(first_date),
                    ),
                    (
                        "_czsc_latest_zs_end_day".to_string(),
                        epoch_day(first_date + Duration::days(3)),
                    ),
                    ("_czsc_latest_zs_bi_count".to_string(), 3.0),
                    ("_czsc_latest_zs_zg".to_string(), 10.0),
                    ("_czsc_latest_zs_zd".to_string(), 8.0),
                    ("_czsc_latest_zs_zz".to_string(), 9.0),
                ]);
                row
            })
            .collect::<Vec<_>>();
        let latest = prepared.last().unwrap();
        let candidate = Candidate {
            code: "000001.SZ".to_string(),
            pick_date: latest.trade_date,
            close: latest.close,
            turnover_n: latest.turnover_n,
            signal: Some("B2".to_string()),
        };

        let rows = build_candidate_factor_rows(&[candidate], &prepared, Method::B2, None);
        let factors = &rows[0].factors;

        assert_eq!(
            factors.get("czsc_zs_lifecycle_state"),
            Some(&FactorValue::Category("active".to_string()))
        );
        assert_eq!(
            factors.get("czsc_zs_upper_active_flag"),
            Some(&FactorValue::Bool(true))
        );
        assert_eq!(
            factors.get("czsc_zs_cycle_count"),
            Some(&FactorValue::Number(2.0))
        );
        assert_eq!(
            factors.get("czsc_zs_failed_cycle_count"),
            Some(&FactorValue::Number(1.0))
        );
        assert_eq!(
            factors.get("czsc_zs_pullback_count"),
            Some(&FactorValue::Number(1.0))
        );
        assert_eq!(
            factors.get("czsc_zs_days_since_breakout"),
            Some(&FactorValue::Number(1.0))
        );
        assert_eq!(
            factors.get("czsc_zs_latest_pullback_shrink_flag"),
            Some(&FactorValue::Bool(true))
        );
        assert_eq!(
            factors.get("czsc_zs_pullback_today_flag"),
            Some(&FactorValue::Bool(true))
        );
    }

    #[test]
    fn czsc_lifecycle_is_unknown_when_structure_predates_prepared_window() {
        let first_date = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let prepared = (0..4)
            .map(|offset| {
                let date = first_date + Duration::days(offset);
                let mut row = test_prepared_row("000001.SZ", date, 9.8, 1_000.0, None);
                row.db_factors = BTreeMap::from([
                    ("_czsc_snapshot_available".to_string(), 1.0),
                    ("_czsc_source_bar_valid".to_string(), 1.0),
                    ("_czsc_status_code".to_string(), 4.0),
                    (
                        "_czsc_latest_zs_start_day".to_string(),
                        epoch_day(first_date),
                    ),
                    (
                        "_czsc_latest_zs_end_day".to_string(),
                        epoch_day(first_date + Duration::days(1)),
                    ),
                    ("_czsc_latest_zs_zg".to_string(), 10.0),
                    ("_czsc_latest_zs_zd".to_string(), 8.0),
                    ("_czsc_latest_zs_zz".to_string(), 9.0),
                ]);
                row
            })
            .collect::<Vec<_>>();
        let latest = prepared.last().unwrap();
        let candidate = Candidate {
            code: "000001.SZ".to_string(),
            pick_date: latest.trade_date,
            close: latest.close,
            turnover_n: latest.turnover_n,
            signal: Some("B2".to_string()),
        };

        let rows = build_candidate_factor_rows(&[candidate], &prepared, Method::B2, None);
        let factors = &rows[0].factors;

        assert_eq!(
            factors.get("czsc_zs_lifecycle_state"),
            Some(&FactorValue::Category("unknown".to_string()))
        );
        assert_eq!(
            factors.get("czsc_zs_cycle_count"),
            Some(&FactorValue::Number(0.0))
        );
    }

    #[test]
    fn intraday_czsc_uses_live_price_only_for_intraday_distances() {
        let first_date = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let closes = [11.6, 11.7, 11.8, 12.2];
        let prepared = closes
            .into_iter()
            .enumerate()
            .map(|(offset, close)| {
                let date = first_date + Duration::days(offset as i64);
                let mut row = test_prepared_row("000001.SZ", date, close, 1_000.0, None);
                if offset >= 1 {
                    row.db_factors = BTreeMap::from([
                        ("_czsc_snapshot_available".to_string(), 1.0),
                        ("_czsc_source_bar_valid".to_string(), 1.0),
                        ("_czsc_status_code".to_string(), 4.0),
                        (
                            "_czsc_recent_peak_day".to_string(),
                            epoch_day(first_date + Duration::days(1)),
                        ),
                        ("_czsc_recent_peak_high".to_string(), 12.0),
                        (
                            "_czsc_post_peak_first_bear_day".to_string(),
                            epoch_day(first_date + Duration::days(2)),
                        ),
                        ("_czsc_post_peak_first_bear_open".to_string(), 11.5),
                    ]);
                }
                if offset == 3 {
                    row.db_factors
                        .insert("intraday_structure_source_previous_eod".to_string(), 1.0);
                }
                row
            })
            .collect::<Vec<_>>();
        let latest = prepared.last().unwrap();
        let candidate = Candidate {
            code: "000001.SZ".to_string(),
            pick_date: latest.trade_date,
            close: latest.close,
            turnover_n: latest.turnover_n,
            signal: Some("B2".to_string()),
        };

        let rows = build_candidate_factor_rows(&[candidate], &prepared, Method::B2, None);
        let factors = &rows[0].factors;

        assert_eq!(
            factors.get("czsc_close_to_recent_peak_pct"),
            Some(&FactorValue::Number(-1.6667))
        );
        assert_eq!(
            factors.get("intraday_czsc_close_to_recent_peak_pct"),
            Some(&FactorValue::Number(1.6667))
        );
        assert_eq!(
            factors.get("czsc_pricing_lifecycle_state"),
            Some(&FactorValue::Category("waiting_breakout".to_string()))
        );
        assert_eq!(
            factors.get("czsc_pricing_cycle_count"),
            Some(&FactorValue::Number(0.0))
        );
    }

    #[test]
    fn write_factor_artifact_preserves_pretty_json_payloads() {
        let temp = tempfile::tempdir().unwrap();
        let candidate_artifact = temp.path().join("select/2026-06-23.b2/candidates.json");
        let mut row = FactorRow::new("000001.SZ", Method::B2);
        row.factors
            .insert("close".to_string(), FactorValue::Number(12.34));
        row.factors.insert(
            "signal".to_string(),
            FactorValue::Category("B2".to_string()),
        );
        row.diagnostics.insert(
            "factor_source".to_string(),
            Value::String("rust_factor_library".to_string()),
        );
        let rows = vec![row];

        let dir = write_factor_artifact(
            temp.path(),
            Method::B2,
            "2026-06-23",
            &rows,
            Some(candidate_artifact.as_path()),
        )
        .unwrap();

        let factors = std::fs::read_to_string(dir.join("factors.json")).unwrap();
        let manifest = std::fs::read_to_string(dir.join("manifest.json")).unwrap();

        let expected_factors = serde_json::to_string_pretty(&json!({
            "artifact_version": FACTOR_ARTIFACT_VERSION,
            "method": "b2",
            "artifact_key": "2026-06-23",
            "factor_library_version": FACTOR_LIBRARY_VERSION,
            "rows": rows,
        }))
        .unwrap();
        let expected_manifest = serde_json::to_string_pretty(&json!({
            "artifact_version": FACTOR_ARTIFACT_VERSION,
            "method": "b2",
            "artifact_key": "2026-06-23",
            "factor_library_version": FACTOR_LIBRARY_VERSION,
            "factor_source": "rust_factor_library",
            "candidate_artifact": candidate_artifact.to_string_lossy(),
            "membership_sources": {
                "sw_l2": "index_sw_member"
            },
            "row_count": 1,
        }))
        .unwrap();

        assert_eq!(factors, expected_factors);
        assert_eq!(manifest, expected_manifest);
    }

    #[test]
    fn candidate_history_keeps_only_required_historical_db_factors_and_latest_exports_all() {
        let pick_date = NaiveDate::from_ymd_opt(2026, 6, 23).unwrap();
        let mut prepared = (0..3)
            .map(|offset| {
                let trade_date = pick_date - Duration::days(2 - offset);
                let mut db_factors = BTreeMap::new();
                db_factors.insert("chip_vwap".to_string(), 10.0 + offset as f64);
                db_factors.insert("chip_turnover".to_string(), 0.2);
                db_factors.insert(RAW_MARKET_AMOUNT_FACTOR.to_string(), 1_000_000.0);
                db_factors.insert(format!("history_big_{offset}"), 9_999.0 + offset as f64);
                if offset == 2 {
                    db_factors.insert("latest_export_factor".to_string(), 42.0);
                    db_factors.insert("sw_l2_sector_count".to_string(), 3.0);
                    db_factors.insert("stock_vs_sw_l2_main_pct_change".to_string(), 1.25);
                }
                PreparedRow {
                    ts_code: "000001.SZ".to_string(),
                    trade_date,
                    open: 10.0 + offset as f64,
                    high: 10.5 + offset as f64,
                    low: 9.5 + offset as f64,
                    close: 10.2 + offset as f64,
                    volume: 1_000.0 + offset as f64,
                    turnover_n: 12.0,
                    turnover_rate: Some(0.2),
                    k: 50.0,
                    d: 40.0,
                    j: 60.0,
                    zxdq: Some(9.8 + offset as f64),
                    zxdkx: Some(9.6 + offset as f64),
                    dif: 0.3,
                    dea: 0.2,
                    macd_hist: 0.1,
                    ma25: Some(9.7 + offset as f64),
                    ma60: Some(9.0 + offset as f64),
                    ma144: Some(8.5 + offset as f64),
                    chg_d: Some(1.0),
                    weekly_ma_bull: true,
                    max_vol_not_bearish: true,
                    v_shrink: true,
                    safe_mode: true,
                    lt_filter: true,
                    db_factors,
                }
            })
            .collect::<Vec<_>>();
        let mut future_row = prepared[2].clone();
        future_row.trade_date = pick_date + Duration::days(1);
        future_row.close += 1.0;
        future_row
            .db_factors
            .insert("future_export_factor".to_string(), 77.0);
        prepared.push(future_row);
        let prepared_refs = prepared.iter().collect::<Vec<_>>();
        let candidate_pick_dates = [("000001.SZ", pick_date)].into_iter().collect();

        let refs = candidate_prepared_refs_by_code(&prepared_refs, &candidate_pick_dates)
            .remove("000001.SZ")
            .unwrap();
        let view = StockHistoryView::from_prepared_for_pick_date(&refs, pick_date);
        let history = view.as_input_rows();

        assert_eq!(history.len(), 3);
        assert_eq!(
            history[0].db_factors.keys().cloned().collect::<Vec<_>>(),
            vec![RAW_MARKET_AMOUNT_FACTOR.to_string()]
        );
        assert_eq!(
            history[1].db_factors.keys().cloned().collect::<Vec<_>>(),
            vec![RAW_MARKET_AMOUNT_FACTOR.to_string()]
        );
        assert!(history[2].db_factors.contains_key("history_big_2"));
        assert!(history[2].db_factors.contains_key("latest_export_factor"));
        assert!(
            !history
                .iter()
                .any(|row| row.db_factors.contains_key("future_export_factor"))
        );

        let candidate = Candidate {
            code: "000001.SZ".to_string(),
            pick_date,
            close: prepared[2].close,
            turnover_n: prepared[2].turnover_n,
            signal: Some("B2".to_string()),
        };
        let rows =
            build_candidate_factor_rows_from_refs(&[candidate], &prepared_refs, Method::B2, None);

        assert_eq!(
            rows[0].factors.get("latest_export_factor"),
            Some(&FactorValue::Number(42.0))
        );
        assert_eq!(
            rows[0].factors.get("sw_l2_sector_count"),
            Some(&FactorValue::Number(3.0))
        );
        assert_eq!(
            rows[0].factors.get("stock_vs_sw_l2_main_pct_change"),
            Some(&FactorValue::Number(1.25))
        );
        assert!(!rows[0].factors.contains_key("future_export_factor"));
        assert!(!rows[0].factors.contains_key("chip_entropy"));
    }

    #[test]
    fn market_state_factors_match_expected_cross_section_with_amount_ma5_series() {
        let day1 = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let day2 = day1 + Duration::days(1);
        let day3 = day1 + Duration::days(2);
        let day4 = day1 + Duration::days(3);
        let day5 = day1 + Duration::days(4);
        let day6 = day1 + Duration::days(5);

        let mut rows = Vec::new();
        for (idx, (trade_date, changes, amounts, net_mf, up_count, down_count)) in [
            (
                day1,
                [1.0, -1.0, 0.0],
                [100.0, 200.0, 300.0],
                [1.0, 2.0, 3.0],
                0,
                0,
            ),
            (
                day2,
                [2.0, 2.0, -2.0],
                [100.0, 100.0, 100.0],
                [2.0, 4.0, 6.0],
                0,
                0,
            ),
            (
                day3,
                [3.0, -3.0, 6.0],
                [300.0, 300.0, 300.0],
                [3.0, 6.0, 9.0],
                1,
                0,
            ),
            (
                day4,
                [4.0, -4.0, 8.0],
                [400.0, 400.0, 400.0],
                [4.0, 8.0, 12.0],
                0,
                1,
            ),
            (
                day5,
                [5.0, -6.0, 10.0],
                [500.0, 500.0, 500.0],
                [5.0, 10.0, 15.0],
                1,
                1,
            ),
            (
                day6,
                [10.0, 0.0, -5.0],
                [600.0, 300.0, 300.0],
                [6.0, 12.0, 18.0],
                1,
                1,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            for row_idx in 0..3 {
                let code = format!("{idx:02}{row_idx:02}.SZ");
                let mut row = test_prepared_row(
                    &code,
                    trade_date,
                    10.0 + idx as f64 + row_idx as f64,
                    1_000.0 + row_idx as f64,
                    Some(changes[row_idx]),
                );
                row.db_factors
                    .insert(RAW_MARKET_AMOUNT_FACTOR.to_string(), amounts[row_idx]);
                row.db_factors
                    .insert("net_mf_amount_to_amount_pct".to_string(), net_mf[row_idx]);
                if row_idx < up_count {
                    row.db_factors
                        .insert("dist_to_up_limit_pct".to_string(), 0.1);
                }
                if row_idx < down_count {
                    row.db_factors
                        .insert("dist_to_down_limit_pct".to_string(), 0.1);
                }
                rows.push(row);
            }
        }

        let row_refs = rows.iter().collect::<Vec<_>>();
        let market_state = market_state_factors_by_date_with_accumulators(&row_refs);
        let day6_factors = market_state.get(&day6).unwrap();

        assert_eq!(
            day6_factors,
            &vec![
                ("market_up_ratio".to_string(), FactorValue::Number(0.3333)),
                ("market_ge5_ratio".to_string(), FactorValue::Number(0.3333)),
                (
                    "market_le_minus5_ratio".to_string(),
                    FactorValue::Number(0.3333)
                ),
                (
                    "market_median_pct_chg".to_string(),
                    FactorValue::Number(0.0)
                ),
                (
                    "market_amount_ma5_ratio".to_string(),
                    FactorValue::Number(1.1765)
                ),
                (
                    "market_net_mf_to_amount_pct".to_string(),
                    FactorValue::Number(12.0)
                ),
                (
                    "market_approx_limit_up_count".to_string(),
                    FactorValue::Number(1.0)
                ),
                (
                    "market_approx_limit_down_count".to_string(),
                    FactorValue::Number(1.0)
                ),
            ]
        );
    }

    fn market_state_ratio(factors: &FactorList, key: &str) -> FactorValue {
        factors
            .iter()
            .find(|(factor_key, _)| factor_key == key)
            .map(|(_, value)| value.clone())
            .unwrap_or(FactorValue::Missing)
    }

    #[test]
    fn incremental_market_state_accumulator_matches_full_window_build() {
        let day1 = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let days = (0..6)
            .map(|offset| day1 + Duration::days(offset))
            .collect::<Vec<_>>();
        let specs = [
            (
                "000001.SZ",
                [1.0, 2.0, 3.0, 4.0, 5.0, 10.0],
                100.0,
                [1.0, 2.0, 3.0, 4.0, 5.0, 6.0],
                Some(2),
                Some(4),
            ),
            (
                "000002.SZ",
                [-1.0, -2.0, -3.0, -4.0, -6.0, 0.0],
                100.0,
                [2.0, 4.0, 6.0, 8.0, 10.0, 12.0],
                Some(4),
                Some(3),
            ),
            (
                "000003.SZ",
                [0.0, 1.0, -1.0, 2.0, -2.0, 0.0],
                1_000.0,
                [3.0, 6.0, 9.0, 12.0, 15.0, 18.0],
                Some(5),
                None,
            ),
        ];
        let mut rows = Vec::new();
        for (code, changes, amount, net_mf, limit_up_day, limit_down_day) in specs {
            for (idx, trade_date) in days.iter().copied().enumerate() {
                let mut row = test_prepared_row(
                    code,
                    trade_date,
                    10.0 + idx as f64,
                    1_000.0,
                    Some(changes[idx]),
                );
                row.db_factors
                    .insert(RAW_MARKET_AMOUNT_FACTOR.to_string(), amount);
                row.db_factors
                    .insert("net_mf_amount_to_amount_pct".to_string(), net_mf[idx]);
                if limit_up_day == Some(idx) {
                    row.db_factors
                        .insert("dist_to_up_limit_pct".to_string(), 0.1);
                }
                if limit_down_day == Some(idx) {
                    row.db_factors
                        .insert("dist_to_down_limit_pct".to_string(), 0.1);
                }
                rows.push(row);
            }
        }

        let pick_date = days[5];
        let candidates = vec![
            Candidate {
                code: "000001.SZ".to_string(),
                pick_date,
                close: rows[5].close,
                turnover_n: rows[5].turnover_n,
                signal: Some("B2".to_string()),
            },
            Candidate {
                code: "000002.SZ".to_string(),
                pick_date,
                close: rows[11].close,
                turnover_n: rows[11].turnover_n,
                signal: Some("B2".to_string()),
            },
        ];

        let all_refs = rows.iter().collect::<Vec<_>>();
        let full_rows =
            build_candidate_factor_rows_from_refs(&candidates, &all_refs, Method::B2, None);

        let mut accumulator = MarketStateByDateAccumulator::new();
        for row in &rows {
            accumulator.observe_row(row);
        }
        assert_eq!(accumulator.market_state_for_date(pick_date).is_some(), true);
        let market_state_by_date = accumulator.finish();
        assert_eq!(
            market_state_by_date,
            market_state_factors_by_date_with_accumulators(&all_refs)
        );

        let candidate_refs = rows
            .iter()
            .filter(|row| row.ts_code != "000003.SZ")
            .collect::<Vec<_>>();
        let streaming_rows = build_candidate_factor_rows_with_market_state(
            &candidates,
            &candidate_refs,
            Method::B2,
            None,
            &market_state_by_date,
        );
        assert_eq!(streaming_rows, full_rows);
        assert_eq!(
            full_rows[0].factors.get("market_amount_ma5_ratio"),
            Some(&FactorValue::Number(1.0))
        );

        // 旧流式路径只保留非候选股的 pick_date 行，会让 MA5 成交额比例偏离全量结果。
        let truncated_refs = rows
            .iter()
            .filter(|row| row.ts_code != "000003.SZ" || row.trade_date == pick_date)
            .collect::<Vec<_>>();
        let truncated_state = market_state_factors_by_date_with_accumulators(&truncated_refs);
        assert_eq!(
            market_state_ratio(
                truncated_state.get(&pick_date).unwrap(),
                "market_amount_ma5_ratio"
            ),
            FactorValue::Number(3.0)
        );
    }

    #[test]
    fn market_state_for_date_matches_prepared_market_state_across_scenarios() {
        let base = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let strong = base;
        let weak = base + Duration::days(1);
        let neutral = base + Duration::days(2);
        let missing_chg = base + Duration::days(3);
        let no_rows = base + Duration::days(4);

        let mut rows = Vec::new();
        for (trade_date, changes) in [
            (strong, [Some(3.0), Some(2.0), Some(1.0), Some(0.5)]),
            (weak, [Some(-3.0), Some(-2.0), Some(-1.0), Some(-0.5)]),
            (neutral, [Some(0.5), Some(-0.5), Some(0.2), Some(-0.2)]),
            (missing_chg, [None, Some(f64::NAN), None, None]),
        ] {
            for (idx, chg_d) in changes.into_iter().enumerate() {
                rows.push(test_prepared_row(
                    &format!("{}-{idx:02}.SZ", trade_date.format("%m%d")),
                    trade_date,
                    10.0,
                    1_000.0,
                    chg_d,
                ));
            }
        }

        let mut accumulator = MarketStateByDateAccumulator::default();
        for row in &rows {
            accumulator.observe_row(row);
        }

        for trade_date in [strong, weak, neutral, missing_chg, no_rows] {
            assert_eq!(
                accumulator.market_state_for_date(trade_date),
                crate::environment::prepared_market_state(rows.iter(), trade_date),
                "mismatch for {trade_date}"
            );
        }
        assert_eq!(
            accumulator.market_state_for_date(strong).as_deref(),
            Some("strong")
        );
        assert_eq!(
            accumulator.market_state_for_date(weak).as_deref(),
            Some("weak")
        );
        assert_eq!(
            accumulator.market_state_for_date(neutral).as_deref(),
            Some("neutral")
        );
        assert_eq!(
            accumulator.market_state_for_date(missing_chg).as_deref(),
            Some("neutral")
        );
        assert_eq!(accumulator.market_state_for_date(no_rows), None);
    }
}
