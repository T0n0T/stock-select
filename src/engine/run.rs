use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use chrono::NaiveDate;
use serde_json::{Value, json};

use crate::cache::{
    PreparedSelectionCache, history_payloads_by_code, load_prepared_selection_cache_for_mode,
    prepared_cache_start_date,
};
use crate::data::czsc::refresh_live_czsc_factors;
use crate::data::{
    DataCapability, DataFreshness, DataSourceDescriptor, EodMarketDataProvider, MarketDataProvider,
    MarketRegimeInputs, ScreeningDataLoad,
};
use crate::db::{MarketDataSource, MarketRepository, StreamOrder};
use crate::display::fill_missing_display_instrument_info;
use crate::engine::artifacts::{
    ArtifactFileRef, ArtifactProvenance, ArtifactStore, SelectionArtifactManifest,
    SelectionRunPaths, artifact_key_for_run, generate_run_id, sha256_bytes_hex,
};
use crate::engine::candidates::{
    CandidateFactorProvider, CandidatePayloadFactorProvider, candidate_from_json,
};
use crate::engine::entry::{
    EntryContext, assess_ranked_entries_with_context,
    load_score_entry_policy_for_method_with_sha256,
};
use crate::engine::inference::{
    ModelRegistry, ModelRoutingManifest, RankingModel, parse_model_routing_manifest,
    resolve_method_model_artifacts_for_mode_with_overrides, select_routed_model_key,
};
use crate::engine::types::{
    DisplayRow, FactorRow, FactorValue, RankedCandidate, SelectionCandidate,
};
use crate::environment::ResolvedEnvironment;
use crate::factors::artifact::FactorArtifactWriter;
use crate::factors::market_state::MarketStateByDateAccumulator;
use crate::factors::registry::build_candidate_factor_rows_with_market_state;
use crate::factors::series::FactorList;
use crate::methods::{EnrichContext, enrichers_for_required_features, method_spec};
use crate::model::{
    Candidate, DbDataGap, InstrumentInfo, IntradayTodayBar, MarketRow, Method, PreparedDataset,
    PreparedRow,
};
use crate::screening::load_db_native_prepared_window_with_loader;

const FEATURE_VECTORS_ARTIFACT: &str = "feature_vectors.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionRunRequest {
    pub method: Method,
    pub pick_date: NaiveDate,
    pub runtime_root: PathBuf,
    pub duckdb_path: String,
    pub intraday: bool,
    pub candidates_path: PathBuf,
    pub model_path: Option<PathBuf>,
    pub model_feature_metadata_path: Option<PathBuf>,
    pub environment: Option<ResolvedEnvironment>,
    pub record: bool,
    pub record_window_trading_days: Option<usize>,
    pub record_limit: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionRunResult {
    pub artifact_key: String,
    pub run_id: String,
    pub run_dir: PathBuf,
    pub rows: usize,
}

pub fn run_selection(request: SelectionRunRequest) -> anyhow::Result<SelectionRunResult> {
    let configured = !request.duckdb_path.trim().is_empty();
    let repo = MarketRepository::new(&request.duckdb_path);
    if request.intraday {
        let provider = LegacyIntradayMetadataProvider {
            history: repo,
            configured,
        };
        run_selection_with_provider(request, &provider)
    } else {
        let provider = EodMarketDataProvider::with_configured(repo, configured);
        run_selection_with_provider(request, &provider)
    }
}

struct LegacyIntradayMetadataProvider {
    history: MarketRepository,
    configured: bool,
}

impl MarketDataProvider for LegacyIntradayMetadataProvider {
    fn descriptor(&self) -> DataSourceDescriptor {
        let caps = if self.configured {
            vec![DataCapability::InstrumentMetadata]
        } else {
            Vec::new()
        };
        DataSourceDescriptor::new(
            "duckdb_intraday_metadata",
            DataFreshness::IntradaySnapshot {
                trade_time: "15:00:00".to_string(),
            },
            caps,
        )
    }

    fn load_screening_data(&self, _pick_date: NaiveDate) -> anyhow::Result<ScreeningDataLoad> {
        anyhow::bail!("legacy intraday metadata provider does not support screening data load")
    }

    fn stream_screening_rows(
        &self,
        _pick_date: NaiveDate,
        _order: StreamOrder,
        _consume: &mut dyn FnMut(MarketRow) -> anyhow::Result<()>,
    ) -> anyhow::Result<BTreeMap<String, DbDataGap>> {
        anyhow::bail!("legacy intraday metadata provider does not support streaming rows")
    }

    fn load_index_history(
        &self,
        ts_code: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> anyhow::Result<Vec<MarketRow>> {
        self.history
            .fetch_index_history(ts_code, start_date, end_date)
    }

    fn load_market_regime_inputs(
        &self,
        _pick_date: NaiveDate,
    ) -> anyhow::Result<Option<MarketRegimeInputs>> {
        Ok(None)
    }

    fn load_instrument_info(
        &self,
        codes: &[String],
    ) -> anyhow::Result<BTreeMap<String, InstrumentInfo>> {
        if !self.configured || codes.is_empty() {
            return Ok(BTreeMap::new());
        }
        self.history.fetch_instrument_info(codes)
    }
}

pub fn run_selection_with_provider(
    request: SelectionRunRequest,
    provider: &dyn MarketDataProvider,
) -> anyhow::Result<SelectionRunResult> {
    run_selection_with_provider_and_cache(request, provider, None)
}

pub fn run_selection_with_provider_and_cache(
    request: SelectionRunRequest,
    provider: &dyn MarketDataProvider,
    preloaded_cache: Option<PreparedSelectionCache>,
) -> anyhow::Result<SelectionRunResult> {
    let descriptor = provider.descriptor();
    let artifact_key = artifact_key_for_run(request.pick_date, request.intraday);
    let paths = SelectionRunPaths::new(&request.runtime_root, request.method, &artifact_key);
    eprintln!(
        "[selection] resolve model method={} runtime_root={}",
        request.method,
        request.runtime_root.display()
    );
    let model_artifacts = resolve_method_model_artifacts_for_mode_with_overrides(
        request.method,
        &request.runtime_root,
        request.intraday,
        request.model_path.as_deref(),
        request.model_feature_metadata_path.as_deref(),
    )?;
    let spec = method_spec(request.method);
    let model = load_runtime_model_bundle(&model_artifacts)?;
    let entry_binding = load_score_entry_policy_for_method_with_sha256(
        model
            .as_ref()
            .and_then(RuntimeModelBundle::single_model_sha256),
        model_artifacts.metadata_path.as_deref(),
        request.method,
    )?;
    let (mut candidates, intraday_bars) = read_candidates_with_intraday_bars(
        &request.candidates_path,
        request.pick_date,
        request.method,
    )?;
    inject_environment_factor(&mut candidates, request.environment.as_ref());
    eprintln!(
        "[selection] loaded candidates rows={} source={}",
        candidates.len(),
        display_candidate_source(&request.runtime_root, &request.candidates_path)
    );
    let candidate_codes = candidates
        .iter()
        .map(|candidate| candidate.code.clone())
        .collect::<BTreeSet<_>>();
    let mut prepared_context = match preloaded_cache {
        Some(cache) => Some(SelectionPreparedContext::from_selection_cache(cache)),
        None => load_prepared_context_for_selection(
            &request.runtime_root,
            &request.duckdb_path,
            request.method,
            request.pick_date,
            request.intraday,
            &candidate_codes,
            provider,
            &descriptor,
        )?,
    };
    if request.intraday && descriptor.supports(DataCapability::LiveCzscStructure) {
        if let Some(context) = prepared_context.as_mut() {
            refresh_live_czsc_factors(
                provider,
                request.pick_date,
                &candidate_codes,
                &mut context.candidate_rows,
            )?;
        }
    }
    let factor_started = Instant::now();
    let mut factors = match factor_rows_from_prepared_context(
        prepared_context.as_ref(),
        request.method,
        request.pick_date,
        request
            .environment
            .as_ref()
            .map(|environment| environment.state.as_str()),
        &candidates,
    )? {
        Some(rows) => rows,
        None => {
            inject_prepared_history_if_available(&mut candidates, prepared_context.as_ref());
            eprintln!("[selection] prepared history injected for payload fallback");
            let factor_provider = CandidatePayloadFactorProvider;
            candidates
                .iter()
                .map(|candidate| factor_provider.factor_row(candidate))
                .collect::<anyhow::Result<Vec<_>>>()?
        }
    };
    eprintln!(
        "[selection] computed factors rows={} elapsed={:.3}s",
        factors.len(),
        factor_started.elapsed().as_secs_f64()
    );
    if !request.intraday {
        let mut required_features = model_bundle_required_features(model.as_ref());
        if let Some(policy) = spec.post_rerank {
            required_features.extend(policy.required_factors().iter().copied());
        }
        let enrich_ctx = EnrichContext {
            runtime_root: &request.runtime_root,
            pick_date: request.pick_date,
            label: "selection run",
        };
        for enricher in enrichers_for_required_features(required_features) {
            let started = Instant::now();
            let _report = enricher.enrich(&enrich_ctx, &mut factors);
            eprintln!(
                "[selection] enricher={} elapsed={:.3}s",
                enricher.id(),
                started.elapsed().as_secs_f64()
            );
        }
    }
    let run_id = generate_run_id();
    let empty_db_data_gaps = BTreeMap::new();
    let db_data_gaps = prepared_context
        .as_ref()
        .map(|context| &context.db_data_gaps)
        .unwrap_or(&empty_db_data_gaps);
    let factor_writer =
        FactorArtifactWriter::new(&request.runtime_root, request.method, &artifact_key);
    factor_writer.write_with_db_data_gaps(
        &factors,
        Some(&request.candidates_path),
        db_data_gaps,
    )?;
    let factor_snapshot = factor_writer.write_run_snapshot(&run_id, &factors)?;
    let (mut ranked, feature_vectors) = rank_candidates(
        &candidates,
        &factors,
        model.as_ref(),
        request.method,
        request.intraday,
    )?;
    let market_regime = if descriptor.supports(DataCapability::MarketRegimeFacts) {
        match provider.load_market_regime_inputs(request.pick_date) {
            Ok(Some(inputs)) => {
                Some(crate::environment::market_regime::assess_daily_market_regime(&inputs))
            }
            Ok(None) => None,
            Err(err) => {
                eprintln!("[selection] market_regime unavailable: {err:#}");
                None
            }
        }
    } else {
        None
    };
    let sentiment_cycle = market_regime
        .as_ref()
        .and_then(|regime| regime.sentiment_cycle.clone());
    if spec.should_assess_entry(entry_binding.is_some()) {
        let entry_ctx = EntryContext {
            pick_date: request.pick_date,
            candidate_count: ranked.len(),
            environment_state: request.environment.as_ref().map(|env| env.state.as_str()),
            sentiment_phase: sentiment_cycle.as_ref().map(|cycle| cycle.phase.as_str()),
            market_score: market_regime
                .as_ref()
                .map(|regime| regime.env_score.total_score),
            intraday: request.intraday,
        };
        assess_ranked_entries_with_context(&mut ranked, entry_binding.as_ref(), &entry_ctx);
    }
    eprintln!(
        "[selection] ranked rows={} feature_vectors={}",
        ranked.len(),
        feature_vectors.len()
    );
    let mut display = display_rows_with_intraday_bars(
        &candidates,
        &ranked,
        request.intraday.then_some(&intraday_bars),
    );
    fill_display_instrument_info_best_effort(&mut display, provider, &descriptor);

    let provenance = match model.as_ref() {
        Some(bundle) => bundle.artifact_provenance()?,
        None => ArtifactProvenance::current(None),
    };
    let store = ArtifactStore::new(&request.runtime_root);
    let persisted_candidates: Vec<SelectionCandidate> = candidates
        .iter()
        .map(SelectionCandidate::without_history_payload)
        .collect();
    let candidates_ref = store.write_enveloped_with_run_id(
        &paths.candidates_path(),
        request.method,
        &artifact_key,
        &run_id,
        provenance.clone(),
        json!({ "rows": persisted_candidates }),
    )?;
    let stale_select_factors_path = paths.run_dir.join("factors.json");
    if stale_select_factors_path.exists() {
        std::fs::remove_file(&stale_select_factors_path)?;
    }
    let ranked_ref = store.write_enveloped_with_run_id(
        &paths.ranked_path(),
        request.method,
        &artifact_key,
        &run_id,
        provenance.clone(),
        json!({ "rows": ranked }),
    )?;
    let feature_vectors_ref = if !feature_vectors.is_empty() {
        Some(store.write_enveloped_with_run_id(
            &paths.feature_vectors_path(),
            request.method,
            &artifact_key,
            &run_id,
            provenance.clone(),
            json!({ "rows": feature_vectors }),
        )?)
    } else {
        if paths.feature_vectors_path().exists() {
            std::fs::remove_file(paths.feature_vectors_path())?;
        }
        None
    };
    let display_ref = store.write_enveloped_with_run_id(
        &paths.display_path(),
        request.method,
        &artifact_key,
        &run_id,
        provenance.clone(),
        json!({ "rows": display }),
    )?;

    let artifacts_manifest = SelectionArtifactManifest {
        display: display_ref,
        ranked: ranked_ref,
        candidates: candidates_ref,
        feature_vectors: feature_vectors_ref,
        factors: ArtifactFileRef {
            path: factor_snapshot.relative_path.clone(),
            sha256: factor_snapshot.sha256.clone(),
        },
    };
    let mut run_payload = json!({
        "intraday": request.intraday,
        "pick_date": request.pick_date,
        "data_source": descriptor,
        "model_path": model_artifacts.model_path,
        "metadata_path": model_artifacts.metadata_path,
        "score_entry_policy": entry_binding.as_ref().map(|(policy, _)| policy),
        "candidate_source": display_candidate_source(&request.runtime_root, &request.candidates_path),
        "factors_source": factor_snapshot.relative_path,
        "artifacts": artifacts_manifest,
        "environment": {
            "state": request.environment.as_ref().map(|env| env.state.as_str()),
            "reason": request.environment.as_ref().and_then(|env| env.reason.as_deref()),
            "source": request.environment.as_ref().map(|env| env.source.as_str()),
            "interval_start": request.environment.as_ref().and_then(|env| env.interval_start),
            "interval_end": request.environment.as_ref().and_then(|env| env.interval_end),
        },
        "record": {
            "enabled": request.record,
            "window_trading_days": request.record_window_trading_days,
            "limit": request.record_limit,
        },
        "rows": ranked.len(),
    });
    if let (Some(cycle), Some(object)) = (&sentiment_cycle, run_payload.as_object_mut()) {
        object.insert("sentiment_cycle".to_string(), json!(cycle));
    }
    if let (Some(regime), Some(object)) = (&market_regime, run_payload.as_object_mut()) {
        object.insert("market_env_score".to_string(), json!(regime.env_score));
    }
    // 最终原子发布 run.json 作为整批提交清单。
    store.write_enveloped_with_run_id(
        &paths.run_path(),
        request.method,
        &artifact_key,
        &run_id,
        provenance,
        run_payload,
    )?;
    if let Err(err) = factor_writer.prune_superseded_run_snapshots(&run_id) {
        eprintln!("[selection] warning: failed to prune superseded factor snapshots: {err:#}");
    }
    eprintln!(
        "[selection] wrote artifacts dir={} run_id={}",
        paths.run_dir.display(),
        run_id
    );

    Ok(SelectionRunResult {
        artifact_key,
        run_id,
        run_dir: paths.run_dir,
        rows: ranked.len(),
    })
}

fn fill_display_instrument_info_best_effort(
    display: &mut [DisplayRow],
    provider: &dyn MarketDataProvider,
    descriptor: &DataSourceDescriptor,
) {
    if !descriptor.supports(DataCapability::InstrumentMetadata) {
        return;
    }
    let missing_codes: Vec<String> = display
        .iter()
        .filter(|row| {
            row.name.as_deref().map(str::trim).is_none_or(str::is_empty)
                || row
                    .industry
                    .as_deref()
                    .map(str::trim)
                    .is_none_or(str::is_empty)
        })
        .map(|row| row.code.clone())
        .collect();
    if missing_codes.is_empty() {
        return;
    }
    if let Ok(instruments) = provider.load_instrument_info(&missing_codes) {
        fill_missing_display_instrument_info(display, &instruments);
    }
}

fn inject_environment_factor(
    candidates: &mut [SelectionCandidate],
    environment: Option<&ResolvedEnvironment>,
) {
    let Some(environment) = environment else {
        return;
    };
    for candidate in candidates {
        if let Some(object) = candidate.raw_payload.as_object_mut() {
            object.insert("env".to_string(), Value::String(environment.state.clone()));
        }
    }
}

#[cfg(test)]
fn read_candidates(
    path: &Path,
    pick_date: NaiveDate,
    method: Method,
) -> anyhow::Result<Vec<SelectionCandidate>> {
    read_candidates_with_intraday_bars(path, pick_date, method).map(|(candidates, _)| candidates)
}

fn read_candidates_with_intraday_bars(
    path: &Path,
    pick_date: NaiveDate,
    method: Method,
) -> anyhow::Result<(Vec<SelectionCandidate>, BTreeMap<String, IntradayTodayBar>)> {
    #[derive(serde::Deserialize)]
    struct ScreenCandidates {
        method: Method,
        pick_date: NaiveDate,
        candidates: Vec<Value>,
        #[serde(default)]
        intraday_bars: BTreeMap<String, IntradayTodayBar>,
    }

    let payload: ScreenCandidates = serde_json::from_slice(&std::fs::read(path)?)?;
    anyhow::ensure!(
        payload.method == method,
        "candidate method does not match {method}"
    );
    anyhow::ensure!(
        payload.pick_date == pick_date,
        "candidate pick_date does not match {pick_date}"
    );
    let mut intraday_bars = payload.intraday_bars;
    let candidates = payload
        .candidates
        .iter()
        .map(|row| {
            let candidate = candidate_from_json(row, pick_date, method)?;
            if !intraday_bars.contains_key(&candidate.code)
                && let Some(bar_val) = row.get("today_bar")
                && !bar_val.is_null()
            {
                let bar: IntradayTodayBar = serde_json::from_value(bar_val.clone())?;
                intraday_bars.insert(candidate.code.clone(), bar);
            }
            Ok(candidate)
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok((candidates, intraday_bars))
}

fn display_candidate_source(runtime_root: &Path, candidates_path: &Path) -> String {
    candidates_path
        .strip_prefix(runtime_root)
        .unwrap_or(candidates_path)
        .to_string_lossy()
        .to_string()
}

struct SelectionPreparedContext {
    candidate_rows: Vec<PreparedRow>,
    market_state_by_date: BTreeMap<NaiveDate, FactorList>,
    db_data_gaps: BTreeMap<String, DbDataGap>,
}

impl SelectionPreparedContext {
    fn from_selection_cache(cache: PreparedSelectionCache) -> Self {
        Self {
            candidate_rows: cache.candidate_rows,
            market_state_by_date: cache.market_state_by_date,
            db_data_gaps: cache.db_data_gaps,
        }
    }

    fn from_full_dataset(dataset: PreparedDataset, candidate_codes: &BTreeSet<String>) -> Self {
        let mut market_state_accumulator = MarketStateByDateAccumulator::new();
        let mut candidate_rows = Vec::new();
        for row in dataset.rows {
            market_state_accumulator.observe_row(&row);
            if candidate_codes.contains(row.ts_code.as_str()) {
                candidate_rows.push(row);
            }
        }
        Self {
            candidate_rows,
            market_state_by_date: market_state_accumulator.finish(),
            db_data_gaps: dataset.db_data_gaps,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn load_prepared_context_for_selection(
    runtime_root: &Path,
    duckdb_path: &str,
    method: Method,
    pick_date: NaiveDate,
    intraday: bool,
    candidate_codes: &BTreeSet<String>,
    provider: &dyn MarketDataProvider,
    descriptor: &DataSourceDescriptor,
) -> anyhow::Result<Option<SelectionPreparedContext>> {
    let start_date = prepared_cache_start_date(pick_date);
    if let Some(cache) = load_prepared_selection_cache_for_mode(
        runtime_root,
        method,
        pick_date,
        start_date,
        pick_date,
        intraday,
        candidate_codes,
    )? {
        return Ok(Some(SelectionPreparedContext::from_selection_cache(cache)));
    }
    // Without a cache, selection needs the same history factors; rebuild the EOD window in memory
    // instead of silently degrading to payload-only factors. Intraday has no in-memory rebuild path.
    if intraday
        || descriptor.freshness.is_intraday()
        || !descriptor.supports(DataCapability::DailyOhlcvHistory)
    {
        return Ok(None);
    }
    eprintln!("[selection] prepared cache missing; rebuilding EOD window in memory");
    Ok(load_db_native_prepared_window_with_loader(
        duckdb_path,
        pick_date,
        |_path, _start, _end| Ok(provider.load_screening_data(pick_date)?.dataset),
    )?
    .map(|dataset| SelectionPreparedContext::from_full_dataset(dataset, candidate_codes)))
}

fn inject_prepared_history_if_available(
    candidates: &mut [SelectionCandidate],
    prepared_context: Option<&SelectionPreparedContext>,
) {
    let needed_codes = candidates
        .iter()
        .filter(|candidate| !candidate_has_complete_history(candidate))
        .map(|candidate| candidate.code.clone())
        .collect::<BTreeSet<_>>();
    if needed_codes.is_empty() {
        return;
    }
    let Some(context) = prepared_context else {
        return;
    };

    let histories_by_code = history_payloads_by_code(&context.candidate_rows, &needed_codes);
    for candidate in candidates {
        if candidate_has_complete_history(candidate) {
            continue;
        }
        let Some(history) = histories_by_code.get(&candidate.code) else {
            continue;
        };
        if history.is_empty() {
            continue;
        }
        let Some(object) = candidate.raw_payload.as_object_mut() else {
            continue;
        };
        object.insert("history".to_string(), Value::Array(history.clone()));
        object.insert(
            "history_source".to_string(),
            Value::String("prepared_cache".to_string()),
        );
    }
}

fn factor_rows_from_prepared_context(
    prepared_context: Option<&SelectionPreparedContext>,
    method: Method,
    pick_date: NaiveDate,
    environment_state: Option<&str>,
    candidates: &[SelectionCandidate],
) -> anyhow::Result<Option<Vec<FactorRow>>> {
    let Some(context) = prepared_context else {
        return Ok(None);
    };
    let latest_by_code = context
        .candidate_rows
        .iter()
        .filter(|row| row.trade_date == pick_date)
        .map(|row| (row.ts_code.as_str(), row))
        .collect::<BTreeMap<_, _>>();
    let Some(model_candidates) = candidates
        .iter()
        .map(|candidate| candidate_from_prepared(candidate, &latest_by_code, pick_date))
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(None);
    };
    let prepared_refs = context.candidate_rows.iter().collect::<Vec<&PreparedRow>>();
    Ok(Some(build_candidate_factor_rows_with_market_state(
        &model_candidates,
        &prepared_refs,
        method,
        environment_state,
        &context.market_state_by_date,
    )))
}

fn candidate_from_prepared(
    candidate: &SelectionCandidate,
    latest_by_code: &BTreeMap<&str, &PreparedRow>,
    pick_date: NaiveDate,
) -> Option<Candidate> {
    let latest = latest_by_code.get(candidate.code.as_str()).copied();
    Some(Candidate {
        code: candidate.code.clone(),
        pick_date,
        close: candidate.close.or_else(|| latest.map(|row| row.close))?,
        turnover_n: candidate
            .turnover_n
            .or_else(|| latest.map(|row| row.turnover_n))?,
        signal: candidate.signal.clone(),
    })
}

fn candidate_has_complete_history(candidate: &SelectionCandidate) -> bool {
    candidate
        .raw_payload
        .get("history")
        .is_some_and(history_payload_is_complete)
}

fn history_payload_is_complete(value: &Value) -> bool {
    let Some(rows) = value.as_array() else {
        return false;
    };
    !rows.is_empty() && rows.iter().all(history_row_is_complete)
}

fn history_row_is_complete(row: &Value) -> bool {
    has_number(row, "open")
        && has_number(row, "high")
        && has_number(row, "low")
        && has_number(row, "close")
        && (has_number(row, "volume") || has_number(row, "vol"))
        && (has_number(row, "turnover_n") || has_number(row, "turnover_rate"))
}

fn has_number(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_f64).is_some()
}

enum RuntimeModelBundle {
    Single(Box<dyn RankingModel>),
    Routed(RoutedModelBundle),
}

impl RuntimeModelBundle {
    fn single_model_sha256(&self) -> Option<&str> {
        match self {
            Self::Single(model) => model.model_sha256(),
            Self::Routed(_) => None,
        }
    }

    fn artifact_provenance(&self) -> anyhow::Result<ArtifactProvenance> {
        match self {
            Self::Single(model) => {
                let sha256 = model.model_sha256().ok_or_else(|| {
                    anyhow::anyhow!(
                        "loaded ranking model ({}) is missing load-time model_sha256",
                        model.model_format()
                    )
                })?;
                Ok(ArtifactProvenance::current(Some(sha256.to_string())))
            }
            Self::Routed(bundle) => Ok(ArtifactProvenance::for_routed(
                bundle.routing_manifest_sha256.clone(),
                bundle.routed_model_sha256.clone(),
            )),
        }
    }
}

fn model_bundle_required_features<'a>(model: Option<&'a RuntimeModelBundle>) -> Vec<&'a str> {
    let collect_from_model = |m: &'a dyn RankingModel, out: &mut Vec<&'a str>| {
        if let Some(meta) = m.metadata() {
            out.extend(meta.numeric_columns.iter().map(String::as_str));
            out.extend(meta.categorical_columns.iter().map(String::as_str));
        } else {
            out.extend(m.required_features().iter().map(String::as_str));
        }
    };
    let mut features = Vec::new();
    match model {
        Some(RuntimeModelBundle::Single(m)) => collect_from_model(m.as_ref(), &mut features),
        Some(RuntimeModelBundle::Routed(bundle)) => {
            for route_model in bundle.models.values() {
                match route_model {
                    RuntimeRouteModel::Ranking(m) => collect_from_model(m.as_ref(), &mut features),
                    #[cfg(test)]
                    RuntimeRouteModel::FactorScore { .. } => {}
                }
            }
        }
        None => {}
    }
    features
}

struct RoutedModelBundle {
    manifest: ModelRoutingManifest,
    models: BTreeMap<String, RuntimeRouteModel>,
    routing_manifest_sha256: String,
    routed_model_sha256: BTreeMap<String, String>,
}

enum RuntimeRouteModel {
    Ranking(Box<dyn RankingModel>),
    #[cfg(test)]
    FactorScore {
        score_column: String,
    },
}

impl RoutedModelBundle {
    #[cfg(test)]
    fn from_factor_score_routes(
        routes: Vec<(&str, &str, Option<&str>, &str)>,
        default_model: &str,
    ) -> Self {
        let mut models = BTreeMap::new();
        let mut model_paths = BTreeMap::new();
        let mut route_manifests = Vec::new();
        for (model_key, condition_key, condition_value, score_column) in routes {
            models.insert(
                model_key.to_string(),
                RuntimeRouteModel::FactorScore {
                    score_column: score_column.to_string(),
                },
            );
            model_paths.insert(model_key.to_string(), model_key.to_string());
            route_manifests.push(crate::engine::inference::ModelRouteManifest {
                when: BTreeMap::from([(
                    condition_key.to_string(),
                    condition_value
                        .map(|value| Value::String(value.to_string()))
                        .unwrap_or(Value::Null),
                )]),
                model: model_key.to_string(),
            });
        }
        Self {
            manifest: ModelRoutingManifest {
                version: 1,
                default_model: default_model.to_string(),
                models: model_paths,
                routes: route_manifests,
            },
            models,
            routing_manifest_sha256: String::new(),
            routed_model_sha256: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
struct FeatureVectorDiagnostic {
    code: String,
    model_key: Option<String>,
    feature_names: Vec<String>,
    values: Vec<f64>,
    missing_numeric_features: Vec<String>,
}

fn load_runtime_model_bundle(
    artifacts: &crate::engine::inference::ResolvedMethodModelArtifacts,
) -> anyhow::Result<Option<RuntimeModelBundle>> {
    match (
        artifacts.model_path.as_deref(),
        artifacts.metadata_path.as_deref(),
        artifacts.model_dir.as_deref(),
        artifacts.routing_path.as_deref(),
    ) {
        (Some(model_path), Some(metadata_path), _, None) => Ok(Some(RuntimeModelBundle::Single(
            ModelRegistry::load_from_paths(model_path, metadata_path)?,
        ))),
        (None, None, Some(model_dir), Some(routing_path)) => Ok(Some(RuntimeModelBundle::Routed(
            load_routed_model_bundle(model_dir, routing_path)?,
        ))),
        (None, None, None, None) => Ok(None),
        _ => anyhow::bail!("incomplete model artifact resolution"),
    }
}

fn load_routed_model_bundle(
    model_dir: &Path,
    routing_path: &Path,
) -> anyhow::Result<RoutedModelBundle> {
    let routing_bytes = std::fs::read(routing_path)?;
    let routing_manifest_sha256 = sha256_bytes_hex(&routing_bytes);
    let manifest = parse_model_routing_manifest(&routing_bytes)?;
    let mut models = BTreeMap::new();
    let mut routed_model_sha256 = BTreeMap::new();
    for (model_key, relative_dir) in &manifest.models {
        let child_dir = model_dir.join(relative_dir);
        let child_model = ModelRegistry::load_dir(&child_dir)?;
        let child_sha = child_model
            .model_sha256()
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "routed model '{model_key}' ({}) is missing load-time model_sha256",
                    child_model.model_format()
                )
            })?
            .to_string();
        routed_model_sha256.insert(model_key.clone(), child_sha);
        models.insert(model_key.clone(), RuntimeRouteModel::Ranking(child_model));
    }
    Ok(RoutedModelBundle {
        manifest,
        models,
        routing_manifest_sha256,
        routed_model_sha256,
    })
}

fn rank_candidates(
    candidates: &[SelectionCandidate],
    factors: &[FactorRow],
    model: Option<&RuntimeModelBundle>,
    method: Method,
    intraday: bool,
) -> anyhow::Result<(Vec<RankedCandidate>, Vec<FeatureVectorDiagnostic>)> {
    let spec = method_spec(method);
    let factor_by_code = factors
        .iter()
        .map(|row| (row.code.as_str(), row))
        .collect::<BTreeMap<_, _>>();
    let ordered_rows = candidates
        .iter()
        .map(|candidate| {
            factor_by_code
                .get(candidate.code.as_str())
                .copied()
                .ok_or_else(|| anyhow::anyhow!("missing factors for {}", candidate.code))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    let (raw_scores, feature_vectors) = score_candidates_batch(&ordered_rows, model, intraday)?;
    let scored = ordered_rows
        .into_iter()
        .zip(raw_scores)
        .map(|(row, score)| (row.code.clone(), score, row))
        .collect::<Vec<_>>();

    let mut normalized_scores = vec![0.0; scored.len()];
    let mut raw_order = (0..scored.len()).collect::<Vec<_>>();
    raw_order.sort_by(|left, right| {
        let right_score = if scored[*right].1.is_finite() {
            scored[*right].1
        } else {
            f64::NEG_INFINITY
        };
        let left_score = if scored[*left].1.is_finite() {
            scored[*left].1
        } else {
            f64::NEG_INFINITY
        };
        right_score
            .total_cmp(&left_score)
            .then_with(|| scored[*left].0.cmp(&scored[*right].0))
    });
    let denominator = scored.len().saturating_sub(1).max(1) as f64;
    for (rank_index, scored_index) in raw_order.into_iter().enumerate() {
        let normalized_score = if scored.len() > 1 {
            (denominator - rank_index as f64) / denominator
        } else {
            1.0
        };
        normalized_scores[scored_index] = match spec.post_rerank {
            Some(policy) => policy.adjust(normalized_score, scored[scored_index].2),
            None => normalized_score,
        };
    }

    let mut scored = scored
        .into_iter()
        .enumerate()
        .map(|(index, (code, raw_score, _row))| (code, normalized_scores[index], raw_score))
        .collect::<Vec<_>>();

    scored.sort_by(|left, right| {
        let right_model_score = if right.1.is_finite() {
            right.1
        } else {
            f64::NEG_INFINITY
        };
        let left_model_score = if left.1.is_finite() {
            left.1
        } else {
            f64::NEG_INFINITY
        };
        let right_raw_score = if right.2.is_finite() {
            right.2
        } else {
            f64::NEG_INFINITY
        };
        let left_raw_score = if left.2.is_finite() {
            left.2
        } else {
            f64::NEG_INFINITY
        };
        right_model_score
            .total_cmp(&left_model_score)
            .then_with(|| right_raw_score.total_cmp(&left_raw_score))
            .then_with(|| left.0.cmp(&right.0))
    });

    let ranked = scored
        .into_iter()
        .enumerate()
        .map(|(index, (code, model_score, raw_score))| RankedCandidate {
            code,
            model_score,
            raw_model_score: model.is_some().then_some(raw_score),
            entry_assessment: None,
            model_rank: index + 1,
            feature_vector_path: model
                .is_some()
                .then(|| FEATURE_VECTORS_ARTIFACT.to_string()),
        })
        .collect();
    Ok((ranked, feature_vectors))
}

fn score_candidates_batch(
    rows: &[&FactorRow],
    model: Option<&RuntimeModelBundle>,
    intraday: bool,
) -> anyhow::Result<(Vec<f64>, Vec<FeatureVectorDiagnostic>)> {
    let Some(model) = model else {
        let scores = rows
            .iter()
            .map(|row| match row.factors.get("model_score") {
                Some(FactorValue::Number(score)) if score.is_finite() => *score,
                _ => 0.0,
            })
            .collect();
        return Ok((scores, Vec::new()));
    };

    match model {
        RuntimeModelBundle::Single(ranking_model) => {
            let owned_rows: Vec<FactorRow> = rows.iter().map(|r| (*r).clone()).collect();
            let batch = ranking_model.score_batch(&owned_rows)?;
            let mut scores = Vec::with_capacity(batch.len());
            let mut diagnostics = Vec::with_capacity(batch.len());
            for item in batch {
                scores.push(item.raw_score);
                if let Some(vector) = item.feature_vector {
                    diagnostics.push(FeatureVectorDiagnostic {
                        code: item.code,
                        model_key: None,
                        feature_names: vector.feature_names,
                        values: vector.values,
                        missing_numeric_features: vector.missing_numeric_features,
                    });
                }
            }
            Ok((scores, diagnostics))
        }
        RuntimeModelBundle::Routed(bundle) => {
            let mut grouped_indices: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
            for (idx, row) in rows.iter().enumerate() {
                let context = route_context(row, intraday);
                let model_key = select_routed_model_key(&bundle.manifest, &context);
                grouped_indices.entry(model_key).or_default().push(idx);
            }
            let mut scores = vec![0.0; rows.len()];
            let mut diagnostics_by_idx: Vec<Option<FeatureVectorDiagnostic>> =
                vec![None; rows.len()];
            for (model_key, indices) in grouped_indices {
                let route_model = bundle
                    .models
                    .get(model_key)
                    .ok_or_else(|| anyhow::anyhow!("routed model '{model_key}' was not loaded"))?;
                match route_model {
                    RuntimeRouteModel::Ranking(ranking_model) => {
                        let subset: Vec<FactorRow> =
                            indices.iter().map(|&idx| rows[idx].clone()).collect();
                        let batch = ranking_model.score_batch(&subset)?;
                        for (idx, item) in indices.into_iter().zip(batch) {
                            scores[idx] = item.raw_score;
                            if let Some(vector) = item.feature_vector {
                                diagnostics_by_idx[idx] = Some(FeatureVectorDiagnostic {
                                    code: item.code,
                                    model_key: Some(model_key.to_string()),
                                    feature_names: vector.feature_names,
                                    values: vector.values,
                                    missing_numeric_features: vector.missing_numeric_features,
                                });
                            }
                        }
                    }
                    #[cfg(test)]
                    RuntimeRouteModel::FactorScore { score_column } => {
                        for idx in indices {
                            let Some(FactorValue::Number(score)) =
                                rows[idx].factors.get(score_column)
                            else {
                                anyhow::bail!("missing routed factor score column {score_column}");
                            };
                            scores[idx] = *score;
                        }
                    }
                }
            }
            let diagnostics = diagnostics_by_idx.into_iter().flatten().collect();
            Ok((scores, diagnostics))
        }
    }
}

fn route_context(row: &FactorRow, intraday: bool) -> BTreeMap<String, Option<String>> {
    let mut context = BTreeMap::from([("intraday".to_string(), Some(intraday.to_string()))]);
    for (key, value) in &row.factors {
        let value = match value {
            FactorValue::Category(value) => Some(value.clone()),
            FactorValue::Bool(value) => Some(value.to_string()),
            FactorValue::Number(value) => Some(value.to_string()),
            FactorValue::Missing => None,
        };
        context.insert(key.clone(), value);
    }
    context
}

fn display_rows_with_intraday_bars(
    candidates: &[SelectionCandidate],
    ranked_rows: &[RankedCandidate],
    intraday_bars: Option<&BTreeMap<String, IntradayTodayBar>>,
) -> Vec<DisplayRow> {
    let name_by_code = candidates
        .iter()
        .map(|candidate| (candidate.code.as_str(), candidate.name.as_deref()))
        .collect::<BTreeMap<_, _>>();

    ranked_rows
        .iter()
        .map(|ranked| {
            let today_bar = intraday_bars.and_then(|bars| bars.get(&ranked.code).cloned());
            DisplayRow::from_ranked(
                ranked,
                name_by_code
                    .get(ranked.code.as_str())
                    .and_then(|name| *name),
            )
            .with_today_bar(today_bar)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use serde_json::json;

    #[test]
    fn candidate_reader_requires_current_screen_contract() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("candidates.json");
        let pick_date = NaiveDate::from_ymd_opt(2026, 6, 5).unwrap();
        for payload in [
            json!([]),
            json!({"rows": []}),
            json!({"method": "b3", "pick_date": pick_date, "candidates": []}),
            json!({"method": "scm", "pick_date": pick_date, "candidates": []}),
            json!({"method": "b2", "pick_date": "2026-06-04", "candidates": []}),
        ] {
            std::fs::write(&path, serde_json::to_vec(&payload).unwrap()).unwrap();
            assert!(
                read_candidates(&path, pick_date, Method::B2).is_err(),
                "{payload}"
            );
        }
        std::fs::write(&path, serde_json::to_vec(&json!({
            "method": "b2", "pick_date": pick_date,
            "candidates": [{"code": "000001.SZ", "close": 10.0, "turnover_n": 1.0, "signal": "B2"}]
        })).unwrap()).unwrap();
        assert_eq!(
            read_candidates(&path, pick_date, Method::B2).unwrap().len(),
            1
        );
    }

    fn factor_row(code: &str, env: &str, base_score: f64) -> FactorRow {
        let mut row = FactorRow::new(code, Method::B2);
        row.factors
            .insert("env".to_string(), FactorValue::Category(env.to_string()));
        row.factors
            .insert("model_score".to_string(), FactorValue::Number(base_score));
        row
    }

    fn candidate(code: &str) -> SelectionCandidate {
        SelectionCandidate {
            code: code.to_string(),
            name: None,
            method: Method::B2,
            pick_date: NaiveDate::from_ymd_opt(2026, 6, 5).unwrap(),
            close: None,
            turnover_n: None,
            signal: None,
            raw_payload: json!({}),
        }
    }

    #[test]
    fn rank_candidates_applies_cyq_post_rerank_before_sorting() {
        let candidates = (1..=10)
            .map(|index| candidate(&format!("{index:06}.SZ")))
            .collect::<Vec<_>>();
        let mut high_raw = factor_row("000001.SZ", "neutral", 1.0);
        high_raw
            .factors
            .insert("cyq_winner_rate".to_string(), FactorValue::Number(100.0));
        let mut lower_raw = factor_row("000002.SZ", "neutral", 0.95);
        lower_raw
            .factors
            .insert("cyq_winner_rate".to_string(), FactorValue::Number(50.0));
        let mut factors = vec![high_raw, lower_raw];
        for index in 3..=10 {
            let mut row = factor_row(
                &format!("{index:06}.SZ"),
                "neutral",
                0.95 - index as f64 * 0.01,
            );
            row.factors
                .insert("cyq_winner_rate".to_string(), FactorValue::Number(50.0));
            factors.push(row);
        }

        let (ranked, feature_vectors) =
            rank_candidates(&candidates, &factors, None, Method::B2, false).unwrap();

        assert!(feature_vectors.is_empty());
        assert_eq!(ranked[0].code, "000002.SZ");
        assert_eq!(ranked[0].model_rank, 1);
        assert!((ranked[1].model_score - 0.86).abs() < 1e-9);

        let (scm_ranked, _) =
            rank_candidates(&candidates, &factors, None, Method::Scm, false).unwrap();
        assert_eq!(scm_ranked[0].code, "000001.SZ");
    }

    #[test]
    fn rank_candidates_routes_scores_by_env_when_model_bundle_is_routed() {
        let candidates = vec![candidate("000001.SZ"), candidate("000002.SZ")];
        let mut strong = factor_row("000001.SZ", "strong", 0.1);
        strong
            .factors
            .insert("strong_score".to_string(), FactorValue::Number(0.9));
        strong
            .factors
            .insert("weak_score".to_string(), FactorValue::Number(0.1));
        let mut weak = factor_row("000002.SZ", "weak", 0.1);
        weak.factors
            .insert("strong_score".to_string(), FactorValue::Number(0.1));
        weak.factors
            .insert("weak_score".to_string(), FactorValue::Number(0.8));
        let bundle = RuntimeModelBundle::Routed(RoutedModelBundle::from_factor_score_routes(
            vec![
                ("strong", "env", Some("strong"), "strong_score"),
                ("weak", "env", Some("weak"), "weak_score"),
            ],
            "weak",
        ));

        let (ranked, feature_vectors) = rank_candidates(
            &candidates,
            &[strong, weak],
            Some(&bundle),
            Method::B2,
            false,
        )
        .unwrap();

        assert!(feature_vectors.is_empty());
        assert_eq!(ranked[0].code, "000001.SZ");
        assert_eq!(ranked[1].code, "000002.SZ");
    }

    #[test]
    fn rank_candidates_places_non_finite_scores_after_finite_scores() {
        let candidates = vec![candidate("000001.SZ"), candidate("000002.SZ")];
        let factors = vec![
            factor_row("000001.SZ", "neutral", f64::NAN),
            factor_row("000002.SZ", "neutral", 0.1),
        ];

        let (ranked, _) = rank_candidates(&candidates, &factors, None, Method::B2, false).unwrap();
        assert_eq!(ranked[0].code, "000002.SZ");
        assert_eq!(ranked[1].code, "000001.SZ");
    }

    #[test]
    fn runtime_model_bundle_provenance_uses_load_time_hash_and_rejects_missing_hash() {
        use crate::engine::artifacts::sha256_file_hex;
        struct UnhashedStubModel;
        impl RankingModel for UnhashedStubModel {
            fn model_format(&self) -> &'static str {
                "stub"
            }
            fn required_features(&self) -> &[String] {
                &[]
            }
            fn score_batch(
                &self,
                _rows: &[FactorRow],
            ) -> anyhow::Result<Vec<crate::engine::inference::ScoredRow>> {
                Ok(Vec::new())
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let model_dir = temp.path().join("models/scm");
        std::fs::create_dir_all(&model_dir).unwrap();
        let weights_path = model_dir.join("weights.json");
        let meta_path = model_dir.join("model_metadata.json");
        std::fs::write(
            &weights_path,
            json!({
                "schema_version": 1,
                "intercept": 0.0,
                "feature_names": ["close_to_zxdkx_pct"],
                "weights": [1.0]
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            &meta_path,
            json!({
                "model_format": "linear_json",
                "model_file": "weights.json",
                "preprocess": "none",
                "numeric_columns": ["close_to_zxdkx_pct"],
                "categorical_columns": [],
                "categorical_levels": {},
                "categorical_encoding": "one_hot",
                "feature_names": ["close_to_zxdkx_pct"]
            })
            .to_string(),
        )
        .unwrap();

        let original_sha = sha256_file_hex(&weights_path).unwrap();
        let artifacts = crate::engine::inference::ResolvedMethodModelArtifacts {
            model_path: Some(weights_path.clone()),
            metadata_path: Some(meta_path),
            model_dir: Some(model_dir),
            routing_path: None,
        };
        let bundle = load_runtime_model_bundle(&artifacts).unwrap().unwrap();
        // 加载后篡改磁盘模型文件，产物溯源仍记录实际加载评分的哈希。
        std::fs::write(&weights_path, b"tampered-after-load").unwrap();
        let provenance = bundle.artifact_provenance().unwrap();
        assert_eq!(
            provenance.model_sha256.as_deref(),
            Some(original_sha.as_str())
        );

        // 若单模型未携带 load-time 哈希，必须显式报错而不能静默生成 None。
        let unhashed = RuntimeModelBundle::Single(Box::new(UnhashedStubModel));
        let err = unhashed.artifact_provenance().unwrap_err();
        assert!(err.to_string().contains("model_sha256"));
    }
}
