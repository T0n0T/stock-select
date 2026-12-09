use std::collections::BTreeSet;
use std::sync::Mutex;

use chrono::NaiveDate;

use crate::data::capabilities::DataCapability;
use crate::data::live::{LiveQuoteReader, LiveStockQuote};
use crate::intraday::{IntradaySnapshotProvider, TushareRestProvider, fetch_rt_k_snapshot};

/// Tushare `rt_k` 实时行情适配器。
///
/// 内部封装市场通配符批量拉取与单位归一化（股→手、元→千元）；
/// 对外只声明支持全市场个股快照，不声明指数快照能力。
pub struct TushareLiveReader<P: IntradaySnapshotProvider = TushareRestProvider> {
    provider: Mutex<P>,
}

impl TushareLiveReader<TushareRestProvider> {
    pub fn new(token: String) -> anyhow::Result<Self> {
        Ok(Self::from_provider(TushareRestProvider::new(token)?))
    }

    pub fn with_endpoint(token: String, endpoint: String) -> anyhow::Result<Self> {
        Ok(Self::from_provider(TushareRestProvider::with_endpoint(
            token, endpoint,
        )?))
    }
}

impl<P: IntradaySnapshotProvider> TushareLiveReader<P> {
    pub fn from_provider(provider: P) -> Self {
        Self {
            provider: Mutex::new(provider),
        }
    }
}

// SAFETY/SYNC: `Mutex<P>` is `Sync` whenever `P: Send`. `TushareRestProvider` is `Send`,
// and test fakes such as `StaticRtKProvider` (`RefCell` inside) are `Send` too.
impl<P: IntradaySnapshotProvider + Send> LiveQuoteReader for TushareLiveReader<P> {
    fn source_id(&self) -> String {
        "tushare".to_string()
    }

    fn capabilities(&self) -> BTreeSet<DataCapability> {
        BTreeSet::from([DataCapability::LiveStockSnapshot])
    }

    fn fetch_stock_snapshots(
        &self,
        _symbols: &[String],
        trade_date: NaiveDate,
        fallback_trade_time: &str,
    ) -> anyhow::Result<Vec<LiveStockQuote>> {
        let provider = self
            .provider
            .lock()
            .map_err(|_| anyhow::anyhow!("TushareLiveReader provider lock poisoned"))?;
        let rows = fetch_rt_k_snapshot(&*provider, trade_date, fallback_trade_time)?;
        Ok(rows
            .into_iter()
            .map(|row| LiveStockQuote {
                ts_code: row.ts_code,
                name: (!row.name.trim().is_empty()).then_some(row.name),
                trade_date: row.trade_date,
                trade_time: row.trade_time,
                open: row.open,
                high: row.high,
                low: row.low,
                close: row.close,
                pre_close: None,
                vol: row.vol,
                amount: row.amount,
            })
            .collect())
    }
}
