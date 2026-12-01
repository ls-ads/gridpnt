//! How the stores with a SQL of their own, and the SQL-like languages,
//! list their functions: one fixed read each, which passes the
//! connection's guard like any other. (EDIT-008)
//!
//! - Druid (27 and later) lists every function in
//!   `INFORMATION_SCHEMA.ROUTINES`, and QuestDB in `functions()`.
//! - DataFusion (InfluxDB 3) lists every function with `SHOW FUNCTIONS`.
//! - TDengine, Couchbase and Cassandra list only the functions users
//!   created; theirs are added to the built-in list.
//!
//! Pinot, Dremio, Cosmos DB, DynamoDB, InfluxQL, Salesforce, Solr and
//! OpenSearch cannot list theirs in a query, so the built-in lists answer.
//! Results are read by column name, as engines differ in what else they
//! return.

use super::{Function, FunctionKind, Reader, Signature, cell, group, split_list};
use crate::backend::ResultSet;

const DRUID: Reader = Reader {
    version: "SELECT \"version\" FROM sys.servers LIMIT 1",
    functions: &[
        "SELECT ROUTINE_NAME, IS_AGGREGATOR, SIGNATURES FROM INFORMATION_SCHEMA.ROUTINES ORDER BY ROUTINE_NAME",
    ],
    parse: parse_druid,
    complete: true,
};

const QUESTDB: Reader = Reader {
    version: "SELECT build()",
    functions: &[
        "SELECT name, signature_translated, type FROM functions() ORDER BY name",
        "SELECT name, signature, type FROM functions() ORDER BY name",
    ],
    parse: parse_questdb,
    complete: true,
};

const TDENGINE: Reader = Reader {
    version: "SELECT SERVER_VERSION()",
    functions: &["SELECT name, aggregate, output_type FROM information_schema.ins_functions"],
    parse: parse_tdengine,
    complete: false,
};

const SQLPP: Reader = Reader {
    version: "SELECT RAW ds_version()",
    functions: &[
        "SELECT f.`identity`.`name` AS name, f.`identity`.`bucket` AS bucket_name, \
         f.`identity`.`scope` AS scope_name, f.`definition`.`parameters` AS parameters \
         FROM system:functions AS f",
    ],
    parse: parse_sqlpp,
    complete: false,
};

const CQL: Reader = Reader {
    version: "SELECT release_version FROM system.local",
    functions: &[
        "SELECT keyspace_name, function_name, argument_names, argument_types, return_type FROM system_schema.functions",
    ],
    parse: parse_cql,
    complete: false,
};

const DATAFUSION: Reader = Reader {
    version: "SELECT version()",
    functions: &[
        "SHOW FUNCTIONS",
        "SELECT routine_name, function_type, data_type, description FROM information_schema.routines",
    ],
    parse: parse_datafusion,
    complete: true,
};

/// The reader of a dialect of these, if its engine can list functions.
pub(super) fn reader(dialect: &str) -> Option<&'static Reader> {
    match dialect {
        "druid" => Some(&DRUID),
        "questdb" => Some(&QUESTDB),
        "tdengine" => Some(&TDENGINE),
        "sqlpp" => Some(&SQLPP),
        "cql" => Some(&CQL),
        "datafusion" => Some(&DATAFUSION),
        _ => None,
    }
}

/// The dialects above, for the test that each passes its guard.
#[cfg(test)]
pub(super) const DIALECTS: &[&str] = &["druid", "questdb", "tdengine", "sqlpp", "cql", "datafusion"];

/// The cell of `row` under the first of `names` the result has.
fn named(result: &ResultSet, row: &[crate::backend::Value], names: &[&str]) -> String {
    names
        .iter()
        .find_map(|name| result.columns.iter().position(|c| c.eq_ignore_ascii_case(name)))
        .map(|at| cell(row, at))
        .unwrap_or_default()
}

fn function(name: String, kind: FunctionKind, schema: Option<String>, user_defined: bool) -> Function {
    Function {
        name,
        schema,
        kind,
        signatures: Vec::new(),
        description: String::new(),
        user_defined,
    }
}

/// The parameters of a signature written `NAME(a, b)` or `name(<TYPE>)`.
fn parameters_of(signature: &str) -> Vec<String> {
    let Some(open) = signature.find('(') else {
        return Vec::new();
    };
    let close = signature.rfind(')').unwrap_or(signature.len());
    if close <= open {
        return Vec::new();
    }
    split_list(&signature[open + 1..close])
        .into_iter()
        .map(|p| p.trim_matches(['<', '>', '[', ']']).trim().to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

/// Druid: `SIGNATURES` holds each signature quoted, one a line:
/// `'TIME_FLOOR(<TIMESTAMP>, <CHARACTER>)'`.
fn parse_druid(result: &ResultSet) -> Vec<Function> {
    let rows = result.rows.iter().flat_map(|row| {
        let name = named(result, row, &["ROUTINE_NAME"]);
        let aggregate = named(result, row, &["IS_AGGREGATOR"]).eq_ignore_ascii_case("YES");
        let kind = if aggregate {
            FunctionKind::Aggregate
        } else {
            FunctionKind::Scalar
        };
        let signatures: Vec<String> = named(result, row, &["SIGNATURES"])
            .lines()
            .map(|line| line.trim().trim_matches('\'').to_string())
            .filter(|line| !line.is_empty())
            .collect();
        let signatures = if signatures.is_empty() {
            vec![String::new()]
        } else {
            signatures
        };
        signatures.into_iter().map(move |signature| {
            (
                function(name.clone(), kind, None, false),
                Signature {
                    parameters: parameters_of(&signature),
                    returns: String::new(),
                },
            )
        })
    });
    group(rows.filter(|(f, _)| !f.name.is_empty()))
}

/// QuestDB: `abs(int)` or `abs(I)`, and what kind of function it is.
fn parse_questdb(result: &ResultSet) -> Vec<Function> {
    let rows = result.rows.iter().map(|row| {
        let kind = match named(result, row, &["type"]).to_ascii_uppercase().as_str() {
            "GROUP_BY" => FunctionKind::Aggregate,
            "WINDOW" => FunctionKind::Window,
            "CURSOR" => FunctionKind::Table,
            _ => FunctionKind::Scalar,
        };
        let signature = named(result, row, &["signature_translated", "signature"]);
        (
            function(named(result, row, &["name"]), kind, None, false),
            Signature {
                parameters: parameters_of(&signature),
                returns: String::new(),
            },
        )
    });
    group(rows.filter(|(f, _)| !f.name.is_empty()))
}

/// TDengine's user-defined functions: name, whether aggregate, type.
fn parse_tdengine(result: &ResultSet) -> Vec<Function> {
    let rows = result.rows.iter().map(|row| {
        let aggregate = matches!(named(result, row, &["aggregate"]).as_str(), "1" | "true" | "TRUE");
        let kind = if aggregate {
            FunctionKind::Aggregate
        } else {
            FunctionKind::Scalar
        };
        (
            function(named(result, row, &["name"]), kind, None, true),
            Signature {
                parameters: vec!["...".into()],
                returns: named(result, row, &["output_type"]),
            },
        )
    });
    group(rows.filter(|(f, _)| !f.name.is_empty()))
}

/// Couchbase's user-defined functions: name, bucket and scope (none for
/// a global one), and parameters as a JSON array.
fn parse_sqlpp(result: &ResultSet) -> Vec<Function> {
    let rows = result.rows.iter().map(|row| {
        let bucket = named(result, row, &["bucket_name"]);
        let scope = named(result, row, &["scope_name"]);
        let schema = (!bucket.is_empty()).then(|| format!("{bucket}.{scope}"));
        let parameters: Vec<String> =
            serde_json::from_str::<Vec<String>>(&named(result, row, &["parameters"])).unwrap_or_default();
        (
            function(named(result, row, &["name"]), FunctionKind::Scalar, schema, true),
            Signature {
                parameters,
                returns: String::new(),
            },
        )
    });
    group(rows.filter(|(f, _)| !f.name.is_empty()))
}

/// The elements of a CQL list as gridpnt shows it: `['a', 'b']`.
fn cql_list(text: &str) -> Vec<String> {
    split_list(text.trim().trim_start_matches('[').trim_end_matches(']'))
        .into_iter()
        .map(|item| item.trim().trim_matches('\'').to_string())
        .filter(|item| !item.is_empty())
        .collect()
}

/// Cassandra's user-defined functions: keyspace, name, arguments' names
/// and types, return type.
fn parse_cql(result: &ResultSet) -> Vec<Function> {
    let rows = result.rows.iter().map(|row| {
        let names = cql_list(&named(result, row, &["argument_names"]));
        let types = cql_list(&named(result, row, &["argument_types"]));
        let parameters = names
            .iter()
            .enumerate()
            .map(|(i, name)| match types.get(i) {
                Some(t) => format!("{name} {t}"),
                None => name.clone(),
            })
            .collect();
        let keyspace = named(result, row, &["keyspace_name"]);
        (
            function(
                named(result, row, &["function_name"]),
                FunctionKind::Scalar,
                (!keyspace.is_empty()).then_some(keyspace),
                true,
            ),
            Signature {
                parameters,
                returns: named(result, row, &["return_type"]),
            },
        )
    });
    group(rows.filter(|(f, _)| !f.name.is_empty()))
}

/// DataFusion: `SHOW FUNCTIONS` gives each signature with its parameters'
/// names and types; `information_schema.routines` the names alone.
fn parse_datafusion(result: &ResultSet) -> Vec<Function> {
    let rows = result.rows.iter().map(|row| {
        let kind = match named(result, row, &["function_type"]).to_ascii_uppercase().as_str() {
            "AGGREGATE" => FunctionKind::Aggregate,
            "WINDOW" => FunctionKind::Window,
            _ => FunctionKind::Scalar,
        };
        let names = cql_list(&named(result, row, &["parameters"]));
        let types = cql_list(&named(result, row, &["parameter_types"]));
        let parameters = names
            .iter()
            .enumerate()
            .map(|(i, name)| match types.get(i) {
                Some(t) => format!("{name} {t}"),
                None => name.clone(),
            })
            .collect();
        let mut found = function(
            named(result, row, &["function_name", "routine_name"]),
            kind,
            None,
            false,
        );
        found.description = named(result, row, &["description"]);
        (
            found,
            Signature {
                parameters,
                returns: named(result, row, &["return_type", "data_type"]),
            },
        )
    });
    group(rows.filter(|(f, _)| !f.name.is_empty()))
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
    fn druid_routines_give_every_signature() {
        let found = parse_druid(&result(
            &["ROUTINE_NAME", "IS_AGGREGATOR", "SIGNATURES"],
            &[
                &[
                    "EARLIEST",
                    "YES",
                    "'EARLIEST(expr)'\n'EARLIEST(expr, maxBytesPerString)'",
                ],
                &["TIME_FLOOR", "NO", "'TIME_FLOOR(<TIMESTAMP>, <CHARACTER>)'"],
            ],
        ));
        assert_eq!(found[0].name, "EARLIEST");
        assert_eq!(found[0].kind, FunctionKind::Aggregate);
        assert_eq!(found[0].signatures.len(), 2);
        assert_eq!(found[0].signatures[1].parameters, ["expr", "maxBytesPerString"]);
        assert_eq!(found[1].signatures[0].parameters, ["TIMESTAMP", "CHARACTER"]);
    }

    #[test]
    fn questdb_functions_read_their_kind_and_types() {
        let found = parse_questdb(&result(
            &["name", "signature_translated", "type"],
            &[
                &["avg", "avg(double)", "GROUP_BY"],
                &["dateadd", "dateadd(char, int, timestamp)", "STANDARD"],
                &["tables", "tables()", "CURSOR"],
            ],
        ));
        assert_eq!(found[0].kind, FunctionKind::Aggregate);
        assert_eq!(found[1].signatures[0].parameters, ["char", "int", "timestamp"]);
        assert_eq!(found[2].kind, FunctionKind::Table);
    }

    #[test]
    fn user_functions_keep_their_keyspace_scope_and_parameters() {
        let cql = parse_cql(&result(
            &[
                "keyspace_name",
                "function_name",
                "argument_names",
                "argument_types",
                "return_type",
            ],
            &[&["shop", "tax", "['amount', 'rate']", "['decimal', 'double']", "decimal"]],
        ));
        assert_eq!(cql[0].schema.as_deref(), Some("shop"));
        assert_eq!(cql[0].signatures[0].parameters, ["amount decimal", "rate double"]);
        assert!(cql[0].user_defined);
        let sqlpp = parse_sqlpp(&result(
            &["name", "bucket_name", "scope_name", "parameters"],
            &[
                &["celsius", "travel-sample", "inventory", "[\"f\"]"],
                &["global_fn", "", "", "[\"...\"]"],
            ],
        ));
        assert_eq!(sqlpp[0].schema.as_deref(), Some("travel-sample.inventory"));
        assert_eq!(sqlpp[0].signatures[0].parameters, ["f"]);
        assert_eq!(sqlpp[1].schema, None);
        let tdengine = parse_tdengine(&result(
            &["name", "aggregate", "output_type"],
            &[&["bit_and", "0", "INT"], &["l2norm", "1", "DOUBLE"]],
        ));
        assert_eq!(tdengine[1].kind, FunctionKind::Aggregate);
        assert_eq!(tdengine[0].signatures[0].returns, "INT");
    }

    #[test]
    fn datafusion_shows_parameters_and_descriptions() {
        let found = parse_datafusion(&result(
            &[
                "function_name",
                "return_type",
                "parameters",
                "parameter_types",
                "function_type",
                "description",
                "syntax_example",
            ],
            &[&[
                "date_bin",
                "Timestamp(Nanosecond, None)",
                "[interval, expression]",
                "[Interval(MonthDayNano), Timestamp(Nanosecond, None)]",
                "SCALAR",
                "Calculates time intervals",
                "date_bin(interval, expression)",
            ]],
        ));
        assert_eq!(
            found[0].signatures[0].parameters,
            [
                "interval Interval(MonthDayNano)",
                "expression Timestamp(Nanosecond, None)"
            ]
        );
        assert_eq!(found[0].description, "Calculates time intervals");
        let routines = parse_datafusion(&result(
            &["routine_name", "function_type", "data_type", "description"],
            &[&["approx_distinct", "AGGREGATE", "UInt64", "Approximate count"]],
        ));
        assert_eq!(routines[0].kind, FunctionKind::Aggregate);
    }

    #[test]
    fn every_fixed_statement_passes_its_dialects_guard() {
        for id in DIALECTS {
            let dialect = crate::lsp::dialect::by_name(id).unwrap();
            let reader = reader(id).unwrap();
            for statement in std::iter::once(&reader.version).chain(reader.functions) {
                let verdict = crate::guard::classify_in(dialect.language, statement);
                assert!(verdict.allowed_read_only(), "{id}: {statement}\n{verdict:?}");
            }
        }
    }
}
