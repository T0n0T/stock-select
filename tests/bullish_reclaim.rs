use stock_select::factors::candlestick::bullish_reclaim_bearish_count_20d;

fn count(bars: &[(f64, f64)]) -> Option<f64> {
    let padding = 20usize.saturating_sub(bars.len());
    let mut open = vec![10.0; padding];
    let mut close = open.clone();
    open.extend(bars.iter().map(|&(o, _)| o));
    close.extend(bars.iter().map(|&(_, c)| c));
    bullish_reclaim_bearish_count_20d(&open, &close)
}

#[test]
fn one_bull_can_cover_multiple_bear_bodies_including_equal_edges() {
    // 阴线开盘12、11、10；阳线实体[9,12]，一次覆盖3根，包含等于。
    assert_eq!(
        count(&[(12., 11.), (11., 10.), (10., 9.), (9., 12.)]),
        Some(3.)
    );
    // 收盘未到阴线开盘，或实体下沿未覆盖阴线收盘，都不算。
    assert_eq!(count(&[(12., 10.), (9., 11.9)]), Some(0.));
    assert_eq!(count(&[(12., 10.), (11., 13.)]), Some(0.));
    assert_eq!(count(&[(12., 10.), (10., 12.)]), Some(1.));
}

#[test]
fn consecutive_bulls_accumulate_each_bear_once_then_restart_on_new_turn() {
    assert_eq!(
        count(&[
            (12., 11.),
            (11., 10.),
            (10., 9.),
            (9., 10.),
            (10., 11.),
            (11., 12.),
            (12., 13.)
        ]),
        Some(3.)
    );
    // 第一次仅收回开盘10，开盘12未收回；下一转折不能继续追回旧段的12。
    assert_eq!(
        count(&[(12., 11.), (10., 9.), (9., 10.), (11., 10.), (10., 13.)]),
        Some(2.)
    );
    // 多根阴线即使开盘同价也按根数计数。
    assert_eq!(
        count(&[(12., 10.), (12., 11.), (9., 12.), (11., 13.)]),
        Some(2.)
    );
}

#[test]
fn bull_group_uses_whole_body_envelope_and_counts_each_bear_once() {
    // 后一根阳线补足实体下沿，整组才覆盖；开盘和收盘都不使用影线。
    assert_eq!(count(&[(12., 10.), (11., 13.), (9., 11.)]), Some(1.));
    // 只反包实体被完整覆盖的阴线，同组内其余阴线不计。
    assert_eq!(count(&[(12., 8.), (11., 10.), (9., 12.)]), Some(1.));
    // 金丹科技11-16与11-17～18：上沿已收回，下沿未覆盖，计0。
    assert_eq!(
        count(&[(30.87, 28.36), (28.82, 29.48), (29.12, 30.91)]),
        Some(0.)
    );
}

#[test]
fn jindan_twenty_bars_ending_20261123_match_four_groups_and_seven_bears() {
    let bars = [
        (21.92, 22.18), // 10-27
        (22.18, 23.54), // 10-28：窗口起始连阳无连阴目标
        (23.27, 21.38), // 10-29
        (21.18, 24.34), // 10-30：1
        (24.67, 24.20), // 11-02
        (23.72, 22.90), // 11-03
        (22.64, 25.20), // 11-04
        (24.36, 27.26), // 11-05：本组2
        (26.41, 26.40), // 11-06
        (26.71, 25.11), // 11-09
        (25.35, 24.87), // 11-10
        (24.51, 25.06), // 11-11
        (24.66, 28.47), // 11-12
        (28.49, 28.62), // 11-13：本组3
        (30.87, 28.36), // 11-16
        (28.82, 29.48), // 11-17
        (29.12, 30.91), // 11-18：本组0，下沿未覆盖
        (29.00, 27.00), // 11-19
        (26.01, 26.20), // 11-20
        (27.07, 31.44), // 11-23：本组1，尾端未终结连阳也参与
    ];
    assert_eq!(count(&bars), Some(7.));
    // 增加窗口外阴线，不能把10-27～28重新识别成一组计数。
    let mut with_history = vec![(23.0, 22.5)];
    with_history.extend(bars);
    assert_eq!(count(&with_history), Some(7.));
}

#[test]
fn doji_breaks_both_streaks_and_pure_bull_streak_has_no_target() {
    assert_eq!(count(&[(12., 10.), (10., 10.), (10., 13.)]), Some(0.));
    assert_eq!(count(&[(10., 11.), (11., 12.), (12., 13.)]), Some(0.));
    assert_eq!(count(&[(12., 11.), (11., 10.)]), Some(0.));
}

#[test]
fn trailing_window_only_parses_bear_bull_structures_within_twenty_bars() {
    let mut bars = vec![(10., 10.); 25];
    bars[4] = (12., 10.); // 窗口外阴线，不纳入当前20根K线结构。
    bars[5] = (9., 13.);
    assert_eq!(count(&bars), Some(0.));
    bars[5] = (12., 10.); // 窗口首根阴线，可被后续阳线反包。
    bars[6] = (9., 13.);
    assert_eq!(count(&bars), Some(1.));
}

#[test]
fn insufficient_or_invalid_window_bars_are_missing() {
    assert_eq!(
        bullish_reclaim_bearish_count_20d(&[10.; 19], &[10.; 19]),
        None
    );
    assert_eq!(
        bullish_reclaim_bearish_count_20d(&[10.; 20], &[10.; 21]),
        None
    );
    assert_eq!(
        bullish_reclaim_bearish_count_20d(&[10.; 20], &[10.; 20]),
        Some(0.)
    );
    for invalid in [0., -1., f64::NAN, f64::INFINITY] {
        let mut values = vec![10.; 20];
        values[10] = invalid;
        assert_eq!(bullish_reclaim_bearish_count_20d(&values, &[10.; 20]), None);
        assert_eq!(bullish_reclaim_bearish_count_20d(&[10.; 20], &values), None);
        let mut outside = vec![10.; 25];
        outside[4] = invalid;
        assert_eq!(
            bullish_reclaim_bearish_count_20d(&outside, &[10.; 25]),
            Some(0.)
        );
    }
}
