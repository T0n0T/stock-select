"""原始模型分数的入场分档；不改变排名，也不把分数解释为概率。"""
from __future__ import annotations

from dataclasses import asdict, dataclass
from datetime import date
from math import isfinite
from typing import Any, Mapping

from .signal_bundle import SignalBundle


@dataclass(frozen=True)
class ScoreEntryDecision:
    action: str
    reason: str


SENTIMENT_PHASES = {"launch", "diffuse", "climax", "ebb"}
SUPPORTED_POLICY_METHODS = {"b2", "scm", "pbm"}


@dataclass(frozen=True)
class ScoreEntryGate:
    open_min_score: float
    discard_below_score: float
    top_n: int
    blocked_environments: tuple[str, ...] = ()
    min_candidates: int | None = None
    blocked_sentiment_phases: tuple[str, ...] = ()
    min_market_score: float | None = None
    score_threshold_enabled: bool = True

    def __post_init__(self) -> None:
        if type(self.score_threshold_enabled) is not bool:
            raise ValueError("score_threshold_enabled must be a boolean")
        if self.score_threshold_enabled:
            scores = (self.open_min_score, self.discard_below_score)
            if any(isinstance(value, bool) or not isinstance(value, (int, float))
                   or not isfinite(value) for value in scores):
                raise ValueError("score thresholds must be finite numbers")
            if self.discard_below_score > self.open_min_score:
                raise ValueError("discard threshold must not exceed open threshold")
        if type(self.top_n) is not int or self.top_n <= 0:
            raise ValueError("top_n must be a positive integer")
        if self.min_candidates is not None and (type(self.min_candidates) is not int or self.min_candidates <= 0):
            raise ValueError("min_candidates must be a positive integer")
        if self.min_market_score is not None:
            if (
                isinstance(self.min_market_score, bool)
                or not isinstance(self.min_market_score, (int, float))
                or not isfinite(self.min_market_score)
                or not (0.0 <= float(self.min_market_score) <= 100.0)
            ):
                raise ValueError("min_market_score must be finite within [0, 100]")
        if any(env not in {"weak", "neutral", "strong"} for env in self.blocked_environments):
            raise ValueError("unknown blocked environment")
        if any(phase not in SENTIMENT_PHASES for phase in self.blocked_sentiment_phases):
            raise ValueError("unknown blocked sentiment phase")

    def decide(
        self,
        raw_score: float | None,
        rank: int | None,
        environment: str | None,
        *,
        candidate_count: int | None = None,
        sentiment_phase: str | None = None,
        market_score: float | None = None,
    ) -> ScoreEntryDecision:
        if self.score_threshold_enabled:
            if raw_score is None or not isfinite(raw_score):
                return ScoreEntryDecision("observe", "missing_raw_score")
            if raw_score < self.discard_below_score:
                return ScoreEntryDecision("discard", "below_discard_score")
        if environment not in {"weak", "neutral", "strong"}:
            return ScoreEntryDecision("observe", "missing_environment")
        if environment in self.blocked_environments:
            return ScoreEntryDecision("observe", "blocked_environment")
        if self.min_market_score is not None:
            if market_score is None or not isfinite(market_score):
                return ScoreEntryDecision("observe", "missing_market_score")
            if market_score < self.min_market_score:
                return ScoreEntryDecision("observe", "below_min_market_score")
        if self.blocked_sentiment_phases:
            if sentiment_phase not in SENTIMENT_PHASES:
                return ScoreEntryDecision("observe", "missing_sentiment_phase")
            if sentiment_phase in self.blocked_sentiment_phases:
                return ScoreEntryDecision("observe", "blocked_sentiment_phase")
        if self.min_candidates is not None:
            if candidate_count is None:
                return ScoreEntryDecision("observe", "missing_candidate_count")
            if candidate_count < self.min_candidates:
                return ScoreEntryDecision("observe", "insufficient_breadth")
        if rank is None or rank <= 0:
            return ScoreEntryDecision("observe", "missing_rank")
        if rank > self.top_n:
            return ScoreEntryDecision("observe", "outside_top_n")
        if self.score_threshold_enabled:
            assert raw_score is not None
            if raw_score < self.open_min_score:
                return ScoreEntryDecision("observe", "below_open_score")
            return ScoreEntryDecision("open", "score_and_environment_pass")
        return ScoreEntryDecision("open", "environment_and_breadth_pass")

    def to_dict(self) -> dict[str, Any]:
        payload: dict[str, Any] = {
            "open_min_score": self.open_min_score,
            "discard_below_score": self.discard_below_score,
            "top_n": self.top_n,
            "blocked_environments": list(self.blocked_environments),
        }
        if self.min_candidates is not None:
            payload["min_candidates"] = self.min_candidates
        if self.blocked_sentiment_phases:
            payload["blocked_sentiment_phases"] = list(self.blocked_sentiment_phases)
        if self.min_market_score is not None:
            payload["min_market_score"] = self.min_market_score
        if not self.score_threshold_enabled:
            payload["score_threshold_enabled"] = False
        return payload

    @classmethod
    def from_dict(cls, raw: Mapping[str, Any]) -> ScoreEntryGate:
        allowed = {
            "open_min_score",
            "discard_below_score",
            "top_n",
            "blocked_environments",
            "min_candidates",
            "blocked_sentiment_phases",
            "min_market_score",
            "score_threshold_enabled",
        }
        if not isinstance(raw, dict) or raw.keys() - allowed:
            raise ValueError("unknown score entry gate fields")
        values = dict(raw)
        blocked = values.get("blocked_environments", [])
        if not isinstance(blocked, (list, tuple)):
            raise ValueError("blocked_environments must be a list")
        values["blocked_environments"] = tuple(blocked)
        blocked_phases = values.get("blocked_sentiment_phases", [])
        if not isinstance(blocked_phases, (list, tuple)):
            raise ValueError("blocked_sentiment_phases must be a list")
        values["blocked_sentiment_phases"] = tuple(blocked_phases)
        try:
            return cls(**values)
        except TypeError as exc:
            raise ValueError("incomplete score entry gate") from exc


def filter_score_signals(
    signals: SignalBundle,
    gate: ScoreEntryGate,
    environments: Mapping[str, str],
    *,
    sentiment_phases: Mapping[str, str] | None = None,
    market_scores: Mapping[str, float] | None = None,
) -> SignalBundle:
    """保留信号日时间轴；不补选原排名之外的股票。输入必须为原始模型分数。"""
    phases = sentiment_phases or {}
    scores = market_scores or {}
    filtered: dict[str, tuple[Any, ...]] = {}
    for day in signals.dates:
        day_rows = signals.rows_for_date(day)
        day_count = len(day_rows)
        env = environments.get(day)
        phase = phases.get(day)
        m_score = scores.get(day)
        filtered[day] = tuple(
            row
            for row in day_rows
            if gate.decide(
                row.model_score,
                row.model_rank,
                env,
                candidate_count=day_count,
                sentiment_phase=phase,
                market_score=m_score,
            ).action
            == "open"
        )
    return SignalBundle(filtered)


def validate_bound_score_policy(raw: Any, actual_model_sha256: str,
                                expected_method: str | None = None) -> dict[str, Any]:
    fields = {"schema_version", "method", "model_sha256", "calibration_end_date", "status", "gate"}
    if not isinstance(raw, dict) or raw.keys() != fields:
        raise ValueError("开仓门槛配置字段不完整或包含未知字段")
    if type(raw["schema_version"]) is not int or raw["schema_version"] != 1 or raw["method"] not in SUPPORTED_POLICY_METHODS:
        raise ValueError("开仓门槛仅支持当前方法 v1")
    if raw["status"] not in {"research", "validated"}:
        raise ValueError("未知开仓门槛状态")
    if raw["model_sha256"] != actual_model_sha256:
        raise ValueError("模型与开仓门槛不匹配")
    if expected_method is not None and raw["method"] != expected_method:
        raise ValueError("开仓门槛与模型方法不匹配")
    try:
        day = date.fromisoformat(raw["calibration_end_date"])
        if day.isoformat() != raw["calibration_end_date"]:
            raise ValueError("noncanonical date")
    except (TypeError, ValueError) as exc:
        raise ValueError("开仓门槛校准日期无效") from exc
    ScoreEntryGate.from_dict(raw["gate"])
    return raw
