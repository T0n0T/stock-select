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

#[test]
fn artifact_store_reads_legacy_unversioned_artifacts_and_enforces_schema_ceiling() {
    use stock_select::engine::artifacts::{ArtifactStore, SELECTION_ARTIFACT_SCHEMA_VERSION};

    let root = tempfile::tempdir().unwrap();
    let store = ArtifactStore::new(root.path());
    let paths = store.run_paths(Method::B2, "2026-12-04");

    // 1. 旧版无信封产物（不含 schema_version / provenance）可正常读取。
    let legacy_payload = json!({
        "rows": [{"code": "000001.SZ", "model_rank": 1, "model_score": 1.0}]
    });
    store
        .write_atomic(&paths.display_path(), &legacy_payload)
        .unwrap();
    let loaded: serde_json::Value = ArtifactStore::read_validated_path(
        &paths.display_path(),
        SELECTION_ARTIFACT_SCHEMA_VERSION,
    )
    .unwrap();
    assert_eq!(loaded, legacy_payload);

    // 2. 显式 schema_version: null 同样按旧版兼容读取。
    let null_schema_payload = json!({
        "schema_version": null,
        "rows": [{"code": "000001.SZ", "model_rank": 1}]
    });
    store
        .write_atomic(&paths.display_path(), &null_schema_payload)
        .unwrap();
    let loaded_null: serde_json::Value = store
        .read_validated(&paths.display_path(), SELECTION_ARTIFACT_SCHEMA_VERSION)
        .unwrap();
    assert_eq!(loaded_null["rows"][0]["code"], "000001.SZ");

    // 3. 超过上限的 schema_version 被拒绝。
    let future_payload = json!({
        "schema_version": SELECTION_ARTIFACT_SCHEMA_VERSION + 1,
        "rows": []
    });
    store
        .write_atomic(&paths.display_path(), &future_payload)
        .unwrap();
    let future_err = ArtifactStore::read_validated_path::<serde_json::Value>(
        &paths.display_path(),
        SELECTION_ARTIFACT_SCHEMA_VERSION,
    )
    .unwrap_err();
    assert!(
        future_err
            .to_string()
            .contains("unsupported artifact schema_version")
    );

    // 4. 非法类型或 0 值的 schema_version 不能静默绕过版本校验（与 Python 口径一致）。
    for bad_version in [
        json!(0),
        json!("2"),
        json!(-1),
        json!(1.5),
        json!(true),
        json!({}),
    ] {
        let bad_payload = json!({"schema_version": bad_version, "rows": []});
        store
            .write_atomic(&paths.display_path(), &bad_payload)
            .unwrap();
        let bad_err = ArtifactStore::read_validated_path::<serde_json::Value>(
            &paths.display_path(),
            SELECTION_ARTIFACT_SCHEMA_VERSION,
        )
        .unwrap_err();
        assert!(
            bad_err
                .to_string()
                .contains("invalid artifact schema_version"),
            "unexpected error for {bad_version}: {bad_err}"
        );
    }
}

#[test]
fn artifact_provenance_tracks_real_model_sha256_and_omits_none() {
    use stock_select::cache::PREPARED_CACHE_SCHEMA_VERSION;
    use stock_select::engine::artifacts::{
        ArtifactProvenance, ArtifactStore, SELECTION_ARTIFACT_SCHEMA_VERSION, sha256_file_hex,
    };
    use stock_select::factors::artifact::FACTOR_LIBRARY_VERSION;

    let root = tempfile::tempdir().unwrap();
    let model_path = root.path().join("model.txt");
    std::fs::write(&model_path, b"abc").unwrap();
    let hash_v1 = sha256_file_hex(&model_path).unwrap();
    assert_eq!(
        hash_v1,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );

    std::fs::write(&model_path, b"abcd").unwrap();
    let hash_v2 = sha256_file_hex(&model_path).unwrap();
    assert_ne!(hash_v1, hash_v2);

    let store = ArtifactStore::new(root.path());
    let paths = store.run_paths(Method::Scm, "2026-12-04");
    store
        .write_enveloped(
            &paths.run_path(),
            Method::Scm,
            "2026-12-04",
            ArtifactProvenance::current(None),
            json!({"rows": 0}),
        )
        .unwrap();
    let no_model: serde_json::Value = store
        .read_validated(&paths.run_path(), SELECTION_ARTIFACT_SCHEMA_VERSION)
        .unwrap();
    assert_eq!(
        no_model["provenance"]["factor_library_version"],
        FACTOR_LIBRARY_VERSION
    );
    assert_eq!(
        no_model["provenance"]["prepared_schema_version"],
        PREPARED_CACHE_SCHEMA_VERSION
    );
    assert!(no_model["provenance"].get("model_sha256").is_none());

    store
        .write_enveloped(
            &paths.run_path(),
            Method::Scm,
            "2026-12-04",
            ArtifactProvenance::current(Some(hash_v2.clone())),
            json!({"rows": 1}),
        )
        .unwrap();
    let with_model: serde_json::Value = store
        .read_validated(&paths.run_path(), SELECTION_ARTIFACT_SCHEMA_VERSION)
        .unwrap();
    assert_eq!(with_model["provenance"]["model_sha256"], hash_v2);
    assert!(
        with_model["provenance"]
            .get("routing_manifest_sha256")
            .is_none()
    );
    assert!(
        with_model["provenance"]
            .get("routed_model_sha256")
            .is_none()
    );
}

#[test]
fn artifact_provenance_for_routed_models_combines_manifest_and_sorted_child_hashes() {
    use std::collections::BTreeMap;
    use stock_select::engine::artifacts::{
        ArtifactProvenance, ArtifactStore, SELECTION_ARTIFACT_SCHEMA_VERSION,
        compute_routed_model_sha256,
    };

    let root = tempfile::tempdir().unwrap();
    let store = ArtifactStore::new(root.path());
    let paths = store.run_paths(Method::Scm, "2026-12-04");

    let routing_sha = "1".repeat(64);
    let children = BTreeMap::from([
        ("fallback".to_string(), "2".repeat(64)),
        ("strong".to_string(), "3".repeat(64)),
    ]);
    let expected_bundle_sha = compute_routed_model_sha256(&routing_sha, &children);
    assert_eq!(expected_bundle_sha.len(), 64);

    let provenance = ArtifactProvenance::for_routed(routing_sha.clone(), children.clone());
    assert_eq!(
        provenance.model_sha256.as_deref(),
        Some(expected_bundle_sha.as_str())
    );
    store
        .write_enveloped(
            &paths.run_path(),
            Method::Scm,
            "2026-12-04",
            provenance,
            json!({"rows": 2}),
        )
        .unwrap();

    let loaded: serde_json::Value = store
        .read_validated(&paths.run_path(), SELECTION_ARTIFACT_SCHEMA_VERSION)
        .unwrap();
    assert_eq!(loaded["provenance"]["model_sha256"], expected_bundle_sha);
    assert_eq!(loaded["provenance"]["routing_manifest_sha256"], routing_sha);
    assert_eq!(
        loaded["provenance"]["routed_model_sha256"]["fallback"],
        "2".repeat(64)
    );
    assert_eq!(
        loaded["provenance"]["routed_model_sha256"]["strong"],
        "3".repeat(64)
    );

    // 任一子模型或路由清单变化都必须改变组合 model_sha256。
    let changed_manifest_sha = compute_routed_model_sha256(&"9".repeat(64), &children);
    assert_ne!(changed_manifest_sha, expected_bundle_sha);

    let mut changed_children = children;
    changed_children.insert("strong".to_string(), "4".repeat(64));
    let changed_child_sha = compute_routed_model_sha256(&routing_sha, &changed_children);
    assert_ne!(changed_child_sha, expected_bundle_sha);
}

#[test]
fn artifact_store_atomic_write_leaves_no_temp_files_and_preserves_existing_on_failure() {
    use serde::{Serialize, Serializer};
    use stock_select::engine::artifacts::{
        ArtifactProvenance, ArtifactStore, SELECTION_ARTIFACT_SCHEMA_VERSION,
    };

    struct FailingSerialize;
    impl Serialize for FailingSerialize {
        fn serialize<S: Serializer>(&self, _serializer: S) -> Result<S::Ok, S::Error> {
            Err(serde::ser::Error::custom("injected serialize failure"))
        }
    }

    let root = tempfile::tempdir().unwrap();
    let store = ArtifactStore::new(root.path());
    let paths = store.run_paths(Method::B2, "2026-12-04");
    let target = paths.ranked_path();

    store
        .write_enveloped(
            &target,
            Method::B2,
            "2026-12-04",
            ArtifactProvenance::current(None),
            json!({"rows": [{"code": "000001.SZ", "model_rank": 1}]}),
        )
        .unwrap();
    store
        .write_enveloped(
            &target,
            Method::B2,
            "2026-12-04",
            ArtifactProvenance::current(None),
            json!({"rows": [{"code": "000002.SZ", "model_rank": 1}]}),
        )
        .unwrap();

    let before_bytes = std::fs::read(&target).unwrap();
    let err = store.write_atomic(&target, &FailingSerialize).unwrap_err();
    assert!(err.to_string().contains("injected serialize failure"));

    // 写入失败不破坏原文件，且目录内不遗留临时文件。
    assert_eq!(std::fs::read(&target).unwrap(), before_bytes);
    let entries: Vec<String> = std::fs::read_dir(&paths.run_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["ranked.json"]);

    let loaded: serde_json::Value = store
        .read_validated(&target, SELECTION_ARTIFACT_SCHEMA_VERSION)
        .unwrap();
    assert_eq!(loaded["rows"][0]["code"], "000002.SZ");
}

#[test]
fn artifact_store_atomic_write_cleans_up_temp_file_on_real_filesystem_failures() {
    use stock_select::engine::artifacts::ArtifactStore;

    let root = tempfile::tempdir().unwrap();
    let store = ArtifactStore::new(root.path());
    let paths = store.run_paths(Method::B2, "2026-12-04");

    // 1. 真实操作系统重命名失败分支：目标路径已存在为目录，临时文件创建成功而 rename 失败后必须被清理。
    let dir_target = paths.ranked_path();
    std::fs::create_dir_all(&dir_target).unwrap();
    let sentinel = dir_target.join("keep.txt");
    std::fs::write(&sentinel, b"keep").unwrap();

    let rename_err = store
        .write_atomic(&dir_target, &json!({"rows": [{"code": "000001.SZ"}]}))
        .unwrap_err();
    assert!(!rename_err.to_string().is_empty());
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"keep");
    let entries: Vec<String> = std::fs::read_dir(&paths.run_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["ranked.json"]);

    // 2. 真实操作系统目录/写入失败分支：只读目录阻断临时文件创建，旧文件完整保留且无临时文件残留。
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        struct RestoreMode(std::path::PathBuf);
        impl Drop for RestoreMode {
            fn drop(&mut self) {
                let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
            }
        }

        let ro_dir = root.path().join("readonly_select");
        std::fs::create_dir_all(&ro_dir).unwrap();
        let display = ro_dir.join("display.json");
        std::fs::write(&display, b"{\"rows\":[]}\n").unwrap();
        let original = std::fs::read(&display).unwrap();

        std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let _restore = RestoreMode(ro_dir.clone());

        // 若当前进程非 root（能够受 0o555 权限约束），验证真实写临时文件失败与旧文件保护。
        if std::fs::write(ro_dir.join(".probe"), b"x").is_err() {
            let write_err = store
                .write_atomic(&display, &json!({"rows": [{"code": "000002.SZ"}]}))
                .unwrap_err();
            assert!(!write_err.to_string().is_empty());
            assert_eq!(std::fs::read(&display).unwrap(), original);
            let ro_entries: Vec<String> = std::fs::read_dir(&ro_dir)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            assert_eq!(ro_entries, vec!["display.json"]);
        }
    }
}

#[test]
fn artifact_store_writes_run_id_manifest_and_detects_cross_batch_mismatch() {
    use stock_select::engine::artifacts::{
        ArtifactFileRef, ArtifactProvenance, ArtifactStore, SelectionArtifactManifest,
        generate_run_id,
    };
    use stock_select::factors::artifact::FactorArtifactWriter;
    use stock_select::factors::types::{FactorRow, FactorValue};

    let root = tempfile::tempdir().unwrap();
    let store = ArtifactStore::new(root.path());
    let paths = store.run_paths(Method::Pbm, "2026-12-04");
    let run_id_1 = generate_run_id();
    let run_id_2 = generate_run_id();
    assert_ne!(run_id_1, run_id_2);

    let provenance = ArtifactProvenance::current(Some("b".repeat(64)));
    let display_ref = store
        .write_enveloped_with_run_id(
            &paths.display_path(),
            Method::Pbm,
            "2026-12-04",
            &run_id_1,
            provenance.clone(),
            json!({"rows": [{"code": "600335.SH", "model_rank": 1, "model_score": 1.0}]}),
        )
        .unwrap();
    let ranked_ref = store
        .write_enveloped_with_run_id(
            &paths.ranked_path(),
            Method::Pbm,
            "2026-12-04",
            &run_id_1,
            provenance.clone(),
            json!({"rows": [{"code": "600335.SH", "model_rank": 1, "model_score": 1.0}]}),
        )
        .unwrap();
    let candidates_ref = store
        .write_enveloped_with_run_id(
            &paths.candidates_path(),
            Method::Pbm,
            "2026-12-04",
            &run_id_1,
            provenance.clone(),
            json!({"rows": []}),
        )
        .unwrap();
    let mut factor_row = FactorRow::new("600335.SH", Method::Pbm);
    factor_row
        .factors
        .insert("close".to_string(), FactorValue::Number(10.5));
    let factor_snap = FactorArtifactWriter::new(root.path(), Method::Pbm, "2026-12-04")
        .write_run_snapshot(&run_id_1, &[factor_row])
        .unwrap();
    let factors_ref = ArtifactFileRef {
        path: factor_snap.relative_path.clone(),
        sha256: factor_snap.sha256.clone(),
    };
    let manifest = SelectionArtifactManifest {
        display: display_ref,
        ranked: ranked_ref,
        candidates: candidates_ref,
        feature_vectors: None,
        factors: factors_ref,
        select_factors: None,
    };
    store
        .write_enveloped_with_run_id(
            &paths.run_path(),
            Method::Pbm,
            "2026-12-04",
            &run_id_1,
            provenance.clone(),
            json!({
                "pick_date": "2026-12-04",
                "intraday": false,
                "rows": 1,
                "factors_source": factor_snap.relative_path,
                "artifacts": manifest,
            }),
        )
        .unwrap();

    let verified = store.verify_consistent_batch(&paths).unwrap();
    assert_eq!(verified.run_id, run_id_1);
    assert!(verified.artifacts.feature_vectors.is_none());

    // Simulate cross-batch rerun: display.json is replaced with run_id_2 before run.json commits.
    store
        .write_enveloped_with_run_id(
            &paths.display_path(),
            Method::Pbm,
            "2026-12-04",
            &run_id_2,
            provenance,
            json!({"rows": [{"code": "000001.SZ", "model_rank": 1, "model_score": 1.0}]}),
        )
        .unwrap();
    let err = store.verify_consistent_batch(&paths).unwrap_err();
    assert!(
        err.to_string().contains("sha256 mismatch") || err.to_string().contains("run_id mismatch"),
        "unexpected error: {err:#}"
    );
}
