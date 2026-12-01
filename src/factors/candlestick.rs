use chrono::{Datelike, NaiveDate};

/// 在最近20根K线内，按连续阴线接连续阳线的组统计反包阴线根数。
/// 连阳组最低开盘到最高收盘需完整覆盖阴线实体；不使用上下影线。
/// 输入按交易日升序；窗口外K线不参与结构解析，每根阴线只计一次。
pub fn bullish_reclaim_bearish_count_20d(open: &[f64], close: &[f64]) -> Option<f64> {
    bullish_reclaim_bearish_count(open, close, 20)
}

/// 将截至信号日的日K聚合为自然交易周，最近10根周K沿用实体覆盖规则。
/// 周K取首个交易日开盘及最后已知交易日收盘，包含当前未结束的周。
/// 日K需按日期严格递增；无行情的周不生成K线。
pub fn bullish_reclaim_bearish_count_10w(history: &[(NaiveDate, f64, f64)]) -> Option<f64> {
    if history.windows(2).any(|rows| rows[0].0 >= rows[1].0) {
        return None;
    }
    let mut open = Vec::new();
    let mut close = Vec::new();
    let mut current_week = None;
    for &(date, daily_open, daily_close) in history {
        let week = date.iso_week();
        match close.last_mut() {
            Some(last) if current_week == Some(week) => *last = daily_close,
            _ => {
                open.push(daily_open);
                close.push(daily_close);
            }
        }
        current_week = Some(week);
    }
    bullish_reclaim_bearish_count(&open, &close, 10)
}

fn bullish_reclaim_bearish_count(open: &[f64], close: &[f64], periods: usize) -> Option<f64> {
    if open.len() != close.len() || open.len() < periods {
        return None;
    }
    let window_start = open.len() - periods;
    let open = &open[window_start..];
    let close = &close[window_start..];
    if open
        .iter()
        .chain(close)
        .any(|v| !v.is_finite() || *v <= 0.0)
    {
        return None;
    }
    let mut count = 0;
    let mut index = 0;
    while index < open.len() {
        if close[index] >= open[index] {
            index += 1;
            continue;
        }
        let bear_start = index;
        while index < open.len() && close[index] < open[index] {
            index += 1;
        }
        let bear_end = index;
        let mut bull_lower = f64::INFINITY;
        let mut bull_upper = 0.0_f64;
        while index < open.len() && close[index] > open[index] {
            bull_lower = bull_lower.min(open[index]);
            bull_upper = bull_upper.max(close[index]);
            index += 1;
        }
        count += (bear_start..bear_end)
            .filter(|&bear| bull_lower <= close[bear] && bull_upper >= open[bear])
            .count();
    }
    Some(count as f64)
}
