use std::{
    collections::BTreeSet,
    env,
    path::{Path, PathBuf},
};

use chrono::NaiveDate;

use crate::config::{
    STOCK_SELECT_DB_CHECK_ENV, resolve_config_value_from, resolve_db_check_tables_from_sources,
    resolve_duckdb_path_from_sources, resolve_runtime_root_from_sources,
};
use crate::engine::artifacts::artifact_key_for_run;
use crate::model::Method;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeLayout {
    root: PathBuf,
}

impl RuntimeLayout {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn candidates_dir(&self) -> PathBuf {
        self.root.join("candidates")
    }

    pub fn factors_dir(&self) -> PathBuf {
        self.root.join("factors")
    }

    pub fn select_dir(&self) -> PathBuf {
        self.root.join("select")
    }

    pub fn prepared_dir(&self) -> PathBuf {
        self.root.join("prepared")
    }

    pub fn charts_dir(&self) -> PathBuf {
        self.root.join("charts")
    }

    pub fn models_dir(&self) -> PathBuf {
        self.root.join("models")
    }

    pub fn environment_dir(&self) -> PathBuf {
        self.root.join("environment")
    }

    pub fn chart_output_dir(&self, method: Method, artifact_key: &str) -> PathBuf {
        self.charts_dir().join(format!("{artifact_key}.{method}"))
    }

    pub fn factor_artifact_dir(&self, method: Method, artifact_key: &str) -> PathBuf {
        self.factors_dir().join(format!("{artifact_key}.{method}"))
    }

    pub fn selection_run_dir(&self, method: Method, artifact_key: &str) -> PathBuf {
        self.select_dir().join(format!("{artifact_key}.{method}"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunScope {
    pub method: Method,
    pub pick_date: NaiveDate,
    pub intraday: bool,
    pub artifact_key: String,
}

impl RunScope {
    pub fn new(method: Method, pick_date: NaiveDate, intraday: bool) -> Self {
        Self {
            method,
            pick_date,
            intraday,
            artifact_key: artifact_key_for_run(pick_date, intraday),
        }
    }
}

pub struct DuckDbConfig {
    pub path: String,
}

pub struct TushareConfig {
    pub token: Option<String>,
}

pub struct DbCheckPolicy {
    pub tables: BTreeSet<String>,
}

pub struct AppContext {
    pub layout: RuntimeLayout,
    pub duckdb: DuckDbConfig,
    pub tushare: TushareConfig,
    pub db_check: DbCheckPolicy,
}

impl AppContext {
    pub fn from_cli(
        cli_runtime_root: Option<&Path>,
        cli_duckdb_path: Option<&str>,
        cli_tushare_token: Option<&str>,
    ) -> anyhow::Result<Self> {
        let env_runtime_root = env::var("STOCK_SELECT_RUNTIME_ROOT").ok();
        let env_duckdb_path = env::var("DUCKDB_PATH").ok();
        let env_tushare_token = env::var("TUSHARE_TOKEN").ok();
        let env_db_check = env::var(STOCK_SELECT_DB_CHECK_ENV).ok();
        let fallback_home = env::var_os("HOME");
        let dotenv_content = std::fs::read_to_string(".env").unwrap_or_default();

        Self::from_sources(
            cli_runtime_root,
            cli_duckdb_path,
            cli_tushare_token,
            env_runtime_root.as_deref(),
            env_duckdb_path.as_deref(),
            env_tushare_token.as_deref(),
            env_db_check.as_deref(),
            &dotenv_content,
            fallback_home.as_deref().map(Path::new),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn from_sources(
        cli_runtime_root: Option<&Path>,
        cli_duckdb_path: Option<&str>,
        cli_tushare_token: Option<&str>,
        env_runtime_root: Option<&str>,
        env_duckdb_path: Option<&str>,
        env_tushare_token: Option<&str>,
        env_db_check: Option<&str>,
        dotenv_content: &str,
        fallback_home: Option<&Path>,
    ) -> anyhow::Result<Self> {
        let runtime_root = resolve_runtime_root_from_sources(
            cli_runtime_root,
            env_runtime_root,
            dotenv_content,
            fallback_home,
        );
        let duckdb_path =
            resolve_duckdb_path_from_sources(cli_duckdb_path, env_duckdb_path, dotenv_content)?;
        let tushare_token = resolve_config_value_from(
            cli_tushare_token,
            env_tushare_token,
            dotenv_content,
            "TUSHARE_TOKEN",
        );
        let db_check_tables = resolve_db_check_tables_from_sources(env_db_check, dotenv_content)?;

        Ok(Self {
            layout: RuntimeLayout::new(runtime_root),
            duckdb: DuckDbConfig { path: duckdb_path },
            tushare: TushareConfig {
                token: tushare_token,
            },
            db_check: DbCheckPolicy {
                tables: db_check_tables,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_context_resolves_cli_before_env_before_dotenv() {
        let dotenv = concat!(
            "STOCK_SELECT_RUNTIME_ROOT=dotenv-runtime\n",
            "DUCKDB_PATH=dotenv.duckdb\n",
            "TUSHARE_TOKEN=dotenv-token\n",
        );

        let cases = [
            (Some("cli"), Some("shell"), "cli"),
            (None, Some("shell"), "shell"),
            (None, None, "dotenv"),
        ];

        for (cli, env, expected) in cases {
            let cli_root = cli.map(|source| format!("{source}-runtime"));
            let cli_db = cli.map(|source| format!("{source}.duckdb"));
            let cli_token = cli.map(|source| format!("{source}-token"));
            let env_root = env.map(|source| format!("{source}-runtime"));
            let env_db = env.map(|source| format!("{source}.duckdb"));
            let env_token = env.map(|source| format!("{source}-token"));

            let context = AppContext::from_sources(
                cli_root.as_deref().map(Path::new),
                cli_db.as_deref(),
                cli_token.as_deref(),
                env_root.as_deref(),
                env_db.as_deref(),
                env_token.as_deref(),
                None,
                dotenv,
                None,
            )
            .unwrap();

            assert_eq!(
                context.layout.root(),
                Path::new(&format!("{expected}-runtime")),
            );
            assert_eq!(context.duckdb.path, format!("{expected}.duckdb"));
            assert_eq!(context.tushare.token, Some(format!("{expected}-token")));
        }
    }

    #[test]
    fn app_context_resolves_all_settings_from_one_dotenv_snapshot() {
        let dotenv = concat!(
            "# Configuration snapshot\n",
            "STOCK_SELECT_RUNTIME_ROOT='relative runtime'\n",
            "DUCKDB_PATH=\n",
            "DUCKDB_PATH=\"market.duckdb\"\n",
            "TUSHARE_TOKEN='sample=value'\n",
            "STOCK_SELECT_DB_CHECK=''\n",
            "STOCK_SELECT_DB_CHECK=index_sw_member\n",
        );
        let context =
            AppContext::from_sources(None, None, None, None, None, None, None, dotenv, None)
                .unwrap();

        assert_eq!(context.layout.root(), Path::new("relative runtime"));
        assert_eq!(context.duckdb.path, "market.duckdb");
        assert_eq!(context.tushare.token.as_deref(), Some("sample=value"));
        assert_eq!(
            context.db_check.tables,
            BTreeSet::from(["stock_stk_factor_pro".to_string()]),
        );
    }

    #[test]
    fn app_context_uses_existing_defaults_and_db_check_rules() {
        let context = AppContext::from_sources(
            None,
            None,
            None,
            None,
            Some("market.duckdb"),
            None,
            Some("index_weight"),
            "STOCK_SELECT_DB_CHECK=index_sw_member\n",
            Some(Path::new("/home/tester")),
        )
        .unwrap();

        assert_eq!(
            context.layout.root(),
            Path::new("/home/tester/.agents/skills/stock-select/runtime"),
        );
        assert!(context.tushare.token.is_none());
        assert_eq!(
            context.db_check.tables,
            BTreeSet::from([
                "index_weight".to_string(),
                "stock_stk_factor_pro".to_string()
            ]),
        );
        assert!(
            AppContext::from_sources(None, None, None, None, None, None, None, "", None).is_err()
        );
    }

    #[test]
    fn runtime_layout_returns_existing_directory_names() {
        let root = Path::new("runtime");
        let layout = RuntimeLayout::new(root);

        assert_eq!(layout.root(), root);
        assert_eq!(layout.candidates_dir(), root.join("candidates"));
        assert_eq!(layout.factors_dir(), root.join("factors"));
        assert_eq!(layout.select_dir(), root.join("select"));
        assert_eq!(layout.prepared_dir(), root.join("prepared"));
        assert_eq!(layout.charts_dir(), root.join("charts"));
        assert_eq!(layout.models_dir(), root.join("models"));
        assert_eq!(layout.environment_dir(), root.join("environment"));

        let artifact_key = "2026-12-04.intraday";
        assert_eq!(
            layout.chart_output_dir(Method::B2, artifact_key),
            root.join("charts/2026-12-04.intraday.b2"),
        );
        assert_eq!(
            layout.factor_artifact_dir(Method::Scm, artifact_key),
            root.join("factors/2026-12-04.intraday.scm"),
        );
        assert_eq!(
            layout.selection_run_dir(Method::Pbm, artifact_key),
            root.join("select/2026-12-04.intraday.pbm"),
        );
    }

    #[test]
    fn run_scope_uses_distinct_eod_and_intraday_keys() {
        let pick_date = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
        let eod = RunScope::new(Method::B2, pick_date, false);
        let intraday = RunScope::new(Method::B2, pick_date, true);

        assert_eq!(eod.method, Method::B2);
        assert_eq!(eod.pick_date, pick_date);
        assert!(!eod.intraday);
        assert_eq!(eod.artifact_key, "2026-12-04");
        assert!(intraday.intraday);
        assert_eq!(intraday.artifact_key, "2026-12-04.intraday");
    }
}
