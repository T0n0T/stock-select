use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{NaiveDate, Utc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::cache::PREPARED_CACHE_SCHEMA_VERSION;
use crate::factors::artifact::{FACTOR_LIBRARY_VERSION, validate_run_id};
use crate::model::Method;

pub const SELECTION_ARTIFACT_SCHEMA_VERSION: u32 = 1;
static RUN_ID_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn generate_run_id() -> String {
    let now = Utc::now();
    let seq = RUN_ID_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut hasher = Sha256::new();
    hasher.update(std::process::id().to_le_bytes());
    hasher.update(seq.to_le_bytes());
    hasher.update(now.timestamp_nanos_opt().unwrap_or_default().to_le_bytes());
    let digest = format!("{:x}", hasher.finalize());
    format!("{}-{}", now.format("%Y%m%dT%H%M%S%3fZ"), &digest[..8])
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactFileRef {
    pub path: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectionArtifactManifest {
    pub display: ArtifactFileRef,
    pub ranked: ArtifactFileRef,
    pub candidates: ArtifactFileRef,
    pub feature_vectors: Option<ArtifactFileRef>,
    pub factors: ArtifactFileRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub select_factors: Option<ArtifactFileRef>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedSelectionBatch {
    pub run_id: String,
    pub method: String,
    pub artifact_key: String,
    pub factors_source: String,
    pub artifacts: SelectionArtifactManifest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactProvenance {
    pub factor_library_version: String,
    pub prepared_schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_manifest_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub routed_model_sha256: BTreeMap<String, String>,
}

impl ArtifactProvenance {
    pub fn current(model_sha256: Option<String>) -> Self {
        Self {
            factor_library_version: FACTOR_LIBRARY_VERSION.to_string(),
            prepared_schema_version: PREPARED_CACHE_SCHEMA_VERSION,
            model_sha256,
            routing_manifest_sha256: None,
            routed_model_sha256: BTreeMap::new(),
        }
    }

    pub fn for_routed(
        routing_manifest_sha256: String,
        routed_model_sha256: BTreeMap<String, String>,
    ) -> Self {
        let model_sha256 =
            compute_routed_model_sha256(&routing_manifest_sha256, &routed_model_sha256);
        Self {
            factor_library_version: FACTOR_LIBRARY_VERSION.to_string(),
            prepared_schema_version: PREPARED_CACHE_SCHEMA_VERSION,
            model_sha256: Some(model_sha256),
            routing_manifest_sha256: Some(routing_manifest_sha256),
            routed_model_sha256,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactEnvelope<T> {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    pub method: String,
    pub artifact_key: String,
    pub provenance: ArtifactProvenance,
    #[serde(flatten)]
    pub body: T,
}

impl<T> ArtifactEnvelope<T> {
    pub fn new(
        method: Method,
        artifact_key: impl Into<String>,
        provenance: ArtifactProvenance,
        body: T,
    ) -> Self {
        Self {
            schema_version: SELECTION_ARTIFACT_SCHEMA_VERSION,
            run_id: None,
            method: method.as_str().to_string(),
            artifact_key: artifact_key.into(),
            provenance,
            body,
        }
    }

    pub fn with_run_id(
        method: Method,
        artifact_key: impl Into<String>,
        run_id: impl Into<String>,
        provenance: ArtifactProvenance,
        body: T,
    ) -> Self {
        Self {
            schema_version: SELECTION_ARTIFACT_SCHEMA_VERSION,
            run_id: Some(run_id.into()),
            method: method.as_str().to_string(),
            artifact_key: artifact_key.into(),
            provenance,
            body,
        }
    }
}

pub fn sha256_bytes_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn sha256_file_hex(path: &Path) -> anyhow::Result<String> {
    let bytes = std::fs::read(path)?;
    Ok(sha256_bytes_hex(&bytes))
}

/// 按规范顺序把路由清单哈希与各路由子模型哈希聚合为确定性的 64 位 SHA-256 摘要。
pub fn compute_routed_model_sha256(
    routing_manifest_sha256: &str,
    routed_model_sha256: &BTreeMap<String, String>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"routing_manifest:");
    hasher.update(routing_manifest_sha256.as_bytes());
    hasher.update(b"\n");
    for (model_key, model_sha256) in routed_model_sha256 {
        hasher.update(b"model:");
        hasher.update(model_key.as_bytes());
        hasher.update(b":");
        hasher.update(model_sha256.as_bytes());
        hasher.update(b"\n");
    }
    format!("{:x}", hasher.finalize())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactStore {
    runtime_root: PathBuf,
}

impl ArtifactStore {
    pub fn new(runtime_root: impl Into<PathBuf>) -> Self {
        Self {
            runtime_root: runtime_root.into(),
        }
    }

    pub fn run_paths(&self, method: Method, artifact_key: &str) -> SelectionRunPaths {
        SelectionRunPaths::new(&self.runtime_root, method, artifact_key)
    }

    pub fn write_atomic<T: Serialize>(&self, path: &Path, payload: &T) -> anyhow::Result<()> {
        write_selection_json(path, payload)
    }

    pub fn write_enveloped<T: Serialize>(
        &self,
        path: &Path,
        method: Method,
        artifact_key: &str,
        provenance: ArtifactProvenance,
        body: T,
    ) -> anyhow::Result<()> {
        let envelope = ArtifactEnvelope::new(method, artifact_key, provenance, body);
        self.write_atomic(path, &envelope)
    }

    pub fn write_enveloped_with_run_id<T: Serialize>(
        &self,
        path: &Path,
        method: Method,
        artifact_key: &str,
        run_id: &str,
        provenance: ArtifactProvenance,
        body: T,
    ) -> anyhow::Result<ArtifactFileRef> {
        validate_run_id(run_id)?;
        let envelope =
            ArtifactEnvelope::with_run_id(method, artifact_key, run_id, provenance, body);
        let bytes = serde_json::to_vec_pretty(&envelope)?;
        write_atomic_bytes(path, &bytes)?;
        Ok(ArtifactFileRef {
            path: self.relative_runtime_path(path),
            sha256: sha256_bytes_hex(&bytes),
        })
    }

    pub fn relative_runtime_path(&self, path: &Path) -> String {
        path.strip_prefix(&self.runtime_root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/")
    }

    /// 按最终提交的 `run.json` 批次清单校验整批产物的 `run_id`、`schema_version` 与 `sha256` 一致性。
    pub fn verify_consistent_batch(
        &self,
        paths: &SelectionRunPaths,
    ) -> anyhow::Result<VerifiedSelectionBatch> {
        let run_payload: Value =
            self.read_validated(&paths.run_path(), SELECTION_ARTIFACT_SCHEMA_VERSION)?;
        let run_id = run_payload
            .get("run_id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "run manifest missing run_id in {}",
                    paths.run_path().display()
                )
            })?
            .to_string();
        validate_run_id(&run_id)?;
        let method = run_payload
            .get("method")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("run manifest missing method"))?
            .to_string();
        let artifact_key = run_payload
            .get("artifact_key")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("run manifest missing artifact_key"))?
            .to_string();
        let factors_source = run_payload
            .get("factors_source")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("run manifest missing factors_source"))?
            .to_string();
        let artifacts: SelectionArtifactManifest = serde_json::from_value(
            run_payload
                .get("artifacts")
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("run manifest missing artifacts"))?,
        )?;
        if artifacts.factors.path != factors_source {
            anyhow::bail!(
                "run manifest factors_source mismatch: factors_source={factors_source}, artifacts.factors.path={}",
                artifacts.factors.path
            );
        }

        self.verify_referenced_file("display", &artifacts.display, &run_id, true)?;
        self.verify_referenced_file("ranked", &artifacts.ranked, &run_id, true)?;
        self.verify_referenced_file("candidates", &artifacts.candidates, &run_id, true)?;
        match &artifacts.feature_vectors {
            Some(file_ref) => {
                self.verify_referenced_file("feature_vectors", file_ref, &run_id, true)?;
            }
            None => {
                if paths.feature_vectors_path().exists() {
                    anyhow::bail!(
                        "stale feature_vectors.json present at {} while run manifest declares null",
                        paths.feature_vectors_path().display()
                    );
                }
            }
        }
        self.verify_referenced_file("factors", &artifacts.factors, &run_id, false)?;
        if let Some(select_factors) = &artifacts.select_factors {
            self.verify_referenced_file("select_factors", select_factors, &run_id, true)?;
        }

        Ok(VerifiedSelectionBatch {
            run_id,
            method,
            artifact_key,
            factors_source,
            artifacts,
        })
    }

    fn verify_referenced_file(
        &self,
        label: &str,
        file_ref: &ArtifactFileRef,
        expected_run_id: &str,
        expect_selection_envelope: bool,
    ) -> anyhow::Result<Value> {
        let rel = Path::new(&file_ref.path);
        if rel.is_absolute()
            || rel
                .components()
                .any(|component| matches!(component, std::path::Component::ParentDir))
        {
            anyhow::bail!("unsafe {label} relative path: {}", file_ref.path);
        }
        let full_path = self.runtime_root.join(rel);
        let bytes = std::fs::read(&full_path).map_err(|err| {
            anyhow::anyhow!(
                "failed to read {label} artifact {}: {err}",
                full_path.display()
            )
        })?;
        let actual_sha = sha256_bytes_hex(&bytes);
        if actual_sha != file_ref.sha256 {
            anyhow::bail!(
                "{label} sha256 mismatch in {}: expected {}, actual {}",
                full_path.display(),
                file_ref.sha256,
                actual_sha
            );
        }
        let parsed: Value = serde_json::from_slice(&bytes)?;
        if expect_selection_envelope {
            validate_artifact_schema_version(
                &parsed,
                &full_path,
                SELECTION_ARTIFACT_SCHEMA_VERSION,
            )?;
        }
        let actual_run_id = parsed.get("run_id").and_then(Value::as_str);
        if actual_run_id != Some(expected_run_id) {
            anyhow::bail!(
                "{label} run_id mismatch in {}: expected {expected_run_id}, actual {:?}",
                full_path.display(),
                actual_run_id
            );
        }
        Ok(parsed)
    }

    pub fn read_validated<T: DeserializeOwned>(
        &self,
        path: &Path,
        expected_max_schema: u32,
    ) -> anyhow::Result<T> {
        Self::read_validated_path(path, expected_max_schema)
    }

    pub fn read_validated_path<T: DeserializeOwned>(
        path: &Path,
        expected_max_schema: u32,
    ) -> anyhow::Result<T> {
        let value = read_selection_json(path)?;
        validate_artifact_schema_version(&value, path, expected_max_schema)?;
        Ok(serde_json::from_value(value)?)
    }
}

fn validate_artifact_schema_version(
    value: &Value,
    path: &Path,
    expected_max_schema: u32,
) -> anyhow::Result<()> {
    if let Some(version_value) = value.get("schema_version")
        && !version_value.is_null()
    {
        let version = version_value.as_u64().ok_or_else(|| {
            anyhow::anyhow!(
                "invalid artifact schema_version {} in {}",
                version_value,
                path.display()
            )
        })?;
        if version == 0 {
            anyhow::bail!("invalid artifact schema_version 0 in {}", path.display());
        }
        if version > u64::from(expected_max_schema) {
            anyhow::bail!(
                "unsupported artifact schema_version {version} (max supported {expected_max_schema}) in {}",
                path.display()
            );
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionRunPaths {
    pub run_dir: PathBuf,
}

impl SelectionRunPaths {
    pub fn new(runtime_root: &Path, method: Method, artifact_key: &str) -> Self {
        Self {
            run_dir: runtime_root.join("select").join(format!(
                "{}.{}",
                artifact_key,
                method.as_str()
            )),
        }
    }

    pub fn run_path(&self) -> PathBuf {
        self.run_dir.join("run.json")
    }

    pub fn candidates_path(&self) -> PathBuf {
        self.run_dir.join("candidates.json")
    }

    pub fn factors_path(&self) -> PathBuf {
        self.run_dir.join("factors.json")
    }

    pub fn ranked_path(&self) -> PathBuf {
        self.run_dir.join("ranked.json")
    }

    pub fn feature_vectors_path(&self) -> PathBuf {
        self.run_dir.join("feature_vectors.json")
    }

    pub fn llm_tasks_path(&self) -> PathBuf {
        self.run_dir.join("llm_tasks.json")
    }

    pub fn llm_annotations_path(&self) -> PathBuf {
        self.run_dir.join("llm_annotations.json")
    }

    pub fn display_path(&self) -> PathBuf {
        self.run_dir.join("display.json")
    }
}

static TEMP_WRITE_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn write_selection_json<T: Serialize>(path: &Path, payload: &T) -> anyhow::Result<()> {
    let bytes = serde_json::to_vec_pretty(payload)?;
    write_atomic_bytes(path, &bytes)
}

pub(crate) fn write_atomic_bytes(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    write_atomic_bytes_with_ops(
        path,
        bytes,
        |temp_path, data| std::fs::write(temp_path, data),
        |from, to| std::fs::rename(from, to),
    )
}

pub(crate) fn write_atomic_bytes_with_ops<W, R>(
    path: &Path,
    bytes: &[u8],
    mut write_fn: W,
    mut rename_fn: R,
) -> anyhow::Result<()>
where
    W: FnMut(&Path, &[u8]) -> std::io::Result<()>,
    R: FnMut(&Path, &Path) -> std::io::Result<()>,
{
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let seq = TEMP_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("artifact");
    let temp_name = format!(".{file_name}.{}.{}.tmp", std::process::id(), seq);
    let temp_path = path.with_file_name(temp_name);
    if let Err(err) = write_fn(&temp_path, bytes) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(err.into());
    }
    if let Err(err) = rename_fn(&temp_path, path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(err.into());
    }
    Ok(())
}

pub fn read_selection_json(path: &Path) -> anyhow::Result<Value> {
    let bytes = std::fs::read(path)?;
    Ok(serde_json::from_slice(&bytes)?)
}

pub fn artifact_key_for_run(pick_date: NaiveDate, intraday: bool) -> String {
    if intraday {
        format!("{}.intraday", pick_date.format("%Y-%m-%d"))
    } else {
        pick_date.format("%Y-%m-%d").to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn atomic_write_cleans_up_temp_file_and_preserves_target_on_partial_write_error() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("ranked.json");
        std::fs::write(&target, b"original-v1").unwrap();

        let mut observed_temp = None;
        let rename_called = AtomicBool::new(false);
        let err = write_atomic_bytes_with_ops(
            &target,
            b"new-v2",
            |temp_path, _bytes| {
                std::fs::write(temp_path, b"partial-corrupt")?;
                assert!(temp_path.exists());
                observed_temp = Some(temp_path.to_path_buf());
                Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "simulated disk full",
                ))
            },
            |_from, _to| {
                rename_called.store(true, Ordering::SeqCst);
                Ok(())
            },
        )
        .unwrap_err();

        assert!(err.to_string().contains("simulated disk full"));
        assert!(!rename_called.load(Ordering::SeqCst));
        let temp_path = observed_temp.expect("temp file path should be passed to write_fn");
        assert!(
            !temp_path.exists(),
            "temp file must be removed after write error"
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"original-v1");
        let entries: Vec<String> = std::fs::read_dir(root.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["ranked.json"]);
    }

    #[test]
    fn atomic_write_cleans_up_temp_file_and_preserves_target_on_rename_error() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("ranked.json");
        std::fs::write(&target, b"original-v1").unwrap();

        let mut observed_temp = None;
        let err = write_atomic_bytes_with_ops(
            &target,
            b"new-v2",
            |temp_path, bytes| {
                std::fs::write(temp_path, bytes)?;
                observed_temp = Some(temp_path.to_path_buf());
                Ok(())
            },
            |from, _to| {
                assert!(from.exists());
                assert_eq!(std::fs::read(from)?, b"new-v2");
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "simulated rename failure",
                ))
            },
        )
        .unwrap_err();

        assert!(err.to_string().contains("simulated rename failure"));
        let temp_path = observed_temp.expect("temp file path should be created before rename");
        assert!(
            !temp_path.exists(),
            "temp file must be removed after rename error"
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"original-v1");
        let entries: Vec<String> = std::fs::read_dir(root.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["ranked.json"]);
    }
}
