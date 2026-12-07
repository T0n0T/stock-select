use std::cell::OnceCell;
use std::collections::BTreeMap;

use chrono::{Datelike, Days, NaiveDate};

use crate::factors::macd::macd_lines;
use crate::factors::series::rolling_mean_series;
use crate::factors::types::FactorInputRow;
use crate::factors::zx::zx_lines;
use crate::model::PreparedRow;

pub const RAW_MARKET_AMOUNT_FACTOR: &str = "_raw_market_amount";

const HISTORY_DB_FACTOR_KEYS: &[&str] = &[RAW_MARKET_AMOUNT_FACTOR];

#[derive(Debug, Clone, Copy)]
enum HistorySlice<'a> {
    Borrowed(&'a [&'a PreparedRow]),
    Owned(&'a [FactorInputRow]),
}

/// Read-only view over a single stock's chronological history with `OnceCell`-cached
/// derived series. Supports zero-copy borrowing of `&[&PreparedRow]` as well as
/// `&[FactorInputRow]` from candidate payloads.
pub struct StockHistoryView<'a> {
    rows: HistorySlice<'a>,
    pick_date: Option<NaiveDate>,
    close: OnceCell<Vec<f64>>,
    high: OnceCell<Vec<f64>>,
    low: OnceCell<Vec<f64>>,
    open: OnceCell<Vec<f64>>,
    volume: OnceCell<Vec<f64>>,
    turnover_basis: OnceCell<Vec<Option<f64>>>,
    ma25: OnceCell<Vec<Option<f64>>>,
    ma60: OnceCell<Vec<Option<f64>>>,
    zxdkx: OnceCell<Vec<Option<f64>>>,
    zxdq: OnceCell<Vec<Option<f64>>>,
    derived_zx: OnceCell<(Vec<f64>, Vec<Option<f64>>)>,
    dif: OnceCell<Vec<Option<f64>>>,
    dea: OnceCell<Vec<Option<f64>>>,
    macd_hist: OnceCell<Vec<Option<f64>>>,
    derived_macd: OnceCell<(Vec<f64>, Vec<f64>, Vec<f64>)>,
    resolved_dif_dea: OnceCell<(Vec<f64>, Vec<f64>)>,
    weekly_closes: OnceCell<Vec<f64>>,
    monthly_closes: OnceCell<Vec<f64>>,
    materialized_input_rows: OnceCell<Vec<FactorInputRow>>,
    filtered_latest_db_factors: OnceCell<BTreeMap<String, f64>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PeriodKind {
    Weekly,
    Monthly,
}

impl<'a> StockHistoryView<'a> {
    pub fn from_prepared(rows: &'a [&'a PreparedRow]) -> Self {
        Self::new(HistorySlice::Borrowed(rows), None)
    }

    pub fn from_prepared_for_pick_date(rows: &'a [&'a PreparedRow], pick_date: NaiveDate) -> Self {
        Self::new(HistorySlice::Borrowed(rows), Some(pick_date))
    }

    pub fn from_input_rows(rows: &'a [FactorInputRow]) -> Self {
        Self::new(HistorySlice::Owned(rows), None)
    }

    fn new(rows: HistorySlice<'a>, pick_date: Option<NaiveDate>) -> Self {
        Self {
            rows,
            pick_date,
            close: OnceCell::new(),
            high: OnceCell::new(),
            low: OnceCell::new(),
            open: OnceCell::new(),
            volume: OnceCell::new(),
            turnover_basis: OnceCell::new(),
            ma25: OnceCell::new(),
            ma60: OnceCell::new(),
            zxdkx: OnceCell::new(),
            zxdq: OnceCell::new(),
            derived_zx: OnceCell::new(),
            dif: OnceCell::new(),
            dea: OnceCell::new(),
            macd_hist: OnceCell::new(),
            derived_macd: OnceCell::new(),
            resolved_dif_dea: OnceCell::new(),
            weekly_closes: OnceCell::new(),
            monthly_closes: OnceCell::new(),
            materialized_input_rows: OnceCell::new(),
            filtered_latest_db_factors: OnceCell::new(),
        }
    }

    pub fn len(&self) -> usize {
        match self.rows {
            HistorySlice::Borrowed(rows) => rows.len(),
            HistorySlice::Owned(rows) => rows.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn close(&self) -> &[f64] {
        self.close.get_or_init(|| match self.rows {
            HistorySlice::Borrowed(rows) => rows.iter().map(|r| r.close).collect(),
            HistorySlice::Owned(rows) => rows.iter().map(|r| r.close).collect(),
        })
    }

    pub fn high(&self) -> &[f64] {
        self.high.get_or_init(|| match self.rows {
            HistorySlice::Borrowed(rows) => rows.iter().map(|r| r.high).collect(),
            HistorySlice::Owned(rows) => rows.iter().map(|r| r.high).collect(),
        })
    }

    pub fn low(&self) -> &[f64] {
        self.low.get_or_init(|| match self.rows {
            HistorySlice::Borrowed(rows) => rows.iter().map(|r| r.low).collect(),
            HistorySlice::Owned(rows) => rows.iter().map(|r| r.low).collect(),
        })
    }

    pub fn open(&self) -> &[f64] {
        self.open.get_or_init(|| match self.rows {
            HistorySlice::Borrowed(rows) => rows.iter().map(|r| r.open).collect(),
            HistorySlice::Owned(rows) => rows.iter().map(|r| r.open).collect(),
        })
    }

    pub fn volume(&self) -> &[f64] {
        self.volume.get_or_init(|| match self.rows {
            HistorySlice::Borrowed(rows) => rows.iter().map(|r| r.volume).collect(),
            HistorySlice::Owned(rows) => rows.iter().map(|r| r.volume).collect(),
        })
    }

    pub fn turnover_basis(&self) -> &[Option<f64>] {
        self.turnover_basis.get_or_init(|| match self.rows {
            HistorySlice::Borrowed(rows) => rows
                .iter()
                .map(|row| {
                    row.turnover_rate
                        .or_else(|| row.turnover_n.is_finite().then_some(row.turnover_n))
                })
                .collect(),
            HistorySlice::Owned(rows) => rows
                .iter()
                .map(|row| {
                    row.turnover_rate
                        .or_else(|| row.turnover_n.is_finite().then_some(row.turnover_n))
                })
                .collect(),
        })
    }

    pub fn ma25(&self) -> &[Option<f64>] {
        self.ma25.get_or_init(|| match self.rows {
            HistorySlice::Borrowed(rows) => {
                if rows.iter().all(|row| row.ma25.is_some()) {
                    rows.iter().map(|row| row.ma25).collect()
                } else {
                    let derived = rolling_mean_series(self.close(), 25, 25);
                    rows.iter()
                        .enumerate()
                        .map(|(idx, row)| row.ma25.or(derived[idx]))
                        .collect()
                }
            }
            HistorySlice::Owned(rows) => {
                if rows.iter().all(|row| row.ma25.is_some()) {
                    rows.iter().map(|row| row.ma25).collect()
                } else {
                    let derived = rolling_mean_series(self.close(), 25, 25);
                    rows.iter()
                        .enumerate()
                        .map(|(idx, row)| row.ma25.or(derived[idx]))
                        .collect()
                }
            }
        })
    }

    pub fn ma60(&self) -> &[Option<f64>] {
        self.ma60.get_or_init(|| match self.rows {
            HistorySlice::Borrowed(rows) => {
                if rows.iter().all(|row| row.ma60.is_some()) {
                    rows.iter().map(|row| row.ma60).collect()
                } else {
                    let derived = rolling_mean_series(self.close(), 60, 60);
                    rows.iter()
                        .enumerate()
                        .map(|(idx, row)| row.ma60.or(derived[idx]))
                        .collect()
                }
            }
            HistorySlice::Owned(rows) => {
                if rows.iter().all(|row| row.ma60.is_some()) {
                    rows.iter().map(|row| row.ma60).collect()
                } else {
                    let derived = rolling_mean_series(self.close(), 60, 60);
                    rows.iter()
                        .enumerate()
                        .map(|(idx, row)| row.ma60.or(derived[idx]))
                        .collect()
                }
            }
        })
    }

    fn derived_zx(&self) -> &(Vec<f64>, Vec<Option<f64>>) {
        self.derived_zx.get_or_init(|| zx_lines(self.close()))
    }

    pub fn zxdkx(&self) -> &[Option<f64>] {
        self.zxdkx.get_or_init(|| match self.rows {
            HistorySlice::Borrowed(rows) => {
                if rows.iter().all(|row| row.zxdkx.is_some()) {
                    rows.iter().map(|row| row.zxdkx).collect()
                } else {
                    let (_, derived_zxdkx) = self.derived_zx();
                    rows.iter()
                        .enumerate()
                        .map(|(idx, row)| row.zxdkx.or(derived_zxdkx[idx]))
                        .collect()
                }
            }
            HistorySlice::Owned(rows) => {
                if rows.iter().all(|row| row.zxdkx.is_some()) {
                    rows.iter().map(|row| row.zxdkx).collect()
                } else {
                    let (_, derived_zxdkx) = self.derived_zx();
                    rows.iter()
                        .enumerate()
                        .map(|(idx, row)| row.zxdkx.or(derived_zxdkx[idx]))
                        .collect()
                }
            }
        })
    }

    pub fn zxdq(&self) -> &[Option<f64>] {
        self.zxdq.get_or_init(|| match self.rows {
            HistorySlice::Borrowed(rows) => {
                if rows.iter().all(|row| row.zxdq.is_some()) {
                    rows.iter().map(|row| row.zxdq).collect()
                } else {
                    let (derived_zxdq, _) = self.derived_zx();
                    rows.iter()
                        .enumerate()
                        .map(|(idx, row)| Some(row.zxdq.unwrap_or(derived_zxdq[idx])))
                        .collect()
                }
            }
            HistorySlice::Owned(rows) => {
                if rows.iter().all(|row| row.zxdq.is_some()) {
                    rows.iter().map(|row| row.zxdq).collect()
                } else {
                    let (derived_zxdq, _) = self.derived_zx();
                    rows.iter()
                        .enumerate()
                        .map(|(idx, row)| Some(row.zxdq.unwrap_or(derived_zxdq[idx])))
                        .collect()
                }
            }
        })
    }

    pub fn dif(&self) -> &[Option<f64>] {
        self.dif.get_or_init(|| match self.rows {
            HistorySlice::Borrowed(rows) => rows.iter().map(|r| Some(r.dif)).collect(),
            HistorySlice::Owned(rows) => rows.iter().map(|r| r.dif).collect(),
        })
    }

    pub fn dea(&self) -> &[Option<f64>] {
        self.dea.get_or_init(|| match self.rows {
            HistorySlice::Borrowed(rows) => rows.iter().map(|r| Some(r.dea)).collect(),
            HistorySlice::Owned(rows) => rows.iter().map(|r| r.dea).collect(),
        })
    }

    pub fn macd_hist(&self) -> &[Option<f64>] {
        self.macd_hist.get_or_init(|| match self.rows {
            HistorySlice::Borrowed(rows) => rows.iter().map(|r| Some(r.macd_hist)).collect(),
            HistorySlice::Owned(rows) => rows.iter().map(|r| r.macd_hist).collect(),
        })
    }

    pub fn derived_macd(&self) -> (&[f64], &[f64], &[f64]) {
        let (dif, dea, hist) = self.derived_macd.get_or_init(|| macd_lines(self.close()));
        (dif, dea, hist)
    }

    pub fn weekly_closes(&self) -> &[f64] {
        self.weekly_closes
            .get_or_init(|| self.compute_period_closes(PeriodKind::Weekly))
    }

    pub fn monthly_closes(&self) -> &[f64] {
        self.monthly_closes
            .get_or_init(|| self.compute_period_closes(PeriodKind::Monthly))
    }

    pub fn latest_close(&self) -> Option<f64> {
        self.close().last().copied()
    }

    pub fn latest_low(&self) -> Option<f64> {
        self.low().last().copied()
    }

    pub fn latest_high(&self) -> Option<f64> {
        self.high().last().copied()
    }

    pub fn latest_volume(&self) -> Option<f64> {
        self.volume().last().copied()
    }

    pub fn previous_close(&self) -> Option<f64> {
        self.close().iter().rev().nth(1).copied()
    }

    pub fn previous_volume(&self) -> Option<f64> {
        self.volume().iter().rev().nth(1).copied()
    }

    pub fn latest_trade_date(&self) -> Option<NaiveDate> {
        match self.rows {
            HistorySlice::Borrowed(rows) => rows.last().map(|r| r.trade_date),
            HistorySlice::Owned(rows) => rows.last().and_then(|r| r.trade_date),
        }
    }

    pub fn latest_turnover_rate(&self) -> Option<f64> {
        self.turnover_basis().last().copied().flatten()
    }

    pub fn latest_db_factors(&self) -> Option<&BTreeMap<String, f64>> {
        match self.rows {
            HistorySlice::Borrowed(rows) => {
                let last = rows.last()?;
                if self
                    .pick_date
                    .is_none_or(|pick_date| last.trade_date == pick_date)
                {
                    Some(&last.db_factors)
                } else {
                    Some(
                        self.filtered_latest_db_factors
                            .get_or_init(|| required_history_db_factors(last)),
                    )
                }
            }
            HistorySlice::Owned(rows) => rows.last().map(|r| &r.db_factors),
        }
    }

    pub fn dated_candles(&self) -> Option<Vec<(NaiveDate, f64, f64)>> {
        match self.rows {
            HistorySlice::Borrowed(rows) => Some(
                rows.iter()
                    .map(|row| (row.trade_date, row.open, row.close))
                    .collect(),
            ),
            HistorySlice::Owned(rows) => rows
                .iter()
                .map(|row| row.trade_date.map(|date| (date, row.open, row.close)))
                .collect(),
        }
    }

    pub fn dated_volume(&self) -> Vec<(NaiveDate, f64)> {
        match self.rows {
            HistorySlice::Borrowed(rows) => rows
                .iter()
                .map(|row| (row.trade_date, row.volume))
                .collect(),
            HistorySlice::Owned(rows) => rows
                .iter()
                .filter_map(|row| row.trade_date.map(|date| (date, row.volume)))
                .collect(),
        }
    }

    /// Returns a `&[FactorInputRow]` slice for sub-modules that operate on `FactorInputRow`.
    /// For `Owned`, this is zero-cost. For `Borrowed`, it materializes once into a `OnceCell`.
    pub fn as_input_rows(&self) -> &[FactorInputRow] {
        match self.rows {
            HistorySlice::Owned(rows) => rows,
            HistorySlice::Borrowed(rows) => self.materialized_input_rows.get_or_init(|| {
                let latest_date = self.pick_date.or_else(|| rows.last().map(|r| r.trade_date));
                rows.iter()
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
                        db_factors: if latest_date == Some(row.trade_date) {
                            row.db_factors.clone()
                        } else {
                            required_history_db_factors(row)
                        },
                    })
                    .collect()
            }),
        }
    }

    #[cfg(test)]
    pub(crate) fn has_materialized_input_rows(&self) -> bool {
        self.materialized_input_rows.get().is_some()
    }

    pub(crate) fn row_trade_date(&self, idx: usize) -> Option<NaiveDate> {
        match self.rows {
            HistorySlice::Borrowed(rows) => rows.get(idx).map(|row| row.trade_date),
            HistorySlice::Owned(rows) => rows.get(idx).and_then(|row| row.trade_date),
        }
    }

    pub(crate) fn row_open(&self, idx: usize) -> f64 {
        match self.rows {
            HistorySlice::Borrowed(rows) => rows[idx].open,
            HistorySlice::Owned(rows) => rows[idx].open,
        }
    }

    pub(crate) fn row_low(&self, idx: usize) -> f64 {
        match self.rows {
            HistorySlice::Borrowed(rows) => rows[idx].low,
            HistorySlice::Owned(rows) => rows[idx].low,
        }
    }

    pub(crate) fn row_volume(&self, idx: usize) -> f64 {
        match self.rows {
            HistorySlice::Borrowed(rows) => rows[idx].volume,
            HistorySlice::Owned(rows) => rows[idx].volume,
        }
    }

    pub(crate) fn latest_d(&self) -> Option<f64> {
        match self.rows {
            HistorySlice::Borrowed(rows) => rows.last().map(|row| row.d),
            HistorySlice::Owned(rows) => rows.last().and_then(|row| row.d),
        }
    }

    pub(crate) fn row_db_factor(&self, idx: usize, key: &str) -> Option<f64> {
        match self.rows {
            HistorySlice::Owned(rows) => rows.get(idx)?.db_factors.get(key).copied(),
            HistorySlice::Borrowed(rows) => {
                let row = rows.get(idx)?;
                let latest_date = self.pick_date.or_else(|| rows.last().map(|r| r.trade_date));
                if latest_date == Some(row.trade_date) || is_required_history_db_factor_key(key) {
                    row.db_factors.get(key).copied()
                } else {
                    None
                }
            }
        }
    }

    pub(crate) fn resolved_dif_dea(&self) -> (&[f64], &[f64]) {
        let (dif, dea) = self.resolved_dif_dea.get_or_init(|| match self.rows {
            HistorySlice::Borrowed(rows) => (
                rows.iter().map(|row| row.dif).collect(),
                rows.iter().map(|row| row.dea).collect(),
            ),
            HistorySlice::Owned(rows) => {
                if rows
                    .iter()
                    .all(|row| row.dif.is_some() && row.dea.is_some())
                {
                    (
                        rows.iter().map(|row| row.dif.unwrap()).collect(),
                        rows.iter().map(|row| row.dea.unwrap()).collect(),
                    )
                } else {
                    let (derived_dif, derived_dea, _) = self.derived_macd();
                    (
                        rows.iter()
                            .enumerate()
                            .map(|(idx, row)| row.dif.unwrap_or(derived_dif[idx]))
                            .collect(),
                        rows.iter()
                            .enumerate()
                            .map(|(idx, row)| row.dea.unwrap_or(derived_dea[idx]))
                            .collect(),
                    )
                }
            }
        });
        (dif, dea)
    }

    pub(crate) fn dated_closes_or_synthetic(&self) -> Vec<(NaiveDate, f64)> {
        (0..self.len())
            .map(|idx| (self.row_date_or_synthetic(idx), self.row_close(idx)))
            .collect()
    }

    fn compute_period_closes(&self, kind: PeriodKind) -> Vec<f64> {
        let len = self.len();
        if len == 0 {
            return Vec::new();
        }
        let mut closes = Vec::new();
        let mut current_key: Option<i64> = None;
        for idx in 0..len {
            let date = self.row_date_or_synthetic(idx);
            let key = period_key(date, kind);
            if current_key.is_some_and(|current| current != key) {
                closes.push(self.row_close(idx - 1));
            }
            current_key = Some(key);
        }
        closes.push(self.row_close(len - 1));
        closes
    }

    fn row_date_or_synthetic(&self, idx: usize) -> NaiveDate {
        match self.rows {
            HistorySlice::Borrowed(rows) => rows[idx].trade_date,
            HistorySlice::Owned(rows) => rows[idx].trade_date.unwrap_or_else(|| {
                NaiveDate::from_ymd_opt(1970, 1, 1)
                    .unwrap()
                    .checked_add_days(Days::new(idx as u64))
                    .unwrap()
            }),
        }
    }

    pub(crate) fn row_close(&self, idx: usize) -> f64 {
        match self.rows {
            HistorySlice::Borrowed(rows) => rows[idx].close,
            HistorySlice::Owned(rows) => rows[idx].close,
        }
    }
}

fn period_key(date: NaiveDate, kind: PeriodKind) -> i64 {
    match kind {
        PeriodKind::Weekly => {
            let week = date.iso_week();
            i64::from(week.year()) * 100 + i64::from(week.week())
        }
        PeriodKind::Monthly => i64::from(date.year()) * 100 + i64::from(date.month()),
    }
}

fn is_required_history_db_factor_key(key: &str) -> bool {
    key.starts_with("_czsc_") || HISTORY_DB_FACTOR_KEYS.contains(&key)
}

pub(crate) fn required_history_db_factors(row: &PreparedRow) -> BTreeMap<String, f64> {
    row.db_factors
        .iter()
        .filter(|(key, _)| is_required_history_db_factor_key(key))
        .map(|(key, value)| (key.clone(), *value))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_prepared_rows() -> Vec<PreparedRow> {
        let start = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
        (0..40)
            .map(|offset| {
                let trade_date = start + chrono::Duration::days(offset);
                let close = 10.0 + offset as f64 * 0.25;
                PreparedRow {
                    ts_code: "000001.SZ".to_string(),
                    trade_date,
                    open: close - 0.1,
                    high: close + 0.2,
                    low: close - 0.2,
                    close,
                    volume: 1000.0 + offset as f64 * 10.0,
                    turnover_n: 50_000_000.0,
                    turnover_rate: Some(2.5),
                    chg_d: Some(0.5),
                    k: 50.0,
                    d: 50.0,
                    j: 50.0,
                    ma25: None,
                    ma60: None,
                    ma144: None,
                    zxdkx: None,
                    zxdq: None,
                    dif: 0.1,
                    dea: 0.05,
                    macd_hist: 0.1,
                    weekly_ma_bull: true,
                    max_vol_not_bearish: true,
                    v_shrink: false,
                    safe_mode: true,
                    lt_filter: true,
                    db_factors: BTreeMap::new(),
                }
            })
            .collect()
    }

    #[test]
    fn borrowed_and_owned_views_produce_identical_derived_series() {
        let prepared = sample_prepared_rows();
        let refs: Vec<&PreparedRow> = prepared.iter().collect();
        let borrowed = StockHistoryView::from_prepared(&refs);
        let owned_rows = borrowed.as_input_rows().to_vec();
        let owned = StockHistoryView::from_input_rows(&owned_rows);

        assert_eq!(borrowed.len(), owned.len());
        assert_eq!(borrowed.close(), owned.close());
        assert_eq!(borrowed.ma25(), owned.ma25());
        assert_eq!(borrowed.ma60(), owned.ma60());
        assert_eq!(borrowed.zxdkx(), owned.zxdkx());
        assert_eq!(borrowed.zxdq(), owned.zxdq());
        assert_eq!(borrowed.derived_macd(), owned.derived_macd());
        assert_eq!(borrowed.weekly_closes(), owned.weekly_closes());
        assert_eq!(borrowed.monthly_closes(), owned.monthly_closes());
        assert!(borrowed.weekly_closes().len() >= 5);
        assert!(borrowed.monthly_closes().len() >= 2);
    }

    #[test]
    fn borrowed_view_filters_latest_db_factors_when_last_row_precedes_pick_date() {
        let mut prepared = sample_prepared_rows();
        let last = prepared.last_mut().unwrap();
        last.db_factors.insert("pe".to_string(), 15.0);
        last.db_factors.insert("rolling_ma144_qfq".to_string(), 9.5);
        last.db_factors.insert("_stk_volume_ratio".to_string(), 1.8);
        last.db_factors
            .insert("_czsc_snapshot_available".to_string(), 1.0);
        last.db_factors
            .insert(RAW_MARKET_AMOUNT_FACTOR.to_string(), 1e12);

        let missing_pick_date = last.trade_date + chrono::Duration::days(1);
        let refs: Vec<&PreparedRow> = prepared.iter().collect();
        let view = StockHistoryView::from_prepared_for_pick_date(&refs, missing_pick_date);

        let latest = view.latest_db_factors().unwrap();
        assert_eq!(latest.get("_czsc_snapshot_available"), Some(&1.0));
        assert_eq!(latest.get(RAW_MARKET_AMOUNT_FACTOR), Some(&1e12));
        assert!(!latest.contains_key("pe"));
        assert!(!latest.contains_key("rolling_ma144_qfq"));
        assert!(!latest.contains_key("_stk_volume_ratio"));
        assert_eq!(latest, &view.as_input_rows().last().unwrap().db_factors);
    }
}
