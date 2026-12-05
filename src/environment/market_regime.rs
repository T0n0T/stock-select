//! 统一日度市场环境水位分（0–100）与增强情绪周期聚合器（单一真源）。
//!
//! 整合三方优势：
//! 1. 项目原版双指数中周期趋势（大盘 `000300.SH` + 小盘 `399303.SZ` 的 MA25/MA60/MACD/60日箱体）；
//! 2. `tick-stock-panel` 的 4 维 0–100 连续评分（`profit / speculation / resilience / trend`）
//!    与接力质量指标（封板率 `seal_rate`、精确跨日晋级率 `promo_rate`、弱档否决）；
//! 3. `stock-desk` 的 4 阶段情绪周期（`launch / diffuse / climax / ebb` + `prev_cold` 冰点守卫），
//!    并补充昨日涨停溢价 `prev_limit_up_premium`。

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Duration, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::db::{DuckDbConnection, DuckDbParameter};
use crate::environment::score_index_environment_series;
use crate::environment::sentiment_cycle::{
    assess_sentiment_cycle, parse_board_height, DailyLimitStats, MarketBreadth,
    MarketSentimentCycle, SentimentPhase, LIMIT_DOWN_PCT_THRESHOLD, MIN_BREADTH_SAMPLE,
};

pub const MIN_PROMO_POOL: usize = 10;
pub const WEAK_VETO_SCORE_THRESHOLD: f64 = 45.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DailyMarketFacts {
    pub trade_date: NaiveDate,
    pub total_count: usize,
    pub up_count: usize,
    pub down_count: usize,
    pub up_ratio: Option<f64>,
    pub avg_pct_chg: Option<f64>,
    pub median_pct_chg: Option<f64>,
    pub strong_up_pct: Option<f64>,
    pub strong_down_pct: Option<f64>,
    pub above_ma20_pct: Option<f64>,
    pub limit_up_count: usize,
    pub limit_down_count: usize,
    pub broken_limit_count: usize,
    pub seal_rate: Option<f64>,
    pub max_board: u32,
    pub promo_rate: Option<f64>,
    pub prev_limit_up_premium: Option<f64>,
    pub csi300_index_score: Option<f64>,
    pub cn2000_index_score: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarketEnvScore {
    pub total_score: f64,
    pub profit_score: f64,
    pub speculation_score: f64,
    pub resilience_score: f64,
    pub trend_score: f64,
    pub state_5: String,
    pub compat_env: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DailyMarketRegime {
    pub trade_date: NaiveDate,
    pub facts: DailyMarketFacts,
    pub env_score: MarketEnvScore,
    pub sentiment_cycle: Option<MarketSentimentCycle>,
    pub sentiment_phase: Option<SentimentPhase>,
    pub limit_up_ratio: Option<f64>,
    pub weak_vetoed: bool,
}

pub fn linear_score(value: Option<f64>, low: f64, high: f64) -> f64 {
    let Some(v) = value.filter(|v| v.is_finite()) else {
        return 50.0;
    };
    if !(high > low) {
        return 50.0;
    }
    (((v - low) / (high - low)) * 100.0).clamp(0.0, 100.0)
}

pub fn compute_market_env_score(facts: &DailyMarketFacts) -> MarketEnvScore {
    compute_market_env_score_with_availability(facts, true, facts.seal_rate.is_some())
}

fn compute_market_env_score_with_availability(
    facts: &DailyMarketFacts,
    has_limit_data: bool,
    has_seal_rate_data: bool,
) -> MarketEnvScore {
    let strong_diff = facts
        .strong_up_pct
        .zip(facts.strong_down_pct)
        .map(|(up, down)| up - down);
    let profit_score = 0.45 * linear_score(facts.up_ratio.map(|r| r * 100.0), 21.0, 75.0)
        + 0.25 * linear_score(facts.avg_pct_chg, -1.2, 1.3)
        + 0.20 * linear_score(facts.median_pct_chg, -1.2, 1.3)
        + 0.10 * linear_score(strong_diff, -13.0, 14.0);

    let speculation_score =
        0.30 * linear_score(
            has_limit_data.then_some(facts.limit_up_count as f64),
            35.0,
            97.0,
        ) + 0.40
            * linear_score(
                has_seal_rate_data
                    .then_some(facts.seal_rate)
                    .flatten()
                    .map(|r| r * 100.0),
                57.0,
                75.0,
            )
            + 0.30 * linear_score(has_limit_data.then_some(facts.max_board as f64), 4.0, 9.0);

    let resilience_score = 100.0 - linear_score(facts.strong_down_pct, 2.0, 18.0);

    let dual_index_avg = match (facts.csi300_index_score, facts.cn2000_index_score) {
        (Some(a), Some(b)) => Some((a + b) / 2.0),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    let dual_index_norm = linear_score(dual_index_avg, -9.0, 9.5);
    let ma20_norm = linear_score(facts.above_ma20_pct, 22.0, 76.0);
    let trend_score = 0.60 * dual_index_norm + 0.40 * ma20_norm;

    let total_score = round2(
        (0.35 * profit_score
            + 0.25 * speculation_score
            + 0.20 * resilience_score
            + 0.20 * trend_score)
            .clamp(0.0, 100.0),
    );

    let state_5 = if total_score >= 70.0 {
        "strong"
    } else if total_score >= 55.0 {
        "lean_strong"
    } else if total_score >= 45.0 {
        "range"
    } else if total_score >= 30.0 {
        "lean_weak"
    } else {
        "weak"
    }
    .to_string();

    let compat_env = if total_score >= 55.0 {
        "strong"
    } else if total_score >= 45.0 {
        "neutral"
    } else {
        "weak"
    }
    .to_string();

    MarketEnvScore {
        total_score,
        profit_score: round2(profit_score),
        speculation_score: round2(speculation_score),
        resilience_score: round2(resilience_score),
        trend_score: round2(trend_score),
        state_5,
        compat_env,
    }
}

pub fn apply_weak_regime_veto(
    mut cycle: MarketSentimentCycle,
    env_score: &MarketEnvScore,
) -> (MarketSentimentCycle, bool) {
    // 退潮期风控当日立即生效，绝不否决；仅在大盘水位偏弱时压制正向 Launch/Climax 误判。
    if env_score.total_score < WEAK_VETO_SCORE_THRESHOLD
        && matches!(cycle.phase, SentimentPhase::Launch | SentimentPhase::Climax)
    {
        cycle.phase = SentimentPhase::Diffuse;
        cycle.breadth_note = format!(
            "{}（市场水位分 {:.1} < {:.0}，弱档否决降级为扩散）",
            cycle.breadth_note, env_score.total_score, WEAK_VETO_SCORE_THRESHOLD
        );
        return (cycle, true);
    }
    (cycle, false)
}

pub fn compute_promo_rate(
    prev_limit_codes: &BTreeSet<String>,
    today_limit_codes: &BTreeSet<String>,
) -> Option<f64> {
    if prev_limit_codes.len() < MIN_PROMO_POOL {
        return None;
    }
    let promoted = prev_limit_codes.intersection(today_limit_codes).count();
    Some(promoted as f64 / prev_limit_codes.len() as f64)
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn table_exists(conn: &DuckDbConnection, table_name: &str) -> anyhow::Result<bool> {
    let rows = conn.query_rows(
        "SELECT CAST(COUNT(*) AS BIGINT) AS cnt FROM information_schema.tables WHERE table_schema = current_schema() AND table_name = $1",
        &[DuckDbParameter::Text(table_name.to_string())],
    )?;
    Ok(rows
        .first()
        .and_then(|row| row.try_get::<i64>("cnt").ok())
        .is_some_and(|count| count > 0))
}

fn table_columns(conn: &DuckDbConnection, table_name: &str) -> anyhow::Result<BTreeSet<String>> {
    let rows = conn.query_rows(
        "SELECT column_name FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = $1",
        &[DuckDbParameter::Text(table_name.to_string())],
    )?;
    rows.into_iter()
        .map(|row| row.try_get::<String>("column_name"))
        .collect::<anyhow::Result<BTreeSet<_>>>()
}

#[derive(Default)]
struct BreadthAggRow {
    total_count: usize,
    up_count: usize,
    down_count: usize,
    avg_pct_chg: Option<f64>,
    median_pct_chg: Option<f64>,
    strong_up_pct: Option<f64>,
    strong_down_pct: Option<f64>,
    limit_down_count: usize,
    above_ma20_pct: Option<f64>,
    broken_limit_count: usize,
    broken_limit_data_available: bool,
}

pub fn assess_market_regime_series_from_duckdb(
    conn: &DuckDbConnection,
    start_date: NaiveDate,
    end_date: NaiveDate,
) -> anyhow::Result<Vec<DailyMarketRegime>> {
    if end_date < start_date {
        return Ok(Vec::new());
    }
    let has_factor_pro = table_exists(conn, "stock_stk_factor_pro")?;
    let has_limit_list = table_exists(conn, "stock_limit_list_ths")?;
    let has_index_pro = table_exists(conn, "index_idx_factor_pro")?;

    let limit_lookback_start = start_date - Duration::days(30);
    let index_lookback_start = start_date - Duration::days(260);

    // 1. Batch aggregate daily breadth, above_ma20_pct, strong_down_pct & broken_limit_count
    let mut breadth_map: BTreeMap<NaiveDate, BreadthAggRow> = BTreeMap::new();
    if has_factor_pro {
        let columns = table_columns(conn, "stock_stk_factor_pro")?;
        let has_ma20_columns = ["close_qfq", "ma_qfq_20"]
            .iter()
            .all(|column| columns.contains(*column));
        let has_broken_price_columns = ["pre_close", "high", "close"]
            .iter()
            .all(|column| columns.contains(*column));
        let above_ma20_count_sql = if has_ma20_columns {
            "CAST(SUM(CASE WHEN close_qfq IS NOT NULL AND ma_qfq_20 IS NOT NULL AND close_qfq > ma_qfq_20 THEN 1 ELSE 0 END) AS BIGINT)"
        } else {
            "CAST(0 AS BIGINT)"
        };
        let ma20_valid_count_sql = if has_ma20_columns {
            "CAST(SUM(CASE WHEN close_qfq IS NOT NULL AND ma_qfq_20 IS NOT NULL THEN 1 ELSE 0 END) AS BIGINT)"
        } else {
            "CAST(0 AS BIGINT)"
        };
        let broken_count_sql = if has_broken_price_columns {
            "CAST(SUM(CASE WHEN pre_close > 0 AND high IS NOT NULL AND close IS NOT NULL AND close < high AND high >= ROUND(pre_close * (1.0 + CASE WHEN LEFT(ts_code, 3) IN ('300','301','688','689') THEN 0.20 WHEN RIGHT(ts_code, 2) = 'BJ' THEN 0.30 ELSE 0.10 END), 2) - 0.005 THEN 1 ELSE 0 END) AS BIGINT)"
        } else {
            "CAST(0 AS BIGINT)"
        };
        let sql = format!(
            "SELECT \
                trade_date, \
                CAST(COUNT(*) AS BIGINT) AS total, \
                CAST(SUM(CASE WHEN pct_chg > 0 THEN 1 ELSE 0 END) AS BIGINT) AS up_cnt, \
                CAST(SUM(CASE WHEN pct_chg < 0 THEN 1 ELSE 0 END) AS BIGINT) AS down_cnt, \
                CAST(AVG(pct_chg) AS DOUBLE) AS avg_pct, \
                CAST(MEDIAN(pct_chg) AS DOUBLE) AS med_pct, \
                CAST(SUM(CASE WHEN pct_chg >= 3.0 THEN 1 ELSE 0 END) AS BIGINT) AS strong_up_cnt, \
                CAST(SUM(CASE WHEN pct_chg <= -3.0 THEN 1 ELSE 0 END) AS BIGINT) AS strong_down_cnt, \
                CAST(SUM(CASE WHEN pct_chg <= {LIMIT_DOWN_PCT_THRESHOLD} THEN 1 ELSE 0 END) AS BIGINT) AS ld_cnt, \
                {above_ma20_count_sql} AS above_ma20_cnt, \
                {ma20_valid_count_sql} AS ma20_valid_cnt, \
                {broken_count_sql} AS broken_cnt \
             FROM stock_stk_factor_pro \
             WHERE trade_date >= $1 AND trade_date <= $2 AND pct_chg IS NOT NULL AND isfinite(pct_chg) \
             GROUP BY trade_date \
             ORDER BY trade_date"
        );
        for row in conn.query_rows(
            &sql,
            &[
                DuckDbParameter::Date(limit_lookback_start),
                DuckDbParameter::Date(end_date),
            ],
        )? {
            let trade_date = row.try_get::<NaiveDate>("trade_date")?;
            let total = row.try_get::<i64>("total")?.max(0) as usize;
            if total < MIN_BREADTH_SAMPLE {
                continue;
            }
            let up_count = row.try_get::<i64>("up_cnt")?.max(0) as usize;
            let down_count = row.try_get::<i64>("down_cnt")?.max(0) as usize;
            let strong_up_cnt = row.try_get::<i64>("strong_up_cnt")?.max(0) as usize;
            let strong_down_cnt = row.try_get::<i64>("strong_down_cnt")?.max(0) as usize;
            let limit_down_count = row.try_get::<i64>("ld_cnt")?.max(0) as usize;
            let above_ma20_cnt = row.try_get::<i64>("above_ma20_cnt")?.max(0) as usize;
            let ma20_valid_cnt = row.try_get::<i64>("ma20_valid_cnt")?.max(0) as usize;
            let broken_limit_count = row.try_get::<i64>("broken_cnt")?.max(0) as usize;
            breadth_map.insert(
                trade_date,
                BreadthAggRow {
                    total_count: total,
                    up_count,
                    down_count,
                    avg_pct_chg: row
                        .try_get::<Option<f64>>("avg_pct")?
                        .filter(|value| value.is_finite()),
                    median_pct_chg: row
                        .try_get::<Option<f64>>("med_pct")?
                        .filter(|value| value.is_finite()),
                    strong_up_pct: Some(strong_up_cnt as f64 / total as f64 * 100.0),
                    strong_down_pct: Some(strong_down_cnt as f64 / total as f64 * 100.0),
                    limit_down_count,
                    above_ma20_pct: (ma20_valid_cnt > 0)
                        .then(|| above_ma20_cnt as f64 / ma20_valid_cnt as f64 * 100.0),
                    broken_limit_count,
                    broken_limit_data_available: has_broken_price_columns,
                },
            );
        }
    }

    // 2. Batch load limit-up pools (ts_code set + max_board per date)
    let mut limit_codes_by_date: BTreeMap<NaiveDate, BTreeSet<String>> = BTreeMap::new();
    let mut max_board_by_date: BTreeMap<NaiveDate, u32> = BTreeMap::new();
    let mut broken_limit_codes_by_date: BTreeMap<NaiveDate, BTreeSet<String>> = BTreeMap::new();
    if has_limit_list {
        for row in conn.query_rows(
            "SELECT trade_date, ts_code, limit_type, tag FROM stock_limit_list_ths \
             WHERE trade_date >= $1 AND trade_date <= $2",
            &[
                DuckDbParameter::Date(limit_lookback_start),
                DuckDbParameter::Date(end_date),
            ],
        )? {
            let trade_date = row.try_get::<NaiveDate>("trade_date")?;
            let ts_code = row.try_get::<String>("ts_code")?;
            let limit_type = row.try_get::<String>("limit_type")?;
            let tag = row.try_get::<Option<String>>("tag")?;
            limit_codes_by_date.entry(trade_date).or_default();
            if limit_type == "涨停池" {
                let height = parse_board_height(tag.as_deref());
                limit_codes_by_date
                    .entry(trade_date)
                    .or_default()
                    .insert(ts_code);
                let entry = max_board_by_date.entry(trade_date).or_insert(0);
                *entry = (*entry).max(height);
            } else if limit_type == "炸板池" {
                broken_limit_codes_by_date
                    .entry(trade_date)
                    .or_default()
                    .insert(ts_code);
            }
        }
        if let (Some(&min_limit_date), Some(&max_limit_date)) = (
            limit_codes_by_date.keys().next(),
            limit_codes_by_date.keys().next_back(),
        ) {
            for &trade_date in breadth_map.keys() {
                if (min_limit_date..=max_limit_date).contains(&trade_date) {
                    limit_codes_by_date.entry(trade_date).or_default();
                }
            }
        }
    }

    // 3. Batch compute prev_limit_up_premium (yesterday limit-up pool's average pct_chg today)
    let mut premium_by_date: BTreeMap<NaiveDate, f64> = BTreeMap::new();
    if has_factor_pro && has_limit_list {
        let sql = "WITH cal AS ( \
                SELECT trade_date, LEAD(trade_date) OVER (ORDER BY trade_date) AS next_date \
                FROM (SELECT DISTINCT trade_date FROM stock_stk_factor_pro WHERE trade_date >= $1 AND trade_date <= $2) \
            ) \
            SELECT cal.next_date AS trade_date, CAST(AVG(p.pct_chg) AS DOUBLE) AS premium \
            FROM (SELECT DISTINCT trade_date, ts_code FROM stock_limit_list_ths WHERE limit_type = '涨停池') l \
            JOIN cal ON l.trade_date = cal.trade_date \
            JOIN stock_stk_factor_pro p ON p.trade_date = cal.next_date AND p.ts_code = l.ts_code \
            WHERE p.pct_chg IS NOT NULL AND isfinite(p.pct_chg) AND cal.next_date IS NOT NULL \
            GROUP BY cal.next_date";
        for row in conn.query_rows(
            sql,
            &[
                DuckDbParameter::Date(limit_lookback_start),
                DuckDbParameter::Date(end_date),
            ],
        )? {
            let trade_date = row.try_get::<NaiveDate>("trade_date")?;
            if let Some(premium) = row
                .try_get::<Option<f64>>("premium")?
                .filter(|v| v.is_finite())
            {
                premium_by_date.insert(trade_date, premium);
            }
        }
    }

    // 4. Batch compute legacy dual-index trend scores (000300.SH + 399303.SZ)
    let mut csi300_scores: BTreeMap<NaiveDate, f64> = BTreeMap::new();
    let mut cn2000_scores: BTreeMap<NaiveDate, f64> = BTreeMap::new();
    if has_index_pro {
        let mut csi300_series: Vec<(NaiveDate, f64)> = Vec::new();
        let mut cn2000_series: Vec<(NaiveDate, f64)> = Vec::new();
        for row in conn.query_rows(
            "SELECT ts_code, trade_date, CAST(MAX(close) AS DOUBLE) AS close \
             FROM index_idx_factor_pro \
             WHERE ts_code IN ('000300.SH', '399303.SZ') AND trade_date >= $1 AND trade_date <= $2 AND close IS NOT NULL AND isfinite(close) \
             GROUP BY ts_code, trade_date \
             ORDER BY trade_date, ts_code",
            &[
                DuckDbParameter::Date(index_lookback_start),
                DuckDbParameter::Date(end_date),
            ],
        )? {
            let code = row.try_get::<String>("ts_code")?;
            let trade_date = row.try_get::<NaiveDate>("trade_date")?;
            let close = row.try_get::<f64>("close")?;
            if code == "000300.SH" {
                csi300_series.push((trade_date, close));
            } else if code == "399303.SZ" {
                cn2000_series.push((trade_date, close));
            }
        }
        csi300_scores = score_index_environment_series(&csi300_series);
        cn2000_scores = score_index_environment_series(&cn2000_series);
    }

    // Build ordered trade dates across available sources
    let mut all_dates: BTreeSet<NaiveDate> = BTreeSet::new();
    all_dates.extend(breadth_map.keys().copied());
    all_dates.extend(limit_codes_by_date.keys().copied());
    let ordered_dates: Vec<NaiveDate> = all_dates.into_iter().collect();

    let sentiment_breadth_map: BTreeMap<NaiveDate, MarketBreadth> = breadth_map
        .iter()
        .map(|(&date, row)| {
            (
                date,
                MarketBreadth {
                    total_count: row.total_count,
                    up_count: row.up_count,
                    down_count: row.down_count,
                    up_ratio: row.up_count as f64 / row.total_count as f64,
                    limit_down_count: row.limit_down_count,
                    median_pct_chg: row.median_pct_chg,
                },
            )
        })
        .collect();

    let limit_dates_ordered: Vec<NaiveDate> = limit_codes_by_date.keys().copied().collect();
    let limit_stats_all: Vec<DailyLimitStats> = limit_dates_ordered
        .iter()
        .map(|&d| DailyLimitStats {
            trade_date: d,
            limit_up_count: limit_codes_by_date.get(&d).map_or(0, BTreeSet::len),
            max_board: max_board_by_date.get(&d).copied().unwrap_or(0),
        })
        .collect();

    let mut output = Vec::new();
    for (idx, &day) in ordered_dates.iter().enumerate() {
        if day < start_date || day > end_date {
            continue;
        }
        let b = breadth_map.get(&day);
        let today_codes = limit_codes_by_date.get(&day);
        let limit_up_count = today_codes.map_or(0, BTreeSet::len);
        let limit_data_available = has_limit_list && today_codes.is_some();
        let broken_from_limit = broken_limit_codes_by_date.get(&day);
        let (broken_limit_count, broken_limit_data_available) =
            if let Some(codes) = broken_from_limit {
                (codes.len(), true)
            } else if let Some(row) = b.filter(|row| row.broken_limit_data_available) {
                (row.broken_limit_count, true)
            } else {
                (b.map_or(0, |row| row.broken_limit_count), false)
            };
        let seal_rate = if limit_data_available
            && broken_limit_data_available
            && limit_up_count + broken_limit_count > 0
        {
            Some(limit_up_count as f64 / (limit_up_count + broken_limit_count) as f64)
        } else {
            None
        };
        let prev_day = idx.checked_sub(1).map(|i| ordered_dates[i]);
        let promo_rate = prev_day
            .and_then(|pd| limit_codes_by_date.get(&pd))
            .zip(today_codes)
            .and_then(|(prev, curr)| compute_promo_rate(prev, curr));

        let facts = DailyMarketFacts {
            trade_date: day,
            total_count: b.map_or(0, |r| r.total_count),
            up_count: b.map_or(0, |r| r.up_count),
            down_count: b.map_or(0, |r| r.down_count),
            up_ratio: b.map(|r| r.up_count as f64 / r.total_count as f64),
            avg_pct_chg: b.and_then(|r| r.avg_pct_chg),
            median_pct_chg: b.and_then(|r| r.median_pct_chg),
            strong_up_pct: b.and_then(|r| r.strong_up_pct),
            strong_down_pct: b.and_then(|r| r.strong_down_pct),
            above_ma20_pct: b.and_then(|r| r.above_ma20_pct),
            limit_up_count,
            limit_down_count: b.map_or(0, |r| r.limit_down_count),
            broken_limit_count,
            seal_rate,
            max_board: max_board_by_date.get(&day).copied().unwrap_or(0),
            promo_rate,
            prev_limit_up_premium: premium_by_date.get(&day).copied(),
            csi300_index_score: csi300_scores.get(&day).copied(),
            cn2000_index_score: cn2000_scores.get(&day).copied(),
        };
        let env_score = compute_market_env_score_with_availability(
            &facts,
            limit_data_available,
            seal_rate.is_some(),
        );

        // Compute 4-phase sentiment cycle using up to 6 trailing limit-up days ending on `day`
        let raw_cycle = limit_stats_all
            .as_slice()
            .binary_search_by_key(&day, |item| item.trade_date)
            .ok()
            .and_then(|pos| {
                let start_pos = pos.saturating_sub(5);
                assess_sentiment_cycle(
                    day,
                    &limit_stats_all[start_pos..=pos],
                    &sentiment_breadth_map,
                )
            });

        let (sentiment_cycle, weak_vetoed) = match raw_cycle {
            Some(cycle) => {
                let (adjusted, vetoed) = apply_weak_regime_veto(cycle, &env_score);
                (Some(adjusted), vetoed)
            }
            None => (None, false),
        };
        let limit_up_ratio = sentiment_cycle.as_ref().map(|c| {
            let denom = c.limit_up_ma5.max(1.0);
            c.limit_up_count as f64 / denom
        });
        let sentiment_phase = sentiment_cycle.as_ref().map(|c| c.phase);

        output.push(DailyMarketRegime {
            trade_date: day,
            facts,
            env_score,
            sentiment_cycle,
            sentiment_phase,
            limit_up_ratio,
            weak_vetoed,
        });
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::open_duckdb;

    fn sample_facts(up_ratio: f64, strong_down_pct: f64, index_score: f64) -> DailyMarketFacts {
        DailyMarketFacts {
            trade_date: NaiveDate::from_ymd_opt(2026, 11, 20).unwrap(),
            total_count: 5000,
            up_count: (5000.0 * up_ratio).round() as usize,
            down_count: (5000.0 * (1.0 - up_ratio)).round() as usize,
            up_ratio: Some(up_ratio),
            avg_pct_chg: Some((up_ratio - 0.5) * 3.0),
            median_pct_chg: Some((up_ratio - 0.5) * 2.8),
            strong_up_pct: Some(up_ratio * 20.0),
            strong_down_pct: Some(strong_down_pct),
            above_ma20_pct: Some(up_ratio * 100.0),
            limit_up_count: 85,
            limit_down_count: 5,
            broken_limit_count: 25,
            seal_rate: Some(85.0 / 110.0),
            max_board: 6,
            promo_rate: Some(0.28),
            prev_limit_up_premium: Some(2.5),
            csi300_index_score: Some(index_score),
            cn2000_index_score: Some(index_score),
        }
    }

    #[test]
    fn market_env_score_integrates_index_trend_and_maps_to_3_tier_compat_env() {
        let strong = compute_market_env_score(&sample_facts(0.75, 2.0, 8.0));
        assert!(strong.total_score >= 70.0, "got {}", strong.total_score);
        assert_eq!(strong.state_5, "strong");
        assert_eq!(strong.compat_env, "strong");

        let weak = compute_market_env_score(&sample_facts(0.20, 18.0, -8.0));
        assert!(weak.total_score < 35.0, "got {}", weak.total_score);
        assert!(matches!(weak.state_5.as_str(), "weak" | "lean_weak"));
        assert_eq!(weak.compat_env, "weak");

        // Changing only the legacy dual-index score must move trend_score materially.
        let bull_trend = compute_market_env_score(&sample_facts(0.50, 6.0, 9.0));
        let bear_trend = compute_market_env_score(&sample_facts(0.50, 6.0, -9.0));
        assert!(bull_trend.trend_score > bear_trend.trend_score + 30.0);
    }

    #[test]
    fn weak_regime_veto_downgrades_launch_and_climax_but_preserves_ebb_immediately() {
        let weak_env = compute_market_env_score(&sample_facts(0.22, 16.0, -7.0));
        assert!(weak_env.total_score < WEAK_VETO_SCORE_THRESHOLD);

        let base_cycle = MarketSentimentCycle {
            trade_date: NaiveDate::from_ymd_opt(2026, 11, 20).unwrap(),
            limit_up_count: 90,
            max_board: 5,
            limit_up_ma5: 60.0,
            above_ma5: true,
            board_chg: 2,
            phase: SentimentPhase::Launch,
            breadth_note: "launch".to_string(),
            up_count: None,
            down_count: None,
            up_ratio: None,
            limit_down_count: None,
            median_pct_chg: None,
            prev_cold: false,
        };
        let (downgraded, vetoed) = apply_weak_regime_veto(base_cycle.clone(), &weak_env);
        assert!(vetoed);
        assert_eq!(downgraded.phase, SentimentPhase::Diffuse);

        // Ebb must NEVER be vetoed away (fast risk-off).
        let ebb_cycle = MarketSentimentCycle {
            phase: SentimentPhase::Ebb,
            ..base_cycle
        };
        let (kept_ebb, ebb_vetoed) = apply_weak_regime_veto(ebb_cycle, &weak_env);
        assert!(!ebb_vetoed);
        assert_eq!(kept_ebb.phase, SentimentPhase::Ebb);
    }

    #[test]
    fn promo_rate_requires_minimum_pool_size_and_computes_exact_intersection() {
        let small: BTreeSet<String> = (0..9).map(|i| format!("{i:06}.SZ")).collect();
        assert!(compute_promo_rate(&small, &small).is_none());

        let prev: BTreeSet<String> = (0..20).map(|i| format!("{i:06}.SZ")).collect();
        let today: BTreeSet<String> = (0..5).chain(30..45).map(|i| format!("{i:06}.SZ")).collect();
        let rate = compute_promo_rate(&prev, &today).unwrap();
        assert!((rate - 0.25).abs() < 1e-12);
    }

    #[test]
    fn duckdb_batch_regime_series_computes_promo_rate_premium_and_seal_rate() {
        let conn = open_duckdb(":memory:").unwrap();
        conn.execute_batch(
            "CREATE TABLE stock_limit_list_ths (trade_date DATE, ts_code VARCHAR, limit_type VARCHAR, tag VARCHAR);
             CREATE TABLE stock_stk_factor_pro (trade_date DATE, ts_code VARCHAR, high DOUBLE, close DOUBLE, pre_close DOUBLE, pct_chg DOUBLE, close_qfq DOUBLE, ma_qfq_20 DOUBLE);",
        )
        .unwrap();

        let start = NaiveDate::from_ymd_opt(2026, 11, 2).unwrap();
        for offset in 0..7i64 {
            let day = start + Duration::days(offset);
            // Insert 60 stocks in stock_stk_factor_pro (> MIN_BREADTH_SAMPLE)
            for idx in 0..60usize {
                let code = format!("{idx:06}.SZ");
                let (pct, high, close) = if idx < 15 {
                    (10.0, 11.0, 11.0) // limit up
                } else if idx < 20 {
                    (4.0, 11.0, 10.4) // touched limit up (11.0) but broke! -> broken_limit
                } else if idx < 45 {
                    (2.0, 10.3, 10.2)
                } else {
                    (-1.5, 10.0, 9.85)
                };
                conn.execute(&format!(
                    "INSERT INTO stock_stk_factor_pro VALUES (DATE '{day}', '{code}', {high}, {close}, 10.0, {pct}, {close}, 10.0)"
                ))
                .unwrap();
            }
            // Insert 15 stocks in limit_up pool (first 5 carry over across days -> promo_rate = 5/15 = 1/3)
            let limit_indices: Vec<usize> = if offset % 2 == 0 {
                (0..15).collect()
            } else {
                (0..5).chain(20..30).collect()
            };
            for (pos, idx) in limit_indices.into_iter().enumerate() {
                let code = format!("{idx:06}.SZ");
                let tag = if pos == 0 { "3天3板" } else { "首板" };
                conn.execute(&format!(
                    "INSERT INTO stock_limit_list_ths VALUES (DATE '{day}', '{code}', '涨停池', '{tag}')"
                ))
                .unwrap();
            }
        }

        let target = start + Duration::days(6);
        let series =
            assess_market_regime_series_from_duckdb(&conn, start + Duration::days(5), target)
                .unwrap();
        assert_eq!(series.len(), 2);
        let latest = series.last().unwrap();
        assert_eq!(latest.trade_date, target);
        assert_eq!(latest.facts.limit_up_count, 15);
        assert_eq!(latest.facts.broken_limit_count, 5);
        assert!((latest.facts.seal_rate.unwrap() - 0.75).abs() < 1e-9);
        assert!((latest.facts.promo_rate.unwrap() - (5.0 / 15.0)).abs() < 1e-9);
        assert!(latest.facts.prev_limit_up_premium.is_some());
        assert!(latest.sentiment_cycle.is_some());
    }

    #[test]
    fn score_index_environment_series_handles_60_and_65_bars_without_underflow() {
        let start = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        let bars_60: Vec<(NaiveDate, f64)> = (0..60i64)
            .map(|i| (start + Duration::days(i), 3000.0 + i as f64 * 2.0))
            .collect();
        // Exactly 60 bars cannot form a 60-day previous MA without underflow; must return empty safely.
        assert!(score_index_environment_series(&bars_60).is_empty());

        let bars_65: Vec<(NaiveDate, f64)> = (0..65i64)
            .map(|i| (start + Duration::days(i), 3000.0 + i as f64 * 2.0))
            .collect();
        let scores = score_index_environment_series(&bars_65);
        assert_eq!(scores.len(), 5);
        assert!(scores.values().all(|v| v.is_finite() && *v > 0.0));
    }

    #[test]
    fn market_env_state_uses_rounded_total_score_at_threshold() {
        let facts = DailyMarketFacts {
            trade_date: NaiveDate::from_ymd_opt(2026, 11, 20).unwrap(),
            total_count: 5000,
            up_count: 2004,
            down_count: 2996,
            up_ratio: Some(0.4008073577365511),
            avg_pct_chg: Some(-0.227839),
            median_pct_chg: Some(0.793598824242493),
            strong_up_pct: Some(4.052617834158417),
            strong_down_pct: Some(6.722183490829664),
            above_ma20_pct: Some(24.719464905931687),
            limit_up_count: 73,
            limit_down_count: 5,
            broken_limit_count: 25,
            seal_rate: Some(0.5830807642751301),
            max_board: 5,
            promo_rate: None,
            prev_limit_up_premium: None,
            csi300_index_score: Some(2.9978343745646754),
            cn2000_index_score: Some(2.9978343745646754),
        };
        let score = compute_market_env_score(&facts);
        assert_eq!(score.total_score, 45.0);
        assert_eq!(score.state_5, "range");
        assert_eq!(score.compat_env, "neutral");
    }

    #[test]
    fn score_index_environment_series_deduplicates_and_sorts_dates() {
        let start = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        let mut bars: Vec<(NaiveDate, f64)> = (0..65i64)
            .map(|i| (start + Duration::days(i), 3000.0 + i as f64 * 2.0))
            .collect();
        bars.push((start + Duration::days(20), 3040.0));
        bars.reverse();
        let scores = score_index_environment_series(&bars);
        assert_eq!(scores.len(), 5);
        assert!(scores.contains_key(&(start + Duration::days(64))));
    }

    #[test]
    fn market_regime_handles_missing_optional_columns_and_missing_limit_day() {
        let conn = open_duckdb(":memory:").unwrap();
        conn.execute_batch(
            "CREATE TABLE stock_limit_list_ths (trade_date DATE, ts_code VARCHAR, limit_type VARCHAR, tag VARCHAR);
             CREATE TABLE stock_stk_factor_pro (trade_date DATE, ts_code VARCHAR, pct_chg DOUBLE);",
        )
        .unwrap();
        let start = NaiveDate::from_ymd_opt(2026, 11, 2).unwrap();
        for offset in 0..7i64 {
            let day = start + Duration::days(offset);
            for index in 0..60usize {
                let pct = if offset == 5 && index >= 24 {
                    -1.0
                } else {
                    0.5
                };
                conn.execute(&format!(
                    "INSERT INTO stock_stk_factor_pro VALUES (DATE '{day}', '{index:06}.SZ', {pct})"
                ))
                .unwrap();
            }
            if offset < 5 {
                for index in 0..10usize {
                    conn.execute(&format!(
                        "INSERT INTO stock_limit_list_ths VALUES (DATE '{day}', '{index:06}.SZ', '涨停池', '首板')"
                    ))
                    .unwrap();
                }
            } else if offset == 5 {
                for index in 0..2usize {
                    conn.execute(&format!(
                        "INSERT INTO stock_limit_list_ths VALUES (DATE '{day}', '{index:06}.SZ', '炸板池', '首板')"
                    ))
                    .unwrap();
                }
            }
        }

        let series =
            assess_market_regime_series_from_duckdb(&conn, start, start + Duration::days(6))
                .unwrap();
        let crash_day = series
            .iter()
            .find(|item| item.trade_date == start + Duration::days(5))
            .unwrap();
        assert_eq!(crash_day.facts.limit_up_count, 0);
        assert_eq!(crash_day.facts.max_board, 0);
        assert_eq!(crash_day.facts.broken_limit_count, 2);
        assert_eq!(crash_day.sentiment_phase, Some(SentimentPhase::Ebb));
        assert_eq!(crash_day.facts.seal_rate, Some(0.0));

        let missing_limit_day = series.last().unwrap();
        assert_eq!(missing_limit_day.trade_date, start + Duration::days(6));
        assert_eq!(missing_limit_day.facts.limit_up_count, 0);
        assert_eq!(missing_limit_day.facts.max_board, 0);
        assert_eq!(missing_limit_day.facts.seal_rate, None);
        assert_eq!(missing_limit_day.env_score.speculation_score, 50.0);
    }
}
