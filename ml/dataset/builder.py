from __future__ import annotations

import csv
import json
from datetime import datetime
from pathlib import Path
from typing import Any, Sequence

from .schema import (
    DEFAULT_METHOD,
    LABEL_COLUMNS,
    dataset_columns_for_method,
    dataset_columns_for_rows,
    format_csv_value,
    infer_listing_board,
    is_index_context_factor_column,
    normalize_env,
)
from .labels import LABEL_SCHEME_LEGACY, ForwardLabelBuilder, _validate_label_scheme, round4
from .loader import ExternalFeatureKey, merge_external_feature_values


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
    ) -> list[dict[str, Any]]:
        dataset_columns = dataset_columns_for_method(method)
        dataset_column_set = set(dataset_columns)
        external_features_by_key = external_features_by_key or {}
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
        return {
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
