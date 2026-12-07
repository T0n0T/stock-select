use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

use chrono::NaiveDate;
use serde::Serialize;

use crate::cache::{load_prepared_cache_for_mode, prepared_cache_start_date};
use crate::context::RuntimeLayout;
use crate::engine::artifacts::{
    ArtifactStore, SELECTION_ARTIFACT_SCHEMA_VERSION, SelectionRunPaths, write_selection_json,
};
use crate::engine::types::DisplayRow;
use crate::model::{Method, PreparedRow};
use crate::review::table::limit_display_rows;

#[derive(Debug, Serialize)]
struct ChartPayload {
    charts: Vec<ChartItem>,
}

#[derive(Debug, Serialize)]
struct ChartItem {
    code: String,
    out_path: String,
    rows: Vec<ChartRow>,
}

#[derive(Debug, Serialize)]
struct ChartRow {
    date: NaiveDate,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume: f64,
    ma25: Option<f64>,
    zxdq: Option<f64>,
    zxdkx: Option<f64>,
    dif: f64,
    dea: f64,
    macd_hist: f64,
}

pub struct ChartRenderer {
    layout: RuntimeLayout,
    chart_workers: usize,
}

impl ChartRenderer {
    pub fn new(runtime_root: PathBuf, chart_workers: usize) -> Self {
        Self {
            layout: RuntimeLayout::new(runtime_root),
            chart_workers,
        }
    }

    pub fn output_dir(&self, method: Method, artifact_key: &str) -> PathBuf {
        self.layout.chart_output_dir(method, artifact_key)
    }

    pub fn deterministic_chart_path(method: Method, artifact_key: &str, code: &str) -> String {
        deterministic_chart_path(method, artifact_key, code)
    }

    pub fn render_for_run(
        &self,
        paths: &SelectionRunPaths,
        method: Method,
        artifact_key: &str,
        pick_date: NaiveDate,
        intraday: bool,
        limit: Option<usize>,
    ) -> anyhow::Result<usize> {
        let rows = limit_display_rows(read_display_rows(paths)?, limit)?;
        let history_by_code =
            load_chart_histories(self.layout.root(), method, pick_date, intraday)?;
        let chart_dir = self.output_dir(method, artifact_key);
        std::fs::create_dir_all(&chart_dir)?;
        let mut charts = Vec::new();
        for row in &rows {
            let history = history_by_code.get(row.code.as_str()).ok_or_else(|| {
                anyhow::anyhow!("No price history found for candidate: {}", row.code)
            })?;
            charts.push(ChartItem {
                code: row.code.clone(),
                out_path: chart_dir
                    .join(format!("{}_day.png", row.code))
                    .to_string_lossy()
                    .to_string(),
                rows: history.iter().map(chart_row_from_prepared).collect(),
            });
        }
        let payload_paths = self.write_chart_payloads(method, artifact_key, charts)?;
        run_chart_renderers(&payload_paths)?;
        Ok(rows.len())
    }

    fn write_chart_payloads(
        &self,
        method: Method,
        artifact_key: &str,
        charts: Vec<ChartItem>,
    ) -> anyhow::Result<Vec<PathBuf>> {
        self.cleanup_chart_payloads(method, artifact_key)?;
        let chunks = self.split_items(charts);
        let chunk_count = chunks.len();
        let mut payload_paths = Vec::with_capacity(chunk_count);
        for (idx, chunk) in chunks.into_iter().enumerate() {
            let payload_path = if chunk_count == 1 {
                self.layout.charts_dir().join(format!(
                    "{}.{}.payload.json",
                    artifact_key,
                    method.as_str()
                ))
            } else {
                self.layout.charts_dir().join(format!(
                    "{}.{}.payload.part-{:02}-of-{:02}.json",
                    artifact_key,
                    method.as_str(),
                    idx + 1,
                    chunk_count
                ))
            };
            write_selection_json(&payload_path, &ChartPayload { charts: chunk })?;
            payload_paths.push(payload_path);
        }
        Ok(payload_paths)
    }

    fn cleanup_chart_payloads(&self, method: Method, artifact_key: &str) -> anyhow::Result<()> {
        let charts_dir = self.layout.charts_dir();
        if !charts_dir.exists() {
            return Ok(());
        }
        let prefix = format!("{}.{}.payload", artifact_key, method.as_str());
        for entry in std::fs::read_dir(charts_dir)? {
            let path = entry?.path();
            let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
                continue;
            };
            if name.starts_with(&prefix) && name.ends_with(".json") {
                std::fs::remove_file(path)?;
            }
        }
        Ok(())
    }

    fn split_items(&self, charts: Vec<ChartItem>) -> Vec<Vec<ChartItem>> {
        if charts.is_empty() {
            return vec![Vec::new()];
        }
        let worker_count = self.chart_workers.max(1).min(charts.len());
        let mut chunks = (0..worker_count).map(|_| Vec::new()).collect::<Vec<_>>();
        for (idx, chart) in charts.into_iter().enumerate() {
            chunks[idx % worker_count].push(chart);
        }
        chunks
            .into_iter()
            .filter(|chunk| !chunk.is_empty())
            .collect()
    }
}

pub fn deterministic_chart_path(method: Method, artifact_key: &str, code: &str) -> String {
    format!(
        "charts/{}.{}//{}_day.png",
        artifact_key,
        method.as_str(),
        code
    )
    .replace("//", "/")
}

fn run_chart_renderers(payload_paths: &[PathBuf]) -> anyhow::Result<()> {
    if payload_paths.len() <= 1 {
        if let Some(path) = payload_paths.first() {
            let mut child = spawn_chart_renderer(path)?;
            wait_chart_renderer(path, &mut child)?;
        }
        remove_chart_payloads(payload_paths);
        return Ok(());
    }

    let mut children = Vec::with_capacity(payload_paths.len());
    for payload_path in payload_paths {
        children.push((payload_path.clone(), spawn_chart_renderer(payload_path)?));
    }
    let mut failures = Vec::new();
    for (payload_path, mut child) in children {
        if let Err(err) = wait_chart_renderer(&payload_path, &mut child) {
            failures.push(err.to_string());
        }
    }
    if !failures.is_empty() {
        anyhow::bail!("local chart renderer failed: {}", failures.join("; "));
    }
    remove_chart_payloads(payload_paths);
    Ok(())
}

fn remove_chart_payloads(payload_paths: &[PathBuf]) {
    for path in payload_paths {
        if path.exists() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn spawn_chart_renderer(payload_path: &Path) -> anyhow::Result<Child> {
    let payload = payload_path
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("invalid chart payload path"))?;
    if let Some(renderer) = std::env::var_os("STOCK_SELECT_CHART_RENDERER") {
        return Command::new(renderer)
            .args(["--input", payload])
            .spawn()
            .map_err(Into::into);
    }
    let script_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scripts/render_charts.py");
    let script = script_path
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("invalid chart script path"))?;
    Command::new("uv")
        .args(["run", script, "--input", payload])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .spawn()
        .map_err(Into::into)
}

fn wait_chart_renderer(payload_path: &Path, child: &mut Child) -> anyhow::Result<()> {
    let status = child.wait()?;
    if !status.success() {
        anyhow::bail!("{} status={status}", payload_path.display());
    }
    Ok(())
}

fn chart_row_from_prepared(row: &PreparedRow) -> ChartRow {
    ChartRow {
        date: row.trade_date,
        open: row.open,
        high: row.high,
        low: row.low,
        close: row.close,
        volume: row.volume,
        ma25: row.ma25,
        zxdq: row.zxdq,
        zxdkx: row.zxdkx,
        dif: row.dif,
        dea: row.dea,
        macd_hist: row.macd_hist,
    }
}

fn load_chart_histories(
    runtime_root: &std::path::Path,
    method: Method,
    pick_date: NaiveDate,
    intraday: bool,
) -> anyhow::Result<BTreeMap<String, Vec<PreparedRow>>> {
    let start_date = prepared_cache_start_date(pick_date);
    let prepared = load_prepared_cache_for_mode(
        runtime_root,
        method,
        pick_date,
        start_date,
        pick_date,
        intraday,
    )?
    .ok_or_else(|| {
        anyhow::anyhow!(
            "prepared cache not found for chart; run screen first for {} {}",
            pick_date,
            method.as_str()
        )
    })?;
    let mut histories = BTreeMap::<String, Vec<PreparedRow>>::new();
    for row in prepared {
        histories.entry(row.ts_code.clone()).or_default().push(row);
    }
    for rows in histories.values_mut() {
        rows.sort_by_key(|row| row.trade_date);
    }
    Ok(histories)
}

pub fn read_display_rows(paths: &SelectionRunPaths) -> anyhow::Result<Vec<DisplayRow>> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::artifacts::read_selection_json;
    use serde_json::json;

    fn chart(code: &str) -> ChartItem {
        ChartItem {
            code: code.to_string(),
            out_path: format!("{code}_day.png"),
            rows: Vec::new(),
        }
    }

    #[test]
    fn splits_chart_items_round_robin() {
        let renderer = ChartRenderer::new(PathBuf::new(), 2);
        let charts = ["first", "second", "third", "fourth", "fifth"].map(chart);
        let chunks = renderer.split_items(Vec::from(charts));
        let codes: Vec<Vec<_>> = chunks
            .iter()
            .map(|chunk| chunk.iter().map(|chart| chart.code.as_str()).collect())
            .collect();
        assert_eq!(
            codes,
            [
                ["first", "third", "fifth"].as_slice(),
                &["second", "fourth"]
            ]
        );
    }

    #[test]
    fn splits_chart_items_with_empty_input_and_worker_limits() {
        let renderer = ChartRenderer::new(PathBuf::new(), 8);
        let empty = renderer.split_items(Vec::new());
        assert_eq!(empty.len(), 1);
        assert!(empty[0].is_empty());

        let chunks = renderer.split_items(vec![chart("first"), chart("second")]);
        assert_eq!(chunks.iter().map(Vec::len).collect::<Vec<_>>(), [1, 1]);

        let renderer = ChartRenderer::new(PathBuf::new(), 0);
        let chunks = renderer.split_items(vec![chart("first"), chart("second")]);
        assert_eq!(chunks.iter().map(Vec::len).collect::<Vec<_>>(), [2]);
    }

    #[test]
    fn deterministic_chart_path_matches_output_dir_for_both_modes() {
        let runtime_root = PathBuf::from("test-runtime");
        let renderer = ChartRenderer::new(runtime_root.clone(), 1);
        for (method, artifact_key, expected) in [
            (
                Method::B2,
                "2026-12-04",
                "charts/2026-12-04.b2/000001.SZ_day.png",
            ),
            (
                Method::Scm,
                "2026-12-04.intraday",
                "charts/2026-12-04.intraday.scm/000001.SZ_day.png",
            ),
        ] {
            let relative_path =
                ChartRenderer::deterministic_chart_path(method, artifact_key, "000001.SZ");
            assert_eq!(relative_path, expected);
            assert_eq!(
                renderer
                    .output_dir(method, artifact_key)
                    .join("000001.SZ_day.png"),
                runtime_root.join(relative_path)
            );
        }
    }

    #[test]
    fn chart_row_from_prepared_serializes_chart_columns_only() {
        let prepared = PreparedRow {
            ts_code: "000001.SZ".into(),
            trade_date: NaiveDate::from_ymd_opt(2026, 12, 4).unwrap(),
            open: 10.0,
            high: 12.0,
            low: 9.0,
            close: 11.0,
            volume: 1500.0,
            turnover_n: 90.0,
            turnover_rate: None,
            k: 0.0,
            d: 0.0,
            j: 0.0,
            zxdq: Some(8.0),
            zxdkx: None,
            dif: 0.4,
            dea: 0.3,
            macd_hist: 0.2,
            ma25: Some(10.5),
            ma60: None,
            ma144: None,
            chg_d: None,
            weekly_ma_bull: false,
            max_vol_not_bearish: false,
            v_shrink: false,
            safe_mode: false,
            lt_filter: false,
            db_factors: BTreeMap::new(),
        };
        assert_eq!(
            serde_json::to_value(chart_row_from_prepared(&prepared)).unwrap(),
            json!({
                "date": "2026-12-04", "open": 10.0, "high": 12.0, "low": 9.0,
                "close": 11.0, "volume": 1500.0, "ma25": 10.5, "zxdq": 8.0,
                "zxdkx": null, "dif": 0.4, "dea": 0.3, "macd_hist": 0.2,
            })
        );
    }

    #[test]
    fn writes_payloads_and_cleans_up_only_matching_json_files() -> anyhow::Result<()> {
        let runtime = tempfile::tempdir()?;
        let renderer = ChartRenderer::new(runtime.path().to_path_buf(), 2);
        let method = Method::B2;
        let artifact_key = "2026-12-04.intraday";
        renderer.cleanup_chart_payloads(method, artifact_key)?;

        let chart_dir = runtime.path().join("charts");
        let single = chart_dir.join("2026-12-04.intraday.b2.payload.json");
        std::fs::create_dir(&chart_dir)?;
        std::fs::write(&single, "stale")?;
        let unrelated = [
            chart_dir.join("2026-12-04.b2.payload.json"),
            chart_dir.join("2026-12-04.intraday.scm.payload.json"),
            chart_dir.join("2026-12-04.intraday.b2.payload.log"),
        ];
        for path in &unrelated {
            std::fs::write(path, "keep")?;
        }

        let paths = renderer.write_chart_payloads(
            method,
            artifact_key,
            vec![chart("first"), chart("second")],
        )?;
        assert!(!single.exists());
        assert_eq!(
            paths,
            [
                chart_dir.join("2026-12-04.intraday.b2.payload.part-01-of-02.json"),
                chart_dir.join("2026-12-04.intraday.b2.payload.part-02-of-02.json"),
            ]
        );
        for (path, code) in paths.iter().zip(["first", "second"]) {
            assert_eq!(
                read_selection_json(path)?,
                json!({"charts": [{"code": code, "out_path": format!("{code}_day.png"), "rows": []}]})
            );
        }

        let empty = renderer.write_chart_payloads(method, artifact_key, Vec::new())?;
        assert!(paths.iter().all(|path| !path.exists()));
        assert_eq!(empty, [single.clone()]);
        assert_eq!(read_selection_json(&single)?, json!({"charts": []}));
        renderer.cleanup_chart_payloads(method, artifact_key)?;
        assert!(!single.exists());
        assert!(unrelated.iter().all(|path| path.exists()));
        Ok(())
    }
}
