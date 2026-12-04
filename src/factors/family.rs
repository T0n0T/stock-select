use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde_json::json;

use crate::factors::abnormal_volume::push_abnormal_volume_event_factors;
use crate::factors::candlestick::{
    bullish_reclaim_bearish_count_10w, bullish_reclaim_bearish_count_20d,
};
use crate::factors::czsc::push_czsc_factors;
use crate::factors::history::StockHistoryView;
use crate::factors::ma::{push_ma_support_factors, push_ma25_position_factors};
use crate::factors::macd::push_macd_numeric_factors;
use crate::factors::price_position::{push_price_position_factors, push_range_compression};
use crate::factors::semantic::{push_b2_semantic_factors, push_ma25_semantic_factors};
use crate::factors::series::{FactorList, mean_tail, push_number, round4};
use crate::factors::stk_factor_pro::push_stk_factor_pro_factors;
use crate::factors::types::FactorValue;
use crate::factors::volume::{push_volume_turnover_factors, volume_ma60_to_ma1y_ratio};
use crate::factors::writer::FactorWriter;
use crate::factors::zx::push_zx_pullback_factors;
use crate::model::Method;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FactorKind {
    Numeric,
    Category,
    Bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FactorScope {
    Stock,
    MarketState,
    DbExtra,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FactorDescriptor {
    Static {
        name: &'static str,
        kind: FactorKind,
        scope: FactorScope,
    },
    PrefixPattern {
        prefix: &'static str,
        kind: FactorKind,
        scope: FactorScope,
    },
}

pub struct FactorContext<'a> {
    pub method: Method,
    pub signal: Option<&'a str>,
    pub environment_state: Option<&'a str>,
}

pub trait FactorFamily: Sync {
    fn id(&self) -> &'static str;

    fn descriptors(&self) -> &'static [FactorDescriptor] {
        &[]
    }

    fn compute(
        &self,
        history: &StockHistoryView<'_>,
        ctx: &FactorContext<'_>,
        out: &mut FactorWriter,
    );
}

#[derive(Debug, Default, Clone, Copy)]
pub struct CandlestickReclaimFamily;

impl FactorFamily for CandlestickReclaimFamily {
    fn id(&self) -> &'static str {
        "candlestick_reclaim"
    }

    fn compute(
        &self,
        history: &StockHistoryView<'_>,
        _ctx: &FactorContext<'_>,
        out: &mut FactorWriter,
    ) {
        if history.is_empty() {
            return;
        }
        let mut factors = FactorList::new();
        push_number(
            &mut factors,
            "bullish_reclaim_bearish_count_20d",
            bullish_reclaim_bearish_count_20d(history.open(), history.close()),
        );
        let dated_candles = history.dated_candles();
        push_number(
            &mut factors,
            "bullish_reclaim_bearish_count_10w",
            dated_candles
                .as_deref()
                .and_then(bullish_reclaim_bearish_count_10w),
        );
        out.extend_unique(factors);
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct MaSupportFamily;

impl FactorFamily for MaSupportFamily {
    fn id(&self) -> &'static str {
        "ma_support"
    }

    fn compute(
        &self,
        history: &StockHistoryView<'_>,
        _ctx: &FactorContext<'_>,
        out: &mut FactorWriter,
    ) {
        if history.is_empty() {
            return;
        }
        let ma25_values = history.ma25().iter().copied().flatten().collect::<Vec<_>>();
        let mut factors = FactorList::new();
        push_ma_support_factors(
            &mut factors,
            history.latest_close(),
            history.latest_low(),
            history.ma25().last().copied().flatten(),
            history.zxdkx().last().copied().flatten(),
            &ma25_values,
        );
        out.extend_unique(factors);
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ZxPullbackFamily;

impl FactorFamily for ZxPullbackFamily {
    fn id(&self) -> &'static str {
        "zx_pullback"
    }

    fn compute(
        &self,
        history: &StockHistoryView<'_>,
        _ctx: &FactorContext<'_>,
        out: &mut FactorWriter,
    ) {
        if history.is_empty() {
            return;
        }
        let zxdkx_values = history
            .zxdkx()
            .iter()
            .copied()
            .flatten()
            .collect::<Vec<_>>();
        let zxdq_values = history.zxdq().iter().copied().flatten().collect::<Vec<_>>();
        let zxdkx = history.zxdkx();
        let mut factors = FactorList::new();
        push_zx_pullback_factors(
            &mut factors,
            history.latest_close(),
            history.ma25().last().copied().flatten(),
            zxdkx.last().copied().flatten(),
            zxdkx.iter().rev().nth(1).copied().flatten(),
            &zxdkx_values,
            &zxdq_values,
        );
        out.extend_unique(factors);
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct PricePositionFamily;

impl FactorFamily for PricePositionFamily {
    fn id(&self) -> &'static str {
        "price_position"
    }

    fn compute(
        &self,
        history: &StockHistoryView<'_>,
        _ctx: &FactorContext<'_>,
        out: &mut FactorWriter,
    ) {
        if history.is_empty() {
            return;
        }
        let mut factors = FactorList::new();
        push_price_position_factors(
            &mut factors,
            history.close(),
            history.high(),
            history.low(),
            history.latest_close(),
            history.latest_low(),
            history.latest_high(),
            history.previous_close(),
            mean_tail(history.close(), 5),
        );
        out.extend_unique(factors);
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct VolumeTurnoverFamily;

impl FactorFamily for VolumeTurnoverFamily {
    fn id(&self) -> &'static str {
        "volume_turnover"
    }

    fn compute(
        &self,
        history: &StockHistoryView<'_>,
        _ctx: &FactorContext<'_>,
        out: &mut FactorWriter,
    ) {
        if history.is_empty() {
            return;
        }
        let turnover_basis = history.turnover_basis();
        let avg_turnover5 = if turnover_basis.len() >= 5 {
            turnover_basis[turnover_basis.len() - 5..]
                .iter()
                .copied()
                .collect::<Option<Vec<_>>>()
                .and_then(|values| mean_tail(&values, 5))
        } else {
            None
        };
        let mut factors = FactorList::new();
        push_volume_turnover_factors(
            &mut factors,
            history.latest_volume(),
            history.previous_volume(),
            mean_tail(history.volume(), 5),
            mean_tail(history.volume(), 20),
            history.latest_turnover_rate(),
            avg_turnover5,
        );
        push_number(
            &mut factors,
            "volume_ma60_to_ma1y_ratio",
            history
                .latest_trade_date()
                .and_then(|date| volume_ma60_to_ma1y_ratio(&history.dated_volume(), date)),
        );
        out.extend_unique(factors);
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct MacdNumericFamily;

impl FactorFamily for MacdNumericFamily {
    fn id(&self) -> &'static str {
        "macd_numeric"
    }

    fn compute(
        &self,
        history: &StockHistoryView<'_>,
        _ctx: &FactorContext<'_>,
        out: &mut FactorWriter,
    ) {
        if history.is_empty() {
            return;
        }
        let (derived_dif, derived_dea, derived_hist) = history.derived_macd();
        let mut factors = FactorList::new();
        push_macd_numeric_factors(
            &mut factors,
            history.dif(),
            history.dea(),
            history.macd_hist(),
            derived_dif,
            derived_dea,
            derived_hist,
            history.latest_close(),
        );
        out.extend_unique(factors);
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct RangeCompressionFamily;

impl FactorFamily for RangeCompressionFamily {
    fn id(&self) -> &'static str {
        "range_compression"
    }

    fn compute(
        &self,
        history: &StockHistoryView<'_>,
        _ctx: &FactorContext<'_>,
        out: &mut FactorWriter,
    ) {
        if history.is_empty() {
            return;
        }
        let mut factors = FactorList::new();
        push_range_compression(
            &mut factors,
            history.high(),
            history.low(),
            history.latest_close(),
            20,
        );
        push_range_compression(
            &mut factors,
            history.high(),
            history.low(),
            history.latest_close(),
            40,
        );
        out.extend_unique(factors);
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct AbnormalVolumeFamily;

impl FactorFamily for AbnormalVolumeFamily {
    fn id(&self) -> &'static str {
        "abnormal_volume"
    }

    fn compute(
        &self,
        history: &StockHistoryView<'_>,
        _ctx: &FactorContext<'_>,
        out: &mut FactorWriter,
    ) {
        if history.is_empty() {
            return;
        }
        let mut factors = FactorList::new();
        push_abnormal_volume_event_factors(
            &mut factors,
            history.open(),
            history.close(),
            history.volume(),
            history.latest_close(),
        );
        out.extend_unique(factors);
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct CzscFamily;

impl FactorFamily for CzscFamily {
    fn id(&self) -> &'static str {
        "czsc"
    }

    fn compute(
        &self,
        history: &StockHistoryView<'_>,
        _ctx: &FactorContext<'_>,
        out: &mut FactorWriter,
    ) {
        if !history.is_empty() {
            let mut factors = FactorList::new();
            push_czsc_factors(&mut factors, history.as_input_rows());
            out.extend_unique(factors);
        }
        record_czsc_snapshot_diagnostic(out, history.latest_db_factors());
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Ma25PositionFamily;

impl FactorFamily for Ma25PositionFamily {
    fn id(&self) -> &'static str {
        "ma25_position"
    }

    fn compute(
        &self,
        history: &StockHistoryView<'_>,
        _ctx: &FactorContext<'_>,
        out: &mut FactorWriter,
    ) {
        if history.is_empty() {
            return;
        }
        let mut factors = FactorList::new();
        push_ma25_position_factors(
            &mut factors,
            history.previous_close().filter(|value| value.is_finite()),
            history
                .ma25()
                .iter()
                .rev()
                .nth(1)
                .copied()
                .flatten()
                .filter(|value| value.is_finite()),
            history.weekly_closes(),
        );
        out.extend_unique(factors);
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct B2SemanticFamily;

impl FactorFamily for B2SemanticFamily {
    fn id(&self) -> &'static str {
        "b2_semantic"
    }

    fn compute(
        &self,
        history: &StockHistoryView<'_>,
        ctx: &FactorContext<'_>,
        out: &mut FactorWriter,
    ) {
        if history.is_empty() {
            return;
        }
        let mut factors = FactorList::new();
        push_b2_semantic_factors(
            &mut factors,
            history.as_input_rows(),
            ctx.signal,
            ctx.environment_state,
            history.ma60().last().copied().flatten(),
        );
        out.extend_overwrite(factors);
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Ma25SemanticFamily;

impl FactorFamily for Ma25SemanticFamily {
    fn id(&self) -> &'static str {
        "ma25_semantic"
    }

    fn compute(
        &self,
        history: &StockHistoryView<'_>,
        _ctx: &FactorContext<'_>,
        out: &mut FactorWriter,
    ) {
        if history.is_empty() {
            return;
        }
        let mut factors = FactorList::new();
        push_ma25_semantic_factors(&mut factors, history.as_input_rows());
        out.extend_overwrite(factors);
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct DbExtrasFamily;

impl FactorFamily for DbExtrasFamily {
    fn id(&self) -> &'static str {
        "db_extras"
    }

    fn compute(
        &self,
        history: &StockHistoryView<'_>,
        _ctx: &FactorContext<'_>,
        out: &mut FactorWriter,
    ) {
        let Some(db_factors) = history.latest_db_factors() else {
            return;
        };
        for period in [144, 220] {
            let value = db_factors
                .get(&format!("rolling_ma{period}_qfq"))
                .filter(|line| line.is_finite() && **line > 0.0)
                .map(|line| (history.latest_close().unwrap_or_default() / line - 1.0) * 100.0);
            out.number(format!("close_to_rolling_ma{period}_pct"), value);
        }
        for (key, value) in db_factors {
            if key == "_raw_market_amount" || key.starts_with('_') {
                continue;
            }
            out.insert_overwrite(
                key.clone(),
                value
                    .is_finite()
                    .then_some(*value)
                    .map(round4)
                    .map_or(FactorValue::Missing, FactorValue::Number),
            );
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct StkFactorProFamily;

impl FactorFamily for StkFactorProFamily {
    fn id(&self) -> &'static str {
        "stk_factor_pro"
    }

    fn compute(
        &self,
        history: &StockHistoryView<'_>,
        _ctx: &FactorContext<'_>,
        out: &mut FactorWriter,
    ) {
        if history.is_empty() {
            return;
        }
        let mut factors = FactorList::new();
        push_stk_factor_pro_factors(&mut factors, history.latest_db_factors());
        out.extend_overwrite(factors);
    }
}

pub const DB_NATIVE_FACTOR_ALIASES: &[(&str, &str)] = &[
    ("structure_box_position_120d_pct", "box_position_120d_pct"),
    (
        "structure_box_mid_position_120d_pct",
        "box_mid_position_120d_pct",
    ),
    ("structure_close_to_120d_max_pct", "close_to_120d_max_pct"),
    ("structure_close_to_120d_min_pct", "close_to_120d_min_pct"),
    (
        "structure_close_to_120d_range_center_pct",
        "close_to_120d_range_center_pct",
    ),
    ("structure_range_width_120d_pct", "range_width_120d_pct"),
    ("structure_range_compression_20d", "range_compression_20d"),
    ("structure_range_compression_40d", "range_compression_40d"),
    ("structure_close_to_ma25_pct", "close_to_ma25_pct"),
    ("structure_low_to_ma25_pct", "low_to_ma25_pct"),
    ("structure_near_ma25_support_flag", "near_ma25_support_flag"),
    ("structure_ma25_slope_5d_pct", "ma25_slope_5d_pct"),
    ("structure_ma_aligned_flag", "ma_aligned_flag"),
    ("structure_close_to_zxdkx_pct", "close_to_zxdkx_pct"),
    ("structure_zxdq_slope_5d_pct", "zxdq_slope_5d_pct"),
    ("structure_zxdkx_slope_5d_pct", "zxdkx_slope_5d_pct"),
    ("macd_state_phase_score", "macd_phase"),
    ("macd_state_daily_phase_type", "daily_macd_phase_type"),
    ("macd_state_daily_wave_index", "daily_macd_wave_index"),
    ("macd_state_daily_wave_stage", "daily_macd_wave_stage"),
    ("macd_state_weekly_phase_type", "weekly_macd_phase_type"),
    ("macd_state_weekly_wave_index", "weekly_macd_wave_index"),
    ("macd_state_weekly_wave_stage", "weekly_macd_wave_stage"),
    (
        "macd_state_weekly_daily_combo_type",
        "weekly_daily_combo_type",
    ),
    (
        "macd_state_daily_rising_initial_flag",
        "daily_rising_initial_flag",
    ),
    ("macd_state_top_divergence_flag", "macd_top_divergence_flag"),
    ("macd_daily_dif_to_close_pct", "macd_dif_to_close_pct"),
    ("macd_daily_dea_to_close_pct", "macd_dea_to_close_pct"),
    ("macd_daily_hist_to_close_pct", "macd_hist_to_close_pct"),
    (
        "macd_daily_hist_delta_to_close_pct",
        "macd_hist_delta_to_close_pct",
    ),
    (
        "macd_daily_hist_slope_3d_to_close_pct",
        "macd_hist_slope_3d_to_close_pct",
    ),
    ("macd_daily_hist_positive_flag", "macd_hist_positive_flag"),
    ("macd_weekly_dea_pctile", "weekly_dea_pctile"),
    ("macd_weekly_hist", "weekly_macd_hist"),
    ("macd_monthly_dea_pctile", "monthly_dea_pctile"),
    ("macd_monthly_hist", "monthly_macd_hist"),
    (
        "volume_event_abnormal_days_ago",
        "abnormal_volume_event_days_ago",
    ),
    (
        "volume_event_abnormal_to_ma20_ratio",
        "abnormal_volume_to_ma20_ratio",
    ),
    ("volume_event_body_pct", "abnormal_event_body_pct"),
    (
        "volume_event_price_to_current_pct",
        "abnormal_event_price_to_current_pct",
    ),
    (
        "volume_event_post_drawdown_pct",
        "post_abnormal_drawdown_pct",
    ),
    (
        "volume_event_redundant_position_pct",
        "abnormal_redundant_position_pct",
    ),
    ("bar_close_position_pct", "latest_bar_position_pct"),
    ("bar_upper_shadow_pct", "upper_shadow_pct"),
    (
        "signal_bullish_engulf_prev_bearish_flag",
        "b2_bullish_engulf_prev_bearish_flag",
    ),
    (
        "signal_bullish_engulf_volume_ratio",
        "b2_bullish_engulf_volume_ratio",
    ),
    ("signal_yang_engulf_ma25_flag", "b2_yang_engulf_ma25"),
];

#[derive(Debug, Default, Clone, Copy)]
pub struct SchemaAliasFamily;

impl FactorFamily for SchemaAliasFamily {
    fn id(&self) -> &'static str {
        "schema_alias"
    }

    fn compute(
        &self,
        history: &StockHistoryView<'_>,
        _ctx: &FactorContext<'_>,
        out: &mut FactorWriter,
    ) {
        if history.is_empty() {
            return;
        }
        for (target, source) in DB_NATIVE_FACTOR_ALIASES {
            out.alias(*target, source);
        }
        if !out.contains_key("structure_zxdkx") {
            out.number("structure_zxdkx", history.zxdkx().last().copied().flatten());
        }
    }
}

fn record_czsc_snapshot_diagnostic(
    out: &mut FactorWriter,
    latest_factors: Option<&BTreeMap<String, f64>>,
) {
    let raw = |key: &str| {
        latest_factors
            .and_then(|factors| factors.get(key))
            .copied()
            .filter(|value| value.is_finite())
    };
    let raw_date = |key: &str| {
        raw(key)
            .map(|value| value as i64)
            .and_then(|days| {
                NaiveDate::from_ymd_opt(1970, 1, 1)?
                    .checked_add_signed(chrono::Duration::days(days))
            })
            .map(|date| date.to_string())
    };
    let snapshot_available = raw("_czsc_snapshot_available") == Some(1.0);
    let status_code = raw("_czsc_status_code").map(|code| code as i32);
    let status = status_code
        .and_then(|code| match code {
            0 => Some("invalid_source_bar"),
            1 => Some("no_finished_bi"),
            2 => Some("insufficient_bis_for_zs"),
            3 => Some("no_valid_zs"),
            4 => Some("ok"),
            _ => None,
        })
        .unwrap_or("missing_snapshot");
    let snapshot_state = if !snapshot_available {
        "missing_snapshot"
    } else {
        match status_code {
            Some(1..=3) => "snapshot_without_structure",
            Some(4) => "structure_available",
            _ => "calculation_error",
        }
    };

    out.diagnostic(
        "czsc_snapshot",
        json!({
            "calc_version": "czsc_structure_qfq_min6_r7_v1",
            "available": snapshot_available,
            "snapshot_state": snapshot_state,
            "source_bar_valid": raw("_czsc_source_bar_valid").map(|value| value == 1.0),
            "status": status,
            "last_bi_start_date": raw_date("_czsc_last_bi_start_day"),
            "last_bi_end_date": raw_date("_czsc_last_bi_end_day"),
            "last_bi_high": raw("_czsc_last_bi_high"),
            "last_bi_low": raw("_czsc_last_bi_low"),
            "last_bi_mid": raw("_czsc_last_bi_mid"),
            "latest_zs_start_date": raw_date("_czsc_latest_zs_start_day"),
            "latest_zs_end_date": raw_date("_czsc_latest_zs_end_day"),
            "latest_zs_zg": raw("_czsc_latest_zs_zg"),
            "latest_zs_zd": raw("_czsc_latest_zs_zd"),
            "latest_zs_zz": raw("_czsc_latest_zs_zz"),
            "recent_peak_date": raw_date("_czsc_recent_peak_day"),
            "recent_peak_high": raw("_czsc_recent_peak_high"),
            "post_peak_first_bear_date": raw_date("_czsc_post_peak_first_bear_day"),
            "post_peak_first_bear_open": raw("_czsc_post_peak_first_bear_open"),
            "post_peak_first_bear_high": raw("_czsc_post_peak_first_bear_high"),
            "post_peak_first_bear_low": raw("_czsc_post_peak_first_bear_low"),
            "post_peak_first_bear_close": raw("_czsc_post_peak_first_bear_close"),
            "post_peak_first_bear_missing": raw("_czsc_post_peak_first_bear_missing")
                .map(|value| value == 1.0),
        }),
    );
}

pub static CANDLESTICK_RECLAIM_FAMILY: CandlestickReclaimFamily = CandlestickReclaimFamily;
pub static MA_SUPPORT_FAMILY: MaSupportFamily = MaSupportFamily;
pub static ZX_PULLBACK_FAMILY: ZxPullbackFamily = ZxPullbackFamily;
pub static PRICE_POSITION_FAMILY: PricePositionFamily = PricePositionFamily;
pub static VOLUME_TURNOVER_FAMILY: VolumeTurnoverFamily = VolumeTurnoverFamily;
pub static MACD_NUMERIC_FAMILY: MacdNumericFamily = MacdNumericFamily;
pub static RANGE_COMPRESSION_FAMILY: RangeCompressionFamily = RangeCompressionFamily;
pub static ABNORMAL_VOLUME_FAMILY: AbnormalVolumeFamily = AbnormalVolumeFamily;
pub static CZSC_FAMILY: CzscFamily = CzscFamily;
pub static MA25_POSITION_FAMILY: Ma25PositionFamily = Ma25PositionFamily;
pub static B2_SEMANTIC_FAMILY: B2SemanticFamily = B2SemanticFamily;
pub static MA25_SEMANTIC_FAMILY: Ma25SemanticFamily = Ma25SemanticFamily;
pub static DB_EXTRAS_FAMILY: DbExtrasFamily = DbExtrasFamily;
pub static STK_FACTOR_PRO_FAMILY: StkFactorProFamily = StkFactorProFamily;
pub static SCHEMA_ALIAS_FAMILY: SchemaAliasFamily = SchemaAliasFamily;

pub static RAW_COMMON_FAMILIES: &[&dyn FactorFamily] = &[
    &CANDLESTICK_RECLAIM_FAMILY,
    &MA_SUPPORT_FAMILY,
    &ZX_PULLBACK_FAMILY,
    &PRICE_POSITION_FAMILY,
    &VOLUME_TURNOVER_FAMILY,
    &MACD_NUMERIC_FAMILY,
    &RANGE_COMPRESSION_FAMILY,
    &ABNORMAL_VOLUME_FAMILY,
    &CZSC_FAMILY,
];

pub static MA25_POSITION_FAMILIES: &[&dyn FactorFamily] = &[&MA25_POSITION_FAMILY];
pub static B2_SEMANTIC_FAMILIES: &[&dyn FactorFamily] = &[&B2_SEMANTIC_FAMILY];
pub static MA25_SEMANTIC_FAMILIES: &[&dyn FactorFamily] = &[&MA25_SEMANTIC_FAMILY];

#[cfg(test)]
mod tests {
    use super::*;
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
}
