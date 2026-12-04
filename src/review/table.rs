use std::collections::BTreeMap;

use clap::ValueEnum;
use unicode_width::UnicodeWidthStr;

use crate::engine::types::DisplayRow;
use crate::model::InstrumentInfo;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ReviewOutputFormat {
    Auto,
    Table,
    Tsv,
}

pub struct ReviewTableFormatter {
    format: ReviewOutputFormat,
}

impl ReviewTableFormatter {
    pub fn new(format: ReviewOutputFormat) -> Self {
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
        match self.format {
            ReviewOutputFormat::Table => format_display_table(rows),
            ReviewOutputFormat::Auto if is_terminal => format_display_table(rows),
            _ => format_display_lines(rows),
        }
    }
}

pub fn limit_display_rows(
    mut rows: Vec<DisplayRow>,
    limit: Option<usize>,
) -> anyhow::Result<Vec<DisplayRow>> {
    if let Some(limit) = limit {
        if limit == 0 {
            anyhow::bail!("review-list limit must be greater than 0");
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
    } else {
        "评分"
    };
    let headings = ["排名", "代码", "名称", "行业", score_heading, "LLM"].map(str::to_string);
    let cells: Vec<_> = rows
        .iter()
        .map(|row| display_columns(row).map(|value| value.replace(['\t', '\r', '\n'], " ")))
        .collect();
    let widths: [usize; 6] = std::array::from_fn(|column| {
        cells
            .iter()
            .map(|row| row[column].width())
            .chain(std::iter::once(headings[column].width()))
            .max()
            .unwrap_or_default()
    });
    let render = |row: &[String; 6]| {
        row.iter()
            .enumerate()
            .map(|(column, value)| {
                let padding = widths[column] - value.width();
                match column {
                    0 => format!("{}{value}", " ".repeat(padding)),
                    5 => format!("{}{value}", " ".repeat(padding / 2)),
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

fn display_columns(row: &DisplayRow) -> [String; 6] {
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
        review_signal_symbol(row.llm_action.as_deref()).into(),
    ]
}

pub fn review_signal_symbol(action: Option<&str>) -> &'static str {
    match action.map(str::to_ascii_uppercase).as_deref() {
        Some("KEEP") => "↑",
        Some("CAUTION") => "→",
        Some("REJECT") => "↓",
        _ => "-",
    }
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
            llm_action: Some("KEEP".into()),
            llm_risk_flags: Vec::new(),
            llm_comment: None,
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
            llm_action: None,
            llm_risk_flags: Vec::new(),
            llm_comment: None,
        }
    }

    #[test]
    fn selects_table_or_tsv_using_the_format_and_terminal_state() {
        let rows = [display_row()];
        let table = format_display_table(&rows);
        let tsv = ["1\t000001.SZ\t平安银行\t银行\t0.750000\t↑"];
        let formatter = ReviewTableFormatter::new(ReviewOutputFormat::Table);
        assert_eq!(formatter.format(&rows, true), table);
        assert_eq!(formatter.format(&rows, false), table);
        let formatter = ReviewTableFormatter::new(ReviewOutputFormat::Tsv);
        assert_eq!(formatter.format(&rows, true), tsv);
        assert_eq!(formatter.format(&rows, false), tsv);
        let formatter = ReviewTableFormatter::new(ReviewOutputFormat::Auto);
        assert_eq!(formatter.format(&rows, true), table);
        assert_eq!(formatter.format(&rows, false), tsv);
    }

    #[test]
    fn limits_rows_and_rejects_zero_limit() -> anyhow::Result<()> {
        let formatter = ReviewTableFormatter::new(ReviewOutputFormat::Auto);
        let rows = vec![display_row(), display_row()];
        assert_eq!(formatter.limit_rows(rows.clone(), None)?.len(), 2);
        assert_eq!(formatter.limit_rows(rows.clone(), Some(1))?, rows[..1]);
        assert_eq!(
            formatter.limit_rows(rows, Some(0)).unwrap_err().to_string(),
            "review-list limit must be greater than 0"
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
}
