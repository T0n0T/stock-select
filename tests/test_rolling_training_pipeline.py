from __future__ import annotations

import csv
import json
import tempfile
import unittest
from pathlib import Path

import numpy as np

from ml.backtest.score_gate import ScoreEntryGate, filter_score_signals, validate_bound_score_policy
from ml.backtest.signal_bundle import SignalBundle, SignalRow


def _synthetic_dataset(n_days: int = 30, per_day: int = 8) -> list[dict[str, object]]:
    rng = np.random.default_rng(42)
    rows: list[dict[str, object]] = []
    # Build deterministic trading days across 2 months
    days = [f"2026-08-{d:02d}" for d in range(1, 21)] + [f"2026-09-{d:02d}" for d in range(1, n_days - 19)]
    for day_idx, day in enumerate(days):
        exit_idx = min(day_idx + 2, len(days) - 1)
        exit_day = days[exit_idx]
        day_beta = 0.03 * np.sin(day_idx / 3.0)
        for stock_idx in range(per_day):
            signal = float(rng.normal())
            noise = float(rng.normal())
            ret = day_beta + 0.02 * signal + 0.004 * noise
            rows.append(
                {
                    "date": day,
                    "code": f"{stock_idx + 1:06d}.SZ",
                    "exit_date": exit_day,
                    "exit_net_return": f"{ret:.6f}",
                    "f_signal": f"{signal:.6f}",
                    "f_dup": f"{signal * 1.01:.6f}",
                    "f_noise": f"{noise:.6f}",
                    "market_up_ratio": f"{0.5 + 0.2 * np.sin(day_idx / 4.0):.4f}",
                    "env": "strong" if day_idx % 2 == 0 else "neutral",
                    "sentiment_phase": "launch" if day_idx % 3 == 0 else ("ebb" if day_idx % 3 == 1 else "diffuse"),
                }
            )
    return rows


class RollingTrainingPipelineTest(unittest.TestCase):
    def test_causal_filter_without_exit_date_stops_at_validation_start(self):
        from ml.training.splits import filter_causal_train_rows

        rows = [
            {"date": "2026-08-01", "code": "A", "y": 1},
            {"date": "2026-08-02", "code": "B", "y": 2},
        ]
        safe = filter_causal_train_rows(
            rows,
            {"2026-08-01", "2026-08-02"},
            val_start_date="2026-08-02",
            label_column="y",
        )
        self.assertEqual([row["code"] for row in safe], ["A"])

    def test_causal_filter_rebuilds_exit_quartiles_after_exit_date_drops_rows(self):
        from ml.training.splits import filter_causal_train_rows

        rows = [
            {"date": "2026-08-01", "code": "A", "exit_date": "2026-08-05", "exit_net_return": 10, "rank_label_exit": 3},
            {"date": "2026-08-01", "code": "B", "exit_date": "2026-08-06", "exit_net_return": 20, "rank_label_exit": 3},
            {"date": "2026-08-01", "code": "C", "exit_date": "2026-08-07", "exit_net_return": 30, "rank_label_exit": 3},
            {"date": "2026-08-01", "code": "D", "exit_date": "2026-08-10", "exit_net_return": 100, "rank_label_exit": 3},
        ]
        safe = filter_causal_train_rows(
            rows, {"2026-08-01"}, val_start_date="2026-08-08", label_column="rank_label_exit",
        )
        self.assertEqual([row["rank_label_exit"] for row in safe], [0, 1, 2])
        self.assertEqual(rows[0]["rank_label_exit"], 3)

    def test_production_as_of_date_truncates_before_window_and_purge(self):
        from ml.training.pipeline import RollingTrainingPipeline, TrainingRecipe

        rows = [
            {
                "date": f"2026-08-{day:02d}",
                "code": "000001.SZ",
                "method": "pbm",
                "close_to_ma25_pct": str(day),
                "y": str(day / 10),
            }
            for day in range(1, 11)
        ]
        recipe = TrainingRecipe(
            adapter_name="ridge", adapter_params={}, label_column="y", target_transform="identity",
            preprocess="none", train_window_dates=4, purge_gap=2, expanding=False,
        )
        pipeline = RollingTrainingPipeline(recipe)
        with tempfile.TemporaryDirectory() as temp_dir:
            pipeline.fit_production_model(
                rows, numeric_columns=["close_to_ma25_pct"], categorical_columns=[], output_dir=Path(temp_dir),
                as_of_date="2026-08-09",
            )
            metadata = json.loads((Path(temp_dir) / "model_metadata.json").read_text())
            self.assertEqual(metadata["train_start"], "2026-08-03")
            self.assertEqual(metadata["train_end"], "2026-08-06")

    def test_group_breakdown_does_not_backfill_missing_top_label(self):
        from ml.training.pipeline import _group_breakdown

        result = _group_breakdown(
            {"bucket": {"2026-08-01": [
                {"code": "A", "candidate_score": 3.0, "y": ""},
                {"code": "B", "candidate_score": 2.0, "y": "1"},
                {"code": "C", "candidate_score": 1.0, "y": "2"},
                {"code": "D", "candidate_score": 0.0, "y": "3"},
            ]}},
            {"2026-08-01": 0.5}, "y", top_k=3,
        )
        self.assertEqual(result["bucket"]["top3_mean"], 1.5)

    def test_adapter_auto_objective_and_lambdarank_validation(self):
        from ml.training.pipeline import TrainingRecipe

        recipe = TrainingRecipe(adapter_name="lgbm", target_transform="day_demean_winsor")
        self.assertEqual(recipe.effective_adapter_params()["objective"], "regression")
        with self.assertRaises(ValueError):
            TrainingRecipe(
                adapter_name="lgbm", target_transform="day_demean_winsor",
                objective="lambdarank", label_column="rank_label_exit",
            )

    def test_lgbm_auto_objective_uses_regression_for_transformed_target(self):
        from ml.training.pipeline import TrainingRecipe

        recipe = TrainingRecipe(adapter_name="lgbm", target_transform="day_demean_winsor")
        self.assertEqual(recipe.effective_adapter_params()["objective"], "regression")
        with self.assertRaises(ValueError):
            TrainingRecipe(
                adapter_name="lgbm", target_transform="day_demean_winsor",
                adapter_params={"objective": "lambdarank"},
            )

    def test_rolling_window_splitter_and_causal_exit_date_isolation(self):
        from ml.training.splits import RollingWindowSplitter, filter_causal_train_rows

        dates = [f"2026-08-{d:02d}" for d in range(1, 26)]
        splitter = RollingWindowSplitter(train_window_dates=10, step_dates=5, purge_gap=2)
        folds = splitter.split(dates)
        self.assertGreaterEqual(len(folds), 2)
        for fold in folds:
            self.assertEqual(len(fold.train_dates), 10)
            self.assertLess(fold.train_dates[-1], fold.val_dates[0])
            # Purge gap ensures at least 2 calendar slots between train end and val start
            train_end_idx = dates.index(fold.train_dates[-1])
            val_start_idx = dates.index(fold.val_dates[0])
            self.assertGreaterEqual(val_start_idx - train_end_idx - 1, 2)

        rows = [
            {"date": "2026-08-05", "code": "A", "exit_date": "2026-08-10", "exit_net_return": "0.02"},
            {"date": "2026-08-09", "code": "B", "exit_date": "2026-08-13", "exit_net_return": "0.05"},
            {"date": "2026-08-10", "code": "C", "exit_date": "2026-08-15", "exit_net_return": "0.08"},
            {"date": "2026-08-08", "code": "D", "exit_date": "", "exit_net_return": "0.01"},
        ]
        safe = filter_causal_train_rows(
            rows,
            {"2026-08-05", "2026-08-08", "2026-08-09", "2026-08-10"},
            val_start_date="2026-08-13",
            label_column="exit_net_return",
        )
        # Only A exited strictly before 2026-08-13; B exited ON 2026-08-13, C after, D missing exit_date.
        self.assertEqual([r["code"] for r in safe], ["A"])

    def test_rolling_pipeline_is_strictly_leak_free_and_produces_oof_and_model_artifacts(self):
        from ml.training.pipeline import RollingTrainingPipeline, TrainingRecipe

        rows = _synthetic_dataset(n_days=30, per_day=8)
        recipe = TrainingRecipe(
            adapter_name="ridge",
            adapter_params={"alpha": 2.0},
            label_column="exit_net_return",
            preprocess="day_zscore",
            selector="ortho_icir",
            max_features=2,
            max_corr=0.85,
            min_days=4,
            target_transform="day_demean_winsor",
            winsor_quantile=0.95,
            weighter="exp_decay",
            half_life_days=10.0,
            train_window_dates=12,
            step_dates=5,
            purge_gap=2,
        )
        pipeline = RollingTrainingPipeline(recipe)
        result = pipeline.run_rolling_oof(
            rows,
            numeric_columns=["f_signal", "f_dup", "f_noise"],
            categorical_columns=[],
        )
        self.assertGreaterEqual(len(result.fold_summaries), 2)
        self.assertGreater(len(result.oof_rows), 0)
        self.assertGreater(len(result.signal_bundle.dates), 0)
        self.assertTrue(result.monthly_summary)
        # Signal dominates noise -> positive OOF RankIC
        self.assertGreater(result.overall_mean_rank_ic, 0.3)

        # Leak-free check: corrupting validation-fold labels must not change OOF predictions!
        corrupted = [dict(r) for r in rows]
        val_dates = set(result.signal_bundle.dates)
        for row in corrupted:
            if row["date"] in val_dates:
                row["exit_net_return"] = "-99.0" if row["code"] == "000001.SZ" else "99.0"
        corrupted_result = pipeline.run_rolling_oof(
            corrupted,
            numeric_columns=["f_signal", "f_dup", "f_noise"],
            categorical_columns=[],
        )
        # First fold's OOF predictions depend strictly on earlier train_dates not in val_dates.
        first_fold_dates = set(result.fold_summaries[0]["val_dates"])
        orig_scores = [
            r["candidate_score"] for r in result.oof_rows if r["date"] in first_fold_dates
        ]
        corr_scores = [
            r["candidate_score"] for r in corrupted_result.oof_rows if r["date"] in first_fold_dates
        ]
        np.testing.assert_allclose(orig_scores, corr_scores, atol=1e-12)

        prod_rows = [
            {
                **row,
                "close_to_ma25_pct": row["f_signal"],
                "volume_to_ma5_ratio": row["f_dup"],
                "ma25_slope_5d_pct": row["f_noise"],
            }
            for row in rows
        ]
        with tempfile.TemporaryDirectory() as temp_dir:
            out_dir = Path(temp_dir) / "prod_model"
            exported = pipeline.fit_production_model(
                prod_rows,
                numeric_columns=["close_to_ma25_pct", "volume_to_ma5_ratio", "ma25_slope_5d_pct"],
                categorical_columns=[],
                output_dir=out_dir,
                method="pbm",
            )
            self.assertTrue(Path(exported["model"]).is_file())
            metadata = json.loads(Path(exported["metadata"]).read_text(encoding="utf-8"))
            self.assertEqual(metadata["model_format"], "linear_json")
            self.assertEqual(metadata["preprocess"], "day_zscore")
            self.assertEqual(metadata["training_recipe"]["adapter_name"], "ridge")
            self.assertTrue(metadata["model_params"])
            self.assertEqual(metadata["model_params"]["solver"], "ridge")

    def test_python_score_entry_gate_supports_breadth_sentiment_and_debeta_mode(self):
        gate = ScoreEntryGate(
            open_min_score=0.0,
            discard_below_score=-0.2,
            top_n=2,
            blocked_environments=("weak",),
            min_candidates=3,
            blocked_sentiment_phases=("ebb", "climax"),
            score_threshold_enabled=False,
        )
        self.assertEqual(
            gate.decide(-0.8, 1, "neutral", candidate_count=4, sentiment_phase="launch").action,
            "open",
        )
        self.assertEqual(
            gate.decide(0.5, 1, "neutral", candidate_count=2, sentiment_phase="launch").action,
            "observe",
        )
        self.assertEqual(
            gate.decide(0.5, 1, "neutral", candidate_count=4, sentiment_phase="ebb").action,
            "observe",
        )
        self.assertEqual(ScoreEntryGate.from_dict(gate.to_dict()), gate)

        signals = SignalBundle(
            {
                "2026-11-20": (
                    SignalRow("2026-11-20", "A", -0.5, 1),
                    SignalRow("2026-11-20", "B", -0.6, 2),
                    SignalRow("2026-11-20", "C", -0.7, 3),
                ),
                "2026-11-21": (
                    SignalRow("2026-11-21", "A", 0.5, 1),
                    SignalRow("2026-11-21", "B", 0.4, 2),
                    SignalRow("2026-11-21", "C", 0.3, 3),
                ),
            }
        )
        filtered = filter_score_signals(
            signals,
            gate,
            {"2026-11-20": "neutral", "2026-11-21": "neutral"},
            sentiment_phases={"2026-11-20": "launch", "2026-11-21": "ebb"},
        )
        self.assertEqual([r.code for r in filtered.rows_for_date("2026-11-20")], ["A", "B"])
        self.assertEqual(filtered.rows_for_date("2026-11-21"), ())

        raw_pbm = {
            "schema_version": 1,
            "method": "pbm",
            "model_sha256": "a" * 64,
            "calibration_end_date": "2026-11-16",
            "status": "research",
            "gate": gate.to_dict(),
        }
        self.assertEqual(validate_bound_score_policy(raw_pbm, "a" * 64, "pbm"), raw_pbm)

    def test_train_rolling_cli_runs_end_to_end_and_writes_report_and_model(self):
        from ml.cli import main

        rows = [
            {
                **row,
                "close_to_ma25_pct": row["f_signal"],
                "volume_to_ma5_ratio": row["f_dup"],
                "ma25_slope_5d_pct": row["f_noise"],
            }
            for row in _synthetic_dataset(n_days=28, per_day=6)
        ]
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            dataset_path = root / "rank_dataset.csv"
            out_dir = root / "out"
            with dataset_path.open("w", encoding="utf-8", newline="") as handle:
                writer = csv.DictWriter(handle, fieldnames=list(rows[0].keys()))
                writer.writeheader()
                writer.writerows(rows)

            exit_code = main(
                [
                    "train",
                    "rolling",
                    "--dataset",
                    str(dataset_path),
                    "--output-dir",
                    str(out_dir),
                    "--adapter",
                    "ridge",
                    "--label-column",
                    "exit_net_return",
                    "--preprocess",
                    "day_zscore",
                    "--selector",
                    "ortho_icir",
                    "--max-features",
                    "2",
                    "--min-days",
                    "4",
                    "--target-transform",
                    "day_demean_winsor",
                    "--weighter",
                    "exp_decay",
                    "--half-life-days",
                    "10",
                    "--train-window-dates",
                    "12",
                    "--step-dates",
                    "5",
                    "--purge-gap",
                    "2",
                    "--numeric-columns",
                    "close_to_ma25_pct,volume_to_ma5_ratio,ma25_slope_5d_pct",
                ]
            )
            self.assertEqual(exit_code, 0)
            report = json.loads((out_dir / "rolling_report.json").read_text(encoding="utf-8"))
            self.assertGreaterEqual(len(report["folds"]), 2)
            self.assertIn("effective_sample_size", report["folds"][0])
            self.assertIn("sentiment_phase_summary", report)
            self.assertIn("breadth_summary", report)
            self.assertTrue((out_dir / "weights.json").is_file())
            self.assertTrue((out_dir / "model_metadata.json").is_file())

    def test_market_regime_context_columns_attach_to_dataset_and_stay_out_of_ranking_features(self):
        from ml.dataset.builder import build_dataset_rows, flatten_market_regime_record
        from ml.dataset.schema import MARKET_REGIME_CONTEXT_COLUMNS, dataset_columns_for_rows
        from ml.training.features import select_feature_columns

        rust_regime = {
            "trade_date": "2026-11-20",
            "facts": {
                "limit_up_count": 72,
                "max_board": 5,
                "broken_limit_count": 18,
                "seal_rate": 0.8,
                "promo_rate": 0.25,
                "prev_limit_up_premium": 1.85,
            },
            "env_score": {
                "total_score": 68.5,
                "profit_score": 72.0,
                "speculation_score": 65.0,
                "resilience_score": 70.0,
                "trend_score": 64.0,
                "state_5": "lean_strong",
                "compat_env": "strong",
            },
            "sentiment_cycle": {
                "limit_up_ma5": 48.0,
                "board_chg": 2,
                "prev_cold": True,
            },
            "sentiment_phase": "launch",
            "limit_up_ratio": 1.5,
            "weak_vetoed": False,
        }
        flat = flatten_market_regime_record(rust_regime)
        self.assertEqual(flat["sentiment_phase"], "launch")
        self.assertAlmostEqual(flat["market_env_score"], 68.5)
        self.assertAlmostEqual(flat["sentiment_seal_rate"], 0.8)
        self.assertAlmostEqual(flat["sentiment_promo_rate"], 0.25)

        rows = build_dataset_rows(
            [{"date": "2026-11-20", "code": "000001.SZ", "name": "平安银行", "env": "strong", "close": 12.0}],
            {},
            method="pbm",
            market_regime_by_date={"2026-11-20": flat},
        )
        self.assertEqual(rows[0]["sentiment_phase"], "launch")
        self.assertAlmostEqual(rows[0]["market_env_score"], 68.5)
        cols = dataset_columns_for_rows(rows, method="pbm")
        for col in MARKET_REGIME_CONTEXT_COLUMNS:
            self.assertIn(col, cols)

        # Market regime context columns MUST never leak into ranking X features.
        num_cols, cat_cols = select_feature_columns(cols, feature_set="all", method="pbm")
        for col in MARKET_REGIME_CONTEXT_COLUMNS:
            self.assertNotIn(col, num_cols)
            self.assertNotIn(col, cat_cols)

    def test_empty_market_regime_map_initializes_all_context_columns(self):
        from ml.dataset.builder import build_dataset_rows
        from ml.dataset.schema import MARKET_REGIME_CONTEXT_COLUMNS

        rows = build_dataset_rows(
            [{"date": "2026-11-20", "code": "000001.SZ", "env": "neutral"}],
            {}, method="pbm", market_regime_by_date={},
        )
        self.assertTrue(all(column in rows[0] for column in MARKET_REGIME_CONTEXT_COLUMNS))

    def test_market_regime_loader_error_includes_stderr(self):
        from unittest.mock import patch
        import subprocess
        from ml.dataset.builder import load_market_regime_by_date

        error = subprocess.CalledProcessError(2, ["stock-select-rs"], stderr="bad database")
        with patch("ml.dataset.builder.resolve_stock_select_binary", return_value=Path("stock-select-rs")):
            with patch("subprocess.run", side_effect=error):
                with self.assertRaisesRegex(RuntimeError, "bad database"):
                    load_market_regime_by_date("2026-11-20", "2026-11-20")

    def test_cli_rejects_numeric_columns_that_are_not_features(self):
        from ml.training.pipeline import main_from_args, add_parser
        import argparse

        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            dataset = root / "dataset.csv"
            dataset.write_text("date,code,rank_label_3d,f\n2026-08-01,A,1,2\n", encoding="utf-8")
            parser = argparse.ArgumentParser()
            subparsers = parser.add_subparsers()
            add_parser(subparsers)
            args = parser.parse_args([
                "rolling", "--dataset", str(dataset), "--output-dir", str(root / "out"),
                "--numeric-columns", "rank_label_3d",
            ])
            with self.assertRaisesRegex(ValueError, "non-feature"):
                main_from_args(args)

    def test_icir_solver_respects_sample_weight_across_dates_and_min_market_score_gate(self):
        from ml.training.models.linear import LinearRankAdapter

        # Day 1: f0 is positively correlated (+1); Day 2: f0 is negatively correlated (-1).
        # Heavy weight on Day 2 must flip the fitted f0 weight negative!
        X = np.array([[1, 0], [2, 0], [3, 0], [1, 0], [2, 0], [3, 0]], dtype=float)
        y = np.array([1, 2, 3, 3, 2, 1], dtype=float)
        dates = ["2026-11-01"] * 3 + ["2026-11-02"] * 3

        w_day2_heavy = np.array([0.1, 0.1, 0.1, 10.0, 10.0, 10.0], dtype=float)
        adapter = LinearRankAdapter(solver="icir", feature_names=["f0", "f1"])
        adapter.fit(X, y, sample_weight=w_day2_heavy, dates=dates)
        self.assertLess(adapter.weights_[0], 0.0)

        # Python min_market_score gate parity with Rust
        gate = ScoreEntryGate(
            open_min_score=0.0,
            discard_below_score=-0.2,
            top_n=2,
            min_market_score=50.0,
            score_threshold_enabled=False,
        )
        self.assertEqual(gate.decide(0.1, 1, "neutral", market_score=45.0).action, "observe")
        self.assertEqual(gate.decide(0.1, 1, "neutral", market_score=55.0).action, "open")
        self.assertEqual(ScoreEntryGate.from_dict(gate.to_dict()), gate)

    def test_rank_dataset_cli_include_market_regime_eod_and_intraday_guard(self):
        from unittest.mock import patch
        from ml.dataset import rank_dataset

        args_eod = rank_dataset.parse_args(
            [
                "--start-date",
                "2026-11-20",
                "--end-date",
                "2026-11-20",
                "--include-market-regime",
            ]
        )
        self.assertTrue(args_eod.include_market_regime)

        with tempfile.TemporaryDirectory() as tmpdir:
            root = Path(tmpdir)
            runtime_root = root / "runtime"
            runtime_root.mkdir()
            out_eod = root / "out_eod"
            out_intraday = root / "out_intraday"
            sample_rows = [
                {
                    "date": "2026-11-20",
                    "code": "000001.SZ",
                    "name": "平安银行",
                    "env": "strong",
                    "close": 12.0,
                }
            ]
            regime_stub = {
                "2026-11-20": {
                    "market_env_score": 68.5,
                    "sentiment_phase": "launch",
                }
            }
            with (
                patch.object(rank_dataset, "load_candidate_rows", return_value=(list(sample_rows), [])),
                patch.object(rank_dataset, "fetch_security_aliases", return_value={}),
                patch.object(rank_dataset, "fetch_price_rows", return_value={}),
                patch.object(rank_dataset, "fetch_benchmark_price_rows", return_value=[]),
                patch.object(rank_dataset, "load_market_regime_by_date", return_value=regime_stub) as mock_regime,
            ):
                # EOD attaches regime context
                eod_args = rank_dataset.parse_args(
                    [
                        "--runtime-root",
                        str(runtime_root),
                        "--duckdb-path",
                        "dummy.duckdb",
                        "--method",
                        "pbm",
                        "--start-date",
                        "2026-11-20",
                        "--end-date",
                        "2026-11-20",
                        "--output-dir",
                        str(out_eod),
                        "--include-market-regime",
                    ]
                )
                self.assertEqual(rank_dataset.main_from_args(eod_args), 0)
                mock_regime.assert_called_once_with(
                    "2026-11-20",
                    "2026-11-20",
                    binary=None,
                    duckdb_path="dummy.duckdb",
                )
                eod_csv = (out_eod / "rank_dataset.csv").read_text(encoding="utf-8")
                self.assertIn("market_env_score", eod_csv)
                self.assertIn("68.5", eod_csv)

                # Intraday MUST NOT call EOD market_regime loader (no same-day EOD leakage)
                mock_regime.reset_mock()
                intraday_args = rank_dataset.parse_args(
                    [
                        "--runtime-root",
                        str(runtime_root),
                        "--duckdb-path",
                        "dummy.duckdb",
                        "--method",
                        "pbm",
                        "--start-date",
                        "2026-11-20",
                        "--end-date",
                        "2026-11-20",
                        "--output-dir",
                        str(out_intraday),
                        "--intraday",
                        "--include-market-regime",
                    ]
                )
                self.assertEqual(rank_dataset.main_from_args(intraday_args), 0)
                mock_regime.assert_not_called()
                summary = json.loads((out_intraday / "rank_dataset_summary.json").read_text(encoding="utf-8"))
                self.assertIn("skipped_market_regime_for_intraday", summary["warnings"])

    def test_cli_rejects_non_manifest_numeric_columns_for_production_export(self):
        from ml.cli import main

        rows = [
            {
                **row,
                "asi_qfq": row["f_signal"],
                "market_index_ths_future": row["f_noise"],
            }
            for row in _synthetic_dataset(n_days=28, per_day=6)
        ]
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            dataset_path = root / "rank_dataset.csv"
            with dataset_path.open("w", encoding="utf-8", newline="") as handle:
                writer = csv.DictWriter(handle, fieldnames=list(rows[0].keys()))
                writer.writeheader()
                writer.writerows(rows)

            for bad_cols in ("asi_qfq,market_index_ths_future", "f_signal,f_dup"):
                out_dir = root / f"out_{bad_cols.replace(',', '_')}"
                with self.subTest(bad_cols=bad_cols):
                    with self.assertRaisesRegex(ValueError, "factor manifest"):
                        main(
                            [
                                "train",
                                "rolling",
                                "--dataset",
                                str(dataset_path),
                                "--output-dir",
                                str(out_dir),
                                "--method",
                                "pbm",
                                "--adapter",
                                "ridge",
                                "--preprocess",
                                "none",
                                "--selector",
                                "all",
                                "--train-window-dates",
                                "12",
                                "--step-dates",
                                "5",
                                "--purge-gap",
                                "2",
                                "--numeric-columns",
                                bad_cols,
                            ]
                        )
                    self.assertFalse((out_dir / "model_metadata.json").exists())

    def test_cli_allows_research_numeric_columns_when_skip_production_export_is_set(self):
        from ml.cli import main

        rows = [
            {
                **row,
                "market_index_ths_future": row["f_noise"],
            }
            for row in _synthetic_dataset(n_days=28, per_day=6)
        ]
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            dataset_path = root / "rank_dataset.csv"
            out_dir = root / "research_out"
            with dataset_path.open("w", encoding="utf-8", newline="") as handle:
                writer = csv.DictWriter(handle, fieldnames=list(rows[0].keys()))
                writer.writeheader()
                writer.writerows(rows)

            exit_code = main(
                [
                    "train",
                    "rolling",
                    "--dataset",
                    str(dataset_path),
                    "--output-dir",
                    str(out_dir),
                    "--method",
                    "pbm",
                    "--adapter",
                    "ridge",
                    "--preprocess",
                    "day_zscore",
                    "--selector",
                    "ortho_icir",
                    "--max-features",
                    "2",
                    "--min-days",
                    "4",
                    "--train-window-dates",
                    "12",
                    "--step-dates",
                    "5",
                    "--purge-gap",
                    "2",
                    "--numeric-columns",
                    "f_signal,market_index_ths_future",
                    "--skip-production-export",
                ]
            )
            self.assertEqual(exit_code, 0)
            self.assertTrue((out_dir / "rolling_report.json").is_file())
            self.assertFalse((out_dir / "model_metadata.json").exists())

    def test_fit_production_model_with_method_rejects_non_manifest_columns(self):
        from ml.training.pipeline import RollingTrainingPipeline, TrainingRecipe

        rows = [
            {"date": f"2026-08-{day:02d}", "code": "000001.SZ", "market_index_ths_future": str(day), "exit_net_return": str(day / 10)}
            for day in range(1, 12)
        ]
        recipe = TrainingRecipe(
            adapter_name="ridge",
            adapter_params={},
            label_column="exit_net_return",
            target_transform="identity",
            preprocess="none",
            train_window_dates=8,
            purge_gap=0,
        )
        pipeline = RollingTrainingPipeline(recipe)
        with tempfile.TemporaryDirectory() as temp_dir:
            with self.assertRaisesRegex(ValueError, "factor manifest"):
                pipeline.fit_production_model(
                    rows,
                    numeric_columns=["market_index_ths_future"],
                    categorical_columns=[],
                    output_dir=Path(temp_dir),
                    method="pbm",
                )
            self.assertFalse((Path(temp_dir) / "model_metadata.json").exists())

            # Even when method= is omitted, rows declaring method="pbm" must still reject excluded features
            rows_with_method = [{**row, "method": "pbm"} for row in rows]
            with self.assertRaisesRegex(ValueError, "factor manifest"):
                pipeline.fit_production_model(
                    rows_with_method,
                    numeric_columns=["market_index_ths_future"],
                    categorical_columns=[],
                    output_dir=Path(temp_dir),
                )
            self.assertFalse((Path(temp_dir) / "model_metadata.json").exists())

            # Omitting method when rows carry no method column must also fail rather than silently bypass validation
            with self.assertRaisesRegex(ValueError, "requires method"):
                pipeline.fit_production_model(
                    rows,
                    numeric_columns=["market_index_ths_future"],
                    categorical_columns=[],
                    output_dir=Path(temp_dir),
                )
            self.assertFalse((Path(temp_dir) / "model_metadata.json").exists())

    def test_promote_validates_rolling_report_and_parity_factor_rows_respects_method(self):
        from ml.cli import main as ml_main
        from ml.model_ops.native_parity import parity_factor_rows
        from ml.model_ops.promote import validate_model_artifacts

        rows = [
            {
                **row,
                "asi_qfq": row["f_signal"],
                "cci_qfq": row["f_dup"],
                "mfi_qfq": row["f_noise"],
            }
            for row in _synthetic_dataset(n_days=28, per_day=8)
        ]
        with tempfile.TemporaryDirectory() as tmpdir:
            root = Path(tmpdir)
            dataset_path = root / "rank_dataset.csv"
            out_dir = root / "rolling_out"
            with dataset_path.open("w", encoding="utf-8", newline="") as handle:
                writer = csv.DictWriter(handle, fieldnames=list(rows[0].keys()))
                writer.writeheader()
                writer.writerows(rows)

            exit_code = ml_main(
                [
                    "train",
                    "rolling",
                    "--dataset",
                    str(dataset_path),
                    "--output-dir",
                    str(out_dir),
                    "--method",
                    "pbm",
                    "--adapter",
                    "icir",
                    "--preprocess",
                    "day_zscore",
                    "--selector",
                    "ortho_icir",
                    "--max-features",
                    "3",
                    "--min-days",
                    "5",
                    "--train-window-dates",
                    "12",
                    "--step-dates",
                    "5",
                    "--purge-gap",
                    "2",
                    "--numeric-columns",
                    "asi_qfq,cci_qfq,mfi_qfq",
                ]
            )
            self.assertEqual(exit_code, 0)
            self.assertTrue((out_dir / "rolling_report.json").is_file())

            validation = validate_model_artifacts(out_dir, require_report=True, expected_method="pbm")
            self.assertEqual(validation["decision"], "allow")
            self.assertIsNotNone(validation["report"])
            self.assertGreaterEqual(validation["report"]["rolling_fold_count"], 2)
            self.assertIn("overall_mean_rank_ic", validation["report"]["rolling_summary"])

            with self.assertRaises(ValueError):
                validate_model_artifacts(out_dir, require_report=True, expected_method="b2")

        factor_rows = parity_factor_rows(
            [{"date": "2026-11-20", "code": "000001.SZ", "method": "pbm", "f_good": 1.5}],
            {"numeric_columns": ["f_good"], "categorical_columns": []},
        )
        self.assertEqual(factor_rows[0]["method"], "pbm")

    def test_train_rolling_auto_skips_zero_variance_index_context_columns_for_cross_sectional_preprocess(self):
        from ml.training.pipeline import filter_cross_sectional_numeric_columns

        cols = [
            "close_to_ktn_upper_qfq_pct",
            "market_index_000300_sh_idx_pct_chg",
            "sw_l2_main_pct_change",
            "market_index_399303_sz_idx_close",
        ]
        # Under day_zscore / day_rank, market_index_* columns have zero same-day cross-sectional variance
        filtered_z = filter_cross_sectional_numeric_columns(cols, preprocess="day_zscore")
        self.assertEqual(filtered_z, ["close_to_ktn_upper_qfq_pct", "sw_l2_main_pct_change"])
        filtered_r = filter_cross_sectional_numeric_columns(cols, preprocess="day_rank")
        self.assertEqual(filtered_r, ["close_to_ktn_upper_qfq_pct", "sw_l2_main_pct_change"])
        # Under preprocess="none", keep all columns unchanged
        kept = filter_cross_sectional_numeric_columns(cols, preprocess="none")
        self.assertEqual(kept, cols)


if __name__ == "__main__":
    unittest.main()
