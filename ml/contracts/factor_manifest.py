from __future__ import annotations

import json
from dataclasses import dataclass, field, replace
from functools import lru_cache
from pathlib import Path
from typing import Any, Callable, Sequence

from ml.core.methods import validate_method


DEFAULT_MANIFEST_PATH = Path(__file__).resolve().with_name("factor_manifest.json")


@dataclass(frozen=True)
class PrefixPatternSpec:
    prefix: str
    excluded_substrings: tuple[str, ...]
    kind: str

    def matches(self, column: str) -> bool:
        if not column.startswith(self.prefix):
            return False
        normalized = column.casefold()
        return not any(token in normalized for token in self.excluded_substrings)


@dataclass(frozen=True)
class MethodFactorManifest:
    method: str
    raw_factor_columns: tuple[str, ...]
    training_categorical_columns: tuple[str, ...]
    training_macd_numeric_columns: tuple[str, ...]
    context_numeric_columns: tuple[str, ...]
    raw_categorical_columns: tuple[str, ...] = ()
    _categorical_column_set: frozenset[str] = field(init=False, repr=False, compare=False)
    _raw_numeric_column_set: frozenset[str] = field(init=False, repr=False, compare=False)

    def __post_init__(self) -> None:
        categorical_set = frozenset(
            (*self.training_categorical_columns, *self.raw_categorical_columns)
        )
        numeric_set = frozenset(
            (
                *self.training_macd_numeric_columns,
                *self.context_numeric_columns,
                *self.raw_factor_columns,
            )
        ).difference(categorical_set)
        object.__setattr__(self, "_categorical_column_set", categorical_set)
        object.__setattr__(self, "_raw_numeric_column_set", numeric_set)

    def categorical_column_set(self) -> frozenset[str]:
        return self._categorical_column_set

    def raw_numeric_column_set(self) -> frozenset[str]:
        return self._raw_numeric_column_set


@dataclass(frozen=True)
class FactorManifest:
    schema_version: int
    artifact_version: int
    factor_library_version: str
    index_context_factor_prefixes: tuple[str, ...]
    index_benchmark_aliases: tuple[str, ...]
    czsc_categorical_columns: tuple[str, ...]
    stk_factor_pro_columns: tuple[str, ...]
    dynamic_prefix_patterns: tuple[PrefixPatternSpec, ...]
    methods: dict[str, MethodFactorManifest]

    @classmethod
    def from_dict(cls, payload: dict[str, Any]) -> FactorManifest:
        methods: dict[str, MethodFactorManifest] = {}
        raw_methods = payload.get("methods")
        if not isinstance(raw_methods, dict) or not raw_methods:
            raise ValueError("factor manifest missing non-empty 'methods' mapping")
        for method_key, spec in raw_methods.items():
            if not isinstance(spec, dict):
                raise ValueError(f"factor manifest method spec for {method_key!r} must be an object")
            methods[method_key] = MethodFactorManifest(
                method=str(spec.get("method", method_key)),
                raw_factor_columns=tuple(str(c) for c in spec.get("raw_factor_columns", ())),
                training_categorical_columns=tuple(
                    str(c) for c in spec.get("training_categorical_columns", ())
                ),
                training_macd_numeric_columns=tuple(
                    str(c) for c in spec.get("training_macd_numeric_columns", ())
                ),
                context_numeric_columns=tuple(str(c) for c in spec.get("context_numeric_columns", ())),
            )

        # A raw alias keeps its categorical type across methods even when only
        # some methods use it as a training category.
        categorical_columns = {
            column for spec in methods.values() for column in spec.training_categorical_columns
        }
        methods = {
            method: replace(
                spec,
                raw_categorical_columns=tuple(
                    column for column in spec.raw_factor_columns if column in categorical_columns
                ),
            )
            for method, spec in methods.items()
        }

        patterns = tuple(
            PrefixPatternSpec(
                prefix=str(item["prefix"]),
                excluded_substrings=tuple(str(s).casefold() for s in item.get("excluded_substrings", ())),
                kind=str(item.get("kind", "numeric")),
            )
            for item in payload.get("dynamic_prefix_patterns", ())
        )
        return cls(
            schema_version=int(payload["schema_version"]),
            artifact_version=int(payload["artifact_version"]),
            factor_library_version=str(payload["factor_library_version"]),
            index_context_factor_prefixes=tuple(
                str(p) for p in payload.get("index_context_factor_prefixes", ())
            ),
            index_benchmark_aliases=tuple(str(a) for a in payload.get("index_benchmark_aliases", ())),
            czsc_categorical_columns=tuple(
                str(c) for c in payload.get("czsc_categorical_columns", ())
            ),
            stk_factor_pro_columns=tuple(str(c) for c in payload.get("stk_factor_pro_columns", ())),
            dynamic_prefix_patterns=patterns,
            methods=methods,
        )

    def method_spec(self, method: str) -> MethodFactorManifest:
        validated = validate_method(method)
        try:
            return self.methods[validated]
        except KeyError as exc:
            raise ValueError(f"method {validated!r} absent from factor manifest") from exc

    def is_index_context_factor_column(self, column: str) -> bool:
        return any(pattern.matches(column) for pattern in self.dynamic_prefix_patterns)

    def numeric_column_predicate(self, method: str) -> Callable[[str], bool]:
        spec = self.method_spec(method)
        categorical_set = spec._categorical_column_set
        numeric_set = spec._raw_numeric_column_set
        is_dynamic = self.is_index_context_factor_column

        def _is_allowed(column: str) -> bool:
            return column not in categorical_set and (column in numeric_set or is_dynamic(column))

        return _is_allowed

    def is_allowed_numeric(self, method: str, column: str) -> bool:
        spec = self.method_spec(method)
        if column in spec._categorical_column_set:
            return False
        return column in spec._raw_numeric_column_set or self.is_index_context_factor_column(column)

    def with_method_raw_factor_columns(
        self,
        method: str,
        raw_factor_columns: Sequence[str],
    ) -> FactorManifest:
        validated = validate_method(method)
        spec = self.method_spec(validated)
        raw_tuple = tuple(str(c) for c in raw_factor_columns)
        if raw_tuple == spec.raw_factor_columns:
            return self
        categorical_columns = {
            column for item in self.methods.values() for column in item.training_categorical_columns
        }
        updated_spec = replace(
            spec,
            raw_factor_columns=raw_tuple,
            raw_categorical_columns=tuple(
                column for column in raw_tuple if column in categorical_columns
            ),
        )
        return replace(self, methods={**self.methods, validated: updated_spec})


@lru_cache(maxsize=4)
def load_factor_manifest(path: Path = DEFAULT_MANIFEST_PATH) -> FactorManifest:
    payload = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(payload, dict):
        raise ValueError("factor manifest must be a JSON object")
    return FactorManifest.from_dict(payload)
