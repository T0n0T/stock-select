use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use chrono::NaiveDate;
use stock_cache::calc::czsc::{OhlcBar, calculate_multi_period_czsc_for_dates};

use crate::cache::prepared_cache_start_date;
use crate::data::capabilities::{DataCapability, DataFreshness, DataSourceDescriptor};
use crate::data::czsc::CzscPriceScale;
use crate::data::live::{LiveIndexQuote, LiveQuoteReader, LiveStockQuote};
use crate::data::provider::{MarketDataProvider, MarketRegimeInputs, ScreeningDataLoad};
use crate::db::{MarketDataSource, StreamOrder};
use crate::environment::market_regime::{
    IntradayRegimeQuote, REGIME_INDEX_CODES, build_intraday_market_regime_inputs,
};
use crate::intraday::{
    IntradaySnapshotRow, MacdPeriodState, build_intraday_market_rows_with_pre_closes,
};
use crate::model::{DbDataGap, InstrumentInfo, IntradayTodayBar, MarketDataset, MarketRow};

struct IntradayRegimeHistory {
    previous_trade_date: NaiveDate,
    universe_symbols: Vec<String>,
    by_code: HashMap<String, SymbolRegimeHistory>,
}

struct SymbolRegimeHistory {
    previous_close: f64,
    ma20: Option<Ma20History>,
}

struct Ma20History {
    previous_qfq_close: f64,
    sum_19: f64,
}

impl IntradayRegimeHistory {
    fn from_rows(
        rows: &[MarketRow],
        previous_trade_date: NaiveDate,
        universe_symbols: Vec<String>,
    ) -> Self {
        let mut rows_by_code = HashMap::<&str, Vec<&MarketRow>>::new();
        for row in rows
            .iter()
            .filter(|row| row.trade_date <= previous_trade_date)
        {
            rows_by_code
                .entry(row.ts_code.as_str())
                .or_default()
                .push(row);
        }
        let by_code = rows_by_code
            .into_iter()
            .map(|(code, mut rows)| {
                if rows.len() > 19 {
                    rows.select_nth_unstable_by_key(18, |row| Reverse(row.trade_date));
                    rows.truncate(19);
                }
                rows.sort_unstable_by_key(|row| row.trade_date);
                let latest = rows.last().expect("history group always has a row");
                let qfq_close = |row: &MarketRow| {
                    row.db_factors
                        .get("_source_close_qfq")
                        .copied()
                        .filter(|price| price.is_finite() && *price > 0.0)
                };
                let ma20 = (rows.len() == 19)
                    .then(|| {
                        let previous_qfq_close = qfq_close(latest)?;
                        let sum_19 = rows
                            .iter()
                            .try_fold(0.0, |sum, row| Some(sum + qfq_close(row)?))?;
                        Some(Ma20History {
                            previous_qfq_close,
                            sum_19,
                        })
                    })
                    .flatten();
                (
                    code.to_owned(),
                    SymbolRegimeHistory {
                        previous_close: latest.close,
                        ma20,
                    },
                )
            })
            .collect();
        Self {
            previous_trade_date,
            universe_symbols,
            by_code,
        }
    }

    fn regime_quote(
        &self,
        quote: &LiveStockQuote,
        st_codes: &BTreeSet<String>,
    ) -> Option<IntradayRegimeQuote> {
        let history = self.by_code.get(&quote.ts_code);
        let pre_close = quote
            .pre_close
            .filter(|price| price.is_finite() && *price > 0.0)
            .or_else(|| history.map(|history| history.previous_close))?;
        let above_ma20 = history
            .and_then(|history| history.ma20.as_ref())
            .filter(|_| pre_close.is_finite() && pre_close > 0.0)
            .map(|ma20| {
                let live_qfq = quote.close * (ma20.previous_qfq_close / pre_close);
                live_qfq > (ma20.sum_19 + live_qfq) / 20.0
            });
        Some(IntradayRegimeQuote {
            ts_code: quote.ts_code.clone(),
            open: quote.open,
            high: quote.high,
            low: quote.low,
            close: quote.close,
            pre_close,
            above_ma20,
            is_st: st_codes.contains(&quote.ts_code)
                || quote
                    .name
                    .as_ref()
                    .is_some_and(|name| name.to_ascii_uppercase().contains("ST")),
        })
    }
}

type Dated<T> = Option<(NaiveDate, T)>;

/// 盘中统一市场数据提供器：内部组合历史底座与实时读取器，对外屏蔽一切盘中拼装细节。
pub struct IntradayMarketDataProvider<S> {
    history: S,
    history_configured: bool,
    live_reader: Box<dyn LiveQuoteReader>,
    fallback_trade_time: String,
    cached_stock_quotes: Mutex<Option<(NaiveDate, Vec<LiveStockQuote>)>>,
    cached_czsc_scales: Mutex<Dated<BTreeMap<String, CzscPriceScale>>>,
    cached_index_quotes: Mutex<BTreeMap<(NaiveDate, String), Option<LiveIndexQuote>>>,
    cached_regime_history: Mutex<Dated<Arc<IntradayRegimeHistory>>>,
    cached_regime_inputs: Mutex<Dated<Option<MarketRegimeInputs>>>,
}

impl<S: MarketDataSource> IntradayMarketDataProvider<S> {
    pub fn new(
        history: S,
        live_reader: Box<dyn LiveQuoteReader>,
        fallback_trade_time: impl Into<String>,
    ) -> Self {
        Self::with_configured(history, true, live_reader, fallback_trade_time)
    }

    pub fn with_configured(
        history: S,
        history_configured: bool,
        live_reader: Box<dyn LiveQuoteReader>,
        fallback_trade_time: impl Into<String>,
    ) -> Self {
        Self {
            history,
            history_configured,
            live_reader,
            fallback_trade_time: fallback_trade_time.into(),
            cached_stock_quotes: Mutex::new(None),
            cached_czsc_scales: Mutex::new(None),
            cached_index_quotes: Mutex::new(BTreeMap::new()),
            cached_regime_history: Mutex::new(None),
            cached_regime_inputs: Mutex::new(None),
        }
    }

    pub fn history(&self) -> &S {
        &self.history
    }

    /// 获取同一次运行内已缓存的盘中全市场实时快照（供后续阶段复用，避免重复拉数）。
    pub fn cached_stock_quotes(&self, pick_date: NaiveDate) -> Option<Vec<LiveStockQuote>> {
        self.cached_stock_quotes
            .lock()
            .ok()
            .and_then(|guard| match guard.as_ref() {
                Some((cached_date, rows)) if *cached_date == pick_date => Some(rows.clone()),
                _ => None,
            })
    }

    fn fetch_or_get_stock_quotes(
        &self,
        symbols: &[String],
        pick_date: NaiveDate,
    ) -> anyhow::Result<Vec<LiveStockQuote>> {
        let mut cache = self
            .cached_stock_quotes
            .lock()
            .map_err(|_| anyhow::anyhow!("intraday stock quote cache lock poisoned"))?;
        if let Some((date, quotes)) = cache.as_ref()
            && *date == pick_date
        {
            return Ok(quotes.clone());
        }
        let quotes = self.live_reader.fetch_stock_snapshots(
            symbols,
            pick_date,
            &self.fallback_trade_time,
        )?;
        *cache = Some((pick_date, quotes.clone()));
        Ok(quotes)
    }

    fn live_czsc_price_scales(
        &self,
        pick_date: NaiveDate,
        quotes: &BTreeMap<&str, &LiveStockQuote>,
        history: &BTreeMap<String, Vec<OhlcBar>>,
    ) -> anyhow::Result<BTreeMap<String, CzscPriceScale>> {
        let mut scales = {
            let cache = self
                .cached_czsc_scales
                .lock()
                .map_err(|_| anyhow::anyhow!("intraday CZSC price scale cache lock poisoned"))?;
            cache
                .as_ref()
                .filter(|(date, _)| *date == pick_date)
                .map(|(_, scales)| {
                    history
                        .keys()
                        .filter_map(|code| Some((code.clone(), *scales.get(code)?)))
                        .collect()
                })
                .unwrap_or_else(BTreeMap::new)
        };
        let missing = history
            .iter()
            .filter(|(code, _)| !scales.contains_key(*code))
            .filter_map(|(code, bars)| {
                let quote = *quotes.get(code.as_str())?;
                let last = bars.last()?;
                Some((
                    code.as_str(),
                    (last.trade_date, last.close?, quote.pre_close),
                ))
            })
            .collect::<BTreeMap<_, _>>();
        if let (Some(start), Some(end)) = (
            missing.values().map(|(date, _, _)| *date).min(),
            missing.values().map(|(date, _, _)| *date).max(),
        ) {
            // 复用旧 prepared 缓存时，取与历史末根前复权 bar 同一天的原始收盘价。
            let symbols = missing
                .keys()
                .map(|code| (*code).to_owned())
                .collect::<Vec<_>>();
            for (code, trade_date, close) in
                self.history.fetch_stock_raw_closes(&symbols, start, end)?
            {
                if let Some(&(date, close_qfq, pre_close)) = missing.get(code.as_str())
                    && trade_date == date
                    && let Some(scale) = CzscPriceScale::new(close_qfq, close, pre_close)
                {
                    scales.insert(code, scale);
                }
            }
        }
        Ok(scales)
    }

    fn fetch_or_get_index_quotes(
        &self,
        codes: &[&str],
        pick_date: NaiveDate,
    ) -> anyhow::Result<Vec<LiveIndexQuote>> {
        if !self
            .live_reader
            .capabilities()
            .contains(&DataCapability::LiveIndexSnapshot)
        {
            return Ok(Vec::new());
        }
        let mut cache = self
            .cached_index_quotes
            .lock()
            .map_err(|_| anyhow::anyhow!("intraday index quote cache lock poisoned"))?;
        let missing: Vec<_> = codes
            .iter()
            .copied()
            .filter(|code| !cache.contains_key(&(pick_date, (*code).to_owned())))
            .collect();
        if !missing.is_empty() {
            let quotes = self.live_reader.fetch_index_snapshots(
                &missing,
                pick_date,
                &self.fallback_trade_time,
            )?;
            for code in missing {
                let quote = quotes
                    .iter()
                    .find(|quote| quote.ts_code == code && quote.trade_date == pick_date)
                    .cloned();
                cache.insert((pick_date, code.to_owned()), quote);
            }
        }
        Ok(codes
            .iter()
            .filter_map(|code| {
                cache
                    .get(&(pick_date, (*code).to_owned()))
                    .cloned()
                    .flatten()
            })
            .collect())
    }

    fn supports_live_regime(&self) -> bool {
        self.history_configured
            && self
                .live_reader
                .capabilities()
                .contains(&DataCapability::LiveStockSnapshot)
    }

    fn build_market_regime_inputs(
        &self,
        pick_date: NaiveDate,
    ) -> anyhow::Result<Option<MarketRegimeInputs>> {
        let cached_history = self
            .cached_regime_history
            .lock()
            .map_err(|_| anyhow::anyhow!("intraday regime history cache lock poisoned"))?
            .as_ref()
            .filter(|(date, _)| *date == pick_date)
            .map(|(_, history)| Arc::clone(history));
        let previous_trade_date = match cached_history.as_ref() {
            Some(history) => history.previous_trade_date,
            None => self.history.resolve_previous_trade_date(pick_date)?,
        };
        let Some(baseline) = self
            .history
            .fetch_intraday_market_regime_baseline(previous_trade_date)?
        else {
            return Ok(None);
        };
        let history = match cached_history {
            Some(history) => history,
            None => {
                let rows = self.history.fetch_daily_window(
                    prepared_cache_start_date(previous_trade_date),
                    previous_trade_date,
                )?;
                let universe = intraday_history_universe(&rows, previous_trade_date)
                    .into_iter()
                    .map(str::to_owned)
                    .collect();
                Arc::new(IntradayRegimeHistory::from_rows(
                    &rows,
                    previous_trade_date,
                    universe,
                ))
            }
        };
        let quotes = self.fetch_or_get_stock_quotes(&history.universe_symbols, pick_date)?;
        let regime_quotes = quotes
            .iter()
            .filter(|quote| quote.trade_date == pick_date)
            .filter_map(|quote| history.regime_quote(quote, &baseline.st_codes))
            .collect::<Vec<_>>();
        let live_indices = match self.fetch_or_get_index_quotes(&REGIME_INDEX_CODES, pick_date) {
            Ok(quotes) => quotes
                .into_iter()
                .map(|quote| (quote.ts_code, quote.close))
                .collect(),
            Err(_) => {
                eprintln!("[intraday] 实时指数暂不可用，使用上一交易日指数评分");
                BTreeMap::new()
            }
        };
        Ok(build_intraday_market_regime_inputs(
            pick_date,
            &baseline,
            &regime_quotes,
            &live_indices,
        ))
    }
}

impl<S: MarketDataSource + Send + Sync> MarketDataProvider for IntradayMarketDataProvider<S> {
    fn descriptor(&self) -> DataSourceDescriptor {
        let mut caps = BTreeSet::from([
            DataCapability::DailyOhlcvHistory,
            DataCapability::PrevEodStructureSnapshot,
            DataCapability::LiveMacdState,
            DataCapability::IndexDailyHistory,
            DataCapability::InstrumentMetadata,
        ]);
        caps.extend(self.live_reader.capabilities());
        if self.history_configured && caps.contains(&DataCapability::LiveStockSnapshot) {
            caps.extend([
                DataCapability::LiveMacdDeaPctile,
                DataCapability::LiveCzscStructure,
                DataCapability::MarketRegimeFacts,
            ]);
        }
        let trade_time = self
            .cached_stock_quotes
            .lock()
            .ok()
            .and_then(|guard| {
                guard
                    .as_ref()
                    .and_then(|(_, rows)| rows.iter().map(|r| r.trade_time.clone()).max())
            })
            .unwrap_or_else(|| self.fallback_trade_time.clone());
        DataSourceDescriptor::new(
            format!("duckdb+{}", self.live_reader.source_id()),
            DataFreshness::IntradaySnapshot { trade_time },
            caps,
        )
    }

    fn load_screening_data(&self, pick_date: NaiveDate) -> anyhow::Result<ScreeningDataLoad> {
        let previous_trade_date = self.history.resolve_previous_trade_date(pick_date)?;
        let start_date = prepared_cache_start_date(previous_trade_date);
        let history_dataset = self
            .history
            .fetch_daily_dataset(start_date, previous_trade_date)?;
        if history_dataset.rows.is_empty() {
            anyhow::bail!("No market rows found between {start_date} and {previous_trade_date}.");
        }
        let period_state_unavailable = history_dataset
            .db_data_gaps
            .get("calc_indicator_state")
            .is_some_and(DbDataGap::prevents_table_read);
        let history = history_dataset.rows;
        let universe = intraday_history_universe(&history, previous_trade_date);
        let universe_symbols: Vec<String> = universe.iter().map(|s| (*s).to_string()).collect();

        if self.supports_live_regime() {
            let summary = IntradayRegimeHistory::from_rows(
                &history,
                previous_trade_date,
                universe_symbols.clone(),
            );
            let mut cache = self
                .cached_regime_history
                .lock()
                .map_err(|_| anyhow::anyhow!("intraday regime history cache lock poisoned"))?;
            *cache = Some((pick_date, Arc::new(summary)));
        }

        // 先拿到历史股票池再拉实时快照，使按代码分片的 tdxrs 与通配符 Tushare 都能高效工作。
        let live_quotes = self.fetch_or_get_stock_quotes(&universe_symbols, pick_date)?;
        let snapshot: Vec<IntradaySnapshotRow> = live_quotes
            .iter()
            .map(LiveStockQuote::to_snapshot_row)
            .collect();

        let supported_snapshot: Vec<IntradaySnapshotRow> = snapshot
            .iter()
            .filter(|row| universe.contains(row.ts_code.as_str()))
            .cloned()
            .collect();
        let skipped_non_universe = snapshot.len().saturating_sub(supported_snapshot.len());
        let symbols: Vec<String> = supported_snapshot
            .iter()
            .map(|row| row.ts_code.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();

        let (macd_states, covered_symbols) = if period_state_unavailable {
            (
                Vec::new(),
                symbols.iter().map(String::as_str).collect::<BTreeSet<_>>(),
            )
        } else {
            let states = self
                .history
                .fetch_stock_period_macd_states(&symbols, pick_date)?;
            let covered = intraday_macd_covered_symbols(&symbols, &states);
            (states, covered)
        };
        let skipped_missing_macd_state = supported_snapshot
            .iter()
            .filter(|row| !covered_symbols.contains(row.ts_code.as_str()))
            .count();
        let macd_covered_snapshot: Vec<IntradaySnapshotRow> = supported_snapshot
            .into_iter()
            .filter(|row| covered_symbols.contains(row.ts_code.as_str()))
            .collect();
        let qfq_symbols = intraday_live_qfq_price_symbols(&history, pick_date);
        let skipped_missing_live_qfq_price = macd_covered_snapshot
            .iter()
            .filter(|row| !qfq_symbols.contains(row.ts_code.as_str()))
            .count();
        let live_macd_snapshot: Vec<IntradaySnapshotRow> = macd_covered_snapshot
            .into_iter()
            .filter(|row| qfq_symbols.contains(row.ts_code.as_str()))
            .collect();

        let pre_closes: BTreeMap<_, _> = live_quotes
            .iter()
            .filter_map(|quote| quote.pre_close.map(|value| (quote.ts_code.as_str(), value)))
            .collect();
        if self.history_configured {
            let scales = history
                .iter()
                .filter(|row| row.trade_date == previous_trade_date)
                .filter_map(|row| {
                    let qfq_close = *row.db_factors.get("_source_close_qfq")?;
                    let pre_close = pre_closes.get(row.ts_code.as_str()).copied();
                    let scale = CzscPriceScale::new(qfq_close, row.close, pre_close)?;
                    Some((row.ts_code.clone(), scale))
                })
                .collect();
            *self
                .cached_czsc_scales
                .lock()
                .map_err(|_| anyhow::anyhow!("intraday CZSC price scale cache lock poisoned"))? =
                Some((pick_date, scales));
        }
        let mut market_rows = build_intraday_market_rows_with_pre_closes(
            history,
            &live_macd_snapshot,
            pick_date,
            &macd_states,
            &pre_closes,
        );
        let live_rows = market_rows
            .iter_mut()
            .filter(|row| row.trade_date == pick_date)
            .collect::<Vec<_>>();
        let targets = live_rows
            .iter()
            .filter_map(|row| {
                row.db_factors
                    .get("macd_daily_dea")
                    .filter(|dea| dea.is_finite())
                    .map(|dea| (row.ts_code.clone(), *dea))
            })
            .collect::<Vec<_>>();
        if !targets.is_empty() {
            match self
                .history
                .fetch_daily_macd_dea_pctiles(&targets, pick_date)
            {
                Ok(pctiles) => {
                    for row in live_rows {
                        if let Some(value) =
                            pctiles.get(&row.ts_code).filter(|value| value.is_finite())
                        {
                            row.db_factors
                                .insert("macd_daily_dea_pctile".to_string(), *value);
                        }
                    }
                }
                Err(_) => eprintln!("[intraday] 日线 DEA 分位暂不可用"),
            }
        }
        let intraday_bars =
            collect_intraday_today_bars(&live_macd_snapshot, &market_rows, pick_date);
        let extra_stats = BTreeMap::from([
            (
                "intraday_snapshot_skipped_non_universe".to_string(),
                skipped_non_universe,
            ),
            (
                "intraday_snapshot_skipped_missing_macd_state".to_string(),
                skipped_missing_macd_state,
            ),
            (
                "intraday_snapshot_skipped_missing_live_qfq_price".to_string(),
                skipped_missing_live_qfq_price,
            ),
        ]);

        Ok(ScreeningDataLoad {
            dataset: MarketDataset {
                rows: market_rows,
                db_data_gaps: history_dataset.db_data_gaps,
            },
            start_date,
            intraday_bars,
            extra_stats,
        })
    }

    fn load_live_czsc_factors(
        &self,
        pick_date: NaiveDate,
        symbols: &[String],
    ) -> anyhow::Result<BTreeMap<String, BTreeMap<String, f64>>> {
        let mut factors = BTreeMap::new();
        if symbols.is_empty() || !self.history_configured {
            return Ok(factors);
        }
        let quotes = match self.cached_stock_quotes(pick_date) {
            Some(quotes) => quotes,
            None => self.live_reader.fetch_stock_snapshots(
                symbols,
                pick_date,
                &self.fallback_trade_time,
            )?,
        };
        let quotes_by_code = quotes
            .iter()
            .filter(|quote| quote.trade_date == pick_date)
            .map(|quote| (quote.ts_code.as_str(), quote))
            .collect::<BTreeMap<_, _>>();
        let mut history = self
            .history
            .fetch_stock_qfq_ohlc_history(symbols, pick_date)?;
        if history.is_empty() {
            return Ok(factors);
        }
        let mut calendar = self.history.fetch_trade_calendar()?;
        calendar.push(pick_date);
        calendar.sort_unstable();
        calendar.dedup();
        let scales = self.live_czsc_price_scales(pick_date, &quotes_by_code, &history)?;
        for code in symbols {
            let (Some(quote), Some(mut bars), Some(scale)) = (
                quotes_by_code.get(code.as_str()),
                history.remove(code),
                scales.get(code),
            ) else {
                continue;
            };
            bars.push(scale.live_bar(quote));
            let snapshots = calculate_multi_period_czsc_for_dates(
                &bars,
                &calendar,
                Some(pick_date),
                Some(pick_date),
            )?;
            if let Some(snapshot) = snapshots.first() {
                factors.insert(code.clone(), scale.factors(snapshot));
            }
        }
        Ok(factors)
    }

    fn stream_screening_rows(
        &self,
        pick_date: NaiveDate,
        _order: StreamOrder,
        consume: &mut dyn FnMut(MarketRow) -> anyhow::Result<()>,
    ) -> anyhow::Result<BTreeMap<String, DbDataGap>> {
        let load = self.load_screening_data(pick_date)?;
        for row in load.dataset.rows {
            consume(row)?;
        }
        Ok(load.dataset.db_data_gaps)
    }

    fn load_index_history(
        &self,
        ts_code: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> anyhow::Result<Vec<MarketRow>> {
        let mut rows = self
            .history
            .fetch_index_history(ts_code, start_date, end_date)?;
        let already_has_end = rows.last().is_some_and(|row| row.trade_date >= end_date);
        if !already_has_end
            && let Some(live) = self.fetch_or_get_index_quotes(&[ts_code], end_date)?.pop()
        {
            rows.push(MarketRow {
                ts_code: live.ts_code,
                trade_date: live.trade_date,
                open: live.open,
                high: live.high,
                low: live.low,
                close: live.close,
                vol: 0.0,
                turnover_rate: None,
                adj_factor: None,
                db_factors: BTreeMap::new(),
            });
        }
        Ok(rows)
    }

    fn load_market_regime_inputs(
        &self,
        pick_date: NaiveDate,
    ) -> anyhow::Result<Option<MarketRegimeInputs>> {
        if !self.supports_live_regime() {
            return Ok(None);
        }
        let mut cache = self
            .cached_regime_inputs
            .lock()
            .map_err(|_| anyhow::anyhow!("intraday regime input cache lock poisoned"))?;
        if let Some((date, inputs)) = cache.as_ref()
            && *date == pick_date
        {
            return Ok(inputs.clone());
        }
        let result = self.build_market_regime_inputs(pick_date);
        *cache = Some((pick_date, result.as_ref().ok().cloned().flatten()));
        result
    }

    fn load_instrument_info(
        &self,
        codes: &[String],
    ) -> anyhow::Result<BTreeMap<String, InstrumentInfo>> {
        if codes.is_empty() {
            return Ok(BTreeMap::new());
        }
        self.history.fetch_instrument_info(codes)
    }
}

pub(crate) fn intraday_history_universe(
    history: &[MarketRow],
    previous_trade_date: NaiveDate,
) -> BTreeSet<&str> {
    let previous_day: BTreeSet<&str> = history
        .iter()
        .filter(|row| row.trade_date == previous_trade_date)
        .map(|row| row.ts_code.as_str())
        .collect();
    if previous_day.is_empty() {
        history.iter().map(|row| row.ts_code.as_str()).collect()
    } else {
        previous_day
    }
}

pub(crate) fn intraday_macd_covered_symbols<'a>(
    symbols: &'a [String],
    states: &[MacdPeriodState],
) -> BTreeSet<&'a str> {
    const REQUIRED_PERIODS: [&str; 3] = ["daily", "weekly", "monthly"];
    symbols
        .iter()
        .filter_map(|symbol| {
            let covered = REQUIRED_PERIODS.iter().all(|period_type| {
                states.iter().any(|state| {
                    state.ts_code == *symbol
                        && state.period_type == *period_type
                        && state.ema12.is_finite()
                        && state.ema26.is_finite()
                        && state.dea.is_finite()
                })
            });
            covered.then_some(symbol.as_str())
        })
        .collect()
}

pub(crate) fn intraday_live_qfq_price_symbols(
    history: &[MarketRow],
    trade_date: NaiveDate,
) -> BTreeSet<&str> {
    history
        .iter()
        .filter(|row| row.trade_date <= trade_date)
        .filter(|row| {
            row.adj_factor
                .is_some_and(|value| value.is_finite() && value > 0.0)
        })
        .map(|row| row.ts_code.as_str())
        .collect()
}

pub(crate) fn collect_intraday_today_bars(
    snapshot: &[IntradaySnapshotRow],
    market_rows: &[MarketRow],
    trade_date: NaiveDate,
) -> BTreeMap<String, IntradayTodayBar> {
    let adj_factor_by_code: BTreeMap<&str, f64> = market_rows
        .iter()
        .filter(|row| row.trade_date == trade_date)
        .filter_map(|row| row.adj_factor.map(|value| (row.ts_code.as_str(), value)))
        .collect();
    snapshot
        .iter()
        .map(|row| {
            let ref_adj_factor = adj_factor_by_code.get(row.ts_code.as_str()).copied();
            (
                row.ts_code.clone(),
                IntradayTodayBar::from_snapshot_row(row, ref_adj_factor),
            )
        })
        .collect()
}
