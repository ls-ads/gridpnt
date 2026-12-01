//! Valid queries for every dialect the text engines read, and what must
//! hold for each (EDIT-005): it parses with no syntax error and no `ERROR`
//! node; every prefix of it parses, quickly; formatting it twice gives
//! what formatting once gave, and keeps its tokens. Beside them: brackets
//! nested past any sane depth, and a statement of 2 MiB.
//!
//! The queries are the guard corpus's accepted cases for these languages,
//! examples in the style of each language's documentation, and our own.

use std::time::{Duration, Instant};

use crate::lsp::dialect;
use crate::lsp::service;
use crate::lsp::syntax::{Node, SyntaxKind};
use crate::lsp::text::kinds::{CONSTANT, KEYWORD};
use crate::lsp::text::testing::{Fixture, format};

pub const CYPHER: &[&str] = &[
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
    "CALL db.schema.visualization()",
    "CALL dbms.components()",
    "MATCH (p:Person)-[:KNOWS]->(f:Person) WHERE p.name = 'Alice' RETURN f.name AS friend ORDER BY friend DESC LIMIT 20",
    "MATCH (n) RETURN n {.name, friends: size([(n)--() | 1])}",
    "MATCH (n:Person WHERE n.age > 1) RETURN n.name AS `call`",
    "RETURN CASE WHEN 1 > 2 THEN 'a' ELSE 'b' END, reduce(t = 0, x IN [1] | t + x)",
    "MATCH (a), (b) WHERE all(x IN [1] WHERE x > 0) RETURN shortestPath((a)-[*]-(b))",
    "MATCH (n) WHERE n:Person|Robot AND n.x STARTS WITH 'a' RETURN n.list[0..2], -n.x ^ 2",
    "MATCH p = SHORTEST 1 (a)-->+(b) RETURN p",
    "MATCH ((a)-[:R]->(b)){1,3} RETURN a",
    "WITH 1 AS x CALL (x) { RETURN x + 1 AS y } RETURN y",
    "CYPHER runtime=slotted MATCH (n) RETURN n",
    "MATCH (n) WHERE n.x IS :: INTEGER NOT NULL RETURN n",
    "MATCH (m:Movie)<-[r:ACTED_IN]-(p:Person)\nWITH m, collect(p.name) AS cast, count(r) AS n\nWHERE n > 2\nRETURN m.title, cast\nORDER BY n DESC\nLIMIT 10",
    "MATCH (a:Person {name: 'Tom Hanks'})-[:ACTED_IN]->(m)<-[:DIRECTED]-(d) RETURN DISTINCT d.name",
    "UNWIND [{a: 1}, {a: 2}] AS row WITH row.a AS a WHERE a % 2 = 0 RETURN a, toString(a) + '!'",
    "MATCH (n) RETURN labels(n), keys(n), properties(n), elementId(n) LIMIT 5",
];

pub const KQL: &[&str] = &[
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
    r"print 'a\' | evaluate python(typeof(*), '') //'",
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
    "StormEvents\n| where StartTime between (datetime(2007-01-01) .. datetime(2007-12-31))\n| extend Duration = EndTime - StartTime\n| summarize avg(Duration), max(DamageProperty) by State\n| sort by avg_Duration desc",
    "AppRequests | where TimeGenerated > ago(1d) and Success == false | summarize Failures = count() by bin(TimeGenerated, 1h), Name | render timechart",
    "T | extend b = dynamic({\"a\": [1, 2]}), c = d.e[0], f = d['g'] | distinct *",
];

pub const PROMQL: &[&str] = &[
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
    "topk(5, sum by (instance) (rate(node_cpu_seconds_total{mode!=\"idle\"}[5m])))",
    "100 * (1 - avg by (instance) (rate(node_cpu_seconds_total{mode=\"idle\"}[5m])))",
    "predict_linear(node_filesystem_free_bytes{fstype!=\"tmpfs\"}[6h], 4 * 3600) < 0",
];

pub const METRICSQL: &[&str] = &[
    "up",
    "sum(rate(http_requests_total[5m])) by (job) limit 10",
    "rate(x[5m]) keep_metric_names",
    "x default 0",
    "{a=\"b\" or c=\"d\"}",
    "WITH (f(a) = a * 2) f(up)",
    "rate(x)",
    "rollup(process_cpu_seconds_total[1h])",
    "quantiles_over_time(\"phi\", 0.5, 0.99, http_request_duration_seconds[5m])",
    "histogram_quantile(0.99, sum(rate(vm_request_duration_seconds_bucket[5m])) by (vmrange))",
    "# range 6h step 5m\nsum(rate(vm_http_requests_total[5m])) by (path)",
];

pub const LOGQL: &[&str] = &[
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
];

pub const LOGSQL: &[&str] = &[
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
    "_time:1h kubernetes.namespace:kube-system | stats by (kubernetes.pod_name) count() errors | sort by (errors desc) | limit 5",
    "_time:5m | stats count() if (error) errors, count() total | math errors / total * 100 as percent",
    "_time:1d | stats by (_time:1h) count() logs, quantile(0.99, duration) p99",
    "_time:5m path:/api/v1 / | math (bytes_in + bytes_out) / 1024 as kb",
];

pub const LOGS_INSIGHTS: &[&str] = &[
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
    "filter @type = \"REPORT\" | stats max(@memorySize / 1000 / 1000) as provisonedMemoryMB, avg(@billedDuration) by bin(5m)",
    "fields @timestamp, @message | filter @message not like /health/ | stats count() as hits by bin(1h) | sort hits desc",
    "stats pct(@duration, 99) as p99, earliest(@timestamp) as first by @logStream",
];

/// Every dialect, with its corpus.
pub const DIALECTS: &[(&str, &[&str])] = &[
    ("cypher", CYPHER),
    ("kql", KQL),
    ("promql", PROMQL),
    ("metricsql", METRICSQL),
    ("logql", LOGQL),
    ("logsql", LOGSQL),
    ("logs-insights", LOGS_INSIGHTS),
];

/// Text that repeats `piece` after `head` until it is `size` bytes or
/// more: one long statement of the dialect.
fn long_statement(dialect: &str, size: usize) -> String {
    let (head, piece) = match dialect {
        "cypher" => ("RETURN 1", " + 1"),
        "kql" => ("T", " | where a > 1"),
        "promql" | "metricsql" => ("up", " + up"),
        "logql" => ("{app=\"api\"}", " |= \"x\""),
        "logsql" => ("error", " AND warn"),
        _ => ("fields a", " | filter b = 1"),
    };
    let mut text = String::with_capacity(size + piece.len() + head.len());
    text.push_str(head);
    while text.len() < size {
        text.push_str(piece);
    }
    text
}

fn parse(dialect_id: &str, text: &str) -> (std::sync::Arc<Node>, usize) {
    let dialect = dialect::by_name(dialect_id).expect("a dialect");
    let (tree, errors) = service::for_dialect(dialect).parse_statement(text, dialect.language);
    (tree, errors.len())
}

fn has_error_node(tree: &Node) -> bool {
    tree.nodes(0).iter().any(|at| at.item.kind == SyntaxKind::ERROR)
}

#[test]
fn every_corpus_query_parses_cleanly() {
    for (dialect, corpus) in DIALECTS {
        for text in *corpus {
            let fixture = Fixture::new(dialect, text);
            assert_eq!(fixture.analysis.tree.text(), *text, "{dialect}: {text}");
            for statement in &fixture.analysis.statements {
                assert!(
                    statement.errors.is_empty(),
                    "{dialect}: {:?} has errors {:?}",
                    statement.text,
                    statement.errors
                );
                assert!(
                    !has_error_node(&statement.tree),
                    "{dialect}: {:?} has an ERROR node",
                    statement.text
                );
            }
            // The language's own diagnostics find nothing without a catalog,
            // apart from what the language itself refuses on purpose.
            let found = fixture.service().diagnostics(&fixture.query());
            let syntax: Vec<_> = found.iter().filter(|d| d.code.as_deref() == Some("syntax")).collect();
            assert!(syntax.is_empty(), "{dialect}: {text}: {syntax:?}");
        }
    }
}

#[test]
fn every_prefix_parses_quickly() {
    // Generous for a debug build on a slow machine; the parsers are linear.
    let bound = Duration::from_secs(20);
    for (dialect, corpus) in DIALECTS {
        let started = Instant::now();
        for text in *corpus {
            for (end, _) in text.char_indices().chain(std::iter::once((text.len(), ' '))) {
                let prefix = &text[..end];
                let (tree, _) = parse(dialect, prefix);
                assert_eq!(tree.text(), prefix, "{dialect}");
            }
        }
        let took = started.elapsed();
        assert!(took < bound, "{dialect}: every prefix took {took:?}");
    }
}

#[test]
fn nesting_past_any_sane_depth_is_read_flat() {
    for (dialect, _) in DIALECTS {
        for text in [
            format!("{}1{}", "(".repeat(100_000), ")".repeat(100_000)),
            "[".repeat(100_000),
            "{".repeat(100_000),
            format!("{}x", "-".repeat(100_000)),
        ] {
            let (tree, _) = parse(dialect, &text);
            assert_eq!(tree.text(), text, "{dialect}");
            // The tree stays shallow: the parsers stop descending.
            assert!(depth(&tree) < 400, "{dialect}: depth {}", depth(&tree));
        }
    }
}

fn depth(node: &Node) -> usize {
    // Iterative, so a deep tree cannot overflow the test's own stack.
    let mut deepest = 0;
    let mut stack = vec![(node, 1usize)];
    while let Some((node, level)) = stack.pop() {
        deepest = deepest.max(level);
        for child in node.children() {
            if let crate::lsp::syntax::Element::Node(inner) = child {
                stack.push((inner, level + 1));
            }
        }
    }
    deepest
}

#[test]
fn a_statement_of_two_mebibytes_is_handled() {
    const SIZE: usize = 2 * 1024 * 1024;
    for (dialect, _) in DIALECTS {
        let text = long_statement(dialect, SIZE);
        let started = Instant::now();
        let (tree, errors) = parse(dialect, &text);
        let took = started.elapsed();
        assert_eq!(tree.text(), text, "{dialect}");
        assert_eq!(errors, 0, "{dialect}");
        assert!(took < Duration::from_secs(30), "{dialect}: parsing 2 MiB took {took:?}");
        eprintln!("{dialect}: parsed 2 MiB in {took:.2?}");
    }
}

/// The significant tokens of `text`, as the dialect's parser kinds them.
fn tokens(dialect: &str, text: &str) -> Vec<(SyntaxKind, String)> {
    let fixture = Fixture::new(dialect, text);
    fixture
        .analysis
        .tree
        .tokens(0)
        .into_iter()
        .filter(|t| !t.item.kind.is_trivia())
        .map(|t| (t.item.kind, t.item.text.to_string()))
        .collect()
}

#[test]
fn formatting_is_idempotent_and_keeps_every_token() {
    for (dialect, corpus) in DIALECTS {
        // Only Cypher's keywords ignore case, so only they may change it.
        let keyword_case = *dialect == "cypher";
        for text in *corpus {
            let once = format(dialect, text);
            let twice = format(dialect, &once);
            assert_eq!(twice, once, "{dialect}: formatting twice changed\n{text}\n---\n{once}");
            let (before, after) = (tokens(dialect, text), tokens(dialect, &once));
            assert_eq!(before.len(), after.len(), "{dialect}: {text}\n---\n{once}");
            for ((kind, old), (new_kind, new)) in before.iter().zip(&after) {
                let same = old == new
                    || (keyword_case && matches!(*kind, KEYWORD | CONSTANT) && old.eq_ignore_ascii_case(new));
                assert!(
                    same && kind == new_kind,
                    "{dialect}: `{old}` became `{new}` in\n{text}\n---\n{once}"
                );
            }
        }
    }
}
