use std::collections::BTreeMap;

use clap::ValueEnum;
use serde_json::Value;
use unicode_width::UnicodeWidthStr;

use crate::engine::entry::EntryAction;
use crate::engine::types::DisplayRow;
use crate::model::InstrumentInfo;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum DisplayOutputFormat {
    Auto,
    Table,
    Tsv,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SelectionContextSummary {
    pub pick_date: Option<String>,
    pub method: Option<String>,
    pub intraday: bool,
    pub total_rows: Option<usize>,
    pub env_score: Option<f64>,
    pub env_state_5: Option<String>,
    pub sentiment_phase: Option<String>,
    pub limit_up_count: Option<u64>,
    pub limit_down_count: Option<u64>,
    pub up_ratio: Option<f64>,
    pub breadth_note: Option<String>,
    pub entry_summary: Option<String>,
}

impl SelectionContextSummary {
    pub fn from_run_json(run_json: &Value, rows: &[DisplayRow]) -> Option<Self> {
        let env_obj = run_json.get("market_env_score").and_then(Value::as_object);
        let cycle_obj = run_json.get("sentiment_cycle").and_then(Value::as_object);
        let has_policy = run_json
            .get("score_entry_policy")
            .is_some_and(|v| !v.is_null());
        if env_obj.is_none() && cycle_obj.is_none() && !has_policy {
            return None;
        }

        let pick_date = run_json
            .get("pick_date")
            .and_then(Value::as_str)
            .map(str::to_string);
        let method = run_json
            .get("method")
            .and_then(Value::as_str)
            .map(str::to_string);
        let intraday = run_json
            .get("intraday")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let total_rows = run_json
            .get("rows")
            .and_then(Value::as_u64)
            .map(|n| n as usize);

        let env_score = env_obj
            .and_then(|obj| obj.get("total_score"))
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite());
        let env_state_5 = env_obj
            .and_then(|obj| obj.get("state_5"))
            .and_then(Value::as_str)
            .map(str::to_string);

        let sentiment_phase = cycle_obj
            .and_then(|obj| obj.get("phase"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let limit_up_count = cycle_obj
            .and_then(|obj| obj.get("limit_up_count"))
            .and_then(Value::as_u64);
        let limit_down_count = cycle_obj
            .and_then(|obj| obj.get("limit_down_count"))
            .and_then(Value::as_u64);
        let up_ratio = cycle_obj
            .and_then(|obj| obj.get("up_ratio"))
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite());
        let breadth_note = cycle_obj
            .and_then(|obj| obj.get("breadth_note"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let entry_summary = summarize_entry_assessments(rows).or_else(|| {
            (intraday && env_score.is_some()).then(|| "空仓观望 (门槛仅经盘后校准)".to_string())
        });

        Some(Self {
            pick_date,
            method,
            intraday,
            total_rows,
            env_score,
            env_state_5,
            sentiment_phase,
            limit_up_count,
            limit_down_count,
            up_ratio,
            breadth_note,
            entry_summary,
        })
    }

    pub fn format_lines(&self) -> Vec<String> {
        let mut segments: Vec<String> = Vec::new();
        let mut head = String::new();
        if let Some(date) = &self.pick_date {
            head.push_str(date);
        }
        if let Some(method) = &self.method {
            if !head.is_empty() {
                head.push(' ');
            }
            head.push_str(&method.to_ascii_uppercase());
            if self.intraday {
                head.push_str("(盘中)");
            }
        }
        if !head.is_empty() {
            segments.push(head);
        }

        if let Some(score) = self.env_score {
            let state_text = self
                .env_state_5
                .as_deref()
                .map(format_env_state_5)
                .map(|label| format!(" ({label})"))
                .unwrap_or_default();
            segments.push(format!("环境分 {score:.2}{state_text}"));
        }

        if let Some(phase) = self.sentiment_phase.as_deref() {
            let mut parts = vec![format!("情绪: {}", format_sentiment_phase(phase))];
            if let (Some(up), Some(down)) = (self.limit_up_count, self.limit_down_count) {
                parts.push(format!("涨停{up}/跌停{down}"));
            }
            if let Some(ratio) = self.up_ratio {
                parts.push(format!("上涨{:.1}%", ratio * 100.0));
            }
            segments.push(parts.join(" "));
        }

        if let Some(total) = self.total_rows {
            segments.push(format!("候选{total}"));
        }

        if let Some(gate) = &self.entry_summary {
            segments.push(format!("门控: {gate}"));
        }

        let mut lines = Vec::new();
        if !segments.is_empty() {
            lines.push(format!("市场状态: {}", segments.join(" | ")));
        }
        if let Some(note) = &self.breadth_note {
            lines.push(format!("情绪说明: {note}"));
        }
        lines
    }
}

fn summarize_entry_assessments(rows: &[DisplayRow]) -> Option<String> {
    let assessed: Vec<_> = rows
        .iter()
        .filter_map(|row| row.entry_assessment.as_ref())
        .collect();
    if assessed.is_empty() {
        return None;
    }
    let open_count = assessed
        .iter()
        .filter(|entry| entry.action == EntryAction::Open)
        .count();
    if open_count > 0 {
        Some(format!("可开仓 {open_count} 只"))
    } else {
        let reason = assessed[0].reason.trim();
        if reason.is_empty() {
            Some("空仓观望".to_string())
        } else {
            Some(format!("空仓观望 ({reason})"))
        }
    }
}

fn format_env_state_5(state: &str) -> String {
    let zh = match state {
        "strong" => "偏强",
        "neutral_strong" => "偏暖",
        "neutral" => "中性",
        "neutral_weak" => "偏谨慎",
        "weak" => "偏弱",
        _ => return state.to_string(),
    };
    format!("{zh}/{state}")
}

fn format_sentiment_phase(phase: &str) -> String {
    let zh = match phase {
        "launch" => "启动",
        "diffuse" => "扩散",
        "climax" => "高潮",
        "ebb" => "退潮",
        _ => return phase.to_string(),
    };
    format!("{zh}({phase})")
}

pub struct SelectionTableFormatter {
    format: DisplayOutputFormat,
}

impl SelectionTableFormatter {
    pub fn new(format: DisplayOutputFormat) -> Self {
        Self { format }
    }

    pub fn limit_rows(
        &self,
        rows: Vec<DisplayRow>,
        limit: Option<usize>,
    ) -> anyhow::Result<Vec<DisplayRow>> {
        limit_display_rows(rows, limit)
    }

    pub fn format(&self, rows: &[DisplayRow], is_terminal: bool) -> Vec<String> {
        self.format_with_context(rows, None, is_terminal)
    }

    pub fn format_with_context(
        &self,
        rows: &[DisplayRow],
        context: Option<&SelectionContextSummary>,
        is_terminal: bool,
    ) -> Vec<String> {
        let use_table = match self.format {
            DisplayOutputFormat::Table => true,
            DisplayOutputFormat::Auto => is_terminal,
            DisplayOutputFormat::Tsv => false,
        };
        if !use_table {
            return format_display_lines(rows);
        }
        let mut lines = context
            .map(SelectionContextSummary::format_lines)
            .unwrap_or_default();
        lines.extend(format_display_table(rows));
        lines
    }
}

pub fn limit_display_rows(
    mut rows: Vec<DisplayRow>,
    limit: Option<usize>,
) -> anyhow::Result<Vec<DisplayRow>> {
    if let Some(limit) = limit {
        if limit == 0 {
            anyhow::bail!("show limit must be greater than 0");
        }
        rows.truncate(limit);
    }
    Ok(rows)
}

pub fn format_display_lines(rows: &[DisplayRow]) -> Vec<String> {
    rows.iter()
        .map(|row| display_columns(row).join("\t"))
        .collect()
}

pub fn format_display_table(rows: &[DisplayRow]) -> Vec<String> {
    if rows.is_empty() {
        return vec!["暂无入选股票".into()];
    }
    let score_heading = if rows.iter().any(|row| row.entry_assessment.is_some()) {
        "开仓 / 原分"
    } else if rows
        .iter()
        .any(|row| row.raw_model_score.is_some_and(f64::is_finite))
    {
        "原分 / 归一"
    } else {
        "评分"
    };
    let headings = ["排名", "代码", "名称", "行业", score_heading].map(str::to_string);
    let cells: Vec<_> = rows
        .iter()
        .map(|row| display_columns(row).map(|value| value.replace(['\t', '\r', '\n'], " ")))
        .collect();
    let widths: [usize; 5] = std::array::from_fn(|column| {
        cells
            .iter()
            .map(|row| row[column].width())
            .chain(std::iter::once(headings[column].width()))
            .max()
            .unwrap_or_default()
    });
    let render = |row: &[String; 5]| {
        row.iter()
            .enumerate()
            .map(|(column, value)| {
                let padding = widths[column] - value.width();
                match column {
                    0 => format!("{}{value}", " ".repeat(padding)),
                    _ => format!("{value}{}", " ".repeat(padding)),
                }
            })
            .collect::<Vec<_>>()
            .join("  ")
    };
    let mut lines = vec![
        render(&headings),
        widths.map(|width| "─".repeat(width)).join("  "),
    ];
    lines.extend(cells.iter().map(render));
    lines
}

fn display_columns(row: &DisplayRow) -> [String; 5] {
    let rank = row
        .model_rank
        .map(|value| value.to_string())
        .unwrap_or_else(|| "-".to_string());
    let score = if let Some(entry) = &row.entry_assessment {
        let raw = row
            .raw_model_score
            .filter(|value| value.is_finite())
            .map(|value| format!("{value:+.6}"))
            .unwrap_or_else(|| "缺失".into());
        format!("{} | {raw}", entry.action.label())
    } else if let Some(raw) = row.raw_model_score.filter(|value| value.is_finite()) {
        match row.model_score.filter(|value| value.is_finite()) {
            Some(norm) => format!("{raw:+.4} ({norm:.3})"),
            None => format!("{raw:+.4}"),
        }
    } else {
        row.model_score
            .map(|value| format!("{value:.6}"))
            .unwrap_or_else(|| "-".into())
    };
    [
        rank,
        row.code.clone(),
        row.name.as_deref().unwrap_or("-").into(),
        row.industry.as_deref().unwrap_or("-").into(),
        score,
    ]
}

pub fn fill_missing_display_instrument_info(
    rows: &mut [DisplayRow],
    instruments: &BTreeMap<String, InstrumentInfo>,
) {
    for row in rows {
        let Some(instrument) = instruments.get(&row.code) else {
            continue;
        };
        if row
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .is_none()
        {
            row.name = instrument.name.clone();
        }
        if row
            .industry
            .as_deref()
            .map(str::trim)
            .filter(|industry| !industry.is_empty())
            .is_none()
        {
            row.industry = instrument.industry.clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display_row() -> DisplayRow {
        DisplayRow {
            code: "000001.SZ".into(),
            name: Some("平安银行".into()),
            industry: Some("银行".into()),
            model_rank: Some(1),
            model_score: Some(0.75),
            raw_model_score: None,
            entry_assessment: None,
            today_bar: None,
        }
    }

    fn row(code: &str, name: Option<&str>, rank: usize) -> DisplayRow {
        DisplayRow {
            code: code.to_string(),
            name: name.map(str::to_string),
            industry: None,
            model_rank: Some(rank),
            model_score: Some(0.5),
            raw_model_score: None,
            entry_assessment: None,
            today_bar: None,
        }
    }

    #[test]
    fn selects_table_or_tsv_using_the_format_and_terminal_state() {
        let rows = [display_row()];
        let table = format_display_table(&rows);
        let tsv = ["1\t000001.SZ\t平安银行\t银行\t0.750000"];
        let formatter = SelectionTableFormatter::new(DisplayOutputFormat::Table);
        assert_eq!(formatter.format(&rows, true), table);
        assert_eq!(formatter.format(&rows, false), table);
        let formatter = SelectionTableFormatter::new(DisplayOutputFormat::Tsv);
        assert_eq!(formatter.format(&rows, true), tsv);
        assert_eq!(formatter.format(&rows, false), tsv);
        let formatter = SelectionTableFormatter::new(DisplayOutputFormat::Auto);
        assert_eq!(formatter.format(&rows, true), table);
        assert_eq!(formatter.format(&rows, false), tsv);
    }

    #[test]
    fn limits_rows_and_rejects_zero_limit() -> anyhow::Result<()> {
        let formatter = SelectionTableFormatter::new(DisplayOutputFormat::Auto);
        let rows = vec![display_row(), display_row()];
        assert_eq!(formatter.limit_rows(rows.clone(), None)?.len(), 2);
        assert_eq!(formatter.limit_rows(rows.clone(), Some(1))?, rows[..1]);
        assert_eq!(
            formatter.limit_rows(rows, Some(0)).unwrap_err().to_string(),
            "show limit must be greater than 0"
        );
        Ok(())
    }

    #[test]
    fn fills_missing_display_instrument_info_without_overwriting_existing_values() {
        let mut instruments = BTreeMap::new();
        instruments.insert(
            "000001.SZ".to_string(),
            InstrumentInfo {
                name: Some("平安银行".to_string()),
                industry: Some("银行".to_string()),
            },
        );
        instruments.insert(
            "000002.SZ".to_string(),
            InstrumentInfo {
                name: Some("万科A".to_string()),
                industry: Some("房地产".to_string()),
            },
        );

        let mut rows = vec![
            row("000001.SZ", None, 1),
            row("000002.SZ", Some("已有名称"), 2),
        ];
        rows[1].industry = Some("已有行业".to_string());

        fill_missing_display_instrument_info(&mut rows, &instruments);

        assert_eq!(rows[0].name.as_deref(), Some("平安银行"));
        assert_eq!(rows[0].industry.as_deref(), Some("银行"));
        assert_eq!(rows[1].name.as_deref(), Some("已有名称"));
        assert_eq!(rows[1].industry.as_deref(), Some("已有行业"));
    }

    #[test]
    fn context_summary_formats_market_regime_and_gate_for_table_only() {
        let mut r1 = display_row();
        r1.raw_model_score = Some(1.2839);
        r1.model_score = Some(1.0);
        r1.entry_assessment = Some(crate::engine::entry::EntryAssessment::observe(
            "当前情绪周期暂停开仓",
        ));

        let run_json = serde_json::json!({
            "method": "pbm",
            "pick_date": "2026-12-01",
            "intraday": false,
            "rows": 17,
            "market_env_score": {
                "total_score": 16.94,
                "state_5": "weak"
            },
            "sentiment_cycle": {
                "phase": "ebb",
                "limit_up_count": 71,
                "limit_down_count": 37,
                "up_ratio": 0.2752,
                "breadth_note": "全市场普跌，退潮空仓"
            }
        });
        let summary = SelectionContextSummary::from_run_json(&run_json, &[r1.clone()]).unwrap();
        let table = SelectionTableFormatter::new(DisplayOutputFormat::Table).format_with_context(
            &[r1.clone()],
            Some(&summary),
            false,
        );
        assert!(table[0].contains("市场状态: 2026-12-01 PBM | 环境分 16.94 (偏弱/weak) | 情绪: 退潮(ebb) 涨停71/跌停37 上涨27.5% | 候选17 | 门控: 空仓观望 (当前情绪周期暂停开仓)"));
        assert_eq!(table[1], "情绪说明: 全市场普跌，退潮空仓");
        assert!(table[2].contains("开仓 / 原分"));

        let tsv = SelectionTableFormatter::new(DisplayOutputFormat::Tsv).format_with_context(
            &[r1],
            Some(&summary),
            true,
        );
        assert_eq!(tsv.len(), 1);
        assert!(!tsv[0].contains("市场状态"));
    }

    #[test]
    fn intraday_context_displays_eod_calibration_status_without_entry_assessments() {
        let run_json = serde_json::json!({
            "method": "b2",
            "pick_date": "2026-12-08",
            "intraday": true,
            "rows": 1,
            "market_env_score": { "total_score": 62.0, "state_5": "lean_strong" },
            "sentiment_cycle": { "phase": "diffuse" }
        });
        let summary = SelectionContextSummary::from_run_json(&run_json, &[display_row()]).unwrap();
        let header = &summary.format_lines()[0];
        assert!(header.starts_with("市场状态: 2026-12-08 B2(盘中) | 环境分 62.00"));
        assert!(header.contains(" | 情绪: "));
        assert!(header.ends_with(" | 门控: 空仓观望 (门槛仅经盘后校准)"));
    }
}
