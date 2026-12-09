use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::NaiveDate;
use serde_json::json;
use stock_cache::calc::czsc::OhlcBar;
use stock_select::data::capabilities::{DataCapability, DataFreshness};
use stock_select::data::eod::EodMarketDataProvider;
use stock_select::data::intraday::IntradayMarketDataProvider;
use stock_select::data::live::tdxrs::{
    TdxrsConfig, format_tdx_ts_code, normalize_tdx_index_quote, normalize_tdx_servertime,
    normalize_tdx_stock_quote, parse_tdx_symbol,
};
use stock_select::data::live::tushare::TushareLiveReader;
use stock_select::data::live::{
    CompositeLiveQuoteReader, LiveIndexQuote, LiveQuoteReader, LiveStockQuote,
};
use stock_select::data::provider::{MarketDataProvider, MarketRegimeInputs};
use stock_select::data::{IntradaySourceKind, build_live_quote_reader};
use stock_select::db::{MarketDataSource, StreamOrder};
use stock_select::engine::artifacts::{
    ArtifactStore, SELECTION_ARTIFACT_SCHEMA_VERSION, SelectionRunPaths,
};
use stock_select::engine::run::{
    SelectionRunRequest, run_selection_with_provider, run_selection_with_provider_and_cache,
};
use stock_select::environment::ResolvedEnvironment;
use stock_select::environment::market_regime::{DailyMarketFacts, IntradayRegimeBaseline};
use stock_select::intraday::{MacdPeriodState, RawRtKRow, StaticRtKProvider};
use stock_select::model::{DbDataGap, InstrumentInfo, MarketDataset, MarketRow, Method};
use stock_select::screening::{
    PoolSource, ScreenRequest, run_screen_with_provider, run_screen_with_provider_output,
};

struct StubLiveReader {
    id: &'static str,
    caps: BTreeSet<DataCapability>,
    stock_result: Result<Vec<LiveStockQuote>, String>,
    index_result: Result<Vec<LiveIndexQuote>, String>,
    stock_calls: Arc<AtomicUsize>,
    index_calls: Arc<AtomicUsize>,
    last_requested_symbols: std::sync::Mutex<Vec<String>>,
}

impl StubLiveReader {
    fn new(
        id: &'static str,
        caps: impl IntoIterator<Item = DataCapability>,
        stock_result: Result<Vec<LiveStockQuote>, String>,
        index_result: Result<Vec<LiveIndexQuote>, String>,
    ) -> (Self, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let stock_calls = Arc::new(AtomicUsize::new(0));
        let index_calls = Arc::new(AtomicUsize::new(0));
        (
            Self {
                id,
                caps: caps.into_iter().collect(),
                stock_result,
                index_result,
                stock_calls: Arc::clone(&stock_calls),
                index_calls: Arc::clone(&index_calls),
                last_requested_symbols: std::sync::Mutex::new(Vec::new()),
            },
            stock_calls,
            index_calls,
        )
    }
}

impl LiveQuoteReader for StubLiveReader {
    fn source_id(&self) -> String {
        self.id.to_string()
    }

    fn capabilities(&self) -> BTreeSet<DataCapability> {
        self.caps.clone()
    }

    fn fetch_stock_snapshots(
        &self,
        symbols: &[String],
        _trade_date: NaiveDate,
        _fallback_trade_time: &str,
    ) -> anyhow::Result<Vec<LiveStockQuote>> {
        self.stock_calls.fetch_add(1, Ordering::SeqCst);
        *self.last_requested_symbols.lock().unwrap() = symbols.to_vec();
        self.stock_result
            .clone()
            .map_err(|msg| anyhow::anyhow!(msg))
    }

    fn fetch_index_snapshots(
        &self,
        _index_codes: &[&str],
        _trade_date: NaiveDate,
        _fallback_trade_time: &str,
    ) -> anyhow::Result<Vec<LiveIndexQuote>> {
        self.index_calls.fetch_add(1, Ordering::SeqCst);
        self.index_result
            .clone()
            .map_err(|msg| anyhow::anyhow!(msg))
    }
}

struct StubHistorySource {
    previous_trade_date: NaiveDate,
    rows: Vec<MarketRow>,
    macd_states: Vec<MacdPeriodState>,
    index_rows: Vec<MarketRow>,
    instruments: BTreeMap<String, InstrumentInfo>,
    regime_inputs: Option<MarketRegimeInputs>,
    intraday_baseline: Option<IntradayRegimeBaseline>,
}

impl MarketDataSource for StubHistorySource {
    fn fetch_daily_dataset(
        &self,
        _start_date: NaiveDate,
        _end_date: NaiveDate,
    ) -> anyhow::Result<MarketDataset> {
        Ok(MarketDataset::complete(self.rows.clone()))
    }

    fn fetch_daily_window(
        &self,
        _start_date: NaiveDate,
        _end_date: NaiveDate,
    ) -> anyhow::Result<Vec<MarketRow>> {
        Ok(self.rows.clone())
    }

    fn fetch_daily_rows_stream(
        &self,
        _start_date: NaiveDate,
        _end_date: NaiveDate,
        _order: StreamOrder,
        consume: &mut dyn FnMut(MarketRow) -> anyhow::Result<()>,
    ) -> anyhow::Result<BTreeMap<String, DbDataGap>> {
        for row in &self.rows {
            consume(row.clone())?;
        }
        Ok(BTreeMap::new())
    }

    fn fetch_instrument_info(
        &self,
        codes: &[String],
    ) -> anyhow::Result<BTreeMap<String, InstrumentInfo>> {
        Ok(codes
            .iter()
            .filter_map(|code| {
                self.instruments
                    .get(code)
                    .cloned()
                    .map(|info| (code.clone(), info))
            })
            .collect())
    }

    fn fetch_index_history(
        &self,
        ts_code: &str,
        _start_date: NaiveDate,
        _end_date: NaiveDate,
    ) -> anyhow::Result<Vec<MarketRow>> {
        Ok(self
            .index_rows
            .iter()
            .filter(|row| row.ts_code == ts_code)
            .cloned()
            .collect())
    }

    fn resolve_previous_trade_date(&self, _trade_date: NaiveDate) -> anyhow::Result<NaiveDate> {
        Ok(self.previous_trade_date)
    }

    fn fetch_trade_calendar(&self) -> anyhow::Result<Vec<NaiveDate>> {
        Ok(self.rows.iter().map(|row| row.trade_date).collect())
    }

    fn fetch_stock_qfq_ohlc_history(
        &self,
        symbols: &[String],
        before_date: NaiveDate,
    ) -> anyhow::Result<BTreeMap<String, Vec<OhlcBar>>> {
        let mut history = BTreeMap::<String, Vec<OhlcBar>>::new();
        for row in &self.rows {
            if !symbols.contains(&row.ts_code) || row.trade_date >= before_date {
                continue;
            }
            if let Some(&close) = row.db_factors.get("_source_close_qfq") {
                let scale = close / row.close;
                history
                    .entry(row.ts_code.clone())
                    .or_default()
                    .push(OhlcBar {
                        trade_date: row.trade_date,
                        open: Some(row.open * scale),
                        high: Some(row.high * scale),
                        low: Some(row.low * scale),
                        close: Some(close),
                    });
            }
        }
        Ok(history)
    }

    fn fetch_stock_raw_closes(
        &self,
        symbols: &[String],
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> anyhow::Result<Vec<(String, NaiveDate, f64)>> {
        Ok(self
            .rows
            .iter()
            .filter(|row| {
                symbols.contains(&row.ts_code) && (start_date..=end_date).contains(&row.trade_date)
            })
            .map(|row| (row.ts_code.clone(), row.trade_date, row.close))
            .collect())
    }

    fn fetch_stock_period_macd_states(
        &self,
        _symbols: &[String],
        _pick_date: NaiveDate,
    ) -> anyhow::Result<Vec<MacdPeriodState>> {
        Ok(self.macd_states.clone())
    }

    fn fetch_daily_macd_dea_pctiles(
        &self,
        targets: &[(String, f64)],
        _pick_date: NaiveDate,
    ) -> anyhow::Result<BTreeMap<String, f64>> {
        Ok(targets
            .iter()
            .map(|(code, _)| (code.clone(), 0.75))
            .collect())
    }

    fn fetch_eod_market_regime_inputs(
        &self,
        _pick_date: NaiveDate,
    ) -> anyhow::Result<Option<MarketRegimeInputs>> {
        Ok(self.regime_inputs.clone())
    }

    fn fetch_intraday_market_regime_baseline(
        &self,
        previous_trade_date: NaiveDate,
    ) -> anyhow::Result<Option<IntradayRegimeBaseline>> {
        assert_eq!(previous_trade_date, self.previous_trade_date);
        Ok(self.intraday_baseline.clone())
    }
}

fn sample_live_stock(code: &str, trade_date: NaiveDate, close: f64) -> LiveStockQuote {
    LiveStockQuote {
        ts_code: code.to_string(),
        name: Some("测试股".to_string()),
        trade_date,
        trade_time: "14:30:00".to_string(),
        open: close - 0.1,
        high: close + 0.2,
        low: close - 0.2,
        close,
        pre_close: Some(close - 0.15),
        vol: 12000.0,
        amount: 120000.0,
    }
}

fn sample_live_index(code: &str, trade_date: NaiveDate, close: f64) -> LiveIndexQuote {
    LiveIndexQuote {
        ts_code: code.to_string(),
        trade_date,
        trade_time: "14:30:00".to_string(),
        open: close - 10.0,
        high: close + 15.0,
        low: close - 12.0,
        close,
        pre_close: Some(close - 5.0),
        up_count: Some(2800),
        down_count: Some(2100),
    }
}

#[test]
fn composite_live_reader_prefers_primary_for_stocks_and_routes_indices_by_capability() {
    let trade_date = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
    let (primary, p_stock_calls, p_index_calls) = StubLiveReader::new(
        "tushare",
        [DataCapability::LiveStockSnapshot],
        Ok(vec![sample_live_stock("000001.SZ", trade_date, 11.5)]),
        Ok(vec![]),
    );
    let (fallback, f_stock_calls, f_index_calls) = StubLiveReader::new(
        "tdxrs",
        [
            DataCapability::LiveStockSnapshot,
            DataCapability::LivePreClose,
            DataCapability::LiveIndexSnapshot,
        ],
        Ok(vec![sample_live_stock("000001.SZ", trade_date, 11.4)]),
        Ok(vec![sample_live_index("000300.SH", trade_date, 3950.0)]),
    );

    let composite =
        CompositeLiveQuoteReader::new(vec![Box::new(primary), Box::new(fallback)]).unwrap();

    assert_eq!(composite.source_id(), "tushare+tdxrs");
    let caps = composite.capabilities();
    assert!(caps.contains(&DataCapability::LiveStockSnapshot));
    assert!(caps.contains(&DataCapability::LiveIndexSnapshot));
    assert!(caps.contains(&DataCapability::LivePreClose));

    let stocks = composite
        .fetch_stock_snapshots(&["000001.SZ".to_string()], trade_date, "15:00:00")
        .unwrap();
    assert_eq!(stocks.len(), 1);
    assert_eq!(stocks[0].close, 11.5);
    assert_eq!(p_stock_calls.load(Ordering::SeqCst), 1);
    assert_eq!(f_stock_calls.load(Ordering::SeqCst), 0);

    let indices = composite
        .fetch_index_snapshots(&["000300.SH"], trade_date, "15:00:00")
        .unwrap();
    assert_eq!(indices.len(), 1);
    assert_eq!(indices[0].close, 3950.0);
    assert_eq!(p_index_calls.load(Ordering::SeqCst), 0);
    assert_eq!(f_index_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn composite_live_reader_falls_back_to_tdxrs_when_primary_fails_or_returns_empty() {
    let trade_date = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();

    let (failing_primary, p_calls, _) = StubLiveReader::new(
        "tushare",
        [DataCapability::LiveStockSnapshot],
        Err("rate limit exceeded".to_string()),
        Ok(vec![]),
    );
    let (tdx, f_calls, _) = StubLiveReader::new(
        "tdxrs",
        [
            DataCapability::LiveStockSnapshot,
            DataCapability::LivePreClose,
            DataCapability::LiveIndexSnapshot,
        ],
        Ok(vec![sample_live_stock("000001.SZ", trade_date, 11.4)]),
        Ok(vec![]),
    );
    let composite =
        CompositeLiveQuoteReader::new(vec![Box::new(failing_primary), Box::new(tdx)]).unwrap();

    let stocks = composite
        .fetch_stock_snapshots(&["000001.SZ".to_string()], trade_date, "15:00:00")
        .unwrap();
    assert_eq!(stocks.len(), 1);
    assert_eq!(stocks[0].close, 11.4);
    assert_eq!(p_calls.load(Ordering::SeqCst), 1);
    assert_eq!(f_calls.load(Ordering::SeqCst), 1);

    // Also falls back when primary returns Ok(empty)
    let (empty_primary, p2_calls, _) = StubLiveReader::new(
        "tushare",
        [DataCapability::LiveStockSnapshot],
        Ok(vec![]),
        Ok(vec![]),
    );
    let (tdx2, f2_calls, _) = StubLiveReader::new(
        "tdxrs",
        [DataCapability::LiveStockSnapshot],
        Ok(vec![sample_live_stock("600000.SH", trade_date, 9.8)]),
        Ok(vec![]),
    );
    let composite_empty =
        CompositeLiveQuoteReader::new(vec![Box::new(empty_primary), Box::new(tdx2)]).unwrap();
    let stocks2 = composite_empty
        .fetch_stock_snapshots(&["600000.SH".to_string()], trade_date, "15:00:00")
        .unwrap();
    assert_eq!(stocks2.len(), 1);
    assert_eq!(stocks2[0].ts_code, "600000.SH");
    assert_eq!(p2_calls.load(Ordering::SeqCst), 1);
    assert_eq!(f2_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn tushare_live_reader_wraps_static_rt_k_provider_with_declared_capabilities() {
    let trade_date = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
    let static_provider = StaticRtKProvider::new([(
        "*.SH",
        vec![RawRtKRow::from_value(json!({
            "ts_code": "600000.SH",
            "name": "浦发银行",
            "open": 10.1,
            "high": 10.5,
            "low": 10.0,
            "close": 10.34,
            "vol": 2234567,
            "amount": 252300000.0,
            "trade_time": "11:31:07"
        }))],
    )]);
    let reader = TushareLiveReader::from_provider(static_provider);
    assert_eq!(reader.source_id(), "tushare");
    assert!(
        reader
            .capabilities()
            .contains(&DataCapability::LiveStockSnapshot)
    );
    assert!(
        !reader
            .capabilities()
            .contains(&DataCapability::LiveIndexSnapshot)
    );

    let rows = reader
        .fetch_stock_snapshots(&["600000.SH".to_string()], trade_date, "15:00:00")
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].ts_code, "600000.SH");
    assert_eq!(rows[0].name.as_deref(), Some("浦发银行"));
    assert_eq!(rows[0].vol, 22345.67);
    assert_eq!(rows[0].amount, 252300.0);
}

#[test]
fn eod_and_intraday_providers_hide_data_assembly_behind_uniform_interface_and_capabilities() {
    let prev_date = NaiveDate::from_ymd_opt(2026, 12, 7).unwrap();
    let pick_date = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();

    let hist_row = MarketRow {
        ts_code: "000001.SZ".to_string(),
        trade_date: prev_date,
        open: 11.0,
        high: 11.3,
        low: 10.9,
        close: 11.2,
        vol: 10000.0,
        turnover_rate: Some(1.2),
        adj_factor: Some(142.0),
        db_factors: BTreeMap::from([
            ("rolling_ma25_qfq".to_string(), 10.8),
            ("_source_close_qfq".to_string(), 12.0),
        ]),
    };
    let idx_row = MarketRow {
        ts_code: "000300.SH".to_string(),
        trade_date: prev_date,
        open: 3900.0,
        high: 3930.0,
        low: 3890.0,
        close: 3920.0,
        vol: 1000000.0,
        turnover_rate: None,
        adj_factor: None,
        db_factors: BTreeMap::new(),
    };
    let history_without_adj = MarketRow {
        ts_code: "000002.SZ".into(),
        adj_factor: None,
        ..hist_row.clone()
    };
    let macd_states = ["000001.SZ", "000002.SZ"]
        .into_iter()
        .flat_map(|code| {
            ["daily", "weekly", "monthly"].map(move |period_type| MacdPeriodState {
                ts_code: code.to_string(),
                period_type: period_type.to_string(),
                ema12: 11.0,
                ema26: 10.8,
                dea: 0.15,
                period_count: 20,
            })
        })
        .collect::<Vec<_>>();

    // 1. EOD provider descriptor & direct pass-through
    let eod = EodMarketDataProvider::new(StubHistorySource {
        previous_trade_date: prev_date,
        rows: vec![hist_row.clone()],
        macd_states: vec![],
        index_rows: vec![idx_row.clone()],
        instruments: BTreeMap::new(),
        regime_inputs: None,
        intraday_baseline: None,
    });
    let eod_desc = eod.descriptor();
    assert_eq!(eod_desc.freshness, DataFreshness::EodFinal);
    assert!(eod_desc.supports(DataCapability::SameDayEodFactorExtras));
    assert!(eod_desc.supports(DataCapability::MarketRegimeFacts));
    assert!(!eod_desc.supports(DataCapability::LiveStockSnapshot));
    let eod_load = eod.load_screening_data(prev_date).unwrap();
    assert_eq!(eod_load.dataset.rows.len(), 1);
    assert!(eod_load.intraday_bars.is_empty());

    // 2. Intraday provider hides T-1 window + live merge + live MACD + live index append + snapshot reuse
    let (live_reader, stock_calls, index_calls) = StubLiveReader::new(
        "tdxrs",
        [
            DataCapability::LiveStockSnapshot,
            DataCapability::LivePreClose,
            DataCapability::LiveIndexSnapshot,
        ],
        Ok(vec![
            LiveStockQuote {
                ts_code: "000001.SZ".to_string(),
                name: None, // Simulates tdxrs quote lacking stock name -> filled via instrument metadata
                trade_date: pick_date,
                trade_time: "14:30:00".to_string(),
                open: 11.2,
                high: 11.6,
                low: 11.1,
                close: 11.5,
                pre_close: Some(10.0),
                vol: 15000.0,
                amount: 170000.0,
            },
            sample_live_stock("000002.SZ", pick_date, 11.5),
        ]),
        Ok(vec![sample_live_index("000300.SH", pick_date, 3960.0)]),
    );
    let intraday = IntradayMarketDataProvider::new(
        StubHistorySource {
            previous_trade_date: prev_date,
            rows: vec![hist_row, history_without_adj],
            macd_states,
            index_rows: vec![idx_row],
            instruments: BTreeMap::from([(
                "000001.SZ".to_string(),
                InstrumentInfo {
                    name: Some("平安银行".to_string()),
                    industry: Some("银行".to_string()),
                },
            )]),
            regime_inputs: None,
            intraday_baseline: None,
        },
        Box::new(live_reader),
        "15:00:00",
    );
    let intra_desc = intraday.descriptor();
    assert!(intra_desc.freshness.is_intraday());
    assert!(intra_desc.supports(DataCapability::LiveStockSnapshot));
    assert!(intra_desc.supports(DataCapability::LiveIndexSnapshot));
    assert!(intra_desc.supports(DataCapability::LiveMacdState));
    assert!(intra_desc.supports(DataCapability::LiveMacdDeaPctile));
    assert!(intra_desc.supports(DataCapability::LiveCzscStructure));
    assert!(!intra_desc.supports(DataCapability::SameDayEodFactorExtras));

    let load = intraday.load_screening_data(pick_date).unwrap();
    assert_eq!(
        load.extra_stats["intraday_snapshot_skipped_missing_live_qfq_price"],
        1
    );
    assert_eq!(load.dataset.rows.len(), 3);
    let today_row = load
        .dataset
        .rows
        .iter()
        .find(|row| row.trade_date == pick_date)
        .unwrap();
    assert_eq!(today_row.close, 11.5);
    assert_eq!(today_row.adj_factor, Some(142.0));
    assert!((today_row.db_factors["intraday_price_live_qfq"] - 13.8).abs() < 1e-12);
    let expected_dea = 0.8 * 0.15 + 0.2 * ((11.0 + 2.8 * 2.0 / 13.0) - (10.8 + 3.0 * 2.0 / 27.0));
    assert!((today_row.db_factors["macd_daily_dea"] - expected_dea).abs() < 1e-12);
    assert_eq!(today_row.db_factors["macd_daily_dea_pctile"], 0.75);
    assert!(today_row.db_factors.contains_key("rolling_ma25_qfq"));
    assert!(load.intraday_bars.contains_key("000001.SZ"));
    let czsc = intraday
        .load_live_czsc_factors(pick_date, &["000001.SZ".into()])
        .unwrap();
    let factors = &czsc["000001.SZ"];
    assert_eq!(factors["_czsc_live_recomputed"], 1.0);
    for prefix in ["_czsc_", "_czsc_weekly_", "_czsc_monthly_"] {
        assert_eq!(factors[&format!("{prefix}snapshot_available")], 1.0);
        assert_eq!(factors[&format!("{prefix}source_bar_valid")], 1.0);
        assert_eq!(factors[&format!("{prefix}status_code")], 1.0);
        assert!(!factors.contains_key(&format!("{prefix}last_bi_mid")));
    }
    assert_eq!(stock_calls.load(Ordering::SeqCst), 1);

    // Loading index history through the same provider appends live index bar transparently
    let idx_history = intraday
        .load_index_history("000300.SH", prev_date, pick_date)
        .unwrap();
    assert_eq!(idx_history.len(), 2);
    assert_eq!(idx_history[1].trade_date, pick_date);
    assert_eq!(idx_history[1].close, 3960.0);
    assert_eq!(index_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn run_screen_with_provider_routes_intraday_and_eod_uniformly() {
    let temp = tempfile::tempdir().unwrap();
    let prev_date = NaiveDate::from_ymd_opt(2026, 12, 7).unwrap();
    let pick_date = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();

    // Build 30 trading days of minimal history so prepare_rows succeeds cleanly.
    let mut history_rows = Vec::new();
    for offset in (0..30).rev() {
        let day = prev_date - chrono::Duration::days(offset);
        history_rows.push(MarketRow {
            ts_code: "000001.SZ".to_string(),
            trade_date: day,
            open: 10.0,
            high: 10.5,
            low: 9.8,
            close: 10.2,
            vol: 10000.0,
            turnover_rate: Some(1.0),
            adj_factor: Some(1.0),
            db_factors: BTreeMap::new(),
        });
    }
    let macd_states = ["daily", "weekly", "monthly"]
        .into_iter()
        .map(|period_type| MacdPeriodState {
            ts_code: "000001.SZ".to_string(),
            period_type: period_type.to_string(),
            ema12: 10.2,
            ema26: 10.1,
            dea: 0.05,
            period_count: 30,
        })
        .collect::<Vec<_>>();

    let (live_reader, stock_calls, _) = StubLiveReader::new(
        "tdxrs",
        [
            DataCapability::LiveStockSnapshot,
            DataCapability::LivePreClose,
        ],
        Ok(vec![sample_live_stock("000001.SZ", pick_date, 10.4)]),
        Ok(vec![]),
    );
    let intraday_provider = IntradayMarketDataProvider::new(
        StubHistorySource {
            previous_trade_date: prev_date,
            rows: history_rows,
            macd_states,
            index_rows: vec![],
            instruments: BTreeMap::new(),
            regime_inputs: None,
            intraday_baseline: None,
        },
        Box::new(live_reader),
        "14:30:00",
    );

    let output_path = run_screen_with_provider(
        ScreenRequest {
            method: Method::B2,
            pick_date,
            runtime_root: temp.path().to_path_buf(),
            duckdb_path: String::new(),
            recompute: false,
            write_prepared_cache: true,
            pool_source: PoolSource::TurnoverTop,
            pool_file: None,
            export_factors: false,
            environment_state: None,
        },
        &intraday_provider,
    )
    .unwrap();

    assert!(output_path.exists());
    assert!(
        output_path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains("2026-12-08.intraday.b2.json")
    );
    let artifact: serde_json::Value =
        serde_json::from_slice(&std::fs::read(output_path).unwrap()).unwrap();
    assert_eq!(artifact["source"], "duckdb+tdxrs");
    assert_eq!(stock_calls.load(Ordering::SeqCst), 1);

    let prepared = stock_select::cache::load_prepared_cache_for_mode(
        temp.path(),
        Method::B2,
        pick_date,
        stock_select::cache::prepared_cache_start_date(pick_date),
        pick_date,
        true,
    )
    .unwrap()
    .unwrap();
    let latest = prepared
        .iter()
        .find(|row| row.trade_date == pick_date)
        .unwrap();
    let candidate = stock_select::model::Candidate {
        code: latest.ts_code.clone(),
        pick_date,
        close: latest.close,
        turnover_n: latest.turnover_n,
        signal: Some("B2".into()),
    };
    let factors = stock_select::factors::registry::build_candidate_factor_rows(
        &[candidate],
        &prepared,
        Method::B2,
        None,
    );
    let factor_dir = stock_select::factors::artifact::write_factor_artifact(
        temp.path(),
        Method::B2,
        "2026-12-08.intraday",
        &factors,
        None,
    )
    .unwrap();
    let written: serde_json::Value =
        serde_json::from_slice(&std::fs::read(factor_dir.join("factors.json")).unwrap()).unwrap();
    assert_eq!(written["rows"][0]["factors"]["macd_daily_dea_pctile"], 0.75);
}

#[test]
fn live_czsc_without_screening_cache_uses_the_same_price_basis() {
    let pick_date = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
    let previous = pick_date.pred_opt().unwrap();
    let code = "000001.SZ";
    let rows: Vec<_> = (1..=400)
        .rev()
        .map(|days| {
            let close = 10.0 + ((days as f64) * 0.16).sin();
            MarketRow {
                ts_code: code.into(),
                trade_date: pick_date - chrono::Duration::days(days),
                open: close - 0.05,
                high: close + 0.30,
                low: close - 0.20,
                close,
                vol: 1000.0,
                turnover_rate: None,
                adj_factor: Some(1.0),
                db_factors: BTreeMap::from([("_source_close_qfq".into(), close * 1.25)]),
            }
        })
        .collect();
    let symbols = [code.to_owned()];
    for pre_close in [Some(9.0), None] {
        let mut quote = sample_live_stock(code, pick_date, 10.5);
        quote.pre_close = pre_close;
        let (live, _, _) = StubLiveReader::new(
            "fixture",
            [DataCapability::LiveStockSnapshot],
            Ok(vec![quote]),
            Ok(vec![]),
        );
        let provider = IntradayMarketDataProvider::new(
            StubHistorySource {
                previous_trade_date: previous,
                rows: rows.clone(),
                macd_states: vec![],
                index_rows: vec![],
                instruments: BTreeMap::new(),
                regime_inputs: None,
                intraday_baseline: None,
            },
            Box::new(live),
            "14:30:00",
        );
        let cold = provider
            .load_live_czsc_factors(pick_date, &symbols)
            .unwrap();
        provider.load_screening_data(pick_date).unwrap();
        let warm = provider
            .load_live_czsc_factors(pick_date, &symbols)
            .unwrap();
        for prefix in ["_czsc_", "_czsc_weekly_", "_czsc_monthly_"] {
            let key = format!("{prefix}recent_peak_high");
            assert_eq!(
                cold[code][&key].to_bits(),
                warm[code][&key].to_bits(),
                "{key} has a different price basis for pre_close={pre_close:?}"
            );
        }
        assert_eq!(cold, warm);
    }
}

#[test]
fn live_czsc_screen_replaces_previous_snapshot_only_on_candidate_today_row() {
    let temp = tempfile::tempdir().unwrap();
    let pick_date = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
    let previous = pick_date.pred_opt().unwrap();
    let code = "000001.SZ";
    let mut rows = (1..=5)
        .rev()
        .map(|days| MarketRow {
            ts_code: code.into(),
            trade_date: pick_date - chrono::Duration::days(days),
            open: 9.8,
            high: 10.1,
            low: 9.7,
            close: 10.0,
            vol: 1000.0,
            turnover_rate: Some(1.0),
            adj_factor: Some(1.0),
            db_factors: BTreeMap::from([
                ("kdj_j_qfq".into(), 30.0),
                ("_source_close_qfq".into(), 12.0),
                ("_czsc_last_bi_mid".into(), 9.6),
            ]),
        })
        .collect::<Vec<_>>();
    rows.last_mut()
        .unwrap()
        .db_factors
        .insert("rolling_ma25_qfq".into(), 9.6);
    let (live, stock_calls, _) = StubLiveReader::new(
        "fixture",
        [DataCapability::LiveStockSnapshot],
        Ok(vec![sample_live_stock(code, pick_date, 10.5)]),
        Ok(vec![]),
    );
    let provider = IntradayMarketDataProvider::new(
        StubHistorySource {
            previous_trade_date: previous,
            rows,
            macd_states: ["daily", "weekly", "monthly"]
                .map(|period| MacdPeriodState {
                    ts_code: code.into(),
                    period_type: period.into(),
                    ema12: 12.1,
                    ema26: 11.9,
                    dea: 0.2,
                    period_count: 30,
                })
                .into(),
            index_rows: vec![],
            instruments: BTreeMap::new(),
            regime_inputs: None,
            intraday_baseline: None,
        },
        Box::new(live),
        "14:30:00",
    );
    let pool = temp.path().join("pool.txt");
    std::fs::write(&pool, code).unwrap();
    let output = run_screen_with_provider(
        ScreenRequest {
            method: Method::B2,
            pick_date,
            runtime_root: temp.path().to_path_buf(),
            duckdb_path: String::new(),
            recompute: false,
            write_prepared_cache: true,
            pool_source: PoolSource::Custom,
            pool_file: Some(pool),
            export_factors: true,
            environment_state: None,
        },
        &provider,
    )
    .unwrap();
    let candidates: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&output).unwrap()).unwrap();
    assert_eq!(candidates["candidates"][0]["code"], code, "{candidates}");
    let prepared = stock_select::cache::load_prepared_cache_for_mode(
        temp.path(),
        Method::B2,
        pick_date,
        stock_select::cache::prepared_cache_start_date(pick_date),
        pick_date,
        true,
    )
    .unwrap()
    .unwrap();
    let today = prepared.last().unwrap();
    assert_eq!(today.trade_date, pick_date);
    assert_eq!(today.db_factors.get("_czsc_live_recomputed"), Some(&1.0));
    assert!(!today.db_factors.contains_key("_czsc_last_bi_mid"));
    assert!(
        prepared[prepared.len() - 2]
            .db_factors
            .contains_key("_czsc_last_bi_mid")
    );
    assert!(today.db_factors.contains_key("rolling_ma25_qfq"));
    assert_eq!(stock_calls.load(Ordering::SeqCst), 1);

    let mut old_rows = prepared;
    let today = old_rows.last_mut().unwrap();
    today.db_factors.retain(|key, _| !key.starts_with("_czsc_"));
    today.db_factors.insert("_czsc_last_bi_mid".into(), 8.0);
    stock_select::cache::write_prepared_dataset_for_mode(
        temp.path(),
        Method::B2,
        pick_date,
        old_rows[0].trade_date,
        pick_date,
        true,
        &stock_select::model::PreparedDataset::complete(old_rows.clone()),
    )
    .unwrap();
    let model_path = temp.path().join("weights.json");
    let metadata_path = temp.path().join("model_metadata.json");
    std::fs::write(
        &model_path,
        serde_json::to_vec(&json!({
            "schema_version": 1, "intercept": 0.0, "feature_names": ["close"], "weights": [1.0]
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        &metadata_path,
        serde_json::to_vec(&json!({
            "model_format": "linear_json", "model_file": "weights.json", "preprocess": "none",
            "numeric_columns": ["close"], "categorical_columns": [], "feature_names": ["close"],
            "categorical_encoding": "one_hot", "categorical_levels": {}, "one_hot_levels": {}
        }))
        .unwrap(),
    )
    .unwrap();
    run_selection_with_provider(
        SelectionRunRequest {
            method: Method::B2,
            pick_date,
            runtime_root: temp.path().to_path_buf(),
            duckdb_path: String::new(),
            intraday: true,
            candidates_path: output,
            model_path: Some(model_path),
            model_feature_metadata_path: Some(metadata_path),
            environment: None,
            record: false,
            record_window_trading_days: None,
            record_limit: None,
        },
        &provider,
    )
    .unwrap();
    let paths = SelectionRunPaths::new(temp.path(), Method::B2, "2026-12-08.intraday");
    let run: serde_json::Value =
        ArtifactStore::read_validated_path(&paths.run_path(), SELECTION_ARTIFACT_SCHEMA_VERSION)
            .unwrap();
    let factors: serde_json::Value = serde_json::from_slice(
        &std::fs::read(temp.path().join(run["factors_source"].as_str().unwrap())).unwrap(),
    )
    .unwrap();
    assert_eq!(
        factors["rows"][0]["factors"]["czsc_status"],
        "no_finished_bi"
    );
    assert!(factors["rows"][0]["factors"]["czsc_close_to_last_bi_mid_pct"].is_null());
    assert_eq!(stock_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn run_selection_with_provider_uses_declared_capabilities_without_opening_duckdb() {
    let temp = tempfile::tempdir().unwrap();
    let pick_date = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
    let model_dir = temp.path().join("models").join("b2");
    std::fs::create_dir_all(&model_dir).unwrap();
    let model_path = model_dir.join("weights.json");
    let metadata_path = model_dir.join("model_metadata.json");
    std::fs::write(
        &model_path,
        serde_json::to_vec_pretty(&json!({
            "schema_version": 1,
            "intercept": 0.0,
            "feature_names": ["close"],
            "weights": [1.0]
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        &metadata_path,
        serde_json::to_vec_pretty(&json!({
            "model_format": "linear_json",
            "model_file": "weights.json",
            "preprocess": "none",
            "numeric_columns": ["close"],
            "categorical_columns": [],
            "feature_names": ["close"],
            "categorical_encoding": "one_hot",
            "categorical_levels": {},
            "one_hot_levels": {}
        }))
        .unwrap(),
    )
    .unwrap();
    let candidates_path = temp.path().join("candidates").join("2026-12-08.b2.json");
    std::fs::create_dir_all(candidates_path.parent().unwrap()).unwrap();
    std::fs::write(
        &candidates_path,
        serde_json::to_vec(&json!({
            "method": "b2",
            "pick_date": pick_date,
            "candidates": [
                {"code": "000001.SZ", "close": 11.5, "turnover_n": 1.2, "signal": "B2"}
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let regime_inputs = MarketRegimeInputs {
        trade_date: pick_date,
        facts: DailyMarketFacts {
            trade_date: pick_date,
            total_count: 5000,
            up_count: 3500,
            down_count: 1400,
            up_ratio: Some(0.70),
            avg_pct_chg: Some(1.1),
            median_pct_chg: Some(0.9),
            strong_up_pct: Some(12.0),
            strong_down_pct: Some(2.0),
            above_ma20_pct: Some(68.0),
            limit_up_count: 85,
            limit_down_count: 3,
            broken_limit_count: 20,
            seal_rate: Some(85.0 / 105.0),
            max_board: 6,
            promo_rate: Some(0.3),
            prev_limit_up_premium: Some(2.2),
            csi300_index_score: Some(5.0),
            cn2000_index_score: Some(6.0),
        },
        limit_data_available: true,
        trailing_limit_stats: vec![],
        breadth_by_date: BTreeMap::new(),
    };
    let provider = EodMarketDataProvider::new(StubHistorySource {
        previous_trade_date: pick_date - chrono::Duration::days(1),
        rows: vec![],
        macd_states: vec![],
        index_rows: vec![],
        instruments: BTreeMap::from([(
            "000001.SZ".to_string(),
            InstrumentInfo {
                name: Some("平安银行".to_string()),
                industry: Some("股份制银行".to_string()),
            },
        )]),
        regime_inputs: Some(regime_inputs),
        intraday_baseline: None,
    });

    let result = run_selection_with_provider(
        SelectionRunRequest {
            method: Method::B2,
            pick_date,
            runtime_root: temp.path().to_path_buf(),
            duckdb_path: String::new(), // Intentionally empty: proves zero direct DuckDB opens
            intraday: false,
            candidates_path,
            model_path: Some(model_path),
            model_feature_metadata_path: Some(metadata_path),
            environment: Some(ResolvedEnvironment {
                state: "strong".to_string(),
                interval_start: Some(pick_date),
                interval_end: None,
                reason: Some("test".to_string()),
                source: "test".to_string(),
            }),
            record: false,
            record_window_trading_days: None,
            record_limit: None,
        },
        &provider,
    )
    .unwrap();

    assert_eq!(result.rows, 1);
    let paths = SelectionRunPaths::new(temp.path(), Method::B2, "2026-12-08");
    let run_json: serde_json::Value =
        ArtifactStore::read_validated_path(&paths.run_path(), SELECTION_ARTIFACT_SCHEMA_VERSION)
            .unwrap();
    assert_eq!(run_json["data_source"]["source_id"], "duckdb_eod");
    assert_eq!(run_json["data_source"]["freshness"]["kind"], "eod_final");
    assert!(
        run_json["market_env_score"]["total_score"]
            .as_f64()
            .unwrap()
            > 65.0
    );

    let display_json: serde_json::Value = ArtifactStore::read_validated_path(
        &paths.display_path(),
        SELECTION_ARTIFACT_SCHEMA_VERSION,
    )
    .unwrap();
    assert_eq!(display_json["rows"][0]["name"], "平安银行");
    assert_eq!(display_json["rows"][0]["industry"], "股份制银行");
}

#[test]
fn intraday_provider_reuses_screening_snapshot_and_batches_regime_indices() {
    let previous = NaiveDate::from_ymd_opt(2026, 12, 7).unwrap();
    let today = previous.succ_opt().unwrap();
    let mut rows = Vec::new();
    let mut quotes = Vec::new();
    for i in 0..50 {
        let code = format!("{:06}.SZ", i + 1);
        let mut quote = sample_live_stock(&code, today, if i == 0 { 10.5 } else { 10.1 });
        quote.pre_close = None;
        quotes.push(quote);
        for offset in 0..19 {
            rows.push(MarketRow {
                ts_code: code.clone(),
                trade_date: previous - chrono::Duration::days(offset),
                open: 10.0,
                high: 10.0,
                low: 10.0,
                close: 10.0,
                vol: 2000.0,
                turnover_rate: None,
                adj_factor: Some(1.0),
                db_factors: BTreeMap::from([("_source_close_qfq".into(), 9.0)]),
            });
        }
    }
    let (reader, stock_calls, index_calls) = StubLiveReader::new(
        "tdxrs",
        [
            DataCapability::LiveStockSnapshot,
            DataCapability::LiveIndexSnapshot,
        ],
        Ok(quotes),
        Ok(vec![
            sample_live_index("000300.SH", today, 3960.0),
            sample_live_index("399303.SZ", today, 8100.0),
        ]),
    );
    let provider = IntradayMarketDataProvider::new(
        StubHistorySource {
            previous_trade_date: previous,
            rows,
            macd_states: vec![],
            index_rows: vec![],
            instruments: BTreeMap::new(),
            regime_inputs: None,
            intraday_baseline: Some(IntradayRegimeBaseline {
                previous_trade_date: previous,
                trailing_breadth: BTreeMap::new(),
                trailing_limit_stats: vec![],
                prev_limit_up_boards: BTreeMap::new(),
                csi300_history: vec![],
                cn2000_history: vec![],
                st_codes: BTreeSet::from(["000001.SZ".into()]),
            }),
        },
        Box::new(reader),
        "15:00:00",
    );
    assert!(
        provider
            .descriptor()
            .supports(DataCapability::MarketRegimeFacts)
    );
    provider.load_screening_data(today).unwrap();
    let inputs = provider.load_market_regime_inputs(today).unwrap().unwrap();
    assert_eq!(inputs.facts.total_count, 50);
    assert_eq!(inputs.facts.up_count, 50);
    assert_eq!(inputs.facts.above_ma20_pct, Some(100.0));
    assert_eq!(inputs.facts.limit_up_count, 1);
    assert_eq!(
        provider.load_market_regime_inputs(today).unwrap(),
        Some(inputs)
    );
    for index in ["000300.SH", "399303.SZ"] {
        assert_eq!(
            provider
                .load_index_history(index, previous, today)
                .unwrap()
                .len(),
            1
        );
    }
    assert_eq!(stock_calls.load(Ordering::SeqCst), 1);
    assert_eq!(index_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn tdxrs_symbol_and_servertime_normalization_handles_edge_cases() {
    assert_eq!(parse_tdx_symbol("000001.SZ"), Some((0, "000001")));
    assert_eq!(parse_tdx_symbol("600519.SH"), Some((1, "600519")));
    assert_eq!(parse_tdx_symbol("430047.BJ"), Some((2, "430047")));
    assert_eq!(parse_tdx_symbol("INVALID"), None);

    assert_eq!(
        format_tdx_ts_code(0, "000001").as_deref(),
        Some("000001.SZ")
    );
    assert_eq!(
        format_tdx_ts_code(1, "600519").as_deref(),
        Some("600519.SH")
    );
    assert_eq!(
        format_tdx_ts_code(2, "430047").as_deref(),
        Some("430047.BJ")
    );
    assert_eq!(format_tdx_ts_code(9, "000001"), None);

    assert_eq!(
        normalize_tdx_servertime("14:59:5912", "15:00:00"),
        "14:59:59"
    );
    assert_eq!(
        normalize_tdx_servertime("9:30:0512", "15:00:00"),
        "09:30:05"
    );
    assert_eq!(normalize_tdx_servertime("9300512", "15:00:00"), "09:30:05");
    assert_eq!(normalize_tdx_servertime("14:30:00", "15:00:00"), "14:30:00");
    assert_eq!(
        normalize_tdx_servertime("reversed_bytes0:0", "14:45:00"),
        "14:45:00"
    );
    assert_eq!(normalize_tdx_servertime("25:99:99", "14:45:00"), "14:45:00");
}

#[test]
fn tdxrs_quote_normalization_converts_units_and_filters_suspended_rows() {
    let trade_date = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
    let base_quote = tdxrs::protocol::types::SecurityQuote {
        market: 1,
        code: "600519".to_string(),
        active1: 0,
        price: 1520.5,
        last_close: 1510.0,
        open: 1512.0,
        high: 1530.0,
        low: 1508.0,
        servertime: "14:35:1200".to_string(),
        vol: 25000.0, // 手
        cur_vol: 10.0,
        amount: 3_800_000_000.0, // 元 -> 3_800_000.0 千元
        s_vol: 12000.0,
        b_vol: 13000.0,
        bid1: 0.0,
        bid_vol1: 0.0,
        bid2: 0.0,
        bid_vol2: 0.0,
        bid3: 0.0,
        bid_vol3: 0.0,
        bid4: 0.0,
        bid_vol4: 0.0,
        bid5: 0.0,
        bid_vol5: 0.0,
        ask1: 0.0,
        ask_vol1: 0.0,
        ask2: 0.0,
        ask_vol2: 0.0,
        ask3: 0.0,
        ask_vol3: 0.0,
        ask4: 0.0,
        ask_vol4: 0.0,
        ask5: 0.0,
        ask_vol5: 0.0,
        reversed_bytes0: 0,
        reversed_bytes1: 0,
        reversed_bytes2: 0,
        reversed_bytes3: 0,
        reversed_bytes4: 0,
        reversed_bytes5: 0,
        reversed_bytes6: 0,
        reversed_bytes7: 0,
        reversed_bytes8: 0,
        reversed_bytes9: 0,
        active2: 0,
    };

    let normalized = normalize_tdx_stock_quote(&base_quote, trade_date, "15:00:00").unwrap();
    assert_eq!(normalized.ts_code, "600519.SH");
    assert_eq!(normalized.name, None);
    assert_eq!(normalized.trade_time, "14:35:12");
    assert_eq!(normalized.close, 1520.5);
    assert_eq!(normalized.pre_close, Some(1510.0));
    assert_eq!(normalized.vol, 25000.0);
    assert!((normalized.amount - 3_800_000.0).abs() < 1e-6);

    // Suspended / untraded quote with price == 0.0 must be dropped
    let mut suspended = base_quote.clone();
    suspended.price = 0.0;
    assert!(normalize_tdx_stock_quote(&suspended, trade_date, "15:00:00").is_none());

    // Index quote normalization
    let mut idx_quote = base_quote;
    idx_quote.code = "000300".to_string();
    idx_quote.price = 3950.25;
    idx_quote.last_close = 3920.0;
    let idx =
        normalize_tdx_index_quote(&idx_quote, trade_date, "15:00:00", Some((3100, 1800))).unwrap();
    assert_eq!(idx.ts_code, "000300.SH");
    assert_eq!(idx.close, 3950.25);
    assert_eq!(idx.pre_close, Some(3920.0));
    assert_eq!(idx.up_count, Some(3100));
    assert_eq!(idx.down_count, Some(1800));
}

#[test]
fn intraday_source_factory_wires_complementary_auto_and_explicit_modes() {
    assert_eq!(
        "auto".parse::<IntradaySourceKind>().unwrap(),
        IntradaySourceKind::Auto
    );
    assert_eq!(
        "tushare".parse::<IntradaySourceKind>().unwrap(),
        IntradaySourceKind::Tushare
    );
    assert_eq!(
        "tdx".parse::<IntradaySourceKind>().unwrap(),
        IntradaySourceKind::Tdx
    );
    assert_eq!(
        "tdxrs".parse::<IntradaySourceKind>().unwrap(),
        IntradaySourceKind::Tdx
    );
    assert!("invalid".parse::<IntradaySourceKind>().is_err());

    // Auto with token -> Tushare primary + tdxrs fallback/index complement
    let auto_both = build_live_quote_reader(
        IntradaySourceKind::Auto,
        Some("tok"),
        TdxrsConfig::default(),
    )
    .unwrap();
    assert_eq!(auto_both.source_id(), "tushare+tdxrs");
    assert!(
        auto_both
            .capabilities()
            .contains(&DataCapability::LiveStockSnapshot)
    );
    assert!(
        auto_both
            .capabilities()
            .contains(&DataCapability::LiveIndexSnapshot)
    );
    assert!(
        auto_both
            .capabilities()
            .contains(&DataCapability::LivePreClose)
    );

    // Auto without token -> directly falls back to tdxrs
    let auto_tdx =
        build_live_quote_reader(IntradaySourceKind::Auto, None, TdxrsConfig::default()).unwrap();
    assert_eq!(auto_tdx.source_id(), "tdxrs");
    assert!(
        auto_tdx
            .capabilities()
            .contains(&DataCapability::LiveIndexSnapshot)
    );

    // Explicit Tushare requires token and does not declare LiveIndexSnapshot
    assert!(
        build_live_quote_reader(IntradaySourceKind::Tushare, None, TdxrsConfig::default()).is_err()
    );
    let only_ts = build_live_quote_reader(
        IntradaySourceKind::Tushare,
        Some("tok"),
        TdxrsConfig::default(),
    )
    .unwrap();
    assert_eq!(only_ts.source_id(), "tushare");
    assert!(
        !only_ts
            .capabilities()
            .contains(&DataCapability::LiveIndexSnapshot)
    );

    // Explicit Tdx works without token
    let only_tdx =
        build_live_quote_reader(IntradaySourceKind::Tdx, None, TdxrsConfig::default()).unwrap();
    assert_eq!(only_tdx.source_id(), "tdxrs");
    assert!(
        only_tdx
            .capabilities()
            .contains(&DataCapability::LiveStockSnapshot)
    );
    assert!(
        only_tdx
            .capabilities()
            .contains(&DataCapability::LiveIndexSnapshot)
    );
}

#[test]
fn intraday_screen_and_selection_work_without_writing_prepared_cache_even_when_recompute_is_set() {
    let temp = tempfile::tempdir().unwrap();
    let pick_date = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
    let previous = pick_date.pred_opt().unwrap();
    let code = "000001.SZ";
    let mut rows = (1..=5)
        .rev()
        .map(|days| MarketRow {
            ts_code: code.into(),
            trade_date: pick_date - chrono::Duration::days(days),
            open: 9.8,
            high: 10.1,
            low: 9.7,
            close: 10.0,
            vol: 1000.0,
            turnover_rate: Some(1.0),
            adj_factor: Some(1.0),
            db_factors: BTreeMap::from([
                ("kdj_j_qfq".into(), 30.0),
                ("_source_close_qfq".into(), 12.0),
                ("_czsc_last_bi_mid".into(), 9.6),
            ]),
        })
        .collect::<Vec<_>>();
    rows.last_mut()
        .unwrap()
        .db_factors
        .insert("rolling_ma25_qfq".into(), 9.6);
    let (live, stock_calls, _) = StubLiveReader::new(
        "fixture",
        [DataCapability::LiveStockSnapshot],
        Ok(vec![sample_live_stock(code, pick_date, 10.5)]),
        Ok(vec![]),
    );
    let provider = IntradayMarketDataProvider::new(
        StubHistorySource {
            previous_trade_date: previous,
            rows,
            macd_states: ["daily", "weekly", "monthly"]
                .map(|period| MacdPeriodState {
                    ts_code: code.into(),
                    period_type: period.into(),
                    ema12: 12.1,
                    ema26: 11.9,
                    dea: 0.2,
                    period_count: 30,
                })
                .into(),
            index_rows: vec![],
            instruments: BTreeMap::new(),
            regime_inputs: None,
            intraday_baseline: None,
        },
        Box::new(live),
        "14:30:00",
    );
    let pool = temp.path().join("pool.txt");
    std::fs::write(&pool, code).unwrap();
    let output = run_screen_with_provider_output(
        ScreenRequest {
            method: Method::B2,
            pick_date,
            runtime_root: temp.path().to_path_buf(),
            duckdb_path: String::new(),
            recompute: true,
            write_prepared_cache: false,
            pool_source: PoolSource::Custom,
            pool_file: Some(pool),
            export_factors: false,
            environment_state: None,
        },
        &provider,
    )
    .unwrap();

    let cache_paths = stock_select::cache::prepared_cache_paths(temp.path(), pick_date, true);
    assert!(!cache_paths.data_path.exists());
    assert!(!cache_paths.meta_path.exists());
    assert_eq!(stock_calls.load(Ordering::SeqCst), 1);

    let model_path = temp.path().join("weights.json");
    let metadata_path = temp.path().join("model_metadata.json");
    std::fs::write(
        &model_path,
        serde_json::to_vec(&serde_json::json!({
            "schema_version": 1,
            "intercept": 0.0,
            "feature_names": ["close"],
            "weights": [1.0]
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        &metadata_path,
        serde_json::to_vec(&serde_json::json!({
            "model_format": "linear_json",
            "model_file": "weights.json",
            "preprocess": "none",
            "numeric_columns": ["close"],
            "categorical_columns": [],
            "feature_names": ["close"],
            "categorical_encoding": "one_hot",
            "categorical_levels": {},
            "one_hot_levels": {}
        }))
        .unwrap(),
    )
    .unwrap();
    let run = run_selection_with_provider_and_cache(
        SelectionRunRequest {
            method: Method::B2,
            pick_date,
            runtime_root: temp.path().to_path_buf(),
            duckdb_path: String::new(),
            intraday: true,
            candidates_path: output.candidates_path,
            model_path: Some(model_path),
            model_feature_metadata_path: Some(metadata_path),
            environment: None,
            record: false,
            record_window_trading_days: None,
            record_limit: None,
        },
        &provider,
        Some(output.selection_cache),
    )
    .unwrap();

    assert_eq!(run.rows, 1);
    assert!(!cache_paths.data_path.exists());
    assert_eq!(stock_calls.load(Ordering::SeqCst), 1);
    let factors: serde_json::Value = serde_json::from_slice(
        &std::fs::read(
            temp.path()
                .join("factors/2026-12-08.intraday.b2/factors.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        factors["rows"][0]["diagnostics"]["history_source"],
        "prepared_cache"
    );
}
