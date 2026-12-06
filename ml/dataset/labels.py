from __future__ import annotations

import math
from collections import defaultdict
from typing import Any, Sequence

from ml.policy.rule_exit import ExitMarket, ExitPolicyConfig


LABEL_SCHEME_LEGACY = "legacy_35_65_95"
LABEL_SCHEME_EQUAL_QUARTILE = "equal_quartile_v1"
LABEL_SCHEMES = (LABEL_SCHEME_LEGACY, LABEL_SCHEME_EQUAL_QUARTILE)
EXIT_LABEL_COLUMNS = (
    "exit_label_status",
    "exit_return",
    "exit_net_return",
    "rank_label_exit",
    "exit_date",
    "exit_reason",
    "exit_entry_date",
    "exit_holding_sessions",
)


def _validate_label_scheme(label_scheme: str) -> None:
    if label_scheme not in LABEL_SCHEMES:
        raise ValueError(f"Unknown label scheme: {label_scheme!r}")


def as_float(value: Any) -> float | None:
    if value is None or value == "":
        return None
    try:
        parsed = float(value)
    except (TypeError, ValueError):
        return None
    if math.isnan(parsed):
        return None
    return parsed


def round4(value: float | None) -> float | None:
    return None if value is None else round(value, 4)


def pct_change(current: float | None, base: float | None) -> float | None:
    if current is None or base is None or base == 0.0:
        return None
    return (current / base - 1.0) * 100.0


def median(values: Sequence[float]) -> float | None:
    if not values:
        return None
    ordered = sorted(values)
    mid = len(ordered) // 2
    if len(ordered) % 2:
        return ordered[mid]
    return (ordered[mid - 1] + ordered[mid]) / 2.0


def exit_quartile_labels(values: dict[str, float]) -> dict[str, int]:
    """Assign four return buckets while keeping equal returns together."""
    ordered = sorted(values.items(), key=lambda item: (item[1], item[0]))
    output: dict[str, int] = {}
    index, count = 0, len(ordered)
    while index < count:
        end = index + 1
        while end < count and ordered[end][1] == ordered[index][1]:
            end += 1
        bucket = min(3, int(((index + end - 1) / 2) * 4 / count))
        for code, _ in ordered[index:end]:
            output[code] = bucket
        index = end
    return output


def build_exit_market(
    price_rows_by_symbol: dict[str, list[dict[str, Any]]],
    config: ExitPolicyConfig | None = None,
) -> ExitMarket:
    """Convert qfq loader rows into the shared rule-exit market state machine."""
    import pandas as pd

    market: dict[str, Any] = {}
    for symbol, rows in price_rows_by_symbol.items():
        valid_rows: list[dict[str, Any]] = []
        for raw in rows:
            values = {
                "datetime": raw.get("trade_date"),
                "open": as_float(raw.get("open")),
                "high": as_float(raw.get("high")),
                "low": as_float(raw.get("low")),
                "close": as_float(raw.get("close")),
                "volume": as_float(raw.get("vol", raw.get("volume"))),
            }
            numeric_values = [values[column] for column in ("open", "high", "low", "close", "volume")]
            if not values["datetime"] or any(value is None or not math.isfinite(value) for value in numeric_values):
                continue
            parsed = pd.to_datetime(values["datetime"], errors="coerce")
            if pd.isna(parsed):
                continue
            values["datetime"] = parsed
            valid_rows.append(values)
        if valid_rows:
            market[str(symbol)] = pd.DataFrame(valid_rows)
    return ExitMarket(market, config or ExitPolicyConfig())


def align_exit_labels(
    rows: Sequence[dict[str, Any]],
    market: ExitMarket,
    *,
    commission_rate: float = 0.0003,
    stamp_tax_rate: float = 0.0005,
    transfer_fee_rate: float = 0.00001,
) -> tuple[list[dict[str, Any]], dict[tuple[str, str], str]]:
    """Attach shared rule-exit outcomes and rebuild per-day exit return ranks."""
    output: list[dict[str, Any]] = []
    ends: dict[tuple[str, str], str] = {}
    for original in rows:
        row = dict(original)
        for column in EXIT_LABEL_COLUMNS:
            row[column] = ""
        day, code = str(row["date"]), str(row["code"])
        outcome = market.outcome(code, day)
        row["exit_label_status"] = outcome["status"]
        if outcome["status"] == "closed":
            row.update(
                exit_return=outcome["return_pct"],
                exit_date=outcome["exit_date"],
                exit_reason=outcome["exit_reason"],
                exit_entry_date=outcome["entry_date"],
                exit_holding_sessions=outcome["holding_sessions"],
            )
            row["exit_net_return"] = (
                outcome["exit_price"] * (1 - commission_rate - stamp_tax_rate - transfer_fee_rate)
                / (outcome["entry_price"] * (1 + commission_rate + transfer_fee_rate))
                - 1
            ) * 100
            ends[(day, code)] = outcome["exit_date"]
        output.append(row)

    groups: dict[str, list[dict[str, Any]]] = defaultdict(list)
    for row in output:
        groups[str(row["date"])].append(row)
    for group in groups.values():
        values = {
            str(row["code"]): value
            for row in group
            if (value := as_float(row.get("exit_net_return"))) is not None
        }
        labels = exit_quartile_labels(values)
        for row in group:
            row["rank_label_exit"] = labels.get(str(row["code"]), "")
    return output, ends


class ForwardLabelBuilder:
    """Compute forward returns and assign day-relative labels."""

    @classmethod
    def compute_forward_labels(
        cls, price_rows: Sequence[dict[str, Any]], pick_date: str,
    ) -> dict[str, float | None]:
        history = sorted(price_rows, key=lambda row: str(row.get("trade_date")))
        if any(row.get("price_basis") != "qfq" for row in history):
            raise ValueError("Forward labels require an explicit qfq price basis.")
        current = [row for row in history if str(row.get("trade_date")) <= pick_date]
        if not current:
            return {
                "ret3": None,
                "ret5": None,
                "ret10": None,
                "ret_t1_open_to_t3_close": None,
                "max_drawdown_5d": None,
            }
        future = [row for row in history if str(row.get("trade_date")) > pick_date]
        entry_open = as_float(future[0].get("open")) if future else None
        if entry_open is None or entry_open == 0.0:
            return {
                "ret3": None,
                "ret5": None,
                "ret10": None,
                "ret_t1_open_to_t3_close": None,
                "max_drawdown_5d": None,
            }

        def ret_at(holding_days: int) -> float | None:
            exit_index = holding_days
            if len(future) <= exit_index:
                return None
            exit_open = as_float(future[exit_index].get("open"))
            return round4(pct_change(exit_open, entry_open))

        lows = [as_float(row.get("low")) for row in future[:5]]
        valid_lows = [value for value in lows if value is not None]
        drawdown = round4(pct_change(min(valid_lows), entry_open)) if valid_lows else None
        return {
            "ret3": ret_at(3),
            "ret5": ret_at(5),
            "ret10": ret_at(10),
            "ret_t1_open_to_t3_close": cls.compute_t1_open_to_t3_close_return(history, pick_date),
            "max_drawdown_5d": drawdown,
        }

    @staticmethod
    def compute_t1_open_to_t3_close_return(
        price_rows: Sequence[dict[str, Any]], pick_date: str,
    ) -> float | None:
        future = [
            row
            for row in sorted(price_rows, key=lambda item: str(item.get("trade_date")))
            if str(row.get("trade_date")) > pick_date
        ]
        if len(future) < 3:
            return None
        entry_open = as_float(future[0].get("open"))
        exit_close = as_float(future[2].get("close"))
        return round4(pct_change(exit_close, entry_open))

    @staticmethod
    def quartile_labels(
        values_by_code: dict[str, float], *, label_scheme: str = LABEL_SCHEME_LEGACY,
    ) -> dict[str, int]:
        """Assign labels by ascending return, breaking ties by stock code."""
        _validate_label_scheme(label_scheme)
        ordered = sorted(values_by_code.items(), key=lambda item: (item[1], item[0]))
        count = len(ordered)
        if count == 0:
            return {}
        if label_scheme == LABEL_SCHEME_EQUAL_QUARTILE:
            return {code: index * 4 // count for index, (code, _) in enumerate(ordered)}
        if count == 1:
            return {ordered[0][0]: 3}
        return {code: int(index * 3 / (count - 1)) for index, (code, _) in enumerate(ordered)}

    @classmethod
    def add_day_relative_labels(
        cls, rows: Sequence[dict[str, Any]], *, label_scheme: str = LABEL_SCHEME_LEGACY,
    ) -> list[dict[str, Any]]:
        _validate_label_scheme(label_scheme)
        by_date: dict[str, list[dict[str, Any]]] = defaultdict(list)
        for row in rows:
            by_date[str(row.get("date"))].append(dict(row))

        output: list[dict[str, Any]] = []
        for _pick_date, day_rows in sorted(by_date.items()):
            valid_ret3 = [as_float(row.get("ret3")) for row in day_rows]
            valid_ret3 = [value for value in valid_ret3 if value is not None]
            valid_ret5 = [as_float(row.get("ret5")) for row in day_rows]
            valid_ret5 = [value for value in valid_ret5 if value is not None]
            ret3_median = median(valid_ret3)
            ret5_median = median(valid_ret5)
            ret3_labels = cls.quartile_labels(
                {
                    str(row["code"]): ret3 for row in day_rows
                    if (ret3 := as_float(row.get("ret3"))) is not None
                },
                label_scheme=label_scheme,
            )
            ret5_labels = cls.quartile_labels(
                {
                    str(row["code"]): ret5 for row in day_rows
                    if (ret5 := as_float(row.get("ret5"))) is not None
                },
                label_scheme=label_scheme,
            )
            ret10_labels = cls.quartile_labels(
                {
                    str(row["code"]): ret10 for row in day_rows
                    if (ret10 := as_float(row.get("ret10"))) is not None
                },
                label_scheme=label_scheme,
            )

            for row in day_rows:
                ret3 = as_float(row.get("ret3"))
                ret5 = as_float(row.get("ret5"))
                row["win3_vs_day_median"] = "" if ret3 is None or ret3_median is None else int(ret3 > ret3_median)
                row["win5_vs_day_median"] = "" if ret5 is None or ret5_median is None else int(ret5 > ret5_median)
                row["rank_label_3d"] = ret3_labels.get(str(row.get("code")), "")
                row["rank_label_5d"] = ret5_labels.get(str(row.get("code")), "")
                row["rank_label_10d"] = ret10_labels.get(str(row.get("code")), "")
                output.append(row)
        return output


compute_forward_labels = ForwardLabelBuilder.compute_forward_labels
compute_t1_open_to_t3_close_return = ForwardLabelBuilder.compute_t1_open_to_t3_close_return
quartile_labels = ForwardLabelBuilder.quartile_labels
add_day_relative_labels = ForwardLabelBuilder.add_day_relative_labels
