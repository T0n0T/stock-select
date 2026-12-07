import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock

from ml.tuning.backtest import (
    latest_oof_signals,
    partition_backtest_dates,
    suggest_portfolio_params,
    training_rows_before,
    optimize_portfolio,
    align_strategy_labels,
)


class BacktestTuningTest(unittest.TestCase):
    def test_training_window_comparison_keeps_identical_oof_dates(self):
        from ml.tuning.backtest import anchored_training_windows
        reference = [(["01", "02", "03", "04"], ["06", "07"]),
                     (["03", "04", "05", "06"], ["08", "09"])]
        shorter = anchored_training_windows(reference, train_date_count=2)
        self.assertEqual(shorter, [(["03", "04"], ["06", "07"]),
                                   (["05", "06"], ["08", "09"])])
        self.assertEqual(reference[0][0], ["01", "02", "03", "04"])
        for count in [0, 5]:
            with self.subTest(count=count), self.assertRaises(ValueError):
                anchored_training_windows(reference, train_date_count=count)

    def test_exit_label_is_fixed_in_search_and_actual_exit_is_purged(self):
        trial=Mock()
        trial.suggest_categorical.side_effect=lambda _name,choices:choices[0]
        trial.suggest_float.side_effect=lambda _name,low,_high,**_kwargs:low
        params=suggest_portfolio_params(trial,holding_days=3,top_n=3,label_column="rank_label_exit")
        self.assertEqual(params["label_column"],"rank_label_exit")
        rows=[{"date":"2026-02-05","code":"A","exit_date":"2026-02-10","exit_net_return":10,"rank_label_exit":3}]
        self.assertEqual(training_rows_before(rows,{"2026-02-05"},"2026-02-10",{},label_column="rank_label_exit"),[])

    def test_default_stamp_tax_matches_current_a_share_rate(self):
        from ml.backtest.akquant_gateway import BacktestConfig
        from ml.cli import build_parser
        self.assertEqual(BacktestConfig().stamp_tax_rate, 0.0005)
        args = build_parser().parse_args(["backtest", "run", "--signals", "signals.csv", "--market-data", "prices.parquet", "--output", "report.json"])
        self.assertEqual(args.stamp_tax_rate, 0.0005)

    def test_partition_reserves_holdout_and_its_label_gap(self):
        dates = [f"2026-01-{day:02d}" for day in range(1, 31)]
        development, holdout = partition_backtest_dates(dates, dates, holding_days=3, holdout_dates=5)
        self.assertEqual(holdout, dates[21:26])
        self.assertEqual(development, dates[:17])
        self.assertLess(dates.index(development[-1]) + 4, dates.index(holdout[0]))

    def test_oof_uses_latest_model_and_ignores_inherited_rank(self):
        rows = [
            {"date": "2026-01-05", "code": "A", "fold": 1, "candidate_score": 99, "model_rank": 1},
            {"date": "2026-01-05", "code": "B", "fold": 1, "candidate_score": 0, "model_rank": 2},
            {"date": "2026-01-05", "code": "A", "fold": 2, "candidate_score": 0, "model_rank": 1},
            {"date": "2026-01-05", "code": "B", "fold": 2, "candidate_score": 2, "model_rank": 2},
        ]
        bundle = latest_oof_signals(rows)
        self.assertEqual([row.code for row in bundle.rows_for_date("2026-01-05")], ["B", "A"])
        self.assertEqual([row.model_rank for row in bundle.rows_for_date("2026-01-05")], [1, 2])

    def test_strategy_horizon_and_training_rounds_stay_fixed(self):
        class Trial:
            def suggest_categorical(self, name, choices):
                self_calls[name] = choices
                return choices[0]

            def suggest_float(self, _name, low, _high, **_kwargs):
                return low

        self_calls = {}
        params = suggest_portfolio_params(Trial(), holding_days=3, top_n=3)
        self.assertEqual(params["label_column"], "rank_label_3d")
        self.assertEqual(params["early_stopping_rounds"], 0)
        self.assertEqual(params["feature_set"], "all")
        self.assertNotIn("label_column", self_calls)
        self.assertNotIn("holding_days", self_calls)
        self.assertNotIn("early_stopping_rounds", self_calls)

    def test_holdout_must_leave_enough_development_dates(self):
        with self.assertRaisesRegex(ValueError, "holdout"):
            partition_backtest_dates(["2026-01-05"], ["2026-01-05"], holding_days=3, holdout_dates=40)

    def test_suspended_stock_label_cannot_cross_validation_boundary(self):
        rows = [
            {"date": "2026-01-05", "code": "A", "ret3": 2, "rank_label_3d": 3},
            {"date": "2026-01-05", "code": "B", "ret3": 10, "rank_label_3d": 3},
            {"date": "2026-01-05", "code": "C", "ret3": 5, "rank_label_3d": 0},
        ]
        ends = {("2026-01-05", "A"): "2026-01-09", ("2026-01-05", "B"): "2026-02-03", ("2026-01-05", "C"): "2026-01-09"}
        safe = training_rows_before(rows, {"2026-01-05"}, "2026-01-12", ends, label_column="rank_label_3d")
        self.assertEqual([row["code"] for row in safe], ["A", "C"])
        # Rank labels are rebuilt using only returns known before validation.
        self.assertEqual(safe[0]["rank_label_3d"], 0)
        self.assertEqual(rows[0]["rank_label_3d"], 3)

    def test_optuna_value_comes_from_portfolio_not_label_diagnostics(self):
        try:
            import optuna
        except ImportError:
            self.skipTest("install tuning extra")
        evaluate = Mock(side_effect=[
            {"backtest_metrics": {"total_return_pct": -2.5}, "rolling_summary": {"rank_ic_ret3": 0.9}},
            {"backtest_metrics": {"total_return_pct": 1.25}, "rolling_summary": {"rank_ic_ret3": -0.9}},
        ])
        with tempfile.TemporaryDirectory() as temporary:
            summary = optimize_portfolio(optuna, evaluate, output_root=Path(temporary),
                max_trials=2, patience=4, seed=17, holding_days=3, top_n=3)
        self.assertEqual(summary["best_score"], 1.25)
        self.assertEqual(summary["best_trial"], 2)
        self.assertEqual(evaluate.call_count, 2)

    def test_cli_accepts_akquant_objective_and_requires_optuna(self):
        from ml.cli import build_parser
        parser = build_parser()
        args = parser.parse_args(["tune", "lgbm-rank", "--strategy", "optuna", "--objective", "akquant", "--market-data", "prices.parquet"])
        self.assertEqual(args.holding_days, 3)
        from ml.tuning.grid import main_from_args
        args.strategy = "grid"
        with self.assertRaisesRegex(ValueError, "optuna"):
            main_from_args(args)

    def test_exit_policy_cannot_be_silently_ignored_by_other_objectives(self):
        from ml.cli import build_parser
        from ml.tuning.grid import main_from_args
        args = build_parser().parse_args(["tune", "lgbm-rank", "--strategy", "optuna", "--exit-policy", "exit.json"])
        with self.assertRaisesRegex(ValueError, "--objective akquant"):
            main_from_args(args)

    def test_labels_use_calendar_holding_days_and_defer_only_untradable_exit(self):
        try:
            import pandas as pd
        except ImportError:
            self.skipTest("install backtest extra")
        dates = pd.bdate_range("2026-01-05", periods=8)
        market = {
            "A": pd.DataFrame({"datetime": dates, "open": [10, 11, 12, 13, 14, 15, 16, 17]}).drop(index=[2, 4]),
            "calendar": pd.DataFrame({"datetime": dates, "open": [1] * 8}),
        }
        rows, ends = align_strategy_labels([{"date": "2026-01-05", "code": "A", "ret3": 999}], market, holding_days=3)
        self.assertAlmostEqual(rows[0]["ret3"], (15 / 11 - 1) * 100)
        self.assertEqual(ends[("2026-01-05", "A")], dates[5].date().isoformat())

    def test_winner_is_selected_before_holdout_evaluation(self):
        from types import SimpleNamespace
        from ml.tuning.backtest import run_akquant_study
        from unittest.mock import patch
        events = []
        with tempfile.TemporaryDirectory() as temporary:
            evaluator = Mock(root=Path(temporary), dataset=Path("dataset.csv"), label_column="rank_label_3d", split_summary={})
            evaluator.evaluate.return_value = {}
            evaluator.evaluate_holdout.side_effect = lambda params, directory, **kwargs: events.append(("holdout", params)) or {}
            winner = {"best_params": {"num_leaves": 5}, "trials": [{"trial": 1}], "best_trial": 1}
            def search(*args, **kwargs):
                events.append(("search", None))
                return dict(winner)
            args = SimpleNamespace(market_data=Path("market.parquet"), holding_days=3, max_trials=2, patience=4, seed=17, top_n=3, method="scm")
            with patch("ml.tuning.backtest.PortfolioEvaluator", return_value=evaluator), patch("ml.tuning.backtest.optimize_portfolio", side_effect=search):
                run_akquant_study(args, Mock())
        self.assertEqual(events[0][0], "search")
        self.assertEqual(events[1], ("holdout", winner["best_params"]))

    def test_fixed_horizon_label_rebuilding_respects_label_scheme(self):
        from collections import Counter
        from ml.dataset.labels import LABEL_SCHEME_EQUAL_QUARTILE, LABEL_SCHEME_LEGACY

        rows = [
            {"date": "2026-01-05", "code": f"S{i:02d}", "ret3": float(i), "rank_label_3d": 0}
            for i in range(20)
        ]
        ends = {("2026-01-05", f"S{i:02d}"): "2026-01-09" for i in range(20)}
        legacy = training_rows_before(rows, {"2026-01-05"}, "2026-01-12", ends, label_column="rank_label_3d")
        equal = training_rows_before(
            rows,
            {"2026-01-05"},
            "2026-01-12",
            ends,
            label_column="rank_label_3d",
            label_scheme=LABEL_SCHEME_EQUAL_QUARTILE,
        )
        self.assertEqual(Counter(row["rank_label_3d"] for row in legacy), {0: 7, 1: 6, 2: 6, 3: 1})
        self.assertEqual(Counter(row["rank_label_3d"] for row in equal), {0: 5, 1: 5, 2: 5, 3: 5})
        with self.assertRaises(ValueError):
            training_rows_before(
                rows,
                {"2026-01-05"},
                "2026-01-12",
                ends,
                label_column="rank_label_3d",
                label_scheme="unknown_scheme",
            )

    def test_align_strategy_labels_and_cli_support_explicit_label_scheme(self):
        from collections import Counter
        from ml.cli import build_parser
        from ml.dataset.labels import LABEL_SCHEME_EQUAL_QUARTILE, LABEL_SCHEME_LEGACY

        parser = build_parser()
        default_args = parser.parse_args(
            ["tune", "lgbm-rank", "--strategy", "optuna", "--objective", "akquant", "--market-data", "prices.parquet"]
        )
        self.assertIsNone(default_args.label_scheme)
        equal_args = parser.parse_args(
            [
                "tune",
                "lgbm-rank",
                "--strategy",
                "optuna",
                "--objective",
                "akquant",
                "--market-data",
                "prices.parquet",
                "--label-scheme",
                LABEL_SCHEME_EQUAL_QUARTILE,
            ]
        )
        self.assertEqual(equal_args.label_scheme, LABEL_SCHEME_EQUAL_QUARTILE)

        try:
            import pandas as pd
        except ImportError:
            self.skipTest("install backtest extra")
        dates = pd.bdate_range("2026-01-05", periods=8)
        market = {
            f"S{i:02d}": pd.DataFrame({"datetime": dates, "open": [10.0, 10.0, 10.0, 10.0, 10.0, 10.0 + i, 10.0, 10.0]})
            for i in range(20)
        }
        base_rows = [{"date": "2026-01-05", "code": f"S{i:02d}"} for i in range(20)]
        legacy_rows, _ = align_strategy_labels(base_rows, market, holding_days=3)
        equal_rows, _ = align_strategy_labels(
            base_rows, market, holding_days=3, label_scheme=LABEL_SCHEME_EQUAL_QUARTILE
        )
        self.assertEqual(Counter(row["rank_label_3d"] for row in legacy_rows), {0: 7, 1: 6, 2: 6, 3: 1})
        self.assertEqual(Counter(row["rank_label_3d"] for row in equal_rows), {0: 5, 1: 5, 2: 5, 3: 5})

    def test_grid_optuna_and_train_and_report_apply_explicit_label_scheme(self):
        import csv
        import json
        import types
        from collections import Counter
        from unittest.mock import patch
        from ml.cli import main as ml_main
        from ml.dataset.labels import LABEL_SCHEME_EQUAL_QUARTILE, LABEL_SCHEME_LEGACY, ForwardLabelBuilder
        from ml.training import train_lgbm_rank

        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            dataset = root / "rank_dataset.csv"
            rows = []
            for day in range(1, 9):
                day_str = f"2026-01-{day:02d}"
                for idx in range(20):
                    rows.append({
                        "date": day_str,
                        "code": f"{idx + 1:06d}.SZ",
                        "env": "strong",
                        "close_to_ma25_pct": f"{idx * 0.5:.4f}",
                        "ret3": f"{float(idx):.4f}",
                        "ret5": f"{float(idx):.4f}",
                        "ret10": f"{float(idx):.4f}",
                    })
            legacy_rows = ForwardLabelBuilder.add_day_relative_labels(rows, label_scheme=LABEL_SCHEME_LEGACY)
            with dataset.open("w", encoding="utf-8", newline="") as handle:
                writer = csv.DictWriter(handle, fieldnames=list(legacy_rows[0]))
                writer.writeheader()
                writer.writerows(legacy_rows)

            captured: list[list[dict[str, object]]] = []

            def fake_train_model_result(train_rows, test_rows, **kwargs):
                captured.append(list(train_rows))
                return types.SimpleNamespace(
                    model=None,
                    train_scored=[{**row, "model_score": 0.0} for row in train_rows],
                    test_scored=[{**row, "model_score": 0.0} for row in test_rows],
                    feature_count=1,
                    feature_names=["close_to_ma25_pct"],
                    lightgbm_feature_names=["close_to_ma25_pct"],
                    category_levels={},
                    categorical_code_maps={},
                    top_features=[],
                    best_iteration=1,
                )

            with patch.object(train_lgbm_rank, "train_model_result", side_effect=fake_train_model_result):
                default_report = train_lgbm_rank.train_and_report(
                    dataset,
                    root / "out_default",
                    test_ratio=0.25,
                    method="pbm",
                    feature_set="raw_numeric",
                    label_column="rank_label_3d",
                    purge_gap=0,
                    rf_diagnostics=False,
                    label_scheme=None,
                )
                equal_report = train_lgbm_rank.train_and_report(
                    dataset,
                    root / "out_equal",
                    test_ratio=0.25,
                    method="pbm",
                    feature_set="raw_numeric",
                    label_column="rank_label_3d",
                    purge_gap=0,
                    rf_diagnostics=False,
                    label_scheme=LABEL_SCHEME_EQUAL_QUARTILE,
                )

            first_day_default = [row for row in captured[0] if row["date"] == "2026-01-01"]
            first_day_equal = [row for row in captured[1] if row["date"] == "2026-01-01"]
            self.assertEqual(Counter(int(row["rank_label_3d"]) for row in first_day_default), {0: 7, 1: 6, 2: 6, 3: 1})
            self.assertEqual(Counter(int(row["rank_label_3d"]) for row in first_day_equal), {0: 5, 1: 5, 2: 5, 3: 5})
            self.assertIsNone(default_report["label_scheme"])
            self.assertEqual(equal_report["label_scheme"], LABEL_SCHEME_EQUAL_QUARTILE)

            # Missing ret3 must fail loudly rather than silently wiping labels
            missing_ret_dataset = root / "missing_ret.csv"
            with missing_ret_dataset.open("w", encoding="utf-8", newline="") as handle:
                writer = csv.DictWriter(handle, fieldnames=["date", "code", "close_to_ma25_pct", "rank_label_3d"])
                writer.writeheader()
                for row in legacy_rows:
                    writer.writerow({k: row[k] for k in ("date", "code", "close_to_ma25_pct", "rank_label_3d")})
            with self.assertRaisesRegex(ValueError, "ret3"):
                train_lgbm_rank.train_and_report(
                    missing_ret_dataset,
                    root / "out_missing",
                    test_ratio=0.25,
                    method="pbm",
                    feature_set="raw_numeric",
                    label_column="rank_label_3d",
                    purge_gap=0,
                    rf_diagnostics=False,
                    label_scheme=LABEL_SCHEME_EQUAL_QUARTILE,
                )

            # Grid CLI forwards --label-scheme and records it in tuning_summary.json
            grid_calls: list[dict[str, object]] = []
            dummy_report = {"metrics": {"test": {"top3_ret3_le_0_rate": 0.0}}, "rolling_summary": {"test_avg": {}}}

            def capture_grid(_dataset, _out_dir, **kwargs):
                grid_calls.append(kwargs)
                return dummy_report

            grid_out = root / "grid_out"
            with patch.object(train_lgbm_rank, "train_and_report", side_effect=capture_grid):
                rc = ml_main([
                    "tune", "lgbm-rank", "--strategy", "grid", "--method", "pbm",
                    "--dataset", str(dataset), "--output-root", str(grid_out),
                    "--max-trials", "1", "--skip-rf-diagnostics",
                    "--label-scheme", LABEL_SCHEME_EQUAL_QUARTILE,
                ])
            self.assertEqual(rc, 0)
            self.assertEqual(grid_calls[0]["label_scheme"], LABEL_SCHEME_EQUAL_QUARTILE)
            grid_summary = json.loads((grid_out / "tuning_summary.json").read_text(encoding="utf-8"))
            self.assertEqual(grid_summary["label_scheme"], LABEL_SCHEME_EQUAL_QUARTILE)

            # Plain Optuna CLI (objective=default) also forwards --label-scheme and records it
            optuna_calls: list[dict[str, object]] = []

            def capture_optuna(_dataset, _out_dir, **kwargs):
                optuna_calls.append(kwargs)
                return dummy_report

            class _FakeTrial:
                number = 0
                params: dict[str, object] = {}

                def suggest_categorical(self, name, choices):
                    value = choices[0]
                    self.params[name] = value
                    return value

                def suggest_float(self, name, low, high, **kwargs):
                    self.params[name] = low
                    return low

                def set_user_attr(self, _name, _value):
                    pass

            class _FakeStudy:
                study_name = "test"
                best_trial = None
                best_value = 0.0
                best_params: dict[str, object] = {}

                def optimize(self, fn, n_trials):
                    trial = _FakeTrial()
                    self.best_value = fn(trial)
                    self.best_trial = trial
                    self.best_params = dict(trial.params)

            fake_optuna = types.SimpleNamespace(
                __version__="3.0.0",
                samplers=types.SimpleNamespace(TPESampler=lambda seed=None: object()),
                create_study=lambda **_kwargs: _FakeStudy(),
            )
            optuna_out = root / "optuna_out"
            with (
                patch("ml.tuning.optuna_search.require_optuna", return_value=fake_optuna),
                patch.object(train_lgbm_rank, "train_and_report", side_effect=capture_optuna),
            ):
                rc = ml_main([
                    "tune", "lgbm-rank", "--strategy", "optuna", "--objective", "default",
                    "--method", "pbm", "--dataset", str(dataset), "--output-root", str(optuna_out),
                    "--max-trials", "1", "--skip-rf-diagnostics",
                    "--label-scheme", LABEL_SCHEME_EQUAL_QUARTILE,
                ])
            self.assertEqual(rc, 0)
            self.assertEqual(optuna_calls[0]["label_scheme"], LABEL_SCHEME_EQUAL_QUARTILE)
            optuna_summary = json.loads((optuna_out / "tuning_summary.json").read_text(encoding="utf-8"))
            self.assertEqual(optuna_summary["label_scheme"], LABEL_SCHEME_EQUAL_QUARTILE)
