"""Enforce ml/ package layering invariants and backward-compatible module aliases."""
from __future__ import annotations

import ast
import importlib
import unittest
from pathlib import Path

from ml.cli import build_parser

ML_ROOT = Path(__file__).resolve().parents[1] / "ml"


def _imported_ml_packages(package_dir: Path) -> set[str]:
    imported: set[str] = set()
    for path in sorted(package_dir.rglob("*.py")):
        tree = ast.parse(path.read_text(encoding="utf-8"))
        for node in ast.walk(tree):
            if isinstance(node, ast.ImportFrom) and node.module and node.module.startswith("ml."):
                parts = node.module.split(".")
                if len(parts) >= 2:
                    imported.add(parts[1])
            elif isinstance(node, ast.Import):
                for alias in node.names:
                    if alias.name.startswith("ml."):
                        parts = alias.name.split(".")
                        if len(parts) >= 2:
                            imported.add(parts[1])
    return imported


class MlArchitectureLayeringTest(unittest.TestCase):
    def test_core_has_no_upper_layer_dependencies(self) -> None:
        deps = _imported_ml_packages(ML_ROOT / "core")
        forbidden = {
            "backfill",
            "backtest",
            "contracts",
            "dataset",
            "diagnostics",
            "model_ops",
            "policy",
            "review",
            "scoring",
            "training",
            "tuning",
        }
        self.assertEqual(deps & forbidden, set())

    def test_policy_does_not_depend_on_backtest_training_or_model_ops(self) -> None:
        deps = _imported_ml_packages(ML_ROOT / "policy")
        forbidden = {"backtest", "training", "model_ops", "tuning", "scoring", "diagnostics"}
        self.assertEqual(deps & forbidden, set())

    def test_training_and_model_ops_do_not_depend_on_backtest(self) -> None:
        self.assertNotIn("backtest", _imported_ml_packages(ML_ROOT / "training"))
        self.assertNotIn("backtest", _imported_ml_packages(ML_ROOT / "model_ops"))

    def test_compatibility_module_aliases_preserve_identity(self) -> None:
        alias_pairs = [
            ("ml.db", "ml.core.db"),
            ("ml.env", "ml.core.env"),
            ("ml.paths", "ml.core.paths"),
            ("ml.dates", "ml.core.dates"),
            ("ml.methods", "ml.core.methods"),
            ("ml.parallelism", "ml.core.parallelism"),
            ("ml.subprocesses", "ml.core.subprocesses"),
            ("ml.security_identity", "ml.core.security_identity"),
            ("ml.backtest.rule_exit", "ml.policy.rule_exit"),
            ("ml.backtest.score_gate", "ml.policy.score_gate"),
            ("ml.backtest.signal_bundle", "ml.policy.signal_bundle"),
            ("ml.backtest.exit_indicators", "ml.policy.exit_indicators"),
            ("ml.training.labels", "ml.training.target_utils"),
            ("ml.training.lgbm_ranker", "ml.training.legacy.lgbm_ranker"),
            ("ml.training.train_lgbm_rank", "ml.training.legacy.train_lgbm_rank"),
            ("ml.training.trial_params", "ml.training.legacy.trial_params"),
            ("ml.model_ops.native_parity", "ml.model_ops.parity"),
        ]
        for old_name, new_name in alias_pairs:
            with self.subTest(old=old_name, new=new_name):
                self.assertIs(importlib.import_module(old_name), importlib.import_module(new_name))

    def test_model_parity_cli_alias_matches_native_parity(self) -> None:
        parser = build_parser()
        a = parser.parse_args(["model", "parity", "--dataset", "d.csv", "cand_dir"])
        b = parser.parse_args(["model", "native-parity", "--dataset", "d.csv", "cand_dir"])
        self.assertEqual(str(a.dataset), str(b.dataset))
        self.assertEqual(str(a.candidate_dir), str(b.candidate_dir))
        self.assertIs(a.handler, b.handler)


if __name__ == "__main__":
    unittest.main()
