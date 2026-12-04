from __future__ import annotations

from pathlib import Path
from typing import Any, Protocol, Sequence, runtime_checkable

import numpy as np
from numpy.typing import ArrayLike


DEFAULT_MODEL_FORMAT = "lightgbm_text"
DEFAULT_MODEL_FILE = "model.txt"
DEFAULT_MODEL_PREPROCESS = "none"


@runtime_checkable
class RankModelAdapter(Protocol):
    model_format: str

    def fit(
        self, X_train, y_train, *, groups=None, sample_weight=None, X_val=None, y_val=None,
    ) -> None: ...

    def predict(self, X) -> np.ndarray: ...

    def export(self, output_dir: Path, metadata: dict[str, Any]) -> Path: ...


class FoldFeatureSelector(Protocol):
    def fit(
        self,
        X_train: ArrayLike,
        y_train: ArrayLike,
        *,
        dates: ArrayLike | None = None,
        feature_names: Sequence[str] | None = None,
    ) -> None: ...

    def transform_names(self) -> list[str]: ...

    def transform_indices(self) -> list[int]: ...


class TargetTransformer(Protocol):
    def fit(self, y_train: ArrayLike, *, dates: ArrayLike | None = None) -> None: ...

    def transform(self, y: ArrayLike, *, dates: ArrayLike | None = None) -> np.ndarray: ...


class SampleWeighter(Protocol):
    def compute_weights(self, dates: ArrayLike) -> np.ndarray: ...


def _feature_names(count: int, names: Sequence[str] | None) -> list[str]:
    if names is None:
        return [f"feature_{index}" for index in range(count)]
    if len(names) != count:
        raise ValueError("feature_names must match the columns in X_train")
    return list(names)


def _calendar_days(dates: ArrayLike) -> np.ndarray:
    days = np.asarray(dates, dtype="datetime64[D]")
    if days.ndim != 1 or np.isnat(days).any():
        raise ValueError("dates must contain one valid date per row")
    return days


def _day_groups(dates: ArrayLike | None, row_count: int) -> list[np.ndarray]:
    if dates is None:
        raise ValueError("dates are required for day-level preprocessing")
    days = _calendar_days(dates)
    if len(days) != row_count:
        raise ValueError("dates must match the number of rows")
    order = np.argsort(days, kind="stable")
    sorted_days = days[order]
    day_boundaries = np.flatnonzero(sorted_days[1:] != sorted_days[:-1]) + 1
    return np.split(order, day_boundaries) if row_count else []


class AllFeaturesSelector:
    def __init__(self) -> None:
        self._names: list[str] | None = None
        self._indices: list[int] = []

    def fit(
        self,
        X_train: ArrayLike,
        y_train: ArrayLike,
        *,
        dates: ArrayLike | None = None,
        feature_names: Sequence[str] | None = None,
    ) -> None:
        features = np.asarray(X_train)
        if features.ndim != 2:
            raise ValueError("X_train must be a two-dimensional feature matrix")
        self._names = _feature_names(features.shape[1], feature_names)
        self._indices = list(range(features.shape[1]))

    def transform_names(self) -> list[str]:
        if self._names is None:
            raise ValueError("fit must be called before accessing selected features")
        return [self._names[index] for index in self._indices]

    def transform_indices(self) -> list[int]:
        if self._names is None:
            raise ValueError("fit must be called before accessing selected features")
        return list(self._indices)


def _average_ranks(values: np.ndarray) -> np.ndarray:
    _, groups, counts = np.unique(values, return_inverse=True, return_counts=True)
    return (np.cumsum(counts) - (counts - 1) / 2)[groups]


def _correlation(left: np.ndarray, right: np.ndarray, *, rank: bool = False) -> float | None:
    valid = np.isfinite(left) & np.isfinite(right)
    left, right = left[valid], right[valid]
    if len(left) < 2:
        return None
    if rank:
        left, right = _average_ranks(left), _average_ranks(right)
    left, right = left - left.mean(), right - right.mean()
    scale = np.linalg.norm(left) * np.linalg.norm(right)
    if scale == 0:
        return None
    return float(np.clip(np.dot(left, right) / scale, -1.0, 1.0))


class OrthoIcirSelector(AllFeaturesSelector):
    """按训练折日度 Spearman ICIR 排序，再按训练折 Pearson 相关性贪心去冗余。"""

    def __init__(
        self, max_features: int, max_corr: float, min_days: int = 10, bidirectional: bool = True,
    ) -> None:
        super().__init__()
        if max_features < 1 or min_days < 1:
            raise ValueError("max_features and min_days must be positive")
        if not 0 <= max_corr <= 1:
            raise ValueError("max_corr must be between zero and one")
        self.max_features = max_features
        self.max_corr = max_corr
        self.min_days = min_days
        self.bidirectional = bidirectional

    def _icir(self, values: np.ndarray, targets: np.ndarray, groups: list[np.ndarray]) -> float | None:
        daily_ics = [
            ic for rows in groups
            if (ic := _correlation(values[rows], targets[rows], rank=True)) is not None
        ]
        if len(daily_ics) < self.min_days:
            return None
        mean_ic = float(np.mean(daily_ics))
        if self.bidirectional:
            mean_ic = abs(mean_ic)
        if mean_ic <= 0:
            return None
        spread = float(np.std(daily_ics))
        return mean_ic / spread if spread else float("inf")

    def fit(
        self,
        X_train: ArrayLike,
        y_train: ArrayLike,
        *,
        dates: ArrayLike | None = None,
        feature_names: Sequence[str] | None = None,
    ) -> None:
        features = np.asarray(X_train, dtype=float)
        targets = np.asarray(y_train, dtype=float)
        if features.ndim != 2:
            raise ValueError("X_train must be a two-dimensional feature matrix")
        if targets.shape != (len(features),):
            raise ValueError("y_train must match the number of rows in X_train")
        names = _feature_names(features.shape[1], feature_names)
        groups = _day_groups(dates, len(features))
        scores = {}
        for index, values in enumerate(features.T):
            score = self._icir(values, targets, groups)
            if score is not None:
                scores[index] = score
        selected: list[int] = []
        for index in sorted(scores, key=scores.__getitem__, reverse=True):
            if all(
                abs(_correlation(features[:, index], features[:, prior]) or 0.0) <= self.max_corr
                for prior in selected
            ):
                selected.append(index)
                if len(selected) == self.max_features:
                    break
        self._names = names
        self._indices = selected


class IdentityTarget:
    def fit(self, y_train: ArrayLike, *, dates: ArrayLike | None = None) -> None:
        pass

    def transform(self, y: ArrayLike, *, dates: ArrayLike | None = None) -> np.ndarray:
        return np.asarray(y)


class DayDemeanWinsorTarget:
    """按当日均值中心化标签，并使用训练折中心化标签绝对值的分位数截尾。"""

    def __init__(self, winsor_quantile: float = 0.95) -> None:
        if not 0 < winsor_quantile <= 1:
            raise ValueError("winsor_quantile must be greater than zero and at most one")
        self.winsor_quantile = winsor_quantile
        self._limit: float | None = None

    @staticmethod
    def _demean(y: ArrayLike, dates: ArrayLike | None) -> np.ndarray:
        values = np.array(y, dtype=float, copy=True)
        if values.ndim != 1:
            raise ValueError("targets must be one-dimensional")
        for rows in _day_groups(dates, len(values)):
            finite = rows[np.isfinite(values[rows])]
            if len(finite):
                values[finite] -= values[finite].mean()
        return values

    def fit(self, y_train: ArrayLike, *, dates: ArrayLike | None = None) -> None:
        centered = self._demean(y_train, dates)
        finite = centered[np.isfinite(centered)]
        if not len(finite):
            raise ValueError("y_train must contain at least one finite target")
        self._limit = float(np.quantile(np.abs(finite), self.winsor_quantile))

    def transform(self, y: ArrayLike, *, dates: ArrayLike | None = None) -> np.ndarray:
        if self._limit is None:
            raise ValueError("fit must be called before transforming targets")
        return np.clip(self._demean(y, dates), -self._limit, self._limit)


class UniformWeighter:
    def compute_weights(self, dates: ArrayLike) -> np.ndarray:
        return np.ones(len(dates), dtype=float)


class ExpDecayWeighter:
    """按距折内最新日期的自然日天数计算权重，最新日期权重为 1。"""

    def __init__(self, half_life_days: float) -> None:
        if not np.isfinite(half_life_days) or half_life_days <= 0:
            raise ValueError("half_life_days must be positive and finite")
        self.half_life_days = half_life_days

    def compute_weights(self, dates: ArrayLike) -> np.ndarray:
        days = _calendar_days(dates)
        if not len(days):
            return np.ones(0, dtype=float)
        ages = (days.max() - days).astype(float)
        return np.exp2(-ages / self.half_life_days)
