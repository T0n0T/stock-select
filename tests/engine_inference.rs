use std::collections::BTreeMap;
use stock_select::engine::inference::{
    build_feature_vector, default_model_dir, resolve_method_model_artifacts,
    resolve_method_model_artifacts_for_mode, resolve_method_model_artifacts_for_route,
    resolve_method_model_artifacts_with_overrides, LightGbmRuntimeModel, ModelFeatureMetadata,
};
use stock_select::engine::types::{FactorRow, FactorValue};
use stock_select::model::Method;

#[test]
fn lightgbm_default_model_dirs_match_runtime_contract() {
    assert_eq!(default_model_dir(Method::B2).unwrap(), "models/b2");
    assert_eq!(default_model_dir(Method::Scm).unwrap(), "models/scm");
    assert_eq!(default_model_dir(Method::Pbm).unwrap(), "models/pbm");
}

#[test]
fn scm_and_pbm_model_resolution_uses_distinct_default_artifacts() {
    let temp = tempfile::tempdir().unwrap();
    for method in [Method::Scm, Method::Pbm] {
        let model_dir = temp.path().join(default_model_dir(method).unwrap());
        std::fs::create_dir_all(&model_dir).unwrap();
        std::fs::write(model_dir.join("model.txt"), "tree\n").unwrap();
        std::fs::write(model_dir.join("model_metadata.json"), "{}\n").unwrap();

        let resolved = resolve_method_model_artifacts(method, temp.path()).unwrap();
        assert_eq!(resolved.model_dir, Some(model_dir.clone()));
        assert_eq!(resolved.model_path, Some(model_dir.join("model.txt")));
        assert_eq!(
            resolved.metadata_path,
            Some(model_dir.join("model_metadata.json"))
        );
    }
}

#[test]
fn b2_model_resolution_accepts_complete_default_artifacts() {
    let temp = tempfile::tempdir().unwrap();
    let model_dir = temp.path().join(default_model_dir(Method::B2).unwrap());
    std::fs::create_dir_all(&model_dir).unwrap();
    std::fs::write(model_dir.join("model.txt"), "tree\n").unwrap();
    std::fs::write(model_dir.join("model_metadata.json"), "{}\n").unwrap();

    let resolved = resolve_method_model_artifacts(Method::B2, temp.path()).unwrap();
    assert_eq!(resolved.model_path, Some(model_dir.join("model.txt")));
    assert_eq!(
        resolved.metadata_path,
        Some(model_dir.join("model_metadata.json"))
    );
}

#[test]
fn b2_eod_model_resolution_uses_default_b2_artifacts() {
    let temp = tempfile::tempdir().unwrap();
    let model_dir = temp.path().join(default_model_dir(Method::B2).unwrap());
    std::fs::create_dir_all(&model_dir).unwrap();
    std::fs::write(model_dir.join("model.txt"), "tree\n").unwrap();
    std::fs::write(model_dir.join("model_metadata.json"), "{}\n").unwrap();
    std::fs::write(
        model_dir.join("model_state.json"),
        serde_json::json!({
            "eod": {"status": "ready", "model_dir": "models/b2"},
            "intraday": {"status": "blocked", "reason": "intraday feature coverage is incomplete"}
        })
        .to_string(),
    )
    .unwrap();

    let resolved = resolve_method_model_artifacts_for_mode(Method::B2, temp.path(), false).unwrap();

    assert_eq!(resolved.model_path, Some(model_dir.join("model.txt")));
    assert_eq!(
        resolved.metadata_path,
        Some(model_dir.join("model_metadata.json"))
    );
}

#[test]
fn b2_intraday_model_resolution_rejects_blocked_state() {
    let temp = tempfile::tempdir().unwrap();
    let model_dir = temp.path().join(default_model_dir(Method::B2).unwrap());
    std::fs::create_dir_all(&model_dir).unwrap();
    std::fs::write(model_dir.join("model.txt"), "tree\n").unwrap();
    std::fs::write(model_dir.join("model_metadata.json"), "{}\n").unwrap();
    std::fs::write(
        model_dir.join("model_state.json"),
        serde_json::json!({
            "eod": {"status": "ready", "model_dir": "models/b2"},
            "intraday": {"status": "blocked", "reason": "intraday model is not published yet"}
        })
        .to_string(),
    )
    .unwrap();

    let err = resolve_method_model_artifacts_for_mode(Method::B2, temp.path(), true).unwrap_err();

    assert!(err
        .to_string()
        .contains("intraday model is not published yet"));
}

#[test]
fn b2_intraday_model_resolution_requires_state_before_using_model() {
    let temp = tempfile::tempdir().unwrap();
    let model_dir = temp.path().join(default_model_dir(Method::B2).unwrap());
    std::fs::create_dir_all(&model_dir).unwrap();
    std::fs::write(model_dir.join("model.txt"), "tree\n").unwrap();
    std::fs::write(model_dir.join("model_metadata.json"), "{}\n").unwrap();

    let err = resolve_method_model_artifacts_for_mode(Method::B2, temp.path(), true).unwrap_err();

    assert!(err.to_string().contains("intraday model state is missing"));
}

#[test]
fn b2_intraday_model_resolution_uses_intraday_dir_when_ready() {
    let temp = tempfile::tempdir().unwrap();
    let model_dir = temp.path().join(default_model_dir(Method::B2).unwrap());
    let intraday_dir = temp.path().join("models/b2_intraday");
    std::fs::create_dir_all(&model_dir).unwrap();
    std::fs::create_dir_all(&intraday_dir).unwrap();
    std::fs::write(model_dir.join("model.txt"), "tree\n").unwrap();
    std::fs::write(model_dir.join("model_metadata.json"), "{}\n").unwrap();
    std::fs::write(intraday_dir.join("model.txt"), "tree\n").unwrap();
    std::fs::write(intraday_dir.join("model_metadata.json"), "{}\n").unwrap();
    std::fs::write(
        model_dir.join("model_state.json"),
        serde_json::json!({
            "eod": {"status": "ready", "model_dir": "models/b2"},
            "intraday": {"status": "ready", "model_dir": "models/b2_intraday"}
        })
        .to_string(),
    )
    .unwrap();

    let resolved = resolve_method_model_artifacts_for_mode(Method::B2, temp.path(), true).unwrap();

    assert_eq!(resolved.model_path, Some(intraday_dir.join("model.txt")));
    assert_eq!(
        resolved.metadata_path,
        Some(intraday_dir.join("model_metadata.json"))
    );
}

#[test]
fn pbm_intraday_model_resolution_uses_intraday_dir_when_ready() {
    let temp = tempfile::tempdir().unwrap();
    let model_dir = temp.path().join(default_model_dir(Method::Pbm).unwrap());
    let intraday_dir = temp.path().join("models/pbm_intraday");
    std::fs::create_dir_all(&model_dir).unwrap();
    std::fs::create_dir_all(&intraday_dir).unwrap();
    std::fs::write(intraday_dir.join("model.txt"), "tree\n").unwrap();
    std::fs::write(intraday_dir.join("model_metadata.json"), "{}\n").unwrap();
    std::fs::write(
        model_dir.join("model_state.json"),
        serde_json::json!({
            "eod": {"status": "blocked", "reason": "eod model is not published yet"},
            "intraday": {"status": "ready", "model_dir": "models/pbm_intraday"}
        })
        .to_string(),
    )
    .unwrap();

    let resolved = resolve_method_model_artifacts_for_mode(Method::Pbm, temp.path(), true).unwrap();

    assert_eq!(resolved.model_path, Some(intraday_dir.join("model.txt")));
    assert_eq!(
        resolved.metadata_path,
        Some(intraday_dir.join("model_metadata.json"))
    );
}

#[test]
fn b2_model_resolution_accepts_cli_artifact_overrides() {
    let temp = tempfile::tempdir().unwrap();
    let model_path = temp.path().join("custom-model.txt");
    let metadata_path = temp.path().join("custom-metadata.json");
    std::fs::write(&model_path, "tree\n").unwrap();
    std::fs::write(&metadata_path, "{}\n").unwrap();

    let resolved = resolve_method_model_artifacts_with_overrides(
        Method::B2,
        temp.path(),
        Some(model_path.as_path()),
        Some(metadata_path.as_path()),
    )
    .unwrap();

    assert_eq!(resolved.model_path, Some(model_path));
    assert_eq!(resolved.metadata_path, Some(metadata_path));
}

#[test]
fn b2_model_resolution_does_not_use_legacy_default_artifacts() {
    let temp = tempfile::tempdir().unwrap();
    let model_dir = temp
        .path()
        .join("models/b2_rank_layer/lgbm_manifest_top_numeric");
    std::fs::create_dir_all(&model_dir).unwrap();
    std::fs::write(model_dir.join("model.txt"), "tree\n").unwrap();
    std::fs::write(model_dir.join("model_metadata.json"), "{}\n").unwrap();

    let err = resolve_method_model_artifacts(Method::B2, temp.path()).unwrap_err();
    assert!(err
        .to_string()
        .contains("missing default b2 model artifacts"));
}

#[test]
fn b2_model_resolution_rejects_half_deployed_model() {
    let temp = tempfile::tempdir().unwrap();
    let model_dir = temp.path().join(default_model_dir(Method::B2).unwrap());
    std::fs::create_dir_all(&model_dir).unwrap();
    std::fs::write(model_dir.join("model.txt"), "tree\n").unwrap();

    let err = resolve_method_model_artifacts(Method::B2, temp.path()).unwrap_err();
    assert!(err
        .to_string()
        .contains("incomplete default b2 model artifacts"));
}

#[test]
fn scm_model_resolution_accepts_complete_default_artifacts() {
    let temp = tempfile::tempdir().unwrap();
    let model_dir = temp.path().join(default_model_dir(Method::Scm).unwrap());
    std::fs::create_dir_all(&model_dir).unwrap();
    std::fs::write(model_dir.join("model.txt"), "tree\n").unwrap();
    std::fs::write(model_dir.join("model_metadata.json"), "{}\n").unwrap();

    let resolved = resolve_method_model_artifacts(Method::Scm, temp.path()).unwrap();
    assert_eq!(resolved.model_path, Some(model_dir.join("model.txt")));
    assert_eq!(
        resolved.metadata_path,
        Some(model_dir.join("model_metadata.json"))
    );
}

#[test]
fn scm_model_resolution_uses_routed_artifact_for_env_condition() {
    let temp = tempfile::tempdir().unwrap();
    let model_dir = temp.path().join(default_model_dir(Method::Scm).unwrap());
    let strong_dir = model_dir.join("models/strong_sw4");
    let fallback_dir = model_dir.join("models/neutral_rf");
    std::fs::create_dir_all(&strong_dir).unwrap();
    std::fs::create_dir_all(&fallback_dir).unwrap();
    std::fs::write(
        model_dir.join("model_routing.json"),
        serde_json::json!({
            "version": 1,
            "default_model": "neutral_rf",
            "models": {
                "strong_sw4": "models/strong_sw4",
                "neutral_rf": "models/neutral_rf"
            },
            "routes": [
                {"when": {"env": "strong"}, "model": "strong_sw4"}
            ]
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(strong_dir.join("model.txt"), "strong\n").unwrap();
    std::fs::write(strong_dir.join("model_metadata.json"), "{}\n").unwrap();
    std::fs::write(fallback_dir.join("model.txt"), "fallback\n").unwrap();
    std::fs::write(fallback_dir.join("model_metadata.json"), "{}\n").unwrap();

    let routed = resolve_method_model_artifacts_for_route(
        Method::Scm,
        temp.path(),
        false,
        [("env", Some("strong"))],
    )
    .unwrap();
    let fallback = resolve_method_model_artifacts_for_route(
        Method::Scm,
        temp.path(),
        false,
        [("env", Some("weak"))],
    )
    .unwrap();

    assert_eq!(routed.model_path, Some(strong_dir.join("model.txt")));
    assert_eq!(
        routed.metadata_path,
        Some(strong_dir.join("model_metadata.json"))
    );
    assert_eq!(fallback.model_path, Some(fallback_dir.join("model.txt")));
    assert_eq!(
        fallback.metadata_path,
        Some(fallback_dir.join("model_metadata.json"))
    );
}

#[test]
fn scm_model_resolution_accepts_routed_model_manifest_without_top_level_model() {
    let temp = tempfile::tempdir().unwrap();
    let model_dir = temp.path().join(default_model_dir(Method::Scm).unwrap());
    let strong_dir = model_dir.join("models/strong_sw4");
    std::fs::create_dir_all(&strong_dir).unwrap();
    std::fs::write(strong_dir.join("model.txt"), "tree\n").unwrap();
    std::fs::write(strong_dir.join("model_metadata.json"), "{}\n").unwrap();
    std::fs::write(
        model_dir.join("model_routing.json"),
        serde_json::json!({
            "version": 1,
            "default_model": "strong_sw4",
            "models": {"strong_sw4": "models/strong_sw4"},
            "routes": [{"when": {"env": "strong"}, "model": "strong_sw4"}]
        })
        .to_string(),
    )
    .unwrap();

    let resolved = resolve_method_model_artifacts(Method::Scm, temp.path()).unwrap();

    assert_eq!(resolved.model_dir, Some(model_dir.clone()));
    assert_eq!(
        resolved.routing_path,
        Some(model_dir.join("model_routing.json"))
    );
    assert_eq!(resolved.model_path, None);
    assert_eq!(resolved.metadata_path, None);
}

#[test]
fn pbm_model_resolution_accepts_complete_default_artifacts() {
    let temp = tempfile::tempdir().unwrap();
    let model_dir = temp.path().join(default_model_dir(Method::Pbm).unwrap());
    std::fs::create_dir_all(&model_dir).unwrap();
    std::fs::write(model_dir.join("model.txt"), "tree\n").unwrap();
    std::fs::write(model_dir.join("model_metadata.json"), "{}\n").unwrap();

    let resolved = resolve_method_model_artifacts(Method::Pbm, temp.path()).unwrap();
    assert_eq!(resolved.model_path, Some(model_dir.join("model.txt")));
    assert_eq!(
        resolved.metadata_path,
        Some(model_dir.join("model_metadata.json"))
    );
}

#[test]
fn feature_vector_follows_metadata_order_and_defaults_missing_numeric_to_zero() {
    let metadata = ModelFeatureMetadata {
        numeric_columns: vec!["close_to_zxdkx_pct".to_string(), "missing_pct".to_string()],
        categorical_columns: vec!["env".to_string()],
        categorical_levels: BTreeMap::from([(
            "env".to_string(),
            vec!["weak".to_string(), "strong".to_string()],
        )]),
        categorical_encoding: "one_hot".to_string(),
        categorical_code_maps: BTreeMap::new(),
        feature_names: vec![
            "close_to_zxdkx_pct".to_string(),
            "missing_pct".to_string(),
            "env=weak".to_string(),
            "env=strong".to_string(),
        ],
        ..Default::default()
    };
    let mut row = FactorRow::new("000001.SZ", Method::B2);
    row.factors
        .insert("close_to_zxdkx_pct".to_string(), FactorValue::Number(1.5));
    row.factors
        .insert("env".to_string(), FactorValue::Category("weak".to_string()));

    let vector = build_feature_vector(&row, &metadata).unwrap();
    assert_eq!(vector.feature_names, metadata.feature_names);
    assert_eq!(vector.values, vec![1.5, 0.0, 1.0, 0.0]);
    assert_eq!(vector.missing_numeric_features, vec!["missing_pct"]);
}

#[test]
fn feature_vector_native_categorical_uses_code_maps_and_missing_code() {
    let metadata = ModelFeatureMetadata {
        numeric_columns: vec!["close_to_zxdkx_pct".to_string()],
        categorical_columns: vec!["env".to_string(), "signal_type".to_string()],
        categorical_levels: BTreeMap::from([
            (
                "env".to_string(),
                vec![
                    "weak".to_string(),
                    "neutral".to_string(),
                    "strong".to_string(),
                ],
            ),
            (
                "signal_type".to_string(),
                vec!["rebound".to_string(), "trend_start".to_string()],
            ),
        ]),
        categorical_encoding: "native".to_string(),
        categorical_code_maps: BTreeMap::from([
            (
                "env".to_string(),
                BTreeMap::from([
                    ("weak".to_string(), 0),
                    ("neutral".to_string(), 1),
                    ("strong".to_string(), 2),
                ]),
            ),
            (
                "signal_type".to_string(),
                BTreeMap::from([("rebound".to_string(), 0), ("trend_start".to_string(), 1)]),
            ),
        ]),
        feature_names: vec![
            "close_to_zxdkx_pct".to_string(),
            "env".to_string(),
            "signal_type".to_string(),
        ],
        ..Default::default()
    };
    let mut row = FactorRow::new("000001.SZ", Method::B2);
    row.factors
        .insert("close_to_zxdkx_pct".to_string(), FactorValue::Number(1.5));
    row.factors.insert(
        "env".to_string(),
        FactorValue::Category("neutral".to_string()),
    );

    let vector = build_feature_vector(&row, &metadata).unwrap();

    assert_eq!(vector.feature_names, metadata.feature_names);
    assert_eq!(vector.values, vec![1.5, 1.0, -1.0]);
    assert!(vector.missing_numeric_features.is_empty());
}

#[test]
fn feature_vector_treats_non_finite_numeric_values_as_missing() {
    let metadata = ModelFeatureMetadata {
        numeric_columns: vec!["x".to_string()],
        feature_names: vec!["x".to_string()],
        ..Default::default()
    };
    let mut row = FactorRow::new("000001.SZ", Method::B2);
    row.factors
        .insert("x".to_string(), FactorValue::Number(f64::NAN));

    let vector = build_feature_vector(&row, &metadata).unwrap();
    assert_eq!(vector.values, vec![0.0]);
    assert_eq!(vector.missing_numeric_features, vec!["x"]);
}

#[test]
fn lightgbm_runtime_loads_exported_b2_rank_model() {
    let model_path = std::path::Path::new("tests/fixtures/b2_model/model.txt");
    let model = LightGbmRuntimeModel::from_file(model_path.to_str().unwrap()).unwrap();
    let score = model
        .predict(&vec![0.0; model.num_features() as usize])
        .unwrap();
    assert!(score.is_finite());
}

#[test]
fn lightgbm_runtime_matches_python_native_categorical_predictions() {
    let fixture_dir = std::path::Path::new("tests/fixtures/native_categorical_model");
    let model =
        LightGbmRuntimeModel::from_file(fixture_dir.join("model.txt").to_str().unwrap()).unwrap();
    let metadata: ModelFeatureMetadata =
        serde_json::from_slice(&std::fs::read(fixture_dir.join("model_metadata.json")).unwrap())
            .unwrap();
    let csv = std::fs::read_to_string(fixture_dir.join("predictions.csv")).unwrap();

    for line in csv.lines().skip(1) {
        let parts: Vec<&str> = line.split(',').collect();
        assert_eq!(parts.len(), 4);
        let mut row = FactorRow::new(parts[0], Method::B2);
        row.factors.insert(
            "x".to_string(),
            FactorValue::Number(parts[1].parse::<f64>().unwrap()),
        );
        row.factors.insert(
            "env".to_string(),
            FactorValue::Category(parts[2].to_string()),
        );
        let vector = build_feature_vector(&row, &metadata).unwrap();
        let prediction = model.predict(&vector.values).unwrap();
        let expected = parts[3].parse::<f64>().unwrap();

        assert!(
            (prediction - expected).abs() < 1e-9,
            "{} expected {expected}, got {prediction}",
            parts[0]
        );
    }
}

#[test]
fn model_registry_loads_lightgbm_with_default_format_and_scores_batch_equivalently() {
    use stock_select::engine::inference::{ModelRegistry, DEFAULT_MODEL_FORMAT};

    let fixture_dir = std::path::Path::new("tests/fixtures/native_categorical_model");
    let model = ModelRegistry::load_dir(fixture_dir).unwrap();
    assert_eq!(model.model_format(), DEFAULT_MODEL_FORMAT);
    assert_eq!(model.required_features(), &["x", "env"]);

    let csv = std::fs::read_to_string(fixture_dir.join("predictions.csv")).unwrap();
    let mut rows = Vec::new();
    let mut expected = Vec::new();
    for line in csv.lines().skip(1) {
        let parts: Vec<&str> = line.split(',').collect();
        let mut row = FactorRow::new(parts[0], Method::B2);
        row.factors.insert(
            "x".to_string(),
            FactorValue::Number(parts[1].parse::<f64>().unwrap()),
        );
        row.factors.insert(
            "env".to_string(),
            FactorValue::Category(parts[2].to_string()),
        );
        rows.push(row);
        expected.push(parts[3].parse::<f64>().unwrap());
    }

    let scored = model.score_batch(&rows).unwrap();
    assert_eq!(scored.len(), expected.len());
    for (item, exp) in scored.iter().zip(expected.iter()) {
        assert!((item.raw_score - exp).abs() < 1e-9);
        assert!(item.feature_vector.is_some());
    }
}

#[test]
fn model_registry_rejects_unknown_model_format() {
    use stock_select::engine::inference::ModelRegistry;

    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("model.bin"), b"dummy").unwrap();
    std::fs::write(
        temp.path().join("model_metadata.json"),
        serde_json::json!({
            "model_format": "unknown_format_v99",
            "model_file": "model.bin",
            "numeric_columns": ["x"],
            "categorical_columns": [],
            "categorical_levels": {},
            "categorical_encoding": "one_hot",
            "feature_names": ["x"]
        })
        .to_string(),
    )
    .unwrap();

    let err = match ModelRegistry::load_dir(temp.path()) {
        Ok(_) => panic!("expected unknown model_format to fail"),
        Err(err) => err,
    };
    assert!(
        err.to_string().contains("unsupported model_format"),
        "unexpected error: {err}"
    );
}

#[test]
fn model_registry_loads_linear_json_and_applies_batch_preprocess() {
    use stock_select::engine::inference::ModelRegistry;

    let temp = tempfile::tempdir().unwrap();
    let model_dir = temp.path().join("models/pbm");
    std::fs::create_dir_all(&model_dir).unwrap();
    std::fs::write(
        model_dir.join("weights.json"),
        serde_json::json!({
            "schema_version": 1,
            "intercept": 0.5,
            "feature_names": ["f1", "f2"],
            "weights": [2.0, -1.0]
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        model_dir.join("model_metadata.json"),
        serde_json::json!({
            "model_format": "linear_json",
            "model_file": "weights.json",
            "preprocess": "day_rank",
            "numeric_columns": ["f1", "f2"],
            "categorical_columns": [],
            "categorical_levels": {},
            "categorical_encoding": "one_hot",
            "feature_names": ["f1", "f2"]
        })
        .to_string(),
    )
    .unwrap();

    let resolved = resolve_method_model_artifacts(Method::Pbm, temp.path()).unwrap();
    assert_eq!(resolved.model_path, Some(model_dir.join("weights.json")));

    let model = ModelRegistry::load_dir(&model_dir).unwrap();
    assert_eq!(model.model_format(), "linear_json");
    assert_eq!(model.required_features(), &["f1", "f2"]);

    let mut row_a = FactorRow::new("000001.SZ", Method::Pbm);
    row_a
        .factors
        .insert("f1".to_string(), FactorValue::Number(10.0));
    row_a
        .factors
        .insert("f2".to_string(), FactorValue::Number(100.0));

    let mut row_b = FactorRow::new("000002.SZ", Method::Pbm);
    row_b
        .factors
        .insert("f1".to_string(), FactorValue::Number(30.0));
    row_b
        .factors
        .insert("f2".to_string(), FactorValue::Number(50.0));

    // day_rank on 2 rows:
    // f1: row_a -> -1.0, row_b -> +1.0
    // f2: row_a -> +1.0, row_b -> -1.0
    // score = 0.5 + 2.0 * f1 - 1.0 * f2
    // row_a: 0.5 - 2.0 - 1.0 = -2.5
    // row_b: 0.5 + 2.0 + 1.0 = +3.5
    let scored = model.score_batch(&[row_a, row_b]).unwrap();
    assert_eq!(scored.len(), 2);
    assert!((scored[0].raw_score - (-2.5)).abs() < 1e-12);
    assert!((scored[1].raw_score - 3.5).abs() < 1e-12);
    assert_eq!(
        scored[0].feature_vector.as_ref().unwrap().values,
        vec![-1.0, 1.0]
    );
    assert_eq!(
        scored[1].feature_vector.as_ref().unwrap().values,
        vec![1.0, -1.0]
    );
}

#[test]
fn linear_json_rejects_mismatched_feature_names_or_invalid_weights() {
    use stock_select::engine::inference::ModelRegistry;

    let temp = tempfile::tempdir().unwrap();
    std::fs::write(
        temp.path().join("weights.json"),
        serde_json::json!({
            "schema_version": 1,
            "intercept": 0.0,
            "feature_names": ["wrong_name"],
            "weights": [1.0]
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        temp.path().join("model_metadata.json"),
        serde_json::json!({
            "model_format": "linear_json",
            "model_file": "weights.json",
            "preprocess": "none",
            "numeric_columns": ["f1"],
            "categorical_columns": [],
            "categorical_levels": {},
            "categorical_encoding": "one_hot",
            "feature_names": ["f1"]
        })
        .to_string(),
    )
    .unwrap();

    assert!(ModelRegistry::load_dir(temp.path()).is_err());
}

#[test]
fn model_resolution_rejects_invalid_model_file_metadata() {
    let temp = tempfile::tempdir().unwrap();
    let model_dir = temp.path().join("models/pbm");
    std::fs::create_dir_all(&model_dir).unwrap();
    std::fs::write(model_dir.join("model_metadata.json"), "{\n").unwrap();
    assert!(resolve_method_model_artifacts(Method::Pbm, temp.path()).is_err());

    std::fs::write(
        model_dir.join("model_metadata.json"),
        serde_json::json!({"model_file": "../outside.txt"}).to_string(),
    )
    .unwrap();
    assert!(resolve_method_model_artifacts(Method::Pbm, temp.path()).is_err());
}

#[test]
fn metadata_deserializes_explicit_null_defaults_matching_python() {
    let parsed: ModelFeatureMetadata = serde_json::from_value(serde_json::json!({
        "model_format": null,
        "model_file": null,
        "preprocess": null,
        "numeric_columns": ["f1"],
        "categorical_columns": [],
        "categorical_levels": {},
        "categorical_encoding": "one_hot",
        "feature_names": ["f1"]
    }))
    .unwrap();
    assert_eq!(parsed.model_format, "lightgbm_text");
    assert_eq!(parsed.model_file, "model.txt");
    assert_eq!(parsed.preprocess, "none");
}
