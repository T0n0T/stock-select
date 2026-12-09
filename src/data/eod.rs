use std::collections::BTreeMap;

use chrono::NaiveDate;

use crate::cache::prepared_cache_start_date;
use crate::data::capabilities::{DataCapability, DataFreshness, DataSourceDescriptor};
use crate::data::provider::{MarketDataProvider, MarketRegimeInputs, ScreeningDataLoad};
use crate::db::{MarketDataSource, StreamOrder};
use crate::model::{DbDataGap, InstrumentInfo, MarketRow};

/// 盘后（EOD）统一市场数据提供器：直接由历史存储读取收盘终态数据。
pub struct EodMarketDataProvider<S> {
    history: S,
    source_id: String,
    configured: bool,
}

impl<S: MarketDataSource> EodMarketDataProvider<S> {
    pub fn new(history: S) -> Self {
        Self {
            history,
            source_id: "duckdb_eod".to_string(),
            configured: true,
        }
    }

    pub fn with_configured(history: S, configured: bool) -> Self {
        Self {
            history,
            source_id: "duckdb_eod".to_string(),
            configured,
        }
    }

    pub fn history(&self) -> &S {
        &self.history
    }
}

impl<S: MarketDataSource + Send + Sync> MarketDataProvider for EodMarketDataProvider<S> {
    fn descriptor(&self) -> DataSourceDescriptor {
        if !self.configured {
            return DataSourceDescriptor::new(&self.source_id, DataFreshness::EodFinal, []);
        }
        DataSourceDescriptor::new(
            &self.source_id,
            DataFreshness::EodFinal,
            [
                DataCapability::DailyOhlcvHistory,
                DataCapability::SameDayEodFactorExtras,
                DataCapability::IndexDailyHistory,
                DataCapability::LimitListHistory,
                DataCapability::MarketRegimeFacts,
                DataCapability::InstrumentMetadata,
            ],
        )
    }

    fn load_screening_data(&self, pick_date: NaiveDate) -> anyhow::Result<ScreeningDataLoad> {
        let start_date = prepared_cache_start_date(pick_date);
        let dataset = self.history.fetch_daily_dataset(start_date, pick_date)?;
        Ok(ScreeningDataLoad {
            dataset,
            start_date,
            intraday_bars: BTreeMap::new(),
            extra_stats: BTreeMap::new(),
        })
    }

    fn stream_screening_rows(
        &self,
        pick_date: NaiveDate,
        order: StreamOrder,
        consume: &mut dyn FnMut(MarketRow) -> anyhow::Result<()>,
    ) -> anyhow::Result<BTreeMap<String, DbDataGap>> {
        let start_date = prepared_cache_start_date(pick_date);
        self.history
            .fetch_daily_rows_stream(start_date, pick_date, order, consume)
    }

    fn load_index_history(
        &self,
        ts_code: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> anyhow::Result<Vec<MarketRow>> {
        self.history
            .fetch_index_history(ts_code, start_date, end_date)
    }

    fn load_market_regime_inputs(
        &self,
        pick_date: NaiveDate,
    ) -> anyhow::Result<Option<MarketRegimeInputs>> {
        if !self.configured {
            return Ok(None);
        }
        self.history.fetch_eod_market_regime_inputs(pick_date)
    }

    fn load_instrument_info(
        &self,
        codes: &[String],
    ) -> anyhow::Result<BTreeMap<String, InstrumentInfo>> {
        if !self.configured || codes.is_empty() {
            return Ok(BTreeMap::new());
        }
        self.history.fetch_instrument_info(codes)
    }
}
