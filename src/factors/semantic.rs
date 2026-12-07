#[cfg(test)]
use chrono::{Days, NaiveDate};

use crate::factors::history::StockHistoryView;
use crate::factors::ma::push_b2_long_trend_factors;
#[cfg(test)]
use crate::factors::macd::macd_lines;
use crate::factors::macd::push_b2_period_macd_factors_from_view;
use crate::factors::macd_trend_state::{
    MacdTrendState, classify_daily_macd_trend_from_lines,
    classify_weekly_macd_trend_from_dated_closes, is_constructive_macd_trend_combo,
    map_b2_macd_phase_score,
};
use crate::factors::price_position::{latest_bar_position_ratio, push_latest_upper_shadow_factor};
#[cfg(test)]
use crate::factors::series::rolling_mean_series;
use crate::factors::series::{FactorList, pct_change, push_category, push_number};
use crate::factors::types::{FactorInputRow, FactorValue};
#[cfg(test)]
use crate::factors::zx::zx_lines;
#[cfg(test)]
use crate::model::PreparedRow;

pub fn push_b2_semantic_factors(
    factors: &mut FactorList,
    history: &[FactorInputRow],
    environment_state: Option<&str>,
    latest_ma60: Option<f64>,
) {
    let view = StockHistoryView::from_input_rows(history);
    push_b2_semantic_factors_from_view(factors, &view, environment_state, latest_ma60);
}

pub(crate) fn push_b2_semantic_factors_from_view(
    factors: &mut FactorList,
    history: &StockHistoryView<'_>,
    environment_state: Option<&str>,
    latest_ma60: Option<f64>,
) {
    push_b2_rdagent_rank_factors_from_view(factors, history, latest_ma60);
    push_b2_review_factors_from_view(factors, history, environment_state);
}

pub fn push_ma25_semantic_factors(factors: &mut FactorList, history: &[FactorInputRow]) {
    let view = StockHistoryView::from_input_rows(history);
    push_ma25_semantic_factors_from_view(factors, &view);
}

pub(crate) fn push_ma25_semantic_factors_from_view(
    factors: &mut FactorList,
    history: &StockHistoryView<'_>,
) {
    if history.is_empty() {
        return;
    }

    let (daily_trend, weekly_trend) = classify_daily_and_weekly_trends(history);
    push_rank_runtime_common_factors_with_trends(factors, history, &daily_trend, &weekly_trend);

    push_number(
        factors,
        "ma25_daily_macd_wave_index",
        Some(daily_trend.metrics.state_machine_wave_index as f64),
    );
    push_number(
        factors,
        "ma25_weekly_macd_wave_index",
        Some(weekly_trend.metrics.state_machine_wave_index as f64),
    );
    push_bool(
        factors,
        "ma25_daily_macd_rising_initial_flag",
        daily_trend.is_rising_initial,
    );
    push_bool(
        factors,
        "ma25_weekly_macd_rising_initial_flag",
        weekly_trend.is_rising_initial,
    );
    push_bool(
        factors,
        "ma25_daily_macd_top_divergence_flag",
        daily_trend.is_top_divergence,
    );
    push_bool(
        factors,
        "ma25_weekly_macd_top_divergence_flag",
        weekly_trend.is_top_divergence,
    );
    push_bool(
        factors,
        "ma25_weekly_daily_constructive_combo_flag",
        is_constructive_macd_trend_combo(&weekly_trend, &daily_trend),
    );
    push_category(
        factors,
        "macd_state_daily_phase_type",
        daily_trend.phase.clone(),
    );
    push_number(
        factors,
        "macd_state_daily_wave_index",
        Some(daily_trend.metrics.state_machine_wave_index as f64),
    );
    push_category(
        factors,
        "macd_state_daily_wave_stage",
        daily_trend.wave_stage.clone(),
    );
    push_category(
        factors,
        "macd_state_weekly_phase_type",
        weekly_trend.phase.clone(),
    );
    push_number(
        factors,
        "macd_state_weekly_wave_index",
        Some(weekly_trend.metrics.state_machine_wave_index as f64),
    );
    push_category(
        factors,
        "macd_state_weekly_wave_stage",
        weekly_trend.wave_stage.clone(),
    );
    push_category(
        factors,
        "macd_state_weekly_daily_combo_type",
        format!(
            "{}:{}|{}:{}",
            weekly_trend.phase,
            weekly_trend.metrics.state_machine_wave_index,
            daily_trend.phase,
            daily_trend.metrics.state_machine_wave_index
        ),
    );
    push_ma25_bullish_engulfing_factors_from_view(factors, history);
}

pub fn push_rank_runtime_common_factors(factors: &mut FactorList, history: &[FactorInputRow]) {
    if history.is_empty() {
        return;
    }
    let view = StockHistoryView::from_input_rows(history);
    let (daily_trend, weekly_trend) = classify_daily_and_weekly_trends(&view);
    push_rank_runtime_common_factors_with_trends(factors, &view, &daily_trend, &weekly_trend);
}

fn classify_daily_and_weekly_trends(
    history: &StockHistoryView<'_>,
) -> (MacdTrendState, MacdTrendState) {
    let (dif, dea) = history.resolved_dif_dea();
    let daily_trend = classify_daily_macd_trend_from_lines(dif, dea);
    let dated_closes = history.dated_closes_or_synthetic();
    let weekly_trend = classify_weekly_macd_trend_from_dated_closes(&dated_closes);
    (daily_trend, weekly_trend)
}

fn push_rank_runtime_common_factors_with_trends(
    factors: &mut FactorList,
    history: &StockHistoryView<'_>,
    daily_trend: &MacdTrendState,
    weekly_trend: &MacdTrendState,
) {
    push_bool(
        factors,
        "daily_rising_initial_flag",
        daily_trend.is_rising_initial,
    );
    push_bool(
        factors,
        "macd_top_divergence_flag",
        weekly_trend.is_top_divergence || daily_trend.is_top_divergence,
    );

    let close = history.close();
    let high = history.high();
    let low = history.low();
    let volume = history.volume();
    let ma25 = history.ma25();
    let zxdkx = history.zxdkx();

    let latest_close = close.last().copied();
    let latest_low = low.last().copied();
    let latest_ma25 = ma25.last().copied().flatten();
    let latest_zxdkx = zxdkx.last().copied().flatten();
    let previous_close = close.iter().rev().nth(1).copied();
    let previous_volume = volume.iter().rev().nth(1).copied();
    let previous_ma25 = ma25.iter().rev().nth(1).copied().flatten();
    let previous_zxdkx = zxdkx.iter().rev().nth(1).copied().flatten();
    let latest_zxdkx_for_model = latest_zxdkx.or(latest_ma25).or(latest_close);
    let previous_zxdkx_for_model = previous_zxdkx.or(previous_ma25).or(previous_close);
    let recent_high_120 = max_tail(high, 120);
    let recent_low_120 = min_tail(low, 120);
    push_number(
        factors,
        "close_to_zxdkx_pct",
        pct_change_option(latest_close, latest_zxdkx_for_model).or(Some(0.0)),
    );
    push_number(
        factors,
        "ma25_to_zxdkx_pct",
        pct_change_option(latest_ma25.or(latest_close), latest_zxdkx_for_model).or(Some(0.0)),
    );
    push_number(
        factors,
        "zxdkx_slope_5d_pct",
        tail_slope_pct(zxdkx, 5)
            .or_else(|| tail_slope_pct(ma25, 5))
            .or(Some(0.0)),
    );
    push_optional_bool(
        factors,
        "near_ma25_support_flag",
        latest_low
            .zip(latest_ma25)
            .map(|(low, ma25)| low <= ma25 * 1.03),
    );
    push_optional_bool(
        factors,
        "ma_aligned_flag",
        latest_close
            .zip(latest_ma25.zip(latest_zxdkx_for_model))
            .map(|(close, (ma25, zxdkx))| close >= ma25 && ma25 >= zxdkx),
    );
    push_optional_bool(
        factors,
        "zxdkx_up_1d_flag",
        latest_zxdkx_for_model
            .zip(previous_zxdkx_for_model)
            .map(|(latest, previous)| latest >= previous),
    );
    push_number(
        factors,
        "breakout_distance_120d_pct",
        pct_change_option(latest_close, recent_high_120),
    );
    push_number(
        factors,
        "range_floor_distance_120d_pct",
        pct_change_option(latest_close, recent_low_120),
    );
    push_number(
        factors,
        "range_compression_40d",
        range_compression_pct(high, low, latest_close, 40).or(Some(0.0)),
    );
    push_number(
        factors,
        "abnormal_volume_to_ma20_ratio",
        abnormal_volume_to_ma20_ratio(volume).or(Some(0.0)),
    );
    push_optional_bool(
        factors,
        "price_up_1d_flag",
        latest_close
            .zip(previous_close)
            .map(|(latest, previous)| latest > previous),
    );
    push_optional_bool(
        factors,
        "volume_up_1d_flag",
        volume
            .last()
            .copied()
            .zip(previous_volume)
            .map(|(latest, previous)| latest > previous),
    );
}

fn push_ma25_bullish_engulfing_factors_from_view(
    factors: &mut FactorList,
    history: &StockHistoryView<'_>,
) {
    let len = history.len();
    let (bullish_engulf, volume_ratio) = if len >= 2 {
        let prev_open = history.row_open(len - 2);
        let prev_close = history.row_close(len - 2);
        let prev_vol = history.row_volume(len - 2);
        let latest_open = history.row_open(len - 1);
        let latest_close = history.row_close(len - 1);
        let latest_vol = history.row_volume(len - 1);
        let engulf = prev_close < prev_open
            && latest_close > latest_open
            && latest_open <= prev_close
            && latest_close >= prev_open;
        let ratio = (prev_vol > 0.0).then_some(latest_vol / prev_vol);
        (engulf, ratio)
    } else {
        (false, None)
    };
    let volume_bullish_engulf = bullish_engulf && volume_ratio.is_some_and(|ratio| ratio > 1.0);

    push_bool(
        factors,
        "ma25_bullish_engulf_prev_bearish_flag",
        bullish_engulf,
    );
    push_bool(
        factors,
        "ma25_volume_bullish_engulf_prev_bearish_flag",
        volume_bullish_engulf,
    );
    push_number(factors, "ma25_bullish_engulf_volume_ratio", volume_ratio);
}

fn push_b2_rdagent_rank_factors_from_view(
    factors: &mut FactorList,
    history: &StockHistoryView<'_>,
    latest_ma60: Option<f64>,
) {
    if history.is_empty() {
        return;
    }
    let close = history.close();
    let latest_close = history.latest_close();
    let latest_high = history.latest_high();
    let latest_low = history.latest_low();

    push_number(factors, "D", history.latest_d());
    push_number(
        factors,
        "bar_close_position",
        latest_bar_position_ratio(latest_close, latest_low, latest_high),
    );
    push_b2_long_trend_factors(factors, close, latest_close, latest_ma60);
    push_latest_upper_shadow_factor(factors, latest_high, latest_close);
    push_b2_period_macd_factors_from_view(factors, history);
    push_b2_bullish_engulfing_factors_from_view(factors, history);
}

fn push_b2_bullish_engulfing_factors_from_view(
    factors: &mut FactorList,
    history: &StockHistoryView<'_>,
) {
    let len = history.len();
    let (bullish_engulf, volume_ratio, latest_open, latest_close) = if len >= 2 {
        let prev_open = history.row_open(len - 2);
        let prev_close = history.row_close(len - 2);
        let prev_vol = history.row_volume(len - 2);
        let latest_open = history.row_open(len - 1);
        let latest_close = history.row_close(len - 1);
        let latest_vol = history.row_volume(len - 1);
        let engulf = prev_close < prev_open
            && latest_close > latest_open
            && latest_open <= prev_close
            && latest_close >= prev_open;
        let ratio = (prev_vol > 0.0).then_some(latest_vol / prev_vol);
        (engulf, ratio, Some(latest_open), Some(latest_close))
    } else if len == 1 {
        (
            false,
            None,
            Some(history.row_open(0)),
            Some(history.row_close(0)),
        )
    } else {
        (false, None, None, None)
    };
    let volume_bullish_engulf = bullish_engulf && volume_ratio.is_some_and(|ratio| ratio > 1.0);
    let latest_ma25 = history.ma25().last().copied().flatten();
    let above_ma25 = latest_close
        .zip(latest_ma25)
        .is_some_and(|(close, ma25)| close > ma25);
    let ma25_volume_bullish_engulf = volume_bullish_engulf && above_ma25;
    let body_pct = pct_change(latest_close, latest_open);
    let strength = match (ma25_volume_bullish_engulf, body_pct, volume_ratio) {
        (true, Some(body_pct), Some(volume_ratio)) => {
            Some(body_pct.max(0.0) * volume_ratio.max(0.0).ln_1p())
        }
        _ => Some(0.0),
    };

    push_bool(
        factors,
        "b2_bullish_engulf_prev_bearish_flag",
        bullish_engulf,
    );
    push_bool(
        factors,
        "b2_volume_bullish_engulf_prev_bearish_flag",
        volume_bullish_engulf,
    );
    push_number(factors, "b2_bullish_engulf_volume_ratio", volume_ratio);
    push_bool(factors, "b2_yang_engulf_ma25", ma25_volume_bullish_engulf);
    push_number(
        factors,
        "b2_yang_engulf_ma25_vol_ratio",
        ma25_volume_bullish_engulf
            .then_some(volume_ratio)
            .flatten()
            .or(Some(0.0)),
    );
    push_number(factors, "b2_yang_engulf_ma25_strength", strength);
}

fn push_b2_review_factors_from_view(
    factors: &mut FactorList,
    history: &StockHistoryView<'_>,
    environment_state: Option<&str>,
) {
    if history.is_empty() {
        return;
    }

    let profile_state = normalized_environment_state(environment_state);
    let (daily_trend, weekly_trend) = classify_daily_and_weekly_trends(history);

    let macd_phase =
        map_b2_macd_phase_score(history.len(), &weekly_trend, &daily_trend, profile_state);

    push_number(factors, "macd_phase", Some(macd_phase));
    push_category(factors, "daily_macd_phase_type", daily_trend.phase.clone());
    push_number(
        factors,
        "daily_macd_wave_index",
        Some(daily_trend.metrics.state_machine_wave_index as f64),
    );
    push_category(
        factors,
        "daily_macd_wave_stage",
        daily_trend.wave_stage.clone(),
    );
    push_category(
        factors,
        "weekly_macd_phase_type",
        weekly_trend.phase.clone(),
    );
    push_number(
        factors,
        "weekly_macd_wave_index",
        Some(weekly_trend.metrics.state_machine_wave_index as f64),
    );
    push_category(
        factors,
        "weekly_macd_wave_stage",
        weekly_trend.wave_stage.clone(),
    );
    push_category(
        factors,
        "weekly_daily_combo_type",
        format!(
            "{}:{}|{}:{}",
            weekly_trend.phase,
            weekly_trend.metrics.state_machine_wave_index,
            daily_trend.phase,
            daily_trend.metrics.state_machine_wave_index
        ),
    );
    push_bool(
        factors,
        "daily_rising_initial_flag",
        daily_trend.is_rising_initial,
    );
    push_bool(
        factors,
        "macd_top_divergence_flag",
        weekly_trend.is_top_divergence || daily_trend.is_top_divergence,
    );
}

#[cfg(test)]
fn prepared_rows(history: &[FactorInputRow]) -> Vec<PreparedRow> {
    let close = history.iter().map(|row| row.close).collect::<Vec<_>>();
    let (derived_dif, derived_dea, derived_hist) = macd_lines(&close);
    let (derived_zxdq, derived_zxdkx) = zx_lines(&close);
    let derived_ma25 = rolling_mean_series(&close, 25, 25);
    let derived_ma60 = rolling_mean_series(&close, 60, 60);
    let derived_ma144 = rolling_mean_series(&close, 144, 144);
    history
        .iter()
        .enumerate()
        .map(|(idx, row)| PreparedRow {
            ts_code: String::new(),
            trade_date: row.trade_date.unwrap_or_else(|| {
                NaiveDate::from_ymd_opt(1970, 1, 1)
                    .unwrap()
                    .checked_add_days(Days::new(idx as u64))
                    .unwrap()
            }),
            open: row.open,
            high: row.high,
            low: row.low,
            close: row.close,
            volume: row.volume,
            turnover_n: row.turnover_n,
            turnover_rate: row.turnover_rate,
            k: 0.0,
            d: 0.0,
            j: row.j.unwrap_or(0.0),
            zxdq: Some(row.zxdq.unwrap_or(derived_zxdq[idx])),
            zxdkx: row.zxdkx.or(derived_zxdkx[idx]),
            dif: row.dif.unwrap_or(derived_dif[idx]),
            dea: row.dea.unwrap_or(derived_dea[idx]),
            macd_hist: row.macd_hist.unwrap_or(derived_hist[idx]),
            ma25: row.ma25.or(derived_ma25[idx]),
            ma60: derived_ma60[idx],
            ma144: derived_ma144[idx],
            chg_d: None,
            weekly_ma_bull: false,
            max_vol_not_bearish: false,
            v_shrink: false,
            safe_mode: false,
            lt_filter: false,
            db_factors: row.db_factors.clone(),
        })
        .collect()
}

fn normalized_environment_state(value: Option<&str>) -> &str {
    match value
        .unwrap_or("neutral")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "weak" => "weak",
        "strong" => "strong",
        _ => "neutral",
    }
}

fn push_bool(factors: &mut FactorList, key: &str, value: bool) {
    factors.push((key.to_string(), FactorValue::Bool(value)));
}

fn push_optional_bool(factors: &mut FactorList, key: &str, value: Option<bool>) {
    factors.push((
        key.to_string(),
        value.map_or(FactorValue::Missing, FactorValue::Bool),
    ));
}

fn max_tail(values: &[f64], len: usize) -> Option<f64> {
    values
        .iter()
        .rev()
        .take(len)
        .copied()
        .filter(|value| value.is_finite())
        .fold(None, |acc: Option<f64>, value| {
            Some(acc.map_or(value, |current| current.max(value)))
        })
}

fn min_tail(values: &[f64], len: usize) -> Option<f64> {
    values
        .iter()
        .rev()
        .take(len)
        .copied()
        .filter(|value| value.is_finite())
        .fold(None, |acc: Option<f64>, value| {
            Some(acc.map_or(value, |current| current.min(value)))
        })
}

fn range_compression_pct(
    high: &[f64],
    low: &[f64],
    latest_close: Option<f64>,
    window: usize,
) -> Option<f64> {
    if high.len() < window || low.len() < window {
        return None;
    }
    let max_high = high[high.len() - window..]
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    let min_low = low[low.len() - window..]
        .iter()
        .copied()
        .fold(f64::INFINITY, f64::min);
    latest_close.and_then(|close| (close != 0.0).then_some((max_high - min_low) / close * 100.0))
}

fn mean_tail(values: &[f64], window: usize) -> Option<f64> {
    if values.len() < window || window == 0 {
        return None;
    }
    let tail = &values[values.len() - window..];
    Some(tail.iter().sum::<f64>() / window as f64)
}

fn abnormal_volume_to_ma20_ratio(volume: &[f64]) -> Option<f64> {
    if volume.is_empty() {
        return None;
    }
    let event_start = volume.len().saturating_sub(90);
    let (event_offset, event_volume) = volume[event_start..]
        .iter()
        .copied()
        .enumerate()
        .max_by(|left, right| left.1.total_cmp(&right.1))?;
    let event_idx = event_start + event_offset;
    if event_idx + 1 < 20 {
        return None;
    }
    let ma20 = mean_tail(&volume[event_idx + 1 - 20..=event_idx], 20)?;
    ratio_option(Some(event_volume), Some(ma20))
}

fn ratio_option(current: Option<f64>, base: Option<f64>) -> Option<f64> {
    match (current, base) {
        (Some(current), Some(base)) if base != 0.0 => Some(current / base),
        _ => None,
    }
}

fn pct_change_option(current: Option<f64>, base: Option<f64>) -> Option<f64> {
    ratio_option(current, base).map(|ratio| (ratio - 1.0) * 100.0)
}

fn tail_slope_pct(values: &[Option<f64>], periods: usize) -> Option<f64> {
    let filtered = values.iter().copied().flatten().collect::<Vec<_>>();
    if filtered.len() <= periods {
        return None;
    }
    let previous = filtered[filtered.len() - periods - 1];
    let latest = filtered[filtered.len() - 1];
    if previous == 0.0 {
        None
    } else {
        Some((latest / previous - 1.0) * 100.0)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use chrono::{Duration, NaiveDate};

    use super::*;
    use crate::factors::macd_trend_state::{classify_daily_macd_trend, classify_weekly_macd_trend};

    fn push_b2_review_factors(
        factors: &mut FactorList,
        history: &[FactorInputRow],
        environment_state: Option<&str>,
    ) {
        let view = StockHistoryView::from_input_rows(history);
        push_b2_review_factors_from_view(factors, &view, environment_state);
    }

    fn wave_history(days: usize) -> Vec<FactorInputRow> {
        let start = NaiveDate::from_ymd_opt(2025, 1, 1).unwrap();
        (0..days)
            .map(|index| {
                let close = 20.0 + (index as f64 / 9.0).sin() * 3.0 + index as f64 * 0.02;
                FactorInputRow {
                    trade_date: Some(start + Duration::days(index as i64)),
                    open: close - 0.2,
                    high: close + 0.5,
                    low: close - 0.5,
                    close,
                    volume: 1000.0 + index as f64,
                    turnover_n: 12.0,
                    turnover_rate: Some(0.2),
                    d: None,
                    j: None,
                    ma25: None,
                    ma60: None,
                    zxdkx: None,
                    zxdq: None,
                    dif: None,
                    dea: None,
                    macd_hist: None,
                    db_factors: BTreeMap::new(),
                }
            })
            .collect()
    }

    fn find_value<'a>(factors: &'a FactorList, key: &str) -> Option<&'a FactorValue> {
        factors
            .iter()
            .rev()
            .find_map(|(existing, value)| (existing == key).then_some(value))
    }

    #[test]
    fn ma25_bundle_exports_weekly_macd_state_matching_weekly_classifier() {
        let history = wave_history(400);
        let mut factors = FactorList::new();

        push_ma25_semantic_factors(&mut factors, &history);

        let expected = classify_weekly_macd_trend(&prepared_rows(&history));
        assert_eq!(
            find_value(&factors, "macd_state_weekly_phase_type"),
            Some(&FactorValue::Category(expected.phase.clone()))
        );
        assert_eq!(
            find_value(&factors, "macd_state_weekly_wave_index"),
            Some(&FactorValue::Number(
                expected.metrics.state_machine_wave_index as f64
            ))
        );
        assert_eq!(
            find_value(&factors, "macd_state_weekly_wave_stage"),
            Some(&FactorValue::Category(expected.wave_stage.clone()))
        );
        assert!(matches!(
            find_value(&factors, "macd_state_weekly_daily_combo_type"),
            Some(FactorValue::Category(combo)) if !combo.is_empty()
        ));
    }

    #[test]
    fn ma25_bundle_exports_daily_macd_state_matching_daily_classifier() {
        let history = wave_history(400);
        let mut factors = FactorList::new();

        push_ma25_semantic_factors(&mut factors, &history);

        let expected = classify_daily_macd_trend(&prepared_rows(&history));
        assert_eq!(
            find_value(&factors, "macd_state_daily_phase_type"),
            Some(&FactorValue::Category(expected.phase.clone()))
        );
        assert_eq!(
            find_value(&factors, "macd_state_daily_wave_index"),
            Some(&FactorValue::Number(
                expected.metrics.state_machine_wave_index as f64
            ))
        );
        assert_eq!(
            find_value(&factors, "macd_state_daily_wave_stage"),
            Some(&FactorValue::Category(expected.wave_stage.clone()))
        );
    }

    #[test]
    fn b2_review_factors_keep_unadjusted_macd_phase_without_legacy_scores() {
        let history = wave_history(400);
        let prepared = prepared_rows(&history);
        let weekly_trend = classify_weekly_macd_trend(&prepared);
        let daily_trend = classify_daily_macd_trend(&prepared);
        let expected_macd_phase =
            map_b2_macd_phase_score(prepared.len(), &weekly_trend, &daily_trend, "weak");
        let mut factors = FactorList::new();

        push_b2_review_factors(&mut factors, &history, Some("weak"));

        assert_eq!(
            find_value(&factors, "macd_phase"),
            Some(&FactorValue::Number(expected_macd_phase))
        );
        for removed in [
            "trend_structure",
            "price_position",
            "previous_abnormal_move",
            "signal_type",
        ] {
            assert!(
                find_value(&factors, removed).is_none(),
                "unexpected {removed}"
            );
        }
    }
}
