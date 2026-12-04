use crate::factors::history::StockHistoryView;

use crate::factors::series::{
    FactorList, pct_change, push_bool, push_number, rolling_mean_series, slope_pct_values,
};
use crate::factors::types::FactorInputRow;

pub fn push_ma_support_factors(
    factors: &mut FactorList,
    latest_close: Option<f64>,
    latest_low: Option<f64>,
    latest_ma25: Option<f64>,
    _latest_zxdkx: Option<f64>,
    ma25_values: &[f64],
) {
    push_number(
        factors,
        "close_to_ma25_pct",
        pct_change(latest_close, latest_ma25),
    );
    push_number(
        factors,
        "ma25_slope_5d_pct",
        slope_pct_values(ma25_values, 5),
    );
    push_number(
        factors,
        "low_to_ma25_pct",
        pct_change(latest_low, latest_ma25),
    );
    push_bool(
        factors,
        "near_ma25_support_flag",
        latest_low
            .zip(latest_ma25)
            .map(|(low, ma25)| low <= ma25 * 1.03),
    );
    push_bool(
        factors,
        "ma_aligned_flag",
        latest_close
            .zip(latest_ma25.zip(_latest_zxdkx))
            .map(|(close, (ma25, zxdkx))| close >= ma25 && ma25 >= zxdkx),
    );
}

pub fn push_ma25_position_factors(
    factors: &mut FactorList,
    previous_close: Option<f64>,
    previous_ma25: Option<f64>,
    weekly_closes: &[f64],
) {
    push_number(
        factors,
        "prev_close_to_ma25_pct",
        pct_change(previous_close, previous_ma25),
    );
    push_bool(
        factors,
        "prev_close_above_ma25",
        previous_close
            .zip(previous_ma25)
            .map(|(close, ma25)| close > ma25),
    );

    let weekly_ma25 = rolling_mean_series(weekly_closes, 25, 25);
    let latest = weekly_closes
        .len()
        .checked_sub(1)
        .and_then(|idx| weekly_close_and_ma25(weekly_closes, &weekly_ma25, idx));
    let previous = weekly_closes
        .len()
        .checked_sub(2)
        .and_then(|idx| weekly_close_and_ma25(weekly_closes, &weekly_ma25, idx));

    push_number(
        factors,
        "close_to_weekly_ma25_pct",
        latest.and_then(|(close, ma25)| pct_change(Some(close), Some(ma25))),
    );
    push_number(
        factors,
        "prev_close_to_weekly_ma25_pct",
        previous.and_then(|(close, ma25)| pct_change(Some(close), Some(ma25))),
    );
    push_bool(
        factors,
        "prev_close_above_weekly_ma25",
        previous.map(|(close, ma25)| close > ma25),
    );
}

pub fn weekly_asof_closes(history: &[FactorInputRow]) -> Vec<f64> {
    StockHistoryView::from_input_rows(history)
        .weekly_closes()
        .to_vec()
}

fn weekly_close_and_ma25(closes: &[f64], ma25: &[Option<f64>], idx: usize) -> Option<(f64, f64)> {
    closes
        .get(idx)
        .copied()
        .zip(ma25.get(idx).copied().flatten())
        .filter(|(close, ma25)| close.is_finite() && ma25.is_finite())
}

pub fn push_b2_long_trend_factors(
    factors: &mut FactorList,
    close: &[f64],
    latest_close: Option<f64>,
    latest_ma60: Option<f64>,
) {
    let lt_r = b2_lt_r_series(close).last().copied().flatten();
    push_number(factors, "close_to_lt_r_pct", pct_change(latest_close, lt_r));
    push_number(factors, "lt_r_to_ma60_pct", pct_change(lt_r, latest_ma60));
}

fn b2_lt_r_series(close: &[f64]) -> Vec<Option<f64>> {
    let ma14 = rolling_mean_series(close, 14, 14);
    let ma28 = rolling_mean_series(close, 28, 28);
    let ma57 = rolling_mean_series(close, 57, 57);
    let ma114 = rolling_mean_series(close, 114, 114);
    (0..close.len())
        .map(|idx| match (ma14[idx], ma28[idx], ma57[idx], ma114[idx]) {
            (Some(a), Some(b), Some(c), Some(d)) if idx + 1 > 114 => Some((a + b + c + d) / 4.0),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::factors::types::FactorValue;

    fn find_value<'a>(factors: &'a FactorList, key: &str) -> Option<&'a FactorValue> {
        factors
            .iter()
            .rev()
            .find_map(|(name, value)| (name == key).then_some(value))
    }

    #[test]
    fn ma25_position_factors_include_previous_daily_and_weekly_distance() {
        let weekly_closes = (0..30)
            .map(|value| 100.0 + value as f64)
            .collect::<Vec<_>>();
        let mut factors = FactorList::new();

        push_ma25_position_factors(&mut factors, Some(88.0), Some(80.0), &weekly_closes);

        assert_eq!(
            find_value(&factors, "prev_close_to_ma25_pct"),
            Some(&FactorValue::Number(10.0))
        );
        assert_eq!(
            find_value(&factors, "prev_close_above_ma25"),
            Some(&FactorValue::Bool(true))
        );
        // 最新周收盘 129，最近 25 周均线 117；上一周收盘 128，上一周均线 116。
        assert_eq!(
            find_value(&factors, "close_to_weekly_ma25_pct"),
            Some(&FactorValue::Number(10.2564))
        );
        assert_eq!(
            find_value(&factors, "prev_close_to_weekly_ma25_pct"),
            Some(&FactorValue::Number(10.3448))
        );
        assert_eq!(
            find_value(&factors, "prev_close_above_weekly_ma25"),
            Some(&FactorValue::Bool(true))
        );
    }

    #[test]
    fn ma25_position_factors_are_missing_without_25_weekly_closes() {
        let weekly_closes = (0..24)
            .map(|value| 100.0 + value as f64)
            .collect::<Vec<_>>();
        let mut factors = FactorList::new();

        push_ma25_position_factors(&mut factors, Some(70.0), Some(80.0), &weekly_closes);

        assert_eq!(
            find_value(&factors, "prev_close_to_ma25_pct"),
            Some(&FactorValue::Number(-12.5))
        );
        assert_eq!(
            find_value(&factors, "prev_close_above_ma25"),
            Some(&FactorValue::Bool(false))
        );
        assert_eq!(
            find_value(&factors, "close_to_weekly_ma25_pct"),
            Some(&FactorValue::Missing)
        );
        assert_eq!(
            find_value(&factors, "prev_close_to_weekly_ma25_pct"),
            Some(&FactorValue::Missing)
        );
        assert_eq!(
            find_value(&factors, "prev_close_above_weekly_ma25"),
            Some(&FactorValue::Missing)
        );
    }
}
