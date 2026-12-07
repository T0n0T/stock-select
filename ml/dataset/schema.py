"""Column definitions and value rules shared by the dataset reader and writer.

Every factor column list is derived from the committed Rust factor manifest so
this module never duplicates the factor registry.
"""

from __future__ import annotations

import math
from typing import Any, Sequence

from ml.contracts.factor_manifest import FactorManifest, load_factor_manifest
from ml.core.methods import SUPPORTED_METHODS, validate_method

from .labels import EXIT_LABEL_COLUMNS, as_float


DEFAULT_METHOD = "b2"
DEFAULT_BENCHMARK_INDEX_CODE = "000300.SH"
_FACTOR_MANIFEST = load_factor_manifest()
EXPECTED_FACTOR_ARTIFACT_VERSION = _FACTOR_MANIFEST.artifact_version
EXPECTED_FACTOR_LIBRARY_VERSION = _FACTOR_MANIFEST.factor_library_version
INDEX_CONTEXT_FACTOR_PREFIXES = _FACTOR_MANIFEST.index_context_factor_prefixes
INDEX_BENCHMARK_ALIASES = _FACTOR_MANIFEST.index_benchmark_aliases
CZSC_TRAINING_CATEGORICAL_COLUMNS = list(_FACTOR_MANIFEST.czsc_categorical_columns)
STK_FACTOR_PRO_RAW_FACTOR_COLUMNS = list(_FACTOR_MANIFEST.stk_factor_pro_columns)
TRAINING_CATEGORICAL_COLUMNS = list(_FACTOR_MANIFEST.method_spec("b2").training_categorical_columns)
MA25_TRAINING_CATEGORICAL_COLUMNS = list(
    _FACTOR_MANIFEST.method_spec("scm").training_categorical_columns
)
TRAINING_MACD_NUMERIC_COLUMNS = list(
    _FACTOR_MANIFEST.method_spec("b2").training_macd_numeric_columns
)
CONTEXT_NUMERIC_COLUMNS: list[str] = list(
    _FACTOR_MANIFEST.method_spec("b2").context_numeric_columns
)


IDENTITY_COLUMNS = ["date", "code", "name", "env", "method"]
REVIEW_METADATA_COLUMNS = [
    "model_score",
    "model_rank",
    "llm_action",
    "risk_flags",
]
MARKET_REGIME_CONTEXT_COLUMNS = [
    "market_env_score",
    "market_env_profit_score",
    "market_env_speculation_score",
    "market_env_resilience_score",
    "market_env_trend_score",
    "market_env_state_5",
    "sentiment_phase",
    "sentiment_limit_up_count",
    "sentiment_limit_up_ma5",
    "sentiment_limit_up_ratio",
    "sentiment_max_board",
    "sentiment_board_chg",
    "sentiment_broken_limit_count",
    "sentiment_seal_rate",
    "sentiment_promo_rate",
    "sentiment_prev_limit_up_premium",
    "sentiment_prev_cold",
    "sentiment_weak_vetoed",
]
MARKET_REGIME_CONTEXT_COLUMN_SET = set(MARKET_REGIME_CONTEXT_COLUMNS)
LABEL_COLUMNS = [
    "ret3",
    "ret5",
    "ret10",
    "ret_t1_open_to_t3_close",
    "benchmark_csi300_ret_t1_open_to_t3_close",
    "excess_ret_t1_open_to_t3_close",
    "max_drawdown_5d",
    "win3_vs_day_median",
    "win5_vs_day_median",
    "rank_label_3d",
    "rank_label_5d",
    "rank_label_10d",
    *EXIT_LABEL_COLUMNS,
]
NON_FEATURE_COLUMNS = set(REVIEW_METADATA_COLUMNS) | set(MARKET_REGIME_CONTEXT_COLUMNS) | set(EXIT_LABEL_COLUMNS)
# Mutable per-method overrides shared by the dataset, loader, and training
# feature selection so callers can patch a method's registered raw factors.
METHOD_RAW_FACTOR_COLUMNS = {
    method: list(_FACTOR_MANIFEST.method_spec(method).raw_factor_columns)
    for method in SUPPORTED_METHODS
}


_METHOD_MANIFEST_CACHE: dict[str, tuple[list[str], FactorManifest]] = {}


def factor_manifest_for_method(method: str) -> FactorManifest:
    validated = validate_method(method)
    current = METHOD_RAW_FACTOR_COLUMNS[validated]
    cached = _METHOD_MANIFEST_CACHE.get(validated)
    if cached is not None and cached[0] == current:
        return cached[1]
    manifest = _FACTOR_MANIFEST.with_method_raw_factor_columns(validated, current)
    _METHOD_MANIFEST_CACHE[validated] = (list(current), manifest)
    return manifest


def training_categorical_columns_for_method(method: str) -> list[str]:
    return list(_FACTOR_MANIFEST.method_spec(method).training_categorical_columns)


def training_macd_numeric_columns_for_method(method: str) -> list[str]:
    return list(_FACTOR_MANIFEST.method_spec(method).training_macd_numeric_columns)


def context_numeric_columns_for_method(method: str) -> list[str]:
    return list(_FACTOR_MANIFEST.method_spec(method).context_numeric_columns)


def raw_factor_columns_for_method(method: str) -> list[str]:
    return list(METHOD_RAW_FACTOR_COLUMNS[validate_method(method)])


def is_allowed_numeric_column(method: str, column: str) -> bool:
    return factor_manifest_for_method(method).is_allowed_numeric(method, column)


def _dedupe_columns(columns: Sequence[str]) -> list[str]:
    return list(dict.fromkeys(columns))


def confirmed_training_columns_for_method(method: str) -> list[str]:
    return _dedupe_columns(
        training_categorical_columns_for_method(method)
        + training_macd_numeric_columns_for_method(method)
        + context_numeric_columns_for_method(method)
        + raw_factor_columns_for_method(method)
    )


def dataset_columns_for_method(method: str) -> list[str]:
    return _dedupe_columns(
        IDENTITY_COLUMNS
        + REVIEW_METADATA_COLUMNS
        + confirmed_training_columns_for_method(method)
        + LABEL_COLUMNS
    )


def dataset_column_set_for_method(method: str) -> set[str]:
    return set(dataset_columns_for_method(method))


def is_index_context_factor_column(column: str) -> bool:
    return _FACTOR_MANIFEST.is_index_context_factor_column(column)


def supports_dataset_column(method: str, column: str) -> bool:
    return column in dataset_column_set_for_method(method) or is_index_context_factor_column(column)


def dataset_columns_for_rows(rows: Sequence[dict[str, Any]], *, method: str) -> list[str]:
    columns = dataset_columns_for_method(method)
    known = set(columns)
    present_keys = {key for row in rows for key in row}
    regime = [
        col for col in MARKET_REGIME_CONTEXT_COLUMNS if col in present_keys and col not in known
    ]
    known.update(regime)
    dynamic = sorted(
        {
            key
            for key in present_keys
            if is_index_context_factor_column(key) and key not in known
        }
    )
    return columns + regime + dynamic


DATASET_COLUMNS = dataset_columns_for_method(DEFAULT_METHOD)
DATASET_COLUMN_SET = set(DATASET_COLUMNS)


def normalize_env(value: Any) -> str:
    text = str(value or "").strip().lower()
    return text if text in {"weak", "neutral", "strong"} else "unknown"


def infer_listing_board(code: Any) -> str:
    text = str(code or "").strip().upper()
    symbol = text.split(".", 1)[0]
    suffix = text.rsplit(".", 1)[1] if "." in text else ""
    if not symbol:
        return "unknown"
    if suffix == "BJ" or symbol.startswith(("43", "83", "87", "88", "92")):
        return "bse"
    if symbol.startswith("688"):
        return "star"
    if symbol.startswith("30"):
        return "chinext"
    if symbol.startswith(("00", "60")):
        return "main"
    return "unknown"


def format_csv_value(value: Any) -> str:
    numeric = as_float(value)
    if numeric is not None and isinstance(value, (int, float)):
        return f"{numeric:.4f}".rstrip("0").rstrip(".")
    if value is None or (isinstance(value, float) and math.isnan(value)):
        return ""
    return str(value)
