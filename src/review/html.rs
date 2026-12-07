use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use chrono::Local;

use crate::engine::artifacts::{
    ArtifactStore, SELECTION_ARTIFACT_SCHEMA_VERSION, SelectionRunPaths,
};
use crate::engine::types::{DisplayRow, LlmAnnotation};
use crate::model::Method;
use crate::review::table::review_signal_symbol;

const MAX_RAW_REVIEW_REPORT_BYTES: usize = 16 * 1024;

pub struct ReviewHtmlRenderer {
    runtime_root: PathBuf,
}

impl ReviewHtmlRenderer {
    pub fn new(runtime_root: PathBuf) -> Self {
        Self { runtime_root }
    }

    pub fn write_llm_review_html_report(
        &self,
        paths: &SelectionRunPaths,
        method: Method,
        artifact_key: &str,
        rows: &[DisplayRow],
        annotations: &[LlmAnnotation],
    ) -> anyhow::Result<()> {
        let task_rows = read_review_task_rows(paths).unwrap_or_default();
        let html = self.render_llm_review_html_report(
            paths,
            method,
            artifact_key,
            rows,
            annotations,
            &task_rows,
        );
        std::fs::write(paths.run_dir.join("llm_report.html"), html)?;
        Ok(())
    }

    fn render_llm_review_html_report(
        &self,
        paths: &SelectionRunPaths,
        method: Method,
        artifact_key: &str,
        rows: &[DisplayRow],
        annotations: &[LlmAnnotation],
        task_rows: &BTreeMap<String, serde_json::Value>,
    ) -> String {
        let by_code = annotations
            .iter()
            .map(|annotation| (annotation.code.as_str(), annotation))
            .collect::<BTreeMap<_, _>>();
        let generated_at = Local::now().format("%Y-%m-%d %H:%M:%S");
        let mut html = String::new();
        html.push_str("<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\">");
        html.push_str("<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">");
        html.push_str("<title>LLM 游资复盘报告</title>");
        html.push_str("<style>body{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;margin:0;background:#f6f7f9;color:#172033}.wrap{max-width:1180px;margin:0 auto;padding:24px}h1{margin:0 0 8px;font-size:28px}.meta{color:#667085;margin-bottom:20px}.grid{display:grid;gap:16px}.card{background:#fff;border:1px solid #d9dee8;border-radius:8px;padding:16px}.head{display:flex;gap:12px;align-items:center;justify-content:space-between;border-bottom:1px solid #edf0f5;padding-bottom:10px;margin-bottom:12px}.title{font-size:18px;font-weight:700}.signal{font-size:28px;font-weight:800}.signal.up{color:#b42318}.signal.flat{color:#8a5a00}.signal.down{color:#175cd3}.kv{display:grid;grid-template-columns:repeat(auto-fit,minmax(150px,1fr));gap:8px;margin:12px 0}.kv div{background:#f8fafc;border:1px solid #eef2f6;border-radius:6px;padding:8px}.label{display:block;color:#667085;font-size:12px;margin-bottom:4px}.comment{font-size:15px;line-height:1.65}.flags span{display:inline-block;margin:0 6px 6px 0;padding:3px 8px;border-radius:999px;background:#eef4ff;color:#3538cd;font-size:12px}.chart{margin-top:12px}.chart img{max-width:100%;border:1px solid #d9dee8;border-radius:6px;background:#fff}.raw{white-space:pre-wrap;overflow:auto;max-height:260px;background:#111827;color:#e5e7eb;border-radius:6px;padding:12px;font-size:12px}.empty{color:#98a2b3}</style>");
        html.push_str("</head><body><main class=\"wrap\">");
        html.push_str(&format!(
            "<h1>LLM 游资复盘报告</h1><div class=\"meta\">method={} · artifact={} · generated={}</div><section class=\"grid\">",
            html_escape(method.as_str()),
            html_escape(artifact_key),
            html_escape(&generated_at.to_string())
        ));

        for row in rows {
            let annotation = by_code.get(row.code.as_str()).copied();
            let task = task_rows.get(&row.code);
            let action = row.llm_action.as_deref().unwrap_or("-");
            let signal = review_signal_symbol(row.llm_action.as_deref());
            let signal_class = match signal {
                "↑" => "up",
                "↓" => "down",
                "→" => "flat",
                _ => "",
            };
            let name = row.name.as_deref().unwrap_or("-");
            let industry = row.industry.as_deref().unwrap_or("-");
            let rank = row
                .model_rank
                .map(|value| value.to_string())
                .unwrap_or_else(|| "-".to_string());
            let score = row
                .model_score
                .map(|value| format!("{value:.6}"))
                .unwrap_or_else(|| "-".to_string());
            let confidence = annotation
                .and_then(|item| item.llm_confidence)
                .map(|value| format!("{value:.2}"))
                .unwrap_or_else(|| "-".to_string());
            let comment = row
                .llm_comment
                .as_deref()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or("暂无子代理评价。");
            let flags = if row.llm_risk_flags.is_empty() {
                "<span class=\"empty\">-</span>".to_string()
            } else {
                row.llm_risk_flags
                    .iter()
                    .map(|flag| format!("<span>{}</span>", html_escape(flag)))
                    .collect::<Vec<_>>()
                    .join("")
            };
            let chart_path = task
                .and_then(|item| item.get("chart_path"))
                .and_then(|item| item.as_str());
            let chart_html = chart_path
                .map(|path| {
                    let report_path = report_relative_runtime_path(path);
                    format!(
                        "<div class=\"chart\"><img src=\"{}\" alt=\"{} 日线图\"></div>",
                        html_escape(&report_path),
                        html_escape(&row.code)
                    )
                })
                .unwrap_or_else(|| {
                    "<div class=\"chart empty\">未找到 chart_path</div>".to_string()
                });
            let raw_text = annotation
                .and_then(|item| item.raw_response_path.as_deref())
                .and_then(|path| read_raw_review_response(&self.runtime_root, paths, path));
            let raw_html = raw_text
                .map(|text| format!("<pre class=\"raw\">{}</pre>", html_escape(&text)))
                .unwrap_or_else(|| {
                    "<div class=\"raw empty\">未提供原始子代理输出</div>".to_string()
                });

            html.push_str(&format!(
                "<article class=\"card\"><div class=\"head\"><div class=\"title\">#{} {} {}</div><div class=\"signal {}\">{}</div></div>",
                html_escape(&rank),
                html_escape(&row.code),
                html_escape(name),
                signal_class,
                html_escape(signal)
            ));
            html.push_str(&format!(
                "<div class=\"kv\"><div><span class=\"label\">行业</span>{}</div><div><span class=\"label\">模型分</span>{}</div><div><span class=\"label\">动作</span>{}</div><div><span class=\"label\">置信度</span>{}</div></div>",
                html_escape(industry),
                html_escape(&score),
                html_escape(action),
                html_escape(&confidence)
            ));
            html.push_str(&format!(
                "<div class=\"flags\">{}</div><p class=\"comment\">{}</p>{}<h3>子代理原始输出</h3>{}</article>",
                flags,
                html_escape(comment),
                chart_html,
                raw_html
            ));
        }

        html.push_str("</section></main></body></html>\n");
        html
    }
}

fn read_review_task_rows(
    paths: &SelectionRunPaths,
) -> anyhow::Result<BTreeMap<String, serde_json::Value>> {
    let payload: serde_json::Value = ArtifactStore::read_validated_path(
        &paths.llm_tasks_path(),
        SELECTION_ARTIFACT_SCHEMA_VERSION,
    )?;
    let rows = payload
        .get("rows")
        .and_then(|value| value.as_array())
        .cloned()
        .unwrap_or_default();
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let code = row.get("code")?.as_str()?.to_string();
            Some((code, row))
        })
        .collect())
}

fn report_relative_runtime_path(path: &str) -> String {
    if path.starts_with('/') || path.starts_with("../") || path.starts_with("./") {
        path.to_string()
    } else {
        format!("../../{path}")
    }
}

fn read_raw_review_response(
    runtime_root: &Path,
    paths: &SelectionRunPaths,
    raw_response_path: &str,
) -> Option<String> {
    let path = Path::new(raw_response_path);
    if path.is_absolute() || raw_response_path.contains("..") {
        return Some(
            "raw_response_path 必须是 runtime 相对路径，且必须位于 llm_raw 目录。".to_string(),
        );
    }

    let normalized = raw_response_path.trim_start_matches("./");
    let run_dir_prefix = paths
        .run_dir
        .strip_prefix(runtime_root)
        .ok()
        .and_then(|path| path.to_str())
        .map(|path| path.replace('\\', "/"));
    let allowed = normalized.starts_with("llm_raw/")
        || run_dir_prefix
            .as_deref()
            .is_some_and(|prefix| normalized.starts_with(&format!("{prefix}/llm_raw/")));
    if !allowed {
        return Some(
            "raw_response_path 必须是 runtime 相对路径，且必须位于 llm_raw 目录。".to_string(),
        );
    }

    let candidates = [runtime_root.join(path), paths.run_dir.join(path)];
    candidates.into_iter().find_map(read_bounded_raw_response)
}

fn read_bounded_raw_response(path: PathBuf) -> Option<String> {
    let metadata = std::fs::metadata(&path).ok()?;
    if metadata.len() > MAX_RAW_REVIEW_REPORT_BYTES as u64 {
        return Some(format!(
            "原始子代理输出超过 {} KiB，HTML 报告不内嵌全文；请直接查看 raw_response_path 文件。",
            MAX_RAW_REVIEW_REPORT_BYTES / 1024
        ));
    }
    let mut file = File::open(path).ok()?;
    let mut content = String::new();
    file.read_to_string(&mut content).ok()?;
    Some(content)
}

fn html_escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::artifacts::write_selection_json;
    use serde_json::json;

    #[test]
    fn escapes_html_special_characters_and_preserves_unicode() {
        assert_eq!(
            html_escape("游资 <>&\"'\n"),
            "游资 &lt;&gt;&amp;&quot;&#39;\n"
        );
    }

    #[test]
    fn resolves_chart_paths_relative_to_the_report() {
        assert_eq!(
            report_relative_runtime_path("charts/b2/chart.png"),
            "../../charts/b2/chart.png"
        );
        for path in ["/tmp/chart.png", "../chart.png", "./chart.png"] {
            assert_eq!(report_relative_runtime_path(path), path);
        }
    }

    #[test]
    fn renders_escaped_review_content_and_raw_response() -> anyhow::Result<()> {
        let runtime = tempfile::tempdir()?;
        let method = Method::B2;
        let artifact_key = "2026-12-04";
        let paths = SelectionRunPaths::new(runtime.path(), method, artifact_key);
        let renderer = ReviewHtmlRenderer::new(runtime.path().to_path_buf());
        let code = "000001.SZ";
        let row = DisplayRow {
            code: code.into(),
            name: Some("平安 <银行> & Co".into()),
            industry: Some("银行".into()),
            model_rank: Some(1),
            model_score: Some(0.75),
            raw_model_score: None,
            entry_assessment: None,
            llm_action: Some("KEEP".into()),
            llm_risk_flags: vec!["量价 & 波动".into()],
            llm_comment: Some("<script>'评价'</script>".into()),
            today_bar: None,
        };
        let annotation = LlmAnnotation {
            code: code.into(),
            llm_action: "KEEP".into(),
            llm_confidence: Some(0.8),
            llm_risk_flags: Vec::new(),
            llm_comment: None,
            raw_response_path: Some(format!("select/{artifact_key}.b2/llm_raw/{code}.json")),
        };
        let raw_dir = paths.run_dir.join("llm_raw");
        std::fs::create_dir_all(&raw_dir)?;
        std::fs::write(
            raw_dir.join(format!("{code}.json")),
            "{\"comment\":\"<raw>&\"}\n",
        )?;
        write_selection_json(
            &paths.llm_tasks_path(),
            &json!({"rows": [{
                "code": code,
                "chart_path": format!("charts/{artifact_key}.b2/{code}_day.png"),
            }]}),
        )?;

        renderer.write_llm_review_html_report(
            &paths,
            method,
            artifact_key,
            &[row],
            &[annotation],
        )?;
        let html = std::fs::read_to_string(paths.run_dir.join("llm_report.html"))?;
        assert!(html.contains("#1 000001.SZ 平安 &lt;银行&gt; &amp; Co"));
        assert!(html.contains("<div class=\"signal up\">↑</div>"));
        assert!(html.contains("<span class=\"label\">置信度</span>0.80"));
        assert!(html.contains("<span>量价 &amp; 波动</span>"));
        assert!(
            html.contains("<p class=\"comment\">&lt;script&gt;&#39;评价&#39;&lt;/script&gt;</p>")
        );
        assert!(html.contains("<img src=\"../../charts/2026-12-04.b2/000001.SZ_day.png\""));
        assert!(html.contains(
            "<pre class=\"raw\">{&quot;comment&quot;:&quot;&lt;raw&gt;&amp;&quot;}\n</pre>"
        ));
        assert!(!html.contains("<script>"));
        Ok(())
    }

    #[test]
    fn reads_raw_response_at_the_size_limit_and_reports_oversize() -> anyhow::Result<()> {
        let runtime = tempfile::tempdir()?;
        let path = runtime.path().join("raw.json");
        let content = "a".repeat(MAX_RAW_REVIEW_REPORT_BYTES);
        std::fs::write(&path, &content)?;
        assert_eq!(
            read_bounded_raw_response(path.clone()).as_deref(),
            Some(content.as_str())
        );
        std::fs::write(&path, format!("{content}a"))?;
        assert_eq!(
            read_bounded_raw_response(path).as_deref(),
            Some(
                "原始子代理输出超过 16 KiB，HTML 报告不内嵌全文；请直接查看 raw_response_path 文件。"
            )
        );
        Ok(())
    }
}
