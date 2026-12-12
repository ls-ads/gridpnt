//! What the audit log keeps of a statement never holds a literal value
//! (AGENT-006, IFACE-020, AGENT-005).
//!
//! A statement keeps its shape, with every literal replaced by `?`, only in
//! a dialect gridpnt has a tokenizer for and that this corpus covers. Every
//! other language keeps only its kind: the first keyword or command word
//! and its length. Each statement below hides canaries (`kanar..`, and the
//! digits of the numbers and the UUID) in one of the forms a literal takes;
//! none may reach the log.

use gridpnt::audit;
use gridpnt::lsp::dialect;

/// What the audit log keeps of `text` written for a connection in `id`.
fn logged(id: &str, text: &str) -> String {
    let dialect = dialect::by_name(id).unwrap_or_else(|| panic!("no dialect {id}"));
    audit::without_literals(dialect, text)
}

/// The digits of the numeric canaries; every word canary starts `kanar`.
const NUMBER_CANARIES: &[&str] = &[
    "9137",
    "4271",
    "5ec7",
    "5f3a9c1e",
    "77b2",
    "4d0e",
    "9a61",
    "0c2d8e4b6f13",
];

fn assert_no_canary(id: &str, text: &str, kept: &str) {
    let lower = kept.to_lowercase();
    assert!(
        !lower.contains("kanar"),
        "{id}: a canary reached the log\n  {text}\n  -> {kept}"
    );
    for digits in NUMBER_CANARIES {
        assert!(
            !lower.contains(digits),
            "{id}: {digits} reached the log\n  {text}\n  -> {kept}"
        );
    }
}

/// Whether `kept` is only a statement's kind: `WORD (N characters)` or
/// `(N characters)`, N being the statement's length.
fn is_kind_only(text: &str, kept: &str) -> bool {
    let count = text.chars().count();
    let tail = format!("({count} character{})", if count == 1 { "" } else { "s" });
    match kept.strip_suffix(&tail) {
        Some("") => true,
        Some(word) => word
            .strip_suffix(' ')
            .is_some_and(|w| !w.is_empty() && w.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')),
        None => false,
    }
}

/// Literal forms every SQL dialect is checked against: plain, doubled and
/// backslashed quotes, numbers with no leading digit or with an exponent,
/// hex, a bare UUID, comments of every kind (nested too), dollar quoting,
/// prefixed strings and a string that never ends.
const SQL_FORMS: &[&str] = &[
    "SELECT a FROM t WHERE s = 'kanar01'",
    "SELECT a FROM t WHERE s = 'it''s kanar02'",
    "SELECT a FROM t WHERE x = .9137 AND y = 4271e5 AND z = 0x5EC7",
    "SELECT a FROM t WHERE x=-.9137 AND y=4271E+5",
    "SELECT a FROM t WHERE id = 5f3a9c1e-77b2-4d0e-9a61-0c2d8e4b6f13",
    "SELECT a FROM t WHERE id = a5f3a9c1e-77b2-4d0e-9a61-0c2d8e4b6f13",
    "SELECT a /* kanar03 */ FROM t -- kanar04\nWHERE b = 1",
    "SELECT a /* x /* kanar05 */ kanar06 */ FROM t",
    "SELECT a FROM t WHERE s = 'a\\' AND u = 'kanar07'",
    "SELECT a FROM t WHERE s = 'a\\\\' AND u = 'kanar08'",
    "SELECT $$kanar09$$",
    "SELECT $q$ kanar10 $q$",
    "SELECT a FROM t # kanar11",
    "SELECT a FROM t // kanar12",
    "SELECT E'kanar13', N'kanar14', X'9137', B'0101'",
    "SELECT U&'kanar15'",
    "SELECT a FROM t WHERE s = 'kanar16",
    "SELECT a FROM t WHERE s = 'x' /* kanar17",
    "SELECT q'[kanar18]' FROM dual",
    "SELECT a FROM t WHERE s = 'kanar19' ; SELECT 'kanar19b'",
];

/// Dialects whose statements keep their shape.
const MASKED_SQL: &[&str] = &[
    "postgres",
    "mysql",
    "sqlite",
    "duckdb",
    "tsql",
    "oracle",
    "snowflake",
    "googlesql",
    "spark",
    "trino",
    "redshift",
    "clickhouse",
];

/// SQL dialects that keep only a statement's kind.
const KIND_ONLY_SQL: &[&str] = &[
    "generic",
    "db2",
    "hana",
    "teradata",
    "firebird",
    "druid",
    "pinot",
    "dremio",
    "opensearch",
    "datafusion",
    "questdb",
    "tdengine",
    "sqlpp",
    "cosmos",
    "access",
];

#[test]
fn no_sql_literal_reaches_the_log_in_any_dialect() {
    for id in MASKED_SQL.iter().chain(KIND_ONLY_SQL) {
        for text in SQL_FORMS {
            assert_no_canary(id, text, &logged(id, text));
        }
    }
}

#[test]
fn each_masked_dialect_reads_its_own_literal_forms() {
    let forms: &[(&[&str], &[&str])] = &[
        // Double quotes hold a string here, and a backslash escapes.
        (
            &["mysql", "googlesql", "spark"],
            &[
                "SELECT a FROM t WHERE s = \"kanar20\"",
                "SELECT a FROM t WHERE s = \"it\\\"s kanar21\"",
                "SELECT a FROM t WHERE s = \"a\\\\\" AND u = \"kanar22\"",
                "SELECT a FROM t WHERE s = \"x\" \"kanar23\"",
            ],
        ),
        // BigQuery's triple-quoted, raw and bytes strings.
        (
            &["googlesql"],
            &[
                "SELECT \"\"\"kanar24\"\"\"",
                "SELECT '''kanar25'''",
                "SELECT \"\"\"a \"kanar26\" b\"\"\"",
                "SELECT '''a 'kanar27' b'''",
                "SELECT r'kanar28', b'kanar29', rb\"kanar30\", br'''kanar31'''",
                "SELECT a FROM `p.d.t` WHERE s = r\"\\\" kanar32\"",
            ],
        ),
        // Databricks and Spark: raw strings, typed numbers, parameters.
        (
            &["spark"],
            &[
                "SELECT r'kanar33', r\"kanar34\"",
                "SELECT 9137L, 9137BD, 4271.5D, 9137Y",
                "SELECT a FROM t WHERE s = ${kanar35}",
                "SELECT a FROM t WHERE s = {{ kanar36 }}",
                "SELECT a FROM t WHERE s = :p_name OR u = 'kanar37'",
            ],
        ),
        (
            &["mysql"],
            &[
                "SELECT 1st, a FROM t WHERE s = _utf8mb4'kanar38'",
                "SELECT a FROM t WHERE s = 'a\\nkanar39'",
                "SELECT a FROM t WHERE b = b'1011' AND h = x'9137'",
            ],
        ),
        (
            &["postgres", "duckdb", "redshift", "clickhouse"],
            &["SELECT E'a\\'kanar40'", "SELECT $tag$a$$kanar41$$b$tag$"],
        ),
        (&["tsql"], &["SELECT [col], N'kanar42' FROM [t] WHERE id = 0x9137"]),
        (&["oracle"], &["SELECT q'{kanar43}', nq'!kanar44!' FROM dual"]),
        (&["snowflake"], &["SELECT $$kanar45$$, 'a\\'kanar46'"]),
        (&["sqlite"], &["SELECT x'9137', [col] FROM t WHERE s = 'kanar47'"]),
    ];
    for (ids, texts) in forms {
        for id in *ids {
            for text in *texts {
                assert_no_canary(id, text, &logged(id, text));
            }
        }
    }
}

#[test]
fn a_masked_dialect_keeps_a_statements_shape() {
    for id in MASKED_SQL {
        let text = "SELECT name, t2.col FROM people WHERE ssn = 'kanar50' AND age > 42 -- kanar51\nLIMIT 10";
        assert_eq!(
            logged(id, text),
            "SELECT name, t2.col FROM people WHERE ssn = ? AND age > ?  \nLIMIT ?",
            "{id}"
        );
    }
    assert_eq!(
        logged("postgres", "SELECT \"Order Id\" FROM t WHERE s = 'x'"),
        "SELECT \"Order Id\" FROM t WHERE s = ?"
    );
    assert_eq!(
        logged("mysql", "SELECT `a` FROM t WHERE s = \"x\""),
        "SELECT `a` FROM t WHERE s = ?"
    );
    assert_eq!(
        logged("postgres", "SELECT a FROM t WHERE b = $1"),
        "SELECT a FROM t WHERE b = $1"
    );
}

#[test]
fn what_a_masked_dialect_cannot_read_keeps_only_its_kind() {
    // Forms the guard refuses as read differently across databases, and
    // text that never ends, fall back to the kind alone.
    for text in [
        "SELECT a FROM t WHERE s = 'a\\' AND u = 'kanar07'",
        "SELECT $$kanar09$$",
        "SELECT a FROM t # kanar11",
        "SELECT a FROM t WHERE s = 'kanar16",
    ] {
        let kept = logged("postgres", text);
        assert!(is_kind_only(text, &kept), "{text} -> {kept}");
        assert!(kept.starts_with("SELECT ("), "{kept}");
    }
}

#[test]
fn a_dialect_without_a_corpus_keeps_only_the_statements_kind() {
    let text = "SELECT name FROM people WHERE ssn = '123-45-6789' AND age > 42";
    for id in KIND_ONLY_SQL {
        assert_eq!(logged(id, text), "SELECT (62 characters)", "{id}");
    }
    assert_eq!(logged("db2", "x"), "x (1 character)");
    assert_eq!(logged("db2", "  "), "(2 characters)");
}

/// Every other language, each with literals in its own forms.
const OTHER_LANGUAGES: &[(&str, &str)] = &[
    (
        "cql",
        "SELECT a FROM t WHERE s = 'kanar60' AND u = 5f3a9c1e-77b2-4d0e-9a61-0c2d8e4b6f13",
    ),
    ("cql", "SELECT a FROM t WHERE s = $$kanar61$$"),
    ("partiql", "SELECT * FROM \"t\" WHERE s = 'kanar62' AND n = .9137"),
    (
        "soql",
        "SELECT Id FROM Account WHERE Name = 'kanar63' AND CreatedDate > 2020-01-01T00:00:00Z",
    ),
    ("influxql", "SELECT * FROM m WHERE host =~ /kanar64/ AND v = 4271e5"),
    ("spl", "kanar65 index=main user=\"kanar66\" | head 5"),
    ("spl", "| tstats count where host=kanar67"),
    ("spl", "search kanar68 OR \"kanar69\""),
    ("logql", "{app=\"kanar70\"} |= `kanar71`"),
    ("logql", "rate({app=\"x\"} |~ \"kanar72\" [5m])"),
    ("logsql", "kanar73 AND user:kanar74"),
    ("logs-insights", "fields @message | filter @message like /kanar75/"),
    ("kql", "T | where x == \"kanar76\" // kanar77"),
    ("kql", "T | where x == @'kanar78' and y == 0x9137"),
    ("cypher", "MATCH (n {name: 'kanar79'}) RETURN n // kanar80"),
    ("cypher", "MATCH (n) WHERE n.s = \"kanar81\" /* kanar82 */ RETURN n"),
    ("promql", "up{job=\"kanar83\"} > .9137"),
    ("metricsql", "up{job=~`kanar84`}"),
    ("esql", "FROM logs | WHERE user == \"kanar85\" // kanar86"),
    ("esql", "FROM logs | WHERE user == \"\"\"kanar87\"\"\""),
    ("sparql", "SELECT ?s WHERE { ?s ?p \"kanar88\" } # kanar89"),
    ("sparql", "SELECT ?s WHERE { ?s ?p '''kanar90''' }"),
    ("aql", "FOR d IN c FILTER d.s == \"kanar91\" RETURN d // kanar92"),
    ("surrealql", "SELECT * FROM t WHERE s = \"kanar93\" -- kanar94"),
    ("solr", "SELECT id FROM c WHERE s = 'kanar95'"),
    ("mql", "db.c.find({email: \"kanar96\"})"),
    ("redis", "kanar97 x"),
    ("redis", "\"kanar98\" x"),
    ("a1", "'kanar99"),
];

#[test]
fn other_languages_keep_only_the_statements_kind() {
    for (id, text) in OTHER_LANGUAGES {
        let kept = logged(id, text);
        assert_no_canary(id, text, &kept);
        assert!(is_kind_only(text, &kept), "{id}: {text} -> {kept}");
    }
    assert_eq!(logged("spl", "kanar65 index=main | head 5"), "search (27 characters)");
    assert_eq!(logged("spl", "| tstats count"), "tstats (14 characters)");
    assert_eq!(logged("logsql", "error AND user:x"), "(16 characters)");
    assert_eq!(logged("cypher", "MATCH (n) RETURN n"), "MATCH (18 characters)");
}

/// The JSON languages, by dialect name.
const JSON_LANGUAGES: &[&str] = &[
    "mango",
    "mql",
    "firestore",
    "vector",
    "etcd",
    "azuretable",
    "meilisearch",
    "rtdb",
    "solr",
];

/// What the audit log keeps of `text` where the catalog knows `fields`
/// for every collection.
fn logged_knowing(id: &str, text: &str, fields: &[&str]) -> String {
    let dialect = dialect::by_name(id).unwrap_or_else(|| panic!("no dialect {id}"));
    let fields: Vec<String> = fields.iter().map(|f| f.to_string()).collect();
    audit::without_literals_knowing(dialect, text, &|_| fields.clone())
}

#[test]
fn a_json_query_keeps_known_keys_and_loses_its_values() {
    let text = r#"{"selector": {"email": "kanar100", "n": 9137, "x": 4271e5, "ok": true, "none": null, "tags": ["kanar101", 9137]}}"#;
    let fields = ["email", "n", "x", "ok", "none", "tags"];
    for id in JSON_LANGUAGES {
        assert_no_canary(id, text, &logged_knowing(id, text, &fields));
    }
    // `selector` is Mango's own key; the rest are fields the catalog knows.
    assert_eq!(
        logged_knowing("mango", text, &fields),
        r#"{"selector":{"email":"?","n":?,"x":?,"ok":?,"none":?,"tags":[?]}}"#
    );
    // Not one JSON value: only its kind.
    let kept = logged("mango", r#"{"selector": {"email": "kanar102"}"#);
    assert!(kept.starts_with('(') && !kept.contains("kanar"), "{kept}");
}

#[test]
fn a_json_key_the_catalog_does_not_know_is_masked() {
    // A map keyed by e-mail address: the key is the data.
    let text = r#"{"selector": {"kanar103@example.com": {"$eq": 1}, "email": "x"}}"#;
    for id in JSON_LANGUAGES {
        assert_no_canary(id, text, &logged(id, text));
        assert_no_canary(id, text, &logged_knowing(id, text, &["email"]));
    }
    // No catalog: every key but the language's own is masked.
    assert_eq!(logged("mango", text), r#"{"selector":{"?":{"$eq":?},"?":"?"}}"#);
    // The catalog knows `email` but not the address.
    assert_eq!(
        logged_knowing("mango", text, &["email"]),
        r#"{"selector":{"?":{"$eq":?},"email":"?"}}"#
    );
    // A known field is kept only for the collection that has it.
    let dialect = dialect::by_name("firestore").unwrap();
    let text = r#"{"collection": "people", "where": {"kanar104": {"==": 1}}}"#;
    let kept = audit::without_literals_knowing(dialect, text, &|collection| match collection {
        Some("other") => vec!["kanar104".to_string()],
        _ => Vec::new(),
    });
    assert_no_canary("firestore", text, &kept);
}

#[test]
fn redis_keeps_the_command_word_and_a1_its_range() {
    assert_eq!(logged("redis", "GET user:kanar110:ssn"), "GET ?");
    assert_eq!(logged("redis", "HGET \"kanar111 a\" 'kanar112'"), "HGET ? ?");
    assert_eq!(logged("a1", "People!A1:D50"), "People!A1:D50");
}

/// Dialects where a double-quoted token can be a string, whatever else
/// it can be: MySQL, BigQuery and Spark always; SQLite when no column has
/// the name; ClickHouse and SQL Server by setting.
const DOUBLE_QUOTE_STRINGS: &[&str] = &["sqlite", "mysql", "googlesql", "clickhouse", "spark", "tsql"];

#[test]
fn a_double_quoted_token_that_can_be_a_string_is_masked() {
    for id in DOUBLE_QUOTE_STRINGS {
        for text in [
            "SELECT a FROM t WHERE s = \"kanar120\"",
            "UPDATE t SET a = \"kanar121\" WHERE b = 1",
        ] {
            assert_no_canary(id, text, &logged(id, text));
        }
    }
}

/// Statements that set or carry a credential, each in some dialect's own
/// form. Bare words, quoted names and strings alike hold the secret.
const CREDENTIAL_STATEMENTS: &[&str] = &[
    "ALTER USER x IDENTIFIED BY \"kanar130\"",
    "ALTER USER x IDENTIFIED BY kanar131",
    "CREATE USER kanar132 IDENTIFIED WITH caching_sha2_password BY 'x'",
    "CREATE ROLE kanar133 LOGIN PASSWORD 'x'",
    "ALTER ROLE r WITH PASSWORD kanar134",
    "CREATE LOGIN kanar135 WITH PASSWORD = 'x'",
    "SET PASSWORD FOR u = kanar136",
    "CREATE SECRET s (TYPE s3, KEY_ID 'x', SECRET kanar137)",
    "CREATE OR REPLACE PERSISTENT SECRET s (TYPE gcs, SECRET kanar138)",
    "CREATE CREDENTIAL c WITH IDENTITY = kanar139, SECRET = 'x'",
    "CREATE DATABASE SCOPED CREDENTIAL c WITH IDENTITY = kanar140",
    "GRANT ALL ON db.* TO u IDENTIFIED BY kanar141",
    "COPY t FROM 's3://b/k' ACCESS_KEY_ID kanar142 SECRET_ACCESS_KEY kanar143",
    "COPY t FROM 's3://b/k' CREDENTIALS 'aws_iam_role=x' SESSION_TOKEN kanar144",
    "CREATE STAGE s URL = 's3://b' CREDENTIALS = (AWS_KEY_ID = kanar145 AWS_SECRET_KEY = kanar146)",
    "ALTER USER u SET RSA_PUBLIC_KEY = kanar147",
    "SELECT 1; ALTER USER kanar148 IDENTIFIED BY x",
    "CREATE DATABASE LINK l CONNECT TO u IDENTIFIED BY kanar149 USING 'x'",
    "CREATE USER MAPPING FOR u SERVER s OPTIONS (user 'u', password kanar150)",
    "CHANGE REPLICATION SOURCE TO SOURCE_USER = u, SOURCE_PASSWORD = kanar151",
];

/// Whether `kept` is a statement's kind, and perhaps the name of what it
/// sets or makes, with no length: `CREATE STAGE s`.
fn is_kind_and_name(kept: &str) -> bool {
    kept.split(' ')
        .all(|w| !w.is_empty() && w.chars().all(|c| c.is_ascii_alphanumeric() || "_.@".contains(c)))
}

#[test]
fn a_statement_that_carries_a_credential_keeps_only_its_kind() {
    for id in MASKED_SQL {
        for text in CREDENTIAL_STATEMENTS {
            let kept = logged(id, text);
            assert_no_canary(id, text, &kept);
            assert!(is_kind_and_name(&kept), "{id}: {text} -> {kept}");
        }
    }
    for text in [
        "AUTH kanar152",
        "AUTH default kanar153",
        "ACL SETUSER kanar154 on >kanar155",
        "CONFIG SET requirepass kanar156",
        "HELLO 3 AUTH u kanar157",
        "MIGRATE h 6379 k 0 5000 AUTH kanar158",
    ] {
        let kept = logged("redis", text);
        assert_no_canary("redis", text, &kept);
        assert_eq!(kept, text.split(' ').next().unwrap(), "redis: {text}");
    }
}

/// Data loaded inline rather than written as a `VALUES` list.
const INLINE_DATA: &[&str] = &[
    "INSERT INTO t FORMAT CSV kanar160,kanar161",
    "INSERT INTO t FORMAT TabSeparated\nkanar162\tx",
    "INSERT INTO t (a, b) FORMAT Values (kanar163, x)",
    "INSERT INTO t (a, b) kanar164 x",
    "COPY t (a, b) FROM STDIN;\nkanar165 kanar166",
    "COPY t FROM STDIN WITH (FORMAT csv);\nkanar167,x",
];

#[test]
fn inline_data_keeps_only_its_kind() {
    for id in MASKED_SQL {
        for text in INLINE_DATA {
            let kept = logged(id, text);
            assert_no_canary(id, text, &kept);
            assert!(is_kind_and_name(&kept) && !kept.contains(' '), "{id}: {text} -> {kept}");
        }
    }
    // A load written as `VALUES` or from a query keeps its shape.
    assert_eq!(
        logged("clickhouse", "INSERT INTO t (a) VALUES ('x')"),
        "INSERT INTO t (a) VALUES (?)"
    );
    assert_eq!(
        logged("postgres", "INSERT INTO t SELECT a FROM u WHERE b = 1"),
        "INSERT INTO t SELECT a FROM u WHERE b = ?"
    );
}

/// Statements that set a setting, attach a database, connect, or make or
/// change what holds a credential, each as (kind, target name, text). The
/// log keeps their kind and target name and never a value, however the
/// value is written: a bare word, a string, a double-quoted token, a
/// dotted name. A user name is part of a login, so CONNECT and the
/// statements that make a user, role or login name none.
const NAMED_ONLY: &[(&str, &str, &str)] = &[
    (
        "SET",
        "fs.azure.account.key.acct.dfs.core.windows.net",
        "SET fs.azure.account.key.acct.dfs.core.windows.net = kanar200",
    ),
    ("SET", "fs.s3a.access.key", "SET fs.s3a.access.key = AKIAKANAR201"),
    ("SET", "fs.s3a.secret.key", "SET fs.s3a.secret.key=kanar202"),
    ("SET", "x.apikey", "SET x.apikey = kanar203"),
    ("SET", "x", "SET x = \"kanar204\""),
    ("SET", "x", "SET x TO 'kanar205'"),
    ("SET", "x", "SET SESSION x = kanar206.kanar207"),
    ("SET", "PASSWORD", "SET PASSWORD FOR kanar208 = kanar209"),
    ("PRAGMA", "key", "PRAGMA key = 'kanar210'"),
    ("PRAGMA", "key", "PRAGMA key = kanar211"),
    ("PRAGMA", "main.key", "PRAGMA main.key = \"kanar212\""),
    ("ATTACH", "a", "ATTACH DATABASE 'kanar213.db' AS a KEY kanar214"),
    ("ATTACH", "a", "ATTACH 'kanar215.db' AS a KEY 'kanar216'"),
    ("CONNECT", "", "CONNECT kanar217/kanar218"),
    ("CONNECT", "", "CONNECT kanar219/kanar220@kanar221"),
    ("CREATE USER", "", "CREATE USER kanar222 WITH PASSWORD kanar223"),
    ("ALTER ROLE", "", "ALTER ROLE kanar224 SET search_path = kanar225"),
    ("CREATE LOGIN", "", "CREATE LOGIN kanar226 WITH PASSWORD = 'kanar227'"),
    (
        "CREATE USER MAPPING",
        "",
        "CREATE USER MAPPING FOR kanar228 SERVER s OPTIONS (user 'u', password 'kanar229')",
    ),
    (
        "CREATE SECRET",
        "s",
        "CREATE SECRET s (TYPE s3, KEY_ID kanar230, SECRET kanar231)",
    ),
    (
        "CREATE SECRET",
        "s",
        "CREATE OR REPLACE PERSISTENT SECRET IF NOT EXISTS s (TYPE gcs, SECRET kanar232)",
    ),
    (
        "CREATE CREDENTIAL",
        "c",
        "CREATE CREDENTIAL c WITH IDENTITY = kanar233, SECRET = kanar234",
    ),
    (
        "CREATE STAGE",
        "st",
        "CREATE STAGE st URL = 's3://kanar235' CREDENTIALS = (AWS_KEY_ID = kanar236)",
    ),
    (
        "ALTER STAGE",
        "st",
        "ALTER STAGE st SET ENCRYPTION = (MASTER_KEY = kanar237)",
    ),
    (
        "CREATE STORAGE INTEGRATION",
        "i",
        "CREATE STORAGE INTEGRATION i TYPE = EXTERNAL_STAGE STORAGE_AWS_ROLE_ARN = kanar238",
    ),
    (
        "CREATE API INTEGRATION",
        "i",
        "CREATE API INTEGRATION i API_KEY = kanar239 ENABLED = TRUE",
    ),
    (
        "CREATE NOTIFICATION INTEGRATION",
        "n",
        "CREATE NOTIFICATION INTEGRATION n WEBHOOK_SECRET = kanar240",
    ),
    (
        "CREATE EXTERNAL DATA SOURCE",
        "d",
        "CREATE EXTERNAL DATA SOURCE d WITH (LOCATION = kanar241, CREDENTIAL = kanar242)",
    ),
    (
        "CREATE SERVER",
        "fs",
        "CREATE SERVER fs FOREIGN DATA WRAPPER w OPTIONS (host 'kanar243', dbname kanar244)",
    ),
    (
        "CREATE FOREIGN SERVER",
        "fs",
        "CREATE FOREIGN SERVER fs OPTIONS (token kanar245)",
    ),
    ("ALTER SERVER", "fs", "ALTER SERVER fs OPTIONS (SET host kanar246)"),
];

/// `kind` and `target` as the log writes them, with no length.
fn named(kind: &str, target: &str) -> String {
    match target {
        "" => kind.to_string(),
        target => format!("{kind} {target}"),
    }
}

#[test]
fn settings_connections_and_credential_holders_keep_their_kind_and_name_only() {
    for id in MASKED_SQL {
        for (kind, target, text) in NAMED_ONLY {
            let kept = logged(id, text);
            assert_no_canary(id, text, &kept);
            assert_eq!(kept, named(kind, target), "{id}: {text}");
        }
    }
    for id in KIND_ONLY_SQL {
        for (_, _, text) in NAMED_ONLY {
            assert_no_canary(id, text, &logged(id, text));
        }
    }
    // Among other statements, the text keeps only its first kind.
    let text = "SELECT a FROM t; SET fs.s3a.access.key = kanar247";
    for id in MASKED_SQL {
        assert_eq!(logged(id, text), "SELECT", "{id}");
    }
}

#[test]
fn a_dollar_key_is_kept_only_when_the_language_defines_it() {
    // `$` and a name is a key like any other unless it is one of the
    // language's own operators.
    let text = r#"{"selector": {"$kanar250": 1, "a": {"$eq": 2, "$kanar251": 3}}}"#;
    for id in JSON_LANGUAGES {
        assert_no_canary(id, text, &logged(id, text));
    }
    assert_eq!(logged("mango", text), r#"{"selector":{"?":?,"?":{"$eq":?,"?":?}}}"#);
    let text = r#"{"aggregate": "people", "pipeline": [{"$match": {"$kanar252": 1, "age": {"$gt": 9137}}}]}"#;
    let kept = logged_knowing("mql", text, &["age"]);
    assert_no_canary("mql", text, &kept);
    assert_eq!(
        kept,
        r#"{"aggregate":"?","pipeline":[{"$match":{"?":?,"age":{"$gt":?}}}]}"#
    );
}

/// A statement that holds a password or a key, or data loaded inline,
/// is logged by its kind (and target name where one is kept) with no
/// length: how long it is gives away a little of what it holds.
#[test]
fn a_statement_that_may_hold_a_secret_is_logged_without_its_length() {
    for (id, text, kept) in [
        ("postgres", "SET fs.s3a.access.key = kanar260", "SET fs.s3a.access.key"),
        ("spark", "SET fs.s3a.access.key = kanar261", "SET fs.s3a.access.key"),
        ("mysql", "CREATE USER kanar262 IDENTIFIED BY 'kanar263'", "CREATE USER"),
        ("sqlite", "PRAGMA key = 'kanar264'", "PRAGMA key"),
        ("oracle", "CONNECT kanar265/kanar266@kanar267", "CONNECT"),
        ("mysql", "GRANT ALL ON db.* TO u IDENTIFIED BY kanar268", "GRANT"),
        ("redshift", "COPY t FROM 's3://b' ACCESS_KEY_ID kanar269", "COPY"),
        ("clickhouse", "INSERT INTO t FORMAT CSV kanar270,kanar271", "INSERT"),
        (
            "postgres",
            "SELECT 1; ALTER USER kanar272 PASSWORD 'kanar273'",
            "SELECT",
        ),
        // Text the lexers cannot read, and dialects without a corpus.
        ("postgres", "SET x = $$kanar274$$", "SET"),
        ("db2", "SET x = kanar275", "SET"),
        ("redis", "AUTH kanar276", "AUTH"),
        ("redis", "CONFIG SET requirepass kanar277", "CONFIG"),
        // Other languages' own ways to make a user with a password.
        (
            "surrealql",
            "DEFINE USER kanar278 ON ROOT PASSWORD 'kanar279'",
            "DEFINE",
        ),
        (
            "cypher",
            "CALL dbms.security.createUser('kanar286', 'kanar287')",
            "CALL",
        ),
    ] {
        assert_eq!(logged(id, text), kept, "{id}: {text}");
    }
}

/// Decided, not overlooked: a secret's, a stage's and a server's own name
/// is kept, so the log says which one was made or changed. Only what
/// follows the name may be a value, and none of that is kept. A user's,
/// role's or login's name is not kept: it is half of a login.
#[test]
fn a_secrets_stages_and_servers_name_is_kept_by_design() {
    for id in MASKED_SQL {
        for (text, kept) in [
            ("CREATE SECRET s (TYPE s3, SECRET kanar280)", "CREATE SECRET s"),
            (
                "CREATE STAGE st URL = 's3://kanar281' CREDENTIALS = (AWS_KEY_ID = kanar282)",
                "CREATE STAGE st",
            ),
            (
                "CREATE SERVER fs FOREIGN DATA WRAPPER w OPTIONS (password 'kanar283')",
                "CREATE SERVER fs",
            ),
            ("CREATE USER kanar284 PASSWORD 'kanar285'", "CREATE USER"),
        ] {
            assert_eq!(logged(id, text), kept, "{id}: {text}");
        }
    }
}
