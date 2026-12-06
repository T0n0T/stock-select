from __future__ import annotations

import contextlib
import io
import json
import tempfile
import unittest
from pathlib import Path

from ml.cli import main
from ml.model_ops.validate import validate_model_artifacts


def write_linear_candidate(path: Path) -> None:
    path.mkdir(parents=True, exist_ok=True)
    (path / "weights.json").write_text('{"weights": [0.5]}\n', encoding="utf-8")
    metadata = {
        "model_format": "linear_json",
        "model_file": "weights.json",
        "preprocess": "day_zscore",
        "feature_names": ["close_to_zxdkx_pct"],
        "numeric_columns": ["close_to_zxdkx_pct"],
        "categorical_columns": [],
        "categorical_levels": {},
        "categorical_encoding": "one_hot",
        "label_column": "exit_net_return",
        "train_start": "2026-01-01",
        "train_end": "2026-03-31",
        "score_start": "2026-04-01",
        "score_end": "2026-04-30",
        "model_params": {"alpha": 10.0},
    }
    (path / "model_metadata.json").write_text(
        json.dumps(metadata, ensure_ascii=False, indent=2), encoding="utf-8"
    )


class BindPolicyTest(unittest.TestCase):
    def invoke(self, args: list[str]) -> tuple[int, str]:
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            result = main(["model", "bind-policy", *args])
        return result, output.getvalue()

    def test_binds_linear_json_policy_and_candidate_validates(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            candidate = Path(temporary) / "candidate"
            write_linear_candidate(candidate)

            result, output = self.invoke([
                str(candidate), "--method", "pbm", "--calibration-end-date", "2026-11-30"
            ])

            self.assertEqual(result, 0)
            summary = json.loads(output)
            metadata = json.loads((candidate / "model_metadata.json").read_text(encoding="utf-8"))
            policy = metadata["score_entry_policy"]
            self.assertEqual(summary["model_file"], "weights.json")
            self.assertEqual(policy["method"], "pbm")
            self.assertEqual(policy["model_sha256"], summary["model_sha256"])
            self.assertEqual(policy["gate"]["top_n"], 3)
            self.assertEqual(policy["gate"]["score_threshold_enabled"], False)
            self.assertEqual(validate_model_artifacts(candidate, expected_method="pbm")["decision"], "allow")

    def test_supports_g7_and_g3b_gate_recipes(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            g7 = Path(temporary) / "g7"
            write_linear_candidate(g7)
            self.invoke([
                str(g7), "--method", "pbm", "--calibration-end-date", "2026-11-30",
                "--blocked-sentiment-phases", "diffuse,ebb",
            ])
            g7_policy = json.loads((g7 / "model_metadata.json").read_text(encoding="utf-8"))["score_entry_policy"]
            self.assertEqual(g7_policy["gate"]["blocked_sentiment_phases"], ["diffuse", "ebb"])

            g3b = Path(temporary) / "g3b"
            write_linear_candidate(g3b)
            self.invoke([
                str(g3b), "--method", "scm", "--calibration-end-date", "2026-11-30",
                "--min-market-score", "65",
            ])
            g3b_policy = json.loads((g3b / "model_metadata.json").read_text(encoding="utf-8"))["score_entry_policy"]
            self.assertEqual(g3b_policy["gate"]["min_market_score"], 65.0)

    def test_score_threshold_mode_auto_enables_when_threshold_given(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            candidate = Path(temporary) / "candidate"
            write_linear_candidate(candidate)
            self.invoke([
                str(candidate), "--method", "b2", "--calibration-end-date", "2026-11-30",
                "--open-min-score", "0.2", "--discard-below-score", "-0.1",
            ])
            gate = json.loads((candidate / "model_metadata.json").read_text(encoding="utf-8"))["score_entry_policy"]["gate"]
            self.assertTrue(gate.get("score_threshold_enabled", True))
            self.assertEqual(gate["open_min_score"], 0.2)
            self.assertEqual(gate["discard_below_score"], -0.1)

    def test_explicitly_disables_score_thresholds(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            candidate = Path(temporary) / "candidate"
            write_linear_candidate(candidate)
            self.invoke([
                str(candidate), "--method", "b2", "--calibration-end-date", "2026-11-30",
                "--no-score-threshold-enabled",
            ])
            gate = json.loads((candidate / "model_metadata.json").read_text(encoding="utf-8"))["score_entry_policy"]["gate"]
            self.assertFalse(gate["score_threshold_enabled"])
            self.assertEqual(gate["open_min_score"], -999.0)
            self.assertEqual(gate["discard_below_score"], -999.0)

    def test_dry_run_prints_policy_without_writing_metadata(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            candidate = Path(temporary) / "candidate"
            write_linear_candidate(candidate)
            metadata_path = candidate / "model_metadata.json"
            before = metadata_path.read_bytes()

            result, output = self.invoke([
                str(candidate), "--method", "pbm", "--calibration-end-date", "2026-11-30", "--dry-run"
            ])

            self.assertEqual(result, 0)
            self.assertEqual(metadata_path.read_bytes(), before)
            self.assertIn('"score_entry_policy"', output)

    def test_rejects_invalid_phase_and_noncanonical_date(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            candidate = Path(temporary) / "candidate"
            write_linear_candidate(candidate)
            with self.assertRaisesRegex(ValueError, "unknown blocked sentiment phase"):
                self.invoke([
                    str(candidate), "--method", "pbm", "--calibration-end-date", "2026-11-30",
                    "--blocked-sentiment-phases", "unknown",
                ])
            with self.assertRaisesRegex(ValueError, "校准日期无效"):
                self.invoke([str(candidate), "--method", "pbm", "--calibration-end-date", "2026-2-3"])

    def test_rejects_missing_model_file(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            candidate = Path(temporary) / "candidate"
            write_linear_candidate(candidate)
            (candidate / "weights.json").unlink()
            with self.assertRaisesRegex(ValueError, "候选模型缺少 weights.json"):
                self.invoke([str(candidate), "--method", "pbm", "--calibration-end-date", "2026-11-30"])


if __name__ == "__main__":
    unittest.main()
