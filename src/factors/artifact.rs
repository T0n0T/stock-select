use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::factors::types::{FactorRow, FactorValue};
use crate::model::{DbDataGap, Method};

pub const FACTOR_ARTIFACT_VERSION: u32 = 2;
pub const FACTOR_LIBRARY_VERSION: &str = "rust-factor-library-v13";
pub(crate) const SW_L2_MEMBERSHIP_SOURCE: &str = "index_sw_member";

pub fn factor_artifact_dir(runtime_root: &Path, method: Method, artifact_key: &str) -> PathBuf {
    runtime_root
        .join("factors")
        .join(format!("{}.{}", artifact_key, method.as_str()))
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

fn write_pretty_json_file<T: Serialize>(path: &Path, value: &T) -> anyhow::Result<()> {
    let file = File::create(path)?;
    let writer = BufWriter::new(file);
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"  ");
    let mut serializer = serde_json::Serializer::with_formatter(writer, formatter);
    value.serialize(&mut serializer)?;
    serializer.into_inner().flush()?;
    Ok(())
}

#[derive(Serialize)]
struct FactorArtifactFile<'a> {
    artifact_key: &'a str,
    artifact_version: u32,
    factor_library_version: &'static str,
    method: &'a str,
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
}
