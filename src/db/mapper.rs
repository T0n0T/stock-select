use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde_json::Value;

use super::client::DuckDbParameter;
use super::client::{DuckDbConnection, DuckDbRow};
use crate::factors::stk_factor_pro::SOURCE_COLUMNS;
use crate::model::MarketRow;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DbNativeDailyRow {
    pub(crate) ts_code: String,
    pub(crate) trade_date: NaiveDate,
    pub(crate) open: f64,
    pub(crate) high: f64,
    pub(crate) low: f64,
    pub(crate) close: f64,
    pub(crate) adj_factor: Option<f64>,
    pub(crate) vol: f64,
    pub(crate) turnover_rate: Option<f64>,
    pub(crate) db_factors: BTreeMap<String, Option<f64>>,
}

pub(crate) const DB_NATIVE_FACTOR_COLUMNS: &[&str] = &[
    "_source_close_qfq",
    "amount",
    "_czsc_snapshot_available",
    "_czsc_source_bar_valid",
    "_czsc_status_code",
    "_czsc_available_finished_bi_count",
    "_czsc_recent_bi_count",
    "_czsc_last_bi_direction_code",
    "_czsc_last_bi_start_day",
    "_czsc_last_bi_end_day",
    "_czsc_last_bi_high",
    "_czsc_last_bi_low",
    "_czsc_last_bi_mid",
    "_czsc_latest_zs_start_day",
    "_czsc_latest_zs_end_day",
    "_czsc_latest_zs_bi_count",
    "_czsc_latest_zs_zg",
    "_czsc_latest_zs_zd",
    "_czsc_latest_zs_zz",
    "_czsc_recent_peak_day",
    "_czsc_recent_peak_high",
    "_czsc_post_peak_first_bear_day",
    "_czsc_post_peak_first_bear_open",
    "_czsc_post_peak_first_bear_high",
    "_czsc_post_peak_first_bear_low",
    "_czsc_post_peak_first_bear_close",
    "_czsc_post_peak_first_bear_missing",
];

pub(crate) const DB_NATIVE_PICK_DATE_FACTOR_COLUMNS: &[&str] = &[
    "_czsc_period_complete",
    "_czsc_weekly_snapshot_available",
    "_czsc_weekly_period_complete",
    "_czsc_weekly_source_bar_valid",
    "_czsc_weekly_status_code",
    "_czsc_weekly_available_finished_bi_count",
    "_czsc_weekly_recent_bi_count",
    "_czsc_weekly_last_bi_direction_code",
    "_czsc_weekly_last_bi_start_day",
    "_czsc_weekly_last_bi_end_day",
    "_czsc_weekly_last_bi_high",
    "_czsc_weekly_last_bi_low",
    "_czsc_weekly_last_bi_mid",
    "_czsc_weekly_latest_zs_start_day",
    "_czsc_weekly_latest_zs_end_day",
    "_czsc_weekly_latest_zs_bi_count",
    "_czsc_weekly_latest_zs_zg",
    "_czsc_weekly_latest_zs_zd",
    "_czsc_weekly_latest_zs_zz",
    "_czsc_weekly_recent_peak_day",
    "_czsc_weekly_recent_peak_high",
    "_czsc_weekly_post_peak_first_bear_day",
    "_czsc_weekly_post_peak_first_bear_open",
    "_czsc_weekly_post_peak_first_bear_high",
    "_czsc_weekly_post_peak_first_bear_low",
    "_czsc_weekly_post_peak_first_bear_close",
    "_czsc_weekly_post_peak_first_bear_missing",
    "_czsc_monthly_snapshot_available",
    "_czsc_monthly_period_complete",
    "_czsc_monthly_source_bar_valid",
    "_czsc_monthly_status_code",
    "_czsc_monthly_available_finished_bi_count",
    "_czsc_monthly_recent_bi_count",
    "_czsc_monthly_last_bi_direction_code",
    "_czsc_monthly_last_bi_start_day",
    "_czsc_monthly_last_bi_end_day",
    "_czsc_monthly_last_bi_high",
    "_czsc_monthly_last_bi_low",
    "_czsc_monthly_last_bi_mid",
    "_czsc_monthly_latest_zs_start_day",
    "_czsc_monthly_latest_zs_end_day",
    "_czsc_monthly_latest_zs_bi_count",
    "_czsc_monthly_latest_zs_zg",
    "_czsc_monthly_latest_zs_zd",
    "_czsc_monthly_latest_zs_zz",
    "_czsc_monthly_recent_peak_day",
    "_czsc_monthly_recent_peak_high",
    "_czsc_monthly_post_peak_first_bear_day",
    "_czsc_monthly_post_peak_first_bear_open",
    "_czsc_monthly_post_peak_first_bear_high",
    "_czsc_monthly_post_peak_first_bear_low",
    "_czsc_monthly_post_peak_first_bear_close",
    "_czsc_monthly_post_peak_first_bear_missing",
    "kdj_weekly_k",
    "kdj_weekly_d",
    "kdj_weekly_j",
    "kdj_monthly_k",
    "kdj_monthly_d",
    "kdj_monthly_j",
    "amount",
    "turnover_rate_f",
    "volume_ratio",
    "kdj_k_qfq",
    "kdj_d_qfq",
    "kdj_j_qfq",
    "rsi_qfq_6",
    "rsi_qfq_12",
    "rsi_qfq_24",
    "boll_upper_qfq",
    "boll_mid_qfq",
    "boll_lower_qfq",
    "dmi_adxr_qfq",
    "dmi_adx_qfq",
    "dmi_pdi_qfq",
    "dmi_mdi_qfq",
    "dmi_pdi_mdi_spread_qfq",
    "dmi_adx_adxr_gap_qfq",
    "wr_qfq",
    "mtm_qfq",
    "roc_qfq",
    "trix_qfq",
    "obv_qfq",
    "vr_qfq",
    "psy_qfq",
    "bias1_qfq",
    "tushare_macd_dif_qfq",
    "tushare_macd_dea_qfq",
    "tushare_macd_qfq",
    "pe",
    "pe_ttm",
    "pb",
    "ps",
    "ps_ttm",
    "dv_ratio",
    "total_mv",
    "circ_mv",
    "total_share",
    "free_share",
    "macd_daily_dif",
    "macd_daily_dea",
    "macd_daily_hist",
    "macd_daily_dea_pctile",
    "macd_daily_period_count",
    "macd_weekly_dif",
    "macd_weekly_dea",
    "macd_weekly_hist",
    "macd_weekly_dea_pctile",
    "macd_weekly_period_count",
    "macd_monthly_dif",
    "macd_monthly_dea",
    "macd_monthly_hist",
    "macd_monthly_dea_pctile",
    "macd_monthly_period_count",
    "rolling_ma25_qfq",
    "rolling_ma144_qfq",
    "rolling_ma220_qfq",
    "rolling_high_20_qfq",
    "close_to_20d_max_close_pct",
    "rolling_high_90_qfq",
    "rolling_low_90_qfq",
    "rolling_high_120_qfq",
    "rolling_low_120_qfq",
    "rolling_position_90d",
    "rolling_position_120d",
    "rolling_volume_ma5",
    "rolling_volume_ma20",
    "rolling_volume_to_ma5_ratio",
    "rolling_volume_to_ma20_ratio",
    "rolling_volume_ma5_to_ma20_ratio",
    "rolling_turnover_rate_ma5",
    "rolling_turnover_to_ma5_ratio",
    "rolling_range_compression_20d",
    "rolling_range_compression_40d",
    "stock_mf_net_amount",
    "stock_mf_net_d5_amount",
    "stock_mf_buy_lg_amount",
    "stock_mf_buy_lg_amount_rate",
    "stock_mf_buy_md_amount",
    "stock_mf_buy_md_amount_rate",
    "stock_mf_buy_sm_amount",
    "stock_mf_buy_sm_amount_rate",
    "large_net_amount_to_amount_pct",
    "mid_net_amount_to_amount_pct",
    "small_net_amount_to_amount_pct",
    "net_mf_amount_to_amount_pct",
];

pub(crate) fn db_native_pick_date_factor_columns() -> Vec<String> {
    DB_NATIVE_PICK_DATE_FACTOR_COLUMNS
        .iter()
        .map(|column| (*column).to_string())
        .chain(SOURCE_COLUMNS.iter().map(|column| format!("_stk_{column}")))
        .collect()
}

pub(crate) const DB_NATIVE_SW_L2_FACTOR_COLUMNS: &[&str] = &[
    "sw_l2_membership_current_flag",
    "sw_l2_main_pct_change",
    "sw_l2_main_net_amount_per_stock",
    "stock_vs_sw_l2_main_pct_change",
];

pub(crate) const INDEX_BENCHMARKS: [(&str, &str); 9] = [
    ("000016.SH", "sse50"),
    ("000905.SH", "csi500"),
    ("000688.SH", "sci50"),
    ("930050.CSI", "csi_a50"),
    ("000922.CSI", "csi_dividend"),
    ("000300.SH", "csi300"),
    ("399303.SZ", "guozheng2000"),
    ("399006.SZ", "chinext"),
    ("899050.BJ", "bse50"),
];

pub(crate) const INDEX_FACTOR_SOURCES: [(&str, &str); 4] = [
    ("idx", "index_idx_factor_pro"),
    ("calc_daily_indicators", "calc_daily_indicators"),
    ("calc_daily_rolling_factors", "calc_daily_rolling_factors"),
    ("calc_daily_czsc_structure", "calc_daily_czsc_structure"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContextFactorTransform {
    Raw,
    ToClosePct,
    PerStock,
    StatusCode,
    DirectionCode,
    AgeCalendarDays,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ContextFactorPolicy {
    pub(crate) transform: ContextFactorTransform,
    weighted: bool,
}

pub(crate) fn context_factor_policy(source: &str, field: &str) -> Option<ContextFactorPolicy> {
    let policy = |transform, weighted| {
        Some(ContextFactorPolicy {
            transform,
            weighted,
        })
    };
    match source {
        "idx" => {
            if field == "pct_change" {
                return policy(ContextFactorTransform::Raw, true);
            }
            if matches!(
                field,
                "emv_bfq"
                    | "maemv_bfq"
                    | "obv_bfq"
                    | "bias1_bfq"
                    | "bias2_bfq"
                    | "bias3_bfq"
                    | "brar_ar_bfq"
                    | "brar_br_bfq"
                    | "cci_bfq"
                    | "cr_bfq"
                    | "dmi_adx_bfq"
                    | "dmi_adxr_bfq"
                    | "dmi_mdi_bfq"
                    | "dmi_pdi_bfq"
                    | "downdays"
                    | "updays"
                    | "lowdays"
                    | "topdays"
                    | "kdj_bfq"
                    | "kdj_d_bfq"
                    | "kdj_k_bfq"
                    | "mass_bfq"
                    | "ma_mass_bfq"
                    | "mfi_bfq"
                    | "psy_bfq"
                    | "psyma_bfq"
                    | "roc_bfq"
                    | "maroc_bfq"
                    | "rsi_bfq_6"
                    | "rsi_bfq_12"
                    | "rsi_bfq_24"
                    | "trix_bfq"
                    | "vr_bfq"
                    | "wr_bfq"
                    | "wr1_bfq"
            ) {
                return policy(ContextFactorTransform::Raw, false);
            }
            if matches!(
                field,
                "asi_bfq"
                    | "asit_bfq"
                    | "atr_bfq"
                    | "bbi_bfq"
                    | "dfma_dif_bfq"
                    | "dfma_difma_bfq"
                    | "dpo_bfq"
                    | "madpo_bfq"
                    | "macd_bfq"
                    | "macd_dea_bfq"
                    | "macd_dif_bfq"
                    | "mtm_bfq"
                    | "mtmma_bfq"
                    | "trma_bfq"
                    | "xsii_td1_bfq"
                    | "xsii_td2_bfq"
                    | "xsii_td3_bfq"
                    | "xsii_td4_bfq"
            ) || field.starts_with("boll_")
                || field.starts_with("ema_bfq_")
                || field.starts_with("expma_")
                || field.starts_with("ktn_")
                || field.starts_with("ma_bfq_")
                || field.starts_with("taq_")
            {
                return policy(ContextFactorTransform::ToClosePct, field == "macd_bfq");
            }
            None
        }
        "calc_daily_indicators" => {
            if field.ends_with("_macd_period_count")
                || field.ends_with("_dea_pctile_asof")
                || field.starts_with("weekly_kdj_")
                || field.starts_with("monthly_kdj_")
            {
                return policy(ContextFactorTransform::Raw, false);
            }
            if field.ends_with("_macd_dif_asof")
                || field.ends_with("_macd_dea_asof")
                || field.ends_with("_macd_hist_x2_asof")
            {
                return policy(
                    ContextFactorTransform::ToClosePct,
                    field == "daily_macd_hist_x2_asof",
                );
            }
            None
        }
        "calc_daily_rolling_factors" => {
            if matches!(
                field,
                "ma25_qfq"
                    | "ma144_qfq"
                    | "ma220_qfq"
                    | "high_20_qfq"
                    | "high_90_qfq"
                    | "low_90_qfq"
                    | "high_120_qfq"
                    | "low_120_qfq"
            ) {
                return policy(ContextFactorTransform::ToClosePct, false);
            }
            if matches!(
                field,
                "close_to_20d_max_close_pct"
                    | "position_90d"
                    | "position_120d"
                    | "volume_to_ma5_ratio"
                    | "volume_to_ma20_ratio"
                    | "volume_ma5_to_ma20_ratio"
                    | "turnover_rate_ma5"
                    | "turnover_to_ma5_ratio"
                    | "range_compression_20d"
                    | "range_compression_40d"
            ) {
                return policy(ContextFactorTransform::Raw, field == "position_90d");
            }
            None
        }
        "calc_daily_czsc_structure" => {
            if field.ends_with("_status") {
                return policy(ContextFactorTransform::StatusCode, false);
            }
            if field.ends_with("_last_bi_direction") {
                return policy(ContextFactorTransform::DirectionCode, false);
            }
            if field != "trade_date" && field.ends_with("_date") {
                return policy(ContextFactorTransform::AgeCalendarDays, false);
            }

            if field.ends_with("_count")
                || field.ends_with("_period_complete")
                || field.ends_with("_source_bar_valid")
                || field.ends_with("_missing")
                || field.ends_with("_duration_calendar_days")
            {
                return policy(ContextFactorTransform::Raw, false);
            }
            if [
                "_high", "_low", "_mid", "_zg", "_zd", "_zz", "_open", "_close",
            ]
            .iter()
            .any(|suffix| field.ends_with(suffix))
            {
                return policy(ContextFactorTransform::ToClosePct, false);
            }
            None
        }
        "moneyflow" => {
            if matches!(
                field,
                "net_sm_amount"
                    | "net_md_amount"
                    | "net_lg_amount"
                    | "net_elg_amount"
                    | "net_mf_vol"
                    | "net_mf_amount"
            ) {
                return policy(ContextFactorTransform::PerStock, false);
            }
            None
        }
        _ => None,
    }
}

pub(crate) fn context_factor_output_field(
    source: &str,
    field: &str,
    transform: ContextFactorTransform,
) -> String {
    match transform {
        ContextFactorTransform::Raw => field.to_string(),
        ContextFactorTransform::ToClosePct
            if source == "calc_daily_indicators" && field.ends_with("_macd_hist_x2_asof") =>
        {
            format!("{}_asof_to_close_pct", field.trim_end_matches("_x2_asof"))
        }
        ContextFactorTransform::ToClosePct => format!("{field}_to_close_pct"),
        ContextFactorTransform::PerStock => format!("{field}_per_stock"),
        ContextFactorTransform::StatusCode | ContextFactorTransform::DirectionCode => {
            format!("{field}_code")
        }
        ContextFactorTransform::AgeCalendarDays => {
            format!("{}_age_calendar_days", field.trim_end_matches("_date"))
        }
    }
}

pub(crate) fn context_source_factor_columns(source: &str, table: &str) -> Vec<&'static str> {
    if source == "calc_daily_czsc_structure" {
        super::preflight::db_native_factor_source_columns(table)
            .into_iter()
            .chain(CZSC_CONTEXT_DURATIONS)
            .collect()
    } else {
        super::preflight::db_native_numeric_factor_columns(table)
    }
}

pub(crate) const CZSC_CONTEXT_DURATIONS: [&str; 6] = [
    "daily_last_bi_duration_calendar_days",
    "daily_latest_zs_duration_calendar_days",
    "weekly_last_bi_duration_calendar_days",
    "weekly_latest_zs_duration_calendar_days",
    "monthly_last_bi_duration_calendar_days",
    "monthly_latest_zs_duration_calendar_days",
];

pub(crate) fn db_native_index_context_factor_columns() -> Vec<String> {
    let mut columns = Vec::new();
    for (_, alias) in INDEX_BENCHMARKS {
        columns.push(format!("market_index_{alias}_member_flag"));
        columns.push(format!("market_index_{alias}_weight_pct"));
        for (source, table) in INDEX_FACTOR_SOURCES {
            for field in context_source_factor_columns(source, table) {
                if let Some(policy) = context_factor_policy(source, field) {
                    let output_field = context_factor_output_field(source, field, policy.transform);
                    columns.push(format!("market_index_{alias}_{source}_{output_field}"));
                    if policy.weighted {
                        columns.push(format!(
                            "market_index_{alias}_weighted_{source}_{output_field}"
                        ));
                    }
                }
            }
        }
    }
    for (source, table) in INDEX_FACTOR_SOURCES {
        for field in context_source_factor_columns(source, table) {
            if let Some(policy) = context_factor_policy(source, field) {
                let output_field = context_factor_output_field(source, field, policy.transform);
                columns.push(format!("sw_l2_main_index_{source}_{output_field}"));
                if policy.weighted {
                    columns.push(format!("sw_l2_main_index_weighted_{source}_{output_field}"));
                }
            }
        }
    }
    for field in super::preflight::db_native_numeric_factor_columns("calc_daily_industry_moneyflow")
    {
        if let Some(policy) = context_factor_policy("moneyflow", field) {
            let output_field = context_factor_output_field("moneyflow", field, policy.transform);
            columns.push(format!("sw_l2_main_moneyflow_{output_field}"));
        }
    }
    columns
}

pub(crate) fn db_native_market_row_from_db_row(row: DuckDbRow) -> anyhow::Result<MarketRow> {
    let mut db_factors = BTreeMap::new();
    for column in DB_NATIVE_FACTOR_COLUMNS {
        db_factors.insert((*column).to_string(), optional_option_f64(&row, column)?);
    }
    db_native_market_row_from_values(DbNativeDailyRow {
        ts_code: row.try_get("ts_code")?,
        trade_date: row.try_get("trade_date")?,
        open: optional_f64(&row, "open")?,
        high: optional_f64(&row, "high")?,
        low: optional_f64(&row, "low")?,
        close: optional_f64(&row, "close")?,
        adj_factor: optional_option_f64(&row, "adj_factor")?,
        vol: optional_f64(&row, "vol")?,
        turnover_rate: optional_option_f64(&row, "turnover_rate")?,
        db_factors,
    })
}

pub(crate) fn merge_pick_date_extras(
    client: &DuckDbConnection,
    query: &str,
    end_date: NaiveDate,
    market_rows: &mut [MarketRow],
) -> anyhow::Result<()> {
    let mut extras_by_key: BTreeMap<(String, NaiveDate), BTreeMap<String, f64>> = BTreeMap::new();
    let rows = client.query_rows(query, &[DuckDbParameter::Date(end_date)])?;
    let pick_date_factor_columns = db_native_pick_date_factor_columns();
    for row in rows {
        let ts_code: String = row.try_get("ts_code")?;
        let trade_date: NaiveDate = row.try_get("trade_date")?;
        let mut factors = BTreeMap::new();
        for column in &pick_date_factor_columns {
            if let Some(value) = optional_option_f64(&row, column.as_str())?
                && value.is_finite()
            {
                factors.insert(column.clone(), value);
            }
        }
        if !factors.is_empty() {
            extras_by_key.insert((ts_code, trade_date), factors);
        }
    }
    for row in market_rows
        .iter_mut()
        .filter(|row| row.trade_date == end_date)
    {
        if let Some(extras) = extras_by_key.remove(&(row.ts_code.clone(), row.trade_date)) {
            row.db_factors.extend(extras);
        }
    }
    Ok(())
}

pub(crate) fn merge_previous_month_macd(
    client: &DuckDbConnection,
    query: &str,
    end_date: NaiveDate,
    market_rows: &mut [MarketRow],
) -> anyhow::Result<()> {
    let mut previous_by_code = BTreeMap::new();
    for row in client.query_rows(query, &[DuckDbParameter::Date(end_date)])? {
        let ts_code: String = row.try_get("ts_code")?;
        let trade_date: NaiveDate = row.try_get("trade_date")?;
        if let Some(histogram) =
            optional_option_f64(&row, "macd_monthly_hist")?.filter(|value| value.is_finite())
        {
            previous_by_code.insert(ts_code, (trade_date, histogram));
        }
    }
    // 挂在原日期上，由 prepare_rows 与本月柱一起换算到选股日的前复权基准。
    for row in market_rows {
        if let Some(&(trade_date, histogram)) = previous_by_code.get(row.ts_code.as_str())
            && row.trade_date == trade_date
        {
            row.db_factors
                .insert("macd_monthly_hist".to_string(), histogram);
        }
    }
    Ok(())
}

pub(crate) fn merge_sw_l2_extras(
    client: &DuckDbConnection,
    query: &str,
    end_date: NaiveDate,
    market_rows: &mut [MarketRow],
) -> anyhow::Result<()> {
    let mut extras_by_key: BTreeMap<(String, NaiveDate), BTreeMap<String, f64>> = BTreeMap::new();
    let rows = client.query_rows(query, &[DuckDbParameter::Date(end_date)])?;
    for row in rows {
        let (ts_code, trade_date, factors) = context_extras_from_row(&row)?;
        extras_by_key
            .entry((ts_code, trade_date))
            .or_default()
            .extend(factors);
    }
    for row in market_rows {
        if let Some(extras) = extras_by_key.remove(&(row.ts_code.clone(), row.trade_date)) {
            row.db_factors.extend(extras);
        }
    }
    Ok(())
}

pub(crate) fn context_extras_from_row(
    row: &DuckDbRow,
) -> anyhow::Result<(String, NaiveDate, BTreeMap<String, f64>)> {
    let ts_code: String = row.try_get("ts_code")?;
    let trade_date: NaiveDate = row.try_get("trade_date")?;
    let context_type: String = row.try_get("context_type")?;
    let context_alias: String = row.try_get("context_alias")?;
    let member_flag: f64 = row.try_get("member_flag")?;
    let weight_pct: f64 = row.try_get("weight_pct")?;
    let index_payload: String = row.try_get("index_payload")?;
    let indicators_payload: String = row.try_get("indicators_payload")?;
    let rolling_payload: String = row.try_get("rolling_payload")?;
    let czsc_payload: String = row.try_get("czsc_payload")?;
    let moneyflow_payload: String = row.try_get("moneyflow_payload")?;
    let index_close = numeric_payload_field(&index_payload, "close")?;
    let stock_count = numeric_payload_field(&moneyflow_payload, "stock_count")?;
    let industry_net_amount = optional_option_f64(row, "industry_net_amount")?;
    let mut factors = BTreeMap::new();

    match context_type.as_str() {
        "market" => {
            if !INDEX_BENCHMARKS
                .iter()
                .any(|(_, alias)| *alias == context_alias.as_str())
            {
                anyhow::bail!("unknown index context alias: {context_alias}");
            }
            let prefix = format!("market_index_{context_alias}");
            let is_member = member_flag > 0.0;
            factors.insert(
                format!("{prefix}_member_flag"),
                if is_member { 1.0 } else { 0.0 },
            );
            factors.insert(
                format!("{prefix}_weight_pct"),
                if is_member && weight_pct.is_finite() {
                    weight_pct
                } else {
                    0.0
                },
            );
            for (source, payload) in [
                ("idx", index_payload.as_str()),
                ("calc_daily_indicators", indicators_payload.as_str()),
                ("calc_daily_rolling_factors", rolling_payload.as_str()),
                ("calc_daily_czsc_structure", czsc_payload.as_str()),
            ] {
                add_numeric_context_payload(
                    &mut factors,
                    &prefix,
                    source,
                    payload,
                    is_member,
                    weight_pct,
                    index_close,
                    stock_count,
                )?;
            }
        }
        "industry" => {
            let is_member = member_flag > 0.0;
            factors.insert(
                "sw_l2_membership_current_flag".to_string(),
                if is_member { 1.0 } else { 0.0 },
            );
            if is_member {
                for (source, payload) in [
                    ("idx", index_payload.as_str()),
                    ("calc_daily_indicators", indicators_payload.as_str()),
                    ("calc_daily_rolling_factors", rolling_payload.as_str()),
                    ("calc_daily_czsc_structure", czsc_payload.as_str()),
                    ("moneyflow", moneyflow_payload.as_str()),
                ] {
                    let (prefix, source) = if source == "moneyflow" {
                        ("sw_l2_main", "moneyflow")
                    } else {
                        ("sw_l2_main_index", source)
                    };
                    add_numeric_context_payload(
                        &mut factors,
                        prefix,
                        source,
                        payload,
                        true,
                        0.0,
                        index_close,
                        stock_count,
                    )?;
                }
                for (column, query_column) in [
                    ("sw_l2_main_pct_change", "industry_pct_change"),
                    (
                        "stock_vs_sw_l2_main_pct_change",
                        "stock_vs_industry_pct_change",
                    ),
                ] {
                    if let Some(value) = optional_option_f64(row, query_column)?
                        && value.is_finite()
                    {
                        factors.insert(column.to_string(), value);
                    }
                }
                if let (Some(amount), Some(stock_count)) = (
                    industry_net_amount.filter(|value| value.is_finite()),
                    stock_count.filter(|value| value.is_finite() && *value > 0.0),
                ) {
                    factors.insert(
                        "sw_l2_main_net_amount_per_stock".to_string(),
                        amount / stock_count,
                    );
                }
            }
        }
        value => anyhow::bail!("unknown index context type: {value}"),
    }
    Ok((ts_code, trade_date, factors))
}

pub(crate) fn add_numeric_context_payload(
    factors: &mut BTreeMap<String, f64>,
    prefix: &str,
    source: &str,
    payload: &str,
    is_member: bool,
    weight_pct: f64,
    index_close: Option<f64>,
    stock_count: Option<f64>,
) -> anyhow::Result<()> {
    let payload: Value = serde_json::from_str(payload)?;
    let Some(fields) = payload.as_object() else {
        return Ok(());
    };
    for (field, value) in fields {
        if !field
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
        {
            continue;
        }
        let Some(policy) = context_factor_policy(source, field) else {
            continue;
        };
        let numeric = match policy.transform {
            ContextFactorTransform::StatusCode => value.as_str().and_then(|status| match status {
                "invalid_source_bar" => Some(0.0),
                "no_finished_bi" => Some(1.0),
                "insufficient_bis_for_zs" => Some(2.0),
                "no_valid_zs" => Some(3.0),
                "ok" => Some(4.0),
                _ => None,
            }),
            ContextFactorTransform::DirectionCode => {
                value.as_str().and_then(|direction| match direction {
                    "up" => Some(1.0),
                    "down" => Some(-1.0),
                    _ => None,
                })
            }
            ContextFactorTransform::AgeCalendarDays => payload_date(&payload, "trade_date")
                .zip(payload_date(&payload, field))
                .filter(|(asof, event)| event <= asof)
                .map(|(asof, event)| (asof - event).num_days() as f64),
            _ => value
                .as_f64()
                .or_else(|| value.as_bool().map(|value| if value { 1.0 } else { 0.0 })),
        }
        .filter(|value| value.is_finite());
        let Some(numeric) = numeric else {
            continue;
        };
        let output_field = context_factor_output_field(source, field, policy.transform);
        let transformed = if !is_member {
            0.0
        } else {
            // The cache stores MACD histogram values doubled; export the conventional histogram.
            let value =
                if source == "calc_daily_indicators" && field.ends_with("_macd_hist_x2_asof") {
                    numeric / 2.0
                } else {
                    numeric
                };
            match policy.transform {
                ContextFactorTransform::Raw
                | ContextFactorTransform::StatusCode
                | ContextFactorTransform::DirectionCode
                | ContextFactorTransform::AgeCalendarDays => value,
                ContextFactorTransform::ToClosePct => {
                    let Some(close) = index_close.filter(|close| close.is_finite() && *close > 0.0)
                    else {
                        continue;
                    };
                    value / close * 100.0
                }
                ContextFactorTransform::PerStock => {
                    let Some(stock_count) =
                        stock_count.filter(|count| count.is_finite() && *count > 0.0)
                    else {
                        continue;
                    };
                    value / stock_count
                }
            }
        };
        if !transformed.is_finite() {
            continue;
        }
        factors.insert(format!("{prefix}_{source}_{output_field}"), transformed);
        if policy.weighted {
            factors.insert(
                format!("{prefix}_weighted_{source}_{output_field}"),
                if is_member {
                    transformed
                        * if weight_pct.is_finite() {
                            weight_pct / 100.0
                        } else {
                            0.0
                        }
                } else {
                    0.0
                },
            );
        }
    }
    if source == "calc_daily_czsc_structure" {
        for period in ["daily", "weekly", "monthly"] {
            for structure in ["last_bi", "latest_zs"] {
                let dates = payload_date(&payload, &format!("{period}_{structure}_start_date"))
                    .zip(payload_date(
                        &payload,
                        &format!("{period}_{structure}_end_date"),
                    ))
                    .zip(payload_date(&payload, "trade_date"));
                if let Some(((start, end), _)) =
                    dates.filter(|((start, end), asof)| start <= end && end <= asof)
                {
                    factors.insert(
                        format!("{prefix}_{source}_{period}_{structure}_duration_calendar_days"),
                        if is_member {
                            (end - start).num_days() as f64
                        } else {
                            0.0
                        },
                    );
                }
            }
        }
    }

    Ok(())
}

pub(crate) fn payload_date(payload: &Value, field: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(payload.get(field)?.as_str()?, "%Y-%m-%d").ok()
}

pub(crate) fn numeric_payload_field(payload: &str, field: &str) -> anyhow::Result<Option<f64>> {
    let value: Value = serde_json::from_str(payload)?;
    Ok(value
        .get(field)
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite()))
}

pub(crate) fn db_native_market_row_from_values(row: DbNativeDailyRow) -> anyhow::Result<MarketRow> {
    let db_factors = db_factor_values_iter(row.db_factors);
    Ok(MarketRow {
        ts_code: row.ts_code,
        trade_date: row.trade_date,
        open: row.open,
        high: row.high,
        low: row.low,
        close: row.close,
        vol: row.vol,
        turnover_rate: row.turnover_rate,
        adj_factor: row.adj_factor,
        db_factors,
    })
}

pub(crate) fn configure_daily_window_session(client: &DuckDbConnection) -> anyhow::Result<()> {
    client.execute_batch(super::sql::DAILY_WINDOW_SESSION_SETTINGS_SQL)
}

pub(crate) fn optional_f64(row: &DuckDbRow, column: &str) -> anyhow::Result<f64> {
    Ok(row.try_get::<Option<f64>>(column)?.unwrap_or(f64::NAN))
}

pub(crate) fn optional_option_f64(row: &DuckDbRow, column: &str) -> anyhow::Result<Option<f64>> {
    row.try_get::<Option<f64>>(column)
}

pub(crate) fn db_factor_values_iter<I, K>(values: I) -> BTreeMap<String, f64>
where
    I: IntoIterator<Item = (K, Option<f64>)>,
    K: Into<String>,
{
    values
        .into_iter()
        .filter_map(|(key, value)| {
            value
                .filter(|value| value.is_finite())
                .map(|value| (key.into(), value))
        })
        .collect()
}

pub struct StockCacheMapper;

impl StockCacheMapper {
    pub fn stream_prepared_cache_factor_keys(
        local_keys: &[&str],
        raw_market_amount_key: &str,
    ) -> Vec<String> {
        let mut keys = DB_NATIVE_FACTOR_COLUMNS
            .iter()
            .chain(DB_NATIVE_SW_L2_FACTOR_COLUMNS.iter())
            .map(|key| (*key).to_string())
            .collect::<std::collections::BTreeSet<_>>();
        keys.extend(db_native_index_context_factor_columns());
        keys.extend(local_keys.iter().map(|key| (*key).to_string()));
        keys.insert(raw_market_amount_key.to_string());
        keys.remove("_source_close_qfq");
        keys.extend(db_native_pick_date_factor_columns());
        keys.into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::StockCacheMapper;

    #[test]
    fn stream_cache_schema_covers_context_factors_and_weighted_sw_l2_columns() {
        let keys = StockCacheMapper::stream_prepared_cache_factor_keys(&["local"], "raw_amount");
        let key_set = keys
            .iter()
            .map(String::as_str)
            .collect::<std::collections::BTreeSet<_>>();
        for key in super::db_native_index_context_factor_columns() {
            assert!(key_set.contains(key.as_str()), "missing {key}");
        }
        assert!(key_set.contains(
            "sw_l2_main_index_weighted_calc_daily_indicators_daily_macd_hist_asof_to_close_pct"
        ));
    }
}
