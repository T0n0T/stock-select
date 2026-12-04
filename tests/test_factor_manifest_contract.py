from __future__ import annotations

import json
import math
import subprocess
import tempfile
import unittest
from pathlib import Path

from ml.contracts.factor_manifest import DEFAULT_MANIFEST_PATH, load_factor_manifest
from ml.dataset import rank_dataset
from ml.training.features import load_feature_manifest


PROJECT_ROOT = Path(__file__).resolve().parents[1]


class FactorManifestContractTest(unittest.TestCase):
    def test_committed_manifest_matches_rust_cli_output(self):
        binary = PROJECT_ROOT / "target" / "debug" / "stock-select-rs"
        cmd = [str(binary), "factor-manifest"] if binary.exists() else [
            "cargo", "run", "--quiet", "--", "factor-manifest",
        ]
        proc = subprocess.run(
            cmd,
            cwd=PROJECT_ROOT,
            check=True,
            capture_output=True,
            text=True,
        )
        rust_payload = json.loads(proc.stdout)
        committed_payload = json.loads(DEFAULT_MANIFEST_PATH.read_text(encoding="utf-8"))
        self.assertEqual(committed_payload, rust_payload)

    def test_manifest_is_single_source_of_truth_for_python_schema(self):
        manifest = load_factor_manifest()
        self.assertEqual(manifest.artifact_version, rank_dataset.EXPECTED_FACTOR_ARTIFACT_VERSION)
        self.assertEqual(manifest.factor_library_version, rank_dataset.EXPECTED_FACTOR_LIBRARY_VERSION)
        self.assertEqual(manifest.index_context_factor_prefixes, rank_dataset.INDEX_CONTEXT_FACTOR_PREFIXES)
        self.assertEqual(manifest.index_benchmark_aliases, rank_dataset.INDEX_BENCHMARK_ALIASES)
        self.assertEqual(
            list(manifest.czsc_categorical_columns),
            rank_dataset.CZSC_TRAINING_CATEGORICAL_COLUMNS,
        )
        self.assertEqual(
            list(manifest.stk_factor_pro_columns),
            rank_dataset.STK_FACTOR_PRO_RAW_FACTOR_COLUMNS,
        )

        for method in ("b2", "scm", "pbm"):
            with self.subTest(method=method):
                spec = manifest.method_spec(method)
                self.assertEqual(list(spec.raw_factor_columns), rank_dataset.raw_factor_columns_for_method(method))
                self.assertEqual(
                    list(spec.training_categorical_columns),
                    rank_dataset.training_categorical_columns_for_method(method),
                )
                self.assertTrue(manifest.is_allowed_numeric(method, "close_to_ma25_pct"))
                self.assertTrue(
                    manifest.is_allowed_numeric(
                        method,
                        "sw_l2_main_index_weighted_calc_daily_indicators_daily_macd_hist_asof_to_close_pct",
                    )
                )
                self.assertTrue(
                    manifest.is_allowed_numeric(
                        method,
                        "market_index_csi300_weighted_idx_macd_bfq_to_close_pct",
                    )
                )
                self.assertFalse(
                    manifest.is_allowed_numeric(
                        method,
                        "market_index_ths_legacy_weighted_idx_macd_bfq",
                    )
                )
                self.assertFalse(manifest.is_allowed_numeric(method, "signal"))

    def test_fixed_date_rust_factors_json_to_python_dataset_numeric_golden_parity(self):
        """Golden test: fixed-date Rust factors.json artifact -> Python dataset row preserves every numeric field."""
        manifest = load_factor_manifest()
        pick_date = "2026-11-20"
        code = "000001.SZ"

        rust_factors = {
            "listing_board": "main",
            "signal": "PBM",
            "close": 11.25,
            "turnover_n": 185000000.0,
            "close_to_ma25_pct": 2.4315,
            "prev_close_to_ma25_pct": -1.1204,
            "prev_close_above_ma25": False,
            "close_to_weekly_ma25_pct": 3.0512,
            "prev_close_to_weekly_ma25_pct": -0.875,
            "prev_close_above_weekly_ma25": False,
            "close_to_zxdkx_pct": 1.882,
            "ma25_slope_5d_pct": 0.6425,
            "volume_to_ma5_ratio": 1.4821,
            "volume_ma60_to_ma1y_ratio": 1.1234,
            "bullish_reclaim_bearish_count_20d": 4.0,
            "bullish_reclaim_bearish_count_10w": 2.0,
            "macd_dif_to_close_pct": 0.3412,
            "czsc_snapshot_available": 1.0,
            "czsc_period_complete": False,
            "czsc_status": "ok",
            "czsc_weekly_status": "ok",
            "czsc_weekly_close_to_last_bi_mid_pct": 10.0,
            "czsc_monthly_last_bi_direction": "down",
            "czsc_monthly_period_complete": False,
            "kdj_weekly_k": 55.25,
            "kdj_monthly_j": 30.75,
            "close_to_rolling_ma144_pct": 10.0,
            "close_to_rolling_ma220_pct": 37.5,
            "sw_l2_membership_current_flag": 1.0,
            "sw_l2_main_pct_change": 1.35,
            "sw_l2_main_index_weighted_calc_daily_indicators_daily_macd_hist_asof_to_close_pct": 0.4215,
            "market_index_csi300_weighted_idx_macd_bfq_to_close_pct": 0.1842,
            "sw_l2_main_moneyflow_net_mf_amount_per_stock": 25.5,
        }

        with tempfile.TemporaryDirectory() as temp_dir:
            runtime_root = Path(temp_dir)
            for method in ("b2", "scm", "pbm"):
                with self.subTest(method=method):
                    factor_dir = runtime_root / "factors" / f"{pick_date}.{method}"
                    factor_dir.mkdir(parents=True, exist_ok=True)
                    artifact = {
                        "artifact_version": manifest.artifact_version,
                        "factor_library_version": manifest.factor_library_version,
                        "pick_date": pick_date,
                        "method": method,
                        "rows": [
                            {
                                "code": code,
                                "method": method,
                                "factors": rust_factors,
                                "diagnostics": {"factor_source": "rust_factor_library"},
                            }
                        ],
                    }
                    (factor_dir / "factors.json").write_text(json.dumps(artifact), encoding="utf-8")

                    loaded, warnings = rank_dataset.load_factor_artifact_rows(
                        runtime_root,
                        method=method,
                        artifact_key=pick_date,
                    )
                    self.assertEqual(warnings, [])
                    self.assertIn(code, loaded)
                    row = {"date": pick_date, "code": code, "name": "平安银行", "env": "neutral", "method": method}
                    rank_dataset.merge_factor_artifact_values(row, loaded[code], method=method)
                    dataset_rows = rank_dataset.build_dataset_rows([row], {}, method=method)
                    self.assertEqual(len(dataset_rows), 1)
                    out = dataset_rows[0]

                    for key, expected in rust_factors.items():
                        if not rank_dataset.supports_dataset_column(method, key):
                            continue
                        self.assertIn(key, out, f"missing factor {key} for method={method}")
                        actual = out[key]
                        if isinstance(expected, bool):
                            expected_num = 1.0 if expected else 0.0
                            self.assertAlmostEqual(float(actual), expected_num, places=6, msg=f"{method}:{key}")
                        elif isinstance(expected, (int, float)):
                            self.assertTrue(math.isfinite(float(actual)), f"non-finite {method}:{key}")
                            self.assertAlmostEqual(float(actual), float(expected), places=6, msg=f"{method}:{key}")
                        else:
                            self.assertEqual(str(actual), expected, f"{method}:{key}")

                    # Verify manifest-based feature loader preserves both static and dynamic context numeric keys.
                    manifest_path = runtime_root / f"feature_manifest_{method}.json"
                    manifest_path.write_text(
                        json.dumps(
                            {
                                "numeric_features": [
                                    "close_to_ma25_pct",
                                    "prev_close_to_ma25_pct",
                                    "sw_l2_main_index_weighted_calc_daily_indicators_daily_macd_hist_asof_to_close_pct",
                                    "market_index_csi300_weighted_idx_macd_bfq_to_close_pct",
                                    "sw_l2_main_moneyflow_net_mf_amount_per_stock",
                                ],
                                "categorical_features": ["signal", "czsc_status"],
                            }
                        ),
                        encoding="utf-8",
                    )
                    numeric, categorical = load_feature_manifest(
                        manifest_path,
                        available_columns=set(out.keys()),
                        method=method,
                    )
                    self.assertEqual(
                        numeric,
                        [
                            "close_to_ma25_pct",
                            "prev_close_to_ma25_pct",
                            "sw_l2_main_index_weighted_calc_daily_indicators_daily_macd_hist_asof_to_close_pct",
                            "market_index_csi300_weighted_idx_macd_bfq_to_close_pct",
                            "sw_l2_main_moneyflow_net_mf_amount_per_stock",
                        ],
                    )
                    self.assertEqual(categorical, ["signal", "czsc_status"])


if __name__ == "__main__":
    unittest.main()
