//! Function names, signatures and descriptions for completion, signature
//! help and hover. (EDIT-008)
//!
//! Where an engine can list its functions, the connection is asked once,
//! through `exec` like any other read, so the fixed statements below pass
//! the guard. The list is stored beside the catalog cache with the
//! server's version, and read again only when the version changes. Until
//! then, and for engines that cannot list theirs, a built-in list answers.
//! MySQL and SQL Server list only user-defined functions, so theirs are
//! added to the built-in list rather than replacing it.

mod analytic;
mod builtin;
mod readers;
mod sql_like;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::dialect::Dialect;
use crate::backend::{Backend, Limits, ResultSet, Value};
use crate::exec;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FunctionKind {
    Scalar,
    Aggregate,
    Window,
    Table,
    Macro,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signature {
    pub parameters: Vec<String>,
    pub returns: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Function {
    pub name: String,
    /// The schema of a user-defined function, if it has one.
    pub schema: Option<String>,
    pub kind: FunctionKind,
    pub signatures: Vec<Signature>,
    pub description: String,
    pub user_defined: bool,
}

impl Function {
    /// `name(a, b) → type` for one signature.
    pub fn label(&self, signature: &Signature) -> String {
        let mut label = format!("{}({})", self.name, signature.parameters.join(", "));
        if !signature.returns.is_empty() {
            label.push_str(" → ");
            label.push_str(&signature.returns);
        }
        label
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Origin {
    BuiltIn,
    /// Read from the connection, this session or an earlier one.
    Connection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionList {
    /// The dialect profile the list is for.
    pub dialect: String,
    pub server_version: Option<String>,
    pub origin: Origin,
    /// Sorted by lower-case name.
    pub functions: Vec<Function>,
}

impl FunctionList {
    fn new(dialect: &str, server_version: Option<String>, origin: Origin, mut functions: Vec<Function>) -> Self {
        functions.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then(a.schema.cmp(&b.schema))
        });
        FunctionList {
            dialect: dialect.to_string(),
            server_version,
            origin,
            functions,
        }
    }

    /// Every function called `name`, in any case and any schema.
    pub fn find(&self, name: &str) -> Vec<&Function> {
        let lower = name.to_lowercase();
        let start = self.functions.partition_point(|f| f.name.to_lowercase() < lower);
        self.functions[start..]
            .iter()
            .take_while(|f| f.name.to_lowercase() == lower)
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Built-in lists
// ---------------------------------------------------------------------------

fn from_entries(entries: &[builtin::Entry]) -> Vec<Function> {
    entries
        .iter()
        .map(|(name, kind, parameters, returns, description)| Function {
            name: name.to_string(),
            schema: None,
            kind: *kind,
            signatures: vec![Signature {
                parameters: split_list(parameters),
                returns: returns.to_string(),
            }],
            description: description.to_string(),
            user_defined: false,
        })
        .collect()
}

/// The built-in list for `dialect`: standard SQL plus the dialect's own,
/// or nothing for a language that is not SQL.
pub fn built_in(dialect: &Dialect) -> FunctionList {
    if dialect.engine != super::dialect::Engine::Sql {
        return FunctionList::new(dialect.id, None, Origin::BuiltIn, Vec::new());
    }
    let mut functions = from_entries(builtin::extras(dialect.id));
    let missing = builtin::missing(dialect.id);
    for standard in from_entries(builtin::standard(dialect.id)) {
        if !functions.iter().any(|f| f.name.eq_ignore_ascii_case(&standard.name))
            && !missing.contains(&standard.name.as_str())
        {
            functions.push(standard);
        }
    }
    FunctionList::new(dialect.id, None, Origin::BuiltIn, functions)
}

// ---------------------------------------------------------------------------
// Reading an engine's own list
// ---------------------------------------------------------------------------

/// The fixed statements that read an engine's version and functions.
pub struct Reader {
    pub version: &'static str,
    /// Tried in order until one works, for older servers.
    pub functions: &'static [&'static str],
    parse: fn(&ResultSet) -> Vec<Function>,
    /// Whether the engine lists its built-in functions too; otherwise its
    /// list is added to the built-in one.
    complete: bool,
}

const POSTGRES_READER: Reader = Reader {
    version: "SELECT version()",
    functions: &[
        "SELECT n.nspname, p.proname, pg_catalog.pg_get_function_arguments(p.oid), \
         pg_catalog.pg_get_function_result(p.oid), p.prokind::text, \
         coalesce(pg_catalog.obj_description(p.oid, 'pg_proc'), '') \
         FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
         WHERE p.prokind IN ('f', 'a', 'w') AND n.nspname NOT LIKE 'pg_toast%' AND n.nspname NOT LIKE 'pg_temp%' \
         ORDER BY 2, 1",
        // Before PostgreSQL 11 there was no prokind.
        "SELECT n.nspname, p.proname, pg_catalog.pg_get_function_arguments(p.oid), \
         pg_catalog.pg_get_function_result(p.oid), CASE WHEN p.proisagg THEN 'a' ELSE 'f' END, '' \
         FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
         ORDER BY 2, 1",
    ],
    parse: parse_postgres,
    complete: true,
};

const DUCKDB_READER: Reader = Reader {
    version: "SELECT version()",
    functions: &[
        "SELECT schema_name, function_name, function_type, CAST(parameters AS VARCHAR), \
         CAST(parameter_types AS VARCHAR), return_type, coalesce(description, ''), internal \
         FROM duckdb_functions() WHERE NOT starts_with(function_name, '__') ORDER BY function_name",
        "SELECT schema_name, function_name, function_type, CAST(parameters AS VARCHAR), \
         CAST(parameter_types AS VARCHAR), return_type, '', internal \
         FROM duckdb_functions() ORDER BY function_name",
    ],
    parse: parse_duckdb,
    complete: true,
};

const SQLITE_READER: Reader = Reader {
    version: "SELECT sqlite_version()",
    functions: &["SELECT name, type, narg FROM pragma_function_list() ORDER BY name"],
    parse: parse_sqlite,
    complete: true,
};

const CLICKHOUSE_READER: Reader = Reader {
    version: "SELECT version()",
    functions: &[
        "SELECT name, is_aggregate, origin, syntax, arguments, returned_value, description, create_query \
         FROM system.functions ORDER BY name",
        "SELECT name, is_aggregate, origin, '', '', '', '', '' FROM system.functions ORDER BY name",
    ],
    parse: parse_clickhouse,
    complete: true,
};

const MYSQL_READER: Reader = Reader {
    version: "SELECT VERSION()",
    functions: &[
        "SELECT r.ROUTINE_SCHEMA, r.ROUTINE_NAME, r.DTD_IDENTIFIER, r.ROUTINE_COMMENT, \
         (SELECT GROUP_CONCAT(CONCAT(p.PARAMETER_NAME, ' ', p.DTD_IDENTIFIER) ORDER BY p.ORDINAL_POSITION SEPARATOR ', ') \
          FROM information_schema.PARAMETERS p WHERE p.SPECIFIC_SCHEMA = r.ROUTINE_SCHEMA \
          AND p.SPECIFIC_NAME = r.SPECIFIC_NAME AND p.ORDINAL_POSITION > 0) \
         FROM information_schema.ROUTINES r WHERE r.ROUTINE_TYPE = 'FUNCTION' \
         AND r.ROUTINE_SCHEMA NOT IN ('sys', 'mysql', 'information_schema', 'performance_schema') \
         ORDER BY r.ROUTINE_NAME",
    ],
    parse: parse_user_functions,
    complete: false,
};

const TSQL_READER: Reader = Reader {
    version: "SELECT CAST(SERVERPROPERTY('ProductVersion') AS nvarchar(128))",
    functions: &[
        "SELECT s.name, o.name, \
         (SELECT TYPE_NAME(p.user_type_id) FROM sys.parameters p WHERE p.object_id = o.object_id AND p.parameter_id = 0), \
         CAST(ISNULL(ep.value, '') AS nvarchar(4000)), \
         (SELECT STRING_AGG(CONCAT(p.name, ' ', TYPE_NAME(p.user_type_id)), ', ') WITHIN GROUP (ORDER BY p.parameter_id) \
          FROM sys.parameters p WHERE p.object_id = o.object_id AND p.parameter_id > 0) \
         FROM sys.objects o JOIN sys.schemas s ON s.schema_id = o.schema_id \
         LEFT JOIN sys.extended_properties ep ON ep.major_id = o.object_id AND ep.minor_id = 0 \
         AND ep.class = 1 AND ep.name = 'MS_Description' \
         WHERE o.type IN ('FN', 'IF', 'TF', 'FS', 'FT', 'AF') AND o.is_ms_shipped = 0 ORDER BY o.name",
        // Before SQL Server 2017 there was no STRING_AGG.
        "SELECT s.name, o.name, '', '', '' FROM sys.objects o JOIN sys.schemas s ON s.schema_id = o.schema_id \
         WHERE o.type IN ('FN', 'IF', 'TF', 'FS', 'FT', 'AF') AND o.is_ms_shipped = 0 ORDER BY o.name",
    ],
    parse: parse_user_functions,
    complete: false,
};

/// The reader for a dialect, for the engines that can list their own
/// functions. Others come with their dialect's wave.
pub fn reader(dialect: &str) -> Option<&'static Reader> {
    match dialect {
        "postgres" => Some(&POSTGRES_READER),
        "duckdb" => Some(&DUCKDB_READER),
        "sqlite" => Some(&SQLITE_READER),
        "clickhouse" => Some(&CLICKHOUSE_READER),
        "mysql" => Some(&MYSQL_READER),
        "tsql" => Some(&TSQL_READER),
        "oracle" => Some(&readers::ORACLE_READER),
        "db2" => Some(&readers::DB2_READER),
        "hana" => Some(&readers::HANA_READER),
        "teradata" => Some(&readers::TERADATA_READER),
        "firebird" => Some(&readers::FIREBIRD_READER),
        "snowflake" => Some(&analytic::SNOWFLAKE_READER),
        "spark" => Some(&analytic::SPARK_READER),
        "trino" => Some(&analytic::TRINO_READER),
        "googlesql" => Some(&analytic::GOOGLESQL_READER),
        "redshift" => Some(&analytic::REDSHIFT_READER),
        other => sql_like::reader(other),
    }
}

/// Whether the engine's list gives names alone, so a function is described
/// when first needed (`describe_live`).
pub fn describes(dialect: &str) -> bool {
    dialect == "spark"
}

/// How long describing one function may take.
const DESCRIBE_LIMITS: Limits = Limits {
    row_cap: 200,
    timeout: Duration::from_secs(10),
};

/// `known` with the function `name` described by the connection
/// (`DESCRIBE FUNCTION`), when the list knew only its name. `None` when
/// there was nothing to describe or the connection could not.
pub fn describe_live(backend: &mut dyn Backend, known: &FunctionList, name: &str) -> Option<FunctionList> {
    let at = known
        .functions
        .iter()
        .position(|f| f.name.eq_ignore_ascii_case(name) && analytic::undescribed(f))?;
    let statement = analytic::describe_statement(&known.functions[at]);
    let result = exec::run_within(backend, &statement, &DESCRIBE_LIMITS).ok()?;
    let (signatures, description) = analytic::parse_described(&result)?;
    let mut list = known.clone();
    let function = &mut list.functions[at];
    function.signatures = signatures;
    if function.description.is_empty() {
        function.description = description;
    }
    Some(list)
}

/// The most rows of a function list, and how long reading it may take.
const LIMITS: Limits = Limits {
    row_cap: 20_000,
    timeout: Duration::from_secs(30),
};

/// Ask the connection for its functions, through the guard. The server's
/// version is read first; when `known` was read from that same version,
/// it is kept and the list is not read again.
pub fn read_live(
    backend: &mut dyn Backend,
    dialect: &'static Dialect,
    known: Option<&FunctionList>,
) -> Result<FunctionList, String> {
    let reader = reader(dialect.id).ok_or("this engine cannot list its functions")?;
    // A server that will not say its version is not asked for its
    // functions either: Databricks and Snowflake refuse the first statement
    // on a stopped warehouse, and would start it for the next one.
    let version = exec::run_within(backend, reader.version, &LIMITS)?
        .rows
        .first()
        .and_then(|row| row.first())
        .map(text)
        .filter(|version| !version.is_empty());
    if let Some(known) = known
        && known.origin == Origin::Connection
        && known.dialect == dialect.id
        && version.is_some()
        && known.server_version == version
    {
        return Ok(known.clone());
    }
    let mut last_error = String::new();
    for statement in reader.functions {
        match exec::run_within(backend, statement, &LIMITS) {
            Ok(result) => {
                let mut functions = (reader.parse)(&result);
                if !reader.complete {
                    functions.extend(built_in(dialect).functions);
                }
                return Ok(FunctionList::new(dialect.id, version, Origin::Connection, functions));
            }
            Err(error) => last_error = error,
        }
    }
    Err(last_error)
}

fn text(value: &Value) -> String {
    match value {
        Value::Null | Value::Blob(_) => String::new(),
        Value::Integer(n) => n.to_string(),
        Value::Real(r) => r.to_string(),
        Value::Decimal(d) | Value::Text(d) => d.clone(),
    }
}

fn cell(row: &[Value], at: usize) -> String {
    row.get(at).map(text).unwrap_or_default().trim().to_string()
}

/// Split a parameter list on commas outside brackets and quotes.
fn split_list(list: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    for c in list.chars() {
        match c {
            '(' | '[' | '<' => depth += 1,
            ')' | ']' | '>' => depth -= 1,
            ',' if depth == 0 => {
                out.push(current.trim().to_string());
                current.clear();
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    if !current.trim().is_empty() {
        out.push(current.trim().to_string());
    }
    out
}

/// Gather rows into functions, one per name and schema, overloads as
/// further signatures.
fn group(rows: impl Iterator<Item = (Function, Signature)>) -> Vec<Function> {
    let mut out: Vec<Function> = Vec::new();
    for (function, signature) in rows {
        match out
            .iter_mut()
            .rev()
            .find(|f| f.name == function.name && f.schema == function.schema)
        {
            Some(existing) => {
                if !existing.signatures.contains(&signature) {
                    existing.signatures.push(signature);
                }
                if existing.description.is_empty() {
                    existing.description = function.description;
                }
            }
            None => {
                let mut function = function;
                function.signatures = vec![signature];
                out.push(function);
            }
        }
    }
    out
}

/// Types only the server's own machinery passes around: functions taking
/// or returning them cannot be called from a query.
const INTERNAL_TYPES: &[&str] = &[
    "internal",
    "cstring",
    "trigger",
    "event_trigger",
    "language_handler",
    "fdw_handler",
    "index_am_handler",
    "table_am_handler",
    "tsm_handler",
];

fn parse_postgres(result: &ResultSet) -> Vec<Function> {
    let rows = result.rows.iter().filter_map(|row| {
        let schema = cell(row, 0);
        let arguments = cell(row, 2);
        let returns = cell(row, 3);
        let internal = INTERNAL_TYPES
            .iter()
            .any(|t| returns == *t || arguments.split([' ', ',']).any(|word| word == *t));
        if internal {
            return None;
        }
        let user_defined = !matches!(schema.as_str(), "pg_catalog" | "information_schema");
        let kind = match cell(row, 4).as_str() {
            "a" => FunctionKind::Aggregate,
            "w" => FunctionKind::Window,
            _ if returns.starts_with("SETOF") || returns.starts_with("TABLE") => FunctionKind::Table,
            _ => FunctionKind::Scalar,
        };
        Some((
            Function {
                name: cell(row, 1),
                schema: user_defined.then_some(schema),
                kind,
                signatures: Vec::new(),
                description: cell(row, 5),
                user_defined,
            },
            Signature {
                parameters: split_list(&arguments),
                returns,
            },
        ))
    });
    group(rows)
}

fn parse_duckdb(result: &ResultSet) -> Vec<Function> {
    let rows = result.rows.iter().map(|row| {
        let names = split_list(cell(row, 3).trim_matches(['[', ']']));
        let types = split_list(cell(row, 4).trim_matches(['[', ']']));
        let parameters = names
            .iter()
            .enumerate()
            .map(|(i, name)| match types.get(i) {
                Some(t) if !t.is_empty() && t != "NULL" => format!("{name} {t}"),
                _ => name.clone(),
            })
            .collect();
        let kind = match cell(row, 2).as_str() {
            "aggregate" => FunctionKind::Aggregate,
            "table" | "table_macro" => FunctionKind::Table,
            "macro" => FunctionKind::Macro,
            _ => FunctionKind::Scalar,
        };
        let internal = matches!(cell(row, 7).to_ascii_lowercase().as_str(), "true" | "1");
        let schema = cell(row, 0);
        (
            Function {
                name: cell(row, 1),
                schema: (!internal && !schema.is_empty() && schema != "main").then_some(schema),
                kind,
                signatures: Vec::new(),
                description: cell(row, 6),
                user_defined: !internal,
            },
            Signature {
                parameters,
                returns: cell(row, 5),
            },
        )
    });
    group(rows)
}

fn parse_sqlite(result: &ResultSet) -> Vec<Function> {
    let rows = result.rows.iter().map(|row| {
        let count: i64 = cell(row, 2).parse().unwrap_or(-1);
        let parameters = if count < 0 {
            vec!["...".to_string()]
        } else {
            (1..=count).map(|i| format!("arg{i}")).collect()
        };
        let kind = match cell(row, 1).as_str() {
            "a" => FunctionKind::Aggregate,
            "w" => FunctionKind::Window,
            _ => FunctionKind::Scalar,
        };
        (
            Function {
                name: cell(row, 0),
                schema: None,
                kind,
                signatures: Vec::new(),
                description: String::new(),
                user_defined: false,
            },
            Signature {
                parameters,
                returns: String::new(),
            },
        )
    });
    let mut functions = group(rows);
    // SQLite gives no descriptions; borrow the built-in ones.
    let built_in = from_entries(builtin::SQLITE)
        .into_iter()
        .chain(from_entries(builtin::STANDARD));
    for known in built_in {
        if let Some(function) = functions.iter_mut().find(|f| f.name.eq_ignore_ascii_case(&known.name)) {
            function.description = known.description;
            function.signatures.insert(0, known.signatures[0].clone());
        }
    }
    functions
}

fn parse_clickhouse(result: &ResultSet) -> Vec<Function> {
    let rows = result.rows.iter().map(|row| {
        let user_defined = cell(row, 2).contains("UserDefined");
        let syntax = cell(row, 3);
        // A SQL user-defined function has no syntax line; its parameters
        // are in the lambda it was created with.
        let parameters = clickhouse_parameters(&syntax)
            .or_else(|| lambda_parameters(&cell(row, 7)))
            .unwrap_or_default();
        (
            Function {
                name: cell(row, 0),
                schema: None,
                kind: if cell(row, 1) == "1" {
                    FunctionKind::Aggregate
                } else {
                    FunctionKind::Scalar
                },
                signatures: Vec::new(),
                description: first_paragraph(&cell(row, 6)),
                user_defined,
            },
            Signature {
                parameters,
                returns: first_paragraph(&cell(row, 5)),
            },
        )
    });
    group(rows)
}

/// The parameters in ClickHouse's syntax line: `toStartOfDay(value[,
/// timezone])` gives `value, timezone`; a parametric aggregate's
/// `quantile(level)(expr)` gives `level, expr`.
fn clickhouse_parameters(syntax: &str) -> Option<Vec<String>> {
    let (_, rest) = syntax.split_once('(')?;
    let mut parameters = Vec::new();
    for group in rest.split(")(") {
        let plain: String = group
            .trim_end_matches(')')
            .chars()
            .filter(|c| !matches!(c, '[' | ']'))
            .collect();
        parameters.extend(split_list(&plain).into_iter().filter(|p| !p.is_empty()));
    }
    Some(parameters)
}

/// The parameters of `CREATE FUNCTION f AS (a, b) -> ...` (or `AS a ->`).
fn lambda_parameters(create_query: &str) -> Option<Vec<String>> {
    let (_, lambda) = create_query.split_once(" AS ")?;
    let (parameters, _) = lambda.split_once("->")?;
    let parameters = parameters.trim();
    let parameters = parameters
        .strip_prefix('(')
        .and_then(|p| p.strip_suffix(')'))
        .unwrap_or(parameters);
    Some(split_list(parameters))
}

/// MySQL's and SQL Server's user-defined functions: schema, name, return
/// type, comment, parameters.
fn parse_user_functions(result: &ResultSet) -> Vec<Function> {
    let rows = result.rows.iter().map(|row| {
        (
            Function {
                name: cell(row, 1),
                schema: Some(cell(row, 0)),
                kind: FunctionKind::Scalar,
                signatures: Vec::new(),
                description: cell(row, 3),
                user_defined: true,
            },
            Signature {
                parameters: split_list(&cell(row, 4)),
                returns: cell(row, 2),
            },
        )
    });
    group(rows)
}

fn first_paragraph(text: &str) -> String {
    text.split("\n\n").next().unwrap_or("").trim().to_string()
}

// ---------------------------------------------------------------------------
// Storage beside the catalog cache
// ---------------------------------------------------------------------------

/// Where a connection's function list is kept: beside its catalog cache,
/// `functions-work.json` next to `catalog-work.json`.
fn stored_path(catalog: &Path) -> PathBuf {
    let name = catalog.file_name().and_then(|n| n.to_str()).unwrap_or("catalog.json");
    let stored = match name.strip_prefix("catalog-") {
        Some(rest) => format!("functions-{rest}"),
        None => format!("functions-{name}"),
    };
    catalog.with_file_name(stored)
}

/// The list stored for the connection whose catalog cache is `catalog`.
pub fn stored(catalog: Option<&Path>) -> Option<FunctionList> {
    let text = std::fs::read_to_string(stored_path(catalog?)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Keep `list` beside the catalog cache, if the connection has one. Like
/// the cache, this is a convenience: failing to write it changes nothing.
pub fn store(catalog: Option<&Path>, list: &FunctionList) {
    let Some(catalog) = catalog else { return };
    let path = stored_path(catalog);
    if let Ok(text) = serde_json::to_string(list) {
        let draft = path.with_extension("json.tmp");
        if std::fs::write(&draft, text).is_ok() {
            let _ = std::fs::rename(&draft, &path);
        }
    }
}

/// Each dialect's built-in list, made the first time it is needed.
type BuiltInLists = Mutex<Vec<(&'static str, Arc<FunctionList>)>>;

/// The built-in list of a dialect, made once.
pub fn built_in_shared(dialect: &'static Dialect) -> Arc<FunctionList> {
    static LISTS: OnceLock<BuiltInLists> = OnceLock::new();
    let lists = LISTS.get_or_init(Default::default);
    let mut lists = lists.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((_, list)) = lists.iter().find(|(id, _)| *id == dialect.id) {
        return Arc::clone(list);
    }
    let list = Arc::new(built_in(dialect));
    lists.push((dialect.id, Arc::clone(&list)));
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::dialect;

    fn row(cells: &[&str]) -> Vec<Value> {
        cells.iter().map(|c| Value::Text(c.to_string())).collect()
    }

    #[test]
    fn every_fixed_statement_passes_the_guard() {
        for id in [
            "postgres",
            "duckdb",
            "sqlite",
            "clickhouse",
            "mysql",
            "tsql",
            "oracle",
            "db2",
            "hana",
            "teradata",
            "firebird",
            "snowflake",
            "spark",
            "trino",
            "googlesql",
            "redshift",
        ] {
            let reader = reader(id).unwrap();
            for statement in std::iter::once(&reader.version).chain(reader.functions) {
                let verdict = crate::guard::classify(statement);
                assert!(verdict.allowed_read_only(), "{id}: {statement}\n{verdict:?}");
            }
        }
    }

    #[test]
    fn postgres_rows_group_overloads_and_skip_internal_functions() {
        let result = ResultSet {
            rows: vec![
                row(&["pg_catalog", "round", "numeric", "numeric", "f", "round to integer"]),
                row(&["pg_catalog", "round", "numeric, integer", "numeric", "f", ""]),
                row(&["pg_catalog", "int4in", "cstring", "integer", "f", ""]),
                row(&["public", "tax", "amount numeric", "numeric", "f", "VAT"]),
                row(&["pg_catalog", "count", "\"any\"", "bigint", "a", ""]),
            ],
            ..ResultSet::default()
        };
        let functions = parse_postgres(&result);
        let names: Vec<&str> = functions.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["round", "tax", "count"]);
        assert_eq!(functions[0].signatures.len(), 2);
        assert_eq!(functions[0].description, "round to integer");
        assert_eq!(functions[1].schema.as_deref(), Some("public"));
        assert!(functions[1].user_defined);
        assert_eq!(functions[2].kind, FunctionKind::Aggregate);
    }

    #[test]
    fn duckdb_lists_pair_names_with_types() {
        let result = ResultSet {
            rows: vec![row(&[
                "main",
                "round",
                "scalar",
                "[x, precision]",
                "[DECIMAL(18,3), INTEGER]",
                "DECIMAL",
                "Rounds x",
                "true",
            ])],
            ..ResultSet::default()
        };
        let functions = parse_duckdb(&result);
        assert_eq!(
            functions[0].signatures[0].parameters,
            ["x DECIMAL(18,3)", "precision INTEGER"]
        );
        assert!(!functions[0].user_defined);
    }

    #[test]
    fn built_in_lists_put_dialect_functions_beside_standard_ones() {
        let list = built_in(dialect::by_name("tsql").unwrap());
        assert_eq!(list.find("GETDATE").len(), 1);
        assert_eq!(list.find("count").len(), 1);
        assert!(built_in(dialect::by_name("cypher").unwrap()).functions.is_empty());
    }

    /// A PostgreSQL stand-in that counts the statements it is sent.
    struct Counting {
        version: &'static str,
        sent: usize,
    }

    impl Backend for Counting {
        fn label(&self) -> String {
            "counting".into()
        }
        fn children(&mut self, _: &[String]) -> crate::backend::Result<Vec<crate::backend::CatalogNode>> {
            Ok(Vec::new())
        }
        fn relation_sql(&self, _: &[String]) -> Option<String> {
            None
        }
        fn query(&mut self, sql: &str, _: &Limits) -> crate::backend::Result<ResultSet> {
            self.sent += 1;
            let rows = if sql == POSTGRES_READER.version {
                vec![row(&[self.version])]
            } else {
                vec![row(&["public", "tax", "amount numeric", "numeric", "f", ""])]
            };
            Ok(ResultSet {
                rows,
                ..ResultSet::default()
            })
        }
        fn canceller(&self) -> crate::backend::Cancel {
            Box::new(|| {})
        }
    }

    #[test]
    fn a_list_is_read_once_per_server_version() {
        let postgres = dialect::by_name("postgres").unwrap();
        let mut backend = Counting {
            version: "PostgreSQL 17.1",
            sent: 0,
        };
        let first = read_live(&mut backend, postgres, None).unwrap();
        assert_eq!(backend.sent, 2);
        assert_eq!(first.server_version.as_deref(), Some("PostgreSQL 17.1"));
        // The same version: only the version is asked for.
        let again = read_live(&mut backend, postgres, Some(&first)).unwrap();
        assert_eq!(backend.sent, 3);
        assert_eq!(again, first);
        // A new version reads the list again.
        backend.version = "PostgreSQL 18.0";
        let upgraded = read_live(&mut backend, postgres, Some(&first)).unwrap();
        assert_eq!(backend.sent, 5);
        assert_eq!(upgraded.server_version.as_deref(), Some("PostgreSQL 18.0"));
    }

    #[test]
    fn clickhouse_syntax_lines_give_optional_and_parametric_parameters() {
        assert_eq!(
            clickhouse_parameters("toStartOfDay(value[, timezone])").unwrap(),
            ["value", "timezone"]
        );
        assert_eq!(
            clickhouse_parameters("quantile(level)(expr)").unwrap(),
            ["level", "expr"]
        );
        assert_eq!(clickhouse_parameters("now()").unwrap(), Vec::<String>::new());
        assert!(clickhouse_parameters("").is_none());
    }

    /// A Databricks stand-in whose warehouse is stopped: it refuses the
    /// first statement and would start the warehouse for the next one.
    struct Stopped {
        sent: usize,
    }

    impl Backend for Stopped {
        fn label(&self) -> String {
            "stopped".into()
        }
        fn children(&mut self, _: &[String]) -> crate::backend::Result<Vec<crate::backend::CatalogNode>> {
            Ok(Vec::new())
        }
        fn relation_sql(&self, _: &[String]) -> Option<String> {
            None
        }
        fn query(&mut self, _: &str, _: &Limits) -> crate::backend::Result<ResultSet> {
            self.sent += 1;
            if self.sent == 1 {
                return Err("warehouse \"w\" is stopped. Run again to go ahead.".into());
            }
            Ok(ResultSet::default())
        }
        fn canceller(&self) -> crate::backend::Cancel {
            Box::new(|| {})
        }
    }

    /// A Databricks stand-in answering `DESCRIBE FUNCTION` as Unity
    /// Catalog does.
    struct Describing {
        asked: Vec<String>,
    }

    impl Backend for Describing {
        fn label(&self) -> String {
            "describing".into()
        }
        fn children(&mut self, _: &[String]) -> crate::backend::Result<Vec<crate::backend::CatalogNode>> {
            Ok(Vec::new())
        }
        fn relation_sql(&self, _: &[String]) -> Option<String> {
            None
        }
        fn query(&mut self, sql: &str, _: &Limits) -> crate::backend::Result<ResultSet> {
            self.asked.push(sql.to_string());
            Ok(ResultSet {
                columns: vec!["function_desc".into()],
                rows: [
                    "Function:    main.default.tax",
                    "Type:        SCALAR",
                    "Input:       amount DOUBLE",
                    "             rate   DOUBLE",
                    "Returns:     DOUBLE",
                    "Comment:     Adds VAT",
                ]
                .iter()
                .map(|line| vec![Value::Text(line.to_string())])
                .collect(),
                ..ResultSet::default()
            })
        }
        fn canceller(&self) -> crate::backend::Cancel {
            Box::new(|| {})
        }
    }

    #[test]
    fn a_function_listed_by_name_is_described_once_asked() {
        let mut known = FunctionList::new(
            "spark",
            None,
            Origin::Connection,
            vec![Function {
                name: "tax".into(),
                schema: Some("main.default".into()),
                kind: FunctionKind::Scalar,
                signatures: vec![Signature {
                    parameters: vec!["...".into()],
                    returns: String::new(),
                }],
                description: String::new(),
                user_defined: true,
            }],
        );
        let mut backend = Describing { asked: Vec::new() };
        let described = describe_live(&mut backend, &known, "TAX").unwrap();
        assert_eq!(backend.asked, ["DESCRIBE FUNCTION `main`.`default`.`tax`"]);
        let verdict = crate::guard::classify(&backend.asked[0]);
        assert!(verdict.allowed_read_only(), "{verdict:?}");
        let tax = &described.functions[0];
        assert_eq!(tax.signatures[0].parameters, ["amount DOUBLE", "rate DOUBLE"]);
        assert_eq!(tax.signatures[0].returns, "DOUBLE");
        assert_eq!(tax.description, "Adds VAT");
        // Once described, it is not asked about again.
        known = described;
        assert!(describe_live(&mut backend, &known, "tax").is_none());
        assert_eq!(backend.asked.len(), 1);
    }

    #[test]
    fn a_server_that_refuses_the_version_is_asked_nothing_more() {
        let spark = dialect::by_name("databricks").unwrap();
        let mut backend = Stopped { sent: 0 };
        assert!(read_live(&mut backend, spark, None).is_err());
        assert_eq!(backend.sent, 1, "the warehouse must not be started");
    }

    #[test]
    fn clickhouse_sql_functions_take_their_parameters_from_the_lambda() {
        assert_eq!(
            lambda_parameters("CREATE FUNCTION f AS (a, b) -> a + b").unwrap(),
            ["a", "b"]
        );
        assert_eq!(lambda_parameters("CREATE FUNCTION g AS x -> x * 2").unwrap(), ["x"]);
        assert!(lambda_parameters("").is_none());
    }

    #[test]
    fn stored_lists_sit_beside_the_catalog_cache() {
        assert_eq!(
            stored_path(Path::new("/c/catalog-work.json")),
            Path::new("/c/functions-work.json")
        );
    }
}
