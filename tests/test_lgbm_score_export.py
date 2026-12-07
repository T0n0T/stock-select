import unittest
from pathlib import Path
from unittest.mock import patch

from ml.scoring.export_lgbm_scores import (
    assign_model_ranks,
    export_rows,
    export_scores,
    main,
    resolve_default_paths,
)
from ml.dataset import schema as rank_dataset_schema


class FakeModel:
    def save_model(self, path):
        Path(path).write_text("tree\n", encoding="utf-8")


class LgbmScoreExportTest(unittest.TestCase):
    def test_default_paths_are_method_scoped(self):
        paths = resolve_default_paths("scm")

        self.assertIn("diagnostics/ml/scm", str(paths["output"]))
        self.assertEqual(paths["model_output_dir"].name, "model")
        self.assertEqual(paths["dataset"].name, "rank_dataset.csv")

    def test_default_paths_follow_explicit_model_output_dir_for_trial_exports(self):
        model_output_dir = Path("diagnostics/ml/scm/tuning/trial-001")

        paths = resolve_default_paths("scm", model_output_dir=model_output_dir)

        self.assertEqual(paths["dataset"], Path("diagnostics/ml/scm/rank_dataset.csv"))
        self.assertEqual(paths["feature_manifest"], model_output_dir / "feature_manifest.json")
        self.assertEqual(paths["output"], model_output_dir / "lgbm_scores.csv")
        self.assertEqual(paths["summary_output"], model_output_dir / "lgbm_scores_summary.json")
        self.assertEqual(paths["model_output_dir"], model_output_dir)

    def test_main_uses_trial_report_training_params_for_model_output_dir(self):
        import json
        import tempfile

        with tempfile.TemporaryDirectory() as temp_dir:
            model_output_dir = Path(temp_dir) / "trial-001"
            model_output_dir.mkdir()
            (model_output_dir / "lgbm_rank_report_raw_plus_signal.json").write_text(
                json.dumps(
                    {
                        "label_column": "ret3_ge5_label",
                        "model_params": {
                            "num_leaves": 5,
                            "min_data_in_leaf": 240,
                            "num_boost_round": 60,
                            "learning_rate": 0.05,
                            "num_threads": 16,
                            "label_gain": [0, 1, 5, 15],
                            "lambdarank_truncation_level": 8,
                        },
                    }
                ),
                encoding="utf-8",
            )

            with patch("ml.scoring.export_lgbm_scores.export_scores", return_value={"ok": True}) as export_scores:
                rc = main(["--method", "b2", "--model-output-dir", str(model_output_dir)])

        self.assertEqual(rc, 0)
        kwargs = export_scores.call_args.kwargs
        self.assertEqual(kwargs["num_leaves"], 5)
        self.assertEqual(kwargs["min_data_in_leaf"], 240)
        self.assertEqual(kwargs["num_threads"], 16)
        self.assertEqual(kwargs["label_column"], "ret3_ge5_label")
        self.assertEqual(kwargs["label_gain"], [0, 1, 5, 15])
        self.assertEqual(kwargs["lambdarank_truncation_level"], 8)

    def test_main_restores_full_trial_lightgbm_params_for_model_output_dir(self):
        import json
        import tempfile

        with tempfile.TemporaryDirectory() as temp_dir:
            model_output_dir = Path(temp_dir) / "trial-001"
            model_output_dir.mkdir()
            (model_output_dir / "feature_manifest.json").write_text(
                json.dumps({"numeric_features": ["factor"], "categorical_features": []}),
                encoding="utf-8",
            )
            (model_output_dir / "lgbm_rank_report_raw_numeric.json").write_text(
                json.dumps(
                    {
                        "label_column": "rank_label_5d",
                        "categorical_encoding": "native",
                        "model_params": {
                            "num_leaves": 5,
                            "min_data_in_leaf": 240,
                            "num_boost_round": 77,
                            "learning_rate": 0.03,
                            "boosting_type": "dart",
                            "bagging_fraction": 0.73,
                            "bagging_freq": 4,
                            "feature_fraction": 0.81,
                            "lambda_l1": 0.12,
                            "lambda_l2": 0.34,
                            "min_gain_to_split": 0.56,
                            "num_threads": 16,
                            "label_gain": [0, 1, 5, 15],
                            "lambdarank_truncation_level": 8,
                            "eval_at": [3, 5, 10],
                            "early_stopping_rounds": 11,
                            "seed": 29,
                            "categorical_encoding": "native",
                        },
                    }
                ),
                encoding="utf-8",
            )

            with patch("ml.scoring.export_lgbm_scores.export_scores", return_value={"ok": True}) as export_scores:
                rc = main(["--method", "b2", "--model-output-dir", str(model_output_dir)])

        self.assertEqual(rc, 0)
        kwargs = export_scores.call_args.kwargs
        self.assertEqual(kwargs["boosting_type"], "dart")
        self.assertEqual(kwargs["bagging_fraction"], 0.73)
        self.assertEqual(kwargs["bagging_freq"], 4)
        self.assertEqual(kwargs["feature_fraction"], 0.81)
        self.assertEqual(kwargs["lambda_l1"], 0.12)
        self.assertEqual(kwargs["lambda_l2"], 0.34)
        self.assertEqual(kwargs["min_gain_to_split"], 0.56)
        self.assertEqual(kwargs["eval_at"], [3, 5, 10])
        self.assertEqual(kwargs["early_stopping_rounds"], 11)
        self.assertEqual(kwargs["seed"], 29)
        self.assertEqual(kwargs["categorical_encoding"], "native")

    def test_export_scores_does_not_rewrite_existing_model_artifacts_by_default(self):
        import csv
        import json
        import tempfile

        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            dataset = root / "dataset.csv"
            with dataset.open("w", encoding="utf-8", newline="") as handle:
                writer = csv.DictWriter(handle, fieldnames=["date", "code", "rank_label_3d", "factor"])
                writer.writeheader()
                writer.writerows(
                    [
                        {"date": "2026-01-01", "code": "a", "rank_label_3d": "1", "factor": "1"},
                        {"date": "2026-03-01", "code": "b", "rank_label_3d": "2", "factor": "2"},
                    ]
                )
            feature_manifest = root / "feature_manifest.json"
            feature_manifest.write_text(
                json.dumps({"numeric_features": ["factor"], "categorical_features": []}),
                encoding="utf-8",
            )
            artifact_dir = root / "trial"
            artifact_dir.mkdir()
            model_path = artifact_dir / "model.txt"
            metadata_path = artifact_dir / "model_metadata.json"
            model_path.write_text("existing-model\n", encoding="utf-8")
            metadata_path.write_text('{"existing": true}\n', encoding="utf-8")

            with patch("ml.scoring.export_lgbm_scores.train_model_result") as train_model_result:
                train_model_result.return_value = type(
                    "Result",
                    (),
                    {
                        "train_scored": [],
                        "test_scored": [{"date": "2026-03-01", "code": "b", "model_score": 0.5}],
                        "top_features": [],
                        "feature_count": 1,
                        "model": FakeModel(),
                        "feature_names": ["factor"],
                        "lightgbm_feature_names": ["factor"],
                        "category_levels": {},
                        "categorical_code_maps": {},
                    },
                )()

                summary = export_scores(
                    dataset=dataset,
                    feature_manifest=feature_manifest,
                    output=root / "scores.csv",
                    summary_output=root / "summary.json",
                    model_output_dir=artifact_dir,
                    train_end_exclusive="2026-03-01",
                    score_start="2026-03-01",
                    score_end="2026-03-31",
                    num_leaves=9,
                    min_data_in_leaf=120,
                    num_boost_round=60,
                    learning_rate=0.05,
                    num_threads=1,
                    label_column="rank_label_3d",
                )

            self.assertEqual(model_path.read_text(encoding="utf-8"), "existing-model\n")
            self.assertEqual(metadata_path.read_text(encoding="utf-8"), '{"existing": true}\n')
            self.assertEqual(summary["model_artifacts"], {"model": str(model_path), "metadata": str(metadata_path)})

    def test_main_inherits_native_categorical_encoding_from_trial_report(self):
        import json
        import tempfile

        with tempfile.TemporaryDirectory() as temp_dir:
            model_output_dir = Path(temp_dir) / "trial-001"
            model_output_dir.mkdir()
            (model_output_dir / "feature_manifest.json").write_text(
                json.dumps(
                    {
                        "numeric_features": ["close_to_zxdkx_pct"],
                        "categorical_features": ["env"],
                        "categorical_levels": {"env": ["weak", "strong"]},
                        "categorical_encoding": "one_hot",
                    }
                ),
                encoding="utf-8",
            )
            (model_output_dir / "lgbm_rank_report_raw_plus_signal.json").write_text(
                json.dumps(
                    {
                        "categorical_encoding": "native",
                        "model_params": {
                            "num_leaves": 5,
                            "min_data_in_leaf": 240,
                            "num_boost_round": 60,
                            "learning_rate": 0.05,
                            "num_threads": 8,
                        },
                    }
                ),
                encoding="utf-8",
            )

            with patch("ml.scoring.export_lgbm_scores.export_scores", return_value={"ok": True}) as export_scores:
                rc = main(["--method", "b2", "--model-output-dir", str(model_output_dir)])

        self.assertEqual(rc, 0)
        self.assertEqual(export_scores.call_args.kwargs["categorical_encoding"], "native")

    def test_export_scores_writes_native_categorical_metadata(self):
        import csv
        import json
        import tempfile

        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            dataset = root / "dataset.csv"
            with dataset.open("w", encoding="utf-8", newline="") as handle:
                writer = csv.DictWriter(
                    handle,
                    fieldnames=["date", "code", "rank_label_3d", "close_to_zxdkx_pct", "env"],
                )
                writer.writeheader()
                writer.writerows(
                    [
                        {"date": "2026-01-01", "code": "a", "rank_label_3d": "1", "close_to_zxdkx_pct": "1", "env": "weak"},
                        {"date": "2026-03-01", "code": "b", "rank_label_3d": "2", "close_to_zxdkx_pct": "2", "env": "strong"},
                    ]
                )
            feature_manifest = root / "feature_manifest.json"
            feature_manifest.write_text(
                json.dumps(
                    {
                        "numeric_features": ["close_to_zxdkx_pct"],
                        "categorical_features": ["env"],
                        "categorical_levels": {"env": ["weak", "strong"]},
                        "categorical_encoding": "native",
                    }
                ),
                encoding="utf-8",
            )
            artifact_dir = root / "model"

            with patch("ml.scoring.export_lgbm_scores.train_model_result") as train_model_result:
                train_model_result.return_value = type(
                    "Result",
                    (),
                    {
                        "train_scored": [],
                        "test_scored": [{"date": "2026-03-01", "code": "b", "model_score": 0.5}],
                        "top_features": [{"feature": "env", "importance": 1}],
                        "feature_count": 2,
                        "model": FakeModel(),
                        "feature_names": ["close_to_zxdkx_pct", "env"],
                        "lightgbm_feature_names": ["close_to_zxdkx_pct", "env"],
                        "category_levels": {"env": ["weak", "strong"]},
                        "categorical_code_maps": {"env": {"weak": 0, "strong": 1}},
                    },
                )()

                summary = export_scores(
                    dataset=dataset,
                    feature_manifest=feature_manifest,
                    output=root / "scores.csv",
                    summary_output=root / "summary.json",
                    model_output_dir=artifact_dir,
                    train_end_exclusive="2026-03-01",
                    score_start="2026-03-01",
                    score_end="2026-03-31",
                    num_leaves=9,
                    min_data_in_leaf=120,
                    num_boost_round=60,
                    learning_rate=0.05,
                    num_threads=1,
                    label_column="rank_label_3d",
                    categorical_encoding="native",
                    write_model_artifacts=True,
                )

            metadata = json.loads((artifact_dir / "model_metadata.json").read_text(encoding="utf-8"))

        self.assertEqual(train_model_result.call_args.kwargs["categorical_encoding"], "native")
        self.assertEqual(metadata["categorical_encoding"], "native")
        self.assertEqual(metadata["feature_names"], ["close_to_zxdkx_pct", "env"])
        self.assertEqual(metadata["categorical_code_maps"], {"env": {"weak": 0, "strong": 1}})
        self.assertEqual(summary["categorical_encoding"], "native")

    def test_assign_model_ranks_are_date_local_and_score_descending(self):
        rows = [
            {"date": "2026-03-02", "code": "b", "model_score": 0.2},
            {"date": "2026-03-02", "code": "a", "model_score": 0.2},
            {"date": "2026-03-02", "code": "c", "model_score": 0.1},
            {"date": "2026-03-03", "code": "d", "model_score": 0.5},
        ]

        ranked = assign_model_ranks(rows)

        ranks = {(row["date"], row["code"]): row["model_rank"] for row in ranked}
        self.assertEqual(ranks[("2026-03-02", "a")], 1)
        self.assertEqual(ranks[("2026-03-02", "b")], 2)
        self.assertEqual(ranks[("2026-03-02", "c")], 3)
        self.assertEqual(ranks[("2026-03-03", "d")], 1)

    def test_export_rows_uses_stable_contract_columns(self):
        rows = [{"date": "2026-03-02", "code": "a", "model_score": 0.12345678901}]

        exported = export_rows(rows)

        self.assertEqual(
            exported,
            [{"date": "2026-03-02", "code": "a", "model_score": "0.1234567890", "model_rank": "1"}],
        )

    def test_export_scores_persists_current_runtime_metadata_shape(self):
        import csv
        import json
        import tempfile

        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            dataset = root / "dataset.csv"
            with dataset.open("w", encoding="utf-8", newline="") as handle:
                writer = csv.DictWriter(
                    handle,
                    fieldnames=["date", "code", "rank_label_3d", "close_to_zxdkx_pct", "env"],
                )
                writer.writeheader()
                writer.writerows(
                    [
                        {"date": "2026-01-01", "code": "a", "rank_label_3d": "1", "close_to_zxdkx_pct": "1", "env": "weak"},
                        {"date": "2026-03-01", "code": "b", "rank_label_3d": "2", "close_to_zxdkx_pct": "2", "env": "strong"},
                    ]
                )
            feature_manifest = root / "feature_manifest.json"
            feature_manifest.write_text(
                json.dumps(
                    {
                        "numeric_features": ["close_to_zxdkx_pct"],
                        "categorical_features": ["env"],
                        "categorical_levels": {"env": ["weak", "strong", "neutral"]},
                    }
                ),
                encoding="utf-8",
            )
            artifact_dir = root / "model"

            with patch("ml.scoring.export_lgbm_scores.train_model_result") as train_model_result:
                train_model_result.return_value = type(
                    "Result",
                    (),
                    {
                        "train_scored": [],
                        "test_scored": [{"date": "2026-03-01", "code": "b", "model_score": 0.5}],
                        "top_features": [{"feature": "close_to_zxdkx_pct", "importance": 1}],
                        "feature_count": 3,
                        "model": FakeModel(),
                        "feature_names": ["close_to_zxdkx_pct", "env=weak", "env=strong", "env=neutral"],
                        "lightgbm_feature_names": ["close_to_zxdkx_pct", "env_weak", "env_strong", "env_neutral"],
                        "category_levels": {"env": ["weak", "strong", "neutral"]},
                        "categorical_code_maps": {"env": {"weak": 0, "strong": 1, "neutral": 2}},
                    },
                )()

                summary = export_scores(
                    dataset=dataset,
                    feature_manifest=feature_manifest,
                    output=root / "scores.csv",
                    summary_output=root / "summary.json",
                    model_output_dir=artifact_dir,
                    train_end_exclusive="2026-03-01",
                    score_start="2026-03-01",
                    score_end="2026-03-31",
                    num_leaves=9,
                    min_data_in_leaf=120,
                    num_boost_round=60,
                    learning_rate=0.05,
                    num_threads=1,
                    label_gain=[0, 1, 5, 15],
                    lambdarank_truncation_level=8,
                    label_column="rank_label_3d",
                    write_model_artifacts=True,
                )

            metadata = json.loads((artifact_dir / "model_metadata.json").read_text(encoding="utf-8"))
            self.assertTrue((artifact_dir / "model.txt").exists())
            self.assertEqual(
                train_model_result.call_args.kwargs["fixed_categorical_levels"],
                {"env": ["weak", "strong", "neutral"]},
            )
            self.assertEqual(train_model_result.call_args.kwargs["label_gain"], [0, 1, 5, 15])
            self.assertEqual(train_model_result.call_args.kwargs["lambdarank_truncation_level"], 8)
            self.assertEqual(train_model_result.call_args.kwargs["categorical_encoding"], "one_hot")
            self.assertEqual(metadata["feature_names"], ["close_to_zxdkx_pct", "env=weak", "env=strong", "env=neutral"])
            self.assertEqual(metadata["categorical_levels"], {"env": ["weak", "strong", "neutral"]})
            self.assertEqual(metadata["categorical_encoding"], "one_hot")
            self.assertEqual(metadata["label_column"], "rank_label_3d")
            self.assertEqual(metadata["model_params"]["label_gain"], [0, 1, 5, 15])
            self.assertEqual(metadata["model_params"]["lambdarank_truncation_level"], 8)
            self.assertEqual(summary["model_artifacts"]["model"], str(artifact_dir / "model.txt"))

    def test_export_scores_preserves_trial_feature_selection_metadata(self):
        import csv
        import json
        import tempfile

        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            dataset = root / "dataset.csv"
            with dataset.open("w", encoding="utf-8", newline="") as handle:
                writer = csv.DictWriter(
                    handle,
                    fieldnames=["date", "code", "rank_label_3d", "ret3", "close_to_zxdkx_pct"],
                )
                writer.writeheader()
                writer.writerows(
                    [
                        {"date": "2026-01-01", "code": "a", "rank_label_3d": "3", "ret3": "6", "close_to_zxdkx_pct": "1"},
                        {"date": "2026-03-01", "code": "b", "rank_label_3d": "0", "ret3": "-1", "close_to_zxdkx_pct": "2"},
                    ]
                )
            feature_manifest = root / "feature_manifest.json"
            feature_manifest.write_text(
                json.dumps({"numeric_features": ["close_to_zxdkx_pct"], "categorical_features": []}),
                encoding="utf-8",
            )
            feature_selection = {
                "mode": "cumulative_importance",
                "candidate_feature_count": 3,
                "selected_feature_count": 1,
                "dropped_feature_count": 2,
                "selected_features": ["close_to_zxdkx_pct"],
                "dropped_features": ["x1", "x2"],
            }
            artifact_dir = root / "model"
            artifact_dir.mkdir()
            (artifact_dir / "lgbm_rank_report_raw_numeric.json").write_text(
                json.dumps({"feature_selection": feature_selection}),
                encoding="utf-8",
            )

            with patch("ml.scoring.export_lgbm_scores.train_model_result") as train_model_result:
                train_model_result.return_value = type(
                    "Result",
                    (),
                    {
                        "train_scored": [],
                        "test_scored": [{"date": "2026-03-01", "code": "b", "model_score": 0.5}],
                        "top_features": [],
                        "feature_count": 1,
                        "model": FakeModel(),
                        "feature_names": ["close_to_zxdkx_pct"],
                        "lightgbm_feature_names": ["close_to_zxdkx_pct"],
                        "category_levels": {},
                        "categorical_code_maps": {},
                    },
                )()

                export_scores(
                    dataset=dataset,
                    feature_manifest=feature_manifest,
                    output=root / "scores.csv",
                    summary_output=root / "summary.json",
                    model_output_dir=artifact_dir,
                    train_end_exclusive="2026-03-01",
                    score_start="2026-03-01",
                    score_end="2026-03-31",
                    num_leaves=9,
                    min_data_in_leaf=120,
                    num_boost_round=60,
                    learning_rate=0.05,
                    num_threads=1,
                    label_column="rank_label_3d",
                    write_model_artifacts=True,
                )

            metadata = json.loads((artifact_dir / "model_metadata.json").read_text(encoding="utf-8"))
            self.assertEqual(metadata["feature_selection"], feature_selection)

    def test_export_scores_keeps_unlabeled_score_rows(self):
        import csv
        import json
        import tempfile

        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            dataset = root / "dataset.csv"
            with dataset.open("w", encoding="utf-8", newline="") as handle:
                writer = csv.DictWriter(
                    handle,
                    fieldnames=["date", "code", "rank_label_5d", "ret5", "close_to_zxdkx_pct"],
                )
                writer.writeheader()
                writer.writerows(
                    [
                        {
                            "date": "2026-05-29",
                            "code": "a",
                            "rank_label_5d": "3",
                            "ret5": "6",
                            "close_to_zxdkx_pct": "1",
                        },
                        {
                            "date": "2026-06-05",
                            "code": "b",
                            "rank_label_5d": "",
                            "ret5": "",
                            "close_to_zxdkx_pct": "2",
                        },
                    ]
                )
            feature_manifest = root / "feature_manifest.json"
            feature_manifest.write_text(
                json.dumps({"numeric_features": ["close_to_zxdkx_pct"], "categorical_features": []}),
                encoding="utf-8",
            )

            with patch("ml.scoring.export_lgbm_scores.train_model_result") as train_model_result:
                train_model_result.return_value = type(
                    "Result",
                    (),
                    {
                        "train_scored": [],
                        "test_scored": [{"date": "2026-06-05", "code": "b", "model_score": 0.5}],
                        "top_features": [],
                        "feature_count": 1,
                        "model": FakeModel(),
                        "feature_names": ["close_to_zxdkx_pct"],
                        "lightgbm_feature_names": ["close_to_zxdkx_pct"],
                        "category_levels": {},
                        "categorical_code_maps": {},
                    },
                )()

                summary = export_scores(
                    dataset=dataset,
                    feature_manifest=feature_manifest,
                    output=root / "scores.csv",
                    summary_output=root / "summary.json",
                    model_output_dir=root / "model",
                    train_end_exclusive="2026-06-01",
                    score_start="2026-06-05",
                    score_end="2026-06-05",
                    num_leaves=7,
                    min_data_in_leaf=80,
                    num_boost_round=100,
                    learning_rate=0.05,
                    num_threads=1,
                    label_column="rank_label_5d",
                )

            score_rows = train_model_result.call_args.args[1]
            self.assertEqual([row["code"] for row in score_rows], ["b"])
            self.assertEqual(summary["score_row_count"], 1)
            self.assertEqual(summary["score_start"], "2026-06-05")
            self.assertEqual(summary["score_end"], "2026-06-05")

    def test_export_scores_uses_method_registered_feature_manifest_columns(self):
        import csv
        import json
        import tempfile

        original = rank_dataset_schema.METHOD_RAW_FACTOR_COLUMNS["scm"]
        try:
            rank_dataset_schema.METHOD_RAW_FACTOR_COLUMNS["scm"] = [*original, "scm_only_raw_factor"]
            with tempfile.TemporaryDirectory() as temp_dir:
                root = Path(temp_dir)
                dataset = root / "dataset.csv"
                with dataset.open("w", encoding="utf-8", newline="") as handle:
                    writer = csv.DictWriter(
                        handle,
                        fieldnames=["date", "code", "rank_label_3d", "close_to_zxdkx_pct", "scm_only_raw_factor"],
                    )
                    writer.writeheader()
                    writer.writerows(
                        [
                            {
                                "date": "2026-01-01",
                                "code": "a",
                                "rank_label_3d": "1",
                                "close_to_zxdkx_pct": "1",
                                "scm_only_raw_factor": "11",
                            },
                            {
                                "date": "2026-03-01",
                                "code": "b",
                                "rank_label_3d": "2",
                                "close_to_zxdkx_pct": "2",
                                "scm_only_raw_factor": "12",
                            },
                        ]
                    )
                feature_manifest = root / "feature_manifest.json"
                feature_manifest.write_text(
                    json.dumps(
                        {
                            "numeric_features": ["close_to_zxdkx_pct", "scm_only_raw_factor"],
                            "categorical_features": [],
                        }
                    ),
                    encoding="utf-8",
                )

                with patch("ml.scoring.export_lgbm_scores.train_model_result") as train_model_result:
                    train_model_result.return_value = type(
                        "Result",
                        (),
                        {
                            "train_scored": [],
                            "test_scored": [{"date": "2026-03-01", "code": "b", "model_score": 0.5}],
                            "top_features": [],
                            "feature_count": 2,
                            "model": FakeModel(),
                            "feature_names": ["close_to_zxdkx_pct", "scm_only_raw_factor"],
                            "lightgbm_feature_names": ["close_to_zxdkx_pct", "scm_only_raw_factor"],
                            "category_levels": {},
                            "categorical_code_maps": {},
                        },
                    )()

                    export_scores(
                        dataset=dataset,
                        feature_manifest=feature_manifest,
                        output=root / "scores.csv",
                        summary_output=root / "summary.json",
                        model_output_dir=root / "model",
                        train_end_exclusive="2026-03-01",
                        score_start="2026-03-01",
                        score_end="2026-03-31",
                        num_leaves=9,
                        min_data_in_leaf=120,
                        num_boost_round=60,
                        learning_rate=0.05,
                        num_threads=1,
                        label_column="rank_label_3d",
                        method="scm",
                    )

            self.assertEqual(
                train_model_result.call_args.kwargs["numeric_columns"],
                ["close_to_zxdkx_pct", "scm_only_raw_factor"],
            )
        finally:
            rank_dataset_schema.METHOD_RAW_FACTOR_COLUMNS["scm"] = original

    def test_score_export_and_trial_retraining_inherit_label_scheme_from_trial_report(self):
        import csv
        import json
        import tempfile
        from collections import Counter
        from ml.cli import main as ml_main
        from ml.dataset.labels import LABEL_SCHEME_EQUAL_QUARTILE, LABEL_SCHEME_LEGACY, ForwardLabelBuilder
        from ml.diagnostics.controlled_rerank import load_trial_model_config, rolling_oof_predictions
        from ml.scoring import score_blends
        from ml.training.trial_params import trial_config_from_report, trial_report_defaults

        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            trial_dir = root / "trial_001"
            trial_dir.mkdir(parents=True)
            dataset = root / "rank_dataset.csv"

            raw_rows = []
            for day_idx, day in enumerate(("2026-01-01", "2026-01-02", "2026-01-03", "2026-01-10")):
                for idx in range(20):
                    raw_rows.append({
                        "date": day,
                        "code": f"{idx + 1:06d}.SZ",
                        "env": "strong",
                        "close_to_ma25_pct": f"{idx * 0.5:.4f}",
                        "ret3": "" if day == "2026-01-10" else f"{float(idx):.4f}",
                        "ret5": "" if day == "2026-01-10" else f"{float(idx):.4f}",
                        "ret10": "" if day == "2026-01-10" else f"{float(idx):.4f}",
                    })
            legacy_rows = ForwardLabelBuilder.add_day_relative_labels(raw_rows, label_scheme=LABEL_SCHEME_LEGACY)
            with dataset.open("w", encoding="utf-8", newline="") as handle:
                writer = csv.DictWriter(handle, fieldnames=list(legacy_rows[0]))
                writer.writeheader()
                writer.writerows(legacy_rows)

            (trial_dir / "feature_manifest.json").write_text(
                json.dumps({"numeric_features": ["close_to_ma25_pct"], "categorical_features": []}),
                encoding="utf-8",
            )
            (trial_dir / "lgbm_rank_report_raw_numeric.json").write_text(
                json.dumps({
                    "label_column": "rank_label_3d",
                    "label_scheme": LABEL_SCHEME_EQUAL_QUARTILE,
                    "categorical_encoding": "one_hot",
                    "model_params": {"num_leaves": 9, "min_data_in_leaf": 10, "num_boost_round": 20},
                }),
                encoding="utf-8",
            )

            self.assertEqual(trial_report_defaults(trial_dir).get("label_scheme"), LABEL_SCHEME_EQUAL_QUARTILE)
            self.assertEqual(trial_config_from_report(trial_dir).get("label_scheme"), LABEL_SCHEME_EQUAL_QUARTILE)

            captured_export_train: list[dict[str, object]] = []

            def fake_export_train(train_rows, score_rows, **_kwargs):
                captured_export_train.extend(train_rows)
                return type(
                    "Result",
                    (),
                    {
                        "train_scored": [{**r, "model_score": 0.1} for r in train_rows],
                        "test_scored": [{**r, "model_score": 0.5} for r in score_rows],
                        "top_features": [],
                        "feature_count": 1,
                        "model": FakeModel(),
                        "feature_names": ["close_to_ma25_pct"],
                        "lightgbm_feature_names": ["close_to_ma25_pct"],
                        "category_levels": {},
                        "categorical_code_maps": {},
                    },
                )()

            with patch("ml.scoring.export_lgbm_scores.train_model_result", side_effect=fake_export_train):
                rc = ml_main([
                    "score", "export-lgbm",
                    "--method", "pbm",
                    "--dataset", str(dataset),
                    "--model-output-dir", str(trial_dir),
                    "--train-end-exclusive", "2026-01-05",
                    "--score-start", "2026-01-10",
                    "--score-end", "2026-01-10",
                    "--write-model-artifacts",
                ])
            self.assertEqual(rc, 0)
            first_day_train = [r for r in captured_export_train if r["date"] == "2026-01-01"]
            self.assertEqual(Counter(int(r["rank_label_3d"]) for r in first_day_train), {0: 5, 1: 5, 2: 5, 3: 5})
            summary = json.loads((trial_dir / "lgbm_scores_summary.json").read_text(encoding="utf-8"))
            self.assertEqual(summary["label_scheme"], LABEL_SCHEME_EQUAL_QUARTILE)
            metadata = json.loads((trial_dir / "model_metadata.json").read_text(encoding="utf-8"))
            self.assertEqual(metadata["label_scheme"], LABEL_SCHEME_EQUAL_QUARTILE)

            # controlled_rerank and score_blends also honor trial label_scheme
            captured_rerank: list[dict[str, object]] = []
            cfg = load_trial_model_config("trial_a", trial_dir, rows=legacy_rows, method="pbm")
            self.assertEqual(cfg.label_scheme, LABEL_SCHEME_EQUAL_QUARTILE)
            with patch(
                "ml.diagnostics.controlled_rerank.train_model_result",
                side_effect=lambda tr, te, **kw: (captured_rerank.extend(tr), fake_export_train(tr, te, **kw))[1],
            ):
                rolling_oof_predictions(
                    legacy_rows[:60], [cfg], rolling_train_dates=2, rolling_test_dates=1, rolling_folds=1, purge_gap=0,
                )
            rerank_day1 = [r for r in captured_rerank if r["date"] == "2026-01-01"]
            self.assertEqual(Counter(int(r["rank_label_3d"]) for r in rerank_day1), {0: 5, 1: 5, 2: 5, 3: 5})

            captured_blend: list[dict[str, object]] = []

            def fake_blend_train(tr, te, **_kw):
                captured_blend.extend(tr)
                return ([{**r, "model_score": 0.1} for r in tr], [{**r, "model_score": 0.5} for r in te], [], 1)

            with patch.object(score_blends, "train_model", side_effect=fake_blend_train):
                score_blends.rolling_scores_for_trial(
                    legacy_rows[:60], trial_dir=trial_dir, method="pbm",
                    rolling_train_dates=2, rolling_test_dates=1, rolling_folds=1, purge_gap=0,
                )
            blend_day1 = [r for r in captured_blend if r["date"] == "2026-01-01"]
            self.assertEqual(Counter(int(r["rank_label_3d"]) for r in blend_day1), {0: 5, 1: 5, 2: 5, 3: 5})


if __name__ == "__main__":
    unittest.main()
