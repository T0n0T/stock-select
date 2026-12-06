from __future__ import annotations

from ml.core.methods import SUPPORTED_METHODS

import argparse
import hashlib
import json
import shutil
import sys
from datetime import datetime
from pathlib import Path
from typing import Any, Sequence

from ml.training.base import DEFAULT_MODEL_FILE, DEFAULT_MODEL_FORMAT, DEFAULT_MODEL_PREPROCESS

from .runtime import RUNTIME_ROOT_ENV, resolve_default_target_dir, resolve_runtime_root

DEFAULT_METHOD = "b2"
from .validate import (
    REQUIRED_METADATA_KEYS,
    file_hash,
    find_report,
    model_artifact_metadata,
    read_json,
    resolve_model_file,
    validate_metadata,
    validate_model_artifacts,
    validate_model_routing_manifest,
    validate_native_parity_report,
    validate_report,
    validate_routed_model_artifacts,
)


def utc_timestamp() -> str:
    return datetime.utcnow().strftime("%Y%m%dT%H%M%SZ")


def copy_tree(src: Path, dst: Path) -> None:
    if dst.exists():
        shutil.rmtree(dst)
    shutil.copytree(src, dst)


def replace_target_from_source(source_dir: Path, target_dir: Path, temp_dir: Path) -> None:
    if temp_dir.exists():
        shutil.rmtree(temp_dir)
    shutil.copytree(source_dir, temp_dir)
    if target_dir.exists():
        shutil.rmtree(target_dir)
    temp_dir.rename(target_dir)


def runtime_relative_model_dir(target_dir: Path) -> str:
    models_root = target_dir.parent
    runtime_root = models_root.parent
    try:
        return str(target_dir.relative_to(runtime_root))
    except ValueError:
        return str(target_dir)


def single_model_artifact_issues(model_dir: Path) -> list[str]:
    metadata_path = model_dir / "model_metadata.json"
    issues = []
    try:
        model_file = model_artifact_metadata(read_json(metadata_path))["model_file"]
    except FileNotFoundError:
        issues.append(metadata_path.name)
        model_file = DEFAULT_MODEL_FILE
    except ValueError:
        return [f"{metadata_path.name} 无效"]
    if not (model_dir / model_file).is_file():
        issues.insert(0, model_file)
    return issues


def model_dir_has_artifacts(model_dir: Path) -> bool:
    return (model_dir / "model_routing.json").exists() or not single_model_artifact_issues(model_dir)


def default_mode_state_for_dir(method: str, model_dir: Path, *, mode: str) -> dict[str, Any]:
    if model_dir_has_artifacts(model_dir):
        return {"status": "ready", "model_dir": runtime_relative_model_dir(model_dir)}
    return {"status": "blocked", "reason": f"{mode} model is not published yet"}


def sync_model_state_for_target(target_dir: Path, *, method: str) -> None:
    if target_dir.parent.name != "models":
        return
    if target_dir.name == method:
        mode = "eod"
    elif target_dir.name == f"{method}_intraday":
        mode = "intraday"
    else:
        return

    state_dir = target_dir.parent / method
    state_path = state_dir / "model_state.json"
    if state_path.exists():
        state = read_json(state_path)
    else:
        state = {}
    if not isinstance(state.get("eod"), dict):
        state["eod"] = default_mode_state_for_dir(method, state_dir, mode="eod")
    if not isinstance(state.get("intraday"), dict):
        state["intraday"] = default_mode_state_for_dir(
            method,
            target_dir.parent / f"{method}_intraday",
            mode="intraday",
        )
    state[mode] = {"status": "ready", "model_dir": runtime_relative_model_dir(target_dir)}
    state_dir.mkdir(parents=True, exist_ok=True)
    state_path.write_text(json.dumps(state, ensure_ascii=False, indent=2), encoding="utf-8")


def build_model_card(summary: dict[str, Any]) -> dict[str, Any]:
    validation = summary.get("validation") or {}
    report = validation.get("report") or {}
    return {
        "model_version": summary.get("version") or summary.get("rollback_version"),
        "mode": summary.get("mode"),
        "source": summary.get("source"),
        "target": summary.get("target"),
        "method": summary.get("method"),
        "archive_path": summary.get("archive_path") or summary.get("current_archive_path"),
        "artifact_type": validation.get("artifact_type"),
        "model_format": validation.get("model_format"),
        "model_file": validation.get("model_file"),
        "preprocess": validation.get("preprocess"),
        "routing": validation.get("routing"),
        "promotion_decision": validation.get("decision"),
        "feature_count": validation.get("feature_count"),
        "label_column": validation.get("label_column"),
        "train_window": validation.get("train_window"),
        "score_window": validation.get("score_window"),
        "model_params": validation.get("model_params"),
        "model_sha256": validation.get("model_sha256"),
        "metadata_sha256": validation.get("metadata_sha256"),
        "dataset": report.get("dataset"),
        "feature_manifest": report.get("feature_manifest"),
        "rolling_summary": report.get("rolling_summary") or {},
        "rolling_fold_count": report.get("rolling_fold_count"),
    }


def write_model_card(target_dir: Path, summary: dict[str, Any]) -> None:
    card_path = target_dir / "model_card.json"
    card_path.write_text(json.dumps(build_model_card(summary), ensure_ascii=False, indent=2), encoding="utf-8")


def describe_current_model(target_dir: Path | None = None) -> dict[str, Any]:
    target_dir = target_dir or resolve_default_target_dir()
    validation = validate_model_artifacts(target_dir, expected_method=target_dir.name)
    return {
        "mode": "describe-current",
        "source": str(target_dir),
        "target": str(target_dir),
        "validation": validation,
    }


def method_archive_root(target_dir: Path) -> Path:
    return target_dir.parent / "archive" / target_dir.name





def archive_source_for_version(target_dir: Path, version: str) -> Path:
    return method_archive_root(target_dir) / version


def archive_dirs_for_target(target_dir: Path) -> list[Path]:
    root = method_archive_root(target_dir)
    if not root.exists():
        return []
    return sorted((item for item in root.iterdir() if item.is_dir()), key=lambda item: item.name, reverse=True)


def list_archived_models(target_dir: Path | None = None, *, expected_method: str | None = None) -> list[dict[str, Any]]:
    target_dir = target_dir or resolve_default_target_dir()
    method = expected_method or target_dir.name
    rows: list[dict[str, Any]] = []
    for path in archive_dirs_for_target(target_dir):
        try:
            validation = validate_model_artifacts(path, expected_method=method)
        except ValueError as exc:
            validation = {
                "decision": "blocked",
                "error": str(exc),
            }
        model_version = None
        model_card_path = path / "model_card.json"
        if model_card_path.exists():
            try:
                model_card = read_json(model_card_path)
            except ValueError:
                model_card = {}
            model_version = model_card.get("model_version")
        rows.append(
            {
                "mode": "list-archives",
                "version": path.name,
                "archive_version": path.name,
                "model_version": model_version,
                "source": str(path),
                "target": str(target_dir),
                "validation": validation,
            }
        )
    return rows


def promote_model(
    candidate_dir: Path,
    target_dir: Path | None = None,
    *,
    report_path: Path | None = None,
    dry_run: bool = False,
    require_report: bool = False,
    expected_method: str | None = None,
    now: str | None = None,
) -> dict[str, Any]:
    target_dir = target_dir or resolve_default_target_dir()
    method = expected_method or target_dir.name
    timestamp = now or utc_timestamp()
    validation = validate_model_artifacts(
        candidate_dir,
        report_path=report_path,
        require_report=require_report,
        expected_method=method,
    )
    archive_root = method_archive_root(target_dir)
    archive_path = archive_root / timestamp
    temp_target = target_dir.parent / f".{target_dir.name}.tmp-{timestamp}"

    summary = {
        "mode": "dry-run" if dry_run else "promote",
        "method": method,
        "source": str(candidate_dir),
        "target": str(target_dir),
        "archive_path": str(archive_path) if target_dir.exists() else None,
        "version": timestamp,
        "validation": validation,
    }
    if dry_run:
        return summary

    target_dir.parent.mkdir(parents=True, exist_ok=True)
    if target_dir.exists():
        archive_root.mkdir(parents=True, exist_ok=True)
        if archive_path.exists():
            raise ValueError(f"归档版本已存在: {archive_path}")
        shutil.move(str(target_dir), str(archive_path))
    replace_target_from_source(candidate_dir, target_dir, temp_target)
    write_model_card(target_dir, summary)
    sync_model_state_for_target(target_dir, method=method)
    return summary


def rollback_model(
    target_dir: Path | None = None,
    version: str | None = None,
    *,
    dry_run: bool = False,
    expected_method: str | None = None,
    now: str | None = None,
) -> dict[str, Any]:
    target_dir = target_dir or resolve_default_target_dir()
    method = expected_method or target_dir.name
    if not version:
        raise ValueError("rollback 必须指定 archive version")
    timestamp = now or utc_timestamp()
    archive_root = method_archive_root(target_dir)
    source = archive_source_for_version(target_dir, version)
    if not source.exists():
        raise ValueError(f"找不到回滚版本: {source}")
    validation = validate_model_artifacts(source, expected_method=method)
    current_archive = archive_root / f"rollback-current-{timestamp}"
    temp_target = target_dir.parent / f".{target_dir.name}.rollback-tmp-{timestamp}"
    summary = {
        "mode": "dry-run" if dry_run else "rollback",
        "method": method,
        "rollback_version": version,
        "source": str(source),
        "target": str(target_dir),
        "current_archive_path": str(current_archive) if target_dir.exists() else None,
        "version": timestamp,
        "validation": validation,
    }
    if dry_run:
        return summary

    target_dir.parent.mkdir(parents=True, exist_ok=True)
    archive_root.mkdir(parents=True, exist_ok=True)
    if target_dir.exists():
        if current_archive.exists():
            raise ValueError(f"当前模型归档版本已存在: {current_archive}")
        shutil.move(str(target_dir), str(current_archive))
    replace_target_from_source(source, target_dir, temp_target)
    write_model_card(target_dir, summary)
    sync_model_state_for_target(target_dir, method=method)
    return summary


def print_chinese_summary(summary: dict[str, Any]) -> None:
    validation = summary.get("validation") or {}
    report = validation.get("report") or {}
    model_format = validation.get("model_format") or DEFAULT_MODEL_FORMAT
    header = "模型维护摘要" if model_format == "linear_json" else "LightGBM 模型维护摘要"
    print(header)
    print(f"模式: {summary.get('mode')}")
    print(f"来源: {summary.get('source')}")
    print(f"目标: {summary.get('target')}")
    if summary.get("archive_path"):
        print(f"旧模型归档: {summary.get('archive_path')}")
    if summary.get("current_archive_path"):
        print(f"当前模型归档: {summary.get('current_archive_path')}")
    print(f"特征数: {validation.get('feature_count')}")
    print(f"label: {validation.get('label_column')}")
    print(f"训练窗口: {validation.get('train_window')}")
    print(f"打分窗口: {validation.get('score_window')}")
    print(f"model_format: {model_format}")
    print(f"model_file: {validation.get('model_file')}")
    print(f"preprocess: {validation.get('preprocess')}")
    candidate_dir = validation.get("candidate_dir")
    if isinstance(candidate_dir, str):
        metadata_path = Path(candidate_dir) / "model_metadata.json"
        if metadata_path.is_file():
            policy = read_json(metadata_path).get("score_entry_policy")
            if isinstance(policy, dict):
                gate = policy.get("gate") if isinstance(policy.get("gate"), dict) else {}
                phases = gate.get("blocked_sentiment_phases") or []
                phase_summary = ",".join(str(phase) for phase in phases) if isinstance(phases, list) else str(phases)
                print(
                    "score_entry_policy: "
                    f"status={policy.get('status') or '未记录'} "
                    f"calibration_end_date={policy.get('calibration_end_date') or '未记录'} "
                    f"top_n={gate.get('top_n', '未记录')} "
                    f"min_market_score={gate.get('min_market_score', '未设置')} "
                    f"blocked_sentiment_phases={phase_summary or '无'}"
                )
    print(f"model_sha256: {validation.get('model_sha256')}")
    print(f"metadata_sha256: {validation.get('metadata_sha256')}")
    native_parity = validation.get("native_parity")
    if native_parity:
        print(
            "native parity: "
            f"status={native_parity.get('status')} "
            f"samples={native_parity.get('sample_count')} "
            f"max_abs_diff={native_parity.get('max_abs_diff')} "
            f"tolerance={native_parity.get('tolerance')}"
        )
    if report:
        print(f"训练报告: {report.get('report_path')}")
        print(f"rolling 折数: {report.get('rolling_fold_count')}")
        rolling_summary = report.get("rolling_summary") or {}
        for key in sorted(rolling_summary):
            print(f"rolling: {key}={rolling_summary[key]}")


def print_archive_list(rows: Sequence[dict[str, Any]]) -> None:
    print("LightGBM 归档模型列表")
    if not rows:
        print("无归档模型")
        return
    for row in rows:
        validation = row.get("validation") or {}
        print(f"archive_version: {row.get('archive_version') or row.get('version')}")
        print(f"model_version: {row.get('model_version') or 'unknown'}")
        print(f"source: {row.get('source')}")
        print(f"label: {validation.get('label_column')}")
        print(f"feature_count: {validation.get('feature_count')}")
        print(f"train_window: {validation.get('train_window')}")
        print(f"score_window: {validation.get('score_window')}")
        print(f"model_format: {validation.get('model_format')}")
        print(f"model_file: {validation.get('model_file')}")
        print(f"preprocess: {validation.get('preprocess')}")
        print(f"decision: {validation.get('decision')}")
        print("")


def parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Promote or rollback LightGBM model artifacts for the Rust default runtime.")
    parser.add_argument("--method", choices=SUPPORTED_METHODS, default=DEFAULT_METHOD)
    parser.add_argument("--candidate-dir", type=Path, help="候选模型目录，包含模型产物及其元数据")
    parser.add_argument("--runtime-root", type=Path, help="runtime root；未传时按 shell 环境变量再当前目录 .env 解析")
    parser.add_argument("--target-dir", type=Path, help="runtime 当前模型目录；未传时使用 <runtime-root>/models/<method>")
    parser.add_argument("--report", type=Path, help="训练/rolling report JSON；未传时从候选目录自动查找")
    parser.add_argument("--dry-run", action="store_true")
    parser.add_argument("--require-report", action="store_true", help="要求发布前必须有 rolling report")
    parser.add_argument("--describe-current", action="store_true", help="打印当前激活模型摘要")
    parser.add_argument("--list-archives", action="store_true", help="列出可切换的归档模型")
    parser.add_argument("--rollback", help="回滚到 runtime archive 下的指定版本")
    return parser.parse_args(argv)


def add_dry_run_promote_parser(subparsers: argparse._SubParsersAction) -> argparse.ArgumentParser:
    parser = subparsers.add_parser("dry-run-promote", description="dry-run 发布候选模型")
    add_promote_parser_arguments(parser)
    parser.set_defaults(handler=main_from_dry_run_promote_args)
    return parser


def add_promote_parser(subparsers: argparse._SubParsersAction) -> argparse.ArgumentParser:
    parser = subparsers.add_parser("promote", description="正式发布候选模型")
    add_promote_parser_arguments(parser)
    parser.set_defaults(handler=main_from_promote_args)
    return parser


def add_rollback_parser(subparsers: argparse._SubParsersAction) -> argparse.ArgumentParser:
    parser = subparsers.add_parser("rollback", description="回滚到归档版本")
    parser.add_argument("archive_version")
    parser.add_argument("--method", choices=SUPPORTED_METHODS, default=DEFAULT_METHOD)
    parser.add_argument("--runtime-root", type=Path)
    parser.add_argument("--target-dir", type=Path)
    parser.add_argument("--dry-run", action="store_true")
    parser.set_defaults(handler=main_from_rollback_args)
    return parser


def add_promote_parser_arguments(parser: argparse.ArgumentParser) -> None:
    parser.add_argument("candidate_dir", type=Path)
    parser.add_argument("--method", choices=SUPPORTED_METHODS, default=DEFAULT_METHOD)
    parser.add_argument("--runtime-root", type=Path)
    parser.add_argument("--target-dir", type=Path)
    parser.add_argument("--report", type=Path)
    parser.add_argument("--require-report", action="store_true")


def main_from_dry_run_promote_args(args: argparse.Namespace) -> int:
    args.dry_run = True
    return main_from_promote_args(args)


def main_from_promote_args(args: argparse.Namespace) -> int:
    try:
        target_dir = args.target_dir or resolve_default_target_dir(args.runtime_root, method=args.method)
        summary = promote_model(
            args.candidate_dir,
            target_dir,
            report_path=args.report,
            dry_run=bool(getattr(args, "dry_run", False)),
            require_report=args.require_report,
            expected_method=args.method,
        )
        print_chinese_summary(summary)
        return 0
    except ValueError as exc:
        print(f"错误: {exc}", file=sys.stderr)
        return 2


def main_from_rollback_args(args: argparse.Namespace) -> int:
    try:
        target_dir = args.target_dir or resolve_default_target_dir(args.runtime_root, method=args.method)
        summary = rollback_model(target_dir, args.archive_version, dry_run=args.dry_run, expected_method=args.method)
        print_chinese_summary(summary)
        return 0
    except ValueError as exc:
        print(f"错误: {exc}", file=sys.stderr)
        return 2


def main(argv: Sequence[str] | None = None) -> int:
    args = parse_args(argv)
    try:
        target_dir = args.target_dir or resolve_default_target_dir(args.runtime_root, method=args.method)
        actions = int(bool(args.describe_current)) + int(bool(args.list_archives)) + int(bool(args.rollback)) + int(bool(args.candidate_dir))
        if actions != 1:
            raise ValueError("必须且只能选择一种动作：--describe-current、--list-archives、--rollback 或 --candidate-dir")
        if args.describe_current:
            summary = describe_current_model(target_dir)
            print_chinese_summary(summary)
        elif args.list_archives:
            rows = list_archived_models(target_dir, expected_method=args.method)
            print_archive_list(rows)
        elif args.rollback:
            summary = rollback_model(target_dir, args.rollback, dry_run=args.dry_run, expected_method=args.method)
            print_chinese_summary(summary)
        else:
            summary = promote_model(
                args.candidate_dir,
                target_dir,
                report_path=args.report,
                dry_run=args.dry_run,
                require_report=args.require_report,
                expected_method=args.method,
            )
            print_chinese_summary(summary)
        return 0
    except ValueError as exc:
        print(f"错误: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
