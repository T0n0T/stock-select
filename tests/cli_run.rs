use assert_cmd::Command;
use chrono::{Duration, NaiveDate};
use predicates::prelude::*;
use serde_json::{Value, json};
use stock_select::cache::{
    prepared_cache_start_date, write_prepared_cache, write_prepared_cache_for_mode,
};
use stock_select::model::{Method, PreparedRow};

const B2_MODEL_FIXTURE_DIR: &str = "tests/fixtures/b2_model";

fn copy_fixture_model_artifacts(root: &std::path::Path, method: &str) {
    let model_dir = root.join("models").join(method);
    std::fs::create_dir_all(&model_dir).unwrap();
    std::fs::copy(
        std::path::Path::new(B2_MODEL_FIXTURE_DIR).join("model.txt"),
        model_dir.join("model.txt"),
    )
    .unwrap();
    std::fs::copy(
        std::path::Path::new(B2_MODEL_FIXTURE_DIR).join("model_metadata.json"),
        model_dir.join("model_metadata.json"),
    )
    .unwrap();
}

fn copy_fixture_b2_model_artifacts(root: &std::path::Path) {
    copy_fixture_model_artifacts(root, "b2");
}

fn write_default_b2_model(root: &std::path::Path) {
    copy_fixture_b2_model_artifacts(root);
}

fn write_candidates(root: &std::path::Path) -> std::path::PathBuf {
    write_candidates_for_date(root, "2026-05-25")
}

fn write_candidates_for_date(root: &std::path::Path, pick_date: &str) -> std::path::PathBuf {
    let path = root.join("candidates.json");
    std::fs::write(
        &path,
        serde_json::to_vec_pretty(&json!({
            "method": "b2",
            "pick_date": pick_date,
            "candidates": [
                {"code": "000001.SZ", "name": "测试一", "close": 10.0, "turnover_n": 1000.0, "signal": "B2", "model_score": 0.40},
                {"code": "000002.SZ", "name": "测试二", "close": 11.0, "turnover_n": 1100.0, "signal": "B2", "model_score": 0.90}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    path
}

fn write_lightgbm_model_artifacts(root: &std::path::Path) {
    copy_fixture_b2_model_artifacts(root);
    copy_fixture_model_artifacts(root, "b2_intraday");
    std::fs::write(
        root.join("models/b2/model_state.json"),
        serde_json::to_vec_pretty(&json!({
            "eod": {"status": "ready", "model_dir": "models/b2"},
            "intraday": {"status": "ready", "model_dir": "models/b2_intraday"}
        }))
        .unwrap(),
    )
    .unwrap();
}

fn write_close_to_ma25_model(root: &std::path::Path) {
    write_lightgbm_model_artifacts(root);
}

fn write_fake_chart_renderer(temp: &std::path::Path) -> std::path::PathBuf {
    let renderer = temp.join("fake-renderer.sh");
    std::fs::write(
        &renderer,
        r#"#!/usr/bin/env bash
set -euo pipefail
input=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --input) input="$2"; shift 2 ;;
    *) shift ;;
  esac
done
python3 - "$input" <<'PY'
import json, pathlib, sys
payload = json.loads(pathlib.Path(sys.argv[1]).read_text())
for chart in payload["charts"]:
    out = pathlib.Path(chart["out_path"])
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(chart["code"], encoding="utf-8")
PY
"#,
    )
    .unwrap();
    let mut perms = std::fs::metadata(&renderer).unwrap().permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        perms.set_mode(0o755);
    }
    std::fs::set_permissions(&renderer, perms).unwrap();
    renderer
}

fn write_prepared_cache_fixture(root: &std::path::Path, pick_date: NaiveDate) {
    let rows = (1..=25)
        .map(|day| {
            let trade_date = NaiveDate::from_ymd_opt(2026, 5, day).unwrap();
            let close = 100.0 + day as f64;
            prepared_row_fixture("000001.SZ", trade_date, close, Some(100.0))
        })
        .collect::<Vec<_>>();
    write_prepared_cache(
        root,
        Method::B2,
        pick_date,
        prepared_cache_start_date(pick_date),
        pick_date,
        &rows,
    )
    .unwrap();
}

fn write_prepared_cache_metadata(root: &std::path::Path, pick_date: NaiveDate) {
    assert!(
        root.join(format!(
            "prepared/{}.meta.json",
            pick_date.format("%Y-%m-%d")
        ))
        .exists()
    );
}

fn write_prepared_cache_metadata_with_db_data_gaps(root: &std::path::Path, pick_date: NaiveDate) {
    write_prepared_cache_metadata(root, pick_date);
    let path = root.join(format!(
        "prepared/{}.meta.json",
        pick_date.format("%Y-%m-%d")
    ));
    let mut metadata: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    metadata["db_data_gaps"] = json!({
        "calc_daily_industry_moneyflow": {
            "reason": "missing_rows",
            "expected_rows": 1,
            "actual_rows": 0
        }
    });
    std::fs::write(&path, serde_json::to_vec_pretty(&metadata).unwrap()).unwrap();
}

fn write_intraday_prepared_cache_fixture(root: &std::path::Path, pick_date: NaiveDate) {
    let rows = (1..=25)
        .map(|day| {
            let trade_date = NaiveDate::from_ymd_opt(2026, 5, day).unwrap();
            let close = 200.0 + day as f64;
            prepared_row_fixture("000001.SZ", trade_date, close, Some(200.0))
        })
        .collect::<Vec<_>>();
    write_prepared_cache_for_mode(
        root,
        Method::B2,
        pick_date,
        prepared_cache_start_date(pick_date),
        pick_date,
        true,
        &rows,
    )
    .unwrap();
}

fn write_intraday_prepared_cache_metadata(root: &std::path::Path, pick_date: NaiveDate) {
    assert!(
        root.join(format!(
            "prepared/{}.intraday.meta.json",
            pick_date.format("%Y-%m-%d")
        ))
        .exists()
    );
}

fn write_selecting_prepared_cache(root: &std::path::Path, pick_date: NaiveDate) {
    let rows = selecting_rows(pick_date, 10.0)
        .into_iter()
        .map(|(trade_date, close, volume, j)| {
            selecting_prepared_row("000001.SZ", trade_date, close, volume, j)
        })
        .collect::<Vec<_>>();
    write_prepared_cache(
        root,
        Method::B2,
        pick_date,
        prepared_cache_start_date(pick_date),
        pick_date,
        &rows,
    )
    .unwrap();
}

fn write_two_code_selecting_prepared_cache(root: &std::path::Path, pick_date: NaiveDate) {
    let rows = [("000001.SZ", 10.0), ("000002.SZ", 20.0)]
        .into_iter()
        .flat_map(|(code, base_close)| {
            selecting_rows(pick_date, base_close).into_iter().map(
                move |(trade_date, close, volume, j)| {
                    selecting_prepared_row(code, trade_date, close, volume, j)
                },
            )
        })
        .collect::<Vec<_>>();
    write_prepared_cache(
        root,
        Method::B2,
        pick_date,
        prepared_cache_start_date(pick_date),
        pick_date,
        &rows,
    )
    .unwrap();
}

fn selecting_rows(pick_date: NaiveDate, base_close: f64) -> Vec<(NaiveDate, f64, f64, f64)> {
    let len = 90;
    let first_date = pick_date - Duration::days((len - 1) as i64);
    let mut rows = (0..len)
        .map(|offset| {
            (
                first_date + Duration::days(offset as i64),
                base_close + offset as f64 * 0.03,
                1000.0,
                25.0,
            )
        })
        .collect::<Vec<_>>();
    let prev2 = len - 3;
    let prev = len - 2;
    let latest = len - 1;
    rows[prev2].1 = rows[prev].1 - 0.05;
    rows[prev2].3 = 28.0;
    rows[prev].1 = rows[prev2].1 + 0.10;
    rows[prev].3 = 32.0;
    rows[latest].1 = rows[prev].1 * 1.04;
    rows[latest].2 = rows[prev].2 + 500.0;
    rows[latest].3 = 45.0;
    rows
}

fn selecting_prepared_row(
    code: &str,
    trade_date: NaiveDate,
    close: f64,
    volume: f64,
    j: f64,
) -> PreparedRow {
    PreparedRow {
        ts_code: code.to_string(),
        trade_date,
        open: close - 0.2,
        high: close + 0.1,
        low: close - 0.3,
        close,
        volume,
        turnover_n: volume * close,
        turnover_rate: Some(volume / 1000.0),
        k: 50.0,
        d: 40.0,
        j,
        zxdq: Some(close),
        zxdkx: Some(close - 0.5),
        dif: 0.3,
        dea: 0.2,
        macd_hist: 0.1,
        ma25: Some(close),
        ma60: Some(close - 1.0),
        ma144: None,
        chg_d: None,
        weekly_ma_bull: false,
        max_vol_not_bearish: true,
        v_shrink: false,
        safe_mode: true,
        lt_filter: true,
        db_factors: std::collections::BTreeMap::new(),
    }
}

fn prepared_row_fixture(
    code: &str,
    trade_date: NaiveDate,
    close: f64,
    ma25: Option<f64>,
) -> PreparedRow {
    PreparedRow {
        ts_code: code.to_string(),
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
        ma25,
        ma60: None,
        ma144: None,
        chg_d: None,
        weekly_ma_bull: true,
        max_vol_not_bearish: false,
        v_shrink: true,
        safe_mode: false,
        lt_filter: true,
        db_factors: std::collections::BTreeMap::new(),
    }
}

#[test]
fn b2_run_writes_model_first_selection_artifacts() {
    let temp = tempfile::tempdir().unwrap();
    let candidates_path = write_candidates(temp.path());
    write_lightgbm_model_artifacts(temp.path());

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path()).env_remove("DUCKDB_PATH");
    cmd.args([
        "run",
        "--runtime-root",
        temp.path().to_str().unwrap(),
        "--pick-date",
        "2026-05-25",
        "--method",
        "b2",
        "--candidates-path",
        candidates_path.to_str().unwrap(),
        "--environment-state",
        "strong",
    ])
    .assert()
    .success()
    .stdout(predicate::str::contains(
        "selection run complete: select/2026-05-25.b2",
    ))
    .stderr(
        predicate::str::contains("[run] start method=b2 pick_date=2026-05-25")
            .and(predicate::str::contains("[run] candidates explicit"))
            .and(predicate::str::contains(
                "[selection] loaded candidates rows=2",
            ))
            .and(predicate::str::contains(
                "[selection] computed factors rows=2",
            ))
            .and(predicate::str::contains("[selection] wrote artifacts")),
    );

    let run_dir = temp.path().join("select/2026-05-25.b2");
    assert!(run_dir.join("run.json").exists());
    assert!(run_dir.join("candidates.json").exists());
    assert!(run_dir.join("factors.json").exists());
    assert!(run_dir.join("ranked.json").exists());
    assert!(run_dir.join("display.json").exists());

    let ranked: Value =
        serde_json::from_slice(&std::fs::read(run_dir.join("ranked.json")).unwrap()).unwrap();
    assert_eq!(ranked["method"], "b2");
    assert_eq!(ranked["artifact_key"], "2026-05-25");
    assert_eq!(ranked["rows"][0]["code"], "000001.SZ");
    assert_eq!(ranked["rows"][0]["model_rank"], 1);

    let factors: Value =
        serde_json::from_slice(&std::fs::read(run_dir.join("factors.json")).unwrap()).unwrap();
    assert_eq!(factors["rows"][0]["factors"]["close"], 10.0);
    assert_eq!(factors["rows"][0]["factors"]["turnover_n"], 1000.0);
    assert!(factors["rows"][0]["factors"].get("model_score").is_none());
    assert_eq!(
        factors["rows"][0]["diagnostics"]["factor_source"],
        "candidate_payload"
    );
}

#[test]
fn scm_run_uses_method_model_dir_and_factor_profile() {
    let temp = tempfile::tempdir().unwrap();
    let candidates_path = temp.path().join("candidates.json");
    std::fs::write(
        &candidates_path,
        serde_json::to_vec_pretty(&json!({
            "method": "scm",
            "pick_date": "2026-05-25",
            "candidates": [
                {
                    "code": "000001.SZ",
                    "name": "测试一",
                    "close": 10.0,
                    "turnover_n": 1000.0,
                    "signal": "SCM",
                    "history": [
                        {"open": 9.0, "high": 10.5, "low": 8.8, "close": 10.0, "volume": 100.0, "turnover_n": 10.0, "turnover_rate": 1.0, "ma25": 8.0, "zxdkx": 7.0, "macd_hist": 0.5, "dif": 1.0, "dea": 0.5}
                    ]
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    copy_fixture_model_artifacts(temp.path(), "scm");
    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path()).env_remove("DUCKDB_PATH");
    cmd.args([
        "run",
        "--runtime-root",
        temp.path().to_str().unwrap(),
        "--pick-date",
        "2026-05-25",
        "--method",
        "scm",
        "--environment-state",
        "strong",
        "--candidates-path",
        candidates_path.to_str().unwrap(),
    ])
    .assert()
    .success()
    .stdout(predicate::str::contains(
        "selection run complete: select/2026-05-25.scm",
    ));

    let run_dir = temp.path().join("select/2026-05-25.scm");
    let run: Value =
        serde_json::from_slice(&std::fs::read(run_dir.join("run.json")).unwrap()).unwrap();
    assert_eq!(
        run["model_path"].as_str(),
        Some(temp.path().join("models/scm/model.txt").to_str().unwrap())
    );

    let factors: Value =
        serde_json::from_slice(&std::fs::read(run_dir.join("factors.json")).unwrap()).unwrap();
    assert_eq!(factors["method"], "scm");
    assert_eq!(factors["rows"][0]["diagnostics"]["factor_profile"], "scm");
}

#[test]
fn scm_run_binds_entry_gate_to_raw_model_output_and_keeps_it_in_display_artifacts() {
    use sha2::{Digest, Sha256};
    let temp = tempfile::tempdir().unwrap();
    copy_fixture_model_artifacts(temp.path(), "scm");
    let model_dir = temp.path().join("models/scm");
    let metadata_path = model_dir.join("model_metadata.json");
    let mut metadata: Value =
        serde_json::from_slice(&std::fs::read(&metadata_path).unwrap()).unwrap();
    let hash = format!(
        "{:x}",
        Sha256::digest(std::fs::read(model_dir.join("model.txt")).unwrap())
    );
    metadata["score_entry_policy"] = json!({
        "schema_version":1,"method":"scm","model_sha256":hash,
        "calibration_end_date":"2026-05-22","status":"research",
        "gate":{"open_min_score":-999.0,"discard_below_score":-1000.0,"top_n":3}
    });
    std::fs::write(&metadata_path, serde_json::to_vec(&metadata).unwrap()).unwrap();
    let candidates = temp.path().join("candidates.json");
    std::fs::write(
        &candidates,
        serde_json::to_vec(&json!({
            "method":"scm","pick_date":"2026-05-25","candidates":[
                {"code":"000001.SZ","name":"测试一","close":10.0,"turnover_n":1000.0,"signal":"SCM",
                 "factors":{"close_to_zxdkx_pct":1.0}}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let run = || {
        Command::cargo_bin("stock-select-rs")
            .unwrap()
            .current_dir(temp.path())
            .env_remove("DUCKDB_PATH")
            .args([
                "run",
                "--runtime-root",
                temp.path().to_str().unwrap(),
                "--pick-date",
                "2026-05-25",
                "--method",
                "scm",
                "--environment-state",
                "strong",
                "--candidates-path",
                candidates.to_str().unwrap(),
            ])
            .assert()
            .success();
    };
    run();
    let dir = temp.path().join("select/2026-05-25.scm");
    let display: Value =
        serde_json::from_slice(&std::fs::read(dir.join("display.json")).unwrap()).unwrap();
    let ranked: Value =
        serde_json::from_slice(&std::fs::read(dir.join("ranked.json")).unwrap()).unwrap();
    assert_eq!(ranked["rows"][0]["model_score"], 1.0);
    assert!(ranked["rows"][0]["raw_model_score"].as_f64().is_some());
    assert_ne!(
        ranked["rows"][0]["raw_model_score"],
        ranked["rows"][0]["model_score"]
    );
    assert_eq!(display["rows"][0]["entry_assessment"]["action"], "open");
    assert_eq!(display["rows"][0]["entry_assessment"]["research"], true);
    assert_eq!(
        display["rows"][0]["raw_model_score"],
        ranked["rows"][0]["raw_model_score"]
    );

    metadata["score_entry_policy"]["model_sha256"] = json!("0".repeat(64));
    std::fs::write(&metadata_path, serde_json::to_vec(&metadata).unwrap()).unwrap();
    run();
    let display: Value =
        serde_json::from_slice(&std::fs::read(dir.join("display.json")).unwrap()).unwrap();
    assert_eq!(display["rows"][0]["entry_assessment"]["action"], "observe");
    assert_eq!(
        display["rows"][0]["entry_assessment"]["reason"],
        "模型与门槛不匹配"
    );
}

#[test]
fn b2_run_auto_screens_candidates_when_candidates_path_is_omitted() {
    let temp = tempfile::tempdir().unwrap();
    let pick_date = NaiveDate::from_ymd_opt(2026, 5, 25).unwrap();
    write_lightgbm_model_artifacts(temp.path());
    write_selecting_prepared_cache(temp.path(), pick_date);
    let renderer = write_fake_chart_renderer(temp.path());

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path()).env_remove("DUCKDB_PATH");
    cmd.env("STOCK_SELECT_CHART_RENDERER", &renderer)
        .args([
            "run",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "b2",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "selection run complete: select/2026-05-25.b2",
        ));

    let generated_candidates = temp.path().join("candidates/2026-05-25.b2.json");
    assert!(generated_candidates.exists());
    let candidates: Value =
        serde_json::from_slice(&std::fs::read(generated_candidates).unwrap()).unwrap();
    assert_eq!(candidates["candidates"][0]["code"], "000001.SZ");

    let run_dir = temp.path().join("select/2026-05-25.b2");
    let run: Value =
        serde_json::from_slice(&std::fs::read(run_dir.join("run.json")).unwrap()).unwrap();
    assert_eq!(run["candidate_source"], "candidates/2026-05-25.b2.json");
    assert!(run_dir.join("display.json").exists());
    assert!(!temp.path().join("charts/2026-05-25.b2").exists());
    assert!(!run_dir.join("charts.json").exists());
    assert!(run_dir.join("llm_tasks.json").exists());
    let tasks: Value =
        serde_json::from_slice(&std::fs::read(run_dir.join("llm_tasks.json")).unwrap()).unwrap();
    assert_eq!(tasks["rows"].as_array().unwrap().len(), 0);
}

#[test]
fn b2_run_recompute_forces_auto_screen_to_reload_data_source() {
    let temp = tempfile::tempdir().unwrap();
    let pick_date = NaiveDate::from_ymd_opt(2026, 5, 25).unwrap();
    write_lightgbm_model_artifacts(temp.path());
    write_selecting_prepared_cache(temp.path(), pick_date);

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path())
        .env_remove("DUCKDB_PATH")
        .args([
            "run",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "b2",
            "--recompute",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "DUCKDB_PATH is required; set it in .env or pass --duckdb-path.",
        ));
}

#[test]
fn b2_run_accepts_old_review_control_flags_as_model_first_metadata() {
    let temp = tempfile::tempdir().unwrap();
    let candidates_path = write_candidates(temp.path());
    let override_dir = temp.path().join("override-model");
    write_lightgbm_model_artifacts(&override_dir);
    let model_path = override_dir.join("models/b2/model.txt");
    let metadata_path = override_dir.join("models/b2/model_metadata.json");

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path()).env_remove("DUCKDB_PATH");
    cmd.args([
        "run",
        "--runtime-root",
        temp.path().to_str().unwrap(),
        "--pick-date",
        "2026-05-25",
        "--method",
        "b2",
        "--candidates-path",
        candidates_path.to_str().unwrap(),
        "--environment-state",
        "strong",
        "--environment-reason",
        "manual strong",
        "--model-path",
        model_path.to_str().unwrap(),
        "--model-feature-metadata-path",
        metadata_path.to_str().unwrap(),
        "--record",
        "--record-window-trading-days",
        "7",
    ])
    .assert()
    .success();

    let run: Value = serde_json::from_slice(
        &std::fs::read(temp.path().join("select/2026-05-25.b2/run.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(run["model_path"], model_path.to_string_lossy().as_ref());
    assert_eq!(
        run["metadata_path"],
        metadata_path.to_string_lossy().as_ref()
    );
    assert_eq!(run["environment"]["state"], "strong");
    assert_eq!(run["environment"]["reason"], "manual strong");
    assert_eq!(run["record"]["enabled"], true);
    assert_eq!(run["record"]["window_trading_days"], 7);
}

#[test]
fn b2_eod_run_writes_record_csv_when_method_is_enabled_by_env() {
    let temp = tempfile::tempdir().unwrap();
    let candidates_path = write_candidates(temp.path());
    write_lightgbm_model_artifacts(temp.path());

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path())
        .env("STOCK_SELECT_RECORD_METHODS", "b2")
        .env_remove("STOCK_SELECT_RECORD_WINDOW_TRADING_DAYS")
        .args([
            "run",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "b2",
            "--candidates-path",
            candidates_path.to_str().unwrap(),
            "--environment-state",
            "strong",
        ])
        .assert()
        .success();

    let record = std::fs::read_to_string(temp.path().join("record.csv")).unwrap();
    assert!(record.starts_with("code,name,method,selected_date,model_rank,model_score\n"));
    assert!(record.contains("000001.SZ,测试一,b2,2026-05-25,1,"));
    assert!(record.contains("000002.SZ,测试二,b2,2026-05-25,2,"));
}

#[test]
fn b2_eod_run_record_limit_env_controls_rows_written() {
    let temp = tempfile::tempdir().unwrap();
    let candidates_path = write_candidates(temp.path());
    write_lightgbm_model_artifacts(temp.path());

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path())
        .env("STOCK_SELECT_RECORD_METHODS", "b2")
        .env("STOCK_SELECT_RECORD_LIMIT", "1")
        .env_remove("STOCK_SELECT_RECORD_WINDOW_TRADING_DAYS")
        .args([
            "run",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "b2",
            "--candidates-path",
            candidates_path.to_str().unwrap(),
            "--environment-state",
            "strong",
        ])
        .assert()
        .success();

    let record = std::fs::read_to_string(temp.path().join("record.csv")).unwrap();
    assert!(record.contains("000001.SZ,测试一,b2,2026-05-25,1,"));
    assert!(!record.contains("000002.SZ,测试二,b2,2026-05-25,2,"));
    let run: Value = serde_json::from_slice(
        &std::fs::read(temp.path().join("select/2026-05-25.b2/run.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(run["record"]["enabled"], true);
    assert_eq!(run["record"]["window_trading_days"], 10);
    assert_eq!(run["record"]["limit"], 1);
}

#[test]
fn b2_eod_run_dotenv_record_methods_enable_record_csv() {
    let temp = tempfile::tempdir().unwrap();
    let candidates_path = write_candidates(temp.path());
    write_lightgbm_model_artifacts(temp.path());
    std::fs::write(
        temp.path().join(".env"),
        "STOCK_SELECT_RECORD_METHODS=b2\nSTOCK_SELECT_RECORD_WINDOW_TRADING_DAYS=5\nSTOCK_SELECT_RECORD_LIMIT=1\n",
    )
    .unwrap();

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path())
        .env_remove("STOCK_SELECT_RECORD_METHODS")
        .env_remove("STOCK_SELECT_RECORD_WINDOW_TRADING_DAYS")
        .env_remove("STOCK_SELECT_RECORD_LIMIT")
        .args([
            "run",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "b2",
            "--candidates-path",
            candidates_path.to_str().unwrap(),
            "--environment-state",
            "strong",
        ])
        .assert()
        .success();

    let record = std::fs::read_to_string(temp.path().join("record.csv")).unwrap();
    assert!(record.contains("000001.SZ,测试一,b2,2026-05-25,1,"));
    assert!(!record.contains("000002.SZ,测试二,b2,2026-05-25,2,"));
    let run: Value = serde_json::from_slice(
        &std::fs::read(temp.path().join("select/2026-05-25.b2/run.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(run["record"]["enabled"], true);
    assert_eq!(run["record"]["window_trading_days"], 5);
    assert_eq!(run["record"]["limit"], 1);
}

#[test]
fn b2_eod_run_does_not_write_record_csv_by_default() {
    let temp = tempfile::tempdir().unwrap();
    let candidates_path = write_candidates(temp.path());
    write_lightgbm_model_artifacts(temp.path());

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path())
        .env_remove("STOCK_SELECT_RECORD_METHODS")
        .args([
            "run",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "b2",
            "--candidates-path",
            candidates_path.to_str().unwrap(),
            "--environment-state",
            "strong",
        ])
        .assert()
        .success();

    assert!(!temp.path().join("record.csv").exists());
}

#[test]
fn b2_eod_run_record_flag_writes_record_csv_without_method_env() {
    let temp = tempfile::tempdir().unwrap();
    let candidates_path = write_candidates(temp.path());
    write_lightgbm_model_artifacts(temp.path());

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path())
        .env_remove("STOCK_SELECT_RECORD_METHODS")
        .args([
            "run",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "b2",
            "--candidates-path",
            candidates_path.to_str().unwrap(),
            "--environment-state",
            "strong",
            "--record",
        ])
        .assert()
        .success();

    let record = std::fs::read_to_string(temp.path().join("record.csv")).unwrap();
    assert!(record.contains("000001.SZ,测试一,b2,2026-05-25,1,"));
}

#[test]
fn b2_eod_run_empty_record_methods_env_overrides_dotenv_record_methods() {
    let temp = tempfile::tempdir().unwrap();
    let candidates_path = write_candidates(temp.path());
    write_lightgbm_model_artifacts(temp.path());
    std::fs::write(temp.path().join(".env"), "STOCK_SELECT_RECORD_METHODS=b2\n").unwrap();

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path())
        .env("STOCK_SELECT_RECORD_METHODS", "")
        .args([
            "run",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "b2",
            "--candidates-path",
            candidates_path.to_str().unwrap(),
            "--environment-state",
            "strong",
        ])
        .assert()
        .success();

    assert!(!temp.path().join("record.csv").exists());
}

#[test]
fn scm_run_fetches_only_the_cyq_source_declared_by_model_metadata() {
    for feature in [
        "close_to_ma25_pct",
        "cyq_winner_rate",
        "cyq_chips_support_10pct",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let candidates_path = write_candidates(temp.path());
        let mut candidates: Value =
            serde_json::from_slice(&std::fs::read(&candidates_path).unwrap()).unwrap();
        candidates["method"] = json!("scm");
        candidates["candidates"].as_array_mut().unwrap().truncate(1);
        std::fs::write(&candidates_path, candidates.to_string()).unwrap();
        copy_fixture_model_artifacts(temp.path(), "scm");
        for file in ["model.txt", "model_metadata.json"] {
            let path = temp.path().join("models/scm").join(file);
            let content = std::fs::read_to_string(&path)
                .unwrap()
                .replace("close_to_ma25_pct", feature);
            std::fs::write(path, content).unwrap();
        }
        std::fs::create_dir_all(temp.path().join("cyq_perf")).unwrap();
        std::fs::write(
            temp.path().join("cyq_perf/2026-05-25.json"),
            json!({
                "trade_date": "2026-05-25", "fetched_complete": true, "rows": {}
            })
            .to_string(),
        )
        .unwrap();
        let chips_dir = temp.path().join("cyq_chips/2026-05-25");
        std::fs::create_dir_all(&chips_dir).unwrap();
        std::fs::write(chips_dir.join("000001.SZ.json"), json!({
            "version": 1, "trade_date": "2026-05-25", "ts_code": "000001.SZ",
            "rows": [{"price": 9.0, "percent": 30.0}, {"price": 10.0, "percent": 50.0}, {"price": 11.0, "percent": 20.0}]
        }).to_string()).unwrap();
        Command::cargo_bin("stock-select-rs")
            .unwrap()
            .current_dir(temp.path())
            .env_remove("DUCKDB_PATH")
            .env_remove("TUSHARE_TOKEN")
            .args([
                "run",
                "--runtime-root",
                temp.path().to_str().unwrap(),
                "--pick-date",
                "2026-05-25",
                "--method",
                "scm",
                "--candidates-path",
                candidates_path.to_str().unwrap(),
                "--environment-state",
                "neutral",
            ])
            .assert()
            .success();
        let factors: Value = serde_json::from_slice(
            &std::fs::read(temp.path().join("select/2026-05-25.scm/factors.json")).unwrap(),
        )
        .unwrap();
        let diagnostic = &factors["rows"][0]["diagnostics"];
        assert_eq!(
            diagnostic.get("cyq_perf").is_some(),
            feature == "cyq_winner_rate",
            "{feature}"
        );
        assert_eq!(
            diagnostic.get("cyq_chips").is_some(),
            feature == "cyq_chips_support_10pct",
            "{feature}"
        );
        if feature == "cyq_chips_support_10pct" {
            assert_eq!(factors["rows"][0]["factors"][feature], 30.0);
        }
    }
}

#[test]
fn intraday_run_skips_chips_even_when_metadata_requests_them() {
    let temp = tempfile::tempdir().unwrap();
    let candidates_path = write_candidates(temp.path());
    write_lightgbm_model_artifacts(temp.path());
    for file in ["model.txt", "model_metadata.json"] {
        let path = temp.path().join("models/b2_intraday").join(file);
        let content = std::fs::read_to_string(&path)
            .unwrap()
            .replace("close_to_ma25_pct", "cyq_chips_support_10pct");
        std::fs::write(path, content).unwrap();
    }
    Command::cargo_bin("stock-select-rs")
        .unwrap()
        .current_dir(temp.path())
        .env_remove("DUCKDB_PATH")
        .env_remove("TUSHARE_TOKEN")
        .args([
            "run",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "b2",
            "--intraday",
            "--candidates-path",
            candidates_path.to_str().unwrap(),
            "--environment-state",
            "neutral",
        ])
        .assert()
        .success();
    let factors: Value = serde_json::from_slice(
        &std::fs::read(
            temp.path()
                .join("select/2026-05-25.intraday.b2/factors.json"),
        )
        .unwrap(),
    )
    .unwrap();
    for row in factors["rows"].as_array().unwrap() {
        assert!(row["diagnostics"].get("cyq_chips").is_none());
        assert!(row["factors"].get("cyq_chips_support_10pct").is_none());
    }
    assert!(!temp.path().join("cyq_chips").exists());
}

#[test]
fn b2_run_enriches_factor_artifact_from_cached_cyq_data() {
    let temp = tempfile::tempdir().unwrap();
    let candidates_path = write_candidates(temp.path());
    write_lightgbm_model_artifacts(temp.path());
    std::fs::create_dir_all(temp.path().join("cyq_perf")).unwrap();
    std::fs::write(
        temp.path().join("cyq_perf/2026-05-25.json"),
        serde_json::json!({
            "trade_date": "2026-05-25",
            "fetched_complete": true,
            "rows": {
                "000001.SZ": {
                    "ts_code": "000001.SZ",
                    "cost_5pct": 8.0,
                    "cost_15pct": 9.0,
                    "cost_50pct": 9.5,
                    "cost_85pct": 11.0,
                    "cost_95pct": 12.0,
                    "weight_avg": 10.2,
                    "winner_rate": 53.2
                }
            }
        })
        .to_string(),
    )
    .unwrap();

    Command::cargo_bin("stock-select-rs")
        .unwrap()
        .current_dir(temp.path())
        .env_remove("DUCKDB_PATH")
        .env_remove("TUSHARE_TOKEN")
        .args([
            "run",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "b2",
            "--candidates-path",
            candidates_path.to_str().unwrap(),
            "--environment-state",
            "neutral",
        ])
        .assert()
        .success();

    let factors: serde_json::Value = serde_json::from_slice(
        &std::fs::read(temp.path().join("select/2026-05-25.b2/factors.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(factors["rows"][0]["code"], "000001.SZ");
    assert_eq!(factors["rows"][0]["factors"]["cyq_winner_rate"], 53.2);
    assert_eq!(
        factors["rows"][0]["diagnostics"]["cyq_perf"]["status"],
        "available"
    );
}

#[test]
fn b2_run_warns_but_continues_when_cyq_token_is_missing() {
    let temp = tempfile::tempdir().unwrap();
    let candidates_path = write_candidates(temp.path());
    write_lightgbm_model_artifacts(temp.path());

    Command::cargo_bin("stock-select-rs")
        .unwrap()
        .current_dir(temp.path())
        .env_remove("DUCKDB_PATH")
        .env_remove("TUSHARE_TOKEN")
        .args([
            "run",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "b2",
            "--candidates-path",
            candidates_path.to_str().unwrap(),
            "--environment-state",
            "neutral",
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains("TUSHARE_TOKEN is not configured"));

    let factors: serde_json::Value = serde_json::from_slice(
        &std::fs::read(temp.path().join("select/2026-05-25.b2/factors.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        factors["rows"][0]["diagnostics"]["cyq_perf"]["status"],
        "missing_row"
    );
    assert_eq!(
        factors["rows"][0]["diagnostics"]["cyq_perf"]["reason"],
        "TUSHARE_TOKEN is not configured"
    );
}

#[test]
fn b2_run_persists_environment_and_injects_env_factor() {
    let temp = tempfile::tempdir().unwrap();
    let candidates_path = write_candidates(temp.path());
    write_lightgbm_model_artifacts(temp.path());

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path()).env_remove("DUCKDB_PATH");
    cmd.args([
        "run",
        "--runtime-root",
        temp.path().to_str().unwrap(),
        "--pick-date",
        "2026-05-25",
        "--method",
        "b2",
        "--candidates-path",
        candidates_path.to_str().unwrap(),
        "--environment-state",
        "weak",
        "--environment-reason",
        "manual weak market",
    ])
    .assert()
    .success();

    assert!(temp.path().join("environment/history.jsonl").exists());
    assert!(
        temp.path()
            .join("environment/daily/2026-05-25.weak.json")
            .exists()
    );

    let run: Value = serde_json::from_slice(
        &std::fs::read(temp.path().join("select/2026-05-25.b2/run.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(run["environment"]["state"], "weak");
    assert_eq!(run["environment"]["reason"], "manual weak market");
    assert_eq!(run["environment"]["source"], "manual_override");

    let factors: Value = serde_json::from_slice(
        &std::fs::read(temp.path().join("select/2026-05-25.b2/factors.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(factors["rows"][0]["factors"]["env"], "weak");
    assert_eq!(factors["rows"][1]["factors"]["env"], "weak");
}

#[test]
fn b2_eod_run_without_manual_environment_or_duckdb_path_uses_prepared_market_state() {
    let temp = tempfile::tempdir().unwrap();
    let pick_date = NaiveDate::from_ymd_opt(2026, 5, 25).unwrap();
    let candidates_path = write_candidates(temp.path());
    write_lightgbm_model_artifacts(temp.path());
    write_prepared_cache_fixture(temp.path(), pick_date);
    write_prepared_cache_metadata(temp.path(), pick_date);

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path())
        .env_remove("DUCKDB_PATH")
        .args([
            "run",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "b2",
            "--candidates-path",
            candidates_path.to_str().unwrap(),
        ])
        .assert()
        .success();

    let run: Value = serde_json::from_slice(
        &std::fs::read(temp.path().join("select/2026-05-25.b2/run.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(run["environment"]["source"], "prepared_market_state");
    assert_eq!(run["environment"]["state"], "neutral");
    assert!(temp.path().join("environment/history.jsonl").exists());
    assert!(temp.path().join("environment/latest.json").exists());
    assert!(
        temp.path()
            .join("environment/daily/2026-05-25.neutral.json")
            .exists()
    );
}

#[test]
fn b2_eod_run_writes_environment_for_each_pick_date() {
    let temp = tempfile::tempdir().unwrap();
    let first_date = NaiveDate::from_ymd_opt(2026, 5, 25).unwrap();
    let second_date = NaiveDate::from_ymd_opt(2026, 5, 26).unwrap();
    write_lightgbm_model_artifacts(temp.path());
    write_selecting_prepared_cache(temp.path(), first_date);
    write_selecting_prepared_cache(temp.path(), second_date);

    for date in ["2026-05-25", "2026-05-26"] {
        let candidates_path = write_candidates_for_date(temp.path(), date);
        let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
        cmd.current_dir(temp.path())
            .env_remove("DUCKDB_PATH")
            .args([
                "run",
                "--runtime-root",
                temp.path().to_str().unwrap(),
                "--pick-date",
                date,
                "--method",
                "b2",
                "--candidates-path",
                candidates_path.to_str().unwrap(),
            ])
            .assert()
            .success();
    }

    for date in ["2026-05-25", "2026-05-26"] {
        let run: Value = serde_json::from_slice(
            &std::fs::read(temp.path().join(format!("select/{date}.b2/run.json"))).unwrap(),
        )
        .unwrap();
        let state = run["environment"]["state"].as_str().unwrap();
        assert!(
            temp.path()
                .join(format!("environment/daily/{date}.{state}.json"))
                .exists()
        );
    }
    let history = std::fs::read_to_string(temp.path().join("environment/history.jsonl")).unwrap();
    assert_eq!(history.lines().count(), 2);
}

#[test]
fn b2_run_llm_review_limit_charts_only_top_ranked_rows() {
    let temp = tempfile::tempdir().unwrap();
    let pick_date = NaiveDate::from_ymd_opt(2026, 5, 25).unwrap();
    write_lightgbm_model_artifacts(temp.path());
    write_two_code_selecting_prepared_cache(temp.path(), pick_date);
    let renderer = write_fake_chart_renderer(temp.path());

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path()).env_remove("DUCKDB_PATH");
    cmd.env("STOCK_SELECT_CHART_RENDERER", &renderer)
        .args([
            "run",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "b2",
            "--llm-review-limit",
            "1",
        ])
        .assert()
        .success();

    let chart_dir = temp.path().join("charts/2026-05-25.b2");
    let chart_count = std::fs::read_dir(&chart_dir)
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .unwrap()
                .path()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with("_day.png")
        })
        .count();
    assert_eq!(chart_count, 1);

    let run_dir = temp.path().join("select/2026-05-25.b2");
    let tasks: Value =
        serde_json::from_slice(&std::fs::read(run_dir.join("llm_tasks.json")).unwrap()).unwrap();
    assert_eq!(tasks["rows"].as_array().unwrap().len(), 1);
    assert_eq!(
        tasks["rows"][0]["chart_path"],
        format!(
            "charts/2026-05-25.b2/{}_day.png",
            tasks["rows"][0]["code"].as_str().unwrap()
        )
    );
}

#[test]
fn b2_run_passes_pool_file_to_auto_screen() {
    let temp = tempfile::tempdir().unwrap();
    let pick_date = NaiveDate::from_ymd_opt(2026, 5, 25).unwrap();
    write_lightgbm_model_artifacts(temp.path());
    write_two_code_selecting_prepared_cache(temp.path(), pick_date);
    let pool_file = temp.path().join("pool.txt");
    std::fs::write(&pool_file, "000002").unwrap();

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path()).env_remove("DUCKDB_PATH");
    cmd.args([
        "run",
        "--runtime-root",
        temp.path().to_str().unwrap(),
        "--pick-date",
        "2026-05-25",
        "--method",
        "b2",
        "--pool-file",
        pool_file.to_str().unwrap(),
    ])
    .assert()
    .success();

    let generated_candidates: Value = serde_json::from_slice(
        &std::fs::read(temp.path().join("candidates/2026-05-25.b2.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(generated_candidates["pool_source"], "custom");
    assert_eq!(
        generated_candidates["candidates"].as_array().unwrap().len(),
        1
    );
    assert_eq!(generated_candidates["candidates"][0]["code"], "000002.SZ");

    let ranked: Value = serde_json::from_slice(
        &std::fs::read(temp.path().join("select/2026-05-25.b2/ranked.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(ranked["rows"].as_array().unwrap().len(), 1);
    assert_eq!(ranked["rows"][0]["code"], "000002.SZ");
}

#[test]
fn b2_run_uses_default_lightgbm_model_instead_of_input_model_score() {
    let temp = tempfile::tempdir().unwrap();
    write_default_b2_model(temp.path());
    let candidates_path = temp.path().join("candidates.json");
    std::fs::write(
        &candidates_path,
        serde_json::to_vec_pretty(&json!({
            "method": "b2",
            "pick_date": "2026-05-25",
            "candidates": [
                {"code": "000001.SZ", "name": "测试一", "model_score": 0.99, "factors": {"signal_strength": 1.0}},
                {"code": "000002.SZ", "name": "测试二", "model_score": 0.01, "factors": {"signal_strength": 2.0}}
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path()).env_remove("DUCKDB_PATH");
    cmd.args([
        "run",
        "--runtime-root",
        temp.path().to_str().unwrap(),
        "--pick-date",
        "2026-05-25",
        "--method",
        "b2",
        "--candidates-path",
        candidates_path.to_str().unwrap(),
        "--environment-state",
        "strong",
    ])
    .assert()
    .success();

    let ranked: Value = serde_json::from_slice(
        &std::fs::read(temp.path().join("select/2026-05-25.b2/ranked.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(ranked["rows"].as_array().unwrap().len(), 2);
    assert!(
        ranked["rows"][0]["model_score"]
            .as_f64()
            .unwrap()
            .is_finite()
    );
    assert_eq!(
        ranked["rows"][0]["feature_vector_path"],
        "feature_vectors.json"
    );
    assert_ne!(ranked["rows"][0]["model_score"], 0.99);
    assert_ne!(ranked["rows"][1]["model_score"], 0.01);

    let feature_vectors: Value = serde_json::from_slice(
        &std::fs::read(
            temp.path()
                .join("select/2026-05-25.b2/feature_vectors.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(feature_vectors["rows"].as_array().unwrap().len(), 2);
    assert_eq!(
        feature_vectors["rows"][0]["feature_names"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        feature_vectors["rows"][0]["values"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let runtime_factors: Value = serde_json::from_slice(
        &std::fs::read(temp.path().join("factors/2026-05-25.b2/factors.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(runtime_factors["method"], "b2");
    assert_eq!(runtime_factors["artifact_key"], "2026-05-25");
    assert_eq!(runtime_factors["rows"].as_array().unwrap().len(), 2);
}

#[test]
fn b2_run_uses_lightgbm_score_instead_of_candidate_model_score() {
    let temp = tempfile::tempdir().unwrap();
    let candidates_path = write_candidates(temp.path());
    write_lightgbm_model_artifacts(temp.path());

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path()).env_remove("DUCKDB_PATH");
    cmd.args([
        "run",
        "--runtime-root",
        temp.path().to_str().unwrap(),
        "--pick-date",
        "2026-05-25",
        "--method",
        "b2",
        "--candidates-path",
        candidates_path.to_str().unwrap(),
        "--environment-state",
        "strong",
    ])
    .assert()
    .success();

    let ranked: Value = serde_json::from_slice(
        &std::fs::read(temp.path().join("select/2026-05-25.b2/ranked.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(ranked["rows"][0]["model_rank"], 1);
    assert!(
        ranked["rows"][0]["model_score"]
            .as_f64()
            .unwrap()
            .is_finite()
    );
}

#[test]
fn b2_intraday_run_writes_intraday_scoped_artifacts() {
    let temp = tempfile::tempdir().unwrap();
    let candidates_path = write_candidates(temp.path());
    write_lightgbm_model_artifacts(temp.path());

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path()).env_remove("DUCKDB_PATH");
    cmd.args([
        "run",
        "--runtime-root",
        temp.path().to_str().unwrap(),
        "--pick-date",
        "2026-05-25",
        "--method",
        "b2",
        "--intraday",
        "--environment-state",
        "neutral",
        "--candidates-path",
        candidates_path.to_str().unwrap(),
    ])
    .assert()
    .success()
    .stdout(predicate::str::contains(
        "selection run complete: select/2026-05-25.intraday.b2",
    ));

    assert!(
        temp.path()
            .join("select/2026-05-25.intraday.b2/display.json")
            .exists()
    );
}

#[test]
fn b2_intraday_run_does_not_write_record_csv_even_when_method_is_enabled() {
    let temp = tempfile::tempdir().unwrap();
    let candidates_path = write_candidates(temp.path());
    write_lightgbm_model_artifacts(temp.path());

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path())
        .env("STOCK_SELECT_RECORD_METHODS", "b2")
        .args([
            "run",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "b2",
            "--intraday",
            "--environment-state",
            "neutral",
            "--candidates-path",
            candidates_path.to_str().unwrap(),
        ])
        .assert()
        .success();

    assert!(!temp.path().join("record.csv").exists());
}

#[test]
fn b2_intraday_run_warns_and_stops_when_model_state_is_blocked() {
    let temp = tempfile::tempdir().unwrap();
    let candidates_path = write_candidates(temp.path());
    write_lightgbm_model_artifacts(temp.path());
    std::fs::write(
        temp.path().join("models/b2/model_state.json"),
        serde_json::to_vec_pretty(&json!({
            "eod": {"status": "ready", "model_dir": "models/b2"},
            "intraday": {
                "status": "blocked",
                "reason": "intraday model is not published yet"
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path()).env_remove("DUCKDB_PATH");
    cmd.args([
        "run",
        "--runtime-root",
        temp.path().to_str().unwrap(),
        "--pick-date",
        "2026-05-25",
        "--method",
        "b2",
        "--intraday",
        "--environment-state",
        "neutral",
        "--candidates-path",
        candidates_path.to_str().unwrap(),
    ])
    .assert()
    .failure()
    .stderr(
        predicate::str::contains("WARNING: b2 intraday model is not ready").and(
            predicate::str::contains("intraday model is not published yet"),
        ),
    );

    assert!(
        !temp
            .path()
            .join("select/2026-05-25.intraday.b2/run.json")
            .exists()
    );
}

#[test]
fn b2_intraday_run_infers_pick_date_when_omitted() {
    let temp = tempfile::tempdir().unwrap();
    write_lightgbm_model_artifacts(temp.path());
    let today = chrono::Local::now().date_naive();
    let candidates_path = write_candidates_for_date(temp.path(), &today.to_string());
    let artifact_key = format!("{}.intraday.b2", today.format("%Y-%m-%d"));

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path()).env_remove("DUCKDB_PATH");
    cmd.args([
        "run",
        "--runtime-root",
        temp.path().to_str().unwrap(),
        "--method",
        "b2",
        "--intraday",
        "--environment-state",
        "neutral",
        "--candidates-path",
        candidates_path.to_str().unwrap(),
    ])
    .assert()
    .success()
    .stdout(predicate::str::contains(format!(
        "selection run complete: select/{artifact_key}"
    )));

    assert!(temp.path().join("select").join(artifact_key).exists());
}

#[test]
fn b2_intraday_run_without_manual_or_previous_environment_fails_clearly() {
    let temp = tempfile::tempdir().unwrap();
    let candidates_path = write_candidates(temp.path());
    write_lightgbm_model_artifacts(temp.path());

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path()).env_remove("DUCKDB_PATH");
    cmd.args([
        "run",
        "--runtime-root",
        temp.path().to_str().unwrap(),
        "--pick-date",
        "2026-05-25",
        "--method",
        "b2",
        "--intraday",
        "--candidates-path",
        candidates_path.to_str().unwrap(),
    ])
    .assert()
    .failure()
    .stderr(predicate::str::contains(
        "intraday requires --environment-state",
    ));
}

#[test]
fn b2_intraday_run_manual_environment_does_not_persist_daily_environment() {
    let temp = tempfile::tempdir().unwrap();
    let candidates_path = write_candidates(temp.path());
    write_lightgbm_model_artifacts(temp.path());

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path()).env_remove("DUCKDB_PATH");
    cmd.args([
        "run",
        "--runtime-root",
        temp.path().to_str().unwrap(),
        "--pick-date",
        "2026-05-25",
        "--method",
        "b2",
        "--intraday",
        "--environment-state",
        "neutral",
        "--candidates-path",
        candidates_path.to_str().unwrap(),
    ])
    .assert()
    .success();

    assert!(
        !temp
            .path()
            .join("environment/daily/2026-05-25.neutral.json")
            .exists()
    );
}

#[test]
fn b2_intraday_run_without_candidates_requires_tushare_token() {
    let temp = tempfile::tempdir().unwrap();
    write_lightgbm_model_artifacts(temp.path());

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path())
        .env_remove("TUSHARE_TOKEN")
        .args([
            "run",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "b2",
            "--intraday",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "A Tushare token is required for intraday mode.",
        ));
}

#[test]
fn review_list_reads_display_after_intraday_run() {
    let temp = tempfile::tempdir().unwrap();
    let candidates_path = write_candidates(temp.path());
    write_lightgbm_model_artifacts(temp.path());

    let mut run = Command::cargo_bin("stock-select-rs").unwrap();
    run.args([
        "run",
        "--runtime-root",
        temp.path().to_str().unwrap(),
        "--pick-date",
        "2026-05-25",
        "--method",
        "b2",
        "--intraday",
        "--environment-state",
        "neutral",
        "--candidates-path",
        candidates_path.to_str().unwrap(),
    ])
    .assert()
    .success();

    let mut review_list = Command::cargo_bin("stock-select-rs").unwrap();
    review_list
        .current_dir(temp.path())
        .env_remove("DUCKDB_PATH")
        .args([
            "review-list",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "b2",
            "--intraday",
            "--limit",
            "1",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("1\t"));
}

#[test]
fn review_list_record_flag_updates_record_when_it_auto_runs_selection() {
    let temp = tempfile::tempdir().unwrap();
    let pick_date = NaiveDate::from_ymd_opt(2026, 5, 25).unwrap();
    write_lightgbm_model_artifacts(temp.path());
    write_two_code_selecting_prepared_cache(temp.path(), pick_date);

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path())
        .env_remove("DUCKDB_PATH")
        .args([
            "review-list",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "b2",
            "--environment-state",
            "strong",
            "--record",
            "--record-window-trading-days",
            "4",
            "--limit",
            "1",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("1\t"));

    let record = std::fs::read_to_string(temp.path().join("record.csv")).unwrap();
    assert!(record.contains("000001.SZ"));
    assert!(record.contains("b2,2026-05-25,1,"));
    let run: Value = serde_json::from_slice(
        &std::fs::read(temp.path().join("select/2026-05-25.b2/run.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(run["record"]["enabled"], true);
    assert_eq!(run["record"]["window_trading_days"], 4);
    assert_eq!(run["record"]["limit"], 30);
}

#[test]
fn b2_run_rejects_missing_default_model_artifacts() {
    let temp = tempfile::tempdir().unwrap();
    let candidates_path = write_candidates(temp.path());

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path()).env_remove("DUCKDB_PATH");
    cmd.args([
        "run",
        "--runtime-root",
        temp.path().to_str().unwrap(),
        "--pick-date",
        "2026-05-25",
        "--method",
        "b2",
        "--candidates-path",
        candidates_path.to_str().unwrap(),
        "--environment-state",
        "strong",
    ])
    .assert()
    .failure()
    .stderr(predicate::str::contains(
        "missing default b2 model artifacts",
    ));
}

#[test]
fn b2_run_uses_old_default_runtime_root_when_omitted() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let runtime = home.join(".agents/skills/stock-select/runtime");
    std::fs::create_dir_all(&runtime).unwrap();
    write_lightgbm_model_artifacts(&runtime);
    let candidates_path = write_candidates(temp.path());

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.env("HOME", &home)
        .current_dir(temp.path())
        .args([
            "run",
            "--pick-date",
            "2026-05-25",
            "--method",
            "b2",
            "--environment-state",
            "neutral",
            "--candidates-path",
            candidates_path.to_str().unwrap(),
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "selection run complete: select/2026-05-25.b2",
        ));

    assert!(runtime.join("select/2026-05-25.b2/run.json").exists());
}

#[test]
fn b2_run_injects_history_from_prepared_cache_when_candidate_has_no_history() {
    let temp = tempfile::tempdir().unwrap();
    let pick_date = NaiveDate::from_ymd_opt(2026, 5, 25).unwrap();
    write_close_to_ma25_model(temp.path());
    write_prepared_cache_fixture(temp.path(), pick_date);
    write_prepared_cache_metadata(temp.path(), pick_date);
    let candidates_path = temp.path().join("candidates.json");
    std::fs::write(
        &candidates_path,
        serde_json::to_vec_pretty(&json!({
            "method": "b2",
            "pick_date": "2026-05-25",
            "candidates": [
                {"code": "000001.SZ", "name": "测试一"},
                {"code": "000002.SZ", "name": "测试二"}
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path()).env_remove("DUCKDB_PATH");
    cmd.args([
        "run",
        "--runtime-root",
        temp.path().to_str().unwrap(),
        "--pick-date",
        "2026-05-25",
        "--method",
        "b2",
        "--candidates-path",
        candidates_path.to_str().unwrap(),
        "--environment-state",
        "strong",
    ])
    .assert()
    .success();

    let run_dir = temp.path().join("select/2026-05-25.b2");
    let factors: Value =
        serde_json::from_slice(&std::fs::read(run_dir.join("factors.json")).unwrap()).unwrap();
    assert_eq!(factors["rows"][0]["code"], "000001.SZ");
    assert_eq!(factors["rows"][0]["factors"]["close_to_ma25_pct"], 25.0);
    assert_eq!(
        factors["rows"][0]["diagnostics"]["history_source"],
        "prepared_cache"
    );
    let ranked: Value =
        serde_json::from_slice(&std::fs::read(run_dir.join("ranked.json")).unwrap()).unwrap();
    assert_eq!(ranked["rows"].as_array().unwrap().len(), 2);
    assert!(
        ranked["rows"][0]["model_score"]
            .as_f64()
            .unwrap()
            .is_finite()
    );
}

#[test]
fn b2_run_propagates_prepared_cache_gaps_to_factor_manifest() {
    let temp = tempfile::tempdir().unwrap();
    let pick_date = NaiveDate::from_ymd_opt(2026, 5, 25).unwrap();
    write_close_to_ma25_model(temp.path());
    write_prepared_cache_fixture(temp.path(), pick_date);
    write_prepared_cache_metadata_with_db_data_gaps(temp.path(), pick_date);
    let candidates_path = write_candidates(temp.path());

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path()).env_remove("DUCKDB_PATH");
    cmd.args([
        "run",
        "--runtime-root",
        temp.path().to_str().unwrap(),
        "--pick-date",
        "2026-05-25",
        "--method",
        "b2",
        "--candidates-path",
        candidates_path.to_str().unwrap(),
    ]);
    let assert = cmd.assert().success();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr);
    assert_eq!(
        stderr
            .matches(
                "warning: db data gap pick_date=2026-05-25 table=calc_daily_industry_moneyflow reason=missing_rows expected_rows=1 actual_rows=0 source=prepared_cache",
            )
            .count(),
        1,
        "prepared cache gap warnings should be emitted once per command; stderr={stderr}",
    );

    let manifest: Value = serde_json::from_slice(
        &std::fs::read(temp.path().join("factors/2026-05-25.b2/manifest.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        manifest["db_data_gaps"]["calc_daily_industry_moneyflow"],
        json!({
            "reason": "missing_rows",
            "expected_rows": 1,
            "actual_rows": 0
        })
    );
}

#[test]
fn b2_run_uses_prepared_cache_factor_path_for_market_state_factors() {
    let temp = tempfile::tempdir().unwrap();
    let pick_date = NaiveDate::from_ymd_opt(2026, 5, 25).unwrap();
    write_lightgbm_model_artifacts(temp.path());
    write_two_code_selecting_prepared_cache(temp.path(), pick_date);
    let candidates_path = temp.path().join("candidates.json");
    std::fs::write(
        &candidates_path,
        serde_json::to_vec_pretty(&json!({
            "method": "b2",
            "pick_date": "2026-05-25",
            "candidates": [
                {"code": "000001.SZ", "name": "测试一", "close": 10.6, "turnover_n": 1300.0, "signal": "B2"},
                {"code": "000002.SZ", "name": "测试二", "close": 21.0, "turnover_n": 1300.0, "signal": "B2"}
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path()).env_remove("DUCKDB_PATH");
    cmd.args([
        "run",
        "--runtime-root",
        temp.path().to_str().unwrap(),
        "--pick-date",
        "2026-05-25",
        "--method",
        "b2",
        "--candidates-path",
        candidates_path.to_str().unwrap(),
        "--environment-state",
        "neutral",
    ])
    .assert()
    .success();

    let factors: Value = serde_json::from_slice(
        &std::fs::read(temp.path().join("select/2026-05-25.b2/factors.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        factors["rows"][0]["diagnostics"]["factor_source"],
        "rust_factor_library"
    );
    assert!(factors["rows"][0]["factors"]["market_amount_ma5_ratio"].is_number());
    assert!(factors["rows"][1]["factors"]["market_amount_ma5_ratio"].is_number());
}

#[test]
fn b2_run_replaces_incomplete_candidate_history_from_prepared_cache() {
    let temp = tempfile::tempdir().unwrap();
    let pick_date = NaiveDate::from_ymd_opt(2026, 5, 25).unwrap();
    write_close_to_ma25_model(temp.path());
    write_prepared_cache_fixture(temp.path(), pick_date);
    write_prepared_cache_metadata(temp.path(), pick_date);
    let candidates_path = temp.path().join("candidates.json");
    std::fs::write(
        &candidates_path,
        serde_json::to_vec_pretty(&json!({
            "method": "b2",
            "pick_date": "2026-05-25",
            "candidates": [
                {
                    "code": "000001.SZ",
                    "name": "测试一",
                    "history": [
                        {"close": 100.0, "volume": 100.0, "turnover_n": 10.0}
                    ]
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path()).env_remove("DUCKDB_PATH");
    cmd.args([
        "run",
        "--runtime-root",
        temp.path().to_str().unwrap(),
        "--pick-date",
        "2026-05-25",
        "--method",
        "b2",
        "--environment-state",
        "neutral",
        "--candidates-path",
        candidates_path.to_str().unwrap(),
    ])
    .assert()
    .success();

    let run_dir = temp.path().join("select/2026-05-25.b2");
    let factors: Value =
        serde_json::from_slice(&std::fs::read(run_dir.join("factors.json")).unwrap()).unwrap();
    assert_eq!(factors["rows"][0]["code"], "000001.SZ");
    assert_eq!(factors["rows"][0]["factors"]["close_to_ma25_pct"], 25.0);
    assert_eq!(
        factors["rows"][0]["diagnostics"]["history_source"],
        "prepared_cache"
    );
}

#[test]
fn b2_intraday_run_injects_history_from_intraday_prepared_cache() {
    let temp = tempfile::tempdir().unwrap();
    let pick_date = NaiveDate::from_ymd_opt(2026, 5, 25).unwrap();
    write_close_to_ma25_model(temp.path());
    write_intraday_prepared_cache_fixture(temp.path(), pick_date);
    write_intraday_prepared_cache_metadata(temp.path(), pick_date);
    let candidates_path = temp.path().join("candidates.json");
    std::fs::write(
        &candidates_path,
        serde_json::to_vec_pretty(&json!({
            "method": "b2",
            "pick_date": "2026-05-25",
            "candidates": [
                {"code": "000001.SZ", "name": "测试一"}
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path()).env_remove("DUCKDB_PATH");
    cmd.args([
        "run",
        "--runtime-root",
        temp.path().to_str().unwrap(),
        "--pick-date",
        "2026-05-25",
        "--method",
        "b2",
        "--intraday",
        "--environment-state",
        "neutral",
        "--candidates-path",
        candidates_path.to_str().unwrap(),
    ])
    .assert()
    .success();

    let run_dir = temp.path().join("select/2026-05-25.intraday.b2");
    let factors: Value =
        serde_json::from_slice(&std::fs::read(run_dir.join("factors.json")).unwrap()).unwrap();
    assert_eq!(factors["rows"][0]["code"], "000001.SZ");
    assert_eq!(factors["rows"][0]["factors"]["close_to_ma25_pct"], 12.5);
    assert_eq!(
        factors["rows"][0]["diagnostics"]["history_source"],
        "prepared_cache"
    );
}

#[test]
fn b2_run_skips_prepared_cache_when_metadata_is_missing() {
    let temp = tempfile::tempdir().unwrap();
    let pick_date = NaiveDate::from_ymd_opt(2026, 5, 25).unwrap();
    write_close_to_ma25_model(temp.path());
    write_prepared_cache_fixture(temp.path(), pick_date);
    std::fs::remove_file(temp.path().join(format!(
        "prepared/{}.meta.json",
        pick_date.format("%Y-%m-%d")
    )))
    .unwrap();
    let candidates_path = temp.path().join("candidates.json");
    std::fs::write(
        &candidates_path,
        serde_json::to_vec_pretty(&json!({
            "method": "b2",
            "pick_date": "2026-05-25",
            "candidates": [
                {"code": "000001.SZ", "name": "测试一"}
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path()).env_remove("DUCKDB_PATH");
    cmd.args([
        "run",
        "--runtime-root",
        temp.path().to_str().unwrap(),
        "--pick-date",
        "2026-05-25",
        "--method",
        "b2",
        "--candidates-path",
        candidates_path.to_str().unwrap(),
        "--environment-state",
        "strong",
    ])
    .assert()
    .success();

    let run_dir = temp.path().join("select/2026-05-25.b2");
    let factors: Value =
        serde_json::from_slice(&std::fs::read(run_dir.join("factors.json")).unwrap()).unwrap();
    assert_eq!(factors["rows"][0]["code"], "000001.SZ");
    assert!(
        factors["rows"][0]["factors"]
            .get("close_to_ma25_pct")
            .is_none()
    );
    assert!(
        factors["rows"][0]["diagnostics"]
            .get("history_source")
            .is_none()
    );
}

#[test]
fn entry_policy_and_b2_post_rerank_precedence_across_override_metadata_and_method_default() {
    use sha2::{Digest, Sha256};

    let temp = tempfile::tempdir().unwrap();
    copy_fixture_model_artifacts(temp.path(), "scm");
    copy_fixture_model_artifacts(temp.path(), "pbm");
    copy_fixture_model_artifacts(temp.path(), "b2");

    // 1. 方法默认行为：未绑定 score_entry_policy 时，SCM 标注未校准观察，PBM 不生成 entry_assessment。
    let scm_candidates = temp.path().join("scm_candidates.json");
    std::fs::write(
        &scm_candidates,
        serde_json::to_vec(&json!({
            "method": "scm",
            "pick_date": "2026-05-25",
            "candidates": [
                {"code": "000001.SZ", "name": "测试一", "close": 10.0, "turnover_n": 1000.0, "signal": "SCM",
                 "factors": {"close_to_zxdkx_pct": 1.0}}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let pbm_candidates = temp.path().join("pbm_candidates.json");
    std::fs::write(
        &pbm_candidates,
        serde_json::to_vec(&json!({
            "method": "pbm",
            "pick_date": "2026-05-25",
            "candidates": [
                {"code": "000001.SZ", "name": "测试一", "close": 10.0, "turnover_n": 1000.0, "signal": "PBM",
                 "factors": {"close_to_zxdkx_pct": 1.0}}
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    Command::cargo_bin("stock-select-rs")
        .unwrap()
        .current_dir(temp.path())
        .env_remove("DUCKDB_PATH")
        .args([
            "run",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "scm",
            "--environment-state",
            "strong",
            "--candidates-path",
            scm_candidates.to_str().unwrap(),
        ])
        .assert()
        .success();
    let scm_default_display: Value = serde_json::from_slice(
        &std::fs::read(temp.path().join("select/2026-05-25.scm/display.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        scm_default_display["rows"][0]["entry_assessment"]["action"],
        "observe"
    );
    assert_eq!(
        scm_default_display["rows"][0]["entry_assessment"]["reason"],
        "模型未校准开仓门槛"
    );

    Command::cargo_bin("stock-select-rs")
        .unwrap()
        .current_dir(temp.path())
        .env_remove("DUCKDB_PATH")
        .args([
            "run",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "pbm",
            "--environment-state",
            "strong",
            "--candidates-path",
            pbm_candidates.to_str().unwrap(),
        ])
        .assert()
        .success();
    let pbm_default_display: Value = serde_json::from_slice(
        &std::fs::read(temp.path().join("select/2026-05-25.pbm/display.json")).unwrap(),
    )
    .unwrap();
    assert!(pbm_default_display["rows"][0]["entry_assessment"].is_null());

    // 2. 用户显式 CLI 模型路径覆盖优先于默认 models/scm/，激活覆盖目录中的 score_entry_policy 并写入其 SHA-256 溯源。
    let override_dir = temp.path().join("custom_scm_linear");
    std::fs::create_dir_all(&override_dir).unwrap();
    let override_model = override_dir.join("weights.json");
    let override_metadata = override_dir.join("model_metadata.json");
    std::fs::write(
        &override_model,
        serde_json::to_vec(&json!({
            "schema_version": 1,
            "intercept": 0.25,
            "feature_names": ["close_to_zxdkx_pct"],
            "weights": [0.5]
        }))
        .unwrap(),
    )
    .unwrap();
    let override_sha = format!(
        "{:x}",
        Sha256::digest(std::fs::read(&override_model).unwrap())
    );
    std::fs::write(
        &override_metadata,
        serde_json::to_vec(&json!({
            "model_format": "linear_json",
            "model_file": "weights.json",
            "preprocess": "none",
            "numeric_columns": ["close_to_zxdkx_pct"],
            "categorical_columns": [],
            "categorical_levels": {},
            "categorical_encoding": "one_hot",
            "feature_names": ["close_to_zxdkx_pct"],
            "score_entry_policy": {
                "schema_version": 1,
                "method": "scm",
                "model_sha256": override_sha,
                "calibration_end_date": "2026-05-22",
                "status": "validated",
                "gate": {
                    "open_min_score": 0.5,
                    "discard_below_score": 0.0,
                    "top_n": 3
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    Command::cargo_bin("stock-select-rs")
        .unwrap()
        .current_dir(temp.path())
        .env_remove("DUCKDB_PATH")
        .args([
            "run",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "scm",
            "--environment-state",
            "strong",
            "--candidates-path",
            scm_candidates.to_str().unwrap(),
            "--model-path",
            override_model.to_str().unwrap(),
            "--model-feature-metadata-path",
            override_metadata.to_str().unwrap(),
        ])
        .assert()
        .success();

    let scm_override_dir = temp.path().join("select/2026-05-25.scm");
    let scm_override_run: Value =
        serde_json::from_slice(&std::fs::read(scm_override_dir.join("run.json")).unwrap()).unwrap();
    let scm_override_display: Value =
        serde_json::from_slice(&std::fs::read(scm_override_dir.join("display.json")).unwrap())
            .unwrap();
    let scm_override_ranked: Value =
        serde_json::from_slice(&std::fs::read(scm_override_dir.join("ranked.json")).unwrap())
            .unwrap();
    assert_eq!(scm_override_run["provenance"]["model_sha256"], override_sha);
    assert_eq!(
        scm_override_display["provenance"]["model_sha256"],
        override_sha
    );
    assert_eq!(
        scm_override_ranked["provenance"]["model_sha256"],
        override_sha
    );
    assert_eq!(scm_override_ranked["rows"][0]["raw_model_score"], 0.75);
    assert_eq!(
        scm_override_display["rows"][0]["entry_assessment"]["action"],
        "open"
    );
    assert_eq!(
        scm_override_display["rows"][0]["entry_assessment"]["research"],
        false
    );

    // 3. PBM 元数据显式绑定 score_entry_policy 时激活开仓门控（覆盖 MetadataOnly 默认行为）。
    let pbm_dir = temp.path().join("models/pbm");
    let pbm_meta_path = pbm_dir.join("model_metadata.json");
    let mut pbm_meta: Value =
        serde_json::from_slice(&std::fs::read(&pbm_meta_path).unwrap()).unwrap();
    let pbm_sha = format!(
        "{:x}",
        Sha256::digest(std::fs::read(pbm_dir.join("model.txt")).unwrap())
    );
    pbm_meta["score_entry_policy"] = json!({
        "schema_version": 1,
        "method": "pbm",
        "model_sha256": pbm_sha,
        "calibration_end_date": "2026-05-22",
        "status": "validated",
        "gate": {
            "open_min_score": -999.0,
            "discard_below_score": -1000.0,
            "top_n": 3
        }
    });
    std::fs::write(&pbm_meta_path, serde_json::to_vec(&pbm_meta).unwrap()).unwrap();
    Command::cargo_bin("stock-select-rs")
        .unwrap()
        .current_dir(temp.path())
        .env_remove("DUCKDB_PATH")
        .args([
            "run",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "pbm",
            "--environment-state",
            "strong",
            "--candidates-path",
            pbm_candidates.to_str().unwrap(),
        ])
        .assert()
        .success();
    let pbm_bound_display: Value = serde_json::from_slice(
        &std::fs::read(temp.path().join("select/2026-05-25.pbm/display.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        pbm_bound_display["rows"][0]["entry_assessment"]["action"],
        "open"
    );

    // 4. B2 CYQ 后置调整由方法默认策略启用（即使模型 metadata 未声明 CYQ 特征），仅修改 model_score 不改 raw_model_score，且受 --environment-state 影响；PBM 不启用。
    let cyq_dir = temp.path().join("cyq_perf");
    std::fs::create_dir_all(&cyq_dir).unwrap();
    std::fs::write(
        cyq_dir.join("2026-05-25.json"),
        serde_json::to_vec(&json!({
            "trade_date": "2026-05-25",
            "fetched_complete": true,
            "rows": {
                "000001.SZ": {
                    "ts_code": "000001.SZ",
                    "cost_5pct": 8.0,
                    "cost_15pct": 9.0,
                    "cost_50pct": 9.5,
                    "cost_85pct": 11.0,
                    "cost_95pct": 12.0,
                    "weight_avg": 10.0,
                    "winner_rate": 100.0
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let b2_candidates = temp.path().join("b2_candidates.json");
    std::fs::write(
        &b2_candidates,
        serde_json::to_vec(&json!({
            "method": "b2",
            "pick_date": "2026-05-25",
            "candidates": [
                {"code": "000001.SZ", "name": "测试一", "close": 10.0, "turnover_n": 1000.0, "signal": "B2",
                 "factors": {"close_to_zxdkx_pct": 1.0}}
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    Command::cargo_bin("stock-select-rs")
        .unwrap()
        .current_dir(temp.path())
        .env_remove("DUCKDB_PATH")
        .args([
            "run",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "b2",
            "--environment-state",
            "neutral",
            "--candidates-path",
            b2_candidates.to_str().unwrap(),
        ])
        .assert()
        .success();
    let b2_neutral_ranked: Value = serde_json::from_slice(
        &std::fs::read(temp.path().join("select/2026-05-25.b2/ranked.json")).unwrap(),
    )
    .unwrap();
    let neutral_raw = b2_neutral_ranked["rows"][0]["raw_model_score"]
        .as_f64()
        .unwrap();
    let neutral_score = b2_neutral_ranked["rows"][0]["model_score"]
        .as_f64()
        .unwrap();
    assert!((neutral_score - 0.86).abs() < 1e-9);

    Command::cargo_bin("stock-select-rs")
        .unwrap()
        .current_dir(temp.path())
        .env_remove("DUCKDB_PATH")
        .args([
            "run",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "b2",
            "--environment-state",
            "weak",
            "--candidates-path",
            b2_candidates.to_str().unwrap(),
        ])
        .assert()
        .success();
    let b2_weak_ranked: Value = serde_json::from_slice(
        &std::fs::read(temp.path().join("select/2026-05-25.b2/ranked.json")).unwrap(),
    )
    .unwrap();
    let weak_score = b2_weak_ranked["rows"][0]["model_score"].as_f64().unwrap();
    assert!((weak_score - 1.0).abs() < 1e-9);
    assert!(neutral_raw.is_finite());

    // PBM 在同样缓存存在且 --environment-state neutral 下不触发 CYQ 补数与后置惩罚。
    Command::cargo_bin("stock-select-rs")
        .unwrap()
        .current_dir(temp.path())
        .env_remove("DUCKDB_PATH")
        .args([
            "run",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "pbm",
            "--environment-state",
            "neutral",
            "--candidates-path",
            pbm_candidates.to_str().unwrap(),
        ])
        .assert()
        .success();
    let pbm_neutral_ranked: Value = serde_json::from_slice(
        &std::fs::read(temp.path().join("select/2026-05-25.pbm/ranked.json")).unwrap(),
    )
    .unwrap();
    let pbm_neutral_factors: Value = serde_json::from_slice(
        &std::fs::read(temp.path().join("select/2026-05-25.pbm/factors.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(pbm_neutral_ranked["rows"][0]["model_score"], 1.0);
    assert!(
        pbm_neutral_factors["rows"][0]["factors"]
            .get("cyq_winner_rate")
            .is_none()
    );
}

#[test]
fn routed_model_run_records_deterministic_bundle_and_child_sha256_provenance() {
    use std::collections::BTreeMap;
    use stock_select::engine::artifacts::{compute_routed_model_sha256, sha256_file_hex};

    let temp = tempfile::tempdir().unwrap();
    let scm_root = temp.path().join("models/scm");
    let strong_dir = scm_root.join("models/strong_linear");
    let fallback_dir = scm_root.join("models/fallback_lgbm");
    std::fs::create_dir_all(&strong_dir).unwrap();
    std::fs::create_dir_all(&fallback_dir).unwrap();

    // strong 分支使用 linear_json，fallback 分支使用 lightgbm_text。
    let strong_weights = strong_dir.join("weights.json");
    std::fs::write(
        &strong_weights,
        serde_json::to_vec(&json!({
            "schema_version": 1,
            "intercept": 0.2,
            "feature_names": ["close_to_zxdkx_pct"],
            "weights": [0.8]
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        strong_dir.join("model_metadata.json"),
        serde_json::to_vec(&json!({
            "model_format": "linear_json",
            "model_file": "weights.json",
            "preprocess": "none",
            "numeric_columns": ["close_to_zxdkx_pct"],
            "categorical_columns": [],
            "categorical_levels": {},
            "categorical_encoding": "one_hot",
            "feature_names": ["close_to_zxdkx_pct"]
        }))
        .unwrap(),
    )
    .unwrap();

    let fixture_dir = std::path::Path::new("tests/fixtures/b2_model");
    let fallback_model = fallback_dir.join("model.txt");
    std::fs::copy(fixture_dir.join("model.txt"), &fallback_model).unwrap();
    std::fs::copy(
        fixture_dir.join("model_metadata.json"),
        fallback_dir.join("model_metadata.json"),
    )
    .unwrap();

    let routing_path = scm_root.join("model_routing.json");
    std::fs::write(
        &routing_path,
        serde_json::to_vec_pretty(&json!({
            "version": 1,
            "default_model": "fallback_lgbm",
            "models": {
                "strong_linear": "models/strong_linear",
                "fallback_lgbm": "models/fallback_lgbm"
            },
            "routes": [
                {"when": {"env": "strong"}, "model": "strong_linear"}
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let candidates = temp.path().join("scm_routed_candidates.json");
    std::fs::write(
        &candidates,
        serde_json::to_vec(&json!({
            "method": "scm",
            "pick_date": "2026-05-25",
            "candidates": [
                {"code": "000001.SZ", "name": "测试一", "close": 10.0, "turnover_n": 1000.0, "signal": "SCM",
                 "factors": {"close_to_zxdkx_pct": 1.0}}
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let run_once = || {
        Command::cargo_bin("stock-select-rs")
            .unwrap()
            .current_dir(temp.path())
            .env_remove("DUCKDB_PATH")
            .args([
                "run",
                "--runtime-root",
                temp.path().to_str().unwrap(),
                "--pick-date",
                "2026-05-25",
                "--method",
                "scm",
                "--environment-state",
                "strong",
                "--candidates-path",
                candidates.to_str().unwrap(),
            ])
            .assert()
            .success();
    };

    let routing_sha_v1 = sha256_file_hex(&routing_path).unwrap();
    let strong_sha_v1 = sha256_file_hex(&strong_weights).unwrap();
    let fallback_sha = sha256_file_hex(&fallback_model).unwrap();
    let expected_bundle_v1 = compute_routed_model_sha256(
        &routing_sha_v1,
        &BTreeMap::from([
            ("fallback_lgbm".to_string(), fallback_sha.clone()),
            ("strong_linear".to_string(), strong_sha_v1.clone()),
        ]),
    );

    run_once();
    let select_dir = temp.path().join("select/2026-05-25.scm");
    for artifact in ["run.json", "ranked.json", "display.json"] {
        let payload: Value =
            serde_json::from_slice(&std::fs::read(select_dir.join(artifact)).unwrap()).unwrap();
        assert_eq!(
            payload["provenance"]["model_sha256"], expected_bundle_v1,
            "{artifact} bundle model_sha256"
        );
        assert_eq!(
            payload["provenance"]["routing_manifest_sha256"], routing_sha_v1,
            "{artifact} routing_manifest_sha256"
        );
        assert_eq!(
            payload["provenance"]["routed_model_sha256"]["strong_linear"], strong_sha_v1,
            "{artifact} strong_linear child sha"
        );
        assert_eq!(
            payload["provenance"]["routed_model_sha256"]["fallback_lgbm"], fallback_sha,
            "{artifact} fallback_lgbm child sha"
        );
    }

    // 修改子模型权重文件后重跑：组合哈希与 strong_linear 子哈希更新，fallback 与路由清单哈希保持不变。
    std::fs::write(
        &strong_weights,
        serde_json::to_vec(&json!({
            "schema_version": 1,
            "intercept": 0.3,
            "feature_names": ["close_to_zxdkx_pct"],
            "weights": [0.9]
        }))
        .unwrap(),
    )
    .unwrap();
    let strong_sha_v2 = sha256_file_hex(&strong_weights).unwrap();
    assert_ne!(strong_sha_v2, strong_sha_v1);
    let expected_bundle_v2 = compute_routed_model_sha256(
        &routing_sha_v1,
        &BTreeMap::from([
            ("fallback_lgbm".to_string(), fallback_sha.clone()),
            ("strong_linear".to_string(), strong_sha_v2.clone()),
        ]),
    );
    assert_ne!(expected_bundle_v2, expected_bundle_v1);

    run_once();
    let run_v2: Value =
        serde_json::from_slice(&std::fs::read(select_dir.join("run.json")).unwrap()).unwrap();
    assert_eq!(run_v2["provenance"]["model_sha256"], expected_bundle_v2);
    assert_eq!(
        run_v2["provenance"]["routing_manifest_sha256"],
        routing_sha_v1
    );
    assert_eq!(
        run_v2["provenance"]["routed_model_sha256"]["strong_linear"],
        strong_sha_v2
    );
    assert_eq!(
        run_v2["provenance"]["routed_model_sha256"]["fallback_lgbm"],
        fallback_sha
    );

    // 修改 model_routing.json 后重跑：routing_manifest_sha256 与组合 model_sha256 同步更新。
    std::fs::write(
        &routing_path,
        serde_json::to_vec_pretty(&json!({
            "version": 1,
            "default_model": "fallback_lgbm",
            "models": {
                "strong_linear": "models/strong_linear",
                "fallback_lgbm": "models/fallback_lgbm"
            },
            "routes": [
                {"when": {"env": "strong"}, "model": "strong_linear"},
                {"when": {"env": "neutral"}, "model": "strong_linear"}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let routing_sha_v2 = sha256_file_hex(&routing_path).unwrap();
    assert_ne!(routing_sha_v2, routing_sha_v1);
    let expected_bundle_v3 = compute_routed_model_sha256(
        &routing_sha_v2,
        &BTreeMap::from([
            ("fallback_lgbm".to_string(), fallback_sha),
            ("strong_linear".to_string(), strong_sha_v2),
        ]),
    );
    assert_ne!(expected_bundle_v3, expected_bundle_v2);

    run_once();
    let run_v3: Value =
        serde_json::from_slice(&std::fs::read(select_dir.join("run.json")).unwrap()).unwrap();
    assert_eq!(run_v3["provenance"]["model_sha256"], expected_bundle_v3);
    assert_eq!(
        run_v3["provenance"]["routing_manifest_sha256"],
        routing_sha_v2
    );
}
