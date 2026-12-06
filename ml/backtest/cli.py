from __future__ import annotations

import argparse
import json
from pathlib import Path
from typing import Sequence

from .entry_policy import load_daily_context, load_entry_policy
from .score_gate import ScoreEntryGate


def add_parser(subparsers: argparse._SubParsersAction) -> argparse.ArgumentParser:
    parser = subparsers.add_parser("run", description="Run ranked stock signals with AKQuant.")
    parser.add_argument("--signals", type=Path, required=True, help="CSV/JSON/JSONL signal file or daily Rust run directory")
    parser.add_argument("--method", help="select one screening method from a Rust run directory")
    parser.add_argument("--market-data", type=Path, required=True, help="CSV/Parquet OHLCV data or a directory of files")
    parser.add_argument("--output", type=Path, required=True, help="JSON report output path")
    parser.add_argument("--top-n", type=int)
    parser.add_argument("--holding-days", type=int, default=3)
    parser.add_argument(
        "--max-positions",
        type=int,
        default=None,
        help="规则退出固定槽位上限（如 6 或 9），按等权槽位分配仓位并避免蚂蚁仓；默认不限",
    )
    parser.add_argument("--entry-policy", type=Path, help="独立的开仓许可与每日预算 JSON 配置")
    parser.add_argument("--exit-policy", type=Path, help="MA25/放量阳线半线/T+3/KDJ 的退出 JSON 配置，替代固定持有期")
    parser.add_argument("--backtest-end-date", help="规则退出的最后估值日期 YYYY-MM-DD，未退出持仓保留市值")
    parser.add_argument("--daily-context", type=Path, help="信号日环境 CSV，含 date/env 列；可直接使用排名数据集")
    parser.add_argument("--score-policy", type=Path, help="评分开仓门槛 JSON 或模型元数据 JSON")
    parser.add_argument("--min-market-score", type=float)
    parser.add_argument("--blocked-sentiment-phases")
    parser.add_argument("--blocked-environments")
    parser.add_argument("--min-candidates", type=int)
    parser.add_argument("--open-min-score", type=float)
    parser.add_argument("--discard-below-score", type=float)
    parser.add_argument("--capital-allocation", type=float, default=0.99, help="fraction of portfolio equity divided across holding days for daily baskets")
    parser.add_argument("--initial-cash", type=float, default=1_000_000.0)
    parser.add_argument("--commission-rate", type=float, default=0.0003)
    parser.add_argument("--stamp-tax-rate", type=float, default=0.0005)
    parser.add_argument("--transfer-fee-rate", type=float, default=0.00001)
    parser.add_argument("--min-commission", type=float, default=5.0)
    parser.add_argument("--lot-size", type=int, default=100)
    parser.add_argument("--t-plus-one", action=argparse.BooleanOptionalAction, default=True)
    parser.add_argument("--defer-suspended-exit", action=argparse.BooleanOptionalAction, default=False,
                        help="退出日无 K 线时延至首个可交易开盘；默认要求完整成交行情")
    parser.set_defaults(handler=main_from_args)
    return parser


def main_from_args(args: argparse.Namespace) -> int:
    from .akquant_gateway import BacktestConfig, load_market_data, run_akquant_backtest
    from .report import write_report
    from .signal_bundle import load_signal_bundle
    from .rule_exit import load_exit_policy

    score_gate = _resolve_score_gate(args)
    config = BacktestConfig(
        top_n=score_gate.top_n if score_gate is not None else (args.top_n if args.top_n is not None else 3),
        holding_days=args.holding_days,
        capital_allocation=args.capital_allocation,
        initial_cash=args.initial_cash,
        commission_rate=args.commission_rate,
        stamp_tax_rate=args.stamp_tax_rate,
        transfer_fee_rate=args.transfer_fee_rate,
        min_commission=args.min_commission,
        lot_size=args.lot_size,
        t_plus_one=args.t_plus_one,
        defer_suspended_exit=args.defer_suspended_exit,
        max_positions=args.max_positions,
    )
    signals = load_signal_bundle(args.signals, method=args.method)
    entry_policy = load_entry_policy(args.entry_policy) if args.entry_policy else None
    context = load_daily_context(args.daily_context) if args.daily_context else None
    result = run_akquant_backtest(load_market_data(args.market_data), signals, config,
                                 entry_policy=entry_policy, environments=context.environments if context else None,
                                 exit_policy=load_exit_policy(args.exit_policy) if args.exit_policy else None,
                                 end_date=args.backtest_end_date, score_gate=score_gate,
                                 sentiment_phases=context.sentiment_phases if context else None,
                                 market_scores=context.market_scores if context else None)
    report = write_report(result, args.output)
    print(f"wrote {args.output} ({len(report['equity_curve'])} equity points)")
    return 0


def _resolve_score_gate(args: argparse.Namespace) -> ScoreEntryGate | None:
    raw_inline = {
        "min_market_score": getattr(args, "min_market_score", None),
        "blocked_sentiment_phases": getattr(args, "blocked_sentiment_phases", None),
        "blocked_environments": getattr(args, "blocked_environments", None),
        "min_candidates": getattr(args, "min_candidates", None),
        "open_min_score": getattr(args, "open_min_score", None),
        "discard_below_score": getattr(args, "discard_below_score", None),
    }
    inline = dict(raw_inline)
    inline["blocked_sentiment_phases"] = _csv_values(raw_inline["blocked_sentiment_phases"])
    inline["blocked_environments"] = _csv_values(raw_inline["blocked_environments"])
    any_inline = any(value is not None for value in raw_inline.values())
    score_threshold_inline = inline["open_min_score"] is not None or inline["discard_below_score"] is not None
    if getattr(args, "score_policy", None):
        gate = _load_score_gate(args.score_policy)
        if args.top_n is not None and args.top_n != gate.top_n:
            raise ValueError(f"--top-n {args.top_n} conflicts with score policy top_n {gate.top_n}")
        values = gate.to_dict()
        values.update({
            key: inline[key] for key, value in raw_inline.items() if value is not None
        })
        if score_threshold_inline:
            values["score_threshold_enabled"] = True
        if values.get("score_threshold_enabled") is False:
            values.setdefault("open_min_score", -999.0)
            values.setdefault("discard_below_score", -999.0)
        return ScoreEntryGate.from_dict(values)
    if not any_inline:
        return None
    return ScoreEntryGate.from_dict({
        "open_min_score": inline["open_min_score"] if inline["open_min_score"] is not None else -999.0,
        "discard_below_score": inline["discard_below_score"] if inline["discard_below_score"] is not None else -999.0,
        "top_n": args.top_n if args.top_n is not None else 3,
        "blocked_environments": inline["blocked_environments"],
        "blocked_sentiment_phases": inline["blocked_sentiment_phases"],
        "min_candidates": inline["min_candidates"],
        "min_market_score": inline["min_market_score"],
        "score_threshold_enabled": score_threshold_inline,
    })


def _load_score_gate(path: Path) -> ScoreEntryGate:
    raw = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(raw, dict):
        raise ValueError("score policy must be a JSON object")
    if isinstance(raw.get("payload"), dict):
        raw = raw["payload"]
    if "score_entry_policy" in raw:
        policy = raw["score_entry_policy"]
        if not isinstance(policy, dict) or not isinstance(policy.get("gate"), dict):
            raise ValueError("model metadata score_entry_policy must contain a gate object")
        raw = policy["gate"]
    elif "gate" in raw:
        raw = raw["gate"]
    if not isinstance(raw, dict):
        raise ValueError("score policy gate must be a JSON object")
    if raw.get("score_threshold_enabled") is False:
        raw = {
            "open_min_score": -999.0,
            "discard_below_score": -999.0,
            **raw,
        }
    return ScoreEntryGate.from_dict(raw)


def _csv_values(value: str | None) -> tuple[str, ...]:
    return tuple(part.strip() for part in value.split(",") if part.strip()) if value else ()


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="stock-select-ml backtest")
    subparsers = parser.add_subparsers(dest="command")
    add_parser(subparsers)
    args = parser.parse_args(list(argv) if argv is not None else None)
    handler = getattr(args, "handler", None)
    if handler is None:
        parser.print_usage()
        return 2
    return int(handler(args))
