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
                }
            )
    return rows


class RollingTrainingPipelineTest(unittest.TestCase):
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

        with tempfile.TemporaryDirectory() as temp_dir:
            out_dir = Path(temp_dir) / "prod_model"
            exported = pipeline.fit_production_model(
                rows,
                numeric_columns=["f_signal", "f_dup", "f_noise"],
                categorical_columns=[],
                output_dir=out_dir,
            )
            self.assertTrue(Path(exported["model"]).is_file())
            metadata = json.loads(Path(exported["metadata"]).read_text(encoding="utf-8"))
            self.assertEqual(metadata["model_format"], "linear_json")
            self.assertEqual(metadata["preprocess"], "day_zscore")
            self.assertEqual(metadata["training_recipe"]["adapter_name"], "ridge")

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

        rows = _synthetic_dataset(n_days=28, per_day=6)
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
                    "f_signal,f_dup,f_noise",
                ]
            )
            self.assertEqual(exit_code, 0)
            report = json.loads((out_dir / "rolling_report.json").read_text(encoding="utf-8"))
            self.assertGreaterEqual(len(report["folds"]), 2)
            self.assertTrue((out_dir / "weights.json").is_file())
            self.assertTrue((out_dir / "model_metadata.json").is_file())


if __name__ == "__main__":
    unittest.main()
