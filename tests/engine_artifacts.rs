use serde_json::json;
use stock_select::engine::artifacts::{
    SelectionRunPaths, read_selection_json, write_selection_json,
};
use stock_select::model::Method;

#[test]
fn selection_run_paths_are_date_method_scoped() {
    let root = tempfile::tempdir().unwrap();
    let paths = SelectionRunPaths::new(root.path(), Method::B2, "2026-05-25");

    assert_eq!(paths.run_dir, root.path().join("select/2026-05-25.b2"));
    assert_eq!(paths.ranked_path(), paths.run_dir.join("ranked.json"));
    assert_eq!(paths.display_path(), paths.run_dir.join("display.json"));
}

#[test]
fn selection_json_write_is_readable() {
    let root = tempfile::tempdir().unwrap();
    let paths = SelectionRunPaths::new(root.path(), Method::B2, "2026-05-25");
    let payload = json!({"rows": [{"code": "000001.SZ", "model_rank": 1}]});

    write_selection_json(&paths.ranked_path(), &payload).unwrap();
    let loaded = read_selection_json(&paths.ranked_path()).unwrap();

    assert_eq!(loaded, payload);
}

#[test]
fn artifact_store_writes_envelope_with_provenance_and_validates_schema() {
    use stock_select::engine::artifacts::{
        ArtifactProvenance, ArtifactStore, SELECTION_ARTIFACT_SCHEMA_VERSION,
    };
    use stock_select::factors::artifact::FACTOR_LIBRARY_VERSION;

    let root = tempfile::tempdir().unwrap();
    let store = ArtifactStore::new(root.path());
    let paths = store.run_paths(Method::Pbm, "2026-12-04");
    let provenance = ArtifactProvenance::current(Some("a".repeat(64)));
    store
        .write_enveloped(
            &paths.ranked_path(),
            Method::Pbm,
            "2026-12-04",
            provenance,
            json!({"rows": [{"code": "000001.SZ", "model_rank": 1}]}),
        )
        .unwrap();

    let raw: serde_json::Value = store
        .read_validated(&paths.ranked_path(), SELECTION_ARTIFACT_SCHEMA_VERSION)
        .unwrap();
    assert_eq!(raw["schema_version"], SELECTION_ARTIFACT_SCHEMA_VERSION);
    assert_eq!(raw["method"], "pbm");
    assert_eq!(raw["artifact_key"], "2026-12-04");
    assert_eq!(
        raw["provenance"]["factor_library_version"],
        FACTOR_LIBRARY_VERSION
    );
    assert_eq!(raw["provenance"]["model_sha256"], "a".repeat(64));
    assert_eq!(raw["rows"][0]["code"], "000001.SZ");

    let err = store
        .read_validated::<serde_json::Value>(&paths.ranked_path(), 0)
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("unsupported artifact schema_version")
    );
}
