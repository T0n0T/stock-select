# /// script
# requires-python = ">=3.11"
# dependencies = [
# ]
# ///
"""Compatibility exports and CLI entry point for rank dataset builds."""

from __future__ import annotations

import argparse
import os
import re
from datetime import date, timedelta
from pathlib import Path
from typing import Any, Sequence

from ml.core.dates import validate_date as _validate_iso_date
from ml.core.db import query_rows
from ml.core.env import load_dotenv_values, resolve_config_value
from ml.core.methods import SUPPORTED_METHODS, validate_method
from ml.core.security_identity import canonicalize_security_rows, fetch_security_aliases

from ml.dataset.schema import (
    CONTEXT_NUMERIC_COLUMNS,
    CZSC_TRAINING_CATEGORICAL_COLUMNS,
    DATASET_COLUMNS,
    DATASET_COLUMN_SET,
    DEFAULT_BENCHMARK_INDEX_CODE,
    DEFAULT_METHOD,
    EXPECTED_FACTOR_ARTIFACT_VERSION,
    EXPECTED_FACTOR_LIBRARY_VERSION,
    IDENTITY_COLUMNS,
    INDEX_BENCHMARK_ALIASES,
    INDEX_CONTEXT_FACTOR_PREFIXES,
    LABEL_COLUMNS,
    MA25_TRAINING_CATEGORICAL_COLUMNS,
    MARKET_REGIME_CONTEXT_COLUMNS,
    METHOD_RAW_FACTOR_COLUMNS,
    REVIEW_METADATA_COLUMNS,
    STK_FACTOR_PRO_RAW_FACTOR_COLUMNS,
    TRAINING_CATEGORICAL_COLUMNS,
    TRAINING_MACD_NUMERIC_COLUMNS,
    confirmed_training_columns_for_method,
    context_numeric_columns_for_method,
    dataset_column_set_for_method,
    dataset_columns_for_method,
    dataset_columns_for_rows,
    is_index_context_factor_column,
    raw_factor_columns_for_method,
    supports_dataset_column,
    training_categorical_columns_for_method,
    training_macd_numeric_columns_for_method,
)
from ml.dataset.builder import (
    RankDatasetBuilder,
    build_dataset_rows,
    dataset_summary,
    flatten_market_regime_record,
    format_csv_value,
    infer_listing_board,
    load_market_regime_by_date,
    normalize_env,
    normalize_verdict,
    write_dataset,
)
from ml.dataset.loader import (
    CandidateFactorLoader,
    ExternalFeatureKey,
    read_json,
    selection_dirs,
    json_factor_value,
    factor_artifact_key_for_date,
    validate_factor_artifact_contract,
    collect_factor_manifest_db_data_gaps,
    load_factor_artifact_rows,
    merge_factor_artifact_values,
    extract_selection_row,
    load_selection_rows,
    candidate_files,
    extract_candidate_row,
    load_candidate_rows,
    external_feature_columns_for_method,
    load_external_feature_rows,
    merge_external_feature_values,
)
from ml.dataset.labels import (
    LABEL_SCHEME_EQUAL_QUARTILE,
    LABEL_SCHEME_LEGACY,
    LABEL_SCHEMES,
    ForwardLabelBuilder,
    add_day_relative_labels,
    align_exit_labels,
    as_float,
    build_exit_market,
    compute_forward_labels,
    compute_t1_open_to_t3_close_return,
    median,
    pct_change,
    quartile_labels,
    round4,
)
from ml.policy.rule_exit import ExitPolicyConfig, load_exit_policy


PROJECT_ROOT = Path(__file__).resolve().parents[2]
RUNTIME_ROOT_ENV = "STOCK_SELECT_RUNTIME_ROOT"


def load_dotenv_value(env_path: Path, key: str) -> str | None:
    return load_dotenv_values(env_path).get(key) or None


def resolve_duckdb_path(cli_duckdb_path: str | None) -> str:
    value = resolve_config_value(
        cli_duckdb_path,
        "DUCKDB_PATH",
        load_dotenv_values(PROJECT_ROOT / ".env"),
    )
    if value is None:
        raise ValueError("DUCKDB_PATH is required; set it in .env or pass --duckdb-path.")
    return value


def resolve_runtime_root(
    cli_runtime_root: Path | None,
    *,
    env_runtime_root: str | None = None,
    dotenv_path: Path = PROJECT_ROOT / ".env",
) -> Path:
    value = resolve_config_value(
        str(cli_runtime_root) if cli_runtime_root is not None else None,
        RUNTIME_ROOT_ENV,
        load_dotenv_values(dotenv_path),
        env={RUNTIME_ROOT_ENV: env_runtime_root or ""},
    )
    if value is None:
        raise ValueError(
            f"runtime root is required; set {RUNTIME_ROOT_ENV} in .env or pass --runtime-root."
        )
    return Path(value).expanduser()


def validate_date(value: str) -> str:
    if not re.fullmatch(r"\d{4}-\d{2}-\d{2}", value):
        raise argparse.ArgumentTypeError("date must use YYYY-MM-DD format.")
    try:
        return _validate_iso_date(value)
    except argparse.ArgumentTypeError as exc:
        raise argparse.ArgumentTypeError("date must be a valid calendar date.") from exc


def resolve_output_dir(output_dir: Path | None, *, method: str) -> Path:
    return output_dir or PROJECT_ROOT / "diagnostics" / "ml" / method


# Resolve the facade's database dependencies when called so existing patches still apply.
def fetch_price_rows(
    duckdb_path: str, symbols: Sequence[str], start_date: str, end_date: str,
) -> dict[str, list[dict[str, Any]]]:
    loader = CandidateFactorLoader(query=query_rows, security_aliases=fetch_security_aliases)
    return loader.fetch_price_rows(duckdb_path, symbols, start_date, end_date)


def fetch_benchmark_price_rows(
    duckdb_path: str,
    start_date: str,
    end_date: str,
    *,
    benchmark_code: str = DEFAULT_BENCHMARK_INDEX_CODE,
) -> list[dict[str, Any]]:
    loader = CandidateFactorLoader(query=query_rows)
    return loader.fetch_benchmark_price_rows(duckdb_path, start_date, end_date, benchmark_code=benchmark_code)


FATAL_FACTOR_WARNING_PREFIXES = (
    "missing_factor_artifact:",
    "stale_factor_artifact:",
    "invalid_factor_artifact:",
    "invalid_factor_rows:",
    "empty_factor_artifact:",
)


def factor_artifact_label_from_warning(warning: str, *, method: str) -> str:
    details = warning.split(":", 1)[1] if ":" in warning else warning
    token = details.split(":", 1)[0]
    path = Path(token)
    candidates = [token, path.parent.name]
    suffix = f".{method}"
    for candidate in candidates:
        if candidate.endswith(suffix):
            return candidate
    return token


def rerun_factor_artifact_hint(label: str, *, method: str) -> str:
    suffix = f".{method}"
    artifact_key = label.removesuffix(suffix) if label.endswith(suffix) else label
    intraday = artifact_key.endswith(".intraday")
    if artifact_key.endswith(".intraday"):
        pick_date = artifact_key.removesuffix(".intraday")
    else:
        pick_date = artifact_key
    if re.fullmatch(r"\d{4}-\d{2}-\d{2}", pick_date):
        intraday_flag = " --intraday" if intraday else ""
        return f"stock-select-rs screen --method {method}{intraday_flag} --pick-date {pick_date} --export-factors"
    intraday_flag = " --intraday" if intraday else ""
    return f"stock-select-rs screen --method {method}{intraday_flag} --pick-date <date> --export-factors"


def fatal_factor_warning_message(warnings: Sequence[str], *, method: str, limit: int = 10) -> str | None:
    fatal = [warning for warning in warnings if warning.startswith(FATAL_FACTOR_WARNING_PREFIXES)]
    if not fatal:
        return None
    labels = [factor_artifact_label_from_warning(warning, method=method) for warning in fatal]
    unique_labels = list(dict.fromkeys(labels))
    shown_labels = unique_labels[:limit]
    hints = list(dict.fromkeys(rerun_factor_artifact_hint(label, method=method) for label in shown_labels))
    return (
        "fatal runtime factor artifact warnings: "
        f"{', '.join(fatal[:limit])}. Affected artifacts: {', '.join(shown_labels)}. "
        f"Rerun: {'; '.join(hints)}. "
        "Or rerun candidate backfill with factor export enabled."
    )


def add_arguments(parser: argparse.ArgumentParser) -> None:
    parser.add_argument("--runtime-root", type=Path)
    parser.add_argument("--duckdb-path")
    parser.add_argument("--method", choices=SUPPORTED_METHODS, default=DEFAULT_METHOD)
    parser.add_argument("--start-date", required=True, type=validate_date)
    parser.add_argument("--end-date", required=True, type=validate_date)
    parser.add_argument("--output-dir", type=Path)
    parser.add_argument("--source", choices=["candidates", "select"], default="candidates")
    parser.add_argument("--intraday", action="store_true")
    parser.add_argument("--label-scheme", choices=LABEL_SCHEMES, default=LABEL_SCHEME_LEGACY)
    parser.add_argument("--min-history-days", type=int, default=120)
    parser.add_argument("--forward-days", type=int, default=15)
    parser.add_argument("--include-exit-labels", action="store_true")
    parser.add_argument("--exit-policy", type=Path, default=None)
    parser.add_argument("--exit-lookahead-days", type=int, default=120)
    parser.add_argument("--commission-rate", type=float, default=0.0003)
    parser.add_argument("--stamp-tax-rate", type=float, default=0.0005)
    parser.add_argument("--transfer-fee-rate", type=float, default=0.00001)
    parser.add_argument("--export-market-parquet", type=Path, default=None)
    parser.add_argument(
        "--external-feature-csv",
        type=Path,
        action="append",
        default=[],
        help="Optional local feature CSV(s), joined by date plus code/symbol/ts_code.",
    )
    parser.add_argument(
        "--include-market-regime",
        action="store_true",
        help="Attach daily EOD market environment and sentiment context via stock-select-rs market-regime (ignored for --intraday).",
    )
    parser.add_argument(
        "--binary",
        type=Path,
        default=None,
        help="Optional path to stock-select-rs binary for --include-market-regime.",
    )


def parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Build rank dataset for offline review ranking.")
    add_arguments(parser)
    args = parser.parse_args(argv)
    args.include_exit_labels = bool(args.include_exit_labels or args.exit_policy is not None)
    return args


def export_market_parquet(
    price_rows_by_symbol: dict[str, list[dict[str, Any]]],
    path: Path,
) -> Path:
    """Write fetched qfq daily bars in the format consumed by the backtest CLI."""
    import numpy as np
    import pandas as pd

    records: list[dict[str, Any]] = []
    for symbol, rows in price_rows_by_symbol.items():
        for raw in rows:
            records.append({
                "symbol": str(symbol),
                "datetime": raw.get("trade_date"),
                "open": raw.get("open"),
                "high": raw.get("high"),
                "low": raw.get("low"),
                "close": raw.get("close"),
                "volume": raw.get("vol", raw.get("volume")),
            })
    columns = ["symbol", "datetime", "open", "high", "low", "close", "volume"]
    numeric_columns = ["open", "high", "low", "close", "volume"]
    output = pd.DataFrame.from_records(records, columns=columns)
    output["datetime"] = pd.to_datetime(output["datetime"], errors="coerce", format="mixed")
    output[numeric_columns] = output[numeric_columns].apply(pd.to_numeric, errors="coerce").astype("float64")
    valid_rows = (
        output["datetime"].notna()
        & output[numeric_columns].notna().all(axis=1)
        & np.isfinite(output[numeric_columns].to_numpy()).all(axis=1)
    )
    output = output.loc[valid_rows].sort_values(["symbol", "datetime"], kind="stable").reset_index(drop=True)
    path.parent.mkdir(parents=True, exist_ok=True)
    output.to_parquet(path, index=False)
    return path


def main_from_args(args: argparse.Namespace) -> int:
    output_dir = resolve_output_dir(args.output_dir, method=args.method)
    runtime_root = resolve_runtime_root(args.runtime_root, env_runtime_root=os.getenv(RUNTIME_ROOT_ENV))
    if not runtime_root.exists():
        raise SystemExit(f"runtime root does not exist: {runtime_root}")
    duckdb_path = resolve_duckdb_path(args.duckdb_path)
    intraday = bool(getattr(args, "intraday", False))
    label_scheme = getattr(args, "label_scheme", LABEL_SCHEME_LEGACY)
    exit_policy_path = getattr(args, "exit_policy", None)
    include_exit_labels = bool(getattr(args, "include_exit_labels", False) or exit_policy_path is not None)
    exit_policy = load_exit_policy(exit_policy_path) if exit_policy_path is not None else (
        ExitPolicyConfig() if include_exit_labels else None
    )
    db_data_gaps: dict[str, Any] = {}
    if args.source == "select":
        training_input_rows, warnings = load_selection_rows(
            runtime_root,
            method=args.method,
            start_date=args.start_date,
            end_date=args.end_date,
            intraday=intraday,
            db_data_gaps=db_data_gaps,
        )
    else:
        training_input_rows, warnings = load_candidate_rows(
            runtime_root,
            method=args.method,
            start_date=args.start_date,
            end_date=args.end_date,
            intraday=intraday,
            db_data_gaps=db_data_gaps,
        )
    fatal_factor_message = fatal_factor_warning_message(warnings, method=args.method)
    if fatal_factor_message is not None:
        raise SystemExit(fatal_factor_message)
    aliases = fetch_security_aliases(
        duckdb_path, [str(row["code"]) for row in training_input_rows if row.get("code")],
    )
    training_input_rows, identity_audit = canonicalize_security_rows(training_input_rows, aliases)
    symbols = sorted({str(row.get("code")) for row in training_input_rows if row.get("code")})
    history_days = max(args.min_history_days, 120) if include_exit_labels else args.min_history_days
    forward_days = max(args.forward_days, getattr(args, "exit_lookahead_days", 120)) if include_exit_labels else args.forward_days
    query_start = (date.fromisoformat(args.start_date) - timedelta(days=history_days)).isoformat()
    query_end = (date.fromisoformat(args.end_date) + timedelta(days=forward_days)).isoformat()
    prices = fetch_price_rows(duckdb_path, symbols, query_start, query_end)
    benchmark_prices = fetch_benchmark_price_rows(duckdb_path, query_start, query_end)
    exported_market_parquet = None
    export_path = getattr(args, "export_market_parquet", None)
    if export_path is not None:
        exported_market_parquet = export_market_parquet(prices, export_path)
    external_features, external_warnings = load_external_feature_rows(args.external_feature_csv, method=args.method)
    warnings.extend(external_warnings)
    market_regime_by_date: dict[str, dict[str, Any]] | None = None
    if bool(getattr(args, "include_market_regime", False)):
        if intraday:
            warnings.append("skipped_market_regime_for_intraday")
        else:
            market_regime_by_date = load_market_regime_by_date(
                args.start_date,
                args.end_date,
                binary=getattr(args, "binary", None),
                duckdb_path=duckdb_path,
            )
            requested_dates = {str(row.get("date")) for row in training_input_rows if row.get("date")}
            missing_regime_dates = sorted(requested_dates - set(market_regime_by_date))
            if not market_regime_by_date:
                warnings.append("empty_market_regime")
            elif missing_regime_dates:
                warnings.append(f"missing_market_regime_dates:{','.join(missing_regime_dates)}")
    rows = build_dataset_rows(
        training_input_rows,
        prices,
        method=args.method,
        external_features_by_key=external_features,
        benchmark_price_rows=benchmark_prices,
        label_scheme=label_scheme,
        market_regime_by_date=market_regime_by_date,
    )
    if include_exit_labels:
        exit_market = build_exit_market(prices, exit_policy)
        rows, _ = align_exit_labels(
            rows,
            exit_market,
            commission_rate=getattr(args, "commission_rate", 0.0003),
            stamp_tax_rate=getattr(args, "stamp_tax_rate", 0.0005),
            transfer_fee_rate=getattr(args, "transfer_fee_rate", 0.00001),
        )
    write_dataset(
        rows,
        output_dir,
        runtime_root=runtime_root,
        method=args.method,
        start_date=args.start_date,
        end_date=args.end_date,
        warnings=warnings,
        source=args.source,
        db_data_gaps=db_data_gaps,
        security_identity_audit=identity_audit,
        label_scheme=label_scheme,
        exit_policy=exit_policy,
        exported_market_parquet=exported_market_parquet,
    )
    print(f"wrote {len(rows)} rows to {output_dir / 'rank_dataset.csv'}")
    return 0


def add_parser(subparsers: argparse._SubParsersAction) -> argparse.ArgumentParser:
    parser = subparsers.add_parser("build", description="Build rank dataset for offline review ranking.")
    add_arguments(parser)
    parser.set_defaults(handler=main_from_args)
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    return main_from_args(parse_args(argv))


if __name__ == "__main__":
    raise SystemExit(main())
