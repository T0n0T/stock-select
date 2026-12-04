use std::path::{Path, PathBuf};

use chrono::NaiveDate;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::cache::PREPARED_CACHE_SCHEMA_VERSION;
use crate::factors::artifact::FACTOR_LIBRARY_VERSION;
use crate::model::Method;

pub const SELECTION_ARTIFACT_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactProvenance {
    pub factor_library_version: String,
    pub prepared_schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_sha256: Option<String>,
}

impl ArtifactProvenance {
    pub fn current(model_sha256: Option<String>) -> Self {
        Self {
            factor_library_version: FACTOR_LIBRARY_VERSION.to_string(),
            prepared_schema_version: PREPARED_CACHE_SCHEMA_VERSION,
            model_sha256,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactEnvelope<T> {
    pub schema_version: u32,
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
            method: method.as_str().to_string(),
            artifact_key: artifact_key.into(),
            provenance,
            body,
        }
    }
}

pub fn sha256_file_hex(path: &Path) -> anyhow::Result<String> {
    let bytes = std::fs::read(path)?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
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

    pub fn read_validated<T: DeserializeOwned>(
        &self,
        path: &Path,
        expected_max_schema: u32,
    ) -> anyhow::Result<T> {
        let value = read_selection_json(path)?;
        if let Some(version) = value.get("schema_version").and_then(Value::as_u64)
            && version > u64::from(expected_max_schema)
        {
            anyhow::bail!(
                "unsupported artifact schema_version {version} (max supported {expected_max_schema}) in {}",
                path.display()
            );
        }
        Ok(serde_json::from_value(value)?)
    }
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

pub fn write_selection_json<T: Serialize>(path: &Path, payload: &T) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp_path = path.with_extension("json.tmp");
    std::fs::write(&temp_path, serde_json::to_vec_pretty(payload)?)?;
    std::fs::rename(temp_path, path)?;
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
