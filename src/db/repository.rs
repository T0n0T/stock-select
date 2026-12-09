use std::borrow::Cow;
use std::collections::BTreeMap;

use chrono::NaiveDate;
use stock_cache::calc::czsc::OhlcBar;

use super::client::{DuckDbConnection, DuckDbParameter, open_duckdb, quack_text_literal};
use super::mapper::{
    configure_daily_window_session, context_extras_from_row, db_native_market_row_from_db_row,
    db_native_pick_date_factor_columns, merge_pick_date_extras, merge_previous_month_macd,
    merge_sw_l2_extras, optional_f64, optional_option_f64,
};
use super::preflight::preflight_db_native_load;
use super::sql::{
    CACHE_TRADE_CALENDAR_QUERY, DB_NATIVE_DAILY_WINDOW_QUERY, DB_NATIVE_PREVIOUS_MONTH_MACD_QUERY,
    DB_NATIVE_SW_L2_EXTRAS_QUERY, EMPTY_DAILY_MACD_DEA_ASOF_RELATION, INDEX_HISTORY_QUERY,
    PREVIOUS_TRADE_DATE_QUERY, STOCK_BASIC_INFO_QUERY, STOCK_DAILY_MACD_DEA_PCTILE_QUERY,
    STOCK_PERIOD_MACD_STATE_QUERY, STOCK_QFQ_OHLC_HISTORY_QUERY, STOCK_RAW_CLOSES_QUERY,
    STOCK_TRADE_CALENDAR_QUERY, SW_L2_INDUSTRY_QUERY, StockCacheQueryBuilder,
};
use crate::config::resolve_db_check_tables;
use crate::environment::market_regime::{
    IntradayRegimeBaseline, MarketRegimeInputs, load_intraday_regime_baseline_from_duckdb,
    load_market_regime_inputs_series_from_duckdb,
};
use crate::intraday::MacdPeriodState;
use crate::model::{DbDataGap, InstrumentInfo, MarketDataset, MarketRow};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamOrder {
    SymbolAndDate,
    Unordered,
}

pub trait MarketDataSource {
    fn fetch_daily_dataset(
        &self,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> anyhow::Result<MarketDataset>;

    fn fetch_daily_window(
        &self,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> anyhow::Result<Vec<MarketRow>>;

    fn fetch_daily_rows_stream(
        &self,
        start_date: NaiveDate,
        end_date: NaiveDate,
        order: StreamOrder,
        consume: &mut dyn FnMut(MarketRow) -> anyhow::Result<()>,
    ) -> anyhow::Result<BTreeMap<String, DbDataGap>>;

    fn fetch_instrument_info(
        &self,
        codes: &[String],
    ) -> anyhow::Result<BTreeMap<String, InstrumentInfo>>;

    fn fetch_index_history(
        &self,
        ts_code: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> anyhow::Result<Vec<MarketRow>>;

    fn resolve_previous_trade_date(&self, trade_date: NaiveDate) -> anyhow::Result<NaiveDate>;

    fn fetch_trade_calendar(&self) -> anyhow::Result<Vec<NaiveDate>> {
        Ok(Vec::new())
    }

    fn fetch_stock_qfq_ohlc_history(
        &self,
        _symbols: &[String],
        _before_date: NaiveDate,
    ) -> anyhow::Result<BTreeMap<String, Vec<OhlcBar>>> {
        Ok(BTreeMap::new())
    }

    fn fetch_stock_raw_closes(
        &self,
        _symbols: &[String],
        _start_date: NaiveDate,
        _end_date: NaiveDate,
    ) -> anyhow::Result<Vec<(String, NaiveDate, f64)>> {
        Ok(Vec::new())
    }

    fn fetch_stock_period_macd_states(
        &self,
        symbols: &[String],
        pick_date: NaiveDate,
    ) -> anyhow::Result<Vec<MacdPeriodState>>;

    fn fetch_daily_macd_dea_pctiles(
        &self,
        _targets: &[(String, f64)],
        _pick_date: NaiveDate,
    ) -> anyhow::Result<BTreeMap<String, f64>> {
        Ok(BTreeMap::new())
    }

    fn fetch_eod_market_regime_inputs(
        &self,
        _pick_date: NaiveDate,
    ) -> anyhow::Result<Option<MarketRegimeInputs>> {
        Ok(None)
    }

    fn fetch_intraday_market_regime_baseline(
        &self,
        _previous_trade_date: NaiveDate,
    ) -> anyhow::Result<Option<IntradayRegimeBaseline>> {
        Ok(None)
    }
}

pub struct MarketRepository {
    duckdb_path: String,
}

impl MarketRepository {
    pub fn new(duckdb_path: &str) -> Self {
        Self {
            duckdb_path: duckdb_path.to_string(),
        }
    }

    fn has_trade_calendar(&self) -> anyhow::Result<bool> {
        Ok(!open_duckdb(&self.duckdb_path)?
            .table_columns("cache_trade_calendar")?
            .is_empty())
    }
}

impl MarketDataSource for MarketRepository {
    fn fetch_daily_dataset(
        &self,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> anyhow::Result<MarketDataset> {
        fetch_db_native_daily_dataset(&self.duckdb_path, start_date, end_date)
    }

    fn fetch_daily_window(
        &self,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> anyhow::Result<Vec<MarketRow>> {
        fetch_db_native_daily_window(&self.duckdb_path, start_date, end_date)
    }

    fn fetch_daily_rows_stream(
        &self,
        start_date: NaiveDate,
        end_date: NaiveDate,
        order: StreamOrder,
        consume: &mut dyn FnMut(MarketRow) -> anyhow::Result<()>,
    ) -> anyhow::Result<BTreeMap<String, DbDataGap>> {
        match order {
            StreamOrder::SymbolAndDate => {
                fetch_db_native_daily_rows_stream(&self.duckdb_path, start_date, end_date, consume)
            }
            StreamOrder::Unordered => fetch_db_native_daily_rows_unordered_stream(
                &self.duckdb_path,
                start_date,
                end_date,
                consume,
            ),
        }
    }

    fn fetch_instrument_info(
        &self,
        codes: &[String],
    ) -> anyhow::Result<BTreeMap<String, InstrumentInfo>> {
        fetch_instrument_info(&self.duckdb_path, codes)
    }

    fn fetch_index_history(
        &self,
        ts_code: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> anyhow::Result<Vec<MarketRow>> {
        fetch_index_history(&self.duckdb_path, ts_code, start_date, end_date)
    }

    fn resolve_previous_trade_date(&self, trade_date: NaiveDate) -> anyhow::Result<NaiveDate> {
        resolve_previous_trade_date(&self.duckdb_path, trade_date)
    }

    fn fetch_trade_calendar(&self) -> anyhow::Result<Vec<NaiveDate>> {
        let query = if self.has_trade_calendar()? {
            CACHE_TRADE_CALENDAR_QUERY
        } else {
            STOCK_TRADE_CALENDAR_QUERY
        };
        open_duckdb(&self.duckdb_path)?.query_map(query, &[], |row| row.try_get("trade_date"))
    }

    fn fetch_stock_qfq_ohlc_history(
        &self,
        symbols: &[String],
        before_date: NaiveDate,
    ) -> anyhow::Result<BTreeMap<String, Vec<OhlcBar>>> {
        let mut history = BTreeMap::<String, Vec<OhlcBar>>::new();
        if symbols.is_empty() {
            return Ok(history);
        }
        let columns = open_duckdb(&self.duckdb_path)?.table_columns("stock_stk_factor_pro")?;
        if !["open_qfq", "high_qfq", "low_qfq", "close_qfq"]
            .iter()
            .all(|column| columns.contains(*column))
        {
            return Ok(history);
        }
        let calendar_join = if self.has_trade_calendar()? {
            "INNER JOIN cache_trade_calendar c ON c.trade_date = s.trade_date"
        } else {
            ""
        };
        let query = STOCK_QFQ_OHLC_HISTORY_QUERY.replace("{calendar_join}", calendar_join);
        open_duckdb(&self.duckdb_path)?.query_for_each(
            &query,
            &[
                DuckDbParameter::TextList(symbols.to_vec()),
                DuckDbParameter::Date(before_date),
            ],
            |row| {
                Ok((
                    row.try_get::<String>("ts_code")?,
                    OhlcBar {
                        trade_date: row.try_get("trade_date")?,
                        open: optional_option_f64(&row, "open_qfq")?,
                        high: optional_option_f64(&row, "high_qfq")?,
                        low: optional_option_f64(&row, "low_qfq")?,
                        close: optional_option_f64(&row, "close_qfq")?,
                    },
                ))
            },
            |(code, bar)| {
                history.entry(code).or_default().push(bar);
                Ok(())
            },
        )?;
        Ok(history)
    }

    fn fetch_stock_raw_closes(
        &self,
        symbols: &[String],
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> anyhow::Result<Vec<(String, NaiveDate, f64)>> {
        if symbols.is_empty() {
            return Ok(Vec::new());
        }
        open_duckdb(&self.duckdb_path)?.query_map(
            STOCK_RAW_CLOSES_QUERY,
            &[
                DuckDbParameter::TextList(symbols.to_vec()),
                DuckDbParameter::Date(start_date),
                DuckDbParameter::Date(end_date),
            ],
            |row| {
                Ok((
                    row.try_get("ts_code")?,
                    row.try_get("trade_date")?,
                    row.try_get("close")?,
                ))
            },
        )
    }

    fn fetch_stock_period_macd_states(
        &self,
        symbols: &[String],
        pick_date: NaiveDate,
    ) -> anyhow::Result<Vec<MacdPeriodState>> {
        fetch_stock_period_macd_states(&self.duckdb_path, symbols, pick_date)
    }

    fn fetch_daily_macd_dea_pctiles(
        &self,
        targets: &[(String, f64)],
        pick_date: NaiveDate,
    ) -> anyhow::Result<BTreeMap<String, f64>> {
        if targets.is_empty() {
            return Ok(BTreeMap::new());
        }
        let client = open_duckdb(&self.duckdb_path)?;
        query_daily_macd_dea_pctiles(&client, targets, pick_date)
    }

    fn fetch_eod_market_regime_inputs(
        &self,
        pick_date: NaiveDate,
    ) -> anyhow::Result<Option<MarketRegimeInputs>> {
        fetch_eod_market_regime_inputs(&self.duckdb_path, pick_date)
    }

    fn fetch_intraday_market_regime_baseline(
        &self,
        previous_trade_date: NaiveDate,
    ) -> anyhow::Result<Option<IntradayRegimeBaseline>> {
        if self.duckdb_path.trim().is_empty() {
            return Ok(None);
        }
        let client = open_duckdb(&self.duckdb_path)?;
        load_intraday_regime_baseline_from_duckdb(&client, previous_trade_date).map(Some)
    }
}

pub(super) fn query_daily_macd_dea_pctiles(
    client: &DuckDbConnection,
    targets: &[(String, f64)],
    pick_date: NaiveDate,
) -> anyhow::Result<BTreeMap<String, f64>> {
    if targets.is_empty()
        || !client
            .table_columns("stock_stk_factor_pro")?
            .contains("macd_dea_qfq")
    {
        return Ok(BTreeMap::new());
    }
    let columns = client.table_columns("calc_daily_indicators")?;
    let query = if [
        "ts_code",
        "trade_date",
        "source_dataset",
        "calc_version",
        "daily_macd_dea_asof",
    ]
    .iter()
    .all(|column| columns.contains(*column))
    {
        Cow::Borrowed(STOCK_DAILY_MACD_DEA_PCTILE_QUERY)
    } else {
        Cow::Owned(
            STOCK_DAILY_MACD_DEA_PCTILE_QUERY
                .replace("calc_daily_indicators", EMPTY_DAILY_MACD_DEA_ASOF_RELATION),
        )
    };
    let (symbols, values) = targets.iter().cloned().unzip();
    client
        .query_map(
            &query,
            &[
                DuckDbParameter::TextList(symbols),
                DuckDbParameter::FloatList(values),
                DuckDbParameter::Date(pick_date),
            ],
            |row| {
                Ok((
                    row.try_get("ts_code")?,
                    row.try_get("macd_daily_dea_pctile")?,
                ))
            },
        )
        .map(|rows| rows.into_iter().collect())
}

pub(crate) fn fetch_db_native_daily_window(
    duckdb_path: &str,
    start_date: NaiveDate,
    end_date: NaiveDate,
) -> anyhow::Result<Vec<MarketRow>> {
    Ok(fetch_db_native_daily_dataset(duckdb_path, start_date, end_date)?.rows)
}

pub(crate) fn fetch_db_native_daily_dataset(
    duckdb_path: &str,
    start_date: NaiveDate,
    end_date: NaiveDate,
) -> anyhow::Result<MarketDataset> {
    fetch_db_native_daily_dataset_with_preflight(duckdb_path, start_date, end_date)
}

pub(crate) fn fetch_db_native_daily_rows_stream(
    duckdb_path: &str,
    start_date: NaiveDate,
    end_date: NaiveDate,
    consume: &mut dyn FnMut(MarketRow) -> anyhow::Result<()>,
) -> anyhow::Result<BTreeMap<String, DbDataGap>> {
    fetch_db_native_daily_rows_stream_with_order(duckdb_path, start_date, end_date, true, consume)
}

pub(crate) fn fetch_db_native_daily_rows_unordered_stream(
    duckdb_path: &str,
    start_date: NaiveDate,
    end_date: NaiveDate,
    consume: &mut dyn FnMut(MarketRow) -> anyhow::Result<()>,
) -> anyhow::Result<BTreeMap<String, DbDataGap>> {
    fetch_db_native_daily_rows_stream_with_order(duckdb_path, start_date, end_date, false, consume)
}

// 身份核验 SQL 与 Python dataset/标签共用；不按尾号改码，也不拼接不同前复权基准。
pub(crate) fn canonical_daily_window_query(
    client: &DuckDbConnection,
    query: &str,
) -> anyhow::Result<String> {
    let old_codes =
        client.query_map(include_str!("../../ml/security_aliases.sql"), &[], |row| {
            row.try_get::<String>("old_code")
        })?;
    let query = query.trim_end().trim_end_matches(';');
    if old_codes.is_empty() {
        return Ok(query.to_string());
    }
    let literals = old_codes
        .iter()
        .map(|code| quack_text_literal(code))
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(format!(
        "{query} AND s.ts_code NOT IN ({})",
        literals.join(", ")
    ))
}

pub(crate) fn fetch_db_native_daily_rows_stream_with_order(
    duckdb_path: &str,
    start_date: NaiveDate,
    end_date: NaiveDate,
    order_by_symbol: bool,
    consume: &mut dyn FnMut(MarketRow) -> anyhow::Result<()>,
) -> anyhow::Result<BTreeMap<String, DbDataGap>> {
    let strict_tables = resolve_db_check_tables()?;
    let client = open_duckdb(duckdb_path)?;
    configure_daily_window_session(&client)?;
    let plan = preflight_db_native_load(&client, start_date, end_date, &strict_tables)?;
    let mut pick_date_extras = BTreeMap::new();
    let pick_date_extras_query =
        plan.adapt_query(&StockCacheQueryBuilder::pick_date_extras_query());
    let pick_date_factor_columns = db_native_pick_date_factor_columns();
    client.query_for_each(
        &pick_date_extras_query,
        &[DuckDbParameter::Date(end_date)],
        |row| {
            let ts_code = row.try_get("ts_code")?;
            let trade_date = row.try_get("trade_date")?;
            let mut factors = BTreeMap::new();
            for column in &pick_date_factor_columns {
                if let Some(value) = optional_option_f64(&row, column.as_str())?
                    && value.is_finite()
                {
                    factors.insert(column.clone(), value);
                }
            }
            Ok((ts_code, trade_date, factors))
        },
        |(ts_code, trade_date, factors)| {
            if !factors.is_empty() {
                pick_date_extras.insert((ts_code, trade_date), factors);
            }
            Ok(())
        },
    )?;

    let mut previous_month_macd = BTreeMap::new();
    let previous_month_macd_query = plan.adapt_query(DB_NATIVE_PREVIOUS_MONTH_MACD_QUERY);
    client.query_for_each(
        &previous_month_macd_query,
        &[DuckDbParameter::Date(end_date)],
        |row| {
            Ok((
                row.try_get::<String>("ts_code")?,
                row.try_get::<NaiveDate>("trade_date")?,
                optional_option_f64(&row, "macd_monthly_hist")?.filter(|value| value.is_finite()),
            ))
        },
        |(ts_code, trade_date, histogram)| {
            if let Some(histogram) = histogram {
                previous_month_macd.insert(ts_code, (trade_date, histogram));
            }
            Ok(())
        },
    )?;

    let mut sw_l2_sector_extras: BTreeMap<(String, NaiveDate), BTreeMap<String, f64>> =
        BTreeMap::new();
    let sw_l2_sector_extras_query = plan.adapt_query(DB_NATIVE_SW_L2_EXTRAS_QUERY);
    client.query_for_each(
        &sw_l2_sector_extras_query,
        &[DuckDbParameter::Date(end_date)],
        |row| context_extras_from_row(&row),
        |(ts_code, trade_date, factors)| {
            if !factors.is_empty() {
                sw_l2_sector_extras
                    .entry((ts_code, trade_date))
                    .or_default()
                    .extend(factors);
            }
            Ok(())
        },
    )?;

    let base_query =
        canonical_daily_window_query(&client, &plan.adapt_query(DB_NATIVE_DAILY_WINDOW_QUERY))?;
    let query = base_query.trim_end().trim_end_matches(';');
    let ordered_query;
    let query = if order_by_symbol {
        ordered_query = format!("{query} ORDER BY s.ts_code ASC, s.trade_date ASC");
        ordered_query.as_str()
    } else {
        query
    };
    client.query_for_each(
        &query,
        &[
            DuckDbParameter::Date(start_date),
            DuckDbParameter::Date(end_date),
        ],
        db_native_market_row_from_db_row,
        |mut row| {
            if row.trade_date == end_date
                && let Some(extras) =
                    pick_date_extras.remove(&(row.ts_code.clone(), row.trade_date))
            {
                row.db_factors.extend(extras);
            }
            if let Some(&(trade_date, histogram)) = previous_month_macd.get(row.ts_code.as_str())
                && row.trade_date == trade_date
            {
                row.db_factors
                    .insert("macd_monthly_hist".to_string(), histogram);
            }
            if let Some(extras) = sw_l2_sector_extras.remove(&(row.ts_code.clone(), row.trade_date))
            {
                row.db_factors.extend(extras);
            }
            consume(row)
        },
    )?;
    Ok(plan.db_data_gaps)
}

pub(crate) fn fetch_db_native_daily_dataset_with_preflight(
    duckdb_path: &str,
    start_date: NaiveDate,
    end_date: NaiveDate,
) -> anyhow::Result<MarketDataset> {
    let strict_tables = resolve_db_check_tables()?;
    let client = open_duckdb(duckdb_path)?;
    configure_daily_window_session(&client)?;
    let plan = preflight_db_native_load(&client, start_date, end_date, &strict_tables)?;
    let query =
        canonical_daily_window_query(&client, &plan.adapt_query(DB_NATIVE_DAILY_WINDOW_QUERY))?;
    let mut market_rows = client.query_map(
        &query,
        &[
            DuckDbParameter::Date(start_date),
            DuckDbParameter::Date(end_date),
        ],
        db_native_market_row_from_db_row,
    )?;
    let pick_date_extras_query =
        plan.adapt_query(&StockCacheQueryBuilder::pick_date_extras_query());
    merge_pick_date_extras(&client, &pick_date_extras_query, end_date, &mut market_rows)?;
    let previous_month_macd_query = plan.adapt_query(DB_NATIVE_PREVIOUS_MONTH_MACD_QUERY);
    merge_previous_month_macd(
        &client,
        &previous_month_macd_query,
        end_date,
        &mut market_rows,
    )?;
    let sw_l2_sector_extras_query = plan.adapt_query(DB_NATIVE_SW_L2_EXTRAS_QUERY);
    merge_sw_l2_extras(
        &client,
        &sw_l2_sector_extras_query,
        end_date,
        &mut market_rows,
    )?;
    Ok(MarketDataset {
        rows: market_rows,
        db_data_gaps: plan.db_data_gaps,
    })
}

pub(crate) fn fetch_stock_period_macd_states(
    duckdb_path: &str,
    symbols: &[String],
    pick_date: NaiveDate,
) -> anyhow::Result<Vec<MacdPeriodState>> {
    if symbols.is_empty() {
        return Ok(Vec::new());
    }
    let client = open_duckdb(duckdb_path)?;
    client.query_map(
        STOCK_PERIOD_MACD_STATE_QUERY,
        &[
            DuckDbParameter::TextList(symbols.to_vec()),
            DuckDbParameter::Date(pick_date),
        ],
        |row| {
            Ok(MacdPeriodState {
                ts_code: row.try_get("ts_code")?,
                period_type: row.try_get("period_type")?,
                ema12: optional_f64(&row, "ema12")?,
                ema26: optional_f64(&row, "ema26")?,
                dea: optional_f64(&row, "dea")?,
                period_count: row.try_get("period_count")?,
            })
        },
    )
}

pub(crate) fn fetch_index_history(
    duckdb_path: &str,
    ts_code: &str,
    start_date: NaiveDate,
    end_date: NaiveDate,
) -> anyhow::Result<Vec<MarketRow>> {
    let client = open_duckdb(duckdb_path)?;
    query_index_history(&client, ts_code, start_date, end_date)
}

pub(super) fn query_index_history(
    client: &DuckDbConnection,
    ts_code: &str,
    start_date: NaiveDate,
    end_date: NaiveDate,
) -> anyhow::Result<Vec<MarketRow>> {
    let query = if client.table_columns("daily_index")?.is_empty()
        && !client.table_columns("index_idx_factor_pro")?.is_empty()
    {
        Cow::Owned(INDEX_HISTORY_QUERY.replace("FROM daily_index", "FROM index_idx_factor_pro"))
    } else {
        Cow::Borrowed(INDEX_HISTORY_QUERY)
    };
    client.query_map(
        &query,
        &[
            DuckDbParameter::Text(ts_code.to_string()),
            DuckDbParameter::Date(start_date),
            DuckDbParameter::Date(end_date),
        ],
        |row| {
            Ok(MarketRow {
                ts_code: row.try_get("ts_code")?,
                trade_date: row.try_get("trade_date")?,
                open: optional_f64(&row, "open")?,
                high: optional_f64(&row, "high")?,
                low: optional_f64(&row, "low")?,
                close: optional_f64(&row, "close")?,
                vol: optional_f64(&row, "vol")?,
                turnover_rate: None,
                adj_factor: None,
                db_factors: BTreeMap::new(),
            })
        },
    )
}

pub(crate) fn resolve_previous_trade_date(
    duckdb_path: &str,
    trade_date: NaiveDate,
) -> anyhow::Result<NaiveDate> {
    let client = open_duckdb(duckdb_path)?;
    let row = client
        .query_rows(
            PREVIOUS_TRADE_DATE_QUERY,
            &[DuckDbParameter::Date(trade_date)],
        )?
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("No previous trade date found before {trade_date}."))?;
    row.try_get::<Option<NaiveDate>>("trade_date")?
        .ok_or_else(|| anyhow::anyhow!("No previous trade date found before {trade_date}."))
}

pub(crate) fn fetch_instrument_info(
    duckdb_path: &str,
    symbols: &[String],
) -> anyhow::Result<BTreeMap<String, InstrumentInfo>> {
    if symbols.is_empty() {
        return Ok(BTreeMap::new());
    }

    let mut instruments = BTreeMap::new();
    let parameters = [DuckDbParameter::TextList(symbols.to_vec())];
    // Quack permits only one active streaming scan per connection. Keep the
    // name and industry scans on separate connections so both can be fetched.
    for row in open_duckdb(duckdb_path)?.query_rows(STOCK_BASIC_INFO_QUERY, &parameters)? {
        let code: String = row.try_get("ts_code")?;
        let name: Option<String> = row.try_get("name")?;
        if let Some(name) = clean_optional_text(name) {
            instruments
                .entry(code)
                .or_insert_with(|| InstrumentInfo {
                    name: None,
                    industry: None,
                })
                .name = Some(name);
        }
    }
    for row in open_duckdb(duckdb_path)?.query_rows(SW_L2_INDUSTRY_QUERY, &parameters)? {
        let code: String = row.try_get("ts_code")?;
        let industry: Option<String> = row.try_get("industry")?;
        if let Some(industry) = clean_optional_text(industry) {
            instruments
                .entry(code)
                .or_insert_with(|| InstrumentInfo {
                    name: None,
                    industry: None,
                })
                .industry = Some(industry);
        }
    }
    Ok(instruments)
}

pub(crate) fn fetch_eod_market_regime_inputs(
    duckdb_path: &str,
    pick_date: NaiveDate,
) -> anyhow::Result<Option<MarketRegimeInputs>> {
    if duckdb_path.trim().is_empty() {
        return Ok(None);
    }
    let client = open_duckdb(duckdb_path)?;
    let mut series = load_market_regime_inputs_series_from_duckdb(&client, pick_date, pick_date)?;
    Ok(series.pop())
}

pub(crate) fn clean_optional_text(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}
