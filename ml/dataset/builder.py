from __future__ import annotations

import csv
import json
from dataclasses import asdict, is_dataclass
from datetime import datetime
from pathlib import Path
from typing import Any, Sequence

from .schema import (
    DEFAULT_METHOD,
    LABEL_COLUMNS,
    MARKET_REGIME_CONTEXT_COLUMNS,
    dataset_columns_for_method,
    dataset_columns_for_rows,
    format_csv_value,
    infer_listing_board,
    is_index_context_factor_column,
    normalize_env,
)
from .labels import LABEL_SCHEME_LEGACY, ForwardLabelBuilder, _validate_label_scheme, round4
from .loader import ExternalFeatureKey, merge_external_feature_values


def flatten_market_regime_record(record: dict[str, Any]) -> dict[str, Any]:
    """将 Rust `DailyMarketRegime` JSON 扁平化为数据集日度上下文列（非排序输入）。"""
    facts = record.get("facts") or {}
    env_score = record.get("env_score") or {}
    cycle = record.get("sentiment_cycle") or {}
    return {
        "market_env_score": env_score.get("total_score"),
        "market_env_profit_score": env_score.get("profit_score"),
        "market_env_speculation_score": env_score.get("speculation_score"),
        "market_env_resilience_score": env_score.get("resilience_score"),
        "market_env_trend_score": env_score.get("trend_score"),
        "market_env_state_5": env_score.get("state_5"),
        "sentiment_phase": record.get("sentiment_phase"),
        "sentiment_limit_up_count": facts.get("limit_up_count"),
        "sentiment_limit_up_ma5": cycle.get("limit_up_ma5"),
        "sentiment_limit_up_ratio": record.get("limit_up_ratio"),
        "sentiment_max_board": facts.get("max_board"),
        "sentiment_board_chg": cycle.get("board_chg"),
        "sentiment_broken_limit_count": facts.get("broken_limit_count"),
        "sentiment_seal_rate": facts.get("seal_rate"),
        "sentiment_promo_rate": facts.get("promo_rate"),
        "sentiment_prev_limit_up_premium": facts.get("prev_limit_up_premium"),
        "sentiment_prev_cold": cycle.get("prev_cold"),
        "sentiment_weak_vetoed": record.get("weak_vetoed"),
    }


def resolve_stock_select_binary(binary: Path | None = None) -> Path:
    """解析 `stock-select-rs` 可执行路径（优先显式参数，其次 target/release、target/debug、PATH）。"""
    import shutil

    if binary is not None:
        return Path(binary)
    project_root = Path(__file__).resolve().parents[2]
    candidates = [
        candidate
        for candidate in (
            project_root / "target" / "release" / "stock-select-rs",
            project_root / "target" / "debug" / "stock-select-rs",
        )
        if candidate.is_file()
    ]
    if candidates:
        return max(candidates, key=lambda path: path.stat().st_mtime)
    found = shutil.which("stock-select-rs")
    if found:
        return Path(found)
    raise FileNotFoundError(
        "stock-select-rs binary not found; build it with `cargo build --bin stock-select-rs` or pass --binary."
    )


def load_market_regime_by_date(
    start_date: str,
    end_date: str,
    *,
    binary: Path | None = None,
    duckdb_path: str | None = None,
) -> dict[str, dict[str, Any]]:
    """调用 Rust `stock-select-rs market-regime` 批量读取日度市场水位分与情绪周期。"""
    import subprocess

    resolved_binary = resolve_stock_select_binary(binary)
    cmd = [
        str(resolved_binary),
        "market-regime",
        "--start-date",
        str(start_date),
        "--end-date",
        str(end_date),
    ]
    if duckdb_path:
        cmd.extend(["--duckdb-path", str(duckdb_path)])
    try:
        completed = subprocess.run(cmd, check=True, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    except subprocess.CalledProcessError as exc:
        stderr = (exc.stderr or "").strip()
        detail = f": {stderr}" if stderr else ""
        raise RuntimeError(f"market-regime command failed with exit code {exc.returncode}{detail}") from exc
    records = json.loads(completed.stdout)
    return {
        str(item["trade_date"]): flatten_market_regime_record(item)
        for item in records
        if isinstance(item, dict) and item.get("trade_date")
    }


def normalize_verdict(value: Any) -> str:
    text = str(value or "").strip().upper()
    return text if text in {"PASS", "WATCH", "FAIL"} else "UNKNOWN"


class RankDatasetBuilder:
    """Assemble ranked training rows and write the dataset with its metadata."""

    def __init__(self) -> None:
        self._labels = ForwardLabelBuilder()

    format_csv_value = staticmethod(format_csv_value)
    infer_listing_board = staticmethod(infer_listing_board)
    normalize_env = staticmethod(normalize_env)
    normalize_verdict = staticmethod(normalize_verdict)

    def build_dataset_rows(
        self,
        selection_rows: Sequence[dict[str, Any]],
        price_rows_by_symbol: dict[str, list[dict[str, Any]]],
        *,
        method: str = DEFAULT_METHOD,
        external_features_by_key: dict[ExternalFeatureKey, dict[str, Any]] | None = None,
        benchmark_price_rows: Sequence[dict[str, Any]] | None = None,
        label_scheme: str = LABEL_SCHEME_LEGACY,
        market_regime_by_date: dict[str, dict[str, Any]] | None = None,
    ) -> list[dict[str, Any]]:
        dataset_columns = dataset_columns_for_method(method)
        dataset_column_set = set(dataset_columns)
        external_features_by_key = external_features_by_key or {}
        regime_map = market_regime_by_date or {}
        benchmark_returns_by_date = {
            str(selection_row.get("date")): self._labels.compute_t1_open_to_t3_close_return(
                benchmark_price_rows or (), str(selection_row.get("date"))
            )
            for selection_row in selection_rows
            if selection_row.get("date")
        }
        rows: list[dict[str, Any]] = []
        for selection_row in selection_rows:
            row = {column: "" for column in dataset_columns}
            row.update({
                key: value
                for key, value in selection_row.items()
                if key in dataset_column_set or is_index_context_factor_column(key)
            })
            symbol_rows = price_rows_by_symbol.get(str(row.get("code")), [])
            for key, value in selection_row.items():
                if (
                    (key in dataset_column_set or is_index_context_factor_column(key))
                    and key not in LABEL_COLUMNS
                    and format_csv_value(value) != ""
                ):
                    row[key] = value
            if "listing_board" in dataset_column_set and format_csv_value(row.get("listing_board")) == "":
                row["listing_board"] = infer_listing_board(row.get("code"))
            merge_external_feature_values(row, external_features_by_key, method=method)
            if market_regime_by_date is not None:
                day_regime = regime_map.get(str(row.get("date")), {})
                for col in MARKET_REGIME_CONTEXT_COLUMNS:
                    row[col] = day_regime.get(col, "")
            row.update(self._labels.compute_forward_labels(symbol_rows, str(row.get("date"))))
            benchmark_return = benchmark_returns_by_date.get(str(row.get("date")))
            row["benchmark_csi300_ret_t1_open_to_t3_close"] = benchmark_return
            stock_return = row.get("ret_t1_open_to_t3_close")
            row["excess_ret_t1_open_to_t3_close"] = (
                round4(float(stock_return) - benchmark_return)
                if stock_return is not None and benchmark_return is not None
                else None
            )
            rows.append(row)
        return self._labels.add_day_relative_labels(rows, label_scheme=label_scheme)

    @staticmethod
    def dataset_summary(
        rows: Sequence[dict[str, Any]],
        *,
        runtime_root: Path,
        method: str,
        start_date: str,
        end_date: str,
        warnings: Sequence[str],
        source: str,
        db_data_gaps: dict[str, Any] | None = None,
        label_scheme: str = LABEL_SCHEME_LEGACY,
        exit_policy: Any | None = None,
        exported_market_parquet: Path | None = None,
    ) -> dict[str, Any]:
        _validate_label_scheme(label_scheme)
        env_counts = {env: 0 for env in ["weak", "neutral", "strong", "unknown"]}
        for row in rows:
            env_counts[normalize_env(row.get("env"))] += 1
        label_counts = {
            label: sum(1 for row in rows if format_csv_value(row.get(label)) != "")
            for label in [
                "ret3",
                "ret5",
                "ret10",
                "ret_t1_open_to_t3_close",
                "benchmark_csi300_ret_t1_open_to_t3_close",
                "excess_ret_t1_open_to_t3_close",
                "max_drawdown_5d",
                "rank_label_3d",
                "rank_label_5d",
                "rank_label_10d",
            ]
        }
        summary = {
            "method": method,
            "source": source,
            "label_scheme": label_scheme,
            "start_date": start_date,
            "end_date": end_date,
            "runtime_root": str(runtime_root),
            "row_count": len(rows),
            "date_count": len({str(row.get("date")) for row in rows}),
            "symbol_count": len({str(row.get("code")) for row in rows}),
            "env_counts": env_counts,
            "label_non_null_counts": label_counts,
            "invalid_selection_artifact_count": sum(1 for item in warnings if item.startswith("invalid_selection_")),
            "invalid_candidate_artifact_count": sum(1 for item in warnings if item.startswith("invalid_candidate_")),
            "missing_price_row_count": sum(1 for row in rows if format_csv_value(row.get("ret3")) == ""),
            "generated_at": datetime.now().astimezone().isoformat(timespec="seconds"),
            "warnings": list(warnings),
            "db_data_gaps": db_data_gaps or {},
        }
        status_counts: dict[str, int] = {}
        for row in rows:
            status = format_csv_value(row.get("exit_label_status"))
            if status:
                status_counts[status] = status_counts.get(status, 0) + 1
        if status_counts or exit_policy is not None:
            summary["exit_label_status_counts"] = status_counts
        if exit_policy is not None:
            summary["exit_policy"] = (
                asdict(exit_policy) if is_dataclass(exit_policy) else dict(exit_policy)
            )
        if exported_market_parquet is not None:
            summary["exported_market_parquet"] = str(exported_market_parquet)
        return summary

    def write_dataset(
        self,
        rows: Sequence[dict[str, Any]],
        output_dir: Path,
        *,
        runtime_root: Path,
        method: str,
        start_date: str,
        end_date: str,
        warnings: Sequence[str],
        source: str,
        db_data_gaps: dict[str, Any] | None = None,
        security_identity_audit: dict[str, Any] | None = None,
        label_scheme: str = LABEL_SCHEME_LEGACY,
        exit_policy: Any | None = None,
        exported_market_parquet: Path | None = None,
    ) -> None:
        summary = self.dataset_summary(
            rows,
            runtime_root=runtime_root,
            method=method,
            start_date=start_date,
            end_date=end_date,
            warnings=warnings,
            source=source,
            db_data_gaps=db_data_gaps,
            label_scheme=label_scheme,
            exit_policy=exit_policy,
            exported_market_parquet=exported_market_parquet,
        )
        summary["security_identity"] = security_identity_audit or {}
        dataset_columns = dataset_columns_for_rows(rows, method=method)
        output_dir.mkdir(parents=True, exist_ok=True)
        with (output_dir / "rank_dataset.csv").open("w", encoding="utf-8", newline="") as handle:
            writer = csv.DictWriter(handle, fieldnames=dataset_columns, extrasaction="ignore")
            writer.writeheader()
            for row in rows:
                writer.writerow({column: format_csv_value(row.get(column)) for column in dataset_columns})
        (output_dir / "rank_dataset_summary.json").write_text(
            json.dumps(
                summary,
                ensure_ascii=False,
                indent=2,
            ),
            encoding="utf-8",
        )


_default_builder = RankDatasetBuilder()
build_dataset_rows = _default_builder.build_dataset_rows
dataset_summary = _default_builder.dataset_summary
write_dataset = _default_builder.write_dataset
