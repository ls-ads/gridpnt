//! Trino, and Presto, Athena and Starburst, which speak it.
//!
//! Names are quoted with double quotes (backticks too, as Athena's Hive
//! DDL writes them) and are `catalog.schema.table`; strings double their
//! quotes, with `X'..'` binary and `U&'..'` Unicode forms; `?` is a
//! prepared statement's parameter. Its grammar adds `UNNEST ... WITH
//! ORDINALITY`, `MATCH_RECOGNIZE`, lambdas (`x -> x + 1`), `ROW`, `MAP` and
//! `ARRAY` types and values, `FETCH FIRST` beside `LIMIT`, `TABLESAMPLE`,
//! Iceberg's `FOR VERSION AS OF` and `FOR TIMESTAMP AS OF`, every form of
//! `SHOW` and `DESCRIBE`, and `EXPLAIN (TYPE ..., FORMAT ...)`.

use super::analytic::{self, Fold, ShowForm, show_in, show_of};
use crate::lsp::sql::grammar::starts_query;
use crate::lsp::sql::parser::{P, Role};
use crate::lsp::sql::profile::{Case, Grammar, Lexing, Params, Profile, RowLimit, Site, Style, Syntax};
use crate::lsp::sql::syntax::*;
use crate::lsp::syntax::parser::CompletedMarker;

pub static TRINO: Profile = Profile {
    id: "trino",
    // Trino reads every name in lower case, quoted or not, so a name
    // quoted in lower case is the one it reads.
    unquoted_case: Case::Lower,
    lexing: Lexing {
        hash_comments: false,
        nested_comments: false,
        backtick_names: true,
        bracket_names: false,
        double_quote_strings: false,
        backslash_escapes: false,
        dollar_quotes: false,
        string_prefixes: &["X"],
        params: Params {
            dollar_number: false,
            dollar_name: false,
            question: true,
            colon_name: false,
            at_name: false,
            colon_quoted: false,
            percent: false,
        },
        operators: &["->", "=>", "||", "<=", ">=", "<>", "!="],
        free_operators: false,
        digit_words: false,
    },
    syntax: Syntax {
        limit_comma: false,
        fetch_first: true,
        pipes_are_or: false,
        qualify: false,
        from_first: false,
        trailing_comma: false,
        struct_literals: false,
        list_literals: false,
        multi_table_dml: false,
        file_tables: false,
        empty_select_list: false,
    },
    reserved: RESERVED,
    // Not reserved in Trino, but a clause starts with them.
    clause_words: &[
        "FETCH",
        "LIMIT",
        "MATCH_RECOGNIZE",
        "OFFSET",
        "ORDINALITY",
        "SET",
        "TABLESAMPLE",
        "WINDOW",
    ],
    types: TYPES,
    bare_functions: &[
        "CURRENT_CATALOG",
        "CURRENT_DATE",
        "CURRENT_PATH",
        "CURRENT_ROLE",
        "CURRENT_SCHEMA",
        "CURRENT_TIME",
        "CURRENT_TIMESTAMP",
        "CURRENT_USER",
        "LOCALTIME",
        "LOCALTIMESTAMP",
    ],
    // The Hive connector's hidden columns, written `"$path"`.
    pseudo_columns: &[
        "$bucket",
        "$file_modified_time",
        "$file_size",
        "$partition",
        "$path",
        "$properties",
    ],
    system_names: &["information_schema", "system"],
    settings: SETTINGS,
    style: Style {
        keyword_case: Case::Upper,
        row_limit: RowLimit::Limit,
        limit_forms: &[RowLimit::Limit, RowLimit::Fetch],
        quote: ('"', '"'),
    },
    grammar: &TrinoGrammar,
};

/// Trino's reserved keywords.
const RESERVED: &[&str] = &[
    "ALTER",
    "AND",
    "AS",
    "BETWEEN",
    "BY",
    "CASE",
    "CAST",
    "CONSTRAINT",
    "CREATE",
    "CROSS",
    "CUBE",
    "CURRENT_CATALOG",
    "CURRENT_DATE",
    "CURRENT_PATH",
    "CURRENT_ROLE",
    "CURRENT_SCHEMA",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "CURRENT_USER",
    "DEALLOCATE",
    "DELETE",
    "DESCRIBE",
    "DISTINCT",
    "DROP",
    "ELSE",
    "END",
    "ESCAPE",
    "EXCEPT",
    "EXECUTE",
    "EXISTS",
    "EXTRACT",
    "FALSE",
    "FOR",
    "FROM",
    "FULL",
    "GROUP",
    "GROUPING",
    "HAVING",
    "IN",
    "INNER",
    "INSERT",
    "INTERSECT",
    "INTO",
    "IS",
    "JOIN",
    "JSON_ARRAY",
    "JSON_EXISTS",
    "JSON_OBJECT",
    "JSON_QUERY",
    "JSON_TABLE",
    "JSON_VALUE",
    "LEFT",
    "LIKE",
    "LISTAGG",
    "LOCALTIME",
    "LOCALTIMESTAMP",
    "NATURAL",
    "NORMALIZE",
    "NOT",
    "NULL",
    "ON",
    "OR",
    "ORDER",
    "OUTER",
    "PREPARE",
    "RECURSIVE",
    "RIGHT",
    "ROLLUP",
    "SELECT",
    "SKIP",
    "TABLE",
    "THEN",
    "TRIM",
    "TRUE",
    "UESCAPE",
    "UNION",
    "UNNEST",
    "USING",
    "VALUES",
    "WHEN",
    "WHERE",
    "WITH",
];

const TYPES: &[&str] = &[
    "ARRAY",
    "BIGINT",
    "BOOLEAN",
    "CHAR",
    "DATE",
    "DECIMAL",
    "DOUBLE",
    "HyperLogLog",
    "INTEGER",
    "INTERVAL DAY TO SECOND",
    "INTERVAL YEAR TO MONTH",
    "IPADDRESS",
    "JSON",
    "MAP",
    "REAL",
    "ROW",
    "SMALLINT",
    "TIME",
    "TIME WITH TIME ZONE",
    "TIMESTAMP",
    "TIMESTAMP WITH TIME ZONE",
    "TINYINT",
    "UUID",
    "VARBINARY",
    "VARCHAR",
];

/// Session properties `SET SESSION` takes.
const SETTINGS: &[&str] = &[
    "distributed_sort",
    "enable_dynamic_filtering",
    "join_distribution_type",
    "join_reordering_strategy",
    "query_max_cpu_time",
    "query_max_execution_time",
    "query_max_memory",
    "query_max_run_time",
    "query_max_scan_physical_bytes",
    "query_priority",
    "redistribute_writes",
    "scale_writers",
    "spill_enabled",
    "task_concurrency",
    "time_zone",
];

const SHOW_FORMS: &[ShowForm] = &[
    show_in(&["CATALOGS"], Role::Schema),
    show_in(&["SCHEMAS"], Role::Schema),
    show_in(&["TABLES"], Role::Schema),
    show_in(&["COLUMNS"], Role::Table),
    show_in(&["FUNCTIONS"], Role::Schema),
    show_in(&["SESSION"], Role::NewName),
    show_of(&["CREATE", "TABLE"], Role::Table),
    show_of(&["CREATE", "VIEW"], Role::Table),
    show_of(&["CREATE", "MATERIALIZED", "VIEW"], Role::Table),
    show_of(&["CREATE", "SCHEMA"], Role::Schema),
    show_of(&["CREATE", "FUNCTION"], Role::Function),
    show_of(&["STATS", "FOR"], Role::Table),
    show_in(&["GRANTS"], Role::Table),
    show_in(&["ROLES"], Role::NewName),
    show_in(&["ROLE", "GRANTS"], Role::NewName),
    show_in(&["CURRENT", "ROLES"], Role::NewName),
    show_in(&["BRANCHES"], Role::Table),
    // Athena's Hive statements.
    show_of(&["PARTITIONS"], Role::Table),
    show_of(&["TBLPROPERTIES"], Role::Table),
    show_in(&["VIEWS"], Role::Schema),
    show_in(&["DATABASES"], Role::Schema),
];

const DESCRIBE_KINDS: &[(&str, Role)] = &[("INPUT", Role::NewName), ("OUTPUT", Role::NewName)];

const SYSTEM_RELATIONS: &[(&str, &str)] = &[
    ("information_schema.columns", "Columns of the tables in a catalog."),
    ("information_schema.schemata", "Schemas in a catalog."),
    ("information_schema.tables", "Tables and views in a catalog."),
    (
        "information_schema.views",
        "Views in a catalog, with their definitions.",
    ),
    ("system.metadata.catalogs", "Catalogs and the connectors they use."),
    (
        "system.metadata.table_properties",
        "Properties tables of each catalog take.",
    ),
    ("system.runtime.nodes", "Nodes of the cluster."),
    ("system.runtime.queries", "Queries running and recently finished."),
    ("system.runtime.tasks", "Tasks of the queries running."),
];

pub struct TrinoGrammar;

impl Grammar for TrinoGrammar {
    fn statement(&self, p: &mut P<'_>) -> bool {
        if p.at_cursor() {
            p.at_any_kw(&["SHOW", "DESCRIBE", "USE", "EXPLAIN"]);
        }
        analytic::show(p, SHOW_FORMS, &[], false) || analytic::describe(p, DESCRIBE_KINDS, &[])
    }

    fn clause(&self, _p: &mut P<'_>, _site: Site) -> bool {
        false
    }

    fn table_suffix(&self, p: &mut P<'_>) -> bool {
        analytic::time_travel(p) || analytic::tablesample(p, &["TABLESAMPLE"]) || analytic::match_recognize(p)
    }

    fn primary(&self, p: &mut P<'_>) -> Option<CompletedMarker> {
        analytic::lambda(p)
    }

    fn explain_option(&self, p: &mut P<'_>) -> bool {
        // `EXPLAIN (TYPE DISTRIBUTED, FORMAT JSON)`, each word offered.
        if !p.at(L_PAREN) || starts_query(p, 1) {
            return false;
        }
        let m = p.start();
        p.bump();
        loop {
            if p.at_kw("TYPE") {
                p.bump_kw();
                if p.at_any_kw(&["LOGICAL", "DISTRIBUTED", "VALIDATE", "IO"]) {
                    p.bump_kw();
                }
            } else if p.at_kw("FORMAT") {
                p.bump_kw();
                if p.at_any_kw(&["TEXT", "GRAPHVIZ", "JSON"]) {
                    p.bump_kw();
                }
            } else {
                break;
            }
            if !p.eat(COMMA) {
                break;
            }
        }
        if !p.at(R_PAREN) && !p.at_end() {
            p.recover(format!("expected `)`, found {}", p.describe()), |p| p.at(R_PAREN));
        }
        p.expect(R_PAREN, "`)`");
        p.done(m, OPTIONS);
        true
    }

    /// Names match whatever their case (quoted ones too), so only
    /// characters and reserved words call for quotes.
    fn bare_name(&self, name: &str) -> Option<bool> {
        Some(analytic::bare_name(&TRINO, name, Fold::Kept, &[], false))
    }

    fn system_relations(&self) -> &'static [(&'static str, &'static str)] {
        SYSTEM_RELATIONS
    }
}
