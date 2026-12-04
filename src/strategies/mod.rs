use std::collections::BTreeMap;

use crate::factors::history::StockHistoryView;
use crate::indicators::macd;
use crate::model::{Candidate, PreparedRow};

pub mod b2;
pub mod scm_pbm;

#[derive(Debug, Clone, PartialEq)]
pub struct StrategyOutput {
    pub candidates: Vec<Candidate>,
    pub stats: BTreeMap<String, usize>,
}

pub(crate) fn group_refs_by_symbol<'a>(
    rows: &[&'a PreparedRow],
) -> BTreeMap<&'a str, Vec<&'a PreparedRow>> {
    let mut grouped = BTreeMap::<&str, Vec<&PreparedRow>>::new();
    for row in rows.iter().copied() {
        grouped.entry(row.ts_code.as_str()).or_default().push(row);
    }
    for history in grouped.values_mut() {
        history.sort_by_key(|row| row.trade_date);
    }
    grouped
}

pub(crate) fn sort_candidates(candidates: &mut [Candidate]) {
    candidates.sort_by(|left, right| left.code.cmp(&right.code));
}

pub(crate) fn latest_monthly_macd_dea_positive(history: &[&PreparedRow]) -> bool {
    if let Some(value) = latest_db_factor(history, "macd_monthly_dea") {
        return value > 0.0;
    }
    latest_macd_dea_positive(&monthly_asof_closes(history))
}

fn latest_db_factor(history: &[&PreparedRow], key: &str) -> Option<f64> {
    history
        .last()
        .and_then(|row| row.db_factors.get(key).copied())
        .filter(|value| value.is_finite())
}

pub(crate) fn latest_macd_dea_positive(closes: &[f64]) -> bool {
    if closes.is_empty() {
        return false;
    }
    let (_dif, dea, _hist) = macd(closes, 12, 26, 9);
    dea.last().is_some_and(|dea| dea.is_finite() && *dea > 0.0)
}

pub(crate) fn weekly_asof_closes(history: &[&PreparedRow]) -> Vec<f64> {
    StockHistoryView::from_prepared(history)
        .weekly_closes()
        .to_vec()
}

pub(crate) fn monthly_asof_closes(history: &[&PreparedRow]) -> Vec<f64> {
    StockHistoryView::from_prepared(history)
        .monthly_closes()
        .to_vec()
}
