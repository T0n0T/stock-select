"""LightGBM 排序/回归学习器适配器，支持 sample_weight、max_depth 与保守浅树预设。"""
from __future__ import annotations

from pathlib import Path
from typing import Any, Sequence

import numpy as np
from numpy.typing import ArrayLike

from ml.core.parallelism import resolve_num_threads
from ml.training.base import DEFAULT_MODEL_FILE, DEFAULT_MODEL_FORMAT
from ml.training.matrices import safe_feature_names

DEFAULT_LABEL_GAIN = [0, 1, 3, 7]
SUPPORTED_LGBM_OBJECTIVES = {"lambdarank", "regression", "regression_l1"}


class LightGbmRankAdapter:
    model_format: str = DEFAULT_MODEL_FORMAT
    default_model_file: str = DEFAULT_MODEL_FILE

    def __init__(
        self,
        *,
        objective: str = "lambdarank",
        boosting_type: str = "gbdt",
        max_depth: int = -1,
        num_leaves: int = 15,
        min_data_in_leaf: int = 20,
        num_boost_round: int = 120,
        learning_rate: float = 0.05,
        bagging_fraction: float = 1.0,
        bagging_freq: int = 0,
        feature_fraction: float = 1.0,
        lambda_l1: float = 0.0,
        lambda_l2: float = 0.0,
        min_gain_to_split: float = 0.0,
        label_gain: Sequence[int] | None = None,
        eval_at: Sequence[int] | None = None,
        lambdarank_truncation_level: int = 0,
        early_stopping_rounds: int = 0,
        num_threads: int = 4,
        seed: int = 17,
        feature_names: Sequence[str] | None = None,
        categorical_feature: Sequence[str] | None = None,
    ) -> None:
        if objective not in SUPPORTED_LGBM_OBJECTIVES:
            raise ValueError(f"unsupported training_objective: {objective}")
        self.objective = objective
        self.boosting_type = boosting_type
        self.max_depth = int(max_depth)
        self.num_leaves = int(num_leaves)
        self.min_data_in_leaf = int(min_data_in_leaf)
        self.num_boost_round = int(num_boost_round)
        self.learning_rate = float(learning_rate)
        self.bagging_fraction = float(bagging_fraction)
        self.bagging_freq = int(bagging_freq)
        self.feature_fraction = float(feature_fraction)
        self.lambda_l1 = float(lambda_l1)
        self.lambda_l2 = float(lambda_l2)
        self.min_gain_to_split = float(min_gain_to_split)
        self.label_gain = list(label_gain or DEFAULT_LABEL_GAIN)
        self.eval_at = [int(v) for v in (eval_at or [5, 10, 20])]
        self.lambdarank_truncation_level = int(lambdarank_truncation_level)
        self.early_stopping_rounds = int(early_stopping_rounds)
        self.num_threads = resolve_num_threads(num_threads)
        self.seed = int(seed)
        self.feature_names: list[str] = list(feature_names) if feature_names is not None else []
        self.categorical_feature: list[str] = list(categorical_feature or [])
        self.booster_: Any = None
        self.best_iteration_: int | None = None
        self.lightgbm_feature_names_: list[str] = []

    @classmethod
    def shallow_small_sample(
        cls,
        *,
        objective: str = "regression",
        max_depth: int = 2,
        num_leaves: int = 4,
        min_data_in_leaf: int = 50,
        num_boost_round: int = 60,
        learning_rate: float = 0.05,
        lambda_l2: float = 5.0,
        feature_fraction: float = 0.8,
        bagging_fraction: float = 0.8,
        bagging_freq: int = 1,
        **kwargs: Any,
    ) -> LightGbmRankAdapter:
        """面向小样本快轮动场景的可选保守浅树预设（所有参数均可覆盖）。"""
        return cls(
            objective=objective,
            max_depth=max_depth,
            num_leaves=num_leaves,
            min_data_in_leaf=min_data_in_leaf,
            num_boost_round=num_boost_round,
            learning_rate=learning_rate,
            lambda_l2=lambda_l2,
            feature_fraction=feature_fraction,
            bagging_fraction=bagging_fraction,
            bagging_freq=bagging_freq,
            **kwargs,
        )

    def params_dict(self) -> dict[str, Any]:
        params: dict[str, Any] = {
            "objective": self.objective,
            "boosting_type": self.boosting_type,
            "metric": {"lambdarank": "ndcg", "regression": "l2", "regression_l1": "l1"}[self.objective],
            "learning_rate": self.learning_rate,
            "max_depth": self.max_depth,
            "num_leaves": self.num_leaves,
            "min_data_in_leaf": self.min_data_in_leaf,
            "bagging_fraction": self.bagging_fraction,
            "bagging_freq": self.bagging_freq,
            "feature_fraction": self.feature_fraction,
            "lambda_l1": self.lambda_l1,
            "lambda_l2": self.lambda_l2,
            "min_gain_to_split": self.min_gain_to_split,
            "seed": self.seed,
            "verbosity": -1,
            "num_threads": self.num_threads,
        }
        if self.objective == "lambdarank":
            params["label_gain"] = list(self.label_gain)
            params["eval_at"] = list(self.eval_at)
            if self.lambdarank_truncation_level > 0:
                params["lambdarank_truncation_level"] = self.lambdarank_truncation_level
        return params

    def fit(
        self,
        X_train: ArrayLike,
        y_train: ArrayLike,
        *,
        groups: Sequence[int] | None = None,
        sample_weight: ArrayLike | None = None,
        X_val: ArrayLike | None = None,
        y_val: ArrayLike | None = None,
        val_groups: Sequence[int] | None = None,
    ) -> None:
        y_raw = np.asarray(y_train, dtype=float)
        if self.objective == "lambdarank":
            self._validate_lambdarank_labels(y_raw, "y_train")
            if y_val is not None:
                self._validate_lambdarank_labels(np.asarray(y_val, dtype=float), "y_val")

        import lightgbm as lgb

        X = np.asarray(X_train, dtype=float)
        if X.ndim != 2 or len(X) == 0:
            raise ValueError("X_train must be a non-empty 2D array")
        if not self.feature_names:
            self.feature_names = [f"feature_{idx}" for idx in range(X.shape[1])]
        elif len(self.feature_names) != X.shape[1]:
            raise ValueError("feature_names length must match X_train columns")
        self.lightgbm_feature_names_ = safe_feature_names(self.feature_names)

        y = y_raw.astype(int) if self.objective == "lambdarank" else y_raw
        dataset_kwargs: dict[str, Any] = {
            "label": y,
            "feature_name": self.lightgbm_feature_names_,
            "free_raw_data": False,
        }
        if self.objective == "lambdarank":
            if not groups:
                raise ValueError("lambdarank requires groups")
            dataset_kwargs["group"] = list(groups)
        if sample_weight is not None:
            dataset_kwargs["weight"] = np.asarray(sample_weight, dtype=float)
        if self.categorical_feature:
            dataset_kwargs["categorical_feature"] = list(self.categorical_feature)

        train_dataset = lgb.Dataset(X, **dataset_kwargs)
        params = self.params_dict()

        if self.early_stopping_rounds > 0 and X_val is not None and y_val is not None:
            valid_kwargs: dict[str, Any] = {
                "label": np.asarray(y_val, dtype=float).astype(int) if self.objective == "lambdarank" else np.asarray(y_val, dtype=float),
                "free_raw_data": False,
            }
            if self.objective == "lambdarank":
                if not val_groups:
                    raise ValueError("lambdarank validation requires val_groups")
                valid_kwargs["group"] = list(val_groups)
            if self.categorical_feature:
                valid_kwargs["categorical_feature"] = list(self.categorical_feature)
            valid_dataset = lgb.Dataset(np.asarray(X_val, dtype=float), reference=train_dataset, **valid_kwargs)
            self.booster_ = lgb.train(
                params,
                train_dataset,
                num_boost_round=self.num_boost_round,
                valid_sets=[valid_dataset],
                valid_names=["valid"],
                callbacks=[lgb.early_stopping(self.early_stopping_rounds, verbose=False)],
            )
        else:
            self.booster_ = lgb.train(params, train_dataset, num_boost_round=self.num_boost_round)

        self.best_iteration_ = getattr(self.booster_, "best_iteration", None) or None

    def predict(self, X: ArrayLike) -> np.ndarray:
        if self.booster_ is None:
            raise ValueError("LightGbmRankAdapter must be fitted before predict")
        arr = np.asarray(X, dtype=float)
        if self.best_iteration_ is not None:
            try:
                return np.asarray(self.booster_.predict(arr, num_iteration=self.best_iteration_), dtype=float)
            except TypeError:
                pass
        return np.asarray(self.booster_.predict(arr), dtype=float)

    def feature_importances(self) -> list[dict[str, Any]]:
        if self.booster_ is None:
            return []
        pairs = sorted(
            zip(self.feature_names, self.booster_.feature_importance()),
            key=lambda item: (-int(item[1]), item[0]),
        )
        return [{"feature": name, "importance": int(val)} for name, val in pairs]

    def export(self, output_dir: Path, metadata: dict[str, Any]) -> Path:
        if self.booster_ is None:
            raise ValueError("LightGbmRankAdapter must be fitted before export")
        output_dir.mkdir(parents=True, exist_ok=True)
        model_file = str(metadata.get("model_file") or self.default_model_file)
        model_path = output_dir / model_file
        model_path.parent.mkdir(parents=True, exist_ok=True)
        if self.best_iteration_ is None:
            self.booster_.save_model(str(model_path))
        else:
            self.booster_.save_model(str(model_path), num_iteration=self.best_iteration_)
        return model_path

    def _validate_lambdarank_labels(self, values: np.ndarray, name: str) -> None:
        if values.ndim != 1 or values.size == 0 or not np.all(np.isfinite(values)):
            raise ValueError(f"{name} for lambdarank must be a non-empty finite 1D array")
        if np.any(values < 0):
            raise ValueError(f"{name} for lambdarank must be non-negative")
        if np.any(values != np.floor(values)):
            raise ValueError(f"{name} for lambdarank must contain integer-valued labels")
        if float(np.max(values)) > len(self.label_gain) - 1:
            raise ValueError(f"{name} for lambdarank exceeds label_gain range 0..{len(self.label_gain) - 1}")

    @classmethod
    def load(cls, model_path: Path, *, feature_names: Sequence[str] | None = None) -> LightGbmRankAdapter:
        import lightgbm as lgb

        adapter = cls(feature_names=feature_names)
        adapter.booster_ = lgb.Booster(model_file=str(model_path))
        return adapter
