from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path

import numpy as np

from ml.paths import PROJECT_ROOT


class PreprocessingAndModelsTest(unittest.TestCase):
    def test_linear_params_and_finite_export_contract(self):
        from ml.training.models.linear import LinearRankAdapter

        adapter = LinearRankAdapter(solver="huber", alpha=2.0, huber_delta=1.2, max_iter=7, standardize=True)
        self.assertEqual(adapter.params_dict(), {
            "solver": "huber", "alpha": 2.0, "huber_delta": 1.2,
            "huber_max_iter": 7, "standardize": True,
        })
        adapter.fit(np.ones((3, 1)), np.array([1.0, 2.0, 3.0]))
        self.assertTrue(np.all(np.isfinite(adapter.weights_)))

    def test_icir_two_days_with_equal_candidate_count_is_stable(self):
        from ml.training.models.linear import LinearRankAdapter

        X = np.array([[1.0], [2.0], [3.0], [1.0], [2.0], [3.0]])
        y = np.array([1.0, 2.0, 3.0, 1.0, 2.0, 3.0])
        adapter = LinearRankAdapter(solver="icir")
        adapter.fit(X, y, dates=["2026-08-01"] * 3 + ["2026-08-02"] * 3)
        self.assertLessEqual(abs(float(adapter.weights_[0])), 1.0)

    def test_icir_daily_weight_ignores_candidate_count(self):
        from unittest.mock import patch
        from ml.training.models.linear import LinearRankAdapter

        X = np.arange(8, dtype=float).reshape(4, 2)
        y = np.arange(4, dtype=float)
        adapter = LinearRankAdapter(solver="icir")
        with patch(
            "ml.training.models.linear._correlation",
            side_effect=[0.2, 0.8, 0.4, 0.4],
        ):
            adapter.fit(X, y, dates=["2026-08-01"] + ["2026-08-02"] * 3)
        self.assertAlmostEqual(float(adapter.weights_[0]), 0.17241379, places=6)

    def test_regime_anchor_uses_equal_day_means(self):
        from ml.training.pipeline import FoldRunner, TrainingRecipe
        from unittest.mock import patch

        runner = FoldRunner(TrainingRecipe(weighter="regime_similarity", regime_columns=("r",)))
        rows = [
            {"date": "2026-08-01", "code": "a", "r": "0"},
            {"date": "2026-08-01", "code": "b", "r": "10"},
            {"date": "2026-08-02", "code": "c", "r": "1"},
        ]
        captured = {}

        def capture_anchor(self, dates, *, regime_vectors=None, anchor_vector=None):
            captured["anchor"] = np.asarray(anchor_vector)
            return np.ones(len(dates))

        with patch("ml.training.pipeline.RegimeSimilarityWeighter.compute_weights", capture_anchor):
            weights = runner._compute_sample_weights(rows)
        self.assertEqual(weights.shape, (3,))
        np.testing.assert_allclose(captured["anchor"], [3.0])

    def test_native_categorical_rejects_linear_adapter_with_guidance(self):
        from ml.training.pipeline import FoldRunner, TrainingRecipe

        runner = FoldRunner(TrainingRecipe(adapter_name="ridge", categorical_encoding="native"))
        rows = [
            {"date": "2026-08-01", "code": "A", "f": 1, "category": "x", "y": 0.1},
            {"date": "2026-08-01", "code": "B", "f": 2, "category": "y", "y": 0.2},
        ]
        with self.assertRaisesRegex(ValueError, "one_hot"):
            runner.fit_fold(rows, numeric_columns=["f"], categorical_columns=["category"])

    def test_lambdarank_rejects_continuous_and_negative_labels(self):
        from ml.training.models.lgbm import LightGbmRankAdapter

        adapter = LightGbmRankAdapter(objective="lambdarank", feature_names=["f"])
        with self.assertRaises(ValueError):
            adapter.fit(np.ones((2, 1)), np.array([0.5, 1.0]), groups=[1, 1])
        with self.assertRaises(ValueError):
            adapter.fit(np.ones((2, 1)), np.array([-1, 1]), groups=[1, 1])
        for labels in (np.array([0.0, np.nan]), np.array([0.0, 4.0])):
            with self.subTest(labels=labels):
                with self.assertRaises(ValueError):
                    adapter.fit(np.ones((2, 1)), labels, groups=[1, 1])

    def test_lightgbm_export_uses_best_iteration(self):
        from ml.training.models.lgbm import LightGbmRankAdapter

        class BoosterStub:
            def __init__(self):
                self.saved = None

            def save_model(self, path, **kwargs):
                self.saved = (path, kwargs)

        adapter = LightGbmRankAdapter(objective="regression")
        adapter.booster_ = BoosterStub()
        adapter.best_iteration_ = 7
        with tempfile.TemporaryDirectory() as temp_dir:
            adapter.export(Path(temp_dir), {})
        self.assertEqual(adapter.booster_.saved[1], {"num_iteration": 7})

    def test_native_parity_preprocess_sampling_keeps_whole_days(self):
        from ml.model_ops.native_parity import select_sample_rows

        rows = [
            {"date": day, "code": f"{index:03d}"}
            for day in ["2026-08-01", "2026-08-02", "2026-08-03", "2026-08-04"]
            for index in range(4)
        ]
        selected = select_sample_rows(rows, 8, preprocess="day_rank")
        self.assertEqual(len(selected), 8)
        self.assertEqual(len({row["date"] for row in selected}), 2)
        self.assertEqual([sum(row["date"] == day for row in selected) for day in sorted({row["date"] for row in selected})], [4, 4])

    def test_native_parity_cli_allows_linear_model_format(self):
        from ml.model_ops.native_parity import add_native_parity_parser
        import argparse

        parser = argparse.ArgumentParser()
        subparsers = parser.add_subparsers()
        add_native_parity_parser(subparsers)
        args = parser.parse_args([
            "native-parity", "model", "--dataset", "dataset.csv", "--allow-non-native",
        ])
        self.assertTrue(args.allow_non_native)

    def test_linear_export_rejects_non_finite_model_values(self):
        from ml.training.models.linear import LinearRankAdapter

        adapter = LinearRankAdapter(feature_names=["f"])
        adapter.fit(np.array([[1.0], [2.0]]), np.array([1.0, 2.0]))
        adapter.intercept_ = float("nan")
        with tempfile.TemporaryDirectory() as temp_dir:
            with self.assertRaises(ValueError):
                adapter.export(Path(temp_dir), {})

    def test_as_float_rejects_infinite_values(self):
        from ml.training.labels import as_float

        self.assertIsNone(as_float("inf"))
        self.assertIsNone(as_float("-inf"))

    def test_adapter_artifacts_resolve_empty_metadata_defaults(self):
        from ml.training.artifacts import write_adapter_artifacts
        from ml.training.models.linear import LinearRankAdapter

        adapter = LinearRankAdapter(feature_names=["f"])
        adapter.fit(np.array([[1.0], [2.0]]), np.array([1.0, 2.0]))
        with tempfile.TemporaryDirectory() as temp_dir:
            paths = write_adapter_artifacts(
                adapter,
                {"model_format": "", "model_file": "", "preprocess": None, "feature_names": ["f"]},
                Path(temp_dir),
            )
            metadata = json.loads(Path(paths["metadata"]).read_text(encoding="utf-8"))
            self.assertEqual(metadata["model_format"], "linear_json")
            self.assertEqual(metadata["model_file"], "weights.json")
            self.assertEqual(metadata["preprocess"], "none")

    def test_day_rank_and_day_zscore_match_rust_semantics_with_missing_and_categoricals(self):
        from ml.training.preprocessing import make_feature_preprocessor

        dates = ["2026-11-20"] * 5
        X = np.array(
            [
                [10.0, 1.0],
                [20.0, 0.0],
                [20.0, 1.0],
                [0.0, 0.0],
                [40.0, 1.0],
            ],
            dtype=float,
        )
        missing_mask = np.array([[False], [False], [False], [True], [False]], dtype=bool)

        rank_pp = make_feature_preprocessor("day_rank")
        ranked = rank_pp.transform(X, dates=dates, numeric_count=1, missing_mask=missing_mask)
        np.testing.assert_allclose(ranked[:, 0], [-1.0, 0.0, 0.0, 0.0, 1.0], atol=1e-12)
        np.testing.assert_array_equal(ranked[:, 1], [1.0, 0.0, 1.0, 0.0, 1.0])

        z_rows = np.vstack([np.column_stack([np.zeros(9), np.full(9, 5.0)]), [100.0, 5.0], [0.0, 5.0]])
        z_mask = np.zeros((11, 2), dtype=bool)
        z_mask[10, 0] = True
        z_pp = make_feature_preprocessor("day_zscore")
        z = z_pp.transform(z_rows, dates=["2026-11-20"] * 11, numeric_count=2, missing_mask=z_mask)
        np.testing.assert_allclose(z[:9, 0], -1.0 / 3.0, atol=1e-12)
        np.testing.assert_allclose(z[9, 0], 3.0, atol=1e-12)
        self.assertEqual(z[10, 0], 0.0)
        np.testing.assert_array_equal(z[:, 1], 0.0)

    def test_regime_similarity_weighter_combines_recency_and_regime_distance(self):
        from ml.training.preprocessing import RegimeSimilarityWeighter

        dates = ["2026-10-01", "2026-10-01", "2026-11-01", "2026-11-01"]
        # Anchor is latest date's mean regime [1.0, 0.0]
        regimes = np.array(
            [
                [1.0, 0.0],   # old, same regime
                [-1.0, 2.0],  # old, very different regime
                [1.0, 0.0],   # recent, same regime -> weight 1.0
                [1.0, 0.0],   # recent, same regime -> weight 1.0
            ],
            dtype=float,
        )
        weighter = RegimeSimilarityWeighter(half_life_days=31.0, similarity_scale=1.0)
        weights = weighter.compute_weights(dates, regime_vectors=regimes)
        self.assertAlmostEqual(weights[2], 1.0, places=6)
        self.assertAlmostEqual(weights[3], 1.0, places=6)
        self.assertAlmostEqual(weights[0], 0.5, places=6)
        self.assertLess(weights[1], weights[0])
        self.assertGreater(weights[1], 0.0)

    def test_linear_rank_adapter_supports_ridge_icir_and_huber_and_exports_weights_json(self):
        from ml.training.models.linear import LinearRankAdapter
        from ml.training.models.registry import load_model_adapter

        rng = np.random.default_rng(7)
        X = rng.normal(size=(60, 3))
        y = 2.0 * X[:, 0] - 1.5 * X[:, 1] + 0.1 * rng.normal(size=60)
        weights = np.linspace(0.5, 1.5, 60)

        for solver in ("ridge", "icir", "huber"):
            with self.subTest(solver=solver), tempfile.TemporaryDirectory() as temp_dir:
                adapter = LinearRankAdapter(
                    solver=solver,
                    alpha=1.0,
                    feature_names=["f0", "f1", "f2"],
                )
                adapter.fit(X, y, sample_weight=weights)
                preds = adapter.predict(X[:5])
                self.assertEqual(preds.shape, (5,))
                self.assertGreater(np.corrcoef(adapter.predict(X), y)[0, 1], 0.85)

                out = Path(temp_dir)
                metadata = {
                    "model_format": adapter.model_format,
                    "model_file": "weights.json",
                    "preprocess": "day_zscore",
                    "numeric_columns": ["f0", "f1", "f2"],
                    "categorical_columns": [],
                    "categorical_levels": {},
                    "categorical_encoding": "one_hot",
                    "feature_names": ["f0", "f1", "f2"],
                }
                model_path = adapter.export(out, metadata)
                self.assertEqual(model_path.name, "weights.json")
                (out / "model_metadata.json").write_text(json.dumps(metadata), encoding="utf-8")

                reloaded = load_model_adapter(model_path, metadata)
                np.testing.assert_allclose(reloaded.predict(X[:5]), preds, atol=1e-12)

    def test_lightgbm_rank_adapter_respects_sample_weight_and_max_depth(self):
        from ml.training.models.lgbm import LightGbmRankAdapter
        from ml.training.models.registry import load_model_adapter

        rng = np.random.default_rng(11)
        X = rng.normal(size=(80, 3))
        y = 1.5 * X[:, 0] - 0.8 * X[:, 1] + 0.05 * rng.normal(size=80)
        weights = np.linspace(0.2, 2.0, 80)

        adapter = LightGbmRankAdapter(
            objective="regression",
            max_depth=2,
            num_leaves=4,
            min_data_in_leaf=10,
            num_boost_round=20,
            learning_rate=0.1,
            feature_names=["f0", "f1", "f2"],
        )
        adapter.fit(X, y, sample_weight=weights)
        preds = adapter.predict(X[:6])
        self.assertEqual(preds.shape, (6,))
        self.assertGreater(np.corrcoef(adapter.predict(X), y)[0, 1], 0.8)

        with tempfile.TemporaryDirectory() as temp_dir:
            out = Path(temp_dir)
            metadata = {
                "model_format": adapter.model_format,
                "model_file": "model.txt",
                "preprocess": "none",
                "numeric_columns": ["f0", "f1", "f2"],
                "categorical_columns": [],
                "categorical_levels": {},
                "categorical_encoding": "one_hot",
                "feature_names": ["f0", "f1", "f2"],
            }
            model_path = adapter.export(out, metadata)
            reloaded = load_model_adapter(model_path, metadata)
            np.testing.assert_allclose(reloaded.predict(X[:6]), preds, atol=1e-9)

    def test_rust_python_end_to_end_parity_for_linear_and_lgbm_with_preprocess(self):
        from ml.model_ops.native_parity import generate_model_parity_report
        from ml.training.artifacts import write_adapter_artifacts
        from ml.training.models.lgbm import LightGbmRankAdapter
        from ml.training.models.linear import LinearRankAdapter

        binary = PROJECT_ROOT / "target" / "debug" / "stock-select-rs"
        if not binary.is_file():
            self.skipTest("target/debug/stock-select-rs is not built")

        rows = [
            {"date": "2026-11-20", "code": "000001.SZ", "f0": "10.0", "f1": "2.0"},
            {"date": "2026-11-20", "code": "000002.SZ", "f0": "20.0", "f1": "5.0"},
            {"date": "2026-11-20", "code": "000003.SZ", "f0": "", "f1": "3.5"},
            {"date": "2026-11-20", "code": "000004.SZ", "f0": "40.0", "f1": "1.0"},
            {"date": "2026-11-21", "code": "000001.SZ", "f0": "5.0", "f1": "9.0"},
            {"date": "2026-11-21", "code": "000002.SZ", "f0": "15.0", "f1": "4.0"},
            {"date": "2026-11-21", "code": "000003.SZ", "f0": "25.0", "f1": "2.0"},
        ]
        X_fit = np.array([[1.0, 2.0], [2.0, 1.0], [3.0, 4.0], [4.0, 0.5], [5.0, 2.5], [6.0, 1.5]])
        y_fit = np.array([0.1, 0.4, 0.2, 0.9, 0.8, 1.1])

        cases = [
            ("linear_day_rank", LinearRankAdapter(solver="ridge", alpha=1.0, feature_names=["f0", "f1"]), "day_rank"),
            ("linear_day_zscore", LinearRankAdapter(solver="huber", alpha=1.0, feature_names=["f0", "f1"]), "day_zscore"),
            (
                "lgbm_day_zscore",
                LightGbmRankAdapter(
                    objective="regression",
                    max_depth=2,
                    num_leaves=4,
                    min_data_in_leaf=2,
                    num_boost_round=10,
                    learning_rate=0.1,
                    feature_names=["f0", "f1"],
                ),
                "day_zscore",
            ),
        ]

        for name, adapter, preprocess in cases:
            with self.subTest(case=name), tempfile.TemporaryDirectory() as temp_dir:
                root = Path(temp_dir)
                candidate_dir = root / "model"
                dataset_path = root / "dataset.csv"
                dataset_path.write_text(
                    "date,code,f0,f1\n"
                    + "\n".join(f"{r['date']},{r['code']},{r['f0']},{r['f1']}" for r in rows)
                    + "\n",
                    encoding="utf-8",
                )
                adapter.fit(X_fit, y_fit)
                metadata = {
                    "model_format": adapter.model_format,
                    "model_file": adapter.default_model_file,
                    "preprocess": preprocess,
                    "numeric_columns": ["f0", "f1"],
                    "categorical_columns": [],
                    "categorical_levels": {},
                    "categorical_encoding": "one_hot",
                    "feature_names": ["f0", "f1"],
                }
                write_adapter_artifacts(adapter, metadata, candidate_dir)
                report = generate_model_parity_report(
                    candidate_dir=candidate_dir,
                    dataset=dataset_path,
                    binary=binary,
                    sample_size=20,
                    tolerance=1e-6,
                )
                self.assertEqual(report["status"], "passed")
                self.assertLessEqual(report["max_abs_diff"], 1e-6)


if __name__ == "__main__":
    unittest.main()
