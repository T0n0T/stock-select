pub mod tdxrs;
pub mod tushare;

use std::collections::BTreeSet;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::data::capabilities::DataCapability;
use crate::intraday::IntradaySnapshotRow;

/// 标准化后的盘中个股实时快照。
///
/// 单位约定与 `MarketRow` / `stock_stk_factor_pro` 完全对齐：
/// - `vol`：手（100 股）
/// - `amount`：千元
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveStockQuote {
    pub ts_code: String,
    pub name: Option<String>,
    pub trade_date: NaiveDate,
    pub trade_time: String,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub pre_close: Option<f64>,
    pub vol: f64,
    pub amount: f64,
}

impl LiveStockQuote {
    pub fn to_snapshot_row(&self) -> IntradaySnapshotRow {
        IntradaySnapshotRow {
            ts_code: self.ts_code.clone(),
            name: self.name.clone().unwrap_or_default(),
            trade_date: self.trade_date,
            trade_time: self.trade_time.clone(),
            open: self.open,
            high: self.high,
            low: self.low,
            close: self.close,
            vol: self.vol,
            amount: self.amount,
        }
    }
}

/// 标准化后的盘中核心指数实时快照。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveIndexQuote {
    pub ts_code: String,
    pub trade_date: NaiveDate,
    pub trade_time: String,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub pre_close: Option<f64>,
    pub up_count: Option<u32>,
    pub down_count: Option<u32>,
}

/// 内层实时数据源读取器 seam：屏蔽 Tushare `rt_k` 与 `tdxrs` 的协议/分片/单位差异。
pub trait LiveQuoteReader: Send + Sync {
    fn source_id(&self) -> String;

    fn capabilities(&self) -> BTreeSet<DataCapability>;

    fn fetch_stock_snapshots(
        &self,
        symbols: &[String],
        trade_date: NaiveDate,
        fallback_trade_time: &str,
    ) -> anyhow::Result<Vec<LiveStockQuote>>;

    fn fetch_index_snapshots(
        &self,
        _index_codes: &[&str],
        _trade_date: NaiveDate,
        _fallback_trade_time: &str,
    ) -> anyhow::Result<Vec<LiveIndexQuote>> {
        Ok(Vec::new())
    }
}

/// 互补组合实时读取器：按优先级路由并支持自动回退。
///
/// 例如 `[TushareLiveReader, TdxrsLiveReader]`：
/// - 全市场个股快照优先走更快的 Tushare `rt_k`，失败或返回空时自动回退到 `tdxrs`；
/// - 核心指数快照按能力声明直接路由到具备 `LiveIndexSnapshot` 能力的 `tdxrs`。
pub struct CompositeLiveQuoteReader {
    readers: Vec<Box<dyn LiveQuoteReader>>,
}

impl CompositeLiveQuoteReader {
    pub fn new(readers: Vec<Box<dyn LiveQuoteReader>>) -> anyhow::Result<Self> {
        if readers.is_empty() {
            anyhow::bail!("CompositeLiveQuoteReader requires at least one live quote reader.");
        }
        Ok(Self { readers })
    }
}

impl LiveQuoteReader for CompositeLiveQuoteReader {
    fn source_id(&self) -> String {
        self.readers
            .iter()
            .map(|reader| reader.source_id())
            .collect::<Vec<_>>()
            .join("+")
    }

    fn capabilities(&self) -> BTreeSet<DataCapability> {
        self.readers
            .iter()
            .flat_map(|reader| reader.capabilities())
            .collect()
    }

    fn fetch_stock_snapshots(
        &self,
        symbols: &[String],
        trade_date: NaiveDate,
        fallback_trade_time: &str,
    ) -> anyhow::Result<Vec<LiveStockQuote>> {
        let capable: Vec<&Box<dyn LiveQuoteReader>> = self
            .readers
            .iter()
            .filter(|reader| {
                reader
                    .capabilities()
                    .contains(&DataCapability::LiveStockSnapshot)
            })
            .collect();
        if capable.is_empty() {
            anyhow::bail!("No configured live quote reader supports LiveStockSnapshot.");
        }

        let mut last_err: Option<anyhow::Error> = None;
        for (idx, reader) in capable.iter().enumerate() {
            match reader.fetch_stock_snapshots(symbols, trade_date, fallback_trade_time) {
                Ok(rows) if !rows.is_empty() => return Ok(rows),
                Ok(_) => {
                    let err = anyhow::anyhow!(
                        "live stock snapshot reader '{}' returned no rows",
                        reader.source_id()
                    );
                    if let Some(next) = capable.get(idx + 1) {
                        eprintln!(
                            "[intraday] stock snapshot fallback from={} to={} reason={}",
                            reader.source_id(),
                            next.source_id(),
                            err
                        );
                    }
                    last_err = Some(err);
                }
                Err(err) => {
                    if let Some(next) = capable.get(idx + 1) {
                        eprintln!(
                            "[intraday] stock snapshot fallback from={} to={} reason={err:#}",
                            reader.source_id(),
                            next.source_id()
                        );
                    }
                    last_err = Some(err);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| {
            anyhow::anyhow!("All configured live stock snapshot readers failed.")
        }))
    }

    fn fetch_index_snapshots(
        &self,
        index_codes: &[&str],
        trade_date: NaiveDate,
        fallback_trade_time: &str,
    ) -> anyhow::Result<Vec<LiveIndexQuote>> {
        let capable: Vec<&Box<dyn LiveQuoteReader>> = self
            .readers
            .iter()
            .filter(|reader| {
                reader
                    .capabilities()
                    .contains(&DataCapability::LiveIndexSnapshot)
            })
            .collect();
        if capable.is_empty() {
            return Ok(Vec::new());
        }

        let mut last_err: Option<anyhow::Error> = None;
        for (idx, reader) in capable.iter().enumerate() {
            match reader.fetch_index_snapshots(index_codes, trade_date, fallback_trade_time) {
                Ok(rows) if !rows.is_empty() => return Ok(rows),
                Ok(_) => {
                    let err = anyhow::anyhow!(
                        "live index snapshot reader '{}' returned no rows",
                        reader.source_id()
                    );
                    if let Some(next) = capable.get(idx + 1) {
                        eprintln!(
                            "[intraday] index snapshot fallback from={} to={} reason={}",
                            reader.source_id(),
                            next.source_id(),
                            err
                        );
                    }
                    last_err = Some(err);
                }
                Err(err) => {
                    if let Some(next) = capable.get(idx + 1) {
                        eprintln!(
                            "[intraday] index snapshot fallback from={} to={} reason={err:#}",
                            reader.source_id(),
                            next.source_id()
                        );
                    }
                    last_err = Some(err);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| {
            anyhow::anyhow!("All configured live index snapshot readers failed.")
        }))
    }
}
