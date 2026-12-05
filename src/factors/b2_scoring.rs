use crate::environment::profiles::MethodEnvironmentProfile;
use crate::factors::macd_trend_state::MacdTrendState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum B2PricePositionMode {
    Default,
    LowRiskRequired,
    BreakoutTolerant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum B2PreviousAbnormalMoveMode {
    Default,
    Strict,
    Lenient,
}

pub fn score_b2_trend_structure(
    close: &[f64],
    low: &[f64],
    ma25: &[Option<f64>],
    zxdkx: &[Option<f64>],
    weekly_trend: Option<&MacdTrendState>,
    daily_trend: Option<&MacdTrendState>,
    profile: Option<&MethodEnvironmentProfile>,
) -> f64 {
    if close.len() < 60
        || low.len() != close.len()
        || ma25.len() != close.len()
        || zxdkx.len() != close.len()
    {
        return 3.0;
    }
    let latest = close.len() - 1;
    let Some(latest_ma25) = ma25[latest] else {
        return 3.0;
    };
    let Some(latest_zxdkx) = zxdkx[latest] else {
        return 3.0;
    };
    let Some(previous_zxdkx) = zxdkx[latest - 1] else {
        return 3.0;
    };
    let latest_ma25_prev = ma25[latest - 1].unwrap_or(latest_ma25);
    let latest_close = close[latest];
    let latest_low = low[latest];
    let near_ma25_support = latest_low <= latest_ma25 * 1.03;
    let ma_aligned = latest_close >= latest_ma25 && latest_ma25 >= latest_zxdkx;
    let weekly_phase = weekly_trend.map(|trend| trend.phase.as_str()).unwrap_or("");
    let daily_phase = daily_trend.map(|trend| trend.phase.as_str()).unwrap_or("");
    let daily_initial = daily_trend.is_some_and(|trend| trend.is_rising_initial);
    let has_divergence = weekly_trend.is_some_and(|trend| trend.is_top_divergence)
        || daily_trend.is_some_and(|trend| trend.is_top_divergence);
    let trend_window =
        weekly_phase == "rising" && daily_phase == "rising" && daily_initial && !has_divergence;
    let constructive_pullback =
        weekly_phase == "rising" && daily_phase == "falling" && !has_divergence;
    let mode = profile_mode(profile, "trend_structure");

    if trend_window && ma_aligned && latest_zxdkx >= previous_zxdkx && near_ma25_support {
        if mode == "pullback_only" {
            return 4.0;
        }
        return 5.0;
    }
    if mode == "aggressive" && trend_window && ma_aligned && latest_zxdkx >= previous_zxdkx {
        return 5.0;
    }
    if (trend_window || constructive_pullback || weekly_phase == "rising") && ma_aligned {
        return 4.0;
    }
    if ma_aligned && latest_zxdkx >= previous_zxdkx && latest_ma25 >= latest_ma25_prev {
        return 4.0;
    }
    if latest_close >= latest_zxdkx {
        return 3.0;
    }
    if latest_close >= latest_zxdkx * 0.97 {
        return 2.0;
    }
    1.0
}

pub fn score_b2_price_position(
    close: &[f64],
    high: &[f64],
    low: &[f64],
    mode: B2PricePositionMode,
) -> f64 {
    if close.is_empty() || high.is_empty() || low.is_empty() {
        return 3.0;
    }
    let recent_high = max_tail(high, 120);
    let recent_low = min_tail(low, 120);
    let latest_high = high.last().copied().filter(|value| value.is_finite());
    let latest_low = low.last().copied().filter(|value| value.is_finite());
    let (Some(box_high), Some(box_low), Some(latest_high), Some(latest_low)) =
        (recent_high, recent_low, latest_high, latest_low)
    else {
        return 3.0;
    };
    if box_high <= box_low {
        return 3.0;
    }
    let current_mid_price = (latest_high + latest_low) / 2.0;
    let box_position = (current_mid_price - box_low) / (box_high - box_low);

    match mode {
        B2PricePositionMode::LowRiskRequired => {
            if (0.60..0.80).contains(&box_position) {
                return 4.0;
            }
            if (0.80..0.92).contains(&box_position) {
                return 2.0;
            }
        }
        B2PricePositionMode::BreakoutTolerant => {
            if (0.70..0.92).contains(&box_position) {
                return 5.0;
            }
            if (0.92..1.00).contains(&box_position) {
                return 4.0;
            }
        }
        B2PricePositionMode::Default => {}
    }

    if (0.70..0.85).contains(&box_position) {
        5.0
    } else if (0.60..0.70).contains(&box_position) || (0.85..0.92).contains(&box_position) {
        4.0
    } else if (0.50..0.60).contains(&box_position) || (0.92..1.00).contains(&box_position) {
        3.0
    } else if (0.40..0.50).contains(&box_position) || (1.00..1.08).contains(&box_position) {
        2.0
    } else {
        1.0
    }
}

pub fn score_b2_previous_abnormal_move(
    open: &[f64],
    close: &[f64],
    volume: &[f64],
    mode: B2PreviousAbnormalMoveMode,
) -> f64 {
    if close.len() < 2 || open.len() != close.len() || volume.len() != close.len() {
        return 3.0;
    }
    let start = volume.len().saturating_sub(90);
    let Some(event_idx) = volume[start..]
        .iter()
        .enumerate()
        .filter(|(_idx, value)| value.is_finite())
        .max_by(|left, right| {
            left.1
                .partial_cmp(right.1)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(idx, _value)| start + idx)
    else {
        return 3.0;
    };
    let abnormal_price = if close[event_idx] >= open[event_idx] {
        close[event_idx]
    } else {
        open[event_idx]
    };
    if abnormal_price <= 0.0 {
        return 1.0;
    }
    let mut min_low_after_event: Option<f64> = None;
    for idx in event_idx + 1..close.len() {
        let body_low = open[idx].min(close[idx]);
        if body_low.is_finite() {
            min_low_after_event =
                Some(min_low_after_event.map_or(body_low, |current| current.min(body_low)));
        }
    }
    let min_low_after_event =
        min_low_after_event.unwrap_or_else(|| open[event_idx].min(close[event_idx]));
    let redundant_price = abnormal_price * 0.90;
    if redundant_price <= 0.0 {
        return 1.0;
    }
    let position_pct = (min_low_after_event / redundant_price - 1.0) * 100.0;

    if position_pct > 10.0 {
        return 3.0;
    }
    match mode {
        B2PreviousAbnormalMoveMode::Strict => {
            if position_pct > -10.0 {
                3.0
            } else if position_pct > -30.0 {
                5.0
            } else if position_pct > -45.0 {
                3.0
            } else if position_pct > -55.0 {
                2.0
            } else {
                1.0
            }
        }
        B2PreviousAbnormalMoveMode::Lenient => {
            if position_pct > -15.0 {
                5.0
            } else if position_pct > -35.0 {
                3.0
            } else if position_pct > -55.0 {
                2.0
            } else {
                1.0
            }
        }
        B2PreviousAbnormalMoveMode::Default => {
            if position_pct > -25.0 {
                5.0
            } else if position_pct > -40.0 {
                3.0
            } else if position_pct > -55.0 {
                2.0
            } else {
                1.0
            }
        }
    }
}

pub fn infer_signal_type(
    latest_close: f64,
    latest_open: f64,
    trend_structure: f64,
    price_position: f64,
) -> &'static str {
    if trend_structure <= 2.0 {
        return "distribution_risk";
    }
    if latest_close >= latest_open && trend_structure >= 4.0 && price_position >= 3.0 {
        return "trend_start";
    }
    "rebound"
}

pub fn price_position_mode(profile: &MethodEnvironmentProfile) -> B2PricePositionMode {
    match profile_mode(Some(profile), "price_position") {
        "low_risk_required" => B2PricePositionMode::LowRiskRequired,
        "breakout_tolerant" => B2PricePositionMode::BreakoutTolerant,
        _ => B2PricePositionMode::Default,
    }
}

pub fn previous_abnormal_move_mode(
    profile: &MethodEnvironmentProfile,
) -> B2PreviousAbnormalMoveMode {
    match profile_mode(Some(profile), "previous_abnormal_move") {
        "strict" => B2PreviousAbnormalMoveMode::Strict,
        "lenient" => B2PreviousAbnormalMoveMode::Lenient,
        _ => B2PreviousAbnormalMoveMode::Default,
    }
}

fn profile_mode<'a>(profile: Option<&'a MethodEnvironmentProfile>, field: &str) -> &'a str {
    profile
        .and_then(|profile| profile.subscore_mode.get(field).map(String::as_str))
        .unwrap_or("default")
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
