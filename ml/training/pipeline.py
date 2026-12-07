"""短窗滚动重训流水线（严格折内防泄漏 + 连续 OOF 回放 + 生产模型导出）。"""
from __future__ import annotations

import argparse
from collections import defaultdict
import csv
from dataclasses import asdict, dataclass, field
import json
from pathlib import Path
from typing import Any, Sequence

import numpy as np

from ml.policy.signal_bundle import SignalBundle, SignalRow
from ml.dataset.schema import factor_manifest_for_method, is_index_context_factor_column
from ml.core.methods import SUPPORTED_METHODS
from ml.training.artifacts import build_model_metadata, write_adapter_artifacts
from ml.training.base import _correlation
from ml.training.features import (
    DEFAULT_CATEGORICAL_ENCODING,
    DEFAULT_METHOD,
    IDENTITY_COLUMNS,
    LABEL_COLUMNS,
    NON_FEATURE_COLUMNS,
    categorical_columns_for_method,
    select_feature_columns,
)
from ml.training.target_utils import as_float
from ml.training.matrices import build_feature_matrix_with_mask, category_levels, safe_feature_names
from ml.training.models.registry import create_model_adapter
from ml.training.preprocessing import (
    AllFeaturesSelector,
    DayDemeanWinsorTarget,
    ExpDecayWeighter,
    IdentityTarget,
    OrthoIcirSelector,
    RegimeSimilarityWeighter,
    UniformWeighter,
    make_feature_preprocessor,
)
from ml.training.splits import RollingWindowSplitter, SplitFold, filter_causal_train_rows


@dataclass(frozen=True)
class TrainingRecipe:
    adapter_name: str = "ridge"
    adapter_params: dict[str, Any] = field(default_factory=dict)
    label_column: str = "exit_net_return"
    preprocess: str = "day_zscore"
    selector: str = "all"
    max_features: int = 24
    max_corr: float = 0.75
    min_days: int = 10
    bidirectional: bool = True
    target_transform: str = "day_demean_winsor"
    winsor_quantile: float = 0.95
    weighter: str = "exp_decay"
    half_life_days: float = 40.0
    similarity_scale: float = 1.0
    regime_columns: tuple[str, ...] = ()
    train_window_dates: int = 60
    step_dates: int = 15
    purge_gap: int = 4
    categorical_encoding: str = DEFAULT_CATEGORICAL_ENCODING
    expanding: bool = False
    objective: str = "auto"

    def __post_init__(self) -> None:
        if self.objective not in {"auto", "regression", "lambdarank"}:
            raise ValueError(f"unsupported objective: {self.objective}")
        objective = self.objective
        if objective == "auto":
            objective = self.adapter_params.get("objective", "regression")
        if self.adapter_name in {"lgbm", "lgbm_shallow"} and objective == "lambdarank":
            if self.target_transform != "identity":
                raise ValueError("lambdarank requires target_transform='identity'")
            if not self.label_column.startswith("rank_label_"):
                raise ValueError("lambdarank requires an integer rank label column")

    def effective_adapter_params(self) -> dict[str, Any]:
        params = dict(self.adapter_params)
        if self.adapter_name in {"lgbm", "lgbm_shallow"}:
            params["objective"] = (
                params.get("objective", "regression") if self.objective == "auto" else self.objective
            )
        return params

    def to_dict(self) -> dict[str, Any]:
        data = asdict(self)
        data["regime_columns"] = list(self.regime_columns)
        return data


@dataclass
class FittedFoldModel:
    adapter: Any
    selected_numeric_columns: list[str]
    categorical_columns: list[str]
    category_levels: dict[str, list[str]]
    categorical_code_maps: dict[str, dict[str, int]]
    feature_names: list[str]
    lightgbm_feature_names: list[str]
    train_rows: list[dict[str, Any]]
    effective_sample_size: float = 0.0


@dataclass
class RollingReplayResult:
    oof_rows: list[dict[str, Any]]
    signal_bundle: SignalBundle
    fold_summaries: list[dict[str, Any]]
    monthly_summary: dict[str, dict[str, Any]]
    overall_mean_rank_ic: float
    sentiment_phase_summary: dict[str, dict[str, Any]] = field(default_factory=dict)
    breadth_summary: dict[str, dict[str, Any]] = field(default_factory=dict)


class FoldRunner:
    """单折严格防泄漏执行器：所有有状态组件只在 ``train_rows`` 内拟合。"""

    def __init__(self, recipe: TrainingRecipe) -> None:
        self.recipe = recipe

    def _make_selector(self):
        if self.recipe.selector == "all":
            return AllFeaturesSelector()
        if self.recipe.selector == "ortho_icir":
            return OrthoIcirSelector(
                max_features=self.recipe.max_features,
                max_corr=self.recipe.max_corr,
                min_days=self.recipe.min_days,
                bidirectional=self.recipe.bidirectional,
            )
        raise ValueError(f"unsupported selector: {self.recipe.selector}")

    def _make_target_transformer(self):
        if self.recipe.target_transform == "identity":
            return IdentityTarget()
        if self.recipe.target_transform == "day_demean_winsor":
            return DayDemeanWinsorTarget(winsor_quantile=self.recipe.winsor_quantile)
        raise ValueError(f"unsupported target_transform: {self.recipe.target_transform}")

    def _compute_sample_weights(self, train_rows: Sequence[dict[str, Any]]) -> np.ndarray:
        dates = [str(row["date"]) for row in train_rows]
        if self.recipe.weighter == "uniform":
            return UniformWeighter().compute_weights(dates)
        if self.recipe.weighter == "exp_decay":
            return ExpDecayWeighter(half_life_days=self.recipe.half_life_days).compute_weights(dates)
        if self.recipe.weighter == "regime_similarity":
            regime_cols = list(self.recipe.regime_columns)
            regime_vectors = None
            anchor_vector = None
            if regime_cols:
                regime_vectors = np.array(
                    [
                        [
                            val if (val := as_float(row.get(col))) is not None else np.nan
                            for col in regime_cols
                        ]
                        for row in train_rows
                    ],
                    dtype=float,
                )
                # Use trailing 3 training days mean as smooth strictly-causal anchor.
                unique_days = sorted(set(dates))
                anchor_days = set(unique_days[-3:])
                daily_vectors = []
                for day in sorted(anchor_days):
                    day_indices = [i for i, value in enumerate(dates) if value == day]
                    with np.errstate(all="ignore"):
                        daily_vectors.append(np.nanmean(regime_vectors[day_indices], axis=0))
                if daily_vectors:
                    with np.errstate(all="ignore"):
                        anchor_vector = np.nanmean(np.asarray(daily_vectors), axis=0)
            weighter = RegimeSimilarityWeighter(
                half_life_days=self.recipe.half_life_days,
                similarity_scale=self.recipe.similarity_scale,
            )
            return weighter.compute_weights(
                dates,
                regime_vectors=regime_vectors,
                anchor_vector=anchor_vector,
            )
        raise ValueError(f"unsupported weighter: {self.recipe.weighter}")

    def _raw_targets(self, rows: Sequence[dict[str, Any]]) -> np.ndarray:
        values = []
        for row in rows:
            val = as_float(row.get(self.recipe.label_column))
            if val is None or not np.isfinite(val):
                raise ValueError(f"non-finite target in column {self.recipe.label_column}")
            values.append(val)
        return np.asarray(values, dtype=float)

    def _group_sizes(self, rows: Sequence[dict[str, Any]]) -> list[int]:
        counts: dict[str, int] = defaultdict(int)
        for row in rows:
            counts[str(row["date"])] += 1
        return [counts[day] for day in sorted(counts)]

    def fit_fold(
        self,
        train_rows: Sequence[dict[str, Any]],
        *,
        numeric_columns: Sequence[str],
        categorical_columns: Sequence[str],
    ) -> FittedFoldModel:
        if not train_rows:
            raise ValueError("train_rows cannot be empty")
        if (
            self.recipe.categorical_encoding == "native"
            and categorical_columns
            and self.recipe.adapter_name not in {"lgbm", "lgbm_shallow"}
        ):
            raise ValueError(
                "linear adapters do not support native categorical encoding; use one_hot or numeric-only features"
            )
        ordered_train = sorted(
            (dict(row) for row in train_rows),
            key=lambda row: (str(row["date"]), str(row["code"])),
        )
        train_dates = [str(row["date"]) for row in ordered_train]
        levels = category_levels(ordered_train, categorical_columns)
        preprocessor = make_feature_preprocessor(self.recipe.preprocess)

        raw_matrix, _full_names, _code_maps, missing_mask = build_feature_matrix_with_mask(
            ordered_train,
            numeric_columns=numeric_columns,
            categorical_columns=categorical_columns,
            levels=levels,
            categorical_encoding=self.recipe.categorical_encoding,
        )
        X_full = preprocessor.transform(
            raw_matrix,
            dates=train_dates,
            numeric_count=len(numeric_columns),
            missing_mask=missing_mask,
        )

        raw_y = self._raw_targets(ordered_train)
        target_tx = self._make_target_transformer()
        target_tx.fit(raw_y, dates=train_dates)
        y_train = target_tx.transform(raw_y, dates=train_dates)

        selector = self._make_selector()
        if numeric_columns:
            selector.fit(
                X_full[:, : len(numeric_columns)],
                y_train,
                dates=train_dates,
                feature_names=numeric_columns,
            )
            selected_numeric = selector.transform_names()
            if not selected_numeric:
                selected_numeric = list(numeric_columns[: max(1, min(len(numeric_columns), self.recipe.max_features))])
        else:
            selected_numeric = []

        selected_matrix, feature_names, code_maps, sel_mask = build_feature_matrix_with_mask(
            ordered_train,
            numeric_columns=selected_numeric,
            categorical_columns=categorical_columns,
            levels=levels,
            categorical_encoding=self.recipe.categorical_encoding,
        )
        X_train = preprocessor.transform(
            selected_matrix,
            dates=train_dates,
            numeric_count=len(selected_numeric),
            missing_mask=sel_mask,
        )
        sample_weight = self._compute_sample_weights(ordered_train)
        w_sq_sum = float(np.sum(sample_weight * sample_weight))
        ess = float((np.sum(sample_weight) ** 2) / w_sq_sum) if w_sq_sum > 1e-12 else 0.0

        adapter_kwargs = self.recipe.effective_adapter_params()
        adapter_kwargs["feature_names"] = feature_names
        if self.recipe.categorical_encoding == "native" and categorical_columns:
            if self.recipe.adapter_name in {"lgbm", "lgbm_shallow"}:
                lgb_names = safe_feature_names(feature_names)
                adapter_kwargs["categorical_feature"] = lgb_names[len(selected_numeric) :]
        adapter = create_model_adapter(self.recipe.adapter_name, **adapter_kwargs)

        fit_kwargs: dict[str, Any] = {"sample_weight": sample_weight}
        if getattr(adapter, "objective", None) == "lambdarank":
            fit_kwargs["groups"] = self._group_sizes(ordered_train)
        if getattr(adapter, "solver", None) == "icir":
            fit_kwargs["dates"] = train_dates
        adapter.fit(X_train, y_train, **fit_kwargs)

        return FittedFoldModel(
            adapter=adapter,
            selected_numeric_columns=selected_numeric,
            categorical_columns=list(categorical_columns),
            category_levels=levels,
            categorical_code_maps=code_maps,
            feature_names=feature_names,
            lightgbm_feature_names=safe_feature_names(feature_names),
            train_rows=ordered_train,
            effective_sample_size=ess,
        )

    def predict_rows(
        self, fitted: FittedFoldModel, rows: Sequence[dict[str, Any]]
    ) -> list[float]:
        if not rows:
            return []
        dates = [str(row["date"]) for row in rows]
        preprocessor = make_feature_preprocessor(self.recipe.preprocess)
        matrix, _names, _maps, mask = build_feature_matrix_with_mask(
            rows,
            numeric_columns=fitted.selected_numeric_columns,
            categorical_columns=fitted.categorical_columns,
            levels=fitted.category_levels,
            categorical_encoding=self.recipe.categorical_encoding,
        )
        X = preprocessor.transform(
            matrix,
            dates=dates,
            numeric_count=len(fitted.selected_numeric_columns),
            missing_mask=mask,
        )
        return [float(score) for score in fitted.adapter.predict(X)]


def _daily_rank_ic(rows: Sequence[dict[str, Any]], label_column: str) -> dict[str, float]:
    by_day: dict[str, list[dict[str, Any]]] = defaultdict(list)
    for row in rows:
        by_day[str(row["date"])].append(row)
    result: dict[str, float] = {}
    for day, day_rows in sorted(by_day.items()):
        pairs = [
            (float(r["candidate_score"]), val)
            for r in day_rows
            if (val := as_float(r.get(label_column))) is not None
        ]
        if len(pairs) < 2:
            continue
        scores = np.array([p[0] for p in pairs], dtype=float)
        targets = np.array([p[1] for p in pairs], dtype=float)
        ic = _correlation(scores, targets, rank=True)
        if ic is not None:
            result[day] = ic
    return result


def _group_breakdown(
    by_bucket_day: dict[str, dict[str, list[dict[str, Any]]]],
    daily_ics: dict[str, float],
    label_column: str,
    top_k: int = 3,
) -> dict[str, dict[str, Any]]:
    summary: dict[str, dict[str, Any]] = {}
    for bucket, days_map in sorted(by_bucket_day.items()):
        bucket_ics = [daily_ics[day] for day in days_map if day in daily_ics]
        pool_vals: list[float] = []
        top_vals: list[float] = []
        row_count = 0
        for _day, day_rows in sorted(days_map.items()):
            row_count += len(day_rows)
            ordered = sorted(day_rows, key=lambda r: (-float(r["candidate_score"]), str(r["code"])))
            top_rows = ordered[:top_k]
            day_targets = [val for r in ordered if (val := as_float(r.get(label_column))) is not None]
            pool_vals.extend(day_targets)
            top_vals.extend(val for row in top_rows if (val := as_float(row.get(label_column))) is not None)
        pool_mean = float(np.mean(pool_vals)) if pool_vals else None
        top_mean = float(np.mean(top_vals)) if top_vals else None
        summary[bucket] = {
            "days": len(days_map),
            "rows": row_count,
            "mean_rank_ic": float(np.mean(bucket_ics)) if bucket_ics else None,
            "pool_mean": pool_mean,
            f"top{top_k}_mean": top_mean,
            f"top{top_k}_excess": (top_mean - pool_mean) if (top_mean is not None and pool_mean is not None) else None,
        }
    return summary


def _monthly_breakdown(rows: Sequence[dict[str, Any]], label_column: str, top_k: int = 3) -> dict[str, dict[str, Any]]:
    by_month_day: dict[str, dict[str, list[dict[str, Any]]]] = defaultdict(lambda: defaultdict(list))
    for row in rows:
        day = str(row["date"])
        by_month_day[day[:7]][day].append(row)
    return _group_breakdown(by_month_day, _daily_rank_ic(rows, label_column), label_column, top_k=top_k)


def _sentiment_phase_breakdown(rows: Sequence[dict[str, Any]], label_column: str, top_k: int = 3) -> dict[str, dict[str, Any]]:
    by_phase_day: dict[str, dict[str, list[dict[str, Any]]]] = defaultdict(lambda: defaultdict(list))
    for row in rows:
        day = str(row["date"])
        phase = str(row.get("sentiment_phase") or "unknown").strip().lower() or "unknown"
        by_phase_day[phase][day].append(row)
    return _group_breakdown(by_phase_day, _daily_rank_ic(rows, label_column), label_column, top_k=top_k)


def _breadth_bucket_breakdown(rows: Sequence[dict[str, Any]], label_column: str, top_k: int = 3) -> dict[str, dict[str, Any]]:
    by_day: dict[str, list[dict[str, Any]]] = defaultdict(list)
    for row in rows:
        by_day[str(row["date"])].append(row)
    by_bucket_day: dict[str, dict[str, list[dict[str, Any]]]] = defaultdict(lambda: defaultdict(list))
    for day, day_rows in by_day.items():
        bucket = "1-5" if len(day_rows) <= 5 else "6+"
        by_bucket_day[bucket][day].extend(day_rows)
    return _group_breakdown(by_bucket_day, _daily_rank_ic(rows, label_column), label_column, top_k=top_k)


def _build_signal_bundle(rows: Sequence[dict[str, Any]]) -> SignalBundle:
    by_day: dict[str, list[dict[str, Any]]] = defaultdict(list)
    for row in rows:
        by_day[str(row["date"])].append(row)
    bundle: dict[str, tuple[SignalRow, ...]] = {}
    for day, day_rows in sorted(by_day.items()):
        latest_fold = max(int(r.get("fold", 0)) for r in day_rows)
        chosen = [r for r in day_rows if int(r.get("fold", 0)) == latest_fold]
        ordered = sorted(chosen, key=lambda r: (-float(r["candidate_score"]), str(r["code"])))
        bundle[day] = tuple(
            SignalRow(day, str(r["code"]), float(r["candidate_score"]), rank)
            for rank, r in enumerate(ordered, start=1)
        )
    return SignalBundle(bundle)


class RollingTrainingPipeline:
    """短窗滚动重训编排器：产出连续样本外 OOF 信号、月度稳定性报告与生产模型产物。"""

    def __init__(self, recipe: TrainingRecipe) -> None:
        self.recipe = recipe
        self.runner = FoldRunner(recipe)
        self.splitter = RollingWindowSplitter(
            train_window_dates=recipe.train_window_dates,
            step_dates=recipe.step_dates,
            purge_gap=recipe.purge_gap,
            expanding=recipe.expanding,
        )

    def run_rolling_oof(
        self,
        rows: Sequence[dict[str, Any]],
        *,
        numeric_columns: Sequence[str],
        categorical_columns: Sequence[str],
        exit_date_column: str = "exit_date",
    ) -> RollingReplayResult:
        all_dates = sorted({str(row["date"]) for row in rows})
        folds: list[SplitFold] = self.splitter.split(all_dates)
        if not folds:
            raise ValueError("not enough dates to generate any rolling fold")

        oof_rows: list[dict[str, Any]] = []
        fold_summaries: list[dict[str, Any]] = []
        for fold in folds:
            val_start = fold.val_dates[0]
            train_rows = filter_causal_train_rows(
                rows,
                fold.train_dates,
                val_start_date=val_start,
                label_column=self.recipe.label_column,
                exit_date_column=exit_date_column,
            )
            val_date_set = set(fold.val_dates)
            val_rows = sorted(
                (dict(row) for row in rows if str(row.get("date")) in val_date_set),
                key=lambda row: (str(row["date"]), str(row["code"])),
            )
            if not train_rows or not val_rows:
                continue
            fitted = self.runner.fit_fold(
                train_rows,
                numeric_columns=numeric_columns,
                categorical_columns=categorical_columns,
            )
            scores = self.runner.predict_rows(fitted, val_rows)
            fold_scored: list[dict[str, Any]] = []
            for row, score in zip(val_rows, scores):
                item = dict(row)
                item["candidate_score"] = score
                item["fold"] = fold.fold_index
                fold_scored.append(item)
            oof_rows.extend(fold_scored)
            fold_ics = list(_daily_rank_ic(fold_scored, self.recipe.label_column).values())
            fold_summaries.append(
                {
                    "fold": fold.fold_index,
                    "train_start": fold.train_dates[0],
                    "train_end": fold.train_dates[-1],
                    "train_rows": len(train_rows),
                    "val_dates": list(fold.val_dates),
                    "val_rows": len(val_rows),
                    "selected_feature_count": len(fitted.selected_numeric_columns),
                    "selected_numeric_columns": fitted.selected_numeric_columns,
                    "effective_sample_size": round(fitted.effective_sample_size, 2),
                    "mean_rank_ic": float(np.mean(fold_ics)) if fold_ics else None,
                }
            )

        daily_ics = list(_daily_rank_ic(oof_rows, self.recipe.label_column).values())
        if not fold_summaries or not oof_rows:
            raise ValueError("rolling training produced no eligible folds or OOF rows")
        overall_ic = float(np.mean(daily_ics)) if daily_ics else 0.0
        return RollingReplayResult(
            oof_rows=oof_rows,
            signal_bundle=_build_signal_bundle(oof_rows),
            fold_summaries=fold_summaries,
            monthly_summary=_monthly_breakdown(oof_rows, self.recipe.label_column),
            overall_mean_rank_ic=overall_ic,
            sentiment_phase_summary=_sentiment_phase_breakdown(oof_rows, self.recipe.label_column),
            breadth_summary=_breadth_bucket_breakdown(oof_rows, self.recipe.label_column),
        )

    def fit_production_model(
        self,
        rows: Sequence[dict[str, Any]],
        *,
        numeric_columns: Sequence[str],
        categorical_columns: Sequence[str],
        output_dir: Path,
        exit_date_column: str = "exit_date",
        as_of_date: str | None = None,
        method: str | None = None,
    ) -> dict[str, str]:
        resolved_method = _resolve_production_export_method(rows, method)
        validate_production_feature_columns(
            resolved_method,
            numeric_columns=numeric_columns,
            categorical_columns=categorical_columns,
        )
        all_dates = sorted({str(row["date"]) for row in rows})
        eligible_dates = all_dates
        if as_of_date is not None:
            eligible_dates = [day for day in all_dates if day < as_of_date]
            has_populated_exit_date = any(str(row.get(exit_date_column) or "").strip() for row in rows)
            if not has_populated_exit_date and self.recipe.purge_gap > 0:
                eligible_dates = eligible_dates[:-self.recipe.purge_gap]
        if not self.recipe.expanding:
            eligible_dates = eligible_dates[-self.recipe.train_window_dates :]
        window_dates = set(eligible_dates)
        train_rows = filter_causal_train_rows(
            rows,
            window_dates,
            val_start_date=as_of_date,
            label_column=self.recipe.label_column,
            exit_date_column=exit_date_column,
        )
        if not train_rows:
            raise ValueError("no eligible training rows for production model")
        fitted = self.runner.fit_fold(
            train_rows,
            numeric_columns=numeric_columns,
            categorical_columns=categorical_columns,
        )
        model_file = getattr(fitted.adapter, "default_model_file", "model.txt")
        metadata = build_model_metadata(
            feature_manifest=None,
            train_rows=fitted.train_rows,
            score_rows=[],
            numeric_columns=fitted.selected_numeric_columns,
            categorical_columns=fitted.categorical_columns,
            levels=fitted.category_levels,
            feature_names=fitted.feature_names,
            lightgbm_feature_names=fitted.lightgbm_feature_names,
            label_column=self.recipe.label_column,
            model_params=(
                fitted.adapter.params_dict()
                if callable(getattr(fitted.adapter, "params_dict", None))
                else self.recipe.effective_adapter_params()
            ),
            categorical_encoding=self.recipe.categorical_encoding,
            categorical_code_maps=fitted.categorical_code_maps,
            model_format=fitted.adapter.model_format,
            model_file=model_file,
            preprocess=self.recipe.preprocess,
            training_recipe=self.recipe.to_dict(),
        )
        return write_adapter_artifacts(fitted.adapter, metadata, output_dir)


def _resolve_production_export_method(
    rows: Sequence[dict[str, Any]],
    method: str | None,
) -> str:
    if method is not None:
        return method
    inferred_methods = {
        str(row.get("method") or "").strip().lower()
        for row in rows
        if str(row.get("method") or "").strip()
    }
    if len(inferred_methods) == 1:
        return next(iter(inferred_methods))
    if len(inferred_methods) > 1:
        raise ValueError(
            f"fit_production_model received rows from multiple methods ({', '.join(sorted(inferred_methods))}); "
            "pass method explicitly"
        )
    raise ValueError(
        "fit_production_model requires method (explicit argument or single-method rows) "
        "to validate features against factor manifest"
    )


def validate_production_feature_columns(
    method: str,
    *,
    numeric_columns: Sequence[str],
    categorical_columns: Sequence[str],
) -> None:
    """导出生产模型前校验全部特征列均已登记在目标 method 的因子清单中。"""
    manifest = factor_manifest_for_method(method)
    invalid_numeric = sorted(
        {col for col in numeric_columns if not manifest.is_allowed_numeric(method, col)}
    )
    if invalid_numeric:
        raise ValueError(
            f"production export numeric columns not in factor manifest for method={method!r}: "
            f"{', '.join(invalid_numeric)} (pass --skip-production-export for research-only features)"
        )
    allowed_categorical = categorical_columns_for_method(method)
    invalid_categorical = sorted(
        {col for col in categorical_columns if col not in allowed_categorical}
    )
    if invalid_categorical:
        raise ValueError(
            f"production export categorical columns not in factor manifest for method={method!r}: "
            f"{', '.join(invalid_categorical)}"
        )


def filter_cross_sectional_numeric_columns(
    numeric_columns: Sequence[str],
    *,
    preprocess: str,
) -> list[str]:
    """在横截面预处理（day_rank/day_zscore）下剔除同日零方差的指数上下文列以提速并避免无效候选。"""
    if preprocess == "none":
        return list(numeric_columns)
    return [col for col in numeric_columns if not is_index_context_factor_column(col)]


def add_parser(subparsers: argparse._SubParsersAction) -> argparse.ArgumentParser:
    parser = subparsers.add_parser(
        "rolling",
        description="短窗滚动重训与样本外回放（支持 LightGBM / Ridge / Huber / ICIR 与折内预处理）",
    )
    parser.add_argument("--dataset", type=Path, required=True)
    parser.add_argument("--output-dir", type=Path, required=True)
    parser.add_argument("--method", choices=SUPPORTED_METHODS, default=DEFAULT_METHOD)
    parser.add_argument(
        "--adapter",
        choices=["lgbm", "lgbm_shallow", "ridge", "huber", "icir"],
        default="ridge",
    )
    parser.add_argument("--objective", choices=["auto", "regression", "lambdarank"], default="auto")
    parser.add_argument("--label-column", default="exit_net_return")
    parser.add_argument("--preprocess", choices=["none", "day_rank", "day_zscore"], default="day_zscore")
    parser.add_argument("--selector", choices=["all", "ortho_icir"], default="ortho_icir")
    parser.add_argument("--max-features", type=int, default=24)
    parser.add_argument("--max-corr", type=float, default=0.75)
    parser.add_argument("--min-days", type=int, default=10)
    parser.add_argument("--target-transform", choices=["identity", "day_demean_winsor"], default="day_demean_winsor")
    parser.add_argument("--winsor-quantile", type=float, default=0.95)
    parser.add_argument("--weighter", choices=["uniform", "exp_decay", "regime_similarity"], default="exp_decay")
    parser.add_argument("--half-life-days", type=float, default=40.0)
    parser.add_argument("--similarity-scale", type=float, default=1.0)
    parser.add_argument("--regime-columns", default="")
    parser.add_argument("--train-window-dates", type=int, default=60)
    parser.add_argument("--step-dates", type=int, default=15)
    parser.add_argument("--purge-gap", type=int, default=4)
    parser.add_argument("--alpha", type=float, default=10.0)
    parser.add_argument("--numeric-columns", default="")
    parser.add_argument("--skip-production-export", action="store_true")
    parser.set_defaults(handler=main_from_args)
    return parser


def main_from_args(args: argparse.Namespace) -> int:
    with args.dataset.open("r", encoding="utf-8", newline="") as handle:
        rows = list(csv.DictReader(handle))
    if not rows:
        raise ValueError(f"dataset is empty: {args.dataset}")

    if args.numeric_columns.strip():
        numeric_columns = [c.strip() for c in args.numeric_columns.split(",") if c.strip()]
        headers = set(rows[0])
        missing_columns = sorted(set(numeric_columns) - headers)
        if missing_columns:
            raise ValueError(f"numeric columns missing from dataset: {', '.join(missing_columns)}")
        excluded_columns = sorted(
            set(numeric_columns) & (IDENTITY_COLUMNS | LABEL_COLUMNS | NON_FEATURE_COLUMNS | {"env"})
        )
        if excluded_columns:
            raise ValueError(f"numeric columns include non-feature columns: {', '.join(excluded_columns)}")
        categorical_columns: list[str] = []
    else:
        numeric_columns, categorical_columns = select_feature_columns(
            list(rows[0].keys()),
            feature_set="raw_numeric",
            method=args.method,
        )
        numeric_columns = filter_cross_sectional_numeric_columns(
            numeric_columns,
            preprocess=args.preprocess,
        )

    if not args.skip_production_export:
        validate_production_feature_columns(
            args.method,
            numeric_columns=numeric_columns,
            categorical_columns=categorical_columns,
        )

    adapter_params: dict[str, Any] = {}
    if args.adapter in ("ridge", "huber"):
        adapter_params["alpha"] = args.alpha

    regime_columns = tuple(c.strip() for c in args.regime_columns.split(",") if c.strip())
    recipe = TrainingRecipe(
        adapter_name=args.adapter,
        adapter_params=adapter_params,
        objective=getattr(args, "objective", "auto"),
        label_column=args.label_column,
        preprocess=args.preprocess,
        selector=args.selector,
        max_features=args.max_features,
        max_corr=args.max_corr,
        min_days=args.min_days,
        target_transform=args.target_transform,
        winsor_quantile=args.winsor_quantile,
        weighter=args.weighter,
        half_life_days=args.half_life_days,
        similarity_scale=args.similarity_scale,
        regime_columns=regime_columns,
        train_window_dates=args.train_window_dates,
        step_dates=args.step_dates,
        purge_gap=args.purge_gap,
    )
    pipeline = RollingTrainingPipeline(recipe)
    result = pipeline.run_rolling_oof(
        rows,
        numeric_columns=numeric_columns,
        categorical_columns=categorical_columns,
    )

    args.output_dir.mkdir(parents=True, exist_ok=True)
    report: dict[str, Any] = {
        "method": args.method,
        "dataset": str(args.dataset),
        "recipe": recipe.to_dict(),
        "overall_mean_rank_ic": result.overall_mean_rank_ic,
        "oof_row_count": len(result.oof_rows),
        "folds": result.fold_summaries,
        "monthly_summary": result.monthly_summary,
        "sentiment_phase_summary": result.sentiment_phase_summary,
        "breadth_summary": result.breadth_summary,
    }
    if not args.skip_production_export:
        report["model_artifacts"] = pipeline.fit_production_model(
            rows,
            numeric_columns=numeric_columns,
            categorical_columns=categorical_columns,
            output_dir=args.output_dir,
            method=args.method,
        )
    (args.output_dir / "rolling_report.json").write_text(
        json.dumps(report, ensure_ascii=False, indent=2),
        encoding="utf-8",
    )
    return 0
