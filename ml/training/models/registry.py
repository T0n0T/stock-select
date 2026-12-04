"""按 `model_format` 与 `adapter_name` 分发模型加载与构造。"""
from __future__ import annotations

from pathlib import Path
from typing import Any

from ml.training.base import DEFAULT_MODEL_FORMAT, RankModelAdapter

from .lgbm import LightGbmRankAdapter
from .linear import LINEAR_JSON_MODEL_FORMAT, LinearRankAdapter


def load_model_adapter(model_path: Path, metadata: dict[str, Any]) -> RankModelAdapter:
    model_format = str(metadata.get("model_format") or DEFAULT_MODEL_FORMAT)
    if model_format == DEFAULT_MODEL_FORMAT:
        return LightGbmRankAdapter.load(model_path, feature_names=metadata.get("feature_names"))
    if model_format == LINEAR_JSON_MODEL_FORMAT:
        return LinearRankAdapter.load(model_path)
    raise ValueError(f"unsupported model_format: {model_format}")


def create_model_adapter(adapter_name: str, **kwargs: Any) -> RankModelAdapter:
    name = (adapter_name or "lgbm").strip().lower()
    if name in ("lgbm", "lightgbm", "lightgbm_text"):
        return LightGbmRankAdapter(**kwargs)
    if name in ("lgbm_shallow", "shallow_lgbm"):
        return LightGbmRankAdapter.shallow_small_sample(**kwargs)
    if name in ("ridge", "linear_ridge", "linear"):
        return LinearRankAdapter(solver="ridge", **kwargs)
    if name in ("huber", "linear_huber"):
        return LinearRankAdapter(solver="huber", **kwargs)
    if name in ("icir", "linear_icir"):
        return LinearRankAdapter(solver="icir", **kwargs)
    raise ValueError(f"unsupported model adapter: {adapter_name}")
