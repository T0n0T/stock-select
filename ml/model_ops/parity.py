from __future__ import annotations

import argparse
import csv
import json
import subprocess
import tempfile
from collections import defaultdict
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Sequence

from ml.model_ops.promote import file_hash, read_json, resolve_model_file
from ml.training.base import DEFAULT_MODEL_FORMAT, DEFAULT_MODEL_PREPROCESS
from ml.training.target_utils import as_float
from ml.training.matrices import build_feature_matrix_from_metadata_with_mask
from ml.training.models.registry import load_model_adapter
from ml.training.preprocessing import make_feature_preprocessor


def read_dataset_rows(path: Path) -> list[dict[str, Any]]:
    with path.open("r", encoding="utf-8", newline="") as handle:
        return list(csv.DictReader(handle))


def parity_factor_rows(rows: Sequence[dict[str, Any]], metadata: dict[str, Any]) -> list[dict[str, Any]]:
    numeric_columns = [str(value) for value in metadata.get("numeric_columns") or []]
    categorical_columns = [str(value) for value in metadata.get("categorical_columns") or []]
    result: list[dict[str, Any]] = []
    for index, row in enumerate(rows):
        factors: dict[str, Any] = {}
        for column in numeric_columns:
            parsed = as_float(row.get(column))
            if parsed is not None:
                factors[column] = parsed
        for column in categorical_columns:
            factors[column] = str(row.get(column) or "unknown")
        row_method = str(row.get("method") or metadata.get("method") or "b2")
        result.append(
            {
                "code": f"{row.get('date') or 'unknown'}|{row.get('code') or index}",
                "method": row_method,
                "factors": factors,
                "diagnostics": {},
            }
        )
    return result


def select_sample_rows(
    rows: Sequence[dict[str, Any]], sample_size: int, *, preprocess: str = "none"
) -> list[dict[str, Any]]:
    if sample_size <= 0:
        raise ValueError("sample_size must be positive")
    ordered = sorted(rows, key=lambda row: (str(row.get("date") or ""), str(row.get("code") or "")))
    if preprocess != "none":
        by_day: dict[str, list[dict[str, Any]]] = defaultdict(list)
        for row in ordered:
            by_day[str(row.get("date") or "1970-01-01")].append(row)
        days = sorted(by_day)
        if len(ordered) <= sample_size:
            return list(ordered)
        target_day_count = max(1, min(len(days), sample_size // max(1, round(len(ordered) / len(days)))))
        if target_day_count == 1:
            selected_days = [days[-1]]
        else:
            step = (len(days) - 1) / (target_day_count - 1)
            selected_days = [days[index] for index in sorted({round(i * step) for i in range(target_day_count)})]
        selected: list[dict[str, Any]] = []
        for day in selected_days:
            day_rows = by_day[day]
            if not selected and len(day_rows) > sample_size:
                return day_rows[:sample_size]
            if selected and len(selected) + len(day_rows) > sample_size:
                continue
            selected.extend(day_rows)
        return selected or by_day[selected_days[0]]
    if len(ordered) <= sample_size:
        return list(ordered)
    if sample_size == 1:
        return [ordered[-1]]
    step = (len(ordered) - 1) / (sample_size - 1)
    indexes = sorted({round(index * step) for index in range(sample_size)})
    return [ordered[index] for index in indexes]


def python_predictions(model_path: Path, rows: Sequence[dict[str, Any]], metadata: dict[str, Any]) -> list[float]:
    try:
        import numpy as np
    except ModuleNotFoundError as exc:
        raise RuntimeError(f"native parity requires Python dependency: {exc.name}") from exc
    matrix, feature_names, _code_maps, missing_mask = build_feature_matrix_from_metadata_with_mask(rows, metadata)
    expected = list(metadata.get("feature_names") or [])
    if expected and feature_names != expected:
        raise ValueError("metadata feature_names do not match rebuilt Python feature order")
    arr = np.array(matrix, dtype=float)
    preprocess_mode = str(metadata.get("preprocess") or DEFAULT_MODEL_PREPROCESS)
    if preprocess_mode != "none" and len(rows) > 0:
        dates = [str(row.get("date") or "1970-01-01") for row in rows]
        numeric_count = len(metadata.get("numeric_columns") or [])
        preprocessor = make_feature_preprocessor(preprocess_mode)
        arr = preprocessor.transform(arr, dates=dates, numeric_count=numeric_count, missing_mask=missing_mask)
    adapter = load_model_adapter(model_path, metadata)
    return [float(value) for value in adapter.predict(arr)]


def rust_predictions(
    *,
    binary: Path,
    model_path: Path,
    metadata_path: Path,
    rows_path: Path,
) -> list[float]:
    completed = subprocess.run(
        [
            str(binary),
            "model-predict",
            "--model-path",
            str(model_path),
            "--model-feature-metadata-path",
            str(metadata_path),
            "--rows",
            str(rows_path),
        ],
        check=True,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    payload = json.loads(completed.stdout)
    predictions = payload.get("predictions")
    if not isinstance(predictions, list):
        raise ValueError("Rust model-predict output missing predictions")
    return [float(row["score"]) for row in predictions]


def _rust_predictions_for_rows(
    *,
    rows: Sequence[dict[str, Any]],
    metadata: dict[str, Any],
    binary: Path,
    model_path: Path,
    metadata_path: Path,
) -> list[float]:
    preprocess_mode = str(metadata.get("preprocess") or DEFAULT_MODEL_PREPROCESS)
    factor_rows = parity_factor_rows(rows, metadata)
    with tempfile.TemporaryDirectory() as temp_dir:
        temp_root = Path(temp_dir)
        if preprocess_mode == "none":
            rows_path = temp_root / "parity_rows.json"
            rows_path.write_text(json.dumps(factor_rows, ensure_ascii=False), encoding="utf-8")
            return rust_predictions(
                binary=binary,
                model_path=model_path,
                metadata_path=metadata_path,
                rows_path=rows_path,
            )
        # Cross-sectional preprocessing runs per trading day, matching production `run`.
        grouped_indices: dict[str, list[int]] = defaultdict(list)
        for index, row in enumerate(rows):
            grouped_indices[str(row.get("date") or "1970-01-01")].append(index)
        scores = [0.0] * len(rows)
        for day, indices in sorted(grouped_indices.items()):
            day_path = temp_root / f"parity_rows_{day}.json"
            day_rows = [factor_rows[idx] for idx in indices]
            day_path.write_text(json.dumps(day_rows, ensure_ascii=False), encoding="utf-8")
            day_scores = rust_predictions(
                binary=binary,
                model_path=model_path,
                metadata_path=metadata_path,
                rows_path=day_path,
            )
            if len(day_scores) != len(indices):
                raise ValueError("Python/Rust prediction count mismatch")
            for idx, score in zip(indices, day_scores):
                scores[idx] = score
        return scores


def generate_model_parity_report(
    *,
    candidate_dir: Path,
    dataset: Path,
    binary: Path,
    output: Path | None = None,
    sample_size: int = 128,
    tolerance: float = 1e-9,
    require_native_categorical: bool = False,
) -> dict[str, Any]:
    metadata_path = candidate_dir / "model_metadata.json"
    metadata = read_json(metadata_path)
    model_path = candidate_dir / resolve_model_file(metadata)
    if require_native_categorical and metadata.get("categorical_encoding") != "native":
        raise ValueError("native parity only applies to native categorical models")
    preprocess_mode = str(metadata.get("preprocess") or DEFAULT_MODEL_PREPROCESS)
    rows = select_sample_rows(read_dataset_rows(dataset), sample_size, preprocess=preprocess_mode)
    if not rows:
        raise ValueError("dataset has no rows for parity")
    py_scores = python_predictions(model_path, rows, metadata)
    rust_scores = _rust_predictions_for_rows(
        rows=rows,
        metadata=metadata,
        binary=binary,
        model_path=model_path,
        metadata_path=metadata_path,
    )
    if len(py_scores) != len(rust_scores):
        raise ValueError("Python/Rust prediction count mismatch")
    diffs = [abs(left - right) for left, right in zip(py_scores, rust_scores)]
    max_abs_diff = max(diffs) if diffs else 0.0
    report = {
        "status": "passed" if max_abs_diff <= tolerance else "failed",
        "model_format": str(metadata.get("model_format") or DEFAULT_MODEL_FORMAT),
        "preprocess": str(metadata.get("preprocess") or DEFAULT_MODEL_PREPROCESS),
        "sample_count": len(rows),
        "max_abs_diff": max_abs_diff,
        "tolerance": tolerance,
        "model_sha256": file_hash(model_path),
        "metadata_sha256": file_hash(metadata_path),
        "dataset": str(dataset),
        "binary": str(binary),
        "generated_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    }
    output_path = output or (candidate_dir / "native_parity_report.json")
    output_path.write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")
    if report["status"] != "passed":
        raise ValueError(f"native parity failed: max_abs_diff={max_abs_diff} tolerance={tolerance}")
    return report


def generate_native_parity_report(
    *,
    candidate_dir: Path,
    dataset: Path,
    binary: Path,
    output: Path | None = None,
    sample_size: int = 128,
    tolerance: float = 1e-9,
    require_native_categorical: bool = True,
) -> dict[str, Any]:
    return generate_model_parity_report(
        candidate_dir=candidate_dir,
        dataset=dataset,
        binary=binary,
        output=output,
        sample_size=sample_size,
        tolerance=tolerance,
        require_native_categorical=require_native_categorical,
    )


def add_native_parity_parser(subparsers: argparse._SubParsersAction) -> argparse.ArgumentParser:
    parser = subparsers.add_parser("native-parity", aliases=["parity"], description="生成 native categorical 模型 Python/Rust parity 报告")
    parser.add_argument("candidate_dir", type=Path)
    parser.add_argument("--dataset", type=Path, required=True)
    parser.add_argument("--binary", type=Path, default=Path("target/release/stock-select-rs"))
    parser.add_argument("--output", type=Path)
    parser.add_argument("--sample-size", type=int, default=128)
    parser.add_argument("--tolerance", type=float, default=1e-9)
    parser.add_argument("--allow-non-native", action="store_true")
    parser.set_defaults(handler=main_from_args)
    return parser


def main_from_args(args: argparse.Namespace) -> int:
    report = generate_native_parity_report(
        candidate_dir=args.candidate_dir,
        dataset=args.dataset,
        binary=args.binary,
        output=args.output,
        sample_size=args.sample_size,
        tolerance=args.tolerance,
        require_native_categorical=not getattr(args, "allow_non_native", False),
    )
    print(json.dumps(report, ensure_ascii=False, indent=2))
    return 0
