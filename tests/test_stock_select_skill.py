import unittest
from pathlib import Path


PROJECT_ROOT = Path(__file__).resolve().parents[1]
SKILL_ROOT = PROJECT_ROOT / ".agents" / "skills" / "stock-select"


class StockSelectSkillTests(unittest.TestCase):
    def read_skill_files(self) -> str:
        files = [
            SKILL_ROOT / "SKILL.md",
            SKILL_ROOT / "references" / "cli-workflow.md",
            SKILL_ROOT / "references" / "runtime-layout.md",
        ]
        for path in files:
            self.assertTrue(path.exists(), f"missing stock-select skill file: {path}")
        self.assertFalse(
            (SKILL_ROOT / "references" / "youzi-subagent-review.md").exists(),
            "retired youzi-subagent-review reference must be removed",
        )
        return "\n".join(path.read_text(encoding="utf-8") for path in files)

    def test_stock_select_skill_targets_current_cli_workspace(self):
        combined = self.read_skill_files()

        self.assertIn("/home/tiger/Documents/agents/stock-select", combined)
        self.assertIn("stock-select-rs run", combined)
        self.assertIn("stock-select-rs show", combined)
        self.assertIn("--pick-date", combined)
        self.assertIn("--intraday", combined)
        self.assertIn("STOCK_SELECT_RUNTIME_ROOT", combined)
        self.assertIn("DUCKDB_PATH", combined)
        self.assertNotIn("postgres://", combined)
        self.assertIn("TUSHARE_TOKEN", combined)
        self.assertNotIn("stock-select-new", combined)

    def test_stock_select_skill_documents_readonly_selection_contract_v2(self):
        combined = self.read_skill_files()

        required_terms = [
            "schema_version = 2",
            "run_id",
            "factors_source",
            "today_bar",
            "run.json",
            "display.json",
            "ranked.json",
            "feature_vectors.json",
            "market-regime",
        ]
        for term in required_terms:
            self.assertIn(term, combined)

    def test_stock_select_skill_excludes_retired_review_and_chart_commands(self):
        combined = self.read_skill_files()

        retired_terms = [
            "clean-intraday",
            "review-list",
            "review-merge",
            "--llm-review-limit",
            "llm_tasks.json",
            "llm_annotations.json",
            "llm_report.html",
            "youzi-subagent-review.md",
            "UZI-Skill",
            "prompt-b1.md",
            "prompt-b2.md",
            "prompt-dribull.md",
        ]
        for term in retired_terms:
            self.assertNotIn(term, combined)


if __name__ == "__main__":
    unittest.main()
