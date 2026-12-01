use chrono::{Duration, NaiveDate};
use stock_select::factors::candlestick::bullish_reclaim_bearish_count_10w;

fn daily_history(weeks: &[(f64, f64)]) -> Vec<(NaiveDate, f64, f64)> {
    let start = NaiveDate::from_ymd_opt(2026, 8, 3).unwrap();
    weeks
        .iter()
        .enumerate()
        .flat_map(|(i, &(open, close))| {
            let monday = start + Duration::weeks(i as i64);
            // 周中价格不能替换周首开盘或周末收盘。
            [
                (monday, open, 100.0),
                (monday + Duration::days(4), 0.1, close),
            ]
        })
        .collect()
}

fn count(weeks: &[(f64, f64)]) -> Option<f64> {
    let mut padded = vec![(10.0, 10.0); 10usize.saturating_sub(weeks.len())];
    padded.extend_from_slice(weeks);
    bullish_reclaim_bearish_count_10w(&daily_history(&padded))
}

#[test]
fn weekly_groups_use_first_open_and_last_close_then_cover_whole_bodies() {
    assert_eq!(
        count(&[(12., 11.), (11., 10.), (10., 9.), (9., 10.), (10., 12.)]),
        Some(3.)
    );
    // 上沿超过开盘，下沿未覆盖阴线收盘，仍然不算。
    assert_eq!(
        count(&[(30.87, 28.36), (28.82, 29.48), (29.12, 30.91)]),
        Some(0.)
    );
    assert_eq!(count(&[(12., 10.), (10., 12.)]), Some(1.));
}

#[test]
fn weekly_groups_restart_and_doji_breaks_the_structure() {
    assert_eq!(
        count(&[(12., 11.), (10., 9.), (9., 10.), (11., 10.), (10., 13.)]),
        Some(2.)
    );
    assert_eq!(count(&[(12., 10.), (10., 10.), (9., 13.)]), Some(0.));
    assert_eq!(count(&[(9., 11.), (10., 12.)]), Some(0.));
}

#[test]
fn weekly_window_has_ten_bars_and_does_not_borrow_older_bears() {
    let mut weeks = vec![(10., 10.); 11];
    weeks[0] = (12., 10.);
    weeks[1] = (9., 13.);
    assert_eq!(count(&weeks), Some(0.));
    weeks[1] = (12., 10.);
    weeks[2] = (9., 13.);
    assert_eq!(count(&weeks), Some(1.));
    weeks[0] = (f64::NAN, f64::NAN);
    assert_eq!(count(&weeks), Some(1.));
}

#[test]
fn iso_week_stays_together_across_new_year_and_includes_current_partial_week() {
    let start = NaiveDate::from_ymd_opt(2020, 10, 26).unwrap();
    let mut rows = (0..9)
        .map(|i| (start + Duration::weeks(i), 10., 10.))
        .collect::<Vec<_>>();
    rows.push((NaiveDate::from_ymd_opt(2020, 12, 28).unwrap(), 12., 11.));
    rows.push((NaiveDate::from_ymd_opt(2021, 1, 1).unwrap(), 9., 13.));
    // 12-28和01-01属于同一根周K，不能拆成阴→阳。
    assert_eq!(bullish_reclaim_bearish_count_10w(&rows), Some(0.));
    let mut rows = daily_history(&[(10., 10.); 9]);
    let last = rows.len() - 1;
    rows[last].2 = 9.; // 第9周实体[9,10]
    let monday = NaiveDate::from_ymd_opt(2026, 10, 5).unwrap();
    rows.push((monday, 8., 9.));
    rows.push((monday + Duration::days(2), 9., 10.));
    // 第10周仅到周三，按当时已知收盘形成周K，完整覆盖前周。
    assert_eq!(bullish_reclaim_bearish_count_10w(&rows), Some(1.));
}

#[test]
fn weekly_history_rejects_short_or_ambiguous_dates_and_invalid_window_edges() {
    assert_eq!(bullish_reclaim_bearish_count_10w(&[]), None);
    assert_eq!(
        bullish_reclaim_bearish_count_10w(&daily_history(&[(10., 10.); 9])),
        None
    );
    let rows = daily_history(&[(10., 10.); 10]);
    for invalid in [0., -1., f64::NAN, f64::INFINITY] {
        let mut copy = rows.clone();
        copy[18].1 = invalid;
        assert_eq!(bullish_reclaim_bearish_count_10w(&copy), None);
        let mut copy = rows.clone();
        copy[19].2 = invalid;
        assert_eq!(bullish_reclaim_bearish_count_10w(&copy), None);
    }
    let mut duplicate = rows.clone();
    duplicate.insert(1, rows[0]);
    assert_eq!(bullish_reclaim_bearish_count_10w(&duplicate), None);
    let mut reversed = rows;
    reversed.reverse();
    assert_eq!(bullish_reclaim_bearish_count_10w(&reversed), None);
}
