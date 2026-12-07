use std::collections::BTreeMap;
use stock_select::engine::inference::{
    LightGbmRuntimeModel, ModelFeatureMetadata, build_feature_vector, default_model_dir,
    resolve_method_model_artifacts, resolve_method_model_artifacts_for_mode,
    resolve_method_model_artifacts_for_route, resolve_method_model_artifacts_with_overrides,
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

    assert!(
        err.to_string()
            .contains("intraday model is not published yet")
    );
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
    assert!(
        err.to_string()
            .contains("missing default b2 model artifacts")
    );
}

#[test]
fn b2_model_resolution_rejects_half_deployed_model() {
    let temp = tempfile::tempdir().unwrap();
    let model_dir = temp.path().join(default_model_dir(Method::B2).unwrap());
    std::fs::create_dir_all(&model_dir).unwrap();
    std::fs::write(model_dir.join("model.txt"), "tree\n").unwrap();

    let err = resolve_method_model_artifacts(Method::B2, temp.path()).unwrap_err();
    assert!(
        err.to_string()
            .contains("incomplete default b2 model artifacts")
    );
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
    use stock_select::engine::inference::{DEFAULT_MODEL_FORMAT, ModelRegistry};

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

#[test]
fn model_registry_dispatches_lightgbm_and_linear_json_on_identical_inputs() {
    use stock_select::engine::inference::{
        DEFAULT_MODEL_FORMAT, LINEAR_JSON_MODEL_FORMAT, ModelRegistry,
    };

    let fixture_dir = std::path::Path::new("tests/fixtures/native_categorical_model");
    let base_meta: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fixture_dir.join("model_metadata.json")).unwrap())
            .unwrap();

    let temp = tempfile::tempdir().unwrap();
    let lgbm_dir = temp.path().join("lgbm");
    let linear_dir = temp.path().join("linear");
    std::fs::create_dir_all(&lgbm_dir).unwrap();
    std::fs::create_dir_all(&linear_dir).unwrap();

    std::fs::copy(fixture_dir.join("model.txt"), lgbm_dir.join("model.txt")).unwrap();
    let mut lgbm_meta = base_meta.clone();
    lgbm_meta["model_format"] = serde_json::json!(DEFAULT_MODEL_FORMAT);
    lgbm_meta["model_file"] = serde_json::json!("model.txt");
    lgbm_meta["preprocess"] = serde_json::json!("none");
    std::fs::write(
        lgbm_dir.join("model_metadata.json"),
        serde_json::to_vec(&lgbm_meta).unwrap(),
    )
    .unwrap();

    std::fs::write(
        linear_dir.join("weights.json"),
        serde_json::json!({
            "schema_version": 1,
            "intercept": 0.25,
            "feature_names": ["x", "env"],
            "weights": [2.0, -0.5],
            "feature_means": [1.0, 0.0],
            "feature_stds": [2.0, 1.0]
        })
        .to_string(),
    )
    .unwrap();
    let mut linear_meta = base_meta;
    linear_meta["model_format"] = serde_json::json!(LINEAR_JSON_MODEL_FORMAT);
    linear_meta["model_file"] = serde_json::json!("weights.json");
    linear_meta["preprocess"] = serde_json::json!("none");
    std::fs::write(
        linear_dir.join("model_metadata.json"),
        serde_json::to_vec(&linear_meta).unwrap(),
    )
    .unwrap();

    let mut row_known = FactorRow::new("000001.SZ", Method::B2);
    row_known
        .factors
        .insert("x".to_string(), FactorValue::Number(3.0));
    row_known
        .factors
        .insert("env".to_string(), FactorValue::Category("strong".into()));

    let mut row_missing = FactorRow::new("000002.SZ", Method::B2);
    row_missing
        .factors
        .insert("env".to_string(), FactorValue::Category("weak".into()));

    let mut row_unseen = FactorRow::new("000003.SZ", Method::B2);
    row_unseen
        .factors
        .insert("x".to_string(), FactorValue::Number(-1.0));
    row_unseen
        .factors
        .insert("env".to_string(), FactorValue::Category("unseen".into()));

    let rows = vec![row_known, row_missing, row_unseen];

    let lgbm_dir_model = ModelRegistry::load_dir(&lgbm_dir).unwrap();
    let lgbm_path_model = ModelRegistry::load_from_paths(
        &lgbm_dir.join("model.txt"),
        &lgbm_dir.join("model_metadata.json"),
    )
    .unwrap();
    let linear_dir_model = ModelRegistry::load_dir(&linear_dir).unwrap();
    let linear_path_model = ModelRegistry::load_from_paths(
        &linear_dir.join("weights.json"),
        &linear_dir.join("model_metadata.json"),
    )
    .unwrap();

    assert_eq!(lgbm_dir_model.model_format(), DEFAULT_MODEL_FORMAT);
    assert_eq!(linear_dir_model.model_format(), LINEAR_JSON_MODEL_FORMAT);
    assert_eq!(
        lgbm_dir_model.required_features(),
        linear_dir_model.required_features()
    );

    let lgbm_scored = lgbm_dir_model.score_batch(&rows).unwrap();
    let lgbm_path_scored = lgbm_path_model.score_batch(&rows).unwrap();
    let linear_scored = linear_dir_model.score_batch(&rows).unwrap();
    let linear_path_scored = linear_path_model.score_batch(&rows).unwrap();

    assert_eq!(lgbm_scored, lgbm_path_scored);
    assert_eq!(linear_scored, linear_path_scored);
    assert_eq!(lgbm_scored.len(), rows.len());
    assert_eq!(linear_scored.len(), rows.len());

    for (lgbm_row, linear_row) in lgbm_scored.iter().zip(linear_scored.iter()) {
        assert_eq!(lgbm_row.code, linear_row.code);
        assert!(lgbm_row.raw_score.is_finite());
        assert!(linear_row.raw_score.is_finite());
        assert_eq!(lgbm_row.feature_vector, linear_row.feature_vector);
    }

    // 校验 linear_json 在同一批次上的标准化线性得分：
    // row_known: x=3.0 -> (3-1)/2*2 = 2.0; env="strong" -> code=2 -> -0.5*2 = -1.0; + 0.25 = 1.25
    // row_missing: x=0.0 (missing) -> (0-1)/2*2 = -1.0; env="weak" -> code=0 -> 0.0; + 0.25 = -0.75
    // row_unseen: x=-1.0 -> (-1-1)/2*2 = -2.0; env="unseen" -> code=-1 -> +0.5; + 0.25 = -1.25
    let expected_linear = [1.25, -0.75, -1.25];
    for (scored, expected) in linear_scored.iter().zip(expected_linear) {
        assert!(
            (scored.raw_score - expected).abs() < 1e-12,
            "{} expected {expected}, got {}",
            scored.code,
            scored.raw_score
        );
    }
    assert_eq!(
        linear_scored[1]
            .feature_vector
            .as_ref()
            .unwrap()
            .missing_numeric_features,
        vec!["x"]
    );

    // 确认不为未接入的 ONNX/CatBoost 格式提供静默回退。
    for unsupported in ["onnx", "catboost"] {
        let dir = temp.path().join(unsupported);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("model.bin"), b"stub").unwrap();
        std::fs::write(
            dir.join("model_metadata.json"),
            serde_json::json!({
                "model_format": unsupported,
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
        let err = match ModelRegistry::load_dir(&dir) {
            Ok(_) => panic!("expected {unsupported} to be rejected"),
            Err(err) => err,
        };
        assert!(err.to_string().contains("unsupported model_format"));
    }
}

#[test]
fn model_registry_loads_legacy_metadata_with_omitted_and_null_optional_fields() {
    use stock_select::engine::inference::{
        DEFAULT_MODEL_FILE, DEFAULT_MODEL_FORMAT, DEFAULT_MODEL_PREPROCESS, ModelRegistry,
    };

    let fixture_dir = std::path::Path::new("tests/fixtures/native_categorical_model");
    let raw_meta: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fixture_dir.join("model_metadata.json")).unwrap())
            .unwrap();

    let temp = tempfile::tempdir().unwrap();
    let explicit_dir = temp.path().join("explicit");
    let omitted_dir = temp.path().join("omitted");
    let null_dir = temp.path().join("models/b2");
    for dir in [&explicit_dir, &omitted_dir, &null_dir] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::copy(fixture_dir.join("model.txt"), dir.join("model.txt")).unwrap();
    }

    let mut explicit_meta = raw_meta.clone();
    explicit_meta["model_format"] = serde_json::json!(DEFAULT_MODEL_FORMAT);
    explicit_meta["model_file"] = serde_json::json!(DEFAULT_MODEL_FILE);
    explicit_meta["preprocess"] = serde_json::json!(DEFAULT_MODEL_PREPROCESS);
    std::fs::write(
        explicit_dir.join("model_metadata.json"),
        serde_json::to_vec(&explicit_meta).unwrap(),
    )
    .unwrap();

    // 旧版 metadata：完全缺省 model_format / model_file / preprocess / score_entry_policy。
    let mut omitted_meta = raw_meta.clone();
    if let Some(obj) = omitted_meta.as_object_mut() {
        obj.remove("model_format");
        obj.remove("model_file");
        obj.remove("preprocess");
        obj.remove("score_entry_policy");
    }
    std::fs::write(
        omitted_dir.join("model_metadata.json"),
        serde_json::to_vec(&omitted_meta).unwrap(),
    )
    .unwrap();

    // 旧版/Python 兼容 metadata：显式 null 缺省字段。
    let mut null_meta = raw_meta;
    null_meta["model_format"] = serde_json::Value::Null;
    null_meta["model_file"] = serde_json::Value::Null;
    null_meta["preprocess"] = serde_json::Value::Null;
    std::fs::write(
        null_dir.join("model_metadata.json"),
        serde_json::to_vec(&null_meta).unwrap(),
    )
    .unwrap();

    let mut row = FactorRow::new("000001.SZ", Method::B2);
    row.factors
        .insert("x".to_string(), FactorValue::Number(1.5));
    row.factors
        .insert("env".to_string(), FactorValue::Category("neutral".into()));
    let rows = vec![row];

    let explicit_model = ModelRegistry::load_dir(&explicit_dir).unwrap();
    let omitted_model = ModelRegistry::load_dir(&omitted_dir).unwrap();
    let null_model = ModelRegistry::load_dir(&null_dir).unwrap();
    let resolved_null = resolve_method_model_artifacts(Method::B2, temp.path()).unwrap();
    assert_eq!(resolved_null.model_path, Some(null_dir.join("model.txt")));

    let explicit_scored = explicit_model.score_batch(&rows).unwrap();
    let omitted_scored = omitted_model.score_batch(&rows).unwrap();
    let null_scored = null_model.score_batch(&rows).unwrap();

    assert_eq!(omitted_model.model_format(), DEFAULT_MODEL_FORMAT);
    assert_eq!(null_model.model_format(), DEFAULT_MODEL_FORMAT);
    assert_eq!(
        omitted_model.metadata().unwrap().preprocess,
        DEFAULT_MODEL_PREPROCESS
    );
    assert_eq!(
        null_model.metadata().unwrap().preprocess,
        DEFAULT_MODEL_PREPROCESS
    );
    assert_eq!(omitted_scored, explicit_scored);
    assert_eq!(null_scored, explicit_scored);

    // 校验 one_hot 旧版 metadata 省略 categorical_code_maps 时也可正常反序列化与推理。
    let one_hot_dir = temp.path().join("legacy_one_hot");
    std::fs::create_dir_all(&one_hot_dir).unwrap();
    std::fs::copy(
        "tests/fixtures/b2_model/model.txt",
        one_hot_dir.join("model.txt"),
    )
    .unwrap();
    let mut b2_meta: serde_json::Value = serde_json::from_slice(
        &std::fs::read("tests/fixtures/b2_model/model_metadata.json").unwrap(),
    )
    .unwrap();
    if let Some(obj) = b2_meta.as_object_mut() {
        obj.remove("model_format");
        obj.remove("model_file");
        obj.remove("preprocess");
        obj.remove("categorical_code_maps");
    }
    std::fs::write(
        one_hot_dir.join("model_metadata.json"),
        serde_json::to_vec(&b2_meta).unwrap(),
    )
    .unwrap();
    let one_hot_model = ModelRegistry::load_dir(&one_hot_dir).unwrap();
    assert_eq!(one_hot_model.model_format(), DEFAULT_MODEL_FORMAT);
    assert!(
        one_hot_model
            .score_batch(&rows)
            .unwrap()
            .first()
            .unwrap()
            .raw_score
            .is_finite()
    );

    // 非法 model_file（空串、空白、非字符串、绝对路径）必须被拒绝。
    for bad_file in [
        serde_json::json!(""),
        serde_json::json!("   "),
        serde_json::json!(123),
        serde_json::json!("/abs/model.txt"),
    ] {
        let bad_dir = temp.path().join("bad_model_file");
        std::fs::create_dir_all(&bad_dir).unwrap();
        std::fs::write(
            bad_dir.join("model_metadata.json"),
            serde_json::json!({"model_file": bad_file}).to_string(),
        )
        .unwrap();
        assert!(
            ModelRegistry::resolve_model_file(&bad_dir).is_err(),
            "expected invalid model_file {bad_file} to be rejected"
        );
    }
}

#[test]
fn loaded_models_capture_exact_load_time_sha256_immune_to_later_file_replacement() {
    use stock_select::engine::artifacts::sha256_file_hex;
    use stock_select::engine::inference::ModelRegistry;

    let fixture_dir = std::path::Path::new("tests/fixtures/native_categorical_model");
    let temp = tempfile::tempdir().unwrap();

    // 1. LightGBM 模型：加载时从同一份内存字节计算哈希，后续替换磁盘文件不影响已加载模型哈希。
    let lgbm_dir = temp.path().join("lgbm");
    std::fs::create_dir_all(&lgbm_dir).unwrap();
    let lgbm_model_path = lgbm_dir.join("model.txt");
    std::fs::copy(fixture_dir.join("model.txt"), &lgbm_model_path).unwrap();
    std::fs::copy(
        fixture_dir.join("model_metadata.json"),
        lgbm_dir.join("model_metadata.json"),
    )
    .unwrap();
    let expected_lgbm_sha = sha256_file_hex(&lgbm_model_path).unwrap();
    let lgbm = ModelRegistry::load_dir(&lgbm_dir).unwrap();
    std::fs::write(&lgbm_model_path, b"mutated-after-load").unwrap();
    assert_eq!(lgbm.model_sha256(), Some(expected_lgbm_sha.as_str()));
    assert_ne!(
        sha256_file_hex(&lgbm_model_path).unwrap(),
        expected_lgbm_sha
    );

    // 2. linear_json 模型：同理从同一份内存字节加载并计算哈希。
    let linear_dir = temp.path().join("linear");
    std::fs::create_dir_all(&linear_dir).unwrap();
    let linear_model_path = linear_dir.join("weights.json");
    std::fs::write(
        &linear_model_path,
        serde_json::json!({
            "schema_version": 1,
            "intercept": 0.1,
            "feature_names": ["x"],
            "weights": [1.5]
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        linear_dir.join("model_metadata.json"),
        serde_json::json!({
            "model_format": "linear_json",
            "model_file": "weights.json",
            "preprocess": "none",
            "numeric_columns": ["x"],
            "categorical_columns": [],
            "categorical_levels": {},
            "categorical_encoding": "one_hot",
            "feature_names": ["x"]
        })
        .to_string(),
    )
    .unwrap();
    let expected_linear_sha = sha256_file_hex(&linear_model_path).unwrap();
    let linear = ModelRegistry::load_dir(&linear_dir).unwrap();
    std::fs::write(&linear_model_path, b"mutated-after-load").unwrap();
    assert_eq!(linear.model_sha256(), Some(expected_linear_sha.as_str()));

    let mut row = FactorRow::new("000001.SZ", Method::B2);
    row.factors
        .insert("x".to_string(), FactorValue::Number(2.0));
    row.factors
        .insert("env".to_string(), FactorValue::Category("neutral".into()));
    assert!(
        lgbm.score_batch(std::slice::from_ref(&row)).unwrap()[0]
            .raw_score
            .is_finite()
    );
    assert!((linear.score_batch(&[row]).unwrap()[0].raw_score - 3.1).abs() < 1e-12);
}
