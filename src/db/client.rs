use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use chrono::NaiveDate;
use duckdb_neo::{
    Parameters, QueryParameter, ToValue,
    connection::Connection,
    environment::{Environment, StorageLocation},
    instance::{AttachBuilder, Instance},
    types::DateValue,
    value::Value as NativeValue,
    vector::Unknown,
};
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DuckDbLocation {
    Memory,
    File(PathBuf),
    Quack(String),
}

impl DuckDbLocation {
    pub fn parse(value: &str) -> anyhow::Result<Self> {
        let value = value.trim();
        if value.is_empty() {
            anyhow::bail!("DuckDB path is empty");
        }
        if value == ":memory:" {
            return Ok(Self::Memory);
        }
        if value.starts_with("quack://") {
            return Ok(Self::Quack(value.to_string()));
        }
        if value.starts_with("quack:") {
            return Ok(Self::Quack(value.to_string()));
        }
        if value.starts_with("postgres://") || value.starts_with("postgresql://") {
            anyhow::bail!("PostgreSQL connection strings are no longer supported; set DUCKDB_PATH");
        }
        Ok(Self::File(PathBuf::from(value)))
    }
}

pub struct DuckDbConnection {
    connection: Connection,
    is_quack: bool,
}

#[derive(Debug, Clone)]
pub(crate) enum DuckDbParameter {
    Text(String),
    TextList(Vec<String>),
    FloatList(Vec<f64>),
    Date(NaiveDate),
}

pub(crate) fn quack_text_literal(value: &str) -> anyhow::Result<String> {
    if value.contains('\0') {
        anyhow::bail!("DuckDB query text parameters cannot contain NUL");
    }
    Ok(format!("'{}'", value.replace('\'', "''")))
}

fn quack_parameter_literal(parameter: &DuckDbParameter) -> anyhow::Result<String> {
    match parameter {
        DuckDbParameter::Text(value) => quack_text_literal(value),
        DuckDbParameter::TextList(values) => {
            let values = values
                .iter()
                .map(|value| quack_text_literal(value))
                .collect::<anyhow::Result<Vec<_>>>()?;
            Ok(format!("CAST([{}] AS VARCHAR[])", values.join(", ")))
        }
        DuckDbParameter::FloatList(values) => {
            anyhow::ensure!(
                values.iter().all(|value| value.is_finite()),
                "DuckDB query float list parameters must be finite"
            );
            let values = values
                .iter()
                .map(|value| format!("{value:e}"))
                .collect::<Vec<_>>();
            Ok(format!("CAST([{}] AS DOUBLE[])", values.join(", ")))
        }
        DuckDbParameter::Date(value) => Ok(format!("DATE '{}'", value.format("%Y-%m-%d"))),
    }
}

fn is_sql_identifier_byte(value: u8) -> bool {
    value.is_ascii_alphanumeric() || value == b'_' || value == b'$' || !value.is_ascii()
}

/// Quack currently forwards the query but not DuckDB's positional bindings.
/// Render only parameter tokens; literals, quoted identifiers and comments are opaque.
pub(crate) fn inline_quack_parameters(
    sql: &str,
    parameters: &[DuckDbParameter],
) -> anyhow::Result<String> {
    let bytes = sql.as_bytes();
    let mut output = String::with_capacity(sql.len());
    let mut copied = 0;
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'\'' | b'"' => {
                let quote = bytes[index];
                let escaped = quote == b'\''
                    && index > 0
                    && matches!(bytes[index - 1], b'E' | b'e')
                    && (index < 2 || !is_sql_identifier_byte(bytes[index - 2]));
                index += 1;
                while index < bytes.len() {
                    if escaped && bytes[index] == b'\\' {
                        index = (index + 2).min(bytes.len());
                    } else if bytes[index] == quote {
                        index += 1;
                        if index < bytes.len() && bytes[index] == quote {
                            index += 1;
                        } else {
                            break;
                        }
                    } else {
                        index += 1;
                    }
                }
            }
            b'-' if bytes.get(index + 1) == Some(&b'-') => {
                index += 2;
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index += 2;
                let mut depth = 1usize;
                while index < bytes.len() && depth > 0 {
                    if bytes[index..].starts_with(b"/*") {
                        depth += 1;
                        index += 2;
                    } else if bytes[index..].starts_with(b"*/") {
                        depth -= 1;
                        index += 2;
                    } else {
                        index += 1;
                    }
                }
            }
            b'$' if index == 0 || !is_sql_identifier_byte(bytes[index - 1]) => {
                let start = index;
                index += 1;
                if bytes.get(index).is_some_and(u8::is_ascii_digit) {
                    while bytes.get(index).is_some_and(u8::is_ascii_digit) {
                        index += 1;
                    }
                    let number = sql[start + 1..index].parse::<usize>()?;
                    let parameter = number
                        .checked_sub(1)
                        .and_then(|offset| parameters.get(offset))
                        .ok_or_else(|| {
                            anyhow::anyhow!("missing DuckDB query parameter {}", number)
                        })?;
                    output.push_str(&sql[copied..start]);
                    output.push_str(&quack_parameter_literal(parameter)?);
                    copied = index;
                } else {
                    let mut end = index;
                    if bytes
                        .get(end)
                        .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
                    {
                        end += 1;
                        while bytes
                            .get(end)
                            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
                        {
                            end += 1;
                        }
                    }
                    if bytes.get(end) == Some(&b'$') {
                        let delimiter = &bytes[start..=end];
                        index = end + 1;
                        if let Some(offset) = bytes[index..]
                            .windows(delimiter.len())
                            .position(|candidate| candidate == delimiter)
                        {
                            index += offset + delimiter.len();
                        } else {
                            index = bytes.len();
                        }
                    }
                }
            }
            _ => index += 1,
        }
    }
    output.push_str(&sql[copied..]);
    Ok(output)
}

#[derive(Debug)]
pub(crate) enum DuckDbCell {
    Native(NativeValue),
}

#[derive(Debug)]
pub(crate) struct DuckDbRow {
    pub(crate) values: Vec<DuckDbCell>,
    pub(crate) columns: std::sync::Arc<BTreeMap<String, usize>>,
}

pub(crate) trait DuckDbDecode: Sized {
    fn decode(value: &DuckDbCell) -> anyhow::Result<Self>;
}

impl DuckDbRow {
    pub(crate) fn try_get<T: DuckDbDecode>(&self, column: &str) -> anyhow::Result<T> {
        let index = self
            .columns
            .get(column)
            .ok_or_else(|| anyhow::anyhow!("DuckDB query did not return column {column}"))?;
        T::decode(&self.values[*index])
    }
}

impl DuckDbDecode for String {
    fn decode(value: &DuckDbCell) -> anyhow::Result<Self> {
        let DuckDbCell::Native(value) = value;
        value
            .get::<String>()?
            .ok_or_else(|| anyhow::anyhow!("DuckDB returned NULL for required text"))
    }
}
impl DuckDbDecode for Option<String> {
    fn decode(value: &DuckDbCell) -> anyhow::Result<Self> {
        let DuckDbCell::Native(value) = value;
        Ok(value.get::<String>()?)
    }
}
impl DuckDbDecode for NaiveDate {
    fn decode(value: &DuckDbCell) -> anyhow::Result<Self> {
        let DuckDbCell::Native(value) = value;
        value
            .get::<DateValue>()?
            .and_then(|date| NaiveDate::from_epoch_days(date.0))
            .ok_or_else(|| anyhow::anyhow!("DuckDB returned NULL or out-of-range DATE"))
    }
}
impl DuckDbDecode for Option<NaiveDate> {
    fn decode(value: &DuckDbCell) -> anyhow::Result<Self> {
        let DuckDbCell::Native(value) = value;
        Ok(value
            .get::<DateValue>()?
            .and_then(|date| NaiveDate::from_epoch_days(date.0)))
    }
}
impl DuckDbDecode for f64 {
    fn decode(value: &DuckDbCell) -> anyhow::Result<Self> {
        let DuckDbCell::Native(value) = value;
        value
            .get::<f64>()?
            .ok_or_else(|| anyhow::anyhow!("DuckDB returned NULL for required DOUBLE"))
    }
}
impl DuckDbDecode for Option<f64> {
    fn decode(value: &DuckDbCell) -> anyhow::Result<Self> {
        let DuckDbCell::Native(value) = value;
        Ok(value.get::<f64>()?)
    }
}
impl DuckDbDecode for i64 {
    fn decode(value: &DuckDbCell) -> anyhow::Result<Self> {
        let DuckDbCell::Native(value) = value;
        value
            .get::<i64>()?
            .ok_or_else(|| anyhow::anyhow!("DuckDB returned NULL for required BIGINT"))
    }
}
impl DuckDbDecode for i32 {
    fn decode(value: &DuckDbCell) -> anyhow::Result<Self> {
        let DuckDbCell::Native(value) = value;
        Ok(value
            .get::<i64>()?
            .ok_or_else(|| anyhow::anyhow!("DuckDB returned NULL for required INTEGER"))?
            .try_into()?)
    }
}
impl DuckDbDecode for bool {
    fn decode(value: &DuckDbCell) -> anyhow::Result<Self> {
        let DuckDbCell::Native(value) = value;
        value
            .get::<bool>()?
            .ok_or_else(|| anyhow::anyhow!("DuckDB returned NULL for required BOOLEAN"))
    }
}

impl DuckDbConnection {
    pub(crate) fn table_columns(&self, table_name: &str) -> anyhow::Result<BTreeSet<String>> {
        self.query_map(
            "SELECT column_name FROM information_schema.columns
             WHERE table_schema = current_schema() AND table_name = $1",
            &[DuckDbParameter::Text(table_name.to_string())],
            |row| row.try_get::<String>("column_name"),
        )
        .map(|columns| columns.into_iter().collect())
    }

    pub fn execute(&self, sql: &str) -> anyhow::Result<()> {
        self.connection.execute(sql, Parameters::None)?;
        Ok(())
    }

    pub fn execute_batch(&self, sql: &str) -> anyhow::Result<()> {
        for statement in sql
            .split(';')
            .map(str::trim)
            .filter(|part| !part.is_empty())
        {
            self.execute(statement)?;
        }
        Ok(())
    }

    pub(crate) fn query_rows(
        &self,
        sql: &str,
        parameters: &[DuckDbParameter],
    ) -> anyhow::Result<Vec<DuckDbRow>> {
        self.query_map(sql, parameters, Ok)
    }

    pub(crate) fn query_map<T>(
        &self,
        sql: &str,
        parameters: &[DuckDbParameter],
        map: impl FnMut(DuckDbRow) -> anyhow::Result<T>,
    ) -> anyhow::Result<Vec<T>> {
        let mut rows: Vec<T> = Vec::new();
        self.query_for_each(sql, parameters, map, |row| {
            rows.push(row);
            Ok(())
        })?;
        Ok(rows)
    }

    pub(crate) fn query_for_each<T>(
        &self,
        sql: &str,
        parameters: &[DuckDbParameter],
        mut map: impl FnMut(DuckDbRow) -> anyhow::Result<T>,
        mut consume: impl FnMut(T) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        let connection = &self.connection;
        let quack_sql = if self.is_quack && !parameters.is_empty() {
            Some(inline_quack_parameters(sql, parameters)?)
        } else {
            None
        };
        let sql = quack_sql.as_deref().unwrap_or(sql);
        let bind_parameters = if self.is_quack { &[][..] } else { parameters };
        let values = bind_parameters
            .iter()
            .map(|parameter| match parameter {
                DuckDbParameter::Text(value) => value.value(connection),
                DuckDbParameter::TextList(values) => {
                    duckdb_neo::types::List(values.iter().cloned().map(Some).collect())
                        .value(connection)
                }
                DuckDbParameter::FloatList(values) => {
                    duckdb_neo::types::List(values.iter().copied().map(Some).collect())
                        .value(connection)
                }
                DuckDbParameter::Date(value) => DateValue(value.to_epoch_days()).value(connection),
            })
            .collect::<duckdb_neo::Result<Vec<_>>>()?;
        let parameter_refs = values
            .iter()
            .map(|value| value as &dyn QueryParameter)
            .collect::<Vec<_>>();
        let mut result = if parameter_refs.is_empty() {
            connection.query(sql, Parameters::None)?
        } else {
            connection.query(sql, Parameters::positional(&parameter_refs))?
        };
        let schema = result.schema()?;
        let column_count = schema.len()?;
        let columns: std::sync::Arc<BTreeMap<String, usize>> = std::sync::Arc::new(
            (0..column_count)
                .map(|index| schema.name(index).map(str::to_owned))
                .collect::<duckdb_neo::Result<Vec<String>>>()?
                .into_iter()
                .enumerate()
                .map(|(index, name)| (name, index))
                .collect(),
        );
        while let Some(chunk) = result.next_chunk()? {
            let vectors = (0..column_count)
                .map(|column_index| chunk.get_vector_at::<Unknown>(column_index))
                .collect::<duckdb_neo::Result<Vec<_>>>()?;
            for row_index in 0..chunk.row_count()? {
                let values = vectors
                    .iter()
                    .map(|vector| vector.get_value_slow(row_index).map(DuckDbCell::Native))
                    .collect::<duckdb_neo::Result<Vec<_>>>()?;
                consume(map(DuckDbRow {
                    values,
                    columns: columns.clone(),
                })?)?;
            }
        }
        Ok(())
    }
}

/// Execute a parameterized read query for the Python training CLI.
pub fn query_json(
    source: &str,
    sql: &str,
    parameters: &[serde_json::Value],
) -> anyhow::Result<Vec<serde_json::Value>> {
    let parameters = parameters
        .iter()
        .map(|parameter| match parameter {
            serde_json::Value::String(value) => Ok(DuckDbParameter::Text(value.clone())),
            serde_json::Value::Array(values) => Ok(DuckDbParameter::TextList(
                values
                    .iter()
                    .map(|value| {
                        value.as_str().map(str::to_owned).ok_or_else(|| {
                            anyhow::anyhow!("query list parameters must contain strings")
                        })
                    })
                    .collect::<anyhow::Result<Vec<_>>>()?,
            )),
            _ => anyhow::bail!("query parameters must be strings or lists of strings"),
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    let sql =
        format!("SELECT CAST(to_json(result_row) AS VARCHAR) AS row_json FROM ({sql}) result_row");
    open_duckdb(source)?.query_map(&sql, &parameters, |row| {
        Ok(serde_json::from_str(&row.try_get::<String>("row_json")?)?)
    })
}

pub fn open_duckdb(source: &str) -> anyhow::Result<DuckDbConnection> {
    let token = crate::config::resolve_config_value(None, "QUACK_AUTH_TOKEN");
    let fingerprint = crate::config::resolve_config_value(None, "QUACK_SSL_FINGERPRINT");
    let disable_ssl =
        match crate::config::resolve_config_value(None, "QUACK_DISABLE_SSL").as_deref() {
            None | Some("" | "false" | "0") => false,
            Some("true" | "1") => true,
            Some(_) => anyhow::bail!("QUACK_DISABLE_SSL must be true, false, 1 or 0"),
        };
    open_duckdb_with_options(
        source,
        token.as_deref(),
        fingerprint.as_deref(),
        disable_ssl,
    )
}

/// Open stock-cache read-only through duckdb-neo for both files and native Quack.
pub fn open_duckdb_with_auth(
    source: &str,
    token: Option<&str>,
    fingerprint: Option<&str>,
) -> anyhow::Result<DuckDbConnection> {
    open_duckdb_with_options(source, token, fingerprint, false)
}

fn open_duckdb_with_options(
    source: &str,
    token: Option<&str>,
    fingerprint: Option<&str>,
    disable_ssl: bool,
) -> anyhow::Result<DuckDbConnection> {
    let is_quack = matches!(DuckDbLocation::parse(source)?, DuckDbLocation::Quack(_));
    let environment = Environment::new()?;
    let instance = match DuckDbLocation::parse(source)? {
        DuckDbLocation::Memory => environment.open(StorageLocation::InMemory)?,
        DuckDbLocation::File(path) => {
            if !path.is_file() {
                anyhow::bail!("DuckDB database file does not exist: {}", path.display());
            }
            let path = path
                .to_str()
                .ok_or_else(|| anyhow::anyhow!("DuckDB path must be valid UTF-8"))?;
            let instance = Instance::new(&environment)?;
            instance.attach(
                AttachBuilder::new(StorageLocation::OnDisk(path.to_owned()))
                    .options([("read_only", "true")])
                    .make_default(),
            )?;
            instance
        }
        DuckDbLocation::Quack(_) => environment.open(StorageLocation::InMemory)?,
    };
    let connection = instance.connect()?;
    if let DuckDbLocation::Quack(uri) = DuckDbLocation::parse(source)? {
        let token = token
            .filter(|value| !value.is_empty())
            .ok_or_else(|| anyhow::anyhow!("QUACK_AUTH_TOKEN is required for Quack"))?;
        let uri = uri
            .strip_prefix("quack://")
            .map(|rest| format!("quack:{rest}"))
            .unwrap_or(uri);
        let literal = |value: &str| format!("'{}'", value.replace('\'', "''"));
        let mut options = vec![format!("TOKEN {}", literal(token)), "READ_ONLY".to_string()];
        if disable_ssl {
            anyhow::ensure!(
                fingerprint.filter(|value| !value.is_empty()).is_none(),
                "QUACK_DISABLE_SSL cannot be used with QUACK_SSL_FINGERPRINT"
            );
            options.push("DISABLE_SSL true".to_string());
        }
        if let Some(fingerprint) = fingerprint.filter(|value| !value.is_empty()) {
            options.push(format!("SSL_FINGERPRINT {}", literal(fingerprint)));
        }
        let sql = format!(
            "ATTACH {} AS market ({})",
            literal(&uri),
            options.join(", ")
        );
        connection.execute(sql, Parameters::None).map_err(|_| {
            anyhow::anyhow!(
                "failed to attach Quack server; check address, token and TLS fingerprint"
            )
        })?;
        connection.execute("USE market", Parameters::None)?;
    }
    Ok(DuckDbConnection {
        connection,
        is_quack,
    })
}
