use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::engine::artifacts::sha256_bytes_hex;
use crate::engine::preprocess::BatchPreprocessor;
use crate::engine::types::{FactorRow, FactorValue};
use crate::model::Method;

pub struct LightGbmRuntimeModel {
    booster: lightgbm3::Booster,
}

impl LightGbmRuntimeModel {
    pub fn from_file(path: &str) -> anyhow::Result<Self> {
        Ok(Self {
            booster: lightgbm3::Booster::from_file(path)?,
        })
    }

    pub fn from_bytes(bytes: &[u8]) -> anyhow::Result<Self> {
        let model_text = std::str::from_utf8(bytes)
            .map_err(|err| anyhow::anyhow!("LightGBM model file is not valid UTF-8: {err}"))?;
        anyhow::ensure!(
            !model_text.as_bytes().contains(&0),
            "LightGBM model text contains an interior NUL byte"
        );
        Ok(Self {
            booster: lightgbm3::Booster::from_string(model_text)?,
        })
    }

    pub fn num_features(&self) -> i32 {
        self.booster.num_features()
    }

    pub fn predict(&self, values: &[f64]) -> anyhow::Result<f64> {
        if values.is_empty() {
            anyhow::bail!("LightGBM feature vector is empty");
        }
        let prediction =
            self.booster
                .predict_with_params(values, values.len() as i32, true, "num_threads=1")?;
        prediction
            .first()
            .copied()
            .ok_or_else(|| anyhow::anyhow!("LightGBM returned no prediction"))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScoredRow {
    pub code: String,
    pub raw_score: f64,
    pub feature_vector: Option<BuiltFeatureVector>,
}

/// 批量排序模型抽象：统一隔离横截面预处理与模型格式实现（当前仅支持
/// `lightgbm_text` 与 `linear_json`，不引入未使用格式接口），避免 `engine/run.rs` 感知格式细节。
pub trait RankingModel {
    fn model_format(&self) -> &'static str;
    fn required_features(&self) -> &[String];
    fn metadata(&self) -> Option<&ModelFeatureMetadata> {
        None
    }
    fn model_sha256(&self) -> Option<&str> {
        None
    }
    fn score_batch(&self, rows: &[FactorRow]) -> anyhow::Result<Vec<ScoredRow>>;
}

pub const DEFAULT_MODEL_FORMAT: &str = "lightgbm_text";
pub const LINEAR_JSON_MODEL_FORMAT: &str = "linear_json";
pub const DEFAULT_MODEL_FILE: &str = "model.txt";
pub const DEFAULT_MODEL_PREPROCESS: &str = "none";

fn default_model_format() -> String {
    DEFAULT_MODEL_FORMAT.to_string()
}

fn default_model_file() -> String {
    DEFAULT_MODEL_FILE.to_string()
}

fn default_model_preprocess() -> String {
    DEFAULT_MODEL_PREPROCESS.to_string()
}

fn build_preprocessed_feature_batch(
    rows: &[FactorRow],
    metadata: &ModelFeatureMetadata,
    preprocessor: &BatchPreprocessor,
) -> anyhow::Result<Vec<BuiltFeatureVector>> {
    let mut vectors = Vec::with_capacity(rows.len());
    for row in rows {
        vectors.push(build_feature_vector(row, metadata)?);
    }
    preprocessor.transform_batch(&mut vectors, metadata.numeric_columns.len());
    Ok(vectors)
}

pub struct LightGbmModel {
    runtime_model: LightGbmRuntimeModel,
    metadata: ModelFeatureMetadata,
    preprocessor: BatchPreprocessor,
    model_sha256: String,
}

impl LightGbmModel {
    pub fn load(model_path: &Path, metadata_path: &Path) -> anyhow::Result<Self> {
        let metadata: ModelFeatureMetadata =
            serde_json::from_slice(&std::fs::read(metadata_path)?)?;
        Self::from_metadata(model_path, metadata)
    }

    pub fn from_metadata(
        model_path: &Path,
        metadata: ModelFeatureMetadata,
    ) -> anyhow::Result<Self> {
        let preprocessor = BatchPreprocessor::from_name(&metadata.preprocess)?;
        let bytes = std::fs::read(model_path)?;
        let model_sha256 = sha256_bytes_hex(&bytes);
        let runtime_model = LightGbmRuntimeModel::from_bytes(&bytes)?;
        Ok(Self {
            runtime_model,
            metadata,
            preprocessor,
            model_sha256,
        })
    }

    pub fn metadata(&self) -> &ModelFeatureMetadata {
        &self.metadata
    }
}

impl RankingModel for LightGbmModel {
    fn model_format(&self) -> &'static str {
        DEFAULT_MODEL_FORMAT
    }

    fn required_features(&self) -> &[String] {
        &self.metadata.feature_names
    }

    fn metadata(&self) -> Option<&ModelFeatureMetadata> {
        Some(&self.metadata)
    }

    fn model_sha256(&self) -> Option<&str> {
        Some(&self.model_sha256)
    }

    fn score_batch(&self, rows: &[FactorRow]) -> anyhow::Result<Vec<ScoredRow>> {
        let vectors = build_preprocessed_feature_batch(rows, &self.metadata, &self.preprocessor)?;
        let mut scored = Vec::with_capacity(rows.len());
        for (row, vector) in rows.iter().zip(vectors) {
            let raw_score = self.runtime_model.predict(&vector.values)?;
            scored.push(ScoredRow {
                code: row.code.clone(),
                raw_score,
                feature_vector: Some(vector),
            });
        }
        Ok(scored)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinearModelSpec {
    pub schema_version: u32,
    pub intercept: f64,
    pub feature_names: Vec<String>,
    pub weights: Vec<f64>,
    #[serde(default)]
    pub feature_means: Option<Vec<f64>>,
    #[serde(default)]
    pub feature_stds: Option<Vec<f64>>,
}

impl LinearModelSpec {
    pub fn validate(&self, metadata: &ModelFeatureMetadata) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.schema_version == 1,
            "unsupported linear_json schema_version: {}",
            self.schema_version
        );
        anyhow::ensure!(
            self.intercept.is_finite(),
            "linear_json intercept must be finite"
        );
        anyhow::ensure!(
            !self.feature_names.is_empty(),
            "linear_json feature_names cannot be empty"
        );
        anyhow::ensure!(
            self.weights.len() == self.feature_names.len(),
            "linear_json weights length ({}) does not match feature_names length ({})",
            self.weights.len(),
            self.feature_names.len()
        );
        anyhow::ensure!(
            self.weights.iter().all(|w| w.is_finite()),
            "linear_json weights must all be finite"
        );
        anyhow::ensure!(
            self.feature_names == metadata.feature_names,
            "linear_json feature_names do not match model_metadata.json feature_names"
        );
        match (&self.feature_means, &self.feature_stds) {
            (Some(means), Some(stds)) => {
                anyhow::ensure!(
                    means.len() == self.weights.len() && stds.len() == self.weights.len(),
                    "linear_json feature_means/feature_stds length must match weights"
                );
                anyhow::ensure!(
                    means.iter().all(|v| v.is_finite())
                        && stds.iter().all(|v| v.is_finite() && *v > 0.0),
                    "linear_json feature_means must be finite and feature_stds must be positive finite"
                );
            }
            (None, None) => {}
            _ => anyhow::bail!(
                "linear_json feature_means and feature_stds must be provided together"
            ),
        }
        Ok(())
    }
}

pub struct LinearRankModel {
    spec: LinearModelSpec,
    metadata: ModelFeatureMetadata,
    preprocessor: BatchPreprocessor,
    model_sha256: String,
}

impl LinearRankModel {
    pub fn load(model_path: &Path, metadata_path: &Path) -> anyhow::Result<Self> {
        let metadata: ModelFeatureMetadata =
            serde_json::from_slice(&std::fs::read(metadata_path)?)?;
        Self::from_metadata(model_path, metadata)
    }

    pub fn from_metadata(
        model_path: &Path,
        metadata: ModelFeatureMetadata,
    ) -> anyhow::Result<Self> {
        let preprocessor = BatchPreprocessor::from_name(&metadata.preprocess)?;
        let bytes = std::fs::read(model_path)?;
        let model_sha256 = sha256_bytes_hex(&bytes);
        let spec: LinearModelSpec = serde_json::from_slice(&bytes)?;
        spec.validate(&metadata)?;
        Ok(Self {
            spec,
            metadata,
            preprocessor,
            model_sha256,
        })
    }

    fn predict_values(&self, values: &[f64]) -> f64 {
        let mut score = self.spec.intercept;
        match (&self.spec.feature_means, &self.spec.feature_stds) {
            (Some(means), Some(stds)) => {
                for (((&x, &w), &m), &s) in
                    values.iter().zip(&self.spec.weights).zip(means).zip(stds)
                {
                    let x = if x.is_finite() { x } else { 0.0 };
                    score += ((x - m) / s) * w;
                }
            }
            _ => {
                for (&x, &w) in values.iter().zip(&self.spec.weights) {
                    let x = if x.is_finite() { x } else { 0.0 };
                    score += x * w;
                }
            }
        }
        score
    }
}

impl RankingModel for LinearRankModel {
    fn model_format(&self) -> &'static str {
        LINEAR_JSON_MODEL_FORMAT
    }

    fn required_features(&self) -> &[String] {
        &self.metadata.feature_names
    }

    fn metadata(&self) -> Option<&ModelFeatureMetadata> {
        Some(&self.metadata)
    }

    fn model_sha256(&self) -> Option<&str> {
        Some(&self.model_sha256)
    }

    fn score_batch(&self, rows: &[FactorRow]) -> anyhow::Result<Vec<ScoredRow>> {
        let vectors = build_preprocessed_feature_batch(rows, &self.metadata, &self.preprocessor)?;
        let mut scored = Vec::with_capacity(rows.len());
        for (row, vector) in rows.iter().zip(vectors) {
            let raw_score = self.predict_values(&vector.values);
            scored.push(ScoredRow {
                code: row.code.clone(),
                raw_score,
                feature_vector: Some(vector),
            });
        }
        Ok(scored)
    }
}

/// Format-dispatching model loader. Defaults missing `model_format`/`model_file`
/// fields to `lightgbm_text` + `model.txt` for backward compatibility.
pub struct ModelRegistry;

impl ModelRegistry {
    pub fn load_from_paths(
        model_path: &Path,
        metadata_path: &Path,
    ) -> anyhow::Result<Box<dyn RankingModel>> {
        let metadata: ModelFeatureMetadata =
            serde_json::from_slice(&std::fs::read(metadata_path)?)?;
        match metadata.model_format.as_str() {
            DEFAULT_MODEL_FORMAT => Ok(Box::new(LightGbmModel::from_metadata(
                model_path, metadata,
            )?)),
            LINEAR_JSON_MODEL_FORMAT => Ok(Box::new(LinearRankModel::from_metadata(
                model_path, metadata,
            )?)),
            other => anyhow::bail!("unsupported model_format: {other}"),
        }
    }

    pub fn load_dir(model_dir: &Path) -> anyhow::Result<Box<dyn RankingModel>> {
        let metadata_path = model_dir.join("model_metadata.json");
        let metadata: ModelFeatureMetadata =
            serde_json::from_slice(&std::fs::read(&metadata_path)?)?;
        let model_path = Self::resolve_model_file(model_dir)?;
        match metadata.model_format.as_str() {
            DEFAULT_MODEL_FORMAT => Ok(Box::new(LightGbmModel::from_metadata(
                &model_path,
                metadata,
            )?)),
            LINEAR_JSON_MODEL_FORMAT => Ok(Box::new(LinearRankModel::from_metadata(
                &model_path,
                metadata,
            )?)),
            other => anyhow::bail!("unsupported model_format: {other}"),
        }
    }

    pub fn resolve_model_file(model_dir: &Path) -> anyhow::Result<PathBuf> {
        let metadata_path = model_dir.join("model_metadata.json");
        if !metadata_path.is_file() {
            return Ok(model_dir.join(DEFAULT_MODEL_FILE));
        }
        let metadata: Value = serde_json::from_slice(&std::fs::read(&metadata_path)?)?;
        let model_file = metadata
            .get("model_file")
            .and_then(|value| (!value.is_null()).then_some(value))
            .map(|value| {
                value.as_str().ok_or_else(|| {
                    anyhow::anyhow!("model_metadata.json model_file must be a string")
                })
            })
            .transpose()?
            .unwrap_or(DEFAULT_MODEL_FILE);
        let relative = Path::new(model_file);
        anyhow::ensure!(
            !model_file.trim().is_empty(),
            "model_metadata.json model_file cannot be empty"
        );
        anyhow::ensure!(
            !relative.is_absolute()
                && !relative
                    .components()
                    .any(|component| matches!(component, std::path::Component::ParentDir)),
            "model_metadata.json model_file must be a relative path without parent traversal"
        );
        Ok(model_dir.join(relative))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedMethodModelArtifacts {
    pub model_path: Option<PathBuf>,
    pub metadata_path: Option<PathBuf>,
    pub model_dir: Option<PathBuf>,
    pub routing_path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct ModelRoutingState {
    #[serde(default)]
    eod: ModelModeState,
    #[serde(default)]
    intraday: ModelModeState,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct ModelModeState {
    #[serde(default = "default_model_status")]
    status: String,
    #[serde(default)]
    model_dir: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

impl Default for ModelModeState {
    fn default() -> Self {
        Self {
            status: default_model_status(),
            model_dir: None,
            reason: None,
        }
    }
}

fn default_model_status() -> String {
    "ready".to_string()
}

pub fn default_model_dir(method: Method) -> Option<&'static str> {
    match method {
        Method::B2 => Some("models/b2"),
        Method::Scm => Some("models/scm"),
        Method::Pbm => Some("models/pbm"),
    }
}

pub fn resolve_method_model_artifacts(
    method: Method,
    runtime_root: &Path,
) -> anyhow::Result<ResolvedMethodModelArtifacts> {
    resolve_method_model_artifacts_for_mode(method, runtime_root, false)
}

pub fn resolve_method_model_artifacts_for_mode(
    method: Method,
    runtime_root: &Path,
    intraday: bool,
) -> anyhow::Result<ResolvedMethodModelArtifacts> {
    resolve_method_model_artifacts_for_mode_with_overrides(
        method,
        runtime_root,
        intraday,
        None,
        None,
    )
}

pub fn resolve_method_model_artifacts_with_overrides(
    method: Method,
    runtime_root: &Path,
    override_model_path: Option<&Path>,
    override_metadata_path: Option<&Path>,
) -> anyhow::Result<ResolvedMethodModelArtifacts> {
    resolve_method_model_artifacts_for_mode_with_overrides(
        method,
        runtime_root,
        false,
        override_model_path,
        override_metadata_path,
    )
}

pub fn resolve_method_model_artifacts_for_mode_with_overrides(
    method: Method,
    runtime_root: &Path,
    intraday: bool,
    override_model_path: Option<&Path>,
    override_metadata_path: Option<&Path>,
) -> anyhow::Result<ResolvedMethodModelArtifacts> {
    match (override_model_path, override_metadata_path) {
        (Some(model_path), Some(metadata_path)) => {
            return Ok(ResolvedMethodModelArtifacts {
                model_path: Some(model_path.to_path_buf()),
                metadata_path: Some(metadata_path.to_path_buf()),
                model_dir: None,
                routing_path: None,
            });
        }
        (None, None) => {}
        _ => anyhow::bail!(
            "--model-path and --model-feature-metadata-path must be provided together"
        ),
    }
    let default_model_dir = default_model_dir(method)
        .ok_or_else(|| anyhow::anyhow!("method has no default model dir"))?;
    let model_dir = resolve_model_dir_for_mode(method, runtime_root, default_model_dir, intraday)?;
    resolve_complete_model_dir(method, &model_dir)
}

pub fn resolve_method_model_artifacts_for_route<'a, I>(
    method: Method,
    runtime_root: &Path,
    intraday: bool,
    route_values: I,
) -> anyhow::Result<ResolvedMethodModelArtifacts>
where
    I: IntoIterator<Item = (&'a str, Option<&'a str>)>,
{
    let default_model_dir = default_model_dir(method)
        .ok_or_else(|| anyhow::anyhow!("method has no default model dir"))?;
    let model_dir = resolve_model_dir_for_mode(method, runtime_root, default_model_dir, intraday)?;
    let routing_path = model_dir.join("model_routing.json");
    if !routing_path.exists() {
        return resolve_complete_model_dir(method, &model_dir);
    }

    let manifest = read_model_routing_manifest(&routing_path)?;
    let mut context = BTreeMap::<String, Option<String>>::new();
    context.insert("intraday".to_string(), Some(intraday.to_string()));
    for (key, value) in route_values {
        context.insert(key.to_string(), value.map(str::to_string));
    }
    let model_key = select_routed_model_key(&manifest, &context);
    let relative_dir = manifest.models.get(model_key).ok_or_else(|| {
        anyhow::anyhow!(
            "model_routing.json selected unknown model '{model_key}' under {}",
            model_dir.display()
        )
    })?;
    resolve_complete_model_dir(method, &model_dir.join(relative_dir))
}

fn resolve_model_dir_for_mode(
    method: Method,
    runtime_root: &Path,
    default_model_dir: &str,
    intraday: bool,
) -> anyhow::Result<PathBuf> {
    let default_dir = runtime_root.join(default_model_dir);
    let state_path = default_dir.join("model_state.json");
    if !state_path.exists() {
        if intraday {
            anyhow::bail!(
                "WARNING: {} intraday model is not ready: intraday model state is missing under {}; publish an intraday model and update model_state.json before using --intraday",
                method.as_str(),
                state_path.display()
            );
        }
        return Ok(default_dir);
    }
    let state: ModelRoutingState = serde_json::from_slice(&std::fs::read(&state_path)?)?;
    let mode_state = if intraday {
        &state.intraday
    } else {
        &state.eod
    };
    if mode_state.status != "ready" {
        let reason = mode_state
            .reason
            .as_deref()
            .unwrap_or("model mode is not ready");
        anyhow::bail!(
            "WARNING: {} {} model is not ready: {reason}",
            method.as_str(),
            if intraday { "intraday" } else { "eod" }
        );
    }
    let dir = mode_state
        .model_dir
        .as_deref()
        .map(|path| runtime_root.join(path))
        .unwrap_or(default_dir);
    Ok(dir)
}

fn resolve_complete_model_dir(
    method: Method,
    model_dir: &Path,
) -> anyhow::Result<ResolvedMethodModelArtifacts> {
    let routing_path = model_dir.join("model_routing.json");
    if routing_path.exists() {
        let _manifest = read_model_routing_manifest(&routing_path)?;
        return Ok(ResolvedMethodModelArtifacts {
            model_path: None,
            metadata_path: None,
            model_dir: Some(model_dir.to_path_buf()),
            routing_path: Some(routing_path),
        });
    }

    let metadata_path = model_dir.join("model_metadata.json");
    let model_path = if metadata_path.is_file() {
        ModelRegistry::resolve_model_file(model_dir)?
    } else {
        model_dir.join(DEFAULT_MODEL_FILE)
    };
    let expected_model_file = model_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(DEFAULT_MODEL_FILE);
    match (model_path.is_file(), metadata_path.is_file()) {
        (true, true) => Ok(ResolvedMethodModelArtifacts {
            model_path: Some(model_path),
            metadata_path: Some(metadata_path),
            model_dir: Some(model_dir.to_path_buf()),
            routing_path: None,
        }),
        (false, false) => {
            anyhow::bail!(
                "missing default {} model artifacts under {}: expected {} and model_metadata.json",
                method.as_str(),
                model_dir.display(),
                expected_model_file
            )
        }
        _ => anyhow::bail!(
            "incomplete default {} model artifacts under {}: expected {} and model_metadata.json",
            method.as_str(),
            model_dir.display(),
            expected_model_file
        ),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ModelRoutingManifest {
    #[serde(default)]
    pub version: u64,
    pub default_model: String,
    #[serde(default)]
    pub models: BTreeMap<String, String>,
    #[serde(default)]
    pub routes: Vec<ModelRouteManifest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ModelRouteManifest {
    #[serde(default)]
    pub when: BTreeMap<String, Value>,
    pub model: String,
}

pub fn parse_model_routing_manifest(bytes: &[u8]) -> anyhow::Result<ModelRoutingManifest> {
    let manifest: ModelRoutingManifest = serde_json::from_slice(bytes)?;
    if manifest.default_model.is_empty() {
        anyhow::bail!("model_routing.json default_model cannot be empty");
    }
    if !manifest.models.contains_key(&manifest.default_model) {
        anyhow::bail!(
            "model_routing.json default_model '{}' is not listed in models",
            manifest.default_model
        );
    }
    for route in &manifest.routes {
        if !manifest.models.contains_key(&route.model) {
            anyhow::bail!(
                "model_routing.json route references unknown model '{}'",
                route.model
            );
        }
    }
    Ok(manifest)
}

pub fn read_model_routing_manifest(path: &Path) -> anyhow::Result<ModelRoutingManifest> {
    parse_model_routing_manifest(&std::fs::read(path)?)
}

pub fn select_routed_model_key<'a>(
    manifest: &'a ModelRoutingManifest,
    context: &BTreeMap<String, Option<String>>,
) -> &'a str {
    manifest
        .routes
        .iter()
        .find(|route| route_matches(route, context))
        .map(|route| route.model.as_str())
        .unwrap_or(manifest.default_model.as_str())
}

fn route_matches(route: &ModelRouteManifest, context: &BTreeMap<String, Option<String>>) -> bool {
    route
        .when
        .iter()
        .all(|(key, expected)| route_value_matches(context.get(key), expected))
}

fn route_value_matches(actual: Option<&Option<String>>, expected: &Value) -> bool {
    match expected {
        Value::Array(values) => values
            .iter()
            .any(|candidate| route_value_matches(actual, candidate)),
        Value::Null => actual.is_none_or(Option::is_none),
        Value::Bool(expected_bool) => actual
            .and_then(|value| value.as_deref())
            .is_some_and(|value| value == expected_bool.to_string()),
        Value::String(expected_string) => actual
            .and_then(|value| value.as_deref())
            .is_some_and(|value| value == expected_string),
        Value::Number(expected_number) => actual
            .and_then(|value| value.as_deref())
            .is_some_and(|value| value == expected_number.to_string()),
        Value::Object(_) => false,
    }
}

fn deserialize_string_or_default<'de, D>(
    deserializer: D,
    default_fn: fn() -> String,
) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(default_fn))
}

fn deserialize_model_format<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    deserialize_string_or_default(deserializer, default_model_format)
}

fn deserialize_model_file<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    deserialize_string_or_default(deserializer, default_model_file)
}

fn deserialize_model_preprocess<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    deserialize_string_or_default(deserializer, default_model_preprocess)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelFeatureMetadata {
    #[serde(
        default = "default_model_format",
        deserialize_with = "deserialize_model_format"
    )]
    pub model_format: String,
    #[serde(
        default = "default_model_file",
        deserialize_with = "deserialize_model_file"
    )]
    pub model_file: String,
    #[serde(
        default = "default_model_preprocess",
        deserialize_with = "deserialize_model_preprocess"
    )]
    pub preprocess: String,
    pub numeric_columns: Vec<String>,
    pub categorical_columns: Vec<String>,
    pub categorical_levels: BTreeMap<String, Vec<String>>,
    pub categorical_encoding: String,
    #[serde(default)]
    pub categorical_code_maps: BTreeMap<String, BTreeMap<String, i64>>,
    pub feature_names: Vec<String>,
}

impl Default for ModelFeatureMetadata {
    fn default() -> Self {
        Self {
            model_format: default_model_format(),
            model_file: default_model_file(),
            preprocess: default_model_preprocess(),
            numeric_columns: Vec::new(),
            categorical_columns: Vec::new(),
            categorical_levels: BTreeMap::new(),
            categorical_encoding: "one_hot".to_string(),
            categorical_code_maps: BTreeMap::new(),
            feature_names: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BuiltFeatureVector {
    pub feature_names: Vec<String>,
    pub values: Vec<f64>,
    pub missing_numeric_features: Vec<String>,
}

pub fn build_feature_vector(
    row: &FactorRow,
    metadata: &ModelFeatureMetadata,
) -> anyhow::Result<BuiltFeatureVector> {
    let mut values = Vec::new();
    let mut feature_names = Vec::new();
    let mut missing_numeric_features = Vec::new();

    for column in &metadata.numeric_columns {
        feature_names.push(column.clone());
        match row.factors.get(column) {
            Some(FactorValue::Number(value)) if value.is_finite() => values.push(*value),
            Some(FactorValue::Bool(value)) => values.push(if *value { 1.0 } else { 0.0 }),
            _ => {
                values.push(0.0);
                missing_numeric_features.push(column.clone());
            }
        }
    }

    for column in &metadata.categorical_columns {
        let current = match row.factors.get(column) {
            Some(FactorValue::Category(value)) => value.as_str(),
            Some(FactorValue::Bool(true)) => "true",
            Some(FactorValue::Bool(false)) => "false",
            _ => "unknown",
        };

        match metadata.categorical_encoding.as_str() {
            "one_hot" => {
                for level in metadata
                    .categorical_levels
                    .get(column)
                    .cloned()
                    .unwrap_or_default()
                {
                    feature_names.push(format!("{column}={level}"));
                    values.push(if current == level { 1.0 } else { 0.0 });
                }
            }
            "native" => {
                feature_names.push(column.clone());
                let code = metadata
                    .categorical_code_maps
                    .get(column)
                    .and_then(|code_map| code_map.get(current))
                    .copied()
                    .unwrap_or(-1);
                values.push(code as f64);
            }
            other => anyhow::bail!("unsupported categorical_encoding: {other}"),
        }
    }

    if metadata.feature_names != feature_names {
        anyhow::bail!("metadata feature_names do not match computed feature order");
    }

    Ok(BuiltFeatureVector {
        feature_names,
        values,
        missing_numeric_features,
    })
}
