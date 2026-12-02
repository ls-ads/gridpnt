//! How wave L4's engines list their functions: the fixed, read-only
//! statements `read_live` sends, and what their answers mean. (EDIT-008)
//!
//! - Snowflake's `SHOW FUNCTIONS` lists built-ins and user functions with
//!   their argument types and descriptions; `IN ACCOUNT` reaches every
//!   database's, and `SHOW USER FUNCTIONS` is the last resort.
//! - Databricks, Spark and Hive answer `SHOW FUNCTIONS` with names alone.
//!   Impala lists its built-ins with signatures in `_impala_builtins`, and
//!   its users' functions in the current database. Names the built-in
//!   list knows take its signatures and descriptions.
//! - Trino's `SHOW FUNCTIONS` gives argument types, kinds and
//!   descriptions.
//! - BigQuery's built-ins cannot be listed, so its user functions are read
//!   from `INFORMATION_SCHEMA.ROUTINES`, per region, and added to the
//!   built-in list. It has no version to ask for: the date stands in, so
//!   user functions are read again at most once a day.
//! - Redshift's user functions come from `svv_redshift_functions`, or
//!   from `pg_proc` as PostgreSQL's do, with the functions Redshift 8's
//!   catalog has; its built-ins stay the built-in list's, as `pg_proc`
//!   also holds PostgreSQL functions Redshift cannot run.

use super::{Function, FunctionKind, Reader, Reads, Server, Signature, builtin, cell, from_entries, group, split_list};
use crate::backend::ResultSet;

pub(super) const SNOWFLAKE_READER: Reader = Reader {
    version: "SELECT CURRENT_VERSION()",
    functions: Reads::FirstOf(&["SHOW FUNCTIONS IN ACCOUNT", "SHOW FUNCTIONS", "SHOW USER FUNCTIONS"]),
    parse: parse_snowflake,
    complete: true,
};

pub(super) const SPARK_READER: Reader = Reader {
    version: "SELECT version()",
    functions: Reads::Each(spark_reads),
    parse: parse_spark,
    complete: true,
};

/// Databricks, Spark and Hive name every function in `SHOW FUNCTIONS`.
/// Impala keeps its built-ins, with their signatures, in a database of
/// their own, and its users' functions in the current database, with
/// aggregate and analytic functions listed apart: each is read. Impala
/// says what it is in its version (`impalad version 4.4.1-RELEASE ...`), so
/// no other engine is sent a statement that would only fail there.
fn spark_reads(server: &Server<'_>) -> Vec<String> {
    let impala = server
        .version
        .is_some_and(|version| version.to_ascii_lowercase().contains("impalad"));
    let statements: &[&str] = if impala {
        &[
            "SHOW FUNCTIONS IN _impala_builtins",
            "SHOW AGGREGATE FUNCTIONS IN _impala_builtins",
            "SHOW ANALYTIC FUNCTIONS IN _impala_builtins",
            "SHOW FUNCTIONS",
            "SHOW AGGREGATE FUNCTIONS",
        ]
    } else {
        &["SHOW FUNCTIONS"]
    };
    statements.iter().map(|statement| statement.to_string()).collect()
}

pub(super) const TRINO_READER: Reader = Reader {
    version: "SELECT version()",
    functions: Reads::FirstOf(&["SHOW FUNCTIONS"]),
    parse: parse_trino,
    complete: true,
};

pub(super) const GOOGLESQL_READER: Reader = Reader {
    version: "SELECT CAST(CURRENT_DATE() AS STRING)",
    functions: Reads::Each(googlesql_reads),
    parse: parse_googlesql,
    complete: false,
};

/// A project's routines are listed per region, and one query reads one
/// region's: the connection's own `location` when it names one (a query
/// there cannot read another region), otherwise both multi-regions, which
/// hold most datasets.
fn googlesql_reads(server: &Server<'_>) -> Vec<String> {
    let regions = match server.location.and_then(region_name) {
        Some(region) => vec![region],
        None => vec!["us".to_string(), "eu".to_string()],
    };
    regions
        .iter()
        .map(|region| {
            format!(
                "SELECT routine_schema, routine_name, routine_type, data_type, ddl \
                 FROM `region-{region}`.INFORMATION_SCHEMA.ROUTINES WHERE routine_type != 'PROCEDURE' \
                 ORDER BY routine_name"
            )
        })
        .collect()
}

/// A BigQuery location as a region qualifier writes it (`EU` as `eu`,
/// `us-central1` as it is), or `None` when it is not a plain location
/// name: nothing but letters, digits and hyphens reaches a statement.
fn region_name(location: &str) -> Option<String> {
    let region = location.trim().to_ascii_lowercase();
    let plain = region.starts_with(|c: char| c.is_ascii_lowercase())
        && region.len() <= 40
        && region
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    plain.then_some(region)
}

pub(super) const REDSHIFT_READER: Reader = Reader {
    version: "SELECT version()",
    functions: Reads::FirstOf(&[
        "SELECT schema_name, function_name, argument_type, result_type, function_type, '' \
         FROM svv_redshift_functions WHERE database_name = current_database() \
         AND schema_name NOT IN ('pg_catalog', 'information_schema') ORDER BY function_name",
        // Redshift's catalog is PostgreSQL 8's: no pg_get_function_arguments
        // and no prokind.
        "SELECT n.nspname, p.proname, oidvectortypes(p.proargtypes), format_type(p.prorettype, NULL), \
         CASE WHEN p.proisagg THEN 'a' ELSE 'f' END, '' \
         FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
         WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') ORDER BY 2, 1",
    ]),
    parse: parse_redshift,
    complete: false,
};

/// Whether `function` is known by name alone, as `bare` makes it.
pub(super) fn undescribed(function: &Function) -> bool {
    function.description.is_empty()
        && !function.signatures.is_empty()
        && function.signatures.iter().all(|s| s.parameters == ["..."])
}

/// `DESCRIBE FUNCTION` for `function`, each part of its name in backticks
/// (doubled inside), so the name the server listed is all it can say.
pub(super) fn describe_statement(function: &Function) -> String {
    let parts = function
        .schema
        .iter()
        .flat_map(|schema| schema.split('.'))
        .chain([function.name.as_str()])
        .map(|part| format!("`{}`", part.replace('`', "``")))
        .collect::<Vec<_>>();
    format!("DESCRIBE FUNCTION {}", parts.join("."))
}

/// The signature and description in a `DESCRIBE FUNCTION` answer, one line
/// a row: Spark's `Usage: f(a, b) - Does this.`, Hive's `f(a, b) - Does
/// this.`, or Unity Catalog's `Input:`, `Returns:` and `Comment:`.
pub(super) fn parse_described(result: &ResultSet) -> Option<(Vec<Signature>, String)> {
    let lines: Vec<String> = result.rows.iter().map(|row| cell_raw(row)).collect();
    let mut parameters: Vec<String> = Vec::new();
    let mut returns = String::new();
    let mut description = String::new();
    let mut usage: Option<String> = None;
    let mut in_input = false;
    for line in &lines {
        let (label, rest) = match line.split_once(':') {
            Some((label, rest)) if !label.trim().is_empty() && !label.contains(['(', ' ']) => {
                (label.trim(), rest.trim())
            }
            _ => ("", line.trim()),
        };
        match label.to_ascii_lowercase().as_str() {
            "usage" => {
                usage = Some(rest.to_string());
                in_input = false;
            }
            "input" => {
                in_input = true;
                if !rest.is_empty() {
                    parameters.push(squeeze(rest));
                }
            }
            "returns" | "return type" => {
                returns = rest.to_string();
                in_input = false;
            }
            "comment" => {
                description = rest.to_string();
                in_input = false;
            }
            "" if in_input && !rest.is_empty() => parameters.push(squeeze(rest)),
            "" if usage.is_none() && rest.contains('(') && rest.contains(" - ") => usage = Some(rest.to_string()),
            _ => in_input = false,
        }
    }
    if let Some(usage) = usage.filter(|u| !u.eq_ignore_ascii_case("N/A.") && !u.eq_ignore_ascii_case("N/A")) {
        let (signature, said) = usage.split_once(" - ").unwrap_or((usage.as_str(), ""));
        if let Some((_, rest)) = signature.split_once('(') {
            parameters = split_list(rest.rsplit_once(')').map_or(rest, |(inside, _)| inside));
        }
        if description.is_empty() {
            description = first_sentence(said);
        }
    }
    if parameters.is_empty() && returns.is_empty() && description.is_empty() {
        return None;
    }
    Some((vec![Signature { parameters, returns }], description))
}

/// A row's first cell as it is, spaces kept.
fn cell_raw(row: &[crate::backend::Value]) -> String {
    match row.first() {
        Some(crate::backend::Value::Text(text)) => text.clone(),
        _ => String::new(),
    }
}

/// `rate   DOUBLE` as `rate DOUBLE`.
fn squeeze(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn first_sentence(text: &str) -> String {
    let text = text.trim();
    match text.find(". ") {
        Some(end) => text[..=end].to_string(),
        None => text.to_string(),
    }
}

/// The index of the column called `name`, in any case.
fn column(result: &ResultSet, name: &str) -> Option<usize> {
    result.columns.iter().position(|c| c.eq_ignore_ascii_case(name))
}

/// The cell of `row` in the column called `name`, or empty.
fn named(result: &ResultSet, row: &[crate::backend::Value], name: &str) -> String {
    column(result, name).map(|at| cell(row, at)).unwrap_or_default()
}

/// Whether `name` is a function's name rather than an operator or a
/// keyword listed with the functions (Spark lists `!=`, `and`, `case`).
fn is_function_name(name: &str) -> bool {
    let plain = name
        .split('.')
        .all(|part| part.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_'))
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
    let keyword = ["and", "or", "not", "in", "like", "between", "case", "div", "when", "is"]
        .iter()
        .any(|k| name.eq_ignore_ascii_case(k));
    plain && !keyword
}

/// The built-in list's entries for `name`, if it has any.
fn known(list: &[Function], name: &str) -> Vec<Function> {
    list.iter()
        .filter(|f| f.name.eq_ignore_ascii_case(name))
        .cloned()
        .collect()
}

/// A function the server lists but nothing describes: its name, and a
/// signature saying it takes arguments.
fn bare(name: &str, schema: Option<String>, user_defined: bool) -> Function {
    Function {
        name: name.to_string(),
        schema,
        kind: FunctionKind::Scalar,
        signatures: vec![Signature {
            parameters: vec!["...".into()],
            returns: String::new(),
        }],
        description: String::new(),
        user_defined,
    }
}

/// `NAME(T1, T2) RETURN T` as Snowflake's `arguments` column writes it:
/// the argument types and the return type.
fn snowflake_arguments(text: &str) -> (Vec<String>, String) {
    let Some(open) = text.find('(') else {
        return (Vec::new(), String::new());
    };
    let mut depth = 0usize;
    let mut close = text.len();
    for (at, c) in text[open..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    close = open + at;
                    break;
                }
            }
            _ => {}
        }
    }
    let inside = &text[open + 1..close.max(open + 1)];
    let returns = text[close.min(text.len())..]
        .split_once("RETURN ")
        .map(|(_, t)| t.trim().to_string())
        .unwrap_or_default();
    (split_list(inside), returns)
}

fn parse_snowflake(result: &ResultSet) -> Vec<Function> {
    let built_in = from_entries(builtin::extras("snowflake"));
    let mut any_built_in = false;
    let mut described: Vec<String> = Vec::new();
    let rows = result.rows.iter().filter_map(|row| {
        let name = named(result, row, "name");
        if name.is_empty() {
            return None;
        }
        let yes = |column: &str| named(result, row, column).eq_ignore_ascii_case("Y");
        let is_built_in = yes("is_builtin");
        any_built_in |= is_built_in;
        let kind = if yes("is_table_function") {
            FunctionKind::Table
        } else if yes("is_aggregate") {
            FunctionKind::Aggregate
        } else {
            FunctionKind::Scalar
        };
        let (parameters, returns) = snowflake_arguments(&named(result, row, "arguments"));
        let schema = (!is_built_in).then(|| {
            let catalog = named(result, row, "catalog_name");
            let schema = named(result, row, "schema_name");
            [catalog, schema]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(".")
        });
        // A built-in the built-in list describes keeps that description
        // and its named parameters.
        if is_built_in && !known(&built_in, &name).is_empty() {
            described.push(name.to_lowercase());
            return None;
        }
        Some((
            Function {
                name: if is_built_in { name.to_lowercase() } else { name },
                schema: schema.filter(|s| !s.is_empty()),
                kind,
                signatures: Vec::new(),
                description: named(result, row, "description"),
                user_defined: !is_built_in,
            },
            Signature { parameters, returns },
        ))
    });
    let mut functions = group(rows);
    described.sort();
    described.dedup();
    for name in &described {
        functions.extend(known(&built_in, name));
    }
    // `SHOW USER FUNCTIONS` lists no built-in: the built-in list stands in.
    if !any_built_in && let Some(dialect) = crate::lsp::dialect::by_name("snowflake") {
        functions.extend(super::built_in(dialect).functions);
    }
    functions
}

fn parse_spark(result: &ResultSet) -> Vec<Function> {
    // Impala's `SHOW FUNCTIONS`: return type and signature (`abs(BIGINT)`).
    if column(result, "signature").is_some() {
        return parse_impala(result);
    }
    let built_in = from_entries(builtin::extras("spark"));
    let mut out: Vec<Function> = Vec::new();
    for row in &result.rows {
        let name = cell(row, 0);
        if !is_function_name(&name) {
            continue;
        }
        // A user function is listed qualified: `main.default.tax`.
        match name.rsplit_once('.') {
            Some((schema, short)) => out.push(bare(short, Some(schema.to_string()), true)),
            None => {
                let found = known(&built_in, &name);
                if found.is_empty() {
                    out.push(bare(&name, None, false));
                } else {
                    out.extend(found);
                }
            }
        }
    }
    out.dedup_by(|a, b| a.name == b.name && a.schema == b.schema && a.signatures == b.signatures);
    out
}

/// Impala's built-ins, and its users' functions, whose binary type says
/// how they were written (`NATIVE`, `JAVA`, `IR`) rather than `BUILTIN`.
fn parse_impala(result: &ResultSet) -> Vec<Function> {
    let built_in = from_entries(builtin::extras("spark"));
    let rows = result.rows.iter().filter_map(|row| {
        let signature = named(result, row, "signature");
        let (name, parameters) = match signature.split_once('(') {
            Some((name, rest)) => (name.trim().to_lowercase(), split_list(rest.trim_end_matches(')'))),
            None => return None,
        };
        if !is_function_name(&name) {
            return None;
        }
        let binary = named(result, row, "binary type");
        let user_defined = !binary.is_empty() && !binary.eq_ignore_ascii_case("BUILTIN");
        // A built-in takes the kind and description the built-in list
        // gives a function of its name.
        let found = if user_defined {
            Vec::new()
        } else {
            known(&built_in, &name)
        };
        let description = found.first().map(|f| f.description.clone()).unwrap_or_default();
        let kind = found.first().map_or(FunctionKind::Scalar, |f| f.kind);
        Some((
            Function {
                name,
                schema: None,
                kind,
                signatures: Vec::new(),
                description,
                user_defined,
            },
            Signature {
                parameters,
                returns: named(result, row, "return type"),
            },
        ))
    });
    group(rows)
}

fn parse_trino(result: &ResultSet) -> Vec<Function> {
    let built_in = from_entries(builtin::extras("trino"));
    let rows = result.rows.iter().filter_map(|row| {
        let name = named(result, row, "function");
        if !is_function_name(&name) {
            return None;
        }
        let types = split_list(&named(result, row, "argument types"));
        // Name the parameters where the built-in list knows a signature of
        // as many: `x bigint` rather than `bigint`.
        let names: Option<Vec<String>> = known(&built_in, &name)
            .into_iter()
            .flat_map(|f| f.signatures)
            .find(|s| s.parameters.len() == types.len() && !s.parameters.iter().any(|p| p.contains("...")))
            .map(|s| s.parameters);
        let parameters = match names {
            Some(names) => names
                .iter()
                .zip(&types)
                .map(|(name, ty)| format!("{} {ty}", crate::lsp::sql::complete::parameter_name(name)))
                .collect(),
            None => types,
        };
        let kind = match named(result, row, "function type").to_ascii_lowercase().as_str() {
            "aggregate" => FunctionKind::Aggregate,
            "window" => FunctionKind::Window,
            "table" => FunctionKind::Table,
            _ => FunctionKind::Scalar,
        };
        Some((
            Function {
                name,
                schema: None,
                kind,
                signatures: Vec::new(),
                description: named(result, row, "description"),
                user_defined: false,
            },
            Signature {
                parameters,
                returns: named(result, row, "return type"),
            },
        ))
    });
    group(rows)
}

/// The parameters of `CREATE ... FUNCTION name(a INT64, b STRING) ...`.
fn ddl_parameters(ddl: &str) -> Vec<String> {
    let upper = ddl.to_ascii_uppercase();
    let Some(after) = upper.find("FUNCTION") else {
        return Vec::new();
    };
    let Some(open) = ddl[after..].find('(').map(|at| after + at) else {
        return Vec::new();
    };
    let mut depth = 0usize;
    for (at, c) in ddl[open..].char_indices() {
        match c {
            '(' | '<' => depth += 1,
            ')' | '>' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return split_list(&ddl[open + 1..open + at]);
                }
            }
            _ => {}
        }
    }
    Vec::new()
}

fn parse_googlesql(result: &ResultSet) -> Vec<Function> {
    let rows = result.rows.iter().map(|row| {
        let kind = match cell(row, 2).to_ascii_uppercase().as_str() {
            "AGGREGATE FUNCTION" => FunctionKind::Aggregate,
            "TABLE FUNCTION" => FunctionKind::Table,
            _ => FunctionKind::Scalar,
        };
        (
            Function {
                name: cell(row, 1),
                schema: Some(cell(row, 0)),
                kind,
                signatures: Vec::new(),
                description: String::new(),
                user_defined: true,
            },
            Signature {
                parameters: ddl_parameters(&cell(row, 4)),
                returns: cell(row, 3),
            },
        )
    });
    group(rows)
}

fn parse_redshift(result: &ResultSet) -> Vec<Function> {
    let rows = result.rows.iter().map(|row| {
        let marker = cell(row, 4).to_ascii_lowercase();
        let kind = if marker == "a" || marker.contains("aggregate") {
            FunctionKind::Aggregate
        } else {
            FunctionKind::Scalar
        };
        (
            Function {
                name: cell(row, 1),
                schema: Some(cell(row, 0)),
                kind,
                signatures: Vec::new(),
                description: cell(row, 5),
                user_defined: true,
            },
            Signature {
                parameters: split_list(&cell(row, 2)),
                returns: cell(row, 3),
            },
        )
    });
    group(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Value;

    fn result(columns: &[&str], rows: &[&[&str]]) -> ResultSet {
        ResultSet {
            columns: columns.iter().map(|c| c.to_string()).collect(),
            rows: rows
                .iter()
                .map(|row| row.iter().map(|c| Value::Text(c.to_string())).collect())
                .collect(),
            ..ResultSet::default()
        }
    }

    #[test]
    fn snowflake_lists_built_ins_and_user_functions_with_their_types() {
        // Recorded from `SHOW FUNCTIONS IN ACCOUNT` (columns trimmed to
        // those read, rows chosen).
        let listed = result(
            &[
                "created_on",
                "name",
                "schema_name",
                "is_builtin",
                "is_aggregate",
                "is_ansi",
                "min_num_arguments",
                "max_num_arguments",
                "arguments",
                "description",
                "catalog_name",
                "is_table_function",
            ],
            &[
                &[
                    "",
                    "ZZ_NOT_KNOWN",
                    "",
                    "Y",
                    "N",
                    "N",
                    "1",
                    "1",
                    "ZZ_NOT_KNOWN(NUMBER) RETURN NUMBER",
                    "A built-in the list lacks",
                    "",
                    "N",
                ],
                &[
                    "",
                    "COUNT_IF",
                    "",
                    "Y",
                    "Y",
                    "N",
                    "1",
                    "1",
                    "COUNT_IF(BOOLEAN) RETURN NUMBER",
                    "counts",
                    "",
                    "N",
                ],
                &[
                    "2024-01-01",
                    "TAX",
                    "PUBLIC",
                    "N",
                    "N",
                    "N",
                    "1",
                    "1",
                    "TAX(NUMBER) RETURN NUMBER",
                    "VAT",
                    "SALES",
                    "N",
                ],
                &[
                    "2024-01-01",
                    "TAX",
                    "PUBLIC",
                    "N",
                    "N",
                    "N",
                    "2",
                    "2",
                    "TAX(NUMBER, VARCHAR) RETURN NUMBER",
                    "",
                    "SALES",
                    "N",
                ],
                &[
                    "",
                    "SPLIT_TO_TABLE",
                    "",
                    "Y",
                    "N",
                    "N",
                    "2",
                    "2",
                    "SPLIT_TO_TABLE(VARCHAR, VARCHAR) RETURN TABLE (SEQ NUMBER)",
                    "",
                    "",
                    "Y",
                ],
            ],
        );
        let functions = parse_snowflake(&listed);
        let tax = functions.iter().find(|f| f.name == "TAX").unwrap();
        assert_eq!(tax.schema.as_deref(), Some("SALES.PUBLIC"));
        assert!(tax.user_defined);
        assert_eq!(tax.signatures.len(), 2);
        assert_eq!(tax.signatures[1].parameters, ["NUMBER", "VARCHAR"]);
        assert_eq!(tax.signatures[0].returns, "NUMBER");
        assert_eq!(tax.description, "VAT");
        let unknown = functions.iter().find(|f| f.name == "zz_not_known").unwrap();
        assert_eq!(unknown.description, "A built-in the list lacks");
        let table = functions
            .iter()
            .find(|f| f.name.eq_ignore_ascii_case("split_to_table"))
            .unwrap();
        assert_eq!(table.kind, FunctionKind::Table);
        // No built-in row from `SHOW USER FUNCTIONS`: the built-in list stands in.
        let user_only = result(
            &[
                "name",
                "schema_name",
                "is_builtin",
                "is_aggregate",
                "arguments",
                "description",
                "catalog_name",
            ],
            &[&["TAX", "PUBLIC", "N", "N", "TAX(NUMBER) RETURN NUMBER", "", "SALES"]],
        );
        let functions = parse_snowflake(&user_only);
        assert!(functions.iter().any(|f| f.name == "TAX"));
        assert!(functions.iter().any(|f| f.name == "count"));
    }

    #[test]
    fn spark_names_take_the_built_in_signatures_and_user_functions_their_schema() {
        // Recorded from Databricks: `SHOW FUNCTIONS` answers with one column.
        let listed = result(
            &["function"],
            &[
                &["!"],
                &["!="],
                &["and"],
                &["count"],
                &["zz_new_builtin"],
                &["main.default.tax"],
                &["spark_catalog.default.slugify"],
            ],
        );
        let functions = parse_spark(&listed);
        let names: Vec<(&str, Option<&str>)> = functions
            .iter()
            .map(|f| (f.name.as_str(), f.schema.as_deref()))
            .collect();
        assert!(names.contains(&("count", None)), "{names:?}");
        assert!(names.contains(&("zz_new_builtin", None)), "{names:?}");
        assert!(names.contains(&("tax", Some("main.default"))), "{names:?}");
        assert!(names.contains(&("slugify", Some("spark_catalog.default"))), "{names:?}");
        assert!(!names.iter().any(|(n, _)| *n == "!" || *n == "and"), "{names:?}");
        let tax = functions.iter().find(|f| f.name == "tax").unwrap();
        assert!(tax.user_defined);
        assert_eq!(tax.signatures[0].parameters, ["..."]);
    }

    #[test]
    fn impala_lists_its_built_ins_with_signatures() {
        // Recorded from `SHOW FUNCTIONS IN _impala_builtins`.
        let listed = result(
            &["return type", "signature", "binary type", "is persistent"],
            &[
                &["BIGINT", "abs(BIGINT)", "BUILTIN", "true"],
                &["DOUBLE", "abs(DOUBLE)", "BUILTIN", "true"],
                &["STRING", "concat_ws(STRING, STRING...)", "BUILTIN", "true"],
            ],
        );
        let functions = parse_spark(&listed);
        let abs = functions.iter().find(|f| f.name == "abs").unwrap();
        assert_eq!(abs.signatures.len(), 2);
        assert_eq!(abs.signatures[0].parameters, ["BIGINT"]);
        assert_eq!(abs.signatures[0].returns, "BIGINT");
        assert!(!abs.user_defined);
        // Recorded from `SHOW FUNCTIONS` in a database with a function a
        // user wrote in C++.
        let listed = result(
            &["return type", "signature", "binary type", "is persistent"],
            &[&["DOUBLE", "add_tax(DOUBLE, DOUBLE)", "NATIVE", "true"]],
        );
        let functions = parse_spark(&listed);
        assert_eq!(functions[0].name, "add_tax");
        assert!(functions[0].user_defined);
        assert_eq!(functions[0].signatures[0].parameters, ["DOUBLE", "DOUBLE"]);
    }

    #[test]
    fn impala_reads_its_built_ins_and_its_users_functions_and_the_others_names_alone() {
        let impala = spark_reads(&Server {
            version: Some("impalad version 4.4.1-RELEASE RELEASE (build 0a1b2c3)"),
            location: None,
        });
        assert!(
            impala.contains(&"SHOW FUNCTIONS IN _impala_builtins".to_string()),
            "{impala:?}"
        );
        assert!(impala.contains(&"SHOW FUNCTIONS".to_string()), "{impala:?}");
        assert!(impala.contains(&"SHOW AGGREGATE FUNCTIONS".to_string()), "{impala:?}");
        // Databricks, Spark and Hive are never sent what only Impala knows.
        for version in [Some("3.5.0 0a1b2c3"), Some("3.1.3 r4df4d75b"), None] {
            let other = spark_reads(&Server {
                version,
                location: None,
            });
            assert_eq!(other, ["SHOW FUNCTIONS"], "{version:?}");
        }
    }

    #[test]
    fn bigquery_reads_the_connections_own_region_or_both_multi_regions() {
        let regions = |location: Option<&str>| -> Vec<String> {
            googlesql_reads(&Server {
                version: Some("2026-12-01"),
                location,
            })
            .iter()
            .map(|statement| statement.split('`').nth(1).unwrap_or_default().to_string())
            .collect()
        };
        assert_eq!(regions(None), ["region-us", "region-eu"]);
        assert_eq!(regions(Some("EU")), ["region-eu"]);
        assert_eq!(regions(Some("US")), ["region-us"]);
        assert_eq!(regions(Some("europe-west2")), ["region-europe-west2"]);
        // A location that is not a plain name never reaches a statement.
        for odd in ["eu`.x; DROP TABLE t; --", "eu' OR '1'='1", "", "1eu", "eu west"] {
            assert_eq!(regions(Some(odd)), ["region-us", "region-eu"], "{odd:?}");
        }
    }

    #[test]
    fn trino_lists_types_kinds_and_descriptions() {
        // Recorded from Trino 4xx's `SHOW FUNCTIONS`.
        let listed = result(
            &[
                "Function",
                "Return Type",
                "Argument Types",
                "Function Type",
                "Deterministic",
                "Description",
            ],
            &[
                &[
                    "approx_distinct",
                    "bigint",
                    "T",
                    "aggregate",
                    "true",
                    "Approximate number of distinct values",
                ],
                &[
                    "zz_pad",
                    "varchar",
                    "varchar, bigint, varchar",
                    "scalar",
                    "true",
                    "Pads",
                ],
                &["rank", "bigint", "", "window", "true", "Rank"],
            ],
        );
        let functions = parse_trino(&listed);
        let distinct = functions.iter().find(|f| f.name == "approx_distinct").unwrap();
        assert_eq!(distinct.kind, FunctionKind::Aggregate);
        assert_eq!(distinct.description, "Approximate number of distinct values");
        let pad = functions.iter().find(|f| f.name == "zz_pad").unwrap();
        assert_eq!(pad.signatures[0].parameters, ["varchar", "bigint", "varchar"]);
        assert_eq!(
            functions.iter().find(|f| f.name == "rank").unwrap().kind,
            FunctionKind::Window
        );
    }

    #[test]
    fn bigquery_reads_user_functions_and_their_parameters_from_the_ddl() {
        // Recorded from `region-us`.INFORMATION_SCHEMA.ROUTINES.
        let listed = result(
            &["routine_schema", "routine_name", "routine_type", "data_type", "ddl"],
            &[
                &[
                    "analytics",
                    "add_tax",
                    "FUNCTION",
                    "FLOAT64",
                    "CREATE FUNCTION `p.analytics.add_tax`(amount FLOAT64, rate STRUCT<a INT64, b INT64>) RETURNS FLOAT64 AS (amount * 1.2)",
                ],
                &[
                    "analytics",
                    "recent",
                    "TABLE FUNCTION",
                    "",
                    "CREATE TABLE FUNCTION `p.analytics.recent`(days INT64) AS SELECT 1",
                ],
            ],
        );
        let functions = parse_googlesql(&listed);
        assert_eq!(functions[0].name, "add_tax");
        assert_eq!(functions[0].schema.as_deref(), Some("analytics"));
        assert_eq!(
            functions[0].signatures[0].parameters,
            ["amount FLOAT64", "rate STRUCT<a INT64, b INT64>"]
        );
        assert_eq!(functions[0].signatures[0].returns, "FLOAT64");
        assert_eq!(functions[1].kind, FunctionKind::Table);
        assert_eq!(functions[1].signatures[0].parameters, ["days INT64"]);
    }

    #[test]
    fn redshift_reads_user_functions_from_either_catalog() {
        // Recorded from `pg_proc` on Redshift Serverless.
        let listed = result(
            &[
                "nspname",
                "proname",
                "oidvectortypes",
                "format_type",
                "case",
                "?column?",
            ],
            &[
                &["public", "f_tax", "numeric, character varying", "numeric", "f", ""],
                &["public", "f_total", "integer", "bigint", "a", ""],
            ],
        );
        let functions = parse_redshift(&listed);
        assert_eq!(functions[0].signatures[0].parameters, ["numeric", "character varying"]);
        assert_eq!(functions[1].kind, FunctionKind::Aggregate);
        assert!(
            functions
                .iter()
                .all(|f| f.user_defined && f.schema.as_deref() == Some("public"))
        );
    }

    #[test]
    fn describe_answers_of_spark_and_hive_give_a_signature() {
        // Recorded from Spark 3.5's `DESCRIBE FUNCTION date_add`.
        let spark = result(
            &["function_desc"],
            &[
                &["Function: date_add"],
                &["Class: org.apache.spark.sql.catalyst.expressions.DateAdd"],
                &[
                    "Usage: date_add(start_date, num_days) - Returns the date that is `num_days` after `start_date`. Since 1.5.0.",
                ],
            ],
        );
        let (signatures, description) = parse_described(&spark).unwrap();
        assert_eq!(signatures[0].parameters, ["start_date", "num_days"]);
        assert_eq!(description, "Returns the date that is `num_days` after `start_date`.");
        // Recorded from Hive 3's `DESCRIBE FUNCTION abs`.
        let hive = result(&["tab_name"], &[&["abs(x) - returns the absolute value of x"]]);
        let (signatures, description) = parse_described(&hive).unwrap();
        assert_eq!(signatures[0].parameters, ["x"]);
        assert_eq!(description, "returns the absolute value of x");
        // A function with nothing to say.
        let none = result(&["function_desc"], &[&["Function: f"], &["Usage: N/A."]]);
        assert!(parse_described(&none).is_none());
        let function = bare("odd`name", Some("main.default".into()), true);
        assert_eq!(
            describe_statement(&function),
            "DESCRIBE FUNCTION `main`.`default`.`odd``name`"
        );
        // Whatever name the server listed, the statement stays read-only.
        for name in ["date_add", "odd`name", "f`; DROP TABLE t; --", "a.b"] {
            let statement = describe_statement(&bare(name, Some("main.default".into()), true));
            let verdict = crate::guard::classify(&statement);
            assert!(verdict.allowed_read_only(), "{statement}\n{verdict:?}");
        }
    }

    #[test]
    fn the_built_in_lists_are_well_formed() {
        for (id, at_least) in [
            ("snowflake", 300),
            ("googlesql", 300),
            ("spark", 400),
            ("trino", 250),
            ("redshift", 180),
            ("clickhouse", 300),
        ] {
            let entries = builtin::extras(id);
            assert!(entries.len() >= at_least, "{id}: {} entries", entries.len());
            let mut seen = std::collections::HashSet::new();
            for (name, _, parameters, _, description) in entries {
                assert!(!name.is_empty() && name.trim() == *name, "{id}: {name:?}");
                assert!(
                    seen.insert((name.to_lowercase(), parameters.to_string())),
                    "{id}: {name}({parameters}) twice"
                );
                assert!(description.ends_with('.'), "{id}: {name}: {description:?}");
                assert!(
                    split_list(parameters).iter().all(|p| !p.is_empty()),
                    "{id}: {name}: {parameters:?}"
                );
            }
        }
    }

    #[test]
    fn snowflake_argument_lists_split_types_from_the_return_type() {
        assert_eq!(
            snowflake_arguments("ROUND(NUMBER, NUMBER) RETURN NUMBER"),
            (vec!["NUMBER".to_string(), "NUMBER".to_string()], "NUMBER".to_string())
        );
        assert_eq!(
            snowflake_arguments("CURRENT_DATE() RETURN DATE").0,
            Vec::<String>::new()
        );
        assert_eq!(snowflake_arguments("").1, "");
    }
}
