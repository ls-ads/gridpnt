//! The fixed statements that read Oracle's, Db2's, HANA's, Teradata's and
//! Firebird's own lists of functions, and how their rows become functions.
//! (EDIT-008)
//!
//! Each statement is a plain read that passes the guard. Oracle, HANA and
//! Firebird list the functions their users wrote, added to the built-in
//! list; Db2 and Teradata list their built-in functions too, so the
//! built-in list only fills in what theirs leaves out (descriptions, the
//! window functions that are syntax rather than routines).

use super::{Function, FunctionKind, Reader, Reads, Signature, builtin, cell, from_entries, group, split_list};
use crate::backend::{ResultSet, Value};

/// Oracle: the functions in `ALL_PROCEDURES` (standalone and in packages)
/// whose owner Oracle does not maintain, one row a function and overload,
/// with the arguments of `ALL_ARGUMENTS`.
pub(super) const ORACLE_READER: Reader = Reader {
    version: "SELECT version FROM product_component_version WHERE product LIKE 'Oracle%' AND ROWNUM = 1",
    functions: Reads::FirstOf(&[
        "SELECT p.owner, p.object_name, p.procedure_name, p.aggregate, p.pipelined, a.overload, \
         MAX(CASE WHEN a.position = 0 THEN a.data_type END), \
         LISTAGG(CASE WHEN a.position > 0 THEN a.argument_name || ' ' || a.data_type END, ', ') \
         WITHIN GROUP (ORDER BY a.position) \
         FROM all_procedures p \
         JOIN all_arguments a ON a.object_id = p.object_id AND a.subprogram_id = p.subprogram_id \
         WHERE p.object_type IN ('FUNCTION', 'PACKAGE') AND a.data_level = 0 \
         AND p.owner NOT IN (SELECT username FROM all_users WHERE oracle_maintained = 'Y') \
         GROUP BY p.owner, p.object_name, p.procedure_name, p.aggregate, p.pipelined, a.overload \
         HAVING MAX(CASE WHEN a.position = 0 THEN 1 ELSE 0 END) = 1 \
         ORDER BY 3, 2, 1",
        // Before 12c there was no ORACLE_MAINTAINED: the names alone, the
        // system's owners left out by name.
        "SELECT owner, object_name, procedure_name, aggregate, pipelined, '', '', '' FROM all_procedures \
         WHERE object_type IN ('FUNCTION', 'PACKAGE') AND (object_type = 'FUNCTION' OR procedure_name IS NOT NULL) \
         AND owner NOT IN ('SYS', 'SYSTEM', 'XDB', 'MDSYS', 'CTXSYS', 'ORDSYS', 'ORDDATA', 'ORDPLUGINS', \
         'OLAPSYS', 'WMSYS', 'EXFSYS', 'DBSNMP', 'OUTLN', 'LBACSYS', 'DVSYS', 'APPQOSSYS', 'ORACLE_OCM', \
         'SI_INFORMTN_SCHEMA', 'MDDATA', 'FLOWS_FILES', 'OWBSYS', 'OWBSYS_AUDIT', 'APEX_030200', 'APEX_040200') \
         ORDER BY 3, 2, 1",
    ]),
    parse: parse_oracle,
    complete: false,
};

/// Db2: every function in `SYSCAT.ROUTINES`, built-in and user-defined,
/// with its parameters from `SYSCAT.ROUTINEPARMS`.
pub(super) const DB2_READER: Reader = Reader {
    version: "SELECT service_level FROM TABLE(sysproc.env_get_inst_info()) AS t",
    functions: Reads::FirstOf(&[
        "SELECT r.routineschema, r.routinename, r.functiontype, r.origin, \
         COALESCE(r.return_typename, ''), COALESCE(r.remarks, ''), \
         (SELECT LISTAGG(COALESCE(p.parmname, '') || ' ' || p.typename, ', ') WITHIN GROUP (ORDER BY p.ordinal) \
          FROM syscat.routineparms p WHERE p.routineschema = r.routineschema \
          AND p.specificname = r.specificname AND p.rowtype IN ('P', 'B')) \
         FROM syscat.routines r WHERE r.routinetype = 'F' ORDER BY r.routinename, r.routineschema",
        "SELECT r.routineschema, r.routinename, r.functiontype, r.origin, '', COALESCE(r.remarks, ''), '' \
         FROM syscat.routines r WHERE r.routinetype = 'F' ORDER BY r.routinename, r.routineschema",
    ]),
    parse: parse_db2,
    complete: true,
};

/// HANA: the functions in `SYS.FUNCTIONS` outside the system's schemas,
/// one row a parameter from `SYS.FUNCTION_PARAMETERS`.
pub(super) const HANA_READER: Reader = Reader {
    version: "SELECT version FROM sys.m_database",
    functions: Reads::FirstOf(&[
        "SELECT f.schema_name, f.function_name, f.function_usage_type, p.position, p.parameter_name, \
         p.data_type_name, p.parameter_type \
         FROM sys.functions f LEFT JOIN sys.function_parameters p ON p.function_oid = f.function_oid \
         WHERE f.schema_name <> 'SYS' AND LEFT(f.schema_name, 5) <> '_SYS_' \
         ORDER BY f.schema_name, f.function_name, p.position",
        "SELECT f.schema_name, f.function_name, '', p.position, p.parameter_name, p.data_type_name, \
         p.parameter_type \
         FROM sys.functions f LEFT JOIN sys.function_parameters p ON p.function_oid = f.function_oid \
         WHERE f.schema_name <> 'SYS' ORDER BY f.schema_name, f.function_name, p.position",
    ]),
    parse: parse_hana,
    complete: false,
};

/// Teradata: every function in `DBC.FunctionsV`, the system's own
/// (`TD_SYSFNLIB`) and the users'.
pub(super) const TERADATA_READER: Reader = Reader {
    version: "SELECT InfoData FROM DBC.DBCInfoV WHERE InfoKey = 'VERSION'",
    functions: Reads::FirstOf(&[
        "SELECT DatabaseName, FunctionName, FunctionType, NumParameters, ParameterDataTypes \
         FROM DBC.FunctionsV ORDER BY FunctionName, DatabaseName",
    ]),
    parse: parse_teradata,
    complete: true,
};

/// Firebird: the stored functions in `RDB$FUNCTIONS` (3.0 and later, in
/// packages too) and the old external ones, with their arguments.
pub(super) const FIREBIRD_READER: Reader = Reader {
    version: "SELECT RDB$GET_CONTEXT('SYSTEM', 'ENGINE_VERSION') FROM RDB$DATABASE",
    functions: Reads::FirstOf(&[
        "SELECT TRIM(f.RDB$PACKAGE_NAME), TRIM(f.RDB$FUNCTION_NAME), f.RDB$RETURN_ARGUMENT, \
         a.RDB$ARGUMENT_POSITION, TRIM(a.RDB$ARGUMENT_NAME), \
         COALESCE(s.RDB$FIELD_TYPE, a.RDB$FIELD_TYPE), COALESCE(s.RDB$FIELD_SUB_TYPE, a.RDB$FIELD_SUB_TYPE), \
         COALESCE(s.RDB$FIELD_PRECISION, a.RDB$FIELD_PRECISION), COALESCE(s.RDB$FIELD_SCALE, a.RDB$FIELD_SCALE), \
         COALESCE(s.RDB$CHARACTER_LENGTH, a.RDB$CHARACTER_LENGTH), \
         CAST(SUBSTRING(f.RDB$DESCRIPTION FROM 1 FOR 200) AS VARCHAR(200)) \
         FROM RDB$FUNCTIONS f \
         LEFT JOIN RDB$FUNCTION_ARGUMENTS a ON a.RDB$FUNCTION_NAME = f.RDB$FUNCTION_NAME \
         AND a.RDB$PACKAGE_NAME IS NOT DISTINCT FROM f.RDB$PACKAGE_NAME \
         LEFT JOIN RDB$FIELDS s ON s.RDB$FIELD_NAME = a.RDB$FIELD_SOURCE \
         WHERE COALESCE(f.RDB$SYSTEM_FLAG, 0) = 0 ORDER BY 1, 2, 4",
        // Firebird 2.5: no packages, argument names or domains.
        "SELECT '', TRIM(f.RDB$FUNCTION_NAME), f.RDB$RETURN_ARGUMENT, a.RDB$ARGUMENT_POSITION, '', \
         a.RDB$FIELD_TYPE, a.RDB$FIELD_SUB_TYPE, a.RDB$FIELD_PRECISION, a.RDB$FIELD_SCALE, \
         a.RDB$CHARACTER_LENGTH, '' \
         FROM RDB$FUNCTIONS f LEFT JOIN RDB$FUNCTION_ARGUMENTS a ON a.RDB$FUNCTION_NAME = f.RDB$FUNCTION_NAME \
         WHERE COALESCE(f.RDB$SYSTEM_FLAG, 0) = 0 ORDER BY 2, 4",
    ]),
    parse: parse_firebird,
    complete: false,
};

fn yes(text: &str) -> bool {
    text.eq_ignore_ascii_case("YES") || text == "Y"
}

/// Oracle's rows: owner, object, subprogram, aggregate, pipelined,
/// overload, return type, arguments.
fn parse_oracle(result: &ResultSet) -> Vec<Function> {
    let rows = result.rows.iter().map(|row| {
        let (owner, object, subprogram) = (cell(row, 0), cell(row, 1), cell(row, 2));
        let (name, schema) = if subprogram.is_empty() {
            (object, owner)
        } else {
            (subprogram, format!("{owner}.{object}"))
        };
        let kind = if yes(&cell(row, 3)) {
            FunctionKind::Aggregate
        } else if yes(&cell(row, 4)) {
            FunctionKind::Table
        } else {
            FunctionKind::Scalar
        };
        (
            Function {
                name,
                schema: Some(schema),
                kind,
                signatures: Vec::new(),
                description: String::new(),
                user_defined: true,
            },
            Signature {
                parameters: split_list(&cell(row, 7)),
                returns: cell(row, 6),
            },
        )
    });
    group(rows)
}

/// Db2's rows: schema, name, function type, origin, return type, remarks,
/// parameters. The system's schemas start `SYS`.
fn parse_db2(result: &ResultSet) -> Vec<Function> {
    let rows = result.rows.iter().map(|row| {
        let schema = cell(row, 0);
        let system = schema.to_ascii_uppercase().starts_with("SYS");
        let kind = match cell(row, 2).as_str() {
            "C" => FunctionKind::Aggregate,
            "T" => FunctionKind::Table,
            _ => FunctionKind::Scalar,
        };
        (
            Function {
                name: cell(row, 1),
                schema: (!system).then_some(schema),
                kind,
                signatures: Vec::new(),
                description: cell(row, 5),
                user_defined: !system,
            },
            Signature {
                parameters: split_list(&cell(row, 6)),
                returns: cell(row, 4),
            },
        )
    });
    with_built_in(group(rows), "db2")
}

/// HANA's rows, one a parameter: schema, name, usage type, position,
/// parameter, its type, `IN` or `RETURN`.
fn parse_hana(result: &ResultSet) -> Vec<Function> {
    let mut out: Vec<Function> = Vec::new();
    for row in &result.rows {
        let (schema, name) = (cell(row, 0), cell(row, 1));
        let same = out
            .last()
            .is_some_and(|f| f.name == name && f.schema.as_deref() == Some(schema.as_str()));
        if !same {
            let kind = match cell(row, 2).to_ascii_uppercase().as_str() {
                "TABLE" => FunctionKind::Table,
                "AGGREGATE" => FunctionKind::Aggregate,
                _ => FunctionKind::Scalar,
            };
            out.push(Function {
                name: name.clone(),
                schema: Some(schema),
                kind,
                signatures: vec![Signature {
                    parameters: Vec::new(),
                    returns: String::new(),
                }],
                description: String::new(),
                user_defined: true,
            });
        }
        let parameter = cell(row, 4);
        if parameter.is_empty() {
            continue;
        }
        let typed = format!("{parameter} {}", cell(row, 5)).trim().to_string();
        let Some(signature) = out.last_mut().and_then(|f| f.signatures.first_mut()) else {
            continue;
        };
        if cell(row, 6).eq_ignore_ascii_case("RETURN") {
            if !signature.returns.is_empty() {
                signature.returns.push_str(", ");
            }
            signature.returns.push_str(&cell(row, 5));
        } else {
            signature.parameters.push(typed);
        }
    }
    out
}

/// Teradata's rows: database, name, function type, parameter count, the
/// parameters' type codes (two characters each). Its parameters have no
/// names in this view, so each shows as its type.
fn parse_teradata(result: &ResultSet) -> Vec<Function> {
    const SYSTEM: &[&str] = &[
        "SYSLIB",
        "SYSUDTLIB",
        "SYSSPATIAL",
        "TD_SYSFNLIB",
        "TD_SYSXML",
        "TD_SYSGPL",
        "TDSTATS",
        "TD_ANALYTICS_DB",
        "TD_SERVER_DB",
        "TD_MLDB",
        "TD_SYSEXT",
    ];
    let rows = result.rows.iter().map(|row| {
        let database = cell(row, 0);
        let system = SYSTEM.iter().any(|s| s.eq_ignore_ascii_case(&database)) || database.eq_ignore_ascii_case("DBC");
        let count: usize = cell(row, 3).parse().unwrap_or(0);
        let codes = row.get(4).map(raw).unwrap_or_default();
        let parameters = (0..count)
            .map(|i| {
                let code = codes.get(2 * i..2 * i + 2).unwrap_or("").trim();
                teradata_type(code).to_string()
            })
            .collect();
        let kind = match cell(row, 2).as_str() {
            "A" | "B" | "S" => FunctionKind::Aggregate,
            "E" => FunctionKind::Window,
            "R" | "L" => FunctionKind::Table,
            _ => FunctionKind::Scalar,
        };
        (
            Function {
                name: cell(row, 1),
                schema: (!system).then_some(database),
                kind,
                signatures: Vec::new(),
                description: String::new(),
                user_defined: !system,
            },
            Signature {
                parameters,
                returns: String::new(),
            },
        )
    });
    with_built_in(group(rows), "teradata")
}

/// A cell's text without trimming, where spaces count (Teradata's type
/// codes, `I ` and `D `).
fn raw(value: &Value) -> String {
    match value {
        Value::Text(text) | Value::Decimal(text) => text.clone(),
        Value::Integer(n) => n.to_string(),
        _ => String::new(),
    }
}

/// The type a Teradata type code (`DBC.ColumnsV.ColumnType`) names.
fn teradata_type(code: &str) -> &str {
    match code {
        "I" | "I4" => "INTEGER",
        "I1" => "BYTEINT",
        "I2" => "SMALLINT",
        "I8" => "BIGINT",
        "D" => "DECIMAL",
        "F" => "FLOAT",
        "N" => "NUMBER",
        "CF" => "CHAR",
        "CV" => "VARCHAR",
        "CO" => "CLOB",
        "BF" => "BYTE",
        "BV" => "VARBYTE",
        "BO" => "BLOB",
        "DA" => "DATE",
        "AT" => "TIME",
        "TS" => "TIMESTAMP",
        "TZ" => "TIME WITH TIME ZONE",
        "SZ" => "TIMESTAMP WITH TIME ZONE",
        "YR" => "INTERVAL YEAR",
        "YM" => "INTERVAL YEAR TO MONTH",
        "MO" => "INTERVAL MONTH",
        "DY" => "INTERVAL DAY",
        "DH" => "INTERVAL DAY TO HOUR",
        "DM" => "INTERVAL DAY TO MINUTE",
        "DS" => "INTERVAL DAY TO SECOND",
        "HR" => "INTERVAL HOUR",
        "HM" => "INTERVAL HOUR TO MINUTE",
        "HS" => "INTERVAL HOUR TO SECOND",
        "MI" => "INTERVAL MINUTE",
        "MS" => "INTERVAL MINUTE TO SECOND",
        "SC" => "INTERVAL SECOND",
        "PD" => "PERIOD(DATE)",
        "PT" => "PERIOD(TIME)",
        "PS" => "PERIOD(TIMESTAMP)",
        "PZ" => "PERIOD(TIME WITH TIME ZONE)",
        "PM" => "PERIOD(TIMESTAMP WITH TIME ZONE)",
        "JN" => "JSON",
        "XM" => "XML",
        "UT" => "UDT",
        "A1" | "AN" => "ARRAY",
        "++" => "ANYTYPE",
        other => other,
    }
}

/// Firebird's rows, one an argument: package, function, the position of
/// the returned argument, the argument's position, its name, its type
/// (type, subtype, precision, scale, character length), the description.
fn parse_firebird(result: &ResultSet) -> Vec<Function> {
    let mut out: Vec<Function> = Vec::new();
    for row in &result.rows {
        let (package, name) = (cell(row, 0), cell(row, 1));
        let schema = (!package.is_empty()).then_some(package);
        let same = out.last().is_some_and(|f| f.name == name && f.schema == schema);
        if !same {
            out.push(Function {
                name: name.clone(),
                schema,
                kind: FunctionKind::Scalar,
                signatures: vec![Signature {
                    parameters: Vec::new(),
                    returns: String::new(),
                }],
                description: cell(row, 10),
                user_defined: true,
            });
        }
        let position = cell(row, 3);
        if position.is_empty() {
            continue;
        }
        let number = |at: usize| cell(row, at).parse::<i64>().unwrap_or(0);
        let firebird = firebird_type(number(5), number(6), number(7), number(8), number(9));
        let Some(signature) = out.last_mut().and_then(|f| f.signatures.first_mut()) else {
            continue;
        };
        if position == cell(row, 2) {
            signature.returns = firebird;
        } else {
            let argument = cell(row, 4);
            signature
                .parameters
                .push(format!("{argument} {firebird}").trim().to_string());
        }
    }
    out
}

/// The type of a Firebird field: `RDB$FIELD_TYPE` with its subtype,
/// precision, scale and length.
fn firebird_type(code: i64, subtype: i64, precision: i64, scale: i64, length: i64) -> String {
    let exact = |name: &str| match subtype {
        1 => format!("NUMERIC({precision}, {})", -scale),
        2 => format!("DECIMAL({precision}, {})", -scale),
        _ => name.to_string(),
    };
    match code {
        7 => exact("SMALLINT"),
        8 => exact("INTEGER"),
        16 => exact("BIGINT"),
        26 => exact("INT128"),
        10 => "FLOAT".into(),
        27 => "DOUBLE PRECISION".into(),
        12 => "DATE".into(),
        13 => "TIME".into(),
        35 => "TIMESTAMP".into(),
        28 => "TIME WITH TIME ZONE".into(),
        29 => "TIMESTAMP WITH TIME ZONE".into(),
        14 => format!("CHAR({length})"),
        37 => format!("VARCHAR({length})"),
        40 => format!("CSTRING({length})"),
        23 => "BOOLEAN".into(),
        24 => "DECFLOAT(16)".into(),
        25 => "DECFLOAT(34)".into(),
        261 if subtype == 1 => "BLOB SUB_TYPE TEXT".into(),
        261 => "BLOB".into(),
        _ => String::new(),
    }
}

/// An engine's own list made whole with the built-in one: the built-in
/// descriptions for functions it lists without one, and the built-in
/// functions it does not list (`ROW_NUMBER` and the other window functions
/// are syntax, not routines).
fn with_built_in(mut functions: Vec<Function>, dialect: &str) -> Vec<Function> {
    let known = from_entries(builtin::extras(dialect)).into_iter().chain(
        from_entries(builtin::STANDARD)
            .into_iter()
            .filter(|f| !builtin::missing(dialect).contains(&f.name.as_str())),
    );
    for function in known {
        let listed: Vec<&mut Function> = functions
            .iter_mut()
            .filter(|f| !f.user_defined && f.name.eq_ignore_ascii_case(&function.name))
            .collect();
        if listed.is_empty() {
            if !functions.iter().any(|f| f.name.eq_ignore_ascii_case(&function.name)) {
                functions.push(function);
            }
            continue;
        }
        for found in listed {
            if found.description.is_empty() {
                found.description = function.description.clone();
            }
        }
    }
    functions
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(cells: &[&str]) -> Vec<Value> {
        cells
            .iter()
            .map(|c| {
                if c.is_empty() {
                    Value::Null
                } else {
                    Value::Text(c.to_string())
                }
            })
            .collect()
    }

    fn result(rows: Vec<Vec<Value>>) -> ResultSet {
        ResultSet {
            rows,
            ..ResultSet::default()
        }
    }

    #[test]
    fn oracle_rows_name_package_functions_with_their_package() {
        let functions = parse_oracle(&result(vec![
            row(&["HR", "GRIDPNT_TAX", "", "NO", "NO", "", "NUMBER", "AMOUNT NUMBER"]),
            row(&[
                "HR",
                "PAY",
                "NET",
                "NO",
                "NO",
                "1",
                "NUMBER",
                "GROSS NUMBER, RATE NUMBER",
            ]),
            row(&["HR", "PAY", "NET", "NO", "NO", "2", "NUMBER", "GROSS NUMBER"]),
            row(&["HR", "PAY", "ROWS_OF", "NO", "YES", "", "T_ROWS", ""]),
            row(&["HR", "MEDIAN2", "", "YES", "NO", "", "NUMBER", "X NUMBER"]),
        ]));
        let names: Vec<(&str, Option<&str>)> = functions
            .iter()
            .map(|f| (f.name.as_str(), f.schema.as_deref()))
            .collect();
        assert_eq!(
            names,
            [
                ("GRIDPNT_TAX", Some("HR")),
                ("NET", Some("HR.PAY")),
                ("ROWS_OF", Some("HR.PAY")),
                ("MEDIAN2", Some("HR"))
            ]
        );
        assert_eq!(functions[0].signatures[0].parameters, ["AMOUNT NUMBER"]);
        assert_eq!(functions[0].signatures[0].returns, "NUMBER");
        assert_eq!(functions[1].signatures.len(), 2, "overloads are signatures");
        assert_eq!(functions[2].kind, FunctionKind::Table);
        assert_eq!(functions[3].kind, FunctionKind::Aggregate);
        assert!(functions.iter().all(|f| f.user_defined));
    }

    #[test]
    fn db2_lists_built_in_and_user_functions_and_fills_in_descriptions() {
        let functions = parse_db2(&result(vec![
            row(&["SYSIBM", "LENGTH", "S", "B", "INTEGER", "", "EXPRESSION VARCHAR"]),
            row(&["SYSIBM", "LENGTH", "S", "B", "INTEGER", "", "EXPRESSION CLOB"]),
            row(&["SYSIBM", "AVG", "C", "B", "DECFLOAT", "", " DECFLOAT"]),
            row(&["APP", "GRIDPNT_TAX", "S", "Q", "DECIMAL", "VAT", "AMOUNT DECIMAL"]),
            row(&["APP", "ORDERS_OF", "T", "Q", "", "", "CUSTOMER INTEGER"]),
        ]));
        let length = functions.iter().find(|f| f.name == "LENGTH").unwrap();
        assert_eq!(length.signatures.len(), 2);
        assert!(!length.user_defined && length.schema.is_none());
        assert!(!length.description.is_empty(), "borrowed from the built-in list");
        let avg = functions.iter().find(|f| f.name == "AVG").unwrap();
        assert_eq!(avg.kind, FunctionKind::Aggregate);
        let tax = functions.iter().find(|f| f.name == "GRIDPNT_TAX").unwrap();
        assert!(tax.user_defined);
        assert_eq!(tax.schema.as_deref(), Some("APP"));
        assert_eq!(tax.description, "VAT");
        assert_eq!(
            functions.iter().find(|f| f.name == "ORDERS_OF").unwrap().kind,
            FunctionKind::Table
        );
        // A window function Db2 does not list as a routine still comes.
        assert!(functions.iter().any(|f| f.name.eq_ignore_ascii_case("row_number")));
    }

    #[test]
    fn hana_rows_gather_parameters_and_return_values() {
        let functions = parse_hana(&result(vec![
            row(&["APP", "GRIDPNT_TAX", "SCALAR", "1", "AMOUNT", "DECIMAL", "IN"]),
            row(&["APP", "GRIDPNT_TAX", "SCALAR", "2", "RESULT", "DECIMAL", "RETURN"]),
            row(&["APP", "ORDERS_OF", "TABLE", "1", "CUSTOMER", "INTEGER", "IN"]),
            row(&["APP", "ORDERS_OF", "TABLE", "2", "", "TABLE_TYPE", "RETURN"]),
            row(&["APP", "NOW_UTC", "SCALAR", "", "", "", ""]),
        ]));
        assert_eq!(functions.len(), 3);
        assert_eq!(functions[0].signatures[0].parameters, ["AMOUNT DECIMAL"]);
        assert_eq!(functions[0].signatures[0].returns, "DECIMAL");
        assert_eq!(functions[1].kind, FunctionKind::Table);
        assert!(functions[2].signatures[0].parameters.is_empty());
    }

    #[test]
    fn teradata_reads_type_codes_and_keeps_system_functions_built_in() {
        let functions = parse_teradata(&result(vec![
            row(&["TD_SYSFNLIB", "OREPLACE", "F", "3", "CVCVCV"]),
            row(&["SALES", "GRIDPNT_TAX", "F", "2", "D I "]),
            row(&["SALES", "TOTALS", "A", "1", "F "]),
        ]));
        let oreplace = functions.iter().find(|f| f.name == "OREPLACE").unwrap();
        assert_eq!(oreplace.signatures[0].parameters, ["VARCHAR", "VARCHAR", "VARCHAR"]);
        assert!(!oreplace.user_defined);
        assert!(!oreplace.description.is_empty(), "borrowed from the built-in list");
        let tax = functions.iter().find(|f| f.name == "GRIDPNT_TAX").unwrap();
        assert_eq!(tax.signatures[0].parameters, ["DECIMAL", "INTEGER"]);
        assert_eq!(tax.schema.as_deref(), Some("SALES"));
        let totals = functions.iter().find(|f| f.name == "TOTALS").unwrap();
        assert_eq!(totals.kind, FunctionKind::Aggregate);
    }

    #[test]
    fn firebird_rows_take_the_returned_argument_as_the_type() {
        let functions = parse_firebird(&result(vec![
            row(&["", "GRIDPNT_TAX", "0", "0", "", "16", "1", "18", "-2", "", ""]),
            row(&["", "GRIDPNT_TAX", "0", "1", "AMOUNT", "16", "1", "18", "-2", "", ""]),
            row(&["PAY", "NET", "0", "0", "", "8", "0", "0", "0", "", "Net pay"]),
            row(&["PAY", "NET", "0", "1", "GROSS", "37", "0", "0", "0", "20", "Net pay"]),
            row(&["", "LEGACY_UDF", "0", "", "", "", "", "", "", "", ""]),
        ]));
        assert_eq!(functions[0].signatures[0].returns, "NUMERIC(18, 2)");
        assert_eq!(functions[0].signatures[0].parameters, ["AMOUNT NUMERIC(18, 2)"]);
        assert_eq!(functions[1].schema.as_deref(), Some("PAY"));
        assert_eq!(functions[1].signatures[0].parameters, ["GROSS VARCHAR(20)"]);
        assert_eq!(functions[1].description, "Net pay");
        assert!(functions[2].signatures[0].parameters.is_empty());
    }
}
