//! LogQL's features, each from a document and a cursor (`‸`).

use crate::backend::NodeKind::{Column, Schema, Table};
use crate::lsp::service::Severity;
use crate::lsp::text::testing::{Fixture, Listing, apply, complete, cursor, one};

/// A Loki server's catalog, as the backend caches it.
fn loki() -> Vec<Listing<'static>> {
    vec![
        (
            &[],
            &[
                ("app", Schema, "label"),
                ("env", Schema, "label"),
                ("namespace", Schema, "label"),
            ],
        ),
        (&["app"], &[("api", Table, "stream"), ("web", Table, "stream")]),
        (&["env"], &[("prod", Table, "stream")]),
        (
            &["app", "api"],
            &[
                ("timestamp", Column, "timestamp"),
                ("app", Column, "label"),
                ("line", Column, "text"),
            ],
        ),
    ]
}

fn complete_in(marked: &str) -> Vec<String> {
    complete("logql", marked, &loki())
}

#[test]
fn queries_start_with_selectors_and_functions() {
    let found = complete_in("‸");
    assert_eq!(&found[..3], ["{app=\"api\"}", "{app=\"web\"}", "{env=\"prod\"}"]);
    assert!(found.contains(&"rate".to_string()) && found.contains(&"sum".to_string()));
    assert_eq!(complete_in("count_‸"), ["count_over_time"]);
    let found = complete_in("rate(‸");
    assert_eq!(&found[..2], ["{app=\"api\"}", "{app=\"web\"}"]);
}

#[test]
fn selectors_offer_labels_and_values() {
    assert_eq!(complete_in("{‸"), ["app", "env", "namespace"]);
    assert_eq!(complete_in("{app=\"api\", e‸"), ["env", "namespace"]);
    assert_eq!(complete_in("{app=‸"), ["\"api\"", "\"web\""]);
    assert_eq!(complete_in("{app=~\"w‸\"}"), ["web"]);
}

#[test]
fn pipelines_continue_with_filters_and_stages() {
    let found = complete_in("{app=\"api\"} ‸");
    assert_eq!(&found[..2], ["|=", "!="]);
    assert!(found.contains(&"| json".to_string()) && found.contains(&"| logfmt".to_string()));
    // The stages, then labels for a label filter.
    let found = complete_in("{app=\"api\"} | ‸");
    let place = |label: &str| found.iter().position(|f| f == label).unwrap();
    assert!(
        place("json") < place("app") && place("line_format") < place("app"),
        "{found:?}"
    );
    assert_eq!(complete_in("{app=\"api\"} | logfmt --‸"), ["--keep-empty", "--strict"]);
    assert_eq!(complete_in("{app=\"api\"} | logfmt --strict --‸"), ["--keep-empty"]);
    let found = complete_in("{app=\"api\"} | logfmt | unwrap ‸");
    assert!(
        found.contains(&"app".to_string()) && found.contains(&"duration".to_string()),
        "{found:?}"
    );
    assert_eq!(complete_in("{app=\"api\"} | drop a‸"), ["app", "namespace"]);
    // A range function's log query is offered a range.
    let found = complete_in("rate({app=\"api\"} |= \"x\" ‸)");
    assert_eq!(&found[..4], ["[1m]", "[5m]", "[15m]", "[1h]"]);
    assert_eq!(complete_in("rate({app=\"api\"}[‸"), header_durations());
    assert_eq!(complete_in("sum ‸"), ["by", "without"]);
    assert_eq!(complete_in("sum by (‸) (rate({app=\"api\"}[5m]))")[..2], ["app", "env"]);
    // The `# range` line, with a step only for a metric query.
    assert_eq!(complete_in("# range 6h ‸\nrate({app=\"api\"}[5m])"), ["step"]);
    assert!(complete_in("# range 6h ‸\n{app=\"api\"}").is_empty());
}

fn header_durations() -> Vec<String> {
    crate::lsp::text::header::DURATIONS
        .iter()
        .map(|d| d.to_string())
        .collect()
}

fn fixture(marked: &str) -> (Fixture, usize) {
    let (text, at) = cursor(marked);
    (Fixture::with_catalog("logql", &text, &loki()), at)
}

#[test]
fn hover_explains_stages_filters_functions_labels_and_the_range_line() {
    let (f, at) = fixture("{app=\"api\"} | js‸on");
    let card = f.service().hover(&f.query(), at).unwrap().markdown;
    assert!(card.contains("json [label = \"path\", ...]"), "{card}");
    let (f, at) = fixture("{app=\"api\"} |‸= \"error\"");
    assert!(
        f.service()
            .hover(&f.query(), at)
            .unwrap()
            .markdown
            .contains("Keeps lines that contain the text.")
    );
    let (f, at) = fixture("ra‸te({app=\"api\"}[5m])");
    assert!(
        f.service()
            .hover(&f.query(), at)
            .unwrap()
            .markdown
            .contains("rate(log-range) → instant vector")
    );
    let (f, at) = fixture("{a‸pp=\"api\"}");
    let card = f.service().hover(&f.query(), at).unwrap().markdown;
    assert_eq!(card, "stream label `app`\n\nValues: `api`, `web`");
    let (f, at) = fixture("{app=\"api\"} | json st‸atus=\"response.status\" | status >= 500");
    let card = f.service().hover(&f.query(), at).unwrap().markdown;
    assert_eq!(card, "label `status`, named by `json` in this query");
    let (f, at) = fixture("{app=\"api\"} | logfmt --str‸ict");
    assert!(
        f.service()
            .hover(&f.query(), at)
            .unwrap()
            .markdown
            .contains("not valid logfmt")
    );
    let (f, at) = fixture("# range 6‸h\n{app=\"api\"}");
    assert!(
        f.service()
            .hover(&f.query(), at)
            .unwrap()
            .markdown
            .contains("over the last 6 hours")
    );
}

#[test]
fn signature_help_and_parameter_hints() {
    let (f, at) = fixture("quantile_over_time(0.99, ‸");
    let help = f.service().signature_help(&f.query(), at).unwrap();
    assert_eq!(
        help.signatures[0].label,
        "quantile_over_time(phi, unwrapped-range) → instant vector"
    );
    assert_eq!(help.active_parameter, 1);
    let text = "topk(5, rate({app=\"api\"}[5m]))";
    let f = Fixture::new("logql", text);
    let hints = f.service().inlay_hints(&f.query(), 0..text.len());
    let labels: Vec<&str> = hints.iter().map(|h| h.label.as_str()).collect();
    assert_eq!(labels, ["k:", "v:"]);
}

#[test]
fn labels_the_query_names_are_followed_and_renamed() {
    let text = "{app=\"api\"} | json code=\"response.status\" | code >= 500 | line_format \"{{.code}}\"";
    let f = Fixture::new("logql", text);
    let service = f.service();
    let q = f.query();
    let use_at = text.find("code >=").unwrap();
    let def = text.find("code=").unwrap();
    assert_eq!(service.definition(&q, use_at), one(def..def + 4));
    assert_eq!(service.references(&q, use_at, true).len(), 3);
    let edits = service.rename(&q, use_at, "status").unwrap();
    assert_eq!(
        apply(text, &edits),
        "{app=\"api\"} | json status=\"response.status\" | status >= 500 | line_format \"{{.status}}\""
    );
    assert!(service.rename(&q, use_at, "2xx").is_err());
    // A stream label comes from Loki, not from the query.
    let app = text.find("app").unwrap();
    assert_eq!(service.prepare_rename(&q, app), None);
    assert!(service.rename(&q, app, "service").is_err());
    let symbols = service.symbols(&q);
    assert_eq!(symbols[0].children[0].name, "code");
}

#[test]
fn templates_name_the_labels_they_read() {
    // `label_format`'s template reads the labels from before the stage,
    // so `{{.a}}` there is json's `a`, and the next stage's is the new one.
    let text = r#"{app="api"} | json a="x" | label_format a="{{.a}}-{{ .a | ToUpper }}" | line_format "{{ if eq .a \"1\" }}one{{ end }} {{.app}}""#;
    let f = Fixture::new("logql", text);
    let service = f.service();
    let q = f.query();
    let first = text.find("a=\"x\"").unwrap();
    assert_eq!(service.references(&q, first, true).len(), 3);
    let edits = service.rename(&q, first, "b").unwrap();
    assert_eq!(
        apply(text, &edits),
        r#"{app="api"} | json b="x" | label_format a="{{.b}}-{{ .b | ToUpper }}" | line_format "{{ if eq .a \"1\" }}one{{ end }} {{.app}}""#
    );
    let second = text.find("if eq .a").unwrap() + 7;
    assert_eq!(
        service.definition(&q, second),
        one(text.find("a=\"{{").unwrap()..text.find("a=\"{{").unwrap() + 1)
    );
    // A stream label read in a template is Loki's: found, never renamed.
    let app = text.find(".app").unwrap() + 1;
    assert_eq!(service.references(&q, app, true).len(), 2);
    assert!(service.rename(&q, app, "service").is_err());
}

#[test]
fn diagnostics_find_what_loki_refuses() {
    let text = "rate({aps=\"api\"})\n\nsum_over_time({app=\"api\"}[5m])\n\n{app=~\".*\"}";
    let f = Fixture::with_catalog("logql", text, &loki());
    let found = f.service().diagnostics(&f.query());
    let messages: Vec<(&str, Severity)> = found.iter().map(|d| (d.message.as_str(), d.severity)).collect();
    assert!(
        messages.contains(&(
            "`rate` needs a range after the log query, such as [5m]",
            Severity::Error
        )),
        "{messages:?}"
    );
    assert!(
        messages.contains(&(
            "no stream label `aps` in the catalog cache of `test`; did you mean `app`?",
            Severity::Warning
        )),
        "{messages:?}"
    );
    assert!(messages.iter().any(|(m, _)| m.contains("add `| unwrap <label>`")));
    assert!(
        messages
            .iter()
            .any(|(m, _)| m.starts_with("Loki needs at least one matcher"))
    );
    // Quick fixes: the missing range, and the label's spelling.
    let at = text.find("aps=").unwrap();
    let actions = f.service().code_actions(&f.query(), at..at);
    let titles: Vec<&str> = actions.iter().map(|a| a.title.as_str()).collect();
    assert_eq!(titles, ["Add a range: `[5m]`", "Change to `app`"]);
    let fixed = apply(text, &actions[0].edits);
    assert!(fixed.starts_with("rate({aps=\"api\"} [5m])"), "{fixed}");
    // A syntax error is reported once, by the parser.
    let f = Fixture::new("logql", "{app=\"api\"} | ");
    let found = f.service().diagnostics(&f.query());
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].code.as_deref(), Some("syntax"));
}
