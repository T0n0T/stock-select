"""低自由度线性排序学习器（Ridge / Huber / ICIR 加权），导出零依赖 `linear_json`。"""
from __future__ import annotations

import json
from pathlib import Path
from typing import Any, Sequence

import numpy as np
from numpy.typing import ArrayLike

from ml.training.base import _correlation, _day_groups

LINEAR_JSON_MODEL_FORMAT = "linear_json"
DEFAULT_LINEAR_MODEL_FILE = "weights.json"
SUPPORTED_LINEAR_SOLVERS = {"ridge", "huber", "icir"}


class LinearRankAdapter:
    model_format: str = LINEAR_JSON_MODEL_FORMAT
    default_model_file: str = DEFAULT_LINEAR_MODEL_FILE

    def __init__(
        self,
        *,
        solver: str = "ridge",
        alpha: float = 10.0,
        huber_delta: float = 1.35,
        max_iter: int = 50,
        standardize: bool = False,
        feature_names: Sequence[str] | None = None,
    ) -> None:
        if solver not in SUPPORTED_LINEAR_SOLVERS:
            raise ValueError(f"unsupported linear solver: {solver}")
        if not np.isfinite(alpha) or alpha < 0:
            raise ValueError("alpha must be finite and nonnegative")
        if not np.isfinite(huber_delta) or huber_delta <= 0:
            raise ValueError("huber_delta must be positive and finite")
        self.solver = solver
        self.alpha = float(alpha)
        self.huber_delta = float(huber_delta)
        self.max_iter = int(max_iter)
        self.standardize = bool(standardize)
        self.feature_names: list[str] = list(feature_names) if feature_names is not None else []
        self.intercept_: float = 0.0
        self.weights_: np.ndarray | None = None
        self.feature_means_: np.ndarray | None = None
        self.feature_stds_: np.ndarray | None = None

    def params_dict(self) -> dict[str, Any]:
        return {
            "solver": self.solver,
            "alpha": self.alpha,
            "huber_delta": self.huber_delta,
            "huber_max_iter": self.max_iter,
            "standardize": self.standardize,
        }

    def _fit_standardizer(self, X: np.ndarray, weights: np.ndarray) -> np.ndarray:
        if not self.standardize:
            self.feature_means_ = None
            self.feature_stds_ = None
            return X
        w_sum = float(np.sum(weights))
        means = np.sum(X * weights[:, None], axis=0) / w_sum
        centered = X - means[None, :]
        var = np.sum((centered * centered) * weights[:, None], axis=0) / w_sum
        stds = np.sqrt(np.maximum(var, 0.0))
        stds = np.where(stds > 1e-12, stds, 1.0)
        self.feature_means_ = means
        self.feature_stds_ = stds
        return centered / stds[None, :]

    def _apply_standardizer(self, X: np.ndarray) -> np.ndarray:
        if self.feature_means_ is None or self.feature_stds_ is None:
            return X
        return (X - self.feature_means_[None, :]) / self.feature_stds_[None, :]

    def _solve_weighted_ridge(
        self, X: np.ndarray, y: np.ndarray, sample_weight: np.ndarray
    ) -> tuple[float, np.ndarray]:
        w_sum = float(np.sum(sample_weight))
        x_mean = np.sum(X * sample_weight[:, None], axis=0) / w_sum
        y_mean = float(np.sum(y * sample_weight) / w_sum)
        xc = X - x_mean[None, :]
        yc = y - y_mean
        xtw = xc.T * sample_weight[None, :]
        gram = xtw @ xc
        gram[np.diag_indices_from(gram)] += self.alpha
        rhs = xtw @ yc
        try:
            coef = np.linalg.solve(gram, rhs)
        except np.linalg.LinAlgError:
            coef = np.linalg.pinv(gram) @ rhs
        intercept = float(y_mean - np.dot(x_mean, coef))
        return intercept, np.asarray(coef, dtype=float)

    def _solve_huber(
        self, X: np.ndarray, y: np.ndarray, sample_weight: np.ndarray
    ) -> tuple[float, np.ndarray]:
        intercept, coef = self._solve_weighted_ridge(X, y, sample_weight)
        for _ in range(self.max_iter):
            residuals = y - (intercept + X @ coef)
            abs_res = np.abs(residuals)
            mad = float(np.median(abs_res))
            scale = mad * 1.4826 if mad > 1e-12 else float(np.std(residuals))
            if not np.isfinite(scale) or scale <= 1e-12:
                break
            threshold = self.huber_delta * scale
            huber_w = np.where(abs_res <= threshold, 1.0, threshold / np.maximum(abs_res, 1e-12))
            next_intercept, next_coef = self._solve_weighted_ridge(X, y, sample_weight * huber_w)
            delta = float(np.max(np.abs(next_coef - coef))) + abs(next_intercept - intercept)
            intercept, coef = next_intercept, next_coef
            if delta < 1e-7:
                break
        return intercept, coef

    def _solve_icir(
        self, X: np.ndarray, y: np.ndarray, sample_weight: np.ndarray, dates: ArrayLike | None
    ) -> tuple[float, np.ndarray]:
        n_features = X.shape[1]
        scores = np.zeros(n_features, dtype=float)
        if dates is not None:
            groups = _day_groups(dates, len(X))
            for col in range(n_features):
                daily_ics: list[float] = []
                daily_weights: list[float] = []
                for rows in groups:
                    ic = _correlation(X[rows, col], y[rows], rank=True)
                    if ic is None:
                        continue
                    w_day = float(np.mean(sample_weight[rows]))
                    if w_day <= 0.0:
                        continue
                    daily_ics.append(ic)
                    daily_weights.append(w_day)
                min_ic_days = 1 if len(groups) == 1 else 2
                if len(daily_ics) < min_ic_days:
                    continue
                ics_arr = np.asarray(daily_ics, dtype=float)
                w_arr = np.asarray(daily_weights, dtype=float)
                w_total = float(np.sum(w_arr))
                mean_ic = float(np.sum(ics_arr * w_arr) / w_total)
                var_ic = float(np.sum(w_arr * (ics_arr - mean_ic) ** 2) / w_total)
                std_ic = float(np.sqrt(max(var_ic, 0.0)))
                scores[col] = mean_ic / max(std_ic, 0.05)
        else:
            w_sum = float(np.sum(sample_weight))
            y_mean = float(np.sum(y * sample_weight) / w_sum)
            yc = y - y_mean
            y_norm = float(np.sqrt(np.sum(sample_weight * yc * yc)))
            if y_norm > 1e-12:
                for col in range(n_features):
                    x_col = X[:, col]
                    x_mean = float(np.sum(x_col * sample_weight) / w_sum)
                    xc = x_col - x_mean
                    x_norm = float(np.sqrt(np.sum(sample_weight * xc * xc)))
                    if x_norm > 1e-12:
                        scores[col] = float(np.sum(sample_weight * xc * yc) / (x_norm * y_norm))
        total_abs = float(np.sum(np.abs(scores)))
        if total_abs > 1e-12:
            scores = scores / total_abs
        return 0.0, scores

    def fit(
        self,
        X_train: ArrayLike,
        y_train: ArrayLike,
        *,
        groups: Sequence[int] | None = None,
        sample_weight: ArrayLike | None = None,
        X_val: ArrayLike | None = None,
        y_val: ArrayLike | None = None,
        dates: ArrayLike | None = None,
    ) -> None:
        del groups, X_val, y_val
        X = np.asarray(X_train, dtype=float)
        y = np.asarray(y_train, dtype=float)
        if X.ndim != 2 or len(X) == 0:
            raise ValueError("X_train must be a non-empty 2D array")
        if y.shape != (len(X),):
            raise ValueError("y_train must match X_train row count")
        if not np.all(np.isfinite(y)):
            raise ValueError("y_train must contain only finite values")
        X = np.where(np.isfinite(X), X, 0.0)
        if not self.feature_names:
            self.feature_names = [f"feature_{idx}" for idx in range(X.shape[1])]
        elif len(self.feature_names) != X.shape[1]:
            raise ValueError("feature_names length must match X_train columns")

        if sample_weight is None:
            weights = np.ones(len(X), dtype=float)
        else:
            weights = np.asarray(sample_weight, dtype=float)
            if weights.shape != (len(X),) or np.any(~np.isfinite(weights)) or np.any(weights < 0):
                raise ValueError("sample_weight must be nonnegative finite values matching X_train")
            if float(np.sum(weights)) <= 0:
                raise ValueError("sample_weight sum must be positive")

        X_scaled = self._fit_standardizer(X, weights)
        if self.solver == "ridge":
            intercept, coef = self._solve_weighted_ridge(X_scaled, y, weights)
        elif self.solver == "huber":
            intercept, coef = self._solve_huber(X_scaled, y, weights)
        else:
            intercept, coef = self._solve_icir(X_scaled, y, weights, dates)

        if not np.isfinite(intercept) or not np.all(np.isfinite(coef)):
            raise ValueError("fitted linear model parameters must be finite")

        self.intercept_ = float(intercept)
        self.weights_ = np.asarray(coef, dtype=float)

    def predict(self, X: ArrayLike) -> np.ndarray:
        if self.weights_ is None:
            raise ValueError("LinearRankAdapter must be fitted before predict")
        arr = np.asarray(X, dtype=float)
        if arr.ndim != 2:
            raise ValueError("X must be a 2D array")
        arr = np.where(np.isfinite(arr), arr, 0.0)
        arr = self._apply_standardizer(arr)
        return self.intercept_ + arr @ self.weights_

    def feature_importances(self) -> list[dict[str, Any]]:
        if self.weights_ is None:
            return []
        pairs = sorted(
            zip(self.feature_names, self.weights_.tolist()),
            key=lambda item: (-abs(float(item[1])), item[0]),
        )
        return [{"feature": name, "weight": float(val), "importance": abs(float(val))} for name, val in pairs]

    def export(self, output_dir: Path, metadata: dict[str, Any]) -> Path:
        if self.weights_ is None:
            raise ValueError("LinearRankAdapter must be fitted before export")
        output_dir.mkdir(parents=True, exist_ok=True)
        model_file = str(metadata.get("model_file") or self.default_model_file)
        model_path = output_dir / model_file
        model_path.parent.mkdir(parents=True, exist_ok=True)
        feature_names = list(metadata.get("feature_names") or self.feature_names)
        if len(feature_names) != len(self.weights_):
            raise ValueError("metadata feature_names length must match fitted weights")
        payload: dict[str, Any] = {
            "schema_version": 1,
            "intercept": float(self.intercept_),
            "feature_names": feature_names,
            "weights": [float(v) for v in self.weights_.tolist()],
        }
        if self.feature_means_ is not None and self.feature_stds_ is not None:
            payload["feature_means"] = [float(v) for v in self.feature_means_.tolist()]
            payload["feature_stds"] = [float(v) for v in self.feature_stds_.tolist()]
        model_path.write_text(json.dumps(payload, ensure_ascii=False, indent=2, allow_nan=False), encoding="utf-8")
        return model_path

    @classmethod
    def load(cls, model_path: Path) -> LinearRankAdapter:
        payload = json.loads(model_path.read_text(encoding="utf-8"))
        if payload.get("schema_version") != 1:
            raise ValueError(f"unsupported linear_json schema_version: {payload.get('schema_version')}")
        adapter = cls(feature_names=payload["feature_names"])
        adapter.intercept_ = float(payload["intercept"])
        adapter.weights_ = np.asarray(payload["weights"], dtype=float)
        if "feature_means" in payload and "feature_stds" in payload:
            adapter.standardize = True
            adapter.feature_means_ = np.asarray(payload["feature_means"], dtype=float)
            adapter.feature_stds_ = np.asarray(payload["feature_stds"], dtype=float)
        return adapter
