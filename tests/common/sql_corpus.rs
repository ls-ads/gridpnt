//! Valid SQL per dialect profile: what the SQL engine must read without a
//! syntax error. Realistic queries, one feature or more each, collected
//! from the engines' documentation and from gridpnt's own docs pages.

#![allow(dead_code)]

/// Valid in every profile of wave L2: generic, PostgreSQL, MySQL, SQLite
/// and DuckDB.
pub const COMMON: &[&str] = &[
    "SELECT 1",
    "SELECT a, b AS c, t.d FROM t",
    "SELECT * FROM t WHERE a = 1 AND (b < 2 OR c >= 3)",
    "SELECT count(*), max(price) FROM orders GROUP BY customer_id HAVING count(*) > 2",
    "SELECT o.id, c.name FROM orders o JOIN customers c ON c.id = o.customer_id LEFT JOIN items i ON i.order_id = o.id",
    "SELECT * FROM a CROSS JOIN b",
    "SELECT * FROM a INNER JOIN b USING (id)",
    "SELECT * FROM a NATURAL JOIN b",
    "SELECT * FROM a LEFT OUTER JOIN b ON a.id = b.a_id RIGHT JOIN c ON c.id = b.c_id",
    "SELECT x FROM (SELECT 1 AS x) AS sub",
    "SELECT * FROM t WHERE id IN (SELECT id FROM u WHERE u.flag = 1)",
    "SELECT * FROM t WHERE EXISTS (SELECT 1 FROM u WHERE u.t_id = t.id)",
    "SELECT * FROM t WHERE NOT EXISTS (SELECT 1 FROM u)",
    "SELECT * FROM t WHERE name LIKE 'a%' AND id NOT IN (1, 2, 3)",
    "SELECT * FROM t WHERE created BETWEEN '2024-01-01' AND '2024-12-31' AND x NOT BETWEEN 1 AND 2",
    "SELECT CASE WHEN a > 0 THEN 'pos' WHEN a < 0 THEN 'neg' ELSE 'zero' END AS sign FROM t",
    "SELECT CASE a WHEN 1 THEN 'one' ELSE 'other' END FROM t",
    "SELECT CAST(a AS INTEGER), COALESCE(b, 0), NULLIF(c, '') FROM t",
    "WITH recent AS (SELECT * FROM orders WHERE total > 10) SELECT * FROM recent",
    "WITH a AS (SELECT 1 AS x), b AS (SELECT x FROM a) SELECT * FROM b",
    "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 10) SELECT i FROM n",
    "SELECT a FROM t UNION SELECT a FROM u UNION ALL SELECT a FROM v",
    "SELECT a FROM t INTERSECT SELECT a FROM u",
    "SELECT a FROM t EXCEPT SELECT a FROM u",
    "(SELECT a FROM t) UNION (SELECT a FROM u) ORDER BY a",
    "SELECT row_number() OVER (PARTITION BY dept ORDER BY salary DESC) AS rn FROM emp",
    "SELECT sum(x) OVER (ORDER BY d ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) FROM t",
    "SELECT sum(x) OVER (ORDER BY d ROWS BETWEEN 2 PRECEDING AND 1 FOLLOWING) FROM t",
    "SELECT avg(x) OVER w FROM t WINDOW w AS (PARTITION BY g)",
    "SELECT lag(x, 1) OVER (ORDER BY d), rank() OVER (ORDER BY y DESC) FROM t",
    "INSERT INTO t (a, b) VALUES (1, 'x'), (2, 'y')",
    "INSERT INTO t SELECT * FROM u",
    "INSERT INTO t (a) SELECT b FROM u WHERE c > 1",
    "UPDATE t SET a = 1, b = b + 1 WHERE id = 3",
    "DELETE FROM t WHERE id = 3",
    "CREATE TABLE people (id INTEGER PRIMARY KEY, name TEXT NOT NULL, age INTEGER DEFAULT 0, CHECK (age >= 0))",
    "CREATE TABLE IF NOT EXISTS kids (id INTEGER, parent_id INTEGER REFERENCES people (id), UNIQUE (id))",
    "CREATE INDEX idx_people_name ON people (name)",
    "CREATE VIEW adults AS SELECT * FROM people WHERE age >= 18",
    "DROP TABLE IF EXISTS people",
    "DROP VIEW adults",
    "ALTER TABLE people ADD COLUMN email TEXT",
    "SELECT -a, +b, NOT c FROM t",
    "SELECT a || b FROM t",
    "SELECT * FROM t ORDER BY 1, 2 DESC",
    "SELECT * FROM t LIMIT 10",
    "SELECT * FROM t LIMIT 10 OFFSET 5",
    "SELECT * FROM t t1, t t2 WHERE t1.id = t2.parent_id",
    "SELECT lower(name), upper(name), length(name), substr(name, 1, 2) FROM t",
    "SELECT * FROM t WHERE a IS NULL OR b IS NOT NULL",
    "SELECT a, count(*) FROM t GROUP BY a ORDER BY count(*) DESC",
    "SELECT * FROM t WHERE x = (SELECT max(x) FROM t)",
    "EXPLAIN SELECT * FROM t",
    "SELECT 1.5, .5, 1e10, 'str', NULL, TRUE, FALSE",
    "SELECT * FROM t WHERE a <> b AND c != d AND e <= f",
    "SELECT CURRENT_TIMESTAMP, CURRENT_DATE",
    "SELECT a * (b + c) / 2 - d % 3 FROM t",
    "SELECT * FROM t WHERE (a, b) = (1, 2)",
    "SELECT count(DISTINCT a) FROM t",
    "SELECT a FROM t -- a trailing note",
    "/* a header */ SELECT a /* inline */ FROM t",
    "BEGIN",
    "COMMIT",
    "ROLLBACK",
    "SELECT * FROM t WHERE a IN (SELECT b FROM u UNION SELECT c FROM v)",
    "SELECT t.* FROM t",
    "SELECT max(a) AS m FROM t GROUP BY b HAVING max(a) > 1 ORDER BY m",
    "SELECT * FROM (SELECT * FROM (SELECT 1 AS x) AS a) AS b",
    "SELECT abs(-1), round(2.5), floor(1.2), ceil(1.2)",
    "SELECT * FROM t WHERE a LIKE '%x%' ESCAPE '!'",
    // A placeholder written against its comparison.
    "SELECT * FROM t WHERE a=? AND b<>? AND c>=?",
];

/// PostgreSQL and the engines that speak it.
pub const POSTGRES: &[&str] = &[
    "SELECT a::text, b::numeric(10,2), '{1,2}'::int[] FROM t",
    "SELECT DISTINCT ON (customer_id) customer_id, created_at FROM orders ORDER BY customer_id, created_at DESC",
    "SELECT * FROM t WHERE data @> '{\"a\": 1}'::jsonb AND data->>'b' = 'x' AND tags && ARRAY['x', 'y']",
    "SELECT data ? 'key', data ?| array['a'], data #>> '{a,b}' FROM t",
    "SELECT ARRAY[1, 2, 3], (ARRAY[1, 2, 3])[1], arr[1:2], arr[:2] FROM t",
    "SELECT * FROM t WHERE name ILIKE '%a%' AND name SIMILAR TO 'a%' AND name ~* '^a' AND name !~ 'b'",
    "SELECT * FROM generate_series(1, 10) AS g(n)",
    "SELECT * FROM t, LATERAL (SELECT * FROM u WHERE u.t_id = t.id LIMIT 1) AS u1",
    "SELECT * FROM unnest(ARRAY[1, 2]) WITH ORDINALITY AS u(x, i)",
    "SELECT count(*) FILTER (WHERE x > 1), percentile_cont(0.5) WITHIN GROUP (ORDER BY y) FROM t",
    "SELECT string_agg(name, ', ' ORDER BY name), array_agg(DISTINCT x ORDER BY x) FROM t",
    "SELECT a, b, sum(c) FROM t GROUP BY ROLLUP (a, b)",
    "SELECT a, b, sum(c) FROM t GROUP BY GROUPING SETS ((a), (b), ())",
    "SELECT a FROM t GROUP BY CUBE (a, b)",
    "SELECT * FROM t FETCH FIRST 10 ROWS ONLY",
    "SELECT * FROM t ORDER BY a OFFSET 5 ROWS FETCH NEXT 10 ROWS WITH TIES",
    "SELECT * FROM t FOR UPDATE SKIP LOCKED",
    "SELECT * FROM t FOR NO KEY UPDATE OF t NOWAIT",
    "SELECT * FROM t LIMIT ALL",
    "INSERT INTO t (id, name) VALUES (1, 'a') ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name RETURNING id",
    "INSERT INTO t VALUES (1) ON CONFLICT DO NOTHING",
    "INSERT INTO t AS x VALUES (1) ON CONFLICT ON CONSTRAINT t_pkey DO UPDATE SET n = x.n + 1 WHERE x.n < 5",
    "INSERT INTO t DEFAULT VALUES",
    "UPDATE t SET a = u.a FROM u WHERE u.id = t.id RETURNING t.*",
    "UPDATE t SET (a, b) = (1, 2) WHERE id = 1",
    "DELETE FROM t USING u WHERE u.id = t.id RETURNING *",
    "WITH moved AS (DELETE FROM a WHERE x RETURNING *) INSERT INTO b SELECT * FROM moved",
    "MERGE INTO t USING s ON t.id = s.id WHEN MATCHED THEN UPDATE SET v = s.v WHEN NOT MATCHED THEN INSERT (id, v) VALUES (s.id, s.v)",
    "MERGE INTO t AS x USING (SELECT 1 AS id) AS s ON x.id = s.id WHEN MATCHED AND x.v > 1 THEN DELETE WHEN NOT MATCHED THEN DO NOTHING",
    "SELECT $1::int, $2",
    "SELECT E'line\\n', $$dollar$$, $q$quoted$q$, B'101', X'1F'",
    "SELECT now() AT TIME ZONE 'UTC', interval '1 day', date '2024-01-01', timestamp with time zone '2024-01-01 00:00'",
    "SELECT extract(year FROM created_at), date_trunc('month', created_at) FROM t",
    "SELECT x IS DISTINCT FROM y, x IS NOT DISTINCT FROM y FROM t",
    "SELECT * FROM t WHERE (a, b) IN (SELECT a, b FROM u)",
    "SELECT * FROM t WHERE a = ANY (ARRAY[1, 2]) AND b > ALL (SELECT b FROM u)",
    "SELECT ROW(1, 'a'), (t.composite).field FROM t",
    "CREATE TABLE IF NOT EXISTS t (id bigserial PRIMARY KEY, tags text[] DEFAULT '{}', created timestamptz NOT NULL DEFAULT now(), meta jsonb, CONSTRAINT t_meta_check CHECK (meta IS NOT NULL))",
    "CREATE TABLE t2 (LIKE t INCLUDING ALL) INHERITS (base)",
    "CREATE MATERIALIZED VIEW mv AS SELECT * FROM t WITH NO DATA",
    "CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS i ON t USING btree (lower(name)) WHERE deleted IS NULL",
    "ALTER TABLE t ADD CONSTRAINT fk FOREIGN KEY (u_id) REFERENCES u (id) ON DELETE CASCADE",
    "ALTER TABLE t RENAME COLUMN a TO b",
    "COPY t TO STDOUT WITH (FORMAT csv)",
    "COPY (SELECT * FROM t) TO STDOUT",
    "VACUUM ANALYZE t",
    "SET search_path TO public, app",
    "SET LOCAL statement_timeout = '5s'",
    "SHOW search_path",
    "RESET ALL",
    "GRANT SELECT ON t TO bob",
    "CREATE FUNCTION f(a int) RETURNS int LANGUAGE sql AS $$ SELECT a + 1 $$",
    "TABLE t",
    "VALUES (1, 'a'), (2, 'b')",
    "SELECT * FROM ONLY t",
    "SELECT * FROM t TABLESAMPLE SYSTEM (10) REPEATABLE (42)",
    "SELECT * FROM t WHERE x ISNULL OR y NOTNULL",
    "EXPLAIN (ANALYZE, BUFFERS) SELECT * FROM t",
    "EXPLAIN ANALYZE UPDATE t SET a = 1",
    "SELECT a FROM t ORDER BY a USING >",
    "SELECT jsonb_build_object('a', 1) -> 'a', '{\"a\":[1,2]}'::jsonb #> '{a,0}'",
    "SELECT * FROM t WHERE tsv @@ to_tsquery('cat & dog')",
    "SELECT CURRENT_USER, SESSION_USER, USER, CURRENT_SCHEMA, CURRENT_CATALOG",
    "SELECT x COLLATE \"C\" FROM t",
    "CREATE TEMP TABLE tmp AS SELECT 1 AS x",
    "SELECT * FROM t1 FULL OUTER JOIN t2 ON t1.id = t2.id",
    "SELECT * INTO new_table FROM t",
    "SELECT a FROM t WHERE b = 1 UNION ALL SELECT a FROM u ORDER BY a LIMIT 5",
    "SELECT * FROM t ORDER BY a NULLS FIRST, b DESC NULLS LAST",
    "SELECT 2 ^ 3, |/ 16, @ -5, 5 !~~ 'x'",
    "SELECT * FROM ROWS FROM (generate_series(1, 2), generate_series(3, 4)) AS x(a, b)",
    "SELECT point(1, 2) <-> point(3, 4)",
    "SELECT * FROM t WHERE ts > now() - interval '7 days'",
    "SELECT format('%s', name), concat_ws(',', a, b), split_part(s, '.', 1) FROM t",
    "SELECT GROUPING(a, b) FROM t GROUP BY ROLLUP (a, b)",
    "LISTEN chan",
    "NOTIFY chan, 'payload'",
    "PREPARE q (int) AS SELECT * FROM t WHERE id = $1",
    "EXECUTE q (1)",
    "LOCK TABLE t IN ACCESS EXCLUSIVE MODE",
    "REFRESH MATERIALIZED VIEW CONCURRENTLY mv",
    "COMMENT ON TABLE t IS 'people'",
    "SELECT * FROM t WHERE id = $1 FOR SHARE",
    "SELECT 'a' || 'b' || 'c'",
    "SELECT overlay('abc' PLACING 'x' FROM 2 FOR 1), position('b' IN 'abc'), substring('abc' FROM 2 FOR 1), trim(BOTH 'x' FROM 'xax')",
    // SQL/XML, whose element names are written as names.
    "SELECT xmlelement(name item, xmlattributes(id AS code, 'x' AS kind), total) FROM orders",
    "SELECT xmlelement(NAME \"order\", xmlforest(id, total AS amount)), xmlpi(name php, 'echo 1')",
    // psql's variables, as a value, a string and a name.
    "SELECT :\"column\" FROM :\"schema\".t WHERE id = :id AND name = :'name'",
    // psycopg's placeholders; `a %s` is still `a` modulo `s`.
    "SELECT * FROM t WHERE a = %s AND b IN (%s, %s) AND c = %(name)s LIMIT %s",
    "INSERT INTO t (a, b) VALUES (%(a)s, %(b)s) RETURNING id",
    "SELECT a %s, a % 2 FROM t",
];

/// MySQL and the engines that speak it.
pub const MYSQL: &[&str] = &[
    "SELECT `id`, `name` FROM `my db`.`people` WHERE `age` > 18",
    "SELECT * FROM t LIMIT 5, 10",
    "SELECT SQL_CALC_FOUND_ROWS * FROM t",
    "SELECT DISTINCT SQL_NO_CACHE a FROM t",
    "SELECT * FROM t USE INDEX (idx_a) WHERE a = 1",
    "SELECT * FROM t FORCE INDEX FOR JOIN (idx) JOIN u ON u.id = t.id",
    "SELECT * FROM t AS x IGNORE KEY (k) WHERE x.a = 1",
    "SELECT * FROM a STRAIGHT_JOIN b ON a.id = b.id",
    "SELECT DATE_ADD(NOW(), INTERVAL 1 DAY), DATE_SUB(d, INTERVAL 2 HOUR) FROM t",
    "SELECT d + INTERVAL 1 MONTH, TIMESTAMPDIFF(DAY, a, b) FROM t",
    "SELECT a DIV b, a MOD b, a XOR b, a ^ b FROM t",
    "SELECT * FROM t WHERE name REGEXP '^a' OR name RLIKE 'b' OR name SOUNDS LIKE 'x' OR name NOT REGEXP 'c'",
    "SELECT a <=> b, a && b, a || b, !a FROM t",
    "SELECT @var := 1, @@session.sql_mode, @@GLOBAL.max_connections",
    "SELECT * FROM t WHERE MATCH (title, body) AGAINST ('database' IN NATURAL LANGUAGE MODE)",
    "SELECT CONVERT(x, CHAR), CONVERT(y USING utf8mb4), CAST(z AS UNSIGNED), CAST(w AS SIGNED INTEGER) FROM t",
    "SELECT a, count(*) FROM t GROUP BY a WITH ROLLUP",
    "SELECT * FROM t FOR UPDATE NOWAIT",
    "SELECT * FROM t LOCK IN SHARE MODE",
    "SELECT \"double quoted string\", 'single'",
    "SELECT 'it\\'s', \"say \\\"hi\\\"\"",
    "INSERT INTO t (a) VALUES (1) ON DUPLICATE KEY UPDATE a = VALUES(a)",
    "INSERT INTO t (a) VALUES (1) AS new ON DUPLICATE KEY UPDATE a = new.a",
    "INSERT IGNORE INTO t VALUES (1)",
    "INSERT INTO t SET a = 1, b = 2",
    "INSERT LOW_PRIORITY t (a) VALUES (1)",
    "REPLACE INTO t (a) VALUES (1)",
    "UPDATE t1 JOIN t2 ON t1.id = t2.id SET t1.a = t2.a WHERE t2.b = 1",
    "UPDATE t1, t2 SET t1.a = t2.a WHERE t1.id = t2.id",
    "UPDATE LOW_PRIORITY IGNORE t SET a = 1 ORDER BY id LIMIT 10",
    "DELETE t1, t2 FROM t1 JOIN t2 ON t1.id = t2.id WHERE t1.x = 1",
    "DELETE FROM t1, t2 USING t1 JOIN t2 ON t1.id = t2.id",
    "DELETE FROM t WHERE a = 1 ORDER BY id LIMIT 10",
    "CREATE TABLE t (id INT UNSIGNED NOT NULL AUTO_INCREMENT, name VARCHAR(255) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin, status ENUM('a', 'b') DEFAULT 'a', PRIMARY KEY (id), KEY idx_name (name), UNIQUE KEY uq (status, name)) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4",
    "CREATE TABLE t2 (a INT, INDEX (a), FULLTEXT KEY ft (b), b TEXT, updated TIMESTAMP DEFAULT CURRENT_TIMESTAMP ON UPDATE CURRENT_TIMESTAMP)",
    "SHOW TABLES",
    "SHOW COLUMNS FROM t",
    "SHOW CREATE TABLE t",
    "SHOW FULL PROCESSLIST",
    "DESCRIBE t",
    "DESC t",
    "EXPLAIN t",
    "EXPLAIN FORMAT=JSON SELECT * FROM t",
    "USE mydb",
    "SET NAMES utf8mb4",
    "SET @a = 1",
    "SET SESSION sql_mode = 'TRADITIONAL', @b = 2",
    "SELECT * FROM t # comment",
    "SELECT JSON_EXTRACT(doc, '$.a'), doc->'$.b', doc->>'$.c' FROM t",
    "SELECT * FROM t WHERE 3 MEMBER OF (doc->'$.list')",
    "SELECT IF(a > 1, 'x', 'y'), IFNULL(b, 0) FROM t",
    "SELECT 1 FROM DUAL",
    "SELECT LEFT(name, 3), RIGHT(name, 2), INSERT(s, 1, 2, 'x'), REPLACE(s, 'a', 'b') FROM t",
    "SELECT x FROM t WHERE y = 0x1F OR z = b'101' OR w = X'0A'",
    "SELECT _utf8mb4'abc' COLLATE utf8mb4_unicode_ci",
    "LOCK TABLES t READ",
    "UNLOCK TABLES",
    "SELECT * FROM t PARTITION (p0, p1)",
    "TABLE t",
    "VALUES ROW(1, 2), ROW(3, 4)",
    "SELECT CAST('1' AS CHAR CHARACTER SET utf8mb4)",
    "SELECT BINARY 'a' = 'A'",
    "SELECT GROUP_CONCAT(DISTINCT name ORDER BY name SEPARATOR ', ') FROM t",
    "SELECT * FROM t WHERE a = ? AND b = ?",
    "SELECT * FROM JSON_TABLE(doc, '$[*]' COLUMNS (id INT PATH '$.id')) AS jt",
    "SELECT 1st_place FROM results",
    "SELECT * FROM t WHERE a = 1 /*!50100 AND b = 2 */",
    "SELECT * FROM t ORDER BY a LIMIT 10 OFFSET 20",
    "WITH cte AS (SELECT 1 AS a) SELECT a FROM cte",
    "SELECT * FROM t1 LEFT JOIN t2 USING (id) WHERE t2.id IS NULL",
    "SELECT a, b, ROW_NUMBER() OVER w FROM t WINDOW w AS (ORDER BY a)",
    "SELECT UTC_TIMESTAMP, CURRENT_USER, LOCALTIME",
    "ALTER TABLE t ADD COLUMN c INT AFTER b",
    "OPTIMIZE TABLE t",
    "KILL QUERY 42",
    // A bracketed list of tables in a join.
    "SELECT * FROM t1 LEFT JOIN (t2, t3, t4) ON (t2.a = t1.a AND t3.b = t1.b AND t4.c = t1.c)",
    // PyMySQL's placeholders.
    "SELECT * FROM t WHERE a = %s AND b = %(b)s",
];

/// SQLite and the engines that speak it.
pub const SQLITE: &[&str] = &[
    "SELECT [my col], \"x\", `y` FROM [my table]",
    "SELECT * FROM t LIMIT 5, 10",
    "INSERT OR REPLACE INTO t (a) VALUES (1)",
    "INSERT OR IGNORE INTO t VALUES (1)",
    "REPLACE INTO t VALUES (1)",
    "INSERT INTO t VALUES (1) ON CONFLICT (a) DO UPDATE SET b = excluded.b WHERE b IS NOT excluded.b",
    "INSERT INTO t DEFAULT VALUES",
    "UPDATE OR ROLLBACK t SET a = 1",
    "UPDATE t SET a = u.a FROM u WHERE u.id = t.id",
    "DELETE FROM t WHERE rowid = 1 RETURNING *",
    "SELECT * FROM t WHERE name GLOB 'a*' OR name MATCH 'x' OR name REGEXP 'y' OR name NOT GLOB 'z'",
    "SELECT * FROM t WHERE a IS b AND c IS NOT d",
    "SELECT * FROM t INDEXED BY idx WHERE a = 1",
    "SELECT * FROM t NOT INDEXED",
    "SELECT json_extract(doc, '$.a'), doc -> '$.b', doc ->> 'c' FROM t",
    "SELECT * FROM json_each('[1,2]')",
    "SELECT * FROM pragma_table_info('t')",
    "PRAGMA table_info(t)",
    "PRAGMA foreign_keys = ON",
    "PRAGMA main.journal_mode",
    "ATTACH DATABASE 'other.db' AS other",
    "DETACH other",
    "VACUUM",
    "ANALYZE",
    "REINDEX t",
    "CREATE TABLE t (a, b INTEGER, c TEXT COLLATE NOCASE, PRIMARY KEY (a, b)) WITHOUT ROWID",
    "CREATE TABLE t (id INTEGER PRIMARY KEY AUTOINCREMENT, x ANY) STRICT",
    "CREATE TABLE t (a VARYING CHARACTER(255), b UNSIGNED BIG INT, c INTEGER NOT NULL ON CONFLICT REPLACE)",
    "CREATE VIRTUAL TABLE docs USING fts5(title, body)",
    "CREATE TEMP VIEW v AS SELECT 1",
    "CREATE INDEX IF NOT EXISTS i ON t (a COLLATE NOCASE DESC) WHERE a > 0",
    "EXPLAIN QUERY PLAN SELECT * FROM t",
    "BEGIN IMMEDIATE",
    "BEGIN DEFERRED TRANSACTION",
    "SAVEPOINT a",
    "RELEASE a",
    "SELECT ?1, :name, @n, $v, ?",
    "SELECT CAST(x AS INTEGER), typeof(x), x COLLATE NOCASE FROM t",
    "SELECT * FROM t WHERE a NOTNULL OR b ISNULL OR c NOT NULL",
    "WITH t(x) AS MATERIALIZED (SELECT 1) SELECT * FROM t",
    "WITH t(x) AS NOT MATERIALIZED (SELECT 1) SELECT * FROM t",
    "SELECT group_concat(name, ', ') FILTER (WHERE x) OVER (PARTITION BY g) FROM t",
    "SELECT X'00FF'",
    "SELECT strftime('%Y', 'now'), date('now', '-1 day'), time('now'), datetime('now')",
    "SELECT * FROM t ORDER BY a NULLS LAST",
    "SELECT iif(a, 1, 2), likelihood(x, 0.5) FROM t",
    "SELECT * FROM generate_series(1, 10)",
    "SELECT a FROM t WINDOW w AS (ORDER BY a)",
    "SELECT rowid, _rowid_, oid FROM t",
    "SELECT count(*) FROM sqlite_master WHERE type = 'table'",
    "ALTER TABLE t RENAME TO u",
    "ALTER TABLE t DROP COLUMN c",
    "DROP INDEX IF EXISTS i",
    "SELECT a FROM t WHERE a = 1 UNION SELECT a FROM u ORDER BY 1 LIMIT 3",
    "SELECT max(a, b), min(a, b), total(x), printf('%d', 1) FROM t",
    "UPDATE t SET a = 1 WHERE id = 2 RETURNING a",
    "SELECT * FROM t LEFT JOIN u ON u.id = t.id WHERE u.id IS NULL",
];

/// DuckDB, and what gridpnt reads through it.
pub const DUCKDB: &[&str] = &[
    "FROM t",
    "FROM t SELECT a, b WHERE a > 1",
    "SELECT * FROM 'data.csv'",
    "SELECT * FROM 's3://bucket/*.parquet'",
    "SELECT * FROM read_csv('f.csv', header := true, delim = ',')",
    "SELECT * FROM read_parquet(['a.parquet', 'b.parquet'], hive_partitioning = true)",
    "SELECT * EXCLUDE (a), * REPLACE (b + 1 AS b) FROM t",
    "SELECT * EXCLUDE a FROM t",
    "SELECT COLUMNS('a.*') FROM t",
    "SELECT max(COLUMNS(*)) FROM t",
    "SELECT a, b, FROM t",
    "SELECT a, sum(b) FROM t GROUP BY ALL ORDER BY ALL",
    "SELECT * FROM t QUALIFY row_number() OVER (PARTITION BY a ORDER BY b) = 1",
    "SELECT [1, 2, 3], {'a': 1, 'b': 'x'}, MAP {'k': 'v'}, l[1], l[1:2], l[-1], s.a FROM t",
    "SELECT list_transform([1, 2], x -> x * 2), list_filter(l, lambda x: x > 1) FROM t",
    "SELECT [x * 2 FOR x IN [1, 2, 3] IF x > 1]",
    "SELECT * FROM a ASOF JOIN b ON a.t >= b.t",
    "SELECT * FROM a ASOF LEFT JOIN b USING (id, t)",
    "SELECT * FROM a POSITIONAL JOIN b",
    "SELECT * FROM a SEMI JOIN b ON a.id = b.id",
    "SELECT * FROM a ANTI JOIN b USING (id)",
    "SELECT * FROM t USING SAMPLE 10%",
    "SELECT * FROM t USING SAMPLE 100 ROWS (reservoir, 42)",
    "SELECT * FROM t TABLESAMPLE 10%",
    "PIVOT t ON year USING sum(x)",
    "SELECT * FROM t PIVOT (sum(x) FOR year IN (2020, 2021))",
    "SUMMARIZE t",
    "SUMMARIZE SELECT * FROM t",
    "DESCRIBE t",
    "DESCRIBE SELECT 1",
    "SHOW TABLES",
    "SHOW ALL TABLES",
    "PRAGMA table_info('t')",
    "PRAGMA threads = 4",
    "ATTACH 'f.db' AS f (READ_ONLY)",
    "INSTALL httpfs",
    "LOAD httpfs",
    "COPY t TO 'out.parquet' (FORMAT PARQUET)",
    "CREATE TABLE t AS SELECT * FROM read_parquet('*.parquet')",
    "CREATE OR REPLACE TABLE t (a INTEGER, b VARCHAR[], c STRUCT(x INTEGER, y VARCHAR), d MAP(VARCHAR, INTEGER))",
    "CREATE MACRO add(a, b) AS a + b",
    "SELECT a::INTEGER[], b::STRUCT(x INT, y VARCHAR), c::MAP(VARCHAR, INT) FROM t",
    "SELECT $1, $name, ?",
    "INSERT INTO t BY NAME SELECT 1 AS a",
    "INSERT OR REPLACE INTO t VALUES (1)",
    "INSERT INTO t VALUES (1) ON CONFLICT DO NOTHING",
    "SELECT * FROM t WHERE a ILIKE 'x%' AND b GLOB 'y*' AND c SIMILAR TO 'z'",
    "SELECT 'abc'.upper(), [1, 2].length()",
    "SELECT * FROM t1 UNION BY NAME SELECT * FROM t2",
    "SELECT 1_000_000, 0x10, 0b101",
    "SELECT date_part('year', d), d + INTERVAL 1 DAY, INTERVAL '2 hours' FROM t",
    "SELECT struct_pack(a := 1, b := 2)",
    "SELECT * FROM range(10) t(i)",
    "SELECT * FROM t LIMIT 10%",
    "SELECT * FROM t ORDER BY a NULLS FIRST",
    "CREATE SECRET (TYPE S3, KEY_ID 'x', SECRET 'y')",
    "FROM read_json_auto('f.json') LIMIT 5",
    "SELECT * FROM duckdb_tables()",
    "SELECT e'\\n', $$raw$$",
    "SELECT a FROM t WHERE a IN (SELECT UNNEST([1, 2]))",
    "SELECT * FROM t WHERE x = ANY ([1, 2])",
    "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 3) SELECT * FROM r",
    "SELECT a FROM t ORDER BY a DESC LIMIT 1 OFFSET 2",
    "CREATE VIEW v AS FROM t SELECT a",
    "SELECT list_value(1, 2), array_length([1]), len('abc'), strftime(now(), '%Y')",
    "UPDATE t SET a = 1 WHERE b IN (SELECT b FROM u) RETURNING *",
    "SELECT a // 2, 2 ** 3, 'x' ^@ 'y' FROM t",
    "EXPORT DATABASE 'dir'",
    "CHECKPOINT",
    "USE memory.main",
    "SET threads TO 4",
    "SELECT * FROM t1 NATURAL JOIN t2",
    // Columns by their place in the select list.
    "SELECT #1, #2 FROM t",
    "SELECT a, count(*) FROM t GROUP BY #1 ORDER BY #2 DESC",
];

/// Also valid in the generic profile: what the families have that does not
/// clash with another's lexing.
pub const GENERIC_EXTRA: &[&str] = &[
    "SELECT a::text, ARRAY[1, 2], $1, E'x' FROM t",
    "SELECT DISTINCT ON (a) a FROM t",
    "SELECT * FROM t FETCH FIRST 10 ROWS ONLY",
    "SELECT * FROM t LIMIT 5, 10",
    "INSERT INTO t VALUES (1) ON CONFLICT (a) DO UPDATE SET b = excluded.b RETURNING *",
    "INSERT INTO t (a) VALUES (1) ON DUPLICATE KEY UPDATE a = VALUES(a)",
    "SELECT `id`, \"name\" FROM t",
    "SELECT * FROM t USE INDEX (i)",
    "SELECT * FROM t INDEXED BY i",
    "SELECT * FROM a ASOF JOIN b ON a.t >= b.t",
    "SELECT * FROM t QUALIFY rank() OVER (ORDER BY a) = 1",
    "FROM t SELECT a",
    "SELECT * FROM 'data.csv'",
    "SELECT [1, 2], {'a': 1}",
    "SELECT * EXCLUDE (a) FROM t",
    "SELECT a, b, FROM t",
    "SELECT a DIV b, a REGEXP 'x', b GLOB 'y' FROM t",
    "DELETE a, b FROM t WHERE id = 1 AND x > 0",
    "UPDATE t1, t2 SET t1.a = t2.a WHERE t1.id = t2.id",
    "MERGE INTO t USING s ON t.id = s.id WHEN MATCHED THEN DELETE",
    "SELECT TOP 10 * FROM t",
    "SELECT * FROM t CROSS APPLY f(t.id)",
    "PRAGMA table_info(t)",
    "SUMMARIZE t",
    "SELECT @v, :name, ?",
    "SELECT data @> '{}', data->>'a', data #>> '{a}' FROM t",
    "SELECT a FROM t GROUP BY a WITH ROLLUP",
    "SELECT $$x$$",
    "SELECT * FROM t1 JOIN (t2, t3) ON t2.a = t1.a AND t3.b = t1.b",
    "SELECT a, count(*) FROM t GROUP BY #1",
    "SELECT * FROM t WHERE a = %s AND b = %(b)s AND c = :'c'",
];

/// SQL Server and the engines that speak T-SQL: Azure SQL, Fabric, Synapse
/// and the Dataverse endpoint. An entry may also be a batch of statements
/// without semicolons, as T-SQL allows, with `GO` lines between batches.
pub const TSQL: &[&str] = &[
    // The examples on gridpnt's docs pages.
    r#"SELECT TOP 20 o.OrderID, c.CompanyName, o.OrderDate
FROM Sales.Orders AS o
JOIN Sales.Customers AS c ON c.CustomerID = o.CustomerID
ORDER BY o.OrderDate DESC"#,
    r#"SELECT TOP 20 CustomerID, CompanyName
FROM SalesLT.Customer
ORDER BY CompanyName"#,
    r#"SELECT TOP 100 region, SUM(amount) AS total
FROM dbo.sales
GROUP BY region
ORDER BY total DESC"#,
    r#"SELECT TOP 100 product_id, SUM(quantity) AS sold
FROM dbo.sales
GROUP BY product_id
ORDER BY sold DESC"#,
    r#"SELECT TOP 10 name, revenue
FROM account
ORDER BY revenue DESC"#,
    // Reads the guard corpus allows.
    "SELECT [my column] FROM t",
    "SELECT [Amount (USD)], [Last, First] FROM t",
    r#"SELECT "weird ""name""" FROM t"#,
    "SELECT a FROM t WHERE b = 'it''s'",
    // Names: brackets, `]]` escapes, quotes, temp tables, multi-part names.
    "SELECT od.[OrderID], od.[UnitPrice] * od.[Quantity] * (1 - od.[Discount]) AS [Line Total] FROM [dbo].[Order Details] AS od WHERE od.[Discount] > 0",
    "SELECT [Price [EUR]]], [Qty], [Customer]]Ref] FROM staging.[Excel Import] WHERE [Qty] > 0",
    r#"SELECT "FirstName", "LastName" FROM "dbo"."Employees" WHERE "HireDate" >= '2020-01-01'"#,
    "SELECT CustomerID, ContactName FROM dbo.Customers WHERE City = N'São Paulo' OR ContactName LIKE N'Zoë%'",
    "SELECT CustomerID, SUM(TotalDue) AS Total INTO #CustomerTotals FROM Sales.Orders GROUP BY CustomerID",
    "CREATE TABLE #Staging (Id int NOT NULL PRIMARY KEY, Payload nvarchar(max) NULL, LoadedAt datetime2(3) NOT NULL DEFAULT SYSUTCDATETIME())",
    "SELECT QueueID, Payload FROM ##ImportQueue WHERE ProcessedAt IS NULL ORDER BY QueueID",
    "IF OBJECT_ID('tempdb..#CustomerTotals') IS NOT NULL DROP TABLE #CustomerTotals",
    "SELECT COUNT(*) AS OrderCount FROM Northwind..Orders",
    "SELECT name, create_date, compatibility_level FROM master.sys.databases WHERE database_id > 4",
    "SELECT TOP 10 InvoiceID, Amount FROM [LINKEDSRV].[Billing].[dbo].[Invoices] WHERE InvoiceDate >= '20240101'",
    // TOP, OFFSET and APPLY.
    "SELECT TOP 10 OrderID, CustomerID, Freight FROM dbo.Orders ORDER BY Freight DESC",
    "SELECT TOP (10) PERCENT ProductID, Name, ListPrice FROM Production.Product ORDER BY ListPrice DESC",
    "SELECT TOP (5) WITH TIES Name, ListPrice FROM Production.Product ORDER BY ListPrice DESC",
    "SELECT ProductID, Name FROM Production.Product ORDER BY Name OFFSET 20 ROWS FETCH NEXT 10 ROWS ONLY",
    r#"DECLARE @PageSize int = 25, @Page int = 3
SELECT OrderID, OrderDate, TotalDue
FROM Sales.Orders
ORDER BY OrderDate DESC
OFFSET (@Page - 1) * @PageSize ROWS FETCH NEXT @PageSize ROWS ONLY"#,
    "SELECT c.CustomerID, c.Name, top_orders.OrderID, top_orders.TotalDue FROM Sales.Customers AS c CROSS APPLY (SELECT TOP (3) o.OrderID, o.TotalDue FROM Sales.Orders AS o WHERE o.CustomerID = c.CustomerID ORDER BY o.TotalDue DESC) AS top_orders",
    "SELECT c.CustomerID, c.Name, last_order.OrderDate FROM Sales.Customers AS c OUTER APPLY (SELECT TOP (1) o.OrderDate FROM Sales.Orders AS o WHERE o.CustomerID = c.CustomerID ORDER BY o.OrderDate DESC) AS last_order",
    "SELECT r.session_id, r.status, t.text FROM sys.dm_exec_requests AS r CROSS APPLY sys.dm_exec_sql_text(r.sql_handle) AS t WHERE r.session_id <> @@SPID",
    "SELECT @@VERSION AS Version, @@SERVERNAME AS ServerName, @@SPID AS SessionId, @@TRANCOUNT AS OpenTransactions",
    r#"UPDATE dbo.Products SET Discontinued = 1 WHERE UnitsInStock = 0 AND UnitsOnOrder = 0
SELECT @@ROWCOUNT AS ProductsDiscontinued"#,
    // Hints.
    r#"DECLARE @since date = DATEADD(day, -30, GETDATE())
SELECT CustomerID, COUNT(*) AS OrderCount
FROM Sales.Orders
WHERE OrderDate >= @since
GROUP BY CustomerID
OPTION (RECOMPILE, MAXDOP 1)"#,
    "SELECT o.OrderID, c.Name FROM Sales.Orders AS o WITH (NOLOCK) INNER JOIN Sales.Customers AS c WITH (NOLOCK) ON c.CustomerID = o.CustomerID WHERE o.OrderDate >= '20240101'",
    "SELECT COUNT(*) FROM dbo.Orders (NOLOCK) WHERE Status = 'open'",
    "SELECT o.OrderID, o.Status FROM dbo.Orders o (NOLOCK) WHERE o.CustomerID = 42",
    "SELECT OrderID, OrderDate FROM dbo.Orders WITH (INDEX(IX_Orders_CustomerID)) WHERE CustomerID = 42",
    "SELECT p.Name, SUM(d.LineTotal) AS Revenue FROM Production.Product AS p INNER HASH JOIN Sales.SalesOrderDetail AS d ON d.ProductID = p.ProductID GROUP BY p.Name ORDER BY Revenue DESC",
    "SELECT c.Name, o.OrderID FROM dbo.Customers AS c LEFT OUTER LOOP JOIN dbo.Orders AS o ON o.CustomerID = c.CustomerID WHERE c.Country = N'Norway'",
    // PIVOT and UNPIVOT.
    r#"SELECT Category, [2022], [2023], [2024]
FROM (SELECT Category, YEAR(OrderDate) AS OrderYear, Amount FROM dbo.SalesFacts) AS src
PIVOT (SUM(Amount) FOR OrderYear IN ([2022], [2023], [2024])) AS pvt
ORDER BY Category"#,
    r#"SELECT VendorID, Employee, Orders
FROM dbo.VendorOrders
UNPIVOT (Orders FOR Employee IN (Emp1, Emp2, Emp3, Emp4, Emp5)) AS unpvt"#,
    // MERGE and OUTPUT. SQL Server requires MERGE's terminating `;`,
    // which the split at `;` removes before the parser sees the text.
    r#"MERGE dbo.Inventory AS tgt
USING staging.Inventory AS src ON tgt.ProductID = src.ProductID
WHEN MATCHED AND src.Quantity = 0 THEN DELETE
WHEN MATCHED THEN UPDATE SET tgt.Quantity = src.Quantity, tgt.UpdatedAt = SYSUTCDATETIME()
WHEN NOT MATCHED BY TARGET THEN INSERT (ProductID, Quantity, UpdatedAt) VALUES (src.ProductID, src.Quantity, SYSUTCDATETIME())
WHEN NOT MATCHED BY SOURCE THEN DELETE
OUTPUT $action, inserted.*, deleted.*"#,
    r#"DECLARE @NewOrders TABLE (OrderID int, CreatedAt datetime2)
INSERT INTO dbo.Orders (CustomerID, OrderDate)
OUTPUT inserted.OrderID, inserted.CreatedAt INTO @NewOrders (OrderID, CreatedAt)
VALUES (42, GETDATE()), (43, GETDATE())
SELECT OrderID, CreatedAt FROM @NewOrders"#,
    "UPDATE dbo.Products SET UnitPrice = UnitPrice * 1.05 OUTPUT deleted.ProductID, deleted.UnitPrice AS OldPrice, inserted.UnitPrice AS NewPrice WHERE CategoryID = 3",
    "DELETE FROM dbo.Sessions OUTPUT deleted.SessionID, deleted.UserID WHERE LastSeen < DATEADD(hour, -12, SYSUTCDATETIME())",
    "UPDATE TOP (100) dbo.WorkQueue SET ClaimedBy = @@SPID, ClaimedAt = SYSUTCDATETIME() OUTPUT inserted.WorkItemID WHERE ClaimedBy IS NULL",
    // Conversions, strings, JSON and XML.
    "SELECT TRY_CAST(AmountText AS decimal(12, 2)) AS Amount, TRY_CONVERT(date, InvoiceDateText, 103) AS InvoiceDate, CONVERT(varchar(10), CreatedAt, 120) AS CreatedDay, IIF(IsPaid = 1, N'Paid', N'Open') AS PaymentStatus FROM staging.Invoices",
    "SELECT CustomerID, STRING_AGG(CAST(OrderID AS varchar(10)), ', ') WITHIN GROUP (ORDER BY OrderDate DESC) AS RecentOrders FROM Sales.Orders GROUP BY CustomerID",
    r#"SELECT c.CustomerID,
       STUFF((SELECT N', ' + p.ProductName
              FROM dbo.Orders AS o
              JOIN dbo.[Order Details] AS od ON od.OrderID = o.OrderID
              JOIN dbo.Products AS p ON p.ProductID = od.ProductID
              WHERE o.CustomerID = c.CustomerID
              FOR XML PATH('')), 1, 2, N'') AS ProductsBought
FROM dbo.Customers AS c"#,
    "SELECT TOP (5) c.CustomerID, c.CompanyName, o.OrderID, o.OrderDate FROM dbo.Customers AS c JOIN dbo.Orders AS o ON o.CustomerID = c.CustomerID ORDER BY o.OrderDate DESC FOR JSON AUTO",
    "SELECT OrderID, CustomerID, TotalDue FROM Sales.Orders WHERE OrderDate >= '20240101' FOR JSON PATH, ROOT('orders')",
    r#"DECLARE @json nvarchar(max) = N'[{"id": 1, "name": "Ada", "roles": ["admin"]}, {"id": 2, "name": "Grace", "roles": []}]'
SELECT id, name, roles
FROM OPENJSON(@json)
WITH (id int '$.id', name nvarchar(100) '$.name', roles nvarchar(max) '$.roles' AS JSON)"#,
    "SELECT EventID, JSON_VALUE(Payload, '$.customer.id') AS CustomerID, JSON_QUERY(Payload, '$.items') AS Items FROM dbo.Events WHERE ISJSON(Payload) = 1",
    "SELECT value FROM STRING_SPLIT(N'red,green,blue', N',')",
    r#"DECLARE @orders xml = N'<Orders><Order id="1" total="10.50"/><Order id="2" total="99.00"/></Orders>'
SELECT o.value('@id', 'int') AS OrderID, o.value('@total', 'money') AS Total
FROM @orders.nodes('/Orders/Order') AS T(o)"#,
    "SELECT CustomerID, CONCAT_WS(N', ', Address, City, PostalCode, Country) AS FullAddress, CHOOSE(Tier, N'Bronze', N'Silver', N'Gold') AS TierName FROM dbo.Customers",
    // Variables, cursors and control flow.
    r#"DECLARE @name sysname
DECLARE table_cursor CURSOR LOCAL FAST_FORWARD FOR
    SELECT name FROM sys.tables ORDER BY name
OPEN table_cursor
FETCH NEXT FROM table_cursor INTO @name
WHILE @@FETCH_STATUS = 0
BEGIN
    PRINT @name
    FETCH NEXT FROM table_cursor INTO @name
END
CLOSE table_cursor
DEALLOCATE table_cursor"#,
    r#"DECLARE @total money
SET @total = (SELECT SUM(TotalDue) FROM Sales.Orders WHERE YEAR(OrderDate) = 2024)
PRINT CONCAT(N'Revenue 2024: ', @total)"#,
    "SET NOCOUNT ON",
    "SET TRANSACTION ISOLATION LEVEL SNAPSHOT",
    r#"IF EXISTS (SELECT 1 FROM dbo.Customers WHERE Email = N'ada@example.com')
    UPDATE dbo.Customers SET LastSeen = SYSUTCDATETIME() WHERE Email = N'ada@example.com'
ELSE
    INSERT INTO dbo.Customers (Email, LastSeen) VALUES (N'ada@example.com', SYSUTCDATETIME())"#,
    r#"DECLARE @deleted int = 1
WHILE @deleted > 0
BEGIN
    DELETE TOP (5000) FROM dbo.AuditLog WHERE LoggedAt < DATEADD(year, -2, SYSUTCDATETIME())
    SET @deleted = @@ROWCOUNT
END"#,
    r#"BEGIN TRY
    BEGIN TRAN
    UPDATE dbo.Accounts SET Balance = Balance - 100 WHERE AccountID = 1
    UPDATE dbo.Accounts SET Balance = Balance + 100 WHERE AccountID = 2
    COMMIT TRAN
END TRY
BEGIN CATCH
    IF @@TRANCOUNT > 0 ROLLBACK TRAN
    SELECT ERROR_NUMBER() AS ErrorNumber, ERROR_MESSAGE() AS ErrorMessage
END CATCH"#,
    "RAISERROR (N'Order %d has no lines.', 16, 1, 10248) WITH NOWAIT",
    "THROW 50001, N'The order was not found.', 1",
    "PRINT N'Starting the nightly load at ' + CONVERT(nvarchar(30), SYSDATETIME(), 126)",
    r#"DECLARE @attempt int = 0
check_again:
SET @attempt = @attempt + 1
IF NOT EXISTS (SELECT 1 FROM etl.LoadLog WHERE LoadDate = CAST(GETDATE() AS date))
BEGIN
    WAITFOR DELAY '00:00:30'
    IF @attempt < 10 GOTO check_again
END
PRINT CONCAT(N'Checked ', @attempt, N' times')"#,
    "WAITFOR DELAY '00:00:05'",
    // Procedures.
    "EXEC dbo.usp_GetOrdersByCustomer @CustomerID = 42, @Since = '2024-01-01'",
    r#"DECLARE @sql nvarchar(max) = N'SELECT OrderID, TotalDue FROM Sales.Orders WHERE CustomerID = @cid'
EXEC sp_executesql @sql, N'@cid int', @cid = 42"#,
    r#"DECLARE @rc int, @count int
EXEC @rc = dbo.usp_CountOrders @CustomerID = 7, @OrderCount = @count OUTPUT
SELECT @rc AS ReturnCode, @count AS OrderCount"#,
    "EXECUTE sp_rename N'dbo.Customers.Phone', N'PhoneNumber', N'COLUMN'",
    // Changes across joins.
    "UPDATE p SET p.UnitPrice = s.NewPrice FROM dbo.Products AS p INNER JOIN staging.PriceUpdates AS s ON s.ProductID = p.ProductID WHERE s.EffectiveDate <= GETDATE()",
    "DELETE o FROM dbo.Orders AS o JOIN dbo.Customers AS c ON c.CustomerID = o.CustomerID WHERE c.IsTest = 1",
    // Definitions.
    r#"CREATE TABLE dbo.Invoices (
    InvoiceID int IDENTITY(1,1) NOT NULL,
    CustomerID int NOT NULL,
    InvoiceDate date NOT NULL CONSTRAINT DF_Invoices_InvoiceDate DEFAULT (GETDATE()),
    Amount money NOT NULL,
    Notes nvarchar(max) NULL,
    CONSTRAINT PK_Invoices PRIMARY KEY CLUSTERED (InvoiceID ASC),
    CONSTRAINT FK_Invoices_Customers FOREIGN KEY (CustomerID) REFERENCES dbo.Customers (CustomerID)
)"#,
    r#"CREATE TABLE dbo.Employees (
    EmployeeID int NOT NULL CONSTRAINT PK_Employees PRIMARY KEY CLUSTERED,
    Name nvarchar(100) NOT NULL,
    Salary decimal(10, 2) NOT NULL,
    ValidFrom datetime2 GENERATED ALWAYS AS ROW START NOT NULL,
    ValidTo datetime2 GENERATED ALWAYS AS ROW END NOT NULL,
    PERIOD FOR SYSTEM_TIME (ValidFrom, ValidTo)
)
WITH (SYSTEM_VERSIONING = ON (HISTORY_TABLE = dbo.EmployeesHistory))"#,
    r#"CREATE OR ALTER VIEW dbo.vw_OpenOrders
AS
SELECT OrderID, CustomerID, OrderDate FROM dbo.Orders WHERE ShippedDate IS NULL
GO
SELECT COUNT(*) AS OpenOrders FROM dbo.vw_OpenOrders"#,
    r#"CREATE OR ALTER FUNCTION dbo.fn_OrdersSince (@Since date)
RETURNS TABLE
AS
RETURN
    SELECT OrderID, CustomerID, TotalDue
    FROM Sales.Orders
    WHERE OrderDate >= @Since"#,
    r#"CREATE OR ALTER PROCEDURE dbo.usp_GetOrdersByCustomer
    @CustomerID int,
    @Since date = NULL
AS
BEGIN
    SET NOCOUNT ON
    SELECT OrderID, OrderDate, TotalDue
    FROM Sales.Orders
    WHERE CustomerID = @CustomerID AND (@Since IS NULL OR OrderDate >= @Since)
    ORDER BY OrderDate DESC
END"#,
    "DROP TABLE IF EXISTS dbo.StagingOrders, dbo.StagingOrderLines",
    "ALTER TABLE dbo.Customers ADD LoyaltyTier tinyint NOT NULL CONSTRAINT DF_Customers_LoyaltyTier DEFAULT (0)",
    "CREATE NONCLUSTERED INDEX IX_Orders_Open ON dbo.Orders (CustomerID, OrderDate) INCLUDE (TotalDue) WHERE Status = 'open' WITH (FILLFACTOR = 90)",
    "TRUNCATE TABLE staging.Orders",
    "GRANT SELECT ON SCHEMA::Sales TO ReportingRole",
    // Time, sampling, collation and literals.
    "SELECT EmployeeID, Name, Salary FROM dbo.Employees FOR SYSTEM_TIME AS OF '2024-06-30T23:59:59' WHERE EmployeeID = 4",
    "SELECT FirstName, LastName FROM Person.Person TABLESAMPLE (10 PERCENT)",
    "SELECT CustomerID, Name FROM dbo.Customers WHERE Name COLLATE Latin1_General_CI_AI = N'Jose Muñoz' ORDER BY Name COLLATE Latin1_General_BIN2",
    "SELECT OrderID, OrderDateUtc AT TIME ZONE 'UTC' AT TIME ZONE 'W. Europe Standard Time' AS OrderDateLocal FROM dbo.Orders",
    "SELECT FileID, FileName FROM dbo.Files WHERE SUBSTRING(Content, 1, 4) = 0x504B0304",
    "UPDATE dbo.Products SET UnitPrice = $1.50 WHERE ProductID = 11",
    "SELECT OrderID, DATEADD(day, 30, OrderDate) AS DueDate, DATEDIFF(day, OrderDate, ShippedDate) AS DaysToShip, EOMONTH(OrderDate) AS MonthEnd, DATEFROMPARTS(YEAR(OrderDate), 1, 1) AS YearStart, FORMAT(OrderDate, 'yyyy-MM') AS OrderMonth FROM dbo.Orders",
    // Ordinary queries.
    "SELECT SalesPersonID, OrderDate, TotalDue, SUM(TotalDue) OVER (PARTITION BY SalesPersonID ORDER BY OrderDate ROWS UNBOUNDED PRECEDING) AS RunningTotal, LAG(TotalDue, 1, 0) OVER (PARTITION BY SalesPersonID ORDER BY OrderDate) AS PreviousOrder, NTILE(4) OVER (ORDER BY TotalDue) AS Quartile FROM Sales.Orders WHERE SalesPersonID IS NOT NULL",
    r#"WITH OrgChart AS (
    SELECT EmployeeID, ManagerID, Name, 0 AS Depth
    FROM dbo.Employees
    WHERE ManagerID IS NULL
    UNION ALL
    SELECT e.EmployeeID, e.ManagerID, e.Name, oc.Depth + 1
    FROM dbo.Employees AS e
    JOIN OrgChart AS oc ON e.ManagerID = oc.EmployeeID
)
SELECT EmployeeID, Name, Depth FROM OrgChart OPTION (MAXRECURSION 100)"#,
    "SELECT ISNULL(Region, N'(all)') AS Region, Country, COUNT_BIG(*) AS Customers, GROUPING(Region) AS IsTotal FROM dbo.Customers GROUP BY ROLLUP (Region, Country)",
    "SELECT CustomerID FROM dbo.Customers WHERE Country IN (N'Germany', N'France') EXCEPT SELECT CustomerID FROM dbo.BlockedCustomers",
    "SELECT ROW_NUMBER() OVER (ORDER BY (SELECT NULL)) AS RowNo, name FROM sys.columns",
    "SELECT v.Code, v.Label FROM (VALUES (1, N'Low'), (2, N'Medium'), (3, N'High')) AS v (Code, Label)",
    "INSERT INTO dbo.Regions (RegionID, RegionName) VALUES (1, N'Eastern'), (2, N'Western'), (3, N'Northern')",
    "INSERT dbo.AuditLog (EventType, CreatedBy) SELECT N'login', SUSER_SNAME()",
    r#"INSERT INTO dbo.LoadTest (CreatedAt) VALUES (SYSDATETIME())
GO 2"#,
    "SELECT s.name AS SchemaName, o.name, o.type_desc, o.modify_date FROM sys.objects AS o JOIN sys.schemas AS s ON s.schema_id = o.schema_id WHERE o.is_ms_shipped = 0 AND o.type IN ('U', 'V', 'P', 'FN') ORDER BY o.modify_date DESC",
    "SELECT TABLE_SCHEMA, TABLE_NAME, COLUMN_NAME, DATA_TYPE, CHARACTER_MAXIMUM_LENGTH FROM INFORMATION_SCHEMA.COLUMNS WHERE TABLE_NAME = N'Orders' ORDER BY ORDINAL_POSITION",
    "USE AdventureWorks2022",
    "select top 5 name, object_id, create_date from sys.tables order by create_date desc",
    "update dbo.orders set status = 'shipped', shippeddate = getdate() where orderid = 10248",
    "SELECT 1 /* an outer comment /* nested inside */ still a comment */ AS One",
    // Synapse dedicated and serverless pools, and Dataverse.
    "CREATE TABLE dbo.FactSales_New WITH (DISTRIBUTION = HASH(ProductKey), CLUSTERED COLUMNSTORE INDEX) AS SELECT * FROM dbo.FactSales WHERE OrderDateKey >= 20240101",
    "SELECT TOP 100 * FROM OPENROWSET(BULK 'https://contoso.dfs.core.windows.net/data/sales/year=2024/*.parquet', FORMAT = 'PARQUET') AS [result]",
    "SELECT a.name, c.fullname, c.emailaddress1 FROM account AS a JOIN contact AS c ON c.parentcustomerid = a.accountid WHERE a.statecode = 0",
];

/// Whole T-SQL files as users save them: `GO` batches, procedures,
/// functions and triggers. The server splits them at every `;`, so a
/// procedure body arrives in fragments.
pub const TSQL_SCRIPTS: &[&str] = &[
    r#"-- Billing schema, release 12
USE Sales;
GO
SET ANSI_NULLS ON;
SET QUOTED_IDENTIFIER ON;
GO
IF NOT EXISTS (SELECT 1 FROM sys.schemas WHERE name = N'billing')
    EXEC (N'CREATE SCHEMA billing AUTHORIZATION dbo');
GO
DROP TABLE IF EXISTS billing.InvoiceLines;
CREATE TABLE billing.InvoiceLines (
    InvoiceLineID bigint IDENTITY(1,1) NOT NULL,
    InvoiceID int NOT NULL,
    ProductID int NOT NULL,
    Quantity int NOT NULL CONSTRAINT DF_InvoiceLines_Quantity DEFAULT (1),
    UnitPrice money NOT NULL,
    LineTotal AS (Quantity * UnitPrice) PERSISTED,
    CONSTRAINT PK_InvoiceLines PRIMARY KEY CLUSTERED (InvoiceLineID)
);
GO
CREATE OR ALTER PROCEDURE billing.usp_AddInvoiceLine
    @InvoiceID int,
    @ProductID int,
    @Quantity int = 1
AS
BEGIN
    SET NOCOUNT ON;
    SET XACT_ABORT ON;
    BEGIN TRY
        BEGIN TRAN;
        INSERT INTO billing.InvoiceLines (InvoiceID, ProductID, Quantity, UnitPrice)
        SELECT @InvoiceID, p.ProductID, @Quantity, p.UnitPrice
        FROM dbo.Products AS p
        WHERE p.ProductID = @ProductID;
        IF @@ROWCOUNT = 0
            THROW 50010, N'Unknown product.', 1;
        COMMIT TRAN;
    END TRY
    BEGIN CATCH
        IF @@TRANCOUNT > 0 ROLLBACK TRAN;
        THROW;
    END CATCH;
END;
GO
EXEC billing.usp_AddInvoiceLine @InvoiceID = 1001, @ProductID = 7, @Quantity = 3;
GO
"#,
    r#"CREATE OR ALTER FUNCTION dbo.fn_FullName (@First nvarchar(50), @Last nvarchar(50))
RETURNS nvarchar(101)
WITH SCHEMABINDING
AS
BEGIN
    RETURN LTRIM(RTRIM(CONCAT(@First, N' ', @Last)));
END;
GO

CREATE OR ALTER FUNCTION dbo.fn_TopCustomers (@Year int, @Count int)
RETURNS @result TABLE (CustomerID int PRIMARY KEY, Revenue money)
AS
BEGIN
    INSERT INTO @result (CustomerID, Revenue)
    SELECT TOP (@Count) CustomerID, SUM(TotalDue)
    FROM Sales.Orders
    WHERE YEAR(OrderDate) = @Year
    GROUP BY CustomerID
    ORDER BY SUM(TotalDue) DESC;
    RETURN;
END;
GO

CREATE OR ALTER TRIGGER dbo.trg_Customers_Audit
ON dbo.Customers
AFTER INSERT, UPDATE, DELETE
AS
BEGIN
    SET NOCOUNT ON;
    INSERT INTO dbo.CustomerAudit (CustomerID, Action, ChangedAt, ChangedBy)
    SELECT COALESCE(i.CustomerID, d.CustomerID),
           CASE WHEN i.CustomerID IS NULL THEN 'D' WHEN d.CustomerID IS NULL THEN 'I' ELSE 'U' END,
           SYSUTCDATETIME(),
           ORIGINAL_LOGIN()
    FROM inserted AS i
    FULL OUTER JOIN deleted AS d ON d.CustomerID = i.CustomerID;
END;
GO

CREATE OR ALTER VIEW dbo.vw_CustomerNames
WITH SCHEMABINDING
AS
SELECT CustomerID, dbo.fn_FullName(FirstName, LastName) AS FullName
FROM dbo.Customers;
GO
"#,
    r#"/* Apply the supplier's price list; stop if it changes too much. */
SET NOCOUNT ON;
SET XACT_ABORT ON;

DECLARE @changes TABLE (Action nvarchar(10), ProductID int, OldPrice money, NewPrice money);

BEGIN TRANSACTION;

MERGE dbo.Products WITH (HOLDLOCK) AS tgt
USING staging.PriceList AS src
    ON tgt.ProductID = src.ProductID
WHEN MATCHED AND tgt.UnitPrice <> src.UnitPrice THEN
    UPDATE SET tgt.UnitPrice = src.UnitPrice
WHEN NOT MATCHED BY TARGET THEN
    INSERT (ProductID, ProductName, UnitPrice) VALUES (src.ProductID, src.ProductName, src.UnitPrice)
OUTPUT $action, inserted.ProductID, deleted.UnitPrice, inserted.UnitPrice INTO @changes;

IF (SELECT COUNT(*) FROM @changes WHERE Action = N'UPDATE') > 500
BEGIN
    ROLLBACK TRANSACTION;
    RAISERROR (N'Too many price changes; check the staging file.', 16, 1);
    RETURN;
END;

COMMIT TRANSACTION;

SELECT Action, COUNT(*) AS ChangeCount FROM @changes GROUP BY Action;
GO
"#,
    r#"-- Rebuild or reorganize fragmented indexes in the current database.
SET NOCOUNT ON;
DECLARE @schema sysname, @table sysname, @index sysname, @frag float, @sql nvarchar(max);

DECLARE frag_cursor CURSOR LOCAL FAST_FORWARD FOR
    SELECT s.name, t.name, i.name, ps.avg_fragmentation_in_percent
    FROM sys.dm_db_index_physical_stats(DB_ID(), NULL, NULL, NULL, 'LIMITED') AS ps
    JOIN sys.indexes AS i ON i.object_id = ps.object_id AND i.index_id = ps.index_id
    JOIN sys.tables AS t ON t.object_id = i.object_id
    JOIN sys.schemas AS s ON s.schema_id = t.schema_id
    WHERE ps.avg_fragmentation_in_percent > 10 AND i.name IS NOT NULL;

OPEN frag_cursor;
FETCH NEXT FROM frag_cursor INTO @schema, @table, @index, @frag;
WHILE @@FETCH_STATUS = 0
BEGIN
    SET @sql = N'ALTER INDEX ' + QUOTENAME(@index) + N' ON ' + QUOTENAME(@schema) + N'.' + QUOTENAME(@table)
        + CASE WHEN @frag > 30 THEN N' REBUILD' ELSE N' REORGANIZE' END + N';';
    PRINT @sql;
    EXEC sp_executesql @sql;
    FETCH NEXT FROM frag_cursor INTO @schema, @table, @index, @frag;
END;
CLOSE frag_cursor;
DEALLOCATE frag_cursor;
GO
"#,
    r#"-- Top three regions per month, last twelve months
SET TRANSACTION ISOLATION LEVEL READ UNCOMMITTED;
DROP TABLE IF EXISTS #MonthlySales;

SELECT DATEFROMPARTS(YEAR(o.OrderDate), MONTH(o.OrderDate), 1) AS MonthStart,
       c.Region,
       SUM(o.TotalDue) AS Revenue
INTO #MonthlySales
FROM Sales.Orders AS o
JOIN Sales.Customers AS c ON c.CustomerID = o.CustomerID
WHERE o.OrderDate >= DATEADD(month, -12, GETDATE())
GROUP BY DATEFROMPARTS(YEAR(o.OrderDate), MONTH(o.OrderDate), 1), c.Region;

CREATE CLUSTERED INDEX IX_MonthlySales ON #MonthlySales (MonthStart, Region);

WITH ranked AS (
    SELECT MonthStart, Region, Revenue,
           RANK() OVER (PARTITION BY MonthStart ORDER BY Revenue DESC) AS RegionRank
    FROM #MonthlySales
)
SELECT MonthStart, Region, Revenue
FROM ranked
WHERE RegionRank <= 3
ORDER BY MonthStart, RegionRank;

DROP TABLE #MonthlySales;
GO
"#,
    r#"-- Wait for the nightly load, then refresh the summary tables.
DECLARE @tries int = 0;
WHILE NOT EXISTS (SELECT 1 FROM etl.LoadLog WHERE LoadDate = CAST(GETDATE() AS date) AND Status = N'done')
BEGIN
    SET @tries += 1;
    IF @tries > 30
    BEGIN
        RAISERROR (N'The load did not finish after %d checks.', 16, 1, @tries);
        RETURN;
    END;
    WAITFOR DELAY '00:01:00';
END;
PRINT N'Load finished; refreshing.';
EXEC etl.usp_RefreshSummary @AsOf = NULL;
GO
"#,
];

/// Oracle SQL, as typed in SQL*Plus, SQLcl or SQL Developer: one statement
/// each, with the client's `&` substitution variables and `:` binds.
pub const ORACLE: &[&str] = &[
    // The example on gridpnt's docs page.
    r#"SELECT order_id, customer_id, total
FROM reports.orders
ORDER BY order_date DESC
FETCH FIRST 20 ROWS ONLY"#,
    // Valid Oracle from the guard corpus.
    r#"SELECT "SYS"."UTL_HTTP" /* comment */ ."REQUEST"('x') FROM dual"#,
    "SELECT UTL_INADDR.get_host_name() FROM dual",
    "SELECT HTTPURITYPE('x').getclob() FROM dual",
    "INSERT INTO log_table SELECT UTL_HTTP.request('x') FROM dual",
    "SELECT 'UTL_HTTP.request(x)', dbms_sql FROM labels",
    "SELECT nq'{x}' FROM dual",
    "SELECT NQ'<x>' FROM dual",
    // Alternative quoting.
    r#"SELECT q'[Don't panic]' AS motto, q'{It's "fine"}' AS reply, Q'!100% O'Reilly!' AS publisher FROM dual"#,
    "INSERT INTO messages (message_id, body) VALUES (42, nq'{Grüße aus Köln, sagt O'Brien}')",
    r#"UPDATE products SET description = q'<5" and 10" sizes, "XL" isn't stocked>' WHERE product_id = 3001"#,
    // Hierarchies.
    r#"SELECT LPAD(' ', 2 * (LEVEL - 1)) || last_name AS org_chart, employee_id, manager_id, LEVEL
FROM hr.employees
START WITH manager_id IS NULL
CONNECT BY PRIOR employee_id = manager_id
ORDER SIBLINGS BY last_name"#,
    "SELECT employee_id, last_name, CONNECT_BY_ROOT last_name AS top_manager, SYS_CONNECT_BY_PATH(last_name, '/') AS chain, CONNECT_BY_ISLEAF AS is_leaf, LEVEL AS lvl FROM employees START WITH manager_id IS NULL CONNECT BY NOCYCLE PRIOR employee_id = manager_id",
    "SELECT TRUNC(SYSDATE) - LEVEL + 1 AS calendar_day FROM dual CONNECT BY LEVEL <= 30",
    r#"WITH reports_to (employee_id, manager_id, last_name, lvl) AS (
  SELECT employee_id, manager_id, last_name, 1 FROM employees WHERE manager_id IS NULL
  UNION ALL
  SELECT e.employee_id, e.manager_id, e.last_name, r.lvl + 1
  FROM employees e JOIN reports_to r ON e.manager_id = r.employee_id
)
SEARCH DEPTH FIRST BY last_name SET order_seq
CYCLE employee_id SET is_cycle TO 'Y' DEFAULT 'N'
SELECT LPAD(' ', 2 * (lvl - 1)) || last_name AS org_chart FROM reports_to ORDER BY order_seq"#,
    // Top-n and paging.
    r#"SELECT * FROM (
  SELECT a.*, ROWNUM rnum FROM (
    SELECT order_id, customer_id, order_total FROM orders ORDER BY order_total DESC
  ) a WHERE ROWNUM <= 20
) WHERE rnum > 10"#,
    "SELECT employee_id, last_name FROM employees WHERE ROWNUM <= 5",
    "SELECT product_id, product_name, list_price FROM products ORDER BY list_price DESC OFFSET 10 ROWS FETCH NEXT 10 ROWS ONLY",
    "SELECT sale_id, amount FROM sales ORDER BY amount DESC FETCH FIRST 5 PERCENT ROWS WITH TIES",
    // Joins.
    "SELECT d.department_name, e.last_name FROM departments d, employees e WHERE d.department_id = e.department_id(+) AND e.salary(+) > 5000 ORDER BY d.department_name",
    "SELECT d.department_name, e.last_name, e.salary FROM departments d CROSS APPLY (SELECT last_name, salary FROM employees e WHERE e.department_id = d.department_id ORDER BY salary DESC FETCH FIRST 3 ROWS ONLY) e",
    "SELECT c.customer_id, o.last_order FROM customers c OUTER APPLY (SELECT MAX(order_date) AS last_order FROM orders o WHERE o.customer_id = c.customer_id) o",
    "SELECT d.department_name, v.headcount FROM departments d, LATERAL (SELECT COUNT(*) AS headcount FROM employees e WHERE e.department_id = d.department_id) v",
    "select e.last_name, d.department_name from employees e join departments d using (department_id) where e.hire_date > add_months(sysdate, -12)",
    // MODEL, PIVOT, UNPIVOT and MATCH_RECOGNIZE.
    r#"SELECT country, product, year, sales
FROM sales_view
WHERE country IN ('Italy', 'Japan')
MODEL
  PARTITION BY (country)
  DIMENSION BY (product, year)
  MEASURES (amount sales)
  RULES (
    sales['Bounce', 2025] = sales['Bounce', 2024] * 1.1,
    sales['Y Box', 2025] = AVG(sales)['Y Box', year BETWEEN 2022 AND 2024]
  )
ORDER BY country, product, year"#,
    r#"SELECT * FROM (
  SELECT EXTRACT(YEAR FROM order_date) AS order_year, order_mode, order_total FROM oe.orders
)
PIVOT (SUM(order_total) AS total FOR order_mode IN ('direct' AS direct, 'online' AS online))
ORDER BY order_year"#,
    "SELECT product_code, quarter, quantity FROM quarterly_sales UNPIVOT INCLUDE NULLS (quantity FOR quarter IN (q1_qty AS 'Q1', q2_qty AS 'Q2', q3_qty AS 'Q3', q4_qty AS 'Q4'))",
    r#"SELECT *
FROM ticker
MATCH_RECOGNIZE (
  PARTITION BY symbol
  ORDER BY tstamp
  MEASURES STRT.tstamp AS start_tstamp,
           LAST(DOWN.tstamp) AS bottom_tstamp,
           LAST(UP.tstamp) AS end_tstamp
  ONE ROW PER MATCH
  AFTER MATCH SKIP TO LAST UP
  PATTERN (STRT DOWN+ UP+)
  DEFINE
    DOWN AS DOWN.price < PREV(DOWN.price),
    UP AS UP.price > PREV(UP.price)
) MR
ORDER BY MR.symbol, MR.start_tstamp"#,
    // Functions and pseudo-columns.
    "SELECT employee_id, NVL(commission_pct, 0) AS commission, NVL2(manager_id, 'Reports to ' || manager_id, 'Top level') AS reporting, DECODE(department_id, 10, 'Administration', 20, 'Marketing', 'Other') AS dept FROM employees",
    "SELECT SYSDATE, SYSTIMESTAMP, USER, SYS_CONTEXT('USERENV', 'DB_NAME') AS db FROM dual",
    "SELECT ROWID, last_name FROM employees WHERE department_id = 20",
    "DELETE FROM customers a WHERE a.ROWID > (SELECT MIN(b.ROWID) FROM customers b WHERE b.email = a.email)",
    "SELECT customer_id FROM customers MINUS SELECT customer_id FROM orders",
    "SELECT department_id, LISTAGG(last_name, ', ') WITHIN GROUP (ORDER BY hire_date) AS staff FROM employees GROUP BY department_id",
    "SELECT department_id, LISTAGG(email, ';' ON OVERFLOW TRUNCATE '...' WITH COUNT) WITHIN GROUP (ORDER BY email) AS mailing_list FROM employees GROUP BY department_id",
    "SELECT department_id, MIN(salary) KEEP (DENSE_RANK FIRST ORDER BY commission_pct) AS worst, MAX(salary) KEEP (DENSE_RANK LAST ORDER BY commission_pct) AS best FROM employees GROUP BY department_id",
    "SELECT TO_CHAR(hire_date, 'YYYY-MM-DD HH24:MI:SS') AS hired, TO_DATE('2024-03-01', 'YYYY-MM-DD') AS start_date, TO_NUMBER('1,234.50', '9G999D99') AS amount, ADD_MONTHS(SYSDATE, -3) AS quarter_ago, MONTHS_BETWEEN(SYSDATE, hire_date) AS months, TRUNC(SYSDATE, 'MM') AS month_start, LAST_DAY(SYSDATE) AS month_end FROM employees",
    "SELECT REGEXP_SUBSTR(email, '[^@]+', 1, 1) AS local_part, REGEXP_REPLACE(phone_number, '[^0-9]', '') AS digits, INSTR(email, '@') AS at_pos, SUBSTR(last_name, 1, 3) AS prefix FROM employees WHERE REGEXP_LIKE(email, '^[A-Z]+$', 'i')",
    r#"SELECT last_name FROM employees WHERE job_id LIKE 'SA\_%' ESCAPE '\'"#,
    "SELECT COUNT(DISTINCT customer_id) AS exact, APPROX_COUNT_DISTINCT(customer_id) AS approx FROM orders",
    "SELECT DBMS_METADATA.GET_DDL('TABLE', 'ORDERS', 'SALES') FROM dual",
    // Dates, times and intervals.
    "SELECT order_id FROM orders WHERE order_date >= DATE '2024-01-01' AND order_date < DATE '2024-01-01' + INTERVAL '1' MONTH AND last_modified > TIMESTAMP '2024-01-15 08:30:00'",
    "SELECT SYSTIMESTAMP - INTERVAL '1' DAY AS yesterday, SYSDATE + INTERVAL '30' MINUTE AS soon, INTERVAL '2 03:30:00' DAY TO SECOND AS shift_length, NUMTODSINTERVAL(90, 'MINUTE') AS ninety FROM dual",
    "SELECT FROM_TZ(CAST(order_date AS TIMESTAMP), 'UTC') AT TIME ZONE 'Europe/Berlin' AS local_time, CURRENT_DATE, LOCALTIMESTAMP, SESSIONTIMEZONE FROM orders",
    // Flashback, sampling and partitions.
    "SELECT * FROM employees AS OF TIMESTAMP (SYSTIMESTAMP - INTERVAL '60' MINUTE) WHERE last_name = 'Chung'",
    "SELECT * FROM orders AS OF SCN :scn WHERE order_id = :order_id",
    "SELECT versions_starttime, versions_operation, salary FROM employees VERSIONS BETWEEN TIMESTAMP SYSTIMESTAMP - INTERVAL '1' HOUR AND SYSTIMESTAMP WHERE employee_id = 100",
    "SELECT COUNT(*) * 10 AS estimated_rows FROM orders SAMPLE (10)",
    "SELECT * FROM orders SAMPLE BLOCK (1) SEED (42)",
    "SELECT * FROM sales PARTITION (sales_q1_2024) WHERE amount > 1000",
    "SELECT * FROM sales PARTITION FOR (DATE '2024-03-15')",
    "FLASHBACK TABLE orders TO TIMESTAMP SYSTIMESTAMP - INTERVAL '10' MINUTE",
    // Binds, substitution variables and hints.
    "SELECT * FROM orders WHERE customer_id = :customer_id AND order_date >= :since",
    "UPDATE orders SET status = :1 WHERE order_id = :2",
    "SELECT employee_id, last_name, salary FROM employees WHERE department_id = &dept_id AND salary > &&min_salary ORDER BY salary DESC",
    "SELECT /*+ INDEX(e emp_department_ix) */ e.last_name, e.salary FROM employees e WHERE e.department_id = 50",
    "SELECT /*+ PARALLEL(o, 8) FULL(o) */ COUNT(*) FROM orders o WHERE o.order_date >= ADD_MONTHS(TRUNC(SYSDATE, 'YYYY'), -12)",
    "INSERT /*+ APPEND */ INTO sales_history SELECT * FROM sales WHERE sale_date < ADD_MONTHS(TRUNC(SYSDATE, 'YYYY'), -12)",
    // DML.
    r#"MERGE INTO bonuses b
USING (SELECT employee_id, salary, department_id FROM employees WHERE department_id = 80) s
ON (b.employee_id = s.employee_id)
WHEN MATCHED THEN
  UPDATE SET b.bonus = b.bonus + s.salary * .01
  WHERE s.salary > 1000
  DELETE WHERE (s.salary > 8000)
WHEN NOT MATCHED THEN
  INSERT (b.employee_id, b.bonus) VALUES (s.employee_id, s.salary * .01)
  WHERE (s.salary <= 8000)"#,
    r#"INSERT ALL
  INTO sales_by_day (product_id, sale_day, amount) VALUES (product_id, week_start, mon_amt)
  INTO sales_by_day (product_id, sale_day, amount) VALUES (product_id, week_start + 1, tue_amt)
SELECT product_id, week_start, mon_amt, tue_amt FROM weekly_sales"#,
    r#"INSERT FIRST
  WHEN order_total > 10000 THEN INTO large_orders (order_id, order_total) VALUES (order_id, order_total)
  WHEN order_total > 1000 THEN INTO medium_orders (order_id, order_total) VALUES (order_id, order_total)
  ELSE INTO small_orders (order_id, order_total) VALUES (order_id, order_total)
SELECT order_id, order_total FROM orders WHERE order_date >= TRUNC(SYSDATE) - 1"#,
    "UPDATE employees SET salary = salary * 1.1 WHERE employee_id = :emp_id RETURNING salary, last_name INTO :new_salary, :emp_name",
    "INSERT INTO invoices (customer_id, amount, description) VALUES (:customer_id, :amount, 'Monthly fee') RETURNING invoice_id INTO :invoice_id",
    "INSERT INTO orders (order_id, customer_id, order_date, status) VALUES (order_seq.NEXTVAL, :customer_id, SYSDATE, 'NEW')",
    "UPDATE (SELECT o.status, c.credit_hold FROM orders o JOIN customers c ON c.customer_id = o.customer_id WHERE o.status = 'NEW') SET status = 'ON_HOLD' WHERE credit_hold = 'Y'",
    "UPDATE employees e SET (salary, commission_pct) = (SELECT AVG(salary), AVG(commission_pct) FROM employees x WHERE x.department_id = e.department_id) WHERE e.department_id = 30",
    "SELECT employee_id, salary FROM employees WHERE department_id = 60 FOR UPDATE OF salary NOWAIT",
    "SELECT job_id, payload FROM job_queue WHERE status = 'READY' ORDER BY priority FOR UPDATE SKIP LOCKED",
    // Remote objects.
    "SELECT customer_id, cust_last_name FROM customers@sales_link WHERE nls_territory = 'AMERICA'",
    "INSERT INTO local_orders SELECT * FROM orders@hq.example.com WHERE order_date > SYSDATE - 1",
    "CREATE OR REPLACE SYNONYM remote_orders FOR orders@sales_link",
    // JSON, XML and collections.
    r#"SELECT jt.*
FROM purchase_orders po,
     JSON_TABLE(po.po_document, '$.LineItems[*]'
       COLUMNS (
         item_no NUMBER PATH '$.ItemNumber',
         part_desc VARCHAR2(200) PATH '$.Part.Description',
         quantity NUMBER PATH '$.Quantity'
       )) jt
WHERE JSON_VALUE(po.po_document, '$.PONumber' RETURNING NUMBER) = 1600"#,
    "SELECT d.department_name, JSON_ARRAYAGG(JSON_OBJECT('id' VALUE e.employee_id, 'name' VALUE e.last_name) ORDER BY e.last_name) AS staff FROM departments d JOIN employees e ON e.department_id = d.department_id GROUP BY d.department_name",
    r#"SELECT x.emp_name, x.salary
FROM hr_documents d,
     XMLTABLE('/employees/employee' PASSING d.doc
       COLUMNS emp_name VARCHAR2(100) PATH 'name',
               salary NUMBER PATH 'salary') x"#,
    r#"SELECT XMLELEMENT("order", XMLATTRIBUTES(o.order_id AS "id"), XMLFOREST(o.customer_id, o.order_total AS "total")) AS xml_doc FROM orders o WHERE o.order_date > SYSDATE - 7"#,
    "SELECT COLUMN_VALUE AS department_id FROM TABLE(sys.odcinumberlist(10, 20, 30))",
    "SELECT * FROM TABLE(DBMS_XPLAN.DISPLAY_CURSOR(NULL, NULL, 'ALLSTATS LAST'))",
    "SELECT d.department_name, CAST(MULTISET(SELECT e.last_name FROM employees e WHERE e.department_id = d.department_id) AS sys.odcivarchar2list) AS staff FROM departments d",
    // Subquery factoring, analytics and grouping.
    r#"WITH dept_costs AS (
  SELECT department_name, SUM(salary) AS dept_total
  FROM employees e JOIN departments d ON e.department_id = d.department_id
  GROUP BY department_name
), avg_cost AS (
  SELECT SUM(dept_total) / COUNT(*) AS avg FROM dept_costs
)
SELECT * FROM dept_costs WHERE dept_total > (SELECT avg FROM avg_cost) ORDER BY department_name"#,
    "SELECT employee_id, department_id, salary, RANK() OVER (PARTITION BY department_id ORDER BY salary DESC) AS salary_rank, RATIO_TO_REPORT(salary) OVER (PARTITION BY department_id) AS share_of_dept, LAG(salary) OVER (ORDER BY hire_date) AS previous_hire_salary FROM employees",
    "SELECT sale_date, amount, AVG(amount) OVER (ORDER BY sale_date RANGE BETWEEN INTERVAL '6' DAY PRECEDING AND CURRENT ROW) AS weekly_avg FROM daily_sales",
    "SELECT department_id, job_id, SUM(salary) AS payroll, GROUPING_ID(department_id, job_id) AS gid FROM employees GROUP BY ROLLUP (department_id, job_id)",
    "SELECT order_id FROM orders o WHERE NOT EXISTS (SELECT NULL FROM order_items i WHERE i.order_id = o.order_id)",
    "SELECT * FROM employees WHERE (department_id, salary) IN (SELECT department_id, MAX(salary) FROM employees GROUP BY department_id)",
    // DDL and session statements.
    r#"CREATE TABLE invoices (
  invoice_id   NUMBER GENERATED ALWAYS AS IDENTITY,
  customer_id  NUMBER(10) NOT NULL,
  amount       NUMBER(10,2) DEFAULT 0 NOT NULL,
  description  VARCHAR2(100 CHAR),
  created_at   TIMESTAMP WITH TIME ZONE DEFAULT SYSTIMESTAMP,
  CONSTRAINT invoices_pk PRIMARY KEY (invoice_id),
  CONSTRAINT invoices_customer_fk FOREIGN KEY (customer_id) REFERENCES customers (customer_id)
)"#,
    r#"CREATE TABLE sales (
  sale_id    NUMBER(12) NOT NULL,
  sale_date  DATE NOT NULL,
  amount     NUMBER(12,2)
)
PARTITION BY RANGE (sale_date)
INTERVAL (NUMTOYMINTERVAL(1, 'MONTH'))
(PARTITION sales_2023 VALUES LESS THAN (DATE '2024-01-01'))"#,
    "CREATE GLOBAL TEMPORARY TABLE gtt_order_ids (order_id NUMBER(12) PRIMARY KEY) ON COMMIT DELETE ROWS",
    "CREATE OR REPLACE VIEW open_orders_v AS SELECT order_id, customer_id, order_date FROM orders WHERE status = 'OPEN' WITH READ ONLY",
    "CREATE MATERIALIZED VIEW daily_sales_mv BUILD IMMEDIATE REFRESH COMPLETE ON DEMAND AS SELECT TRUNC(sale_date) AS sale_day, SUM(amount) AS total FROM sales GROUP BY TRUNC(sale_date)",
    "CREATE INDEX emp_upper_name_ix ON employees (UPPER(last_name))",
    "CREATE SEQUENCE order_seq START WITH 1000 INCREMENT BY 1 CACHE 20 NOCYCLE",
    "ALTER TABLE orders ADD (shipped_at DATE, carrier VARCHAR2(30 CHAR))",
    "ALTER TABLE orders MODIFY (status VARCHAR2(20 CHAR) DEFAULT 'NEW' NOT NULL)",
    "COMMENT ON COLUMN orders.status IS 'Lifecycle state: NEW, PAID, SHIPPED or CANCELLED'",
    "GRANT SELECT, INSERT, UPDATE ON orders TO order_entry_role",
    "TRUNCATE TABLE staging_orders REUSE STORAGE",
    "LOCK TABLE orders IN EXCLUSIVE MODE NOWAIT",
    "ALTER SESSION SET NLS_DATE_FORMAT = 'YYYY-MM-DD HH24:MI:SS'",
    "ALTER SESSION SET CURRENT_SCHEMA = hr",
    "EXPLAIN PLAN SET STATEMENT_ID = 'top_customers' FOR SELECT customer_id, SUM(order_total) FROM orders GROUP BY customer_id",
    "CALL DBMS_STATS.GATHER_TABLE_STATS('SALES', 'ORDERS')",
    "SAVEPOINT before_cleanup",
    "ROLLBACK TO SAVEPOINT before_cleanup",
    // The dictionary.
    "SELECT owner, table_name, num_rows, last_analyzed FROM all_tables WHERE owner = 'HR' ORDER BY table_name",
    "select column_name, data_type, data_length, nullable from user_tab_columns where table_name = 'EMPLOYEES' order by column_id",
    "SELECT sid, serial#, username, status, machine FROM v$session WHERE username IS NOT NULL AND type = 'USER'",
    r#"SELECT "Order Id", "Customer Name" FROM "Sales Data"."Q1 Orders" WHERE "Order Id" > 100"#,
];

/// Whole Oracle files as users save them: SQL*Plus commands, PL/SQL blocks
/// and units ended by `/` lines. The server splits them at every `;`, so a
/// block arrives in fragments.
pub const ORACLE_SCRIPTS: &[&str] = &[
    r#"REM Headcount by department, for the monthly report
SET PAGESIZE 100
SET LINESIZE 200
SET FEEDBACK OFF
SET VERIFY OFF
COLUMN department_name FORMAT A30 HEADING 'Department'
COLUMN headcount FORMAT 9999 HEADING 'Staff'
DEFINE min_staff = 5
PROMPT Departments with at least &min_staff employees
SPOOL headcount_report.lst
SELECT d.department_name, COUNT(*) AS headcount
FROM departments d
JOIN employees e ON e.department_id = d.department_id
GROUP BY d.department_name
HAVING COUNT(*) >= &min_staff
ORDER BY headcount DESC;
SPOOL OFF
UNDEFINE min_staff
SET FEEDBACK ON
"#,
    r#"SET SERVEROUTPUT ON SIZE UNLIMITED
VARIABLE dept_id NUMBER
VARIABLE raised NUMBER
EXEC :dept_id := 60

DECLARE
  CURSOR c_emps IS
    SELECT employee_id, salary FROM employees WHERE department_id = :dept_id FOR UPDATE OF salary;
  v_count PLS_INTEGER := 0;
BEGIN
  FOR r IN c_emps LOOP
    UPDATE employees SET salary = r.salary * 1.05 WHERE CURRENT OF c_emps;
    v_count := v_count + 1;
  END LOOP;
  :raised := v_count;
  DBMS_OUTPUT.PUT_LINE('Raised ' || v_count || ' salaries');
END;
/

PRINT raised
ROLLBACK;
"#,
    r#"CREATE OR REPLACE PACKAGE order_api AS
  SUBTYPE order_id_t IS orders.order_id%TYPE;
  PROCEDURE cancel_order (p_order_id IN order_id_t);
  FUNCTION order_total (p_order_id IN order_id_t) RETURN NUMBER;
END order_api;
/

CREATE OR REPLACE PACKAGE BODY order_api AS
  PROCEDURE cancel_order (p_order_id IN order_id_t) IS
    v_order orders%ROWTYPE;
  BEGIN
    SELECT * INTO v_order FROM orders WHERE order_id = p_order_id FOR UPDATE;
    IF v_order.status = 'SHIPPED' THEN
      RAISE_APPLICATION_ERROR(-20001, 'Order ' || p_order_id || ' has already shipped');
    ELSIF v_order.status = 'CANCELLED' THEN
      RETURN;
    ELSE
      UPDATE orders SET status = 'CANCELLED' WHERE order_id = p_order_id;
    END IF;
  EXCEPTION
    WHEN NO_DATA_FOUND THEN
      RAISE_APPLICATION_ERROR(-20002, 'No order ' || p_order_id);
  END cancel_order;

  FUNCTION order_total (p_order_id IN order_id_t) RETURN NUMBER IS
    v_total NUMBER;
  BEGIN
    SELECT SUM(unit_price * quantity) INTO v_total FROM order_items WHERE order_id = p_order_id;
    RETURN NVL(v_total, 0);
  END order_total;
END order_api;
/
SHOW ERRORS PACKAGE BODY order_api
"#,
    r#"CREATE OR REPLACE PROCEDURE archive_old_orders (p_before IN DATE DEFAULT ADD_MONTHS(SYSDATE, -24)) AS
  TYPE t_ids IS TABLE OF orders.order_id%TYPE;
  v_ids t_ids;
BEGIN
  SELECT order_id BULK COLLECT INTO v_ids FROM orders WHERE order_date < p_before;
  FORALL i IN 1 .. v_ids.COUNT
    INSERT INTO orders_archive SELECT * FROM orders WHERE order_id = v_ids(i);
  FORALL i IN 1 .. v_ids.COUNT
    DELETE FROM orders WHERE order_id = v_ids(i);
  EXECUTE IMMEDIATE 'UPDATE archive_runs SET finished_at = SYSTIMESTAMP WHERE run_date = :d'
    USING TRUNC(SYSDATE);
  COMMIT;
END archive_old_orders;
/

CREATE OR REPLACE FUNCTION customer_tier (p_customer_id IN customers.customer_id%TYPE) RETURN VARCHAR2 IS
  v_total NUMBER;
BEGIN
  SELECT NVL(SUM(order_total), 0) INTO v_total FROM orders WHERE customer_id = p_customer_id;
  RETURN CASE WHEN v_total > 100000 THEN 'GOLD' WHEN v_total > 10000 THEN 'SILVER' ELSE 'BRONZE' END;
END;
/

CREATE OR REPLACE TRIGGER orders_biu_trg
BEFORE INSERT OR UPDATE ON orders
FOR EACH ROW
BEGIN
  :NEW.updated_at := SYSTIMESTAMP;
  IF INSERTING THEN
    :NEW.created_by := SYS_CONTEXT('USERENV', 'SESSION_USER');
  END IF;
END;
/
"#,
    r#"-- Drop leftover TMP_ tables, then rebuild the reporting schema.
WHENEVER SQLERROR EXIT SQL.SQLCODE ROLLBACK
SET SERVEROUTPUT ON
DECLARE
  v_sql VARCHAR2(400);
BEGIN
  FOR r IN (SELECT table_name FROM user_tables WHERE table_name LIKE 'TMP\_%' ESCAPE '\') LOOP
    v_sql := 'DROP TABLE ' || DBMS_ASSERT.ENQUOTE_NAME(r.table_name) || ' PURGE';
    BEGIN
      EXECUTE IMMEDIATE v_sql;
      DBMS_OUTPUT.PUT_LINE('Dropped ' || r.table_name);
    EXCEPTION
      WHEN OTHERS THEN
        DBMS_OUTPUT.PUT_LINE('Skipped ' || r.table_name || ': ' || SQLERRM);
    END;
  END LOOP;
END;
/
@create_reporting_tables.sql
@@grants.sql
EXIT
"#,
    r#"-- Smoke tests run after each deploy.
BEGIN NULL; END;
/
DECLARE n INTEGER; BEGIN NULL; END;
/
BEGIN
  EXECUTE IMMEDIATE 'SELECT 1 FROM dual';
END;
/
WITH FUNCTION f RETURN NUMBER IS BEGIN RETURN 1; END;
SELECT f FROM dual
/
SELECT COUNT(*) FROM user_objects WHERE status = 'INVALID';
"#,
];

/// Db2 for Linux, UNIX and Windows 11.5, mostly over its SAMPLE database:
/// one statement each.
pub const DB2: &[&str] = &[
    // The example on gridpnt's docs page.
    r#"SELECT empno, lastname, salary
FROM db2inst1.employee
ORDER BY salary DESC
FETCH FIRST 10 ROWS ONLY"#,
    // Limits and isolation.
    "SELECT empno, lastname, hiredate FROM employee ORDER BY hiredate FETCH FIRST ROW ONLY",
    "SELECT empno, lastname FROM employee FETCH FIRST 5 ROWS ONLY",
    "SELECT empno, lastname FROM employee ORDER BY empno OFFSET 20 ROWS FETCH NEXT 10 ROWS ONLY",
    "SELECT empno, lastname FROM employee ORDER BY empno LIMIT 10 OFFSET 20",
    "SELECT deptno, deptname FROM department ORDER BY deptno LIMIT 5",
    "SELECT COUNT(*) FROM sales WITH UR",
    "SELECT empno, salary FROM employee WHERE workdept = 'D11' WITH CS",
    "SELECT projno, projname FROM project WHERE deptno = 'D01' WITH RS",
    "SELECT SUM(salary) FROM employee WITH RR",
    "SELECT empno, lastname, salary FROM employee WHERE workdept = 'D11' ORDER BY salary DESC FETCH FIRST 20 ROWS ONLY OPTIMIZE FOR 20 ROWS",
    "SELECT empno, lastname, job FROM employee WHERE job = 'MANAGER' FOR READ ONLY WITH UR",
    "SET CURRENT ISOLATION = UR",
    // VALUES, special registers and labeled durations.
    "SELECT CURRENT DATE, CURRENT TIMESTAMP, CURRENT SCHEMA, CURRENT USER, CURRENT SERVER FROM SYSIBM.SYSDUMMY1",
    "VALUES CURRENT DATE",
    "VALUES (1, 'a'), (2, 'b')",
    "VALUES CURRENT TIMESTAMP - CURRENT TIMEZONE",
    "VALUES (SELECT COUNT(*) FROM syscat.tables WHERE tabschema = CURRENT SCHEMA)",
    "SELECT code, label FROM (VALUES (1, 'Low'), (2, 'Medium'), (3, 'High')) AS levels (code, label)",
    "SELECT empno, hiredate, hiredate + 1 MONTH AS first_review, hiredate + 90 DAYS AS probation_end FROM employee WHERE hiredate > CURRENT DATE - 30 DAYS",
    "SELECT * FROM sales WHERE sales_date BETWEEN CURRENT DATE - 1 YEAR AND CURRENT DATE",
    "SELECT order_id FROM orders WHERE created_at >= CURRENT TIMESTAMP - 2 HOURS - 30 MINUTES",
    "SELECT CURRENT TIMESTAMP + 7 DAYS + 2 HOURS AS reminder_at FROM SYSIBM.SYSDUMMY1",
    "SELECT DAYNAME(CURRENT DATE), WEEK_ISO(CURRENT DATE), QUARTER(CURRENT DATE) FROM SYSIBM.SYSDUMMY1",
    "SELECT ADD_MONTHS(CURRENT DATE, 3), LAST_DAY(CURRENT DATE), MONTHS_BETWEEN(CURRENT DATE, DATE('2024-01-01')) FROM SYSIBM.SYSDUMMY1",
    "SELECT TIMESTAMP_FORMAT('2024-03-01 10:00:00', 'YYYY-MM-DD HH24:MI:SS') FROM SYSIBM.SYSDUMMY1",
    "SELECT RAND() AS r, GENERATE_UNIQUE() AS uid_bits, HEX(GENERATE_UNIQUE()) AS uid_hex FROM SYSIBM.SYSDUMMY1",
    // OLAP functions and grouping.
    "SELECT workdept, empno, salary, ROW_NUMBER() OVER (PARTITION BY workdept ORDER BY salary DESC) AS rn, RANK() OVER (ORDER BY salary DESC) AS salary_rank, RATIO_TO_REPORT(salary) OVER (PARTITION BY workdept) AS dept_share FROM employee",
    "SELECT empno, hiredate, salary, DENSE_RANK() OVER (ORDER BY salary DESC) AS pay_band, SUM(salary) OVER (PARTITION BY workdept ORDER BY hiredate ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) AS cumulative, COUNT(*) OVER () AS total_rows FROM employee",
    "SELECT workdept, LISTAGG(lastname, ', ') WITHIN GROUP (ORDER BY lastname) AS names FROM employee GROUP BY workdept",
    "SELECT workdept, AVG(salary) AS avg_salary, COUNT(*) AS headcount FROM employee GROUP BY workdept HAVING COUNT(*) > 3 ORDER BY 2 DESC",
    "SELECT workdept, job, SUM(salary) AS payroll FROM employee GROUP BY ROLLUP (workdept, job)",
    "SELECT workdept, sex, AVG(salary) FROM employee GROUP BY GROUPING SETS ((workdept), (sex), ())",
    // Functions and operators.
    "SELECT empno, TIMESTAMPDIFF(256, CHAR(CURRENT TIMESTAMP - TIMESTAMP(hiredate, '00:00:00'))) AS years_employed FROM employee",
    "SELECT firstnme CONCAT ' ' CONCAT lastname AS full_name FROM employee",
    "SELECT TRIM(lastname) || ', ' || TRIM(firstnme) AS sort_name, LENGTH(lastname), UPPER(job), LOWER(workdept) FROM employee",
    "SELECT SUBSTR(lastname, 1, 3), LOCATE('A', lastname), POSSTR(lastname, 'SON'), STRIP(firstnme) FROM employee",
    "SELECT COALESCE(comm, 0) AS comm, VALUE(bonus, 0) AS bonus, NULLIF(job, '') AS job FROM employee",
    "SELECT empno, CASE WHEN edlevel >= 18 THEN 'Graduate' WHEN edlevel >= 16 THEN 'Bachelor' ELSE 'Other' END AS education, DECODE(sex, 'M', 'Male', 'F', 'Female', 'Unknown') AS gender FROM employee",
    "SELECT VARCHAR_FORMAT(CURRENT TIMESTAMP, 'YYYY-MM-DD HH24:MI:SS') AS now_text, TO_CHAR(hiredate, 'YYYY-MM') AS hire_month FROM employee",
    "SELECT DAYS(CURRENT DATE) - DAYS(hiredate) AS days_employed, YEAR(hiredate), MONTHNAME(hiredate), DAYOFWEEK(hiredate) FROM employee",
    "SELECT CHAR(hiredate, ISO) AS iso_date, DATE('2024-03-01') AS d, TIMESTAMP('2024-03-01-12.00.00') AS ts FROM employee",
    "SELECT empno, lastname FROM employee WHERE REGEXP_LIKE(lastname, '^[A-M]')",
    // DECFLOAT.
    r#"CREATE TABLE ledger (
  entry_id BIGINT NOT NULL GENERATED ALWAYS AS IDENTITY (START WITH 1 INCREMENT BY 1),
  account_no CHAR(10) NOT NULL,
  amount DECFLOAT(34) NOT NULL,
  posted_at TIMESTAMP NOT NULL DEFAULT CURRENT TIMESTAMP,
  PRIMARY KEY (entry_id)
)"#,
    "SELECT entry_id, amount, CAST(amount AS DECFLOAT(16)) AS amount16, DECFLOAT('0.1') + DECFLOAT('0.2') AS exact_sum FROM ledger",
    // Parameters and host variables.
    "SELECT empno, lastname, salary FROM employee WHERE workdept = ? AND salary > ?",
    "SELECT CAST(? AS INTEGER) + 1 AS next_value FROM SYSIBM.SYSDUMMY1",
    "SELECT lastname, salary INTO :lastname, :salary FROM employee WHERE empno = :empno",
    "UPDATE employee SET bonus = bonus + :amount WHERE workdept = :dept",
    // Table functions, XML and JSON.
    "SELECT tabschema, tabname, rows_read, rows_inserted FROM TABLE(MON_GET_TABLE('', '', -2)) AS t ORDER BY rows_read DESC FETCH FIRST 10 ROWS ONLY",
    "SELECT tabname, data_object_p_size, index_object_p_size FROM TABLE(SYSPROC.ADMIN_GET_TAB_INFO('DB2INST1', 'EMPLOYEE')) AS info",
    r#"SELECT x.custid, x.name, x.city
FROM customer c,
     XMLTABLE('$d/customerinfo' PASSING c.info AS "d"
       COLUMNS custid INTEGER PATH '@Cid',
               name VARCHAR(30) PATH 'name',
               city VARCHAR(30) PATH 'addr/city') AS x"#,
    r#"SELECT c.cust_id, j.email, j.tier
FROM customer_profiles c,
     JSON_TABLE(c.profile, 'strict $'
       COLUMNS (email VARCHAR(254) PATH '$.contact.email',
                tier VARCHAR(10) PATH '$.loyalty.tier')
       ERROR ON ERROR) AS j"#,
    "SELECT cust_id, JSON_VALUE(profile, '$.contact.email' RETURNING VARCHAR(254)) AS email FROM customer_profiles",
    // The catalog.
    "SELECT tabschema, tabname, card, stats_time FROM syscat.tables WHERE tabschema NOT LIKE 'SYS%' AND type = 'T' ORDER BY card DESC FETCH FIRST 20 ROWS ONLY",
    "SELECT colname, typename, length, scale, nulls FROM syscat.columns WHERE tabschema = 'DB2INST1' AND tabname = 'EMPLOYEE' ORDER BY colno",
    "SELECT indname, colnames, uniquerule FROM syscat.indexes WHERE tabschema = 'DB2INST1' AND tabname = 'EMPLOYEE'",
    "select tabname, colcount from syscat.tables where tabschema = current schema order by tabname",
    "SELECT inst_name, release_num, service_level FROM SYSIBMADM.ENV_INST_INFO",
    // Queries.
    "SELECT e.empno, e.lastname, d.deptname FROM employee e INNER JOIN department d ON e.workdept = d.deptno WHERE e.salary > 50000",
    "SELECT d.deptno, d.deptname, e.lastname AS manager FROM department d LEFT OUTER JOIN employee e ON e.empno = d.mgrno",
    "SELECT e.empno, e.lastname FROM employee e WHERE EXISTS (SELECT 1 FROM emp_act a WHERE a.empno = e.empno AND a.projno = 'MA2100')",
    "SELECT empno FROM employee WHERE empno IN (SELECT empno FROM emp_act WHERE projno LIKE 'MA%')",
    "SELECT empno FROM employee EXCEPT SELECT empno FROM emp_act",
    "SELECT empno FROM employee INTERSECT SELECT respemp FROM project",
    "WITH payroll (dept, total) AS (SELECT workdept, SUM(salary + bonus + comm) FROM employee GROUP BY workdept) SELECT dept, total FROM payroll WHERE total > (SELECT AVG(total) FROM payroll)",
    r#"WITH dept_tree (deptno, deptname, admrdept, depth) AS (
  SELECT deptno, deptname, admrdept, 1 FROM department WHERE deptno = 'A00'
  UNION ALL
  SELECT d.deptno, d.deptname, d.admrdept, t.depth + 1
  FROM department d, dept_tree t
  WHERE d.admrdept = t.deptno AND d.deptno <> 'A00' AND t.depth < 10
)
SELECT deptno, deptname, depth FROM dept_tree"#,
    r#"SELECT "OrderId", "Customer Name" FROM "Sales"."Q1 Orders" WHERE "OrderId" > 100"#,
    // Changes.
    "INSERT INTO department (deptno, deptname, mgrno, admrdept) VALUES ('X01', 'DATA PLATFORM', NULL, 'A00')",
    "UPDATE employee SET salary = salary * 1.03, bonus = bonus + 500 WHERE workdept IN ('D11', 'D21') AND hiredate < CURRENT DATE - 5 YEARS",
    "DELETE FROM emp_act WHERE emendate < CURRENT DATE - 7 YEARS",
    r#"MERGE INTO archive.employee AS ar
USING (SELECT empno, lastname, salary FROM employee) AS e
ON ar.empno = e.empno
WHEN MATCHED AND e.salary <> ar.salary THEN UPDATE SET salary = e.salary
WHEN NOT MATCHED THEN INSERT (empno, lastname, salary) VALUES (e.empno, e.lastname, e.salary)
ELSE IGNORE"#,
    "SELECT order_id, created_at FROM FINAL TABLE (INSERT INTO orders (customer_id, total) VALUES (?, ?))",
    "INSERT INTO emp_backup SELECT * FROM employee WHERE workdept = 'D11'",
    "TRUNCATE TABLE staging.orders IMMEDIATE",
    // Definitions.
    "CREATE TABLE sales_fact (sale_date DATE NOT NULL, store_id INTEGER NOT NULL, product_id INTEGER NOT NULL, quantity INTEGER, amount DECIMAL(12, 2)) ORGANIZE BY COLUMN",
    "CREATE TABLE emp_backup LIKE employee",
    "CREATE TABLE dept_salary_mqt AS (SELECT workdept, SUM(salary) AS total_salary, COUNT(*) AS headcount FROM employee GROUP BY workdept) DATA INITIALLY DEFERRED REFRESH DEFERRED",
    "REFRESH TABLE dept_salary_mqt",
    "CREATE INDEX emp_dept_salary_ix ON employee (workdept, salary DESC) ALLOW REVERSE SCANS",
    "CREATE VIEW dept_summary (deptno, headcount, payroll) AS SELECT workdept, COUNT(*), SUM(salary) FROM employee GROUP BY workdept",
    "CREATE SEQUENCE order_seq AS BIGINT START WITH 1000 INCREMENT BY 1 CACHE 50 NO CYCLE",
    "VALUES NEXT VALUE FOR order_seq",
    "ALTER TABLE employee ADD COLUMN email VARCHAR(254)",
    "ALTER TABLE employee ALTER COLUMN email SET DATA TYPE VARCHAR(320)",
    "DECLARE GLOBAL TEMPORARY TABLE session.recent_orders (order_id INTEGER, total DECIMAL(10, 2)) ON COMMIT PRESERVE ROWS NOT LOGGED WITH REPLACE",
    "CREATE GLOBAL TEMPORARY TABLE app.work_items (item_id INTEGER NOT NULL, status CHAR(1)) ON COMMIT DELETE ROWS",
    "COMMENT ON TABLE employee IS 'Employees of the sample company'",
    "GRANT SELECT ON TABLE employee TO USER reporting",
    // Administration.
    "CALL SYSPROC.ADMIN_CMD('RUNSTATS ON TABLE db2inst1.employee WITH DISTRIBUTION AND DETAILED INDEXES ALL')",
    "CALL SYSPROC.ADMIN_CMD('REORG TABLE db2inst1.employee')",
    "SET SCHEMA db2inst1",
    "LOCK TABLE employee IN SHARE MODE",
    "EXPLAIN PLAN FOR SELECT * FROM employee WHERE workdept = 'D11'",
];

/// Whole Db2 files as users save them for the command line processor:
/// CLP commands, and SQL PL routines behind `--#SET TERMINATOR @`. The
/// server splits them at every `;`, so a routine arrives in fragments.
pub const DB2_SCRIPTS: &[&str] = &[
    r#"-- Nightly statistics for the SAMPLE database: db2 -tvf nightly.sql
CONNECT TO sample;
SET SCHEMA db2inst1;
RUNSTATS ON TABLE db2inst1.employee WITH DISTRIBUTION AND DETAILED INDEXES ALL;
REORGCHK CURRENT STATISTICS ON TABLE db2inst1.employee;
LIST TABLES FOR SCHEMA db2inst1;
DESCRIBE TABLE db2inst1.employee;
EXPORT TO /tmp/employee.del OF DEL MODIFIED BY COLDEL| SELECT * FROM employee WITH UR;
VALUES CURRENT TIMESTAMP;
CONNECT RESET;
TERMINATE;
"#,
    r#"--#SET TERMINATOR @
CREATE OR REPLACE PROCEDURE app.raise_salary (IN p_empno CHAR(6), IN p_pct DECIMAL(5, 2))
LANGUAGE SQL
BEGIN
  DECLARE v_salary DECIMAL(9, 2) DEFAULT NULL;
  SELECT salary INTO v_salary FROM employee WHERE empno = p_empno;
  IF v_salary IS NULL THEN
    SIGNAL SQLSTATE '75001' SET MESSAGE_TEXT = 'Unknown employee';
  ELSEIF p_pct > 10 THEN
    SIGNAL SQLSTATE '75002' SET MESSAGE_TEXT = 'Raise too large';
  ELSE
    UPDATE employee SET salary = salary * (1 + p_pct / 100) WHERE empno = p_empno;
  END IF;
END@
--#SET TERMINATOR ;
CALL app.raise_salary('000010', 5);
"#,
    r#"--#SET TERMINATOR @
CREATE OR REPLACE PROCEDURE app.purge_activity (IN p_keep_days INTEGER, OUT p_deleted INTEGER)
LANGUAGE SQL
MODIFIES SQL DATA
BEGIN
  DECLARE v_batch INTEGER DEFAULT 1;
  DECLARE v_total INTEGER DEFAULT 0;
  DECLARE EXIT HANDLER FOR SQLEXCEPTION
  BEGIN
    ROLLBACK;
    RESIGNAL;
  END;

  WHILE v_batch > 0 DO
    DELETE FROM (SELECT * FROM emp_act WHERE emendate < CURRENT DATE - p_keep_days DAYS FETCH FIRST 1000 ROWS ONLY);
    GET DIAGNOSTICS v_batch = ROW_COUNT;
    SET v_total = v_total + v_batch;
    COMMIT;
  END WHILE;
  SET p_deleted = v_total;
END@

CREATE OR REPLACE PROCEDURE app.dept_report ()
LANGUAGE SQL
DYNAMIC RESULT SETS 1
BEGIN
  DECLARE v_line VARCHAR(200) DEFAULT '';
  DECLARE c_result CURSOR WITH RETURN TO CALLER FOR
    SELECT deptno, deptname FROM department ORDER BY deptno;
  FOR v AS c_depts CURSOR FOR SELECT deptno, deptname FROM department DO
    SET v_line = v.deptno CONCAT ': ' CONCAT v.deptname;
    CALL DBMS_OUTPUT.PUT_LINE(v_line);
  END FOR;
  OPEN c_result;
END@
--#SET TERMINATOR ;
CALL app.purge_activity(365, ?);
CALL app.dept_report();
"#,
    r#"--#SET TERMINATOR @
CREATE OR REPLACE TRIGGER app.employee_salary_audit
AFTER UPDATE OF salary ON employee
REFERENCING OLD AS o NEW AS n
FOR EACH ROW
WHEN (n.salary <> o.salary)
BEGIN ATOMIC
  INSERT INTO app.salary_audit (empno, old_salary, new_salary, changed_at, changed_by)
  VALUES (n.empno, o.salary, n.salary, CURRENT TIMESTAMP, CURRENT USER);
END@

CREATE OR REPLACE FUNCTION app.tenure_years (p_hired DATE)
RETURNS INTEGER
LANGUAGE SQL
NOT DETERMINISTIC
NO EXTERNAL ACTION
READS SQL DATA
BEGIN ATOMIC
  DECLARE v_years INTEGER DEFAULT 0;
  SET v_years = YEAR(CURRENT DATE - p_hired);
  RETURN v_years;
END@
--#SET TERMINATOR ;
SELECT empno, lastname, app.tenure_years(hiredate) AS tenure FROM employee ORDER BY 3 DESC;
"#,
    r#"-- Load this week's prices through a temporary table.
DECLARE GLOBAL TEMPORARY TABLE session.new_prices (
  product_id INTEGER NOT NULL,
  price DECIMAL(10, 2) NOT NULL
) ON COMMIT PRESERVE ROWS NOT LOGGED WITH REPLACE;

INSERT INTO session.new_prices (product_id, price)
SELECT product_id, price FROM staging.price_feed WHERE feed_date = CURRENT DATE;

MERGE INTO app.prices AS p
USING session.new_prices AS n
ON p.product_id = n.product_id
WHEN MATCHED AND p.price <> n.price THEN
  UPDATE SET price = n.price, updated_at = CURRENT TIMESTAMP
WHEN NOT MATCHED THEN
  INSERT (product_id, price, updated_at) VALUES (n.product_id, n.price, CURRENT TIMESTAMP)
ELSE IGNORE;

COMMIT;
SELECT COUNT(*) FROM app.prices WHERE updated_at > CURRENT TIMESTAMP - 1 HOUR WITH UR;
"#,
    r#"--#SET TERMINATOR @
BEGIN
  DECLARE v_count INTEGER DEFAULT 0;
  FOR r AS SELECT tabschema, tabname FROM syscat.tables WHERE tabschema = 'STAGING' AND type = 'T' DO
    EXECUTE IMMEDIATE 'DELETE FROM ' || r.tabschema || '.' || r.tabname;
    SET v_count = v_count + 1;
  END FOR;
  CALL DBMS_OUTPUT.PUT_LINE('Emptied ' || v_count || ' staging tables');
END@
--#SET TERMINATOR ;
COMMIT;
"#,
];

/// SAP HANA 2.0 and HANA Cloud: one statement each.
pub const HANA: &[&str] = &[
    // The example on gridpnt's docs page.
    r#"SELECT TOP 10 "ORDER_ID", "TOTAL"
FROM "SALES"."ORDERS"
ORDER BY "CREATED_AT" DESC"#,
    // Limits, DUMMY and the session.
    r#"SELECT "ORDER_ID", "CUSTOMER_ID", "TOTAL" FROM "SALES"."ORDERS" ORDER BY "CREATED_AT" DESC LIMIT 20 OFFSET 40"#,
    r#"SELECT TOP 5 "PRODUCT_ID", "PRODUCT_NAME" FROM "SALES"."PRODUCTS" ORDER BY "LIST_PRICE" DESC"#,
    "SELECT * FROM DUMMY",
    "SELECT CURRENT_DATE, CURRENT_TIMESTAMP, CURRENT_UTCTIMESTAMP, CURRENT_USER, CURRENT_SCHEMA, SESSION_USER FROM DUMMY",
    "SELECT SESSION_CONTEXT('APPLICATION') AS app, CURRENT_CONNECTION AS conn FROM DUMMY",
    "SELECT UTCTOLOCAL(CURRENT_UTCTIMESTAMP, 'CET') AS berlin_time, NOW() FROM DUMMY",
    "SET SCHEMA \"SALES\"",
    "SET 'APPLICATION' = 'gridpnt'",
    "SET TRANSACTION ISOLATION LEVEL READ COMMITTED",
    // Series data.
    "SELECT GENERATED_PERIOD_START AS hour_start FROM SERIES_GENERATE_TIMESTAMP('INTERVAL 1 HOUR', '2024-01-01 00:00:00', '2024-01-02 00:00:00')",
    "SELECT GENERATED_PERIOD_START AS n FROM SERIES_GENERATE_INTEGER(1, 0, 10)",
    r#"SELECT d.GENERATED_PERIOD_START AS "DAY", IFNULL(SUM(o."TOTAL"), 0) AS "REVENUE"
FROM SERIES_GENERATE_DATE('INTERVAL 1 DAY', '2024-03-01', '2024-04-01') AS d
LEFT JOIN "SALES"."ORDERS" AS o ON TO_DATE(o."CREATED_AT") = d.GENERATED_PERIOD_START
GROUP BY d.GENERATED_PERIOD_START
ORDER BY 1"#,
    r#"CREATE COLUMN TABLE "IOT"."SENSOR_READINGS" (
  "SENSOR_ID" INTEGER NOT NULL,
  "TS" TIMESTAMP NOT NULL,
  "TEMPERATURE" DOUBLE
)
SERIES (
  SERIES KEY ("SENSOR_ID")
  EQUIDISTANT INCREMENT BY INTERVAL 1 HOUR MISSING ELEMENTS ALLOWED
  PERIOD FOR SERIES ("TS")
)"#,
    r#"SELECT "TS", "TEMPERATURE", SERIES_FILTER(VALUE => "TEMPERATURE", METHOD_NAME => 'SINGLESMOOTH', ALPHA => 0.2) OVER (ORDER BY "TS") AS "SMOOTHED" FROM "IOT"."SENSOR_READINGS" WHERE "SENSOR_ID" = 7"#,
    r#"SELECT SERIES_ROUND("TS", 'INTERVAL 1 DAY', ROUND_DOWN) AS "DAY", AVG("TEMPERATURE") AS "AVG_TEMP" FROM "IOT"."SENSOR_READINGS" GROUP BY SERIES_ROUND("TS", 'INTERVAL 1 DAY', ROUND_DOWN)"#,
    // Spatial.
    r#"CREATE COLUMN TABLE "GEO"."STORES" ("STORE_ID" INTEGER PRIMARY KEY, "NAME" NVARCHAR(100), "SHAPE" ST_POINT(4326))"#,
    r#"INSERT INTO "GEO"."STORES" VALUES (1, N'Frankfurt Hauptbahnhof', NEW ST_Point('POINT (8.6629 50.1071)', 4326))"#,
    "SELECT NEW ST_Point(8.6821, 50.1109).ST_AsWKT() AS wkt FROM DUMMY",
    r#"SELECT "STORE_ID", "NAME", "SHAPE".ST_AsWKT() AS "WKT", "SHAPE".ST_X() AS "LON", "SHAPE".ST_Y() AS "LAT" FROM "GEO"."STORES""#,
    "SELECT a.store_id, a.shape.ST_AsWKT() AS wkt, b.store_id AS other_store, a.shape.ST_Distance(b.shape) AS meters FROM geo.stores a JOIN geo.stores b ON a.store_id < b.store_id",
    r#"SELECT "STORE_ID" FROM "GEO"."STORES" WHERE "SHAPE".ST_Within(ST_GeomFromText('POLYGON ((8 50, 9 50, 9 51, 8 51, 8 50))', 4326)) = 1"#,
    // Hints and history.
    r#"SELECT "CUSTOMER_ID", SUM("TOTAL") AS "REVENUE" FROM "SALES"."ORDERS" GROUP BY "CUSTOMER_ID" WITH HINT (NO_CS_JOIN, IGNORE_PLAN_CACHE)"#,
    r#"SELECT COUNT(*) FROM "SALES"."ORDERS" WITH HINT (RESULT_CACHE)"#,
    r#"SELECT "EMPLOYEE_ID", "TITLE", "SALARY" FROM "HR"."EMPLOYEES" FOR SYSTEM_TIME AS OF '2024-06-30 23:59:59' WHERE "DEPARTMENT_ID" = 4"#,
    // Upserts and other changes.
    r#"UPSERT "SALES"."PRICES" ("PRODUCT_ID", "PRICE") VALUES (42, 19.99) WITH PRIMARY KEY"#,
    r#"UPSERT "SALES"."PRICES" VALUES (42, 18.50) WHERE "PRODUCT_ID" = 42"#,
    r#"REPLACE "SALES"."PRICES" VALUES (43, 4.50) WITH PRIMARY KEY"#,
    r#"UPSERT "SALES"."PRICES" SELECT "PRODUCT_ID", "NEW_PRICE" FROM "STAGING"."PRICE_FEED""#,
    r#"INSERT INTO "SALES"."ORDERS" ("ORDER_ID", "CUSTOMER_ID", "TOTAL", "CREATED_AT") VALUES ("SALES"."ORDER_SEQ".NEXTVAL, 42, 199.90, CURRENT_UTCTIMESTAMP)"#,
    r#"UPDATE "SALES"."ORDERS" SET "STATUS" = 'C' WHERE "ORDER_ID" = 1001"#,
    r#"UPDATE "SALES"."ORDERS" SET "STATUS" = 'H' WHERE "CUSTOMER_ID" IN (SELECT "CUSTOMER_ID" FROM "SALES"."CUSTOMERS" WHERE "CREDIT_HOLD" = TRUE)"#,
    r#"DELETE FROM "APP"."SESSIONS" WHERE "LAST_SEEN" < ADD_SECONDS(CURRENT_TIMESTAMP, -3600)"#,
    r#"MERGE INTO "SALES"."CUSTOMERS" t USING "STAGING"."CUSTOMERS" s ON t."CUSTOMER_ID" = s."CUSTOMER_ID" WHEN MATCHED THEN UPDATE SET t."EMAIL" = s."EMAIL" WHEN NOT MATCHED THEN INSERT VALUES (s."CUSTOMER_ID", s."NAME", s."EMAIL")"#,
    r#"TRUNCATE TABLE "STAGING"."ORDERS""#,
    r#"SELECT * FROM "SALES"."ORDERS" WHERE "CUSTOMER_ID" = ? AND "CREATED_AT" >= ?"#,
    // Dates, strings and conversions.
    r#"SELECT "ORDER_ID", ADD_DAYS("ORDER_DATE", 30) AS "DUE_DATE", DAYS_BETWEEN("ORDER_DATE", "SHIP_DATE") AS "DAYS_TO_SHIP", TO_VARCHAR("ORDER_DATE", 'YYYY-MM-DD') AS "ORDER_DAY" FROM "SALES"."ORDERS" WHERE "ORDER_DATE" >= ADD_MONTHS(CURRENT_DATE, -3)"#,
    r#"SELECT "CUSTOMER_ID", STRING_AGG("PRODUCT_NAME", ', ' ORDER BY "PRODUCT_NAME") AS "PRODUCTS" FROM "SALES"."ORDER_LINES" GROUP BY "CUSTOMER_ID""#,
    r#"SELECT "ORDER_ID", MAP("STATUS", 'O', 'Open', 'C', 'Closed', 'H', 'On hold', 'Unknown') AS "STATUS_TEXT", IFNULL("DISCOUNT", 0) AS "DISCOUNT" FROM "SALES"."ORDERS""#,
    r#"SELECT * FROM "SALES"."CUSTOMERS" WHERE "CITY" = N'München' OR "NAME" LIKE N'Zoë%'"#,
    r#"SELECT LPAD("ORDER_ID", 10, '0') AS "PADDED", LOCATE("EMAIL", '@') AS "AT_POS", SUBSTRING("NAME", 1, 3) AS "PREFIX", UCASE("CITY") AS "CITY", LENGTH("NAME") AS "NAME_LEN" FROM "SALES"."CUSTOMERS""#,
    r#"SELECT CAST("TOTAL" AS DECIMAL(15, 2)) AS "TOTAL", TO_DECIMAL("DISCOUNT", 5, 2) AS "DISCOUNT", ROUND("TOTAL" * 1.19, 2) AS "GROSS", MOD("ORDER_ID", 10) AS "SHARD" FROM "SALES"."ORDERS""#,
    r#"SELECT "ORDER_ID" FROM "SALES"."ORDERS" WHERE "NOTE" LIKE_REGEXPR 'urgent|asap' FLAG 'i'"#,
    r#"SELECT REPLACE_REGEXPR('[^0-9]' IN "PHONE" WITH '' OCCURRENCE ALL) AS "DIGITS", SUBSTR_REGEXPR('[0-9]{5}' IN "ADDRESS") AS "POSTCODE" FROM "SALES"."CUSTOMERS""#,
    r#"SELECT JSON_VALUE("PAYLOAD", '$.customer.id') AS "CUSTOMER_ID" FROM "APP"."EVENTS" WHERE "EVENT_TYPE" = 'checkout'"#,
    "SELECT HASH_SHA256(TO_BINARY('gridpnt')) FROM DUMMY",
    r#"SELECT EXTRACT(YEAR FROM "ORDER_DATE") AS "YEAR", COUNT(DISTINCT "CUSTOMER_ID") AS "BUYERS" FROM "SALES"."ORDERS" GROUP BY EXTRACT(YEAR FROM "ORDER_DATE")"#,
    // Search.
    r#"SELECT SCORE() AS "RELEVANCE", "PRODUCT_ID", "PRODUCT_NAME" FROM "SALES"."PRODUCTS" WHERE CONTAINS("PRODUCT_NAME", 'cofee machine', FUZZY(0.7)) ORDER BY "RELEVANCE" DESC"#,
    r#"SELECT "PRODUCT_ID" FROM "SALES"."PRODUCTS" WHERE CONTAINS(("PRODUCT_NAME", "DESCRIPTION"), 'espresso')"#,
    // Calculation views and procedures.
    r#"SELECT "REGION", SUM("REVENUE") AS "REVENUE" FROM "_SYS_BIC"."sales.reporting/CV_REVENUE" ('PLACEHOLDER' = ('$$P_YEAR$$', '2024')) GROUP BY "REGION""#,
    r#"CALL "SALES"."REFRESH_TOTALS"(IN_DATE => '2024-03-01', OUT_ROWS => ?)"#,
    "CALL SYS.GET_OBJECT_DEFINITION('SALES', 'ORDERS')",
    // Queries.
    r#"SELECT o."ORDER_ID", c."NAME", o."TOTAL" FROM "SALES"."ORDERS" o INNER JOIN "SALES"."CUSTOMERS" c ON c."CUSTOMER_ID" = o."CUSTOMER_ID" WHERE o."TOTAL" > (SELECT AVG("TOTAL") FROM "SALES"."ORDERS")"#,
    r#"SELECT "CUSTOMER_ID", "ORDER_DATE", "TOTAL", ROW_NUMBER() OVER (PARTITION BY "CUSTOMER_ID" ORDER BY "ORDER_DATE" DESC) AS "RN", SUM("TOTAL") OVER (PARTITION BY "CUSTOMER_ID" ORDER BY "ORDER_DATE" ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) AS "RUNNING_TOTAL" FROM "SALES"."ORDERS""#,
    r#"SELECT "REGION", PERCENTILE_CONT(0.5) WITHIN GROUP (ORDER BY "TOTAL") AS "MEDIAN_TOTAL" FROM "SALES"."ORDERS" GROUP BY "REGION""#,
    r#"WITH "RECENT" AS (SELECT * FROM "SALES"."ORDERS" WHERE "ORDER_DATE" >= ADD_DAYS(CURRENT_DATE, -7)) SELECT "CUSTOMER_ID", COUNT(*) AS "ORDERS" FROM "RECENT" GROUP BY "CUSTOMER_ID" HAVING COUNT(*) > 2"#,
    r#"SELECT "REGION", "COUNTRY", SUM("TOTAL") AS "REVENUE" FROM "SALES"."ORDERS" GROUP BY ROLLUP ("REGION", "COUNTRY") ORDER BY "REGION" NULLS LAST"#,
    r#"SELECT DISTINCT "COUNTRY" FROM "SALES"."CUSTOMERS" ORDER BY 1"#,
    "select top 10 table_name, record_count from m_tables where schema_name = current_schema order by record_count desc",
    // Definitions.
    r#"CREATE COLUMN TABLE "SALES"."ORDERS" (
  "ORDER_ID" BIGINT NOT NULL,
  "CUSTOMER_ID" INTEGER NOT NULL,
  "ORDER_DATE" DATE NOT NULL,
  "STATUS" NVARCHAR(1) DEFAULT 'O',
  "TOTAL" DECIMAL(15, 2),
  "CREATED_AT" TIMESTAMP,
  PRIMARY KEY ("ORDER_ID", "ORDER_DATE")
)
PARTITION BY RANGE ("ORDER_DATE") (PARTITION '2023-01-01' <= VALUES < '2024-01-01', PARTITION '2024-01-01' <= VALUES < '2025-01-01', PARTITION OTHERS)"#,
    r#"CREATE ROW TABLE "APP"."SESSIONS" ("SESSION_ID" NVARCHAR(64) PRIMARY KEY, "USER_NAME" NVARCHAR(256) NOT NULL, "LAST_SEEN" TIMESTAMP)"#,
    r#"CREATE COLUMN TABLE "APP"."EVENTS" ("EVENT_ID" BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY, "EVENT_TYPE" NVARCHAR(32), "PAYLOAD" NCLOB) PARTITION BY HASH ("EVENT_ID") PARTITIONS 4"#,
    r#"CREATE COLUMN TABLE "SALES"."ORDERS_2024" AS (SELECT * FROM "SALES"."ORDERS" WHERE YEAR("ORDER_DATE") = 2024) WITH DATA"#,
    r#"CREATE COLUMN TABLE "SALES"."ORDERS_EMPTY" LIKE "SALES"."ORDERS" WITH NO DATA"#,
    r#"CREATE SEQUENCE "SALES"."ORDER_SEQ" START WITH 1000 INCREMENT BY 1"#,
    r#"CREATE VIEW "SALES"."OPEN_ORDERS" AS SELECT "ORDER_ID", "CUSTOMER_ID", "TOTAL" FROM "SALES"."ORDERS" WHERE "STATUS" = 'O'"#,
    r#"CREATE INDEX "IDX_ORDERS_CUSTOMER" ON "SALES"."ORDERS" ("CUSTOMER_ID")"#,
    r#"ALTER TABLE "SALES"."ORDERS" ADD ("NOTES" NVARCHAR(500))"#,
    r#"ALTER TABLE "SALES"."ORDERS" ALTER ("STATUS" NVARCHAR(2))"#,
    r#"RENAME TABLE "SALES"."ORDERS_2024" TO "ORDERS_ARCHIVE_2024""#,
    r#"DROP TABLE "STAGING"."ORDERS" CASCADE"#,
    r#"COMMENT ON TABLE "SALES"."ORDERS" IS 'Customer orders, one row per order'"#,
    r#"GRANT SELECT ON SCHEMA "SALES" TO "REPORTING""#,
    r#"EXPLAIN PLAN FOR SELECT * FROM "SALES"."ORDERS" WHERE "CUSTOMER_ID" = 42"#,
    // System views.
    "SELECT SCHEMA_NAME, TABLE_NAME, RECORD_COUNT, TABLE_SIZE FROM M_TABLES WHERE SCHEMA_NAME = 'SALES' ORDER BY TABLE_SIZE DESC",
    "SELECT TABLE_NAME, TABLE_TYPE, IS_COLUMN_TABLE FROM SYS.TABLES WHERE SCHEMA_NAME = CURRENT_SCHEMA",
    "SELECT COLUMN_NAME, DATA_TYPE_NAME, LENGTH, IS_NULLABLE FROM SYS.TABLE_COLUMNS WHERE SCHEMA_NAME = 'SALES' AND TABLE_NAME = 'ORDERS' ORDER BY POSITION",
    "SELECT DATABASE_NAME, VERSION, START_TIME FROM SYS.M_DATABASE",
    "SELECT CONNECTION_ID, USER_NAME, CLIENT_HOST FROM SYS.M_CONNECTIONS WHERE CONNECTION_STATUS = 'RUNNING'",
    "SELECT TOP 10 STATEMENT_STRING, EXECUTION_COUNT, TOTAL_EXECUTION_TIME FROM M_SQL_PLAN_CACHE ORDER BY TOTAL_EXECUTION_TIME DESC",
    "SELECT SCHEMA_NAME, TABLE_NAME, MEMORY_SIZE_IN_TOTAL FROM M_CS_TABLES WHERE SCHEMA_NAME = 'SALES' ORDER BY MEMORY_SIZE_IN_TOTAL DESC LIMIT 10",
    "SELECT * FROM EXPLAIN_PLAN_TABLE",
];

/// Whole HANA files as users save them: SQLScript blocks, procedures and
/// functions among plain statements. The server splits them at every `;`,
/// so a block arrives in fragments.
pub const HANA_SCRIPTS: &[&str] = &[
    r#"DO BEGIN
  DECLARE v_total DECIMAL(15, 2) := 0;
  DECLARE v_band NVARCHAR(10);
  lt_orders = SELECT "ORDER_ID", "TOTAL" FROM "SALES"."ORDERS" WHERE "ORDER_DATE" = CURRENT_DATE;
  SELECT IFNULL(SUM("TOTAL"), 0) INTO v_total FROM :lt_orders;
  IF :v_total > 100000 THEN
    v_band := 'record';
  ELSEIF :v_total > 10000 THEN
    v_band := 'normal';
  ELSE
    v_band := 'quiet';
  END IF;
  SELECT :v_total AS "TOTAL", :v_band AS "BAND" FROM DUMMY;
END;
"#,
    r#"CREATE PROCEDURE "SALES"."ARCHIVE_ORDERS" (IN iv_cutoff DATE, OUT ov_moved INTEGER)
LANGUAGE SQLSCRIPT
SQL SECURITY INVOKER
AS
BEGIN
  DECLARE v_count INTEGER := 0;
  DECLARE CURSOR c_years FOR
    SELECT DISTINCT YEAR("ORDER_DATE") AS "Y" FROM "SALES"."ORDERS" WHERE "ORDER_DATE" < :iv_cutoff;

  FOR r AS c_years DO
    INSERT INTO "SALES"."ORDERS_ARCHIVE"
      SELECT * FROM "SALES"."ORDERS" WHERE YEAR("ORDER_DATE") = r."Y" AND "ORDER_DATE" < :iv_cutoff;
    v_count := :v_count + ::ROWCOUNT;
  END FOR;

  DELETE FROM "SALES"."ORDERS" WHERE "ORDER_DATE" < :iv_cutoff;
  ov_moved := :v_count;
END;

CALL "SALES"."ARCHIVE_ORDERS"('2022-01-01', ?);
"#,
    r#"CREATE FUNCTION "SALES"."TF_ORDERS_SINCE" (iv_since DATE)
RETURNS TABLE ("ORDER_ID" BIGINT, "CUSTOMER_ID" INTEGER, "TOTAL" DECIMAL(15, 2))
LANGUAGE SQLSCRIPT
SQL SECURITY INVOKER
AS
BEGIN
  RETURN SELECT "ORDER_ID", "CUSTOMER_ID", "TOTAL" FROM "SALES"."ORDERS" WHERE "ORDER_DATE" >= :iv_since;
END;

SELECT * FROM "SALES"."TF_ORDERS_SINCE"('2024-01-01') WHERE "TOTAL" > 1000;
"#,
    r#"-- Monthly targets for next year, then trim old events in batches.
DO BEGIN
  DECLARE v_deleted INTEGER := 1;
  DECLARE EXIT HANDLER FOR SQLEXCEPTION
    SELECT ::SQL_ERROR_CODE AS "CODE", ::SQL_ERROR_MESSAGE AS "MESSAGE" FROM DUMMY;

  FOR i IN 1 .. 12 DO
    INSERT INTO "SALES"."MONTHLY_TARGETS" ("YEAR", "MONTH", "TARGET") VALUES (2025, :i, 50000);
  END FOR;

  WHILE :v_deleted > 0 DO
    DELETE FROM "APP"."EVENTS" WHERE "EVENT_ID" IN (
      SELECT TOP 10000 "EVENT_ID" FROM "APP"."EVENTS" WHERE "CREATED_AT" < ADD_DAYS(CURRENT_DATE, -90)
    );
    v_deleted := ::ROWCOUNT;
  END WHILE;
END;
"#,
    r#"-- Reference data for the sales schema
CREATE SCHEMA "SALES_REF";
SET SCHEMA "SALES_REF";

CREATE COLUMN TABLE "REGIONS" (
  "REGION_ID" INTEGER PRIMARY KEY,
  "NAME" NVARCHAR(50) NOT NULL
);
CREATE ROW TABLE "LOOKUP_CACHE" ("KEY" NVARCHAR(100) PRIMARY KEY, "VALUE" NVARCHAR(1000), "EXPIRES_AT" TIMESTAMP);

INSERT INTO "REGIONS" VALUES (1, N'Nord');
INSERT INTO "REGIONS" VALUES (2, N'Süd');
UPSERT "REGIONS" VALUES (3, N'West') WITH PRIMARY KEY;
COMMIT;

SELECT * FROM "REGIONS" ORDER BY "REGION_ID";
"#,
    r#"CREATE PROCEDURE "APP"."PURGE_TABLE" (IN iv_schema NVARCHAR(256), IN iv_table NVARCHAR(256), IN iv_days INTEGER)
LANGUAGE SQLSCRIPT
AS
BEGIN
  DECLARE invalid_days CONDITION FOR SQL_ERROR_CODE 10001;
  IF :iv_days IS NULL OR :iv_days < 1 THEN
    SIGNAL invalid_days SET MESSAGE_TEXT = 'Keep at least one day';
  ELSEIF :iv_days > 3650 THEN
    RETURN;
  END IF;
  EXEC 'DELETE FROM "' || ESCAPE_DOUBLE_QUOTES(:iv_schema) || '"."' || ESCAPE_DOUBLE_QUOTES(:iv_table)
    || '" WHERE "CREATED_AT" < ADD_DAYS(CURRENT_DATE, -' || TO_VARCHAR(:iv_days) || ')';
END;

CALL "APP"."PURGE_TABLE"('APP', 'EVENTS', 90);
"#,
];

/// Teradata Vantage, as typed in BTEQ or a SQL editor: one statement each.
pub const TERADATA: &[&str] = &[
    // The example on gridpnt's docs page.
    r#"SELECT TOP 10 order_id, customer_id, amount
FROM sales.orders
ORDER BY order_date DESC"#,
    // Short forms.
    "SEL TOP 10 * FROM sales.orders ORDER BY order_date DESC",
    "SEL customer_id, COUNT(*) FROM sales.orders GROUP BY 1 ORDER BY 2 DESC",
    "INS INTO sales.audit_log (event_type, created_at) VALUES ('LOAD', CURRENT_TIMESTAMP(0))",
    "INS sales.audit_log VALUES ('PURGE', CURRENT_TIMESTAMP(0))",
    "UPD sales.orders SET order_status = 'C' WHERE order_id = 1001",
    "DEL FROM sales.orders WHERE order_status = 'X'",
    "sel top 10 databasename, tablename from dbc.tablesv where databasename = 'sales' order by createtimestamp desc",
    // TOP, SAMPLE and QUALIFY.
    "SELECT TOP 10 PERCENT customer_id, lifetime_value FROM marketing.customer_scores ORDER BY lifetime_value DESC",
    "SELECT TOP 5 WITH TIES product_id, units_sold FROM sales.product_totals ORDER BY units_sold DESC",
    "SELECT customer_id, region FROM sales.customers SAMPLE 1000",
    "SELECT order_id, amount FROM sales.orders SAMPLE .25",
    "SELECT customer_id, region, SAMPLEID FROM sales.customers SAMPLE 10, 20",
    "SELECT customer_id, order_id, order_date FROM sales.orders QUALIFY ROW_NUMBER() OVER (PARTITION BY customer_id ORDER BY order_date DESC) = 1",
    "SELECT product_id, revenue FROM sales.product_totals QUALIFY RANK() OVER (ORDER BY revenue DESC) <= 10",
    // Locking modifiers.
    "LOCKING ROW FOR ACCESS SELECT order_id, amount FROM sales.orders WHERE order_date = CURRENT_DATE",
    "LOCKING TABLE sales.orders FOR ACCESS SELECT customer_id, SUM(amount) FROM sales.orders GROUP BY customer_id",
    "LOCK ROW FOR ACCESS SEL COUNT(*) FROM sales.orders",
    // Attribute phrases: FORMAT, TITLE, NAMED, CASESPECIFIC and data types.
    "SELECT order_id, order_date (FORMAT 'YYYY-MM-DD'), amount (FORMAT 'ZZZ,ZZ9.99') FROM sales.orders",
    "SELECT CAST('20240301' AS DATE FORMAT 'YYYYMMDD') AS load_date",
    "SELECT amount (TITLE 'Order Amount'), customer_id (TITLE 'Customer') FROM sales.orders",
    "SELECT employee_id, (salary * 12) (NAMED annual_salary) FROM hr.employees WHERE annual_salary > 100000",
    "SELECT '00042' (INTEGER) + 1 AS next_id",
    "SELECT CURRENT_DATE (FORMAT 'DDMMMYYYY') (CHAR(9)) AS today_text",
    "SELECT CAST(CAST(order_ts AS FORMAT 'YYYY-MM-DDBHH:MI:SS') AS CHAR(19)) AS order_ts_text FROM sales.orders",
    "SELECT customer_id FROM sales.customers WHERE last_name (CASESPECIFIC) = 'McDonald'",
    "SELECT customer_id FROM sales.customers WHERE last_name (NOT CASESPECIFIC) LIKE 'mc%'",
    "UPDATE sales.customers SET email = LOWER(email) WHERE email (CASESPECIFIC) <> LOWER(email)",
    // Comparison words, operators and functions.
    "SELECT order_id FROM sales.orders WHERE order_status NE 'X' AND amount GE 100 AND amount LE 1000 AND customer_id GT 0",
    "SELECT order_id FROM sales.orders WHERE order_date LT DATE '2024-01-01' OR order_id EQ 1001",
    "SELECT order_id, order_id MOD 16 AS bucket FROM sales.orders WHERE order_id MOD 2 = 0",
    "SELECT 2 ** 10 AS kib, 1.05 ** 12 AS yearly_growth",
    "SELECT ZEROIFNULL(discount) AS discount, NULLIFZERO(quantity) AS quantity, amount / NULLIFZERO(quantity) AS unit_price FROM sales.order_lines",
    "SELECT ADD_MONTHS(CURRENT_DATE, -1) AS month_ago, EXTRACT(YEAR FROM order_date) AS order_year, EXTRACT(MONTH FROM order_date) AS order_month FROM sales.orders",
    "SELECT LAST_DAY(CURRENT_DATE), NEXT_DAY(CURRENT_DATE, 'MONDAY'), TRUNC(CURRENT_DATE, 'MM')",
    "SELECT order_id, ship_date - order_date AS days_to_ship FROM sales.orders WHERE ship_date IS NOT NULL",
    "SELECT TRIM(first_name) || ' ' || TRIM(last_name) AS full_name, OREPLACE(phone, '-', '') AS digits, INDEX(email, '@') AS at_pos, SUBSTR(email, 1, 5) AS email_start FROM sales.customers",
    "SELECT REGEXP_SUBSTR(email, '@.*$') AS email_domain, COALESCE(region, 'N/A') AS region, NULLIF(phone, '') AS phone FROM sales.customers",
    "SELECT CAST(order_ts AS DATE) AS order_day, CAST(amount AS DECIMAL(18, 2)) AS amount FROM sales.orders",
    "SELECT SESSION, USER, DATABASE, CURRENT_TIMESTAMP(0)",
    "SELECT DATE, TIME",
    // The data dictionary.
    "SELECT DatabaseName, TableName, TableKind, CreateTimeStamp FROM DBC.TablesV WHERE DatabaseName = 'sales' ORDER BY TableName",
    "SELECT ColumnName, ColumnType, ColumnLength, Nullable FROM DBC.ColumnsV WHERE DatabaseName = 'sales' AND TableName = 'orders' ORDER BY ColumnId",
    "SELECT DatabaseName, OwnerName, PermSpace, SpoolSpace FROM DBC.DatabasesV WHERE DBKind = 'D' ORDER BY PermSpace DESC",
    "SELECT TableName, SUM(CurrentPerm) / 1024 ** 3 AS used_gib FROM DBC.TableSizeV WHERE DatabaseName = 'sales' GROUP BY 1 ORDER BY 2 DESC",
    "SELECT UserName, AccessRight, DatabaseName, TableName FROM DBC.AllRightsV WHERE UserName = 'etl_user'",
    "SELECT InfoKey, InfoData FROM DBC.DBCInfoV",
    "SELECT HASHAMP(HASHBUCKET(HASHROW(customer_id))) AS amp_no, COUNT(*) AS rows_on_amp FROM sales.orders GROUP BY 1 ORDER BY 2 DESC",
    // Queries.
    "SELECT o.order_id, c.region FROM sales.orders o INNER JOIN sales.customers c ON c.customer_id = o.customer_id WHERE c.region EQ 'WEST'",
    "SELECT a.order_id FROM sales.orders a LEFT OUTER JOIN sales.shipments b ON a.order_id = b.order_id WHERE b.order_id IS NULL",
    "SELECT customer_id, order_date, amount, SUM(amount) OVER (PARTITION BY customer_id ORDER BY order_date ROWS UNBOUNDED PRECEDING) AS running_total FROM sales.orders",
    "SELECT order_date, amount, CSUM(amount, order_date) AS cumulative FROM sales.daily_totals",
    r#"WITH RECURSIVE org_chart (employee_id, manager_id, lvl) AS (
  SELECT employee_id, manager_id, 0 FROM hr.employees WHERE manager_id IS NULL
  UNION ALL
  SELECT e.employee_id, e.manager_id, o.lvl + 1
  FROM hr.employees e INNER JOIN org_chart o ON e.manager_id = o.employee_id
  WHERE o.lvl < 10
)
SELECT employee_id, manager_id, lvl FROM org_chart"#,
    "WITH recent (customer_id, total) AS (SELECT customer_id, SUM(amount) FROM sales.orders WHERE order_date > CURRENT_DATE - 30 GROUP BY customer_id) SELECT customer_id, total FROM recent WHERE total > 1000",
    "SELECT customer_id, CASE WHEN amount GT 1000 THEN 'large' ELSE 'small' END AS size_class FROM sales.orders",
    "SELECT order_id FROM sales.orders WHERE order_date BETWEEN DATE '2024-01-01' AND CURRENT_DATE - 1",
    // Changes.
    "INSERT INTO sales.orders_hist SELECT * FROM sales.orders WHERE order_date < ADD_MONTHS(CURRENT_DATE, -24)",
    "UPDATE sales.orders FROM sales.customers AS c SET order_status = 'H' WHERE orders.customer_id = c.customer_id AND c.credit_hold = 'Y'",
    "UPDATE o FROM sales.orders o, sales.customers c SET order_status = 'H' WHERE o.customer_id = c.customer_id AND c.credit_hold = 'Y'",
    "DELETE FROM staging.orders ALL",
    "DEL staging.order_lines ALL",
    r#"MERGE INTO sales.customers AS tgt
USING sales.customer_updates AS src
ON tgt.customer_id = src.customer_id
WHEN MATCHED THEN UPDATE SET email = src.email, region = src.region
WHEN NOT MATCHED THEN INSERT (customer_id, email, region) VALUES (src.customer_id, src.email, src.region)"#,
    // Definitions.
    r#"CREATE MULTISET TABLE sales.orders, NO FALLBACK, NO BEFORE JOURNAL, NO AFTER JOURNAL (
  order_id INTEGER NOT NULL,
  customer_id INTEGER NOT NULL,
  order_date DATE FORMAT 'YYYY-MM-DD' NOT NULL,
  amount DECIMAL(12, 2),
  order_status CHAR(1) CHARACTER SET LATIN NOT CASESPECIFIC,
  notes VARCHAR(500) CHARACTER SET UNICODE CASESPECIFIC
)
PRIMARY INDEX (order_id)
PARTITION BY RANGE_N(order_date BETWEEN DATE '2020-01-01' AND DATE '2026-12-31' EACH INTERVAL '1' MONTH)"#,
    r#"CREATE MULTISET TABLE sales.order_events, NO FALLBACK (
  event_id BIGINT NOT NULL,
  order_id INTEGER NOT NULL,
  event_code CHAR(1) NOT NULL,
  event_ts TIMESTAMP(0) NOT NULL
)
PRIMARY INDEX (order_id)
PARTITION BY CASE_N(event_code = 'O', event_code = 'S', event_code = 'C', NO CASE, UNKNOWN)"#,
    "CREATE SET TABLE sales.customers (customer_id INTEGER NOT NULL, email VARCHAR(254) NOT CASESPECIFIC, region VARCHAR(20) TITLE 'Sales Region', credit_hold CHAR(1) DEFAULT 'N') UNIQUE PRIMARY INDEX (customer_id)",
    "CREATE VOLATILE TABLE vt_recent_orders AS (SELECT order_id, customer_id, amount FROM sales.orders WHERE order_date > CURRENT_DATE - 7) WITH DATA ON COMMIT PRESERVE ROWS",
    "CREATE VOLATILE TABLE vt_customer_totals AS (SELECT customer_id, SUM(amount) AS total FROM sales.orders GROUP BY 1) WITH DATA PRIMARY INDEX (customer_id) ON COMMIT PRESERVE ROWS",
    "CREATE MULTISET VOLATILE TABLE vt_load, NO LOG (order_id INTEGER, amount DECIMAL(12, 2)) PRIMARY INDEX (order_id) ON COMMIT PRESERVE ROWS",
    "CREATE TABLE sales.orders_backup AS sales.orders WITH NO DATA",
    "CREATE VIEW sales.v_open_orders AS LOCKING ROW FOR ACCESS SELECT order_id, customer_id, amount FROM sales.orders WHERE order_status = 'O'",
    "REPLACE VIEW sales.v_open_orders AS LOCKING ROW FOR ACCESS SELECT order_id, customer_id, amount, order_date FROM sales.orders WHERE order_status = 'O'",
    "CREATE INDEX idx_orders_customer (customer_id) ON sales.orders",
    "ALTER TABLE sales.orders ADD ship_date DATE FORMAT 'YYYY-MM-DD'",
    "RENAME TABLE sales.orders_new TO sales.orders_current",
    "DROP TABLE staging.orders_err",
    "COMMENT ON TABLE sales.orders AS 'One row per customer order'",
    "GRANT SELECT ON sales TO reporting_role",
    // Help, statistics and the session.
    "HELP TABLE sales.orders",
    "HELP DATABASE sales",
    "HELP SESSION",
    "HELP STATISTICS sales.orders",
    "SHOW TABLE sales.orders",
    "SHOW VIEW sales.v_open_orders",
    "COLLECT STATISTICS COLUMN (customer_id), COLUMN (order_date) ON sales.orders",
    "COLLECT STATISTICS ON vt_load COLUMN order_id",
    "EXPLAIN SELECT customer_id, SUM(amount) FROM sales.orders GROUP BY customer_id",
    "DIAGNOSTIC HELPSTATS ON FOR SESSION",
    "DATABASE sales",
    "SET QUERY_BAND = 'App=gridpnt;Job=adhoc;' FOR SESSION",
    "SET SESSION DATEFORM = ANSIDATE",
    "SET SESSION CHARACTERISTICS AS TRANSACTION ISOLATION LEVEL READ UNCOMMITTED",
    "CALL sales.refresh_daily_totals(DATE '2024-03-01')",
    "EXEC sales.daily_totals (DATE '2024-03-01')",
];

/// Whole Teradata files as users save them: BTEQ scripts with dot
/// commands, macros and stored procedures. The server splits them at every
/// `;`, so a macro or procedure body arrives in fragments.
pub const TERADATA_SCRIPTS: &[&str] = &[
    r#".LOGON tdprod/etl_user,etl_password
.SET WIDTH 254
.SET ERROROUT STDOUT
.SET SEPARATOR '|'
.SET TITLEDASHES OFF

DATABASE sales;
.IF ERRORCODE <> 0 THEN .QUIT 8

.EXPORT REPORT FILE = /data/exports/daily_orders.txt
LOCKING ROW FOR ACCESS
SELECT order_id, customer_id, amount (FORMAT 'ZZZ,ZZ9.99')
FROM sales.orders
WHERE order_date = CURRENT_DATE - 1
ORDER BY order_id;
.IF ERRORCODE <> 0 THEN .QUIT 8
.EXPORT RESET

.LOGOFF
.QUIT 0
"#,
    r#".RUN FILE = /etc/etl/logon.btq
.SET ERRORLEVEL 3807 SEVERITY 0

DROP TABLE etl.stage_orders_err;

CREATE VOLATILE TABLE vt_new_orders AS (
  SELECT s.order_id, s.customer_id, s.amount, s.order_date
  FROM etl.stage_orders s
  WHERE NOT EXISTS (SELECT 1 FROM sales.orders o WHERE o.order_id = s.order_id)
) WITH DATA PRIMARY INDEX (order_id) ON COMMIT PRESERVE ROWS;
.IF ERRORCODE <> 0 THEN .QUIT 8

SELECT 1 FROM vt_new_orders HAVING COUNT(*) > 0;
.IF ACTIVITYCOUNT = 0 THEN .GOTO NOTHING_TO_LOAD

BT;
INSERT INTO sales.orders (order_id, customer_id, amount, order_date)
SELECT order_id, customer_id, amount, order_date FROM vt_new_orders;
UPDATE c FROM sales.customers c, vt_new_orders n
SET last_order_date = n.order_date
WHERE c.customer_id = n.customer_id;
ET;
.IF ERRORCODE <> 0 THEN .QUIT 8

.LABEL NOTHING_TO_LOAD
COLLECT STATISTICS COLUMN (order_date) ON sales.orders;
.LOGOFF
.QUIT 0
"#,
    r#"DATABASE sales;

REPLACE MACRO sales.daily_totals (run_date DATE FORMAT 'YYYY-MM-DD') AS (
  LOCKING TABLE sales.orders FOR ACCESS
  SELECT order_date, COUNT(*) AS order_count, SUM(amount) AS revenue
  FROM sales.orders
  WHERE order_date = :run_date
  GROUP BY order_date;
);

EXEC sales.daily_totals (DATE '2024-03-01');
SHOW MACRO sales.daily_totals;
HELP MACRO sales.daily_totals;
"#,
    r#"REPLACE PROCEDURE sales.archive_orders (IN cutoff DATE, OUT moved INTEGER)
BEGIN
  DECLARE batch_rows INTEGER DEFAULT 0;
  SET moved = 0;
  FOR yr AS c_years CURSOR FOR
    SELECT DISTINCT EXTRACT(YEAR FROM order_date) AS order_year FROM sales.orders WHERE order_date < :cutoff
  DO
    INSERT INTO sales.orders_hist
    SELECT * FROM sales.orders
    WHERE EXTRACT(YEAR FROM order_date) = yr.order_year AND order_date < :cutoff;
    SET batch_rows = ACTIVITY_COUNT;
    SET moved = moved + batch_rows;
  END FOR;
  DELETE FROM sales.orders WHERE order_date < :cutoff;
END;

CALL sales.archive_orders (DATE '2022-01-01', moved);
"#,
    r#".LOGON tdprod/etl_user,etl_password
.IMPORT VARTEXT ',' FILE = /data/in/customers.csv
.QUIET ON
.REPEAT *
USING (customer_id VARCHAR(10), email VARCHAR(254), region VARCHAR(20))
INSERT INTO etl.stage_customers (customer_id, email, region)
VALUES (CAST(:customer_id AS INTEGER), :email, :region);
.QUIET OFF
.IF ERRORCODE <> 0 THEN .QUIT 8
.LOGOFF
.QUIT 0
"#,
    r#"/* Sales schema, release 7 */
DATABASE sales;

CREATE MULTISET TABLE sales.shipments, FALLBACK (
  shipment_id INTEGER NOT NULL,
  order_id INTEGER NOT NULL,
  carrier VARCHAR(30) CHARACTER SET LATIN NOT CASESPECIFIC,
  shipped_ts TIMESTAMP(0) FORMAT 'YYYY-MM-DDBHH:MI:SS',
  weight_kg DECIMAL(8, 2) COMPRESS 0
)
PRIMARY INDEX (order_id);

COMMENT ON TABLE sales.shipments AS 'One row per parcel';
COLLECT STATISTICS COLUMN (order_id), COLUMN (carrier) ON sales.shipments;
HELP TABLE sales.shipments;
SHOW TABLE sales.shipments;
"#,
];

/// Firebird 3.0 to 5.0, in dialect 3: one statement each.
pub const FIREBIRD: &[&str] = &[
    // The example on gridpnt's docs page.
    r#"SELECT FIRST 10 ORDER_ID, CUSTOMER_ID, TOTAL
FROM ORDERS
ORDER BY ORDER_DATE DESC"#,
    // Reads the guard corpus allows.
    "SELECT FIRST 10 SKIP 5 * FROM PEOPLE",
    "SELECT * FROM PEOPLE ROWS 1 TO 10",
    "SELECT * FROM PEOPLE ORDER BY ID OFFSET 5 ROWS FETCH NEXT 10 ROWS ONLY",
    "SELECT RDB$GET_CONTEXT('SYSTEM', 'ENGINE_VERSION') FROM RDB$DATABASE",
    "SELECT TRIM(RDB$RELATION_NAME) FROM RDB$RELATIONS WHERE COALESCE(RDB$SYSTEM_FLAG, 0) = 0",
    "SELECT MON$ATTACHMENT_ID, MON$REMOTE_PROCESS FROM MON$ATTACHMENTS",
    "SELECT CAST(NAME AS VARCHAR(10)) FROM PEOPLE",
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
    "SELECT GEN_ID, GEN_ID_LOG, AUTONOMOUS FROM T",
    r#"SELECT "GEN_ID", "RDB$SET_CONTEXT" FROM T"#,
    "SELECT Q, q FROM T WHERE q = 'x'",
    "SELECT q FROM T WHERE q='x'",
    "WITH LOCK AS (SELECT 1 AS X FROM RDB$DATABASE) SELECT X FROM LOCK",
    "WITH lock (x) AS (SELECT 1 FROM RDB$DATABASE) SELECT x FROM lock",
    // Valid Firebird the guard refuses: sequences, locks, context, the
    // profiler, session and transaction statements, DDL and DML.
    "SELECT GEN_ID(SEQ1, 1) FROM RDB$DATABASE",
    "select gen_id(seq1, 0) from rdb$database",
    "SELECT GEN_ID (SEQ1, 1) FROM RDB$DATABASE",
    "SELECT * FROM PEOPLE WHERE ID = GEN_ID(SEQ1, 1)",
    "SELECT NEXT VALUE FOR SEQ1 FROM RDB$DATABASE",
    "SELECT (SELECT NEXT VALUE FOR SEQ1 FROM RDB$DATABASE) FROM PEOPLE",
    "SELECT * FROM PEOPLE WITH LOCK",
    "select * from people where id = 1 with lock skip locked",
    "SELECT RDB$SET_CONTEXT('USER_SESSION', 'k', 'v') FROM RDB$DATABASE",
    "select rdb$set_context('USER_TRANSACTION', 'k', 'v') from rdb$database",
    "SELECT RDB$SET_CONTEXT ('USER_SESSION', 'k', 'v') FROM RDB$DATABASE",
    "SELECT RDB$PROFILER.START_SESSION('p') FROM RDB$DATABASE",
    "SELECT rdb$profiler.start_session('p') FROM rdb$database",
    "EXECUTE PROCEDURE P_GEN",
    "SET GENERATOR SEQ1 TO 0",
    "ALTER SEQUENCE SEQ1 RESTART WITH 0",
    "SET TRANSACTION READ WRITE",
    "SET ROLE RDB$ADMIN",
    "SET STATEMENT TIMEOUT 0",
    "SET BIND OF DECFLOAT TO LEGACY",
    "ALTER SESSION RESET",
    "COMMIT RETAIN",
    "ROLLBACK",
    "SAVEPOINT S1",
    "RELEASE SAVEPOINT S1",
    "RECREATE TABLE T (X INTEGER)",
    "CREATE OR ALTER PROCEDURE P AS BEGIN END",
    "UPDATE OR INSERT INTO T (ID) VALUES (1) MATCHING (ID)",
    "MERGE INTO T USING S ON T.ID = S.ID WHEN NOT MATCHED THEN INSERT (ID) VALUES (S.ID)",
    "INSERT INTO T DEFAULT VALUES RETURNING ID",
    "DELETE FROM T WHERE ID = 1 RETURNING ID",
    "SELECT * FROM T FOR UPDATE",
    "SELECT * FROM T FOR UPDATE OF X WITH LOCK",
    "GRANT SELECT ON T TO USER U",
    "COMMENT ON TABLE T IS 'x'",
    "CREATE GLOBAL TEMPORARY TABLE G (X INTEGER) ON COMMIT PRESERVE ROWS",
    "SELECT CAST(NAME AS VARCHAR(10) CHARACTER SET UTF8) FROM PEOPLE",
    "SELECT q'{'}' AS A, GEN_ID(SEQ1, 1) AS V, q'{'}' AS B FROM RDB$DATABASE",
    "SELECT Q'[it's]' FROM RDB$DATABASE",
    "SELECT q'!'!' FROM RDB$DATABASE",
    "SELECT 1 FROM T WHERE NAME = q'<a'b>'",
    // Limits and parameters.
    "SELECT FIRST 20 SKIP 40 ID, NAME, EMAIL FROM CUSTOMERS ORDER BY NAME",
    "SELECT ID, ORDER_DATE, TOTAL FROM ORDERS ORDER BY ORDER_DATE DESC ROWS 20",
    "SELECT ID, STATUS, TOTAL FROM ORDERS WHERE CUSTOMER_ID = ? AND ORDER_DATE >= ?",
    "select first 5 id, name from customers order by created_at desc",
    // Functions.
    "SELECT ID, IIF(TOTAL > 1000, 'large', 'small') AS SIZE_CLASS FROM ORDERS",
    "SELECT ID, DATEADD(DAY, 30, ORDER_DATE) AS DUE_DATE, DATEADD(1 MONTH TO ORDER_DATE) AS RENEWAL, DATEDIFF(DAY FROM ORDER_DATE TO SHIPPED_DATE) AS DAYS_TO_SHIP, DATEDIFF(HOUR, CREATED_AT, CURRENT_TIMESTAMP) AS AGE_HOURS FROM ORDERS",
    "SELECT EXTRACT(YEAR FROM ORDER_DATE) AS ORDER_YEAR, EXTRACT(WEEKDAY FROM ORDER_DATE) AS WEEK_DAY, COUNT(*) FROM ORDERS GROUP BY 1, 2",
    "SELECT SUBSTRING(PHONE FROM 2 FOR 3) AS AREA_CODE, POSITION('@' IN EMAIL) AS AT_POS, CHAR_LENGTH(NAME) AS NAME_LEN, LPAD(ID, 8, '0') AS PADDED, REPLACE(PHONE, '-', '') AS DIGITS FROM CUSTOMERS",
    "SELECT CUSTOMER_ID, LIST(DISTINCT STATUS, ',') AS STATUSES FROM ORDERS GROUP BY CUSTOMER_ID",
    "SELECT ID FROM CUSTOMERS WHERE NAME STARTING WITH 'Ac' OR NOTES CONTAINING 'wholesale'",
    "SELECT ID, SKU FROM PRODUCTS WHERE SKU SIMILAR TO '[A-Z]{2}-[0-9]{4}' AND SUPPLIER_ID IS DISTINCT FROM PREVIOUS_SUPPLIER_ID",
    "SELECT CAST('0.1' AS DECFLOAT(16)) + CAST('0.2' AS DECFLOAT(16)) AS EXACT_SUM, CAST('170141183460469231731687303715884105727' AS INT128) AS BIGGEST FROM RDB$DATABASE",
    "SELECT ID, CREATED_AT AT TIME ZONE 'Europe/Berlin' AS CREATED_BERLIN, CREATED_AT AT LOCAL AS CREATED_HERE FROM ORDERS",
    "SELECT LOCALTIME, LOCALTIMESTAMP, CURRENT_TIME, DATE '2024-03-01' + 30 AS DUE FROM RDB$DATABASE",
    "SELECT CURRENT_USER, CURRENT_ROLE, CURRENT_CONNECTION, CURRENT_TRANSACTION, RDB$GET_CONTEXT('USER_SESSION', 'TENANT_ID') FROM RDB$DATABASE",
    "SELECT NAME FROM CUSTOMERS WHERE NAME COLLATE UNICODE_CI_AI = 'jose' ORDER BY NAME COLLATE UNICODE_CI_AI",
    "SELECT ID FROM PAYMENTS WHERE IS_REFUNDED IS TRUE AND PAID_AT IS NOT NULL",
    // Queries.
    "SELECT CUSTOMER_ID, ORDER_DATE, TOTAL, SUM(TOTAL) OVER (PARTITION BY CUSTOMER_ID ORDER BY ORDER_DATE ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) AS RUNNING_TOTAL, ROW_NUMBER() OVER (ORDER BY TOTAL DESC) AS RN FROM ORDERS",
    "SELECT CUSTOMER_ID, ORDER_DATE, LAG(TOTAL) OVER (PARTITION BY CUSTOMER_ID ORDER BY ORDER_DATE) AS PREV_TOTAL, DENSE_RANK() OVER (ORDER BY TOTAL DESC) AS RNK, NTILE(4) OVER (ORDER BY TOTAL) AS QUARTILE FROM ORDERS",
    r#"WITH RECURSIVE CATEGORY_TREE (ID, PARENT_ID, NAME, DEPTH) AS (
  SELECT ID, PARENT_ID, NAME, 0 FROM CATEGORIES WHERE PARENT_ID IS NULL
  UNION ALL
  SELECT C.ID, C.PARENT_ID, C.NAME, T.DEPTH + 1
  FROM CATEGORIES C JOIN CATEGORY_TREE T ON C.PARENT_ID = T.ID
)
SELECT ID, NAME, DEPTH FROM CATEGORY_TREE"#,
    "SELECT O.ID, C.NAME FROM ORDERS O JOIN CUSTOMERS C ON C.ID = O.CUSTOMER_ID WHERE O.ORDER_DATE >= ? PLAN JOIN (O INDEX (IDX_ORDERS_DATE), C INDEX (PK_CUSTOMERS))",
    "SELECT C.NAME, L.TOTAL FROM CUSTOMERS C CROSS JOIN LATERAL (SELECT FIRST 1 O.TOTAL FROM ORDERS O WHERE O.CUSTOMER_ID = C.ID ORDER BY O.ORDER_DATE DESC) L",
    "SELECT CUSTOMER_ID, COUNT(*), SUM(TOTAL) FROM ORDERS GROUP BY CUSTOMER_ID HAVING SUM(TOTAL) > 1000",
    "SELECT RDB$DB_KEY, NAME FROM CUSTOMERS WHERE ID = 1",
    r#"SELECT "Order Id", "customer name" FROM "Orders" WHERE "Order Id" > 100"#,
    "SELECT * FROM SP_CUSTOMER_ORDERS(42) WHERE TOTAL > 100",
    // Changes.
    "INSERT INTO CUSTOMERS (ID, NAME, EMAIL) VALUES (NEXT VALUE FOR SEQ_CUSTOMERS, 'Acme Ltd', 'orders@acme.example') RETURNING ID",
    "UPDATE OR INSERT INTO PRICES (PRODUCT_ID, PRICE, UPDATED_AT) VALUES (42, 19.99, CURRENT_TIMESTAMP) MATCHING (PRODUCT_ID) RETURNING OLD.PRICE, NEW.PRICE",
    r#"MERGE INTO STOCK S
USING (SELECT PRODUCT_ID, SUM(QTY) AS QTY FROM RECEIPTS WHERE RECEIVED_ON = CURRENT_DATE GROUP BY PRODUCT_ID) R
ON S.PRODUCT_ID = R.PRODUCT_ID
WHEN MATCHED THEN UPDATE SET ON_HAND = S.ON_HAND + R.QTY
WHEN NOT MATCHED THEN INSERT (PRODUCT_ID, ON_HAND) VALUES (R.PRODUCT_ID, R.QTY)"#,
    "UPDATE ORDERS SET STATUS = 'SHIPPED', SHIPPED_AT = CURRENT_TIMESTAMP WHERE ID = ? RETURNING STATUS, SHIPPED_AT",
    "DELETE FROM SESSIONS WHERE LAST_SEEN < DATEADD(-1 DAY TO CURRENT_TIMESTAMP)",
    "EXECUTE PROCEDURE SP_RECALC_TOTALS 42",
    // Definitions and transactions.
    r#"RECREATE TABLE PAYMENTS (
  ID BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,
  ORDER_ID INTEGER NOT NULL REFERENCES ORDERS (ID),
  AMOUNT DECFLOAT(34) NOT NULL,
  LEDGER_TOTAL INT128,
  IS_REFUNDED BOOLEAN DEFAULT FALSE NOT NULL,
  PAID_AT TIMESTAMP WITH TIME ZONE DEFAULT CURRENT_TIMESTAMP,
  CUTOFF TIME WITH TIME ZONE
)"#,
    "CREATE GLOBAL TEMPORARY TABLE TMP_ORDER_IDS (ID INTEGER NOT NULL PRIMARY KEY) ON COMMIT DELETE ROWS",
    "CREATE SEQUENCE SEQ_ORDERS START WITH 1000 INCREMENT BY 1",
    "CREATE DESCENDING INDEX IDX_ORDERS_DATE ON ORDERS (ORDER_DATE)",
    "CREATE INDEX IDX_CUSTOMERS_EMAIL_CI ON CUSTOMERS COMPUTED BY (LOWER(EMAIL))",
    "ALTER TABLE CUSTOMERS ADD NOTES BLOB SUB_TYPE TEXT CHARACTER SET UTF8",
    "ALTER TABLE CUSTOMERS ALTER COLUMN NAME TYPE VARCHAR(200)",
    "CREATE VIEW V_OPEN_ORDERS (ID, CUSTOMER_ID, TOTAL) AS SELECT ID, CUSTOMER_ID, TOTAL FROM ORDERS WHERE STATUS = 'NEW'",
    "CREATE DOMAIN D_MONEY AS DECIMAL(18, 2) DEFAULT 0 NOT NULL CHECK (VALUE >= 0)",
    "CREATE EXCEPTION E_INSUFFICIENT_STOCK 'Not enough stock for product @1'",
    "GRANT EXECUTE ON PROCEDURE SP_CUSTOMER_ORDERS TO ROLE REPORTING",
    "SET TRANSACTION READ ONLY ISOLATION LEVEL READ COMMITTED",
];

/// Whole Firebird files as users save them for isql: `SET TERM`, PSQL
/// procedures, functions, packages, triggers and `EXECUTE BLOCK`. The
/// server splits them at every `;`, so PSQL arrives in fragments.
pub const FIREBIRD_SCRIPTS: &[&str] = &[
    r#"/* Shop schema for Firebird 4.0 and later */
SET SQL DIALECT 3;
SET NAMES UTF8;
CONNECT 'localhost:/var/lib/firebird/data/shop.fdb' USER 'SYSDBA' PASSWORD 'masterkey';

CREATE SEQUENCE SEQ_ORDERS START WITH 1000;

RECREATE TABLE ORDERS (
  ID INTEGER NOT NULL PRIMARY KEY,
  CUSTOMER_ID INTEGER NOT NULL,
  ORDER_DATE DATE DEFAULT CURRENT_DATE NOT NULL,
  STATUS VARCHAR(10) CHARACTER SET UTF8 DEFAULT 'NEW' NOT NULL,
  TOTAL DECIMAL(18, 2) DEFAULT 0 NOT NULL,
  CREATED_AT TIMESTAMP WITH TIME ZONE DEFAULT CURRENT_TIMESTAMP
);

SET TERM ^ ;
CREATE OR ALTER TRIGGER ORDERS_BI FOR ORDERS
ACTIVE BEFORE INSERT POSITION 0
AS
BEGIN
  IF (NEW.ID IS NULL) THEN
    NEW.ID = NEXT VALUE FOR SEQ_ORDERS;
END^
SET TERM ; ^

COMMIT;
"#,
    r#"SET TERM ^ ;
CREATE OR ALTER PROCEDURE CUSTOMER_ORDERS (CUSTOMER_ID INTEGER, SINCE DATE = NULL)
RETURNS (ORDER_ID INTEGER, ORDER_DATE DATE, TOTAL DECIMAL(18, 2), RUNNING_TOTAL DECIMAL(18, 2))
AS
DECLARE VARIABLE ACC DECIMAL(18, 2) = 0;
BEGIN
  FOR SELECT ID, ORDER_DATE, TOTAL
      FROM ORDERS
      WHERE CUSTOMER_ID = :CUSTOMER_ID
        AND (:SINCE IS NULL OR ORDER_DATE >= :SINCE)
      ORDER BY ORDER_DATE
      INTO :ORDER_ID, :ORDER_DATE, :TOTAL
  DO
  BEGIN
    ACC = ACC + TOTAL;
    RUNNING_TOTAL = ACC;
    SUSPEND;
  END
END^
SET TERM ; ^

SELECT * FROM CUSTOMER_ORDERS(42, DATE '2024-01-01');
"#,
    r#"-- Purge the audit log in batches and record the run.
CREATE EXCEPTION E_BATCH_FAILED 'Batch @1 failed';
COMMIT;

SET TERM ^ ;
EXECUTE BLOCK
RETURNS (DELETED_ROWS INTEGER)
AS
DECLARE VARIABLE BATCH_SIZE INTEGER = 5000;
DECLARE VARIABLE N INTEGER = 1;
BEGIN
  DELETED_ROWS = 0;
  WHILE (N > 0) DO
  BEGIN
    DELETE FROM AUDIT_LOG
    WHERE ID IN (SELECT FIRST (:BATCH_SIZE) ID FROM AUDIT_LOG WHERE LOGGED_AT < DATEADD(-90 DAY TO CURRENT_DATE));
    N = ROW_COUNT;
    DELETED_ROWS = DELETED_ROWS + N;
  END
  IN AUTONOMOUS TRANSACTION DO
    INSERT INTO MAINTENANCE_LOG (TASK, ROWS_AFFECTED) VALUES ('purge audit log', :DELETED_ROWS);
  SUSPEND;
  WHEN ANY DO
  BEGIN
    EXCEPTION E_BATCH_FAILED USING ('purge');
  END
END^
SET TERM ; ^
"#,
    r#"SET TERM ^ ;
CREATE OR ALTER TRIGGER CUSTOMERS_AU FOR CUSTOMERS
ACTIVE AFTER UPDATE POSITION 10
AS
BEGIN
  IF (NEW.EMAIL IS DISTINCT FROM OLD.EMAIL) THEN
    INSERT INTO CUSTOMER_HISTORY (CUSTOMER_ID, FIELD_NAME, OLD_VALUE, NEW_VALUE, CHANGED_AT)
    VALUES (NEW.ID, 'EMAIL', OLD.EMAIL, NEW.EMAIL, CURRENT_TIMESTAMP);
END^

CREATE OR ALTER TRIGGER ORDER_LINES_BI FOR ORDER_LINES
ACTIVE BEFORE INSERT POSITION 0
AS
DECLARE VARIABLE ON_HAND INTEGER;
BEGIN
  SELECT ON_HAND FROM STOCK WHERE PRODUCT_ID = NEW.PRODUCT_ID INTO :ON_HAND;
  IF (COALESCE(ON_HAND, 0) < NEW.QTY) THEN
    EXCEPTION E_INSUFFICIENT_STOCK USING (NEW.PRODUCT_ID);
END^

CREATE OR ALTER TRIGGER TRG_SESSION_START
ACTIVE ON CONNECT POSITION 0
AS
DECLARE VARIABLE TENANT INTEGER;
DECLARE VARIABLE EXISTED INTEGER;
BEGIN
  SELECT TENANT_ID FROM APP_USERS WHERE LOGIN = CURRENT_USER INTO :TENANT;
  EXISTED = RDB$SET_CONTEXT('USER_SESSION', 'TENANT_ID', TENANT);
END^
SET TERM ; ^
COMMIT;
"#,
    r#"SET TERM ^ ;
CREATE OR ALTER FUNCTION ORDER_TOTAL (ORDER_ID INTEGER) RETURNS DECIMAL(18, 2)
AS
DECLARE VARIABLE LINES_TOTAL DECIMAL(18, 2);
BEGIN
  SELECT COALESCE(SUM(QTY * UNIT_PRICE), 0) FROM ORDER_LINES WHERE ORDER_ID = :ORDER_ID INTO :LINES_TOTAL;
  RETURN LINES_TOTAL;
END^

CREATE OR ALTER PACKAGE PKG_STOCK
AS
BEGIN
  PROCEDURE HOLD_STOCK (PRODUCT_ID INTEGER, QTY INTEGER);
  FUNCTION FREE_QTY (PRODUCT_ID INTEGER) RETURNS INTEGER;
END^

RECREATE PACKAGE BODY PKG_STOCK
AS
BEGIN
  FUNCTION FREE_QTY (PRODUCT_ID INTEGER) RETURNS INTEGER
  AS
  BEGIN
    RETURN (SELECT ON_HAND - HELD FROM STOCK WHERE PRODUCT_ID = :PRODUCT_ID);
  END

  PROCEDURE HOLD_STOCK (PRODUCT_ID INTEGER, QTY INTEGER)
  AS
  BEGIN
    IF (FREE_QTY(PRODUCT_ID) < QTY) THEN
      EXCEPTION E_INSUFFICIENT_STOCK USING (PRODUCT_ID);
    UPDATE STOCK SET HELD = HELD + :QTY WHERE PRODUCT_ID = :PRODUCT_ID;
  END
END^
SET TERM ; ^

SELECT ID, ORDER_TOTAL(ID) AS TOTAL FROM ORDERS WHERE ORDER_DATE = CURRENT_DATE;
EXECUTE PROCEDURE PKG_STOCK.HOLD_STOCK(42, 3);
COMMIT;
"#,
    r#"-- Ad hoc checks from isql
CONNECT 'db.fdb';
SET LIST ON;
SET STATS ON;
SHOW TABLES;
SHOW TABLE PEOPLE;
OUTPUT /tmp/people_report.txt;
SELECT FIRST 20 ID, NAME FROM PEOPLE ORDER BY ID;
OUTPUT;
SET LIST OFF;

SET TERM ^ ;
EXECUTE BLOCK AS BEGIN DELETE FROM PEOPLE; END^
EXECUTE BLOCK RETURNS (X INTEGER) AS BEGIN X = GEN_ID(SEQ1, 1); SUSPEND; END^
EXECUTE BLOCK AS BEGIN EXECUTE STATEMENT 'DELETE FROM PEOPLE'; END^
EXECUTE BLOCK AS BEGIN IN AUTONOMOUS TRANSACTION DO INSERT INTO AUDIT_LOG VALUES (1, 'x'); END^
SET TERM ; ^

ROLLBACK;
INPUT /opt/shop/sql/views.sql;
QUIT;
"#,
];

/// The corpus a profile must read without an error.
pub fn for_profile(id: &str) -> Vec<&'static str> {
    let own: &[&str] = match id {
        "generic" => GENERIC_EXTRA,
        "postgres" => POSTGRES,
        "mysql" => MYSQL,
        "sqlite" => SQLITE,
        "duckdb" => DUCKDB,
        // These dialects' corpora stand alone: `COMMON` holds what some of
        // them do not read (`LIMIT`, `||` in T-SQL).
        "tsql" => return TSQL.to_vec(),
        "oracle" => return ORACLE.to_vec(),
        "db2" => return DB2.to_vec(),
        "hana" => return HANA.to_vec(),
        "teradata" => return TERADATA.to_vec(),
        "firebird" => return FIREBIRD.to_vec(),
        _ => &[],
    };
    COMMON.iter().chain(own).copied().collect()
}

/// Whole files of a dialect, read the way the server reads them: cut into
/// statements at every `;` first.
pub fn scripts_for(id: &str) -> &'static [&'static str] {
    match id {
        "tsql" => TSQL_SCRIPTS,
        "oracle" => ORACLE_SCRIPTS,
        "db2" => DB2_SCRIPTS,
        "hana" => HANA_SCRIPTS,
        "teradata" => TERADATA_SCRIPTS,
        "firebird" => FIREBIRD_SCRIPTS,
        _ => &[],
    }
}
