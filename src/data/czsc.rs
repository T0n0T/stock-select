use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use stock_cache::calc::czsc::{CzscSnapshot, MultiPeriodCzscRow, OhlcBar};

use crate::data::{LiveStockQuote, MarketDataProvider};
use crate::factors::czsc::SNAPSHOT_PREFIXES;
use crate::model::PreparedRow;

pub(crate) fn refresh_live_czsc_factors(
    provider: &dyn MarketDataProvider,
    pick_date: NaiveDate,
    candidate_codes: &BTreeSet<String>,
    rows: &mut [PreparedRow],
) -> anyhow::Result<()> {
    let needs_update = rows
        .iter_mut()
        .filter(|row| {
            row.trade_date == pick_date
                && candidate_codes.contains(&row.ts_code)
                && row.db_factors.get("_czsc_live_recomputed") != Some(&1.0)
        })
        .collect::<Vec<_>>();
    if needs_update.is_empty() {
        return Ok(());
    }
    let symbols = needs_update
        .iter()
        .map(|row| row.ts_code.clone())
        .collect::<Vec<_>>();
    let mut factors_by_code = provider.load_live_czsc_factors(pick_date, &symbols)?;
    for row in needs_update {
        row.db_factors.retain(|key, _| !key.starts_with("_czsc_"));
        if let Some(factors) = factors_by_code.remove(&row.ts_code) {
            row.db_factors.extend(factors);
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(super) struct CzscPriceScale {
    live_qfq_scale: f64,
    qfq_to_prepared_scale: f64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{DataCapability, DataFreshness, DataSourceDescriptor};
    use crate::db::StreamOrder;
    use crate::model::{DbDataGap, InstrumentInfo};
    use stock_cache::calc::czsc::calculate_multi_period_czsc_for_dates;

    struct EmptyCzscProvider;

    impl MarketDataProvider for EmptyCzscProvider {
        fn descriptor(&self) -> DataSourceDescriptor {
            DataSourceDescriptor::new(
                "test",
                DataFreshness::IntradaySnapshot {
                    trade_time: "14:30:00".into(),
                },
                [DataCapability::LiveCzscStructure],
            )
        }

        fn load_screening_data(
            &self,
            _pick_date: NaiveDate,
        ) -> anyhow::Result<crate::data::ScreeningDataLoad> {
            anyhow::bail!("not used by this test")
        }

        fn stream_screening_rows(
            &self,
            _pick_date: NaiveDate,
            _order: StreamOrder,
            _consume: &mut dyn FnMut(crate::model::MarketRow) -> anyhow::Result<()>,
        ) -> anyhow::Result<BTreeMap<String, DbDataGap>> {
            Ok(BTreeMap::new())
        }

        fn load_index_history(
            &self,
            _ts_code: &str,
            _start_date: NaiveDate,
            _end_date: NaiveDate,
        ) -> anyhow::Result<Vec<crate::model::MarketRow>> {
            Ok(Vec::new())
        }

        fn load_market_regime_inputs(
            &self,
            _pick_date: NaiveDate,
        ) -> anyhow::Result<Option<crate::data::MarketRegimeInputs>> {
            Ok(None)
        }

        fn load_instrument_info(
            &self,
            _codes: &[String],
        ) -> anyhow::Result<BTreeMap<String, InstrumentInfo>> {
            Ok(BTreeMap::new())
        }
    }

    #[test]
    fn removes_old_czsc_snapshot_when_live_recompute_has_no_result() {
        let pick_date = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
        let mut row = PreparedRow {
            ts_code: "000001.SZ".into(),
            trade_date: pick_date,
            open: 10.0,
            high: 10.0,
            low: 10.0,
            close: 10.0,
            volume: 1.0,
            turnover_n: 1.0,
            turnover_rate: None,
            k: 0.0,
            d: 0.0,
            j: 0.0,
            zxdq: None,
            zxdkx: None,
            dif: 0.0,
            dea: 0.0,
            macd_hist: 0.0,
            ma25: None,
            ma60: None,
            ma144: None,
            chg_d: None,
            weekly_ma_bull: false,
            max_vol_not_bearish: false,
            v_shrink: false,
            safe_mode: false,
            lt_filter: false,
            db_factors: BTreeMap::from([
                ("_czsc_last_bi_mid".into(), 8.0),
                ("_czsc_weekly_status_code".into(), 4.0),
                ("rolling_ma25_qfq".into(), 9.0),
            ]),
        };
        refresh_live_czsc_factors(
            &EmptyCzscProvider,
            pick_date,
            &BTreeSet::from(["000001.SZ".into()]),
            std::slice::from_mut(&mut row),
        )
        .unwrap();

        assert!(row.db_factors.keys().all(|key| !key.starts_with("_czsc_")));
        assert_eq!(row.db_factors["rolling_ma25_qfq"], 9.0);
    }

    #[test]
    fn encodes_all_snapshot_prices_and_dates_on_the_prepared_price_basis() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
        let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
        let bar = OhlcBar {
            trade_date: date,
            open: Some(12.0),
            high: Some(13.0),
            low: Some(11.0),
            close: Some(12.0),
        };
        let mut rows =
            calculate_multi_period_czsc_for_dates(&[bar], &[date], Some(date), Some(date)).unwrap();
        let row = &mut rows[0];
        for (snapshot, status, direction) in [
            (&mut row.daily, "ok", "up"),
            (&mut row.weekly, "no_valid_zs", "down"),
            (&mut row.monthly, "insufficient_bis_for_zs", "up"),
        ] {
            snapshot.status = status.into();
            snapshot.last_bi_direction = Some(direction.into());
            snapshot.last_bi_high = Some(13.0);
            snapshot.last_bi_low = Some(11.0);
            snapshot.last_bi_mid = Some(12.0);
            snapshot.latest_zs_zg = Some(12.5);
            snapshot.latest_zs_zd = Some(11.5);
            snapshot.latest_zs_zz = Some(12.0);
            snapshot.recent_peak_high = Some(13.5);
            snapshot.post_peak_first_bear_open = Some(12.1);
            snapshot.post_peak_first_bear_high = Some(12.2);
            snapshot.post_peak_first_bear_low = Some(11.8);
            snapshot.post_peak_first_bear_close = Some(11.9);
            snapshot.last_bi_start_date = date.pred_opt();
            snapshot.recent_peak_date = Some(date);
            snapshot.post_peak_first_bear_missing = Some(false);
        }
        let scale = CzscPriceScale::new(12.0, 10.0, Some(9.0)).unwrap();
        let factors = scale.factors(row);

        assert_eq!(factors["_czsc_live_recomputed"], 1.0);
        for (prefix, status, direction) in [
            ("_czsc_", 4.0, 1.0),
            ("_czsc_weekly_", 3.0, -1.0),
            ("_czsc_monthly_", 2.0, 1.0),
        ] {
            assert_eq!(factors[&format!("{prefix}status_code")], status);
            assert_eq!(
                factors[&format!("{prefix}last_bi_direction_code")],
                direction
            );
            let day = (date - epoch).num_days() as f64;
            assert_eq!(factors[&format!("{prefix}last_bi_start_day")], day - 1.0);
            assert_eq!(factors[&format!("{prefix}recent_peak_day")], day);
            assert_eq!(
                factors[&format!("{prefix}post_peak_first_bear_missing")],
                0.0
            );
            assert!(!factors.contains_key(&format!("{prefix}post_peak_first_bear_day")));
            for (field, qfq) in [
                ("last_bi_high", 13.0),
                ("last_bi_low", 11.0),
                ("last_bi_mid", 12.0),
                ("latest_zs_zg", 12.5),
                ("latest_zs_zd", 11.5),
                ("latest_zs_zz", 12.0),
                ("recent_peak_high", 13.5),
                ("post_peak_first_bear_open", 12.1),
                ("post_peak_first_bear_high", 12.2),
                ("post_peak_first_bear_low", 11.8),
                ("post_peak_first_bear_close", 11.9),
            ] {
                assert_eq!(
                    factors[&format!("{prefix}{field}")].to_bits(),
                    (qfq * (10_f64 / 12.0)).to_bits(),
                    "{prefix}{field}"
                );
            }
        }
    }
}

impl CzscPriceScale {
    pub(super) fn new(
        previous_qfq_close: f64,
        previous_close: f64,
        pre_close: Option<f64>,
    ) -> Option<Self> {
        let live_qfq_scale =
            crate::intraday::live_qfq_scale(previous_qfq_close, previous_close, pre_close)?;
        // front_adjust_rows 对 T-1 使用相同除法，当日沿用 T-1 的 adj_factor。
        let qfq_to_prepared_scale = previous_close / previous_qfq_close;
        (qfq_to_prepared_scale.is_finite() && qfq_to_prepared_scale > 0.0).then_some(Self {
            live_qfq_scale,
            qfq_to_prepared_scale,
        })
    }

    pub(super) fn live_bar(self, quote: &LiveStockQuote) -> OhlcBar {
        let scale = self.live_qfq_scale;
        OhlcBar {
            trade_date: quote.trade_date,
            open: Some(quote.open * scale),
            high: Some(quote.high * scale),
            low: Some(quote.low * scale),
            close: Some(quote.close * scale),
        }
    }

    pub(super) fn factors(self, row: &MultiPeriodCzscRow) -> BTreeMap<String, f64> {
        let mut factors = BTreeMap::from([("_czsc_live_recomputed".to_owned(), 1.0)]);
        for ((prefix, _), snapshot) in
            SNAPSHOT_PREFIXES
                .iter()
                .zip([&row.daily, &row.weekly, &row.monthly])
        {
            self.insert_snapshot(&mut factors, prefix, snapshot);
        }
        factors
    }

    fn insert_snapshot(
        self,
        factors: &mut BTreeMap<String, f64>,
        prefix: &str,
        snapshot: &CzscSnapshot,
    ) {
        let mut insert = |key, value| {
            if let Some(value) = value {
                factors.insert(format!("{prefix}{key}"), value);
            }
        };
        let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
        let day = |date: Option<NaiveDate>| date.map(|date| (date - epoch).num_days() as f64);
        let price = |value: Option<f64>| value.map(|value| value * self.qfq_to_prepared_scale);
        let status = match snapshot.status.as_str() {
            "invalid_source_bar" => Some(0.0),
            "no_finished_bi" => Some(1.0),
            "insufficient_bis_for_zs" => Some(2.0),
            "no_valid_zs" => Some(3.0),
            "ok" => Some(4.0),
            _ => None,
        };
        let direction = match snapshot.last_bi_direction.as_deref() {
            Some("up") => Some(1.0),
            Some("down") => Some(-1.0),
            _ => None,
        };

        insert("snapshot_available", Some(1.0));
        insert("period_complete", Some(f64::from(snapshot.period_complete)));
        insert(
            "source_bar_valid",
            Some(f64::from(snapshot.source_bar_valid)),
        );
        insert("status_code", status);
        insert(
            "available_finished_bi_count",
            Some(snapshot.available_finished_bi_count as f64),
        );
        insert("recent_bi_count", Some(snapshot.recent_bi_count as f64));
        insert("last_bi_direction_code", direction);
        insert("last_bi_start_day", day(snapshot.last_bi_start_date));
        insert("last_bi_end_day", day(snapshot.last_bi_end_date));
        insert("last_bi_high", price(snapshot.last_bi_high));
        insert("last_bi_low", price(snapshot.last_bi_low));
        insert("last_bi_mid", price(snapshot.last_bi_mid));
        insert("latest_zs_start_day", day(snapshot.latest_zs_start_date));
        insert("latest_zs_end_day", day(snapshot.latest_zs_end_date));
        insert(
            "latest_zs_bi_count",
            snapshot.latest_zs_bi_count.map(|count| count as f64),
        );
        insert("latest_zs_zg", price(snapshot.latest_zs_zg));
        insert("latest_zs_zd", price(snapshot.latest_zs_zd));
        insert("latest_zs_zz", price(snapshot.latest_zs_zz));
        insert("recent_peak_day", day(snapshot.recent_peak_date));
        insert("recent_peak_high", price(snapshot.recent_peak_high));
        insert(
            "post_peak_first_bear_day",
            day(snapshot.post_peak_first_bear_date),
        );
        insert(
            "post_peak_first_bear_open",
            price(snapshot.post_peak_first_bear_open),
        );
        insert(
            "post_peak_first_bear_high",
            price(snapshot.post_peak_first_bear_high),
        );
        insert(
            "post_peak_first_bear_low",
            price(snapshot.post_peak_first_bear_low),
        );
        insert(
            "post_peak_first_bear_close",
            price(snapshot.post_peak_first_bear_close),
        );
        insert(
            "post_peak_first_bear_missing",
            snapshot.post_peak_first_bear_missing.map(f64::from),
        );
    }
}
