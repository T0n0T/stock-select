use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use chrono::NaiveDate;
use serde_json::{Value, json};
use stock_select::engine::artifacts::{
    ArtifactStore, SELECTION_ARTIFACT_SCHEMA_VERSION, SelectionRunPaths,
};
use stock_select::engine::run::{SelectionRunRequest, run_selection};
use stock_select::engine::types::{DisplayRow, IntradayTodayBar};
use stock_select::environment::ResolvedEnvironment;
use stock_select::factors::artifact::{FactorArtifactWriter, factor_run_snapshots_dir};
use stock_select::factors::types::{FactorRow, FactorValue};
use stock_select::intraday::{RawRtKRow, normalize_rt_k_rows};
use stock_select::model::{INTRADAY_TODAY_BAR_PRICE_BASIS, Method};

fn write_linear_model(dir: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    std::fs::create_dir_all(dir).unwrap();
    let weights_path = dir.join("weights.json");
    let metadata_path = dir.join("model_metadata.json");
    std::fs::write(
        &weights_path,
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
    (weights_path, metadata_path)
}

fn write_candidates_file(
    path: &Path,
    method: Method,
    pick_date: NaiveDate,
    candidates: Value,
    intraday_bars: Option<Value>,
) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let mut payload = json!({
        "method": method,
        "pick_date": pick_date,
        "pool_source": "turnover-top",
        "candidates": candidates,
    });
    if let (Some(bars), Some(obj)) = (intraday_bars, payload.as_object_mut()) {
        obj.insert("intraday_bars".to_string(), bars);
    }
    std::fs::write(path, serde_json::to_vec_pretty(&payload).unwrap()).unwrap();
}

fn manual_env(pick_date: NaiveDate) -> ResolvedEnvironment {
    ResolvedEnvironment {
        state: "neutral".to_string(),
        reason: Some("contract test".to_string()),
        source: "manual".to_string(),
        interval_start: Some(pick_date),
        interval_end: None,
    }
}

#[test]
fn run_selection_publishes_atomic_run_id_manifest_and_isolates_factors_from_screen_overwrite() {
    let temp = tempfile::tempdir().unwrap();
    let runtime = temp.path().join("runtime");
    let pick_date = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
    let candidates_path = runtime.join("candidates/2026-12-04.pbm.json");
    write_candidates_file(
        &candidates_path,
        Method::Pbm,
        pick_date,
        json!([
            {"code": "600335.SH", "name": "国机汽车", "close": 19.5, "turnover_n": 5000.0, "signal": "PBM"},
            {"code": "002956.SZ", "name": "西麦食品", "close": 15.2, "turnover_n": 3000.0, "signal": "PBM"}
        ]),
        None,
    );
    let (model_path, metadata_path) = write_linear_model(&temp.path().join("model"));

    let result = run_selection(SelectionRunRequest {
        method: Method::Pbm,
        pick_date,
        runtime_root: runtime.clone(),
        duckdb_path: String::new(),
        intraday: false,
        candidates_path,
        model_path: Some(model_path),
        model_feature_metadata_path: Some(metadata_path),
        environment: Some(manual_env(pick_date)),
        record: false,
        record_window_trading_days: None,
        record_limit: None,
    })
    .unwrap();

    let store = ArtifactStore::new(&runtime);
    let paths = SelectionRunPaths::new(&runtime, Method::Pbm, "2026-12-04");
    let verified = store.verify_consistent_batch(&paths).unwrap();
    assert_eq!(verified.run_id, result.run_id);
    assert!(verified.artifacts.feature_vectors.is_some());
    assert!(
        verified
            .factors_source
            .starts_with("factors/2026-12-04.pbm/runs/")
    );
    assert!(verified.factors_source.contains(&result.run_id));

    // Simulate concurrent `screen --export-factors` overwriting main factors.json
    let mut overwritten = FactorRow::new("999999.SZ", Method::Pbm);
    overwritten
        .factors
        .insert("close".to_string(), FactorValue::Number(999.0));
    FactorArtifactWriter::new(&runtime, Method::Pbm, "2026-12-04")
        .write(&[overwritten], None)
        .unwrap();

    // Run manifest's factors_source remains completely intact & sha256-verified.
    let re_verified = store.verify_consistent_batch(&paths).unwrap();
    assert_eq!(re_verified.run_id, result.run_id);
    let run_factors: Value =
        serde_json::from_slice(&std::fs::read(runtime.join(&re_verified.factors_source)).unwrap())
            .unwrap();
    assert_eq!(run_factors["run_id"], result.run_id);
    assert_eq!(run_factors["rows"].as_array().unwrap().len(), 2);
}

#[test]
fn run_selection_rerun_without_model_clears_stale_feature_vectors_and_prunes_old_factor_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let runtime = temp.path().join("runtime");
    let pick_date = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
    let candidates_path = runtime.join("candidates/2026-12-04.pbm.json");
    write_candidates_file(
        &candidates_path,
        Method::Pbm,
        pick_date,
        json!([
            {"code": "600335.SH", "name": "国机汽车", "close": 19.5, "turnover_n": 5000.0, "signal": "PBM"}
        ]),
        None,
    );
    let (model_path, metadata_path) = write_linear_model(&temp.path().join("model"));

    // Run 1: with active model -> writes feature_vectors.json and runs/<run_1>.factors.json
    let run_1 = run_selection(SelectionRunRequest {
        method: Method::Pbm,
        pick_date,
        runtime_root: runtime.clone(),
        duckdb_path: String::new(),
        intraday: false,
        candidates_path: candidates_path.clone(),
        model_path: Some(model_path.clone()),
        model_feature_metadata_path: Some(metadata_path.clone()),
        environment: Some(manual_env(pick_date)),
        record: false,
        record_window_trading_days: None,
        record_limit: None,
    })
    .unwrap();
    let paths = SelectionRunPaths::new(&runtime, Method::Pbm, "2026-12-04");
    assert!(paths.feature_vectors_path().exists());

    // Run 2: same date/method rerun with empty candidates (no feature vectors) -> must remove stale
    // feature_vectors.json, set artifacts.feature_vectors = null, and prune run_1 factor snapshot.
    write_candidates_file(&candidates_path, Method::Pbm, pick_date, json!([]), None);
    let run_2 = run_selection(SelectionRunRequest {
        method: Method::Pbm,
        pick_date,
        runtime_root: runtime.clone(),
        duckdb_path: String::new(),
        intraday: false,
        candidates_path,
        model_path: Some(model_path),
        model_feature_metadata_path: Some(metadata_path),
        environment: Some(manual_env(pick_date)),
        record: false,
        record_window_trading_days: None,
        record_limit: None,
    })
    .unwrap();
    assert_ne!(run_1.run_id, run_2.run_id);
    assert!(
        !paths.feature_vectors_path().exists(),
        "stale feature_vectors.json must be removed on no-model rerun"
    );

    let store = ArtifactStore::new(&runtime);
    let verified = store.verify_consistent_batch(&paths).unwrap();
    assert_eq!(verified.run_id, run_2.run_id);
    assert!(verified.artifacts.feature_vectors.is_none());

    let runs_dir = factor_run_snapshots_dir(&runtime, Method::Pbm, "2026-12-04");
    let snapshots: Vec<String> = std::fs::read_dir(&runs_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(snapshots, vec![format!("{}.factors.json", run_2.run_id)]);
}

#[test]
fn run_selection_empty_candidates_publishes_consistent_manifest_with_null_feature_vectors() {
    let temp = tempfile::tempdir().unwrap();
    let runtime = temp.path().join("runtime");
    let pick_date = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
    let candidates_path = runtime.join("candidates/2026-12-04.b2.json");
    write_candidates_file(&candidates_path, Method::B2, pick_date, json!([]), None);

    let (model_path, metadata_path) = write_linear_model(&temp.path().join("model"));
    let result = run_selection(SelectionRunRequest {
        method: Method::B2,
        pick_date,
        runtime_root: runtime.clone(),
        duckdb_path: String::new(),
        intraday: false,
        candidates_path,
        model_path: Some(model_path),
        model_feature_metadata_path: Some(metadata_path),
        environment: Some(manual_env(pick_date)),
        record: false,
        record_window_trading_days: None,
        record_limit: None,
    })
    .unwrap();

    assert_eq!(result.rows, 0);
    let store = ArtifactStore::new(&runtime);
    let paths = SelectionRunPaths::new(&runtime, Method::B2, "2026-12-04");
    let verified = store.verify_consistent_batch(&paths).unwrap();
    assert_eq!(verified.run_id, result.run_id);
    assert!(verified.artifacts.feature_vectors.is_none());
    assert!(!paths.feature_vectors_path().exists());
}

#[test]
fn intraday_run_selection_attaches_point_in_time_today_bar_and_eod_omits_it() {
    let temp = tempfile::tempdir().unwrap();
    let runtime = temp.path().join("runtime");
    let pick_date = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
    let snapshots = normalize_rt_k_rows(
        vec![RawRtKRow::from_value(json!({
            "ts_code": "600335.SH",
            "name": "国机汽车",
            "open": 10.12,
            "high": 10.68,
            "low": 10.05,
            "close": 10.55,
            "vol": 12845000.0,
            "amount": 134562800.0,
            "trade_time": "14:25:00"
        }))],
        pick_date,
        "15:00:00",
    )
    .unwrap();
    let expected_bar = IntradayTodayBar::from_snapshot_row(&snapshots[0], Some(12.3456));
    let intraday_bars = BTreeMap::from([("600335.SH".to_string(), expected_bar.clone())]);

    let (model_path, metadata_path) = write_linear_model(&temp.path().join("model"));
    let intraday_candidates = runtime.join("candidates/2026-12-04.intraday.pbm.json");
    write_candidates_file(
        &intraday_candidates,
        Method::Pbm,
        pick_date,
        json!([
            {"code": "600335.SH", "name": "国机汽车", "close": 10.55, "turnover_n": 134562.8, "signal": "PBM"}
        ]),
        Some(serde_json::to_value(&intraday_bars).unwrap()),
    );
    run_selection(SelectionRunRequest {
        method: Method::Pbm,
        pick_date,
        runtime_root: runtime.clone(),
        duckdb_path: String::new(),
        intraday: true,
        candidates_path: intraday_candidates,
        model_path: Some(model_path.clone()),
        model_feature_metadata_path: Some(metadata_path.clone()),
        environment: Some(manual_env(pick_date)),
        record: false,
        record_window_trading_days: None,
        record_limit: None,
    })
    .unwrap();

    let store = ArtifactStore::new(&runtime);
    let intraday_paths = SelectionRunPaths::new(&runtime, Method::Pbm, "2026-12-04.intraday");
    store.verify_consistent_batch(&intraday_paths).unwrap();
    let display_payload: Value = store
        .read_validated(
            &intraday_paths.display_path(),
            SELECTION_ARTIFACT_SCHEMA_VERSION,
        )
        .unwrap();
    let rows: Vec<DisplayRow> = serde_json::from_value(display_payload["rows"].clone()).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].today_bar, Some(expected_bar));
    assert_eq!(
        display_payload["rows"][0]["today_bar"]["price_basis"],
        INTRADAY_TODAY_BAR_PRICE_BASIS
    );
    assert_eq!(
        display_payload["rows"][0]["today_bar"]["quote_time"],
        "2026-12-04T14:25:00+08:00"
    );

    // EOD run never attaches today_bar even if candidate input contained intraday_bars.
    let eod_candidates = runtime.join("candidates/2026-12-04.pbm.json");
    write_candidates_file(
        &eod_candidates,
        Method::Pbm,
        pick_date,
        json!([
            {"code": "600335.SH", "name": "国机汽车", "close": 10.55, "turnover_n": 134562.8, "signal": "PBM"}
        ]),
        Some(serde_json::to_value(&intraday_bars).unwrap()),
    );
    run_selection(SelectionRunRequest {
        method: Method::Pbm,
        pick_date,
        runtime_root: runtime.clone(),
        duckdb_path: String::new(),
        intraday: false,
        candidates_path: eod_candidates,
        model_path: Some(model_path.clone()),
        model_feature_metadata_path: Some(metadata_path.clone()),
        environment: Some(manual_env(pick_date)),
        record: false,
        record_window_trading_days: None,
        record_limit: None,
    })
    .unwrap();
    let eod_paths = SelectionRunPaths::new(&runtime, Method::Pbm, "2026-12-04");
    let eod_display: Value = store
        .read_validated(&eod_paths.display_path(), SELECTION_ARTIFACT_SCHEMA_VERSION)
        .unwrap();
    assert!(eod_display["rows"][0].get("today_bar").is_none());

    // Legacy intraday candidate without intraday_bars leaves today_bar absent (never fabricated).
    let legacy_intraday_candidates = runtime.join("candidates/2026-12-05.intraday.pbm.json");
    let next_date = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
    write_candidates_file(
        &legacy_intraday_candidates,
        Method::Pbm,
        next_date,
        json!([
            {"code": "600335.SH", "name": "国机汽车", "close": 10.55, "turnover_n": 134562.8, "signal": "PBM"}
        ]),
        None,
    );
    run_selection(SelectionRunRequest {
        method: Method::Pbm,
        pick_date: next_date,
        runtime_root: runtime.clone(),
        duckdb_path: String::new(),
        intraday: true,
        candidates_path: legacy_intraday_candidates,
        model_path: Some(model_path),
        model_feature_metadata_path: Some(metadata_path),
        environment: Some(manual_env(next_date)),
        record: false,
        record_window_trading_days: None,
        record_limit: None,
    })
    .unwrap();
    let legacy_paths = SelectionRunPaths::new(&runtime, Method::Pbm, "2026-12-05.intraday");
    let legacy_display: Value = store
        .read_validated(
            &legacy_paths.display_path(),
            SELECTION_ARTIFACT_SCHEMA_VERSION,
        )
        .unwrap();
    assert!(legacy_display["rows"][0].get("today_bar").is_none());
}

#[test]
fn concurrent_reader_never_accepts_cross_batch_mix_during_same_day_reruns() {
    let temp = tempfile::tempdir().unwrap();
    let runtime = temp.path().join("runtime");
    let pick_date = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
    let candidates_a = temp.path().join("cand_a.json");
    let candidates_b = temp.path().join("cand_b.json");
    write_candidates_file(
        &candidates_a,
        Method::Pbm,
        pick_date,
        json!([
            {"code": "600001.SH", "name": "批次A", "close": 11.0, "turnover_n": 1000.0, "signal": "PBM"}
        ]),
        None,
    );
    write_candidates_file(
        &candidates_b,
        Method::Pbm,
        pick_date,
        json!([
            {"code": "000002.SZ", "name": "批次B1", "close": 22.0, "turnover_n": 2000.0, "signal": "PBM"},
            {"code": "000003.SZ", "name": "批次B2", "close": 23.0, "turnover_n": 3000.0, "signal": "PBM"}
        ]),
        None,
    );
    let (model_path, metadata_path) = write_linear_model(&temp.path().join("model"));

    // Seed initial batch
    run_selection(SelectionRunRequest {
        method: Method::Pbm,
        pick_date,
        runtime_root: runtime.clone(),
        duckdb_path: String::new(),
        intraday: false,
        candidates_path: candidates_a.clone(),
        model_path: Some(model_path.clone()),
        model_feature_metadata_path: Some(metadata_path.clone()),
        environment: Some(manual_env(pick_date)),
        record: false,
        record_window_trading_days: None,
        record_limit: None,
    })
    .unwrap();

    let done = Arc::new(AtomicBool::new(false));
    let reader_done = Arc::clone(&done);
    let reader_runtime = runtime.clone();
    let reader_handle = std::thread::spawn(move || {
        let store = ArtifactStore::new(&reader_runtime);
        let paths = SelectionRunPaths::new(&reader_runtime, Method::Pbm, "2026-12-04");
        let mut consistent_reads = 0usize;
        while !reader_done.load(Ordering::Acquire) {
            if let Ok(verified) = store.verify_consistent_batch(&paths) {
                // Re-read run, display, and factors; if run_id still matches, their contents must agree.
                let run_val =
                    serde_json::from_slice::<Value>(&std::fs::read(paths.run_path()).unwrap())
                        .unwrap();
                let display_val =
                    serde_json::from_slice::<Value>(&std::fs::read(paths.display_path()).unwrap())
                        .unwrap();
                let factors_path = reader_runtime.join(&verified.factors_source);
                if let Ok(factor_bytes) = std::fs::read(&factors_path) {
                    let factor_val = serde_json::from_slice::<Value>(&factor_bytes).unwrap();
                    if run_val["run_id"] == verified.run_id
                        && display_val["run_id"] == verified.run_id
                        && factor_val["run_id"] == verified.run_id
                    {
                        let run_rows = run_val["rows"].as_u64().unwrap() as usize;
                        assert_eq!(display_val["rows"].as_array().unwrap().len(), run_rows);
                        assert_eq!(factor_val["rows"].as_array().unwrap().len(), run_rows);
                        if run_rows == 1 {
                            assert_eq!(display_val["rows"][0]["code"], "600001.SH");
                        } else {
                            assert_eq!(run_rows, 2);
                        }
                        consistent_reads += 1;
                    }
                }
            }
        }
        consistent_reads
    });

    for idx in 0..16 {
        let use_a = idx % 2 == 0;
        run_selection(SelectionRunRequest {
            method: Method::Pbm,
            pick_date,
            runtime_root: runtime.clone(),
            duckdb_path: String::new(),
            intraday: false,
            candidates_path: if use_a {
                candidates_a.clone()
            } else {
                candidates_b.clone()
            },
            model_path: Some(model_path.clone()),
            model_feature_metadata_path: Some(metadata_path.clone()),
            environment: Some(manual_env(pick_date)),
            record: false,
            record_window_trading_days: None,
            record_limit: None,
        })
        .unwrap();
    }

    done.store(true, Ordering::Release);
    let consistent_reads = reader_handle.join().unwrap();
    assert!(
        consistent_reads > 0,
        "reader should observe consistent batches"
    );

    // Final quiescent state must verify cleanly.
    let store = ArtifactStore::new(&runtime);
    let paths = SelectionRunPaths::new(&runtime, Method::Pbm, "2026-12-04");
    store.verify_consistent_batch(&paths).unwrap();
}

#[test]
fn interrupted_rerun_and_stale_feature_vectors_are_rejected_by_batch_verifier() {
    let temp = tempfile::tempdir().unwrap();
    let runtime = temp.path().join("runtime");
    let pick_date = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
    let candidates_path = runtime.join("candidates/2026-12-04.pbm.json");
    write_candidates_file(
        &candidates_path,
        Method::Pbm,
        pick_date,
        json!([
            {"code": "600335.SH", "name": "国机汽车", "close": 19.5, "turnover_n": 5000.0, "signal": "PBM"}
        ]),
        None,
    );
    let (model_path, metadata_path) = write_linear_model(&temp.path().join("model"));
    let run_1 = run_selection(SelectionRunRequest {
        method: Method::Pbm,
        pick_date,
        runtime_root: runtime.clone(),
        duckdb_path: String::new(),
        intraday: false,
        candidates_path: candidates_path.clone(),
        model_path: Some(model_path.clone()),
        model_feature_metadata_path: Some(metadata_path.clone()),
        environment: Some(manual_env(pick_date)),
        record: false,
        record_window_trading_days: None,
        record_limit: None,
    })
    .unwrap();

    let store = ArtifactStore::new(&runtime);
    let paths = SelectionRunPaths::new(&runtime, Method::Pbm, "2026-12-04");
    store.verify_consistent_batch(&paths).unwrap();

    // 1. Simulate interrupted rerun: display.json rewritten with a new run_id before run.json commits.
    let interrupted_run_id = "20261204T100000000Z-deadbeef";
    store
        .write_enveloped_with_run_id(
            &paths.display_path(),
            Method::Pbm,
            "2026-12-04",
            interrupted_run_id,
            stock_select::engine::artifacts::ArtifactProvenance::current(None),
            json!({"rows": []}),
        )
        .unwrap();
    let err = store.verify_consistent_batch(&paths).unwrap_err();
    assert!(
        err.to_string().contains("sha256 mismatch") || err.to_string().contains("run_id mismatch"),
        "expected interrupted rerun mismatch error, got: {err:#}"
    );

    // 2. Empty rerun sets feature_vectors = null; planting a stale feature_vectors.json must be rejected.
    write_candidates_file(&candidates_path, Method::Pbm, pick_date, json!([]), None);
    let run_2 = run_selection(SelectionRunRequest {
        method: Method::Pbm,
        pick_date,
        runtime_root: runtime.clone(),
        duckdb_path: String::new(),
        intraday: false,
        candidates_path,
        model_path: Some(model_path),
        model_feature_metadata_path: Some(metadata_path),
        environment: Some(manual_env(pick_date)),
        record: false,
        record_window_trading_days: None,
        record_limit: None,
    })
    .unwrap();
    assert_ne!(run_1.run_id, run_2.run_id);
    store.verify_consistent_batch(&paths).unwrap();

    std::fs::write(paths.feature_vectors_path(), b"{\"rows\":[]}\n").unwrap();
    let stale_err = store.verify_consistent_batch(&paths).unwrap_err();
    assert!(
        stale_err.to_string().contains("stale feature_vectors.json"),
        "expected stale feature_vectors error, got: {stale_err:#}"
    );
}

#[test]
fn intraday_screen_to_selection_preserves_exact_snapshot_today_bar() {
    use chrono::{Datelike, Duration};
    use stock_select::intraday::StaticRtKProvider;
    use stock_select::model::MarketRow;
    use stock_select::screening::{PoolSource, ScreenRequest, run_intraday_screen_with_loaders};

    let temp = tempfile::tempdir().unwrap();
    let runtime = temp.path().join("runtime");
    let pick_date = NaiveDate::from_ymd_opt(2026, 5, 25).unwrap();
    let prev_date = NaiveDate::from_ymd_opt(2026, 5, 24).unwrap();
    let first_date = NaiveDate::from_ymd_opt(2026, 2, 1).unwrap();
    let pool_file = temp.path().join("pool.txt");
    std::fs::write(&pool_file, "000001.SZ").unwrap();

    let days = (prev_date - first_date).num_days() + 1;
    let history = (0..days)
        .map(|offset| {
            let trade_date = first_date + Duration::days(offset);
            let close = if trade_date.month() < 5 {
                20.0 + offset as f64 * 0.08
            } else if trade_date == prev_date {
                27.3
            } else {
                30.0 - (trade_date.day() as f64 - 1.0) * 0.1
            };
            MarketRow {
                ts_code: "000001.SZ".to_string(),
                trade_date,
                open: close + 0.1,
                high: close + 0.2,
                low: close - 0.2,
                close,
                vol: 1000.0 + offset as f64,
                turnover_rate: Some(1.0),
                adj_factor: Some(12.5),
                db_factors: BTreeMap::new(),
            }
        })
        .collect::<Vec<_>>();

    let provider = StaticRtKProvider::new([
        ("*.SH", vec![]),
        (
            "*.SZ",
            vec![RawRtKRow::from_value(json!({
                "ts_code": "000001.SZ",
                "name": "平安银行",
                "open": 27.4,
                "high": 28.45,
                "low": 27.2,
                "close": 28.392,
                "vol": 200000.0,
                "amount": 5678400.0,
                "trade_time": "11:25:03"
            }))],
        ),
        ("*.BJ", vec![]),
    ]);

    let screen_path = run_intraday_screen_with_loaders(
        ScreenRequest {
            method: Method::B2,
            pick_date,
            runtime_root: runtime.clone(),
            duckdb_path: String::new(),
            recompute: false,
            write_prepared_cache: true,
            pool_source: PoolSource::Custom,
            pool_file: Some(pool_file),
            export_factors: false,
            environment_state: None,
        },
        &provider,
        "15:00:00",
        |_db, _date| Ok(prev_date),
        |_db, _start, _end| Ok(history),
    )
    .unwrap();

    // Verify run_intraday_screen_with_loaders directly captured intraday_bars for the selected candidate.
    let screen_json: Value = serde_json::from_slice(&std::fs::read(&screen_path).unwrap()).unwrap();
    assert_eq!(screen_json["candidates"].as_array().unwrap().len(), 1);
    assert_eq!(
        screen_json["intraday_bars"]["000001.SZ"]["quote_time"],
        "2026-05-25T11:25:03+08:00"
    );

    let (model_path, metadata_path) = write_linear_model(&temp.path().join("model"));
    run_selection(SelectionRunRequest {
        method: Method::B2,
        pick_date,
        runtime_root: runtime.clone(),
        duckdb_path: String::new(),
        intraday: true,
        candidates_path: screen_path,
        model_path: Some(model_path),
        model_feature_metadata_path: Some(metadata_path),
        environment: Some(manual_env(pick_date)),
        record: false,
        record_window_trading_days: None,
        record_limit: None,
    })
    .unwrap();

    let store = ArtifactStore::new(&runtime);
    let paths = SelectionRunPaths::new(&runtime, Method::B2, "2026-05-25.intraday");
    store.verify_consistent_batch(&paths).unwrap();
    let display: Value = store
        .read_validated(&paths.display_path(), SELECTION_ARTIFACT_SCHEMA_VERSION)
        .unwrap();
    let bar = &display["rows"][0]["today_bar"];
    assert_eq!(bar["trade_date"], "2026-05-25");
    assert_eq!(bar["quote_time"], "2026-05-25T11:25:03+08:00");
    assert_eq!(bar["price_basis"], INTRADAY_TODAY_BAR_PRICE_BASIS);
    assert_eq!(bar["ref_adj_factor"], 12.5);
    assert!((bar["open"].as_f64().unwrap() - 27.4).abs() < 1e-9);
    assert!((bar["close"].as_f64().unwrap() - 28.392).abs() < 1e-9);
    assert!((bar["vol"].as_f64().unwrap() - 2000.0).abs() < 1e-9);
    assert!((bar["amount"].as_f64().unwrap() - 5678.4).abs() < 1e-9);
}

#[test]
fn shared_contract_fixtures_deserialize_both_legacy_v1_and_revised_v2_optional_rows() {
    let fixture_dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/readonly_contract");
    for name in ["legacy_v1_display.json", "revised_v2_display_minimal.json"] {
        let path = fixture_dir.join(name);
        let payload: Value =
            ArtifactStore::read_validated_path(&path, SELECTION_ARTIFACT_SCHEMA_VERSION).unwrap();
        let rows: Vec<DisplayRow> = serde_json::from_value(payload["rows"].clone()).unwrap();
        assert_eq!(rows.len(), 1, "fixture={name}");
        assert_eq!(rows[0].code, "600335.SH");
        if name == "revised_v2_display_minimal.json" {
            assert_eq!(payload["schema_version"], 2);
            assert_eq!(payload["run_id"], "20261204T093512104Z-a1b2c3d4");
            assert!(rows[0].today_bar.is_some());
            assert!(rows[0].raw_model_score.is_none());
            assert!(rows[0].entry_assessment.is_none());
        } else {
            assert_eq!(payload["schema_version"], 1);
            assert!(rows[0].today_bar.is_none());
        }
    }
}

#[test]
fn partial_hit_fallback_preserves_history_factors_and_slims_select_artifacts_under_50kb() {
    use stock_select::cache::{prepared_cache_start_date, write_prepared_cache};
    use stock_select::model::PreparedRow;

    let temp = tempfile::tempdir().unwrap();
    let runtime = temp.path().join("runtime");
    let pick_date = NaiveDate::from_ymd_opt(2026, 5, 25).unwrap();

    // Prepared cache contains 25 days for 000001.SZ only (close_to_ma25_pct = (125 - 100) / 100 * 100 = 25.0).
    // 000002.SZ is absent from prepared cache AND omits close/turnover_n, forcing
    // factor_rows_from_prepared_context() to return None and trigger CandidatePayloadFactorProvider fallback.
    let prepared_rows = (1..=25)
        .map(|day| {
            let trade_date = NaiveDate::from_ymd_opt(2026, 5, day).unwrap();
            let close = 100.0 + day as f64;
            PreparedRow {
                ts_code: "000001.SZ".to_string(),
                trade_date,
                open: close - 0.5,
                high: close + 1.0,
                low: close - 1.0,
                close,
                volume: 1000.0,
                turnover_n: 12.0,
                turnover_rate: Some(1.5),
                k: 50.0,
                d: 40.0,
                j: 60.0,
                zxdq: Some(close - 1.0),
                zxdkx: Some(close - 2.0),
                dif: 0.3,
                dea: 0.2,
                macd_hist: 0.1,
                ma25: Some(100.0),
                ma60: None,
                ma144: None,
                chg_d: None,
                weekly_ma_bull: true,
                max_vol_not_bearish: false,
                v_shrink: true,
                safe_mode: false,
                lt_filter: true,
                db_factors: BTreeMap::new(),
            }
        })
        .collect::<Vec<_>>();
    write_prepared_cache(
        &runtime,
        Method::B2,
        pick_date,
        prepared_cache_start_date(pick_date),
        pick_date,
        &prepared_rows,
    )
    .unwrap();

    let model_dir = temp.path().join("model_ma25");
    std::fs::create_dir_all(&model_dir).unwrap();
    let weights_path = model_dir.join("weights.json");
    let metadata_path = model_dir.join("model_metadata.json");
    std::fs::write(
        &weights_path,
        serde_json::to_vec_pretty(&json!({
            "schema_version": 1,
            "intercept": 0.0,
            "feature_names": ["close_to_ma25_pct"],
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
            "numeric_columns": ["close_to_ma25_pct"],
            "categorical_columns": [],
            "feature_names": ["close_to_ma25_pct"],
            "categorical_encoding": "one_hot",
            "categorical_levels": {},
            "one_hot_levels": {}
        }))
        .unwrap(),
    )
    .unwrap();

    let candidates_path = runtime.join("candidates/2026-05-25.b2.json");
    write_candidates_file(
        &candidates_path,
        Method::B2,
        pick_date,
        json!([
            {"code": "000001.SZ", "name": "部分命中股"},
            {"code": "000002.SZ", "name": "缺行回退股", "factors": {"close_to_ma25_pct": 10.0}}
        ]),
        None,
    );

    // Plant a local cyq_perf cache so b2 post-rerank enricher stays 100% offline.
    std::fs::create_dir_all(runtime.join("cyq_perf")).unwrap();
    std::fs::write(
        runtime.join("cyq_perf/2026-05-25.json"),
        serde_json::to_vec_pretty(&json!({
            "trade_date": "2026-05-25",
            "fetched_complete": true,
            "rows": {}
        }))
        .unwrap(),
    )
    .unwrap();

    // Plant a legacy select/factors.json to verify rerun cleans up stale duplicate factors file.
    let paths = SelectionRunPaths::new(&runtime, Method::B2, "2026-05-25");
    std::fs::create_dir_all(&paths.run_dir).unwrap();
    std::fs::write(paths.run_dir.join("factors.json"), b"{\"stale\": true}").unwrap();

    let result = run_selection(SelectionRunRequest {
        method: Method::B2,
        pick_date,
        runtime_root: runtime.clone(),
        duckdb_path: String::new(),
        intraday: false,
        candidates_path,
        model_path: Some(weights_path),
        model_feature_metadata_path: Some(metadata_path),
        environment: Some(manual_env(pick_date)),
        record: false,
        record_window_trading_days: None,
        record_limit: None,
    })
    .unwrap();

    let store = ArtifactStore::new(&runtime);
    let verified = store.verify_consistent_batch(&paths).unwrap();
    assert_eq!(verified.run_id, result.run_id);
    assert_eq!(SELECTION_ARTIFACT_SCHEMA_VERSION, 2);
    let run_json: Value = store
        .read_validated(&paths.run_path(), SELECTION_ARTIFACT_SCHEMA_VERSION)
        .unwrap();
    assert_eq!(run_json["schema_version"], 2);
    assert!(run_json["artifacts"].get("select_factors").is_none());
    assert!(
        !paths.run_dir.join("factors.json").exists(),
        "select/factors.json duplicate must not be written (and stale file must be cleaned)"
    );

    // Partial-hit fallback parity: 000001.SZ still computed close_to_ma25_pct=25.0 from prepared history,
    // outranking 000002.SZ (10.0) with exact raw scores.
    let run_factors: Value =
        serde_json::from_slice(&std::fs::read(runtime.join(&verified.factors_source)).unwrap())
            .unwrap();
    assert_eq!(run_factors["rows"][0]["code"], "000001.SZ");
    assert_eq!(run_factors["rows"][0]["factors"]["close_to_ma25_pct"], 25.0);
    assert_eq!(
        run_factors["rows"][0]["diagnostics"]["history_source"],
        "prepared_cache"
    );
    assert_eq!(run_factors["rows"][1]["code"], "000002.SZ");
    assert_eq!(run_factors["rows"][1]["factors"]["close_to_ma25_pct"], 10.0);

    let ranked: Value = store
        .read_validated(&paths.ranked_path(), SELECTION_ARTIFACT_SCHEMA_VERSION)
        .unwrap();
    assert_eq!(ranked["rows"][0]["code"], "000001.SZ");
    assert_eq!(ranked["rows"][0]["model_rank"], 1);
    assert_eq!(ranked["rows"][0]["raw_model_score"], 25.0);
    assert_eq!(ranked["rows"][1]["code"], "000002.SZ");
    assert_eq!(ranked["rows"][1]["model_rank"], 2);
    assert_eq!(ranked["rows"][1]["raw_model_score"], 10.0);

    // Persisted select/candidates.json must strip heavy raw_payload.history and history_source.
    let persisted_candidates: Value = store
        .read_validated(&paths.candidates_path(), SELECTION_ARTIFACT_SCHEMA_VERSION)
        .unwrap();
    for row in persisted_candidates["rows"].as_array().unwrap() {
        let raw_payload = row["raw_payload"].as_object().unwrap();
        assert!(
            !raw_payload.contains_key("history"),
            "persisted select/candidates.json must not serialize history array"
        );
        assert!(
            !raw_payload.contains_key("history_source"),
            "persisted select/candidates.json must not serialize history_source"
        );
    }

    // Total directory size of select/<key>.<method>/ must stay well under 50 KB.
    let total_bytes: u64 = std::fs::read_dir(&paths.run_dir)
        .unwrap()
        .map(|entry| entry.unwrap().metadata().unwrap().len())
        .sum();
    assert!(
        total_bytes < 50 * 1024,
        "select run dir exceeded 50 KB budget: {total_bytes} bytes"
    );
}
