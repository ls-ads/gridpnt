//! Cypher's functions, procedures and clauses, for completion, hover and
//! signature help. Only what gridpnt's guard lets run is listed: the
//! built-in functions on its allow-list and its read-only procedures, so
//! completion never offers a call the guard would refuse. (D-052)

use crate::lsp::text::docs::{Doc, doc};

/// Every function the guard allows, by the names Neo4j documents.
pub const FUNCTIONS: &[Doc] = &[
    doc("abs", &["input"], "INTEGER | FLOAT", "The absolute value of a number."),
    doc("acos", &["input"], "FLOAT", "The arccosine of a number, in radians."),
    doc(
        "all",
        &["variable IN list WHERE predicate"],
        "BOOLEAN",
        "True when the predicate holds for every element of the list.",
    ),
    doc(
        "allShortestPaths",
        &["pattern"],
        "LIST<PATH>",
        "Every shortest path between two nodes that matches the pattern.",
    ),
    doc(
        "any",
        &["variable IN list WHERE predicate"],
        "BOOLEAN",
        "True when the predicate holds for at least one element of the list.",
    ),
    doc("asin", &["input"], "FLOAT", "The arcsine of a number, in radians."),
    doc("atan", &["input"], "FLOAT", "The arctangent of a number, in radians."),
    doc(
        "atan2",
        &["y", "x"],
        "FLOAT",
        "The arctangent2 of a set of coordinates, in radians.",
    ),
    doc(
        "avg",
        &["input"],
        "INTEGER | FLOAT | DURATION",
        "The average of the values (an aggregate).",
    ),
    doc(
        "btrim",
        &["original", "[trimCharacterString]"],
        "STRING",
        "The string without leading and trailing whitespace, or the given characters.",
    ),
    doc(
        "ceil",
        &["input"],
        "FLOAT",
        "The smallest integer not below the number.",
    ),
    doc(
        "char_length",
        &["input"],
        "INTEGER",
        "The number of Unicode characters in a string.",
    ),
    doc(
        "character_length",
        &["input"],
        "INTEGER",
        "The number of Unicode characters in a string.",
    ),
    doc("coalesce", &["input..."], "ANY", "The first argument that is not null."),
    doc(
        "collect",
        &["input"],
        "LIST<ANY>",
        "A list of the values, nulls left out (an aggregate).",
    ),
    doc("cos", &["input"], "FLOAT", "The cosine of a number in radians."),
    doc("cot", &["input"], "FLOAT", "The cotangent of a number in radians."),
    doc(
        "count",
        &["input"],
        "INTEGER",
        "The number of values or rows; `count(*)` counts rows, nulls included (an aggregate).",
    ),
    doc(
        "date",
        &["[input]"],
        "DATE",
        "A date: today, or one from a string or a map of parts.",
    ),
    doc(
        "datetime",
        &["[input]"],
        "ZONED DATETIME",
        "A date and time with a time zone: now, or one from a string or a map.",
    ),
    doc("degrees", &["input"], "FLOAT", "Radians converted to degrees."),
    doc(
        "distance",
        &["from", "to"],
        "FLOAT",
        "The distance between two points (Neo4j 4; Neo4j 5 calls it point.distance).",
    ),
    doc(
        "duration",
        &["input"],
        "DURATION",
        "A duration from a map of parts or an ISO 8601 string such as `P1DT2H`.",
    ),
    doc("e", &[], "FLOAT", "The base of the natural logarithm, e."),
    doc(
        "elementId",
        &["input"],
        "STRING",
        "The id of a node or relationship, unique within the database.",
    ),
    doc("endNode", &["input"], "NODE", "The node a relationship ends at."),
    doc(
        "exists",
        &["input"],
        "BOOLEAN",
        "Whether a pattern exists (Neo4j 4 also took a property here; Neo4j 5 writes `IS NOT NULL`).",
    ),
    doc("exp", &["input"], "FLOAT", "e raised to the power of the number."),
    doc(
        "floor",
        &["input"],
        "FLOAT",
        "The largest integer not above the number.",
    ),
    doc("haversin", &["input"], "FLOAT", "Half the versine of a number."),
    doc("head", &["list"], "ANY", "The first element of a list."),
    doc(
        "id",
        &["input"],
        "INTEGER",
        "The internal id of a node or relationship (deprecated: use elementId).",
    ),
    doc(
        "isEmpty",
        &["input"],
        "BOOLEAN",
        "Whether a list, map or string is empty.",
    ),
    doc("isNaN", &["input"], "BOOLEAN", "Whether a float is NaN."),
    doc(
        "keys",
        &["input"],
        "LIST<STRING>",
        "The property keys of a node, relationship or map.",
    ),
    doc("labels", &["input"], "LIST<STRING>", "The labels of a node."),
    doc("last", &["list"], "ANY", "The last element of a list."),
    doc(
        "left",
        &["original", "length"],
        "STRING",
        "The first `length` characters of a string.",
    ),
    doc(
        "length",
        &["input"],
        "INTEGER",
        "The number of relationships in a path (use size for strings and lists).",
    ),
    doc(
        "localdatetime",
        &["[input]"],
        "LOCAL DATETIME",
        "A date and time without a time zone: now, or one from a string or a map.",
    ),
    doc(
        "localtime",
        &["[input]"],
        "LOCAL TIME",
        "A time without a time zone: now, or one from a string or a map.",
    ),
    doc("log", &["input"], "FLOAT", "The natural logarithm of a number."),
    doc(
        "log10",
        &["input"],
        "FLOAT",
        "The common logarithm (base 10) of a number.",
    ),
    doc("lower", &["input"], "STRING", "The string in lower case."),
    doc(
        "ltrim",
        &["original", "[trimCharacterString]"],
        "STRING",
        "The string without leading whitespace, or the given characters.",
    ),
    doc("max", &["input"], "ANY", "The largest value (an aggregate)."),
    doc("min", &["input"], "ANY", "The smallest value (an aggregate)."),
    doc("nodes", &["input"], "LIST<NODE>", "The nodes of a path, in order."),
    doc(
        "none",
        &["variable IN list WHERE predicate"],
        "BOOLEAN",
        "True when the predicate holds for no element of the list.",
    ),
    doc(
        "normalize",
        &["input", "[normalForm]"],
        "STRING",
        "The string in a Unicode normal form (NFC unless given).",
    ),
    doc(
        "nullIf",
        &["v1", "v2"],
        "ANY",
        "Null when the two values are equal, else the first.",
    ),
    doc(
        "percentileCont",
        &["input", "percentile"],
        "FLOAT",
        "The percentile of the values, interpolating between them (an aggregate).",
    ),
    doc(
        "percentileDisc",
        &["input", "percentile"],
        "INTEGER | FLOAT",
        "The percentile of the values, the nearest value (an aggregate).",
    ),
    doc("pi", &[], "FLOAT", "The mathematical constant pi."),
    doc(
        "point",
        &["input"],
        "POINT",
        "A point from a map of coordinates: `{x, y}`, `{latitude, longitude}`, with `z` or `height` for 3D.",
    ),
    doc(
        "properties",
        &["input"],
        "MAP",
        "The properties of a node or relationship, as a map.",
    ),
    doc("radians", &["input"], "FLOAT", "Degrees converted to radians."),
    doc("rand", &[], "FLOAT", "A random number from 0 up to (not including) 1."),
    doc("randomUUID", &[], "STRING", "A random UUID."),
    doc(
        "range",
        &["start", "end", "[step]"],
        "LIST<INTEGER>",
        "The integers from start to end, both included, in steps.",
    ),
    doc(
        "reduce",
        &["accumulator = initial, variable IN list | expression"],
        "ANY",
        "Folds a list into one value: the expression runs for each element.",
    ),
    doc(
        "relationships",
        &["input"],
        "LIST<RELATIONSHIP>",
        "The relationships of a path, in order.",
    ),
    doc(
        "replace",
        &["original", "search", "replace"],
        "STRING",
        "The string with every `search` replaced by `replace`.",
    ),
    doc(
        "reverse",
        &["input"],
        "STRING | LIST<ANY>",
        "The string or list in reverse order.",
    ),
    doc(
        "right",
        &["original", "length"],
        "STRING",
        "The last `length` characters of a string.",
    ),
    doc(
        "round",
        &["value", "[precision]", "[mode]"],
        "FLOAT",
        "The number rounded to the nearest integer, or to `precision` digits.",
    ),
    doc(
        "rtrim",
        &["original", "[trimCharacterString]"],
        "STRING",
        "The string without trailing whitespace, or the given characters.",
    ),
    doc(
        "shortestPath",
        &["pattern"],
        "PATH",
        "A shortest path between two nodes that matches the pattern.",
    ),
    doc("sign", &["input"], "INTEGER", "-1, 0 or 1: the sign of the number."),
    doc("sin", &["input"], "FLOAT", "The sine of a number in radians."),
    doc(
        "single",
        &["variable IN list WHERE predicate"],
        "BOOLEAN",
        "True when the predicate holds for exactly one element of the list.",
    ),
    doc(
        "size",
        &["input"],
        "INTEGER",
        "The number of elements in a list, or of characters in a string.",
    ),
    doc(
        "split",
        &["original", "splitDelimiter"],
        "LIST<STRING>",
        "The string split at each delimiter.",
    ),
    doc("sqrt", &["input"], "FLOAT", "The square root of a number."),
    doc("startNode", &["input"], "NODE", "The node a relationship starts at."),
    doc(
        "stDev",
        &["input"],
        "FLOAT",
        "The standard deviation of a sample of the values (an aggregate).",
    ),
    doc(
        "stDevP",
        &["input"],
        "FLOAT",
        "The standard deviation of the values as a whole population (an aggregate).",
    ),
    doc(
        "substring",
        &["original", "start", "[length]"],
        "STRING",
        "Part of a string, from `start` (counting from 0).",
    ),
    doc(
        "sum",
        &["input"],
        "INTEGER | FLOAT | DURATION",
        "The sum of the values (an aggregate).",
    ),
    doc("tail", &["list"], "LIST<ANY>", "The list without its first element."),
    doc("tan", &["input"], "FLOAT", "The tangent of a number in radians."),
    doc(
        "time",
        &["[input]"],
        "ZONED TIME",
        "A time with a time zone: now, or one from a string or a map.",
    ),
    doc(
        "timestamp",
        &[],
        "INTEGER",
        "Milliseconds since midnight, January 1, 1970 UTC, at the start of the query.",
    ),
    doc(
        "toBoolean",
        &["input"],
        "BOOLEAN",
        "A string, integer or boolean as a boolean.",
    ),
    doc(
        "toBooleanList",
        &["input"],
        "LIST<BOOLEAN>",
        "Each element as a boolean, or null.",
    ),
    doc(
        "toBooleanOrNull",
        &["input"],
        "BOOLEAN",
        "The value as a boolean, or null when it is not one.",
    ),
    doc("toFloat", &["input"], "FLOAT", "A number or string as a float."),
    doc(
        "toFloatList",
        &["input"],
        "LIST<FLOAT>",
        "Each element as a float, or null.",
    ),
    doc(
        "toFloatOrNull",
        &["input"],
        "FLOAT",
        "The value as a float, or null when it is not one.",
    ),
    doc(
        "toInteger",
        &["input"],
        "INTEGER",
        "A number, boolean or string as an integer.",
    ),
    doc(
        "toIntegerList",
        &["input"],
        "LIST<INTEGER>",
        "Each element as an integer, or null.",
    ),
    doc(
        "toIntegerOrNull",
        &["input"],
        "INTEGER",
        "The value as an integer, or null when it is not one.",
    ),
    doc("toLower", &["input"], "STRING", "The string in lower case."),
    doc("toString", &["input"], "STRING", "The value as a string."),
    doc(
        "toStringList",
        &["input"],
        "LIST<STRING>",
        "Each element as a string, or null.",
    ),
    doc(
        "toStringOrNull",
        &["input"],
        "STRING",
        "The value as a string, or null when it is not one.",
    ),
    doc("toUpper", &["input"], "STRING", "The string in upper case."),
    doc(
        "trim",
        &["original"],
        "STRING",
        "The string without leading and trailing whitespace.",
    ),
    doc("type", &["input"], "STRING", "The type of a relationship."),
    doc("upper", &["input"], "STRING", "The string in upper case."),
    doc(
        "valueType",
        &["input"],
        "STRING",
        "The value's type, such as `INTEGER NOT NULL`.",
    ),
    doc(
        "point.distance",
        &["from", "to"],
        "FLOAT",
        "The distance between two points in the same coordinate system (meters for geographic points).",
    ),
    doc(
        "point.withinBBox",
        &["point", "lowerLeft", "upperRight"],
        "BOOLEAN",
        "Whether a point lies within the box between two corners.",
    ),
    doc(
        "date.truncate",
        &["unit", "[input]", "[fields]"],
        "DATE",
        "A date truncated to a unit such as `'month'`.",
    ),
    doc(
        "date.realtime",
        &["[timezone]"],
        "DATE",
        "Today by the clock, which moves during the query.",
    ),
    doc(
        "date.statement",
        &["[timezone]"],
        "DATE",
        "Today at the start of the statement.",
    ),
    doc(
        "date.transaction",
        &["[timezone]"],
        "DATE",
        "Today at the start of the transaction.",
    ),
    doc(
        "datetime.truncate",
        &["unit", "[input]", "[fields]"],
        "ZONED DATETIME",
        "A date and time truncated to a unit such as `'hour'`.",
    ),
    doc(
        "datetime.fromEpoch",
        &["seconds", "nanoseconds"],
        "ZONED DATETIME",
        "The date and time a number of seconds after the epoch.",
    ),
    doc(
        "datetime.fromEpochMillis",
        &["milliseconds"],
        "ZONED DATETIME",
        "The date and time a number of milliseconds after the epoch.",
    ),
    doc(
        "datetime.realtime",
        &["[timezone]"],
        "ZONED DATETIME",
        "Now by the clock, which moves during the query.",
    ),
    doc(
        "datetime.statement",
        &["[timezone]"],
        "ZONED DATETIME",
        "Now, as at the start of the statement.",
    ),
    doc(
        "datetime.transaction",
        &["[timezone]"],
        "ZONED DATETIME",
        "Now, as at the start of the transaction.",
    ),
    doc(
        "localdatetime.truncate",
        &["unit", "[input]", "[fields]"],
        "LOCAL DATETIME",
        "A local date and time truncated to a unit.",
    ),
    doc(
        "localdatetime.realtime",
        &["[timezone]"],
        "LOCAL DATETIME",
        "Now by the clock, without a time zone.",
    ),
    doc(
        "localdatetime.statement",
        &["[timezone]"],
        "LOCAL DATETIME",
        "Now as at the start of the statement, without a time zone.",
    ),
    doc(
        "localdatetime.transaction",
        &["[timezone]"],
        "LOCAL DATETIME",
        "Now as at the start of the transaction, without a time zone.",
    ),
    doc(
        "localtime.truncate",
        &["unit", "[input]", "[fields]"],
        "LOCAL TIME",
        "A local time truncated to a unit.",
    ),
    doc(
        "localtime.realtime",
        &["[timezone]"],
        "LOCAL TIME",
        "The time by the clock, without a time zone.",
    ),
    doc(
        "localtime.statement",
        &["[timezone]"],
        "LOCAL TIME",
        "The time at the start of the statement, without a time zone.",
    ),
    doc(
        "localtime.transaction",
        &["[timezone]"],
        "LOCAL TIME",
        "The time at the start of the transaction, without a time zone.",
    ),
    doc(
        "time.truncate",
        &["unit", "[input]", "[fields]"],
        "ZONED TIME",
        "A time truncated to a unit.",
    ),
    doc("time.realtime", &["[timezone]"], "ZONED TIME", "The time by the clock."),
    doc(
        "time.statement",
        &["[timezone]"],
        "ZONED TIME",
        "The time at the start of the statement.",
    ),
    doc(
        "time.transaction",
        &["[timezone]"],
        "ZONED TIME",
        "The time at the start of the transaction.",
    ),
    doc(
        "duration.between",
        &["from", "to"],
        "DURATION",
        "The duration between two instants, in months, days and seconds.",
    ),
    doc(
        "duration.inMonths",
        &["from", "to"],
        "DURATION",
        "The duration between two instants, in whole months.",
    ),
    doc(
        "duration.inDays",
        &["from", "to"],
        "DURATION",
        "The duration between two instants, in whole days.",
    ),
    doc(
        "duration.inSeconds",
        &["from", "to"],
        "DURATION",
        "The duration between two instants, in seconds.",
    ),
    doc(
        "vector.similarity.cosine",
        &["a", "b"],
        "FLOAT",
        "The cosine similarity of two vectors, from 0 to 1.",
    ),
    doc(
        "vector.similarity.euclidean",
        &["a", "b"],
        "FLOAT",
        "The Euclidean similarity of two vectors, from 0 to 1.",
    ),
    doc(
        "db.nameFromElementId",
        &["elementId"],
        "STRING",
        "The name of the database an element id belongs to.",
    ),
];

/// A procedure the guard allows, and the columns it yields.
pub struct Procedure {
    pub doc: Doc,
    pub outputs: &'static [(&'static str, &'static str)],
}

/// The read-only procedures the guard allows (names are case-sensitive).
pub const PROCEDURES: &[Procedure] = &[
    Procedure {
        doc: doc("db.labels", &[], "label", "Every node label in the database."),
        outputs: &[("label", "STRING")],
    },
    Procedure {
        doc: doc(
            "db.relationshipTypes",
            &[],
            "relationshipType",
            "Every relationship type in the database.",
        ),
        outputs: &[("relationshipType", "STRING")],
    },
    Procedure {
        doc: doc(
            "db.propertyKeys",
            &[],
            "propertyKey",
            "Every property key in the database.",
        ),
        outputs: &[("propertyKey", "STRING")],
    },
    Procedure {
        doc: doc(
            "db.schema.visualization",
            &[],
            "nodes, relationships",
            "The schema as a graph: one node per label, one relationship per type.",
        ),
        outputs: &[("nodes", "LIST<NODE>"), ("relationships", "LIST<RELATIONSHIP>")],
    },
    Procedure {
        doc: doc(
            "db.schema.nodeTypeProperties",
            &[],
            "nodeType, nodeLabels, propertyName, propertyTypes, mandatory",
            "The properties of each combination of node labels, with their types.",
        ),
        outputs: &[
            ("nodeType", "STRING"),
            ("nodeLabels", "LIST<STRING>"),
            ("propertyName", "STRING"),
            ("propertyTypes", "LIST<STRING>"),
            ("mandatory", "BOOLEAN"),
        ],
    },
    Procedure {
        doc: doc(
            "db.schema.relTypeProperties",
            &[],
            "relType, propertyName, propertyTypes, mandatory",
            "The properties of each relationship type, with their types.",
        ),
        outputs: &[
            ("relType", "STRING"),
            ("propertyName", "STRING"),
            ("propertyTypes", "LIST<STRING>"),
            ("mandatory", "BOOLEAN"),
        ],
    },
    Procedure {
        doc: doc(
            "dbms.components",
            &[],
            "name, versions, edition",
            "The server's components, versions and edition.",
        ),
        outputs: &[("name", "STRING"), ("versions", "LIST<STRING>"), ("edition", "STRING")],
    },
];

/// The clauses a read may use, and the ones gridpnt refuses, for hover.
pub const CLAUSES: &[Doc] = &[
    doc(
        "MATCH",
        &["pattern [, ...]", "[WHERE predicate]"],
        "",
        "Finds the parts of the graph that match the patterns.",
    ),
    doc(
        "OPTIONAL MATCH",
        &["pattern [, ...]", "[WHERE predicate]"],
        "",
        "Like MATCH, but a row with nulls is kept where nothing matches.",
    ),
    doc(
        "WHERE",
        &["predicate"],
        "",
        "Keeps the rows (or matches) for which the predicate is true.",
    ),
    doc(
        "WITH",
        &[
            "[DISTINCT] expression [AS name] [, ...]",
            "[ORDER BY ...] [SKIP n] [LIMIT n] [WHERE ...]",
        ],
        "",
        "Passes rows on to the next part of the query; only the names it lists stay in scope.",
    ),
    doc(
        "RETURN",
        &[
            "[DISTINCT] expression [AS name] [, ...]",
            "[ORDER BY ...] [SKIP n] [LIMIT n]",
        ],
        "",
        "The columns the query returns.",
    ),
    doc(
        "UNWIND",
        &["list AS name"],
        "",
        "Turns a list into rows, one per element.",
    ),
    doc(
        "CALL",
        &["{ subquery } | procedure(arguments) [YIELD name [, ...]]"],
        "",
        "Runs a subquery for each row, or one of the read-only procedures gridpnt allows.",
    ),
    doc(
        "YIELD",
        &["name [AS alias] [, ...]"],
        "",
        "Picks the columns a procedure or SHOW command returns.",
    ),
    doc("ORDER BY", &["expression [ASC | DESC] [, ...]"], "", "Sorts the rows."),
    doc("SKIP", &["n"], "", "Leaves out the first n rows."),
    doc(
        "OFFSET",
        &["n"],
        "",
        "Leaves out the first n rows (another name for SKIP).",
    ),
    doc("LIMIT", &["n"], "", "Keeps at most n rows."),
    doc(
        "UNION",
        &["[ALL]"],
        "",
        "Joins the rows of two queries with the same columns; without ALL, duplicates are dropped.",
    ),
    doc(
        "SHOW",
        &[
            "DATABASES | INDEXES | CONSTRAINTS | PROCEDURES | FUNCTIONS",
            "[YIELD ...] [WHERE ...]",
        ],
        "",
        "Lists databases, indexes, constraints, procedures or functions.",
    ),
    doc(
        "EXPLAIN",
        &["query"],
        "",
        "Shows the plan of a query without running it.",
    ),
    doc(
        "CREATE",
        &["pattern"],
        "",
        "Creates nodes and relationships; gridpnt refuses it, since it writes.",
    ),
    doc(
        "MERGE",
        &["pattern"],
        "",
        "Matches a pattern or creates it; gridpnt refuses it, since it writes.",
    ),
    doc(
        "SET",
        &["item [, ...]"],
        "",
        "Sets properties and labels; gridpnt refuses it, since it writes.",
    ),
    doc(
        "DELETE",
        &["expression [, ...]"],
        "",
        "Deletes nodes and relationships; gridpnt refuses it.",
    ),
    doc(
        "REMOVE",
        &["item [, ...]"],
        "",
        "Removes properties and labels; gridpnt refuses it.",
    ),
];

/// The function or procedure called `name`; functions ignore case.
pub fn function(name: &str) -> Option<&'static Doc> {
    FUNCTIONS.iter().find(|d| d.name.eq_ignore_ascii_case(name))
}

pub fn procedure(name: &str) -> Option<&'static Procedure> {
    PROCEDURES.iter().find(|p| p.doc.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::{QueryLanguage, classify_in};

    #[test]
    fn every_documented_call_is_one_the_guard_allows() {
        for function in FUNCTIONS {
            let call = match function.name {
                "all" | "any" | "none" | "single" => format!("RETURN {}(x IN [1] WHERE x > 0)", function.name),
                "reduce" => "RETURN reduce(t = 0, x IN [1] | t + x)".to_string(),
                "shortestPath" | "allShortestPaths" => format!("MATCH (a), (b) RETURN {}((a)-[*]-(b))", function.name),
                name => format!("RETURN {name}(1)"),
            };
            let verdict = classify_in(QueryLanguage::Cypher, &call);
            assert!(verdict.allowed_read_only(), "{call}: {verdict:?}");
        }
        for procedure in PROCEDURES {
            let call = format!("CALL {}()", procedure.doc.name);
            assert!(classify_in(QueryLanguage::Cypher, &call).allowed_read_only(), "{call}");
        }
    }

    #[test]
    fn calls_the_guard_refuses_are_not_documented() {
        assert!(function("apoc.text.join").is_none());
        assert!(procedure("db.createLabel").is_none());
        assert_eq!(function("TOUPPER").unwrap().name, "toUpper");
    }
}
