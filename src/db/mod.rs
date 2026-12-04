//! DuckDB client, SQL, mapping, and repository interfaces.

pub(crate) mod client;
pub(crate) mod mapper;
pub(crate) mod preflight;
pub mod repository;
pub(crate) mod sql;
#[cfg(test)]
mod tests;

pub use client::{
    DuckDbConnection, DuckDbLocation, open_duckdb, open_duckdb_with_auth, query_json,
};
pub(crate) use client::{DuckDbParameter, DuckDbRow};
pub use mapper::StockCacheMapper;
pub use repository::{MarketDataSource, MarketRepository, StreamOrder};
pub fn fetch_db_native_daily_dataset(
    duckdb_path: &str,
    start_date: chrono::NaiveDate,
    end_date: chrono::NaiveDate,
) -> anyhow::Result<crate::model::MarketDataset> {
    MarketRepository::new(duckdb_path).fetch_daily_dataset(start_date, end_date)
}

pub fn fetch_db_native_daily_window(
    duckdb_path: &str,
    start_date: chrono::NaiveDate,
    end_date: chrono::NaiveDate,
) -> anyhow::Result<Vec<crate::model::MarketRow>> {
    MarketRepository::new(duckdb_path).fetch_daily_window(start_date, end_date)
}

pub fn fetch_db_native_daily_rows_stream(
    duckdb_path: &str,
    start_date: chrono::NaiveDate,
    end_date: chrono::NaiveDate,
    consume: &mut dyn FnMut(crate::model::MarketRow) -> anyhow::Result<()>,
) -> anyhow::Result<std::collections::BTreeMap<String, crate::model::DbDataGap>> {
    MarketRepository::new(duckdb_path).fetch_daily_rows_stream(
        start_date,
        end_date,
        StreamOrder::SymbolAndDate,
        consume,
    )
}

pub fn fetch_db_native_daily_rows_unordered_stream(
    duckdb_path: &str,
    start_date: chrono::NaiveDate,
    end_date: chrono::NaiveDate,
    consume: &mut dyn FnMut(crate::model::MarketRow) -> anyhow::Result<()>,
) -> anyhow::Result<std::collections::BTreeMap<String, crate::model::DbDataGap>> {
    MarketRepository::new(duckdb_path).fetch_daily_rows_stream(
        start_date,
        end_date,
        StreamOrder::Unordered,
        consume,
    )
}

pub fn fetch_db_native_daily_window_for_intraday(
    duckdb_path: &str,
    start_date: chrono::NaiveDate,
    end_date: chrono::NaiveDate,
) -> anyhow::Result<Vec<crate::model::MarketRow>> {
    fetch_db_native_daily_window(duckdb_path, start_date, end_date)
}

pub fn fetch_db_native_daily_dataset_for_intraday(
    duckdb_path: &str,
    start_date: chrono::NaiveDate,
    end_date: chrono::NaiveDate,
) -> anyhow::Result<crate::model::MarketDataset> {
    fetch_db_native_daily_dataset(duckdb_path, start_date, end_date)
}

pub fn fetch_index_history(
    duckdb_path: &str,
    ts_code: &str,
    start_date: chrono::NaiveDate,
    end_date: chrono::NaiveDate,
) -> anyhow::Result<Vec<crate::model::MarketRow>> {
    MarketRepository::new(duckdb_path).fetch_index_history(ts_code, start_date, end_date)
}

pub fn resolve_previous_trade_date(
    duckdb_path: &str,
    trade_date: chrono::NaiveDate,
) -> anyhow::Result<chrono::NaiveDate> {
    MarketRepository::new(duckdb_path).resolve_previous_trade_date(trade_date)
}

pub fn fetch_stock_period_macd_states(
    duckdb_path: &str,
    symbols: &[String],
    pick_date: chrono::NaiveDate,
) -> anyhow::Result<Vec<crate::intraday::MacdPeriodState>> {
    MarketRepository::new(duckdb_path).fetch_stock_period_macd_states(symbols, pick_date)
}

pub fn fetch_instrument_info(
    duckdb_path: &str,
    codes: &[String],
) -> anyhow::Result<std::collections::BTreeMap<String, crate::model::InstrumentInfo>> {
    MarketRepository::new(duckdb_path).fetch_instrument_info(codes)
}
