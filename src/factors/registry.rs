use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use chrono::NaiveDate;
use serde::Serialize;
use serde::ser::{SerializeMap, SerializeSeq};
use serde_json::{Value, json};

use crate::factors::abnormal_volume::push_abnormal_volume_event_factors;
use crate::factors::candlestick::{
    bullish_reclaim_bearish_count_10w, bullish_reclaim_bearish_count_20d,
};
use crate::factors::czsc::push_czsc_factors;
use crate::factors::ma::push_ma_support_factors;
use crate::factors::macd::{macd_lines, push_macd_numeric_factors};
use crate::factors::price_position::{push_price_position_factors, push_range_compression};
use crate::factors::semantic::{push_b2_semantic_factors, push_ma25_semantic_factors};
use crate::factors::series::{FactorList, mean_tail, push_number, rolling_mean_series};
use crate::factors::stk_factor_pro::push_stk_factor_pro_factors;
use crate::factors::types::{FactorInputRow, FactorRow, FactorValue};
use crate::factors::volume::{push_volume_turnover_factors, volume_ma60_to_ma1y_ratio};
use crate::factors::zx::{push_zx_pullback_factors, zx_lines};
use crate::model::{Candidate, DbDataGap, Method, PreparedRow};

pub const FACTOR_ARTIFACT_VERSION: u32 = 2;
pub const FACTOR_LIBRARY_VERSION: &str = "rust-factor-library-v12";
pub(crate) const RAW_MARKET_AMOUNT_FACTOR: &str = "_raw_market_amount";

const SW_L2_MEMBERSHIP_SOURCE: &str = "index_sw_member";

const HISTORY_DB_FACTOR_KEYS: &[&str] = &[RAW_MARKET_AMOUNT_FACTOR];

const B2_FACTOR_BUNDLES: &[FactorBundle] = &[FactorBundle::RawCommon, FactorBundle::B2Semantic];
const MA25_FACTOR_BUNDLES: &[FactorBundle] = &[FactorBundle::RawCommon, FactorBundle::Ma25Semantic];

const REVIEW_ONLY_FACTOR_KEYS: &[&str] = &[
    "trend_structure",
    "price_position",
    "volume_behavior",
    "previous_abnormal_move",
    "weekly_daily_combo_score",
    "total_score",
    "verdict",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FactorBundle {
    RawCommon,
    B2Semantic,
    Ma25Semantic,
}

impl FactorBundle {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RawCommon => "raw_common",
            Self::B2Semantic => "b2_semantic",
            Self::Ma25Semantic => "ma25_semantic",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FactorProfile {
    pub method: Method,
    pub name: &'static str,
    pub bundles: &'static [FactorBundle],
}

impl FactorProfile {
    pub fn bundle_names(self) -> Vec<&'static str> {
        self.bundles.iter().map(|bundle| bundle.as_str()).collect()
    }
}

pub fn factor_profile_for_method(method: Method) -> FactorProfile {
    match method {
        Method::B2 => FactorProfile {
            method,
            name: "b2",
            bundles: B2_FACTOR_BUNDLES,
        },
        Method::Scm | Method::Pbm => FactorProfile {
            method,
            name: method.as_str(),
            bundles: MA25_FACTOR_BUNDLES,
        },
    }
}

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
    history_factor_fields_for_profile(
        factor_profile_for_method(method),
        history,
        signal,
        environment_state,
    )
}

fn history_factor_fields_for_profile(
    profile: FactorProfile,
    history: &[FactorInputRow],
    signal: Option<&str>,
    environment_state: Option<&str>,
) -> FactorList {
    if history.is_empty() {
        return Vec::new();
    }

    let close = history.iter().map(|row| row.close).collect::<Vec<_>>();
    let high = history.iter().map(|row| row.high).collect::<Vec<_>>();
    let low = history.iter().map(|row| row.low).collect::<Vec<_>>();
    let open = history.iter().map(|row| row.open).collect::<Vec<_>>();
    let volume = history.iter().map(|row| row.volume).collect::<Vec<_>>();
    let turnover_basis = history
        .iter()
        .map(|row| {
            row.turnover_rate
                .or_else(|| row.turnover_n.is_finite().then_some(row.turnover_n))
        })
        .collect::<Vec<_>>();
    let derived_ma25 = rolling_mean_series(&close, 25, 25);
    let derived_ma60 = rolling_mean_series(&close, 60, 60);
    let (derived_zxdq, derived_zxdkx) = zx_lines(&close);
    let ma25 = history
        .iter()
        .enumerate()
        .map(|(idx, row)| row.ma25.or(derived_ma25[idx]))
        .collect::<Vec<_>>();
    let ma60 = history
        .iter()
        .enumerate()
        .map(|(idx, row)| row.ma60.or(derived_ma60[idx]))
        .collect::<Vec<_>>();
    let zxdkx = history
        .iter()
        .enumerate()
        .map(|(idx, row)| row.zxdkx.or(derived_zxdkx[idx]))
        .collect::<Vec<_>>();
    let zxdq = history
        .iter()
        .enumerate()
        .map(|(idx, row)| Some(row.zxdq.unwrap_or(derived_zxdq[idx])))
        .collect::<Vec<_>>();
    let dif = history.iter().map(|row| row.dif).collect::<Vec<_>>();
    let dea = history.iter().map(|row| row.dea).collect::<Vec<_>>();
    let macd_hist = history.iter().map(|row| row.macd_hist).collect::<Vec<_>>();
    let (derived_dif, derived_dea, derived_macd_hist) = macd_lines(&close);

    let latest = history.last();
    let previous = history.iter().rev().nth(1);
    let latest_close = latest.map(|row| row.close);
    let latest_low = latest.map(|row| row.low);
    let latest_high = latest.map(|row| row.high);
    let latest_ma25 = ma25.last().copied().flatten();
    let latest_ma60 = ma60.last().copied().flatten();
    let latest_zxdkx = zxdkx.last().copied().flatten();
    let previous_zxdkx = zxdkx.iter().rev().nth(1).copied().flatten();
    let latest_volume = latest.map(|row| row.volume);
    let previous_volume = previous.map(|row| row.volume);
    let latest_turnover_rate = latest.and_then(|row| {
        row.turnover_rate
            .or_else(|| row.turnover_n.is_finite().then_some(row.turnover_n))
    });

    let ma25_values = ma25.iter().copied().flatten().collect::<Vec<_>>();
    let zxdkx_values = zxdkx.iter().copied().flatten().collect::<Vec<_>>();
    let zxdq_values = zxdq.iter().copied().flatten().collect::<Vec<_>>();
    let avg_close5 = mean_tail(&close, 5);
    let avg_volume5 = mean_tail(&volume, 5);
    let avg_volume20 = mean_tail(&volume, 20);
    let avg_turnover5 = if turnover_basis.len() >= 5 {
        turnover_basis[turnover_basis.len() - 5..]
            .iter()
            .copied()
            .collect::<Option<Vec<_>>>()
            .and_then(|values| mean_tail(&values, 5))
    } else {
        None
    };

    let mut factors = Vec::new();
    for bundle in profile.bundles {
        match bundle {
            FactorBundle::RawCommon => {
                push_number(
                    &mut factors,
                    "bullish_reclaim_bearish_count_20d",
                    bullish_reclaim_bearish_count_20d(&open, &close),
                );
                let dated_candles = history
                    .iter()
                    .map(|row| row.trade_date.map(|date| (date, row.open, row.close)))
                    .collect::<Option<Vec<_>>>();
                push_number(
                    &mut factors,
                    "bullish_reclaim_bearish_count_10w",
                    dated_candles
                        .as_deref()
                        .and_then(bullish_reclaim_bearish_count_10w),
                );
                push_ma_support_factors(
                    &mut factors,
                    latest_close,
                    latest_low,
                    latest_ma25,
                    latest_zxdkx,
                    &ma25_values,
                );
                push_zx_pullback_factors(
                    &mut factors,
                    latest_close,
                    latest_ma25,
                    latest_zxdkx,
                    previous_zxdkx,
                    &zxdkx_values,
                    &zxdq_values,
                );
                push_price_position_factors(
                    &mut factors,
                    &close,
                    &high,
                    &low,
                    latest_close,
                    latest_low,
                    latest_high,
                    previous.map(|row| row.close),
                    avg_close5,
                );
                push_volume_turnover_factors(
                    &mut factors,
                    latest_volume,
                    previous_volume,
                    avg_volume5,
                    avg_volume20,
                    latest_turnover_rate,
                    avg_turnover5,
                );
                let dated_volume = history
                    .iter()
                    .filter_map(|row| row.trade_date.map(|date| (date, row.volume)))
                    .collect::<Vec<_>>();
                push_number(
                    &mut factors,
                    "volume_ma60_to_ma1y_ratio",
                    history
                        .last()
                        .and_then(|row| row.trade_date)
                        .and_then(|date| volume_ma60_to_ma1y_ratio(&dated_volume, date)),
                );
                push_macd_numeric_factors(
                    &mut factors,
                    &dif,
                    &dea,
                    &macd_hist,
                    &derived_dif,
                    &derived_dea,
                    &derived_macd_hist,
                    latest_close,
                );
                push_range_compression(&mut factors, &high, &low, latest_close, 20);
                push_range_compression(&mut factors, &high, &low, latest_close, 40);
                push_abnormal_volume_event_factors(
                    &mut factors,
                    &open,
                    &close,
                    &volume,
                    latest_close,
                );
                push_czsc_factors(&mut factors, history);
            }
            FactorBundle::B2Semantic => {
                push_b2_semantic_factors(
                    &mut factors,
                    history,
                    signal,
                    environment_state,
                    latest_ma60,
                );
            }
            FactorBundle::Ma25Semantic => {
                push_ma25_semantic_factors(&mut factors, history);
            }
        }
    }
    push_latest_db_factor_extras(&mut factors, latest);
    push_stk_factor_pro_factors(&mut factors, latest.map(|row| &row.db_factors));
    push_db_native_schema_aliases(&mut factors, latest_zxdkx);
    factors
}

fn push_latest_db_factor_extras(factors: &mut FactorList, latest: Option<&FactorInputRow>) {
    let Some(latest) = latest else {
        return;
    };
    for period in [144, 220] {
        push_number(
            factors,
            &format!("close_to_rolling_ma{period}_pct"),
            latest
                .db_factors
                .get(&format!("rolling_ma{period}_qfq"))
                .filter(|line| line.is_finite() && **line > 0.0)
                .map(|line| (latest.close / line - 1.0) * 100.0),
        );
    }
    for (key, value) in &latest.db_factors {
        if key == RAW_MARKET_AMOUNT_FACTOR || key.starts_with('_') {
            continue;
        }
        push_number(factors, key, value.is_finite().then_some(*value));
    }
}

fn push_db_native_schema_aliases(factors: &mut FactorList, latest_zxdkx: Option<f64>) {
    for (target, source) in DB_NATIVE_FACTOR_ALIASES {
        push_factor_alias(factors, target, source);
    }
    if !factor_key_exists(factors, "structure_zxdkx") {
        push_number(factors, "structure_zxdkx", latest_zxdkx);
    }
}

const DB_NATIVE_FACTOR_ALIASES: &[(&str, &str)] = &[
    ("structure_box_position_120d_pct", "box_position_120d_pct"),
    (
        "structure_box_mid_position_120d_pct",
        "box_mid_position_120d_pct",
    ),
    ("structure_close_to_120d_max_pct", "close_to_120d_max_pct"),
    ("structure_close_to_120d_min_pct", "close_to_120d_min_pct"),
    (
        "structure_close_to_120d_range_center_pct",
        "close_to_120d_range_center_pct",
    ),
    ("structure_range_width_120d_pct", "range_width_120d_pct"),
    ("structure_range_compression_20d", "range_compression_20d"),
    ("structure_range_compression_40d", "range_compression_40d"),
    ("structure_close_to_ma25_pct", "close_to_ma25_pct"),
    ("structure_low_to_ma25_pct", "low_to_ma25_pct"),
    ("structure_near_ma25_support_flag", "near_ma25_support_flag"),
    ("structure_ma25_slope_5d_pct", "ma25_slope_5d_pct"),
    ("structure_ma_aligned_flag", "ma_aligned_flag"),
    ("structure_close_to_zxdkx_pct", "close_to_zxdkx_pct"),
    ("structure_zxdq_slope_5d_pct", "zxdq_slope_5d_pct"),
    ("structure_zxdkx_slope_5d_pct", "zxdkx_slope_5d_pct"),
    ("macd_state_phase_score", "macd_phase"),
    ("macd_state_daily_phase_type", "daily_macd_phase_type"),
    ("macd_state_daily_wave_index", "daily_macd_wave_index"),
    ("macd_state_daily_wave_stage", "daily_macd_wave_stage"),
    ("macd_state_weekly_phase_type", "weekly_macd_phase_type"),
    ("macd_state_weekly_wave_index", "weekly_macd_wave_index"),
    ("macd_state_weekly_wave_stage", "weekly_macd_wave_stage"),
    (
        "macd_state_weekly_daily_combo_type",
        "weekly_daily_combo_type",
    ),
    (
        "macd_state_daily_rising_initial_flag",
        "daily_rising_initial_flag",
    ),
    ("macd_state_top_divergence_flag", "macd_top_divergence_flag"),
    ("macd_daily_dif_to_close_pct", "macd_dif_to_close_pct"),
    ("macd_daily_dea_to_close_pct", "macd_dea_to_close_pct"),
    ("macd_daily_hist_to_close_pct", "macd_hist_to_close_pct"),
    (
        "macd_daily_hist_delta_to_close_pct",
        "macd_hist_delta_to_close_pct",
    ),
    (
        "macd_daily_hist_slope_3d_to_close_pct",
        "macd_hist_slope_3d_to_close_pct",
    ),
    ("macd_daily_hist_positive_flag", "macd_hist_positive_flag"),
    ("macd_weekly_dea_pctile", "weekly_dea_pctile"),
    ("macd_weekly_hist", "weekly_macd_hist"),
    ("macd_monthly_dea_pctile", "monthly_dea_pctile"),
    ("macd_monthly_hist", "monthly_macd_hist"),
    (
        "volume_event_abnormal_days_ago",
        "abnormal_volume_event_days_ago",
    ),
    (
        "volume_event_abnormal_to_ma20_ratio",
        "abnormal_volume_to_ma20_ratio",
    ),
    ("volume_event_body_pct", "abnormal_event_body_pct"),
    (
        "volume_event_price_to_current_pct",
        "abnormal_event_price_to_current_pct",
    ),
    (
        "volume_event_post_drawdown_pct",
        "post_abnormal_drawdown_pct",
    ),
    (
        "volume_event_redundant_position_pct",
        "abnormal_redundant_position_pct",
    ),
    ("bar_close_position_pct", "latest_bar_position_pct"),
    ("bar_upper_shadow_pct", "upper_shadow_pct"),
    (
        "signal_bullish_engulf_prev_bearish_flag",
        "b2_bullish_engulf_prev_bearish_flag",
    ),
    (
        "signal_bullish_engulf_volume_ratio",
        "b2_bullish_engulf_volume_ratio",
    ),
    ("signal_yang_engulf_ma25_flag", "b2_yang_engulf_ma25"),
];

fn push_factor_alias(factors: &mut FactorList, target: &str, source: &str) {
    if factor_key_exists(factors, target) {
        return;
    }
    let value = latest_factor_value(factors, source).unwrap_or(FactorValue::Missing);
    factors.push((target.to_string(), value));
}

fn factor_key_exists(factors: &FactorList, key: &str) -> bool {
    factors.iter().any(|(existing, _value)| existing == key)
}

fn latest_factor_value(factors: &FactorList, key: &str) -> Option<FactorValue> {
    factors
        .iter()
        .rev()
        .find_map(|(existing, value)| (existing == key).then(|| value.clone()))
}

pub fn record_factor_profile_diagnostics(row: &mut FactorRow, profile: FactorProfile) {
    row.diagnostics.insert(
        "factor_profile".to_string(),
        Value::String(profile.name.to_string()),
    );
    row.diagnostics
        .insert("factor_bundles".to_string(), json!(profile.bundle_names()));
}

fn record_czsc_snapshot_diagnostics(row: &mut FactorRow, latest: Option<&FactorInputRow>) {
    let raw = |key: &str| {
        latest
            .and_then(|value| value.db_factors.get(key))
            .copied()
            .filter(|value| value.is_finite())
    };
    let raw_date = |key: &str| {
        raw(key)
            .map(|value| value as i64)
            .and_then(|days| {
                NaiveDate::from_ymd_opt(1970, 1, 1)?
                    .checked_add_signed(chrono::Duration::days(days))
            })
            .map(|date| date.to_string())
    };
    let snapshot_available = raw("_czsc_snapshot_available") == Some(1.0);
    let status_code = raw("_czsc_status_code").map(|code| code as i32);
    let status = status_code
        .and_then(|code| match code {
            0 => Some("invalid_source_bar"),
            1 => Some("no_finished_bi"),
            2 => Some("insufficient_bis_for_zs"),
            3 => Some("no_valid_zs"),
            4 => Some("ok"),
            _ => None,
        })
        .unwrap_or("missing_snapshot");
    let snapshot_state = if !snapshot_available {
        "missing_snapshot"
    } else {
        match status_code {
            Some(1..=3) => "snapshot_without_structure",
            Some(4) => "structure_available",
            _ => "calculation_error",
        }
    };

    row.diagnostics.insert(
        "czsc_snapshot".to_string(),
        json!({
            "calc_version": "czsc_structure_qfq_min6_r7_v1",
            "available": snapshot_available,
            "snapshot_state": snapshot_state,
            "source_bar_valid": raw("_czsc_source_bar_valid").map(|value| value == 1.0),
            "status": status,
            "last_bi_start_date": raw_date("_czsc_last_bi_start_day"),
            "last_bi_end_date": raw_date("_czsc_last_bi_end_day"),
            "last_bi_high": raw("_czsc_last_bi_high"),
            "last_bi_low": raw("_czsc_last_bi_low"),
            "last_bi_mid": raw("_czsc_last_bi_mid"),
            "latest_zs_start_date": raw_date("_czsc_latest_zs_start_day"),
            "latest_zs_end_date": raw_date("_czsc_latest_zs_end_day"),
            "latest_zs_zg": raw("_czsc_latest_zs_zg"),
            "latest_zs_zd": raw("_czsc_latest_zs_zd"),
            "latest_zs_zz": raw("_czsc_latest_zs_zz"),
            "recent_peak_date": raw_date("_czsc_recent_peak_day"),
            "recent_peak_high": raw("_czsc_recent_peak_high"),
            "post_peak_first_bear_date": raw_date("_czsc_post_peak_first_bear_day"),
            "post_peak_first_bear_open": raw("_czsc_post_peak_first_bear_open"),
            "post_peak_first_bear_high": raw("_czsc_post_peak_first_bear_high"),
            "post_peak_first_bear_low": raw("_czsc_post_peak_first_bear_low"),
            "post_peak_first_bear_close": raw("_czsc_post_peak_first_bear_close"),
            "post_peak_first_bear_missing": raw("_czsc_post_peak_first_bear_missing")
                .map(|value| value == 1.0),
        }),
    );
}

pub fn remove_review_only_factors(row: &mut FactorRow) {
    for key in REVIEW_ONLY_FACTOR_KEYS {
        row.factors.remove(*key);
    }
}

pub fn factor_artifact_dir(runtime_root: &Path, method: Method, artifact_key: &str) -> PathBuf {
    runtime_root
        .join("factors")
        .join(format!("{}.{}", artifact_key, method.as_str()))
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
        candidate_history_rows_by_code(candidate_prepared_rows, &candidate_pick_dates);

    candidates
        .iter()
        .map(|candidate| {
            let profile = factor_profile_for_method(method);
            let mut row = FactorRow::new(candidate.code.clone(), method);
            row.factors.insert(
                "listing_board".to_string(),
                FactorValue::Category(infer_listing_board(candidate.code.as_str()).to_string()),
            );
            row.factors
                .insert("close".to_string(), FactorValue::Number(candidate.close));
            row.factors.insert(
                "turnover_n".to_string(),
                FactorValue::Number(candidate.turnover_n),
            );
            if let Some(signal) = &candidate.signal {
                row.factors
                    .insert("signal".to_string(), FactorValue::Category(signal.clone()));
            }
            if let Some(state) = environment_state {
                row.factors
                    .insert("env".to_string(), FactorValue::Category(state.to_string()));
            }
            let history = rows_by_code
                .get(candidate.code.as_str())
                .cloned()
                .unwrap_or_default();
            let history_factors = history_factor_fields_for_profile(
                profile,
                &history,
                candidate.signal.as_deref(),
                environment_state,
            );
            let history_factor_count = history_factors.len();
            for (key, value) in history_factors {
                row.factors.insert(key, value);
            }
            remove_review_only_factors(&mut row);
            if let Some(market_state_factors) = market_state_by_date.get(&candidate.pick_date) {
                for (key, value) in market_state_factors {
                    row.factors.insert(key.clone(), value.clone());
                }
            }
            record_factor_profile_diagnostics(&mut row, profile);
            record_czsc_snapshot_diagnostics(&mut row, history.last());
            row.diagnostics.insert(
                "factor_source".to_string(),
                Value::String("rust_factor_library".to_string()),
            );
            row.diagnostics.insert(
                "history_source".to_string(),
                Value::String("prepared_cache".to_string()),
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
        })
        .collect()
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

fn candidate_history_rows_by_code<'a>(
    prepared_rows: &[&'a PreparedRow],
    candidate_pick_dates: &BTreeMap<&'a str, NaiveDate>,
) -> BTreeMap<&'a str, Vec<FactorInputRow>> {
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
        .into_iter()
        .map(|(code, rows)| {
            let pick_date = candidate_pick_dates[code];
            let history = rows
                .iter()
                .map(|row| FactorInputRow {
                    trade_date: Some(row.trade_date),
                    open: row.open,
                    high: row.high,
                    low: row.low,
                    close: row.close,
                    volume: row.volume,
                    turnover_n: row.turnover_n,
                    turnover_rate: row.turnover_rate,
                    d: Some(row.d),
                    j: Some(row.j),
                    ma25: row.ma25,
                    ma60: row.ma60,
                    zxdkx: row.zxdkx,
                    zxdq: row.zxdq,
                    dif: Some(row.dif),
                    dea: Some(row.dea),
                    macd_hist: Some(row.macd_hist),
                    db_factors: if row.trade_date == pick_date {
                        row.db_factors.clone()
                    } else {
                        required_history_db_factors(row)
                    },
                })
                .collect();
            (code, history)
        })
        .collect()
}

fn required_history_db_factors(row: &PreparedRow) -> BTreeMap<String, f64> {
    row.db_factors
        .iter()
        .filter(|(key, _)| {
            key.starts_with("_czsc_") || HISTORY_DB_FACTOR_KEYS.contains(&key.as_str())
        })
        .map(|(key, value)| (key.clone(), *value))
        .collect()
}

fn market_state_factors_by_date(rows: &[&PreparedRow]) -> BTreeMap<NaiveDate, FactorList> {
    market_state_factors_by_date_with_accumulators(rows)
}

#[derive(Default)]
struct MarketStateAccumulator {
    pct_changes: Vec<f64>,
    amount_total: f64,
    net_mf_total: f64,
    net_mf_count: usize,
    approx_limit_up_count: usize,
    approx_limit_down_count: usize,
}

impl MarketStateAccumulator {
    fn observe(&mut self, row: &PreparedRow) {
        if let Some(pct_change) = row.chg_d.filter(|value| value.is_finite()) {
            self.pct_changes.push(pct_change);
        }
        if let Some(amount) = market_amount(row).filter(|value| value.is_finite()) {
            self.amount_total += amount;
        }
        if let Some(net_mf) = row
            .db_factors
            .get("net_mf_amount_to_amount_pct")
            .copied()
            .filter(|value| value.is_finite())
        {
            self.net_mf_total += net_mf;
            self.net_mf_count += 1;
        }
        if near_limit_factor(row, "dist_to_up_limit_pct") {
            self.approx_limit_up_count += 1;
        }
        if near_limit_factor(row, "dist_to_down_limit_pct") {
            self.approx_limit_down_count += 1;
        }
    }
}

/// 增量市场状态聚合器：逐行喂入 `PreparedRow`，最后产出按交易日聚合的市场状态因子。
///
/// 它与 [`market_state_factors_by_date`] 使用完全相同的聚合逻辑，因此流式路径无需保留
/// 全市场窗口行也能得到与全量路径一致的结果。
#[derive(Default)]
pub struct MarketStateByDateAccumulator {
    accumulators: BTreeMap<NaiveDate, MarketStateAccumulator>,
}

impl MarketStateByDateAccumulator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn observe_row(&mut self, row: &PreparedRow) {
        self.accumulators
            .entry(row.trade_date)
            .or_default()
            .observe(row);
    }

    pub fn finish(&self) -> BTreeMap<NaiveDate, FactorList> {
        market_state_factors_from_accumulators(&self.accumulators)
    }

    pub fn market_state_for_date(&self, pick_date: NaiveDate) -> Option<String> {
        let accumulator = self.accumulators.get(&pick_date);
        let pct_changes = accumulator
            .map(|accumulator| accumulator.pct_changes.clone())
            .unwrap_or_default();
        crate::environment::market_state_from_pct_changes(accumulator.is_some(), pct_changes)
    }
}

fn market_state_factors_by_date_with_accumulators(
    rows: &[&PreparedRow],
) -> BTreeMap<NaiveDate, FactorList> {
    let mut accumulator = MarketStateByDateAccumulator::new();
    for row in rows.iter().copied() {
        accumulator.observe_row(row);
    }
    accumulator.finish()
}

fn market_state_factors_from_accumulators(
    accumulators: &BTreeMap<NaiveDate, MarketStateAccumulator>,
) -> BTreeMap<NaiveDate, FactorList> {
    let amount_ma5_by_date = market_amount_ma5_ratio_by_date(accumulators);
    accumulators
        .iter()
        .map(|(trade_date, accumulator)| {
            let mut factors = Vec::new();
            let count = accumulator.pct_changes.len() as f64;
            push_number(
                &mut factors,
                "market_up_ratio",
                ratio_count(
                    accumulator
                        .pct_changes
                        .iter()
                        .filter(|value| **value > 0.0)
                        .count(),
                    count,
                ),
            );
            push_number(
                &mut factors,
                "market_ge5_ratio",
                ratio_count(
                    accumulator
                        .pct_changes
                        .iter()
                        .filter(|value| **value >= 5.0)
                        .count(),
                    count,
                ),
            );
            push_number(
                &mut factors,
                "market_le_minus5_ratio",
                ratio_count(
                    accumulator
                        .pct_changes
                        .iter()
                        .filter(|value| **value <= -5.0)
                        .count(),
                    count,
                ),
            );
            push_number(
                &mut factors,
                "market_median_pct_chg",
                median(accumulator.pct_changes.clone()),
            );
            push_number(
                &mut factors,
                "market_amount_ma5_ratio",
                amount_ma5_by_date.get(trade_date).copied().flatten(),
            );
            push_number(
                &mut factors,
                "market_net_mf_to_amount_pct",
                mean_totals(accumulator.net_mf_total, accumulator.net_mf_count),
            );
            push_number(
                &mut factors,
                "market_approx_limit_up_count",
                Some(accumulator.approx_limit_up_count as f64),
            );
            push_number(
                &mut factors,
                "market_approx_limit_down_count",
                Some(accumulator.approx_limit_down_count as f64),
            );
            (*trade_date, factors)
        })
        .collect()
}

fn market_amount_ma5_ratio_by_date(
    accumulators: &BTreeMap<NaiveDate, MarketStateAccumulator>,
) -> BTreeMap<NaiveDate, Option<f64>> {
    let daily_amounts = accumulators
        .iter()
        .map(|(trade_date, accumulator)| (*trade_date, accumulator.amount_total))
        .collect::<Vec<_>>();
    let mut ratios = BTreeMap::new();
    for idx in 0..daily_amounts.len() {
        let (trade_date, amount) = daily_amounts[idx];
        let start = idx.saturating_sub(4);
        let window = &daily_amounts[start..=idx];
        let base = window.iter().map(|(_date, amount)| *amount).sum::<f64>() / window.len() as f64;
        ratios.insert(
            trade_date,
            (base != 0.0 && amount.is_finite() && base.is_finite()).then_some(amount / base),
        );
    }
    ratios
}

fn market_amount(row: &PreparedRow) -> Option<f64> {
    row.db_factors
        .get(RAW_MARKET_AMOUNT_FACTOR)
        .copied()
        .filter(|value| value.is_finite())
        .or_else(|| {
            let amount = ((row.open + row.close) / 2.0) * row.volume;
            amount.is_finite().then_some(amount)
        })
}

fn ratio_count(numerator: usize, denominator: f64) -> Option<f64> {
    (denominator > 0.0).then_some(numerator as f64 / denominator)
}

fn median(mut values: Vec<f64>) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    if values.len() % 2 == 0 {
        Some((values[mid - 1] + values[mid]) / 2.0)
    } else {
        Some(values[mid])
    }
}

fn mean_totals(total: f64, count: usize) -> Option<f64> {
    (count > 0).then_some(total / count as f64)
}

fn near_limit_factor(row: &PreparedRow, key: &str) -> bool {
    row.db_factors
        .get(key)
        .is_some_and(|value| value.is_finite() && *value <= 0.2)
}

pub fn write_factor_artifact(
    runtime_root: &Path,
    method: Method,
    artifact_key: &str,
    rows: &[FactorRow],
    candidate_artifact: Option<&Path>,
) -> anyhow::Result<PathBuf> {
    write_factor_artifact_with_db_data_gaps(
        runtime_root,
        method,
        artifact_key,
        rows,
        candidate_artifact,
        &BTreeMap::new(),
    )
}

pub fn write_factor_artifact_with_db_data_gaps(
    runtime_root: &Path,
    method: Method,
    artifact_key: &str,
    rows: &[FactorRow],
    candidate_artifact: Option<&Path>,
    db_data_gaps: &BTreeMap<String, DbDataGap>,
) -> anyhow::Result<PathBuf> {
    let dir = factor_artifact_dir(runtime_root, method, artifact_key);
    std::fs::create_dir_all(&dir)?;
    let factors_path = dir.join("factors.json");
    let manifest_path = dir.join("manifest.json");
    write_pretty_json_file(
        &factors_path,
        &FactorArtifactFile {
            artifact_version: FACTOR_ARTIFACT_VERSION,
            method: method.as_str(),
            artifact_key,
            factor_library_version: FACTOR_LIBRARY_VERSION,
            rows,
        },
    )?;
    write_pretty_json_file(
        &manifest_path,
        &FactorManifestFile {
            artifact_version: FACTOR_ARTIFACT_VERSION,
            method: method.as_str(),
            artifact_key,
            factor_library_version: FACTOR_LIBRARY_VERSION,
            factor_source: "rust_factor_library",
            candidate_artifact: candidate_artifact.map(|path| path.to_string_lossy()),
            row_count: rows.len(),
            db_data_gaps,
        },
    )?;
    Ok(dir)
}

fn write_pretty_json_file<T: Serialize>(path: &Path, value: &T) -> anyhow::Result<()> {
    let file = File::create(path)?;
    let writer = BufWriter::new(file);
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"  ");
    let mut serializer = serde_json::Serializer::with_formatter(writer, formatter);
    value.serialize(&mut serializer)?;
    serializer.into_inner().flush()?;
    Ok(())
}

struct FactorArtifactFile<'a> {
    artifact_version: u32,
    method: &'a str,
    artifact_key: &'a str,
    factor_library_version: &'static str,
    rows: &'a [FactorRow],
}

struct FactorManifestFile<'a> {
    artifact_version: u32,
    method: &'a str,
    artifact_key: &'a str,
    factor_library_version: &'static str,
    factor_source: &'static str,
    candidate_artifact: Option<Cow<'a, str>>,
    row_count: usize,
    db_data_gaps: &'a BTreeMap<String, DbDataGap>,
}

struct SortedFactorRows<'a>(&'a [FactorRow]);

struct SortedFactorRow<'a>(&'a FactorRow);

impl Serialize for FactorArtifactFile<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let mut map = serializer.serialize_map(Some(5))?;
        map.serialize_entry("artifact_key", self.artifact_key)?;
        map.serialize_entry("artifact_version", &self.artifact_version)?;
        map.serialize_entry("factor_library_version", self.factor_library_version)?;
        map.serialize_entry("method", self.method)?;
        map.serialize_entry("rows", &SortedFactorRows(self.rows))?;
        map.end()
    }
}

impl Serialize for FactorManifestFile<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let membership_sources = BTreeMap::from([("sw_l2", SW_L2_MEMBERSHIP_SOURCE)]);
        let mut map =
            serializer.serialize_map(Some(if self.db_data_gaps.is_empty() { 8 } else { 9 }))?;
        map.serialize_entry("artifact_key", self.artifact_key)?;
        map.serialize_entry("artifact_version", &self.artifact_version)?;
        map.serialize_entry("candidate_artifact", &self.candidate_artifact)?;
        map.serialize_entry("factor_library_version", self.factor_library_version)?;
        map.serialize_entry("factor_source", self.factor_source)?;
        map.serialize_entry("membership_sources", &membership_sources)?;
        map.serialize_entry("method", self.method)?;
        map.serialize_entry("row_count", &self.row_count)?;
        if !self.db_data_gaps.is_empty() {
            map.serialize_entry("db_data_gaps", self.db_data_gaps)?;
        }
        map.end()
    }
}

impl Serialize for SortedFactorRows<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for row in self.0 {
            seq.serialize_element(&SortedFactorRow(row))?;
        }
        seq.end()
    }
}

impl Serialize for SortedFactorRow<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let row = self.0;
        let mut map = serializer.serialize_map(Some(4))?;
        map.serialize_entry("code", &row.code)?;
        map.serialize_entry("diagnostics", &row.diagnostics)?;
        map.serialize_entry("factors", &row.factors)?;
        map.serialize_entry("method", &row.method)?;
        map.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, NaiveDate};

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

        let history = candidate_history_rows_by_code(&prepared_refs, &candidate_pick_dates)
            .remove("000001.SZ")
            .unwrap();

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
