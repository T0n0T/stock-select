use assert_cmd::Command;
use chrono::{Duration, NaiveDate};
use predicates::prelude::*;
use serde_json::{Value, json};
use stock_select::cache::{prepared_cache_start_date, write_prepared_cache};
use stock_select::model::{Method, PreparedRow};

fn write_linear_model_for_method(root: &std::path::Path, method: &str) {
    let model_dir = root.join("models").join(method);
    std::fs::create_dir_all(&model_dir).unwrap();
    std::fs::write(
        model_dir.join("weights.json"),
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
        model_dir.join("model_metadata.json"),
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
}

fn write_selecting_prepared_cache(root: &std::path::Path, pick_date: NaiveDate) {
    let len = 90;
    let first_date = pick_date - Duration::days((len - 1) as i64);
    let mut rows = Vec::new();
    for (code, base_close) in [("000001.SZ", 10.0), ("000002.SZ", 20.0)] {
        let mut series = (0..len)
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
        series[prev2].1 = series[prev].1 - 0.05;
        series[prev2].3 = 28.0;
        series[prev].1 = series[prev2].1 + 0.10;
        series[prev].3 = 32.0;
        series[latest].1 = series[prev].1 * 1.04;
        series[latest].2 = series[prev].2 + 500.0;
        series[latest].3 = 45.0;
        for (trade_date, close, volume, j) in series {
            rows.push(PreparedRow {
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
            });
        }
    }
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

#[test]
fn show_routes_to_run_when_display_is_missing_and_outputs_clean_five_column_rows() {
    let temp = tempfile::tempdir().unwrap();
    let pick_date = NaiveDate::from_ymd_opt(2026, 5, 25).unwrap();
    write_linear_model_for_method(temp.path(), "b2");
    write_selecting_prepared_cache(temp.path(), pick_date);
    // Keep offline by providing an empty cyq_perf cache for b2 post-rerank enricher.
    std::fs::create_dir_all(temp.path().join("cyq_perf")).unwrap();
    std::fs::write(
        temp.path().join("cyq_perf/2026-05-25.json"),
        serde_json::to_vec(&json!({
            "trade_date": "2026-05-25",
            "fetched_complete": true,
            "rows": {}
        }))
        .unwrap(),
    )
    .unwrap();

    let output = Command::cargo_bin("stock-select-rs")
        .unwrap()
        .current_dir(temp.path())
        .env_remove("DUCKDB_PATH")
        .env_remove("TUSHARE_TOKEN")
        .args([
            "show",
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
        .get_output()
        .stdout
        .clone();

    let stdout = String::from_utf8(output).unwrap();
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(
        lines.len(),
        1,
        "stdout must contain only display rows: {stdout:?}"
    );
    assert!(
        !stdout.contains("selection run complete"),
        "show stdout must not be polluted by run status line: {stdout:?}"
    );
    let cols: Vec<&str> = lines[0].split('\t').collect();
    assert_eq!(cols.len(), 5, "expected 5 TSV columns: {lines:?}");
    assert_eq!(cols[0], "1");
    assert_eq!(cols[1], "000002.SZ");

    let run: Value = serde_json::from_slice(
        &std::fs::read(temp.path().join("select/2026-05-25.b2/run.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(run["schema_version"], 2);
    assert_eq!(run["record"]["enabled"], true);
    assert_eq!(run["record"]["window_trading_days"], 4);

    let record = std::fs::read_to_string(temp.path().join("record.csv")).unwrap();
    assert!(record.contains("000002.SZ"));
    assert!(record.contains("b2,2026-05-25,1,"));
}

#[test]
fn show_missing_display_without_cache_or_db_fails_cleanly_in_auto_run() {
    let temp = tempfile::tempdir().unwrap();

    Command::cargo_bin("stock-select-rs")
        .unwrap()
        .current_dir(temp.path())
        .env_remove("DUCKDB_PATH")
        .args([
            "show",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-26",
            "--method",
            "b2",
        ])
        .assert()
        .failure()
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(
            "DUCKDB_PATH is required; set it in .env or pass --duckdb-path.",
        ));
}

#[test]
fn show_rejects_zero_limit() {
    let temp = tempfile::tempdir().unwrap();
    let display_dir = temp.path().join("select/2026-05-26.b2");
    std::fs::create_dir_all(&display_dir).unwrap();
    std::fs::write(
        display_dir.join("display.json"),
        serde_json::to_vec_pretty(&json!({
            "schema_version": 2,
            "rows": [
                {"code": "000001.SZ", "name": "测试一", "model_rank": 1, "model_score": 0.8}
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
            "show",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-26",
            "--limit",
            "0",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "show limit must be greater than 0",
        ));
}

#[test]
fn show_uses_cached_display_without_connecting_to_duckdb() {
    let temp = tempfile::tempdir().unwrap();
    let display_dir = temp.path().join("select/2026-05-26.b2");
    std::fs::create_dir_all(&display_dir).unwrap();
    std::fs::write(
        display_dir.join("display.json"),
        serde_json::to_vec(&json!({
            "schema_version": 2,
            "rows": [{"code": "000001.SZ", "model_rank": 1, "model_score": 0.8}]
        }))
        .unwrap(),
    )
    .unwrap();

    Command::cargo_bin("stock-select-rs")
        .unwrap()
        .current_dir(temp.path())
        .env("DUCKDB_PATH", "/unavailable/duckdb.db")
        .args([
            "show",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-26",
            "--method",
            "b2",
        ])
        .assert()
        .success()
        .stdout("1\t000001.SZ\t-\t-\t0.800000\n");
}

#[test]
fn show_limits_rows_and_emits_five_column_tsv() {
    let temp = tempfile::tempdir().unwrap();
    let display_dir = temp.path().join("select/2026-05-25.b2");
    std::fs::create_dir_all(&display_dir).unwrap();
    std::fs::write(
        display_dir.join("display.json"),
        serde_json::to_vec_pretty(&json!({
            "schema_version": 2,
            "rows": [
                {"code": "000002.SZ", "name": "测试二", "industry": "全国地产", "model_rank": 1, "model_score": 0.7},
                {"code": "000001.SZ", "name": "测试一", "model_rank": 2, "model_score": 0.6}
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
            "show",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "b2",
            "--limit",
            "1",
        ])
        .assert()
        .success()
        .stdout("1\t000002.SZ\t测试二\t全国地产\t0.700000\n");
}

#[test]
fn show_uses_default_runtime_root_when_omitted() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let runtime = home.join(".agents/skills/stock-select/runtime");
    let display_dir = runtime.join("select/2026-05-25.b2");
    std::fs::create_dir_all(&display_dir).unwrap();
    std::fs::write(
        display_dir.join("display.json"),
        serde_json::to_vec_pretty(&json!({
            "schema_version": 2,
            "rows": [
                {"code": "000002.SZ", "name": "测试二", "model_rank": 1, "model_score": 0.7}
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    Command::cargo_bin("stock-select-rs")
        .unwrap()
        .env("HOME", &home)
        .current_dir(temp.path())
        .args(["show", "--pick-date", "2026-05-25", "--method", "b2"])
        .assert()
        .success()
        .stdout("1\t000002.SZ\t测试二\t-\t0.700000\n");
}

#[test]
fn scm_show_fifth_column_displays_entry_tier_and_marks_old_cache() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("select/2026-11-20.scm");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("display.json"),
        serde_json::to_vec(&json!({"rows": [
            {"code":"000001.SZ","name":"测试一","industry":"银行","model_rank":1,"model_score":1.0,
             "raw_model_score":0.1,
             "entry_assessment":{"action":"open","reason":"分数与环境通过","research":true,
               "gate":{"open_min_score":0.0,"discard_below_score":-0.2,"top_n":3}}},
            {"code":"000002.SZ","name":"旧缓存","industry":"地产","model_rank":2,"model_score":0.9},
            {"code":"000003.SZ","name":"历史日期","industry":"地产","model_rank":3,"model_score":0.8,
             "raw_model_score":0.228483,
             "entry_assessment":{"action":"observe","reason":"日期早于校准完成","research":false}}
        ]}))
        .unwrap(),
    )
    .unwrap();
    let output = Command::cargo_bin("stock-select-rs")
        .unwrap()
        .current_dir(temp.path())
        .env_remove("DUCKDB_PATH")
        .args([
            "show",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-11-20",
            "--method",
            "scm",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8(output).unwrap();
    let lines = text.lines().collect::<Vec<_>>();
    assert_eq!(lines[0].split('\t').count(), 5);
    assert_eq!(lines[0].split('\t').nth(4).unwrap(), "开仓 | +0.100000");
    assert_eq!(lines[1].split('\t').nth(4).unwrap(), "观察 | 缺失");
    assert_eq!(lines[2].split('\t').nth(4).unwrap(), "观察 | +0.228483");
}

#[test]
fn show_table_displays_market_context_and_five_columns_while_tsv_stays_clean() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("select/2026-12-01.pbm");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("run.json"),
        serde_json::to_vec_pretty(&json!({
            "schema_version": 2,
            "method": "pbm",
            "pick_date": "2026-12-01",
            "intraday": false,
            "rows": 17,
            "market_env_score": {
                "total_score": 16.94,
                "state_5": "weak"
            },
            "sentiment_cycle": {
                "phase": "ebb",
                "limit_up_count": 71,
                "limit_down_count": 37,
                "up_ratio": 0.2752,
                "breadth_note": "全市场普跌（上涨占比 27.5%），亏钱效应主导，退潮空仓"
            }
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        dir.join("display.json"),
        serde_json::to_vec_pretty(&json!({
            "schema_version": 2,
            "rows": [
                {
                    "code": "601139.SH",
                    "name": "深圳燃气",
                    "industry": "供气供热",
                    "model_rank": 1,
                    "model_score": 1.0,
                    "raw_model_score": 1.526726
                },
                {
                    "code": "603855.SH",
                    "name": "华荣股份",
                    "industry": "专用机械",
                    "model_rank": 2,
                    "model_score": 0.9375,
                    "raw_model_score": 1.395188
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let run_fmt = |format: &str| {
        let bytes = Command::cargo_bin("stock-select-rs")
            .unwrap()
            .current_dir(temp.path())
            .env_remove("DUCKDB_PATH")
            .args([
                "show",
                "--method",
                "pbm",
                "--pick-date",
                "2026-12-01",
                "--runtime-root",
                temp.path().to_str().unwrap(),
                "--format",
                format,
            ])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        String::from_utf8(bytes).unwrap()
    };

    let table = run_fmt("table");
    assert!(table.contains("市场状态: 2026-12-01 PBM"));
    assert!(table.contains("环境分 16.94 (偏弱/weak)"));
    assert!(table.contains("退潮(ebb)"));
    assert!(table.contains("情绪说明: 全市场普跌"));
    assert!(table.contains("原分 / 归一"));
    assert!(table.contains("+1.5267 (1.000)"));
    assert!(table.contains("+1.3952 (0.938)"));
    assert!(!table.contains("LLM"));
    assert!(!table.contains('\t'));

    let tsv = run_fmt("tsv");
    let lines: Vec<&str> = tsv.lines().collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(
        lines[0],
        "1\t601139.SH\t深圳燃气\t供气供热\t+1.5267 (1.000)"
    );
    assert_eq!(
        lines[1],
        "2\t603855.SH\t华荣股份\t专用机械\t+1.3952 (0.938)"
    );
    assert_eq!(run_fmt("auto"), tsv);
}

#[test]
fn show_reads_legacy_v1_display_and_rejects_future_schema_version() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("select/2026-12-01.b2");
    std::fs::create_dir_all(&dir).unwrap();

    // 旧版 v1 display.json（含已退役 llm_* 字段）可向后兼容只读展示。
    std::fs::write(
        dir.join("display.json"),
        serde_json::to_vec_pretty(&json!({
            "schema_version": 1,
            "rows": [
                {
                    "code": "000001.SZ",
                    "name": "平安银行",
                    "industry": "银行",
                    "model_rank": 1,
                    "model_score": 0.9123,
                    "llm_action": "KEEP",
                    "llm_risk_flags": []
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let output = Command::cargo_bin("stock-select-rs")
        .unwrap()
        .current_dir(temp.path())
        .env_remove("DUCKDB_PATH")
        .args([
            "show",
            "--method",
            "b2",
            "--pick-date",
            "2026-12-01",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--format",
            "tsv",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    assert_eq!(
        String::from_utf8(output).unwrap(),
        "1\t000001.SZ\t平安银行\t银行\t0.912300\n"
    );

    // 超出支持上限（> 2）的 schema_version 必须显式拒绝。
    std::fs::write(
        dir.join("display.json"),
        serde_json::to_vec_pretty(&json!({
            "schema_version": 3,
            "rows": []
        }))
        .unwrap(),
    )
    .unwrap();
    let err = Command::cargo_bin("stock-select-rs")
        .unwrap()
        .current_dir(temp.path())
        .env_remove("DUCKDB_PATH")
        .args([
            "show",
            "--method",
            "b2",
            "--pick-date",
            "2026-12-01",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--format",
            "tsv",
        ])
        .assert()
        .failure()
        .get_output()
        .stderr
        .clone();
    assert!(
        String::from_utf8_lossy(&err).contains("unsupported artifact schema_version"),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&err)
    );
}

#[test]
fn show_recompute_ignores_existing_display_artifact_and_routes_to_run() {
    let temp = tempfile::tempdir().unwrap();
    let display_dir = temp.path().join("select/2026-05-25.b2");
    std::fs::create_dir_all(&display_dir).unwrap();
    std::fs::write(
        display_dir.join("display.json"),
        serde_json::to_vec_pretty(&json!({
            "schema_version": 2,
            "rows": [
                {"code": "000099.SZ", "name": "旧缓存", "model_rank": 1, "model_score": 0.7}
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    // Without DB, --recompute bypasses cached display.json and routes to run (which requires DUCKDB_PATH).
    Command::cargo_bin("stock-select-rs")
        .unwrap()
        .current_dir(temp.path())
        .env_remove("DUCKDB_PATH")
        .args([
            "show",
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
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(
            "DUCKDB_PATH is required; set it in .env or pass --duckdb-path.",
        ));

    // With explicit --candidates-path, --recompute overwrites stale cache and displays refreshed rows.
    write_linear_model_for_method(temp.path(), "pbm");
    let pbm_dir = temp.path().join("select/2026-05-25.pbm");
    std::fs::create_dir_all(&pbm_dir).unwrap();
    std::fs::write(
        pbm_dir.join("display.json"),
        serde_json::to_vec_pretty(&json!({
            "schema_version": 2,
            "rows": [
                {"code": "000099.SZ", "name": "旧缓存", "model_rank": 1, "model_score": 0.7}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let candidates_path = temp.path().join("candidates.json");
    std::fs::write(
        &candidates_path,
        serde_json::to_vec_pretty(&json!({
            "method": "pbm",
            "pick_date": "2026-05-25",
            "candidates": [
                {"code": "600335.SH", "name": "国机汽车", "close": 19.5, "turnover_n": 5000.0, "signal": "PBM"}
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
            "show",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-25",
            "--method",
            "pbm",
            "--candidates-path",
            candidates_path.to_str().unwrap(),
            "--environment-state",
            "strong",
            "--recompute",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "1\t600335.SH\t国机汽车\t-\t+19.5000 (1.000)\n",
        ));
}

#[test]
fn retired_review_list_subcommand_remains_rejected() {
    Command::cargo_bin("stock-select-rs")
        .unwrap()
        .args(["review-list", "--method", "b2", "--pick-date", "2026-12-01"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unrecognized subcommand"));
}
