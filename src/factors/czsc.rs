use chrono::{Duration, NaiveDate};

use crate::factors::history::StockHistoryView;
use crate::factors::series::{FactorList, pct_change, push_bool, push_category, push_number};
use crate::factors::types::FactorInputRow;

const EPOCH_YEAR: i32 = 1970;
const BREAKOUT_MIN_PCT: f64 = 1.0;
const LINE_TOLERANCE_RATIO: f64 = 0.01;
const SHRINK_TO_BREAKOUT_MAX: f64 = 0.80;
const SHRINK_TO_PREV5_MAX: f64 = 1.00;

pub(crate) const SNAPSHOT_PREFIXES: [(&str, &str); 3] = [
    ("_czsc_", "czsc_"),
    ("_czsc_weekly_", "czsc_weekly_"),
    ("_czsc_monthly_", "czsc_monthly_"),
];

pub(crate) const SNAPSHOT_AGE_FIELDS: &[(&str, &str)] = &[
    ("last_bi_start_age_calendar_days", "last_bi_start_day"),
    ("last_bi_end_age_calendar_days", "last_bi_end_day"),
    ("zs_start_age_calendar_days", "latest_zs_start_day"),
    ("zs_end_age_calendar_days", "latest_zs_end_day"),
    ("recent_peak_age_calendar_days", "recent_peak_day"),
    ("pricing_line_age_calendar_days", "post_peak_first_bear_day"),
];

pub(crate) const SNAPSHOT_DURATION_FIELDS: &[(&str, &str, &str)] = &[
    (
        "last_bi_duration_calendar_days",
        "last_bi_start_day",
        "last_bi_end_day",
    ),
    (
        "zs_duration_calendar_days",
        "latest_zs_start_day",
        "latest_zs_end_day",
    ),
];

// 盘中距离使用实时价，回退至前日结构时日线结构距离使用前日收盘价。
pub(crate) const INTRADAY_DISTANCE_FIELDS: &[(&str, &str)] = &[
    ("intraday_czsc_close_to_last_bi_high_pct", "last_bi_high"),
    ("intraday_czsc_close_to_last_bi_low_pct", "last_bi_low"),
    ("intraday_czsc_close_to_last_bi_mid_pct", "last_bi_mid"),
    ("intraday_czsc_close_to_zs_zg_pct", "latest_zs_zg"),
    ("intraday_czsc_close_to_zs_zd_pct", "latest_zs_zd"),
    ("intraday_czsc_close_to_zs_zz_pct", "latest_zs_zz"),
    ("intraday_czsc_close_to_recent_peak_pct", "recent_peak_high"),
    (
        "intraday_czsc_close_to_pricing_line_pct",
        "post_peak_first_bear_open",
    ),
    (
        "intraday_czsc_close_to_pricing_bear_high_pct",
        "post_peak_first_bear_high",
    ),
    (
        "intraday_czsc_close_to_pricing_bear_low_pct",
        "post_peak_first_bear_low",
    ),
    (
        "intraday_czsc_close_to_pricing_bear_close_pct",
        "post_peak_first_bear_close",
    ),
];

pub(crate) const PRICING_LIFECYCLE_OUTPUT: (&str, &str) =
    ("czsc_pricing", "czsc_pricing_line_active_flag");
pub(crate) const ZS_LIFECYCLE_OUTPUT: (&str, &str) = ("czsc_zs", "czsc_zs_upper_active_flag");

pub fn push_czsc_factors(factors: &mut FactorList, history: &[FactorInputRow]) {
    let view = StockHistoryView::from_input_rows(history);
    push_czsc_factors_from_view(factors, &view);
}

pub(crate) fn push_czsc_factors_from_view(
    factors: &mut FactorList,
    history: &StockHistoryView<'_>,
) {
    let latest_idx = history.len().checked_sub(1);
    let live_czsc = latest_idx
        .and_then(|idx| raw(history, idx, "_czsc_live_recomputed"))
        .is_some_and(|value| value == 1.0);
    let intraday_prev_eod = !live_czsc
        && latest_idx
            .and_then(|idx| raw(history, idx, "intraday_structure_source_previous_eod"))
            .is_some_and(|value| value == 1.0);
    let official_len = if intraday_prev_eod && !history.is_empty() {
        history.len() - 1
    } else {
        history.len()
    };
    for (raw_prefix, factor_prefix) in SNAPSHOT_PREFIXES {
        push_snapshot_factors(
            factors,
            history,
            official_len,
            latest_idx,
            raw_prefix,
            factor_prefix,
        );
    }
    let intraday_close = latest_idx
        .filter(|_| live_czsc || intraday_prev_eod)
        .map(|idx| history.row_close(idx));
    for (output, input) in INTRADAY_DISTANCE_FIELDS {
        let base = latest_idx.and_then(|idx| raw(history, idx, &format!("_czsc_{input}")));
        push_number(factors, output, pct_change(intraday_close, base));
    }
    push_pricing_lifecycle_factors(factors, history, official_len);
    push_zs_lifecycle_factors(factors, history, official_len);
}

fn push_snapshot_factors(
    factors: &mut FactorList,
    history: &StockHistoryView<'_>,
    official_len: usize,
    latest_idx: Option<usize>,
    raw_prefix: &str,
    factor_prefix: &str,
) {
    let value =
        |field: &str| latest_idx.and_then(|idx| raw(history, idx, &format!("{raw_prefix}{field}")));
    let day = |field: &str| {
        latest_idx.and_then(|idx| raw_day(history, idx, &format!("{raw_prefix}{field}")))
    };
    let snapshot_available = value("snapshot_available").is_some_and(|value| value == 1.0);
    push_bool(
        factors,
        &format!("{factor_prefix}snapshot_available"),
        Some(snapshot_available),
    );
    push_bool(
        factors,
        &format!("{factor_prefix}period_complete"),
        value("period_complete").map(|v| v == 1.0),
    );
    push_category(
        factors,
        &format!("{factor_prefix}status"),
        value("status_code")
            .and_then(status_name)
            .unwrap_or("missing_snapshot"),
    );
    push_bool(
        factors,
        &format!("{factor_prefix}source_bar_valid"),
        value("source_bar_valid").map(|value| value == 1.0),
    );
    push_number(
        factors,
        &format!("{factor_prefix}available_finished_bi_count"),
        value("available_finished_bi_count"),
    );
    push_number(
        factors,
        &format!("{factor_prefix}recent_bi_count"),
        value("recent_bi_count"),
    );

    let close = official_len
        .checked_sub(1)
        .map(|idx| history.row_close(idx));
    let bi_high = value("last_bi_high");
    let bi_low = value("last_bi_low");
    let bi_mid = value("last_bi_mid");
    let bi_available = bi_high.zip(bi_low).zip(bi_mid).is_some();
    push_bool(
        factors,
        &format!("{factor_prefix}bi_available"),
        Some(bi_available),
    );
    push_category(
        factors,
        &format!("{factor_prefix}last_bi_direction"),
        value("last_bi_direction_code")
            .and_then(direction_name)
            .unwrap_or("missing"),
    );
    push_number(
        factors,
        &format!("{factor_prefix}close_to_last_bi_high_pct"),
        pct_change(close, bi_high),
    );
    push_number(
        factors,
        &format!("{factor_prefix}close_to_last_bi_low_pct"),
        pct_change(close, bi_low),
    );
    push_number(
        factors,
        &format!("{factor_prefix}close_to_last_bi_mid_pct"),
        pct_change(close, bi_mid),
    );
    push_number(
        factors,
        &format!("{factor_prefix}last_bi_range_width_pct"),
        pct_change(bi_high, bi_low),
    );
    push_number(
        factors,
        &format!("{factor_prefix}last_bi_move_pct"),
        value("last_bi_direction_code").and_then(|direction| {
            let magnitude = pct_change(bi_high, bi_low)?;
            Some(if direction < 0.0 {
                -magnitude
            } else {
                magnitude
            })
        }),
    );
    push_number(
        factors,
        &format!("{factor_prefix}last_bi_duration_trade_days"),
        trading_day_span(
            history,
            official_len,
            day("last_bi_start_day"),
            day("last_bi_end_day"),
        ),
    );

    let zs_zg = value("latest_zs_zg");
    let zs_zd = value("latest_zs_zd");
    let zs_zz = value("latest_zs_zz");
    let zs_available = zs_zg.zip(zs_zd).zip(zs_zz).is_some();
    push_bool(
        factors,
        &format!("{factor_prefix}zs_available"),
        Some(zs_available),
    );
    push_number(
        factors,
        &format!("{factor_prefix}close_to_zs_zg_pct"),
        pct_change(close, zs_zg),
    );
    push_number(
        factors,
        &format!("{factor_prefix}close_to_zs_zd_pct"),
        pct_change(close, zs_zd),
    );
    push_number(
        factors,
        &format!("{factor_prefix}close_to_zs_zz_pct"),
        pct_change(close, zs_zz),
    );
    push_number(
        factors,
        &format!("{factor_prefix}zs_width_pct"),
        pct_change(zs_zg, zs_zd),
    );
    push_number(
        factors,
        &format!("{factor_prefix}zs_bi_count"),
        value("latest_zs_bi_count"),
    );
    push_number(
        factors,
        &format!("{factor_prefix}zs_duration_trade_days"),
        trading_day_span(
            history,
            official_len,
            day("latest_zs_start_day"),
            day("latest_zs_end_day"),
        ),
    );
    push_category(
        factors,
        &format!("{factor_prefix}zs_region"),
        zs_region(close, zs_zg, zs_zd, zs_zz),
    );

    let peak = value("recent_peak_high");
    let peak_day = day("recent_peak_day");
    push_bool(
        factors,
        &format!("{factor_prefix}recent_peak_available"),
        Some(peak.zip(peak_day).is_some()),
    );
    push_number(
        factors,
        &format!("{factor_prefix}close_to_recent_peak_pct"),
        pct_change(close, peak),
    );
    push_number(
        factors,
        &format!("{factor_prefix}recent_peak_age_trade_days"),
        trading_days_since(history, official_len, peak_day),
    );

    let pricing_open = value("post_peak_first_bear_open");
    let pricing_day = day("post_peak_first_bear_day");
    let pricing_available = pricing_open.zip(pricing_day).is_some();
    push_bool(
        factors,
        &format!("{factor_prefix}pricing_line_available"),
        Some(pricing_available),
    );
    push_bool(
        factors,
        &format!("{factor_prefix}pricing_line_missing_after_peak"),
        value("post_peak_first_bear_missing").map(|value| value == 1.0),
    );
    push_number(
        factors,
        &format!("{factor_prefix}close_to_pricing_line_pct"),
        pct_change(close, pricing_open),
    );
    push_number(
        factors,
        &format!("{factor_prefix}pricing_line_age_trade_days"),
        trading_days_since(history, official_len, pricing_day),
    );
    let bear_high = value("post_peak_first_bear_high");
    let bear_low = value("post_peak_first_bear_low");
    let bear_close = value("post_peak_first_bear_close");
    push_number(
        factors,
        &format!("{factor_prefix}pricing_bear_body_pct"),
        pct_change(bear_close, pricing_open),
    );
    push_number(
        factors,
        &format!("{factor_prefix}pricing_bear_amplitude_pct"),
        pct_change(bear_high, bear_low),
    );
    push_number(
        factors,
        &format!("{factor_prefix}close_to_pricing_bear_high_pct"),
        pct_change(close, bear_high),
    );
    push_number(
        factors,
        &format!("{factor_prefix}close_to_pricing_bear_low_pct"),
        pct_change(close, bear_low),
    );
    push_number(
        factors,
        &format!("{factor_prefix}close_to_pricing_bear_close_pct"),
        pct_change(close, bear_close),
    );
    let asof = official_len
        .checked_sub(1)
        .and_then(|idx| history.row_trade_date(idx));
    for (output, input) in SNAPSHOT_AGE_FIELDS {
        push_number(
            factors,
            &format!("{factor_prefix}{output}"),
            asof.zip(day(input))
                .filter(|(asof, event)| event <= asof)
                .map(|(asof, event)| (asof - event).num_days() as f64),
        );
    }
    for (output, start, end) in SNAPSHOT_DURATION_FIELDS {
        push_number(
            factors,
            &format!("{factor_prefix}{output}"),
            day(start)
                .zip(day(end))
                .filter(|(start, end)| start <= end && Some(*end) <= asof)
                .map(|(start, end)| (end - start).num_days() as f64),
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct LifecycleIdentity {
    first_day: NaiveDate,
    first_price: f64,
    second_day: NaiveDate,
    second_price: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LifecycleState {
    Unknown,
    WaitingBreakout,
    Active,
    WaitingRebreak,
}

impl LifecycleState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::WaitingBreakout => "waiting_breakout",
            Self::Active => "active",
            Self::WaitingRebreak => "waiting_rebreak",
        }
    }
}

#[derive(Debug, Clone)]
struct LifecycleResult {
    state: LifecycleState,
    cycle_count: usize,
    failed_cycle_count: usize,
    breakout_index: Option<usize>,
    breakout_volume: Option<f64>,
    pullback_count: usize,
    first_pullback_index: Option<usize>,
    latest_pullback_index: Option<usize>,
    latest_pullback_distance_pct: Option<f64>,
    latest_pullback_volume_to_breakout: Option<f64>,
    latest_pullback_volume_to_prev5: Option<f64>,
    latest_pullback_shrink: Option<bool>,
}

impl Default for LifecycleResult {
    fn default() -> Self {
        Self {
            state: LifecycleState::Unknown,
            cycle_count: 0,
            failed_cycle_count: 0,
            breakout_index: None,
            breakout_volume: None,
            pullback_count: 0,
            first_pullback_index: None,
            latest_pullback_index: None,
            latest_pullback_distance_pct: None,
            latest_pullback_volume_to_breakout: None,
            latest_pullback_volume_to_prev5: None,
            latest_pullback_shrink: None,
        }
    }
}

fn push_pricing_lifecycle_factors(
    factors: &mut FactorList,
    history: &StockHistoryView<'_>,
    official_len: usize,
) {
    let (prefix, active_key) = PRICING_LIFECYCLE_OUTPUT;
    push_lifecycle_factors(
        factors,
        history,
        official_len,
        prefix,
        active_key,
        pricing_lifecycle_input,
    );
}

fn push_zs_lifecycle_factors(
    factors: &mut FactorList,
    history: &StockHistoryView<'_>,
    official_len: usize,
) {
    let (prefix, active_key) = ZS_LIFECYCLE_OUTPUT;
    push_lifecycle_factors(
        factors,
        history,
        official_len,
        prefix,
        active_key,
        zs_lifecycle_input,
    );
}

fn push_lifecycle_factors(
    factors: &mut FactorList,
    history: &StockHistoryView<'_>,
    official_len: usize,
    prefix: &str,
    active_key: &str,
    input: fn(&StockHistoryView<'_>, usize) -> Option<(LifecycleIdentity, f64, f64)>,
) {
    let lifecycle = derive_lifecycle(history, official_len, input);
    let state = lifecycle
        .as_ref()
        .map(|value| value.state.as_str())
        .unwrap_or("missing");
    push_category(factors, &format!("{prefix}_lifecycle_state"), state);
    push_bool(
        factors,
        active_key,
        lifecycle
            .as_ref()
            .map(|value| value.state == LifecycleState::Active),
    );
    push_number(
        factors,
        &format!("{prefix}_cycle_count"),
        lifecycle.as_ref().map(|value| value.cycle_count as f64),
    );
    push_number(
        factors,
        &format!("{prefix}_failed_cycle_count"),
        lifecycle
            .as_ref()
            .map(|value| value.failed_cycle_count as f64),
    );
    push_number(
        factors,
        &format!("{prefix}_pullback_count"),
        lifecycle.as_ref().map(|value| value.pullback_count as f64),
    );
    let latest_index = official_len.checked_sub(1);
    push_number(
        factors,
        &format!("{prefix}_days_since_breakout"),
        lifecycle
            .as_ref()
            .and_then(|value| index_age(latest_index, value.breakout_index)),
    );
    push_number(
        factors,
        &format!("{prefix}_days_since_first_pullback"),
        lifecycle
            .as_ref()
            .and_then(|value| index_age(latest_index, value.first_pullback_index)),
    );
    push_number(
        factors,
        &format!("{prefix}_days_since_latest_pullback"),
        lifecycle
            .as_ref()
            .and_then(|value| index_age(latest_index, value.latest_pullback_index)),
    );
    push_number(
        factors,
        &format!("{prefix}_latest_pullback_distance_pct"),
        lifecycle
            .as_ref()
            .and_then(|value| value.latest_pullback_distance_pct),
    );
    push_number(
        factors,
        &format!("{prefix}_latest_pullback_volume_to_breakout"),
        lifecycle
            .as_ref()
            .and_then(|value| value.latest_pullback_volume_to_breakout),
    );
    push_number(
        factors,
        &format!("{prefix}_latest_pullback_volume_to_prev5"),
        lifecycle
            .as_ref()
            .and_then(|value| value.latest_pullback_volume_to_prev5),
    );
    push_bool(
        factors,
        &format!("{prefix}_latest_pullback_shrink_flag"),
        lifecycle
            .as_ref()
            .and_then(|value| value.latest_pullback_shrink),
    );
    push_bool(
        factors,
        &format!("{prefix}_pullback_today_flag"),
        lifecycle.as_ref().and_then(|value| {
            latest_index.map(|latest| value.latest_pullback_index == Some(latest))
        }),
    );
}

fn derive_lifecycle(
    history: &StockHistoryView<'_>,
    official_len: usize,
    input: fn(&StockHistoryView<'_>, usize) -> Option<(LifecycleIdentity, f64, f64)>,
) -> Option<LifecycleResult> {
    let mut current_identity = None;
    let mut result = LifecycleResult::default();
    let mut saw_identity = false;

    for index in 0..official_len {
        let Some((identity, trigger_line, support_line)) = input(history, index) else {
            current_identity = None;
            result = LifecycleResult::default();
            continue;
        };
        saw_identity = true;
        if current_identity != Some(identity) {
            current_identity = Some(identity);
            result = LifecycleResult::default();
            if index > 0 {
                result.state = LifecycleState::WaitingBreakout;
            }
            continue;
        }
        let previous_close = index
            .checked_sub(1)
            .map(|previous| history.row_close(previous));
        let row_close = history.row_close(index);
        let row_low = history.row_low(index);
        let row_volume = history.row_volume(index);

        if result.state != LifecycleState::Active {
            let breakout = pct_change(previous_close, Some(trigger_line))
                .is_some_and(|value| value < BREAKOUT_MIN_PCT)
                && pct_change(Some(row_close), Some(trigger_line))
                    .is_some_and(|value| value >= BREAKOUT_MIN_PCT);
            if breakout {
                result.state = LifecycleState::Active;
                result.cycle_count += 1;
                result.breakout_index = Some(index);
                result.breakout_volume = row_volume.is_finite().then_some(row_volume);
                result.pullback_count = 0;
                result.first_pullback_index = None;
                result.latest_pullback_index = None;
                result.latest_pullback_distance_pct = None;
                result.latest_pullback_volume_to_breakout = None;
                result.latest_pullback_volume_to_prev5 = None;
                result.latest_pullback_shrink = None;
            }
            continue;
        }

        if row_close < support_line * (1.0 - LINE_TOLERANCE_RATIO) {
            result.state = LifecycleState::WaitingRebreak;
            result.failed_cycle_count += 1;
            result.breakout_index = None;
            result.breakout_volume = None;
            continue;
        }

        let after_breakout = result
            .breakout_index
            .is_some_and(|breakout| index > breakout);
        let touched = row_low >= support_line * (1.0 - LINE_TOLERANCE_RATIO)
            && row_low <= support_line * (1.0 + LINE_TOLERANCE_RATIO);
        if after_breakout && touched {
            result.pullback_count += 1;
            result.first_pullback_index.get_or_insert(index);
            result.latest_pullback_index = Some(index);
            result.latest_pullback_distance_pct = pct_change(Some(row_low), Some(support_line));
            result.latest_pullback_volume_to_breakout = ratio(row_volume, result.breakout_volume);
            result.latest_pullback_volume_to_prev5 = previous_volume_mean(history, index, 5)
                .and_then(|average| ratio(row_volume, Some(average)));
            result.latest_pullback_shrink = result
                .latest_pullback_volume_to_breakout
                .zip(result.latest_pullback_volume_to_prev5)
                .map(|(to_breakout, to_prev5)| {
                    to_breakout <= SHRINK_TO_BREAKOUT_MAX && to_prev5 <= SHRINK_TO_PREV5_MAX
                });
        }
    }

    saw_identity.then_some(result)
}

fn pricing_lifecycle_input(
    history: &StockHistoryView<'_>,
    index: usize,
) -> Option<(LifecycleIdentity, f64, f64)> {
    let peak_day = raw_day(history, index, "_czsc_recent_peak_day")?;
    let peak_high = raw(history, index, "_czsc_recent_peak_high")?;
    let bear_day = raw_day(history, index, "_czsc_post_peak_first_bear_day")?;
    let pricing_open = raw(history, index, "_czsc_post_peak_first_bear_open")?;
    Some((
        LifecycleIdentity {
            first_day: peak_day,
            first_price: peak_high,
            second_day: bear_day,
            second_price: pricing_open,
        },
        peak_high,
        pricing_open,
    ))
}

fn zs_lifecycle_input(
    history: &StockHistoryView<'_>,
    index: usize,
) -> Option<(LifecycleIdentity, f64, f64)> {
    let start_day = raw_day(history, index, "_czsc_latest_zs_start_day")?;
    let end_day = raw_day(history, index, "_czsc_latest_zs_end_day")?;
    let zg = raw(history, index, "_czsc_latest_zs_zg")?;
    let zd = raw(history, index, "_czsc_latest_zs_zd")?;
    Some((
        LifecycleIdentity {
            first_day: start_day,
            first_price: zg,
            second_day: end_day,
            second_price: zd,
        },
        zg,
        zg,
    ))
}

fn ratio(current: f64, base: Option<f64>) -> Option<f64> {
    base.filter(|value| *value != 0.0)
        .map(|value| current / value)
}

fn previous_volume_mean(
    history: &StockHistoryView<'_>,
    current_index: usize,
    window: usize,
) -> Option<f64> {
    if current_index < window || window == 0 {
        return None;
    }
    let mut sum = 0.0;
    for idx in (current_index - window)..current_index {
        let vol = history.row_volume(idx);
        if !vol.is_finite() {
            return None;
        }
        sum += vol;
    }
    Some(sum / window as f64)
}

fn index_age(latest: Option<usize>, event: Option<usize>) -> Option<f64> {
    Some(latest?.checked_sub(event?)? as f64)
}

fn raw(history: &StockHistoryView<'_>, index: usize, key: &str) -> Option<f64> {
    history
        .row_db_factor(index, key)
        .filter(|value| value.is_finite())
}

fn raw_day(history: &StockHistoryView<'_>, index: usize, key: &str) -> Option<NaiveDate> {
    let days = raw(history, index, key)? as i64;
    NaiveDate::from_ymd_opt(EPOCH_YEAR, 1, 1)?.checked_add_signed(Duration::days(days))
}

fn status_name(code: f64) -> Option<&'static str> {
    match code as i32 {
        0 => Some("invalid_source_bar"),
        1 => Some("no_finished_bi"),
        2 => Some("insufficient_bis_for_zs"),
        3 => Some("no_valid_zs"),
        4 => Some("ok"),
        _ => None,
    }
}

fn direction_name(code: f64) -> Option<&'static str> {
    if code > 0.0 {
        Some("up")
    } else if code < 0.0 {
        Some("down")
    } else {
        None
    }
}

fn zs_region(
    close: Option<f64>,
    zg: Option<f64>,
    zd: Option<f64>,
    zz: Option<f64>,
) -> &'static str {
    let (Some(close), Some(zg), Some(zd), Some(zz)) = (close, zg, zd, zz) else {
        return "missing";
    };
    if close > zg {
        "above_zg"
    } else if close < zd {
        "below_zd"
    } else if close >= zz {
        "inside_upper"
    } else {
        "inside_lower"
    }
}

fn trading_day_span(
    history: &StockHistoryView<'_>,
    official_len: usize,
    start: Option<NaiveDate>,
    end: Option<NaiveDate>,
) -> Option<f64> {
    let (Some(start), Some(end)) = (start, end) else {
        return None;
    };
    if official_len == 0 {
        return None;
    }
    let first = history.row_trade_date(0)?;
    let latest = history.row_trade_date(official_len - 1)?;
    if start < first || end > latest || start > end {
        return None;
    }
    Some(
        (0..official_len)
            .filter_map(|idx| history.row_trade_date(idx))
            .filter(|date| *date >= start && *date <= end)
            .count() as f64,
    )
}

fn trading_days_since(
    history: &StockHistoryView<'_>,
    official_len: usize,
    event: Option<NaiveDate>,
) -> Option<f64> {
    let event = event?;
    if official_len == 0 {
        return None;
    }
    let first = history.row_trade_date(0)?;
    let latest = history.row_trade_date(official_len - 1)?;
    if event < first || event > latest {
        return None;
    }
    Some(
        (0..official_len)
            .filter_map(|idx| history.row_trade_date(idx))
            .filter(|date| *date > event && *date <= latest)
            .count() as f64,
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use chrono::{Duration, NaiveDate};

    use super::*;
    use crate::factors::types::FactorValue;

    fn epoch_day(date: NaiveDate) -> f64 {
        (date - NaiveDate::from_ymd_opt(1970, 1, 1).unwrap()).num_days() as f64
    }

    fn pricing_row(
        first_date: NaiveDate,
        index: usize,
        close: f64,
        low: f64,
        volume: f64,
    ) -> FactorInputRow {
        let mut db_factors = BTreeMap::new();
        if index >= 1 {
            db_factors.extend([
                ("_czsc_snapshot_available".to_string(), 1.0),
                ("_czsc_source_bar_valid".to_string(), 1.0),
                ("_czsc_status_code".to_string(), 4.0),
                (
                    "_czsc_recent_peak_day".to_string(),
                    epoch_day(first_date + Duration::days(1)),
                ),
                ("_czsc_recent_peak_high".to_string(), 10.0),
                (
                    "_czsc_post_peak_first_bear_day".to_string(),
                    epoch_day(first_date + Duration::days(2)),
                ),
                ("_czsc_post_peak_first_bear_open".to_string(), 9.0),
            ]);
        }
        FactorInputRow {
            trade_date: Some(first_date + Duration::days(index as i64)),
            open: close,
            high: close.max(low),
            low,
            close,
            volume,
            turnover_n: 1.0,
            turnover_rate: None,
            d: None,
            j: None,
            ma25: None,
            ma60: None,
            zxdkx: None,
            zxdq: None,
            dif: None,
            dea: None,
            macd_hist: None,
            db_factors,
        }
    }

    fn factor<'a>(factors: &'a FactorList, key: &str) -> &'a FactorValue {
        factors
            .iter()
            .rev()
            .find_map(|(candidate, value)| (candidate == key).then_some(value))
            .unwrap_or_else(|| panic!("missing factor {key}"))
    }

    #[test]
    fn live_czsc_uses_today_for_distances_and_lifecycle() {
        let date = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let mut rows = [
            pricing_row(date, 0, 9.5, 9.4, 800.0),
            pricing_row(date, 1, 8.9, 8.8, 800.0),
            pricing_row(date, 2, 10.2, 9.7, 1000.0),
        ];
        rows[2].db_factors.extend([
            ("intraday_structure_source_previous_eod".into(), 1.0),
            ("_czsc_live_recomputed".into(), 1.0),
        ]);
        let mut factors = FactorList::new();
        push_czsc_factors(&mut factors, &rows);
        assert_eq!(
            factor(&factors, "czsc_close_to_pricing_line_pct"),
            factor(&factors, "intraday_czsc_close_to_pricing_line_pct")
        );
        assert_eq!(
            factor(&factors, "czsc_pricing_days_since_breakout"),
            &FactorValue::Number(0.0)
        );
        assert_eq!(
            factor(&factors, "czsc_pricing_lifecycle_state"),
            &FactorValue::Category("active".into())
        );
        rows[2].db_factors.remove("_czsc_live_recomputed");
        let mut fallback = FactorList::new();
        push_czsc_factors(&mut fallback, &rows);
        assert_eq!(
            factor(&fallback, "czsc_close_to_pricing_line_pct"),
            &FactorValue::Number(-1.1111)
        );
        assert_eq!(
            factor(&fallback, "czsc_pricing_lifecycle_state"),
            &FactorValue::Category("waiting_breakout".into())
        );
    }

    #[test]
    fn structural_trade_day_counts_do_not_silently_clip_to_the_loaded_window() {
        let date = NaiveDate::from_ymd_opt(2026, 11, 20).unwrap();
        let history = [pricing_row(date, 0, 10.0, 9.0, 1000.0)];
        let view = StockHistoryView::from_input_rows(&history);
        assert_eq!(
            trading_day_span(
                &view,
                history.len(),
                Some(date - Duration::days(400)),
                Some(date)
            ),
            None
        );
        assert_eq!(
            trading_days_since(&view, history.len(), Some(date - Duration::days(400))),
            None
        );
        assert_eq!(
            trading_days_since(&view, history.len(), Some(date + Duration::days(1))),
            None
        );
        assert_eq!(
            trading_day_span(&view, history.len(), Some(date), Some(date)),
            Some(1.0)
        );
    }

    #[test]
    fn lifecycle_thresholds_are_inclusive_and_latest_pullback_replaces_details() {
        let first_date = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let closes = [9.5, 9.8, 10.1, 8.91, 9.2, 9.2, 9.2, 9.2, 9.0];
        let lows = [9.4, 9.7, 10.0, 8.91, 9.2, 9.2, 9.2, 9.2, 8.91];
        let volumes = [
            800.0, 800.0, 1_000.0, 800.0, 800.0, 800.0, 800.0, 800.0, 800.0,
        ];
        let rows = closes
            .into_iter()
            .zip(lows)
            .zip(volumes)
            .enumerate()
            .map(|(index, ((close, low), volume))| {
                pricing_row(first_date, index, close, low, volume)
            })
            .collect::<Vec<_>>();

        let mut first_pullback_factors = FactorList::new();
        push_czsc_factors(&mut first_pullback_factors, &rows[..4]);
        assert_eq!(
            factor(
                &first_pullback_factors,
                "czsc_pricing_latest_pullback_shrink_flag"
            ),
            &FactorValue::Missing
        );
        assert_eq!(
            factor(&first_pullback_factors, "czsc_pricing_lifecycle_state"),
            &FactorValue::Category("active".to_string())
        );

        let mut factors = FactorList::new();
        push_czsc_factors(&mut factors, &rows);
        assert_eq!(
            factor(&factors, "czsc_pricing_lifecycle_state"),
            &FactorValue::Category("active".to_string())
        );
        assert_eq!(
            factor(&factors, "czsc_pricing_cycle_count"),
            &FactorValue::Number(1.0)
        );
        assert_eq!(
            factor(&factors, "czsc_pricing_failed_cycle_count"),
            &FactorValue::Number(0.0)
        );
        assert_eq!(
            factor(&factors, "czsc_pricing_pullback_count"),
            &FactorValue::Number(2.0)
        );
        assert_eq!(
            factor(&factors, "czsc_pricing_days_since_breakout"),
            &FactorValue::Number(6.0)
        );
        assert_eq!(
            factor(&factors, "czsc_pricing_days_since_first_pullback"),
            &FactorValue::Number(5.0)
        );
        assert_eq!(
            factor(&factors, "czsc_pricing_days_since_latest_pullback"),
            &FactorValue::Number(0.0)
        );
        assert_eq!(
            factor(&factors, "czsc_pricing_latest_pullback_distance_pct"),
            &FactorValue::Number(-1.0)
        );
        assert_eq!(
            factor(&factors, "czsc_pricing_latest_pullback_volume_to_breakout"),
            &FactorValue::Number(0.8)
        );
        assert_eq!(
            factor(&factors, "czsc_pricing_latest_pullback_volume_to_prev5"),
            &FactorValue::Number(1.0)
        );
        assert_eq!(
            factor(&factors, "czsc_pricing_latest_pullback_shrink_flag"),
            &FactorValue::Bool(true)
        );
    }

    #[test]
    fn lifecycle_does_not_count_support_touch_before_breakout() {
        let first_date = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let closes = [9.5, 9.4, 9.2, 9.3];
        let lows = [9.4, 9.0, 8.91, 9.0];
        let rows = closes
            .into_iter()
            .zip(lows)
            .enumerate()
            .map(|(index, (close, low))| pricing_row(first_date, index, close, low, 800.0))
            .collect::<Vec<_>>();

        let mut factors = FactorList::new();
        push_czsc_factors(&mut factors, &rows);

        assert_eq!(
            factor(&factors, "czsc_pricing_lifecycle_state"),
            &FactorValue::Category("waiting_breakout".to_string())
        );
        assert_eq!(
            factor(&factors, "czsc_pricing_cycle_count"),
            &FactorValue::Number(0.0)
        );
        assert_eq!(
            factor(&factors, "czsc_pricing_pullback_count"),
            &FactorValue::Number(0.0)
        );
        assert_eq!(
            factor(&factors, "czsc_pricing_latest_pullback_distance_pct"),
            &FactorValue::Missing
        );
    }

    #[test]
    fn lifecycle_does_not_count_breakout_day_as_pullback() {
        let first_date = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let closes = [9.5, 9.8, 10.1];
        let lows = [9.4, 9.7, 8.91];
        let rows = closes
            .into_iter()
            .zip(lows)
            .enumerate()
            .map(|(index, (close, low))| pricing_row(first_date, index, close, low, 800.0))
            .collect::<Vec<_>>();

        let mut factors = FactorList::new();
        push_czsc_factors(&mut factors, &rows);

        assert_eq!(
            factor(&factors, "czsc_pricing_lifecycle_state"),
            &FactorValue::Category("active".to_string())
        );
        assert_eq!(
            factor(&factors, "czsc_pricing_cycle_count"),
            &FactorValue::Number(1.0)
        );
        assert_eq!(
            factor(&factors, "czsc_pricing_pullback_count"),
            &FactorValue::Number(0.0)
        );
        assert_eq!(
            factor(&factors, "czsc_pricing_pullback_today_flag"),
            &FactorValue::Bool(false)
        );
    }

    #[test]
    fn lifecycle_detects_delayed_crossing_of_breakout_threshold() {
        let first_date = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let rows = [9.8, 10.05, 10.12]
            .into_iter()
            .enumerate()
            .map(|(index, close)| pricing_row(first_date, index, close, close, 800.0))
            .collect::<Vec<_>>();

        let mut factors = FactorList::new();
        push_czsc_factors(&mut factors, &rows);

        assert_eq!(
            factor(&factors, "czsc_pricing_lifecycle_state"),
            &FactorValue::Category("active".to_string())
        );
        assert_eq!(
            factor(&factors, "czsc_pricing_cycle_count"),
            &FactorValue::Number(1.0)
        );
        assert_eq!(
            factor(&factors, "czsc_pricing_days_since_breakout"),
            &FactorValue::Number(0.0)
        );
    }

    #[test]
    fn lifecycle_structure_switch_resets_old_cycle_and_pullback_details() {
        let first_date = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let closes = [9.5, 9.8, 10.2, 10.0, 10.4, 11.11];
        let lows = [9.4, 9.7, 10.1, 9.95, 10.3, 11.0];
        let mut rows = closes
            .into_iter()
            .zip(lows)
            .enumerate()
            .map(|(index, (close, low))| FactorInputRow {
                trade_date: Some(first_date + Duration::days(index as i64)),
                open: close,
                high: close + 0.1,
                low,
                close,
                volume: if index == 2 { 2_000.0 } else { 800.0 },
                turnover_n: 1.0,
                turnover_rate: None,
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
            })
            .collect::<Vec<_>>();

        for (index, row) in rows.iter_mut().enumerate().skip(1) {
            let (start_offset, end_offset, zg, zd, zz) = if index < 5 {
                (1, 2, 10.0, 8.0, 9.0)
            } else {
                (4, 5, 11.0, 9.0, 10.0)
            };
            row.db_factors.extend([
                ("_czsc_snapshot_available".to_string(), 1.0),
                ("_czsc_source_bar_valid".to_string(), 1.0),
                ("_czsc_status_code".to_string(), 4.0),
                (
                    "_czsc_latest_zs_start_day".to_string(),
                    epoch_day(first_date + Duration::days(start_offset)),
                ),
                (
                    "_czsc_latest_zs_end_day".to_string(),
                    epoch_day(first_date + Duration::days(end_offset)),
                ),
                ("_czsc_latest_zs_zg".to_string(), zg),
                ("_czsc_latest_zs_zd".to_string(), zd),
                ("_czsc_latest_zs_zz".to_string(), zz),
            ]);
        }

        let mut factors = FactorList::new();
        push_czsc_factors(&mut factors, &rows);

        assert_eq!(
            factor(&factors, "czsc_zs_lifecycle_state"),
            &FactorValue::Category("waiting_breakout".to_string())
        );
        assert_eq!(
            factor(&factors, "czsc_zs_cycle_count"),
            &FactorValue::Number(0.0)
        );
        assert_eq!(
            factor(&factors, "czsc_zs_failed_cycle_count"),
            &FactorValue::Number(0.0)
        );
        assert_eq!(
            factor(&factors, "czsc_zs_pullback_count"),
            &FactorValue::Number(0.0)
        );
        assert_eq!(
            factor(&factors, "czsc_zs_days_since_breakout"),
            &FactorValue::Missing
        );
        assert_eq!(
            factor(&factors, "czsc_zs_latest_pullback_distance_pct"),
            &FactorValue::Missing
        );
    }
}
