use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::factors::artifact::{FACTOR_ARTIFACT_VERSION, FACTOR_LIBRARY_VERSION};
use crate::factors::market_state::MARKET_STATE_COLUMNS;
use crate::factors::stk_factor_pro;
use crate::model::Method;

mod contract;

pub const MANIFEST_SCHEMA_VERSION: u32 = 1;

pub const INDEX_CONTEXT_FACTOR_PREFIXES: &[&str] = &[
    "market_index_",
    "sw_l2_main_index_",
    "sw_l2_main_moneyflow_",
];

pub const INDEX_BENCHMARK_ALIASES: &[&str] = &[
    "sse50",
    "csi300",
    "csi500",
    "guozheng2000",
    "chinext",
    "sci50",
    "bse50",
    "csi_a50",
    "csi_dividend",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrefixPatternSpec {
    pub prefix: String,
    pub excluded_substrings: Vec<String>,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MethodFactorManifest {
    pub method: String,
    pub raw_factor_columns: Vec<String>,
    pub training_categorical_columns: Vec<String>,
    pub training_macd_numeric_columns: Vec<String>,
    pub context_numeric_columns: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactorManifest {
    pub schema_version: u32,
    pub artifact_version: u32,
    pub factor_library_version: String,
    pub index_context_factor_prefixes: Vec<String>,
    pub index_benchmark_aliases: Vec<String>,
    pub czsc_categorical_columns: Vec<String>,
    pub stk_factor_pro_columns: Vec<String>,
    pub dynamic_prefix_patterns: Vec<PrefixPatternSpec>,
    pub methods: BTreeMap<String, MethodFactorManifest>,
}

const CZSC_BASE_CATEGORICAL_COLUMNS: &[&str] = &[
    "czsc_status",
    "czsc_last_bi_direction",
    "czsc_zs_region",
    "czsc_pricing_lifecycle_state",
    "czsc_zs_lifecycle_state",
];

const B2_EXTRA_CATEGORICAL_COLUMNS: &[&str] = &[
    "listing_board",
    "signal",
    "daily_macd_phase_type",
    "daily_macd_wave_stage",
    "weekly_macd_phase_type",
    "weekly_macd_wave_stage",
    "weekly_daily_combo_type",
];

const MACD_STATE_CATEGORICAL_ALIASES: &[&str] = &[
    "macd_state_daily_phase_type",
    "macd_state_daily_wave_stage",
    "macd_state_weekly_phase_type",
    "macd_state_weekly_wave_stage",
    "macd_state_weekly_daily_combo_type",
];

const B2_TRAINING_MACD_NUMERIC_COLUMNS: &[&str] = &[
    "macd_phase",
    "daily_macd_wave_index",
    "weekly_macd_wave_index",
];

const RAW_COMMON_HEAD_COLUMNS: &[&str] = &[
    "close_to_ma25_pct",
    "close_to_zxdkx_pct",
    "ma25_to_zxdkx_pct",
    "ma25_slope_5d_pct",
    "prev_close_to_ma25_pct",
    "prev_close_above_ma25",
    "close_to_weekly_ma25_pct",
    "prev_close_to_weekly_ma25_pct",
    "prev_close_above_weekly_ma25",
    "zxdkx_slope_5d_pct",
    "zxdq_slope_5d_pct",
    "low_to_ma25_pct",
    "near_ma25_support_flag",
    "ma_aligned_flag",
    "zxdkx_up_1d_flag",
    "daily_rising_initial_flag",
    "macd_top_divergence_flag",
    "box_position_120d_pct",
    "box_mid_position_120d_pct",
    "close_to_120d_max_pct",
    "close_to_120d_min_pct",
    "close_to_120d_range_center_pct",
    "breakout_distance_120d_pct",
    "range_floor_distance_120d_pct",
    "range_width_120d_pct",
    "latest_bar_position_pct",
    "volume_to_ma5_ratio",
    "volume_to_ma20_ratio",
    "volume_ma60_to_ma1y_ratio",
    "bullish_reclaim_bearish_count_20d",
    "bullish_reclaim_bearish_count_10w",
    "volume_ma5_to_ma20_ratio",
    "close_to_close_ma5_pct",
    "close_to_20d_max_close_pct",
    "pct_chg_1d",
    "price_up_1d_flag",
    "volume_up_1d_flag",
    "turnover_to_ma5_ratio",
    "range_compression_20d",
    "range_compression_40d",
    "abnormal_volume_event_days_ago",
    "abnormal_volume_to_ma20_ratio",
    "abnormal_event_body_pct",
    "abnormal_event_price_to_current_pct",
    "post_abnormal_min_body_to_event_price_pct",
    "post_abnormal_drawdown_pct",
    "abnormal_redundant_position_pct",
    "macd_dif_to_close_pct",
    "macd_dea_to_close_pct",
    "macd_hist_to_close_pct",
    "macd_hist_delta_to_close_pct",
    "macd_hist_slope_3d_to_close_pct",
    "macd_hist_positive_flag",
    "boll_width_pct",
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
    "turnover_rate_f",
    "dist_to_up_limit_pct",
    "dist_to_down_limit_pct",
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
    "turnover_n",
];

const RAW_COMMON_CYQ_COLUMNS: &[&str] = &[
    "cyq_winner_rate",
    "cyq_cost_50_to_close_pct",
    "cyq_cost_85_to_close_pct",
    "cyq_weight_avg_to_close_pct",
    "cyq_cost_70_width_pct",
    "cyq_cost_90_width_pct",
    "cyq_chips_near_close_5pct",
    "cyq_chips_overhead_10pct",
    "cyq_chips_support_10pct",
    "cyq_chips_peak_to_close_pct",
    "cyq_chips_std_to_close_pct",
];

const CZSC_BASE_RAW_COLUMNS: &[&str] = &[
    "czsc_snapshot_available",
    "czsc_source_bar_valid",
    "czsc_available_finished_bi_count",
    "czsc_recent_bi_count",
    "czsc_bi_available",
    "czsc_close_to_last_bi_high_pct",
    "czsc_close_to_last_bi_low_pct",
    "czsc_close_to_last_bi_mid_pct",
    "czsc_last_bi_range_width_pct",
    "czsc_last_bi_move_pct",
    "czsc_last_bi_duration_trade_days",
    "czsc_zs_available",
    "czsc_close_to_zs_zg_pct",
    "czsc_close_to_zs_zd_pct",
    "czsc_close_to_zs_zz_pct",
    "czsc_zs_width_pct",
    "czsc_zs_bi_count",
    "czsc_zs_duration_trade_days",
    "czsc_recent_peak_available",
    "czsc_close_to_recent_peak_pct",
    "czsc_recent_peak_age_trade_days",
    "czsc_pricing_line_available",
    "czsc_pricing_line_missing_after_peak",
    "czsc_close_to_pricing_line_pct",
    "czsc_pricing_line_age_trade_days",
    "czsc_pricing_bear_body_pct",
    "czsc_pricing_bear_amplitude_pct",
    "czsc_close_to_pricing_bear_high_pct",
    "czsc_close_to_pricing_bear_low_pct",
    "czsc_close_to_pricing_bear_close_pct",
    "czsc_pricing_line_active_flag",
    "czsc_pricing_cycle_count",
    "czsc_pricing_failed_cycle_count",
    "czsc_pricing_pullback_count",
    "czsc_pricing_days_since_breakout",
    "czsc_pricing_days_since_first_pullback",
    "czsc_pricing_days_since_latest_pullback",
    "czsc_pricing_latest_pullback_distance_pct",
    "czsc_pricing_latest_pullback_volume_to_breakout",
    "czsc_pricing_latest_pullback_volume_to_prev5",
    "czsc_pricing_latest_pullback_shrink_flag",
    "czsc_pricing_pullback_today_flag",
    "czsc_zs_upper_active_flag",
    "czsc_zs_cycle_count",
    "czsc_zs_failed_cycle_count",
    "czsc_zs_pullback_count",
    "czsc_zs_days_since_breakout",
    "czsc_zs_days_since_first_pullback",
    "czsc_zs_days_since_latest_pullback",
    "czsc_zs_latest_pullback_distance_pct",
    "czsc_zs_latest_pullback_volume_to_breakout",
    "czsc_zs_latest_pullback_volume_to_prev5",
    "czsc_zs_latest_pullback_shrink_flag",
    "czsc_zs_pullback_today_flag",
    "intraday_czsc_close_to_last_bi_high_pct",
    "intraday_czsc_close_to_last_bi_low_pct",
    "intraday_czsc_close_to_last_bi_mid_pct",
    "intraday_czsc_close_to_zs_zg_pct",
    "intraday_czsc_close_to_zs_zd_pct",
    "intraday_czsc_close_to_zs_zz_pct",
    "intraday_czsc_close_to_recent_peak_pct",
    "intraday_czsc_close_to_pricing_line_pct",
    "intraday_czsc_close_to_pricing_bear_high_pct",
    "intraday_czsc_close_to_pricing_bear_low_pct",
    "intraday_czsc_close_to_pricing_bear_close_pct",
];

const DB_NATIVE_SPECIAL_HEAD_COLUMNS: &[&str] = &[
    "structure_box_position_120d_pct",
    "structure_box_mid_position_120d_pct",
    "structure_close_to_120d_max_pct",
    "structure_close_to_120d_min_pct",
    "structure_close_to_120d_range_center_pct",
    "structure_range_width_120d_pct",
    "structure_range_compression_20d",
    "structure_range_compression_40d",
    "structure_close_to_ma25_pct",
    "structure_low_to_ma25_pct",
    "structure_near_ma25_support_flag",
    "structure_ma25_slope_5d_pct",
    "structure_ma_aligned_flag",
    "structure_zxdkx",
    "structure_close_to_zxdkx_pct",
    "structure_zxdq_slope_5d_pct",
    "structure_zxdkx_slope_5d_pct",
    "macd_state_phase_score",
    "macd_state_daily_phase_type",
    "macd_state_daily_wave_index",
    "macd_state_daily_wave_stage",
    "macd_state_weekly_phase_type",
    "macd_state_weekly_wave_index",
    "macd_state_weekly_wave_stage",
    "macd_state_weekly_daily_combo_type",
    "macd_state_daily_rising_initial_flag",
    "macd_state_top_divergence_flag",
    "macd_daily_dif_to_close_pct",
    "macd_daily_dea_to_close_pct",
    "macd_daily_hist_to_close_pct",
    "macd_daily_hist_delta_to_close_pct",
    "macd_daily_hist_slope_3d_to_close_pct",
    "macd_daily_hist_positive_flag",
    "macd_weekly_dea_pctile",
    "macd_weekly_hist",
    "macd_monthly_dea_pctile",
    "macd_monthly_hist",
    "volume_event_abnormal_days_ago",
    "volume_event_abnormal_to_ma20_ratio",
    "volume_event_body_pct",
    "volume_event_price_to_current_pct",
    "volume_event_post_drawdown_pct",
    "volume_event_redundant_position_pct",
    "bar_close_position_pct",
    "bar_upper_shadow_pct",
    "signal_bullish_engulf_prev_bearish_flag",
    "signal_bullish_engulf_volume_ratio",
    "signal_yang_engulf_ma25_flag",
];

const DB_NATIVE_SPECIAL_TAIL_COLUMNS: &[&str] = &[
    "macd_daily_dea_pctile",
    "macd_daily_period_count",
    "close_to_rolling_ma144_pct",
    "close_to_rolling_ma220_pct",
];

const SW_L2_RAW_COLUMNS: &[&str] = &[
    "sw_l2_membership_current_flag",
    "sw_l2_main_pct_change",
    "sw_l2_main_net_amount_per_stock",
    "stock_vs_sw_l2_main_pct_change",
];

const B2_RDAGENT_RAW_COLUMNS: &[&str] = &[
    "D",
    "close_to_lt_r_pct",
    "lt_r_to_ma60_pct",
    "bar_close_position",
    "upper_shadow_pct",
    "weekly_dea_pctile",
    "weekly_macd_hist",
    "monthly_dea_pctile",
    "monthly_macd_hist",
    "b2_bullish_engulf_prev_bearish_flag",
    "b2_volume_bullish_engulf_prev_bearish_flag",
    "b2_bullish_engulf_volume_ratio",
    "b2_yang_engulf_ma25",
    "b2_yang_engulf_ma25_vol_ratio",
    "b2_yang_engulf_ma25_strength",
];

const MA25_SPECIFIC_RAW_COLUMNS: &[&str] = &[
    "ma25_daily_macd_wave_index",
    "ma25_weekly_macd_wave_index",
    "ma25_daily_macd_rising_initial_flag",
    "ma25_weekly_macd_rising_initial_flag",
    "ma25_daily_macd_top_divergence_flag",
    "ma25_weekly_macd_top_divergence_flag",
    "ma25_weekly_daily_constructive_combo_flag",
    "ma25_bullish_engulf_prev_bearish_flag",
    "ma25_volume_bullish_engulf_prev_bearish_flag",
    "ma25_bullish_engulf_volume_ratio",
];

const MA25_EXCLUDED_RAW_COLUMNS: &[&str] = &["cyq_cost_85_to_close_pct"];

const MA25_KDJ_WEEKLY_MONTHLY_MACD_RAW_COLUMNS: &[&str] = &[
    "kdj_k_qfq",
    "kdj_d_qfq",
    "kdj_j_qfq",
    "macd_weekly_dif",
    "macd_weekly_dea",
    "macd_weekly_period_count",
    "macd_monthly_dif",
    "macd_monthly_dea",
    "macd_monthly_period_count",
];

const MA25_VALUATION_MARKET_CAP_RSI_RAW_COLUMNS: &[&str] = &[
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
    "rsi_qfq_6",
    "rsi_qfq_12",
    "rsi_qfq_24",
];

fn czsc_categorical_columns() -> Vec<String> {
    let mut cols: Vec<String> = CZSC_BASE_CATEGORICAL_COLUMNS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    for period in ["weekly", "monthly"] {
        for field in ["status", "last_bi_direction", "zs_region"] {
            cols.push(format!("czsc_{period}_{field}"));
        }
    }
    cols
}

fn czsc_raw_factor_columns() -> Vec<String> {
    let mut cols: Vec<String> = CZSC_BASE_RAW_COLUMNS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    cols.push("czsc_period_complete".to_string());
    for field in [
        "last_bi_start",
        "last_bi_end",
        "zs_start",
        "zs_end",
        "recent_peak",
        "pricing_line",
    ] {
        cols.push(format!("czsc_{field}_age_calendar_days"));
    }
    for field in ["last_bi", "zs"] {
        cols.push(format!("czsc_{field}_duration_calendar_days"));
    }
    let snapshot_cols: Vec<String> = cols
        .iter()
        .filter(|field| {
            field.starts_with("czsc_")
                && ![
                    "lifecycle",
                    "active_flag",
                    "cycle_count",
                    "pullback",
                    "days_since_breakout",
                ]
                .iter()
                .any(|token| field.contains(token))
        })
        .cloned()
        .collect();
    for period in ["weekly", "monthly"] {
        for field in &snapshot_cols {
            cols.push(field.replacen("czsc_", &format!("czsc_{period}_"), 1));
        }
    }
    cols
}

fn raw_common_columns() -> Vec<String> {
    let mut cols: Vec<String> = RAW_COMMON_HEAD_COLUMNS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    cols.extend(
        MARKET_STATE_COLUMNS
            .iter()
            .map(|column| (*column).to_string()),
    );
    for alias in INDEX_BENCHMARK_ALIASES {
        cols.push(format!("market_index_{alias}_member_flag"));
        cols.push(format!("market_index_{alias}_weight_pct"));
    }
    cols.extend(RAW_COMMON_CYQ_COLUMNS.iter().map(|s| (*s).to_string()));
    cols
}

fn db_native_special_structure_columns() -> Vec<String> {
    let mut cols: Vec<String> = DB_NATIVE_SPECIAL_HEAD_COLUMNS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    cols.extend(czsc_raw_factor_columns());
    for period in ["weekly", "monthly"] {
        for component in ["k", "d", "j"] {
            cols.push(format!("kdj_{period}_{component}"));
        }
    }
    cols.extend(
        DB_NATIVE_SPECIAL_TAIL_COLUMNS
            .iter()
            .map(|s| (*s).to_string()),
    );
    cols
}

fn method_manifest(method: Method, stk_factor_pro_columns: &[String]) -> MethodFactorManifest {
    let raw_common = raw_common_columns();
    let special = db_native_special_structure_columns();
    let sw_l2: Vec<String> = SW_L2_RAW_COLUMNS.iter().map(|s| (*s).to_string()).collect();

    match method {
        Method::B2 => {
            let mut raw = raw_common;
            raw.extend(special);
            raw.extend(sw_l2);
            raw.extend(B2_RDAGENT_RAW_COLUMNS.iter().map(|s| (*s).to_string()));

            let mut cat: Vec<String> = B2_EXTRA_CATEGORICAL_COLUMNS
                .iter()
                .map(|s| (*s).to_string())
                .collect();
            cat.extend(czsc_categorical_columns());

            MethodFactorManifest {
                method: method.as_str().to_string(),
                raw_factor_columns: raw,
                training_categorical_columns: cat,
                training_macd_numeric_columns: B2_TRAINING_MACD_NUMERIC_COLUMNS
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect(),
                context_numeric_columns: Vec::new(),
            }
        }
        Method::Scm | Method::Pbm => {
            let mut raw: Vec<String> = raw_common
                .into_iter()
                .filter(|col| !MA25_EXCLUDED_RAW_COLUMNS.contains(&col.as_str()))
                .collect();
            raw.extend(special);
            raw.extend(sw_l2);
            raw.extend(MA25_SPECIFIC_RAW_COLUMNS.iter().map(|s| (*s).to_string()));
            raw.extend(
                MA25_KDJ_WEEKLY_MONTHLY_MACD_RAW_COLUMNS
                    .iter()
                    .map(|s| (*s).to_string()),
            );
            raw.extend(
                MA25_VALUATION_MARKET_CAP_RSI_RAW_COLUMNS
                    .iter()
                    .map(|s| (*s).to_string()),
            );
            raw.extend_from_slice(stk_factor_pro_columns);

            let mut cat = vec!["signal".to_string()];
            cat.extend(czsc_categorical_columns());
            cat.extend(
                MACD_STATE_CATEGORICAL_ALIASES
                    .iter()
                    .map(|s| (*s).to_string()),
            );

            MethodFactorManifest {
                method: method.as_str().to_string(),
                raw_factor_columns: raw,
                training_categorical_columns: cat,
                training_macd_numeric_columns: Vec::new(),
                context_numeric_columns: Vec::new(),
            }
        }
    }
}

pub fn build_factor_manifest() -> FactorManifest {
    let stk_factor_pro_columns = stk_factor_pro::output_columns();
    let methods = [Method::B2, Method::Scm, Method::Pbm]
        .into_iter()
        .map(|method| {
            (
                method.as_str().to_string(),
                method_manifest(method, &stk_factor_pro_columns),
            )
        })
        .collect();
    let dynamic_prefix_patterns = INDEX_CONTEXT_FACTOR_PREFIXES
        .iter()
        .map(|prefix| PrefixPatternSpec {
            prefix: (*prefix).to_string(),
            excluded_substrings: vec!["ths".to_string()],
            kind: "numeric".to_string(),
        })
        .collect();
    let manifest = FactorManifest {
        schema_version: MANIFEST_SCHEMA_VERSION,
        artifact_version: FACTOR_ARTIFACT_VERSION,
        factor_library_version: FACTOR_LIBRARY_VERSION.to_string(),
        index_context_factor_prefixes: INDEX_CONTEXT_FACTOR_PREFIXES
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        index_benchmark_aliases: INDEX_BENCHMARK_ALIASES
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        czsc_categorical_columns: czsc_categorical_columns(),
        stk_factor_pro_columns,
        dynamic_prefix_patterns,
        methods,
    };
    let errors = contract::validation_errors(&manifest);
    assert!(
        errors.is_empty(),
        "invalid factor manifest:\n{}",
        errors.join("\n")
    );
    manifest
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn factor_manifest_static_columns_have_typed_family_descriptors() {
        use crate::factors::family::{FactorDescriptor, FactorFamily, FactorKind};
        use crate::factors::profile::factor_profile_for_method;

        let manifest = build_factor_manifest();
        for method in [Method::B2, Method::Scm, Method::Pbm] {
            let declared: BTreeMap<_, _> = factor_profile_for_method(method)
                .history_families()
                .flat_map(FactorFamily::descriptors)
                .filter_map(|descriptor| match descriptor {
                    FactorDescriptor::Static { name, kind, .. } => Some((name, kind)),
                    _ => None,
                })
                .collect();

            let spec = &manifest.methods[method.as_str()];
            for (name, kind) in [
                ("czsc_snapshot_available", FactorKind::Bool),
                ("close_to_rolling_ma144_pct", FactorKind::Numeric),
                ("macd_state_daily_phase_type", FactorKind::Category),
            ] {
                assert!(spec.raw_factor_columns.iter().any(|column| column == name));
                assert_eq!(declared.get(name), Some(&kind), "{method}: {name}");
            }
        }
    }

    #[test]
    fn static_contract_identifies_missing_columns_and_unbacked_manifest_entries() {
        let mut manifest = build_factor_manifest();
        let b2 = manifest.methods.get_mut("b2").unwrap();
        b2.raw_factor_columns
            .retain(|col| col != "close_to_ma25_pct");
        b2.raw_factor_columns.extend([
            "market_index_csi300_undeclared".to_string(),
            "arbitrary_db_input".to_string(),
            "volume_ratio".to_string(),
        ]);
        b2.training_macd_numeric_columns.clear();

        let errors = contract::validation_errors(&manifest);
        assert_eq!(
            errors,
            [
                "b2: unexpected raw_factor_columns entry market_index_csi300_undeclared (no declared static source)",
                "b2: unexpected raw_factor_columns entry arbitrary_db_input (no declared static source)",
                "b2: unexpected raw_factor_columns entry volume_ratio (stk_factor_pro declares Numeric, excluded from training)",
                "b2: ma_support column close_to_ma25_pct missing from raw_factor_columns",
                "b2: b2_semantic column daily_macd_wave_index missing from training_macd_numeric_columns",
                "b2: b2_semantic column macd_phase missing from training_macd_numeric_columns",
                "b2: b2_semantic column weekly_macd_wave_index missing from training_macd_numeric_columns",
            ]
        );
    }

    #[test]
    fn macd_aliases_keep_their_method_specific_training_classification() {
        let mut manifest = build_factor_manifest();
        let b2 = manifest.methods.get_mut("b2").unwrap();
        let alias = "macd_state_daily_phase_type";
        b2.training_categorical_columns.push(alias.to_string());
        manifest
            .methods
            .get_mut("scm")
            .unwrap()
            .training_categorical_columns
            .retain(|col| col != alias);

        let errors = contract::validation_errors(&manifest);
        assert_eq!(
            errors,
            [
                "b2: unexpected training_categorical_columns entry macd_state_daily_phase_type (schema_alias declares Category for another use)",
                "scm: ma25_semantic column macd_state_daily_phase_type missing from training_categorical_columns",
            ]
        );
    }

    #[test]
    fn cyq_manifest_columns_match_enricher_outputs() {
        use crate::factors::cyq::{CyqPerfRow, cyq_factors_for_close};
        use crate::factors::cyq_chips::{CyqChip, chips_factors_for_close};
        use std::collections::BTreeSet;

        let cyq_perf = cyq_factors_for_close(
            &CyqPerfRow {
                ts_code: "000001.SZ".to_string(),
                cost_5pct: Some(8.0),
                cost_15pct: Some(9.0),
                cost_50pct: Some(10.0),
                cost_85pct: Some(11.0),
                cost_95pct: Some(12.0),
                weight_avg: Some(10.0),
                winner_rate: Some(60.0),
            },
            10.0,
        )
        .unwrap();
        let cyq_chips = chips_factors_for_close(
            &[CyqChip {
                price: 10.0,
                percent: 100.0,
            }],
            10.0,
        )
        .unwrap();
        let emitted: BTreeSet<_> = cyq_perf
            .keys()
            .chain(cyq_chips.keys())
            .map(String::as_str)
            .collect();
        assert_eq!(emitted, RAW_COMMON_CYQ_COLUMNS.iter().copied().collect());
    }

    #[test]
    fn factor_manifest_exposes_version_methods_and_unique_columns() {
        let manifest = build_factor_manifest();
        assert_eq!(manifest.schema_version, MANIFEST_SCHEMA_VERSION);
        assert_eq!(manifest.artifact_version, FACTOR_ARTIFACT_VERSION);
        assert_eq!(manifest.factor_library_version, FACTOR_LIBRARY_VERSION);
        assert_eq!(manifest.methods.len(), 3);

        for method in ["b2", "scm", "pbm"] {
            let spec = manifest
                .methods
                .get(method)
                .unwrap_or_else(|| panic!("missing method {method}"));
            let unique_raw: HashSet<&str> =
                spec.raw_factor_columns.iter().map(String::as_str).collect();
            assert_eq!(
                unique_raw.len(),
                spec.raw_factor_columns.len(),
                "duplicate raw factor column in manifest for {method}"
            );
            let unique_cat: HashSet<&str> = spec
                .training_categorical_columns
                .iter()
                .map(String::as_str)
                .collect();
            assert_eq!(
                unique_cat.len(),
                spec.training_categorical_columns.len(),
                "duplicate categorical column in manifest for {method}"
            );
        }

        assert!(
            !manifest.methods["b2"]
                .training_categorical_columns
                .contains(&"signal_type".to_string())
        );

        assert_eq!(manifest.methods["b2"].raw_factor_columns.len(), 350);
        assert_eq!(manifest.methods["scm"].raw_factor_columns.len(), 438);
        assert_eq!(manifest.methods["pbm"].raw_factor_columns.len(), 438);
    }

    #[test]
    fn factor_manifest_exposes_czsc_and_stk_factor_pro_column_groups() {
        let manifest = build_factor_manifest();
        assert_eq!(manifest.czsc_categorical_columns.len(), 11);
        assert!(
            manifest
                .czsc_categorical_columns
                .contains(&"czsc_weekly_status".to_string())
        );
        assert_eq!(manifest.stk_factor_pro_columns.len(), 72);
        assert!(
            manifest
                .stk_factor_pro_columns
                .contains(&"free_to_float_share_pct".to_string())
        );
    }
}
