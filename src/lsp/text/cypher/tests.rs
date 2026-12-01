//! Cypher's features, each from a document and a cursor (`‸`).

use crate::backend::NodeKind::{Column, Schema, Table, View};
use crate::lsp::service::Severity;
use crate::lsp::text::testing::{Fixture, Listing, apply, complete, cursor, labels, one};

/// A graph of people who know each other and act in movies.
fn graph() -> Vec<Listing<'static>> {
    vec![
        (&[], &[("Node labels", Schema, ""), ("Relationship types", Schema, "")]),
        (
            &["Node labels"],
            &[("Person", Table, "label"), ("Movie", Table, "label")],
        ),
        (
            &["Relationship types"],
            &[
                ("KNOWS", View, "relationship type"),
                ("ACTED_IN", View, "relationship type"),
            ],
        ),
        (
            &["Node labels", "Person"],
            &[("name", Column, "STRING"), ("born", Column, "INTEGER | NULL")],
        ),
        (&["Node labels", "Movie"], &[("title", Column, "STRING")]),
        (
            &["Relationship types", "ACTED_IN"],
            &[("roles", Column, "LIST<STRING>")],
        ),
    ]
}

fn complete_in_graph(marked: &str) -> Vec<String> {
    complete("cypher", marked, &graph())
}

#[test]
fn labels_types_and_properties_come_from_the_catalog() {
    assert_eq!(complete_in_graph("MATCH (p:‸"), ["Movie", "Person"]);
    assert_eq!(complete_in_graph("MATCH (p:Pe‸"), ["Person"]);
    assert_eq!(complete_in_graph("MATCH (p)-[r:‸"), ["ACTED_IN", "KNOWS"]);
    assert_eq!(complete_in_graph("MATCH (p:Person) WHERE p.‸"), ["born", "name"]);
    assert_eq!(complete_in_graph("MATCH (m:Movie) RETURN m.t‸"), ["title"]);
    assert_eq!(
        complete_in_graph("MATCH (:Person)-[r:ACTED_IN]->() RETURN r.‸"),
        ["roles"]
    );
    // Keys in a pattern's property map.
    assert_eq!(complete_in_graph("MATCH (p:Person {‸"), ["born", "name"]);
    // A variable carried through WITH keeps its labels.
    // (`born` follows: it holds an `n`.)
    assert_eq!(
        complete_in_graph("MATCH (p:Person) WITH p AS q RETURN q.n‸"),
        ["name", "born"]
    );
}

#[test]
fn values_offer_variables_in_scope_then_functions() {
    let found = complete_in_graph("MATCH (p:Person)-[r]->(m) WITH p, m RETURN ‸");
    assert_eq!(&found[..2], ["m", "p"]);
    assert!(!found.contains(&"r".to_string()), "{found:?}");
    assert!(found.contains(&"count".to_string()));
    assert!(found.contains(&"DISTINCT".to_string()));
    let found = complete_in_graph("MATCH (n) RETURN toU‸");
    assert_eq!(found, ["toUpper"]);
    // Namespaced functions, part by part.
    assert_eq!(complete_in_graph("RETURN date.tr‸"), ["transaction", "truncate"]);
    assert_eq!(complete_in_graph("RETURN vector.‸"), ["similarity"]);
}

#[test]
fn keywords_fit_the_place() {
    let found = complete_in_graph("MATCH (n) ‸");
    assert!(
        found.contains(&"WHERE".to_string()) && found.contains(&"RETURN".to_string()),
        "{found:?}"
    );
    assert!(!found.contains(&"CREATE".to_string()));
    let found = complete_in_graph("MATCH (n) WHERE n.name ‸");
    assert!(found.contains(&"STARTS WITH".to_string()) && found.contains(&"AND".to_string()));
    let found = complete_in_graph("MATCH (n) RETURN n ORDER BY n.name ‸");
    assert!(found.contains(&"DESC".to_string()) && found.contains(&"LIMIT".to_string()));
    assert_eq!(complete_in_graph("mat‸"), ["MATCH", "OPTIONAL MATCH"]);
    assert!(complete_in_graph("MATCH (n) RETURN n AS ‸").is_empty());
    // Nothing inside a string or a comment.
    assert!(complete_in_graph("RETURN 'MATCH (n:‸").is_empty());
    assert!(complete_in_graph("// MATCH (n:‸").is_empty());
}

#[test]
fn procedures_and_what_they_yield() {
    assert_eq!(
        complete_in_graph("CALL db.‸"),
        ["labels", "propertyKeys", "relationshipTypes", "schema"]
    );
    assert_eq!(
        complete_in_graph("CALL db.schema.‸"),
        ["nodeTypeProperties", "relTypeProperties", "visualization"]
    );
    assert_eq!(complete_in_graph("CALL db.labels() YIELD ‸"), ["label"]);
    let found = complete_in_graph("CALL ‸");
    assert!(found.contains(&"dbms.components".to_string()), "{found:?}");
    assert!(!found.iter().any(|f| f.starts_with("apoc")));
}

#[test]
fn a_document_without_a_connection_completes_its_own_names() {
    let found = complete(
        "cypher",
        "MATCH (a:Author)-[:WROTE]->(b:Book) RETURN b.title;\nMATCH (x:‸",
        &[],
    );
    assert_eq!(found, ["Author", "Book"]);
    let found = complete(
        "cypher",
        "MATCH (b:Book) RETURN b.title;\nMATCH (x:Book) RETURN x.‸",
        &[],
    );
    assert_eq!(found, ["title"]);
}

fn fixture(marked: &str) -> (Fixture, usize) {
    let (text, at) = cursor(marked);
    (Fixture::with_catalog("cypher", &text, &graph()), at)
}

#[test]
fn hover_explains_functions_labels_properties_and_variables() {
    let (f, at) = fixture("RETURN toUp‸per('a')");
    let card = f.service().hover(&f.query(), at).unwrap().markdown;
    assert!(card.contains("toUpper(input) → STRING"), "{card}");
    let (f, at) = fixture("MATCH (p:Per‸son) RETURN p");
    let card = f.service().hover(&f.query(), at).unwrap().markdown;
    assert!(
        card.contains("(:Person)") && card.contains("`born` INTEGER | NULL"),
        "{card}"
    );
    let (f, at) = fixture("MATCH (p:Person) RETURN p.bo‸rn");
    let card = f.service().hover(&f.query(), at).unwrap().markdown;
    assert!(card.contains("on :Person: INTEGER | NULL"), "{card}");
    let (f, at) = fixture("MATCH (p:Person)-[r:KNOWS]->(q) RETURN ‸r");
    let card = f.service().hover(&f.query(), at).unwrap().markdown;
    assert_eq!(card, "**r** — relationship [:KNOWS]");
    let (f, at) = fixture("CALL db.lab‸els()");
    let card = f.service().hover(&f.query(), at).unwrap().markdown;
    assert!(card.contains("YIELD label :: STRING"), "{card}");
    let (f, at) = fixture("MATCH (n) WHE‸RE n.x = 1 RETURN n");
    let card = f.service().hover(&f.query(), at).unwrap().markdown;
    assert!(card.starts_with("```cypher\nWHERE predicate"), "{card}");
}

#[test]
fn signature_help_follows_the_argument() {
    let (f, at) = fixture("RETURN substring('abc', 1‸");
    let help = f.service().signature_help(&f.query(), at).unwrap();
    assert_eq!(
        help.signatures[0].label,
        "substring(original, start, [length]) → STRING"
    );
    assert_eq!(help.active_parameter, 1);
    let (f, at) = fixture("RETURN round(‸)");
    assert_eq!(f.service().signature_help(&f.query(), at).unwrap().active_parameter, 0);
    let (f, at) = fixture("RETURN round(1)‸");
    assert!(f.service().signature_help(&f.query(), at).is_none());
}

#[test]
fn variables_are_defined_referenced_and_renamed() {
    let text = "MATCH (p:Person)-[:KNOWS]->(f) WHERE p.born > 1980 RETURN p.name, f";
    let f = Fixture::new("cypher", text);
    let service = f.service();
    let q = f.query();
    let use_at = text.find("p.born").unwrap();
    assert_eq!(service.definition(&q, use_at), one(7..8));
    assert_eq!(service.references(&q, use_at, true).len(), 3);
    assert_eq!(service.highlights(&q, use_at).iter().filter(|h| h.write).count(), 1);
    assert_eq!(service.prepare_rename(&q, use_at), Some(use_at..use_at + 1));
    let edits = service.rename(&q, use_at, "person").unwrap();
    assert_eq!(
        apply(text, &edits),
        "MATCH (person:Person)-[:KNOWS]->(f) WHERE person.born > 1980 RETURN person.name, f"
    );
    // A name already in use, and a name that needs backticks.
    assert!(service.rename(&q, use_at, "f").is_err());
    let edits = service.rename(&q, use_at, "my person").unwrap();
    assert!(apply(text, &edits).contains("`my person`.born"));
}

#[test]
fn renaming_a_yielded_column_keeps_the_procedures_name() {
    let rename = |marked: &str, new_name: &str| {
        let (text, at) = cursor(marked);
        let f = Fixture::new("cypher", &text);
        let edits = f.service().rename(&f.query(), at, new_name).unwrap();
        apply(&text, &edits)
    };
    // The procedure has no `x`: the column keeps its name, given a new one.
    assert_eq!(
        rename("CALL db.labels() YIELD label RETURN la‸bel", "x"),
        "CALL db.labels() YIELD label AS x RETURN x"
    );
    assert_eq!(
        rename("CALL db.labels() YIELD la‸bel RETURN label", "x"),
        "CALL db.labels() YIELD label AS x RETURN x"
    );
    // An alias already written is renamed alone...
    assert_eq!(
        rename("CALL db.labels() YIELD label AS l RETURN ‸l", "x"),
        "CALL db.labels() YIELD label AS x RETURN x"
    );
    // ...and goes when the name is the column's own again.
    assert_eq!(
        rename("CALL db.labels() YIELD label AS l RETURN ‸l", "label"),
        "CALL db.labels() YIELD label RETURN label"
    );
    assert_eq!(
        rename(
            "CALL db.propertyKeys() YIELD propertyKey WHERE prop‸ertyKey <> 'x' RETURN propertyKey",
            "k"
        ),
        "CALL db.propertyKeys() YIELD propertyKey AS k WHERE k <> 'x' RETURN k"
    );
    assert_eq!(
        rename("SHOW DATABASES YIELD name RETURN na‸me", "db"),
        "SHOW DATABASES YIELD name AS db RETURN db"
    );
    assert_eq!(
        rename("CALL db.labels() YIELD label RETURN la‸bel", "my label"),
        "CALL db.labels() YIELD label AS `my label` RETURN `my label`"
    );
}

#[test]
fn diagnostics_find_syntax_unknown_names_arguments_and_parameters() {
    let text = "MATCH (p:Persn)-[:KNOWZ]->(m) WHERE p.name = $name RETURN substring(p.name), q\n;\nMATCH (n RETURN n";
    let f = Fixture::with_catalog("cypher", text, &graph());
    let found = f.service().diagnostics(&f.query());
    let messages: Vec<(&str, Severity)> = found.iter().map(|d| (d.message.as_str(), d.severity)).collect();
    assert!(
        messages.contains(&(
            "no label `Persn` in the catalog cache of `test`; did you mean `Person`?",
            Severity::Warning
        )),
        "{messages:?}"
    );
    assert!(messages.contains(&(
        "no relationship type `KNOWZ` in the catalog cache of `test`; did you mean `KNOWS`?",
        Severity::Warning
    )));
    assert!(messages.contains(&("`substring` takes 2 to 3 arguments, not 1", Severity::Error)));
    assert!(messages.iter().any(|(m, _)| m.starts_with("`$name` has no value")));
    assert!(
        messages.contains(&("`q` is not defined here", Severity::Warning)),
        "{messages:?}"
    );
    assert!(found.iter().any(|d| d.code.as_deref() == Some("syntax")));
    // The typo has a quick fix.
    let at = text.find("Persn").unwrap();
    let actions = f.service().code_actions(&f.query(), at..at);
    assert_eq!(actions[0].title, "Change to `Person`");
    assert_eq!(
        apply(text, &actions[0].edits).lines().next().unwrap(),
        "MATCH (p:Person)-[:KNOWZ]->(m) WHERE p.name = $name RETURN substring(p.name), q"
    );
    // Without a cached catalog, labels are not judged.
    let f = Fixture::new("cypher", "MATCH (p:Anything) RETURN p");
    assert!(f.service().diagnostics(&f.query()).is_empty());
}

#[test]
fn inlay_hints_name_the_arguments() {
    let text = "RETURN substring('abc', 1, 2), toUpper('x'), round(1.25, 1)";
    let f = Fixture::new("cypher", text);
    let hints = f.service().inlay_hints(&f.query(), 0..text.len());
    let found: Vec<(&str, &str)> = hints
        .iter()
        .map(|h| (h.label.as_str(), &text[h.offset..h.offset + 1]))
        .collect();
    assert_eq!(
        found,
        [
            ("original:", "'"),
            ("start:", "1"),
            ("length:", "2"),
            ("value:", "1"),
            ("precision:", "1")
        ]
    );
}

#[test]
fn the_outline_lists_statements_and_their_variables() {
    let f = Fixture::new(
        "cypher",
        "MATCH (p:Person) RETURN p.name AS name;\nUNWIND [1] AS x RETURN x",
    );
    let symbols = f.service().symbols(&f.query());
    assert_eq!(symbols.len(), 2);
    let children: Vec<(&str, &str)> = symbols[0]
        .children
        .iter()
        .map(|c| (c.name.as_str(), c.detail.as_str()))
        .collect();
    assert_eq!(children, [("p", "node (:Person)"), ("name", "value")]);
}

#[test]
fn completion_documentation_resolves_labels() {
    let f = Fixture::new("cypher", "");
    let docs = f.service().completion_documentation(&f.query(), "toUpper").unwrap();
    assert!(docs.contains("upper case"));
    assert!(f.service().completion_documentation(&f.query(), "labels").is_some());
    let empty = f.service().completion(&f.query(), 0);
    assert!(labels(&empty).contains(&"MATCH".to_string()));
}
