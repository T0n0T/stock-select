use stock_select::engine::entry::{
    load_score_entry_policy, EntryAction, ScoreEntryGate, ScoreEntryPolicy,
};

fn gate() -> ScoreEntryGate {
    serde_json::from_value(serde_json::json!({
        "open_min_score": 0.0, "discard_below_score": -0.2,
        "top_n": 2, "blocked_environments": ["weak"]
    }))
    .unwrap()
}

#[test]
fn raw_score_boundaries_environment_and_rank_produce_three_actions() {
    let gate = gate();
    assert_eq!(
        gate.decide(Some(-0.21), Some(1), Some("strong")).action,
        EntryAction::Discard
    );
    assert_eq!(
        gate.decide(Some(-0.2), Some(1), Some("strong")).action,
        EntryAction::Observe
    );
    assert_eq!(
        gate.decide(Some(0.0), Some(2), Some("strong")).action,
        EntryAction::Open
    );
    assert_eq!(
        gate.decide(Some(0.2), Some(3), Some("strong")).action,
        EntryAction::Observe
    );
    assert_eq!(
        gate.decide(Some(0.2), Some(1), Some("weak")).action,
        EntryAction::Observe
    );
    assert_eq!(
        gate.decide(Some(0.2), Some(1), None).action,
        EntryAction::Observe
    );
    assert_eq!(
        gate.decide(Some(f64::NAN), Some(1), Some("strong")).action,
        EntryAction::Observe
    );
}

#[test]
fn non_finite_raw_score_cannot_open_when_score_thresholds_are_disabled() {
    let gate: ScoreEntryGate = serde_json::from_value(serde_json::json!({
        "open_min_score": 0.0,
        "discard_below_score": -0.2,
        "top_n": 2,
        "score_threshold_enabled": false
    }))
    .unwrap();
    let assessment = gate.decide(Some(f64::INFINITY), Some(1), Some("strong"));
    assert_eq!(assessment.action, EntryAction::Observe);
    assert!(assessment.reason.contains("非有限"));
}

#[test]
fn invalid_thresholds_and_unknown_fields_are_rejected() {
    let mut value = serde_json::to_value(gate()).unwrap();
    value["open_min_score"] = serde_json::json!(-0.3);
    assert!(serde_json::from_value::<ScoreEntryGate>(value)
        .unwrap()
        .validate()
        .is_err());
    let mut value = serde_json::to_value(gate()).unwrap();
    value["typo"] = serde_json::json!(1);
    assert!(serde_json::from_value::<ScoreEntryGate>(value).is_err());
}

#[test]
fn policy_is_bound_to_model_date_and_eod_mode() {
    let policy: ScoreEntryPolicy = serde_json::from_value(serde_json::json!({
        "schema_version": 1, "method": "scm", "model_sha256": "a".repeat(64),
        "calibration_end_date": "2026-11-16", "status": "research", "gate": gate()
    }))
    .unwrap();
    let day = chrono::NaiveDate::from_ymd_opt(2026, 11, 20).unwrap();
    assert!(policy.applicability(&"a".repeat(64), day, false).is_none());
    assert!(policy
        .applicability(&"b".repeat(64), day, false)
        .unwrap()
        .contains("不匹配"));
    assert!(policy
        .applicability(&"a".repeat(64), day, true)
        .unwrap()
        .contains("盘后"));
    assert!(policy
        .applicability(&"a".repeat(64), day.with_day(1).unwrap(), false)
        .unwrap()
        .contains("校准"));
}

#[test]
fn metadata_policy_checks_actual_model_file_before_applying_thresholds() {
    let temp = tempfile::tempdir().unwrap();
    let model = temp.path().join("model.txt");
    let metadata = temp.path().join("model_metadata.json");
    std::fs::write(&model, b"abc").unwrap();
    std::fs::write(
        &metadata,
        serde_json::to_vec(&serde_json::json!({
            "score_entry_policy": {
                "schema_version": 1, "method": "scm",
                "model_sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
                "calibration_end_date": "2026-11-16", "status": "research", "gate": gate()
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let loaded = load_score_entry_policy(Some(&model), Some(&metadata))
        .unwrap()
        .unwrap();
    assert!(loaded.1);
    std::fs::write(&model, b"different model").unwrap();
    assert!(
        !load_score_entry_policy(Some(&model), Some(&metadata))
            .unwrap()
            .unwrap()
            .1
    );
}

#[test]
fn breadth_and_sentiment_cycle_gates_operate_independently_of_raw_score_for_debeta_models() {
    use chrono::NaiveDate;
    use stock_select::engine::entry::EntryContext;

    let gate: ScoreEntryGate = serde_json::from_value(serde_json::json!({
        "open_min_score": 0.0,
        "discard_below_score": -0.2,
        "top_n": 3,
        "blocked_environments": ["weak"],
        "min_candidates": 6,
        "blocked_sentiment_phases": ["ebb", "climax"],
        "score_threshold_enabled": false
    }))
    .unwrap();
    gate.validate().unwrap();

    let day = NaiveDate::from_ymd_opt(2026, 12, 3).unwrap();
    let ok_ctx = EntryContext {
        pick_date: day,
        candidate_count: 8,
        environment_state: Some("neutral"),
        sentiment_phase: Some("launch"),
        market_score: Some(62.0),
        intraday: false,
    };
    // De-Beta model raw_score can be negative and still Open when rank, env, breadth & sentiment pass.
    assert_eq!(
        gate.decide_with_context(Some(-0.5), Some(1), &ok_ctx)
            .action,
        EntryAction::Open
    );

    // Cold day breadth < min_candidates -> Observe
    let cold_ctx = EntryContext {
        candidate_count: 4,
        ..ok_ctx.clone()
    };
    let cold = gate.decide_with_context(Some(0.5), Some(1), &cold_ctx);
    assert_eq!(cold.action, EntryAction::Observe);
    assert!(cold.reason.contains("广度"));

    // Blocked sentiment phase -> Observe
    let ebb_ctx = EntryContext {
        sentiment_phase: Some("ebb"),
        ..ok_ctx.clone()
    };
    let ebb = gate.decide_with_context(Some(0.5), Some(1), &ebb_ctx);
    assert_eq!(ebb.action, EntryAction::Observe);
    assert!(ebb.reason.contains("情绪"));

    // Missing sentiment phase when blocked_sentiment_phases is configured -> Observe
    let missing_sent_ctx = EntryContext {
        sentiment_phase: None,
        ..ok_ctx.clone()
    };
    let missing_sent = gate.decide_with_context(Some(0.5), Some(1), &missing_sent_ctx);
    assert_eq!(missing_sent.action, EntryAction::Observe);
    assert!(missing_sent.reason.contains("情绪"));

    // Invalid sentiment phase in gate config is rejected
    let invalid: ScoreEntryGate = serde_json::from_value(serde_json::json!({
        "open_min_score": 0.0,
        "discard_below_score": -0.2,
        "top_n": 2,
        "blocked_sentiment_phases": ["unknown_phase"]
    }))
    .unwrap();
    assert!(invalid.validate().is_err());

    let invalid_case = ScoreEntryGate {
        blocked_sentiment_phases: vec!["Ebb".to_string()],
        ..gate
    };
    assert!(invalid_case.validate().is_err());

    let invalid_context = EntryContext {
        sentiment_phase: Some("Ebb"),
        ..ok_ctx
    };
    let invalid_context_assessment =
        invalid_case.decide_with_context(Some(0.5), Some(1), &invalid_context);
    assert_eq!(invalid_context_assessment.action, EntryAction::Observe);
}

#[test]
fn legacy_gate_serialization_omits_default_extension_fields() {
    let serialized = serde_json::to_value(gate()).unwrap();
    let obj = serialized.as_object().unwrap();
    assert!(!obj.contains_key("min_candidates"));
    assert!(!obj.contains_key("blocked_sentiment_phases"));
    assert!(!obj.contains_key("score_threshold_enabled"));
    assert!(!obj.contains_key("min_market_score"));
}

#[test]
fn min_market_score_gate_enforces_continuous_regime_threshold() {
    use chrono::NaiveDate;
    use stock_select::engine::entry::EntryContext;

    let gate: ScoreEntryGate = serde_json::from_value(serde_json::json!({
        "open_min_score": 0.0,
        "discard_below_score": -0.2,
        "top_n": 3,
        "min_market_score": 50.0,
        "score_threshold_enabled": false
    }))
    .unwrap();
    gate.validate().unwrap();

    let day = NaiveDate::from_ymd_opt(2026, 12, 3).unwrap();
    let low_ctx = EntryContext {
        pick_date: day,
        candidate_count: 10,
        environment_state: Some("neutral"),
        sentiment_phase: Some("diffuse"),
        market_score: Some(42.5),
        intraday: false,
    };
    let low = gate.decide_with_context(Some(0.1), Some(1), &low_ctx);
    assert_eq!(low.action, EntryAction::Observe);
    assert!(low.reason.contains("水位"));

    let ok_ctx = EntryContext {
        market_score: Some(55.0),
        ..low_ctx
    };
    assert_eq!(
        gate.decide_with_context(Some(0.1), Some(1), &ok_ctx).action,
        EntryAction::Open
    );
}

#[test]
fn load_score_entry_policy_for_method_rejects_mismatched_method_binding() {
    use sha2::{Digest, Sha256};
    use stock_select::engine::entry::load_score_entry_policy_for_method;
    use stock_select::model::Method;

    let temp = tempfile::tempdir().unwrap();
    let model_path = temp.path().join("model.txt");
    let metadata_path = temp.path().join("model_metadata.json");
    std::fs::write(&model_path, b"dummy-model").unwrap();
    let sha = format!("{:x}", Sha256::digest(b"dummy-model"));
    std::fs::write(
        &metadata_path,
        serde_json::json!({
            "score_entry_policy": {
                "schema_version": 1,
                "status": "research",
                "method": "scm",
                "model_sha256": sha,
                "calibration_end_date": "2026-11-20",
                "gate": {
                    "open_min_score": 0.5,
                    "discard_below_score": -0.5,
                    "top_n": 3
                }
            }
        })
        .to_string(),
    )
    .unwrap();

    let (_, matched_scm) = load_score_entry_policy_for_method(
        Some(&model_path),
        Some(&metadata_path),
        Method::Scm,
    )
    .unwrap()
    .unwrap();
    assert!(matched_scm);

    let (_, matched_pbm) = load_score_entry_policy_for_method(
        Some(&model_path),
        Some(&metadata_path),
        Method::Pbm,
    )
    .unwrap()
    .unwrap();
    assert!(!matched_pbm);
}

use chrono::Datelike;
