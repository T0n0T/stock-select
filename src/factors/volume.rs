use crate::factors::series::{FactorList, push_bool, push_number, ratio};

pub fn push_volume_turnover_factors(
    factors: &mut FactorList,
    latest_volume: Option<f64>,
    previous_volume: Option<f64>,
    avg_volume5: Option<f64>,
    avg_volume20: Option<f64>,
    latest_turnover: Option<f64>,
    avg_turnover5: Option<f64>,
) {
    push_number(
        factors,
        "volume_to_ma5_ratio",
        ratio(latest_volume, avg_volume5),
    );
    push_number(
        factors,
        "volume_to_ma20_ratio",
        ratio(latest_volume, avg_volume20),
    );
    push_number(
        factors,
        "volume_ma5_to_ma20_ratio",
        ratio(avg_volume5, avg_volume20),
    );
    push_number(
        factors,
        "turnover_to_ma5_ratio",
        ratio(latest_turnover, avg_turnover5),
    );
    push_bool(
        factors,
        "volume_up_1d_flag",
        latest_volume
            .zip(previous_volume)
            .map(|(latest, previous)| latest > previous),
    );
}

/// 最近60个有效交易日均量 / 过去一自然年日均量；两个窗口均包含信号日。
/// 非正或非有限历史量不进入均量，年度覆盖不足返回缺失。
pub fn volume_ma60_to_ma1y_ratio(
    history: &[(chrono::NaiveDate, f64)],
    pick_date: chrono::NaiveDate,
) -> Option<f64> {
    let start = pick_date.checked_sub_months(chrono::Months::new(12))?;
    let mut dates = std::collections::BTreeSet::new();
    let mut current_valid = false;
    let mut valid = Vec::new();
    for &(date, volume) in history {
        if date < start || date > pick_date {
            continue;
        }
        if !dates.insert(date) {
            return None;
        }
        let positive = volume.is_finite() && volume > 0.0;
        if date == pick_date {
            current_valid = positive;
        }
        if positive {
            valid.push((date, volume));
        }
    }
    // 自然年边界可能遇到周末/长假，允许14天；避免把短历史冒充年度基准。
    if !current_valid || valid.len() < 200 || *dates.first()? > start + chrono::Duration::days(14) {
        return None;
    }
    valid.sort_unstable_by_key(|&(date, _)| date);
    let annual_mean = valid.iter().map(|&(_, volume)| volume).sum::<f64>() / valid.len() as f64;
    let recent_mean = valid
        .iter()
        .rev()
        .take(60)
        .map(|&(_, volume)| volume)
        .sum::<f64>()
        / 60.0;
    let result = recent_mean / annual_mean;
    result.is_finite().then_some(result)
}
