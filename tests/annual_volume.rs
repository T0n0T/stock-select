use chrono::{Duration, NaiveDate};
use stock_select::factors::volume::volume_ma60_to_ma1y_ratio;

fn history() -> (NaiveDate, Vec<(NaiveDate, f64)>) {
    let date = NaiveDate::from_ymd_opt(2026, 11, 12).unwrap();
    let rows = (0..=365)
        .map(|i| (date - Duration::days(i), if i < 60 { 200.0 } else { 100.0 }))
        .collect::<Vec<_>>();
    (date, rows)
}

#[test]
fn recent_60_mean_is_compared_with_full_year_including_asof_day() {
    let (date, mut rows) = history();
    let expected = 200.0 / ((60.0 * 200.0 + 306.0 * 100.0) / 366.0);
    assert!((volume_ma60_to_ma1y_ratio(&rows, date).unwrap() - expected).abs() < 1e-10);
    rows.push((date + Duration::days(1), 1e9));
    rows.push((date - Duration::days(366), 1e9));
    rows.reverse();
    assert!((volume_ma60_to_ma1y_ratio(&rows, date).unwrap() - expected).abs() < 1e-10);
    for (_, volume) in &mut rows {
        *volume *= 100.0;
    }
    assert!((volume_ma60_to_ma1y_ratio(&rows, date).unwrap() - expected).abs() < 1e-10);
}

#[test]
fn ratio_uses_60_trading_bars_and_excludes_zero_volume_sessions() {
    let date = NaiveDate::from_ymd_opt(2026, 11, 12).unwrap();
    let mut rows = (0..=365)
        .map(|i| (date - Duration::days(i), 100.0))
        .collect::<Vec<_>>();
    // 每隔一天无成交，前段仍有足够有效交易日；60交易日远大于60自然日。
    for i in (1..120).step_by(2) {
        rows[i].1 = 0.0;
    }
    for i in (0..120).step_by(2) {
        rows[i].1 = 200.0;
    }
    assert!(
        (volume_ma60_to_ma1y_ratio(&rows, date).unwrap() - 200.0 / (36600.0 / 306.0)).abs() < 1e-10
    );
    for (_, volume) in &mut rows {
        if *volume > 0.0 {
            *volume = 100.0;
        }
    }
    assert_eq!(volume_ma60_to_ma1y_ratio(&rows, date), Some(1.0));
}

#[test]
fn annual_volume_rejects_missing_current_short_history_and_duplicates() {
    let (date, rows) = history();
    for value in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        let mut copy = rows.clone();
        copy[0].1 = value;
        assert_eq!(volume_ma60_to_ma1y_ratio(&copy, date), None);
    }
    assert_eq!(volume_ma60_to_ma1y_ratio(&rows[1..], date), None);
    let recent = rows
        .iter()
        .copied()
        .filter(|(day, _)| *day >= date - Duration::days(250))
        .collect::<Vec<_>>();
    assert_eq!(volume_ma60_to_ma1y_ratio(&recent, date), None);
    let mut sparse = rows.clone();
    for item in sparse.iter_mut().skip(1).take(170) {
        item.1 = 0.0;
    }
    assert_eq!(volume_ma60_to_ma1y_ratio(&sparse, date), None);
    let mut duplicate = rows.clone();
    duplicate.push(rows[1]);
    assert_eq!(volume_ma60_to_ma1y_ratio(&duplicate, date), None);
    let leap = NaiveDate::from_ymd_opt(2024, 2, 29).unwrap();
    let leap_rows = (0..=366)
        .map(|i| (leap - Duration::days(i), 100.0))
        .collect::<Vec<_>>();
    assert_eq!(volume_ma60_to_ma1y_ratio(&leap_rows, leap), Some(1.0));
}
