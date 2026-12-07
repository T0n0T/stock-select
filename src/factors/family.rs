use std::borrow::Cow;
use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde_json::json;

use crate::factors::abnormal_volume::push_abnormal_volume_event_factors;
use crate::factors::candlestick::{
    bullish_reclaim_bearish_count_10w, bullish_reclaim_bearish_count_20d,
};
use crate::factors::czsc;
use crate::factors::history::StockHistoryView;
use crate::factors::ma::{push_ma_support_factors, push_ma25_position_factors};
use crate::factors::macd::push_macd_numeric_factors;
use crate::factors::price_position::{push_price_position_factors, push_range_compression};
use crate::factors::semantic::{
    push_b2_semantic_factors_from_view, push_ma25_semantic_factors_from_view,
};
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FactorDescriptor {
    Static {
        name: Cow<'static, str>,
        kind: FactorKind,
        scope: FactorScope,
    },
    PrefixPattern {
        prefix: &'static str,
        kind: FactorKind,
        scope: FactorScope,
    },
    /// Numeric keys copied verbatim from the public fields of the current database row.
    PublicDbInput,
}

impl FactorDescriptor {
    pub fn stock(name: impl Into<Cow<'static, str>>, kind: FactorKind) -> Self {
        Self::Static {
            name: name.into(),
            kind,
            scope: FactorScope::Stock,
        }
    }

    pub(crate) fn stock_columns(
        numeric: &[&'static str],
        booleans: &[&'static str],
        categories: &[&'static str],
    ) -> Vec<Self> {
        [
            (numeric, FactorKind::Numeric),
            (booleans, FactorKind::Bool),
            (categories, FactorKind::Category),
        ]
        .into_iter()
        .flat_map(|(names, kind)| names.iter().map(move |&name| Self::stock(name, kind)))
        .collect()
    }
}

pub struct FactorContext<'a> {
    pub method: Method,
    pub signal: Option<&'a str>,
    pub environment_state: Option<&'a str>,
}

pub trait FactorFamily: Sync {
    fn id(&self) -> &'static str;

    fn descriptors(&self) -> Vec<FactorDescriptor>;

    fn compute(
        &self,
        history: &StockHistoryView<'_>,
        ctx: &FactorContext<'_>,
        out: &mut FactorWriter,
    ) {
        out.with_family(self.id(), |out| self.write_factors(history, ctx, out));
    }

    #[doc(hidden)]
    fn write_factors(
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

    fn descriptors(&self) -> Vec<FactorDescriptor> {
        FactorDescriptor::stock_columns(
            &[
                "bullish_reclaim_bearish_count_20d",
                "bullish_reclaim_bearish_count_10w",
            ],
            &[],
            &[],
        )
    }

    fn write_factors(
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

    fn descriptors(&self) -> Vec<FactorDescriptor> {
        FactorDescriptor::stock_columns(
            &["close_to_ma25_pct", "ma25_slope_5d_pct", "low_to_ma25_pct"],
            &["near_ma25_support_flag", "ma_aligned_flag"],
            &[],
        )
    }

    fn write_factors(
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

    fn descriptors(&self) -> Vec<FactorDescriptor> {
        FactorDescriptor::stock_columns(
            &[
                "close_to_zxdkx_pct",
                "ma25_to_zxdkx_pct",
                "zxdkx_slope_5d_pct",
                "zxdq_slope_5d_pct",
            ],
            &["zxdkx_up_1d_flag"],
            &[],
        )
    }

    fn write_factors(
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

    fn descriptors(&self) -> Vec<FactorDescriptor> {
        FactorDescriptor::stock_columns(
            &[
                "latest_bar_position_pct",
                "close_to_close_ma5_pct",
                "box_position_120d_pct",
                "box_mid_position_120d_pct",
                "close_to_120d_max_pct",
                "breakout_distance_120d_pct",
                "range_floor_distance_120d_pct",
                "close_to_120d_min_pct",
                "close_to_120d_range_center_pct",
                "range_width_120d_pct",
                "close_to_20d_max_close_pct",
                "pct_chg_1d",
            ],
            &["price_up_1d_flag"],
            &[],
        )
    }

    fn write_factors(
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

    fn descriptors(&self) -> Vec<FactorDescriptor> {
        FactorDescriptor::stock_columns(
            &[
                "volume_to_ma5_ratio",
                "volume_to_ma20_ratio",
                "volume_ma5_to_ma20_ratio",
                "turnover_to_ma5_ratio",
                "volume_ma60_to_ma1y_ratio",
            ],
            &["volume_up_1d_flag"],
            &[],
        )
    }

    fn write_factors(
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

    fn descriptors(&self) -> Vec<FactorDescriptor> {
        FactorDescriptor::stock_columns(
            &[
                "macd_dif_to_close_pct",
                "macd_dea_to_close_pct",
                "macd_hist_to_close_pct",
                "macd_hist_delta_to_close_pct",
                "macd_hist_slope_3d_to_close_pct",
            ],
            &["macd_hist_positive_flag"],
            &[],
        )
    }

    fn write_factors(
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

    fn descriptors(&self) -> Vec<FactorDescriptor> {
        FactorDescriptor::stock_columns(
            &["range_compression_20d", "range_compression_40d"],
            &[],
            &[],
        )
    }

    fn write_factors(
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

    fn descriptors(&self) -> Vec<FactorDescriptor> {
        FactorDescriptor::stock_columns(
            &[
                "abnormal_volume_event_days_ago",
                "abnormal_volume_to_ma20_ratio",
                "abnormal_event_body_pct",
                "abnormal_event_price_to_current_pct",
                "post_abnormal_min_body_to_event_price_pct",
                "post_abnormal_drawdown_pct",
                "abnormal_redundant_position_pct",
            ],
            &[],
            &[],
        )
    }

    fn write_factors(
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

    fn descriptors(&self) -> Vec<FactorDescriptor> {
        use FactorKind::{Bool, Category, Numeric};

        let snapshot_fields: &[(FactorKind, &[&str])] = &[
            (
                Numeric,
                &[
                    "available_finished_bi_count",
                    "recent_bi_count",
                    "close_to_last_bi_high_pct",
                    "close_to_last_bi_low_pct",
                    "close_to_last_bi_mid_pct",
                    "last_bi_range_width_pct",
                    "last_bi_move_pct",
                    "last_bi_duration_trade_days",
                    "close_to_zs_zg_pct",
                    "close_to_zs_zd_pct",
                    "close_to_zs_zz_pct",
                    "zs_width_pct",
                    "zs_bi_count",
                    "zs_duration_trade_days",
                    "close_to_recent_peak_pct",
                    "recent_peak_age_trade_days",
                    "close_to_pricing_line_pct",
                    "pricing_line_age_trade_days",
                    "pricing_bear_body_pct",
                    "pricing_bear_amplitude_pct",
                    "close_to_pricing_bear_high_pct",
                    "close_to_pricing_bear_low_pct",
                    "close_to_pricing_bear_close_pct",
                ],
            ),
            (
                Bool,
                &[
                    "snapshot_available",
                    "period_complete",
                    "source_bar_valid",
                    "bi_available",
                    "zs_available",
                    "recent_peak_available",
                    "pricing_line_available",
                    "pricing_line_missing_after_peak",
                ],
            ),
            (Category, &["status", "last_bi_direction", "zs_region"]),
        ];
        let lifecycle_fields: &[(FactorKind, &[&str])] = &[
            (
                Numeric,
                &[
                    "_cycle_count",
                    "_failed_cycle_count",
                    "_pullback_count",
                    "_days_since_breakout",
                    "_days_since_first_pullback",
                    "_days_since_latest_pullback",
                    "_latest_pullback_distance_pct",
                    "_latest_pullback_volume_to_breakout",
                    "_latest_pullback_volume_to_prev5",
                ],
            ),
            (
                Bool,
                &["_latest_pullback_shrink_flag", "_pullback_today_flag"],
            ),
            (Category, &["_lifecycle_state"]),
        ];
        let mut descriptors = Vec::new();
        for (_, prefix) in czsc::SNAPSHOT_PREFIXES {
            for &(kind, fields) in snapshot_fields {
                descriptors.extend(
                    fields
                        .iter()
                        .map(|field| FactorDescriptor::stock(format!("{prefix}{field}"), kind)),
                );
            }
            descriptors.extend(
                czsc::SNAPSHOT_AGE_FIELDS
                    .iter()
                    .map(|&(name, _)| name)
                    .chain(
                        czsc::SNAPSHOT_DURATION_FIELDS
                            .iter()
                            .map(|&(name, _, _)| name),
                    )
                    .map(|name| FactorDescriptor::stock(format!("{prefix}{name}"), Numeric)),
            );
        }
        for (prefix, active_key) in [czsc::PRICING_LIFECYCLE_OUTPUT, czsc::ZS_LIFECYCLE_OUTPUT] {
            for &(kind, fields) in lifecycle_fields {
                descriptors.extend(
                    fields
                        .iter()
                        .map(|field| FactorDescriptor::stock(format!("{prefix}{field}"), kind)),
                );
            }
            descriptors.push(FactorDescriptor::stock(active_key, Bool));
        }
        descriptors.extend(
            czsc::INTRADAY_DISTANCE_FIELDS
                .iter()
                .map(|&(name, _)| FactorDescriptor::stock(name, Numeric)),
        );
        descriptors
    }

    fn write_factors(
        &self,
        history: &StockHistoryView<'_>,
        _ctx: &FactorContext<'_>,
        out: &mut FactorWriter,
    ) {
        if !history.is_empty() {
            let mut factors = FactorList::new();
            czsc::push_czsc_factors_from_view(&mut factors, history);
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

    fn descriptors(&self) -> Vec<FactorDescriptor> {
        FactorDescriptor::stock_columns(
            &[
                "prev_close_to_ma25_pct",
                "close_to_weekly_ma25_pct",
                "prev_close_to_weekly_ma25_pct",
            ],
            &["prev_close_above_ma25", "prev_close_above_weekly_ma25"],
            &[],
        )
    }

    fn write_factors(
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

    fn descriptors(&self) -> Vec<FactorDescriptor> {
        FactorDescriptor::stock_columns(
            &[
                "D",
                "bar_close_position",
                "close_to_lt_r_pct",
                "lt_r_to_ma60_pct",
                "upper_shadow_pct",
                "weekly_dea_pctile",
                "weekly_macd_hist",
                "monthly_dea_pctile",
                "monthly_macd_hist",
                "b2_bullish_engulf_volume_ratio",
                "b2_yang_engulf_ma25_vol_ratio",
                "b2_yang_engulf_ma25_strength",
                "macd_phase",
                "daily_macd_wave_index",
                "weekly_macd_wave_index",
            ],
            &[
                "b2_bullish_engulf_prev_bearish_flag",
                "b2_volume_bullish_engulf_prev_bearish_flag",
                "b2_yang_engulf_ma25",
                "daily_rising_initial_flag",
                "macd_top_divergence_flag",
            ],
            &[
                "daily_macd_phase_type",
                "daily_macd_wave_stage",
                "weekly_macd_phase_type",
                "weekly_macd_wave_stage",
                "weekly_daily_combo_type",
            ],
        )
    }

    fn write_factors(
        &self,
        history: &StockHistoryView<'_>,
        ctx: &FactorContext<'_>,
        out: &mut FactorWriter,
    ) {
        if history.is_empty() {
            return;
        }
        let mut factors = FactorList::new();
        push_b2_semantic_factors_from_view(
            &mut factors,
            history,
            ctx.environment_state,
            history.ma60().last().copied().flatten(),
        );
        out.extend_unique(factors);
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Ma25SemanticFamily;

impl FactorFamily for Ma25SemanticFamily {
    fn id(&self) -> &'static str {
        "ma25_semantic"
    }

    fn descriptors(&self) -> Vec<FactorDescriptor> {
        FactorDescriptor::stock_columns(
            &[
                "close_to_zxdkx_pct",
                "ma25_to_zxdkx_pct",
                "zxdkx_slope_5d_pct",
                "breakout_distance_120d_pct",
                "range_floor_distance_120d_pct",
                "range_compression_40d",
                "abnormal_volume_to_ma20_ratio",
                "ma25_daily_macd_wave_index",
                "ma25_weekly_macd_wave_index",
                "macd_state_daily_wave_index",
                "macd_state_weekly_wave_index",
                "ma25_bullish_engulf_volume_ratio",
            ],
            &[
                "daily_rising_initial_flag",
                "macd_top_divergence_flag",
                "near_ma25_support_flag",
                "ma_aligned_flag",
                "zxdkx_up_1d_flag",
                "price_up_1d_flag",
                "volume_up_1d_flag",
                "ma25_daily_macd_rising_initial_flag",
                "ma25_weekly_macd_rising_initial_flag",
                "ma25_daily_macd_top_divergence_flag",
                "ma25_weekly_macd_top_divergence_flag",
                "ma25_weekly_daily_constructive_combo_flag",
                "ma25_bullish_engulf_prev_bearish_flag",
                "ma25_volume_bullish_engulf_prev_bearish_flag",
            ],
            &[
                "macd_state_daily_phase_type",
                "macd_state_daily_wave_stage",
                "macd_state_weekly_phase_type",
                "macd_state_weekly_wave_stage",
                "macd_state_weekly_daily_combo_type",
            ],
        )
    }

    fn write_factors(
        &self,
        history: &StockHistoryView<'_>,
        _ctx: &FactorContext<'_>,
        out: &mut FactorWriter,
    ) {
        if history.is_empty() {
            return;
        }
        let mut factors = FactorList::new();
        push_ma25_semantic_factors_from_view(&mut factors, history);
        out.extend_overwrite(factors);
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct DbExtrasFamily;

impl DbExtrasFamily {
    const ROLLING_CLOSE_COLUMNS: [(&str, &str); 2] = [
        ("rolling_ma144_qfq", "close_to_rolling_ma144_pct"),
        ("rolling_ma220_qfq", "close_to_rolling_ma220_pct"),
    ];
}

impl FactorFamily for DbExtrasFamily {
    fn id(&self) -> &'static str {
        "db_extras"
    }

    fn descriptors(&self) -> Vec<FactorDescriptor> {
        use std::collections::BTreeSet;

        use crate::db::mapper::{
            DB_NATIVE_FACTOR_COLUMNS, DB_NATIVE_PICK_DATE_FACTOR_COLUMNS,
            DB_NATIVE_SW_L2_FACTOR_COLUMNS, INDEX_BENCHMARKS,
        };
        use crate::factors::manifest::INDEX_CONTEXT_FACTOR_PREFIXES;

        // 数据库字段、本地补数和盘中元数据均按最新行的数值输入透传。
        let public_columns: BTreeSet<_> = DB_NATIVE_FACTOR_COLUMNS
            .iter()
            .chain(DB_NATIVE_PICK_DATE_FACTOR_COLUMNS)
            .chain(DB_NATIVE_SW_L2_FACTOR_COLUMNS)
            .chain(&[
                "boll_width_pct",
                "dist_to_up_limit_pct",
                "dist_to_down_limit_pct",
                "intraday_structure_source_previous_eod",
                "intraday_price_live_qfq",
                "chip_vwap",
            ])
            .copied()
            .filter(|name| !name.starts_with('_'))
            .collect();
        let mut descriptors: Vec<_> = public_columns
            .into_iter()
            .chain(
                Self::ROLLING_CLOSE_COLUMNS
                    .iter()
                    .map(|&(_, output)| output),
            )
            .map(Cow::Borrowed)
            .chain(INDEX_BENCHMARKS.iter().flat_map(|&(_, alias)| {
                [
                    Cow::Owned(format!("market_index_{alias}_member_flag")),
                    Cow::Owned(format!("market_index_{alias}_weight_pct")),
                ]
            }))
            .map(|name| FactorDescriptor::Static {
                name,
                kind: FactorKind::Numeric,
                scope: FactorScope::DbExtra,
            })
            .collect();
        descriptors.extend(INDEX_CONTEXT_FACTOR_PREFIXES.iter().map(|&prefix| {
            FactorDescriptor::PrefixPattern {
                prefix,
                kind: FactorKind::Numeric,
                scope: FactorScope::DbExtra,
            }
        }));
        descriptors.push(FactorDescriptor::PublicDbInput);
        descriptors
    }

    fn write_factors(
        &self,
        history: &StockHistoryView<'_>,
        _ctx: &FactorContext<'_>,
        out: &mut FactorWriter,
    ) {
        let Some(db_factors) = history.latest_db_factors() else {
            return;
        };
        for (input, output) in Self::ROLLING_CLOSE_COLUMNS {
            let value = db_factors
                .get(input)
                .filter(|line| line.is_finite() && **line > 0.0)
                .map(|line| (history.latest_close().unwrap_or_default() / line - 1.0) * 100.0);
            out.number(output, value);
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

    fn descriptors(&self) -> Vec<FactorDescriptor> {
        crate::factors::stk_factor_pro::output_columns()
            .into_iter()
            .map(|name| FactorDescriptor::stock(name, FactorKind::Numeric))
            .collect()
    }

    fn write_factors(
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

    fn descriptors(&self) -> Vec<FactorDescriptor> {
        // 别名继承源字段的值类型。B2 计算全部源字段，MA25 方法可直接写入部分目标。
        let source_kinds: BTreeMap<_, _> = RAW_COMMON_FAMILIES
            .iter()
            .chain(B2_SEMANTIC_FAMILIES)
            .flat_map(|family| family.descriptors())
            .filter_map(|descriptor| match descriptor {
                FactorDescriptor::Static { name, kind, .. } => Some((name, kind)),
                _ => None,
            })
            .collect();
        let mut descriptors: Vec<_> = DB_NATIVE_FACTOR_ALIASES
            .iter()
            .map(|&(target, source)| {
                let kind = source_kinds.get(source).unwrap_or_else(|| {
                    panic!("undeclared factor source {source} for alias {target}")
                });
                FactorDescriptor::stock(target, *kind)
            })
            .collect();
        descriptors.push(FactorDescriptor::stock(
            "structure_zxdkx",
            FactorKind::Numeric,
        ));
        descriptors
    }

    fn write_factors(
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
        out.number_if_absent("structure_zxdkx", history.zxdkx().last().copied().flatten());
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

/// 编译期静态因子 Family 全量目录（无全局可变注册表或导入副作用）。
///
/// 方法执行组合由 [`crate::factors::profile::FactorProfile`] 显式映射；
/// 任何新增静态 Family 都应同步登记于此，以便契约测试验证 ID 唯一性与可达性。
pub static ALL_FACTOR_FAMILIES: &[&dyn FactorFamily] = &[
    &CANDLESTICK_RECLAIM_FAMILY,
    &MA_SUPPORT_FAMILY,
    &ZX_PULLBACK_FAMILY,
    &PRICE_POSITION_FAMILY,
    &VOLUME_TURNOVER_FAMILY,
    &MACD_NUMERIC_FAMILY,
    &RANGE_COMPRESSION_FAMILY,
    &ABNORMAL_VOLUME_FAMILY,
    &CZSC_FAMILY,
    &MA25_POSITION_FAMILY,
    &B2_SEMANTIC_FAMILY,
    &MA25_SEMANTIC_FAMILY,
    &DB_EXTRAS_FAMILY,
    &STK_FACTOR_PRO_FAMILY,
    &SCHEMA_ALIAS_FAMILY,
];

#[cfg(test)]
pub(crate) fn validate_family_catalog(families: &[&dyn FactorFamily]) -> Vec<String> {
    use std::collections::BTreeSet;

    let mut errors = Vec::new();
    let mut seen_ids = BTreeSet::new();
    for family in families {
        let id = family.id();
        if id.trim().is_empty() {
            errors.push("factor family has empty id".to_string());
        } else if !seen_ids.insert(id) {
            errors.push(format!("duplicate factor family id: {id}"));
        }
        if family.descriptors().is_empty() {
            errors.push(format!("factor family {id} has no descriptors"));
        }
    }
    errors
}

#[cfg(test)]
mod tests;
