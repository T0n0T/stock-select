use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::Context;
use chrono::NaiveDate;
use clap::{Parser, ValueEnum};
use parquet::file::reader::{FileReader, SerializedFileReader};
use parquet::file::statistics::Statistics;
use serde_json::{Value, json};
use stock_select::cache::{
    history_payload_for_code, history_payloads_by_code, load_prepared_dataset_for_mode,
    load_prepared_selection_cache_for_mode, prepared_cache_start_date,
};
use stock_select::db::{
    fetch_db_native_daily_rows_stream, fetch_db_native_daily_rows_unordered_stream,
};
use stock_select::engine::artifacts::{
    ArtifactProvenance, ArtifactStore, SelectionRunPaths, artifact_key_for_run, sha256_bytes_hex,
};
use stock_select::engine::inference::ModelRegistry;
use stock_select::engine::run::{SelectionRunRequest, run_selection};
use stock_select::environment::ResolvedEnvironment;
use stock_select::factors::family::FactorContext;
use stock_select::factors::history::StockHistoryView;
use stock_select::factors::market_state::MarketStateByDateAccumulator;
use stock_select::factors::pipeline::FactorPipeline;
use stock_select::factors::registry::{
    FactorArtifactWriter, build_candidate_factor_rows_from_refs,
    build_candidate_factor_rows_with_market_state,
};
use stock_select::factors::writer::FactorWriter;
use stock_select::model::{Candidate, Method, PreparedRow};
use stock_select::screening::{
    PoolSource, ScreenRequest, StreamOrder, run_db_native_screen_with_stream_loader,
};
use stock_select::strategies::b2::run_b2_strategy_from_refs;
use stock_select::strategies::scm_pbm::{run_pbm_strategy_from_refs, run_scm_strategy_from_refs};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum BenchMode {
    /// 完整分阶段微基准 + 元数据检查（不用于独立 run_selection 峰值 RSS 测量）。
    Full,
    /// 独立进程端到端 `run_selection` 基准（1 次预热 + N 次计时，精确记录独立峰值 RSS）。
    RunOnly,
}

#[derive(Debug, Parser)]
#[command(name = "bench_single_day")]
#[command(about = "阶段六单日数据路径与因子热点基准测量工具（只读输入，临时目录输出）")]
struct Args {
    #[arg(long, value_enum, default_value_t = BenchMode::Full)]
    mode: BenchMode,

    #[arg(long, default_value = "scm")]
    method: Method,

    #[arg(long)]
    pick_date: NaiveDate,

    /// 只读来源 runtime 根目录（读取已有 prepared 缓存与已发布模型，绝不写入该目录）。
    #[arg(long)]
    source_runtime_root: PathBuf,

    /// 可选：同时执行 DB 流式读取 + 预处理 + 筛选 + prepared 缓存写入（从环境变量 DUCKDB_PATH 读取，不打印路径）。
    #[arg(long, default_value_t = false)]
    include_db: bool,

    /// 热点微基准或 run-only 重复次数（预热 1 次后取中位数）。
    #[arg(long, default_value_t = 5)]
    iterations: usize,

    /// 可选：在 `run-only` 模式下指定输入候选 JSON 路径（由 `full` 模式的 `--dump-candidates` 生成）。
    #[arg(long)]
    candidates_file: Option<PathBuf>,

    /// 可选：在 `full` 模式下导出当日筛选出的候选 JSON，供 `run-only` 优化前后复用同一输入。
    #[arg(long)]
    dump_candidates: Option<PathBuf>,

    /// 可选：在 `run-only` 模式下复用隔离目录中的 `cyq_perf` / `cyq_chips` 缓存，避免网络抖动。
    #[arg(long)]
    cyq_cache_root: Option<PathBuf>,

    /// 可选：输出端到端 `run_selection` 产物 SHA-256 摘要 JSON 路径（用于优化前后逐字节 parity 校验）。
    #[arg(long)]
    dump_parity_summary: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy)]
struct MemorySnapshot {
    rss_kib: u64,
    hwm_kib: u64,
}

impl MemorySnapshot {
    fn capture() -> Self {
        let mut rss_kib = 0;
        let mut hwm_kib = 0;
        if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
            for line in status.lines() {
                if let Some(rest) = line.strip_prefix("VmRSS:") {
                    rss_kib = parse_kib(rest);
                } else if let Some(rest) = line.strip_prefix("VmHWM:") {
                    hwm_kib = parse_kib(rest);
                }
            }
        }
        Self { rss_kib, hwm_kib }
    }

    fn rss_mib(self) -> f64 {
        self.rss_kib as f64 / 1024.0
    }

    fn hwm_mib(self) -> f64 {
        self.hwm_kib as f64 / 1024.0
    }
}

fn parse_kib(field: &str) -> u64 {
    field
        .split_whitespace()
        .next()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0)
}

fn median_ms(mut samples: Vec<f64>) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

fn measure_median<T>(iterations: usize, mut f: impl FnMut() -> T) -> (f64, Vec<f64>, T) {
    let _warmup = f();
    let mut samples = Vec::with_capacity(iterations.max(1));
    let mut last = None;
    for _ in 0..iterations.max(1) {
        let started = Instant::now();
        let out = f();
        samples.push(started.elapsed().as_secs_f64() * 1000.0);
        last = Some(out);
    }
    let median = median_ms(samples.clone());
    (median, samples, last.unwrap())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> anyhow::Result<()> {
    if !src.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if src_path.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else if src_path.is_file() {
            std::fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

fn stage_isolated_inputs(
    source_runtime_root: &Path,
    bench_root: &Path,
    method: Method,
    pick_date: NaiveDate,
    cyq_cache_root: Option<&Path>,
) -> anyhow::Result<bool> {
    let prepared_src = source_runtime_root.join("prepared");
    let prepared_dst = bench_root.join("prepared");
    std::fs::create_dir_all(&prepared_dst)?;
    let date_prefix = pick_date.format("%Y-%m-%d").to_string();
    for entry in std::fs::read_dir(&prepared_src)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_string_lossy().starts_with(&date_prefix) {
            std::fs::copy(entry.path(), prepared_dst.join(name))?;
        }
    }
    let model_subdir = format!("models/{}", method.as_str());
    let source_model_dir = source_runtime_root.join(&model_subdir);
    let has_real_model = source_model_dir.is_dir();
    if has_real_model {
        copy_dir_recursive(&source_model_dir, &bench_root.join(&model_subdir))?;
    }
    if let Some(cyq_root) = cyq_cache_root {
        for sub in ["cyq_perf", "cyq_chips"] {
            let src = cyq_root.join(sub);
            if src.is_dir() {
                copy_dir_recursive(&src, &bench_root.join(sub))?;
            }
        }
    }
    Ok(has_real_model)
}

fn inspect_parquet_file(label: &str, path: &Path) -> anyhow::Result<()> {
    if !path.is_file() {
        println!("[parquet:{label}] missing");
        return Ok(());
    }
    let file_bytes = std::fs::metadata(path)?.len();
    let file = std::fs::File::open(path)?;
    let reader = SerializedFileReader::new(file)?;
    let meta = reader.metadata();
    let file_meta = meta.file_metadata();
    let schema = file_meta.schema_descr();
    let num_rgs = meta.num_row_groups();
    let num_cols = schema.num_columns();
    let total_rows = file_meta.num_rows();
    let mut non_empty_extra_cols = 0usize;
    let mut dense_extra_cols = 0usize;
    let mut ts_code_stats_rgs = 0usize;
    let mut col_non_null: Vec<(String, i64, i64)> = Vec::new();
    for col_idx in 0..num_cols {
        let mut non_null = 0i64;
        let mut comp_bytes = 0i64;
        for rg_idx in 0..num_rgs {
            let rg = meta.row_group(rg_idx);
            let chunk = rg.column(col_idx);
            comp_bytes += chunk.compressed_size();
            let null_count = chunk
                .statistics()
                .and_then(|s| s.null_count_opt())
                .unwrap_or(0) as i64;
            non_null += rg.num_rows() - null_count;
            if col_idx == 0
                && chunk
                    .statistics()
                    .is_some_and(|s| matches!(s, Statistics::ByteArray(b) if b.min_bytes_opt().is_some() && b.max_bytes_opt().is_some()))
            {
                ts_code_stats_rgs += 1;
            }
        }
        if col_idx >= 26 {
            if non_null > 0 {
                non_empty_extra_cols += 1;
            }
            if non_null > 10_000 {
                dense_extra_cols += 1;
            }
            col_non_null.push((
                schema.column(col_idx).name().to_string(),
                non_null,
                comp_bytes,
            ));
        }
    }
    col_non_null.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)));
    let rg0_rows = if num_rgs > 0 {
        meta.row_group(0).num_rows()
    } else {
        0
    };
    let rg0_ts = if num_rgs > 0 {
        meta.row_group(0)
            .column(0)
            .statistics()
            .and_then(|s| match s {
                Statistics::ByteArray(b) => Some((
                    String::from_utf8_lossy(b.min_bytes_opt()?).into_owned(),
                    String::from_utf8_lossy(b.max_bytes_opt()?).into_owned(),
                )),
                _ => None,
            })
    } else {
        None
    };
    println!(
        "[parquet:{label}] size={:.2} MiB rows={} row_groups={} (rg0_rows={}, ts_code_stats_rgs={}/{}, rg0_ts={:?}) cols={} (extra={}, non_empty_extra={}, dense_extra>10k={})",
        file_bytes as f64 / (1024.0 * 1024.0),
        total_rows,
        num_rgs,
        rg0_rows,
        ts_code_stats_rgs,
        num_rgs,
        rg0_ts,
        num_cols,
        num_cols.saturating_sub(26),
        non_empty_extra_cols,
        dense_extra_cols,
    );
    let top_preview: Vec<String> = col_non_null
        .iter()
        .take(10)
        .map(|(n, nn, bytes)| format!("{n}({nn},{:.1}MiB)", *bytes as f64 / 1048576.0))
        .collect();
    println!("[parquet:{label}:top_extra] {:?}", top_preview);
    Ok(())
}

fn screen_candidates_from_prepared(
    rows: &[PreparedRow],
    method: Method,
    pick_date: NaiveDate,
) -> Vec<Candidate> {
    let mut by_code: BTreeMap<&str, Vec<&PreparedRow>> = BTreeMap::new();
    for row in rows {
        if row.trade_date <= pick_date {
            by_code.entry(row.ts_code.as_str()).or_default().push(row);
        }
    }
    let mut candidates = Vec::new();
    for group in by_code.values() {
        let output = match method {
            Method::B2 => run_b2_strategy_from_refs(group, pick_date),
            Method::Scm => run_scm_strategy_from_refs(group, pick_date),
            Method::Pbm => run_pbm_strategy_from_refs(group, pick_date),
        };
        candidates.extend(output.candidates);
    }
    candidates.sort_by(|a, b| a.code.cmp(&b.code));
    candidates
}

fn dump_parity_summary_if_requested(
    run_dir: &Path,
    summary_path: Option<&Path>,
) -> anyhow::Result<BTreeMap<&'static str, usize>> {
    let mut artifact_sizes = BTreeMap::new();
    let mut parity_payload = BTreeMap::new();
    for name in [
        "run.json",
        "candidates.json",
        "factors.json",
        "ranked.json",
        "feature_vectors.json",
        "display.json",
    ] {
        let path = run_dir.join(name);
        if path.is_file() {
            let bytes = std::fs::read(&path)?;
            artifact_sizes.insert(name, bytes.len());
            if name != "run.json" {
                parity_payload.insert(name.to_string(), sha256_bytes_hex(&bytes));
            }
        }
    }
    if let Some(summary_path) = summary_path {
        if let Some(parent) = summary_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(summary_path, serde_json::to_vec_pretty(&parity_payload)?)?;
    }
    Ok(artifact_sizes)
}

fn run_standalone_selection_bench(args: &Args, bench_root: &Path) -> anyhow::Result<()> {
    let has_real_model = stage_isolated_inputs(
        &args.source_runtime_root,
        bench_root,
        args.method,
        args.pick_date,
        args.cyq_cache_root.as_deref(),
    )?;
    anyhow::ensure!(
        has_real_model,
        "run-only mode requires a published model dir for {}",
        args.method
    );
    let cand_src = args
        .candidates_file
        .as_deref()
        .context("--candidates-file is required in --mode run-only")?;
    let cand_path = bench_root.join("bench_candidates.json");
    std::fs::copy(cand_src, &cand_path)?;

    let mem_before = MemorySnapshot::capture();
    let make_req = || SelectionRunRequest {
        method: args.method,
        pick_date: args.pick_date,
        runtime_root: bench_root.to_path_buf(),
        duckdb_path: String::new(),
        intraday: false,
        candidates_path: cand_path.clone(),
        model_path: None,
        model_feature_metadata_path: None,
        environment: Some(ResolvedEnvironment {
            state: "neutral".to_string(),
            reason: Some("benchmark".to_string()),
            source: "manual".to_string(),
            interval_start: None,
            interval_end: None,
        }),
        record: false,
        record_window_trading_days: None,
        record_limit: None,
    };

    // 预热 1 次（如启用 cyq_cache_root，会把新拉取的 CYQ 缓存写回该隔离目录供后续一致复用）
    let warmup_started = Instant::now();
    let _warmup_res = run_selection(make_req())?;
    let warmup_ms = warmup_started.elapsed().as_secs_f64() * 1000.0;
    if let Some(cyq_root) = args.cyq_cache_root.as_deref() {
        for sub in ["cyq_perf", "cyq_chips"] {
            let generated = bench_root.join(sub);
            if generated.is_dir() {
                copy_dir_recursive(&generated, &cyq_root.join(sub))?;
            }
        }
    }

    let mut samples = Vec::with_capacity(args.iterations.max(1));
    let mut last_res = None;
    for _ in 0..args.iterations.max(1) {
        let started = Instant::now();
        let res = run_selection(make_req())?;
        samples.push(started.elapsed().as_secs_f64() * 1000.0);
        last_res = Some(res);
    }
    let last_res = last_res.unwrap();
    let mem_after = MemorySnapshot::capture();
    let median = median_ms(samples.clone());
    let artifact_sizes =
        dump_parity_summary_if_requested(&last_res.run_dir, args.dump_parity_summary.as_deref())?;

    println!(
        "[standalone:run_selection] method={} pick_date={} rows={} warmup={:.1} ms median={:.1} ms samples_ms={:?} rss_before={:.1} MiB rss_after={:.1} MiB peak_hwm={:.1} MiB",
        args.method,
        args.pick_date,
        last_res.rows,
        warmup_ms,
        median,
        samples
            .iter()
            .map(|v| (v * 10.0).round() / 10.0)
            .collect::<Vec<_>>(),
        mem_before.rss_mib(),
        mem_after.rss_mib(),
        mem_after.hwm_mib(),
    );
    println!("[artifacts:bytes] {:?}", artifact_sizes);
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let temp = tempfile::tempdir()?;
    let bench_root = temp.path();

    let mem_start = MemorySnapshot::capture();
    println!(
        "=== Stage 6 Single-Day Benchmark (mode={:?}, method={}, pick_date={}, iterations={}) ===",
        args.mode, args.method, args.pick_date, args.iterations
    );
    println!(
        "[mem] start rss={:.1} MiB hwm={:.1} MiB",
        mem_start.rss_mib(),
        mem_start.hwm_mib()
    );

    if args.mode == BenchMode::RunOnly {
        return run_standalone_selection_bench(&args, bench_root);
    }

    // 1. 可选：完整 DB 流式读取 + 预处理 + 筛选 + prepared 缓存写入
    if args.include_db {
        let duckdb_path = std::env::var("DUCKDB_PATH")
            .context("DUCKDB_PATH must be set in env when --include-db is enabled")?;
        let db_temp = tempfile::tempdir()?;
        let started = Instant::now();
        let mut db_callback_ms = 0.0;
        let candidates_path = run_db_native_screen_with_stream_loader(
            ScreenRequest {
                method: args.method,
                pick_date: args.pick_date,
                runtime_root: db_temp.path().to_path_buf(),
                duckdb_path,
                recompute: true,
                write_prepared_cache: true,
                pool_source: PoolSource::TurnoverTop,
                pool_file: None,
                export_factors: false,
                environment_state: None,
            },
            |dsn, start, end, order, sink| {
                let mut timed_sink = |row| {
                    let cb_start = Instant::now();
                    let res = sink(row);
                    db_callback_ms += cb_start.elapsed().as_secs_f64() * 1000.0;
                    res
                };
                match order {
                    StreamOrder::SymbolAndDate => {
                        fetch_db_native_daily_rows_stream(dsn, start, end, &mut timed_sink)
                    }
                    StreamOrder::Unordered => fetch_db_native_daily_rows_unordered_stream(
                        dsn,
                        start,
                        end,
                        &mut timed_sink,
                    ),
                }
            },
        )?;
        let total_db_screen_ms = started.elapsed().as_secs_f64() * 1000.0;
        let db_read_only_ms = (total_db_screen_ms - db_callback_ms).max(0.0);
        let mem_after_db = MemorySnapshot::capture();
        let cand_json: Value = serde_json::from_slice(&std::fs::read(&candidates_path)?)?;
        let cand_count = cand_json["candidates"]
            .as_array()
            .map(Vec::len)
            .unwrap_or(0);
        println!(
            "[stage:db_screen_stream] total={:.1} ms (db_stream_read≈{:.1} ms, prepare+strategy+parquet_write≈{:.1} ms) candidates={} rss={:.1} MiB hwm={:.1} MiB",
            total_db_screen_ms,
            db_read_only_ms,
            db_callback_ms,
            cand_count,
            mem_after_db.rss_mib(),
            mem_after_db.hwm_mib()
        );
    }

    // 2. 隔离复制只读 prepared 缓存与已发布模型到临时 runtime_root
    let has_real_model = stage_isolated_inputs(
        &args.source_runtime_root,
        bench_root,
        args.method,
        args.pick_date,
        args.cyq_cache_root.as_deref(),
    )?;
    let date_prefix = args.pick_date.format("%Y-%m-%d").to_string();
    inspect_parquet_file(
        "main",
        &bench_root.join(format!("prepared/{date_prefix}.parquet")),
    )?;
    inspect_parquet_file(
        "context",
        &bench_root.join(format!("prepared/{date_prefix}.context.parquet")),
    )?;

    // 3. Prepared 缓存 Parquet 全量读取基线
    let start_date = prepared_cache_start_date(args.pick_date);
    let mem_before_cache = MemorySnapshot::capture();
    let cache_started = Instant::now();
    let dataset = load_prepared_dataset_for_mode(
        bench_root,
        args.method,
        args.pick_date,
        start_date,
        args.pick_date,
        false,
    )?
    .context("prepared cache not found or invalid for pick_date")?;
    let cache_read_ms = cache_started.elapsed().as_secs_f64() * 1000.0;
    let mem_after_cache = MemorySnapshot::capture();

    let symbol_count = {
        let mut set = std::collections::BTreeSet::new();
        for row in &dataset.rows {
            set.insert(row.ts_code.as_str());
        }
        set.len()
    };
    let pick_date_rows = dataset
        .rows
        .iter()
        .filter(|row| row.trade_date == args.pick_date)
        .count();
    let total_db_factor_entries: usize = dataset.rows.iter().map(|r| r.db_factors.len()).sum();
    println!(
        "[stage:prepared_cache_read] elapsed={:.1} ms rows={} symbols={} pick_date_rows={} total_db_factors={} rss_delta={:+.1} MiB rss={:.1} MiB hwm={:.1} MiB",
        cache_read_ms,
        dataset.rows.len(),
        symbol_count,
        pick_date_rows,
        total_db_factor_entries,
        mem_after_cache.rss_mib() - mem_before_cache.rss_mib(),
        mem_after_cache.rss_mib(),
        mem_after_cache.hwm_mib()
    );

    // 4. 从 prepared 缓存筛选出真实当日候选股
    let screen_started = Instant::now();
    let candidates = screen_candidates_from_prepared(&dataset.rows, args.method, args.pick_date);
    let screen_ms = screen_started.elapsed().as_secs_f64() * 1000.0;
    println!(
        "[stage:strategy_screen_from_prepared] elapsed={:.1} ms candidates={}",
        screen_ms,
        candidates.len()
    );

    if let Some(dump_cand_path) = args.dump_candidates.as_deref() {
        if let Some(parent) = dump_cand_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let cand_payload = json!({
            "method": args.method.as_str(),
            "pick_date": args.pick_date,
            "candidates": candidates.iter().map(|c| json!({
                "code": c.code,
                "close": c.close,
                "turnover_n": c.turnover_n,
                "signal": c.signal,
            })).collect::<Vec<_>>(),
        });
        std::fs::write(dump_cand_path, serde_json::to_vec_pretty(&cand_payload)?)?;
    }

    // 5. 候选历史注入（旧逐票线性扫描 vs 新单遍分组；同时测量候选作用域流式 prepared 读取）
    let candidate_codes: BTreeSet<String> = candidates.iter().map(|c| c.code.clone()).collect();
    let (scoped_cache_ms, _, scoped_cache) = measure_median(args.iterations, || {
        load_prepared_selection_cache_for_mode(
            bench_root,
            args.method,
            args.pick_date,
            start_date,
            args.pick_date,
            false,
            &candidate_codes,
        )
        .unwrap()
        .unwrap()
    });
    println!(
        "[stage:prepared_selection_cache_read] median={:.1} ms candidate_rows={} market_dates={}",
        scoped_cache_ms,
        scoped_cache.candidate_rows.len(),
        scoped_cache.market_state_by_date.len()
    );

    let (inject_linear_ms, _, injected_row_count) = measure_median(args.iterations, || {
        let mut total_rows = 0usize;
        for cand in &candidates {
            total_rows += history_payload_for_code(&dataset.rows, &cand.code).len();
        }
        total_rows
    });
    let (inject_grouped_full_ms, _, grouped_full_count) = measure_median(args.iterations, || {
        history_payloads_by_code(&dataset.rows, &candidate_codes)
            .values()
            .map(Vec::len)
            .sum::<usize>()
    });
    let (inject_grouped_scoped_ms, _, grouped_scoped_count) =
        measure_median(args.iterations, || {
            history_payloads_by_code(&scoped_cache.candidate_rows, &candidate_codes)
                .values()
                .map(Vec::len)
                .sum::<usize>()
        });
    assert_eq!(injected_row_count, grouped_full_count);
    assert_eq!(injected_row_count, grouped_scoped_count);
    println!(
        "[stage:inject_prepared_history] linear_full_median={:.2} ms grouped_full_median={:.2} ms grouped_scoped_median={:.2} ms candidates={} injected_history_rows={}",
        inject_linear_ms,
        inject_grouped_full_ms,
        inject_grouped_scoped_ms,
        candidates.len(),
        injected_row_count
    );

    // 6. 市场状态聚合 + 候选因子构建分解
    let prepared_refs: Vec<&PreparedRow> = dataset.rows.iter().collect();
    let (market_state_ms, _, market_state_by_date) = measure_median(args.iterations, || {
        let mut acc = MarketStateByDateAccumulator::new();
        for row in &prepared_refs {
            acc.observe_row(row);
        }
        acc.finish()
    });
    let (build_factors_with_ms, _, factor_rows) = measure_median(args.iterations, || {
        build_candidate_factor_rows_with_market_state(
            &candidates,
            &prepared_refs,
            args.method,
            Some("neutral"),
            &market_state_by_date,
        )
    });
    let (build_factors_from_refs_ms, _, _) = measure_median(args.iterations, || {
        build_candidate_factor_rows_from_refs(
            &candidates,
            &prepared_refs,
            args.method,
            Some("neutral"),
        )
    });
    println!(
        "[stage:market_state_accumulator] median={:.2} ms dates={}",
        market_state_ms,
        market_state_by_date.len()
    );
    println!(
        "[stage:build_candidate_factor_rows] from_refs_median={:.2} ms with_precomputed_market_state_median={:.2} ms rows={} avg_factors_per_row={:.1}",
        build_factors_from_refs_ms,
        build_factors_with_ms,
        factor_rows.len(),
        factor_rows
            .iter()
            .map(|r| r.factors.len() as f64)
            .sum::<f64>()
            / factor_rows.len().max(1) as f64
    );

    // 7. StockHistoryView Borrowed vs Owned + 单次 as_input_rows 物化开销 + Family 分解
    let mut cand_groups: Vec<(&Candidate, Vec<&PreparedRow>)> =
        Vec::with_capacity(candidates.len());
    let cand_dates: BTreeMap<&str, NaiveDate> = candidates
        .iter()
        .map(|c| (c.code.as_str(), c.pick_date))
        .collect();
    let mut refs_by_code: BTreeMap<&str, Vec<&PreparedRow>> = BTreeMap::new();
    for row in &dataset.rows {
        if let Some(&pick_date) = cand_dates.get(row.ts_code.as_str())
            && row.trade_date <= pick_date
        {
            refs_by_code
                .entry(row.ts_code.as_str())
                .or_default()
                .push(row);
        }
    }
    for cand in &candidates {
        let group = refs_by_code.remove(cand.code.as_str()).unwrap_or_default();
        cand_groups.push((cand, group));
    }

    let pipeline = FactorPipeline::for_method(args.method);
    let market_state = market_state_by_date.get(&args.pick_date);

    let (borrowed_ms, _, borrowed_rows) = measure_median(args.iterations, || {
        cand_groups
            .iter()
            .map(|(cand, group)| {
                let view = StockHistoryView::from_prepared_for_pick_date(group, cand.pick_date);
                pipeline.compute_row(
                    &cand.code,
                    cand.close,
                    cand.turnover_n,
                    cand.signal.as_deref(),
                    Some("neutral"),
                    &view,
                    market_state,
                    "prepared_cache",
                )
            })
            .collect::<Vec<_>>()
    });

    // 单次 as_input_rows() 物化（不含二次 .to_vec() 克隆）
    let (single_materialize_ms, _, materialized_rows_total) =
        measure_median(args.iterations, || {
            let mut total = 0usize;
            for (cand, group) in &cand_groups {
                let view = StockHistoryView::from_prepared_for_pick_date(group, cand.pick_date);
                total += view.as_input_rows().len();
            }
            total
        });

    let owned_groups: Vec<(&Candidate, Vec<_>)> = cand_groups
        .iter()
        .map(|(cand, group)| {
            let view = StockHistoryView::from_prepared_for_pick_date(group, cand.pick_date);
            (*cand, view.as_input_rows().to_vec())
        })
        .collect();

    let (owned_ms, _, owned_rows) = measure_median(args.iterations, || {
        owned_groups
            .iter()
            .map(|(cand, owned)| {
                let view = StockHistoryView::from_input_rows(owned);
                pipeline.compute_row(
                    &cand.code,
                    cand.close,
                    cand.turnover_n,
                    cand.signal.as_deref(),
                    Some("neutral"),
                    &view,
                    market_state,
                    "prepared_cache",
                )
            })
            .collect::<Vec<_>>()
    });

    assert_eq!(
        borrowed_rows, owned_rows,
        "Borrowed and Owned StockHistoryView paths must match exactly"
    );

    // 逐 Family 分解耗时（在 Borrowed 路径下测量）
    let mut family_timings_ms: BTreeMap<&'static str, f64> = BTreeMap::new();
    let (family_total_ms, _, _) = measure_median(args.iterations, || {
        let mut local: BTreeMap<&'static str, f64> = BTreeMap::new();
        for (cand, group) in &cand_groups {
            let view = StockHistoryView::from_prepared_for_pick_date(group, cand.pick_date);
            let ctx = FactorContext {
                method: args.method,
                signal: cand.signal.as_deref(),
                environment_state: Some("neutral"),
            };
            let mut writer = FactorWriter::new();
            for family in pipeline.profile().history_families() {
                let s = Instant::now();
                family.compute(&view, &ctx, &mut writer);
                *local.entry(family.id()).or_default() += s.elapsed().as_secs_f64() * 1000.0;
            }
        }
        family_timings_ms = local;
    });

    println!(
        "[hotspot:stock_history_view] borrowed={:.2} ms owned_compute={:.2} ms single_as_input_rows={:.2} ms (materialize_share={:.1}%, rows={}) per_candidate_borrowed={:.3} ms",
        borrowed_ms,
        owned_ms,
        single_materialize_ms,
        if borrowed_ms > 0.0 {
            single_materialize_ms / borrowed_ms * 100.0
        } else {
            0.0
        },
        materialized_rows_total,
        borrowed_ms / candidates.len().max(1) as f64
    );
    let mut sorted_families: Vec<(&&str, &f64)> = family_timings_ms.iter().collect();
    sorted_families.sort_by(|a, b| b.1.total_cmp(a.1));
    println!(
        "[hotspot:family_breakdown] total={:.2} ms top_families={:?}",
        family_total_ms,
        sorted_families
            .iter()
            .take(10)
            .map(|(id, ms)| format!("{id}:{ms:.2}ms"))
            .collect::<Vec<_>>()
    );

    // 8. 模型加载 + 批量推理 + 产物写入
    if has_real_model {
        let model_dir = bench_root.join(format!("models/{}", args.method.as_str()));
        let (model_load_ms, _, model) = measure_median(args.iterations, || {
            ModelRegistry::load_dir(&model_dir).unwrap()
        });
        let (infer_ms, _, scored) =
            measure_median(args.iterations, || model.score_batch(&factor_rows).unwrap());
        println!(
            "[stage:model_inference] format={} load_median={:.2} ms score_batch_median={:.2} ms rows={}",
            model.model_format(),
            model_load_ms,
            infer_ms,
            scored.len()
        );
    } else {
        println!(
            "[stage:model_inference] skipped (no published model dir for {})",
            args.method
        );
    }

    // 9. 产物写入（FactorArtifactWriter + ArtifactStore）
    let artifact_key = artifact_key_for_run(args.pick_date, false);
    let (write_factor_artifact_ms, _, _) = measure_median(args.iterations, || {
        FactorArtifactWriter::new(bench_root, args.method, &artifact_key)
            .write(&factor_rows, None)
            .unwrap()
    });
    let store = ArtifactStore::new(bench_root);
    let run_paths = SelectionRunPaths::new(bench_root, args.method, &artifact_key);
    let provenance = ArtifactProvenance::current(None);
    let (write_enveloped_ms, _, _) = measure_median(args.iterations, || {
        store
            .write_enveloped(
                &run_paths.factors_path(),
                args.method,
                &artifact_key,
                provenance.clone(),
                json!({ "rows": &factor_rows }),
            )
            .unwrap();
    });
    println!(
        "[stage:artifact_write] factor_artifact_median={:.2} ms select_factors_enveloped_median={:.2} ms",
        write_factor_artifact_ms, write_enveloped_ms
    );

    Ok(())
}
