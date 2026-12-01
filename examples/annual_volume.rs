//! 从历史行情 JSON 核算60日均量相对年度均量，不连接数据源、不改写运行产物。
use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde::Deserialize;
use stock_select::factors::series::round4;
use stock_select::factors::volume::volume_ma60_to_ma1y_ratio;

#[derive(Deserialize)]
struct VolumeBar {
    symbol: String,
    date: NaiveDate,
    volume: f64,
}

fn main() -> anyhow::Result<()> {
    let date: NaiveDate = std::env::args()
        .nth(1)
        .ok_or_else(|| anyhow::anyhow!("需要日期参数 YYYY-MM-DD，标准输入为行情 JSON 数组"))?
        .parse()?;
    let rows: Vec<VolumeBar> = serde_json::from_reader(std::io::stdin().lock())?;
    let mut grouped = BTreeMap::<String, Vec<(NaiveDate, f64)>>::new();
    for row in rows {
        grouped
            .entry(row.symbol)
            .or_default()
            .push((row.date, row.volume));
    }
    let output = grouped
        .iter()
        .map(|(code, history)| {
            serde_json::json!({
                "code": code, "date": date,
                "volume_ma60_to_ma1y_ratio": volume_ma60_to_ma1y_ratio(history, date).map(round4),
                "volume": history.iter().find(|(day, _)| *day == date).map(|(_, volume)| volume),
            })
        })
        .collect::<Vec<_>>();
    serde_json::to_writer_pretty(std::io::stdout().lock(), &output)?;
    Ok(())
}
