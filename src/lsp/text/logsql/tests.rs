//! LogsQL's features, each from a document and a cursor (`‸`).

use crate::backend::NodeKind::{Column, Schema, Table};
use crate::lsp::service::Severity;
use crate::lsp::text::testing::{Fixture, Listing, apply, complete, cursor, one};

/// A VictoriaLogs server's catalog, as the backend caches it.
fn victorialogs() -> Vec<Listing<'static>> {
    vec![
        (&[], &[("app", Schema, "stream field"), ("env", Schema, "stream field")]),
        (&["app"], &[("nginx", Table, "stream"), ("api", Table, "stream")]),
        (
            &["app", "nginx"],
            &[
                ("_time", Column, "time"),
                ("level", Column, "field"),
                ("status", Column, "field"),
                ("_msg", Column, "message"),
            ],
        ),
    ]
}

fn complete_in(marked: &str) -> Vec<String> {
    complete("logsql", marked, &victorialogs())
}

#[test]
fn filters_start_with_fields() {
    let found = complete_in("‸");
    assert!(
        found.contains(&"_time:".to_string()) && found.contains(&"level:".to_string()),
        "{found:?}"
    );
    assert_eq!(complete_in("lev‸"), ["level:"]);
    // Side by side, filters are joined by AND: another filter may follow.
    assert_eq!(complete_in("_time:5m st‸")[0], "status:");
    let found = complete_in("error AND ‸");
    assert!(found.contains(&"app:".to_string()) && found.contains(&"NOT".to_string()));
}

#[test]
fn after_a_colon_come_durations_streams_calls_and_values() {
    assert_eq!(complete_in("_time:‸")[..3], ["1m", "5m", "10m"]);
    assert_eq!(complete_in("_stream:‸"), ["{app=\"api\"}", "{app=\"nginx\"}"]);
    let found = complete_in("app:‸");
    assert_eq!(&found[..2], ["\"api\"", "\"nginx\""]);
    assert!(found.contains(&"in".to_string()) && found.contains(&"range".to_string()));
    assert_eq!(complete_in("{a‸"), ["app"]);
    assert_eq!(complete_in("{app=‸"), ["\"api\"", "\"nginx\""]);
    assert_eq!(complete_in("{app=\"n‸\"}"), ["nginx"]);
}

#[test]
fn pipes_and_what_each_takes() {
    let found = complete_in("error ‸");
    assert_eq!(&found[..3], ["AND", "NOT", "OR"]);
    assert!(found.contains(&"| stats".to_string()));
    assert!(complete_in("error | st‸").starts_with(&["stats".to_string()]));
    let found = complete_in("error | stats ‸");
    assert_eq!(found[0], "by");
    assert!(found.contains(&"count".to_string()) && found.contains(&"quantile".to_string()));
    assert_eq!(complete_in("error | sort ‸"), ["by"]);
    let found = complete_in("error | stats by (‸");
    assert!(
        found.contains(&"level".to_string()) && found.contains(&"_time".to_string()),
        "{found:?}"
    );
    let found = complete_in("error | stats count() as n | fields ‸");
    assert!(found.contains(&"n".to_string()), "{found:?}");
    assert_eq!(complete_in("error | stats count() ‸"), ["as", "if"]);
    assert_eq!(complete_in("error | unpack_json ‸")[0], "fields");
    assert!(complete_in("# range 1h ‸\nerror").is_empty());
}

fn fixture(marked: &str) -> (Fixture, usize) {
    let (text, at) = cursor(marked);
    (Fixture::with_catalog("logsql", &text, &victorialogs()), at)
}

#[test]
fn hover_explains_pipes_filters_functions_and_fields() {
    let (f, at) = fixture("error | sta‸ts count()");
    let card = f.service().hover(&f.query(), at).unwrap().markdown;
    assert!(card.starts_with("```logsql\nstats [by (field, ...)]"), "{card}");
    let (f, at) = fixture("user:i‸n(\"a\", \"b\")");
    assert!(
        f.service()
            .hover(&f.query(), at)
            .unwrap()
            .markdown
            .contains("Matches any of the values")
    );
    let (f, at) = fixture("error | stats quan‸tile(0.5, duration)");
    assert!(
        f.service()
            .hover(&f.query(), at)
            .unwrap()
            .markdown
            .contains("quantile(phi, field...)")
    );
    let (f, at) = fixture("_ti‸me:5m");
    assert!(
        f.service()
            .hover(&f.query(), at)
            .unwrap()
            .markdown
            .starts_with("**_time**")
    );
    let (f, at) = fixture("a‸pp:nginx");
    assert_eq!(
        f.service().hover(&f.query(), at).unwrap().markdown,
        "stream field `app`\n\nValues: `nginx`, `api`"
    );
    let (f, at) = fixture("error | stats count() as total | sort by (to‸tal)");
    assert_eq!(
        f.service().hover(&f.query(), at).unwrap().markdown,
        "field `total`, named by `stats` in this query"
    );
    let (f, at) = fixture("error O‸R warn");
    assert!(
        f.service()
            .hover(&f.query(), at)
            .unwrap()
            .markdown
            .contains("Either filter may match.")
    );
}

#[test]
fn signature_help_for_filters_and_functions() {
    let (f, at) = fixture("status:range(500, ‸");
    let help = f.service().signature_help(&f.query(), at).unwrap();
    assert_eq!(help.signatures[0].label, "range(min, max)");
    assert_eq!(help.active_parameter, 1);
    let (f, at) = fixture("error | stats quantile(0.9, ‸");
    let help = f.service().signature_help(&f.query(), at).unwrap();
    assert_eq!(help.signatures[0].label, "quantile(phi, field...)");
}

#[test]
fn fields_the_query_names_are_followed_and_renamed() {
    let text = "error | stats by (host) count() logs | sort by (logs desc) | filter logs:>10";
    let f = Fixture::new("logsql", text);
    let service = f.service();
    let q = f.query();
    let def = text.find("logs |").unwrap();
    let last = text.rfind("logs").unwrap();
    assert_eq!(service.definition(&q, last), one(def..def + 4));
    assert_eq!(service.references(&q, last, true).len(), 3);
    let edits = service.rename(&q, last, "error count").unwrap();
    assert_eq!(
        apply(text, &edits),
        "error | stats by (host) count() \"error count\" | sort by (\"error count\" desc) | filter \"error count\":>10"
    );
    // `host` comes from the logs.
    let host = text.find("host").unwrap();
    assert_eq!(service.prepare_rename(&q, host), None);
    let symbols = service.symbols(&q);
    assert_eq!(symbols[0].children[0].name, "logs");
}

#[test]
fn diagnostics_find_what_victorialogs_refuses() {
    let text = "_stream:{ap=\"nginx\"}\n\nerror | limit\n\nerror | stats by (host)\n\nx:range(1)";
    let f = Fixture::with_catalog("logsql", text, &victorialogs());
    let found = f.service().diagnostics(&f.query());
    let messages: Vec<(&str, Severity)> = found.iter().map(|d| (d.message.as_str(), d.severity)).collect();
    assert!(
        messages.contains(&("no stream field `ap` in the catalog cache of `test`", Severity::Warning)),
        "{messages:?}"
    );
    assert!(messages.contains(&("`limit` needs a number", Severity::Error)));
    assert!(messages.contains(&("`stats` needs a function such as count()", Severity::Error)));
    assert!(messages.contains(&("`range` takes 2 arguments, not 1", Severity::Error)));
    let f = Fixture::with_catalog("logsql", "_stream:{ennv=\"prod\"}", &victorialogs());
    let at = 10;
    let actions = f.service().code_actions(&f.query(), at..at);
    assert_eq!(actions[0].title, "Change to `env`");
}

#[test]
fn inlay_hints_name_the_arguments() {
    let text = "status:range(500, 599) | stats quantile(0.9, duration) p90";
    let f = Fixture::new("logsql", text);
    let hints = f.service().inlay_hints(&f.query(), 0..text.len());
    let labels: Vec<&str> = hints.iter().map(|h| h.label.as_str()).collect();
    assert_eq!(labels, ["min:", "max:", "phi:", "field:"]);
}
