from __future__ import annotations

import csv
import json
import math
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

from ml.contracts.factor_manifest import DEFAULT_MANIFEST_PATH, load_factor_manifest
from ml.dataset import rank_dataset
from ml.dataset.builder import RankDatasetBuilder
from ml.dataset.loader import CandidateFactorLoader
from ml.training.features import load_feature_manifest, select_feature_columns


PROJECT_ROOT = Path(__file__).resolve().parents[1]


class FactorManifestContractTest(unittest.TestCase):
    def test_committed_manifest_matches_rust_cli_output(self):
        proc = subprocess.run(
            ["cargo", "run", "--quiet", "--bin", "stock-select-rs", "--", "factor-manifest"],
            cwd=PROJECT_ROOT,
            check=True,
            capture_output=True,
        )
        self.assertEqual(DEFAULT_MANIFEST_PATH.read_bytes(), proc.stdout)

    def test_manifest_is_single_source_of_truth_for_python_schema(self):
        manifest = load_factor_manifest()
        self.assertEqual(manifest.schema_version, 1)
        self.assertEqual(manifest.artifact_version, 2)
        self.assertEqual(manifest.factor_library_version, "rust-factor-library-v13")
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

        committed_methods = json.loads(DEFAULT_MANIFEST_PATH.read_bytes())["methods"]
        self.assertEqual(tuple(manifest.methods), tuple(committed_methods))
        for method in ("b2", "scm", "pbm"):
            with self.subTest(method=method):
                spec = manifest.method_spec(method)
                committed_spec = committed_methods[method]
                for field in (
                    "raw_factor_columns",
                    "training_categorical_columns",
                    "training_macd_numeric_columns",
                    "context_numeric_columns",
                ):
                    with self.subTest(field=field):
                        self.assertEqual(getattr(spec, field), tuple(committed_spec[field]))
                self.assertEqual(
                    list(spec.raw_factor_columns), rank_dataset.raw_factor_columns_for_method(method)
                )
                self.assertEqual(
                    list(spec.training_categorical_columns),
                    rank_dataset.training_categorical_columns_for_method(method),
                )

    def test_each_method_enforces_static_categorical_dynamic_and_explicit_rules(self):
        manifest = load_factor_manifest()
        dynamic_columns = (
            "market_index_csi300_weighted_idx_macd_bfq_to_close_pct",
            "sw_l2_main_index_weighted_calc_daily_indicators_daily_macd_hist_asof_to_close_pct",
            "sw_l2_main_moneyflow_net_mf_amount_per_stock",
        )
        excluded_columns = (
            "close",
            "signal_type",
            "trend_structure",
            "market_index_THS_legacy_weighted_idx_macd_bfq",
            "sw_l2_main_index_ths_legacy_macd_bfq",
            "sw_l2_main_moneyflow_ths_legacy_net_amount",
        )
        self.assertEqual(
            tuple(pattern.prefix for pattern in manifest.dynamic_prefix_patterns),
            manifest.index_context_factor_prefixes,
        )
        for pattern in manifest.dynamic_prefix_patterns:
            self.assertEqual(pattern.kind, "numeric")
            self.assertEqual(pattern.excluded_substrings, ("ths",))

        for method in ("b2", "scm", "pbm"):
            with self.subTest(method=method):
                spec = manifest.method_spec(method)
                self.assertIn("close_to_ma25_pct", spec.raw_factor_columns)
                self.assertTrue(manifest.is_allowed_numeric(method, "close_to_ma25_pct"))

                self.assertIn("signal", spec.training_categorical_columns)
                self.assertIn("czsc_status", spec.training_categorical_columns)
                self.assertFalse(manifest.is_allowed_numeric(method, "signal"))
                self.assertFalse(manifest.is_allowed_numeric(method, "czsc_status"))

                for column in dynamic_columns:
                    with self.subTest(column=column):
                        self.assertNotIn(column, spec.raw_factor_columns)
                        self.assertTrue(manifest.is_allowed_numeric(method, column))

                for column in excluded_columns:
                    with self.subTest(column=column):
                        self.assertFalse(rank_dataset.supports_dataset_column(method, column))
                        self.assertFalse(manifest.is_allowed_numeric(method, column))

    def test_macd_categorical_aliases_keep_their_raw_columns_and_method_training_names(self):
        manifest = load_factor_manifest()
        aliases = (
            ("macd_state_daily_phase_type", "daily_macd_phase_type"),
            ("macd_state_daily_wave_stage", "daily_macd_wave_stage"),
            ("macd_state_weekly_phase_type", "weekly_macd_phase_type"),
            ("macd_state_weekly_wave_stage", "weekly_macd_wave_stage"),
            ("macd_state_weekly_daily_combo_type", "weekly_daily_combo_type"),
        )
        raw_aliases = {raw_name for raw_name, _ in aliases}

        for method in ("b2", "scm", "pbm"):
            spec = manifest.method_spec(method)
            self.assertEqual(spec.raw_numeric_column_set() & raw_aliases, set(), method)
            for raw_name, b2_training_name in aliases:
                with self.subTest(method=method, column=raw_name):
                    self.assertIn(raw_name, spec.raw_factor_columns)
                    self.assertTrue(rank_dataset.supports_dataset_column(method, raw_name))
                    if method == "b2":
                        self.assertIn(b2_training_name, spec.training_categorical_columns)
                        self.assertNotIn(raw_name, spec.training_categorical_columns)
                        self.assertFalse(manifest.is_allowed_numeric(method, b2_training_name))
                    else:
                        self.assertIn(raw_name, spec.training_categorical_columns)
                        self.assertNotIn(b2_training_name, spec.training_categorical_columns)
                    self.assertFalse(manifest.is_allowed_numeric(method, raw_name))
            self.assertTrue(manifest.is_allowed_numeric(method, "macd_state_daily_wave_index"))

    def test_method_factor_manifest_caches_numeric_and_categorical_sets(self):
        manifest = load_factor_manifest()
        spec = manifest.method_spec("pbm")
        first_numeric = spec.raw_numeric_column_set()
        second_numeric = spec.raw_numeric_column_set()
        self.assertIs(first_numeric, second_numeric)
        first_cat = spec.categorical_column_set()
        second_cat = spec.categorical_column_set()
        self.assertIs(first_cat, second_cat)
        self.assertEqual(first_numeric & first_cat, frozenset())

        updated = manifest.with_method_raw_factor_columns("pbm", (*spec.raw_factor_columns, "extra_custom_col"))
        self.assertIn("extra_custom_col", updated.method_spec("pbm").raw_numeric_column_set())
        self.assertNotIn("extra_custom_col", first_numeric)

        predicate = manifest.numeric_column_predicate("pbm")
        for col in (
            "close_to_ma25_pct",
            "signal",
            "czsc_status",
            "market_index_csi300_weighted_idx_macd_bfq_to_close_pct",
            "market_index_ths_future",
            "unknown_col",
        ):
            self.assertEqual(predicate(col), manifest.is_allowed_numeric("pbm", col), col)

    def test_pyproject_packages_factor_manifest_json(self):
        import tomllib

        config = tomllib.loads((PROJECT_ROOT / "pyproject.toml").read_text(encoding="utf-8"))
        package_data = config.get("tool", {}).get("setuptools", {}).get("package-data", {})
        contracts_data = package_data.get("ml.contracts", [])
        self.assertIn("factor_manifest.json", contracts_data)

    def test_synthetic_factors_json_loader_and_dataset_row_preservation(self):
        """Unit test: hand-constructed factors.json payload -> Python loader, dataset builder, and feature manifest."""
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
            "macd_state_daily_phase_type": "rising",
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


PARITY_PICK_DATE = "2026-11-20"
PARITY_CODE = "000001.SZ"
PARITY_ENV = "neutral"
PARITY_METHODS = ("b2", "scm", "pbm")
PARITY_SIGNAL_BY_METHOD = {"b2": "B2", "scm": "SCM", "pbm": "PBM"}
PARITY_ARTIFACT_VERSION = 2
PARITY_FACTOR_LIBRARY_VERSION = "rust-factor-library-v13"
# Rust factor outputs round numeric values to 4 decimal places via round4().
PARITY_NUMERIC_ABS_TOL = 1e-4
PARITY_EXACT_ABS_TOL = 1e-12

# Independent expectations derived from the fixed 262-weekday (2025-11-20..2026-11-20)
# market history and cross-section fixture in tests/factor_parity_golden.rs.
EXPECTED_SHARED_NUMERIC_FACTORS: dict[str, tuple[float, float]] = {
    "turnover_n": (11483700.0, PARITY_EXACT_ABS_TOL),
    "close_to_ma25_pct": (2.9045, PARITY_NUMERIC_ABS_TOL),
    "prev_close_to_ma25_pct": (2.2504, PARITY_NUMERIC_ABS_TOL),
    "ma25_slope_5d_pct": (1.1171, PARITY_NUMERIC_ABS_TOL),
    "low_to_ma25_pct": (1.7908, PARITY_NUMERIC_ABS_TOL),
    "close_to_weekly_ma25_pct": (15.2005, PARITY_NUMERIC_ABS_TOL),
    "prev_close_to_weekly_ma25_pct": (15.1515, PARITY_NUMERIC_ABS_TOL),
    "close_to_zxdkx_pct": (6.2456, PARITY_NUMERIC_ABS_TOL),
    "close_to_close_ma5_pct": (0.6975, PARITY_NUMERIC_ABS_TOL),
    "pct_chg_1d": (0.8734, PARITY_NUMERIC_ABS_TOL),
    "latest_bar_position_pct": (83.3333, PARITY_NUMERIC_ABS_TOL),
    "box_position_120d_pct": (99.1817, PARITY_NUMERIC_ABS_TOL),
    "close_to_120d_max_pct": (-0.216, PARITY_NUMERIC_ABS_TOL),
    "close_to_120d_min_pct": (35.5634, PARITY_NUMERIC_ABS_TOL),
    "range_width_120d_pct": (26.4502, PARITY_NUMERIC_ABS_TOL),
    "volume_to_ma5_ratio": (1.3636, PARITY_NUMERIC_ABS_TOL),
    "volume_to_ma20_ratio": (1.4634, PARITY_NUMERIC_ABS_TOL),
    "volume_ma5_to_ma20_ratio": (1.0732, PARITY_NUMERIC_ABS_TOL),
    "volume_ma60_to_ma1y_ratio": (1.1545, PARITY_NUMERIC_ABS_TOL),
    "bullish_reclaim_bearish_count_20d": (1.0, PARITY_EXACT_ABS_TOL),
    "bullish_reclaim_bearish_count_10w": (0.0, PARITY_EXACT_ABS_TOL),
    "macd_dif_to_close_pct": (1.5058, PARITY_NUMERIC_ABS_TOL),
    "macd_dea_to_close_pct": (1.5077, PARITY_NUMERIC_ABS_TOL),
    "macd_hist_to_close_pct": (-0.002, PARITY_NUMERIC_ABS_TOL),
    "close_to_rolling_ma144_pct": (10.0, PARITY_EXACT_ABS_TOL),
    "close_to_rolling_ma220_pct": (37.5, PARITY_EXACT_ABS_TOL),
    "czsc_close_to_last_bi_mid_pct": (10.0, PARITY_EXACT_ABS_TOL),
    "czsc_close_to_zs_zz_pct": (10.0, PARITY_EXACT_ABS_TOL),
    "czsc_close_to_recent_peak_pct": (5.0, PARITY_EXACT_ABS_TOL),
    "czsc_weekly_close_to_last_bi_mid_pct": (10.0, PARITY_EXACT_ABS_TOL),
    "czsc_monthly_close_to_last_bi_mid_pct": (10.0, PARITY_EXACT_ABS_TOL),
    "kdj_weekly_k": (55.25, PARITY_EXACT_ABS_TOL),
    "kdj_monthly_j": (30.75, PARITY_EXACT_ABS_TOL),
    "macd_daily_dea_pctile": (0.72, PARITY_EXACT_ABS_TOL),
    "macd_daily_period_count": (262.0, PARITY_EXACT_ABS_TOL),
    "market_up_ratio": (0.6667, PARITY_NUMERIC_ABS_TOL),
    "market_ge5_ratio": (0.3333, PARITY_NUMERIC_ABS_TOL),
    "market_le_minus5_ratio": (0.3333, PARITY_NUMERIC_ABS_TOL),
    "market_median_pct_chg": (0.8734, PARITY_NUMERIC_ABS_TOL),
    "market_net_mf_to_amount_pct": (2.0, PARITY_EXACT_ABS_TOL),
    "market_approx_limit_up_count": (1.0, PARITY_EXACT_ABS_TOL),
    "market_approx_limit_down_count": (1.0, PARITY_EXACT_ABS_TOL),
    "market_amount_ma5_ratio": (1.3148, PARITY_NUMERIC_ABS_TOL),
    "cyq_winner_rate": (64.5, PARITY_EXACT_ABS_TOL),
    "cyq_cost_50_to_close_pct": (-5.0, PARITY_EXACT_ABS_TOL),
    "cyq_weight_avg_to_close_pct": (2.0, PARITY_EXACT_ABS_TOL),
    "cyq_cost_70_width_pct": (20.0, PARITY_EXACT_ABS_TOL),
    "cyq_cost_90_width_pct": (40.0, PARITY_EXACT_ABS_TOL),
    "market_index_csi300_member_flag": (1.0, PARITY_EXACT_ABS_TOL),
    "market_index_csi300_weight_pct": (1.25, PARITY_EXACT_ABS_TOL),
    "sw_l2_membership_current_flag": (1.0, PARITY_EXACT_ABS_TOL),
    "sw_l2_main_pct_change": (1.35, PARITY_EXACT_ABS_TOL),
    "sw_l2_main_net_amount_per_stock": (12.5, PARITY_EXACT_ABS_TOL),
    "stock_vs_sw_l2_main_pct_change": (-0.4766, PARITY_NUMERIC_ABS_TOL),
}

EXPECTED_DYNAMIC_NUMERIC_FACTORS: dict[str, tuple[float, float]] = {
    "market_index_csi300_weighted_idx_macd_bfq_to_close_pct": (0.1842, PARITY_NUMERIC_ABS_TOL),
    "sw_l2_main_index_weighted_calc_daily_indicators_daily_macd_hist_asof_to_close_pct": (
        0.4215,
        PARITY_NUMERIC_ABS_TOL,
    ),
    "sw_l2_main_moneyflow_net_mf_amount_per_stock": (25.5, PARITY_EXACT_ABS_TOL),
}

EXPECTED_METHOD_NUMERIC_FACTORS: dict[str, dict[str, tuple[float, float]]] = {
    "b2": {
        "cyq_cost_85_to_close_pct": (10.0, PARITY_EXACT_ABS_TOL),
        "close_to_lt_r_pct": (6.2456, PARITY_NUMERIC_ABS_TOL),
        "lt_r_to_ma60_pct": (0.7783, PARITY_NUMERIC_ABS_TOL),
        "upper_shadow_pct": (0.2165, PARITY_NUMERIC_ABS_TOL),
        "b2_bullish_engulf_volume_ratio": (1.5, PARITY_EXACT_ABS_TOL),
        "b2_yang_engulf_ma25_vol_ratio": (1.5, PARITY_EXACT_ABS_TOL),
        "macd_phase": (3.62, PARITY_NUMERIC_ABS_TOL),
        "daily_macd_wave_index": (2.0, PARITY_EXACT_ABS_TOL),
        "weekly_macd_wave_index": (1.0, PARITY_EXACT_ABS_TOL),
    },
    "scm": {
        "ma25_daily_macd_wave_index": (2.0, PARITY_EXACT_ABS_TOL),
        "ma25_weekly_macd_wave_index": (1.0, PARITY_EXACT_ABS_TOL),
        "macd_state_daily_wave_index": (2.0, PARITY_EXACT_ABS_TOL),
        "macd_state_weekly_wave_index": (1.0, PARITY_EXACT_ABS_TOL),
        "ma25_bullish_engulf_volume_ratio": (1.5, PARITY_EXACT_ABS_TOL),
        "pe": (18.5, PARITY_EXACT_ABS_TOL),
        "rsi_qfq_6": (64.25, PARITY_EXACT_ABS_TOL),
        "mfi_qfq": (62.5, PARITY_EXACT_ABS_TOL),
        "atr_qfq_to_close_pct": (5.0, PARITY_EXACT_ABS_TOL),
        "boll_position_pct": (50.0, PARITY_EXACT_ABS_TOL),
        "boll_width_to_close_pct": (20.0, PARITY_EXACT_ABS_TOL),
        "dv_ttm": (0.0, PARITY_EXACT_ABS_TOL),
    },
    "pbm": {
        "ma25_daily_macd_wave_index": (2.0, PARITY_EXACT_ABS_TOL),
        "ma25_weekly_macd_wave_index": (1.0, PARITY_EXACT_ABS_TOL),
        "macd_state_daily_wave_index": (2.0, PARITY_EXACT_ABS_TOL),
        "macd_state_weekly_wave_index": (1.0, PARITY_EXACT_ABS_TOL),
        "ma25_bullish_engulf_volume_ratio": (1.5, PARITY_EXACT_ABS_TOL),
        "pe": (18.5, PARITY_EXACT_ABS_TOL),
        "rsi_qfq_6": (64.25, PARITY_EXACT_ABS_TOL),
        "mfi_qfq": (62.5, PARITY_EXACT_ABS_TOL),
        "atr_qfq_to_close_pct": (5.0, PARITY_EXACT_ABS_TOL),
        "boll_position_pct": (50.0, PARITY_EXACT_ABS_TOL),
        "boll_width_to_close_pct": (20.0, PARITY_EXACT_ABS_TOL),
        "dv_ttm": (0.0, PARITY_EXACT_ABS_TOL),
    },
}

EXPECTED_SHARED_BOOLEAN_FACTORS: dict[str, bool] = {
    "prev_close_above_ma25": True,
    "prev_close_above_weekly_ma25": True,
    "near_ma25_support_flag": True,
    "ma_aligned_flag": True,
    "zxdkx_up_1d_flag": True,
    "price_up_1d_flag": True,
    "volume_up_1d_flag": True,
    "macd_hist_positive_flag": False,
    "daily_rising_initial_flag": False,
    "macd_top_divergence_flag": False,
    "czsc_snapshot_available": True,
    "czsc_period_complete": True,
    "czsc_bi_available": True,
    "czsc_zs_available": True,
    "czsc_pricing_line_available": False,
    "czsc_pricing_line_missing_after_peak": True,
    "czsc_weekly_period_complete": False,
    "czsc_weekly_zs_available": False,
    "czsc_monthly_period_complete": False,
}

EXPECTED_METHOD_BOOLEAN_FACTORS: dict[str, dict[str, bool]] = {
    "b2": {
        "b2_bullish_engulf_prev_bearish_flag": True,
        "b2_volume_bullish_engulf_prev_bearish_flag": True,
        "b2_yang_engulf_ma25": True,
    },
    "scm": {
        "ma25_bullish_engulf_prev_bearish_flag": True,
        "ma25_volume_bullish_engulf_prev_bearish_flag": True,
        "ma25_weekly_daily_constructive_combo_flag": True,
    },
    "pbm": {
        "ma25_bullish_engulf_prev_bearish_flag": True,
        "ma25_volume_bullish_engulf_prev_bearish_flag": True,
        "ma25_weekly_daily_constructive_combo_flag": True,
    },
}

EXPECTED_SHARED_CATEGORICAL_FACTORS: dict[str, str] = {
    "env": PARITY_ENV,
    "czsc_status": "ok",
    "czsc_last_bi_direction": "up",
    "czsc_zs_region": "above_zg",
    "czsc_weekly_status": "ok",
    "czsc_weekly_last_bi_direction": "down",
    "czsc_weekly_zs_region": "missing",
    "czsc_monthly_status": "no_valid_zs",
    "czsc_monthly_last_bi_direction": "down",
    "czsc_monthly_zs_region": "missing",
}

EXPECTED_METHOD_CATEGORICAL_FACTORS: dict[str, dict[str, str]] = {
    "b2": {
        "signal": "B2",
        "listing_board": "main",
        "daily_macd_phase_type": "falling",
        "daily_macd_wave_stage": "金叉临近",
        "weekly_macd_phase_type": "rising",
        "weekly_macd_wave_stage": "分歧",
        "weekly_daily_combo_type": "rising:1|falling:2",
    },
    "scm": {
        "signal": "SCM",
        "macd_state_daily_phase_type": "falling",
        "macd_state_daily_wave_stage": "金叉临近",
        "macd_state_weekly_phase_type": "rising",
        "macd_state_weekly_wave_stage": "分歧",
        "macd_state_weekly_daily_combo_type": "rising:1|falling:2",
    },
    "pbm": {
        "signal": "PBM",
        "macd_state_daily_phase_type": "falling",
        "macd_state_daily_wave_stage": "金叉临近",
        "macd_state_weekly_phase_type": "rising",
        "macd_state_weekly_wave_stage": "分歧",
        "macd_state_weekly_daily_combo_type": "rising:1|falling:2",
    },
}

EXPECTED_SHARED_MISSING_FACTORS: tuple[str, ...] = (
    "czsc_close_to_pricing_line_pct",
    "czsc_weekly_close_to_zs_zz_pct",
    "intraday_czsc_close_to_last_bi_high_pct",
)

EXPECTED_METHOD_MISSING_FACTORS: dict[str, tuple[str, ...]] = {
    "b2": (),
    "scm": ("psyma_qfq",),
    "pbm": ("psyma_qfq",),
}

EXPECTED_SHARED_NUMERIC_ALIASES: tuple[tuple[str, str, float], ...] = (
    ("structure_close_to_ma25_pct", "close_to_ma25_pct", PARITY_NUMERIC_ABS_TOL),
    ("structure_low_to_ma25_pct", "low_to_ma25_pct", PARITY_NUMERIC_ABS_TOL),
    ("structure_close_to_zxdkx_pct", "close_to_zxdkx_pct", PARITY_NUMERIC_ABS_TOL),
    ("bar_close_position_pct", "latest_bar_position_pct", PARITY_NUMERIC_ABS_TOL),
    ("macd_daily_dif_to_close_pct", "macd_dif_to_close_pct", PARITY_NUMERIC_ABS_TOL),
)

EXPECTED_SHARED_BOOLEAN_ALIASES: tuple[tuple[str, str], ...] = (
    ("structure_near_ma25_support_flag", "near_ma25_support_flag"),
    ("structure_ma_aligned_flag", "ma_aligned_flag"),
    ("macd_daily_hist_positive_flag", "macd_hist_positive_flag"),
    ("macd_state_top_divergence_flag", "macd_top_divergence_flag"),
)

EXPECTED_B2_MACD_CATEGORICAL_ALIASES: tuple[tuple[str, str], ...] = (
    ("macd_state_daily_phase_type", "daily_macd_phase_type"),
    ("macd_state_daily_wave_stage", "daily_macd_wave_stage"),
    ("macd_state_weekly_phase_type", "weekly_macd_phase_type"),
    ("macd_state_weekly_wave_stage", "weekly_macd_wave_stage"),
    ("macd_state_weekly_daily_combo_type", "weekly_daily_combo_type"),
)

EXPECTED_ABSENT_FROM_RUST_AND_PYTHON: tuple[str, ...] = (
    # Review-only keys stripped by Rust FactorPipeline
    "trend_structure",
    "price_position",
    "volume_behavior",
    "previous_abnormal_move",
    "weekly_daily_combo_score",
    "total_score",
    "verdict",
    # Private underscore DB inputs stripped by DbExtrasFamily / CzscFamily / StkFactorProFamily
    "_czsc_status_code",
    "_czsc_last_bi_mid",
    "_stk_close_qfq",
    "_stk_mfi_qfq",
    "_raw_market_amount",
    # v13 B2 ablation removal
    "signal_type",
)

EXPECTED_PRESENT_IN_RUST_EXCLUDED_BY_PYTHON_COMMON: tuple[str, ...] = (
    "close",
    "rolling_ma144_qfq",
    "rolling_ma220_qfq",
    "boll_upper_qfq",
    "unregistered_debug_metric",
    "market_index_THS_legacy_weighted_idx_macd_bfq",
    "sw_l2_main_index_ths_legacy_macd_bfq",
    "sw_l2_main_moneyflow_ths_legacy_net_amount",
)

EXPECTED_PRESENT_IN_RUST_EXCLUDED_BY_PYTHON_METHOD: dict[str, tuple[str, ...]] = {
    "b2": (
        "mfi_qfq",
        "atr_qfq_to_close_pct",
        "boll_position_pct",
        "pe",
        "rsi_qfq_6",
        "dv_ttm",
        "psyma_qfq",
    ),
    "scm": (
        "cyq_cost_85_to_close_pct",
        "listing_board",
    ),
    "pbm": (
        "cyq_cost_85_to_close_pct",
        "listing_board",
    ),
}


class RealRustFactorParityGoldenTest(unittest.TestCase):
    """Cross-language parity golden: real Rust factor pipeline & writer -> Python loader, builder, and Manifest."""

    _export_tempdir: tempfile.TemporaryDirectory[str]
    _exported_root: Path

    @classmethod
    def setUpClass(cls) -> None:
        super().setUpClass()
        cls._export_tempdir = tempfile.TemporaryDirectory()
        cls._exported_root = Path(cls._export_tempdir.name)
        try:
            cls._export_real_rust_factor_artifacts(cls._exported_root)
        except Exception:
            cls._export_tempdir.cleanup()
            raise

    @classmethod
    def tearDownClass(cls) -> None:
        cls._export_tempdir.cleanup()
        super().tearDownClass()

    @classmethod
    def _export_real_rust_factor_artifacts(cls, runtime_root: Path) -> None:
        env = dict(os.environ)
        env["STOCK_SELECT_PARITY_GOLDEN_OUT_DIR"] = str(runtime_root)
        env.pop("DUCKDB_PATH", None)
        env.pop("TUSHARE_TOKEN", None)
        proc = subprocess.run(
            [
                "cargo",
                "test",
                "--quiet",
                "--test",
                "factor_parity_golden",
                "--",
                "--exact",
                "export_fixed_date_parity_golden_artifacts",
            ],
            cwd=PROJECT_ROOT,
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        if proc.returncode != 0:
            raise AssertionError(
                "Rust parity golden generator failed:\n"
                f"stdout:\n{proc.stdout}\n"
                f"stderr:\n{proc.stderr}"
            )

    def _copy_exported_factors(self, dest_root: Path) -> None:
        shutil.copytree(self._exported_root / "factors", dest_root / "factors")

    def _assert_close(self, actual: object, expected: float, tol: float, label: str) -> None:
        self.assertIsInstance(actual, (int, float), f"{label} must be numeric, got {actual!r}")
        self.assertNotIsInstance(actual, bool, f"{label} must not stay raw bool in dataset")
        actual_float = float(actual)
        self.assertTrue(math.isfinite(actual_float), f"{label} must be finite, got {actual!r}")
        self.assertLessEqual(
            abs(actual_float - expected),
            tol,
            f"{label}: actual={actual_float} expected={expected} abs_tol={tol}",
        )

    def _assert_method_parity(self, runtime_root: Path, method: str) -> None:
        manifest = load_factor_manifest()
        loader = CandidateFactorLoader()
        builder = RankDatasetBuilder()

        artifact_dir = runtime_root / "factors" / f"{PARITY_PICK_DATE}.{method}"
        factors_path = artifact_dir / "factors.json"
        manifest_path = artifact_dir / "manifest.json"
        self.assertTrue(factors_path.is_file(), f"missing real Rust artifact {factors_path}")
        self.assertTrue(manifest_path.is_file(), f"missing real Rust manifest {manifest_path}")

        raw_payload = json.loads(factors_path.read_text(encoding="utf-8"))
        raw_manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        self.assertEqual(raw_payload["artifact_key"], PARITY_PICK_DATE)
        self.assertEqual(raw_payload["artifact_version"], PARITY_ARTIFACT_VERSION)
        self.assertEqual(raw_payload["factor_library_version"], PARITY_FACTOR_LIBRARY_VERSION)
        self.assertEqual(raw_payload["method"], method)
        self.assertEqual(raw_manifest["artifact_version"], PARITY_ARTIFACT_VERSION)
        self.assertEqual(raw_manifest["factor_library_version"], PARITY_FACTOR_LIBRARY_VERSION)
        self.assertEqual(raw_manifest["factor_source"], "rust_factor_library")
        self.assertEqual(raw_manifest["row_count"], 1)
        self.assertEqual(len(raw_payload["rows"]), 1)

        raw_factors = raw_payload["rows"][0]["factors"]
        raw_diagnostics = raw_payload["rows"][0]["diagnostics"]
        self.assertEqual(raw_payload["rows"][0]["code"], PARITY_CODE)
        self.assertEqual(raw_payload["rows"][0]["method"], method)
        self.assertEqual(raw_diagnostics["factor_source"], "rust_factor_library")
        self.assertEqual(raw_diagnostics["factor_profile"], method)
        self.assertEqual(raw_diagnostics["czsc_snapshot"]["status"], "ok")

        # 1. Verify raw Rust artifact exclusions & presence of Python-filtered inputs.
        for absent_key in EXPECTED_ABSENT_FROM_RUST_AND_PYTHON:
            self.assertNotIn(absent_key, raw_factors, f"{method}: raw Rust leaked {absent_key}")
        excluded_by_python = (
            *EXPECTED_PRESENT_IN_RUST_EXCLUDED_BY_PYTHON_COMMON,
            *EXPECTED_PRESENT_IN_RUST_EXCLUDED_BY_PYTHON_METHOD[method],
        )
        for filtered_key in excluded_by_python:
            self.assertIn(
                filtered_key,
                raw_factors,
                f"{method}: fixture must emit {filtered_key} in Rust factors.json to prove Python exclusion",
            )

        # 2. Normal Python loader + dataset builder path.
        loaded, warnings = loader.load_factor_artifact_rows(
            runtime_root,
            method=method,
            artifact_key=PARITY_PICK_DATE,
        )
        self.assertEqual(warnings, [])
        self.assertIn(PARITY_CODE, loaded)

        seed_row = {
            "date": PARITY_PICK_DATE,
            "code": PARITY_CODE,
            "name": "平安银行",
            "env": PARITY_ENV,
            "method": method,
        }
        loader.merge_factor_artifact_values(seed_row, loaded[PARITY_CODE], method=method)
        dataset_rows = builder.build_dataset_rows([seed_row], {}, method=method)
        self.assertEqual(len(dataset_rows), 1)
        out = dataset_rows[0]

        # Exhaustive sweep across every field emitted by Rust into factors.json:
        # every supported column must match Python cleaning rules, and every unsupported
        # column must be filtered out of the dataset row.
        for key, raw_value in raw_factors.items():
            if not rank_dataset.supports_dataset_column(method, key):
                self.assertNotIn(
                    key,
                    out,
                    f"{method}: unsupported Rust factor {key} leaked into Python dataset row",
                )
                continue
            self.assertIn(key, out, f"{method}: supported Rust factor {key} missing from dataset row")
            actual = out[key]
            if raw_value is None:
                self.assertEqual(actual, "", f"{method}:sweep:{key} null must map to ''")
            elif isinstance(raw_value, bool):
                self.assertEqual(actual, int(raw_value), f"{method}:sweep:{key} bool mismatch")
            elif isinstance(raw_value, (int, float)):
                self._assert_close(actual, float(raw_value), PARITY_EXACT_ABS_TOL, f"{method}:sweep:{key}")
            else:
                self.assertEqual(actual, str(raw_value), f"{method}:sweep:{key} category mismatch")

        # 3. Also exercise load_candidate_rows + write_dataset CSV roundtrip.
        candidates_dir = runtime_root / "candidates"
        candidates_dir.mkdir(parents=True, exist_ok=True)
        (candidates_dir / f"{PARITY_PICK_DATE}.{method}.json").write_text(
            json.dumps(
                {
                    "method": method,
                    "pick_date": PARITY_PICK_DATE,
                    "environment": {"state": PARITY_ENV},
                    "candidates": [
                        {
                            "code": PARITY_CODE,
                            "name": "平安银行",
                            "close": 231.0,
                            "turnover_n": 11483700.0,
                            "signal": PARITY_SIGNAL_BY_METHOD[method],
                        }
                    ],
                },
                ensure_ascii=False,
            ),
            encoding="utf-8",
        )
        candidate_rows, candidate_warnings = loader.load_candidate_rows(
            runtime_root,
            method=method,
            start_date=PARITY_PICK_DATE,
            end_date=PARITY_PICK_DATE,
        )
        self.assertEqual(candidate_warnings, [])
        self.assertEqual(len(candidate_rows), 1)
        candidate_dataset_rows = builder.build_dataset_rows(candidate_rows, {}, method=method)
        self.assertEqual(candidate_dataset_rows, dataset_rows)

        csv_out_dir = runtime_root / f"dataset_{method}"
        builder.write_dataset(
            candidate_dataset_rows,
            csv_out_dir,
            runtime_root=runtime_root,
            method=method,
            start_date=PARITY_PICK_DATE,
            end_date=PARITY_PICK_DATE,
            warnings=candidate_warnings,
            source="candidates",
        )
        with (csv_out_dir / "rank_dataset.csv").open("r", encoding="utf-8", newline="") as handle:
            csv_rows = list(csv.DictReader(handle))
        self.assertEqual(len(csv_rows), 1)
        csv_row = csv_rows[0]

        # 4. Field-by-field numeric assertions (static + dynamic + method-specific).
        numeric_expectations = {
            **EXPECTED_SHARED_NUMERIC_FACTORS,
            **EXPECTED_DYNAMIC_NUMERIC_FACTORS,
            **EXPECTED_METHOD_NUMERIC_FACTORS[method],
        }
        for key, (expected_value, tol) in numeric_expectations.items():
            self.assertIn(key, raw_factors, f"{method}: missing numeric {key} in Rust factors.json")
            self.assertIn(key, out, f"{method}: missing numeric {key} in Python dataset row")
            self._assert_close(raw_factors[key], expected_value, tol, f"{method}:rust:{key}")
            self._assert_close(out[key], expected_value, tol, f"{method}:python:{key}")
            self._assert_close(float(csv_row[key]), expected_value, tol, f"{method}:csv:{key}")
            self.assertTrue(
                manifest.is_allowed_numeric(method, key),
                f"{method}: manifest must allow numeric {key}",
            )

        # 5. Field-by-field boolean assertions (Rust JSON bool -> Python 1/0).
        boolean_expectations = {
            **EXPECTED_SHARED_BOOLEAN_FACTORS,
            **EXPECTED_METHOD_BOOLEAN_FACTORS[method],
        }
        for key, expected_bool in boolean_expectations.items():
            self.assertIs(
                raw_factors.get(key),
                expected_bool,
                f"{method}: Rust factors.json must serialize {key} as JSON bool {expected_bool}",
            )
            expected_int = 1 if expected_bool else 0
            self.assertEqual(out.get(key), expected_int, f"{method}:python:{key}")
            self.assertEqual(csv_row.get(key), str(expected_int), f"{method}:csv:{key}")
            self.assertTrue(
                manifest.is_allowed_numeric(method, key),
                f"{method}: manifest must allow boolean-numeric {key}",
            )

        # 6. Field-by-field categorical assertions (including UTF-8 Chinese stages).
        categorical_expectations = {
            **EXPECTED_SHARED_CATEGORICAL_FACTORS,
            **EXPECTED_METHOD_CATEGORICAL_FACTORS[method],
        }
        for key, expected_cat in categorical_expectations.items():
            self.assertEqual(raw_factors.get(key), expected_cat, f"{method}:rust:{key}")
            self.assertEqual(out.get(key), expected_cat, f"{method}:python:{key}")
            self.assertEqual(csv_row.get(key), expected_cat, f"{method}:csv:{key}")
            self.assertFalse(
                manifest.is_allowed_numeric(method, key),
                f"{method}: manifest must reject categorical {key} as numeric",
            )

        # 7. Missing values remain null -> "" (distinct from numeric 0.0).
        missing_keys = (
            *EXPECTED_SHARED_MISSING_FACTORS,
            *EXPECTED_METHOD_MISSING_FACTORS[method],
        )
        for key in missing_keys:
            self.assertIn(key, raw_factors, f"{method}: missing key {key} absent from Rust factors.json")
            self.assertIsNone(raw_factors[key], f"{method}: Rust {key} must serialize as null")
            self.assertEqual(out.get(key), "", f"{method}: Python {key} must preserve missing as ''")
            self.assertEqual(csv_row.get(key), "", f"{method}: CSV {key} must stay empty")

        # Contrast explicit numeric zero against missing values.
        self.assertEqual(out["bullish_reclaim_bearish_count_10w"], 0.0)
        self.assertEqual(csv_row["bullish_reclaim_bearish_count_10w"], "0")
        if method in ("scm", "pbm"):
            self.assertEqual(out["dv_ttm"], 0.0)
            self.assertEqual(csv_row["dv_ttm"], "0")

        # 8. Aliases (numeric, boolean, fallback structure_zxdkx, and MACD categorical aliases).
        for alias, source, tol in EXPECTED_SHARED_NUMERIC_ALIASES:
            self._assert_close(out[alias], float(out[source]), tol, f"{method}:alias:{alias}")
            self.assertTrue(manifest.is_allowed_numeric(method, alias))
        self._assert_close(out["structure_zxdkx"], 217.4208, PARITY_NUMERIC_ABS_TOL, f"{method}:structure_zxdkx")
        for alias, source in EXPECTED_SHARED_BOOLEAN_ALIASES:
            self.assertIs(raw_factors[alias], raw_factors[source], f"{method}:rust_alias:{alias}")
            self.assertEqual(out[alias], out[source], f"{method}:python_alias:{alias}")
            self.assertTrue(manifest.is_allowed_numeric(method, alias))
        if method == "b2":
            self.assertEqual(out["signal_bullish_engulf_prev_bearish_flag"], 1)
            self._assert_close(
                out["signal_bullish_engulf_volume_ratio"],
                1.5,
                PARITY_EXACT_ABS_TOL,
                "b2:signal_bullish_engulf_volume_ratio",
            )
            self.assertEqual(out["signal_yang_engulf_ma25_flag"], 1)
            self._assert_close(out["macd_state_phase_score"], 3.62, PARITY_NUMERIC_ABS_TOL, "b2:macd_state_phase_score")
            for alias, source in EXPECTED_B2_MACD_CATEGORICAL_ALIASES:
                self.assertEqual(raw_factors[alias], raw_factors[source], f"b2:rust_alias:{alias}")
                self.assertEqual(out[alias], out[source], f"b2:python_alias:{alias}")
                self.assertIn(alias, manifest.method_spec("b2").raw_factor_columns)
                self.assertNotIn(alias, manifest.method_spec("b2").training_categorical_columns)
                self.assertFalse(manifest.is_allowed_numeric("b2", alias))

        # 9. Explicit exclusions never leak into Python dataset, CSV, or Manifest numeric set.
        for excluded_key in (*EXPECTED_ABSENT_FROM_RUST_AND_PYTHON, *excluded_by_python):
            self.assertNotIn(excluded_key, out, f"{method}: dataset row leaked excluded {excluded_key}")
            self.assertNotIn(excluded_key, csv_row, f"{method}: CSV leaked excluded {excluded_key}")
            self.assertFalse(
                rank_dataset.supports_dataset_column(method, excluded_key),
                f"{method}: supports_dataset_column must reject {excluded_key}",
            )
            self.assertFalse(
                manifest.is_allowed_numeric(method, excluded_key),
                f"{method}: manifest must reject excluded {excluded_key}",
            )

        # 10. Manifest & feature selection paths (`select_feature_columns` + `load_feature_manifest`).
        dataset_columns = rank_dataset.dataset_columns_for_rows(dataset_rows, method=method)
        selected_numeric, selected_categorical = select_feature_columns(
            dataset_columns,
            feature_set="all",
            method=method,
        )
        for key in numeric_expectations:
            self.assertIn(key, selected_numeric, f"{method}: select_feature_columns missed numeric {key}")
        for key in boolean_expectations:
            self.assertIn(key, selected_numeric, f"{method}: select_feature_columns missed bool {key}")
        for key in categorical_expectations:
            self.assertIn(key, selected_categorical, f"{method}: select_feature_columns missed cat {key}")
            self.assertNotIn(key, selected_numeric, f"{method}: categorical {key} leaked into numeric")
        for excluded_key in (*EXPECTED_ABSENT_FROM_RUST_AND_PYTHON, *excluded_by_python):
            self.assertNotIn(excluded_key, selected_numeric, f"{method}: excluded {excluded_key} in numeric")
            self.assertNotIn(excluded_key, selected_categorical, f"{method}: excluded {excluded_key} in categorical")
        if method == "b2":
            for alias, _source in EXPECTED_B2_MACD_CATEGORICAL_ALIASES:
                self.assertNotIn(alias, selected_numeric, f"b2: raw categorical alias {alias} leaked into numeric")
                self.assertNotIn(alias, selected_categorical, f"b2: raw categorical alias {alias} leaked into categorical")

        feature_manifest_path = runtime_root / f"feature_manifest_{method}.json"
        requested_numeric = [
            "close_to_ma25_pct",
            "volume_ma60_to_ma1y_ratio",
            "prev_close_above_ma25",
            "structure_close_to_ma25_pct",
            *EXPECTED_DYNAMIC_NUMERIC_FACTORS.keys(),
            *EXPECTED_METHOD_NUMERIC_FACTORS[method].keys(),
            # Excluded items below must be filtered out by load_feature_manifest.
            "close",
            "signal_type",
            "trend_structure",
            "unregistered_debug_metric",
            "market_index_THS_legacy_weighted_idx_macd_bfq",
            "sw_l2_main_index_ths_legacy_macd_bfq",
            "sw_l2_main_moneyflow_ths_legacy_net_amount",
            *EXPECTED_PRESENT_IN_RUST_EXCLUDED_BY_PYTHON_METHOD[method],
            *(tuple(alias for alias, _ in EXPECTED_B2_MACD_CATEGORICAL_ALIASES) if method == "b2" else ()),
        ]
        requested_categorical = [
            *categorical_expectations.keys(),
            "signal_type",
            "close",
            *(("listing_board",) if method in ("scm", "pbm") else ()),
        ]
        feature_manifest_path.write_text(
            json.dumps(
                {
                    "numeric_features": requested_numeric,
                    "categorical_features": requested_categorical,
                },
                ensure_ascii=False,
            ),
            encoding="utf-8",
        )
        loaded_numeric, loaded_categorical = load_feature_manifest(
            feature_manifest_path,
            available_columns=set(out.keys()),
            method=method,
        )
        self.assertEqual(
            loaded_numeric,
            [
                "close_to_ma25_pct",
                "volume_ma60_to_ma1y_ratio",
                "prev_close_above_ma25",
                "structure_close_to_ma25_pct",
                *EXPECTED_DYNAMIC_NUMERIC_FACTORS.keys(),
                *EXPECTED_METHOD_NUMERIC_FACTORS[method].keys(),
            ],
        )
        self.assertEqual(loaded_categorical, list(categorical_expectations.keys()))

    def test_real_rust_factor_artifact_to_python_parity_golden(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            runtime_root = Path(temp_dir)
            self._copy_exported_factors(runtime_root)
            for method in PARITY_METHODS:
                with self.subTest(method=method):
                    self._assert_method_parity(runtime_root, method)

    def test_real_rust_factor_artifact_detects_formula_and_cleaning_drift(self):
        drift_cases = (
            ("b2", "numeric_drift", lambda factors: factors.__setitem__("close_to_ma25_pct", 2.906)),
            ("scm", "missing_to_zero_drift", lambda factors: factors.__setitem__("psyma_qfq", 0.0)),
            ("b2", "boolean_drift", lambda factors: factors.__setitem__("prev_close_above_ma25", False)),
            ("b2", "category_drift", lambda factors: factors.__setitem__("daily_macd_phase_type", "rising")),
            ("b2", "reintroduced_signal_type", lambda factors: factors.__setitem__("signal_type", "trend_start")),
        )
        for method, case_name, mutate in drift_cases:
            with self.subTest(method=method, case=case_name):
                with tempfile.TemporaryDirectory() as temp_dir:
                    runtime_root = Path(temp_dir)
                    self._copy_exported_factors(runtime_root)
                    factors_path = runtime_root / "factors" / f"{PARITY_PICK_DATE}.{method}" / "factors.json"
                    payload = json.loads(factors_path.read_text(encoding="utf-8"))
                    mutate(payload["rows"][0]["factors"])
                    factors_path.write_text(json.dumps(payload), encoding="utf-8")
                    with self.assertRaises(AssertionError):
                        self._assert_method_parity(runtime_root, method)

    def test_real_rust_factor_artifact_rejects_version_drift(self):
        loader = CandidateFactorLoader()
        with tempfile.TemporaryDirectory() as temp_dir:
            runtime_root = Path(temp_dir)
            self._copy_exported_factors(runtime_root)

            factors_path = runtime_root / "factors" / f"{PARITY_PICK_DATE}.b2" / "factors.json"
            original = json.loads(factors_path.read_text(encoding="utf-8"))

            for mutated_field, bad_value in (
                ("factor_library_version", "rust-factor-library-v12"),
                ("artifact_version", PARITY_ARTIFACT_VERSION - 1),
            ):
                with self.subTest(mutated_field=mutated_field):
                    mutated = dict(original)
                    mutated[mutated_field] = bad_value
                    factors_path.write_text(json.dumps(mutated), encoding="utf-8")
                    loaded, warnings = loader.load_factor_artifact_rows(
                        runtime_root,
                        method="b2",
                        artifact_key=PARITY_PICK_DATE,
                    )
                    self.assertEqual(loaded, {})
                    self.assertEqual(len(warnings), 1)
                    self.assertTrue(
                        warnings[0].startswith(f"stale_factor_artifact:{PARITY_PICK_DATE}.b2:"),
                        warnings[0],
                    )


if __name__ == "__main__":
    unittest.main()
