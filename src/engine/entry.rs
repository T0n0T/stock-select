//! 排序模型原始分数的开仓分档。名次归一化分数不参与门槛判断。
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryAction {
    Open,
    Observe,
    Discard,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EntryContext<'a> {
    pub pick_date: NaiveDate,
    pub candidate_count: usize,
    pub environment_state: Option<&'a str>,
    pub sentiment_phase: Option<&'a str>,
    pub market_score: Option<f64>,
    pub intraday: bool,
}
impl EntryAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Open => "开仓",
            Self::Observe => "观察",
            Self::Discard => "丢弃",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EntryAssessment {
    pub action: EntryAction,
    pub reason: String,
    #[serde(default)]
    pub research: bool,
    #[serde(default)]
    pub gate: Option<ScoreEntryGate>,
}

impl EntryAssessment {
    pub fn observe(reason: impl Into<String>) -> Self {
        Self {
            action: EntryAction::Observe,
            reason: reason.into(),
            research: false,
            gate: None,
        }
    }
}

fn default_true() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScoreEntryGate {
    pub open_min_score: f64,
    pub discard_below_score: f64,
    pub top_n: usize,
    #[serde(default)]
    pub blocked_environments: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_candidates: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_sentiment_phases: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_market_score: Option<f64>,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub score_threshold_enabled: bool,
}

impl ScoreEntryGate {
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.top_n == 0 {
            anyhow::bail!("invalid score entry thresholds or top_n");
        }
        if self.score_threshold_enabled
            && (!self.open_min_score.is_finite()
                || !self.discard_below_score.is_finite()
                || self.discard_below_score > self.open_min_score)
        {
            anyhow::bail!("invalid score entry thresholds or top_n");
        }
        if self.min_candidates == Some(0) {
            anyhow::bail!("min_candidates must be at least 1 when set");
        }
        if let Some(min_score) = self.min_market_score {
            if !min_score.is_finite() || !(0.0..=100.0).contains(&min_score) {
                anyhow::bail!("min_market_score must be finite within 0..=100");
            }
        }
        if self
            .blocked_environments
            .iter()
            .any(|env| !matches!(env.as_str(), "weak" | "neutral" | "strong"))
        {
            anyhow::bail!("unknown blocked environment");
        }
        if self
            .blocked_sentiment_phases
            .iter()
            .any(|phase| !matches!(phase.as_str(), "launch" | "diffuse" | "climax" | "ebb"))
        {
            anyhow::bail!("unknown blocked sentiment phase");
        }
        Ok(())
    }

    pub fn decide(
        &self,
        raw_score: Option<f64>,
        rank: Option<usize>,
        environment: Option<&str>,
    ) -> EntryAssessment {
        let ctx = EntryContext {
            pick_date: NaiveDate::MIN,
            candidate_count: usize::MAX,
            environment_state: environment,
            sentiment_phase: None,
            market_score: None,
            intraday: false,
        };
        self.decide_with_context(raw_score, rank, &ctx)
    }

    pub fn decide_with_context(
        &self,
        raw_score: Option<f64>,
        rank: Option<usize>,
        ctx: &EntryContext<'_>,
    ) -> EntryAssessment {
        let valid_score = raw_score.filter(|score| score.is_finite());
        let valid_market_score = ctx.market_score.filter(|score| score.is_finite());
        let (action, reason) = if raw_score.is_some_and(|score| !score.is_finite()) {
            (EntryAction::Observe, "原始分数非有限")
        } else if self.score_threshold_enabled && valid_score.is_none() {
            (EntryAction::Observe, "缺少原始分数")
        } else if self.score_threshold_enabled
            && valid_score.is_some_and(|score| score < self.discard_below_score)
        {
            (EntryAction::Discard, "低于丢弃门槛")
        } else if !matches!(ctx.environment_state, Some("weak" | "neutral" | "strong")) {
            (EntryAction::Observe, "缺少环境判断")
        } else if self
            .blocked_environments
            .iter()
            .any(|env| Some(env.as_str()) == ctx.environment_state)
        {
            (EntryAction::Observe, "当前环境暂停开仓")
        } else if self.min_market_score.is_some() && valid_market_score.is_none() {
            (EntryAction::Observe, "缺少市场水位评分")
        } else if let Some(min_score) = self
            .min_market_score
            .filter(|&min_s| valid_market_score.is_some_and(|actual| actual < min_s))
        {
            let _ = min_score;
            (EntryAction::Observe, "市场水位分不足")
        } else if !self.blocked_sentiment_phases.is_empty()
            && !matches!(
                ctx.sentiment_phase,
                Some("launch" | "diffuse" | "climax" | "ebb")
            )
        {
            (EntryAction::Observe, "缺少或无效情绪周期判断")
        } else if !self.blocked_sentiment_phases.is_empty()
            && self
                .blocked_sentiment_phases
                .iter()
                .any(|phase| Some(phase.as_str()) == ctx.sentiment_phase)
        {
            (EntryAction::Observe, "当前情绪周期暂停开仓")
        } else if self
            .min_candidates
            .is_some_and(|min_c| ctx.candidate_count < min_c)
        {
            (EntryAction::Observe, "候选广度不足")
        } else if rank.is_none_or(|rank| rank == 0) {
            (EntryAction::Observe, "缺少有效排名")
        } else if rank.is_some_and(|rank| rank > self.top_n) {
            (EntryAction::Observe, "超出开仓名额")
        } else if self.score_threshold_enabled
            && valid_score.is_some_and(|score| score < self.open_min_score)
        {
            (EntryAction::Observe, "未达开仓门槛")
        } else if self.score_threshold_enabled {
            (EntryAction::Open, "分数与环境通过")
        } else {
            (EntryAction::Open, "环境与广度通过")
        };
        EntryAssessment {
            action,
            reason: reason.into(),
            research: false,
            gate: Some(self.clone()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScoreEntryPolicy {
    pub schema_version: usize,
    pub method: String,
    pub model_sha256: String,
    pub calibration_end_date: NaiveDate,
    pub status: String,
    pub gate: ScoreEntryGate,
}

impl ScoreEntryPolicy {
    pub fn validate(&self) -> anyhow::Result<()> {
        self.gate.validate()?;
        if self.schema_version != 1
            || !matches!(self.method.as_str(), "b2" | "scm" | "pbm")
            || !matches!(self.status.as_str(), "research" | "validated")
            || self.model_sha256.len() != 64
            || !self
                .model_sha256
                .bytes()
                .all(|value| value.is_ascii_hexdigit() && !value.is_ascii_uppercase())
        {
            anyhow::bail!("invalid score entry policy binding");
        }
        Ok(())
    }

    pub fn applicability(
        &self,
        actual_model_sha256: &str,
        day: NaiveDate,
        intraday: bool,
    ) -> Option<&'static str> {
        if self.model_sha256 != actual_model_sha256 {
            return Some("模型与门槛不匹配");
        }
        if intraday {
            return Some("门槛仅经盘后校准");
        }
        if day <= self.calibration_end_date {
            return Some("日期早于校准完成");
        }
        None
    }
}

pub fn load_score_entry_policy(
    model: Option<&Path>,
    metadata: Option<&Path>,
) -> anyhow::Result<Option<(ScoreEntryPolicy, bool)>> {
    load_score_entry_policy_with_method(model, metadata, None)
}

pub fn load_score_entry_policy_for_method(
    model: Option<&Path>,
    metadata: Option<&Path>,
    expected_method: crate::model::Method,
) -> anyhow::Result<Option<(ScoreEntryPolicy, bool)>> {
    load_score_entry_policy_with_method(model, metadata, Some(expected_method))
}

pub fn load_score_entry_policy_for_method_with_sha256(
    loaded_model_sha256: Option<&str>,
    metadata: Option<&Path>,
    expected_method: crate::model::Method,
) -> anyhow::Result<Option<(ScoreEntryPolicy, bool)>> {
    let Some(metadata) = metadata else {
        return Ok(None);
    };
    let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(metadata)?)?;
    let Some(value) = raw.get("score_entry_policy") else {
        return Ok(None);
    };
    let policy: ScoreEntryPolicy = serde_json::from_value(value.clone())?;
    policy.validate()?;
    let matches = policy.method == expected_method.as_str()
        && loaded_model_sha256.is_some_and(|digest| digest == policy.model_sha256);
    Ok(Some((policy, matches)))
}

fn load_score_entry_policy_with_method(
    model: Option<&Path>,
    metadata: Option<&Path>,
    expected_method: Option<crate::model::Method>,
) -> anyhow::Result<Option<(ScoreEntryPolicy, bool)>> {
    let Some(metadata) = metadata else {
        return Ok(None);
    };
    let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(metadata)?)?;
    let Some(value) = raw.get("score_entry_policy") else {
        return Ok(None);
    };
    let policy: ScoreEntryPolicy = serde_json::from_value(value.clone())?;
    policy.validate()?;
    let method_matches = expected_method.is_none_or(|method| policy.method == method.as_str());
    let matches = if method_matches {
        if let Some(path) = model {
            let digest = format!("{:x}", Sha256::digest(std::fs::read(path)?));
            digest == policy.model_sha256
        } else {
            false
        }
    } else {
        false
    };
    Ok(Some((policy, matches)))
}

pub fn assess_ranked_entries_with_context(
    rows: &mut [crate::engine::types::RankedCandidate],
    binding: Option<&(ScoreEntryPolicy, bool)>,
    ctx: &EntryContext<'_>,
) {
    for row in rows {
        let assessment = match binding {
            None => EntryAssessment::observe("模型未校准开仓门槛"),
            Some((_, false)) => EntryAssessment::observe("模型与门槛不匹配"),
            Some((policy, true)) => {
                match policy.applicability(&policy.model_sha256, ctx.pick_date, ctx.intraday) {
                    Some(reason) => EntryAssessment::observe(reason),
                    None => {
                        let mut assessment = policy.gate.decide_with_context(
                            row.raw_model_score,
                            Some(row.model_rank),
                            ctx,
                        );
                        assessment.research = policy.status == "research";
                        assessment
                    }
                }
            }
        };
        row.entry_assessment = Some(assessment);
    }
}

pub fn assess_ranked_entries(
    rows: &mut [crate::engine::types::RankedCandidate],
    binding: Option<&(ScoreEntryPolicy, bool)>,
    day: NaiveDate,
    intraday: bool,
    environment: Option<&str>,
) {
    let ctx = EntryContext {
        pick_date: day,
        candidate_count: rows.len(),
        environment_state: environment,
        sentiment_phase: None,
        market_score: None,
        intraday,
    };
    assess_ranked_entries_with_context(rows, binding, &ctx);
}

pub fn mark_uncalibrated_display(
    rows: &mut [crate::engine::types::DisplayRow],
    method: crate::model::Method,
) {
    if !crate::methods::method_spec(method).marks_uncalibrated_display() {
        return;
    }
    for row in rows {
        if row.entry_assessment.is_none() {
            row.entry_assessment = Some(EntryAssessment::observe("模型未校准开仓门槛"));
        }
    }
}
