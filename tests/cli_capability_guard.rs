use assert_cmd::Command;
use predicates::prelude::*;

#[test]
fn eod_commands_require_pick_date_when_not_intraday() {
    let temp = tempfile::tempdir().unwrap();
    for command in ["screen", "run", "review-list"] {
        let mut cmd = Command::cargo_bin("stock-select-rs").unwrap();
        cmd.current_dir(temp.path()).env_remove("DUCKDB_PATH");
        cmd.args([command, "--method", "b2"])
            .assert()
            .failure()
            .stderr(predicate::str::contains(format!(
                "{command} requires --pick-date"
            )));
    }
}
