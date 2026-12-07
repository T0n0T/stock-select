use std::collections::BTreeMap;

use chrono::NaiveDate;

use crate::environment::market_state_from_pct_changes;
use crate::factors::history::RAW_MARKET_AMOUNT_FACTOR;
use crate::factors::series::{FactorList, push_number};
use crate::model::PreparedRow;

pub(super) const MARKET_STATE_COLUMNS: &[&str] = &[
    "market_up_ratio",
    "market_ge5_ratio",
    "market_le_minus5_ratio",
    "market_median_pct_chg",
    "market_amount_ma5_ratio",
    "market_net_mf_to_amount_pct",
    "market_approx_limit_up_count",
    "market_approx_limit_down_count",
];

pub(crate) fn market_state_factors_by_date(
    rows: &[&PreparedRow],
) -> BTreeMap<NaiveDate, FactorList> {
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
        self.observe_values(
            row.open,
            row.close,
            row.volume,
            row.chg_d,
            row.db_factors.get(RAW_MARKET_AMOUNT_FACTOR).copied(),
            row.db_factors.get("net_mf_amount_to_amount_pct").copied(),
            row.db_factors.get("dist_to_up_limit_pct").copied(),
            row.db_factors.get("dist_to_down_limit_pct").copied(),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn observe_values(
        &mut self,
        open: f64,
        close: f64,
        volume: f64,
        chg_d: Option<f64>,
        raw_market_amount: Option<f64>,
        net_mf_amount_to_amount_pct: Option<f64>,
        dist_to_up_limit_pct: Option<f64>,
        dist_to_down_limit_pct: Option<f64>,
    ) {
        if let Some(pct_change) = chg_d.filter(|value| value.is_finite()) {
            self.pct_changes.push(pct_change);
        }
        if let Some(amount) = market_amount_from_values(open, close, volume, raw_market_amount)
            .filter(|value| value.is_finite())
        {
            self.amount_total += amount;
        }
        if let Some(net_mf) = net_mf_amount_to_amount_pct.filter(|value| value.is_finite()) {
            self.net_mf_total += net_mf;
            self.net_mf_count += 1;
        }
        if is_near_limit_value(dist_to_up_limit_pct) {
            self.approx_limit_up_count += 1;
        }
        if is_near_limit_value(dist_to_down_limit_pct) {
            self.approx_limit_down_count += 1;
        }
    }
}

/// Incrementally aggregates market state factors by trading date.
///
/// The streaming path uses the same aggregation logic as
/// [`market_state_factors_by_date`], without retaining every market row.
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

    /// 直接按列标量值聚合单行市场状态，供列式 Parquet 流式扫描路径复用，
    /// 避免为非候选股票构造 `PreparedRow` 与 `BTreeMap<String, f64>`。
    #[allow(clippy::too_many_arguments)]
    pub fn observe_values(
        &mut self,
        trade_date: NaiveDate,
        open: f64,
        close: f64,
        volume: f64,
        chg_d: Option<f64>,
        raw_market_amount: Option<f64>,
        net_mf_amount_to_amount_pct: Option<f64>,
        dist_to_up_limit_pct: Option<f64>,
        dist_to_down_limit_pct: Option<f64>,
    ) {
        self.accumulators
            .entry(trade_date)
            .or_default()
            .observe_values(
                open,
                close,
                volume,
                chg_d,
                raw_market_amount,
                net_mf_amount_to_amount_pct,
                dist_to_up_limit_pct,
                dist_to_down_limit_pct,
            );
    }

    pub fn finish(&self) -> BTreeMap<NaiveDate, FactorList> {
        market_state_factors_from_accumulators(&self.accumulators)
    }

    pub fn market_state_for_date(&self, pick_date: NaiveDate) -> Option<String> {
        let accumulator = self.accumulators.get(&pick_date);
        let pct_changes = accumulator
            .map(|accumulator| accumulator.pct_changes.clone())
            .unwrap_or_default();
        market_state_from_pct_changes(accumulator.is_some(), pct_changes)
    }
}

pub(super) fn market_state_factors_by_date_with_accumulators(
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

fn market_amount_from_values(
    open: f64,
    close: f64,
    volume: f64,
    raw_market_amount: Option<f64>,
) -> Option<f64> {
    raw_market_amount
        .filter(|value| value.is_finite())
        .or_else(|| {
            let amount = ((open + close) / 2.0) * volume;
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

fn is_near_limit_value(value: Option<f64>) -> bool {
    value.is_some_and(|value| value.is_finite() && value <= 0.2)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use chrono::{Duration, NaiveDate};

    use super::*;
    use crate::factors::types::FactorValue;
    use crate::model::PreparedRow;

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
    fn market_state_output_matches_the_columns_exported_for_training() {
        let day = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
        let row = test_prepared_row("000001.SZ", day, 10.0, 100.0, Some(1.0));
        let by_date = market_state_factors_by_date(&[&row]);
        let actual: Vec<_> = by_date[&day]
            .iter()
            .map(|(name, value)| {
                assert!(
                    matches!(value, FactorValue::Number(_) | FactorValue::Missing),
                    "{name}"
                );
                name.as_str()
            })
            .collect();
        assert_eq!(actual, MARKET_STATE_COLUMNS);
    }

    #[test]
    fn accumulator_matches_full_market_state_build() {
        let first_date = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let mut rows = Vec::new();
        for (code, changes, amount) in [
            ("000001.SZ", [Some(1.0), Some(5.0), Some(-2.0)], 1_000.0),
            ("000002.SZ", [Some(-1.0), Some(6.0), Some(-6.0)], 2_000.0),
            ("000003.SZ", [Some(0.0), Some(-1.0), Some(2.0)], 3_000.0),
        ] {
            for (offset, chg_d) in changes.into_iter().enumerate() {
                let trade_date = first_date + Duration::days(offset as i64);
                let mut row = test_prepared_row(code, trade_date, 10.0, 100.0, chg_d);
                row.db_factors
                    .insert(RAW_MARKET_AMOUNT_FACTOR.to_string(), amount);
                row.db_factors.insert(
                    "net_mf_amount_to_amount_pct".to_string(),
                    offset as f64 + 0.25,
                );
                if offset == 1 {
                    row.db_factors
                        .insert("dist_to_up_limit_pct".to_string(), 0.1);
                }
                if offset == 2 {
                    row.db_factors
                        .insert("dist_to_down_limit_pct".to_string(), 0.2);
                }
                rows.push(row);
            }
        }

        let row_refs = rows.iter().collect::<Vec<_>>();
        let mut accumulator = MarketStateByDateAccumulator::new();
        for row in &rows {
            accumulator.observe_row(row);
        }

        assert_eq!(
            accumulator.finish(),
            market_state_factors_by_date(&row_refs)
        );
    }

    #[test]
    fn empty_and_non_finite_inputs_produce_finite_market_factors() {
        let empty_rows: [&PreparedRow; 0] = [];
        let empty_accumulator = MarketStateByDateAccumulator::new();
        assert_eq!(
            empty_accumulator.finish(),
            market_state_factors_by_date(&empty_rows)
        );

        let trade_date = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let mut invalid_row =
            test_prepared_row("000001.SZ", trade_date, 10.0, 100.0, Some(f64::NAN));
        invalid_row
            .db_factors
            .insert(RAW_MARKET_AMOUNT_FACTOR.to_string(), f64::INFINITY);
        invalid_row
            .db_factors
            .insert("net_mf_amount_to_amount_pct".to_string(), f64::NAN);
        invalid_row
            .db_factors
            .insert("dist_to_up_limit_pct".to_string(), f64::NAN);

        let valid_row = test_prepared_row("000002.SZ", trade_date, 10.0, 100.0, Some(2.0));
        let rows = [invalid_row, valid_row];
        let row_refs = rows.iter().collect::<Vec<_>>();
        let mut accumulator = MarketStateByDateAccumulator::new();
        for row in &rows {
            accumulator.observe_row(row);
        }

        let factors = accumulator.finish();
        assert_eq!(factors, market_state_factors_by_date(&row_refs));
        let date_factors = factors.get(&trade_date).unwrap();
        assert_eq!(date_factors[0].1, FactorValue::Number(1.0));
        assert_eq!(date_factors[3].1, FactorValue::Number(2.0));
        assert!(date_factors.iter().all(|(_, value)| match value {
            FactorValue::Number(number) => number.is_finite(),
            FactorValue::Category(_) | FactorValue::Bool(_) | FactorValue::Missing => true,
        }));
    }
}
