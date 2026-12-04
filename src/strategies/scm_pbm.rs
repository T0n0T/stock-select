use std::collections::BTreeMap;

use chrono::{Datelike, NaiveDate};

use crate::indicators::macd;
use crate::model::{Candidate, PreparedRow};
use crate::strategies::{
    StrategyOutput, group_refs_by_symbol, monthly_asof_closes, sort_candidates, weekly_asof_closes,
};

const MA25_PATH_LOOKBACK: usize = 20;
const MA25_SCM_MIN_ABOVE: usize = 16;
const MA25_SCM_RECENT_LOOKBACK: usize = 10;
const MA25_SCM_MIN_RECENT_ABOVE: usize = 8;
const PBM_CROSS_WINDOW: usize = 0;
const PBM_MIN_BELOW_RUN: usize = 3;
const PBM_MIN_WASHOUT_DEPTH_PCT: f64 = 3.0;
const WEEKLY_VOLUME_LOOKBACK: usize = 10;

#[derive(Clone, Copy)]
enum MethodKind {
    Scm,
    Pbm,
}

impl MethodKind {
    fn method_name(self) -> &'static str {
        match self {
            Self::Scm => "scm",
            Self::Pbm => "pbm",
        }
    }

    fn signal(self) -> &'static str {
        match self {
            Self::Scm => "SCM",
            Self::Pbm => "PBM",
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Ma25Setup {
    ScmPullback,
    PbmCross {
        below_run: usize,
        washout_depth_pct: f64,
    },
    Neither,
}

impl Ma25Setup {
    fn failure_stat_for(self, method: MethodKind) -> Option<&'static str> {
        match (method, self) {
            (MethodKind::Scm, Self::ScmPullback) => None,
            (MethodKind::Scm, _) => Some("fail_scm_setup"),
            (
                MethodKind::Pbm,
                Self::PbmCross {
                    below_run,
                    washout_depth_pct,
                },
            ) => {
                if below_run < PBM_MIN_BELOW_RUN {
                    Some("fail_pbm_below_run")
                } else if washout_depth_pct > -PBM_MIN_WASHOUT_DEPTH_PCT {
                    Some("fail_pbm_washout_depth")
                } else {
                    None
                }
            }
            (MethodKind::Pbm, _) => Some("fail_pbm_setup"),
        }
    }
}

#[derive(Clone, Copy)]
struct WeeklyCandle {
    key: i64,
    open: f64,
    close: f64,
    volume: f64,
}

pub fn run_scm_strategy(rows: &[PreparedRow], pick_date: NaiveDate) -> StrategyOutput {
    let refs = rows.iter().collect::<Vec<_>>();
    run_scm_strategy_from_refs(&refs, pick_date)
}

pub fn run_scm_strategy_from_refs(rows: &[&PreparedRow], pick_date: NaiveDate) -> StrategyOutput {
    run_strategy(rows, pick_date, MethodKind::Scm)
}

pub fn run_pbm_strategy(rows: &[PreparedRow], pick_date: NaiveDate) -> StrategyOutput {
    let refs = rows.iter().collect::<Vec<_>>();
    run_pbm_strategy_from_refs(&refs, pick_date)
}

pub fn run_pbm_strategy_from_refs(rows: &[&PreparedRow], pick_date: NaiveDate) -> StrategyOutput {
    run_strategy(rows, pick_date, MethodKind::Pbm)
}

fn run_strategy(rows: &[&PreparedRow], pick_date: NaiveDate, method: MethodKind) -> StrategyOutput {
    let grouped = group_refs_by_symbol(rows);
    let method_name = method.method_name();
    let mut stats = BTreeMap::from([
        ("total_symbols".to_string(), grouped.len()),
        ("eligible".to_string(), 0),
        ("fail_no_pick_date".to_string(), 0),
        ("fail_insufficient_history".to_string(), 0),
        ("fail_daily_shape".to_string(), 0),
        ("fail_scm_setup".to_string(), 0),
        ("fail_pbm_setup".to_string(), 0),
        ("fail_pbm_below_run".to_string(), 0),
        ("fail_pbm_washout_depth".to_string(), 0),
        ("fail_macd".to_string(), 0),
        ("fail_weekly_volume_candle".to_string(), 0),
        ("selected".to_string(), 0),
        (format!("selected_{method_name}"), 0),
    ]);
    let mut candidates = Vec::new();

    for (code, history) in grouped {
        let Some((idx, row)) = history
            .iter()
            .enumerate()
            .find(|(_idx, row)| row.trade_date == pick_date)
        else {
            *stats.entry("fail_no_pick_date".to_string()).or_default() += 1;
            continue;
        };
        *stats.entry("eligible".to_string()).or_default() += 1;

        if idx < 25
            || row.ma25.is_none_or(|value| !value.is_finite())
            || history[idx - 1].ma25.is_none_or(|value| !value.is_finite())
        {
            *stats
                .entry("fail_insufficient_history".to_string())
                .or_default() += 1;
            continue;
        }

        let previous = history[idx - 1];
        let previous_ma25 = previous.ma25.unwrap();
        let ma25 = row.ma25.unwrap();
        if !(previous.low < previous_ma25
            && row.close > row.open
            && row.close > ma25
            && row.volume > previous.volume)
        {
            *stats.entry("fail_daily_shape".to_string()).or_default() += 1;
            continue;
        }

        let active_history = &history[..=idx];
        let Some(ma25_setup) = analyze_ma25_setup(active_history, idx) else {
            *stats
                .entry("fail_insufficient_history".to_string())
                .or_default() += 1;
            continue;
        };
        if let Some(fail_key) = ma25_setup.failure_stat_for(method) {
            *stats.entry(fail_key.to_string()).or_default() += 1;
            continue;
        }

        if !monthly_macd_histogram_increasing(active_history)
            || !weekly_macd_histogram_positive(active_history)
        {
            *stats.entry("fail_macd".to_string()).or_default() += 1;
            continue;
        }

        let Some(current_price) = current_price_for_row(row) else {
            *stats
                .entry("fail_weekly_volume_candle".to_string())
                .or_default() += 1;
            continue;
        };
        if !recent_max_volume_week_is_bullish(active_history, current_price) {
            *stats
                .entry("fail_weekly_volume_candle".to_string())
                .or_default() += 1;
            continue;
        }

        candidates.push(Candidate {
            code: code.to_string(),
            pick_date,
            close: current_price,
            turnover_n: row.turnover_n,
            signal: Some(method.signal().to_string()),
        });
        *stats.entry("selected".to_string()).or_default() += 1;
        *stats.entry(format!("selected_{method_name}")).or_default() += 1;
    }

    sort_candidates(&mut candidates);
    StrategyOutput { candidates, stats }
}

fn current_price_for_row(row: &PreparedRow) -> Option<f64> {
    row.db_factors
        .get("intraday_price_live_qfq")
        .copied()
        .filter(|value| value.is_finite())
        .or_else(|| row.close.is_finite().then_some(row.close))
}

fn analyze_ma25_setup(history: &[&PreparedRow], idx: usize) -> Option<Ma25Setup> {
    if idx + 1 < MA25_PATH_LOOKBACK || idx >= history.len() {
        return None;
    }
    let path = &history[idx + 1 - MA25_PATH_LOOKBACK..=idx];
    if path.iter().any(|row| ma25_close(row).is_none()) {
        return None;
    }
    if !history[idx - 1].open.is_finite() || !history[idx - 1].low.is_finite() {
        return None;
    }
    let (ma25, close) = ma25_close(history[idx])?;
    if close <= ma25 {
        return Some(Ma25Setup::Neither);
    }

    if scm_pullback_setup(history, idx) {
        return Some(Ma25Setup::ScmPullback);
    }
    if let Some((below_run, washout_depth_pct)) = pbm_cross_setup(history, idx) {
        return Some(Ma25Setup::PbmCross {
            below_run,
            washout_depth_pct,
        });
    }
    Some(Ma25Setup::Neither)
}

fn scm_pullback_setup(history: &[&PreparedRow], idx: usize) -> bool {
    if idx + 1 < MA25_PATH_LOOKBACK || idx == 0 || idx >= history.len() {
        return false;
    }
    let previous = history[idx - 1];
    let Some((previous_ma25, previous_close)) = ma25_close(previous) else {
        return false;
    };
    let Some((ma25, close)) = ma25_close(history[idx]) else {
        return false;
    };
    if !(previous_close > previous_ma25 && previous.low < previous_ma25 && close > ma25) {
        return false;
    }

    let path = &history[idx + 1 - MA25_PATH_LOOKBACK..=idx];
    let above_days = path
        .iter()
        .filter(|row| ma25_close(row).is_some_and(|(m, c)| c > m))
        .count();
    let recent_above_days = path[MA25_PATH_LOOKBACK - MA25_SCM_RECENT_LOOKBACK..]
        .iter()
        .filter(|row| ma25_close(row).is_some_and(|(m, c)| c > m))
        .count();
    above_days >= MA25_SCM_MIN_ABOVE && recent_above_days >= MA25_SCM_MIN_RECENT_ABOVE
}

fn pbm_cross_setup(history: &[&PreparedRow], idx: usize) -> Option<(usize, f64)> {
    if idx == 0 || idx >= history.len() {
        return None;
    }
    let cross_idx = idx.checked_sub(PBM_CROSS_WINDOW)?;
    let previous = history[cross_idx.checked_sub(1)?];
    let (previous_ma25, previous_close) = ma25_close(previous)?;
    let (ma25, close) = ma25_close(history[cross_idx])?;
    if !previous.open.is_finite() {
        return None;
    }
    // 严格实体条件：昨日整个实体在 MA25 下方，当日收盘上穿（隐含今日实体高价 > MA25）。
    let previous_body_high = previous.open.max(previous_close);
    if !(previous_body_high < previous_ma25 && close > ma25) {
        return None;
    }
    Some(ma25_below_run_and_depth(history, cross_idx))
}

fn ma25_below_run_and_depth(history: &[&PreparedRow], cross_idx: usize) -> (usize, f64) {
    let mut below_run = 0usize;
    let mut min_ratio = 1.0_f64;
    let mut idx = cross_idx;
    while idx > 0 {
        idx -= 1;
        let Some((ma25, close)) = ma25_close(history[idx]) else {
            break;
        };
        if ma25 <= 0.0 || close >= ma25 {
            break;
        }
        below_run += 1;
        min_ratio = min_ratio.min(close / ma25);
    }
    (below_run, (min_ratio - 1.0) * 100.0)
}

fn ma25_close(row: &PreparedRow) -> Option<(f64, f64)> {
    row.ma25
        .filter(|value| value.is_finite())
        .zip(row.close.is_finite().then_some(row.close))
}

fn monthly_macd_histogram_increasing(history: &[&PreparedRow]) -> bool {
    let database = period_db_histograms(history, "macd_monthly_hist", false);
    let Some([previous, current]) = database.last_chunk::<2>() else {
        return false;
    };
    match (previous, current) {
        (Some(previous), Some(current)) => return current > previous,
        (None, None) => {}
        // 两侧必须共用初始化历史，不能将数据库长预热值与窗口内重算值混用。
        _ => return false,
    }

    let closes = monthly_asof_closes(history);
    let (_, _, histogram) = macd(&closes, 12, 26, 9);
    histogram
        .get(histogram.len().saturating_sub(2))
        .zip(histogram.last())
        .is_some_and(|(previous, current)| {
            previous.is_finite() && current.is_finite() && current > previous
        })
}

fn weekly_macd_histogram_positive(history: &[&PreparedRow]) -> bool {
    let closes = weekly_asof_closes(history);
    let histogram = period_macd_histogram(history, "macd_weekly_hist", &closes, true);
    histogram
        .last()
        .is_some_and(|current| current.is_finite() && *current > 0.0)
}

fn period_macd_histogram(
    history: &[&PreparedRow],
    factor_key: &str,
    closes: &[f64],
    weekly: bool,
) -> Vec<f64> {
    let (_, _, fallback) = macd(closes, 12, 26, 9);
    period_db_histograms(history, factor_key, weekly)
        .into_iter()
        .zip(fallback)
        .map(|(database_value, fallback_value)| database_value.unwrap_or(fallback_value))
        .collect()
}

fn period_db_histograms(
    history: &[&PreparedRow],
    factor_key: &str,
    weekly: bool,
) -> Vec<Option<f64>> {
    let mut values = Vec::new();
    let mut current_key = None;
    for (idx, row) in history.iter().enumerate() {
        let key = period_key(row, weekly);
        if current_key.is_some_and(|current| current != key) {
            values.push(db_histogram(history[idx - 1], factor_key));
        }
        current_key = Some(key);
    }
    if let Some(latest) = history.last() {
        values.push(db_histogram(latest, factor_key));
    }
    values
}

fn db_histogram(row: &PreparedRow, factor_key: &str) -> Option<f64> {
    row.db_factors
        .get(factor_key)
        .copied()
        .filter(|value| value.is_finite())
}

fn period_key(row: &PreparedRow, weekly: bool) -> i64 {
    if weekly {
        let week = row.trade_date.iso_week();
        i64::from(week.year()) * 100 + i64::from(week.week())
    } else {
        i64::from(row.trade_date.year()) * 100 + i64::from(row.trade_date.month())
    }
}

fn recent_max_volume_week_is_bullish(history: &[&PreparedRow], current_price: f64) -> bool {
    if !current_price.is_finite() {
        return false;
    }
    let mut candles = Vec::<WeeklyCandle>::new();
    for row in history {
        if !row.open.is_finite() || !row.close.is_finite() || !row.volume.is_finite() {
            return false;
        }
        let week = row.trade_date.iso_week();
        let key = i64::from(week.year()) * 100 + i64::from(week.week());
        if let Some(candle) = candles.last_mut().filter(|candle| candle.key == key) {
            candle.close = row.close;
            candle.volume += row.volume;
        } else {
            candles.push(WeeklyCandle {
                key,
                open: row.open,
                close: row.close,
                volume: row.volume,
            });
        }
    }

    let recent = candles
        .iter()
        .rev()
        .take(WEEKLY_VOLUME_LOOKBACK)
        .collect::<Vec<_>>();
    let largest = recent
        .iter()
        .enumerate()
        .max_by(|(left_index, left), (right_index, right)| {
            left.volume
                .total_cmp(&right.volume)
                .then_with(|| right_index.cmp(left_index))
        })
        .map(|(_index, candle)| *candle);

    largest.is_some_and(|candle| candle.close > candle.open && current_price > candle.open)
}
