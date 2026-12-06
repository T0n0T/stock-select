from __future__ import annotations

import contextlib
import io
import json
import tempfile
import unittest
from pathlib import Path

from ml.model_ops.status import print_status


class ModelStatusTest(unittest.TestCase):
    def test_linear_rolling_report_and_bound_policy_are_displayed(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            model_dir = root / "models" / "b2"
            model_dir.mkdir(parents=True)
            (model_dir / "model_metadata.json").write_text(
                json.dumps(
                    {
                        "model_format": "linear_json",
                        "score_entry_policy": {
                            "status": "validated",
                            "calibration_end_date": "2026-11-30",
                            "gate": {
                                "top_n": 3,
                                "min_market_score": 65,
                                "blocked_sentiment_phases": ["diffuse", "ebb"],
                            },
                        },
                    }
                ),
                encoding="utf-8",
            )
            (model_dir / "rolling_report.json").write_text(
                json.dumps(
                    {
                        "oof_row_count": 120,
                        "overall_mean_rank_ic": 0.1234,
                        "oof_stats": {"top3_mean": 1.25, "top3_win_pct": 60.0},
                    }
                ),
                encoding="utf-8",
            )
            (model_dir / "model_card.json").write_text(
                json.dumps({"rolling_summary": {"top3_ret3_positive_rate": 50.0}}),
                encoding="utf-8",
            )
            output = io.StringIO()
            with contextlib.redirect_stdout(output):
                print_status(method="b2", runtime_root=root, target_dir=model_dir)

        rendered = output.getvalue()
        self.assertIn("oof_row_count=120", rendered)
        self.assertIn("overall_mean_rank_ic=0.1234", rendered)
        self.assertIn("top3_mean=1.25", rendered)
        self.assertIn("top3_win_pct=60.0", rendered)
        self.assertIn("status=validated", rendered)
        self.assertIn("calibration_end_date=2026-11-30", rendered)
        self.assertIn("top_n=3", rendered)
        self.assertIn("min_market_score=65", rendered)
        self.assertIn("blocked_sentiment_phases=diffuse,ebb", rendered)
        self.assertNotIn("Top3 3日表现", rendered)
        self.assertNotIn("Top3 5日表现", rendered)


if __name__ == "__main__":
    unittest.main()
