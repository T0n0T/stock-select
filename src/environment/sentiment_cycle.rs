//! 市场情绪周期（对齐 `stock-desk/src/stock_desk/research/sentiment_cycle.py`）。
//!
//! 作为现有 `env (strong/neutral/weak)` 的补充分析维度，基于涨停梯队（`stock_limit_list_ths`）
//! 与全市场涨跌广度（`stock_stk_factor_pro`）识别四阶段情绪周期：
//! `launch`（启动）/ `diffuse`（扩散）/ `climax`（高潮）/ `ebb`（退潮）。

use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::db::{DuckDbConnection, DuckDbParameter};

pub const SENTIMENT_LOOKBACK: usize = 20;
pub const LIMIT_DOWN_PCT_THRESHOLD: f64 = -9.5;
pub const MIN_BREADTH_SAMPLE: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SentimentPhase {
    Launch,
    Diffuse,
    Climax,
    Ebb,
}

impl SentimentPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Launch => "launch",
            Self::Diffuse => "diffuse",
            Self::Climax => "climax",
            Self::Ebb => "ebb",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Launch => "启动",
            Self::Diffuse => "扩散",
            Self::Climax => "高潮",
            Self::Ebb => "退潮",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "launch" => Some(Self::Launch),
            "diffuse" => Some(Self::Diffuse),
            "climax" => Some(Self::Climax),
            "ebb" => Some(Self::Ebb),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarketBreadth {
    pub total_count: usize,
    pub up_count: usize,
    pub down_count: usize,
    pub up_ratio: f64,
    pub limit_down_count: usize,
    pub median_pct_chg: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DailyLimitStats {
    pub trade_date: NaiveDate,
    pub limit_up_count: usize,
    pub max_board: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarketSentimentCycle {
    pub trade_date: NaiveDate,
    pub limit_up_count: usize,
    pub max_board: u32,
    pub limit_up_ma5: f64,
    pub above_ma5: bool,
    pub board_chg: i32,
    pub phase: SentimentPhase,
    pub breadth_note: String,
    #[serde(default)]
    pub up_count: Option<usize>,
    #[serde(default)]
    pub down_count: Option<usize>,
    #[serde(default)]
    pub up_ratio: Option<f64>,
    #[serde(default)]
    pub limit_down_count: Option<usize>,
    #[serde(default)]
    pub median_pct_chg: Option<f64>,
    #[serde(default)]
    pub prev_cold: bool,
}

impl MarketSentimentCycle {
    pub fn can_trade(&self) -> bool {
        self.phase != SentimentPhase::Ebb
    }
}

pub fn parse_board_height(tag: Option<&str>) -> u32 {
    let Some(tag) = tag.map(str::trim).filter(|s| !s.is_empty()) else {
        return 1;
    };
    if tag.contains("首板") {
        return 1;
    }
    if let Some(m) = parse_digits_before_board(tag, true) {
        return m;
    }
    if let Some(m) = parse_digits_before_board(tag, false) {
        return m;
    }
    1
}

fn parse_digits_before_board(tag: &str, require_day_prefix: bool) -> Option<u32> {
    if require_day_prefix {
        for (tian_pos, _) in tag.match_indices('天') {
            let before_tian = &tag[..tian_pos];
            let has_leading_digits = before_tian
                .chars()
                .rev()
                .next()
                .is_some_and(|ch| ch.is_ascii_digit());
            if !has_leading_digits {
                continue;
            }
            let after_tian = &tag[tian_pos + '天'.len_utf8()..];
            let digits: String = after_tian
                .chars()
                .take_while(|ch| ch.is_ascii_digit())
                .collect();
            if !digits.is_empty() && after_tian[digits.len()..].starts_with('板') {
                if let Ok(value) = digits.parse::<u32>() {
                    return Some(value);
                }
            }
        }
        return None;
    }

    for (ban_pos, _) in tag.match_indices('板') {
        let before_ban = &tag[..ban_pos];
        let digits: String = before_ban
            .chars()
            .rev()
            .take_while(|ch| ch.is_ascii_digit())
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        if !digits.is_empty() {
            if let Ok(value) = digits.parse::<u32>() {
                return Some(value);
            }
        }
    }
    None
}

fn classify_phase(
    today_n: usize,
    today_h: u32,
    ma5: f64,
    h5ago: u32,
    board_chg: i32,
    today_breadth: Option<&MarketBreadth>,
    prev_breadths: &[&MarketBreadth],
    prev_day_breadth: Option<&MarketBreadth>,
) -> (SentimentPhase, String, bool) {
    let up_ratio = today_breadth.map(|b| b.up_ratio);
    let ld_cnt = today_breadth.map(|b| b.limit_down_count);

    let prev_up_ratios: Vec<f64> = prev_breadths.iter().map(|b| b.up_ratio).collect();
    let prev5_up_ma5 = (!prev_up_ratios.is_empty())
        .then(|| prev_up_ratios.iter().sum::<f64>() / prev_up_ratios.len() as f64);
    let prev3_up = if prev_up_ratios.len() >= 3 {
        &prev_up_ratios[prev_up_ratios.len() - 3..]
    } else {
        &prev_up_ratios[..]
    };
    let prev_day_up = prev_day_breadth.map(|breadth| breadth.up_ratio);

    let prev_cold = ma5 <= 45.0
        || prev5_up_ma5.is_some_and(|v| v < 0.35)
        || (prev3_up.len() >= 3 && prev3_up.iter().filter(|&&r| r < 0.30).count() >= 2)
        || prev_day_up.is_some_and(|v| v < 0.20);

    // 1. 退潮 (ebb)
    if let Some(ratio) = up_ratio.filter(|&r| r < 0.30) {
        return (
            SentimentPhase::Ebb,
            format!(
                "全市场普跌（上涨占比 {:.1}%），亏钱效应主导，退潮空仓",
                ratio * 100.0
            ),
            prev_cold,
        );
    }
    if let Some(ld) = ld_cnt.filter(|&c| c >= 80) {
        if up_ratio.is_none_or(|r| r < 0.45) {
            return (
                SentimentPhase::Ebb,
                format!("跌停潮蔓延（近似跌停 {ld} 家），亏钱效应扩散，退潮空仓"),
                prev_cold,
            );
        }
    }
    if (today_n as f64) <= ma5 * 0.6 && up_ratio.is_none_or(|r| r < 0.50) {
        return (
            SentimentPhase::Ebb,
            "涨停家数断崖萎缩且广度偏弱，退潮特征，空仓观望".to_string(),
            prev_cold,
        );
    }
    if h5ago >= 4 && (today_h as i32) <= (h5ago as i32) - 3 && up_ratio.is_none_or(|r| r < 0.45) {
        return (
            SentimentPhase::Ebb,
            "连板高度明显腰斩且市场偏弱，退潮特征，空仓观望".to_string(),
            prev_cold,
        );
    }

    // 2. 高潮 (climax)
    let extreme_climax = today_n >= 200 && up_ratio.is_none_or(|r| r >= 0.85);
    let normal_climax = !prev_cold
        && today_n >= 80
        && (today_n as f64) >= ma5 * 1.3
        && today_h >= 4
        && up_ratio.is_none_or(|r| r >= 0.70);
    let accel_climax = today_n >= 150
        && today_h >= 5
        && up_ratio.is_none_or(|r| r >= 0.80)
        && prev_day_up.is_some_and(|r| r >= 0.60);
    if extreme_climax || normal_climax || accel_climax {
        let note = if extreme_climax {
            format!("极端普涨涨停潮（{today_n} 家涨停），全市场一致高潮，严禁追高")
        } else {
            "涨停潮+高度板一致，情绪高位高潮，接力风险最大".to_string()
        };
        return (SentimentPhase::Climax, note, prev_cold);
    }

    // 3. 启动 (launch)
    let ice_rebound = prev_cold
        && (today_n as f64) >= 60.0_f64.max(ma5 * 1.2)
        && up_ratio.is_none_or(|r| r >= 0.55);
    let breadth_launch = up_ratio.is_some_and(|r| r >= 0.65)
        && today_n >= 65
        && prev_day_up.is_some_and(|r| r < 0.35);
    let normal_launch =
        (today_n as f64) > ma5 && board_chg > 0 && up_ratio.is_none_or(|r| r >= 0.45);
    if ice_rebound {
        return (
            SentimentPhase::Launch,
            "冰点低基数后首日放量普涨修复，情绪启动".to_string(),
            prev_cold,
        );
    }
    if breadth_launch {
        return (
            SentimentPhase::Launch,
            "退潮次日全市场强修复，情绪重新启动".to_string(),
            prev_cold,
        );
    }
    if normal_launch {
        return (
            SentimentPhase::Launch,
            "涨停回暖且高度打开，情绪启动".to_string(),
            prev_cold,
        );
    }

    // 4. 扩散 (diffuse)
    (
        SentimentPhase::Diffuse,
        "情绪温和轮动，赚钱效应扩散但未达一致高潮".to_string(),
        prev_cold,
    )
}

pub fn assess_sentiment_cycle(
    day: NaiveDate,
    limit_window: &[DailyLimitStats],
    breadth_by_date: &BTreeMap<NaiveDate, MarketBreadth>,
) -> Option<MarketSentimentCycle> {
    if limit_window.len() < 6 {
        return None;
    }
    let mut sorted = limit_window.to_vec();
    sorted.sort_by_key(|item| item.trade_date);
    if sorted.last()?.trade_date != day {
        return None;
    }
    let today = sorted.last()?;
    let prev5 = &sorted[sorted.len() - 6..sorted.len() - 1];
    let ma5 = prev5
        .iter()
        .map(|item| item.limit_up_count as f64)
        .sum::<f64>()
        / prev5.len() as f64;
    let h5ago = prev5[0].max_board;
    let above_ma5 = (today.limit_up_count as f64) > ma5;
    let board_chg = today.max_board as i32 - h5ago as i32;

    let today_breadth = breadth_by_date.get(&day);
    let prev_breadths: Vec<&MarketBreadth> = prev5
        .iter()
        .filter_map(|item| breadth_by_date.get(&item.trade_date))
        .collect();

    let (phase, breadth_note, prev_cold) = classify_phase(
        today.limit_up_count,
        today.max_board,
        ma5,
        h5ago,
        board_chg,
        today_breadth,
        &prev_breadths,
        prev5
            .last()
            .and_then(|item| breadth_by_date.get(&item.trade_date)),
    );

    Some(MarketSentimentCycle {
        trade_date: day,
        limit_up_count: today.limit_up_count,
        max_board: today.max_board,
        limit_up_ma5: ma5,
        above_ma5,
        board_chg,
        phase,
        breadth_note,
        up_count: today_breadth.map(|b| b.up_count),
        down_count: today_breadth.map(|b| b.down_count),
        up_ratio: today_breadth.map(|b| b.up_ratio),
        limit_down_count: today_breadth.map(|b| b.limit_down_count),
        median_pct_chg: today_breadth.and_then(|b| b.median_pct_chg),
        prev_cold,
    })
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

fn table_columns(
    conn: &DuckDbConnection,
    table_name: &str,
) -> anyhow::Result<std::collections::BTreeSet<String>> {
    let rows = conn.query_rows(
        "SELECT column_name FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = $1",
        &[DuckDbParameter::Text(table_name.to_string())],
    )?;
    rows.into_iter()
        .map(|row| row.try_get::<String>("column_name"))
        .collect::<anyhow::Result<std::collections::BTreeSet<_>>>()
}

pub fn assess_sentiment_cycle_from_duckdb(
    conn: &DuckDbConnection,
    day: NaiveDate,
) -> anyhow::Result<Option<MarketSentimentCycle>> {
    if !table_exists(conn, "stock_limit_list_ths")? {
        return Ok(None);
    }
    let day_rows = conn.query_rows(
        &format!(
            "SELECT DISTINCT trade_date FROM stock_limit_list_ths \
             WHERE trade_date <= $1 ORDER BY trade_date DESC LIMIT {SENTIMENT_LOOKBACK}"
        ),
        &[DuckDbParameter::Date(day)],
    )?;
    let mut days: Vec<NaiveDate> = day_rows
        .iter()
        .map(|row| row.try_get::<NaiveDate>("trade_date"))
        .collect::<anyhow::Result<_>>()?;
    days.sort();
    if days.len() < 6 || days.last().copied() != Some(day) {
        return Ok(None);
    }
    let window_days = &days[days.len() - 6..];
    let start_day = window_days[0];

    let has_limit_code_column = table_columns(conn, "stock_limit_list_ths")?.contains("ts_code");
    let limit_rows_sql = if has_limit_code_column {
        "SELECT trade_date, ts_code, tag FROM stock_limit_list_ths \
         WHERE limit_type = '涨停池' AND trade_date >= $1 AND trade_date <= $2"
    } else {
        "SELECT trade_date, CAST(NULL AS VARCHAR) AS ts_code, tag FROM stock_limit_list_ths \
         WHERE limit_type = '涨停池' AND trade_date >= $1 AND trade_date <= $2"
    };
    let limit_rows = conn.query_rows(
        limit_rows_sql,
        &[DuckDbParameter::Date(start_day), DuckDbParameter::Date(day)],
    )?;
    let mut stats_by_day: BTreeMap<NaiveDate, (usize, u32)> =
        window_days.iter().map(|&d| (d, (0usize, 0u32))).collect();
    let mut seen_limit_codes: BTreeMap<NaiveDate, std::collections::BTreeSet<String>> =
        BTreeMap::new();
    for row in limit_rows {
        let trade_date = row.try_get::<NaiveDate>("trade_date")?;
        if let Some(entry) = stats_by_day.get_mut(&trade_date) {
            if has_limit_code_column {
                let ts_code = row.try_get::<String>("ts_code")?;
                if !seen_limit_codes
                    .entry(trade_date)
                    .or_default()
                    .insert(ts_code)
                {
                    continue;
                }
            }
            let tag = row.try_get::<Option<String>>("tag")?;
            let height = parse_board_height(tag.as_deref());
            entry.0 += 1;
            entry.1 = entry.1.max(height);
        }
    }
    let limit_window: Vec<DailyLimitStats> = stats_by_day
        .into_iter()
        .map(
            |(trade_date, (limit_up_count, max_board))| DailyLimitStats {
                trade_date,
                limit_up_count,
                max_board,
            },
        )
        .collect();

    let mut breadth_by_date = BTreeMap::new();
    if table_exists(conn, "stock_stk_factor_pro")? {
        let breadth_rows = conn.query_rows(
            &format!(
                "SELECT \
                    trade_date, \
                    CAST(COUNT(*) AS BIGINT) AS total, \
                    CAST(SUM(CASE WHEN pct_chg > 0 THEN 1 ELSE 0 END) AS BIGINT) AS up_cnt, \
                    CAST(SUM(CASE WHEN pct_chg < 0 THEN 1 ELSE 0 END) AS BIGINT) AS down_cnt, \
                    CAST(SUM(CASE WHEN pct_chg <= {LIMIT_DOWN_PCT_THRESHOLD} THEN 1 ELSE 0 END) AS BIGINT) AS ld_cnt, \
                    CAST(MEDIAN(pct_chg) AS DOUBLE) AS med_pct \
                 FROM stock_stk_factor_pro \
                    WHERE trade_date >= $1 AND trade_date <= $2 AND pct_chg IS NOT NULL AND isfinite(pct_chg) \
                 GROUP BY trade_date"
            ),
            &[DuckDbParameter::Date(start_day), DuckDbParameter::Date(day)],
        )?;
        for row in breadth_rows {
            let trade_date = row.try_get::<NaiveDate>("trade_date")?;
            if !window_days.contains(&trade_date) {
                continue;
            }
            let total = row.try_get::<i64>("total")? as usize;
            if total < MIN_BREADTH_SAMPLE {
                continue;
            }
            let up_count = row.try_get::<i64>("up_cnt")?.max(0) as usize;
            let down_count = row.try_get::<i64>("down_cnt")?.max(0) as usize;
            let limit_down_count = row.try_get::<i64>("ld_cnt")?.max(0) as usize;
            let median_pct_chg = row
                .try_get::<Option<f64>>("med_pct")?
                .filter(|value| value.is_finite());
            breadth_by_date.insert(
                trade_date,
                MarketBreadth {
                    total_count: total,
                    up_count,
                    down_count,
                    up_ratio: up_count as f64 / total as f64,
                    limit_down_count,
                    median_pct_chg,
                },
            );
        }
    }

    Ok(assess_sentiment_cycle(day, &limit_window, &breadth_by_date))
}

#[cfg(test)]
mod tests {
    use chrono::Duration;

    use super::*;
    use crate::db::open_duckdb;

    fn d(offset: i64) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, 2).unwrap() + Duration::days(offset)
    }

    fn breadth(up_ratio: f64, limit_down_count: usize) -> MarketBreadth {
        let total = 5000usize;
        let up = (total as f64 * up_ratio).round() as usize;
        MarketBreadth {
            total_count: total,
            up_count: up,
            down_count: total.saturating_sub(up),
            up_ratio,
            limit_down_count,
            median_pct_chg: Some((up_ratio - 0.5) * 4.0),
        }
    }

    fn window(specs: &[(usize, u32)]) -> Vec<DailyLimitStats> {
        specs
            .iter()
            .enumerate()
            .map(|(i, &(cnt, h))| DailyLimitStats {
                trade_date: d(i as i64),
                limit_up_count: cnt,
                max_board: h,
            })
            .collect()
    }

    #[test]
    fn parse_board_height_matches_stock_desk_rules() {
        assert_eq!(parse_board_height(None), 1);
        assert_eq!(parse_board_height(Some("")), 1);
        assert_eq!(parse_board_height(Some("首板")), 1);
        assert_eq!(parse_board_height(Some("2天2板")), 2);
        assert_eq!(parse_board_height(Some("7天5板")), 5);
        assert_eq!(parse_board_height(Some("4板")), 4);
        assert_eq!(parse_board_height(Some("异动")), 1);
    }

    #[test]
    fn classifies_ebb_on_broad_selloff_or_limit_down_wave() {
        let w = window(&[(60, 4), (60, 4), (60, 4), (60, 4), (60, 4), (55, 4)]);
        let mut b = BTreeMap::new();
        for i in 0..5 {
            b.insert(d(i), breadth(0.50, 5));
        }
        b.insert(d(5), breadth(0.24, 15));

        let cycle = assess_sentiment_cycle(d(5), &w, &b).unwrap();
        assert_eq!(cycle.phase, SentimentPhase::Ebb);
        assert!(!cycle.can_trade());
    }

    #[test]
    fn classifies_ice_rebound_as_launch_not_climax() {
        // Low base (ma5 = 30 <= 45 -> prev_cold = true), today surges to 95 limit-ups with 75% up_ratio.
        // Without prev_cold guard this would look like normal_climax, but must classify as Launch!
        let w = window(&[(30, 3), (28, 3), (32, 3), (30, 3), (30, 3), (95, 4)]);
        let mut b = BTreeMap::new();
        for i in 0..5 {
            b.insert(d(i), breadth(0.32, 20));
        }
        b.insert(d(5), breadth(0.75, 2));

        let cycle = assess_sentiment_cycle(d(5), &w, &b).unwrap();
        assert!(cycle.prev_cold);
        assert_eq!(cycle.phase, SentimentPhase::Launch);
        assert!(cycle.can_trade());
    }

    #[test]
    fn classifies_high_consensus_without_cold_base_as_climax() {
        let w = window(&[(60, 4), (60, 4), (60, 4), (60, 4), (60, 4), (95, 5)]);
        let mut b = BTreeMap::new();
        for i in 0..5 {
            b.insert(d(i), breadth(0.55, 3));
        }
        b.insert(d(5), breadth(0.76, 1));

        let cycle = assess_sentiment_cycle(d(5), &w, &b).unwrap();
        assert!(!cycle.prev_cold);
        assert_eq!(cycle.phase, SentimentPhase::Climax);
    }

    #[test]
    fn classifies_mild_rotation_as_diffuse_even_without_breadth_table() {
        let w = window(&[(60, 4), (60, 4), (60, 4), (60, 4), (60, 4), (58, 4)]);
        let cycle = assess_sentiment_cycle(d(5), &w, &BTreeMap::new()).unwrap();
        assert_eq!(cycle.phase, SentimentPhase::Diffuse);
        assert!(cycle.up_ratio.is_none());
    }

    #[test]
    fn duckdb_loader_degrades_cleanly_when_table_absent_and_reads_when_present() {
        let empty_conn = open_duckdb(":memory:").unwrap();
        assert!(
            assess_sentiment_cycle_from_duckdb(&empty_conn, d(5))
                .unwrap()
                .is_none()
        );

        let conn = open_duckdb(":memory:").unwrap();
        conn.execute_batch(
            "CREATE TABLE stock_limit_list_ths (trade_date DATE, limit_type VARCHAR, tag VARCHAR);",
        )
        .unwrap();
        for (i, &(cnt, height)) in [(50, 3), (50, 3), (50, 3), (50, 3), (50, 3), (80, 5)]
            .iter()
            .enumerate()
        {
            let day = d(i as i64);
            for j in 0..cnt {
                let tag = if j == 0 {
                    format!("{height}天{height}板")
                } else {
                    "首板".to_string()
                };
                conn.execute(&format!(
                    "INSERT INTO stock_limit_list_ths VALUES (DATE '{day}', '涨停池', '{tag}')"
                ))
                .unwrap();
            }
        }

        let cycle = assess_sentiment_cycle_from_duckdb(&conn, d(5))
            .unwrap()
            .unwrap();
        assert_eq!(cycle.limit_up_count, 80);
        assert_eq!(cycle.max_board, 5);
        assert_eq!(cycle.board_chg, 2);
        assert_eq!(cycle.phase, SentimentPhase::Climax);
    }

    #[test]
    fn missing_t_minus_one_breadth_does_not_use_t_minus_two_for_launch_detection() {
        let w = window(&[(100, 3), (100, 3), (100, 3), (100, 3), (100, 3), (65, 3)]);
        let mut breadth_by_day = BTreeMap::new();
        for i in 0..3 {
            breadth_by_day.insert(d(i), breadth(0.60, 1));
        }
        breadth_by_day.insert(d(3), breadth(0.30, 1));
        breadth_by_day.insert(d(5), breadth(0.75, 1));

        let cycle = assess_sentiment_cycle(d(5), &w, &breadth_by_day).unwrap();
        assert_eq!(cycle.phase, SentimentPhase::Diffuse);
    }
}
