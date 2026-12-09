use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use arrow::array::{Array, ArrayRef, BooleanArray, Date32Array, Float64Array, StringArray};
use arrow::datatypes::{DataType, Field, Schema, SchemaRef};
use arrow::record_batch::RecordBatch;
use bytes::Bytes;
use chrono::{Datelike, NaiveDate};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use parquet::arrow::{ArrowWriter, ProjectionMask};
use parquet::basic::Compression;
use parquet::file::metadata::KeyValue;
use parquet::file::properties::WriterProperties;
use parquet::file::reader::{FileReader, SerializedFileReader};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::factors::history::RAW_MARKET_AMOUNT_FACTOR;
use crate::factors::market_state::MarketStateByDateAccumulator;
use crate::factors::series::FactorList;
use crate::model::{DbDataGap, Method, PreparedDataset, PreparedRow, db_data_gap_warning_message};

pub const PREPARED_CACHE_ARTIFACT_VERSION: u32 = 1;
pub const PREPARED_CACHE_SCHEMA_VERSION: u32 = 21;
pub const DB_NATIVE_PREPARED_CACHE_SOURCE: &str = "stock-cache-db-native";
pub const LOCAL_DERIVED_PREPARED_CACHE_SOURCE: &str = "prepared-local-derived";
pub const DEFAULT_PREPARED_CACHE_RETENTION_LIMIT: usize = 30;
pub const PREPARED_CACHE_RETENTION_LIMIT_ENV: &str = "STOCK_SELECT_PREPARED_CACHE_LIMIT";
pub const MIN_DB_NATIVE_WINDOW_TRADING_DAYS: u32 = 235;
const DB_NATIVE_MACD_CALC_VERSION: &str = "macd_qfq_12_26_9_v1";
const DB_NATIVE_ROLLING_CALC_VERSION: &str = "rolling_qfq_v1";
const DB_NATIVE_CZSC_CALC_VERSION: &str = "czsc_structure_qfq_min6_r7_v1";
const DB_NATIVE_PRICE_BASIS_VERSION: &str = "asof_qfq_v1";
const DB_NATIVE_MONTHLY_MACD_HISTORY_VERSION: &str = "previous_completed_month_v1";
const PARQUET_MAGIC: &[u8; 4] = b"PAR1";
const PREPARED_CACHE_SNAPSHOT_ID_KEY: &str = "stock_select_snapshot_id";
const PREPARED_CACHE_BATCH_SIZE: usize = 4096;
const MAX_SNAPSHOT_OPEN_ATTEMPTS: usize = 3;

static WARNED_PREPARED_CACHE_GAPS: OnceLock<Mutex<BTreeSet<String>>> = OnceLock::new();
static TEMP_JSON_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn prepared_cache_start_date(end_date: NaiveDate) -> NaiveDate {
    date_years_before(end_date, 1)
}

fn date_years_before(date: NaiveDate, years: i32) -> NaiveDate {
    let target_year = date.year() - years;
    let mut day = date.day();
    loop {
        if let Some(value) = NaiveDate::from_ymd_opt(target_year, date.month(), day) {
            return value;
        }
        day -= 1;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedCachePaths {
    pub data_path: PathBuf,
    pub context_data_path: PathBuf,
    pub meta_path: PathBuf,
}

/// 面向单日选股路径的候选作用域 prepared 缓存加载结果。
///
/// 通过 Parquet 列裁剪与流式市场状态聚合，仅对目标候选股解码完整 `PreparedRow` 与
/// `db_factors`，同时保持全市场日度横截面统计、选股日市场状态与元数据/窗口校验语义
/// 与 [`load_prepared_dataset_for_mode`] 完全一致。
#[derive(Debug, Clone)]
pub struct PreparedSelectionCache {
    pub candidate_rows: Vec<PreparedRow>,
    pub market_state_by_date: BTreeMap<NaiveDate, FactorList>,
    pub pick_date_market_state: Option<String>,
    pub db_data_gaps: BTreeMap<String, DbDataGap>,
}

impl PreparedSelectionCache {
    pub fn from_prepared_dataset(
        dataset: &PreparedDataset,
        candidate_codes: &BTreeSet<String>,
        pick_date: NaiveDate,
    ) -> Self {
        let mut market_state_accumulator = MarketStateByDateAccumulator::new();
        let mut candidate_rows = Vec::new();
        for row in &dataset.rows {
            market_state_accumulator.observe_row(row);
            if candidate_codes.contains(row.ts_code.as_str()) {
                candidate_rows.push(row.clone());
            }
        }
        let pick_date_market_state = market_state_accumulator.market_state_for_date(pick_date);
        Self {
            candidate_rows,
            market_state_by_date: market_state_accumulator.finish(),
            pick_date_market_state,
            db_data_gaps: dataset.db_data_gaps.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreparedCacheMetadata {
    pub artifact_version: u32,
    pub method: String,
    pub shared_methods: Vec<String>,
    pub pick_date: NaiveDate,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    pub schema_version: u32,
    pub row_count: usize,
    pub symbol_count: usize,
    pub source_table: String,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub run_id: Option<String>,
    #[serde(default)]
    pub previous_trade_date: Option<NaiveDate>,
    #[serde(default)]
    pub compression: Option<String>,
    #[serde(default)]
    pub encoding: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_trading_days: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_start_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_end_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub calc_versions: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub membership_sources: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub db_data_gaps: BTreeMap<String, DbDataGap>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_context_file: Option<bool>,
}

pub fn prepared_cache_data_path(runtime_root: &Path, pick_date: NaiveDate) -> PathBuf {
    prepared_cache_paths(runtime_root, pick_date, false).data_path
}

pub fn prepared_cache_meta_path(runtime_root: &Path, pick_date: NaiveDate) -> PathBuf {
    prepared_cache_paths(runtime_root, pick_date, false).meta_path
}

pub fn prepared_cache_paths(
    runtime_root: &Path,
    pick_date: NaiveDate,
    intraday: bool,
) -> PreparedCachePaths {
    let suffix = if intraday { ".intraday" } else { "" };
    let base_name = format!("{}{}", pick_date.format("%Y-%m-%d"), suffix);
    let dir = runtime_root.join("prepared");
    PreparedCachePaths {
        data_path: dir.join(format!("{base_name}.parquet")),
        context_data_path: dir.join(format!("{base_name}.context.parquet")),
        meta_path: dir.join(format!("{base_name}.meta.json")),
    }
}

pub fn candidate_output_path(runtime_root: &Path, pick_date: NaiveDate, method: Method) -> PathBuf {
    runtime_root.join("candidates").join(format!(
        "{}.{}.json",
        pick_date.format("%Y-%m-%d"),
        method.as_str()
    ))
}

pub fn write_prepared_cache(
    runtime_root: &Path,
    method: Method,
    pick_date: NaiveDate,
    start_date: NaiveDate,
    end_date: NaiveDate,
    rows: &[PreparedRow],
) -> anyhow::Result<()> {
    write_prepared_cache_for_mode(
        runtime_root,
        method,
        pick_date,
        start_date,
        end_date,
        false,
        rows,
    )
}

pub fn write_db_native_prepared_cache(
    runtime_root: &Path,
    method: Method,
    pick_date: NaiveDate,
    start_date: NaiveDate,
    end_date: NaiveDate,
    window_trading_days: u32,
    rows: &[PreparedRow],
) -> anyhow::Result<()> {
    write_db_native_prepared_cache_parts(
        runtime_root,
        method,
        pick_date,
        start_date,
        end_date,
        window_trading_days,
        rows,
        &BTreeMap::new(),
    )
}

pub fn write_db_native_prepared_dataset(
    runtime_root: &Path,
    method: Method,
    pick_date: NaiveDate,
    start_date: NaiveDate,
    end_date: NaiveDate,
    window_trading_days: u32,
    dataset: &PreparedDataset,
) -> anyhow::Result<()> {
    write_db_native_prepared_cache_parts(
        runtime_root,
        method,
        pick_date,
        start_date,
        end_date,
        window_trading_days,
        &dataset.rows,
        &dataset.db_data_gaps,
    )
}

fn write_db_native_prepared_cache_parts(
    runtime_root: &Path,
    method: Method,
    pick_date: NaiveDate,
    start_date: NaiveDate,
    end_date: NaiveDate,
    window_trading_days: u32,
    rows: &[PreparedRow],
    db_data_gaps: &BTreeMap<String, DbDataGap>,
) -> anyhow::Result<()> {
    let paths = prepared_cache_paths(runtime_root, pick_date, false);
    let snapshot_id = next_prepared_cache_snapshot_id();
    let has_context_file = write_prepared_cache_files(
        &paths.data_path,
        &paths.context_data_path,
        end_date,
        rows,
        &snapshot_id,
    )?;
    let mut metadata = build_db_native_metadata(
        method,
        pick_date,
        start_date,
        end_date,
        window_trading_days,
        rows,
        db_data_gaps,
    );
    metadata.snapshot_id = Some(snapshot_id);
    metadata.has_context_file = Some(has_context_file);
    write_json(&paths.meta_path, &metadata)?;
    prune_eod_prepared_cache_to_limit(runtime_root, prepared_cache_retention_limit()?)?;
    Ok(())
}

pub(crate) struct DbNativePreparedCacheStreamWriter {
    writer: Option<ArrowWriter<std::fs::File>>,
    context_writer: Option<ArrowWriter<std::fs::File>>,
    schema: SchemaRef,
    context_schema: Option<SchemaRef>,
    factor_keys: Vec<String>,
    history_factor_keys: Vec<String>,
    context_factor_keys: Vec<String>,
    runtime_root: PathBuf,
    data_path: PathBuf,
    temp_data_path: PathBuf,
    context_data_path: PathBuf,
    temp_context_data_path: PathBuf,
    meta_path: PathBuf,
    snapshot_id: String,
    wrote_context_values: bool,
    method: Method,
    pick_date: NaiveDate,
    start_date: NaiveDate,
    end_date: NaiveDate,
    requested_window_trading_days: u32,
    db_data_gaps: BTreeMap<String, DbDataGap>,
}

impl DbNativePreparedCacheStreamWriter {
    pub(crate) fn new(
        runtime_root: &Path,
        method: Method,
        pick_date: NaiveDate,
        start_date: NaiveDate,
        end_date: NaiveDate,
        requested_window_trading_days: u32,
        mut factor_keys: Vec<String>,
        db_data_gaps: BTreeMap<String, DbDataGap>,
    ) -> anyhow::Result<Self> {
        let paths = prepared_cache_paths(runtime_root, pick_date, false);
        if let Some(parent) = paths.data_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let snapshot_id = next_prepared_cache_snapshot_id();
        let temp_data_path = atomic_temp_file_path(&paths.data_path, "prepared.parquet");
        let temp_context_data_path =
            atomic_temp_file_path(&paths.context_data_path, "prepared.context.parquet");
        let file = std::fs::File::create(&temp_data_path)?;
        let properties = prepared_cache_writer_properties(Some(&snapshot_id));
        factor_keys.sort_unstable();
        factor_keys.dedup();
        let history_factor_keys = factor_keys
            .iter()
            .filter(|key| !is_pick_date_context_factor(key))
            .cloned()
            .collect::<Vec<_>>();
        let context_factor_keys = factor_keys
            .iter()
            .filter(|key| is_pick_date_context_factor(key))
            .cloned()
            .collect::<Vec<_>>();
        let schema = prepared_cache_schema(&history_factor_keys);
        let writer = ArrowWriter::try_new(file, schema.clone(), Some(properties.clone()))?;
        let (context_writer, context_schema) = if context_factor_keys.is_empty() {
            (None, None)
        } else {
            let file = std::fs::File::create(&temp_context_data_path)?;
            let schema = prepared_cache_schema(&context_factor_keys);
            let writer = ArrowWriter::try_new(file, schema.clone(), Some(properties))?;
            (Some(writer), Some(schema))
        };
        Ok(Self {
            writer: Some(writer),
            context_writer,
            schema,
            context_schema,
            factor_keys,
            history_factor_keys,
            context_factor_keys,
            runtime_root: runtime_root.to_path_buf(),
            data_path: paths.data_path,
            temp_data_path,
            context_data_path: paths.context_data_path,
            temp_context_data_path,
            meta_path: paths.meta_path,
            snapshot_id,
            wrote_context_values: false,
            method,
            pick_date,
            start_date,
            end_date,
            requested_window_trading_days,
            db_data_gaps,
        })
    }

    pub(crate) fn write_rows(&mut self, rows: &[PreparedRow]) -> anyhow::Result<()> {
        for key in rows.iter().flat_map(|row| row.db_factors.keys()) {
            if self.factor_keys.binary_search(key).is_err() {
                anyhow::bail!("prepared cache stream found a factor absent from its schema: {key}");
            }
        }
        let writer = self
            .writer
            .as_mut()
            .expect("prepared cache stream writer is open");
        for chunk in rows.chunks(PREPARED_CACHE_BATCH_SIZE) {
            writer.write(&prepared_rows_record_batch_optimized(
                chunk,
                &self.history_factor_keys,
                self.schema.clone(),
            )?)?;
        }
        if let (Some(writer), Some(schema)) =
            (self.context_writer.as_mut(), self.context_schema.clone())
        {
            let context_rows = rows
                .iter()
                .filter(|row| row.trade_date == self.end_date)
                .filter(|row| {
                    row.db_factors
                        .keys()
                        .any(|key| is_pick_date_context_factor(key))
                })
                .collect::<Vec<_>>();
            if !context_rows.is_empty() {
                self.wrote_context_values = true;
            }
            for chunk in context_rows.chunks(PREPARED_CACHE_BATCH_SIZE) {
                writer.write(&prepared_row_refs_record_batch_optimized(
                    chunk,
                    &self.context_factor_keys,
                    schema.clone(),
                )?)?;
            }
        }
        Ok(())
    }

    pub(crate) fn set_db_data_gaps(&mut self, db_data_gaps: BTreeMap<String, DbDataGap>) {
        self.db_data_gaps = db_data_gaps;
    }

    pub(crate) fn finish(
        mut self,
        row_count: usize,
        symbol_count: usize,
        trade_dates: &BTreeSet<NaiveDate>,
    ) -> anyhow::Result<()> {
        self.writer
            .take()
            .expect("prepared cache stream writer is open")
            .close()?;
        std::fs::rename(&self.temp_data_path, &self.data_path)?;
        let has_context_file = if let Some(writer) = self.context_writer.take() {
            if self.wrote_context_values {
                writer.close()?;
                std::fs::rename(&self.temp_context_data_path, &self.context_data_path)?;
                true
            } else {
                drop(writer);
                let _ = std::fs::remove_file(&self.temp_context_data_path);
                remove_file_if_exists(&self.context_data_path)?;
                false
            }
        } else {
            remove_file_if_exists(&self.context_data_path)?;
            false
        };
        let prepared_window = Some((
            *trade_dates.first().unwrap_or(&self.start_date),
            *trade_dates.last().unwrap_or(&self.end_date),
            u32::try_from(trade_dates.len()).unwrap_or(self.requested_window_trading_days),
        ));
        let mut metadata = build_db_native_metadata_from_counts(
            self.method,
            self.pick_date,
            self.start_date,
            self.end_date,
            row_count,
            symbol_count,
            prepared_window,
            self.requested_window_trading_days,
            &self.db_data_gaps,
        );
        metadata.snapshot_id = Some(self.snapshot_id.clone());
        metadata.has_context_file = Some(has_context_file);
        write_json(&self.meta_path, &metadata)?;
        prune_eod_prepared_cache_to_limit(&self.runtime_root, prepared_cache_retention_limit()?)?;
        Ok(())
    }
}

impl Drop for DbNativePreparedCacheStreamWriter {
    fn drop(&mut self) {
        self.writer.take();
        self.context_writer.take();
        let _ = std::fs::remove_file(&self.temp_data_path);
        let _ = std::fs::remove_file(&self.temp_context_data_path);
    }
}

pub fn write_prepared_cache_for_mode(
    runtime_root: &Path,
    method: Method,
    pick_date: NaiveDate,
    start_date: NaiveDate,
    end_date: NaiveDate,
    intraday: bool,
    rows: &[PreparedRow],
) -> anyhow::Result<()> {
    write_prepared_cache_parts(
        runtime_root,
        method,
        pick_date,
        start_date,
        end_date,
        intraday,
        rows,
        &BTreeMap::new(),
    )
}

pub fn write_prepared_dataset_for_mode(
    runtime_root: &Path,
    method: Method,
    pick_date: NaiveDate,
    start_date: NaiveDate,
    end_date: NaiveDate,
    intraday: bool,
    dataset: &PreparedDataset,
) -> anyhow::Result<()> {
    write_prepared_cache_parts(
        runtime_root,
        method,
        pick_date,
        start_date,
        end_date,
        intraday,
        &dataset.rows,
        &dataset.db_data_gaps,
    )
}

fn write_prepared_cache_parts(
    runtime_root: &Path,
    method: Method,
    pick_date: NaiveDate,
    start_date: NaiveDate,
    end_date: NaiveDate,
    intraday: bool,
    rows: &[PreparedRow],
    db_data_gaps: &BTreeMap<String, DbDataGap>,
) -> anyhow::Result<()> {
    let retention_limit = if intraday {
        None
    } else {
        Some(prepared_cache_retention_limit()?)
    };
    let paths = prepared_cache_paths(runtime_root, pick_date, intraday);
    let snapshot_id = next_prepared_cache_snapshot_id();
    let has_context_file = write_prepared_cache_files(
        &paths.data_path,
        &paths.context_data_path,
        end_date,
        rows,
        &snapshot_id,
    )?;
    let mut metadata = build_metadata(
        method,
        pick_date,
        start_date,
        end_date,
        intraday,
        rows,
        db_data_gaps,
    );
    metadata.snapshot_id = Some(snapshot_id);
    metadata.has_context_file = Some(has_context_file);
    write_json(&paths.meta_path, &metadata)?;
    if let Some(limit) = retention_limit {
        prune_eod_prepared_cache_to_limit(runtime_root, limit)?;
    }
    Ok(())
}

pub fn prepared_cache_retention_limit() -> anyhow::Result<usize> {
    let env_value = std::env::var(PREPARED_CACHE_RETENTION_LIMIT_ENV).ok();
    let dotenv = std::fs::read_to_string(".env").unwrap_or_default();
    prepared_cache_retention_limit_from_sources(env_value.as_deref(), &dotenv)
}

pub fn prepared_cache_retention_limit_from_sources(
    env_value: Option<&str>,
    dotenv_content: &str,
) -> anyhow::Result<usize> {
    let value = crate::config::resolve_config_value_from(
        None,
        env_value,
        dotenv_content,
        PREPARED_CACHE_RETENTION_LIMIT_ENV,
    );
    let Some(value) = value else {
        return Ok(DEFAULT_PREPARED_CACHE_RETENTION_LIMIT);
    };
    let limit = value.parse::<usize>().map_err(|err| {
        anyhow::anyhow!("{PREPARED_CACHE_RETENTION_LIMIT_ENV} must be a positive integer: {err}")
    })?;
    if limit == 0 {
        anyhow::bail!("{PREPARED_CACHE_RETENTION_LIMIT_ENV} must be a positive integer");
    }
    Ok(limit)
}

pub fn prune_eod_prepared_cache_to_limit(
    runtime_root: &Path,
    limit: usize,
) -> anyhow::Result<usize> {
    let prepared_dir = runtime_root.join("prepared");
    if !prepared_dir.exists() {
        return Ok(0);
    }
    let mut artifacts = Vec::new();
    for entry in std::fs::read_dir(&prepared_dir)? {
        let entry = entry?;
        let path = entry.path();
        let Some(file_name) = path.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        if !file_name.ends_with(".meta.json") || file_name.contains(".intraday.") {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Ok(metadata) = serde_json::from_slice::<PreparedCacheMetadata>(&bytes) else {
            continue;
        };
        if metadata.mode.as_deref() == Some("intraday_snapshot") {
            continue;
        }
        let created_at = prepared_cache_artifact_time(&path)?;
        artifacts.push((created_at, metadata.pick_date, path));
    }
    artifacts.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| right.1.cmp(&left.1))
            .then_with(|| right.2.cmp(&left.2))
    });

    let mut removed = 0;
    for (_created_at, pick_date, meta_path) in artifacts.into_iter().skip(limit) {
        let paths = prepared_cache_paths(runtime_root, pick_date, false);
        remove_file_if_exists(&paths.data_path)?;
        remove_file_if_exists(&paths.context_data_path)?;
        remove_file_if_exists(&meta_path)?;
        removed += 1;
    }
    Ok(removed)
}

fn prepared_cache_artifact_time(path: &Path) -> anyhow::Result<SystemTime> {
    Ok(std::fs::metadata(path)?.modified()?)
}

fn remove_file_if_exists(path: &Path) -> anyhow::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
    }
}

fn build_metadata(
    method: Method,
    pick_date: NaiveDate,
    start_date: NaiveDate,
    end_date: NaiveDate,
    intraday: bool,
    rows: &[PreparedRow],
    db_data_gaps: &BTreeMap<String, DbDataGap>,
) -> PreparedCacheMetadata {
    let symbol_count = rows
        .iter()
        .map(|row| row.ts_code.as_str())
        .collect::<BTreeSet<_>>()
        .len();
    build_metadata_from_counts(
        method,
        pick_date,
        start_date,
        end_date,
        intraday,
        rows.len(),
        symbol_count,
        db_data_gaps,
    )
}

fn build_metadata_from_counts(
    method: Method,
    pick_date: NaiveDate,
    start_date: NaiveDate,
    end_date: NaiveDate,
    intraday: bool,
    row_count: usize,
    symbol_count: usize,
    db_data_gaps: &BTreeMap<String, DbDataGap>,
) -> PreparedCacheMetadata {
    PreparedCacheMetadata {
        artifact_version: PREPARED_CACHE_ARTIFACT_VERSION,
        method: method.as_str().to_string(),
        shared_methods: vec!["b2".to_string(), "scm".to_string(), "pbm".to_string()],
        pick_date,
        start_date,
        end_date,
        schema_version: PREPARED_CACHE_SCHEMA_VERSION,
        row_count,
        symbol_count,
        source_table: LOCAL_DERIVED_PREPARED_CACHE_SOURCE.to_string(),
        mode: intraday.then(|| "intraday_snapshot".to_string()),
        source: intraday.then(|| "tushare_rt_k".to_string()),
        run_id: None,
        previous_trade_date: None,
        compression: Some("zstd".to_string()),
        encoding: Some("parquet".to_string()),
        window_trading_days: None,
        window_start_date: None,
        window_end_date: None,
        calc_versions: BTreeMap::new(),
        membership_sources: BTreeMap::new(),
        db_data_gaps: db_data_gaps.clone(),
        snapshot_id: None,
        has_context_file: None,
    }
}

fn build_db_native_metadata(
    method: Method,
    pick_date: NaiveDate,
    start_date: NaiveDate,
    end_date: NaiveDate,
    requested_window_trading_days: u32,
    rows: &[PreparedRow],
    db_data_gaps: &BTreeMap<String, DbDataGap>,
) -> PreparedCacheMetadata {
    let symbol_count = rows
        .iter()
        .map(|row| row.ts_code.as_str())
        .collect::<BTreeSet<_>>()
        .len();
    build_db_native_metadata_from_counts(
        method,
        pick_date,
        start_date,
        end_date,
        rows.len(),
        symbol_count,
        prepared_row_window(rows),
        requested_window_trading_days,
        db_data_gaps,
    )
}

fn build_db_native_metadata_from_counts(
    method: Method,
    pick_date: NaiveDate,
    start_date: NaiveDate,
    end_date: NaiveDate,
    row_count: usize,
    symbol_count: usize,
    prepared_window: Option<(NaiveDate, NaiveDate, u32)>,
    requested_window_trading_days: u32,
    db_data_gaps: &BTreeMap<String, DbDataGap>,
) -> PreparedCacheMetadata {
    let mut metadata = build_metadata_from_counts(
        method,
        pick_date,
        start_date,
        end_date,
        false,
        row_count,
        symbol_count,
        db_data_gaps,
    );
    metadata.source_table = DB_NATIVE_PREPARED_CACHE_SOURCE.to_string();
    metadata.source = Some(DB_NATIVE_PREPARED_CACHE_SOURCE.to_string());
    let (window_start_date, window_end_date, window_trading_days) =
        prepared_window.unwrap_or((start_date, end_date, requested_window_trading_days));
    metadata.start_date = window_start_date;
    metadata.end_date = window_end_date;
    metadata.window_trading_days = Some(window_trading_days);
    metadata.window_start_date = Some(window_start_date);
    metadata.window_end_date = Some(window_end_date);
    metadata.calc_versions = BTreeMap::from([
        ("macd".to_string(), DB_NATIVE_MACD_CALC_VERSION.to_string()),
        (
            "rolling".to_string(),
            DB_NATIVE_ROLLING_CALC_VERSION.to_string(),
        ),
        ("czsc".to_string(), DB_NATIVE_CZSC_CALC_VERSION.to_string()),
        (
            "price_basis".to_string(),
            DB_NATIVE_PRICE_BASIS_VERSION.to_string(),
        ),
        (
            "monthly_macd_history".to_string(),
            DB_NATIVE_MONTHLY_MACD_HISTORY_VERSION.to_string(),
        ),
    ]);
    metadata.membership_sources = BTreeMap::from([
        (
            "market_index_weights".to_string(),
            "index_weight".to_string(),
        ),
        ("sw_l2".to_string(), "index_sw_member".to_string()),
    ]);
    metadata
}

fn prepared_row_window(rows: &[PreparedRow]) -> Option<(NaiveDate, NaiveDate, u32)> {
    let dates = rows
        .iter()
        .map(|row| row.trade_date)
        .collect::<BTreeSet<_>>();
    let start_date = dates.first().copied()?;
    let end_date = dates.last().copied()?;
    let trading_days = u32::try_from(dates.len()).ok()?;
    Some((start_date, end_date, trading_days))
}

fn next_prepared_cache_snapshot_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let seq = TEMP_JSON_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{nanos}-{}-{seq}", std::process::id())
}

fn atomic_temp_file_path(path: &Path, fallback_name: &str) -> PathBuf {
    let seq = TEMP_JSON_SEQ.fetch_add(1, Ordering::Relaxed);
    path.with_file_name(format!(
        ".{}.{}.{}.tmp",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(fallback_name),
        std::process::id(),
        seq
    ))
}

fn prepared_cache_writer_properties(snapshot_id: Option<&str>) -> WriterProperties {
    let mut builder =
        WriterProperties::builder().set_compression(Compression::ZSTD(Default::default()));
    if let Some(id) = snapshot_id {
        builder = builder.set_key_value_metadata(Some(vec![KeyValue::new(
            PREPARED_CACHE_SNAPSHOT_ID_KEY.to_string(),
            id.to_string(),
        )]));
    }
    builder.build()
}

#[cfg(test)]
fn write_prepared_cache_rows_file(path: &Path, rows: &[PreparedRow]) -> anyhow::Result<()> {
    let factor_keys = prepared_cache_factor_keys(rows);
    write_prepared_cache_rows_file_with_keys(path, rows, &factor_keys, None)
}

fn write_prepared_cache_files(
    data_path: &Path,
    context_data_path: &Path,
    context_date: NaiveDate,
    rows: &[PreparedRow],
    snapshot_id: &str,
) -> anyhow::Result<bool> {
    let history_factor_keys = rows
        .iter()
        .flat_map(|row| row.db_factors.keys())
        .filter(|key| !is_pick_date_context_factor(key))
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    write_prepared_cache_rows_file_with_keys(
        data_path,
        rows,
        &history_factor_keys,
        Some(snapshot_id),
    )?;

    let context_rows = rows
        .iter()
        .filter(|row| row.trade_date == context_date)
        .filter(|row| {
            row.db_factors
                .keys()
                .any(|key| is_pick_date_context_factor(key))
        })
        .collect::<Vec<_>>();
    let context_factor_keys = context_rows
        .iter()
        .flat_map(|row| row.db_factors.keys())
        .filter(|key| is_pick_date_context_factor(key))
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    if context_factor_keys.is_empty() {
        remove_file_if_exists(context_data_path)?;
        Ok(false)
    } else {
        write_prepared_cache_row_refs_file(
            context_data_path,
            &context_rows,
            &context_factor_keys,
            Some(snapshot_id),
        )?;
        Ok(true)
    }
}

fn write_prepared_cache_rows_file_with_keys(
    path: &Path,
    rows: &[PreparedRow],
    factor_keys: &[String],
    snapshot_id: Option<&str>,
) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp_path = atomic_temp_file_path(path, "prepared.parquet");
    let write_result = (|| -> anyhow::Result<()> {
        let file = std::fs::File::create(&temp_path)?;
        let properties = prepared_cache_writer_properties(snapshot_id);
        let schema = prepared_cache_schema(factor_keys);
        let mut writer = ArrowWriter::try_new(file, schema.clone(), Some(properties))?;
        for chunk in rows.chunks(PREPARED_CACHE_BATCH_SIZE) {
            writer.write(&prepared_rows_record_batch_optimized(
                chunk,
                factor_keys,
                schema.clone(),
            )?)?;
        }
        writer.close()?;
        std::fs::rename(&temp_path, path)?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = std::fs::remove_file(&temp_path);
    }
    write_result
}

fn write_prepared_cache_row_refs_file(
    path: &Path,
    rows: &[&PreparedRow],
    factor_keys: &[String],
    snapshot_id: Option<&str>,
) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp_path = atomic_temp_file_path(path, "prepared.context.parquet");
    let write_result = (|| -> anyhow::Result<()> {
        let file = std::fs::File::create(&temp_path)?;
        let properties = prepared_cache_writer_properties(snapshot_id);
        let schema = prepared_cache_schema(factor_keys);
        let mut writer = ArrowWriter::try_new(file, schema.clone(), Some(properties))?;
        for chunk in rows.chunks(PREPARED_CACHE_BATCH_SIZE) {
            writer.write(&prepared_row_refs_record_batch_optimized(
                chunk,
                factor_keys,
                schema.clone(),
            )?)?;
        }
        writer.close()?;
        std::fs::rename(&temp_path, path)?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = std::fs::remove_file(&temp_path);
    }
    write_result
}

#[cfg(test)]
fn prepared_cache_factor_keys(rows: &[PreparedRow]) -> Vec<String> {
    prepared_cache_factor_keys_optimized(rows)
}

#[cfg(test)]
fn prepared_cache_factor_keys_optimized(rows: &[PreparedRow]) -> Vec<String> {
    let mut keys = rows
        .iter()
        .flat_map(|row| row.db_factors.keys().map(String::as_str))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    keys.sort_unstable();
    keys.into_iter().map(str::to_owned).collect()
}

fn is_pick_date_context_factor(key: &str) -> bool {
    key.starts_with("market_index_")
        || key.starts_with("sw_l2_main_")
        || key == "sw_l2_membership_current_flag"
        || key == "sw_l2_main_pct_change"
        || key == "sw_l2_main_net_amount_per_stock"
        || key.starts_with("stock_vs_sw_l2_main_")
}

fn prepared_cache_schema(factor_keys: &[String]) -> SchemaRef {
    let field = |name, data_type, nullable| Field::new(name, data_type, nullable);
    let mut fields = vec![
        field("ts_code", DataType::Utf8, false),
        field("trade_date", DataType::Date32, false),
        field("open", DataType::Float64, false),
        field("high", DataType::Float64, false),
        field("low", DataType::Float64, false),
        field("close", DataType::Float64, false),
        field("volume", DataType::Float64, false),
        field("turnover_n", DataType::Float64, false),
        field("turnover_rate", DataType::Float64, true),
        field("k", DataType::Float64, false),
        field("d", DataType::Float64, false),
        field("j", DataType::Float64, false),
        field("zxdq", DataType::Float64, true),
        field("zxdkx", DataType::Float64, true),
        field("dif", DataType::Float64, false),
        field("dea", DataType::Float64, false),
        field("macd_hist", DataType::Float64, false),
        field("ma25", DataType::Float64, true),
        field("ma60", DataType::Float64, true),
        field("ma144", DataType::Float64, true),
        field("chg_d", DataType::Float64, true),
        field("weekly_ma_bull", DataType::Boolean, false),
        field("max_vol_not_bearish", DataType::Boolean, false),
        field("v_shrink", DataType::Boolean, false),
        field("safe_mode", DataType::Boolean, false),
        field("lt_filter", DataType::Boolean, false),
    ];
    fields.extend(
        factor_keys
            .iter()
            .map(|key| field(key, DataType::Float64, true)),
    );
    Arc::new(Schema::new(fields))
}

fn prepared_rows_record_batch_optimized(
    rows: &[PreparedRow],
    factor_keys: &[String],
    schema: SchemaRef,
) -> anyhow::Result<RecordBatch> {
    let row_refs = rows.iter().collect::<Vec<_>>();
    prepared_row_refs_record_batch_optimized(&row_refs, factor_keys, schema)
}

fn prepared_row_refs_record_batch_optimized(
    rows: &[&PreparedRow],
    factor_keys: &[String],
    schema: SchemaRef,
) -> anyhow::Result<RecordBatch> {
    let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).expect("Unix epoch is valid");
    let dates = rows
        .iter()
        .map(|row| i32::try_from(row.trade_date.signed_duration_since(epoch).num_days()))
        .collect::<Result<Vec<_>, _>>()?;
    let mut arrays: Vec<ArrayRef> = vec![
        Arc::new(StringArray::from(
            rows.iter()
                .map(|row| row.ts_code.as_str())
                .collect::<Vec<_>>(),
        )),
        Arc::new(Date32Array::from(dates)),
        required_f64_array_refs(rows, |row| row.open),
        required_f64_array_refs(rows, |row| row.high),
        required_f64_array_refs(rows, |row| row.low),
        required_f64_array_refs(rows, |row| row.close),
        required_f64_array_refs(rows, |row| row.volume),
        required_f64_array_refs(rows, |row| row.turnover_n),
        optional_f64_array_refs(rows, |row| row.turnover_rate),
        required_f64_array_refs(rows, |row| row.k),
        required_f64_array_refs(rows, |row| row.d),
        required_f64_array_refs(rows, |row| row.j),
        optional_f64_array_refs(rows, |row| row.zxdq),
        optional_f64_array_refs(rows, |row| row.zxdkx),
        required_f64_array_refs(rows, |row| row.dif),
        required_f64_array_refs(rows, |row| row.dea),
        required_f64_array_refs(rows, |row| row.macd_hist),
        optional_f64_array_refs(rows, |row| row.ma25),
        optional_f64_array_refs(rows, |row| row.ma60),
        optional_f64_array_refs(rows, |row| row.ma144),
        optional_f64_array_refs(rows, |row| row.chg_d),
        boolean_array_refs(rows, |row| row.weekly_ma_bull),
        boolean_array_refs(rows, |row| row.max_vol_not_bearish),
        boolean_array_refs(rows, |row| row.v_shrink),
        boolean_array_refs(rows, |row| row.safe_mode),
        boolean_array_refs(rows, |row| row.lt_filter),
    ];
    let factor_indexes = factor_keys
        .iter()
        .enumerate()
        .map(|(index, key)| (key.as_str(), index))
        .collect::<HashMap<_, _>>();
    let mut factor_columns = (0..factor_keys.len())
        .map(|_| vec![None; rows.len()])
        .collect::<Vec<_>>();
    for (row_index, row) in rows.iter().enumerate() {
        for (key, value) in &row.db_factors {
            if let Some(&column_index) = factor_indexes.get(key.as_str()) {
                factor_columns[column_index][row_index] = value.is_finite().then_some(*value);
            }
        }
    }
    arrays.extend(
        factor_columns
            .into_iter()
            .map(|values| Arc::new(Float64Array::from(values)) as ArrayRef),
    );
    Ok(RecordBatch::try_new(schema, arrays)?)
}

#[cfg(test)]
fn required_f64_array(rows: &[PreparedRow], value: impl Fn(&PreparedRow) -> f64) -> ArrayRef {
    Arc::new(Float64Array::from_iter_values(rows.iter().map(value)))
}

#[cfg(test)]
fn optional_f64_array(
    rows: &[PreparedRow],
    value: impl Fn(&PreparedRow) -> Option<f64>,
) -> ArrayRef {
    Arc::new(Float64Array::from(
        rows.iter().map(value).collect::<Vec<_>>(),
    ))
}

#[cfg(test)]
fn boolean_array(rows: &[PreparedRow], value: impl Fn(&PreparedRow) -> bool) -> ArrayRef {
    Arc::new(BooleanArray::from(
        rows.iter().map(value).collect::<Vec<_>>(),
    ))
}

fn required_f64_array_refs(rows: &[&PreparedRow], value: impl Fn(&PreparedRow) -> f64) -> ArrayRef {
    Arc::new(Float64Array::from_iter_values(
        rows.iter().map(|row| value(row)),
    ))
}

fn optional_f64_array_refs(
    rows: &[&PreparedRow],
    value: impl Fn(&PreparedRow) -> Option<f64>,
) -> ArrayRef {
    Arc::new(Float64Array::from(
        rows.iter().map(|row| value(row)).collect::<Vec<_>>(),
    ))
}

fn boolean_array_refs(rows: &[&PreparedRow], value: impl Fn(&PreparedRow) -> bool) -> ArrayRef {
    Arc::new(BooleanArray::from(
        rows.iter().map(|row| value(row)).collect::<Vec<_>>(),
    ))
}

pub fn decode_prepared_cache_rows(bytes: &[u8]) -> anyhow::Result<Vec<PreparedRow>> {
    if !bytes.starts_with(PARQUET_MAGIC) {
        anyhow::bail!("binary prepared caches are no longer supported; expected Parquet")
    }
    decode_prepared_cache_rows_from_parquet(Bytes::copy_from_slice(bytes), None)
}

fn decode_prepared_cache_rows_from_parquet<R: parquet::file::reader::ChunkReader + 'static>(
    reader: R,
    context_date: Option<NaiveDate>,
) -> anyhow::Result<Vec<PreparedRow>> {
    let mut batches = ParquetRecordBatchReaderBuilder::try_new(reader)?.build()?;
    let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).expect("Unix epoch is valid");
    let mut rows = Vec::new();
    while let Some(batch) = batches.next() {
        let batch = batch?;
        let schema = batch.schema();
        let ts_codes = string_column_by_name(&batch, "ts_code")?;
        let trade_dates = array_column_by_name::<Date32Array>(&batch, "trade_date")?;
        let floats = (2..=20)
            .map(|index| array_column::<Float64Array>(&batch, index))
            .collect::<Result<Vec<_>, _>>()?;
        let booleans = (21..=25)
            .map(|index| array_column::<BooleanArray>(&batch, index))
            .collect::<Result<Vec<_>, _>>()?;
        let mut history_factor_columns = Vec::new();
        let mut context_factor_columns = Vec::new();
        for (index, field) in schema.fields().iter().enumerate().skip(26) {
            let column = (
                field.name().to_string(),
                array_column::<Float64Array>(&batch, index)?,
            );
            if is_pick_date_context_factor(&column.0) {
                context_factor_columns.push(column);
            } else {
                history_factor_columns.push(column);
            }
        }
        for row_index in 0..batch.num_rows() {
            let trade_date = epoch
                .checked_add_signed(chrono::Duration::days(i64::from(
                    trade_dates.value(row_index),
                )))
                .ok_or_else(|| anyhow::anyhow!("cached trade_date is out of range"))?;
            let mut db_factors: BTreeMap<String, f64> = history_factor_columns
                .iter()
                .filter_map(|(key, values)| {
                    (!values.is_null(row_index)).then_some((key.clone(), values.value(row_index)))
                })
                .collect();
            if context_date.is_none_or(|date| date == trade_date) {
                db_factors.extend(context_factor_columns.iter().filter_map(|(key, values)| {
                    (!values.is_null(row_index)).then_some((key.clone(), values.value(row_index)))
                }));
            }
            rows.push(PreparedRow {
                ts_code: ts_codes.value(row_index).to_string(),
                trade_date,
                open: floats[0].value(row_index),
                high: floats[1].value(row_index),
                low: floats[2].value(row_index),
                close: floats[3].value(row_index),
                volume: floats[4].value(row_index),
                turnover_n: floats[5].value(row_index),
                turnover_rate: optional_float_value(floats[6], row_index),
                k: floats[7].value(row_index),
                d: floats[8].value(row_index),
                j: floats[9].value(row_index),
                zxdq: optional_float_value(floats[10], row_index),
                zxdkx: optional_float_value(floats[11], row_index),
                dif: floats[12].value(row_index),
                dea: floats[13].value(row_index),
                macd_hist: floats[14].value(row_index),
                ma25: optional_float_value(floats[15], row_index),
                ma60: optional_float_value(floats[16], row_index),
                ma144: optional_float_value(floats[17], row_index),
                chg_d: optional_float_value(floats[18], row_index),
                weekly_ma_bull: booleans[0].value(row_index),
                max_vol_not_bearish: booleans[1].value(row_index),
                v_shrink: booleans[2].value(row_index),
                safe_mode: booleans[3].value(row_index),
                lt_filter: booleans[4].value(row_index),
                db_factors,
            });
        }
    }
    Ok(rows)
}

fn merge_pick_date_context_rows(
    rows: &mut [PreparedRow],
    context_rows: Vec<PreparedRow>,
    context_date: NaiveDate,
) -> bool {
    let latest_indices = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.trade_date == context_date)
        .map(|(index, row)| (row.ts_code.clone(), index))
        .collect::<HashMap<_, _>>();
    for context_row in context_rows {
        if context_row.trade_date != context_date
            || context_row
                .db_factors
                .keys()
                .any(|key| !is_pick_date_context_factor(key))
        {
            return false;
        }
        let Some(&index) = latest_indices.get(context_row.ts_code.as_str()) else {
            return false;
        };
        rows[index].db_factors.extend(context_row.db_factors);
    }
    true
}

fn array_column<T: Array + 'static>(batch: &RecordBatch, index: usize) -> anyhow::Result<&T> {
    batch
        .column(index)
        .as_any()
        .downcast_ref::<T>()
        .ok_or_else(|| anyhow::anyhow!("prepared Parquet column {index} has an unexpected type"))
}

fn array_column_by_name<'a, T: Array + 'static>(
    batch: &'a RecordBatch,
    name: &str,
) -> anyhow::Result<&'a T> {
    let index = batch
        .schema()
        .index_of(name)
        .map_err(|error| anyhow::anyhow!("prepared Parquet column {name} is missing: {error}"))?;
    array_column(batch, index)
}

fn string_column_by_name<'a>(
    batch: &'a RecordBatch,
    name: &str,
) -> anyhow::Result<&'a StringArray> {
    array_column_by_name(batch, name)
}

fn optional_float_value(values: &Float64Array, index: usize) -> Option<f64> {
    (!values.is_null(index)).then(|| values.value(index))
}

pub fn load_prepared_cache(
    runtime_root: &Path,
    method: Method,
    pick_date: NaiveDate,
    start_date: NaiveDate,
    end_date: NaiveDate,
) -> anyhow::Result<Option<Vec<PreparedRow>>> {
    Ok(
        load_prepared_dataset(runtime_root, method, pick_date, start_date, end_date)?
            .map(|dataset| dataset.rows),
    )
}

pub fn load_prepared_dataset(
    runtime_root: &Path,
    method: Method,
    pick_date: NaiveDate,
    start_date: NaiveDate,
    end_date: NaiveDate,
) -> anyhow::Result<Option<PreparedDataset>> {
    load_prepared_dataset_for_mode(runtime_root, method, pick_date, start_date, end_date, false)
}

pub fn load_prepared_cache_for_mode(
    runtime_root: &Path,
    method: Method,
    pick_date: NaiveDate,
    start_date: NaiveDate,
    end_date: NaiveDate,
    intraday: bool,
) -> anyhow::Result<Option<Vec<PreparedRow>>> {
    Ok(load_prepared_dataset_for_mode(
        runtime_root,
        method,
        pick_date,
        start_date,
        end_date,
        intraday,
    )?
    .map(|dataset| dataset.rows))
}

pub fn load_prepared_dataset_for_mode(
    runtime_root: &Path,
    method: Method,
    pick_date: NaiveDate,
    start_date: NaiveDate,
    end_date: NaiveDate,
    intraday: bool,
) -> anyhow::Result<Option<PreparedDataset>> {
    let paths = prepared_cache_paths(runtime_root, pick_date, intraday);
    let Some(snapshot) = open_consistent_prepared_cache_snapshot(
        &paths,
        method,
        pick_date,
        start_date,
        end_date,
        || {},
    )?
    else {
        return Ok(None);
    };
    let mut rows = decode_prepared_cache_rows_from_parquet(snapshot.data_file, Some(end_date))?;
    if rows.len() != snapshot.metadata.row_count {
        return Ok(None);
    }
    if let Some(context_file) = snapshot.context_file {
        let context_rows = decode_prepared_cache_rows_from_parquet(context_file, None)?;
        if !merge_pick_date_context_rows(&mut rows, context_rows, end_date) {
            return Ok(None);
        }
    }
    if !decoded_rows_match_db_native_window(&snapshot.metadata, start_date, end_date, &rows) {
        return Ok(None);
    }
    if !rows.iter().any(|row| row.trade_date == end_date) {
        return Ok(None);
    }

    warn_prepared_cache_gaps_once(&paths.meta_path, pick_date, &snapshot.metadata.db_data_gaps);
    Ok(Some(PreparedDataset {
        rows,
        db_data_gaps: snapshot.metadata.db_data_gaps,
    }))
}

/// 按候选股票集合加载 prepared 缓存，并流式聚合全市场 `market_state_by_date`。
///
/// 相比 [`load_prepared_dataset_for_mode`]，本接口跳过对非候选股票构建
/// `PreparedRow` 和 `BTreeMap<String, f64>`，同时保留全部文件头、行数、日期窗口和
/// `.context.parquet` 完整性校验；两遍主文件读取与上下文读取均绑定到同一份已打开的
/// 快照文件句柄，避免并发 `screen --recompute` 替换缓存时产生混合数据。
pub fn load_prepared_selection_cache_for_mode(
    runtime_root: &Path,
    method: Method,
    pick_date: NaiveDate,
    start_date: NaiveDate,
    end_date: NaiveDate,
    intraday: bool,
    candidate_codes: &BTreeSet<String>,
) -> anyhow::Result<Option<PreparedSelectionCache>> {
    load_prepared_selection_cache_for_mode_with_hooks(
        runtime_root,
        method,
        pick_date,
        start_date,
        end_date,
        intraday,
        candidate_codes,
        || {},
        || {},
    )
}

#[allow(clippy::too_many_arguments)]
fn load_prepared_selection_cache_for_mode_with_hooks(
    runtime_root: &Path,
    method: Method,
    pick_date: NaiveDate,
    start_date: NaiveDate,
    end_date: NaiveDate,
    intraday: bool,
    candidate_codes: &BTreeSet<String>,
    on_after_data_open: impl FnMut(),
    mut on_after_scan: impl FnMut(),
) -> anyhow::Result<Option<PreparedSelectionCache>> {
    let paths = prepared_cache_paths(runtime_root, pick_date, intraday);
    let Some(mut snapshot) = open_consistent_prepared_cache_snapshot(
        &paths,
        method,
        pick_date,
        start_date,
        end_date,
        on_after_data_open,
    )?
    else {
        return Ok(None);
    };

    let has_context_file = snapshot.context_file.is_some();
    snapshot.data_file.seek(SeekFrom::Start(0))?;
    let scan = scan_prepared_parquet_market_state_from_file(
        snapshot.data_file.try_clone()?,
        end_date,
        candidate_codes,
        has_context_file,
    )?;
    on_after_scan();

    if scan.total_rows != snapshot.metadata.row_count {
        return Ok(None);
    }
    if !decoded_trade_dates_match_db_native_window(
        &snapshot.metadata,
        start_date,
        end_date,
        &scan.trade_dates,
    ) {
        return Ok(None);
    }
    if !scan.trade_dates.contains(&end_date) {
        return Ok(None);
    }

    snapshot.data_file.seek(SeekFrom::Start(0))?;
    let mut candidate_rows = decode_prepared_cache_rows_for_codes_from_file(
        snapshot.data_file,
        Some(end_date),
        candidate_codes,
        &scan.matching_row_groups,
    )?;
    if let Some(context_file) = snapshot.context_file
        && !validate_and_merge_pick_date_context_from_file(
            context_file,
            &mut candidate_rows,
            end_date,
            &scan.end_date_codes,
            candidate_codes,
        )?
    {
        return Ok(None);
    }

    warn_prepared_cache_gaps_once(&paths.meta_path, pick_date, &snapshot.metadata.db_data_gaps);
    let market_state_by_date = scan.market_state_accumulator.finish();
    let pick_date_market_state = scan
        .market_state_accumulator
        .market_state_for_date(pick_date);
    Ok(Some(PreparedSelectionCache {
        candidate_rows,
        market_state_by_date,
        pick_date_market_state,
        db_data_gaps: snapshot.metadata.db_data_gaps,
    }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileIdentity {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    len: u64,
    modified: Option<SystemTime>,
}

impl FileIdentity {
    fn from_metadata(meta: &std::fs::Metadata) -> Self {
        Self {
            #[cfg(unix)]
            dev: meta.dev(),
            #[cfg(unix)]
            ino: meta.ino(),
            len: meta.len(),
            modified: meta.modified().ok(),
        }
    }

    fn from_path(path: &Path) -> Option<Self> {
        std::fs::metadata(path)
            .ok()
            .map(|meta| Self::from_metadata(&meta))
    }
}

struct OpenedPreparedCacheSnapshot {
    metadata: PreparedCacheMetadata,
    data_file: std::fs::File,
    context_file: Option<std::fs::File>,
}

fn open_consistent_prepared_cache_snapshot(
    paths: &PreparedCachePaths,
    method: Method,
    pick_date: NaiveDate,
    start_date: NaiveDate,
    end_date: NaiveDate,
    mut on_after_data_open: impl FnMut(),
) -> anyhow::Result<Option<OpenedPreparedCacheSnapshot>> {
    for _ in 0..MAX_SNAPSHOT_OPEN_ATTEMPTS {
        let meta_bytes_before = match std::fs::read(&paths.meta_path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let metadata: PreparedCacheMetadata = serde_json::from_slice(&meta_bytes_before)?;
        if !metadata_matches(&metadata, method, pick_date, start_date, end_date) {
            return Ok(None);
        }

        let Some(mut data_file) = open_parquet_file_if_valid(&paths.data_path)? else {
            return Ok(None);
        };
        let data_id = FileIdentity::from_metadata(&data_file.metadata()?);

        on_after_data_open();

        let mut context_file = open_optional_verified_parquet_file(&paths.context_data_path)?;
        let context_id = context_file
            .as_ref()
            .map(|file| {
                file.metadata()
                    .map(|meta| FileIdentity::from_metadata(&meta))
            })
            .transpose()?;

        let meta_bytes_after = std::fs::read(&paths.meta_path).ok();
        let current_data_id = FileIdentity::from_path(&paths.data_path);
        let current_context_id = FileIdentity::from_path(&paths.context_data_path);
        if meta_bytes_after.as_deref() != Some(meta_bytes_before.as_slice())
            || current_data_id.as_ref() != Some(&data_id)
            || current_context_id != context_id
        {
            continue;
        }

        if let Some(expected_has_context) = metadata.has_context_file
            && expected_has_context != context_file.is_some()
        {
            continue;
        }
        let data_snapshot_id = read_parquet_snapshot_id(&mut data_file)?;
        if data_snapshot_id != metadata.snapshot_id {
            continue;
        }
        if let Some(file) = context_file.as_mut() {
            let context_snapshot_id = read_parquet_snapshot_id(file)?;
            if context_snapshot_id != metadata.snapshot_id {
                continue;
            }
        }
        return Ok(Some(OpenedPreparedCacheSnapshot {
            metadata,
            data_file,
            context_file,
        }));
    }
    Ok(None)
}

fn read_parquet_snapshot_id(file: &mut std::fs::File) -> anyhow::Result<Option<String>> {
    let reader = SerializedFileReader::new(file.try_clone()?)?;
    let snapshot_id = reader
        .metadata()
        .file_metadata()
        .key_value_metadata()
        .and_then(|entries| {
            entries
                .iter()
                .find(|entry| entry.key == PREPARED_CACHE_SNAPSHOT_ID_KEY)
                .and_then(|entry| entry.value.clone())
        });
    file.seek(SeekFrom::Start(0))?;
    Ok(snapshot_id)
}

fn open_parquet_file_if_valid(path: &Path) -> anyhow::Result<Option<std::fs::File>> {
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut magic = [0_u8; 4];
    if file.read_exact(&mut magic).is_err() || &magic != PARQUET_MAGIC {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(0))?;
    Ok(Some(file))
}

fn open_optional_verified_parquet_file(path: &Path) -> anyhow::Result<Option<std::fs::File>> {
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut magic = [0_u8; 4];
    file.read_exact(&mut magic)?;
    if &magic != PARQUET_MAGIC {
        anyhow::bail!("binary prepared caches are no longer supported; expected Parquet")
    }
    file.seek(SeekFrom::Start(0))?;
    Ok(Some(file))
}

struct PreparedParquetMarketStateScan {
    total_rows: usize,
    trade_dates: BTreeSet<NaiveDate>,
    end_date_codes: HashSet<String>,
    matching_row_groups: Vec<usize>,
    market_state_accumulator: MarketStateByDateAccumulator,
}

fn validate_prepared_parquet_schema(schema: &Schema) -> anyhow::Result<()> {
    if schema.fields().len() < 26 {
        anyhow::bail!(
            "prepared Parquet schema has {} columns; expected at least 26",
            schema.fields().len()
        );
    }
    if schema.field(0).name() != "ts_code" || *schema.field(0).data_type() != DataType::Utf8 {
        anyhow::bail!("prepared Parquet column 0 must be ts_code: Utf8");
    }
    if schema.field(1).name() != "trade_date" || *schema.field(1).data_type() != DataType::Date32 {
        anyhow::bail!("prepared Parquet column 1 must be trade_date: Date32");
    }
    for index in 2..=20 {
        if *schema.field(index).data_type() != DataType::Float64 {
            anyhow::bail!("prepared Parquet column {index} has an unexpected type");
        }
    }
    for index in 21..=25 {
        if *schema.field(index).data_type() != DataType::Boolean {
            anyhow::bail!("prepared Parquet column {index} has an unexpected type");
        }
    }
    for index in 26..schema.fields().len() {
        if *schema.field(index).data_type() != DataType::Float64 {
            anyhow::bail!("prepared Parquet column {index} has an unexpected type");
        }
    }
    Ok(())
}

fn scan_prepared_parquet_market_state_from_file(
    file: std::fs::File,
    end_date: NaiveDate,
    candidate_codes: &BTreeSet<String>,
    collect_end_date_codes: bool,
) -> anyhow::Result<PreparedParquetMarketStateScan> {
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)?;
    let schema = builder.schema().clone();
    validate_prepared_parquet_schema(&schema)?;

    let mut projected_roots = vec![0usize, 1, 2, 5, 6, 20];
    let optional_market_cols = [
        RAW_MARKET_AMOUNT_FACTOR,
        "net_mf_amount_to_amount_pct",
        "dist_to_up_limit_pct",
        "dist_to_down_limit_pct",
    ];
    for name in optional_market_cols {
        if let Ok(index) = schema.index_of(name)
            && index >= 26
        {
            projected_roots.push(index);
        }
    }
    projected_roots.sort_unstable();
    projected_roots.dedup();
    let mask = ProjectionMask::roots(builder.parquet_schema(), projected_roots);

    let file_meta = builder.metadata().clone();
    let mut rg_end_offsets = Vec::with_capacity(file_meta.num_row_groups());
    let mut running = 0usize;
    for rg_idx in 0..file_meta.num_row_groups() {
        running += usize::try_from(file_meta.row_group(rg_idx).num_rows())?;
        rg_end_offsets.push(running);
    }

    let mut batches = builder.with_projection(mask).build()?;
    let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).expect("Unix epoch is valid");
    let mut total_rows = 0usize;
    let mut current_rg = 0usize;
    let mut trade_dates = BTreeSet::new();
    let mut end_date_codes = HashSet::new();
    let mut matching_row_groups = BTreeSet::new();
    let mut market_state_accumulator = MarketStateByDateAccumulator::new();

    while let Some(batch) = batches.next() {
        let batch = batch?;
        let ts_codes = string_column_by_name(&batch, "ts_code")?;
        let trade_dates_col = array_column_by_name::<Date32Array>(&batch, "trade_date")?;
        let opens = array_column_by_name::<Float64Array>(&batch, "open")?;
        let closes = array_column_by_name::<Float64Array>(&batch, "close")?;
        let volumes = array_column_by_name::<Float64Array>(&batch, "volume")?;
        let chg_ds = array_column_by_name::<Float64Array>(&batch, "chg_d")?;
        let raw_market_amounts = optional_float_column_by_name(&batch, RAW_MARKET_AMOUNT_FACTOR)?;
        let net_mfs = optional_float_column_by_name(&batch, "net_mf_amount_to_amount_pct")?;
        let dist_ups = optional_float_column_by_name(&batch, "dist_to_up_limit_pct")?;
        let dist_downs = optional_float_column_by_name(&batch, "dist_to_down_limit_pct")?;

        for row_index in 0..batch.num_rows() {
            while current_rg < rg_end_offsets.len() && total_rows >= rg_end_offsets[current_rg] {
                current_rg += 1;
            }
            let trade_date = epoch
                .checked_add_signed(chrono::Duration::days(i64::from(
                    trade_dates_col.value(row_index),
                )))
                .ok_or_else(|| anyhow::anyhow!("cached trade_date is out of range"))?;
            trade_dates.insert(trade_date);
            let code = ts_codes.value(row_index);
            if collect_end_date_codes && trade_date == end_date {
                end_date_codes.insert(code.to_string());
            }
            if !candidate_codes.is_empty() && candidate_codes.contains(code) {
                matching_row_groups.insert(current_rg);
            }
            market_state_accumulator.observe_values(
                trade_date,
                opens.value(row_index),
                closes.value(row_index),
                volumes.value(row_index),
                optional_float_value(chg_ds, row_index),
                raw_market_amounts.and_then(|col| optional_float_value(col, row_index)),
                net_mfs.and_then(|col| optional_float_value(col, row_index)),
                dist_ups.and_then(|col| optional_float_value(col, row_index)),
                dist_downs.and_then(|col| optional_float_value(col, row_index)),
            );
            total_rows += 1;
        }
    }

    Ok(PreparedParquetMarketStateScan {
        total_rows,
        trade_dates,
        end_date_codes,
        matching_row_groups: matching_row_groups.into_iter().collect(),
        market_state_accumulator,
    })
}

fn optional_float_column_by_name<'a>(
    batch: &'a RecordBatch,
    name: &str,
) -> anyhow::Result<Option<&'a Float64Array>> {
    match batch.schema().index_of(name) {
        Ok(index) => Ok(Some(array_column::<Float64Array>(batch, index)?)),
        Err(_) => Ok(None),
    }
}

fn decode_prepared_cache_rows_for_codes_from_file(
    file: std::fs::File,
    context_date: Option<NaiveDate>,
    candidate_codes: &BTreeSet<String>,
    matching_row_groups: &[usize],
) -> anyhow::Result<Vec<PreparedRow>> {
    if candidate_codes.is_empty() || matching_row_groups.is_empty() {
        return Ok(Vec::new());
    }
    let mut batches = ParquetRecordBatchReaderBuilder::try_new(file)?
        .with_row_groups(matching_row_groups.to_vec())
        .build()?;
    let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).expect("Unix epoch is valid");
    let mut rows = Vec::new();
    while let Some(batch) = batches.next() {
        let batch = batch?;
        let ts_codes = string_column_by_name(&batch, "ts_code")?;
        let matching_indices: Vec<usize> = (0..batch.num_rows())
            .filter(|&row_index| candidate_codes.contains(ts_codes.value(row_index)))
            .collect();
        if matching_indices.is_empty() {
            continue;
        }
        let schema = batch.schema();
        let trade_dates = array_column_by_name::<Date32Array>(&batch, "trade_date")?;
        let floats = (2..=20)
            .map(|index| array_column::<Float64Array>(&batch, index))
            .collect::<Result<Vec<_>, _>>()?;
        let booleans = (21..=25)
            .map(|index| array_column::<BooleanArray>(&batch, index))
            .collect::<Result<Vec<_>, _>>()?;
        let mut history_factor_columns = Vec::new();
        let mut context_factor_columns = Vec::new();
        for (index, field) in schema.fields().iter().enumerate().skip(26) {
            let column = (
                field.name().to_string(),
                array_column::<Float64Array>(&batch, index)?,
            );
            if is_pick_date_context_factor(&column.0) {
                context_factor_columns.push(column);
            } else {
                history_factor_columns.push(column);
            }
        }
        for row_index in matching_indices {
            let trade_date = epoch
                .checked_add_signed(chrono::Duration::days(i64::from(
                    trade_dates.value(row_index),
                )))
                .ok_or_else(|| anyhow::anyhow!("cached trade_date is out of range"))?;
            let mut db_factors: BTreeMap<String, f64> = history_factor_columns
                .iter()
                .filter_map(|(key, values)| {
                    (!values.is_null(row_index)).then_some((key.clone(), values.value(row_index)))
                })
                .collect();
            if context_date.is_none_or(|date| date == trade_date) {
                db_factors.extend(context_factor_columns.iter().filter_map(|(key, values)| {
                    (!values.is_null(row_index)).then_some((key.clone(), values.value(row_index)))
                }));
            }
            rows.push(PreparedRow {
                ts_code: ts_codes.value(row_index).to_string(),
                trade_date,
                open: floats[0].value(row_index),
                high: floats[1].value(row_index),
                low: floats[2].value(row_index),
                close: floats[3].value(row_index),
                volume: floats[4].value(row_index),
                turnover_n: floats[5].value(row_index),
                turnover_rate: optional_float_value(floats[6], row_index),
                k: floats[7].value(row_index),
                d: floats[8].value(row_index),
                j: floats[9].value(row_index),
                zxdq: optional_float_value(floats[10], row_index),
                zxdkx: optional_float_value(floats[11], row_index),
                dif: floats[12].value(row_index),
                dea: floats[13].value(row_index),
                macd_hist: floats[14].value(row_index),
                ma25: optional_float_value(floats[15], row_index),
                ma60: optional_float_value(floats[16], row_index),
                ma144: optional_float_value(floats[17], row_index),
                chg_d: optional_float_value(floats[18], row_index),
                weekly_ma_bull: booleans[0].value(row_index),
                max_vol_not_bearish: booleans[1].value(row_index),
                v_shrink: booleans[2].value(row_index),
                safe_mode: booleans[3].value(row_index),
                lt_filter: booleans[4].value(row_index),
                db_factors,
            });
        }
    }
    Ok(rows)
}

fn validate_and_merge_pick_date_context_from_file(
    file: std::fs::File,
    candidate_rows: &mut [PreparedRow],
    context_date: NaiveDate,
    end_date_codes: &HashSet<String>,
    candidate_codes: &BTreeSet<String>,
) -> anyhow::Result<bool> {
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)?;
    let schema = builder.schema().clone();
    validate_prepared_parquet_schema(&schema)?;

    let latest_indices = candidate_rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.trade_date == context_date)
        .map(|(index, row)| (row.ts_code.clone(), index))
        .collect::<HashMap<_, _>>();

    let need_context_values = !candidate_codes.is_empty() && !latest_indices.is_empty();
    let mut batches = if need_context_values {
        builder.build()?
    } else {
        let mut projected_roots = vec![0usize, 1];
        for (index, field) in schema.fields().iter().enumerate().skip(26) {
            if !is_pick_date_context_factor(field.name()) {
                projected_roots.push(index);
            }
        }
        let mask = ProjectionMask::roots(builder.parquet_schema(), projected_roots);
        builder.with_projection(mask).build()?
    };

    let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).expect("Unix epoch is valid");
    while let Some(batch) = batches.next() {
        let batch = batch?;
        let batch_schema = batch.schema();
        let ts_codes = string_column_by_name(&batch, "ts_code")?;
        let trade_dates = array_column_by_name::<Date32Array>(&batch, "trade_date")?;

        let mut context_factor_columns = Vec::new();
        for (index, field) in batch_schema.fields().iter().enumerate() {
            let name = field.name();
            if name == "ts_code" || name == "trade_date" || (need_context_values && index < 26) {
                continue;
            }
            let values = array_column::<Float64Array>(&batch, index)?;
            if is_pick_date_context_factor(name) {
                if need_context_values {
                    context_factor_columns.push((name.to_string(), values));
                }
            } else if values.null_count() < values.len() {
                return Ok(false);
            }
        }

        for row_index in 0..batch.num_rows() {
            let trade_date = epoch
                .checked_add_signed(chrono::Duration::days(i64::from(
                    trade_dates.value(row_index),
                )))
                .ok_or_else(|| anyhow::anyhow!("cached trade_date is out of range"))?;
            let code = ts_codes.value(row_index);
            if trade_date != context_date || !end_date_codes.contains(code) {
                return Ok(false);
            }
            if need_context_values && let Some(&target_index) = latest_indices.get(code) {
                let target_factors = &mut candidate_rows[target_index].db_factors;
                for (key, values) in &context_factor_columns {
                    if !values.is_null(row_index) {
                        target_factors.insert(key.clone(), values.value(row_index));
                    }
                }
            }
        }
    }
    Ok(true)
}

fn warn_prepared_cache_gaps_once(
    metadata_path: &Path,
    pick_date: NaiveDate,
    db_data_gaps: &BTreeMap<String, DbDataGap>,
) {
    let warned = WARNED_PREPARED_CACHE_GAPS.get_or_init(|| Mutex::new(BTreeSet::new()));
    let mut warned = warned
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for (table, gap) in db_data_gaps {
        let message = db_data_gap_warning_message(pick_date, table, gap, Some("prepared_cache"));
        let key = format!("{}\n{message}", metadata_path.display());
        if warned.insert(key) {
            eprintln!("{message}");
        }
    }
}

fn decoded_rows_match_db_native_window(
    metadata: &PreparedCacheMetadata,
    requested_start_date: NaiveDate,
    requested_end_date: NaiveDate,
    rows: &[PreparedRow],
) -> bool {
    if metadata.source_table != DB_NATIVE_PREPARED_CACHE_SOURCE
        || metadata.mode.as_deref() == Some("intraday_snapshot")
    {
        return true;
    }
    let trade_dates = rows
        .iter()
        .map(|row| row.trade_date)
        .collect::<BTreeSet<_>>();
    decoded_trade_dates_match_db_native_window(
        metadata,
        requested_start_date,
        requested_end_date,
        &trade_dates,
    )
}

fn decoded_trade_dates_match_db_native_window(
    metadata: &PreparedCacheMetadata,
    requested_start_date: NaiveDate,
    requested_end_date: NaiveDate,
    trade_dates: &BTreeSet<NaiveDate>,
) -> bool {
    if metadata.source_table != DB_NATIVE_PREPARED_CACHE_SOURCE
        || metadata.mode.as_deref() == Some("intraday_snapshot")
    {
        return true;
    }
    let Some(actual_start) = trade_dates.first().copied() else {
        return false;
    };
    actual_start >= requested_start_date
        && trade_dates.last().copied() == Some(requested_end_date)
        && u32::try_from(trade_dates.len())
            .is_ok_and(|len| len >= MIN_DB_NATIVE_WINDOW_TRADING_DAYS)
}

fn metadata_matches(
    metadata: &PreparedCacheMetadata,
    method: Method,
    pick_date: NaiveDate,
    start_date: NaiveDate,
    end_date: NaiveDate,
) -> bool {
    metadata.artifact_version == PREPARED_CACHE_ARTIFACT_VERSION
        && metadata_schema_matches(metadata.schema_version)
        && metadata_method_matches(metadata, method)
        && metadata.pick_date == pick_date
        && metadata_window_matches(metadata, start_date)
        && metadata.end_date == end_date
        && (metadata.source_table == LOCAL_DERIVED_PREPARED_CACHE_SOURCE
            || metadata.source_table == DB_NATIVE_PREPARED_CACHE_SOURCE)
        && db_native_calc_versions_match(metadata)
}

fn db_native_calc_versions_match(metadata: &PreparedCacheMetadata) -> bool {
    if metadata.source_table != DB_NATIVE_PREPARED_CACHE_SOURCE {
        return true;
    }
    if metadata
        .calc_versions
        .get("price_basis")
        .map(String::as_str)
        != Some(DB_NATIVE_PRICE_BASIS_VERSION)
    {
        return false;
    }

    let macd_matches =
        metadata.calc_versions.get("macd").map(String::as_str) == Some(DB_NATIVE_MACD_CALC_VERSION);
    let monthly_history_matches = metadata
        .calc_versions
        .get("monthly_macd_history")
        .map(String::as_str)
        == Some(DB_NATIVE_MONTHLY_MACD_HISTORY_VERSION);
    monthly_history_matches
        && macd_matches
        && metadata.calc_versions.get("rolling").map(String::as_str)
            == Some(DB_NATIVE_ROLLING_CALC_VERSION)
        && metadata.calc_versions.get("czsc").map(String::as_str)
            == Some(DB_NATIVE_CZSC_CALC_VERSION)
}

fn metadata_window_matches(metadata: &PreparedCacheMetadata, start_date: NaiveDate) -> bool {
    if metadata.start_date == start_date || metadata.mode.as_deref() == Some("intraday_snapshot") {
        return true;
    }
    metadata.source_table == DB_NATIVE_PREPARED_CACHE_SOURCE
        && metadata.start_date >= start_date
        && metadata
            .window_trading_days
            .is_some_and(|days| days >= MIN_DB_NATIVE_WINDOW_TRADING_DAYS)
}

fn metadata_schema_matches(schema_version: u32) -> bool {
    schema_version == PREPARED_CACHE_SCHEMA_VERSION
}

fn metadata_method_matches(metadata: &PreparedCacheMetadata, method: Method) -> bool {
    metadata
        .shared_methods
        .iter()
        .any(|item| item == method.as_str())
}

pub fn history_payload_for_code(rows: &[PreparedRow], code: &str) -> Vec<Value> {
    let mut rows = rows
        .iter()
        .filter(|row| row.ts_code == code)
        .collect::<Vec<_>>();
    rows.sort_by_key(|row| row.trade_date);

    rows.into_iter()
        .filter(|row| prepared_history_row_has_required_values(row))
        .map(prepared_row_to_history_value)
        .collect()
}

/// 单遍扫描 `rows` 并按目标候选股票集合 `codes` 分组生成历史载荷，
/// 避免对多候选逐票重复线性扫描全市场行。
pub fn history_payloads_by_code(
    rows: &[PreparedRow],
    codes: &BTreeSet<String>,
) -> BTreeMap<String, Vec<Value>> {
    if codes.is_empty() {
        return BTreeMap::new();
    }
    let mut grouped: BTreeMap<&str, Vec<&PreparedRow>> = BTreeMap::new();
    for row in rows {
        if codes.contains(row.ts_code.as_str()) {
            grouped.entry(row.ts_code.as_str()).or_default().push(row);
        }
    }
    grouped
        .into_iter()
        .map(|(code, mut group)| {
            group.sort_by_key(|row| row.trade_date);
            let payload = group
                .into_iter()
                .filter(|row| prepared_history_row_has_required_values(row))
                .map(prepared_row_to_history_value)
                .collect();
            (code.to_string(), payload)
        })
        .collect()
}

fn prepared_row_to_history_value(row: &PreparedRow) -> Value {
    json!({
        "trade_date": row.trade_date,
        "open": row.open,
        "high": row.high,
        "low": row.low,
        "close": row.close,
        "volume": row.volume,
        "turnover_n": row.turnover_n,
        "turnover_rate": row.turnover_rate,
        "k": row.k,
        "d": row.d,
        "j": row.j,
        "zxdq": row.zxdq,
        "zxdkx": row.zxdkx,
        "dif": row.dif,
        "dea": row.dea,
        "macd_hist": row.macd_hist,
        "ma25": row.ma25,
        "ma60": row.ma60,
        "ma144": row.ma144,
        "chg_d": row.chg_d,
        "db_factors": row.db_factors,
    })
}

fn prepared_history_row_has_required_values(row: &PreparedRow) -> bool {
    [
        row.open,
        row.high,
        row.low,
        row.close,
        row.volume,
        row.turnover_n,
    ]
    .into_iter()
    .all(f64::is_finite)
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec_pretty(value)?;
    let seq = TEMP_JSON_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp_path = path.with_file_name(format!(
        ".{}.{}.{}.tmp",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("meta.json"),
        std::process::id(),
        seq
    ));
    if let Err(error) = std::fs::write(&temp_path, bytes) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(error.into());
    }
    if let Err(error) = std::fs::rename(&temp_path, path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(error.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn parquet_payload_round_trips_rows() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("prepared.parquet");
        let date = NaiveDate::from_ymd_opt(2026, 5, 25).unwrap();
        let rows = vec![prepared_row_with_factors(
            "000001.SZ",
            date,
            10.0,
            &[("boll_width_pct", 12.3), ("wr_qfq", -87.5)],
        )];

        write_prepared_cache_rows_file(&path, &rows).unwrap();

        let file = open_optional_verified_parquet_file(&path)
            .unwrap()
            .expect("parquet file should open");
        assert_eq!(
            decode_prepared_cache_rows_from_parquet(file, None).unwrap(),
            rows
        );
    }

    #[test]
    fn optimized_factor_key_collection_matches_old_implementation() {
        let rows = test_rows_with_sparse_factors();

        let expected = rows
            .iter()
            .flat_map(|row| row.db_factors.keys().cloned())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();

        assert_eq!(prepared_cache_factor_keys_optimized(&rows), expected);
    }

    #[test]
    fn optimized_record_batch_matches_old_implementation() {
        let rows = test_rows_with_sparse_factors();
        let factor_keys = rows
            .iter()
            .flat_map(|row| row.db_factors.keys().cloned())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        let schema = prepared_cache_schema(&factor_keys);

        let expected = prepared_rows_record_batch_old(&rows, &factor_keys, schema.clone()).unwrap();
        let actual = prepared_rows_record_batch_optimized(&rows, &factor_keys, schema).unwrap();

        assert_record_batches_equal(&actual, &expected);
    }

    fn prepared_rows_record_batch_old(
        rows: &[PreparedRow],
        factor_keys: &[String],
        schema: SchemaRef,
    ) -> anyhow::Result<RecordBatch> {
        let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).expect("Unix epoch is valid");
        let dates = rows
            .iter()
            .map(|row| i32::try_from(row.trade_date.signed_duration_since(epoch).num_days()))
            .collect::<Result<Vec<_>, _>>()?;
        let mut arrays: Vec<ArrayRef> = vec![
            Arc::new(StringArray::from(
                rows.iter()
                    .map(|row| row.ts_code.as_str())
                    .collect::<Vec<_>>(),
            )),
            Arc::new(Date32Array::from(dates)),
            required_f64_array(rows, |row| row.open),
            required_f64_array(rows, |row| row.high),
            required_f64_array(rows, |row| row.low),
            required_f64_array(rows, |row| row.close),
            required_f64_array(rows, |row| row.volume),
            required_f64_array(rows, |row| row.turnover_n),
            optional_f64_array(rows, |row| row.turnover_rate),
            required_f64_array(rows, |row| row.k),
            required_f64_array(rows, |row| row.d),
            required_f64_array(rows, |row| row.j),
            optional_f64_array(rows, |row| row.zxdq),
            optional_f64_array(rows, |row| row.zxdkx),
            required_f64_array(rows, |row| row.dif),
            required_f64_array(rows, |row| row.dea),
            required_f64_array(rows, |row| row.macd_hist),
            optional_f64_array(rows, |row| row.ma25),
            optional_f64_array(rows, |row| row.ma60),
            optional_f64_array(rows, |row| row.ma144),
            optional_f64_array(rows, |row| row.chg_d),
            boolean_array(rows, |row| row.weekly_ma_bull),
            boolean_array(rows, |row| row.max_vol_not_bearish),
            boolean_array(rows, |row| row.v_shrink),
            boolean_array(rows, |row| row.safe_mode),
            boolean_array(rows, |row| row.lt_filter),
        ];
        arrays.extend(factor_keys.iter().map(|key| {
            optional_f64_array(rows, |row| {
                row.db_factors
                    .get(key)
                    .copied()
                    .filter(|value| value.is_finite())
            })
        }));
        Ok(RecordBatch::try_new(schema, arrays)?)
    }

    fn assert_record_batches_equal(actual: &RecordBatch, expected: &RecordBatch) {
        assert_eq!(actual.schema(), expected.schema());
        assert_eq!(actual.num_rows(), expected.num_rows());
        assert_eq!(actual.num_columns(), expected.num_columns());

        for index in 0..actual.num_columns() {
            let actual_column = actual.column(index);
            let expected_column = expected.column(index);
            assert_eq!(actual_column.data_type(), expected_column.data_type());
            assert_eq!(actual_column.null_count(), expected_column.null_count());
            match actual_column.data_type() {
                DataType::Utf8 => {
                    let actual = actual_column
                        .as_any()
                        .downcast_ref::<StringArray>()
                        .unwrap();
                    let expected = expected_column
                        .as_any()
                        .downcast_ref::<StringArray>()
                        .unwrap();
                    assert_eq!(
                        actual.iter().collect::<Vec<_>>(),
                        expected.iter().collect::<Vec<_>>()
                    );
                }
                DataType::Date32 => {
                    let actual = actual_column
                        .as_any()
                        .downcast_ref::<Date32Array>()
                        .unwrap();
                    let expected = expected_column
                        .as_any()
                        .downcast_ref::<Date32Array>()
                        .unwrap();
                    assert_eq!(
                        actual.iter().collect::<Vec<_>>(),
                        expected.iter().collect::<Vec<_>>()
                    );
                }
                DataType::Float64 => {
                    let actual = actual_column
                        .as_any()
                        .downcast_ref::<Float64Array>()
                        .unwrap();
                    let expected = expected_column
                        .as_any()
                        .downcast_ref::<Float64Array>()
                        .unwrap();
                    let actual = actual
                        .iter()
                        .map(|value| value.map(f64::to_bits))
                        .collect::<Vec<_>>();
                    let expected = expected
                        .iter()
                        .map(|value| value.map(f64::to_bits))
                        .collect::<Vec<_>>();
                    assert_eq!(actual, expected);
                }
                DataType::Boolean => {
                    let actual = actual_column
                        .as_any()
                        .downcast_ref::<BooleanArray>()
                        .unwrap();
                    let expected = expected_column
                        .as_any()
                        .downcast_ref::<BooleanArray>()
                        .unwrap();
                    assert_eq!(
                        actual.iter().collect::<Vec<_>>(),
                        expected.iter().collect::<Vec<_>>()
                    );
                }
                data_type => panic!("unexpected prepared cache test data type: {data_type:?}"),
            }
        }
    }

    fn test_rows_with_sparse_factors() -> Vec<PreparedRow> {
        let mut first = prepared_row_with_factors(
            "000001.SZ",
            NaiveDate::from_ymd_opt(2026, 5, 25).unwrap(),
            10.0,
            &[("z_factor", 1.0), ("a_factor", 2.0)],
        );
        first.turnover_rate = None;
        first.db_factors.insert("nan_factor".to_string(), f64::NAN);

        let mut second = prepared_row_with_factors(
            "000002.SZ",
            NaiveDate::from_ymd_opt(2026, 5, 26).unwrap(),
            11.0,
            &[("m_factor", 3.0), ("z_factor", 4.0)],
        );
        second.ma144 = None;

        let mut third = prepared_row_with_factors(
            "000003.SZ",
            NaiveDate::from_ymd_opt(2026, 5, 27).unwrap(),
            12.0,
            &[("a_factor", 5.0), ("m_factor", 6.0)],
        );
        third
            .db_factors
            .insert("inf_factor".to_string(), f64::INFINITY);

        vec![first, second, third]
    }

    fn prepared_row_with_factors(
        code: &str,
        trade_date: NaiveDate,
        close: f64,
        factors: &[(&str, f64)],
    ) -> PreparedRow {
        PreparedRow {
            ts_code: code.to_string(),
            trade_date,
            open: close - 0.5,
            high: close + 1.0,
            low: close - 1.0,
            close,
            volume: 1000.0,
            turnover_n: 12.0,
            turnover_rate: Some(1.5),
            k: 50.0,
            d: 40.0,
            j: 60.0,
            zxdq: Some(10.2),
            zxdkx: Some(10.1),
            dif: 0.3,
            dea: 0.2,
            macd_hist: 0.1,
            ma25: Some(10.0),
            ma60: Some(9.8),
            ma144: None,
            chg_d: Some(1.2),
            weekly_ma_bull: true,
            max_vol_not_bearish: false,
            v_shrink: true,
            safe_mode: false,
            lt_filter: true,
            db_factors: factors
                .iter()
                .map(|(key, value)| ((*key).to_string(), *value))
                .collect::<BTreeMap<_, _>>(),
        }
    }

    fn db_native_concurrent_fixture(
        start_date: NaiveDate,
        pick_date: NaiveDate,
        chg_d: f64,
        wr_qfq: f64,
        sse50_close: f64,
    ) -> PreparedDataset {
        let mut rows = (0..234)
            .map(|offset| {
                let mut row = prepared_row_with_factors(
                    "000001.SZ",
                    start_date + chrono::Duration::days(offset),
                    10.0 + offset as f64 * 0.01,
                    &[("wr_qfq", wr_qfq)],
                );
                row.chg_d = Some(chg_d);
                row
            })
            .collect::<Vec<_>>();
        let mut latest = prepared_row_with_factors(
            "000001.SZ",
            pick_date,
            12.0,
            &[
                ("wr_qfq", wr_qfq),
                ("market_index_sse50_idx_close", sse50_close),
            ],
        );
        latest.chg_d = Some(chg_d);
        rows.push(latest);
        PreparedDataset {
            rows,
            db_data_gaps: BTreeMap::new(),
        }
    }

    fn market_up_ratio_for(cache: &PreparedSelectionCache, pick_date: NaiveDate) -> f64 {
        cache
            .market_state_by_date
            .get(&pick_date)
            .and_then(|factors| {
                factors.iter().find_map(|(k, v)| match v {
                    crate::factors::types::FactorValue::Number(n) if k == "market_up_ratio" => {
                        Some(*n)
                    }
                    _ => None,
                })
            })
            .expect("market_up_ratio present")
    }

    fn latest_factor(cache: &PreparedSelectionCache, pick_date: NaiveDate, key: &str) -> f64 {
        cache
            .candidate_rows
            .iter()
            .find(|row| row.trade_date == pick_date)
            .and_then(|row| row.db_factors.get(key).copied())
            .unwrap_or_else(|| panic!("missing pick_date factor {key}"))
    }

    fn atomically_publish_cache_copy(src_root: &Path, dst_root: &Path, pick_date: NaiveDate) {
        let src = prepared_cache_paths(src_root, pick_date, false);
        let dst = prepared_cache_paths(dst_root, pick_date, false);
        for (src_file, dst_file) in [
            (&src.data_path, &dst.data_path),
            (&src.context_data_path, &dst.context_data_path),
            (&src.meta_path, &dst.meta_path),
        ] {
            let tmp = dst_file.with_extension("swap.tmp");
            std::fs::copy(src_file, &tmp).unwrap();
            std::fs::rename(&tmp, dst_file).unwrap();
        }
    }

    #[test]
    fn selection_cache_stays_consistent_when_cache_is_replaced_between_passes() {
        let root_a = tempfile::tempdir().unwrap();
        let root_b = tempfile::tempdir().unwrap();
        let pick_date = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();
        let start_date = NaiveDate::from_ymd_opt(2025, 6, 13).unwrap();

        let ds_a = db_native_concurrent_fixture(start_date, pick_date, 5.0, 20.0, 3000.0);
        let ds_b = db_native_concurrent_fixture(start_date, pick_date, -5.0, 60.0, 4000.0);
        write_db_native_prepared_dataset(
            root_a.path(),
            Method::Pbm,
            pick_date,
            start_date,
            pick_date,
            235,
            &ds_a,
        )
        .unwrap();
        write_db_native_prepared_dataset(
            root_b.path(),
            Method::Pbm,
            pick_date,
            start_date,
            pick_date,
            235,
            &ds_b,
        )
        .unwrap();

        let codes = BTreeSet::from(["000001.SZ".to_string()]);
        let mut swapped = false;
        let cache = load_prepared_selection_cache_for_mode_with_hooks(
            root_a.path(),
            Method::Pbm,
            pick_date,
            start_date,
            pick_date,
            false,
            &codes,
            || {},
            || {
                if !swapped {
                    swapped = true;
                    atomically_publish_cache_copy(root_b.path(), root_a.path(), pick_date);
                }
            },
        )
        .unwrap()
        .expect("consistent snapshot from bound handle");

        assert!(swapped);
        // 绝不允许把缓存 A 的 market_up_ratio=1.0 与缓存 B 的 wr_qfq=60.0 / sse50=4000.0 混拼
        assert_eq!(market_up_ratio_for(&cache, pick_date), 1.0);
        assert_eq!(latest_factor(&cache, pick_date, "wr_qfq"), 20.0);
        assert_eq!(
            latest_factor(&cache, pick_date, "market_index_sse50_idx_close"),
            3000.0
        );
    }

    #[test]
    fn selection_cache_retries_cleanly_when_cache_is_replaced_during_snapshot_open() {
        let root_a = tempfile::tempdir().unwrap();
        let root_b = tempfile::tempdir().unwrap();
        let pick_date = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();
        let start_date = NaiveDate::from_ymd_opt(2025, 6, 13).unwrap();

        let ds_a = db_native_concurrent_fixture(start_date, pick_date, 5.0, 20.0, 3000.0);
        let ds_b = db_native_concurrent_fixture(start_date, pick_date, -5.0, 60.0, 4000.0);
        write_db_native_prepared_dataset(
            root_a.path(),
            Method::Pbm,
            pick_date,
            start_date,
            pick_date,
            235,
            &ds_a,
        )
        .unwrap();
        write_db_native_prepared_dataset(
            root_b.path(),
            Method::Pbm,
            pick_date,
            start_date,
            pick_date,
            235,
            &ds_b,
        )
        .unwrap();

        let codes = BTreeSet::from(["000001.SZ".to_string()]);
        let mut swapped = false;
        let cache = load_prepared_selection_cache_for_mode_with_hooks(
            root_a.path(),
            Method::Pbm,
            pick_date,
            start_date,
            pick_date,
            false,
            &codes,
            || {
                if !swapped {
                    swapped = true;
                    atomically_publish_cache_copy(root_b.path(), root_a.path(), pick_date);
                }
            },
            || {},
        )
        .unwrap()
        .expect("retried snapshot should succeed with consistent cache B");

        assert!(swapped);
        assert_eq!(market_up_ratio_for(&cache, pick_date), 0.0);
        assert_eq!(latest_factor(&cache, pick_date, "wr_qfq"), 60.0);
        assert_eq!(
            latest_factor(&cache, pick_date, "market_index_sse50_idx_close"),
            4000.0
        );
    }

    #[test]
    fn selection_cache_rejects_partial_publish_when_only_data_or_context_is_replaced() {
        let root_a = tempfile::tempdir().unwrap();
        let root_b = tempfile::tempdir().unwrap();
        let pick_date = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();
        let start_date = NaiveDate::from_ymd_opt(2025, 6, 13).unwrap();

        let ds_a = db_native_concurrent_fixture(start_date, pick_date, 5.0, 20.0, 3000.0);
        let ds_b = db_native_concurrent_fixture(start_date, pick_date, -5.0, 60.0, 4000.0);
        write_db_native_prepared_dataset(
            root_a.path(),
            Method::Pbm,
            pick_date,
            start_date,
            pick_date,
            235,
            &ds_a,
        )
        .unwrap();
        write_db_native_prepared_dataset(
            root_b.path(),
            Method::Pbm,
            pick_date,
            start_date,
            pick_date,
            235,
            &ds_b,
        )
        .unwrap();

        let src_b = prepared_cache_paths(root_b.path(), pick_date, false);
        let dst_a = prepared_cache_paths(root_a.path(), pick_date, false);
        let codes = BTreeSet::from(["000001.SZ".to_string()]);

        // 阶段 1：写方刚完成主 Parquet 替换，context.parquet 与 meta.json 仍为 A 代。
        std::fs::copy(&src_b.data_path, &dst_a.data_path).unwrap();
        assert!(
            load_prepared_selection_cache_for_mode(
                root_a.path(),
                Method::Pbm,
                pick_date,
                start_date,
                pick_date,
                false,
                &codes,
            )
            .unwrap()
            .is_none(),
            "must never mix B-gen main parquet with A-gen context/meta"
        );
        assert!(
            load_prepared_dataset_for_mode(
                root_a.path(),
                Method::Pbm,
                pick_date,
                start_date,
                pick_date,
                false,
            )
            .unwrap()
            .is_none(),
            "full dataset loader must also reject partial B-gen main parquet"
        );

        // 阶段 2：写方完成主 Parquet + context.parquet 替换，meta.json 仍为 A 代。
        std::fs::copy(&src_b.context_data_path, &dst_a.context_data_path).unwrap();
        assert!(
            load_prepared_selection_cache_for_mode(
                root_a.path(),
                Method::Pbm,
                pick_date,
                start_date,
                pick_date,
                false,
                &codes,
            )
            .unwrap()
            .is_none(),
            "must reject B-gen data+context while meta.json is still A-gen"
        );

        // 阶段 3：写方最后发布 meta.json，三文件代际一致后应正常返回完整 B 代。
        std::fs::copy(&src_b.meta_path, &dst_a.meta_path).unwrap();
        let cache = load_prepared_selection_cache_for_mode(
            root_a.path(),
            Method::Pbm,
            pick_date,
            start_date,
            pick_date,
            false,
            &codes,
        )
        .unwrap()
        .expect("complete B-gen snapshot should load cleanly");
        assert_eq!(market_up_ratio_for(&cache, pick_date), 0.0);
        assert_eq!(latest_factor(&cache, pick_date, "wr_qfq"), 60.0);
        assert_eq!(
            latest_factor(&cache, pick_date, "market_index_sse50_idx_close"),
            4000.0
        );

        // 阶段 4：若声明存在 context.parquet 但文件丢失（如替换中被删除），必须拒绝。
        std::fs::remove_file(&dst_a.context_data_path).unwrap();
        assert!(
            load_prepared_selection_cache_for_mode(
                root_a.path(),
                Method::Pbm,
                pick_date,
                start_date,
                pick_date,
                false,
                &codes,
            )
            .unwrap()
            .is_none(),
            "missing expected context parquet must not silently return partial factors"
        );
    }

    #[test]
    fn stream_writer_stamps_snapshot_id_and_legacy_caches_remain_compatible() {
        let root_stream = tempfile::tempdir().unwrap();
        let root_legacy = tempfile::tempdir().unwrap();
        let pick_date = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();
        let start_date = NaiveDate::from_ymd_opt(2025, 6, 13).unwrap();

        let ds_stream = db_native_concurrent_fixture(start_date, pick_date, -5.0, 60.0, 4000.0);
        let ds_legacy = db_native_concurrent_fixture(start_date, pick_date, 5.0, 20.0, 3000.0);

        // 1. 流式写入器写出完整一代并带 snapshot_id / has_context_file。
        let factor_keys = vec![
            "wr_qfq".to_string(),
            "market_index_sse50_idx_close".to_string(),
        ];
        let mut writer = DbNativePreparedCacheStreamWriter::new(
            root_stream.path(),
            Method::Pbm,
            pick_date,
            start_date,
            pick_date,
            235,
            factor_keys,
            BTreeMap::new(),
        )
        .unwrap();
        writer.write_rows(&ds_stream.rows).unwrap();
        let trade_dates = ds_stream
            .rows
            .iter()
            .map(|row| row.trade_date)
            .collect::<BTreeSet<_>>();
        writer
            .finish(ds_stream.rows.len(), 1, &trade_dates)
            .unwrap();

        let stream_paths = prepared_cache_paths(root_stream.path(), pick_date, false);
        let stream_meta: PreparedCacheMetadata =
            serde_json::from_slice(&std::fs::read(&stream_paths.meta_path).unwrap()).unwrap();
        assert!(stream_meta.snapshot_id.is_some());
        assert_eq!(stream_meta.has_context_file, Some(true));

        // 2. 旧版缓存（无 snapshot_id / has_context_file）可正常读取。
        let legacy_paths = prepared_cache_paths(root_legacy.path(), pick_date, false);
        write_prepared_cache_rows_file_with_keys(
            &legacy_paths.data_path,
            &ds_legacy.rows,
            &["wr_qfq".to_string()],
            None,
        )
        .unwrap();
        let context_rows = ds_legacy
            .rows
            .iter()
            .filter(|row| row.trade_date == pick_date)
            .collect::<Vec<_>>();
        write_prepared_cache_row_refs_file(
            &legacy_paths.context_data_path,
            &context_rows,
            &["market_index_sse50_idx_close".to_string()],
            None,
        )
        .unwrap();
        let legacy_meta = build_db_native_metadata(
            Method::Pbm,
            pick_date,
            start_date,
            pick_date,
            235,
            &ds_legacy.rows,
            &BTreeMap::new(),
        );
        assert!(legacy_meta.snapshot_id.is_none());
        write_json(&legacy_paths.meta_path, &legacy_meta).unwrap();

        let codes = BTreeSet::from(["000001.SZ".to_string()]);
        let loaded_legacy = load_prepared_selection_cache_for_mode(
            root_legacy.path(),
            Method::Pbm,
            pick_date,
            start_date,
            pick_date,
            false,
            &codes,
        )
        .unwrap()
        .expect("legacy cache without snapshot_id must remain readable");
        assert_eq!(market_up_ratio_for(&loaded_legacy, pick_date), 1.0);
        assert_eq!(latest_factor(&loaded_legacy, pick_date, "wr_qfq"), 20.0);
        assert_eq!(
            latest_factor(&loaded_legacy, pick_date, "market_index_sse50_idx_close"),
            3000.0
        );

        // 3. 新版流式写入器若仅替换了旧版缓存的主 Parquet，立即被拒绝而非混读。
        std::fs::copy(&stream_paths.data_path, &legacy_paths.data_path).unwrap();
        assert!(
            load_prepared_selection_cache_for_mode(
                root_legacy.path(),
                Method::Pbm,
                pick_date,
                start_date,
                pick_date,
                false,
                &codes,
            )
            .unwrap()
            .is_none(),
            "new-gen data.parquet must not mix with legacy context/meta"
        );
    }
}
