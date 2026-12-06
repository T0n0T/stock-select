"""将开仓策略绑定到候选模型文件哈希。"""
from __future__ import annotations

import argparse
import json
from datetime import date
from pathlib import Path
from typing import Any

from ml.policy.score_gate import ScoreEntryGate, validate_bound_score_policy

from .validate import file_hash, read_json, resolve_model_file

SCORE_THRESHOLD_SENTINEL = -999.0


def _comma_separated(value: str | None) -> tuple[str, ...]:
    if value is None or not value.strip():
        return ()
    return tuple(part.strip() for part in value.split(",") if part.strip())


def bind_policy(args: argparse.Namespace) -> int:
    try:
        calibration_date = date.fromisoformat(args.calibration_end_date)
    except ValueError as exc:
        raise ValueError("校准日期无效，必须使用 YYYY-MM-DD") from exc
    if calibration_date.isoformat() != args.calibration_end_date:
        raise ValueError("校准日期无效，必须使用规范 YYYY-MM-DD")

    candidate_dir: Path = args.candidate_dir
    metadata_path = candidate_dir / "model_metadata.json"
    metadata = read_json(metadata_path)
    model_file = resolve_model_file(metadata)
    model_path = candidate_dir / model_file
    if not model_path.is_file():
        raise ValueError(f"候选模型缺少 {model_file}: {model_path}")
    model_sha256 = file_hash(model_path)

    threshold_enabled = args.score_threshold_enabled
    if threshold_enabled is None:
        threshold_enabled = args.open_min_score is not None or args.discard_below_score is not None
    open_min_score = (
        args.open_min_score if args.open_min_score is not None else SCORE_THRESHOLD_SENTINEL
    )
    discard_below_score = (
        args.discard_below_score if args.discard_below_score is not None else SCORE_THRESHOLD_SENTINEL
    )
    gate = ScoreEntryGate(
        open_min_score=open_min_score,
        discard_below_score=discard_below_score,
        top_n=args.top_n,
        blocked_environments=_comma_separated(args.blocked_environments),
        min_candidates=args.min_candidates,
        blocked_sentiment_phases=_comma_separated(args.blocked_sentiment_phases),
        min_market_score=args.min_market_score,
        score_threshold_enabled=threshold_enabled,
    )
    policy: dict[str, Any] = {
        "schema_version": 1,
        "method": args.method,
        "model_sha256": model_sha256,
        "calibration_end_date": args.calibration_end_date,
        "status": args.status,
        "gate": gate.to_dict(),
    }
    validate_bound_score_policy(policy, model_sha256, expected_method=args.method)
    metadata["score_entry_policy"] = policy

    summary = {
        "model_file": model_file,
        "model_sha256": model_sha256,
        "score_entry_policy": policy,
    }
    if not args.dry_run:
        metadata_path.write_text(
            json.dumps(metadata, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )
    print(json.dumps(summary, ensure_ascii=False, indent=2))
    return 0


def add_bind_policy_parser(subparsers: argparse._SubParsersAction[argparse.ArgumentParser]) -> None:
    parser = subparsers.add_parser("bind-policy", help="将开仓策略绑定到候选模型哈希")
    parser.add_argument("candidate_dir", type=Path)
    parser.add_argument("--method", choices=["b2", "scm", "pbm"], required=True)
    parser.add_argument("--calibration-end-date", required=True)
    parser.add_argument("--status", choices=["research", "validated"], default="validated")
    parser.add_argument("--top-n", type=int, default=3)
    parser.add_argument("--min-market-score", type=float)
    parser.add_argument("--blocked-sentiment-phases")
    parser.add_argument("--blocked-environments")
    parser.add_argument("--min-candidates", type=int)
    parser.add_argument("--open-min-score", type=float)
    parser.add_argument("--discard-below-score", type=float)
    parser.add_argument(
        "--score-threshold-enabled",
        action=argparse.BooleanOptionalAction,
        default=None,
    )
    parser.add_argument("--dry-run", action="store_true")
    parser.set_defaults(handler=bind_policy)
