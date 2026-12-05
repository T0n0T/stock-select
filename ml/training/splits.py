"""面向 A 股快轮动场景的短窗滚动切分与实际退出日因果隔离。"""
from __future__ import annotations

from dataclasses import dataclass
import math
from typing import Any, Collection, Sequence

from .target_utils import as_float


@dataclass(frozen=True)
class SplitFold:
    fold_index: int
    train_dates: tuple[str, ...]
    val_dates: tuple[str, ...]


class RollingWindowSplitter:
    """固定短训练窗 ``W`` + 定期重训步长 ``S`` + 隔离期 ``purge_gap``。"""

    def __init__(
        self,
        *,
        train_window_dates: int,
        step_dates: int,
        purge_gap: int = 0,
        min_val_dates: int = 1,
        expanding: bool = False,
    ) -> None:
        if train_window_dates <= 0 or step_dates <= 0 or min_val_dates <= 0:
            raise ValueError("train_window_dates, step_dates and min_val_dates must be positive")
        if purge_gap < 0:
            raise ValueError("purge_gap must be nonnegative")
        self.train_window_dates = int(train_window_dates)
        self.step_dates = int(step_dates)
        self.purge_gap = int(purge_gap)
        self.min_val_dates = int(min_val_dates)
        self.expanding = bool(expanding)

    def split(self, dates: Sequence[str]) -> list[SplitFold]:
        ordered = sorted({str(day) for day in dates if str(day).strip()})
        folds: list[SplitFold] = []
        val_start = self.train_window_dates + self.purge_gap
        fold_index = 0
        while val_start < len(ordered):
            val_end = min(len(ordered), val_start + self.step_dates)
            val_slice = tuple(ordered[val_start:val_end])
            if len(val_slice) < self.min_val_dates:
                break
            train_end = val_start - self.purge_gap
            train_start = 0 if self.expanding else max(0, train_end - self.train_window_dates)
            train_slice = tuple(ordered[train_start:train_end])
            if len(train_slice) < self.train_window_dates:
                break
            folds.append(SplitFold(fold_index=fold_index, train_dates=train_slice, val_dates=val_slice))
            fold_index += 1
            val_start += self.step_dates
        return folds


def filter_causal_train_rows(
    rows: Sequence[dict[str, Any]],
    train_dates: Collection[str],
    *,
    val_start_date: str | None,
    label_column: str | None = None,
    exit_date_column: str = "exit_date",
) -> list[dict[str, Any]]:
    """严格因果过滤训练行：剔除缺失标签、非训练日、以及实际退出日未严格早于 ``val_start_date`` 的样本。"""
    allowed = set(train_dates)
    has_exit_col = any(str(row.get(exit_date_column) or "").strip() for row in rows)
    result: list[dict[str, Any]] = []
    exit_filter_dropped_rows = False
    for row in rows:
        day = str(row.get("date") or "")
        if day not in allowed:
            continue
        if label_column is not None:
            target = as_float(row.get(label_column))
            if target is None or not math.isfinite(target):
                continue
        if val_start_date is not None and day >= val_start_date:
            continue
        if has_exit_col and val_start_date is not None:
            exit_day = str(row.get(exit_date_column) or "").strip()
            if not exit_day or exit_day >= val_start_date:
                exit_filter_dropped_rows = True
                continue
        result.append(dict(row))
    if label_column == "rank_label_exit" and exit_filter_dropped_rows:
        from .policy_labels import exit_quartile_labels

        by_day: dict[str, list[dict[str, Any]]] = {}
        for row in result:
            by_day.setdefault(str(row.get("date") or ""), []).append(row)
        for day_rows in by_day.values():
            values = {
                str(row.get("code") or ""): value
                for row in day_rows
                if (value := as_float(row.get("exit_net_return"))) is not None
            }
            rebuilt = exit_quartile_labels(values)
            for row in day_rows:
                row["rank_label_exit"] = rebuilt.get(str(row.get("code") or ""), "")
    return result
