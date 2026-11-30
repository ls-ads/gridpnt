//! The guard for Cypher, the query language of Neo4j. (DB-009, D-032)
//!
//! Neo4j runs one statement per request, but a single Cypher statement can
//! both read and write, so every token matters. The rules, all fail closed:
//!
//! - A statement starts with a reading clause (MATCH, OPTIONAL MATCH, WITH,
//!   UNWIND, RETURN, CALL, SHOW, or EXPLAIN of a read).
//! - Words that change data or the server (CREATE, MERGE, SET, DELETE, LOAD
//!   CSV, USE, `IN TRANSACTIONS`, admin commands ...) are refused anywhere,
//!   unless they are a property name (`n.set`) or quoted with backticks.
//! - A word that follows a value where only a keyword may stand is refused, so
//!   a clause added in a later Neo4j release cannot slip through unread.
//! - Only built-in functions and a short list of read-only procedures may be
//!   called; plugins such as APOC and GDS can write or reach the network.
//! - Text the server could split differently is refused by the lexer.

mod lexer;

use lexer::Token;

use super::{Kind, Verdict};

/// Clauses a statement may start with.
const STARTS: &[&str] = &["MATCH", "OPTIONAL", "WITH", "UNWIND", "RETURN", "CALL", "SHOW"];

/// Words that change data, settings or the server, or switch what runs.
const REFUSED: &[&str] = &[
    "CREATE",
    "MERGE",
    "DELETE",
    "DETACH",
    "SET",
    "REMOVE",
    "FOREACH",
    "LOAD",
    "USE",
    "INSERT",
    "FINISH",
    "DROP",
    "ALTER",
    "RENAME",
    "GRANT",
    "DENY",
    "REVOKE",
    "TERMINATE",
    "ENABLE",
    "DEALLOCATE",
    "REALLOCATE",
    "CYPHER",
    "PROFILE",
    "TRANSACTIONS",
    "CONCURRENT",
    "PERIODIC",
    "COMMIT",
];

/// Words allowed where a keyword must stand, such as after a value.
const KEYWORDS: &[&str] = &[
    "MATCH",
    "OPTIONAL",
    "WHERE",
    "WITH",
    "RETURN",
    "UNWIND",
    "AS",
    "DISTINCT",
    "ORDER",
    "BY",
    "SKIP",
    "OFFSET",
    "LIMIT",
    "ASC",
    "ASCENDING",
    "DESC",
    "DESCENDING",
    "UNION",
    "ALL",
    "CALL",
    "YIELD",
    "AND",
    "OR",
    "XOR",
    "NOT",
    "IN",
    "IS",
    "NULL",
    "TRUE",
    "FALSE",
    "STARTS",
    "ENDS",
    "CONTAINS",
    "CASE",
    "WHEN",
    "THEN",
    "ELSE",
    "END",
    "EXISTS",
    "COUNT",
    "COLLECT",
    "ANY",
    "SHORTEST",
    "PATH",
    "PATHS",
    "GROUPS",
    "NFC",
    "NFD",
    "NFKC",
    "NFKD",
    "NORMALIZED",
    "TYPED",
];

/// Objects SHOW may list, after optional modifiers such as ALL or RANGE.
const SHOW_OBJECTS: &[&str] = &[
    "DATABASES",
    "DATABASE",
    "INDEXES",
    "INDEX",
    "CONSTRAINTS",
    "CONSTRAINT",
    "PROCEDURES",
    "PROCEDURE",
    "FUNCTIONS",
    "FUNCTION",
];
const SHOW_MODIFIERS: &[&str] = &[
    "ALL",
    "BUILTIN",
    "USER",
    "DEFINED",
    "RANGE",
    "TEXT",
    "POINT",
    "LOOKUP",
    "FULLTEXT",
    "VECTOR",
    "BTREE",
    "UNIQUE",
    "UNIQUENESS",
    "EXIST",
    "EXISTENCE",
    "NODE",
    "RELATIONSHIP",
    "REL",
    "KEY",
    "PROPERTY",
    "TYPE",
    "DEFAULT",
    "HOME",
];

/// Procedures that only read schema or server facts. Names are case-sensitive.
const PROCEDURES: &[&str] = &[
    "db.labels",
    "db.relationshipTypes",
    "db.propertyKeys",
    "db.schema.visualization",
    "db.schema.nodeTypeProperties",
    "db.schema.relTypeProperties",
    "dbms.components",
];

/// Built-in functions without a namespace (case-insensitive in Cypher).
const FUNCTIONS: &[&str] = &[
    "abs",
    "acos",
    "all",
    "any",
    "asin",
    "atan",
    "atan2",
    "avg",
    "btrim",
    "ceil",
    "char_length",
    "character_length",
    "coalesce",
    "collect",
    "cos",
    "cot",
    "count",
    "date",
    "datetime",
    "degrees",
    "distance",
    "duration",
    "e",
    "elementid",
    "endnode",
    "exists",
    "exp",
    "floor",
    "haversin",
    "head",
    "id",
    "isempty",
    "isnan",
    "keys",
    "labels",
    "last",
    "left",
    "length",
    "localdatetime",
    "localtime",
    "log",
    "log10",
    "lower",
    "ltrim",
    "max",
    "min",
    "nodes",
    "none",
    "normalize",
    "nullif",
    "percentilecont",
    "percentiledisc",
    "pi",
    "point",
    "properties",
    "radians",
    "rand",
    "randomuuid",
    "range",
    "reduce",
    "relationships",
    "replace",
    "reverse",
    "right",
    "round",
    "rtrim",
    "shortestpath",
    "allshortestpaths",
    "sign",
    "sin",
    "single",
    "size",
    "split",
    "sqrt",
    "startnode",
    "stdev",
    "stdevp",
    "substring",
    "sum",
    "tail",
    "tan",
    "time",
    "timestamp",
    "toboolean",
    "tobooleanlist",
    "tobooleanornull",
    "tofloat",
    "tofloatlist",
    "tofloatornull",
    "tointeger",
    "tointegerlist",
    "tointegerornull",
    "tolower",
    "tostring",
    "tostringlist",
    "tostringornull",
    "toupper",
    "trim",
    "type",
    "upper",
    "valuetype",
];

/// Built-in functions that have a namespace (case-insensitive).
const NAMESPACED_FUNCTIONS: &[&str] = &[
    "point.distance",
    "point.withinbbox",
    "date.truncate",
    "date.realtime",
    "date.statement",
    "date.transaction",
    "datetime.truncate",
    "datetime.fromepoch",
    "datetime.fromepochmillis",
    "datetime.realtime",
    "datetime.statement",
    "datetime.transaction",
    "localdatetime.truncate",
    "localdatetime.realtime",
    "localdatetime.statement",
    "localdatetime.transaction",
    "localtime.truncate",
    "localtime.realtime",
    "localtime.statement",
    "localtime.transaction",
    "time.truncate",
    "time.realtime",
    "time.statement",
    "time.transaction",
    "duration.between",
    "duration.inmonths",
    "duration.indays",
    "duration.inseconds",
    "vector.similarity.cosine",
    "vector.similarity.euclidean",
    "db.namefromelementid",
];

pub(super) fn classify(text: &str) -> Verdict {
    let tokens = match lexer::lex(text) {
        Ok(tokens) => tokens,
        Err(reason) => return Verdict::new(Kind::Unknown, reason),
    };
    let statements: Vec<&[Token]> = tokens
        .split(|t| *t == Token::Symbol(";"))
        .filter(|s| !s.is_empty())
        .collect();
    match statements.as_slice() {
        [] => Verdict::new(Kind::Empty, "nothing to run"),
        [only] => match check(only) {
            Ok(()) => Verdict::new(Kind::Read, "read"),
            Err((kind, reason)) => Verdict::new(kind, reason),
        },
        _ => Verdict::new(Kind::Multiple, "only one statement may be run at a time"),
    }
}

type Refusal = (Kind, String);

fn upper(token: &Token) -> Option<String> {
    match token {
        Token::Word(w) => Some(w.to_ascii_uppercase()),
        _ => None,
    }
}

/// One statement: how it starts, then every word, then every call.
fn check(tokens: &[Token]) -> Result<(), Refusal> {
    let first = upper(&tokens[0]).unwrap_or_default();
    if first == "EXPLAIN" {
        if tokens.len() < 2 {
            return Err((Kind::Unknown, "EXPLAIN needs a query".into()));
        }
        return check(&tokens[1..]);
    }
    if !STARTS.contains(&first.as_str()) {
        return Err((
            Kind::Unknown,
            "a Cypher read starts with MATCH, OPTIONAL MATCH, WITH, UNWIND, RETURN, CALL or SHOW".into(),
        ));
    }
    let is_show = first == "SHOW";
    if is_show {
        let object = tokens[1..]
            .iter()
            .filter_map(upper)
            .find(|w| !SHOW_MODIFIERS.contains(&w.as_str()));
        if !object.is_some_and(|o| SHOW_OBJECTS.contains(&o.as_str())) {
            return Err((
                Kind::Unknown,
                "only SHOW of databases, indexes, constraints, procedures or functions is allowed".into(),
            ));
        }
    }
    // Inside SHOW, words such as RANGE or INDEXES play the part of keywords.
    let keyword =
        |w: &str| KEYWORDS.contains(&w) || (is_show && (SHOW_OBJECTS.contains(&w) || SHOW_MODIFIERS.contains(&w)));
    for (i, token) in tokens.iter().enumerate().skip(1) {
        let previous = &tokens[i - 1];
        let Some(name) = upper(token) else { continue };
        if *previous == Token::Symbol(".") {
            continue; // a property name such as `n.set`: never a clause
        }
        if REFUSED.contains(&name.as_str()) {
            return Err((Kind::Write, format!("{name} is not a read")));
        }
        // A word right after a value must be a keyword, so a clause this
        // guard does not know (`MATCH (n) FOO n`) is refused, not guessed at.
        // The statement's first word is never a value.
        let after_value = match previous {
            Token::Name | Token::Literal | Token::Number | Token::Symbol(")" | "]" | "}") => true,
            Token::Word(w) => i > 1 && !keyword(&w.to_ascii_uppercase()),
            Token::Symbol(_) => false,
        };
        if after_value && !keyword(&name) {
            return Err((
                Kind::Unknown,
                format!("{name} is not a Cypher keyword gridpnt allows here"),
            ));
        }
        // UNION joins two queries; the second must start like the first.
        if name == "UNION" {
            let mut next = i + 1;
            if tokens
                .get(next)
                .and_then(upper)
                .is_some_and(|w| w == "ALL" || w == "DISTINCT")
            {
                next += 1;
            }
            let starts = tokens.get(next).and_then(upper);
            if !starts.is_some_and(|w| w != "SHOW" && STARTS.contains(&w.as_str())) {
                return Err((Kind::Unknown, "UNION must be followed by another read".into()));
            }
        }
    }
    check_subqueries(tokens)?;
    check_calls(tokens)
}

/// Every `CALL` is a read subquery (`CALL { }`, `CALL (x) { }`) or one of
/// the allowed procedures.
fn check_subqueries(tokens: &[Token]) -> Result<(), Refusal> {
    for (i, token) in tokens.iter().enumerate() {
        let is_call = upper(token).as_deref() == Some("CALL");
        if !is_call || (i > 0 && tokens[i - 1] == Token::Symbol(".")) {
            continue;
        }
        let mut open = i + 1;
        if tokens.get(open) == Some(&Token::Symbol("(")) {
            // A scoped subquery, `CALL (x, y) { ... }`: skip the variables.
            open = closing(tokens, open)? + 1;
            if tokens.get(open) != Some(&Token::Symbol("{")) {
                return Err((Kind::Unknown, "expected { after CALL (...)".into()));
            }
        }
        if tokens.get(open) == Some(&Token::Symbol("{")) {
            let body = &tokens[open + 1..closing(tokens, open)?];
            let starts = body.first().and_then(upper);
            if !starts.is_some_and(|w| w != "SHOW" && STARTS.contains(&w.as_str())) {
                return Err((Kind::Unknown, "a CALL { } subquery must be a read".into()));
            }
            continue;
        }
        let mut name = Vec::new();
        let mut j = i + 1;
        while let Some(Token::Word(part)) = tokens.get(j) {
            name.push(*part);
            if tokens.get(j + 1) != Some(&Token::Symbol(".")) {
                break;
            }
            j += 2;
        }
        let name = name.join(".");
        if !PROCEDURES.contains(&name.as_str()) {
            return Err((Kind::Session, format!("procedure {name} is not one gridpnt allows")));
        }
    }
    Ok(())
}

/// Every `(` that follows a name is a call: a procedure after CALL (checked
/// above), a keyword such as `MATCH (`, or a function on the allow-list.
/// The name is read backwards, so a call is found wherever it stands.
fn check_calls(tokens: &[Token]) -> Result<(), Refusal> {
    for (i, token) in tokens.iter().enumerate().skip(1) {
        if *token != Token::Symbol("(") || !matches!(tokens[i - 1], Token::Word(_) | Token::Name) {
            continue;
        }
        // Walk back over `a.b.c` to the first part of the name.
        let mut first = i - 1;
        while first >= 2
            && tokens[first - 1] == Token::Symbol(".")
            && matches!(tokens[first - 2], Token::Word(_) | Token::Name)
        {
            first -= 2;
        }
        let parts = &tokens[first..i];
        if first > 0 && tokens[first - 1] == Token::Symbol(".") {
            // `$p.f(` or `(x).f(`: not a call Cypher allows, so not one to guess at.
            return Err((Kind::Unknown, "unexpected call after a value".into()));
        }
        if parts.contains(&Token::Name) {
            return Err((
                Kind::Unknown,
                "quoted procedure or function names are not allowed".into(),
            ));
        }
        let name: String = parts
            .iter()
            .map(|t| match t {
                Token::Word(w) => *w,
                _ => ".",
            })
            .collect();
        if first > 0 && upper(&tokens[first - 1]).as_deref() == Some("CALL") {
            continue; // a procedure, checked by check_subqueries
        }
        let lower = name.to_ascii_lowercase();
        let allowed = if parts.len() == 1 {
            is_keyword_with_parenthesis(&name) || FUNCTIONS.contains(&lower.as_str())
        } else {
            NAMESPACED_FUNCTIONS.contains(&lower.as_str())
        };
        if !allowed {
            return Err((Kind::Session, format!("function {name} is not one gridpnt allows")));
        }
    }
    Ok(())
}

/// A keyword that may stand right before `(`, as in `MATCH (n)` or `NOT (a)`.
/// COUNT, EXISTS, ANY, ALL and COLLECT before `(` are functions instead.
fn is_keyword_with_parenthesis(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    KEYWORDS.contains(&name.as_str()) && !matches!(name.as_str(), "COUNT" | "EXISTS" | "ANY" | "ALL" | "COLLECT")
}

/// The index of the bracket that closes the one at `open`. The lexer has
/// already checked that brackets pair up.
fn closing(tokens: &[Token], open: usize) -> Result<usize, Refusal> {
    let mut depth = 0usize;
    for (j, token) in tokens.iter().enumerate().skip(open) {
        match token {
            Token::Symbol("(" | "[" | "{") => depth += 1,
            Token::Symbol(")" | "]" | "}") => {
                depth -= 1;
                if depth == 0 {
                    return Ok(j);
                }
            }
            _ => {}
        }
    }
    Err((Kind::Unknown, "unclosed bracket".into()))
}
