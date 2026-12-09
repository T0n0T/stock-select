use std::collections::{BTreeMap, BTreeSet};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use chrono::{Local, NaiveDate};
use clap::{Args, CommandFactory, Parser, Subcommand};
use clap_complete::{Shell, generate};
use serde_json::json;
use stock_select::cache::{
    PreparedSelectionCache, load_prepared_selection_cache_for_mode, prepared_cache_start_date,
};
use stock_select::config::{
    resolve_config_value, resolve_runtime_root, resolve_write_prepared_cache,
};
use stock_select::data::live::tdxrs::TdxrsConfig;
use stock_select::data::{
    DataCapability, IntradaySourceKind, MarketDataProvider, MarketRegimeInputs,
    build_live_quote_reader, build_market_data_provider,
};
use stock_select::db::{
    MarketDataSource, MarketRepository, fetch_db_native_daily_dataset,
    fetch_db_native_daily_rows_stream, fetch_db_native_daily_rows_unordered_stream,
    fetch_db_native_daily_window, fetch_index_history, fetch_instrument_info,
    fetch_stock_period_macd_states, resolve_previous_trade_date,
};
use stock_select::display::table::{
    DisplayOutputFormat, SelectionContextSummary, SelectionTableFormatter,
    fill_missing_display_instrument_info, limit_display_rows,
};
use stock_select::engine::artifacts::{
    ArtifactStore, SELECTION_ARTIFACT_SCHEMA_VERSION, SelectionRunPaths, artifact_key_for_run,
};
use stock_select::engine::inference::ModelRegistry;
use stock_select::engine::run::{
    SelectionRunRequest, SelectionRunResult, run_selection_with_provider_and_cache,
};
use stock_select::engine::types::DisplayRow;
use stock_select::environment::market_regime::{
    IntradayRegimeBaseline, assess_daily_market_regime,
};
use stock_select::environment::{
    ResolvedEnvironment, ensure_market_environment, normalize_environment_state,
    persist_prepared_market_environment, resolve_intraday_market_environment,
    resolve_market_environment, resolve_window_environment_with_loader,
};
use stock_select::model::{InstrumentInfo, MarketDataset, Method};
use stock_select::record::{RunRecordConfig, update_run_record};
use stock_select::screening::{
    PoolSource, ScreenRequest, StreamOrder, run_screen_with_provider,
    run_screen_with_provider_output,
};

#[derive(Debug, Parser)]
#[command(name = "stock-select-rs")]
#[command(about = "Rust acceleration path for stock-select screening")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    #[command(hide = true)]
    DbQuery,
    Screen(ScreenArgs),
    Run(RunArgs),
    Show(ShowArgs),
    #[command(hide = true)]
    ModelPredict(ModelPredictArgs),
    #[command(hide = true)]
    Completions(CompletionsArgs),
    #[command(hide = true)]
    FactorManifest,
    #[command(hide = true)]
    MarketRegime(MarketRegimeArgs),
}

#[derive(Debug, Args)]
struct MethodArgs {
    #[arg(long, default_value = "b2")]
    method: Method,

    #[arg(long)]
    intraday: bool,

    /// 实时行情源，默认读取 STOCK_SELECT_INTRADAY_SOURCE，否则使用 auto。
    #[arg(long, value_name = "auto|tushare|tdx")]
    intraday_source: Option<IntradaySourceKind>,
}

#[derive(Debug, Args, Clone, Copy, Default)]
struct PreparedCacheWriteArgs {
    /// 持久化 prepared cache（优先级高于 STOCK_SELECT_WRITE_PREPARED_CACHE）
    #[arg(long, conflicts_with = "no_write_prepared_cache")]
    write_prepared_cache: bool,

    /// 跳过写入 prepared cache（优先级高于 STOCK_SELECT_WRITE_PREPARED_CACHE）
    #[arg(long, conflicts_with = "write_prepared_cache")]
    no_write_prepared_cache: bool,
}

impl PreparedCacheWriteArgs {
    fn cli_override(self) -> Option<bool> {
        if self.write_prepared_cache {
            Some(true)
        } else if self.no_write_prepared_cache {
            Some(false)
        } else {
            None
        }
    }

    fn resolve(self, default_value: bool) -> anyhow::Result<bool> {
        resolve_write_prepared_cache(self.cli_override(), default_value)
    }
}
impl MethodArgs {
    fn market_data_provider(
        &self,
        duckdb_path: &str,
        cli_tushare_token: Option<&str>,
    ) -> anyhow::Result<Box<dyn MarketDataProvider>> {
        let live_reader = if self.intraday {
            let source = match self.intraday_source {
                Some(source) => source,
                None => resolve_config_value(None, "STOCK_SELECT_INTRADAY_SOURCE")
                    .as_deref()
                    .map(str::parse)
                    .transpose()?
                    .unwrap_or_default(),
            };
            let token = if source == IntradaySourceKind::Tdx {
                None
            } else {
                resolve_config_value(cli_tushare_token, "TUSHARE_TOKEN")
            };
            let tdx_config = if source == IntradaySourceKind::Tushare {
                TdxrsConfig::default()
            } else {
                TdxrsConfig::from_env()?
            };
            Some(build_live_quote_reader(
                source,
                token.as_deref(),
                tdx_config,
            )?)
        } else {
            None
        };
        Ok(build_market_data_provider(
            ConfiguredMarketSource::new(duckdb_path),
            !duckdb_path.trim().is_empty(),
            live_reader,
        ))
    }
}

#[derive(Debug, Args)]
struct ScreenArgs {
    #[command(flatten)]
    method: MethodArgs,

    #[arg(long)]
    runtime_root: Option<PathBuf>,

    #[arg(long)]
    duckdb_path: Option<String>,

    #[arg(long)]
    tushare_token: Option<String>,

    #[arg(long)]
    pick_date: Option<NaiveDate>,

    #[arg(long)]
    recompute: bool,

    #[command(flatten)]
    prepared_cache: PreparedCacheWriteArgs,

    #[arg(long)]
    pool_file: Option<PathBuf>,

    #[arg(long, default_value = "turnover-top")]
    pool_source: PoolSource,

    #[arg(long)]
    export_factors: bool,

    #[arg(long)]
    environment_state: Option<String>,

    #[arg(long)]
    environment_reason: Option<String>,
}

#[derive(Debug, Args)]
struct ShowArgs {
    #[command(flatten)]
    run: RunArgs,

    #[arg(long)]
    limit: Option<usize>,

    /// 输出格式：auto在终端显示对齐表格，管道输出TSV
    #[arg(long, value_enum, default_value = "auto")]
    format: DisplayOutputFormat,
}

#[derive(Debug, Args)]
struct CompletionsArgs {
    #[arg(long)]
    shell: Shell,
}

#[derive(Debug, Args)]
struct ModelPredictArgs {
    #[arg(long)]
    model_path: PathBuf,

    #[arg(long)]
    model_feature_metadata_path: PathBuf,

    #[arg(long)]
    rows: PathBuf,
}

#[derive(Debug, Args)]
struct MarketRegimeArgs {
    #[arg(long)]
    start_date: NaiveDate,

    #[arg(long)]
    end_date: NaiveDate,

    #[arg(long)]
    duckdb_path: Option<String>,
}

#[derive(Debug, Args)]
struct RunArgs {
    #[command(flatten)]
    method: MethodArgs,

    #[arg(long)]
    runtime_root: Option<PathBuf>,

    #[arg(long)]
    duckdb_path: Option<String>,

    #[arg(long)]
    tushare_token: Option<String>,

    #[arg(long)]
    pick_date: Option<NaiveDate>,

    #[arg(long)]
    candidates_path: Option<PathBuf>,

    #[arg(long)]
    pool_file: Option<PathBuf>,

    #[arg(long, default_value = "turnover-top")]
    pool_source: PoolSource,

    #[arg(long)]
    environment_state: Option<String>,

    #[arg(long)]
    environment_reason: Option<String>,

    #[arg(long)]
    model_path: Option<PathBuf>,

    #[arg(long)]
    model_feature_metadata_path: Option<PathBuf>,

    #[arg(long)]
    record: bool,

    #[arg(long)]
    record_window_trading_days: Option<usize>,

    #[arg(long)]
    recompute: bool,

    #[command(flatten)]
    prepared_cache: PreparedCacheWriteArgs,
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Commands::DbQuery => {
            #[derive(serde::Deserialize)]
            struct QueryRequest {
                source: String,
                sql: String,
                params: Vec<serde_json::Value>,
            }
            let request: QueryRequest = serde_json::from_reader(std::io::stdin().lock())?;
            let rows =
                stock_select::db::query_json(&request.source, &request.sql, &request.params)?;
            serde_json::to_writer(std::io::stdout().lock(), &rows)?;
            Ok(())
        }
        Commands::Screen(args) => run_screen_command(args),
        Commands::Show(args) => run_show_command(args),
        Commands::Run(args) => run_selection_command(args),
        Commands::ModelPredict(args) => run_model_predict_command(args),
        Commands::Completions(args) => {
            let mut command = Cli::command();
            generate(
                args.shell,
                &mut command,
                "stock-select-rs",
                &mut std::io::stdout(),
            );
            Ok(())
        }
        Commands::FactorManifest => {
            let manifest = stock_select::factors::manifest::build_factor_manifest();
            println!("{}", serde_json::to_string_pretty(&manifest)?);
            Ok(())
        }
        Commands::MarketRegime(args) => {
            let duckdb_path =
                stock_select::config::resolve_duckdb_path_from_env(args.duckdb_path.as_deref())?;
            let conn = stock_select::db::open_duckdb(&duckdb_path)?;
            let series =
                stock_select::environment::market_regime::assess_market_regime_series_from_duckdb(
                    &conn,
                    args.start_date,
                    args.end_date,
                )?;
            println!("{}", serde_json::to_string_pretty(&series)?);
            Ok(())
        }
    }
}

fn run_model_predict_command(args: ModelPredictArgs) -> anyhow::Result<()> {
    let model =
        ModelRegistry::load_from_paths(&args.model_path, &args.model_feature_metadata_path)?;
    let rows: Vec<stock_select::engine::types::FactorRow> =
        serde_json::from_slice(&std::fs::read(&args.rows)?)?;
    let scored = model.score_batch(&rows)?;
    let predictions = scored
        .into_iter()
        .map(|row| {
            let missing_numeric_features = row
                .feature_vector
                .map(|vector| vector.missing_numeric_features)
                .unwrap_or_default();
            json!({
                "code": row.code,
                "score": row.raw_score,
                "missing_numeric_features": missing_numeric_features,
            })
        })
        .collect::<Vec<_>>();
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({ "predictions": predictions }))?
    );
    Ok(())
}

fn run_screen_command(args: ScreenArgs) -> anyhow::Result<()> {
    let pick_date = resolve_pick_date(args.pick_date, args.method.intraday, "screen")?;
    let runtime_root = resolve_runtime_root(args.runtime_root.as_deref());
    let duckdb_path =
        resolve_config_value(args.duckdb_path.as_deref(), "DUCKDB_PATH").unwrap_or_default();
    let provider = args
        .method
        .market_data_provider(&duckdb_path, args.tushare_token.as_deref())?;
    let environment_state = args
        .environment_state
        .as_deref()
        .map(normalize_environment_state)
        .transpose()?;
    let request = ScreenRequest {
        method: args.method.method,
        pick_date,
        runtime_root: runtime_root.clone(),
        duckdb_path,
        recompute: args.recompute,
        write_prepared_cache: args.prepared_cache.resolve(false)?,
        pool_source: if args.pool_file.is_some() {
            PoolSource::Custom
        } else {
            args.pool_source
        },
        pool_file: args.pool_file,
        export_factors: args.export_factors,
        environment_state,
    };
    let path = run_screen_with_provider(request, provider.as_ref())?;
    let display_path = path.strip_prefix(&runtime_root).unwrap_or(&path);
    println!("screen complete: {}", display_path.display());
    Ok(())
}

struct SelectionRunOutcome {
    runtime_root: PathBuf,
    result: SelectionRunResult,
}

struct SelectionRunCommand {
    args: RunArgs,
    command_name: &'static str,
}

impl SelectionRunCommand {
    fn new(args: RunArgs, command_name: &'static str) -> Self {
        Self { args, command_name }
    }

    fn execute(self) -> anyhow::Result<SelectionRunOutcome> {
        let args = self.args;
        let runtime_root = resolve_runtime_root(args.runtime_root.as_deref());
        let duckdb_path =
            resolve_config_value(args.duckdb_path.as_deref(), "DUCKDB_PATH").unwrap_or_default();
        let pick_date = resolve_pick_date(args.pick_date, args.method.intraday, self.command_name)?;
        let provider = args
            .method
            .market_data_provider(&duckdb_path, args.tushare_token.as_deref())?;
        eprintln!(
            "[run] start method={} pick_date={} intraday={} runtime_root={}",
            args.method.method,
            pick_date,
            args.method.intraday,
            runtime_root.display()
        );
        let write_prepared_cache = args.prepared_cache.resolve(true)?;
        let (candidates_path, preloaded_selection_cache) = match args.candidates_path {
            Some(path) => {
                eprintln!("[run] candidates explicit path={}", path.display());
                (path, None)
            }
            None => {
                eprintln!("[run] candidates auto-screen start");
                let request = ScreenRequest {
                    method: args.method.method,
                    pick_date,
                    runtime_root: runtime_root.clone(),
                    duckdb_path: duckdb_path.clone(),
                    recompute: args.recompute,
                    write_prepared_cache,
                    pool_source: if args.pool_file.is_some() {
                        PoolSource::Custom
                    } else {
                        args.pool_source
                    },
                    pool_file: args.pool_file,
                    export_factors: false,
                    environment_state: None,
                };
                let output = run_screen_with_provider_output(request, provider.as_ref())?;
                let display_path = output
                    .candidates_path
                    .strip_prefix(&runtime_root)
                    .unwrap_or(&output.candidates_path);
                eprintln!(
                    "[run] candidates auto-screen complete path={}",
                    display_path.display()
                );
                (output.candidates_path, Some(output.selection_cache))
            }
        };
        eprintln!("[run] selection start");
        let environment = resolve_command_environment(
            &runtime_root,
            pick_date,
            &args.method,
            duckdb_path.as_str(),
            args.environment_state.clone(),
            args.environment_reason.clone(),
            preloaded_selection_cache.as_ref(),
            || {
                if provider
                    .descriptor()
                    .supports(DataCapability::MarketRegimeFacts)
                {
                    provider.load_market_regime_inputs(pick_date)
                } else {
                    Ok(None)
                }
            },
        )?;
        let record_config = if args.method.intraday {
            None
        } else {
            RunRecordConfig::for_run(
                args.method.method,
                args.record,
                args.record_window_trading_days,
            )?
        };
        let result = run_selection_with_provider_and_cache(
            SelectionRunRequest {
                method: args.method.method,
                pick_date,
                runtime_root: runtime_root.clone(),
                duckdb_path: duckdb_path.clone(),
                intraday: args.method.intraday,
                candidates_path,
                model_path: args.model_path.clone(),
                model_feature_metadata_path: args.model_feature_metadata_path.clone(),
                environment: Some(environment),
                record: record_config.is_some(),
                record_window_trading_days: record_config
                    .as_ref()
                    .map(|config| config.window_trading_days),
                record_limit: record_config.as_ref().map(|config| config.record_limit),
            },
            provider.as_ref(),
            preloaded_selection_cache,
        )?;
        let artifact_key = artifact_key_for_run(pick_date, args.method.intraday);
        let paths = SelectionRunPaths::new(&runtime_root, args.method.method, &artifact_key);
        maybe_update_run_record(
            &runtime_root,
            &paths,
            args.method.method,
            pick_date,
            args.method.intraday,
            record_config.as_ref(),
            &duckdb_path,
            provider.as_ref(),
        )?;
        Ok(SelectionRunOutcome {
            runtime_root,
            result,
        })
    }
}

fn run_selection_command(args: RunArgs) -> anyhow::Result<()> {
    let outcome = SelectionRunCommand::new(args, "run").execute()?;
    let display_run_dir = outcome
        .result
        .run_dir
        .strip_prefix(&outcome.runtime_root)
        .unwrap_or(&outcome.result.run_dir);
    println!(
        "selection run complete: {} rows={} artifact_key={}",
        display_run_dir.display(),
        outcome.result.rows,
        outcome.result.artifact_key
    );
    Ok(())
}

fn maybe_update_run_record(
    runtime_root: &Path,
    paths: &SelectionRunPaths,
    method: Method,
    pick_date: NaiveDate,
    intraday: bool,
    record_config: Option<&RunRecordConfig>,
    duckdb_path: &str,
    provider: &dyn MarketDataProvider,
) -> anyhow::Result<()> {
    maybe_update_run_record_with_name_loader(
        runtime_root,
        paths,
        method,
        pick_date,
        intraday,
        record_config,
        duckdb_path,
        |_duckdb_path, codes| provider.load_instrument_info(codes),
    )
}

fn maybe_update_run_record_with_name_loader<F>(
    runtime_root: &Path,
    paths: &SelectionRunPaths,
    method: Method,
    pick_date: NaiveDate,
    intraday: bool,
    record_config: Option<&RunRecordConfig>,
    duckdb_path: &str,
    name_loader: F,
) -> anyhow::Result<()>
where
    F: FnOnce(&str, &[String]) -> anyhow::Result<BTreeMap<String, InstrumentInfo>>,
{
    if intraday {
        return Ok(());
    }
    let Some(config) = record_config else {
        return Ok(());
    };
    let mut rows = read_display_rows(paths)?;
    fill_display_instrument_names(&mut rows, Some(duckdb_path), name_loader)?;
    let count = update_run_record(
        runtime_root,
        method,
        pick_date,
        &rows,
        config.window_trading_days,
        config.record_limit,
    )?;
    eprintln!("[run] record updated rows={count}");
    Ok(())
}

fn resolve_pick_date(
    pick_date: Option<NaiveDate>,
    intraday: bool,
    command: &str,
) -> anyhow::Result<NaiveDate> {
    if let Some(pick_date) = pick_date {
        return Ok(pick_date);
    }
    if intraday {
        let inferred = Local::now().date_naive();
        eprintln!("[{command}] inferred pick_date={inferred} for intraday mode");
        return Ok(inferred);
    }
    anyhow::bail!("{command} requires --pick-date")
}

fn resolve_command_environment(
    runtime_root: &Path,
    pick_date: NaiveDate,
    method: &MethodArgs,
    duckdb_path: &str,
    manual_state: Option<String>,
    manual_reason: Option<String>,
    preloaded_selection_cache: Option<&PreparedSelectionCache>,
    load_live_regime: impl FnOnce() -> anyhow::Result<Option<MarketRegimeInputs>>,
) -> anyhow::Result<ResolvedEnvironment> {
    if method.intraday {
        if manual_state.is_none() {
            match load_live_regime() {
                Ok(Some(inputs)) => {
                    let score = assess_daily_market_regime(&inputs).env_score;
                    eprintln!(
                        "[environment] intraday state={} score={:.2} source=intraday_market_regime",
                        score.compat_env, score.total_score,
                    );
                    return Ok(ResolvedEnvironment {
                        state: score.compat_env,
                        interval_start: Some(pick_date),
                        interval_end: Some(pick_date),
                        reason: Some(format!(
                            "盘中水位分 {:.2} ({})",
                            score.total_score, score.state_5
                        )),
                        source: "intraday_market_regime".to_string(),
                    });
                }
                Ok(None) => {}
                Err(_) => eprintln!("[environment] 盘中市场环境暂不可用，使用上一交易日环境"),
            }
        }
        let previous_trade_date = if manual_state.is_none() && !duckdb_path.trim().is_empty() {
            resolve_previous_trade_date(duckdb_path, pick_date).ok()
        } else {
            None
        };
        return resolve_intraday_market_environment(
            runtime_root,
            pick_date,
            manual_state,
            manual_reason,
            previous_trade_date,
        );
    }

    let resolved = if manual_state.is_some() {
        ensure_market_environment(runtime_root, pick_date, manual_state, manual_reason, || {
            unreachable!("manual environment state should not evaluate")
        })?
    } else {
        let prepared_env = preloaded_selection_cache
            .and_then(|cache| cache.pick_date_market_state.clone())
            .map(|state| {
                persist_prepared_market_environment(
                    runtime_root,
                    pick_date,
                    state,
                    "derived from prepared market breadth factors".to_string(),
                )
            })
            .transpose()
            .and_then(|resolved| match resolved {
                Some(environment) => Ok(environment),
                None => resolve_prepared_market_environment(runtime_root, pick_date, method.method),
            });
        match prepared_env.or_else(|_| resolve_market_environment(runtime_root, pick_date)) {
            Ok(environment) => environment,
            // No cache and no persisted record: derive from an in-memory DB window, the same
            // source the cache would have held. Keep the original error when no DB is configured.
            Err(error) if duckdb_path.trim().is_empty() => return Err(error),
            Err(error) => resolve_window_environment_with_loader(
                runtime_root,
                pick_date,
                duckdb_path,
                fetch_db_native_daily_dataset_if_configured,
            )
            .map_err(|window_error| {
                error.context(format!("in-memory window fallback failed: {window_error}"))
            })?,
        }
    };
    eprintln!(
        "[environment] state={} source={} interval={}..{}",
        resolved.state,
        resolved.source,
        resolved
            .interval_start
            .map(|date| date.to_string())
            .unwrap_or_else(|| "-".to_string()),
        resolved
            .interval_end
            .map(|date| date.to_string())
            .unwrap_or_else(|| "-".to_string())
    );
    Ok(resolved)
}

fn resolve_prepared_market_environment(
    runtime_root: &Path,
    pick_date: NaiveDate,
    method: Method,
) -> anyhow::Result<ResolvedEnvironment> {
    let start_date = prepared_cache_start_date(pick_date);
    resolve_prepared_market_environment_with_loader(
        runtime_root,
        pick_date,
        method,
        |runtime_root, method| {
            load_prepared_selection_cache_for_mode(
                runtime_root,
                method,
                pick_date,
                start_date,
                pick_date,
                false,
                &BTreeSet::new(),
            )
        },
    )
}

fn resolve_prepared_market_environment_with_loader<F>(
    runtime_root: &Path,
    pick_date: NaiveDate,
    method: Method,
    loader: F,
) -> anyhow::Result<ResolvedEnvironment>
where
    F: FnOnce(&Path, Method) -> anyhow::Result<Option<PreparedSelectionCache>>,
{
    let Some(cache) = loader(runtime_root, method)? else {
        anyhow::bail!(
            "No manual, persisted, or prepared market environment is available for {pick_date}."
        );
    };
    let state = cache.pick_date_market_state.ok_or_else(|| {
        anyhow::anyhow!("Prepared cache has no usable market state for {pick_date}.")
    })?;
    persist_prepared_market_environment(
        runtime_root,
        pick_date,
        state,
        "derived from prepared market breadth factors".to_string(),
    )
}

fn read_display_rows(paths: &SelectionRunPaths) -> anyhow::Result<Vec<DisplayRow>> {
    let payload: serde_json::Value = ArtifactStore::read_validated_path(
        &paths.display_path(),
        SELECTION_ARTIFACT_SCHEMA_VERSION,
    )?;
    Ok(serde_json::from_value(
        payload
            .get("rows")
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("display artifact missing rows"))?,
    )?)
}

fn run_show_command(args: ShowArgs) -> anyhow::Result<()> {
    run_show_with_name_loader(args, |duckdb_path, codes| {
        fetch_instrument_info(duckdb_path, codes)
    })
}

fn run_show_with_name_loader<F>(args: ShowArgs, name_loader: F) -> anyhow::Result<()>
where
    F: FnOnce(&str, &[String]) -> anyhow::Result<BTreeMap<String, InstrumentInfo>>,
{
    if args.limit == Some(0) {
        anyhow::bail!("show limit must be greater than 0");
    }
    let method = args.run.method.method;
    let intraday = args.run.method.intraday;
    let runtime_root = resolve_runtime_root(args.run.runtime_root.as_deref());
    let duckdb_path = resolve_config_value(args.run.duckdb_path.as_deref(), "DUCKDB_PATH");

    let pick_date = resolve_pick_date(args.run.pick_date, intraday, "show")?;
    let artifact_key = artifact_key_for_run(pick_date, intraday);
    let paths = SelectionRunPaths::new(&runtime_root, method, &artifact_key);
    let display_path = paths.display_path();
    if !display_path.exists() || args.run.recompute {
        eprintln!(
            "[show] display artifact missing or recompute requested; routing to run ({})",
            display_path.display()
        );
        SelectionRunCommand::new(args.run, "show").execute()?;
    }

    let payload: serde_json::Value =
        ArtifactStore::read_validated_path(&display_path, SELECTION_ARTIFACT_SCHEMA_VERSION)?;
    let mut all_rows: Vec<DisplayRow> = serde_json::from_value(
        payload
            .get("rows")
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("display artifact missing rows"))?,
    )?;
    stock_select::engine::entry::mark_uncalibrated_display(&mut all_rows, method);
    let context = load_selection_context_summary(&paths, &all_rows);
    let mut rows = limit_display_rows(all_rows, args.limit)?;
    let _ = fill_display_instrument_names(&mut rows, duckdb_path.as_deref(), name_loader);
    let formatter = SelectionTableFormatter::new(args.format);
    for line in
        formatter.format_with_context(&rows, context.as_ref(), std::io::stdout().is_terminal())
    {
        println!("{line}");
    }
    Ok(())
}

fn load_selection_context_summary(
    paths: &SelectionRunPaths,
    rows: &[DisplayRow],
) -> Option<SelectionContextSummary> {
    let run_path = paths.run_path();
    if !run_path.exists() {
        return None;
    }
    let run_payload: serde_json::Value =
        ArtifactStore::read_validated_path(&run_path, SELECTION_ARTIFACT_SCHEMA_VERSION).ok()?;
    SelectionContextSummary::from_run_json(&run_payload, rows)
}

fn fill_display_instrument_names<F>(
    rows: &mut [DisplayRow],
    duckdb_path: Option<&str>,
    name_loader: F,
) -> anyhow::Result<()>
where
    F: FnOnce(&str, &[String]) -> anyhow::Result<BTreeMap<String, InstrumentInfo>>,
{
    let Some(duckdb_path) = duckdb_path.filter(|value| !value.trim().is_empty()) else {
        return Ok(());
    };
    let codes = rows
        .iter()
        .filter(|row| {
            is_blank_display_value(row.name.as_deref())
                || is_blank_display_value(row.industry.as_deref())
        })
        .map(|row| row.code.clone())
        .collect::<Vec<_>>();
    if codes.is_empty() {
        return Ok(());
    }
    let instruments = name_loader(duckdb_path, &codes)?;
    fill_missing_display_instrument_info(rows, &instruments);
    Ok(())
}

fn is_blank_display_value(value: Option<&str>) -> bool {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .is_none()
}

/// CLI 层的行情数据源：只在真正发起查询时校验 `DUCKDB_PATH`。
///
/// 这样未配置 DB 时，prepared cache 命中路径仍完全不触碰数据库；
/// 缓存未命中则沿用既有错误信息。
struct ConfiguredMarketSource {
    duckdb_path: String,
}

impl ConfiguredMarketSource {
    fn new(duckdb_path: impl Into<String>) -> Self {
        Self {
            duckdb_path: duckdb_path.into(),
        }
    }

    fn configured_path(&self) -> anyhow::Result<&str> {
        if self.duckdb_path.trim().is_empty() {
            anyhow::bail!("DUCKDB_PATH is required; set it in .env or pass --duckdb-path.");
        }
        Ok(&self.duckdb_path)
    }
}

impl MarketDataSource for ConfiguredMarketSource {
    fn fetch_daily_dataset(
        &self,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> anyhow::Result<MarketDataset> {
        fetch_db_native_daily_dataset_if_configured(self.configured_path()?, start_date, end_date)
    }

    fn fetch_daily_window(
        &self,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> anyhow::Result<Vec<stock_select::model::MarketRow>> {
        fetch_db_native_daily_window(self.configured_path()?, start_date, end_date)
    }

    fn fetch_daily_rows_stream(
        &self,
        start_date: NaiveDate,
        end_date: NaiveDate,
        order: StreamOrder,
        consume: &mut dyn FnMut(stock_select::model::MarketRow) -> anyhow::Result<()>,
    ) -> anyhow::Result<BTreeMap<String, stock_select::model::DbDataGap>> {
        fetch_db_native_daily_rows_stream_if_configured(
            self.configured_path()?,
            start_date,
            end_date,
            order,
            consume,
        )
    }

    fn fetch_instrument_info(
        &self,
        codes: &[String],
    ) -> anyhow::Result<BTreeMap<String, InstrumentInfo>> {
        fetch_instrument_info(self.configured_path()?, codes)
    }

    fn fetch_index_history(
        &self,
        ts_code: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> anyhow::Result<Vec<stock_select::model::MarketRow>> {
        fetch_index_history(self.configured_path()?, ts_code, start_date, end_date)
    }

    fn resolve_previous_trade_date(&self, trade_date: NaiveDate) -> anyhow::Result<NaiveDate> {
        resolve_previous_trade_date(self.configured_path()?, trade_date)
    }

    fn fetch_trade_calendar(&self) -> anyhow::Result<Vec<NaiveDate>> {
        MarketRepository::new(self.configured_path()?).fetch_trade_calendar()
    }

    fn fetch_stock_qfq_ohlc_history(
        &self,
        symbols: &[String],
        before_date: NaiveDate,
    ) -> anyhow::Result<BTreeMap<String, Vec<stock_cache::calc::czsc::OhlcBar>>> {
        MarketRepository::new(self.configured_path()?)
            .fetch_stock_qfq_ohlc_history(symbols, before_date)
    }

    fn fetch_stock_raw_closes(
        &self,
        symbols: &[String],
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> anyhow::Result<Vec<(String, NaiveDate, f64)>> {
        MarketRepository::new(self.configured_path()?)
            .fetch_stock_raw_closes(symbols, start_date, end_date)
    }

    fn fetch_stock_period_macd_states(
        &self,
        symbols: &[String],
        pick_date: NaiveDate,
    ) -> anyhow::Result<Vec<stock_select::intraday::MacdPeriodState>> {
        fetch_stock_period_macd_states(self.configured_path()?, symbols, pick_date)
    }

    fn fetch_eod_market_regime_inputs(
        &self,
        pick_date: NaiveDate,
    ) -> anyhow::Result<Option<MarketRegimeInputs>> {
        MarketRepository::new(self.configured_path()?).fetch_eod_market_regime_inputs(pick_date)
    }

    fn fetch_daily_macd_dea_pctiles(
        &self,
        targets: &[(String, f64)],
        pick_date: NaiveDate,
    ) -> anyhow::Result<BTreeMap<String, f64>> {
        MarketRepository::new(self.configured_path()?)
            .fetch_daily_macd_dea_pctiles(targets, pick_date)
    }

    fn fetch_intraday_market_regime_baseline(
        &self,
        previous_trade_date: NaiveDate,
    ) -> anyhow::Result<Option<IntradayRegimeBaseline>> {
        MarketRepository::new(self.configured_path()?)
            .fetch_intraday_market_regime_baseline(previous_trade_date)
    }
}

fn fetch_db_native_daily_dataset_if_configured(
    duckdb_path: &str,
    start_date: NaiveDate,
    end_date: NaiveDate,
) -> anyhow::Result<MarketDataset> {
    if duckdb_path.trim().is_empty() {
        anyhow::bail!("DUCKDB_PATH is required; set it in .env or pass --duckdb-path.");
    }
    fetch_db_native_daily_dataset(duckdb_path, start_date, end_date)
}

fn fetch_db_native_daily_rows_stream_if_configured(
    duckdb_path: &str,
    start_date: NaiveDate,
    end_date: NaiveDate,
    order: StreamOrder,
    consume: &mut dyn FnMut(stock_select::model::MarketRow) -> anyhow::Result<()>,
) -> anyhow::Result<BTreeMap<String, stock_select::model::DbDataGap>> {
    if duckdb_path.trim().is_empty() {
        anyhow::bail!("DUCKDB_PATH is required; set it in .env or pass --duckdb-path.");
    }
    match order {
        StreamOrder::SymbolAndDate => {
            fetch_db_native_daily_rows_stream(duckdb_path, start_date, end_date, consume)
        }
        StreamOrder::Unordered => {
            fetch_db_native_daily_rows_unordered_stream(duckdb_path, start_date, end_date, consume)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stock_select::engine::artifacts::write_selection_json;

    #[test]
    fn live_intraday_environment_is_ephemeral_and_yields_to_manual_override() {
        let temp = tempfile::tempdir().unwrap();
        let pick_date = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
        let method = MethodArgs {
            method: Method::B2,
            intraday: true,
            intraday_source: None,
        };
        let facts = stock_select::environment::market_regime::DailyMarketFacts {
            trade_date: pick_date,
            total_count: 100,
            up_count: 80,
            down_count: 20,
            up_ratio: Some(0.8),
            avg_pct_chg: Some(2.0),
            median_pct_chg: Some(2.0),
            strong_up_pct: Some(30.0),
            strong_down_pct: Some(0.0),
            above_ma20_pct: Some(80.0),
            limit_up_count: 100,
            limit_down_count: 0,
            broken_limit_count: 0,
            seal_rate: Some(1.0),
            max_board: 10,
            promo_rate: None,
            prev_limit_up_premium: None,
            csi300_index_score: Some(9.0),
            cn2000_index_score: Some(9.0),
        };
        let live = resolve_command_environment(
            temp.path(),
            pick_date,
            &method,
            "",
            None,
            None,
            None,
            || {
                Ok(Some(MarketRegimeInputs {
                    trade_date: pick_date,
                    facts,
                    limit_data_available: true,
                    trailing_limit_stats: Vec::new(),
                    breadth_by_date: BTreeMap::new(),
                }))
            },
        )
        .unwrap();
        assert_eq!(live.source, "intraday_market_regime");
        assert_eq!(live.state, "strong");
        assert_eq!(live.interval_start, Some(pick_date));
        assert_eq!(live.interval_end, Some(pick_date));
        assert!(live.reason.unwrap().contains("盘中水位分"));

        let manual = resolve_command_environment(
            temp.path(),
            pick_date,
            &method,
            "",
            Some("weak".into()),
            Some("手动".into()),
            None,
            || panic!("manual override must resolve before live regime"),
        )
        .unwrap();
        assert_eq!(manual.source, "manual_override");
        assert_eq!(manual.state, "weak");
        assert_eq!(manual.reason.as_deref(), Some("手动"));
        assert!(!temp.path().join("environment/daily").exists());
    }

    #[test]
    fn intraday_source_flag_is_available_for_screen_run_and_show() {
        for command in ["screen", "run", "show"] {
            let cli = Cli::try_parse_from([
                "stock-select-rs",
                command,
                "--intraday",
                "--intraday-source",
                "TDXRS",
            ])
            .unwrap();
            let method = match cli.command {
                Commands::Screen(args) => args.method,
                Commands::Run(args) => args.method,
                Commands::Show(args) => args.run.method,
                _ => unreachable!(),
            };
            assert_eq!(method.intraday_source, Some(IntradaySourceKind::Tdx));
        }
    }

    #[test]
    fn prepared_market_environment_loader_receives_requested_method() {
        let temp = tempfile::tempdir().unwrap();
        let pick_date = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
        let mut loader_method = None;

        let resolved = resolve_prepared_market_environment_with_loader(
            temp.path(),
            pick_date,
            Method::Scm,
            |_runtime_root, method| {
                loader_method = Some(method);
                Ok(Some(PreparedSelectionCache {
                    candidate_rows: Vec::new(),
                    market_state_by_date: BTreeMap::new(),
                    pick_date_market_state: Some("strong".to_string()),
                    db_data_gaps: BTreeMap::new(),
                }))
            },
        )
        .unwrap();

        assert_eq!(loader_method, Some(Method::Scm));
        assert_eq!(resolved.state, "strong");
        assert_eq!(resolved.source, "prepared_market_state");
        assert_eq!(resolved.interval_start, Some(pick_date));
    }

    #[test]
    fn show_loads_instrument_info_for_missing_display_fields_only() {
        let mut rows = vec![
            DisplayRow {
                code: "000001.SZ".to_string(),
                name: None,
                industry: None,
                model_rank: Some(1),
                model_score: Some(0.7),
                raw_model_score: None,
                entry_assessment: None,
                today_bar: None,
            },
            DisplayRow {
                code: "000002.SZ".to_string(),
                name: Some("已有名称".to_string()),
                industry: None,
                model_rank: Some(2),
                model_score: Some(0.6),
                raw_model_score: None,
                entry_assessment: None,
                today_bar: None,
            },
            DisplayRow {
                code: "000004.SZ".to_string(),
                name: Some("已有名称".to_string()),
                industry: Some("已有行业".to_string()),
                model_rank: Some(4),
                model_score: Some(0.4),
                raw_model_score: None,
                entry_assessment: None,
                today_bar: None,
            },
        ];

        fill_display_instrument_names(&mut rows, Some("fixture.duckdb"), |duckdb_path, codes| {
            assert_eq!(duckdb_path, "fixture.duckdb");
            assert_eq!(codes, &["000001.SZ".to_string(), "000002.SZ".to_string()]);
            Ok(BTreeMap::from([
                (
                    "000001.SZ".to_string(),
                    InstrumentInfo {
                        name: Some("平安银行".to_string()),
                        industry: Some("银行".to_string()),
                    },
                ),
                (
                    "000002.SZ".to_string(),
                    InstrumentInfo {
                        name: Some("不应覆盖已有名称".to_string()),
                        industry: Some("房地产".to_string()),
                    },
                ),
            ]))
        })
        .unwrap();

        assert_eq!(rows[0].name.as_deref(), Some("平安银行"));
        assert_eq!(rows[0].industry.as_deref(), Some("银行"));
        assert_eq!(rows[1].name.as_deref(), Some("已有名称"));
        assert_eq!(rows[1].industry.as_deref(), Some("房地产"));
        assert_eq!(rows[2].name.as_deref(), Some("已有名称"));
        assert_eq!(rows[2].industry.as_deref(), Some("已有行业"));
    }

    #[test]
    fn show_name_fill_skips_blank_resolved_duckdb_path() {
        let mut rows = vec![DisplayRow {
            code: "000001.SZ".to_string(),
            name: None,
            industry: None,
            model_rank: Some(1),
            model_score: Some(0.7),
            raw_model_score: None,
            entry_assessment: None,
            today_bar: None,
        }];

        fill_display_instrument_names(&mut rows, Some("   "), |_duckdb_path, _codes| {
            panic!("blank DuckDB path must not trigger instrument name loading")
        })
        .unwrap();
    }

    #[test]
    fn show_fills_missing_names_and_ignores_loader_errors() {
        let temp = tempfile::tempdir().unwrap();
        let runtime_root = temp.path();
        let paths = SelectionRunPaths::new(runtime_root, Method::Pbm, "2026-12-02");
        write_selection_json(
            &paths.display_path(),
            &json!({
                "schema_version": 2,
                "rows": [
                    {
                        "code": "000858.SZ",
                        "name": null,
                        "industry": null,
                        "model_rank": 1,
                        "model_score": 1.0,
                        "raw_model_score": 1.2839
                    }
                ]
            }),
        )
        .unwrap();

        let make_args = || ShowArgs {
            run: RunArgs {
                method: MethodArgs {
                    method: Method::Pbm,
                    intraday: false,
                    intraday_source: None,
                },
                runtime_root: Some(runtime_root.to_path_buf()),
                duckdb_path: Some("fixture.duckdb".to_string()),
                tushare_token: None,
                pick_date: NaiveDate::from_ymd_opt(2026, 12, 2),
                candidates_path: None,
                pool_file: None,
                pool_source: PoolSource::TurnoverTop,
                environment_state: None,
                environment_reason: None,
                model_path: None,
                model_feature_metadata_path: None,
                record: false,
                record_window_trading_days: None,
                recompute: false,
                prepared_cache: PreparedCacheWriteArgs::default(),
            },
            limit: Some(5),
            format: DisplayOutputFormat::Tsv,
        };

        let mut called = false;
        run_show_with_name_loader(make_args(), |duckdb_path, codes| {
            called = true;
            assert_eq!(duckdb_path, "fixture.duckdb");
            assert_eq!(codes, &["000858.SZ".to_string()]);
            Ok(BTreeMap::from([(
                "000858.SZ".to_string(),
                InstrumentInfo {
                    name: Some("五粮液".to_string()),
                    industry: Some("白酒".to_string()),
                },
            )]))
        })
        .unwrap();
        assert!(called, "show should try to fill missing instrument info");

        // Loader errors on cached display must degrade gracefully without failing show
        run_show_with_name_loader(make_args(), |_duckdb_path, _codes| {
            anyhow::bail!("simulated unavailable db")
        })
        .unwrap();
    }

    #[test]
    fn run_record_loads_instrument_names_before_writing_csv() {
        let temp = tempfile::tempdir().unwrap();
        let runtime_root = temp.path();
        let pick_date = NaiveDate::from_ymd_opt(2026, 7, 3).unwrap();
        let paths = SelectionRunPaths::new(runtime_root, Method::B2, "2026-07-03");
        write_selection_json(
            &paths.display_path(),
            &json!({
                "rows": [
                    {
                        "code": "002384.SZ",
                        "name": null,
                        "industry": null,
                        "model_rank": 1,
                        "model_score": 1.0,
                        "llm_action": null,
                        "llm_risk_flags": []
                    }
                ]
            }),
        )
        .unwrap();

        maybe_update_run_record_with_name_loader(
            runtime_root,
            &paths,
            Method::B2,
            pick_date,
            false,
            Some(&RunRecordConfig {
                methods: std::collections::BTreeSet::from([Method::B2]),
                window_trading_days: 10,
                record_limit: 30,
            }),
            "fixture.duckdb",
            |duckdb_path, codes| {
                assert_eq!(duckdb_path, "fixture.duckdb");
                assert_eq!(codes, &["002384.SZ".to_string()]);
                Ok(BTreeMap::from([(
                    "002384.SZ".to_string(),
                    InstrumentInfo {
                        name: Some("东山精密".to_string()),
                        industry: Some("消费电子".to_string()),
                    },
                )]))
            },
        )
        .unwrap();

        let record = std::fs::read_to_string(runtime_root.join("record.csv")).unwrap();
        assert!(record.contains("002384.SZ,东山精密,b2,2026-07-03,1,1"));
    }

    #[test]
    fn cli_parses_prepared_cache_write_flags_on_screen_run_and_show() {
        let screen = Cli::try_parse_from([
            "stock-select-rs",
            "screen",
            "--no-write-prepared-cache",
            "--recompute",
        ])
        .unwrap();
        match screen.command {
            Commands::Screen(args) => {
                assert!(args.recompute);
                assert_eq!(args.prepared_cache.cli_override(), Some(false));
            }
            other => panic!("expected screen command, got {other:?}"),
        }

        let run =
            Cli::try_parse_from(["stock-select-rs", "run", "--no-write-prepared-cache"]).unwrap();
        match run.command {
            Commands::Run(args) => {
                assert!(!args.recompute);
                assert_eq!(args.prepared_cache.cli_override(), Some(false));
            }
            other => panic!("expected run command, got {other:?}"),
        }

        let show =
            Cli::try_parse_from(["stock-select-rs", "show", "--write-prepared-cache"]).unwrap();
        match show.command {
            Commands::Show(args) => {
                assert_eq!(args.run.prepared_cache.cli_override(), Some(true));
            }
            other => panic!("expected show command, got {other:?}"),
        }

        assert!(
            Cli::try_parse_from([
                "stock-select-rs",
                "run",
                "--write-prepared-cache",
                "--no-write-prepared-cache",
            ])
            .is_err()
        );
    }
}
