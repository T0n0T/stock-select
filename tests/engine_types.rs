use chrono::NaiveDate;
use serde_json::json;
use stock_select::engine::types::{
    DisplayRow, FactorRow, FactorValue, RankedCandidate, SelectionCandidate,
};
use stock_select::model::Method;

#[test]
fn selection_candidate_round_trips_as_json() {
    let candidate = SelectionCandidate {
        code: "000001.SZ".to_string(),
        name: Some("平安银行".to_string()),
        method: Method::B2,
        pick_date: NaiveDate::from_ymd_opt(2026, 5, 25).unwrap(),
        close: Some(10.5),
        turnover_n: Some(1200.0),
        signal: Some("B2".to_string()),
        raw_payload: json!({"source": "fixture"}),
    };

    let encoded = serde_json::to_value(&candidate).unwrap();
    assert_eq!(encoded["code"], "000001.SZ");
    let decoded: SelectionCandidate = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded.method, Method::B2);
}

#[test]
fn factor_row_preserves_number_category_bool_and_missing() {
    let mut row = FactorRow::new("000001.SZ", Method::B2);
    row.factors
        .insert("close_to_zxdkx_pct".to_string(), FactorValue::Number(1.2));
    row.factors
        .insert("env".to_string(), FactorValue::Category("weak".to_string()));
    row.factors
        .insert("event_flag".to_string(), FactorValue::Bool(true));
    row.factors
        .insert("turnover_rate".to_string(), FactorValue::Missing);

    let encoded = serde_json::to_value(&row).unwrap();
    assert_eq!(encoded["factors"]["close_to_zxdkx_pct"], 1.2);
    assert_eq!(encoded["factors"]["env"], "weak");
    assert_eq!(encoded["factors"]["event_flag"], true);
    assert!(encoded["factors"]["turnover_rate"].is_null());
}

#[test]
fn ranked_candidate_maps_to_clean_display_row_without_llm_fields() {
    let ranked = RankedCandidate {
        code: "000001.SZ".to_string(),
        model_score: 0.75,
        raw_model_score: Some(0.42),
        entry_assessment: None,
        model_rank: 1,
        feature_vector_path: Some("feature_vectors.json".to_string()),
    };
    let display = DisplayRow::from_ranked(&ranked, Some("平安银行"));
    assert_eq!(display.model_rank, Some(1));
    assert_eq!(display.name.as_deref(), Some("平安银行"));
    let encoded = serde_json::to_value(&display).unwrap();
    assert!(encoded.get("llm_action").is_none());
    assert!(encoded.get("llm_risk_flags").is_none());
    assert!(encoded.get("llm_comment").is_none());

    // Legacy v1 JSON rows containing llm_* fields must still deserialize cleanly.
    let legacy: DisplayRow = serde_json::from_value(json!({
        "code": "000001.SZ",
        "name": "平安银行",
        "model_rank": 1,
        "model_score": 0.75,
        "llm_action": "CAUTION",
        "llm_risk_flags": ["量能不足"],
        "llm_comment": "等待确认"
    }))
    .unwrap();
    assert_eq!(legacy.code, "000001.SZ");
    assert_eq!(legacy.model_rank, Some(1));
}
#[test]
fn display_preserves_raw_score_and_entry_assessment_from_ranked_artifact() {
    let ranked: stock_select::engine::types::RankedCandidate =
        serde_json::from_value(serde_json::json!({
            "code": "000001.SZ", "model_score": 1.0, "model_rank": 1,
            "raw_model_score": -0.3, "feature_vector_path": null,
            "entry_assessment": {"action": "discard", "reason": "低于丢弃门槛"}
        }))
        .unwrap();
    let row = stock_select::engine::types::DisplayRow::from_ranked(&ranked, None);
    let value = serde_json::to_value(row).unwrap();
    assert_eq!(value["raw_model_score"], serde_json::json!(-0.3));
    assert_eq!(value["entry_assessment"]["action"], "discard");
}

#[test]
fn display_row_deserializes_without_llm_fields_and_round_trips_today_bar() {
    use stock_select::engine::types::IntradayTodayBar;
    use stock_select::intraday::{RawRtKRow, normalize_rt_k_rows};
    use stock_select::model::INTRADAY_TODAY_BAR_PRICE_BASIS;

    let minimal: DisplayRow = serde_json::from_value(json!({
        "code": "600335.SH",
        "name": "国机汽车",
        "industry": "汽车服务",
        "model_rank": 1,
        "model_score": 1.0
    }))
    .unwrap();
    assert!(minimal.today_bar.is_none());
    let encoded_minimal = serde_json::to_value(&minimal).unwrap();
    assert!(encoded_minimal.get("today_bar").is_none());
    assert!(encoded_minimal.get("llm_action").is_none());
    assert!(encoded_minimal.get("llm_risk_flags").is_none());
    assert!(encoded_minimal.get("llm_comment").is_none());

    let trade_date = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
    let snapshots = normalize_rt_k_rows(
        vec![RawRtKRow::from_value(json!({
            "ts_code": "600335.SH",
            "name": "国机汽车",
            "open": 10.12,
            "high": 10.68,
            "low": 10.05,
            "close": 10.55,
            "vol": 12845000.0,
            "amount": 134562800.0,
            "trade_time": "14:25:00"
        }))],
        trade_date,
        "15:00:00",
    )
    .unwrap();
    let bar = IntradayTodayBar::from_snapshot_row(&snapshots[0], Some(12.3456));
    assert_eq!(bar.trade_date, trade_date);
    assert_eq!(bar.quote_time, "2026-12-04T14:25:00+08:00");
    assert_eq!(bar.price_basis, INTRADAY_TODAY_BAR_PRICE_BASIS);
    assert_eq!(bar.ref_adj_factor, Some(12.3456));
    assert!((bar.vol - 128450.0).abs() < 1e-9);
    assert!((bar.amount - 134562.8).abs() < 1e-9);

    let ranked = RankedCandidate {
        code: "600335.SH".to_string(),
        model_score: 1.0,
        raw_model_score: Some(0.59),
        entry_assessment: None,
        model_rank: 1,
        feature_vector_path: None,
    };
    let with_bar =
        DisplayRow::from_ranked(&ranked, Some("国机汽车")).with_today_bar(Some(bar.clone()));
    let encoded = serde_json::to_value(&with_bar).unwrap();
    assert_eq!(
        encoded["today_bar"]["quote_time"],
        "2026-12-04T14:25:00+08:00"
    );
    assert_eq!(
        encoded["today_bar"]["price_basis"],
        "raw_live_asof_pick_date"
    );
    let decoded: DisplayRow = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded.today_bar, Some(bar));
}
