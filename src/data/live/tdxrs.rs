use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use chrono::{NaiveDate, NaiveTime};
use tdxrs::net::async_client::AsyncTdxHqClient;
use tdxrs::protocol::constants::{
    DEFAULT_SERVERS, KLINE_DAILY, MARKET_BJ, MARKET_SH, MARKET_SZ, MAX_QUOTES_COUNT, fq_type,
};
use tdxrs::protocol::types::SecurityQuote;
use tokio::runtime::Builder;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::config::resolve_config_value;
use crate::data::capabilities::DataCapability;
use crate::data::live::{LiveIndexQuote, LiveQuoteReader, LiveStockQuote};

pub struct TdxrsConfig {
    pub pool_size: usize,
    pub connect_timeout_secs: f64,
    pub host: Option<(String, u16)>,
}

impl Default for TdxrsConfig {
    fn default() -> Self {
        Self {
            pool_size: 6,
            connect_timeout_secs: 5.0,
            host: None,
        }
    }
}

impl TdxrsConfig {
    pub fn from_env() -> anyhow::Result<Self> {
        let mut config = Self::default();
        if let Some(value) = resolve_config_value(None, "TDXRS_HOST") {
            let (host, port) = value
                .rsplit_once(':')
                .filter(|(host, _)| !host.is_empty())
                .context("TDXRS_HOST must use host:port format")?;
            let port = port
                .parse::<u16>()
                .ok()
                .filter(|port| *port > 0)
                .context("TDXRS_HOST must specify a valid port")?;
            config.host = Some((host.to_string(), port));
        }
        if let Some(value) = resolve_config_value(None, "TDXRS_POOL_SIZE") {
            config.pool_size = value
                .parse::<usize>()
                .context("TDXRS_POOL_SIZE must be a non-negative integer")?
                .clamp(1, 8);
        }
        Ok(config)
    }
}

pub fn parse_tdx_symbol(ts_code: &str) -> Option<(u8, &str)> {
    let (code, exchange) = ts_code.split_once('.')?;
    let market = match exchange {
        "SZ" => MARKET_SZ,
        "SH" => MARKET_SH,
        "BJ" => MARKET_BJ,
        _ => return None,
    };
    valid_tdx_code(code).then_some((market, code))
}

pub fn format_tdx_ts_code(market: u8, code: &str) -> Option<String> {
    let exchange = match market {
        MARKET_SZ => "SZ",
        MARKET_SH => "SH",
        MARKET_BJ => "BJ",
        _ => return None,
    };
    valid_tdx_code(code).then(|| format!("{code}.{exchange}"))
}

fn valid_tdx_code(code: &str) -> bool {
    code.len() == 6 && code.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

pub fn normalize_tdx_servertime(raw: &str, fallback: &str) -> String {
    let parsed = (|| {
        let (hour, minute, second) = match raw.split_once(':') {
            Some((hour, rest)) => {
                let (minute, second) = rest.split_once(':')?;
                (hour, minute, second)
            }
            // SDK 将 10 点前的七位时间值原样返回。
            None if raw.len() == 7 => (raw.get(..1)?, raw.get(1..3)?, raw.get(3..)?),
            None => return None,
        };
        if !(1..=2).contains(&hour.len())
            || minute.len() != 2
            || ![hour, minute, second]
                .iter()
                .all(|component| component.bytes().all(|byte| byte.is_ascii_digit()))
        {
            return None;
        }
        NaiveTime::from_hms_opt(
            hour.parse().ok()?,
            minute.parse().ok()?,
            second.get(..2)?.parse().ok()?,
        )
    })();
    parsed.map_or_else(|| fallback.to_string(), |time| time.to_string())
}

pub fn normalize_tdx_stock_quote(
    quote: &SecurityQuote,
    trade_date: NaiveDate,
    fallback_trade_time: &str,
) -> Option<LiveStockQuote> {
    Some(LiveStockQuote {
        ts_code: valid_quote_symbol(quote)?,
        name: None,
        trade_date,
        trade_time: normalize_tdx_servertime(&quote.servertime, fallback_trade_time),
        open: quote.open,
        high: quote.high,
        low: quote.low,
        close: quote.price,
        pre_close: positive_price(quote.last_close),
        vol: quote.vol,
        amount: quote.amount / 1000.0,
    })
}

pub fn normalize_tdx_index_quote(
    quote: &SecurityQuote,
    trade_date: NaiveDate,
    fallback_trade_time: &str,
    breadth: Option<(u32, u32)>,
) -> Option<LiveIndexQuote> {
    Some(LiveIndexQuote {
        ts_code: valid_quote_symbol(quote)?,
        trade_date,
        trade_time: normalize_tdx_servertime(&quote.servertime, fallback_trade_time),
        open: quote.open,
        high: quote.high,
        low: quote.low,
        close: quote.price,
        pre_close: positive_price(quote.last_close),
        up_count: breadth.map(|counts| counts.0),
        down_count: breadth.map(|counts| counts.1),
    })
}

fn valid_quote_symbol(quote: &SecurityQuote) -> Option<String> {
    if [quote.price, quote.open, quote.high, quote.low]
        .into_iter()
        .any(|price| positive_price(price).is_none())
    {
        return None;
    }
    format_tdx_ts_code(quote.market, &quote.code)
}

fn positive_price(price: f64) -> Option<f64> {
    (price.is_finite() && price > 0.0).then_some(price)
}

pub struct TdxrsLiveReader {
    config: TdxrsConfig,
}

impl TdxrsLiveReader {
    pub fn new(mut config: TdxrsConfig) -> Self {
        config.pool_size = config.pool_size.clamp(1, 8);
        Self { config }
    }

    fn with_client<T>(
        &self,
        fetch: impl AsyncFnOnce(Arc<AsyncTdxHqClient>) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let pool_size = self.config.pool_size;
        let runtime = Builder::new_multi_thread()
            .worker_threads(pool_size.min(4))
            .enable_all()
            .build()
            .context("Failed to start TDX runtime")?;

        runtime.block_on(async {
            let mut client = AsyncTdxHqClient::with_pool_size(pool_size);
            let timeout_secs = self.config.connect_timeout_secs;
            let timeout =
                Duration::try_from_secs_f64(timeout_secs).context("Invalid TDX connect timeout")?;
            let connect = async {
                match &self.config.host {
                    Some((host, port)) => client.connect(host, *port, Some(timeout_secs)).await,
                    None => client.connect_to_any(Some(timeout_secs)).await,
                }
            };
            // SDK 只限制单次 TCP 连接时间，这里也给握手和连接池初始化设上限。
            let attempts = if self.config.host.is_some() {
                1
            } else {
                DEFAULT_SERVERS.len()
            };
            let connect_budget =
                timeout.saturating_mul((pool_size + attempts.saturating_sub(1)) as u32);
            let connected = tokio::time::timeout(connect_budget, connect)
                .await
                .context("TDX connection timed out")
                .and_then(|result| result.context("Failed to connect to TDX"))
                .and_then(|connected| connected.then_some(()).context("Failed to connect to TDX"));
            if let Err(error) = connected {
                client.disconnect().await;
                return Err(error);
            }
            client.auto_detect_phase();
            let client = Arc::new(client);
            let result = fetch(Arc::clone(&client)).await;
            client.disconnect().await;
            result
        })
    }

    async fn fetch_quotes(
        &self,
        client: Arc<AsyncTdxHqClient>,
        symbols: &[(u8, &str)],
    ) -> anyhow::Result<Vec<SecurityQuote>> {
        let permits = Arc::new(Semaphore::new(self.config.pool_size));
        let mut requests = JoinSet::new();
        for chunk in symbols.chunks(MAX_QUOTES_COUNT) {
            let permit = permits.clone().acquire_owned().await?;
            let client = Arc::clone(&client);
            let chunk: Vec<_> = chunk
                .iter()
                .map(|&(market, code)| (market, code.to_string()))
                .collect();
            requests.spawn(async move {
                let _permit = permit;
                let batch: Vec<_> = chunk
                    .iter()
                    .map(|(market, code)| (*market, code.as_str()))
                    .collect();
                tokio::time::timeout(Duration::from_secs(15), client.get_security_quotes(&batch))
                    .await
                    .context("TDX snapshot batch timed out")?
                    .context("Failed to fetch a TDX snapshot batch")
            });
        }
        let mut quotes = Vec::new();
        while let Some(batch) = requests.join_next().await {
            quotes.extend(batch??);
        }
        Ok(quotes)
    }

    async fn index_breadth(
        client: &AsyncTdxHqClient,
        quote: &SecurityQuote,
        trade_date: NaiveDate,
    ) -> Option<(u32, u32)> {
        let bars = tokio::time::timeout(
            Duration::from_secs(5),
            client.get_index_bars(KLINE_DAILY, quote.market, &quote.code, 0, 1, fq_type::NONE),
        )
        .await
        .ok()?
        .ok()?;
        let bar = bars.last()?;
        let bar_date = NaiveDate::from_ymd_opt(bar.year.try_into().ok()?, bar.month, bar.day)?;
        (trade_date == bar_date).then_some((bar.up_count, bar.down_count))
    }
}

impl LiveQuoteReader for TdxrsLiveReader {
    fn source_id(&self) -> String {
        "tdxrs".to_string()
    }

    fn capabilities(&self) -> BTreeSet<DataCapability> {
        BTreeSet::from([
            DataCapability::LiveStockSnapshot,
            DataCapability::LivePreClose,
            DataCapability::LiveIndexSnapshot,
        ])
    }

    fn fetch_stock_snapshots(
        &self,
        symbols: &[String],
        trade_date: NaiveDate,
        fallback_trade_time: &str,
    ) -> anyhow::Result<Vec<LiveStockQuote>> {
        let symbols: Vec<_> = symbols
            .iter()
            .filter_map(|code| parse_tdx_symbol(code))
            .collect();
        if symbols.is_empty() {
            return Ok(Vec::new());
        }
        self.with_client(async |client| {
            let quotes = self.fetch_quotes(client, &symbols).await?;
            let mut rows: Vec<_> = quotes
                .iter()
                .filter_map(|quote| {
                    normalize_tdx_stock_quote(quote, trade_date, fallback_trade_time)
                })
                .collect();
            rows.sort_unstable_by(|a, b| a.ts_code.cmp(&b.ts_code));
            Ok(rows)
        })
    }

    fn fetch_index_snapshots(
        &self,
        index_codes: &[&str],
        trade_date: NaiveDate,
        fallback_trade_time: &str,
    ) -> anyhow::Result<Vec<LiveIndexQuote>> {
        let symbols: Vec<_> = index_codes
            .iter()
            .filter_map(|code| parse_tdx_symbol(code))
            .collect();
        if symbols.is_empty() {
            return Ok(Vec::new());
        }
        self.with_client(async |client| {
            let quotes = self.fetch_quotes(Arc::clone(&client), &symbols).await?;
            let mut rows = Vec::new();
            for quote in quotes {
                let breadth = Self::index_breadth(&client, &quote, trade_date).await;
                if let Some(row) =
                    normalize_tdx_index_quote(&quote, trade_date, fallback_trade_time, breadth)
                {
                    rows.push(row);
                }
            }
            rows.sort_unstable_by(|a, b| a.ts_code.cmp(&b.ts_code));
            Ok(rows)
        })
    }
}
