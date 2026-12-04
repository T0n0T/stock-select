from __future__ import annotations

import json
import tempfile
import unittest
from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path
from typing import Any

import numpy as np

from ml.cli import main
from ml.model_ops.promote import file_hash, list_archived_models, promote_model, rollback_model
from ml.model_ops.validate import validate_model_artifacts
from ml.training.base import (
    AllFeaturesSelector,
    DayDemeanWinsorTarget,
    ExpDecayWeighter,
    IdentityTarget,
    OrthoIcirSelector,
    RankModelAdapter,
    UniformWeighter,
)
from tests.test_lgbm_model_promotion import write_candidate_model, write_routed_candidate_model


class TrainingAdaptersTest(unittest.TestCase):
    def test_rank_model_adapter_supports_structural_conformance(self):
        class DummyAdapter:
            model_format = "dummy"

            def fit(self, X_train, y_train, *, groups=None, sample_weight=None, X_val=None, y_val=None) -> None:
                self.mean = np.average(y_train, weights=sample_weight)

            def predict(self, X) -> np.ndarray:
                return np.full(len(X), self.mean)

            def export(self, output_dir: Path, metadata: dict[str, Any]) -> Path:
                path = output_dir / "dummy.json"
                path.write_text(json.dumps({**metadata, "mean": self.mean}), encoding="utf-8")
                return path

        adapter: RankModelAdapter = DummyAdapter()
        self.assertIsInstance(adapter, RankModelAdapter)
        adapter.fit([[1], [2]], [1, 3], groups=[2], sample_weight=[1, 3])
        np.testing.assert_allclose(adapter.predict([[0]]), [2.5])
        with tempfile.TemporaryDirectory() as temp_dir:
            path = adapter.export(Path(temp_dir), {"model_format": adapter.model_format})
            self.assertEqual(json.loads(path.read_text(encoding="utf-8")), {"model_format": "dummy", "mean": 2.5})

    def test_ortho_icir_prunes_correlated_features_fitted_on_train_only(self):
        signal = np.tile([0, 1, 2, 3], 3)
        weak = np.array([0, 2, 1, 3, 1, 3, 0, 2, 3, 2, 1, 0])
        train = np.column_stack((signal, -signal, weak))
        dates = np.repeat(["2026-01-02", "2026-01-05", "2026-01-06"], 4)
        names = ["signal", "inverse_copy", "weak"]

        identity = AllFeaturesSelector()
        identity.fit(train, signal, feature_names=names)
        self.assertEqual(identity.transform_names(), names)
        self.assertEqual(identity.transform_indices(), [0, 1, 2])

        selector = OrthoIcirSelector(max_features=2, max_corr=0.8, min_days=3)
        selector.fit(train, signal, dates=dates, feature_names=names)
        validation = np.array([[9, 0, 2], [8, 1, 3]])
        np.testing.assert_array_equal(validation[:, selector.transform_indices()], [[9, 2], [8, 3]])
        self.assertEqual(selector.transform_indices(), [0, 2])
        self.assertEqual(selector.transform_names(), ["signal", "weak"])

        # Refitting on different training labels lets the weak feature lead the ranking.
        selector.fit(train, weak, dates=dates, feature_names=names)
        self.assertEqual(selector.transform_names(), ["weak", "signal"])

    def test_ortho_icir_bidirectional_and_minimum_valid_days(self):
        train = [[3, 1], [2, 2], [1, 3], [3, 0], [2, 0], [1, 0]]
        y = [1, 2, 3, 1, 2, 3]
        dates = np.repeat(["2026-01-02", "2026-01-05"], 3)
        for bidirectional, expected in [(True, [0]), (False, [])]:
            with self.subTest(bidirectional=bidirectional):
                selector = OrthoIcirSelector(max_features=2, max_corr=1.0, min_days=2, bidirectional=bidirectional)
                selector.fit(train, y, dates=dates)
                self.assertEqual(selector.transform_indices(), expected)

    def test_day_demean_winsor_uses_symmetric_train_fold_bounds(self):
        train = [0, 2, 10, 100, 102, 104]
        train_dates = ["2026-01-02"] * 3 + ["2026-01-05"] * 3
        validation = [1000, 1020, 1040, 40, 41, 42]
        val_dates = ["2026-01-06"] * 3 + ["2026-01-07"] * 3
        identity = IdentityTarget()
        identity.fit(train)
        np.testing.assert_array_equal(identity.transform(validation), validation)

        transformer = DayDemeanWinsorTarget(winsor_quantile=0.5)
        transformer.fit(train, dates=train_dates)
        np.testing.assert_allclose(transformer.transform(train, dates=train_dates), [-2, -2, 2, -2, 0, 2])
        np.testing.assert_allclose(transformer.transform(validation, dates=val_dates), [-2, 0, 2, -1, 0, 1])

    def test_exp_decay_uses_calendar_half_life_with_unsorted_dates(self):
        dates = ["2026-01-06", "2026-01-02", "2026-01-04", "2026-01-06"]
        np.testing.assert_array_equal(UniformWeighter().compute_weights(dates), [1, 1, 1, 1])
        np.testing.assert_allclose(ExpDecayWeighter(half_life_days=2).compute_weights(dates), [1, 0.25, 0.5, 1])


def use_custom_artifact(model_dir: Path) -> Path:
    model_path = model_dir / "weights" / "ranker.json"
    model_path.parent.mkdir()
    (model_dir / "model.txt").rename(model_path)
    metadata_path = model_dir / "model_metadata.json"
    metadata = json.loads(metadata_path.read_text(encoding="utf-8"))
    metadata.update(model_format="linear_json", model_file="weights/ranker.json", preprocess="day_zscore")
    metadata_path.write_text(json.dumps(metadata), encoding="utf-8")
    return model_path


class ModelArtifactMetadataTest(unittest.TestCase):
    def test_validate_rejects_filename_overwritten_during_promotion(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            candidate = Path(temp_dir)
            write_candidate_model(candidate)
            (candidate / "model.txt").rename(candidate / "model_card.json")
            metadata_path = candidate / "model_metadata.json"
            metadata = json.loads(metadata_path.read_text(encoding="utf-8"))
            metadata["model_file"] = "model_card.json"
            metadata_path.write_text(json.dumps(metadata), encoding="utf-8")

            with self.assertRaisesRegex(ValueError, "model_file.*model_card.json"):
                validate_model_artifacts(candidate)

    def test_validate_promote_and_status_accept_custom_and_legacy_artifacts(self):
        for custom in (False, True):
            with self.subTest(custom=custom), tempfile.TemporaryDirectory() as temp_dir:
                runtime = Path(temp_dir)
                candidate = runtime / "candidate"
                target = runtime / "models" / "b2"
                write_candidate_model(candidate)
                if custom:
                    model_path = use_custom_artifact(candidate)
                    model_format, preprocess = "linear_json", "day_zscore"
                    # A legacy file may coexist with the configured file.
                    (candidate / "model.txt").write_text("stale\n", encoding="utf-8")
                else:
                    model_path = candidate / "model.txt"
                    model_format, preprocess = "lightgbm_text", "none"
                model_file = model_path.relative_to(candidate).as_posix()

                validation = validate_model_artifacts(candidate)
                self.assertEqual(validation["model_file"], model_file)
                self.assertEqual(validation["model_format"], model_format)
                self.assertEqual(validation["preprocess"], preprocess)
                self.assertEqual(validation["model_sha256"], file_hash(model_path))

                promote_model(candidate, target, now="20261204T000000Z")
                self.assertEqual((target / model_file).read_bytes(), model_path.read_bytes())
                (target / "model_state.json").unlink()
                if custom:
                    (target / "model.txt").unlink()
                stdout = StringIO()
                with redirect_stdout(stdout):
                    self.assertEqual(main(["model", "status", "--runtime-root", str(runtime)]), 0)
                status = stdout.getvalue()
                self.assertIn("状态: ready", status)
                self.assertIn("产物检查: OK", status)
                self.assertIn(f"model_format={model_format}", status)
                self.assertIn(f"model_file={model_file}", status)
                self.assertIn(f"preprocess={preprocess}", status)

    def test_archive_and_rollback_preserve_custom_routed_child_file(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            runtime = Path(temp_dir)
            candidate = runtime / "candidate"
            target = runtime / "models" / "b2"
            write_routed_candidate_model(candidate)
            child = Path("models") / "neutral_rf"
            model_path = use_custom_artifact(candidate / child)
            model_file = model_path.relative_to(candidate / child)
            promote_model(candidate, target, now="20261204T000000Z")
            stdout = StringIO()
            with redirect_stdout(stdout):
                self.assertEqual(main(["model", "status", "--runtime-root", str(runtime)]), 0)
            self.assertIn("产物检查: OK", stdout.getvalue())
            self.assertIn("model_format=linear_json", stdout.getvalue())

            legacy = runtime / "legacy"
            write_candidate_model(legacy)
            archive_version = "20261204T010000Z"
            promote_model(legacy, target, now=archive_version)
            row, = list_archived_models(target)
            archived_child = row["validation"]["child_models"]["neutral_rf"]
            self.assertEqual(archived_child["model_file"], model_file.as_posix())
            self.assertEqual(archived_child["model_sha256"], file_hash(model_path))

            rollback_model(target, archive_version, now="20261204T020000Z")
            self.assertEqual((target / child / model_file).read_bytes(), model_path.read_bytes())


if __name__ == "__main__":
    unittest.main()
