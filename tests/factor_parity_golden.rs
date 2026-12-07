use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::{Datelike, Duration, NaiveDate, Weekday};
use serde_json::Value;
use stock_select::cache::load_prepared_cache;
use stock_select::factors::artifact::{
    FACTOR_ARTIFACT_VERSION, FACTOR_LIBRARY_VERSION, FactorArtifactWriter,
};
use stock_select::factors::cyq::{CyqPerfProvider, CyqPerfRow, enrich_factor_rows_with_provider};
use stock_select::factors::registry::build_candidate_factor_rows;
use stock_select::model::{Candidate, MarketRow, Method, PreparedRow};
use stock_select::screening::{
    PoolSource, ScreenRequest, prepared_cache_start_date, run_screen_with_loader,
};

const PARITY_OUT_DIR_ENV: &str = "STOCK_SELECT_PARITY_GOLDEN_OUT_DIR";

struct StaticCyqPerfProvider {
    rows: Vec<CyqPerfRow>,
}

impl StaticCyqPerfProvider {
    fn golden(code: &str, close: f64) -> Self {
        Self {
            rows: vec![CyqPerfRow {
                ts_code: code.to_string(),
                cost_5pct: Some(close * 0.80),
                cost_15pct: Some(close * 0.90),
                cost_50pct: Some(close * 0.95),
                cost_85pct: Some(close * 1.10),
                cost_95pct: Some(close * 1.20),
                weight_avg: Some(close * 1.02),
                winner_rate: Some(64.5),
            }],
        }
    }
}

impl CyqPerfProvider for StaticCyqPerfProvider {
    fn fetch_for_date(&self, _trade_date: NaiveDate) -> anyhow::Result<Vec<CyqPerfRow>> {
        Ok(self.rows.clone())
    }
}

struct GoldenParityFixture {
    pick_date: NaiveDate,
    code: &'static str,
    environment_state: &'static str,
}

impl GoldenParityFixture {
    fn fixed_2026_11_20() -> Self {
        Self {
            pick_date: NaiveDate::from_ymd_opt(2026, 11, 20).expect("valid fixed pick_date"),
            code: "000001.SZ",
            environment_state: "neutral",
        }
    }

    fn artifact_key(&self) -> String {
        self.pick_date.format("%Y-%m-%d").to_string()
    }

    fn weekdays_in_window(&self) -> Vec<NaiveDate> {
        let start = prepared_cache_start_date(self.pick_date);
        let mut dates = Vec::new();
        let mut current = start;
        while current <= self.pick_date {
            if !matches!(current.weekday(), Weekday::Sat | Weekday::Sun) {
                dates.push(current);
            }
            current += Duration::days(1);
        }
        dates
    }

    fn build_market_rows(&self) -> Vec<MarketRow> {
        let dates = self.weekdays_in_window();
        let total = dates.len();
        assert_eq!(total, 262, "expected 262 weekdays in 1-year window");

        let mut rows = Vec::with_capacity(total + 10);
        for (idx, trade_date) in dates.iter().copied().enumerate() {
            let is_prev = idx + 2 == total;
            let is_latest = idx + 1 == total;
            let (open, high, low, close, vol, turnover_rate) = if is_prev {
                (230.0, 230.5, 228.5, 229.0, 1200.0, Some(2.0))
            } else if is_latest {
                (228.8, 231.5, 228.5, 231.0, 1800.0, Some(3.0))
            } else {
                let close = 100.0 + 0.5 * idx as f64;
                let vol = if idx + 60 < total { 1000.0 } else { 1200.0 };
                (close - 0.2, close + 0.4, close - 0.6, close, vol, Some(2.0))
            };

            let mut db_factors = BTreeMap::new();
            if is_latest {
                self.populate_pick_date_db_factors(&mut db_factors);
            }

            rows.push(MarketRow {
                ts_code: self.code.to_string(),
                trade_date,
                open,
                high,
                low,
                close,
                vol,
                turnover_rate,
                adj_factor: None,
                db_factors,
            });
        }

        // Cross-section peers over the final 5 trading days for exact market_state factors.
        let tail5 = &dates[total - 5..];
        for (offset, trade_date) in tail5.iter().copied().enumerate() {
            let is_latest = offset == 4;
            let mut peer2_factors = BTreeMap::new();
            let mut peer3_factors = BTreeMap::new();
            if is_latest {
                peer2_factors.insert("dist_to_up_limit_pct".to_string(), 0.0);
                peer2_factors.insert("net_mf_amount_to_amount_pct".to_string(), 6.0);
                peer3_factors.insert("dist_to_down_limit_pct".to_string(), 0.0);
                peer3_factors.insert("net_mf_amount_to_amount_pct".to_string(), -3.0);
            }

            rows.push(MarketRow {
                ts_code: "000002.SZ".to_string(),
                trade_date,
                open: if is_latest { 20.2 } else { 19.8 },
                high: if is_latest { 21.8 } else { 20.2 },
                low: if is_latest { 20.1 } else { 19.6 },
                close: if is_latest { 21.6 } else { 20.0 },
                vol: 1000.0,
                turnover_rate: Some(2.0),
                adj_factor: None,
                db_factors: peer2_factors,
            });
            rows.push(MarketRow {
                ts_code: "000003.SZ".to_string(),
                trade_date,
                open: if is_latest { 29.6 } else { 29.8 },
                high: if is_latest { 29.8 } else { 30.2 },
                low: if is_latest { 27.4 } else { 29.6 },
                close: if is_latest { 27.6 } else { 30.0 },
                vol: 1000.0,
                turnover_rate: Some(2.0),
                adj_factor: None,
                db_factors: peer3_factors,
            });
        }

        rows
    }

    fn populate_pick_date_db_factors(&self, factors: &mut BTreeMap<String, f64>) {
        // Rolling MA lines (raw values excluded from training; derived pct columns included).
        factors.insert("rolling_ma144_qfq".to_string(), 210.0);
        factors.insert("rolling_ma220_qfq".to_string(), 168.0);
        factors.insert("boll_upper_qfq".to_string(), 240.0);

        // Method-specific valuation/RSI inputs (excluded in B2, included in SCM/PBM).
        factors.insert("pe".to_string(), 18.5);
        factors.insert("rsi_qfq_6".to_string(), 64.25);

        // Multi-period KDJ & daily MACD quality.
        factors.insert("kdj_weekly_k".to_string(), 55.25);
        factors.insert("kdj_monthly_j".to_string(), 30.75);
        factors.insert("macd_daily_dea_pctile".to_string(), 0.72);
        factors.insert("macd_daily_period_count".to_string(), 262.0);

        // Moneyflow & market_state input.
        factors.insert("net_mf_amount_to_amount_pct".to_string(), 3.0);

        // Static index & SW L2 columns.
        factors.insert("market_index_csi300_member_flag".to_string(), 1.0);
        factors.insert("market_index_csi300_weight_pct".to_string(), 1.25);
        factors.insert("sw_l2_membership_current_flag".to_string(), 1.0);
        factors.insert("sw_l2_main_pct_change".to_string(), 1.35);
        factors.insert("sw_l2_main_net_amount_per_stock".to_string(), 12.5);
        factors.insert("stock_vs_sw_l2_main_pct_change".to_string(), -0.4766);

        // Dynamic index & SW L2 columns across all three allowed prefixes.
        factors.insert(
            "market_index_csi300_weighted_idx_macd_bfq_to_close_pct".to_string(),
            0.1842,
        );
        factors.insert(
            "sw_l2_main_index_weighted_calc_daily_indicators_daily_macd_hist_asof_to_close_pct"
                .to_string(),
            0.4215,
        );
        factors.insert(
            "sw_l2_main_moneyflow_net_mf_amount_per_stock".to_string(),
            25.5,
        );

        // Legacy THS dynamic prefix columns (emitted by Rust DB passthrough, rejected by Python).
        factors.insert(
            "market_index_THS_legacy_weighted_idx_macd_bfq".to_string(),
            9.8765,
        );
        factors.insert("sw_l2_main_index_ths_legacy_macd_bfq".to_string(), 8.7654);
        factors.insert(
            "sw_l2_main_moneyflow_ths_legacy_net_amount".to_string(),
            7.6543,
        );

        // Undeclared public DB input (emitted by Rust DB passthrough, rejected by Python).
        factors.insert("unregistered_debug_metric".to_string(), 42.125);

        // Private _stk_* inputs for StkFactorProFamily (omit _stk_psyma_qfq to produce Missing).
        factors.insert("_stk_close_qfq".to_string(), 200.0);
        factors.insert("_stk_mfi_qfq".to_string(), 62.5);
        factors.insert("_stk_atr_qfq".to_string(), 10.0);
        factors.insert("_stk_boll_upper_qfq".to_string(), 220.0);
        factors.insert("_stk_boll_lower_qfq".to_string(), 180.0);
        factors.insert("_stk_dv_ttm".to_string(), 0.0);

        // Private _czsc_* multi-period snapshots for CzscFamily.
        let epoch_day = |y: i32, m: u32, d: u32| -> f64 {
            let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
            let date = NaiveDate::from_ymd_opt(y, m, d).unwrap();
            (date - epoch).num_days() as f64
        };
        for (field, value) in [
            ("snapshot_available", 1.0),
            ("period_complete", 1.0),
            ("source_bar_valid", 1.0),
            ("status_code", 4.0),
            ("available_finished_bi_count", 7.0),
            ("recent_bi_count", 5.0),
            ("last_bi_direction_code", 1.0),
            ("last_bi_start_day", epoch_day(2026, 11, 10)),
            ("last_bi_end_day", epoch_day(2026, 11, 18)),
            ("last_bi_high", 235.0),
            ("last_bi_low", 200.0),
            ("last_bi_mid", 210.0),
            ("latest_zs_start_day", epoch_day(2026, 11, 2)),
            ("latest_zs_end_day", epoch_day(2026, 11, 16)),
            ("latest_zs_bi_count", 3.0),
            ("latest_zs_zg", 220.0),
            ("latest_zs_zd", 200.0),
            ("latest_zs_zz", 210.0),
            ("recent_peak_day", epoch_day(2026, 11, 12)),
            ("recent_peak_high", 220.0),
            ("post_peak_first_bear_missing", 1.0),
        ] {
            factors.insert(format!("_czsc_{field}"), value);
        }
        for (field, value) in [
            ("snapshot_available", 1.0),
            ("period_complete", 0.0),
            ("source_bar_valid", 1.0),
            ("status_code", 4.0),
            ("last_bi_direction_code", -1.0),
            ("last_bi_high", 240.0),
            ("last_bi_low", 200.0),
            ("last_bi_mid", 210.0),
        ] {
            factors.insert(format!("_czsc_weekly_{field}"), value);
        }
        for (field, value) in [
            ("snapshot_available", 1.0),
            ("period_complete", 0.0),
            ("source_bar_valid", 1.0),
            ("status_code", 3.0),
            ("last_bi_direction_code", -1.0),
            ("last_bi_high", 240.0),
            ("last_bi_low", 200.0),
            ("last_bi_mid", 210.0),
        ] {
            factors.insert(format!("_czsc_monthly_{field}"), value);
        }
    }

    fn prepare_via_production_screen_cache(&self) -> Vec<PreparedRow> {
        let scratch = tempfile::tempdir().expect("create scratch dir for prepared cache");
        let start_date = prepared_cache_start_date(self.pick_date);
        let market_rows = self.build_market_rows();
        let request = ScreenRequest {
            method: Method::B2,
            pick_date: self.pick_date,
            runtime_root: scratch.path().to_path_buf(),
            duckdb_path: "offline-parity-fixture.duckdb".to_string(),
            recompute: true,
            write_prepared_cache: true,
            pool_source: PoolSource::TurnoverTop,
            pool_file: None,
            export_factors: false,
            environment_state: Some(self.environment_state.to_string()),
        };

        run_screen_with_loader(request, |_duckdb_path, _start, _end| Ok(market_rows))
            .expect("prepare golden market rows through production screening pipeline");

        load_prepared_cache(
            scratch.path(),
            Method::B2,
            self.pick_date,
            start_date,
            self.pick_date,
        )
        .expect("load prepared cache")
        .expect("prepared cache must exist")
    }

    fn signal_for(method: Method) -> &'static str {
        match method {
            Method::B2 => "B2",
            Method::Scm => "SCM",
            Method::Pbm => "PBM",
        }
    }

    fn export_method_artifact(
        &self,
        runtime_root: &Path,
        prepared: &[PreparedRow],
        method: Method,
    ) -> PathBuf {
        let latest = prepared
            .iter()
            .find(|row| row.ts_code == self.code && row.trade_date == self.pick_date)
            .expect("latest prepared row for golden candidate");
        let candidate = Candidate {
            code: self.code.to_string(),
            pick_date: self.pick_date,
            close: latest.close,
            turnover_n: latest.turnover_n,
            signal: Some(Self::signal_for(method).to_string()),
        };

        let mut factor_rows = build_candidate_factor_rows(
            std::slice::from_ref(&candidate),
            prepared,
            method,
            Some(self.environment_state),
        );
        let cyq_scratch = tempfile::tempdir().expect("create scratch dir for offline CYQ cache");
        let provider = StaticCyqPerfProvider::golden(self.code, latest.close);
        let report = enrich_factor_rows_with_provider(
            cyq_scratch.path(),
            self.pick_date,
            &mut factor_rows,
            &provider,
        );
        assert_eq!(
            report.enriched_count, 1,
            "offline CYQ enrichment must cover golden row"
        );

        let artifact_key = self.artifact_key();
        FactorArtifactWriter::new(runtime_root, method, &artifact_key)
            .write(&factor_rows, None)
            .expect("write real Rust factor artifact")
    }
}

#[test]
fn golden_fixture_roundtrips_through_prepared_cache_context_split() {
    let fixture = GoldenParityFixture::fixed_2026_11_20();
    let prepared = fixture.prepare_via_production_screen_cache();
    let latest = prepared
        .iter()
        .find(|row| row.ts_code == fixture.code && row.trade_date == fixture.pick_date)
        .expect("latest prepared row");

    assert_eq!(latest.close, 231.0);
    assert_eq!(latest.ma25, Some(224.48));
    assert_eq!(
        latest
            .db_factors
            .get("market_index_csi300_weighted_idx_macd_bfq_to_close_pct"),
        Some(&0.1842)
    );
    assert_eq!(
        latest
            .db_factors
            .get("sw_l2_main_moneyflow_net_mf_amount_per_stock"),
        Some(&25.5)
    );
    assert_eq!(latest.db_factors.get("_stk_mfi_qfq"), Some(&62.5));
    assert_eq!(latest.db_factors.get("_czsc_status_code"), Some(&4.0));
}

#[test]
fn export_fixed_date_parity_golden_artifacts() {
    let fixture = GoldenParityFixture::fixed_2026_11_20();
    let prepared = fixture.prepare_via_production_screen_cache();
    let owned_temp;
    let runtime_root = match std::env::var_os(PARITY_OUT_DIR_ENV) {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => {
            owned_temp = tempfile::tempdir().expect("create temp dir for parity golden");
            owned_temp.path().to_path_buf()
        }
    };

    for method in [Method::B2, Method::Scm, Method::Pbm] {
        let dir = fixture.export_method_artifact(&runtime_root, &prepared, method);
        let factors_json: Value = serde_json::from_slice(
            &std::fs::read(dir.join("factors.json")).expect("read written factors.json"),
        )
        .expect("parse written factors.json");
        let manifest_json: Value = serde_json::from_slice(
            &std::fs::read(dir.join("manifest.json")).expect("read written manifest.json"),
        )
        .expect("parse written manifest.json");

        assert_eq!(factors_json["artifact_key"], fixture.artifact_key());
        assert_eq!(factors_json["artifact_version"], FACTOR_ARTIFACT_VERSION);
        assert_eq!(
            factors_json["factor_library_version"],
            FACTOR_LIBRARY_VERSION
        );
        assert_eq!(factors_json["method"], method.as_str());
        assert_eq!(manifest_json["row_count"], 1);

        let factors = factors_json["rows"][0]["factors"]
            .as_object()
            .expect("factors object");
        assert_eq!(
            factors.get("prev_close_above_ma25"),
            Some(&Value::Bool(true))
        );
        assert_eq!(
            factors.get("macd_hist_positive_flag"),
            Some(&Value::Bool(false))
        );
        assert_eq!(
            factors.get("czsc_close_to_pricing_line_pct"),
            Some(&Value::Null)
        );
        assert_eq!(factors.get("psyma_qfq"), Some(&Value::Null));
        assert!(!factors.contains_key("signal_type"));
        assert!(!factors.contains_key("trend_structure"));
        assert!(!factors.keys().any(|key| key.starts_with('_')));
    }
}
