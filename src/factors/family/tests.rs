use super::*;
use crate::factors::profile::factor_profile_for_method;
use crate::factors::types::FactorInputRow;

fn context() -> FactorContext<'static> {
    FactorContext {
        method: Method::B2,
        signal: None,
        environment_state: None,
    }
}

fn input_row(db_factors: BTreeMap<String, f64>) -> FactorInputRow {
    FactorInputRow {
        trade_date: Some(NaiveDate::from_ymd_opt(2026, 1, 2).unwrap()),
        open: 10.0,
        high: 11.0,
        low: 9.0,
        close: 10.5,
        volume: 100.0,
        turnover_n: 1000.0,
        turnover_rate: Some(1.0),
        d: Some(50.0),
        j: Some(50.0),
        ma25: Some(10.0),
        ma60: Some(9.0),
        zxdkx: Some(9.5),
        zxdq: Some(9.25),
        dif: Some(0.1),
        dea: Some(0.05),
        macd_hist: Some(0.05),
        db_factors,
    }
}

fn stock_history() -> Vec<FactorInputRow> {
    (0..400)
        .map(|offset| {
            let mut row = input_row(BTreeMap::new());
            row.trade_date = row
                .trade_date
                .map(|date| date + chrono::Duration::days(offset));
            row
        })
        .collect()
}

#[test]
fn stock_family_descriptors_match_computed_keys_and_value_kinds_for_each_method() {
    let rows = stock_history();
    let history = StockHistoryView::from_input_rows(&rows);
    for method in [Method::B2, Method::Scm, Method::Pbm] {
        let ctx = FactorContext {
            method,
            ..context()
        };
        for family in factor_profile_for_method(method).history_families() {
            // 这四个 Family 的专用用例补齐快照、公开 DB 输入或已计算的源字段。
            if matches!(
                family.id(),
                "czsc" | "db_extras" | "stk_factor_pro" | "schema_alias"
            ) {
                continue;
            }
            let mut writer = FactorWriter::new();
            family.compute(&history, &ctx, &mut writer);
            assert_stock_descriptors(family, writer.into_factor_list());
        }
    }
}

fn assert_stock_descriptors(
    family: &dyn FactorFamily,
    output: impl IntoIterator<Item = (String, FactorValue)>,
) {
    let mut declared = BTreeMap::new();
    for descriptor in family.descriptors() {
        let FactorDescriptor::Static {
            name,
            kind,
            scope: FactorScope::Stock,
        } = descriptor
        else {
            panic!("unexpected descriptor for {}: {descriptor:?}", family.id());
        };
        assert!(
            declared.insert(name.clone(), kind).is_none(),
            "duplicate descriptor for {}: {name}",
            family.id()
        );
    }

    for (name, value) in output {
        let kind = match value {
            FactorValue::Number(_) => FactorKind::Numeric,
            FactorValue::Bool(_) => FactorKind::Bool,
            FactorValue::Category(_) => FactorKind::Category,
            FactorValue::Missing => panic!("missing fixture value for {}: {name}", family.id()),
        };
        assert_eq!(
            declared.remove(name.as_str()),
            Some(kind),
            "descriptor for {} output {name}",
            family.id()
        );
    }
    assert!(
        declared.is_empty(),
        "unused descriptors for {}: {declared:?}",
        family.id()
    );
}

#[test]
fn czsc_family_records_snapshot_diagnostics_from_latest_db_factors() {
    let mut raw = BTreeMap::new();
    raw.insert("_czsc_snapshot_available".to_string(), 1.0);
    raw.insert("_czsc_status_code".to_string(), 4.0);
    raw.insert("_czsc_source_bar_valid".to_string(), 1.0);
    raw.insert("_czsc_last_bi_start_day".to_string(), 20_454.0);
    raw.insert("_czsc_last_bi_high".to_string(), 12.5);
    let rows = [input_row(raw)];
    let history = StockHistoryView::from_input_rows(&rows);
    let mut writer = FactorWriter::new();

    CZSC_FAMILY.compute(&history, &context(), &mut writer);

    let (_, diagnostics) = writer.into_parts();
    let snapshot = diagnostics.get("czsc_snapshot").unwrap();
    assert_eq!(snapshot["calc_version"], "czsc_structure_qfq_min6_r7_v1");
    assert_eq!(snapshot["available"], true);
    assert_eq!(snapshot["snapshot_state"], "structure_available");
    assert_eq!(snapshot["status"], "ok");
    assert_eq!(snapshot["source_bar_valid"], true);
    assert_eq!(snapshot["last_bi_start_date"], "2026-01-01");
    assert_eq!(snapshot["last_bi_high"], 12.5);
}

#[test]
fn czsc_family_descriptors_match_multiperiod_lifecycle_and_live_outputs() {
    let start = NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
    let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
    let start_day = (start - epoch).num_days() as f64;
    let mut snapshot = BTreeMap::new();
    for prefix in ["_czsc_", "_czsc_weekly_", "_czsc_monthly_"] {
        for (field, value) in [
            ("snapshot_available", 1.0),
            ("period_complete", 1.0),
            ("status_code", 4.0),
            ("source_bar_valid", 1.0),
            ("available_finished_bi_count", 6.0),
            ("recent_bi_count", 5.0),
            ("last_bi_direction_code", 1.0),
            ("last_bi_start_day", start_day),
            ("last_bi_end_day", start_day + 3.0),
            ("last_bi_high", 11.0),
            ("last_bi_low", 9.0),
            ("last_bi_mid", 10.0),
            ("latest_zs_start_day", start_day),
            ("latest_zs_end_day", start_day + 3.0),
            ("latest_zs_bi_count", 3.0),
            ("latest_zs_zg", 10.0),
            ("latest_zs_zd", 9.0),
            ("latest_zs_zz", 9.5),
            ("recent_peak_day", start_day + 1.0),
            ("recent_peak_high", 10.0),
            ("post_peak_first_bear_day", start_day + 2.0),
            ("post_peak_first_bear_open", 10.0),
            ("post_peak_first_bear_high", 10.2),
            ("post_peak_first_bear_low", 9.7),
            ("post_peak_first_bear_close", 9.8),
            ("post_peak_first_bear_missing", 0.0),
        ] {
            snapshot.insert(format!("{prefix}{field}"), value);
        }
    }
    let rows: Vec<_> = [
        (9.8, 9.6, 100.0),
        (9.8, 9.6, 100.0),
        (9.8, 9.6, 100.0),
        (9.8, 9.6, 100.0),
        (10.2, 10.0, 200.0),
        (10.1, 10.0, 100.0),
        (11.0, 10.1, 100.0),
    ]
    .into_iter()
    .enumerate()
    .map(|(offset, (close, low, volume))| {
        let mut row = input_row(snapshot.clone());
        row.trade_date = Some(start + chrono::Duration::days(offset as i64));
        row.close = close;
        row.low = low;
        row.volume = volume;
        if offset == 6 {
            row.db_factors
                .insert("intraday_structure_source_previous_eod".to_string(), 1.0);
        }
        row
    })
    .collect();
    let mut writer = FactorWriter::new();
    let history = StockHistoryView::from_input_rows(&rows);
    CZSC_FAMILY.compute(&history, &context(), &mut writer);
    let (factors, diagnostics) = writer.into_parts();
    assert_eq!(
        factors.get("czsc_close_to_recent_peak_pct"),
        Some(&FactorValue::Number(1.0))
    );
    assert_eq!(
        factors.get("intraday_czsc_close_to_recent_peak_pct"),
        Some(&FactorValue::Number(10.0))
    );
    assert!(diagnostics.contains_key("czsc_snapshot"));

    assert_stock_descriptors(&CZSC_FAMILY, factors);
}

#[test]
fn db_extras_family_describes_derived_columns_context_and_public_input() {
    let mut earlier = input_row(BTreeMap::from([("previous_row_extra".to_string(), 1.0)]));
    earlier.trade_date = earlier.trade_date.and_then(|date| date.pred_opt());
    let latest = input_row(BTreeMap::from([
        ("rolling_ma144_qfq".to_string(), 10.0),
        ("rolling_ma220_qfq".to_string(), 7.0),
        ("boll_width_pct".to_string(), 3.25),
        ("pe".to_string(), 18.0),
        ("sw_l2_membership_current_flag".to_string(), 1.0),
        ("market_index_csi300_member_flag".to_string(), 1.0),
        (
            "market_index_csi300_idx_macd_bfq_to_close_pct".to_string(),
            2.0,
        ),
        ("sw_l2_main_index_idx_pct_change".to_string(), 1.2),
        (
            "sw_l2_main_moneyflow_net_mf_amount_per_stock".to_string(),
            3.0,
        ),
        ("intraday_structure_source_previous_eod".to_string(), 1.0),
        ("legacy_snapshot_metric".to_string(), 4.125678),
        ("non_finite_input".to_string(), f64::NAN),
        ("_czsc_status_code".to_string(), 4.0),
        ("_raw_market_amount".to_string(), 100.0),
    ]));
    let rows = [earlier, latest];
    let history = StockHistoryView::from_input_rows(&rows);
    let mut writer = FactorWriter::new();
    DB_EXTRAS_FAMILY.compute(&history, &context(), &mut writer);
    let (actual, _) = writer.into_parts();
    let mut expected = BTreeMap::from([
        (
            "close_to_rolling_ma144_pct".to_string(),
            FactorValue::Number(5.0),
        ),
        (
            "close_to_rolling_ma220_pct".to_string(),
            FactorValue::Number(50.0),
        ),
    ]);
    for (key, value) in &rows[1].db_factors {
        if !key.starts_with('_') {
            expected.insert(
                key.clone(),
                match key.as_str() {
                    "legacy_snapshot_metric" => FactorValue::Number(4.1257),
                    "non_finite_input" => FactorValue::Missing,
                    _ => FactorValue::Number(*value),
                },
            );
        }
    }
    assert_eq!(actual, expected);

    let descriptors = DB_EXTRAS_FAMILY.descriptors();
    for name in [
        "rolling_ma144_qfq",
        "rolling_ma220_qfq",
        "close_to_rolling_ma144_pct",
        "close_to_rolling_ma220_pct",
        "boll_width_pct",
        "pe",
        "sw_l2_membership_current_flag",
        "market_index_csi300_member_flag",
        "intraday_structure_source_previous_eod",
    ] {
        assert!(
            descriptors.iter().any(|descriptor| matches!(
                descriptor,
                FactorDescriptor::Static {
                    name: column,
                    kind: FactorKind::Numeric,
                    scope: FactorScope::DbExtra,
                } if column == name
            )),
            "missing DbExtras static descriptor {name}"
        );
    }
    let prefixes: Vec<_> = descriptors
        .iter()
        .filter_map(|descriptor| match descriptor {
            FactorDescriptor::PrefixPattern {
                prefix,
                kind: FactorKind::Numeric,
                scope: FactorScope::DbExtra,
            } => Some(*prefix),
            _ => None,
        })
        .collect();
    assert_eq!(
        prefixes,
        [
            "market_index_",
            "sw_l2_main_index_",
            "sw_l2_main_moneyflow_"
        ]
    );
    assert!(descriptors.contains(&FactorDescriptor::PublicDbInput));
    for name in [
        "legacy_snapshot_metric",
        "intraday_czsc_close_to_recent_peak_pct",
    ] {
        assert!(!descriptors.iter().any(|descriptor| matches!(
            descriptor,
            FactorDescriptor::Static { name: column, .. } if column == name
        )));
    }
}

#[test]
fn schema_alias_family_resolves_aliases_and_structure_zxdkx_fallback() {
    let rows = [input_row(BTreeMap::new())];
    let history = StockHistoryView::from_input_rows(&rows);
    let mut writer = FactorWriter::new();
    writer.number("close_to_ma25_pct", Some(4.25));

    SCHEMA_ALIAS_FAMILY.compute(&history, &context(), &mut writer);

    assert_eq!(
        writer.get("structure_close_to_ma25_pct"),
        Some(&FactorValue::Number(4.25))
    );
    assert_eq!(
        writer.get("structure_zxdkx"),
        Some(&FactorValue::Number(9.5))
    );
    assert_eq!(
        DB_NATIVE_FACTOR_ALIASES
            .iter()
            .find(|(target, _)| *target == "macd_state_daily_phase_type")
            .map(|(_, source)| *source),
        Some("daily_macd_phase_type")
    );
}

#[test]
fn schema_alias_descriptors_match_source_values_and_fallback_output() {
    let rows = stock_history();
    let history = StockHistoryView::from_input_rows(&rows);
    let mut sources = FactorWriter::new();
    for family in factor_profile_for_method(Method::B2).families() {
        family.compute(&history, &context(), &mut sources);
    }
    let mut writer = FactorWriter::new();
    for &(_, source) in DB_NATIVE_FACTOR_ALIASES {
        if !writer.contains_key(source) {
            writer.insert(source, sources.get(source).expect(source).clone());
        }
    }
    SCHEMA_ALIAS_FAMILY.compute(&history, &context(), &mut writer);
    for &(target, source) in DB_NATIVE_FACTOR_ALIASES {
        assert_eq!(
            writer.get(target),
            sources.get(source),
            "{target} from {source}"
        );
        writer.remove(source);
    }
    assert_stock_descriptors(&SCHEMA_ALIAS_FAMILY, writer.into_factor_list());
}

#[test]
fn stk_factor_pro_declares_every_computed_numeric_column() {
    // 上轨在源目录中位于下轨之前，依次递减可以构造有效通道。
    let source = crate::factors::stk_factor_pro::SOURCE_COLUMNS
        .iter()
        .enumerate()
        .map(|(index, name)| (format!("_stk_{name}"), 200.0 - index as f64))
        .collect();
    let rows = [input_row(source)];
    let mut writer = FactorWriter::new();
    STK_FACTOR_PRO_FAMILY.compute(
        &StockHistoryView::from_input_rows(&rows),
        &context(),
        &mut writer,
    );
    assert_stock_descriptors(&STK_FACTOR_PRO_FAMILY, writer.into_factor_list());
}
