use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Serialize;

#[cfg(test)]
use crate::engine::artifacts::write_atomic_bytes_with_ops;
use crate::engine::artifacts::{sha256_bytes_hex, write_atomic_bytes};
use crate::factors::types::{FactorRow, FactorValue};
use crate::model::{DbDataGap, Method};

pub const FACTOR_ARTIFACT_VERSION: u32 = 2;
pub const FACTOR_LIBRARY_VERSION: &str = "rust-factor-library-v13";
pub(crate) const SW_L2_MEMBERSHIP_SOURCE: &str = "index_sw_member";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactorRunSnapshot {
    pub path: PathBuf,
    pub relative_path: String,
    pub sha256: String,
}

pub fn factor_artifact_dir(runtime_root: &Path, method: Method, artifact_key: &str) -> PathBuf {
    runtime_root
        .join("factors")
        .join(format!("{}.{}", artifact_key, method.as_str()))
}

pub fn factor_run_snapshots_dir(
    runtime_root: &Path,
    method: Method,
    artifact_key: &str,
) -> PathBuf {
    factor_artifact_dir(runtime_root, method, artifact_key).join("runs")
}

pub fn validate_run_id(run_id: &str) -> anyhow::Result<()> {
    if run_id.is_empty()
        || run_id.starts_with('.')
        || run_id.contains("..")
        || !run_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
    {
        anyhow::bail!("invalid run_id: {run_id:?}");
    }
    Ok(())
}

pub struct FactorArtifactWriter<'a> {
    runtime_root: &'a Path,
    method: Method,
    artifact_key: &'a str,
}

impl<'a> FactorArtifactWriter<'a> {
    pub fn new(runtime_root: &'a Path, method: Method, artifact_key: &'a str) -> Self {
        Self {
            runtime_root,
            method,
            artifact_key,
        }
    }

    pub fn write(
        &self,
        rows: &[FactorRow],
        candidate_artifact: Option<&Path>,
    ) -> anyhow::Result<PathBuf> {
        self.write_with_db_data_gaps(rows, candidate_artifact, &BTreeMap::new())
    }

    pub fn write_with_db_data_gaps(
        &self,
        rows: &[FactorRow],
        candidate_artifact: Option<&Path>,
        db_data_gaps: &BTreeMap<String, DbDataGap>,
    ) -> anyhow::Result<PathBuf> {
        let dir = factor_artifact_dir(self.runtime_root, self.method, self.artifact_key);
        std::fs::create_dir_all(&dir)?;
        let factors_path = dir.join("factors.json");
        let manifest_path = dir.join("manifest.json");
        let sorted_rows = SortedFactorRows(
            rows.iter()
                .map(|row| SortedFactorRow {
                    code: &row.code,
                    diagnostics: &row.diagnostics,
                    factors: &row.factors,
                    method: row.method,
                })
                .collect(),
        );
        write_pretty_json_file(
            &factors_path,
            &FactorArtifactFile {
                artifact_key: self.artifact_key,
                artifact_version: FACTOR_ARTIFACT_VERSION,
                factor_library_version: FACTOR_LIBRARY_VERSION,
                method: self.method.as_str(),
                run_id: None,
                rows: sorted_rows,
            },
        )?;

        // Flattening this one-entry map keeps non-empty gaps in their historical last-field position.
        let db_data_gaps = if db_data_gaps.is_empty() {
            BTreeMap::new()
        } else {
            BTreeMap::from([("db_data_gaps", db_data_gaps)])
        };
        let membership_sources = BTreeMap::from([("sw_l2", SW_L2_MEMBERSHIP_SOURCE)]);
        write_pretty_json_file(
            &manifest_path,
            &FactorArtifactManifestFile {
                fields: FactorArtifactManifestFields {
                    artifact_key: self.artifact_key,
                    artifact_version: FACTOR_ARTIFACT_VERSION,
                    candidate_artifact: candidate_artifact
                        .map(|path| path.to_string_lossy().into_owned()),
                    factor_library_version: FACTOR_LIBRARY_VERSION,
                    factor_source: "rust_factor_library",
                    membership_sources,
                    method: self.method.as_str(),
                    row_count: rows.len(),
                },
                tail: FactorArtifactManifestTail { db_data_gaps },
            },
        )?;
        Ok(dir)
    }

    /// 原子写出绑定到单次 `run_id` 的不可变因子快照，避免被并发 `screen --export-factors` 覆盖。
    pub fn write_run_snapshot(
        &self,
        run_id: &str,
        rows: &[FactorRow],
    ) -> anyhow::Result<FactorRunSnapshot> {
        validate_run_id(run_id)?;
        let runs_dir = factor_run_snapshots_dir(self.runtime_root, self.method, self.artifact_key);
        std::fs::create_dir_all(&runs_dir)?;
        let file_name = format!("{run_id}.factors.json");
        let path = runs_dir.join(&file_name);
        let sorted_rows = SortedFactorRows(
            rows.iter()
                .map(|row| SortedFactorRow {
                    code: &row.code,
                    diagnostics: &row.diagnostics,
                    factors: &row.factors,
                    method: row.method,
                })
                .collect(),
        );
        let sha256 = write_pretty_json_file(
            &path,
            &FactorArtifactFile {
                artifact_key: self.artifact_key,
                artifact_version: FACTOR_ARTIFACT_VERSION,
                factor_library_version: FACTOR_LIBRARY_VERSION,
                method: self.method.as_str(),
                run_id: Some(run_id),
                rows: sorted_rows,
            },
        )?;
        let relative_path = format!(
            "factors/{}.{}/runs/{file_name}",
            self.artifact_key,
            self.method.as_str()
        );
        Ok(FactorRunSnapshot {
            path,
            relative_path,
            sha256,
        })
    }

    /// 在最终批次清单发布后，清理同一日期方法下已被替代的旧 `run_id` 因子快照。
    pub fn prune_superseded_run_snapshots(&self, active_run_id: &str) -> anyhow::Result<usize> {
        validate_run_id(active_run_id)?;
        let runs_dir = factor_run_snapshots_dir(self.runtime_root, self.method, self.artifact_key);
        if !runs_dir.exists() {
            return Ok(0);
        }
        let active_name = format!("{active_run_id}.factors.json");
        let mut removed = 0;
        for entry in std::fs::read_dir(&runs_dir)? {
            let path = entry?.path();
            let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
                continue;
            };
            if name == active_name || !name.ends_with(".factors.json") {
                continue;
            }
            if path.is_file() {
                std::fs::remove_file(&path)?;
                removed += 1;
            }
        }
        Ok(removed)
    }
}

pub fn write_factor_artifact(
    runtime_root: &Path,
    method: Method,
    artifact_key: &str,
    rows: &[FactorRow],
    candidate_artifact: Option<&Path>,
) -> anyhow::Result<PathBuf> {
    FactorArtifactWriter::new(runtime_root, method, artifact_key).write(rows, candidate_artifact)
}

pub fn write_factor_artifact_with_db_data_gaps(
    runtime_root: &Path,
    method: Method,
    artifact_key: &str,
    rows: &[FactorRow],
    candidate_artifact: Option<&Path>,
    db_data_gaps: &BTreeMap<String, DbDataGap>,
) -> anyhow::Result<PathBuf> {
    FactorArtifactWriter::new(runtime_root, method, artifact_key).write_with_db_data_gaps(
        rows,
        candidate_artifact,
        db_data_gaps,
    )
}

fn write_pretty_json_file<T: Serialize>(path: &Path, value: &T) -> anyhow::Result<String> {
    let mut bytes = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"  ");
    let mut serializer = serde_json::Serializer::with_formatter(&mut bytes, formatter);
    value.serialize(&mut serializer)?;
    write_atomic_bytes(path, &bytes)?;
    Ok(sha256_bytes_hex(&bytes))
}

#[derive(Serialize)]
struct FactorArtifactFile<'a> {
    artifact_key: &'a str,
    artifact_version: u32,
    factor_library_version: &'static str,
    method: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    run_id: Option<&'a str>,
    rows: SortedFactorRows<'a>,
}

#[derive(Serialize)]
struct FactorArtifactManifestFile<'a> {
    #[serde(flatten)]
    fields: FactorArtifactManifestFields<'a>,
    #[serde(flatten)]
    tail: FactorArtifactManifestTail<'a>,
}

#[derive(Serialize)]
struct FactorArtifactManifestFields<'a> {
    artifact_key: &'a str,
    artifact_version: u32,
    candidate_artifact: Option<String>,
    factor_library_version: &'static str,
    factor_source: &'static str,
    membership_sources: BTreeMap<&'static str, &'static str>,
    method: &'a str,
    row_count: usize,
}

#[derive(Serialize)]
struct FactorArtifactManifestTail<'a> {
    #[serde(flatten, skip_serializing_if = "BTreeMap::is_empty")]
    db_data_gaps: BTreeMap<&'static str, &'a BTreeMap<String, DbDataGap>>,
}

#[derive(Serialize)]
struct SortedFactorRows<'a>(Vec<SortedFactorRow<'a>>);

#[derive(Serialize)]
struct SortedFactorRow<'a> {
    code: &'a str,
    diagnostics: &'a BTreeMap<String, serde_json::Value>,
    factors: &'a BTreeMap<String, FactorValue>,
    method: Method,
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::factors::types::{FactorRow, FactorValue};
    use crate::model::{DbDataGap, Method};

    use super::*;

    fn test_rows() -> Vec<FactorRow> {
        let mut row = FactorRow::new("000001.SZ", Method::B2);
        row.factors
            .insert("close".to_string(), FactorValue::Number(12.34));
        row.factors.insert(
            "signal".to_string(),
            FactorValue::Category("B2".to_string()),
        );
        row.diagnostics.insert(
            "factor_source".to_string(),
            serde_json::Value::String("rust_factor_library".to_string()),
        );
        vec![row]
    }

    #[test]
    fn artifact_json_preserves_exact_field_order_with_empty_db_data_gaps() {
        let temp = tempfile::tempdir().unwrap();
        let rows = test_rows();
        let dir = FactorArtifactWriter::new(temp.path(), Method::B2, "2026-06-23")
            .write(&rows, None)
            .unwrap();

        let factors = std::fs::read_to_string(dir.join("factors.json")).unwrap();
        let manifest = std::fs::read_to_string(dir.join("manifest.json")).unwrap();

        assert_eq!(
            factors,
            concat!(
                "{\n",
                "  \"artifact_key\": \"2026-06-23\",\n",
                "  \"artifact_version\": 2,\n",
                "  \"factor_library_version\": \"rust-factor-library-v13\",\n",
                "  \"method\": \"b2\",\n",
                "  \"rows\": [\n",
                "    {\n",
                "      \"code\": \"000001.SZ\",\n",
                "      \"diagnostics\": {\n",
                "        \"factor_source\": \"rust_factor_library\"\n",
                "      },\n",
                "      \"factors\": {\n",
                "        \"close\": 12.34,\n",
                "        \"signal\": \"B2\"\n",
                "      },\n",
                "      \"method\": \"b2\"\n",
                "    }\n",
                "  ]\n",
                "}"
            )
        );
        assert_eq!(
            manifest,
            concat!(
                "{\n",
                "  \"artifact_key\": \"2026-06-23\",\n",
                "  \"artifact_version\": 2,\n",
                "  \"candidate_artifact\": null,\n",
                "  \"factor_library_version\": \"rust-factor-library-v13\",\n",
                "  \"factor_source\": \"rust_factor_library\",\n",
                "  \"membership_sources\": {\n",
                "    \"sw_l2\": \"index_sw_member\"\n",
                "  },\n",
                "  \"method\": \"b2\",\n",
                "  \"row_count\": 1\n",
                "}"
            )
        );
    }

    #[test]
    fn artifact_json_preserves_exact_field_order_with_db_data_gaps() {
        let temp = tempfile::tempdir().unwrap();
        let rows = test_rows();
        let db_data_gaps = BTreeMap::from([("sw_l2".to_string(), DbDataGap::missing_rows(10, 0))]);
        let dir = FactorArtifactWriter::new(temp.path(), Method::B2, "2026-06-23")
            .write_with_db_data_gaps(&rows, None, &db_data_gaps)
            .unwrap();

        let factors = std::fs::read_to_string(dir.join("factors.json")).unwrap();
        let manifest = std::fs::read_to_string(dir.join("manifest.json")).unwrap();

        assert_eq!(factors, FACTORS_JSON);
        assert_eq!(
            manifest,
            concat!(
                "{\n",
                "  \"artifact_key\": \"2026-06-23\",\n",
                "  \"artifact_version\": 2,\n",
                "  \"candidate_artifact\": null,\n",
                "  \"factor_library_version\": \"rust-factor-library-v13\",\n",
                "  \"factor_source\": \"rust_factor_library\",\n",
                "  \"membership_sources\": {\n",
                "    \"sw_l2\": \"index_sw_member\"\n",
                "  },\n",
                "  \"method\": \"b2\",\n",
                "  \"row_count\": 1,\n",
                "  \"db_data_gaps\": {\n",
                "    \"sw_l2\": {\n",
                "      \"reason\": \"missing_rows\",\n",
                "      \"expected_rows\": 10,\n",
                "      \"actual_rows\": 0\n",
                "    }\n",
                "  }\n",
                "}"
            )
        );
    }

    const FACTORS_JSON: &str = concat!(
        "{\n",
        "  \"artifact_key\": \"2026-06-23\",\n",
        "  \"artifact_version\": 2,\n",
        "  \"factor_library_version\": \"rust-factor-library-v13\",\n",
        "  \"method\": \"b2\",\n",
        "  \"rows\": [\n",
        "    {\n",
        "      \"code\": \"000001.SZ\",\n",
        "      \"diagnostics\": {\n",
        "        \"factor_source\": \"rust_factor_library\"\n",
        "      },\n",
        "      \"factors\": {\n",
        "        \"close\": 12.34,\n",
        "        \"signal\": \"B2\"\n",
        "      },\n",
        "      \"method\": \"b2\"\n",
        "    }\n",
        "  ]\n",
        "}"
    );

    #[test]
    fn atomic_factor_write_preserves_existing_file_and_cleans_temp_on_write_error() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("factors.json");
        std::fs::write(&target, b"original-factors").unwrap();

        let mut observed_temp = None;
        let err = write_atomic_bytes_with_ops(
            &target,
            b"new-factors",
            |temp_path, _bytes| {
                std::fs::write(temp_path, b"partial-corrupt")?;
                observed_temp = Some(temp_path.to_path_buf());
                Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "simulated write failure",
                ))
            },
            |_from, _to| panic!("rename must not run after write error"),
        )
        .unwrap_err();

        assert!(err.to_string().contains("simulated write failure"));
        assert!(!observed_temp.unwrap().exists());
        assert_eq!(std::fs::read(&target).unwrap(), b"original-factors");
    }

    #[test]
    fn atomic_factor_write_preserves_existing_file_and_cleans_temp_on_rename_error() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("factors.json");
        std::fs::write(&target, b"original-factors").unwrap();

        let mut observed_temp = None;
        let err = write_atomic_bytes_with_ops(
            &target,
            b"new-factors",
            |temp_path, bytes| {
                std::fs::write(temp_path, bytes)?;
                observed_temp = Some(temp_path.to_path_buf());
                Ok(())
            },
            |_from, _to| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "simulated rename failure",
                ))
            },
        )
        .unwrap_err();

        assert!(err.to_string().contains("simulated rename failure"));
        assert!(!observed_temp.unwrap().exists());
        assert_eq!(std::fs::read(&target).unwrap(), b"original-factors");
    }

    #[test]
    fn run_snapshot_is_isolated_from_main_factors_overwrite_and_prunes_superseded_runs() {
        let temp = tempfile::tempdir().unwrap();
        let writer = FactorArtifactWriter::new(temp.path(), Method::Pbm, "2026-12-04");
        let rows_run_1 = test_rows();
        let mut rows_screen_overwrite = test_rows();
        rows_screen_overwrite[0]
            .factors
            .insert("close".to_string(), FactorValue::Number(99.99));

        let snap_1 = writer
            .write_run_snapshot("20261204T093000000Z-aaaa1111", &rows_run_1)
            .unwrap();
        assert_eq!(
            snap_1.relative_path,
            "factors/2026-12-04.pbm/runs/20261204T093000000Z-aaaa1111.factors.json"
        );
        assert!(snap_1.path.exists());
        assert_eq!(
            crate::engine::artifacts::sha256_file_hex(&snap_1.path).unwrap(),
            snap_1.sha256
        );
        let snap_json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&snap_1.path).unwrap()).unwrap();
        assert_eq!(snap_json["run_id"], "20261204T093000000Z-aaaa1111");
        assert_eq!(snap_json["rows"][0]["factors"]["close"], 12.34);

        // Simulated concurrent `screen --export-factors` overwriting main factors.json
        writer.write(&rows_screen_overwrite, None).unwrap();
        let main_json: serde_json::Value = serde_json::from_slice(
            &std::fs::read(
                factor_artifact_dir(temp.path(), Method::Pbm, "2026-12-04").join("factors.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(main_json["rows"][0]["factors"]["close"], 99.99);
        // Run snapshot remains completely intact with original sha256
        assert_eq!(
            crate::engine::artifacts::sha256_file_hex(&snap_1.path).unwrap(),
            snap_1.sha256
        );

        // Second run snapshot + prune supersedes only snap_1
        let snap_2 = writer
            .write_run_snapshot("20261204T093500000Z-bbbb2222", &rows_screen_overwrite)
            .unwrap();
        let pruned = writer
            .prune_superseded_run_snapshots("20261204T093500000Z-bbbb2222")
            .unwrap();
        assert_eq!(pruned, 1);
        assert!(!snap_1.path.exists());
        assert!(snap_2.path.exists());

        // Reject unsafe run_id containing path separators or traversal
        assert!(writer.write_run_snapshot("../escape", &rows_run_1).is_err());
        assert!(writer.write_run_snapshot("", &rows_run_1).is_err());
    }
}
