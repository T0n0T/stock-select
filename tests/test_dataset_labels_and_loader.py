from __future__ import annotations

import csv
import json
import tempfile
import unittest
from collections import Counter
from pathlib import Path
from unittest.mock import patch


class DatasetLabelsAndLoaderTest(unittest.TestCase):
    def test_quartile_label_schemes(self):
        from ml.dataset.labels import (
            LABEL_SCHEME_EQUAL_QUARTILE,
            LABEL_SCHEME_LEGACY,
            ForwardLabelBuilder,
            quartile_labels,
        )

        values = {f"stock-{index:02}": float(index) for index in range(20)}
        legacy = quartile_labels(values, label_scheme=LABEL_SCHEME_LEGACY)
        equal = ForwardLabelBuilder.quartile_labels(values, label_scheme=LABEL_SCHEME_EQUAL_QUARTILE)

        self.assertEqual(quartile_labels(values), legacy)
        self.assertEqual(Counter(legacy.values()), {0: 7, 1: 6, 2: 6, 3: 1})
        self.assertEqual(list(equal.values()), [0] * 5 + [1] * 5 + [2] * 5 + [3] * 5)

    def test_load_selection_rows_accepts_legacy_and_enveloped_artifacts(self):
        from ml.dataset.loader import CandidateFactorLoader
        from ml.dataset.rank_dataset import EXPECTED_FACTOR_ARTIFACT_VERSION, EXPECTED_FACTOR_LIBRARY_VERSION

        loader = CandidateFactorLoader()
        pick_date = "2026-01-05"
        code = "600000.SH"
        run = {"environment": {"state": "strong"}}
        display = {"rows": [{"code": code, "model_score": 0.5}]}

        with tempfile.TemporaryDirectory() as temp_dir:
            runtime_root = Path(temp_dir)
            artifact_key = f"{pick_date}.b2"
            select_dir = runtime_root / "select" / artifact_key
            factor_dir = runtime_root / "factors" / artifact_key
            select_dir.mkdir(parents=True)
            factor_dir.mkdir(parents=True)
            (factor_dir / "factors.json").write_text(json.dumps({
                "artifact_version": EXPECTED_FACTOR_ARTIFACT_VERSION,
                "factor_library_version": EXPECTED_FACTOR_LIBRARY_VERSION,
                "rows": [{"code": code, "factors": {"close_to_ma25_pct": 1.25}}],
            }), encoding="utf-8")

            for name, run_artifact, display_artifact in (
                ("legacy", run, display),
                ("legacy_null_flattened", {"schema_version": None, **run}, {"schema_version": None, **display}),
                ("legacy_null_nested", {"schema_version": None, "payload": run}, {"schema_version": None, "payload": display}),
                ("nested", {"schema_version": 1, "payload": run}, {"schema_version": 1, "payload": display}),
                ("flattened_v1", {"schema_version": 1, **run}, {"schema_version": 1, **display}),
                ("flattened_v2", {"schema_version": 2, **run}, {"schema_version": 2, **display}),
            ):
                with self.subTest(name=name):
                    (select_dir / "run.json").write_text(json.dumps(run_artifact), encoding="utf-8")
                    (select_dir / "display.json").write_text(json.dumps(display_artifact), encoding="utf-8")

                    rows, warnings = loader.load_selection_rows(
                        runtime_root, method="b2", start_date=pick_date, end_date=pick_date,
                    )

                    self.assertEqual(warnings, [])
                    row, = rows
                    self.assertEqual(row["code"], code)
                    self.assertEqual(row["env"], "strong")
                    self.assertEqual(row["model_score"], 0.5)
                    self.assertEqual(row["close_to_ma25_pct"], 1.25)

    def test_load_selection_rows_rejects_future_and_invalid_schema_versions(self):
        from ml.dataset.loader import CandidateFactorLoader
        from ml.dataset.rank_dataset import EXPECTED_FACTOR_ARTIFACT_VERSION, EXPECTED_FACTOR_LIBRARY_VERSION

        loader = CandidateFactorLoader()
        pick_date = "2026-01-05"
        code = "600000.SH"
        valid_run = {"schema_version": 1, "environment": {"state": "strong"}}
        valid_display = {"schema_version": 1, "rows": [{"code": code, "model_score": 0.5}]}

        with tempfile.TemporaryDirectory() as temp_dir:
            runtime_root = Path(temp_dir)
            artifact_key = f"{pick_date}.b2"
            select_dir = runtime_root / "select" / artifact_key
            factor_dir = runtime_root / "factors" / artifact_key
            select_dir.mkdir(parents=True)
            factor_dir.mkdir(parents=True)
            (factor_dir / "factors.json").write_text(json.dumps({
                "artifact_version": EXPECTED_FACTOR_ARTIFACT_VERSION,
                "factor_library_version": EXPECTED_FACTOR_LIBRARY_VERSION,
                "rows": [{"code": code, "factors": {"close_to_ma25_pct": 1.25}}],
            }), encoding="utf-8")

            bad_versions: tuple[object, ...] = (99, 3, 0, -1, "1", 1.5, True, False)
            for bad_version in bad_versions:
                cases = (
                    ("flattened_run", {"schema_version": bad_version, "environment": {"state": "strong"}}, valid_display, "run.json"),
                    ("nested_run", {"schema_version": bad_version, "payload": {"environment": {"state": "strong"}}}, valid_display, "run.json"),
                    ("flattened_display", valid_run, {"schema_version": bad_version, "rows": [{"code": code}]}, "display.json"),
                    ("nested_display", valid_run, {"schema_version": bad_version, "payload": {"rows": [{"code": code}]}}, "display.json"),
                )
                for label, run_artifact, display_artifact, bad_file in cases:
                    with self.subTest(label=label, bad_version=bad_version):
                        (select_dir / "run.json").write_text(json.dumps(run_artifact), encoding="utf-8")
                        (select_dir / "display.json").write_text(json.dumps(display_artifact), encoding="utf-8")

                        rows, warnings = loader.load_selection_rows(
                            runtime_root, method="b2", start_date=pick_date, end_date=pick_date,
                        )

                        self.assertEqual(rows, [])
                        self.assertEqual(warnings, [f"invalid_selection_json:{select_dir / bad_file}"])

    def test_load_selection_rows_prefers_run_factors_source_and_rejects_run_id_mismatch(self):
        from ml.dataset.loader import CandidateFactorLoader
        from ml.dataset.rank_dataset import EXPECTED_FACTOR_ARTIFACT_VERSION, EXPECTED_FACTOR_LIBRARY_VERSION

        loader = CandidateFactorLoader()
        pick_date = "2026-12-04"
        code = "600335.SH"
        run_id = "20261204T093512104Z-a1b2c3d4"
        factors_source = f"factors/{pick_date}.pbm/runs/{run_id}.factors.json"

        with tempfile.TemporaryDirectory() as temp_dir:
            runtime_root = Path(temp_dir)
            select_dir = runtime_root / "select" / f"{pick_date}.pbm"
            runs_factor_dir = runtime_root / "factors" / f"{pick_date}.pbm" / "runs"
            select_dir.mkdir(parents=True)
            runs_factor_dir.mkdir(parents=True)

            # Main factors.json overwritten with different value (simulating screen --export-factors)
            (runtime_root / "factors" / f"{pick_date}.pbm" / "factors.json").write_text(
                json.dumps({
                    "artifact_version": EXPECTED_FACTOR_ARTIFACT_VERSION,
                    "factor_library_version": EXPECTED_FACTOR_LIBRARY_VERSION,
                    "rows": [{"code": code, "factors": {"close_to_ma25_pct": 99.0}}],
                }),
                encoding="utf-8",
            )
            # Run-isolated snapshot holds the actual values used during run_selection
            (runtime_root / factors_source).write_text(
                json.dumps({
                    "artifact_version": EXPECTED_FACTOR_ARTIFACT_VERSION,
                    "factor_library_version": EXPECTED_FACTOR_LIBRARY_VERSION,
                    "run_id": run_id,
                    "rows": [{"code": code, "factors": {"close_to_ma25_pct": 1.75}}],
                }),
                encoding="utf-8",
            )
            run_payload = {
                "schema_version": 2,
                "run_id": run_id,
                "method": "pbm",
                "artifact_key": pick_date,
                "factors_source": factors_source,
                "environment": {"state": "weak"},
            }
            display_payload = {
                "schema_version": 2,
                "run_id": run_id,
                "method": "pbm",
                "artifact_key": pick_date,
                "rows": [
                    {
                        "code": code,
                        "name": None,
                        "industry": None,
                        "model_rank": 1,
                        "model_score": 1.0,
                        "today_bar": {
                            "trade_date": pick_date,
                            "quote_time": f"{pick_date}T14:25:00+08:00",
                            "price_basis": "raw_live_asof_pick_date",
                            "open": 10.0,
                            "high": 10.5,
                            "low": 9.9,
                            "close": 10.4,
                            "vol": 1000.0,
                            "amount": 1040.0,
                        },
                    }
                ],
            }
            (select_dir / "run.json").write_text(json.dumps(run_payload), encoding="utf-8")
            (select_dir / "display.json").write_text(json.dumps(display_payload), encoding="utf-8")

            rows, warnings = loader.load_selection_rows(
                runtime_root, method="pbm", start_date=pick_date, end_date=pick_date
            )
            self.assertEqual(warnings, [])
            self.assertEqual(len(rows), 1)
            self.assertEqual(rows[0]["code"], code)
            self.assertEqual(rows[0]["close_to_ma25_pct"], 1.75)
            self.assertEqual(rows[0]["llm_action"], "")
            self.assertEqual(rows[0]["risk_flags"], "")

            # Cross-batch run_id mismatch between run.json and display.json must be rejected.
            mismatched_display = {**display_payload, "run_id": "20261204T100000000Z-ffffffff"}
            (select_dir / "display.json").write_text(json.dumps(mismatched_display), encoding="utf-8")
            rows, warnings = loader.load_selection_rows(
                runtime_root, method="pbm", start_date=pick_date, end_date=pick_date
            )
            self.assertEqual(rows, [])
            self.assertTrue(
                any(w.startswith("cross_batch_run_id_mismatch:") for w in warnings),
                f"expected mismatch warning, got {warnings}",
            )

    def test_dataset_summary_records_label_scheme(self):
        from ml.dataset.builder import RankDatasetBuilder
        from ml.dataset.labels import LABEL_SCHEME_EQUAL_QUARTILE, LABEL_SCHEME_LEGACY

        builder = RankDatasetBuilder()
        with tempfile.TemporaryDirectory() as temp_dir:
            runtime_root = Path(temp_dir)
            output_dir = runtime_root / "dataset"
            metadata = {
                "runtime_root": runtime_root,
                "method": "b2",
                "start_date": "2026-01-05",
                "end_date": "2026-01-05",
                "warnings": [],
                "source": "candidates",
            }
            self.assertEqual(builder.dataset_summary([], **metadata)["label_scheme"], LABEL_SCHEME_LEGACY)

            builder.write_dataset([], output_dir, label_scheme=LABEL_SCHEME_EQUAL_QUARTILE, **metadata)

            summary = json.loads((output_dir / "rank_dataset_summary.json").read_text(encoding="utf-8"))
            self.assertEqual(summary["label_scheme"], LABEL_SCHEME_EQUAL_QUARTILE)

    def test_cli_applies_label_scheme_to_rows_and_summary(self):
        from ml.dataset import rank_dataset

        pick_date = "2026-01-05"
        selection = [{"date": pick_date, "code": f"{number:06d}.SZ"} for number in range(20)]
        prices = {
            row["code"]: [
                {"trade_date": f"2026-01-{day:02d}", "price_basis": "qfq", "open": price}
                for day, price in zip(range(5, 10), (10.0, 10.0, 10.0, 10.0, 10.0 + index))
            ]
            for index, row in enumerate(selection)
        }
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            output = root / "dataset"
            args = rank_dataset.parse_args([
                "--runtime-root", str(root), "--output-dir", str(output), "--duckdb-path", "unused",
                "--start-date", pick_date, "--end-date", pick_date, "--label-scheme", "equal_quartile_v1",
            ])
            with (
                patch.object(rank_dataset, "load_candidate_rows", return_value=(selection, [])),
                patch.object(rank_dataset, "fetch_price_rows", return_value=prices),
                patch.object(rank_dataset, "fetch_benchmark_price_rows", return_value=[]),
            ):
                self.assertEqual(rank_dataset.main_from_args(args), 0)

            with (output / "rank_dataset.csv").open(encoding="utf-8", newline="") as csv_file:
                labels = Counter(row["rank_label_3d"] for row in csv.DictReader(csv_file))
            self.assertEqual(labels, {"0": 5, "1": 5, "2": 5, "3": 5})
            summary = json.loads((output / "rank_dataset_summary.json").read_text(encoding="utf-8"))
            self.assertEqual(summary["label_scheme"], "equal_quartile_v1")

    def test_schema_overrides_reach_loader_and_builder(self):
        from ml.dataset import rank_dataset, schema
        from ml.dataset.builder import build_dataset_rows
        from ml.dataset.loader import external_feature_columns_for_method

        self.assertIs(rank_dataset.METHOD_RAW_FACTOR_COLUMNS, schema.METHOD_RAW_FACTOR_COLUMNS)
        custom_column = "custom_scm_factor"
        selection = [{"date": "2026-01-05", "code": "600000.SH", custom_column: 7}]
        columns = [*schema.METHOD_RAW_FACTOR_COLUMNS["scm"], custom_column]
        with patch.dict(schema.METHOD_RAW_FACTOR_COLUMNS, {"scm": columns}):
            self.assertIn(custom_column, external_feature_columns_for_method("scm"))
            row, = build_dataset_rows(selection, {}, method="scm")
            self.assertEqual(row[custom_column], 7)
