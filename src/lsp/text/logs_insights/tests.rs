//! Logs Insights' features, each from a document and a cursor (`‸`).

use crate::backend::NodeKind::{Column, Table};
use crate::lsp::service::Severity;
use crate::lsp::text::testing::{Fixture, Listing, apply, complete, cursor, one};

/// A CloudWatch Logs account's catalog, as the backend caches it.
fn cloudwatch() -> Vec<Listing<'static>> {
    vec![
        (
            &[],
            &[
                ("/aws/lambda/api", Table, "STANDARD, 1.2 GB stored"),
                ("/aws/lambda/jobs", Table, "STANDARD, 40 MB stored"),
            ],
        ),
        (
            &["/aws/lambda/api"],
            &[
                ("@timestamp", Column, "in 100% of events"),
                ("status", Column, "in 80% of events"),
                ("@message", Column, "in 100% of events"),
            ],
        ),
    ]
}

fn complete_in(marked: &str) -> Vec<String> {
    complete("logs-insights", marked, &cloudwatch())
}

#[test]
fn commands_start_the_query_and_follow_each_pipe() {
    let found = complete_in("‸");
    assert!(
        found.contains(&"fields".to_string()) && found.contains(&"stats".to_string()),
        "{found:?}"
    );
    assert_eq!(complete_in("fields @message | so‸"), ["sort"]);
    assert_eq!(complete_in("fil‸"), ["filter", "filterIndex"]);
}

#[test]
fn values_offer_fields_and_functions() {
    let found = complete_in("fields ‸");
    assert!(
        found.contains(&"status".to_string()) && found.contains(&"@logStream".to_string()),
        "{found:?}"
    );
    assert!(found.contains(&"strlen".to_string()));
    let found = complete_in("stats ‸");
    assert_eq!(found[0], "avg");
    assert!(found.contains(&"pct".to_string()) && found.contains(&"status".to_string()));
    let found = complete_in("filter sta‸");
    assert_eq!(found[0], "status");
    // A name the query gives, later on.
    let found = complete_in("stats count(*) as hits by bin(5m) | sort ‸");
    assert!(found.contains(&"hits".to_string()), "{found:?}");
}

#[test]
fn words_after_values() {
    assert_eq!(complete_in("sort @timestamp ‸"), ["asc", "desc"]);
    assert_eq!(complete_in("stats count(*) ‸"), ["as", "by"]);
    assert!(complete_in("filter status = 500 ‸").starts_with(&["and".to_string()]));
    assert_eq!(complete_in("unnest items ‸"), ["into"]);
    assert!(complete_in("filter @message like /a‸b/").is_empty());
}

#[test]
fn header_lines_complete_log_groups_and_durations() {
    assert_eq!(
        complete_in("-- log groups: ‸\nfields @message"),
        ["/aws/lambda/api", "/aws/lambda/jobs"]
    );
    assert_eq!(
        complete_in("-- log groups: /aws/lambda/api, j‸\nfields @message"),
        ["/aws/lambda/jobs"]
    );
    assert_eq!(complete_in("# range ‸\nfields @message")[..2], ["1m", "5m"]);
    assert!(complete_in("# range 1h ‸\nfields @message").is_empty());
}

fn fixture(marked: &str) -> (Fixture, usize) {
    let (text, at) = cursor(marked);
    (Fixture::with_catalog("logs-insights", &text, &cloudwatch()), at)
}

#[test]
fn hover_explains_commands_functions_fields_and_log_groups() {
    let (f, at) = fixture("sta‸ts count(*) by bin(5m)");
    let card = f.service().hover(&f.query(), at).unwrap().markdown;
    assert!(card.contains("stats aggregation(...) [as name], ..."), "{card}");
    let (f, at) = fixture("stats pc‸t(@duration, 99)");
    assert!(
        f.service()
            .hover(&f.query(), at)
            .unwrap()
            .markdown
            .contains("pct(field, percentile)")
    );
    let (f, at) = fixture("fields @log‸Stream");
    assert!(
        f.service()
            .hover(&f.query(), at)
            .unwrap()
            .markdown
            .contains("The log stream")
    );
    let (f, at) = fixture("fields sta‸tus");
    let card = f.service().hover(&f.query(), at).unwrap().markdown;
    assert_eq!(card, "field `status`\n\n- in `/aws/lambda/api`: in 80% of events");
    let (f, at) = fixture("-- log groups: /aws/lambda/a‸pi\nfields @message");
    let card = f.service().hover(&f.query(), at).unwrap().markdown;
    assert!(
        card.starts_with("log group `/aws/lambda/api`: STANDARD, 1.2 GB stored"),
        "{card}"
    );
    assert!(card.contains("`status`"));
    let (f, at) = fixture("fields @message | so‸rt @timestamp desc");
    assert!(
        f.service()
            .hover(&f.query(), at)
            .unwrap()
            .markdown
            .contains("Sorts the results")
    );
}

#[test]
fn signature_help_and_parameter_hints() {
    let (f, at) = fixture("fields substr(@message, 0, ‸");
    let help = f.service().signature_help(&f.query(), at).unwrap();
    assert_eq!(help.signatures[0].label, "substr(string, start, [length])");
    assert_eq!(help.active_parameter, 2);
    let text = "stats pct(@duration, 99)";
    let f = Fixture::new("logs-insights", text);
    let hints = f.service().inlay_hints(&f.query(), 0..text.len());
    let labels: Vec<&str> = hints.iter().map(|h| h.label.as_str()).collect();
    assert_eq!(labels, ["field:", "percentile:"]);
}

#[test]
fn names_the_query_gives_are_followed_and_renamed() {
    let text = "stats count(*) as hits by bin(5m) | sort hits desc | filter hits > 10";
    let f = Fixture::new("logs-insights", text);
    let service = f.service();
    let q = f.query();
    let def = text.find("hits").unwrap();
    let last = text.rfind("hits").unwrap();
    assert_eq!(service.definition(&q, last), one(def..def + 4));
    assert_eq!(service.references(&q, last, true).len(), 3);
    let edits = service.rename(&q, last, "error-count").unwrap();
    assert_eq!(
        apply(text, &edits),
        "stats count(*) as `error-count` by bin(5m) | sort `error-count` desc | filter `error-count` > 10"
    );
    let symbols = service.symbols(&q);
    assert_eq!(symbols[0].children[0].name, "hits");
    // `@message` comes from the logs.
    let f = Fixture::new("logs-insights", "fields @message");
    assert_eq!(f.service().prepare_rename(&f.query(), 8), None);
}

#[test]
fn diagnostics_find_what_logs_insights_refuses() {
    let text = "-- log groups: /aws/lambda/apo\nfields count(*)\n\nstats pct(@duration)";
    let f = Fixture::with_catalog("logs-insights", text, &cloudwatch());
    let found = f.service().diagnostics(&f.query());
    let messages: Vec<(&str, Severity)> = found.iter().map(|d| (d.message.as_str(), d.severity)).collect();
    assert!(
        messages.contains(&(
            "no log group `/aws/lambda/apo` in the catalog cache of `test`; did you mean `/aws/lambda/api`?",
            Severity::Warning
        )),
        "{messages:?}"
    );
    assert!(messages.contains(&("`count` is an aggregation: it belongs in stats", Severity::Error)));
    assert!(messages.contains(&("`pct` takes 2 arguments, not 1", Severity::Error)));
    let at = text.find("apo").unwrap();
    let actions = f.service().code_actions(&f.query(), at..at);
    assert_eq!(actions[0].title, "Change to `/aws/lambda/api`");
    assert!(apply(text, &actions[0].edits).starts_with("-- log groups: /aws/lambda/api\n"));
}
