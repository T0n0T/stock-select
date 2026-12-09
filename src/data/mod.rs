//! 统一市场数据获取层：通过能力声明屏蔽盘后直读与盘中实时加工细节。

use std::str::FromStr;

use crate::db::MarketDataSource;
use live::tdxrs::{TdxrsConfig, TdxrsLiveReader};
use live::tushare::TushareLiveReader;

pub mod capabilities;
pub(crate) mod czsc;
pub mod eod;
pub mod intraday;
pub mod live;
pub mod provider;

pub use capabilities::{DataCapability, DataFreshness, DataSourceDescriptor};
pub use eod::EodMarketDataProvider;
pub use intraday::IntradayMarketDataProvider;
pub use live::{CompositeLiveQuoteReader, LiveIndexQuote, LiveQuoteReader, LiveStockQuote};
pub use provider::{MarketDataProvider, MarketRegimeInputs, ScreeningDataLoad};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum IntradaySourceKind {
    #[default]
    Auto,
    Tushare,
    Tdx,
}

impl FromStr for IntradaySourceKind {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> anyhow::Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "tushare" => Ok(Self::Tushare),
            "tdx" | "tdxrs" => Ok(Self::Tdx),
            _ => anyhow::bail!("Invalid intraday source; expected auto, tushare, or tdx"),
        }
    }
}

pub fn build_live_quote_reader(
    kind: IntradaySourceKind,
    tushare_token: Option<&str>,
    tdx_config: TdxrsConfig,
) -> anyhow::Result<Box<dyn LiveQuoteReader>> {
    let token = tushare_token
        .map(str::trim)
        .filter(|token| !token.is_empty());
    match (kind, token) {
        (IntradaySourceKind::Auto, Some(token)) => {
            Ok(Box::new(CompositeLiveQuoteReader::new(vec![
                Box::new(TushareLiveReader::new(token.to_string())?),
                Box::new(TdxrsLiveReader::new(tdx_config)),
            ])?))
        }
        (IntradaySourceKind::Auto, None) => {
            eprintln!("[intraday] TUSHARE_TOKEN is unset; using tdxrs");
            Ok(Box::new(TdxrsLiveReader::new(tdx_config)))
        }
        (IntradaySourceKind::Tushare, Some(token)) => {
            Ok(Box::new(TushareLiveReader::new(token.to_string())?))
        }
        (IntradaySourceKind::Tushare, None) => {
            anyhow::bail!("TUSHARE_TOKEN is required for --intraday-source tushare")
        }
        (IntradaySourceKind::Tdx, _) => Ok(Box::new(TdxrsLiveReader::new(tdx_config))),
    }
}

pub fn build_market_data_provider(
    history: impl MarketDataSource + Send + Sync + 'static,
    history_configured: bool,
    live_reader: Option<Box<dyn LiveQuoteReader>>,
) -> Box<dyn MarketDataProvider> {
    match live_reader {
        Some(reader) => Box::new(IntradayMarketDataProvider::with_configured(
            history,
            history_configured,
            reader,
            "15:00:00",
        )),
        None => Box::new(EodMarketDataProvider::with_configured(
            history,
            history_configured,
        )),
    }
}
