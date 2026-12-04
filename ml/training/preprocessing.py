"""折内预处理组件（特征横截面变换、正交 ICIR 选特征、目标去 Beta 截尾、样本时间/状态加权）。

所有有状态组件均只在训练折内 ``fit``，防止验证日与留出期信息泄漏；
``DayRankPreprocessor`` 与 ``DayZscorePreprocessor`` 的数值口径与 Rust
``src/engine/preprocess.rs`` 严格一致。
"""
from __future__ import annotations

from typing import Protocol, Sequence

import numpy as np
from numpy.typing import ArrayLike

from .base import (
    AllFeaturesSelector,
    DayDemeanWinsorTarget,
    ExpDecayWeighter,
    FoldFeatureSelector,
    IdentityTarget,
    OrthoIcirSelector,
    SampleWeighter,
    TargetTransformer,
    UniformWeighter,
    _average_ranks,
    _day_groups,
)

DEFAULT_ZSCORE_CLIP = 3.0


class FeaturePreprocessor(Protocol):
    mode: str

    def transform(
        self,
        X: ArrayLike,
        *,
        dates: ArrayLike,
        numeric_count: int,
        missing_mask: ArrayLike | None = None,
    ) -> np.ndarray: ...


class NoopPreprocessor:
    mode = "none"

    def transform(
        self,
        X: ArrayLike,
        *,
        dates: ArrayLike,
        numeric_count: int,
        missing_mask: ArrayLike | None = None,
    ) -> np.ndarray:
        return np.array(X, dtype=float, copy=True)


class DayRankPreprocessor:
    """按交易日对数值列做横截面平均秩映射至 ``[-1, 1]``，缺失/单样本/常量置 ``0.0``。"""

    mode = "day_rank"

    def transform(
        self,
        X: ArrayLike,
        *,
        dates: ArrayLike,
        numeric_count: int,
        missing_mask: ArrayLike | None = None,
    ) -> np.ndarray:
        matrix = np.array(X, dtype=float, copy=True)
        if matrix.ndim != 2 or len(matrix) == 0 or numeric_count <= 0:
            return matrix
        cols = min(int(numeric_count), matrix.shape[1])
        mask = _normalize_missing_mask(missing_mask, len(matrix), cols)
        for day_rows in _day_groups(dates, len(matrix)):
            for col in range(cols):
                col_vals = matrix[day_rows, col]
                valid_local = np.isfinite(col_vals) & (~mask[day_rows, col])
                matrix[day_rows, col] = 0.0
                valid_count = int(np.count_nonzero(valid_local))
                if valid_count <= 1:
                    continue
                valid_rows = day_rows[valid_local]
                # _average_ranks returns 1-based average ranks in [1, n]
                avg_rank_0based = _average_ranks(col_vals[valid_local]) - 1.0
                matrix[valid_rows, col] = 2.0 * (avg_rank_0based / float(valid_count - 1)) - 1.0
        return matrix


class DayZscorePreprocessor:
    """按交易日对数值列做横截面总体标准化（``ddof=0``）并截尾，缺失/不足 2 样本/零方差置 ``0.0``。"""

    mode = "day_zscore"

    def __init__(self, clip: float = DEFAULT_ZSCORE_CLIP) -> None:
        if not np.isfinite(clip) or clip <= 0:
            raise ValueError("clip must be positive and finite")
        self.clip = float(clip)

    def transform(
        self,
        X: ArrayLike,
        *,
        dates: ArrayLike,
        numeric_count: int,
        missing_mask: ArrayLike | None = None,
    ) -> np.ndarray:
        matrix = np.array(X, dtype=float, copy=True)
        if matrix.ndim != 2 or len(matrix) == 0 or numeric_count <= 0:
            return matrix
        cols = min(int(numeric_count), matrix.shape[1])
        mask = _normalize_missing_mask(missing_mask, len(matrix), cols)
        for day_rows in _day_groups(dates, len(matrix)):
            for col in range(cols):
                col_vals = matrix[day_rows, col]
                valid_local = np.isfinite(col_vals) & (~mask[day_rows, col])
                matrix[day_rows, col] = 0.0
                valid_count = int(np.count_nonzero(valid_local))
                if valid_count < 2:
                    continue
                valid_vals = col_vals[valid_local]
                mean = float(np.mean(valid_vals))
                std = float(np.std(valid_vals, ddof=0))
                if not np.isfinite(std) or std <= 1e-12:
                    continue
                valid_rows = day_rows[valid_local]
                matrix[valid_rows, col] = np.clip((valid_vals - mean) / std, -self.clip, self.clip)
        return matrix


def _normalize_missing_mask(
    missing_mask: ArrayLike | None, row_count: int, col_count: int
) -> np.ndarray:
    if missing_mask is None:
        return np.zeros((row_count, col_count), dtype=bool)
    mask = np.asarray(missing_mask, dtype=bool)
    if mask.shape != (row_count, col_count):
        raise ValueError(
            f"missing_mask shape {mask.shape} does not match expected {(row_count, col_count)}"
        )
    return mask


def make_feature_preprocessor(mode: str) -> FeaturePreprocessor:
    normalized = (mode or "none").strip()
    if normalized in ("", "none"):
        return NoopPreprocessor()
    if normalized == "day_rank":
        return DayRankPreprocessor()
    if normalized == "day_zscore":
        return DayZscorePreprocessor()
    raise ValueError(f"unsupported feature preprocess mode: {mode}")


class RegimeSimilarityWeighter:
    """时间衰减 × 状态相似度软加权。

    主体锚定近期短窗（指数衰减），并按训练折内标准化后的市场/情绪状态向量距离
    对异构状态样本降权；绝不对远期样本等权缝合。
    """

    def __init__(self, half_life_days: float, similarity_scale: float = 1.0) -> None:
        self._decay = ExpDecayWeighter(half_life_days=half_life_days)
        if not np.isfinite(similarity_scale) or similarity_scale <= 0:
            raise ValueError("similarity_scale must be positive and finite")
        self.half_life_days = float(half_life_days)
        self.similarity_scale = float(similarity_scale)

    def compute_weights(
        self,
        dates: ArrayLike,
        *,
        regime_vectors: ArrayLike | None = None,
        anchor_vector: ArrayLike | None = None,
    ) -> np.ndarray:
        decay = self._decay.compute_weights(dates)
        if regime_vectors is None or len(decay) == 0:
            return decay
        regimes = np.asarray(regime_vectors, dtype=float)
        if regimes.ndim == 1:
            regimes = regimes[:, None]
        if regimes.ndim != 2 or len(regimes) != len(decay):
            raise ValueError("regime_vectors must have the same row count as dates")
        dims = regimes.shape[1]
        if dims == 0:
            return decay

        # Fit standardization on training regime vectors only.
        standardized = np.zeros_like(regimes, dtype=float)
        col_means = np.zeros(dims, dtype=float)
        col_stds = np.ones(dims, dtype=float)
        for col in range(dims):
            finite = np.isfinite(regimes[:, col])
            if not np.any(finite):
                continue
            mean = float(np.mean(regimes[finite, col]))
            std = float(np.std(regimes[finite, col], ddof=0))
            col_means[col] = mean
            if np.isfinite(std) and std > 1e-12:
                col_stds[col] = std
                standardized[finite, col] = (regimes[finite, col] - mean) / std

        if anchor_vector is None:
            latest_rows = _day_groups(dates, len(decay))[-1]
            anchor_std = np.mean(standardized[latest_rows], axis=0)
        else:
            raw_anchor = np.asarray(anchor_vector, dtype=float).reshape(dims)
            anchor_std = np.where(
                np.isfinite(raw_anchor),
                (raw_anchor - col_means) / col_stds,
                0.0,
            )

        diff = standardized - anchor_std[None, :]
        dist_sq = np.mean(diff * diff, axis=1)
        similarity = np.exp(-dist_sq / (2.0 * self.similarity_scale * self.similarity_scale))
        return decay * similarity


__all__ = [
    "AllFeaturesSelector",
    "DEFAULT_ZSCORE_CLIP",
    "DayDemeanWinsorTarget",
    "DayRankPreprocessor",
    "DayZscorePreprocessor",
    "ExpDecayWeighter",
    "FeaturePreprocessor",
    "FoldFeatureSelector",
    "IdentityTarget",
    "NoopPreprocessor",
    "OrthoIcirSelector",
    "RegimeSimilarityWeighter",
    "SampleWeighter",
    "TargetTransformer",
    "UniformWeighter",
    "make_feature_preprocessor",
]
