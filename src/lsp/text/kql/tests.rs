//! KQL's features, each from a document and a cursor (`‸`).

use crate::backend::NodeKind::{Column, Schema, Table, View};
use crate::lsp::service::Severity;
use crate::lsp::text::testing::{Fixture, Listing, apply, complete, cursor, labels, one};

/// A Kusto cluster with the Samples database.
fn cluster() -> Vec<Listing<'static>> {
    vec![
        (&[], &[("Samples", Schema, "")]),
        (
            &["Samples"],
            &[
                ("StormEvents", Table, "US storm events"),
                ("PopulationData", Table, ""),
                ("DailyStorms", View, ""),
            ],
        ),
        (
            &["Samples", "StormEvents"],
            &[
                ("StartTime", Column, "datetime"),
                ("State", Column, "string"),
                ("EventType", Column, "string"),
                ("DamageProperty", Column, "int"),
            ],
        ),
        (
            &["Samples", "PopulationData"],
            &[("State", Column, "string"), ("Population", Column, "long")],
        ),
    ]
}

fn complete_in(marked: &str) -> Vec<String> {
    complete("kql", marked, &cluster())
}

#[test]
fn queries_start_with_tables_lets_and_source_commands() {
    let found = complete_in("‸");
    assert!(
        found.contains(&"StormEvents".to_string()) && found.contains(&"print".to_string()),
        "{found:?}"
    );
    // (`DailyStorms` holds `sto` too, so it follows.)
    assert_eq!(complete_in("Sto‸"), ["StormEvents", "DailyStorms"]);
    let found = complete_in("let recent = StormEvents | take 5;\nre‸");
    assert_eq!(found[0], "recent");
}

#[test]
fn operators_after_a_pipe_are_the_ones_gridpnt_runs() {
    let found = complete_in("StormEvents | ‸");
    assert!(found.contains(&"where".to_string()) && found.contains(&"summarize".to_string()));
    assert!(!found.contains(&"fork".to_string()) && !found.contains(&"facet".to_string()));
    assert_eq!(
        complete_in("StormEvents | proj‸"),
        [
            "project",
            "project-away",
            "project-keep",
            "project-rename",
            "project-reorder"
        ]
    );
}

#[test]
fn columns_follow_the_pipeline() {
    let found = complete_in("StormEvents | where ‸");
    assert_eq!(&found[..4], ["DamageProperty", "EventType", "StartTime", "State"]);
    // extend adds, project keeps what it lists, summarize leaves its own.
    let found = complete_in("StormEvents | extend Year = getyear(StartTime) | where Ye‸");
    assert_eq!(found[0], "Year");
    let found = complete_in("StormEvents | project State, StartTime | where ‸");
    assert_eq!(&found[..2], ["StartTime", "State"]);
    assert!(!found.contains(&"EventType".to_string()));
    let found = complete_in("StormEvents | summarize count(), n = dcount(EventType) by State | where ‸");
    assert_eq!(&found[..3], ["count_", "n", "State"]);
    let found = complete_in("StormEvents | summarize count() by bin(StartTime, 1d) | order by ‸");
    assert!(
        found.contains(&"StartTime".to_string()) && found.contains(&"count_".to_string()),
        "{found:?}"
    );
    // A let's columns, and a join's other side.
    let found =
        complete_in("let s = StormEvents | project State;\ns | join kind=inner (PopulationData) on State | project ‸");
    assert!(
        found.contains(&"Population".to_string()) && found.contains(&"State".to_string()),
        "{found:?}"
    );
    assert!(!found.contains(&"EventType".to_string()));
}

#[test]
fn summarize_offers_aggregations_first_and_by_offers_columns() {
    let found = complete_in("StormEvents | summarize ‸");
    assert_eq!(found[0], "arg_max");
    assert!(found.contains(&"count".to_string()) && found.contains(&"State".to_string()));
    let found = complete_in("StormEvents | summarize count() by ‸");
    assert!(
        found.contains(&"State".to_string()) && found.contains(&"bin".to_string()),
        "{found:?}"
    );
}

#[test]
fn words_after_values_plugins_charts_and_join_kinds() {
    let found = complete_in("StormEvents | where State ‸");
    assert!(
        found.contains(&"has".to_string()) && found.contains(&"==".to_string()),
        "{found:?}"
    );
    assert_eq!(
        complete_in("StormEvents | order by State ‸"),
        ["asc", "desc", "nulls first", "nulls last"]
    );
    assert_eq!(complete_in("StormEvents | order ‸"), ["by"]);
    assert_eq!(complete_in("StormEvents | evaluate bag_‸"), ["bag_unpack"]);
    assert!(complete_in("StormEvents | evaluate ‸").iter().all(|p| p != "python"));
    assert_eq!(complete_in("StormEvents | render time‸"), ["timechart", "timepivot"]);
    assert_eq!(
        complete_in("StormEvents | join kind=left‸"),
        ["leftanti", "leftantisemi", "leftouter", "leftsemi"]
    );
    assert_eq!(complete_in("database('Samples').Pop‸"), ["PopulationData"]);
}

fn fixture(marked: &str) -> (Fixture, usize) {
    let (text, at) = cursor(marked);
    (Fixture::with_catalog("kql", &text, &cluster()), at)
}

#[test]
fn hover_shows_tables_columns_operators_functions_and_lets() {
    let (f, at) = fixture("Storm‸Events | take 5");
    let card = f.service().hover(&f.query(), at).unwrap().markdown;
    assert!(
        card.contains("table in database `Samples`") && card.contains("US storm events"),
        "{card}"
    );
    assert!(card.contains("`StartTime` datetime"), "{card}");
    let (f, at) = fixture("StormEvents | where Sta‸te == 'TEXAS'");
    let card = f.service().hover(&f.query(), at).unwrap().markdown;
    assert_eq!(card, "**State**: string — from StormEvents");
    let (f, at) = fixture("StormEvents | summ‸arize count() by State");
    let card = f.service().hover(&f.query(), at).unwrap().markdown;
    assert!(card.starts_with("```kusto\nsummarize [Column =] Aggregation"), "{card}");
    let (f, at) = fixture("print strl‸en('abc')");
    let card = f.service().hover(&f.query(), at).unwrap().markdown;
    assert!(card.contains("strlen(text) → long"), "{card}");
    let (f, at) = fixture("let threshold = 100;\nStormEvents | where DamageProperty > thresh‸old");
    let card = f.service().hover(&f.query(), at).unwrap().markdown;
    assert_eq!(card, "```kusto\nlet threshold = 100\n```");
}

#[test]
fn signature_help_for_functions_and_operators() {
    let (f, at) = fixture("StormEvents | extend d = datetime_diff('day', StartTime, ‸");
    let help = f.service().signature_help(&f.query(), at).unwrap();
    assert_eq!(
        help.signatures[0].label,
        "datetime_diff(part, datetime1, datetime2) → long"
    );
    assert_eq!(help.active_parameter, 2);
    let (f, at) = fixture("StormEvents | summarize count() by ‸");
    let help = f.service().signature_help(&f.query(), at).unwrap();
    assert!(help.signatures[0].label.starts_with("summarize"));
    assert_eq!(help.active_parameter, 1);
}

#[test]
fn lets_are_defined_referenced_and_renamed() {
    let text = "let threshold = 100;\nStormEvents | where DamageProperty > threshold | extend t = threshold";
    let f = Fixture::new("kql", text);
    let service = f.service();
    let q = f.query();
    let use_at = text.rfind("threshold").unwrap();
    assert_eq!(service.definition(&q, use_at), one(4..13));
    assert_eq!(service.references(&q, use_at, true).len(), 3);
    let edits = service.rename(&q, use_at, "limit_value").unwrap();
    assert_eq!(
        apply(text, &edits),
        "let limit_value = 100;\nStormEvents | where DamageProperty > limit_value | extend t = limit_value"
    );
    let edits = service.rename(&q, use_at, "my value").unwrap();
    assert!(apply(text, &edits).starts_with("let ['my value'] = 100;"));
}

#[test]
fn repeated_table_typos_keep_their_own_diagnostic_ranges() {
    let text = "StormEvent | take 1\n\nStormEvent | take 2";
    let f = Fixture::with_catalog("kql", text, &cluster());
    let found = f.service().diagnostics(&f.query());
    let ranges: Vec<_> = found
        .iter()
        .filter(|d| d.message.contains("did you mean `StormEvents`"))
        .map(|d| d.range.clone())
        .collect();
    let expected: Vec<_> = text
        .match_indices("StormEvent")
        .map(|(i, name)| i..i + name.len())
        .collect();
    assert_eq!(ranges, expected);
}

#[test]
fn diagnostics_find_case_unknown_names_and_arguments() {
    let text = "StormEvent | Where State == 'x'\n\nStormEvents | where Sate == 'x' | extend n = strlen()";
    let f = Fixture::with_catalog("kql", text, &cluster());
    let found = f.service().diagnostics(&f.query());
    let messages: Vec<(&str, Severity)> = found.iter().map(|d| (d.message.as_str(), d.severity)).collect();
    assert!(
        messages.contains(&(
            "no table or view `StormEvent` in the catalog cache of `test`; did you mean `StormEvents`?",
            Severity::Warning
        )),
        "{messages:?}"
    );
    assert!(
        messages.contains(&("KQL is case-sensitive: write `where`", Severity::Error)),
        "{messages:?}"
    );
    assert!(messages.contains(&("no column `Sate` here; did you mean `State`?", Severity::Warning)));
    assert!(
        messages.contains(&("`strlen` takes 1 argument, not 0", Severity::Error)),
        "{messages:?}"
    );
    // Quick fixes for the case and the typos.
    let at = text.find("Where").unwrap();
    let actions = f.service().code_actions(&f.query(), at..at);
    assert_eq!(actions[0].title, "Change to `where`");
    // Nothing is called unknown after an operator gridpnt does not follow.
    let text = "StormEvents | evaluate bag_unpack(State) | where Anything == 1";
    let f = Fixture::with_catalog("kql", text, &cluster());
    assert!(f.service().diagnostics(&f.query()).is_empty());
}

#[test]
fn diagnostics_never_ask_the_database_for_columns() {
    // The table is cached, its columns are not, and the connection could
    // list them: diagnostics use the cache alone, and judge no column.
    let listings: Vec<Listing<'_>> = vec![
        (&[], &[("Samples", Schema, "")]),
        (&["Samples"], &[("StormEvents", Table, "")]),
    ];
    let (f, asked) = Fixture::asking("kql", "StormEvents | where Nonsense == 1", &listings);
    let found = f.service().diagnostics(&f.query());
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 0, "{found:?}");
    assert!(found.is_empty(), "{found:?}");
    // Completion still asks for them.
    let (f, asked) = Fixture::asking("kql", "StormEvents | where ", &listings);
    let found = labels(&f.service().completion(&f.query(), f.text().len()));
    assert!(found.contains(&"id".to_string()), "{found:?}");
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn a_table_is_unknown_only_when_every_database_it_could_be_in_is_listed() {
    let text = "Missing | take 1";
    let unknown = |listings: &[Listing<'_>]| {
        let f = Fixture::with_catalog("kql", text, listings);
        let found = f.service().diagnostics(&f.query());
        found.iter().any(|d| d.message.contains("`Missing`"))
    };
    // One database, listed: the table is not there.
    assert!(unknown(&cluster()));
    // A second database whose tables are not cached could hold it.
    let mut two = cluster();
    two[0] = (&[], &[("Samples", Schema, ""), ("Logs", Schema, "")]);
    assert!(!unknown(&two));
    // Without the list of databases, no database's tables are all there is.
    let without_top: Vec<Listing<'_>> = cluster().into_iter().skip(1).collect();
    assert!(!unknown(&without_top));
    // Azure Monitor lists its tables at the top.
    assert!(unknown(&[(&[], &[("AppRequests", Table, "")])]));
}

#[test]
fn inlay_hints_name_unnamed_aggregates() {
    let text = "StormEvents | summarize count(), avg(DamageProperty), n = dcount(State) by State";
    let f = Fixture::new("kql", text);
    let hints = f.service().inlay_hints(&f.query(), 0..text.len());
    let labels: Vec<&str> = hints.iter().map(|h| h.label.as_str()).collect();
    assert_eq!(labels, ["count_ =", "avg_DamageProperty ="]);
}

#[test]
fn the_outline_lists_lets() {
    let f = Fixture::new("kql", "let a = 1;\nlet f = (x:long) { print x };\nprint a");
    let symbols = f.service().symbols(&f.query());
    let children: Vec<(&str, &str)> = symbols[0]
        .children
        .iter()
        .map(|c| (c.name.as_str(), c.detail.as_str()))
        .collect();
    assert_eq!(children, [("a", "let"), ("f", "function")]);
}

#[test]
fn a_name_that_as_gives_is_no_table() {
    let text = "StormEvents | as Recent | take 1;\nRecent | count";
    let f = Fixture::with_catalog("kql", text, &cluster());
    let found = f.service().diagnostics(&f.query());
    assert!(found.is_empty(), "{found:?}");
}
