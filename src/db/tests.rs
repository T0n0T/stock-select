//! Unit tests for the live `db` submodules.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use duckdb_neo::{
    Parameters,
    environment::{Environment, StorageLocation},
    instance::{AttachBuilder, Instance},
};

use super::client::{DuckDbConnection, DuckDbParameter, inline_quack_parameters, open_duckdb};
use super::mapper::*;
use super::preflight::*;
use super::repository::*;
use super::sql::*;
use crate::config::resolve_db_check_tables;
use crate::model::{InstrumentInfo, MarketDataset};

#[test]
fn index_source_contract_covers_every_technical_and_asof_field() {
    for (source, table, expected_excluded) in [
        (
            "idx",
            "index_idx_factor_pro",
            vec![
                "ts_code",
                "trade_date",
                "open",
                "high",
                "low",
                "close",
                "pre_close",
                "change",
                "vol",
                "amount",
            ],
        ),
        (
            "calc_daily_indicators",
            "calc_daily_indicators",
            vec!["source_dataset", "ts_code", "trade_date", "calc_version"],
        ),
        (
            "calc_daily_czsc_structure",
            "calc_daily_czsc_structure",
            vec!["source_dataset", "ts_code", "trade_date", "calc_version"],
        ),
        (
            "calc_daily_rolling_factors",
            "calc_daily_rolling_factors",
            vec![
                "source_dataset",
                "ts_code",
                "trade_date",
                "calc_version",
                "volume_ma5",
                "volume_ma20",
            ],
        ),
    ] {
        let mut excluded = crate::db::preflight::db_native_factor_source_columns(table)
            .into_iter()
            .filter(|field| context_factor_policy(source, field).is_none())
            .collect::<Vec<_>>();
        excluded.sort();
        let mut expected = expected_excluded;
        expected.sort();
        assert_eq!(excluded, expected, "unreviewed source fields in {table}");
    }
    assert_eq!(
        context_factor_policy("idx", "xsii_td1_bfq")
            .unwrap()
            .transform,
        ContextFactorTransform::ToClosePct
    );
}

#[test]
fn czsc_context_keeps_direction_status_and_dates_without_future_information() {
    let mut factors = BTreeMap::new();
    let payload = r#"{"trade_date":"2026-11-20","weekly_status":"ok","weekly_last_bi_direction":"down","weekly_last_bi_start_date":"2026-11-02","weekly_last_bi_end_date":"2026-11-13","weekly_recent_peak_date":"2026-11-23","monthly_status":null}"#;
    add_numeric_context_payload(
        &mut factors,
        "sw_l2_main_index",
        "calc_daily_czsc_structure",
        payload,
        true,
        0.0,
        Some(100.0),
        None,
    )
    .unwrap();
    let key = |field: &str| format!("sw_l2_main_index_calc_daily_czsc_structure_{field}");
    assert_eq!(factors.get(&key("weekly_status_code")), Some(&4.0));
    assert_eq!(
        factors.get(&key("weekly_last_bi_direction_code")),
        Some(&-1.0)
    );
    assert_eq!(
        factors.get(&key("weekly_last_bi_start_age_calendar_days")),
        Some(&18.0)
    );
    assert_eq!(
        factors.get(&key("weekly_last_bi_duration_calendar_days")),
        Some(&11.0)
    );
    assert!(!factors.contains_key(&key("weekly_recent_peak_age_calendar_days")));
    assert!(!factors.contains_key(&key("monthly_status_code")));
    let columns = db_native_index_context_factor_columns();
    assert!(factors.keys().all(|key| columns.contains(key)));
    let mut nonmember = BTreeMap::new();
    add_numeric_context_payload(
        &mut nonmember,
        "market_index_sse50",
        "calc_daily_czsc_structure",
        payload,
        false,
        0.0,
        Some(100.0),
        None,
    )
    .unwrap();
    assert!(nonmember.values().all(|value| *value == 0.0));
}

#[test]
fn stock_czsc_multiperiod_projection_executes_every_source_field_and_preserves_nulls() {
    let generated_projection =
        crate::db::sql::StockCacheQueryBuilder::czsc_multiperiod_projection();
    let projection = generated_projection
        .split("-- czsc multiperiod begin")
        .nth(1)
        .unwrap()
        .split("-- czsc multiperiod end")
        .next()
        .unwrap()
        .trim()
        .trim_end_matches(',');
    let client = open_duckdb(":memory:").unwrap();
    for present in [true, false] {
        let source =
            crate::db::preflight::db_native_factor_source_columns("calc_daily_czsc_structure")
                .into_iter()
                .map(|field| {
                    let value = if field.ends_with("_date") {
                        "DATE '2026-11-02'"
                    } else if field.ends_with("_status") {
                        "'ok'::VARCHAR"
                    } else if field.ends_with("_direction") {
                        "'down'::VARCHAR"
                    } else if field.ends_with("_complete")
                        || field.ends_with("_valid")
                        || field.ends_with("_missing")
                    {
                        "false"
                    } else if field.ends_with("_count")
                        || [
                            "_high", "_low", "_mid", "_zg", "_zd", "_zz", "_open", "_close",
                        ]
                        .iter()
                        .any(|suffix| field.ends_with(suffix))
                    {
                        "10.0"
                    } else {
                        "'fixture'::VARCHAR"
                    };
                    if present {
                        format!("{value} AS {field}")
                    } else {
                        format!("CASE WHEN false THEN {value} END AS {field}")
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
        let query = format!("SELECT {projection} FROM (SELECT {source}) c");
        let rows = client.query_rows(&query, &[]).unwrap();
        for period in ["weekly", "monthly"] {
            let get = |field: &str| {
                optional_option_f64(&rows[0], &format!("_czsc_{period}_{field}")).unwrap()
            };
            assert_eq!(
                get("snapshot_available"),
                Some(if present { 1.0 } else { 0.0 })
            );
            assert_eq!(get("period_complete"), present.then_some(0.0));
            assert_eq!(get("status_code"), present.then_some(4.0));
            assert_eq!(get("last_bi_direction_code"), present.then_some(-1.0));
            for (field, _) in rows[0]
                .columns
                .iter()
                .filter(|(field, _)| field.starts_with(&format!("_czsc_{period}_")))
            {
                if !field.ends_with("snapshot_available") {
                    assert_eq!(
                        optional_option_f64(&rows[0], field).unwrap().is_some(),
                        present,
                        "{field}"
                    );
                }
            }
        }
    }
}

#[test]
fn stock_multiperiod_projection_and_training_inputs_are_not_silently_dropped() {
    let columns = db_native_pick_date_factor_columns();
    let extras_query = StockCacheQueryBuilder::pick_date_extras_query();
    for period in ["weekly", "monthly"] {
        for field in [
            "snapshot_available",
            "period_complete",
            "status_code",
            "last_bi_start_day",
            "post_peak_first_bear_close",
        ] {
            let key = format!("_czsc_{period}_{field}");
            assert!(columns.contains(&key), "{key}");
            assert!(extras_query.contains(&format!("AS {key}")), "{key}");
        }
        for component in ["k", "d", "j"] {
            let key = format!("kdj_{period}_{component}");
            assert!(columns.contains(&key), "{key}");
        }
    }
    assert!(columns.contains(&"_czsc_period_complete".to_string()));
}

#[test]
fn quack_parameters_preserve_sql_literals_comments_and_identifiers() {
    let sql = concat!(
        r#"SELECT $1, $2, $3, '$1', "ident$2", $$ $3 $$, "#,
        r#"$body$ $1 $body$, E'escaped \' $1', foo$1, "#,
        "/* $1 /* $2 */ $3 */ -- $2\n$1"
    );
    let parameters = [
        DuckDbParameter::Text("汉字 O'Brien".into()),
        DuckDbParameter::TextList(vec!["a'b".into(), "x".into()]),
        DuckDbParameter::Date(NaiveDate::from_ymd_opt(2026, 6, 1).unwrap()),
    ];
    let expected = concat!(
        r#"SELECT '汉字 O''Brien', CAST(['a''b', 'x'] AS VARCHAR[]), DATE '2026-06-01', "#,
        r#"'$1', "ident$2", $$ $3 $$, $body$ $1 $body$, "#,
        r#"E'escaped \' $1', foo$1, /* $1 /* $2 */ $3 */ -- $2"#,
        "\n'汉字 O''Brien'"
    );
    assert_eq!(inline_quack_parameters(sql, &parameters).unwrap(), expected);
}

#[test]
fn quack_parameters_validate_missing_null_and_empty_list_values() {
    assert!(inline_quack_parameters("SELECT $2", &[DuckDbParameter::Text("x".into())]).is_err());
    assert!(inline_quack_parameters("SELECT $0", &[DuckDbParameter::Text("x".into())]).is_err());
    assert!(inline_quack_parameters("SELECT $1", &[DuckDbParameter::Text("a\0b".into())]).is_err());
    assert_eq!(
        inline_quack_parameters("SELECT $1", &[DuckDbParameter::TextList(vec![])]).unwrap(),
        "SELECT CAST([] AS VARCHAR[])"
    );
}

#[test]
fn quack_float_list_parameters_use_double_precision_and_reject_non_finite_values() {
    for (values, expected) in [
        (
            vec![-1.25, 0.0, 2.5],
            "SELECT CAST([-1.25e0, 0e0, 2.5e0] AS DOUBLE[])",
        ),
        (vec![], "SELECT CAST([] AS DOUBLE[])"),
    ] {
        assert_eq!(
            inline_quack_parameters("SELECT $1", &[DuckDbParameter::FloatList(values)]).unwrap(),
            expected,
        );
    }
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(
            inline_quack_parameters("SELECT $1", &[DuckDbParameter::FloatList(vec![value])])
                .is_err()
        );
    }
}

#[test]
fn native_duckdb_binds_double_list_parameters() {
    let client = open_duckdb(":memory:").unwrap();
    let rows = client
        .query_map(
            "SELECT unnest($1::DOUBLE[]) AS value",
            &[DuckDbParameter::FloatList(vec![-1.25, 0.0, 2.5])],
            |row| row.try_get::<f64>("value"),
        )
        .unwrap();
    assert_eq!(rows, [-1.25, 0.0, 2.5]);
}

#[test]
fn live_dea_pctile_counts_today_and_uses_asof_history_when_available() {
    let client = open_duckdb(":memory:").unwrap();
    client.execute_batch(
        "CREATE TABLE stock_stk_factor_pro(ts_code VARCHAR, trade_date DATE, macd_dea_qfq DOUBLE);
         INSERT INTO stock_stk_factor_pro VALUES
             ('A', '2020-01-02', -2), ('A', '2023-01-02', -2), ('A', '2023-01-03', 2),
             ('A', '2023-01-04', -2), ('A', '2023-01-05', NULL),
             ('B', '2023-01-02', 1), ('B', '2023-01-03', 2);"
    ).unwrap();
    let date = NaiveDate::from_ymd_opt(2023, 1, 4).unwrap();
    let targets = [("B".into(), 1.0), ("A".into(), 0.0), ("C".into(), -5.0)];
    let pctiles = query_daily_macd_dea_pctiles(&client, &targets, date).unwrap();
    assert_eq!(
        pctiles,
        BTreeMap::from([
            ("A".into(), 0.75),
            ("B".into(), 2.0 / 3.0),
            ("C".into(), 1.0)
        ])
    );

    client
        .execute_batch(
            "CREATE TABLE calc_daily_indicators(
             ts_code VARCHAR, trade_date DATE, source_dataset VARCHAR, calc_version VARCHAR,
             daily_macd_dea_asof DOUBLE
         );
         INSERT INTO calc_daily_indicators VALUES
             ('A', '2023-01-02', 'stock_stk_factor_pro', 'v3-macd-kdj-czsc-1', 1),
             ('A', '2023-01-03', 'stock_stk_factor_pro', 'v3-macd-kdj-czsc-1', NULL),
             ('A', '2023-01-03', 'stock_stk_factor_pro', 'older', -2);",
        )
        .unwrap();
    let pctiles = query_daily_macd_dea_pctiles(&client, &targets, date).unwrap();
    assert_eq!(
        pctiles,
        BTreeMap::from([
            ("A".into(), 0.5),
            ("B".into(), 2.0 / 3.0),
            ("C".into(), 1.0)
        ])
    );
}

#[test]
fn repository_index_history_falls_back_to_index_factors_and_prefers_daily_index() {
    let client = open_duckdb(":memory:").unwrap();
    client
        .execute_batch(
            "CREATE TABLE index_idx_factor_pro AS
         SELECT '399303.SZ' AS ts_code, DATE '2026-12-07' AS trade_date, 10.0 AS open,
                12.0 AS high, 9.0 AS low, 11.0 AS close, 100.0 AS vol;",
        )
        .unwrap();
    let date = NaiveDate::from_ymd_opt(2026, 12, 7).unwrap();
    assert_eq!(
        query_index_history(&client, "399303.SZ", date, date).unwrap()[0].close,
        11.0
    );

    client
        .execute_batch(
            "CREATE TABLE daily_index AS
         SELECT * REPLACE (10.5 AS close) FROM index_idx_factor_pro;",
        )
        .unwrap();
    assert_eq!(
        query_index_history(&client, "399303.SZ", date, date).unwrap()[0].close,
        10.5
    );
}

fn security_identity_fixture() -> DuckDbConnection {
    let client = open_duckdb(":memory:").unwrap();
    client
        .query_rows(
            "CREATE TABLE stock_stk_factor_pro AS
             SELECT code AS ts_code, DATE '2023-02-01' + i::INTEGER AS trade_date,
                    10.0 + i AS open, 11.0 + i AS high, 9.0 + i AS low,
                    10.5 + i AS close, 1000.0 + i AS vol
             FROM range(25) t(i), (VALUES ('831445.BJ'), ('920445.BJ')) c(code)",
            &[],
        )
        .unwrap();
    client
}

#[test]
fn security_identity_filters_verified_old_codes_before_screening() {
    let client = security_identity_fixture();
    // A suffix collision is a different security and must survive.
    client
        .query_rows(
            "INSERT INTO stock_stk_factor_pro
             SELECT '834445.BJ', trade_date, open + 1, high + 1, low + 1, close + 1, vol
             FROM stock_stk_factor_pro WHERE ts_code = '831445.BJ'",
            &[],
        )
        .unwrap();
    let query = canonical_daily_window_query(
        &client,
        "SELECT s.ts_code FROM stock_stk_factor_pro s WHERE true",
    )
    .unwrap();
    let rows = client
        .query_map(&query, &[], |row| row.try_get::<String>("ts_code"))
        .unwrap();
    assert_eq!(rows.len(), 50);
    assert!(!rows.iter().any(|code| code == "831445.BJ"));
    assert!(rows.iter().any(|code| code == "834445.BJ"));
}

#[test]
fn security_identity_accepts_volume_precision_rounding_after_exact_bar_verification() {
    let client = security_identity_fixture();
    client.query_rows(
            "UPDATE stock_stk_factor_pro SET vol = vol + 0.25 WHERE ts_code = '831445.BJ' AND trade_date = DATE '2023-02-01'", &[],
        ).unwrap();
    assert!(
        canonical_daily_window_query(
            &client,
            "SELECT s.ts_code FROM stock_stk_factor_pro s WHERE true"
        )
        .is_ok()
    );
}

#[test]
fn security_identity_rejects_ambiguity_and_inconsistent_or_incomplete_history() {
    for mutation in [
        "INSERT INTO stock_stk_factor_pro SELECT '920999.BJ', trade_date, open, high, low, close, vol FROM stock_stk_factor_pro WHERE ts_code = '920445.BJ'",
        "UPDATE stock_stk_factor_pro SET close = close + 1 WHERE ts_code = '920445.BJ' AND trade_date = DATE '2023-02-01'",
        "DELETE FROM stock_stk_factor_pro WHERE ts_code = '920445.BJ' AND trade_date = DATE '2023-02-01'",
        "UPDATE stock_stk_factor_pro SET vol = vol + 2 WHERE ts_code = '920445.BJ' AND trade_date = DATE '2023-02-01'",
    ] {
        let client = security_identity_fixture();
        client.query_rows(mutation, &[]).unwrap();
        assert!(
            canonical_daily_window_query(
                &client,
                "SELECT s.ts_code FROM stock_stk_factor_pro s WHERE true"
            )
            .is_err(),
            "{mutation}"
        );
    }
}

#[test]
fn db_native_daily_window_query_maps_stock_cache_contract_fields() {
    for fragment in [
        "SELECT $1::date AS start_date, $2::date AS end_date",
        "FROM {{stock_stk_factor_pro}} s",
        "s.close_qfq::double precision AS _source_close_qfq",
        "s.adj_factor::double precision AS adj_factor",
        "s.trade_date BETWEEN (SELECT start_date FROM query_params) AND (SELECT end_date FROM query_params)",
        "s.open::double precision AS open",
        "s.high::double precision AS high",
        "s.low::double precision AS low",
        "s.close::double precision AS close",
        "s.vol::double precision AS vol",
        "s.amount::double precision AS amount",
        "s.turnover_rate::double precision AS turnover_rate",
        "LEFT JOIN {{calc_daily_czsc_structure}} c",
        "c.ts_code = s.ts_code",
        "c.trade_date = s.trade_date",
        "c.calc_version = 'v3-macd-kdj-czsc-1'",
        "c.daily_source_bar_valid",
        "c.daily_available_finished_bi_count",
        "c.daily_last_bi_direction",
        "c.daily_latest_zs_zg",
        "c.daily_latest_zs_zd",
        "c.daily_latest_zs_zz",
        "c.daily_recent_peak_high",
        "c.daily_post_peak_first_bear_open",
    ] {
        assert!(
            DB_NATIVE_DAILY_WINDOW_QUERY.contains(fragment),
            "missing {fragment}"
        );
    }
    for fragment in [
        "stock_moneyflow_recent",
        "index_market_base AS",
        "calc_daily_indicators",
        "calc_daily_rolling_factors",
        "stock_daily_left_peak",
        "kdj_k_qfq",
        "large_net_amount_to_amount_pct",
        "market_sse_ret5_pct",
    ] {
        assert!(
            !DB_NATIVE_DAILY_WINDOW_QUERY.contains(fragment),
            "main prepared stock window should not contain pick-date extra fragment {fragment}"
        );
    }
    assert!(!DB_NATIVE_DAILY_WINDOW_QUERY.contains("left_peak_qfq_v1"));
    assert!(
        !DB_NATIVE_DAILY_WINDOW_QUERY.contains("ORDER BY s.ts_code"),
        "main DB-native window should not force a database sort; Rust prepare_rows sorts per symbol"
    );
    for fragment in [
        "s.open_qfq::double precision AS open",
        "s.high_qfq::double precision AS high",
        "s.low_qfq::double precision AS low",
        "s.close_qfq::double precision AS close",
    ] {
        assert!(
            !DB_NATIVE_DAILY_WINDOW_QUERY.contains(fragment),
            "the source query should keep raw OHLC and use close_qfq only as a reference: {fragment}"
        );
    }
}

#[test]
fn db_native_daily_window_keeps_raw_ohlc_and_qfq_reference_for_alignment() {
    assert!(DB_NATIVE_DAILY_WINDOW_QUERY.contains("s.close::double precision AS close"));
    assert!(
        DB_NATIVE_DAILY_WINDOW_QUERY.contains("s.close_qfq::double precision AS _source_close_qfq")
    );
    assert!(DB_NATIVE_FACTOR_COLUMNS.contains(&"_source_close_qfq"));
}

#[test]
fn db_native_row_keeps_only_a_finite_qfq_close_reference() {
    for source_close_qfq in [None, Some(f64::NAN), Some(12.5)] {
        let mapped = db_native_market_row_from_values(DbNativeDailyRow {
            ts_code: "000001.SZ".to_string(),
            trade_date: NaiveDate::from_ymd_opt(2026, 1, 30).unwrap(),
            open: 10.0,
            high: 11.0,
            low: 9.0,
            close: 10.0,
            adj_factor: Some(1.0),
            vol: 100.0,
            turnover_rate: None,
            db_factors: BTreeMap::from([("_source_close_qfq".to_string(), source_close_qfq)]),
        })
        .unwrap();
        if source_close_qfq.is_some_and(f64::is_finite) {
            assert_eq!(
                mapped.db_factors.get("_source_close_qfq"),
                source_close_qfq.as_ref()
            );
        } else {
            assert!(!mapped.db_factors.contains_key("_source_close_qfq"));
        }
    }
}

#[test]
fn stk_factor_pro_projection_reads_nullable_qfq_source_values() {
    use crate::factors::stk_factor_pro::SOURCE_COLUMNS;
    let projection = DB_NATIVE_PICK_DATE_EXTRAS_QUERY
        .split("-- stk_factor_pro begin")
        .nth(1)
        .expect("pick-date query must load the extended snapshot")
        .split("-- stk_factor_pro end")
        .next()
        .unwrap()
        .trim()
        .trim_end_matches(',');
    let client = open_duckdb(":memory:").unwrap();
    let fixture = SOURCE_COLUMNS
        .iter()
        .map(|name| {
            let value = match *name {
                "close_qfq" => "20.0",
                "atr_qfq" => "1.0",
                "mfi_qfq" => "62.5",
                _ => "NULL",
            };
            format!("{value}::DOUBLE AS {name}")
        })
        .collect::<Vec<_>>()
        .join(", ");
    let query = format!("SELECT {projection} FROM (SELECT {fixture}) s");
    let rows = client.query_rows(&query, &[]).unwrap();
    assert_eq!(rows.len(), 1);
    for name in SOURCE_COLUMNS {
        let value = optional_option_f64(&rows[0], &format!("_stk_{name}")).unwrap();
        let expected = match *name {
            "close_qfq" => Some(20.0),
            "atr_qfq" => Some(1.0),
            "mfi_qfq" => Some(62.5),
            _ => None,
        };
        assert_eq!(value, expected, "{name}");
    }
}

#[test]
fn db_native_pick_date_extras_query_maps_wide_db_native_factors() {
    for fragment in [
        "WHERE s.trade_date = $1",
        "s.kdj_k_qfq::double precision AS kdj_k_qfq",
        "s.kdj_d_qfq::double precision AS kdj_d_qfq",
        "s.dmi_adxr_qfq::double precision AS dmi_adxr_qfq",
        "s.dmi_pdi_qfq::double precision - s.dmi_mdi_qfq::double precision AS dmi_pdi_mdi_spread_qfq",
        "s.dmi_adx_qfq::double precision - s.dmi_adxr_qfq::double precision AS dmi_adx_adxr_gap_qfq",
        "s.trix_qfq::double precision AS trix_qfq",
        "FROM {{stock_moneyflow}} f",
        "LEFT JOIN stock_moneyflow_recent smf",
        "smf.net_mf_amount AS stock_mf_net_amount",
        "smf.buy_lg_amount AS stock_mf_buy_lg_amount",
        "THEN smf.buy_lg_amount / (s.amount / 10.0) * 100.0",
        "THEN smf.buy_md_amount / (s.amount / 10.0) * 100.0",
        "THEN smf.buy_sm_amount / (s.amount / 10.0) * 100.0",
        "WHEN s.amount IS NOT NULL AND s.amount != 0 AND smf.net_mf_amount IS NOT NULL",
        "THEN smf.net_mf_amount / (s.amount / 10.0) * 100.0",
        "LEFT JOIN {{calc_daily_indicators}} a",
        "LEFT JOIN {{calc_daily_rolling_factors}} r",
        "a.calc_version = 'v3-macd-kdj-czsc-1'",
        "a.daily_macd_hist_x2_asof::double precision / 2.0 AS macd_daily_hist",
        "a.weekly_macd_hist_x2_asof::double precision / 2.0 AS macd_weekly_hist",
        "a.monthly_macd_hist_x2_asof::double precision / 2.0 AS macd_monthly_hist",
        "r.calc_version = 'v3-macd-kdj-czsc-1'",
        "r.position_90d::double precision AS rolling_position_90d",
        "r.close_to_20d_max_close_pct::double precision AS close_to_20d_max_close_pct",
    ] {
        assert!(
            DB_NATIVE_PICK_DATE_EXTRAS_QUERY.contains(fragment),
            "missing {fragment}"
        );
    }
    for legacy_fragment in [
        "index_market_base",
        "market_sse_ret5_pct",
        "market_cn2000_ret5_pct",
        "market_broad_ret5_pct",
        "000001.SH",
        "399303.SZ",
        "stock_moneyflow_ths",
    ] {
        assert!(!DB_NATIVE_PICK_DATE_EXTRAS_QUERY.contains(legacy_fragment));
    }
    assert!(!DB_NATIVE_PICK_DATE_EXTRAS_QUERY.contains("stock_daily_left_peak"));
    assert!(!DB_NATIVE_PICK_DATE_EXTRAS_QUERY.contains("left_peak_"));
    assert!(!DB_NATIVE_PICK_DATE_EXTRAS_QUERY.contains("prev_hist"));
    assert!(
        !DB_NATIVE_PICK_DATE_FACTOR_COLUMNS
            .iter()
            .any(|column| column.ends_with("_prev_hist"))
    );
    assert!(!DB_NATIVE_PICK_DATE_EXTRAS_QUERY.contains("s.kdj_j_qfq"));
    assert!(DB_NATIVE_PICK_DATE_EXTRAS_QUERY.contains("CASE"));
    assert!(
        DB_NATIVE_PICK_DATE_EXTRAS_QUERY
            .contains("WHEN s.kdj_k_qfq IS NOT NULL AND s.kdj_d_qfq IS NOT NULL")
    );
    assert!(DB_NATIVE_PICK_DATE_EXTRAS_QUERY.contains(
        "THEN 3.0 * s.kdj_k_qfq::double precision - 2.0 * s.kdj_d_qfq::double precision"
    ));
    for factor in [
        "amount",
        "kdj_k_qfq",
        "dmi_adx_qfq",
        "trix_qfq",
        "stock_mf_net_amount",
        "large_net_amount_to_amount_pct",
        "mid_net_amount_to_amount_pct",
        "small_net_amount_to_amount_pct",
        "net_mf_amount_to_amount_pct",
        "tushare_macd_qfq",
        "macd_weekly_hist",
        "close_to_20d_max_close_pct",
    ] {
        assert!(
            DB_NATIVE_PICK_DATE_FACTOR_COLUMNS.contains(&factor),
            "missing pick-date factor column {factor}"
        );
    }
}

#[test]
fn db_native_daily_window_query_uses_requested_prepared_range() {
    let query_head = DB_NATIVE_DAILY_WINDOW_QUERY
        .split("current_sw_membership AS")
        .next()
        .expect("query should define main stock window first");

    assert!(query_head.contains("SELECT $1::date AS start_date, $2::date AS end_date"));
    assert!(query_head.contains(
            "s.trade_date BETWEEN (SELECT start_date FROM query_params) AND (SELECT end_date FROM query_params)"
        ));
    assert!(!query_head.contains("LIMIT 252"));
}

#[test]
fn db_native_queries_consume_all_relation_placeholders() {
    let plan = crate::db::preflight::plan_from_inspections(&BTreeMap::new());

    for query in [
        DB_NATIVE_DAILY_WINDOW_QUERY,
        DB_NATIVE_PICK_DATE_EXTRAS_QUERY,
        DB_NATIVE_PREVIOUS_MONTH_MACD_QUERY,
        DB_NATIVE_SW_L2_EXTRAS_QUERY,
    ] {
        let adapted = plan.adapt_query(query);
        assert!(!adapted.contains("{{"), "unresolved relation placeholder");
    }
}

#[test]
fn db_module_no_longer_exposes_legacy_daily_market_loader() {
    let source = include_str!("mod.rs")
        .split("#[cfg(test)]")
        .next()
        .unwrap_or_default();

    assert!(!source.contains("const DAILY_WINDOW_QUERY"));
    assert!(!source.contains("pub fn fetch_daily_window"));
    assert!(!source.contains("DB_NATIVE_COVERAGE_PROBE_QUERY"));
    assert!(!source.contains("probe_db_native_coverage"));
}

#[test]
fn db_native_index_context_joins_asof_weights_and_factor_payloads() -> anyhow::Result<()> {
    let client = open_duckdb(":memory:")?;
    client.execute_batch(
            "CREATE TABLE stock_stk_factor_pro (ts_code VARCHAR, trade_date DATE, pct_chg DOUBLE);
             CREATE TABLE index_weight (index_code VARCHAR, con_code VARCHAR, trade_date DATE, weight DOUBLE);
             CREATE TABLE index_idx_factor_pro (ts_code VARCHAR, trade_date DATE, close DOUBLE, pct_change DOUBLE, macd_bfq DOUBLE);
             CREATE TABLE calc_daily_indicators (source_dataset VARCHAR, ts_code VARCHAR, trade_date DATE, calc_version VARCHAR, daily_macd_dif_asof DOUBLE, daily_macd_hist_x2_asof DOUBLE, weekly_kdj_k_asof DOUBLE);
             CREATE TABLE calc_daily_rolling_factors (source_dataset VARCHAR, ts_code VARCHAR, trade_date DATE, calc_version VARCHAR, position_90d DOUBLE);
             CREATE TABLE calc_daily_czsc_structure (source_dataset VARCHAR, ts_code VARCHAR, trade_date DATE, calc_version VARCHAR, daily_recent_bi_count INTEGER);
             CREATE TABLE index_sw_member (ts_code VARCHAR, l2_code VARCHAR, in_date DATE, out_date DATE);
             CREATE TABLE calc_daily_industry_moneyflow (source_dataset VARCHAR, industry_code VARCHAR, trade_date DATE, stock_count BIGINT, main_net_amount DOUBLE, net_mf_amount DOUBLE, calc_version VARCHAR);
             INSERT INTO stock_stk_factor_pro VALUES
               ('000001.SZ', DATE '2026-02-10', 1.1), ('000002.SZ', DATE '2026-02-10', -1.0),
               ('000003.SZ', DATE '2026-02-10', 0.4);
             INSERT INTO index_weight VALUES
               ('000016.SH', '000001.SZ', DATE '2026-02-01', 1.3),
               ('000016.SH', '000002.SZ', DATE '2026-02-01', 0.9),
               ('000016.SH', '000001.SZ', DATE '2026-02-05', 1.6),
               ('000016.SH', '000001.SZ', DATE '2026-02-15', 1.9),
               ('000016.SH', '000003.SZ', DATE '2026-02-05', 0.0),
               ('000300.SH', '000001.SZ', DATE '2026-02-05', 2.5),
               ('399303.SZ', '000001.SZ', DATE '2026-02-05', 0.8),
               ('399006.SZ', '000001.SZ', DATE '2026-02-05', 1.2),
               ('899050.BJ', '000001.SZ', DATE '2026-02-05', 3.0);
             INSERT INTO index_idx_factor_pro VALUES
               ('000016.SH', DATE '2026-02-10', 10.0, 0.8, 2.0),
               ('000905.SH', DATE '2026-02-10', 10.0, 0.7, 3.0),
               ('000688.SH', DATE '2026-02-10', 10.0, 0.6, 4.0),
               ('930050.CSI', DATE '2026-02-10', 10.0, 0.5, 5.0),
               ('000922.CSI', DATE '2026-02-10', 10.0, 0.4, 6.0),
               ('000300.SH', DATE '2026-02-10', 10.0, 0.3, 7.0),
               ('399303.SZ', DATE '2026-02-10', 10.0, 0.2, 8.0),
               ('399006.SZ', DATE '2026-02-10', 10.0, 0.1, 9.0),
               ('899050.BJ', DATE '2026-02-10', 10.0, 0.0, 10.0),
               ('801100.SI', DATE '2026-02-10', 10.0, 1.0, 0.5),
               ('801200.SI', DATE '2026-02-10', 2.0, 2.0, 0.8);
             INSERT INTO calc_daily_indicators VALUES
               ('index_idx_factor_pro', '000016.SH', DATE '2026-02-10', 'v3-macd-kdj-czsc-1', 0.75, 0.4, 66.0),
               ('index_idx_factor_pro', '801200.SI', DATE '2026-02-10', 'v3-macd-kdj-czsc-1', 0.25, 0.2, 54.0);
             INSERT INTO calc_daily_rolling_factors VALUES
               ('index_idx_factor_pro', '000016.SH', DATE '2026-02-10', 'v3-macd-kdj-czsc-1', 0.7);
             INSERT INTO calc_daily_czsc_structure VALUES
               ('index_idx_factor_pro', '000016.SH', DATE '2026-02-10', 'v3-macd-kdj-czsc-1', 8);
             INSERT INTO index_sw_member VALUES
               ('000001.SZ', '801100.SI', DATE '2026-01-01', NULL),
               ('000001.SZ', '801200.SI', DATE '2026-02-01', NULL);
             INSERT INTO calc_daily_industry_moneyflow VALUES
               ('stock_moneyflow', '801200.SI', DATE '2026-02-10', 4, 12.0, 20.0, 'sw2021-l2-v1');",
        )?;
    let query = [
        ("{{stock_stk_factor_pro}}", "stock_stk_factor_pro"),
        ("{{index_weight}}", "index_weight"),
        ("{{index_idx_factor_pro}}", "index_idx_factor_pro"),
        ("{{calc_daily_indicators}}", "calc_daily_indicators"),
        (
            "{{calc_daily_rolling_factors}}",
            "calc_daily_rolling_factors",
        ),
        ("{{calc_daily_czsc_structure}}", "calc_daily_czsc_structure"),
        ("{{index_sw_member}}", "index_sw_member"),
        (
            "{{calc_daily_industry_moneyflow}}",
            "calc_daily_industry_moneyflow",
        ),
    ]
    .into_iter()
    .fold(
        DB_NATIVE_SW_L2_EXTRAS_QUERY.to_string(),
        |query, (placeholder, table)| query.replace(placeholder, table),
    );
    let date = NaiveDate::from_ymd_opt(2026, 2, 10).unwrap();
    let mut rows = ["000001.SZ", "000002.SZ", "000003.SZ"]
        .into_iter()
        .map(|ts_code| {
            db_native_market_row_from_values(DbNativeDailyRow {
                ts_code: ts_code.to_string(),
                trade_date: date,
                open: 10.0,
                high: 10.0,
                low: 10.0,
                close: 10.0,
                adj_factor: Some(1.0),
                vol: 1.0,
                turnover_rate: Some(1.0),
                db_factors: BTreeMap::new(),
            })
        })
        .collect::<anyhow::Result<Vec<_>>>()?;

    merge_sw_l2_extras(&client, &query, date, &mut rows)?;

    assert_eq!(rows.len(), 3);
    let member = rows.iter().find(|row| row.ts_code == "000001.SZ").unwrap();
    assert_eq!(member.db_factors["market_index_sse50_member_flag"], 1.0);
    assert_eq!(member.db_factors["market_index_sse50_weight_pct"], 1.6);
    assert_eq!(
        member.db_factors["market_index_sse50_idx_macd_bfq_to_close_pct"],
        20.0
    );
    assert_eq!(
        member.db_factors["market_index_sse50_weighted_idx_macd_bfq_to_close_pct"],
        0.32
    );
    assert!(
            (member.db_factors
                ["market_index_sse50_calc_daily_indicators_daily_macd_dif_asof_to_close_pct"]
                - 7.5)
                .abs()
                < 1e-12
        );
    assert!(
            (member.db_factors["market_index_sse50_weighted_calc_daily_indicators_daily_macd_hist_asof_to_close_pct"]
                - 0.032)
                .abs()
                < 1e-12
        );
    assert_eq!(
        member.db_factors["market_index_sse50_calc_daily_indicators_daily_macd_hist_asof_to_close_pct"],
        2.0
    );
    assert!(
        (member.db_factors["market_index_sse50_weighted_calc_daily_rolling_factors_position_90d"]
            - 0.0112)
            .abs()
            < 1e-12
    );
    for (alias, weight, macd) in [
        ("csi300", 2.5, 7.0),
        ("guozheng2000", 0.8, 8.0),
        ("chinext", 1.2, 9.0),
        ("bse50", 3.0, 10.0),
    ] {
        assert_eq!(
            member.db_factors[&format!("market_index_{alias}_member_flag")],
            1.0
        );
        assert_eq!(
            member.db_factors[&format!("market_index_{alias}_weight_pct")],
            weight
        );
        assert_eq!(
            member.db_factors[&format!("market_index_{alias}_idx_macd_bfq_to_close_pct")],
            macd * 10.0
        );
        assert_eq!(
            member.db_factors[&format!("market_index_{alias}_weighted_idx_macd_bfq_to_close_pct")],
            macd * 10.0 * weight / 100.0
        );
    }
    assert_eq!(member.db_factors["sw_l2_membership_current_flag"], 1.0);
    assert_eq!(
        member.db_factors["sw_l2_main_index_idx_macd_bfq_to_close_pct"],
        40.0
    );
    assert_eq!(member.db_factors["sw_l2_main_net_amount_per_stock"], 3.0);
    assert_eq!(
        member.db_factors["sw_l2_main_moneyflow_net_mf_amount_per_stock"],
        5.0
    );
    assert!((member.db_factors["stock_vs_sw_l2_main_pct_change"] + 0.9).abs() < 1e-12);
    assert!(
        !member
            .db_factors
            .contains_key("sw_l2_main_moneyflow_buy_lg_amount")
    );

    let non_member = rows.iter().find(|row| row.ts_code == "000002.SZ").unwrap();
    assert_eq!(non_member.db_factors["market_index_sse50_member_flag"], 0.0);
    assert_eq!(non_member.db_factors["market_index_sse50_weight_pct"], 0.0);
    assert_eq!(
        non_member.db_factors["market_index_sse50_idx_macd_bfq_to_close_pct"],
        0.0
    );
    assert_eq!(
        non_member.db_factors["market_index_sse50_weighted_idx_macd_bfq_to_close_pct"],
        0.0
    );
    assert_eq!(non_member.db_factors["sw_l2_membership_current_flag"], 0.0);

    let zero_weight_member = rows.iter().find(|row| row.ts_code == "000003.SZ").unwrap();
    assert_eq!(
        zero_weight_member.db_factors["market_index_sse50_member_flag"],
        1.0
    );
    assert_eq!(
        zero_weight_member.db_factors["market_index_sse50_weight_pct"],
        0.0
    );
    assert_eq!(
        zero_weight_member.db_factors["market_index_sse50_idx_macd_bfq_to_close_pct"],
        20.0
    );
    assert_eq!(
        zero_weight_member.db_factors["market_index_sse50_weighted_idx_macd_bfq_to_close_pct"],
        0.0
    );

    client.execute_batch(
            "INSERT INTO stock_stk_factor_pro VALUES ('000004.SZ', DATE '2020-01-03', 0.2);
             INSERT INTO index_idx_factor_pro VALUES ('000016.SH', DATE '2020-01-03', 11.0, 0.1, 11.0);",
        )?;
    let before_weight_history_date = NaiveDate::from_ymd_opt(2020, 1, 3).unwrap();
    let mut before_weight_history = vec![db_native_market_row_from_values(DbNativeDailyRow {
        ts_code: "000004.SZ".to_string(),
        trade_date: before_weight_history_date,
        open: 10.0,
        high: 10.0,
        low: 10.0,
        close: 10.0,
        adj_factor: Some(1.0),
        vol: 1.0,
        turnover_rate: Some(1.0),
        db_factors: BTreeMap::new(),
    })?];
    merge_sw_l2_extras(
        &client,
        &query,
        before_weight_history_date,
        &mut before_weight_history,
    )?;
    let before_weight_history = &before_weight_history[0].db_factors;
    assert_eq!(before_weight_history["market_index_sse50_member_flag"], 0.0);
    assert_eq!(before_weight_history["market_index_sse50_weight_pct"], 0.0);
    assert_eq!(
        before_weight_history["market_index_sse50_idx_macd_bfq_to_close_pct"],
        0.0
    );
    assert_eq!(before_weight_history["market_index_bse50_member_flag"], 0.0);
    assert_eq!(before_weight_history["market_index_bse50_weight_pct"], 0.0);
    assert!(!before_weight_history.contains_key("market_index_bse50_idx_macd_bfq"));
    Ok(())
}

#[test]
fn db_native_factor_queries_use_sw_l2_and_full_index_derivatives() {
    for fragment in [
        "FROM {{index_weight}} w",
        "max(w.trade_date) AS snapshot_date",
        "w.trade_date <= $1",
        "('000016.SH', 'sse50')",
        "('000905.SH', 'csi500')",
        "('000688.SH', 'sci50')",
        "('930050.CSI', 'csi_a50')",
        "('000922.CSI', 'csi_dividend')",
        "('000300.SH', 'csi300')",
        "('399303.SZ', 'guozheng2000')",
        "('399006.SZ', 'chinext')",
        "('899050.BJ', 'bse50')",
        "to_json(i)",
        "to_json(a)",
        "to_json(r)",
        "to_json(c)",
        "to_json(mf)",
        "s.trade_date >= m.in_date",
        "m.out_date IS NULL OR s.trade_date < m.out_date",
        "a.source_dataset = 'index_idx_factor_pro'",
        "a.calc_version = 'v3-macd-kdj-czsc-1'",
        "mf.source_dataset = 'stock_moneyflow'",
        "mf.calc_version = 'sw2021-l2-v1'",
    ] {
        assert!(
            DB_NATIVE_SW_L2_EXTRAS_QUERY.contains(fragment),
            "missing {fragment}"
        );
    }
    assert!(!DB_NATIVE_SW_L2_EXTRAS_QUERY.contains("000001.SH"));
    assert!(DB_NATIVE_SW_L2_EXTRAS_QUERY.contains("399303.SZ"));
    assert!(!DB_NATIVE_PICK_DATE_EXTRAS_QUERY.contains("000001.SH"));
    assert!(!DB_NATIVE_PICK_DATE_EXTRAS_QUERY.contains("399303.SZ"));
    assert!(!DB_NATIVE_SW_L2_EXTRAS_QUERY.contains("stock_moneyflow_ths"));
    assert!(!DB_NATIVE_SW_L2_EXTRAS_QUERY.contains("index_moneyflow_cnt_ths"));

    let factor_columns = db_native_index_context_factor_columns();
    assert!(
        factor_columns.len() < 2200,
        "unexpectedly wide index context: {}",
        factor_columns.len()
    );
    for factor in [
        "market_index_sse50_member_flag",
        "market_index_sse50_weight_pct",
        "market_index_sse50_idx_macd_bfq_to_close_pct",
        "market_index_sse50_weighted_idx_macd_bfq_to_close_pct",
        "market_index_sse50_calc_daily_indicators_daily_macd_dif_asof_to_close_pct",
        "market_index_csi300_member_flag",
        "market_index_csi300_weight_pct",
        "market_index_guozheng2000_idx_macd_bfq_to_close_pct",
        "market_index_chinext_weighted_idx_macd_bfq_to_close_pct",
        "market_index_bse50_calc_daily_czsc_structure_daily_recent_bi_count",
        "market_index_csi_dividend_calc_daily_indicators_weekly_kdj_k_asof",
        "sw_l2_main_index_idx_xsii_td4_bfq_to_close_pct",
        "sw_l2_main_index_calc_daily_rolling_factors_position_90d",
        "sw_l2_main_moneyflow_net_lg_amount_per_stock",
    ] {
        assert!(
            factor_columns.iter().any(|column| column == factor),
            "missing {factor}"
        );
    }
    assert!(DB_NATIVE_SW_L2_FACTOR_COLUMNS.contains(&"sw_l2_main_net_amount_per_stock"));
    assert!(
        !factor_columns
            .iter()
            .any(|column| column == "market_index_sse50_idx_close")
    );
    assert!(
        !factor_columns
            .iter()
            .any(|column| column == "market_index_sse50_weighted_idx_kdj_k_bfq")
    );
    assert!(
        !factor_columns
            .iter()
            .any(|column| column == "sw_l2_main_moneyflow_buy_lg_amount")
    );
    assert_eq!(
        factor_columns
            .iter()
            .filter(|column| column.contains("_weighted_"))
            .count(),
        INDEX_BENCHMARKS.len() * 4 + 4
    );
    assert!(
        !factor_columns
            .iter()
            .any(|column| column.contains("000016.SH"))
    );
}

#[test]
fn db_native_moneyflow_queries_use_current_sources_and_units() {
    assert!(DB_NATIVE_PICK_DATE_EXTRAS_QUERY.contains("FROM {{stock_moneyflow}} f"));
    assert!(DB_NATIVE_PICK_DATE_EXTRAS_QUERY.contains("LEFT JOIN stock_moneyflow_recent smf"));
    assert!(DB_NATIVE_SW_L2_EXTRAS_QUERY.contains("{{calc_daily_industry_moneyflow}}"));
    assert!(DB_NATIVE_SW_L2_EXTRAS_QUERY.contains("{{index_sw_member}}"));
    assert!(DB_NATIVE_SW_L2_EXTRAS_QUERY.contains("FROM {{index_weight}} w"));
    assert!(DB_NATIVE_SW_L2_EXTRAS_QUERY.contains("w.con_code = s.ts_code"));
    assert!(DB_NATIVE_SW_L2_EXTRAS_QUERY.contains("m.ts_code = s.ts_code"));
    assert!(DB_NATIVE_SW_L2_EXTRAS_QUERY.contains("s.trade_date >= m.in_date"));
    assert!(
        DB_NATIVE_SW_L2_EXTRAS_QUERY.contains("m.out_date IS NULL OR s.trade_date < m.out_date")
    );
    assert!(DB_NATIVE_SW_L2_EXTRAS_QUERY.contains("mf.industry_code = m.industry_code"));
    assert!(DB_NATIVE_SW_L2_EXTRAS_QUERY.contains("mf.source_dataset = 'stock_moneyflow'"));
    assert!(!DB_NATIVE_SW_L2_EXTRAS_QUERY.contains("stock_moneyflow_ths"));
    assert!(!DB_NATIVE_SW_L2_EXTRAS_QUERY.contains("index_moneyflow_cnt_ths"));
    assert!(DB_NATIVE_PICK_DATE_EXTRAS_QUERY.contains("s.amount / 10.0"));
}

#[test]
fn resolve_previous_trade_date_query_uses_stock_cache_trade_dates() {
    for fragment in [
        "SELECT max(trade_date) AS trade_date",
        "FROM stock_stk_factor_pro",
        "WHERE trade_date < $1",
    ] {
        assert!(
            PREVIOUS_TRADE_DATE_QUERY.contains(fragment),
            "missing {fragment}"
        );
    }
    assert!(!PREVIOUS_TRADE_DATE_QUERY.contains("daily_market"));
    assert!(!PREVIOUS_TRADE_DATE_QUERY.contains("postgres://"));
    assert!(!PREVIOUS_TRADE_DATE_QUERY.contains("postgres://"));
    assert!(!PREVIOUS_TRADE_DATE_QUERY.contains("postgresql://"));
}

#[test]
fn stock_period_macd_state_query_reads_completed_period_states_only() {
    for fragment in [
        "FROM calc_indicator_state p",
        "p.period_type = 'daily' AND p.period_end_date < $2",
        "p.period_type = 'weekly' AND p.period_end_date < date_trunc('week', $2::date)::date",
        "p.period_type = 'monthly' AND p.period_end_date < date_trunc('month', $2::date)::date",
        "p.calc_version = 'v3-macd-kdj-czsc-1'",
        "p.macd_period_count IS NOT NULL",
        "ORDER BY p.ts_code, p.period_type, p.period_end_date DESC",
    ] {
        assert!(
            STOCK_PERIOD_MACD_STATE_QUERY.contains(fragment),
            "missing {fragment}"
        );
    }
    assert!(!STOCK_PERIOD_MACD_STATE_QUERY.contains("daily_asof"));
    assert!(!STOCK_PERIOD_MACD_STATE_QUERY.contains("calc_daily_indicators"));
    assert!(!STOCK_PERIOD_MACD_STATE_QUERY.contains("postgres://"));
    assert!(!STOCK_PERIOD_MACD_STATE_QUERY.contains("postgres://"));
    assert!(!STOCK_PERIOD_MACD_STATE_QUERY.contains("postgresql://"));
}

#[test]
fn instrument_info_queries_keep_stock_and_industry_scans_separate() {
    for fragment in [
        "WITH requested AS",
        "SELECT unnest($1::text[]) AS ts_code",
        "LEFT JOIN stock_basic s ON s.ts_code = r.ts_code",
        "NULLIF(trim(s.name), '') AS name",
    ] {
        assert!(
            STOCK_BASIC_INFO_QUERY.contains(fragment),
            "missing {fragment}"
        );
    }
    assert!(!STOCK_BASIC_INFO_QUERY.contains("index_sw_member"));
    for fragment in [
        "WITH requested AS",
        "JOIN index_sw_member m ON m.ts_code = r.ts_code",
        "m.l2_name AS industry",
        "m.out_date IS NULL",
    ] {
        assert!(
            SW_L2_INDUSTRY_QUERY.contains(fragment),
            "missing {fragment}"
        );
    }
    assert!(!SW_L2_INDUSTRY_QUERY.contains("stock_basic"));
    assert!(!SW_L2_INDUSTRY_QUERY.contains("index_ths"));
    assert!(!SW_L2_INDUSTRY_QUERY.contains("index_sw_l2_member"));
}

#[test]
fn czsc_history_reads_only_requested_symbols_and_trading_days_before_pick_date()
-> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("history.duckdb");
    let path = path.to_str().unwrap();
    let environment = Environment::new()?;
    let instance = Instance::new(&environment)?;
    instance.attach(
        AttachBuilder::new(StorageLocation::OnDisk(path.to_owned()))
            .options([("read_only", "false")])
            .make_default(),
    )?;
    let connection = instance.connect()?;
    let execute = |sql| connection.execute(sql, Parameters::None).map(|_| ());
    let previous = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
    let off_calendar = previous.succ_opt().unwrap();
    let pick = off_calendar.succ_opt().unwrap();
    let symbols = ["000001.SZ".into()];
    let repository = MarketRepository::new(path);

    execute("CREATE TABLE stock_stk_factor_pro (ts_code VARCHAR, trade_date DATE)")?;
    assert!(
        repository
            .fetch_stock_qfq_ohlc_history(&symbols, pick)?
            .is_empty()
    );
    execute(
        "CREATE OR REPLACE TABLE stock_stk_factor_pro AS SELECT * FROM (VALUES
        ('000001.SZ', DATE '2026-06-03', 30.0, 31.0, 29.0, 30.0, 24.0),
        ('000001.SZ', DATE '2026-06-02', 20.0, 21.0, 19.0, 20.0, 16.0),
        ('000002.SZ', DATE '2026-06-01', 50.0, 51.0, 49.0, 50.0, 40.0),
        ('000001.SZ', DATE '2026-06-01', 10.0, 11.0, 9.0, NULL, 8.0)
    ) AS s(ts_code, trade_date, open_qfq, high_qfq, low_qfq, close_qfq, close)",
    )?;
    assert_eq!(
        repository.fetch_stock_raw_closes(&symbols, previous, previous)?,
        vec![("000001.SZ".into(), previous, 8.0)]
    );
    assert_eq!(
        repository.fetch_trade_calendar()?,
        vec![previous, off_calendar, pick]
    );
    assert_eq!(
        repository.fetch_stock_qfq_ohlc_history(&symbols, pick)?["000001.SZ"]
            .iter()
            .map(|bar| bar.trade_date)
            .collect::<Vec<_>>(),
        vec![previous, off_calendar]
    );

    execute(
        "CREATE TABLE cache_trade_calendar AS SELECT * FROM
        (VALUES (DATE '2026-06-03'), (DATE '2026-06-01')) AS c(trade_date)",
    )?;
    assert_eq!(repository.fetch_trade_calendar()?, vec![previous, pick]);
    let bars = repository.fetch_stock_qfq_ohlc_history(&symbols, pick)?;
    assert_eq!(bars.len(), 1);
    assert_eq!(
        bars["000001.SZ"],
        [stock_cache::calc::czsc::OhlcBar {
            trade_date: previous,
            open: Some(10.0),
            high: Some(11.0),
            low: Some(9.0),
            close: None,
        }]
    );
    Ok(())
}

#[test]
fn fetch_instrument_info_combines_names_and_sw_industries() {
    let temp = tempfile::tempdir().unwrap();
    let db_path = temp.path().join("instrument-info.duckdb");
    let stock_basic_csv = temp.path().join("stock-basic.csv");
    let sw_member_csv = temp.path().join("sw-member.csv");
    std::fs::write(&stock_basic_csv, "ts_code,name\n000001.SZ,平安银行\n").unwrap();
    std::fs::write(
        &sw_member_csv,
        "ts_code,l2_name,in_date,out_date\n000001.SZ,银行,2020-01-01,\n",
    )
    .unwrap();

    let environment = Environment::new().unwrap();
    let instance = Instance::new(&environment).unwrap();
    instance
        .attach(
            AttachBuilder::new(StorageLocation::OnDisk(
                db_path.to_string_lossy().into_owned(),
            ))
            .options([("read_only", "false")])
            .make_default(),
        )
        .unwrap();
    let connection = instance.connect().unwrap();
    connection
        .execute(
            &format!(
                "CREATE VIEW stock_basic AS SELECT * FROM read_csv_auto('{}')",
                stock_basic_csv.display(),
            ),
            Parameters::None,
        )
        .unwrap();
    connection
            .execute(
                &format!(
                    "CREATE VIEW index_sw_member AS SELECT * FROM read_csv('{}', columns={{'ts_code':'VARCHAR','l2_name':'VARCHAR','in_date':'DATE','out_date':'DATE'}})",
                    sw_member_csv.display(),
                ),
                Parameters::None,
            )
            .unwrap();

    let instruments =
        fetch_instrument_info(db_path.to_str().unwrap(), &["000001.SZ".to_string()]).unwrap();

    assert_eq!(
        instruments.get("000001.SZ"),
        Some(&InstrumentInfo {
            name: Some("平安银行".to_string()),
            industry: Some("银行".to_string()),
        })
    );
}

#[test]
fn db_native_fixture_row_maps_stock_cache_values_to_market_row() {
    let trade_date = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();
    let row = DbNativeDailyRow {
        ts_code: "000001.SZ".to_string(),
        trade_date,
        open: 10.1,
        high: 10.8,
        low: 9.9,
        close: 10.5,
        adj_factor: Some(1.25),
        vol: 123456.0,
        turnover_rate: Some(2.5),
        db_factors: [
            ("kdj_k_qfq".to_string(), Some(61.0)),
            ("kdj_d_qfq".to_string(), Some(52.0)),
            ("kdj_j_qfq".to_string(), Some(79.0)),
            ("dmi_adxr_qfq".to_string(), Some(22.0)),
            ("dmi_adx_qfq".to_string(), Some(25.0)),
            ("dmi_pdi_qfq".to_string(), Some(31.0)),
            ("dmi_mdi_qfq".to_string(), Some(19.0)),
            ("dmi_pdi_mdi_spread_qfq".to_string(), Some(12.0)),
            ("dmi_adx_adxr_gap_qfq".to_string(), Some(3.0)),
            ("wr_qfq".to_string(), Some(-12.5)),
            ("mtm_qfq".to_string(), Some(1.8)),
            ("roc_qfq".to_string(), Some(4.2)),
            ("trix_qfq".to_string(), Some(0.35)),
            ("obv_qfq".to_string(), Some(123456.0)),
            ("vr_qfq".to_string(), Some(135.0)),
            ("psy_qfq".to_string(), Some(66.7)),
            ("bias1_qfq".to_string(), Some(2.4)),
            ("macd_daily_dif".to_string(), Some(0.42)),
            ("macd_daily_dea".to_string(), Some(0.30)),
            ("macd_daily_hist".to_string(), Some(0.12)),
            ("macd_weekly_hist".to_string(), Some(0.34)),
            ("macd_monthly_hist".to_string(), Some(-0.08)),
            ("rolling_ma25_qfq".to_string(), Some(10.2)),
            ("rolling_position_90d".to_string(), Some(0.72)),
            ("close_to_20d_max_close_pct".to_string(), Some(-1.8)),
            ("rolling_range_compression_20d".to_string(), Some(0.16)),
            ("_czsc_snapshot_available".to_string(), Some(1.0)),
            ("_czsc_status_code".to_string(), Some(4.0)),
            ("_czsc_recent_peak_high".to_string(), Some(11.8)),
            ("_czsc_post_peak_first_bear_open".to_string(), Some(11.2)),
            ("sw_l2_membership_current_flag".to_string(), Some(1.0)),
            ("sw_l2_main_sector_rank".to_string(), Some(3.0)),
            ("sw_l2_main_pct_change".to_string(), Some(2.4)),
            ("sw_l2_main_net_amount_per_stock".to_string(), Some(1.2)),
            ("sw_l2_main_limit_up_count".to_string(), Some(8.0)),
            ("sw_l2_main_limit_days".to_string(), Some(2.0)),
            ("sw_l2_main_limit_pct_chg".to_string(), Some(5.6)),
            ("sw_l2_main_limit_rank".to_string(), Some(4.0)),
            ("sw_l2_main_macd_daily_hist".to_string(), Some(0.06)),
            ("sw_l2_sector_count".to_string(), Some(4.0)),
            ("sw_l2_best_pct_change".to_string(), Some(3.1)),
            ("sw_l2_avg_pct_change".to_string(), Some(1.7)),
            ("sw_l2_best_net_buy_amount".to_string(), Some(2.2)),
            ("sw_l2_avg_net_buy_amount".to_string(), Some(1.1)),
            ("sw_l2_best_net_sell_amount".to_string(), Some(0.9)),
            ("sw_l2_avg_net_sell_amount".to_string(), Some(0.4)),
            ("sw_l2_best_limit_up_count".to_string(), Some(12.0)),
            ("sw_l2_avg_limit_up_count".to_string(), Some(6.0)),
            ("sw_l2_any_limit_up_sector_flag".to_string(), Some(1.0)),
            ("sw_l2_limit_up_sector_count".to_string(), Some(3.0)),
            ("sw_l2_limit_up_sector_ratio".to_string(), Some(0.75)),
            ("sw_l2_best_limit_days".to_string(), Some(3.0)),
            ("sw_l2_best_limit_pct_chg".to_string(), Some(7.8)),
            ("sw_l2_avg_limit_pct_chg".to_string(), Some(4.9)),
            ("sw_l2_best_limit_rank".to_string(), Some(2.0)),
            ("stock_vs_sw_l2_main_pct_change".to_string(), Some(0.8)),
            ("stock_vs_sw_l2_avg_pct_change".to_string(), Some(1.5)),
            ("stock_env_sector_ret5_pct".to_string(), Some(6.2)),
            ("stock_env_sector_ret20_pct".to_string(), Some(12.4)),
            ("stock_env_sector_ma20_bias_pct".to_string(), Some(3.3)),
            ("stock_env_sector_vs_broad_ret5_pct".to_string(), Some(4.8)),
            ("stock_env_sector_vs_broad_ret20_pct".to_string(), Some(9.6)),
            ("stock_env_style_ret5_spread_pct".to_string(), Some(0.6)),
            (
                "stock_env_market_sector_ret5_sum_pct".to_string(),
                Some(7.6),
            ),
            ("stock_env_market_score".to_string(), Some(1.05)),
            ("stock_env_sector_score".to_string(), Some(3.4)),
            ("stock_env_alignment_score".to_string(), Some(1.0)),
            ("stock_env_limit_heat_score".to_string(), Some(1.75)),
            ("stock_env_overall_score".to_string(), Some(2.05)),
            ("stock_mf_net_amount".to_string(), Some(900.0)),
            ("stock_mf_net_d5_amount".to_string(), Some(1500.0)),
            ("stock_mf_buy_lg_amount".to_string(), Some(500.0)),
            ("stock_mf_buy_lg_amount_rate".to_string(), Some(5.0)),
            ("stock_mf_buy_md_amount".to_string(), Some(250.0)),
            ("stock_mf_buy_md_amount_rate".to_string(), Some(2.5)),
            ("stock_mf_buy_sm_amount".to_string(), Some(-100.0)),
            ("stock_mf_buy_sm_amount_rate".to_string(), Some(-1.0)),
            ("large_net_amount_to_amount_pct".to_string(), Some(1.5)),
            ("mid_net_amount_to_amount_pct".to_string(), Some(0.75)),
            ("small_net_amount_to_amount_pct".to_string(), Some(-0.3)),
            ("net_mf_amount_to_amount_pct".to_string(), Some(2.7)),
            ("market_sse_ret5_pct".to_string(), Some(1.1)),
            ("market_sse_ret20_pct".to_string(), Some(2.2)),
            ("market_sse_ma20_bias_pct".to_string(), Some(0.3)),
            ("market_sse_volatility20_pct".to_string(), Some(0.9)),
            ("market_cn2000_ret5_pct".to_string(), Some(1.7)),
            ("market_cn2000_ret20_pct".to_string(), Some(3.4)),
            ("market_cn2000_ma20_bias_pct".to_string(), Some(0.6)),
            ("market_cn2000_volatility20_pct".to_string(), Some(1.3)),
            ("market_broad_ret5_pct".to_string(), Some(1.4)),
            ("market_broad_ret20_pct".to_string(), Some(2.8)),
            ("market_broad_ma20_bias_pct".to_string(), Some(0.45)),
            ("market_broad_volatility20_pct".to_string(), Some(1.1)),
            ("ignored_nan".to_string(), Some(f64::NAN)),
            ("ignored_null".to_string(), None),
        ]
        .into_iter()
        .collect(),
    };

    let mapped = db_native_market_row_from_values(row).unwrap();

    assert_eq!(mapped.ts_code, "000001.SZ");
    assert_eq!(mapped.trade_date, trade_date);
    assert_eq!(mapped.open, 10.1);
    assert_eq!(mapped.high, 10.8);
    assert_eq!(mapped.low, 9.9);
    assert_eq!(mapped.close, 10.5);
    assert_eq!(mapped.vol, 123456.0);
    assert_eq!(mapped.turnover_rate, Some(2.5));
    assert_eq!(mapped.adj_factor, Some(1.25));
    assert_eq!(mapped.db_factors["kdj_k_qfq"], 61.0);
    assert_eq!(mapped.db_factors["kdj_d_qfq"], 52.0);
    assert_eq!(mapped.db_factors["kdj_j_qfq"], 79.0);
    assert_eq!(mapped.db_factors["dmi_adxr_qfq"], 22.0);
    assert_eq!(mapped.db_factors["dmi_adx_qfq"], 25.0);
    assert_eq!(mapped.db_factors["dmi_pdi_qfq"], 31.0);
    assert_eq!(mapped.db_factors["dmi_mdi_qfq"], 19.0);
    assert_eq!(mapped.db_factors["dmi_pdi_mdi_spread_qfq"], 12.0);
    assert_eq!(mapped.db_factors["dmi_adx_adxr_gap_qfq"], 3.0);
    assert_eq!(mapped.db_factors["wr_qfq"], -12.5);
    assert_eq!(mapped.db_factors["mtm_qfq"], 1.8);
    assert_eq!(mapped.db_factors["roc_qfq"], 4.2);
    assert_eq!(mapped.db_factors["trix_qfq"], 0.35);
    assert_eq!(mapped.db_factors["obv_qfq"], 123456.0);
    assert_eq!(mapped.db_factors["vr_qfq"], 135.0);
    assert_eq!(mapped.db_factors["psy_qfq"], 66.7);
    assert_eq!(mapped.db_factors["bias1_qfq"], 2.4);
    assert_eq!(mapped.db_factors["macd_daily_dif"], 0.42);
    assert_eq!(mapped.db_factors["macd_daily_dea"], 0.30);
    assert_eq!(mapped.db_factors["macd_daily_hist"], 0.12);
    assert_eq!(mapped.db_factors["macd_weekly_hist"], 0.34);
    assert_eq!(mapped.db_factors["macd_monthly_hist"], -0.08);
    assert_eq!(mapped.db_factors["rolling_ma25_qfq"], 10.2);
    assert_eq!(mapped.db_factors["rolling_position_90d"], 0.72);
    assert_eq!(mapped.db_factors["close_to_20d_max_close_pct"], -1.8);
    assert_eq!(mapped.db_factors["rolling_range_compression_20d"], 0.16);
    assert_eq!(mapped.db_factors["_czsc_snapshot_available"], 1.0);
    assert_eq!(mapped.db_factors["_czsc_status_code"], 4.0);
    assert_eq!(mapped.db_factors["_czsc_recent_peak_high"], 11.8);
    assert_eq!(mapped.db_factors["_czsc_post_peak_first_bear_open"], 11.2);
    assert_eq!(mapped.db_factors["sw_l2_membership_current_flag"], 1.0);
    assert_eq!(mapped.db_factors["sw_l2_main_sector_rank"], 3.0);
    assert_eq!(mapped.db_factors["sw_l2_main_pct_change"], 2.4);
    assert_eq!(mapped.db_factors["sw_l2_main_net_amount_per_stock"], 1.2);
    assert_eq!(mapped.db_factors["sw_l2_main_limit_up_count"], 8.0);
    assert_eq!(mapped.db_factors["sw_l2_main_limit_days"], 2.0);
    assert_eq!(mapped.db_factors["sw_l2_main_limit_pct_chg"], 5.6);
    assert_eq!(mapped.db_factors["sw_l2_main_limit_rank"], 4.0);
    assert_eq!(mapped.db_factors["sw_l2_main_macd_daily_hist"], 0.06);
    assert_eq!(mapped.db_factors["sw_l2_sector_count"], 4.0);
    assert_eq!(mapped.db_factors["sw_l2_best_pct_change"], 3.1);
    assert_eq!(mapped.db_factors["sw_l2_avg_pct_change"], 1.7);
    assert_eq!(mapped.db_factors["sw_l2_best_net_buy_amount"], 2.2);
    assert_eq!(mapped.db_factors["sw_l2_avg_net_buy_amount"], 1.1);
    assert_eq!(mapped.db_factors["sw_l2_best_net_sell_amount"], 0.9);
    assert_eq!(mapped.db_factors["sw_l2_avg_net_sell_amount"], 0.4);
    assert_eq!(mapped.db_factors["sw_l2_best_limit_up_count"], 12.0);
    assert_eq!(mapped.db_factors["sw_l2_avg_limit_up_count"], 6.0);
    assert_eq!(mapped.db_factors["sw_l2_any_limit_up_sector_flag"], 1.0);
    assert_eq!(mapped.db_factors["sw_l2_limit_up_sector_count"], 3.0);
    assert_eq!(mapped.db_factors["sw_l2_limit_up_sector_ratio"], 0.75);
    assert_eq!(mapped.db_factors["sw_l2_best_limit_days"], 3.0);
    assert_eq!(mapped.db_factors["sw_l2_best_limit_pct_chg"], 7.8);
    assert_eq!(mapped.db_factors["sw_l2_avg_limit_pct_chg"], 4.9);
    assert_eq!(mapped.db_factors["sw_l2_best_limit_rank"], 2.0);
    assert_eq!(mapped.db_factors["stock_vs_sw_l2_main_pct_change"], 0.8);
    assert_eq!(mapped.db_factors["stock_vs_sw_l2_avg_pct_change"], 1.5);
    assert_eq!(mapped.db_factors["stock_env_sector_ret5_pct"], 6.2);
    assert_eq!(mapped.db_factors["stock_env_sector_ret20_pct"], 12.4);
    assert_eq!(mapped.db_factors["stock_env_sector_ma20_bias_pct"], 3.3);
    assert_eq!(mapped.db_factors["stock_env_sector_vs_broad_ret5_pct"], 4.8);
    assert_eq!(
        mapped.db_factors["stock_env_sector_vs_broad_ret20_pct"],
        9.6
    );
    assert_eq!(mapped.db_factors["stock_env_style_ret5_spread_pct"], 0.6);
    assert_eq!(
        mapped.db_factors["stock_env_market_sector_ret5_sum_pct"],
        7.6
    );
    assert_eq!(mapped.db_factors["stock_env_market_score"], 1.05);
    assert_eq!(mapped.db_factors["stock_env_sector_score"], 3.4);
    assert_eq!(mapped.db_factors["stock_env_alignment_score"], 1.0);
    assert_eq!(mapped.db_factors["stock_env_limit_heat_score"], 1.75);
    assert_eq!(mapped.db_factors["stock_env_overall_score"], 2.05);
    assert_eq!(mapped.db_factors["stock_mf_net_amount"], 900.0);
    assert_eq!(mapped.db_factors["stock_mf_net_d5_amount"], 1500.0);
    assert_eq!(mapped.db_factors["stock_mf_buy_lg_amount"], 500.0);
    assert_eq!(mapped.db_factors["stock_mf_buy_lg_amount_rate"], 5.0);
    assert_eq!(mapped.db_factors["stock_mf_buy_md_amount"], 250.0);
    assert_eq!(mapped.db_factors["stock_mf_buy_md_amount_rate"], 2.5);
    assert_eq!(mapped.db_factors["stock_mf_buy_sm_amount"], -100.0);
    assert_eq!(mapped.db_factors["stock_mf_buy_sm_amount_rate"], -1.0);
    assert_eq!(mapped.db_factors["large_net_amount_to_amount_pct"], 1.5);
    assert_eq!(mapped.db_factors["mid_net_amount_to_amount_pct"], 0.75);
    assert_eq!(mapped.db_factors["small_net_amount_to_amount_pct"], -0.3);
    assert_eq!(mapped.db_factors["net_mf_amount_to_amount_pct"], 2.7);
    assert_eq!(mapped.db_factors["market_sse_ret5_pct"], 1.1);
    assert_eq!(mapped.db_factors["market_sse_ret20_pct"], 2.2);
    assert_eq!(mapped.db_factors["market_sse_ma20_bias_pct"], 0.3);
    assert_eq!(mapped.db_factors["market_sse_volatility20_pct"], 0.9);
    assert_eq!(mapped.db_factors["market_cn2000_ret5_pct"], 1.7);
    assert_eq!(mapped.db_factors["market_cn2000_ret20_pct"], 3.4);
    assert_eq!(mapped.db_factors["market_cn2000_ma20_bias_pct"], 0.6);
    assert_eq!(mapped.db_factors["market_cn2000_volatility20_pct"], 1.3);
    assert_eq!(mapped.db_factors["market_broad_ret5_pct"], 1.4);
    assert_eq!(mapped.db_factors["market_broad_ret20_pct"], 2.8);
    assert_eq!(mapped.db_factors["market_broad_ma20_bias_pct"], 0.45);
    assert_eq!(mapped.db_factors["market_broad_volatility20_pct"], 1.1);
    assert!(!mapped.db_factors.contains_key("ignored_nan"));
    assert!(!mapped.db_factors.contains_key("ignored_null"));
}

#[test]
#[ignore = "需本地 .env 数据库；只读核对 2026-11-13 的 17 只 SCM 样本，使用临时 runtime"]
fn scm_previous_month_macd_database_regression() -> anyhow::Result<()> {
    use crate::cache::prepared_cache_start_date;
    use crate::model::Method;
    use crate::screening::{PoolSource, ScreenRequest, run_db_native_screen_with_dataset_loader};

    let codes = [
        "688475.SH",
        "601985.SH",
        "601668.SH",
        "601288.SH",
        "601077.SH",
        "600993.SH",
        "600900.SH",
        "600377.SH",
        "600028.SH",
        "600019.SH",
        "300138.SZ",
        "003816.SZ",
        "002299.SZ",
        "000999.SZ",
        "000895.SZ",
        "000429.SZ",
        "000423.SZ",
    ];
    let pick_date = NaiveDate::from_ymd_opt(2026, 11, 13).unwrap();
    let start_date = prepared_cache_start_date(pick_date);
    let duckdb_path = crate::config::resolve_duckdb_path_from_env(None)?;
    let client = open_duckdb(&duckdb_path)?;
    configure_daily_window_session(&client)?;
    let plan =
        preflight_db_native_load(&client, start_date, pick_date, &resolve_db_check_tables()?)?;
    let code_filter = codes.map(|code| format!("'{code}'")).join(", ");
    let scope_query = |query: &str| {
        format!(
            "SELECT sampled.* FROM ({}) sampled WHERE sampled.ts_code IN ({code_filter})",
            plan.adapt_query(query)
        )
    };
    let mut rows = client.query_map(
        &scope_query(DB_NATIVE_DAILY_WINDOW_QUERY),
        &[
            DuckDbParameter::Date(start_date),
            DuckDbParameter::Date(pick_date),
        ],
        db_native_market_row_from_db_row,
    )?;
    merge_pick_date_extras(
        &client,
        &scope_query(DB_NATIVE_PICK_DATE_EXTRAS_QUERY),
        pick_date,
        &mut rows,
    )?;
    merge_previous_month_macd(
        &client,
        &scope_query(DB_NATIVE_PREVIOUS_MONTH_MACD_QUERY),
        pick_date,
        &mut rows,
    )?;
    let root = tempfile::tempdir()?;
    let request = ScreenRequest {
        method: Method::Scm,
        pick_date,
        runtime_root: root.path().to_path_buf(),
        duckdb_path,
        recompute: false,
        write_prepared_cache: true,
        pool_source: PoolSource::TurnoverTop,
        pool_file: None,
        export_factors: false,
        environment_state: None,
    };
    let output = run_db_native_screen_with_dataset_loader(request, |_, _, _| {
        Ok(MarketDataset {
            rows,
            db_data_gaps: plan.db_data_gaps,
        })
    })?;
    let result: serde_json::Value = serde_json::from_slice(&std::fs::read(output)?)?;
    assert_eq!(result["stats"]["total_symbols"], 17);
    assert_eq!(result["stats"]["fail_macd"], 0, "{result}");
    assert!(
        result["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["code"] == "601985.SH")
    );
    println!("SCM_MONTHLY_DATABASE_PROBE {}", result["stats"]);
    Ok(())
}

#[test]
#[ignore = "需本地 .env 数据库；仅四只股票并使用临时 runtime"]
fn historical_qfq_price_basis_samples_match_formal_czsc_and_reuse_cache() {
    let samples = [
        ("603409.SH", (2026, 1, 30)),
        ("003026.SZ", (2026, 2, 25)),
        ("301328.SZ", (2026, 2, 11)),
        ("688268.SH", (2026, 4, 20)),
    ];
    std::thread::scope(|scope| {
        let workers = samples
            .into_iter()
            .map(|(code, (year, month, day))| {
                scope.spawn(move || {
                    historical_qfq_price_basis_probe(
                        code,
                        NaiveDate::from_ymd_opt(year, month, day).unwrap(),
                    )
                })
            })
            .collect::<Vec<_>>();
        for worker in workers {
            let report = worker
                .join()
                .expect("price basis worker panicked")
                .expect("price basis probe failed");
            println!("PRICE_BASIS_PROBE {report}");
        }
    });
}

fn historical_qfq_price_basis_probe(
    code: &str,
    pick_date: NaiveDate,
) -> anyhow::Result<serde_json::Value> {
    use crate::cache::{
        load_prepared_cache, prepared_cache_data_path, prepared_cache_meta_path,
        prepared_cache_start_date,
    };
    use crate::factors::registry::build_candidate_factor_rows;
    use crate::factors::types::FactorValue;
    use crate::model::{Candidate, Method};
    use crate::screening::{PoolSource, ScreenRequest, run_db_native_screen_with_dataset_loader};

    let duckdb_path = crate::config::resolve_duckdb_path_from_env(None)?;
    let root = tempfile::tempdir()?;
    let start_date = prepared_cache_start_date(pick_date);
    let client = open_duckdb(&duckdb_path)?;
    configure_daily_window_session(&client)?;
    let plan =
        preflight_db_native_load(&client, start_date, pick_date, &resolve_db_check_tables()?)?;
    let scope_query = |query: &str| {
        format!(
            "SELECT sampled.* FROM ({}) sampled WHERE sampled.ts_code IN ('{code}', '000001.SZ')",
            plan.adapt_query(query)
        )
    };
    let mut rows = client.query_map(
        &scope_query(DB_NATIVE_DAILY_WINDOW_QUERY),
        &[
            DuckDbParameter::Date(start_date),
            DuckDbParameter::Date(pick_date),
        ],
        db_native_market_row_from_db_row,
    )?;
    merge_pick_date_extras(
        &client,
        &scope_query(DB_NATIVE_PICK_DATE_EXTRAS_QUERY),
        pick_date,
        &mut rows,
    )?;
    merge_sw_l2_extras(
        &client,
        &scope_query(DB_NATIVE_SW_L2_EXTRAS_QUERY),
        pick_date,
        &mut rows,
    )?;
    rows.sort_by_key(|row| row.trade_date);
    let latest = rows
        .iter()
        .rev()
        .find(|row| row.ts_code == code)
        .expect("sample history is empty");
    assert_eq!(latest.trade_date, pick_date);
    let close = latest.close;
    let qfq_close = latest.db_factors["_source_close_qfq"];
    let qfq_peak = latest.db_factors["_czsc_recent_peak_high"];
    let peak_day = latest.db_factors["_czsc_recent_peak_day"];
    let qfq_ma25 = latest.db_factors["rolling_ma25_qfq"];
    let qfq_dif = latest.db_factors["macd_daily_dif"];
    let expected_distance = 100.0 * (qfq_close / qfq_peak - 1.0);
    let multiplier = close / qfq_close;
    let expected_turnover = rows
        .iter()
        .rev()
        .filter(|row| row.ts_code == code)
        .take(43)
        .map(|row| (row.open + row.close) / 2.0 * row.vol)
        .sum::<f64>();
    let loaded_rows = rows.len();
    let request = |method| ScreenRequest {
        method,
        pick_date,
        runtime_root: root.path().to_path_buf(),
        duckdb_path: duckdb_path.clone(),
        recompute: false,
        write_prepared_cache: true,
        pool_source: PoolSource::TurnoverTop,
        pool_file: None,
        export_factors: true,
        environment_state: Some("weak".to_string()),
    };
    let candidate_path =
        run_db_native_screen_with_dataset_loader(request(Method::Scm), |_, _, _| {
            Ok(MarketDataset {
                rows,
                db_data_gaps: plan.db_data_gaps,
            })
        })?;
    let selected_scm: serde_json::Value = serde_json::from_slice(&std::fs::read(candidate_path)?)?;
    let prepared =
        load_prepared_cache(root.path(), Method::Scm, pick_date, start_date, pick_date)?.unwrap();
    let latest = prepared
        .iter()
        .rev()
        .find(|row| row.ts_code == code)
        .unwrap();
    assert_eq!(latest.close, close);
    assert!((latest.ma25.unwrap() - qfq_ma25 * multiplier).abs() < 1e-8);
    assert!((latest.dif - qfq_dif * multiplier).abs() < 1e-8);
    assert!((latest.turnover_n / expected_turnover - 1.0).abs() < 1e-10);
    assert!(
        prepared
            .iter()
            .all(|row| !row.db_factors.contains_key("_source_close_qfq"))
    );
    let local_ma25 = prepared
        .iter()
        .rev()
        .filter(|row| row.ts_code == code)
        .take(25)
        .map(|row| row.close)
        .sum::<f64>()
        / 25.0;
    assert!((latest.ma25.unwrap() - local_ma25).abs() < 0.0001 * multiplier);
    let factors = build_candidate_factor_rows(
        &[Candidate {
            code: code.to_string(),
            pick_date,
            close,
            turnover_n: latest.turnover_n,
            signal: Some("SCM".to_string()),
        }],
        &prepared,
        Method::Scm,
        Some("weak"),
    );
    let FactorValue::Number(actual_distance) = factors[0].factors["czsc_close_to_recent_peak_pct"]
    else {
        panic!("formal peak distance is missing");
    };
    assert!(
        (100.0 * (latest.close / latest.db_factors["_czsc_recent_peak_high"] - 1.0)
            - expected_distance)
            .abs()
            < 1e-9
    );
    assert!(
        (actual_distance - expected_distance).abs() < 0.00005,
        "{code}: exported={actual_distance} expected={expected_distance}"
    );
    let data_path = prepared_cache_data_path(root.path(), pick_date);
    let meta_path = prepared_cache_meta_path(root.path(), pick_date);
    let data_before = std::fs::read(&data_path)?;
    let meta_before = std::fs::read(&meta_path)?;
    let data_modified = std::fs::metadata(&data_path)?.modified()?;
    let meta_modified = std::fs::metadata(&meta_path)?.modified()?;
    let pbm_path = run_db_native_screen_with_dataset_loader(request(Method::Pbm), |_, _, _| {
        panic!("PBM must reuse the corrected SCM cache without loading the database")
    })?;
    let selected_pbm: serde_json::Value = serde_json::from_slice(&std::fs::read(pbm_path)?)?;
    assert_eq!(std::fs::read(&data_path)?, data_before);
    assert_eq!(std::fs::read(&meta_path)?, meta_before);
    assert_eq!(std::fs::metadata(data_path)?.modified()?, data_modified);
    assert_eq!(std::fs::metadata(meta_path)?.modified()?, meta_modified);
    Ok(serde_json::json!({
        "code": code, "pick_date": pick_date, "rows_loaded": loaded_rows,
        "raw_close": close, "source_close_qfq": qfq_close,
        "peak_day": peak_day, "source_peak_qfq": qfq_peak,
        "aligned_peak": latest.db_factors["_czsc_recent_peak_high"],
        "old_distance_pct": 100.0 * (close / qfq_peak - 1.0),
        "new_distance_pct": actual_distance, "expected_distance_pct": expected_distance,
        "old_ma25_distance_pct": 100.0 * (close / qfq_ma25 - 1.0),
        "new_ma25_distance_pct": 100.0 * (close / latest.ma25.unwrap() - 1.0),
        "ma25_after": latest.ma25, "local_ma25": local_ma25,
        "dif_before": qfq_dif, "dif_after": latest.dif,
        "selected_scm": selected_scm["candidates"].as_array().unwrap().iter().any(|row| row["code"] == code),
        "selected_pbm": selected_pbm["candidates"].as_array().unwrap().iter().any(|row| row["code"] == code),
        "shared_cache_untouched": true,
    }))
}

#[test]
fn db_native_loader_reads_local_stock_cache_when_duckdb_path_is_available() {
    let Ok(duckdb_path) = std::env::var("DUCKDB_PATH") else {
        eprintln!("skipping local stock-cache DB-native loader probe: DUCKDB_PATH is not set");
        return;
    };
    let pick_date = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();

    let rows = fetch_db_native_daily_window(&duckdb_path, pick_date, pick_date).unwrap();

    assert!(!rows.is_empty());
    let row = rows
        .iter()
        .find(|row| row.trade_date == pick_date)
        .expect("loader should return pick-date rows");
    assert!(row.open.is_finite());
    assert!(row.high.is_finite());
    assert!(row.low.is_finite());
    assert!(row.close.is_finite());
    assert!(row.db_factors.contains_key("kdj_k_qfq"));
    assert!(row.db_factors.contains_key("kdj_d_qfq"));
    assert!(row.db_factors.contains_key("kdj_j_qfq"));
    assert!(row.db_factors.contains_key("dmi_adx_qfq"));
    assert!(row.db_factors.contains_key("dmi_pdi_mdi_spread_qfq"));
    assert!(row.db_factors.contains_key("trix_qfq"));
    assert!(row.db_factors.contains_key("macd_daily_hist"));
    assert!(row.db_factors.contains_key("macd_weekly_hist"));
    assert!(row.db_factors.contains_key("macd_monthly_hist"));
    assert!(row.db_factors.contains_key("rolling_position_90d"));
    assert!(row.db_factors.contains_key("close_to_20d_max_close_pct"));
    assert!(row.db_factors.contains_key("_czsc_snapshot_available"));
    assert!(row.db_factors.contains_key("_czsc_status_code"));
    assert!(
        !row.db_factors
            .keys()
            .any(|key| key.starts_with("left_peak_"))
    );
    assert!(row.db_factors.contains_key("stock_mf_net_amount"));
    assert!(
        row.db_factors
            .contains_key("large_net_amount_to_amount_pct")
    );
    assert!(row.db_factors.contains_key("mid_net_amount_to_amount_pct"));
    assert!(
        row.db_factors
            .contains_key("small_net_amount_to_amount_pct")
    );
    assert!(row.db_factors.contains_key("net_mf_amount_to_amount_pct"));
    assert!(row.db_factors.contains_key("sw_l2_main_limit_up_count"));
    assert!(row.db_factors.contains_key("sw_l2_best_limit_up_count"));
    assert!(
        row.db_factors
            .contains_key("sw_l2_any_limit_up_sector_flag")
    );
    assert!(row.db_factors.contains_key("sw_l2_limit_up_sector_count"));
    assert!(row.db_factors.contains_key("sw_l2_limit_up_sector_ratio"));
    assert!(row.db_factors.contains_key("stock_env_sector_ret5_pct"));
    assert!(
        row.db_factors
            .contains_key("stock_env_sector_vs_broad_ret5_pct")
    );
    assert!(
        row.db_factors
            .contains_key("stock_env_style_ret5_spread_pct")
    );
    assert!(row.db_factors.contains_key("stock_env_market_score"));
    assert!(row.db_factors.contains_key("stock_env_sector_score"));
    assert!(row.db_factors.contains_key("stock_env_alignment_score"));
    assert!(row.db_factors.contains_key("stock_env_limit_heat_score"));
    assert!(row.db_factors.contains_key("stock_env_overall_score"));
    assert!(row.db_factors.contains_key("market_sse_ret5_pct"));
    assert!(row.db_factors.contains_key("market_cn2000_ret5_pct"));
    assert!(row.db_factors.contains_key("market_broad_ret5_pct"));
}

#[test]
fn db_native_window_session_settings_bound_duckdb_threads_and_memory() {
    assert!(DAILY_WINDOW_SESSION_SETTINGS_SQL.contains("SET threads = 4"));
    assert!(DAILY_WINDOW_SESSION_SETTINGS_SQL.contains("SET memory_limit = '1GB'"));
}

mod duckdb_neo_tests {
    use super::super::client::{DuckDbParameter, open_duckdb};
    use chrono::NaiveDate;

    #[test]
    fn duckdb_query_maps_date_parameters_and_integer_columns() {
        let connection = open_duckdb(":memory:").unwrap();
        let trade_date = NaiveDate::from_ymd_opt(2026, 5, 25).unwrap();
        let row = connection
            .query_rows(
                "SELECT $1::DATE AS trade_date, 3::INTEGER AS period_count",
                &[DuckDbParameter::Date(trade_date)],
            )
            .unwrap()
            .remove(0);

        assert_eq!(row.try_get::<NaiveDate>("trade_date").unwrap(), trade_date);
        assert_eq!(row.try_get::<i32>("period_count").unwrap(), 3);
    }

    #[test]
    fn duckdb_query_for_each_visits_multiple_chunks_in_order() {
        let connection = open_duckdb(":memory:").unwrap();
        let mut visited = Vec::new();

        connection
            .query_for_each(
                "SELECT i::BIGINT AS row_id, CASE WHEN i % 2 = 0 THEN i::DOUBLE ELSE NULL END AS maybe_id, 'row-' || i::VARCHAR AS label FROM range(5000) AS rows(i) ORDER BY i",
                &[],
                |row| {
                    Ok((
                        row.try_get::<i64>("row_id")?,
                        row.try_get::<Option<f64>>("maybe_id")?,
                        row.try_get::<String>("label")?,
                    ))
                },
                |row| {
                    visited.push(row);
                    Ok(())
                },
            )
            .unwrap();

        assert_eq!(visited.len(), 5000);
        assert_eq!(visited[0], (0, Some(0.0), "row-0".to_string()));
        assert_eq!(visited[1], (1, None, "row-1".to_string()));
        assert_eq!(visited[4999], (4999, None, "row-4999".to_string()));
        assert!(visited.windows(2).all(|pair| pair[0].0 + 1 == pair[1].0));
    }
}
