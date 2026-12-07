from __future__ import annotations

import csv
import json
from collections import defaultdict
from pathlib import Path
from typing import Any, Callable, Sequence

from ml.core.db import query_rows
from ml.core.methods import validate_method
from ml.core.security_identity import fetch_security_aliases

from .schema import (
    DEFAULT_BENCHMARK_INDEX_CODE,
    DEFAULT_METHOD,
    EXPECTED_FACTOR_ARTIFACT_VERSION,
    EXPECTED_FACTOR_LIBRARY_VERSION,
    LABEL_COLUMNS,
    dataset_column_set_for_method,
    dataset_columns_for_method,
    factor_manifest_for_method,
    format_csv_value,
    infer_listing_board,
    normalize_env,
    supports_dataset_column,
)
from .labels import as_float, round4


ExternalFeatureKey = tuple[str, str]
MAX_SELECTION_ARTIFACT_SCHEMA_VERSION = 1


class CandidateFactorLoader:
    """Load candidate, selection, factor, and market data for dataset assembly."""

    def __init__(
        self,
        *,
        query: Callable[[str, str, Sequence[Any]], list[dict[str, Any]]] | None = None,
        security_aliases: Callable[[str, Sequence[str]], list[dict[str, Any]]] | None = None,
    ) -> None:
        self._query_rows = query_rows if query is None else query
        self._fetch_security_aliases = fetch_security_aliases if security_aliases is None else security_aliases

    @staticmethod
    def read_json(path: Path) -> dict[str, Any] | None:
        try:
            payload = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            return None
        return payload if isinstance(payload, dict) else None

    def _read_selection_payload(self, path: Path) -> dict[str, Any] | None:
        artifact = self.read_json(path)
        if artifact is None:
            return None
        version = artifact.get("schema_version")
        if version is not None:
            if (
                isinstance(version, bool)
                or not isinstance(version, int)
                or version < 1
                or version > MAX_SELECTION_ARTIFACT_SCHEMA_VERSION
            ):
                return None
        if "schema_version" in artifact and "payload" in artifact:
            payload = artifact["payload"]
            return payload if isinstance(payload, dict) else None
        return artifact

    @staticmethod
    def selection_dirs(runtime_root: Path, method: str, start_date: str, end_date: str, *, intraday: bool = False) -> list[Path]:
        root = runtime_root / "select"
        if not root.exists():
            return []
        dirs: list[Path] = []
        suffix = f".intraday.{method}" if intraday else f".{method}"
        glob_pattern = f"????-??-??.intraday.{method}" if intraday else f"????-??-??.{method}"
        for path in sorted(root.glob(glob_pattern)):
            pick_date = path.name.removesuffix(suffix)
            if start_date <= pick_date <= end_date:
                dirs.append(path)
        return dirs

    @staticmethod
    def json_factor_value(value: Any) -> Any:
        if isinstance(value, bool):
            return int(value)
        if isinstance(value, (int, float, str)):
            return value
        if value is None:
            return ""
        return json.dumps(value, ensure_ascii=False, sort_keys=True)

    @staticmethod
    def factor_artifact_key_for_date(pick_date: str, *, intraday: bool = False) -> str:
        return f"{pick_date}.intraday" if intraday else pick_date

    @staticmethod
    def validate_factor_artifact_contract(payload: dict[str, Any], *, method: str, artifact_key: str) -> str | None:
        artifact_version = payload.get("artifact_version")
        library_version = payload.get("factor_library_version")
        if artifact_version == EXPECTED_FACTOR_ARTIFACT_VERSION and library_version == EXPECTED_FACTOR_LIBRARY_VERSION:
            return None
        return (
            f"stale_factor_artifact:{artifact_key}.{method}:"
            f"artifact_version={artifact_version}:factor_library_version={library_version}"
        )

    def collect_factor_manifest_db_data_gaps(
        self,
        runtime_root: Path,
        *,
        method: str,
        artifact_key: str,
        db_data_gaps: dict[str, Any],
    ) -> None:
        manifest_path = runtime_root / "factors" / f"{artifact_key}.{method}" / "manifest.json"
        manifest = self.read_json(manifest_path)
        if not isinstance(manifest, dict):
            return
        manifest_gaps = manifest.get("db_data_gaps")
        if not isinstance(manifest_gaps, dict):
            return

        artifact_label = f"{artifact_key}.{method}"
        for table, gap in manifest_gaps.items():
            if not isinstance(table, str) or not isinstance(gap, dict):
                continue
            table_summary = db_data_gaps.setdefault(
                table,
                {"artifact_count": 0, "artifacts": {}},
            )
            artifacts = table_summary["artifacts"]
            artifacts[artifact_label] = dict(gap)
            table_summary["artifact_count"] = len(artifacts)

    @staticmethod
    def _safe_runtime_relative_path(runtime_root: Path, relative_path: Any) -> Path | None:
        if not isinstance(relative_path, str):
            return None
        cleaned = relative_path.strip()
        if not cleaned:
            return None
        candidate = Path(cleaned)
        if candidate.is_absolute() or ".." in candidate.parts:
            return None
        return runtime_root / candidate

    def load_factor_artifact_rows(
        self,
        runtime_root: Path,
        *,
        method: str,
        artifact_key: str,
        db_data_gaps: dict[str, Any] | None = None,
        factors_source: str | None = None,
        expected_run_id: str | None = None,
    ) -> tuple[dict[str, dict[str, Any]], list[str]]:
        path = runtime_root / "factors" / f"{artifact_key}.{method}" / "factors.json"
        if factors_source is not None:
            resolved = self._safe_runtime_relative_path(runtime_root, factors_source)
            if resolved is None:
                return {}, [f"invalid_factors_source:{artifact_key}.{method}:{factors_source}"]
            path = resolved
        if not path.exists():
            return {}, [f"missing_factor_artifact:{artifact_key}.{method}"]
        payload = self.read_json(path)
        if payload is None:
            return {}, [f"invalid_factor_artifact:{path}"]
        if expected_run_id is not None:
            payload_run_id = payload.get("run_id")
            if payload_run_id is not None and payload_run_id != expected_run_id:
                return {}, [f"cross_batch_run_id_mismatch:{path}"]
        stale_warning = self.validate_factor_artifact_contract(payload, method=method, artifact_key=artifact_key)
        if stale_warning is not None:
            return {}, [stale_warning]
        if db_data_gaps is not None:
            self.collect_factor_manifest_db_data_gaps(
                runtime_root,
                method=method,
                artifact_key=artifact_key,
                db_data_gaps=db_data_gaps,
            )
        rows = payload.get("rows") if isinstance(payload, dict) else None
        if not isinstance(rows, list):
            return {}, [f"invalid_factor_rows:{path}"]
        factors_by_code: dict[str, dict[str, Any]] = {}
        warnings: list[str] = []
        for row in rows:
            if not isinstance(row, dict):
                continue
            code = str(row.get("code") or "").strip()
            payload_factors = row.get("factors")
            if not code or not isinstance(payload_factors, dict):
                continue
            factors_by_code[code] = {key: self.json_factor_value(value) for key, value in payload_factors.items()}
        if not factors_by_code:
            warnings.append(f"empty_factor_artifact:{artifact_key}.{method}")
        return factors_by_code, warnings

    def merge_factor_artifact_values(self, row: dict[str, Any], factors: dict[str, Any], *, method: str = DEFAULT_METHOD) -> None:
        dataset_column_set = dataset_column_set_for_method(method)
        for key, value in factors.items():
            if key in LABEL_COLUMNS or not supports_dataset_column(method, key):
                continue
            row[key] = self.json_factor_value(value)
        if normalize_env(row.get("env")) == "unknown" and normalize_env(factors.get("env")) != "unknown":
            row["env"] = normalize_env(factors.get("env"))
        if "listing_board" in dataset_column_set and format_csv_value(row.get("listing_board")) == "":
            row["listing_board"] = infer_listing_board(row.get("code"))

    def extract_selection_row(
        self,
        display: dict[str, Any],
        *,
        pick_date: str,
        method: str,
        env: str,
        factors: dict[str, Any],
    ) -> dict[str, Any]:
        dataset_columns = dataset_columns_for_method(method)
        dataset_column_set = set(dataset_columns)
        row = {column: "" for column in dataset_columns}
        risk_flags = display.get("llm_risk_flags")
        if isinstance(risk_flags, list):
            risk_flags_text = ",".join(str(value) for value in risk_flags)
        else:
            risk_flags_text = str(risk_flags or "")
        row.update(
            {
                "date": pick_date,
                "code": str(display.get("code") or "").strip(),
                "name": display.get("name") or "",
                "env": normalize_env(env),
                "method": method,
                "model_score": round4(as_float(display.get("model_score"))),
                "model_rank": display.get("model_rank") or "",
                "llm_action": display.get("llm_action") or "",
                "risk_flags": risk_flags_text,
            }
        )
        if "listing_board" in dataset_column_set:
            row["listing_board"] = infer_listing_board(row.get("code"))
        for key, value in factors.items():
            if supports_dataset_column(method, key):
                row[key] = self.json_factor_value(value)
        if "listing_board" in dataset_column_set and format_csv_value(row.get("listing_board")) == "":
            row["listing_board"] = infer_listing_board(row.get("code"))
        return row

    def load_selection_rows(
        self,
        runtime_root: Path,
        *,
        method: str,
        start_date: str,
        end_date: str,
        intraday: bool = False,
        db_data_gaps: dict[str, Any] | None = None,
    ) -> tuple[list[dict[str, Any]], list[str]]:
        rows: list[dict[str, Any]] = []
        warnings: list[str] = []
        for select_dir in self.selection_dirs(runtime_root, method, start_date, end_date, intraday=intraday):
            suffix = f".intraday.{method}" if intraday else f".{method}"
            pick_date = select_dir.name.removesuffix(suffix)
            artifact_key = self.factor_artifact_key_for_date(pick_date, intraday=intraday)
            run = self._read_selection_payload(select_dir / "run.json")
            display = self._read_selection_payload(select_dir / "display.json")
            if run is None:
                warnings.append(f"invalid_selection_json:{select_dir / 'run.json'}")
                continue
            if display is None:
                warnings.append(f"invalid_selection_json:{select_dir / 'display.json'}")
                continue

            run_id = run.get("run_id") if isinstance(run.get("run_id"), str) else None
            display_run_id = display.get("run_id") if isinstance(display.get("run_id"), str) else None
            if run_id is not None and display_run_id is not None and run_id != display_run_id:
                warnings.append(f"cross_batch_run_id_mismatch:{select_dir}")
                continue
            factors_source = run.get("factors_source") if isinstance(run.get("factors_source"), str) else None

            environment = run.get("environment")
            env = "unknown"
            if isinstance(environment, dict):
                env = normalize_env(environment.get("state"))
            factor_by_code, factor_warnings = self.load_factor_artifact_rows(
                runtime_root,
                method=method,
                artifact_key=artifact_key,
                db_data_gaps=db_data_gaps,
                factors_source=factors_source,
                expected_run_id=run_id,
            )
            warnings.extend(factor_warnings)
            if not factor_by_code:
                continue

            display_rows = display.get("rows")
            if not isinstance(display_rows, list):
                warnings.append(f"invalid_selection_rows:{select_dir / 'display.json'}")
                continue
            for item in display_rows:
                if not isinstance(item, dict):
                    continue
                code = str(item.get("code") or "").strip()
                if not code:
                    continue
                row = self.extract_selection_row(
                    item,
                    pick_date=pick_date,
                    method=method,
                    env=env,
                    factors=factor_by_code.get(code, {}),
                )
                if row["env"] == "unknown" and normalize_env(row.get("env")) == "unknown":
                    factor_env = factor_by_code.get(code, {}).get("env")
                    row["env"] = normalize_env(factor_env)
                rows.append(row)
        return rows, warnings

    @staticmethod
    def candidate_files(runtime_root: Path, method: str, start_date: str, end_date: str, *, intraday: bool = False) -> list[Path]:
        root = runtime_root / "candidates"
        if not root.exists():
            return []
        files: list[Path] = []
        suffix = f".intraday.{method}.json" if intraday else f".{method}.json"
        glob_pattern = f"????-??-??.intraday.{method}.json" if intraday else f"????-??-??.{method}.json"
        for path in sorted(root.glob(glob_pattern)):
            pick_date = path.name.removesuffix(suffix)
            if start_date <= pick_date <= end_date:
                files.append(path)
        return files

    def extract_candidate_row(self, candidate: dict[str, Any], *, pick_date: str, method: str, env: str = "unknown") -> dict[str, Any]:
        dataset_columns = dataset_columns_for_method(method)
        dataset_column_set = set(dataset_columns)
        row = {column: "" for column in dataset_columns}
        row.update(
            {
                "date": pick_date,
                "code": str(candidate.get("code") or "").strip(),
                "name": candidate.get("name") or "",
                "env": normalize_env(candidate.get("env") or env),
                "method": method,
                "signal": candidate.get("signal") or "",
            }
        )
        if "listing_board" in dataset_column_set:
            row["listing_board"] = infer_listing_board(row.get("code"))
        factors = candidate.get("factors")
        if isinstance(factors, dict):
            for key, value in factors.items():
                if supports_dataset_column(method, key):
                    row[key] = self.json_factor_value(value)
        for key, value in candidate.items():
            if supports_dataset_column(method, key) and format_csv_value(value) != "":
                row[key] = self.json_factor_value(value)
        return row

    def load_candidate_rows(
        self,
        runtime_root: Path,
        *,
        method: str,
        start_date: str,
        end_date: str,
        intraday: bool = False,
        db_data_gaps: dict[str, Any] | None = None,
    ) -> tuple[list[dict[str, Any]], list[str]]:
        validate_method(method)
        rows: list[dict[str, Any]] = []
        warnings: list[str] = []
        suffix = f".intraday.{method}.json" if intraday else f".{method}.json"
        for path in self.candidate_files(runtime_root, method, start_date, end_date, intraday=intraday):
            payload = self.read_json(path)
            if payload is None:
                warnings.append(f"invalid_candidate_json:{path}")
                continue
            pick_date = path.name.removesuffix(suffix)
            if payload.get("method") != method or payload.get("pick_date") != pick_date:
                warnings.append(f"invalid_candidate_contract:{path}")
                continue
            env = "unknown"
            environment = payload.get("environment")
            if isinstance(environment, dict):
                env = normalize_env(environment.get("state"))
            candidate_rows = payload.get("candidates")
            if not isinstance(candidate_rows, list):
                warnings.append(f"invalid_candidate_rows:{path}")
                continue
            if not candidate_rows:
                continue
            artifact_key = self.factor_artifact_key_for_date(pick_date, intraday=intraday)
            factor_by_code, factor_warnings = self.load_factor_artifact_rows(
                runtime_root,
                method=method,
                artifact_key=artifact_key,
                db_data_gaps=db_data_gaps,
            )
            warnings.extend(factor_warnings)
            if not factor_by_code:
                continue
            for candidate in candidate_rows:
                if not isinstance(candidate, dict):
                    continue
                row = self.extract_candidate_row(candidate, pick_date=pick_date, method=method, env=env)
                self.merge_factor_artifact_values(
                    row,
                    factor_by_code.get(str(row.get("code") or ""), {}),
                    method=method,
                )
                if row["code"]:
                    rows.append(row)
        return rows, warnings

    @staticmethod
    def external_feature_columns_for_method(method: str) -> set[str]:
        return set(factor_manifest_for_method(method).method_spec(method).raw_numeric_column_set())

    def load_external_feature_rows(
        self,
        paths: Path | Sequence[Path],
        *,
        method: str = DEFAULT_METHOD,
    ) -> tuple[dict[ExternalFeatureKey, dict[str, Any]], list[str]]:
        feature_paths = [paths] if isinstance(paths, Path) else list(paths)
        is_allowed_numeric = factor_manifest_for_method(method).numeric_column_predicate(method)
        rows: dict[ExternalFeatureKey, dict[str, Any]] = {}
        warnings: list[str] = []

        for path in feature_paths:
            if not path.exists():
                warnings.append(f"missing_external_feature_csv:{path}")
                continue
            with path.open("r", encoding="utf-8", newline="") as handle:
                reader = csv.DictReader(handle)
                allowed_columns = list(
                    dict.fromkeys(
                        column
                        for column in (reader.fieldnames or ())
                        if column and is_allowed_numeric(column)
                    )
                )
                for row_index, raw_row in enumerate(reader, start=2):
                    row_date = str(raw_row.get("date") or raw_row.get("trade_date") or "").strip()
                    code = str(raw_row.get("code") or raw_row.get("symbol") or raw_row.get("ts_code") or "").strip()
                    if not row_date or not code:
                        warnings.append(f"invalid_external_feature_key:{path}:{row_index}")
                        continue
                    values: dict[str, Any] = {}
                    for column in allowed_columns:
                        value = as_float(raw_row.get(column))
                        if value is None:
                            continue
                        values[column] = value
                    if values:
                        rows[(row_date, code)] = values
        return rows, warnings

    def merge_external_feature_values(
        self,
        row: dict[str, Any],
        external_features_by_key: dict[ExternalFeatureKey, dict[str, Any]],
        *,
        method: str = DEFAULT_METHOD,
    ) -> None:
        features = external_features_by_key.get((str(row.get("date") or ""), str(row.get("code") or "")))
        if not features:
            return
        is_allowed_numeric = factor_manifest_for_method(method).numeric_column_predicate(method)
        for key, value in features.items():
            if is_allowed_numeric(key) and format_csv_value(value) != "":
                row[key] = value

    def fetch_price_rows(
        self, duckdb_path: str, symbols: Sequence[str], start_date: str, end_date: str,
    ) -> dict[str, list[dict[str, Any]]]:
        if not symbols:
            return {}
        aliases = self._fetch_security_aliases(duckdb_path, symbols)
        canonical_codes = {alias["old_code"]: alias["new_code"] for alias in aliases}
        query_symbols = sorted({canonical_codes.get(symbol, symbol) for symbol in symbols})
        query = """
            SELECT ts_code, trade_date,
                   open_qfq AS open, close_qfq AS close, high_qfq AS high, low_qfq AS low,
                   vol, turnover_rate, pct_chg, adj_factor
            FROM stock_stk_factor_pro
            WHERE ts_code = ANY($1)
              AND trade_date >= $2::DATE AND trade_date <= $3::DATE
              AND close_qfq IS NOT NULL
            ORDER BY ts_code ASC, trade_date ASC
        """
        grouped: dict[str, list[dict[str, Any]]] = defaultdict(list)
        for row in self._query_rows(duckdb_path, query, [query_symbols, start_date, end_date]):
            grouped[str(row["ts_code"])].append({
                "trade_date": str(row["trade_date"]),
                **{key: as_float(row.get(key)) for key in ("open", "close", "high", "low", "vol", "turnover_rate", "pct_chg", "adj_factor")},
                "price_basis": "qfq",
            })
        return {symbol: grouped[canonical_codes.get(symbol, symbol)] for symbol in symbols
                if canonical_codes.get(symbol, symbol) in grouped}

    def fetch_benchmark_price_rows(
        self,
        duckdb_path: str,
        start_date: str,
        end_date: str,
        *,
        benchmark_code: str = DEFAULT_BENCHMARK_INDEX_CODE,
    ) -> list[dict[str, Any]]:
        query = """
            SELECT ts_code, trade_date, open, close
            FROM index_idx_factor_pro
            WHERE ts_code = $1
              AND trade_date >= $2::DATE AND trade_date <= $3::DATE
              AND open IS NOT NULL AND close IS NOT NULL
            ORDER BY trade_date ASC
        """
        return [
            {
                "trade_date": str(row["trade_date"]),
                "open": as_float(row.get("open")),
                "close": as_float(row.get("close")),
            }
            for row in self._query_rows(duckdb_path, query, [benchmark_code, start_date, end_date])
        ]


_default_loader = CandidateFactorLoader()
read_json = _default_loader.read_json
selection_dirs = _default_loader.selection_dirs
json_factor_value = _default_loader.json_factor_value
factor_artifact_key_for_date = _default_loader.factor_artifact_key_for_date
validate_factor_artifact_contract = _default_loader.validate_factor_artifact_contract
collect_factor_manifest_db_data_gaps = _default_loader.collect_factor_manifest_db_data_gaps
load_factor_artifact_rows = _default_loader.load_factor_artifact_rows
merge_factor_artifact_values = _default_loader.merge_factor_artifact_values
extract_selection_row = _default_loader.extract_selection_row
load_selection_rows = _default_loader.load_selection_rows
candidate_files = _default_loader.candidate_files
extract_candidate_row = _default_loader.extract_candidate_row
load_candidate_rows = _default_loader.load_candidate_rows
external_feature_columns_for_method = _default_loader.external_feature_columns_for_method
load_external_feature_rows = _default_loader.load_external_feature_rows
merge_external_feature_values = _default_loader.merge_external_feature_values


def fetch_price_rows(
    duckdb_path: str, symbols: Sequence[str], start_date: str, end_date: str,
) -> dict[str, list[dict[str, Any]]]:
    return CandidateFactorLoader().fetch_price_rows(duckdb_path, symbols, start_date, end_date)


def fetch_benchmark_price_rows(
    duckdb_path: str,
    start_date: str,
    end_date: str,
    *,
    benchmark_code: str = DEFAULT_BENCHMARK_INDEX_CODE,
) -> list[dict[str, Any]]:
    return CandidateFactorLoader().fetch_benchmark_price_rows(
        duckdb_path, start_date, end_date, benchmark_code=benchmark_code,
    )
