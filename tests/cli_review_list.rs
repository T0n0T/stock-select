use assert_cmd::Command;
use predicates::prelude::*;
use serde_json::json;

#[test]
fn review_list_rejects_zero_limit() {
    let temp = tempfile::tempdir().unwrap();
    let display_dir = temp.path().join("select/2026-05-26.b2");
    std::fs::create_dir_all(&display_dir).unwrap();
    std::fs::write(
        display_dir.join("display.json"),
        serde_json::to_vec_pretty(&json!({
            "rows": [
                {"code": "000001.SZ", "name": "测试一", "model_rank": 1, "model_score": 0.8, "llm_action": null, "llm_risk_flags": []}
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path()).env_remove("DUCKDB_PATH");
    cmd.args([
        "review-list",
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
        "review-list limit must be greater than 0",
    ));
}

#[test]
fn review_list_accepts_positive_limit_with_artifact() {
    let temp = tempfile::tempdir().unwrap();
    let display_dir = temp.path().join("select/2026-05-26.b2");
    std::fs::create_dir_all(&display_dir).unwrap();
    std::fs::write(
        display_dir.join("display.json"),
        serde_json::to_vec_pretty(&json!({
            "rows": [
                {"code": "000001.SZ", "name": "测试一", "model_rank": 1, "model_score": 0.8, "llm_action": null, "llm_risk_flags": []}
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path()).env_remove("DUCKDB_PATH");
    cmd.args([
        "review-list",
        "--runtime-root",
        temp.path().to_str().unwrap(),
        "--pick-date",
        "2026-05-26",
        "--method",
        "b2",
        "--limit",
        "1",
    ])
    .assert()
    .success()
    .stdout(predicate::str::contains("000001.SZ"));
}

#[test]
fn review_list_uses_cached_display_without_connecting_to_duckdb() {
    let temp = tempfile::tempdir().unwrap();
    let display_dir = temp.path().join("select/2026-05-26.b2");
    std::fs::create_dir_all(&display_dir).unwrap();
    std::fs::write(
        display_dir.join("display.json"),
        serde_json::to_vec(&json!({
            "rows": [{"code":"000001.SZ", "model_rank":1, "model_score":0.8,
                "llm_action":null, "llm_risk_flags":[]}]
        }))
        .unwrap(),
    )
    .unwrap();

    Command::cargo_bin("stock-select-rs")
        .unwrap()
        .current_dir(temp.path())
        .env("DUCKDB_PATH", "/unavailable/duckdb.db")
        .args([
            "review-list",
            "--runtime-root",
            temp.path().to_str().unwrap(),
            "--pick-date",
            "2026-05-26",
            "--method",
            "b2",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("000001.SZ"));
}

#[test]
fn review_list_prefers_selection_display_artifact() {
    let temp = tempfile::tempdir().unwrap();
    let display_dir = temp.path().join("select/2026-05-25.b2");
    std::fs::create_dir_all(&display_dir).unwrap();
    std::fs::write(
        display_dir.join("display.json"),
        serde_json::to_vec_pretty(&json!({
            "rows": [
                {"code": "000002.SZ", "name": "测试二", "industry": "全国地产", "model_rank": 1, "model_score": 0.7, "llm_action": "KEEP", "llm_risk_flags": []},
                {"code": "000001.SZ", "name": "测试一", "model_rank": 2, "model_score": 0.6, "llm_action": "CAUTION", "llm_risk_flags": ["高位"]}
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.current_dir(temp.path()).env_remove("DUCKDB_PATH");
    cmd.args([
        "review-list",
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
    .stdout("1\t000002.SZ\t测试二\t全国地产\t0.700000\t↑\n");
}

#[test]
fn review_list_recompute_ignores_existing_display_artifact() {
    let temp = tempfile::tempdir().unwrap();
    let display_dir = temp.path().join("select/2026-05-25.b2");
    std::fs::create_dir_all(&display_dir).unwrap();
    std::fs::write(
        display_dir.join("display.json"),
        serde_json::to_vec_pretty(&json!({
            "rows": [
                {"code": "000099.SZ", "name": "旧缓存", "model_rank": 1, "model_score": 0.7, "llm_action": null, "llm_risk_flags": []}
            ]
        }))
        .unwrap(),
    )
    .unwrap();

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
            "--recompute",
        ])
        .assert()
        .failure()
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(
            "DUCKDB_PATH is required; set it in .env or pass --duckdb-path.",
        ));
}

#[test]
fn review_list_uses_old_default_runtime_root_when_omitted() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let runtime = home.join(".agents/skills/stock-select/runtime");
    let display_dir = runtime.join("select/2026-05-25.b2");
    std::fs::create_dir_all(&display_dir).unwrap();
    std::fs::write(
        display_dir.join("display.json"),
        serde_json::to_vec_pretty(&json!({
            "rows": [
                {"code": "000002.SZ", "name": "测试二", "model_rank": 1, "model_score": 0.7, "llm_action": null, "llm_risk_flags": []}
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
    cmd.env("HOME", &home)
        .current_dir(temp.path())
        .args(["review-list", "--pick-date", "2026-05-25", "--method", "b2"])
        .assert()
        .success()
        .stdout("1\t000002.SZ\t测试二\t-\t0.700000\t-\n");
}

#[test]
fn scm_review_list_fifth_column_keeps_entry_tier_separate_from_llm_and_marks_old_cache() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("select/2026-11-20.scm");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("display.json"),
        serde_json::to_vec(&json!({"rows": [
            {"code":"000001.SZ","name":"测试一","industry":"银行","model_rank":1,"model_score":1.0,
             "raw_model_score":0.1,"llm_action":"REJECT","llm_risk_flags":[],
             "entry_assessment":{"action":"open","reason":"分数与环境通过","research":true,
               "gate":{"open_min_score":0.0,"discard_below_score":-0.2,"top_n":3}}},
            {"code":"000002.SZ","name":"旧缓存","industry":"地产","model_rank":2,"model_score":0.9,
             "llm_action":null,"llm_risk_flags":[]},
            {"code":"000003.SZ","name":"历史日期","industry":"地产","model_rank":3,"model_score":0.8,
             "raw_model_score":0.228483,"llm_action":"CAUTION","llm_risk_flags":[],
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
            "review-list",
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
    assert_eq!(lines[0].split('\t').nth(4).unwrap(), "开仓 | +0.100000");
    assert!(lines[0].ends_with("\t↓"));
    assert_eq!(lines[1].split('\t').nth(4).unwrap(), "观察 | 缺失");
    assert_eq!(lines[2].split('\t').nth(4).unwrap(), "观察 | +0.228483");
    assert!(lines[2].ends_with("\t→"));
}

#[test]
fn review_list_can_select_aligned_table_or_tsv_from_cached_display() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("select/2026-11-20.scm");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("display.json"), serde_json::to_vec(&json!({"rows":[{
        "code":"688775.SH", "name":"影石创新", "industry":"消费电子", "model_rank":1,
        "raw_model_score":0.228483, "entry_assessment":{"action":"observe", "reason":"日期早于校准完成"},
        "llm_action":"KEEP", "llm_risk_flags":[]
    }]})).unwrap()).unwrap();
    let output = |format: &str| {
        let bytes = Command::cargo_bin("stock-select-rs")
            .unwrap()
            .current_dir(temp.path())
            .env_remove("DUCKDB_PATH")
            .args([
                "review-list",
                "--method",
                "scm",
                "--pick-date",
                "2026-11-20",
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
    let table = output("table");
    assert!(table.starts_with("排名  代码"));
    assert!(table.contains("观察 | +0.228483"));
    assert!(!table.contains('\t'));
    let tsv = output("tsv");
    assert_eq!(
        tsv,
        "1\t688775.SH\t影石创新\t消费电子\t观察 | +0.228483\t↑\n"
    );
    assert_eq!(output("auto"), tsv);
}

#[test]
fn review_list_table_displays_market_context_and_raw_score_while_tsv_stays_clean() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("select/2026-12-01.pbm");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("run.json"),
        serde_json::to_vec_pretty(&json!({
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
            "rows": [
                {
                    "code": "601139.SH",
                    "name": "深圳燃气",
                    "industry": "供气供热",
                    "model_rank": 1,
                    "model_score": 1.0,
                    "raw_model_score": 1.526726,
                    "llm_action": null,
                    "llm_risk_flags": []
                },
                {
                    "code": "603855.SH",
                    "name": "华荣股份",
                    "industry": "专用机械",
                    "model_rank": 2,
                    "model_score": 0.9375,
                    "raw_model_score": 1.395188,
                    "llm_action": "KEEP",
                    "llm_risk_flags": []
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
                "review-list",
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
    assert!(!table.contains('\t'));

    let tsv = run_fmt("tsv");
    let lines: Vec<&str> = tsv.lines().collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(
        lines[0],
        "1\t601139.SH\t深圳燃气\t供气供热\t+1.5267 (1.000)\t-"
    );
    assert_eq!(
        lines[1],
        "2\t603855.SH\t华荣股份\t专用机械\t+1.3952 (0.938)\t↑"
    );
    assert_eq!(run_fmt("auto"), tsv);
}

#[test]
fn review_list_reads_legacy_display_artifact_and_rejects_future_schema_version() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("select/2026-12-01.b2");
    std::fs::create_dir_all(&dir).unwrap();

    // 旧版无 schema_version 的 display.json 可正常读取。
    std::fs::write(
        dir.join("display.json"),
        serde_json::to_vec_pretty(&json!({
            "rows": [
                {
                    "code": "000001.SZ",
                    "name": "平安银行",
                    "industry": "银行",
                    "model_rank": 1,
                    "model_score": 0.9123,
                    "llm_action": null,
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
            "review-list",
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
    assert!(String::from_utf8(output).unwrap().contains("000001.SZ"));

    // 超出支持上限的 schema_version 必须显式拒绝。
    std::fs::write(
        dir.join("display.json"),
        serde_json::to_vec_pretty(&json!({
            "schema_version": 99,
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
            "review-list",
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
