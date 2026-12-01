//! MongoDB's query language as its guard allows it: command documents,
//! shell commands, and the aggregation stages that only read.

use super::Language;
use super::mql_operators::{ACCUMULATOR, EXPRESSION, SORT, VARIABLES, WINDOW_OUTPUT, expression, must, op, query};
use crate::lsp::json::schema::{Command, Inner, Key, Names, Object, Other, Shape, Text, Word};

pub use super::mql_operators::{BSON_TYPES, EXTENDED_JSON, UPDATE_OPERATORS};

pub static LANGUAGE: Language = Language {
    name: "MongoDB query",
    root: Shape::Command(&COMMANDS),
    shell: true,
    container: "collection",
    container_key: None,
    one_of: &[],
    check: |text| crate::guard::mql::parse(text).map(|_| ()).map_err(str::to_string),
};

const TEXT: Shape = Shape::Text(Text::Free);
const COLLECTION: Shape = Shape::Text(Text::Container);
const FIELD: Shape = Shape::Text(Text::Field);
const PATH: Shape = Shape::Text(Text::Inner(Inner::Path));

const fn projection() -> Shape {
    Shape::Object(&PROJECTION)
}

const fn sort() -> Shape {
    Shape::Object(&SORT)
}

static STAGE_SHAPE: Shape = Shape::Object(&STAGE);

/// A pipeline: stages, in order.
pub static PIPELINE: Shape = Shape::List(&STAGE_SHAPE);

const fn pipeline() -> Shape {
    Shape::List(&STAGE_SHAPE)
}

const DATABASE: Key = op(
    "$db",
    Shape::Text(Text::Database),
    "The database to run the command in, instead of the connection's.",
);
/// A field of the collection a stage's `from` joins.
const FOREIGN_FIELD: Shape = Shape::Text(Text::ForeignField);
const fn collation() -> Key {
    op(
        "collation",
        Shape::Object(&COLLATION_OPTIONS),
        "Language rules for comparing strings: `{\"locale\": \"fr\", \"strength\": 2}`.",
    )
}
static HINT_FORMS: [Shape; 2] = [TEXT, Shape::Object(&SORT)];

const HINT: Key = op(
    "hint",
    Shape::Either(&HINT_FORMS),
    "The index to use, by name or by its key pattern.",
);
const fn let_variables() -> Key {
    op(
        "let",
        Shape::Object(&VARIABLES),
        "Variables for the whole command, used as `$$name`.",
    )
}
const fn no_cursor() -> Key {
    op(
        "cursor",
        Shape::Object(&EMPTY_CURSOR),
        "gridpnt sets the cursor's options itself; only `{}` may be written.",
    )
}

/// The read commands, in the guard's order.
pub static COMMANDS: [Command; 8] = [
    Command {
        name: "find",
        target: COLLECTION,
        doc: "Finds the documents of a collection that match `filter`.",
        options: &[
            op(
                "filter",
                query(),
                "The documents to find; every document when left out.",
            ),
            op(
                "projection",
                projection(),
                "The fields to return (`1`) or leave out (`0`), or computed ones.",
            ),
            op("sort", sort(), "The order: fields, each `1` (ascending) or `-1`."),
            op("skip", Shape::Integer(0), "How many documents to skip first."),
            op(
                "limit",
                Shape::Integer(0),
                "The most documents to return. gridpnt's row cap still applies.",
            ),
            HINT,
            collation(),
            let_variables(),
            DATABASE,
        ],
    },
    Command {
        name: "aggregate",
        target: COLLECTION,
        doc: "Runs an aggregation pipeline over a collection.",
        options: &[
            must(
                "pipeline",
                pipeline(),
                "The stages, in order. Only stages that read are allowed.",
            ),
            no_cursor(),
            HINT,
            collation(),
            let_variables(),
            DATABASE,
        ],
    },
    Command {
        name: "count",
        target: COLLECTION,
        doc: "Counts the documents of a collection that match `query`.",
        options: &[
            op(
                "query",
                query(),
                "The documents to count; every document when left out.",
            ),
            op("skip", Shape::Integer(0), "How many documents to skip before counting."),
            op("limit", Shape::Integer(0), "The most documents to count."),
            HINT,
            collation(),
            DATABASE,
        ],
    },
    Command {
        name: "distinct",
        target: COLLECTION,
        doc: "The distinct values of one field across a collection.",
        options: &[
            must("key", FIELD, "The field whose distinct values to return."),
            op("query", query(), "Only documents that match this."),
            collation(),
            DATABASE,
        ],
    },
    Command {
        name: "listCollections",
        target: Shape::Integer(1),
        doc: "Lists the collections and views of the database. Written `{\"listCollections\": 1}`.",
        options: &[
            op(
                "filter",
                query(),
                "Only collections that match this, on `name`, `type` and `options`.",
            ),
            op("nameOnly", Shape::Boolean, "Return only names and types: faster."),
            op(
                "authorizedCollections",
                Shape::Boolean,
                "Only the collections this user may read.",
            ),
            no_cursor(),
            DATABASE,
        ],
    },
    Command {
        name: "listIndexes",
        target: COLLECTION,
        doc: "Lists the indexes of a collection.",
        options: &[no_cursor(), DATABASE],
    },
    Command {
        name: "dbStats",
        target: Shape::Integer(1),
        doc: "Storage statistics of the database. Written `{\"dbStats\": 1}`.",
        options: &[
            op(
                "scale",
                Shape::Integer(1),
                "Divide sizes by this, such as `1024` for KiB.",
            ),
            op("freeStorage", Shape::Integer(0), "`1` adds free space figures."),
            DATABASE,
        ],
    },
    Command {
        name: "collStats",
        target: COLLECTION,
        doc: "Storage statistics of a collection. Deprecated by MongoDB in favour of the `$collStats` stage.",
        options: &[
            op(
                "scale",
                Shape::Integer(1),
                "Divide sizes by this, such as `1024` for KiB.",
            ),
            DATABASE,
        ],
    },
];

static EMPTY_CURSOR: Object = Object {
    what: "an empty cursor document",
    keys: &[],
    other: None,
    single: false,
    operators: false,
};

static COLLATION_OPTIONS: Object = Object {
    what: "a collation",
    keys: &[
        must(
            "locale",
            TEXT,
            "The language, such as `\"en\"` or `\"fr\"`; `\"simple\"` compares bytes.",
        ),
        op("caseLevel", Shape::Boolean, "Compare case at strength 1 or 2."),
        op(
            "caseFirst",
            Shape::Text(Text::OneOf(&[
                Word {
                    name: "upper",
                    doc: "Upper case first.",
                },
                Word {
                    name: "lower",
                    doc: "Lower case first.",
                },
                Word {
                    name: "off",
                    doc: "The locale's own order.",
                },
            ])),
            "Which case sorts first.",
        ),
        op(
            "strength",
            Shape::Integer(1),
            "How much to tell apart: 1 base letters, 2 accents, 3 case (the default), 4, 5.",
        ),
        op(
            "numericOrdering",
            Shape::Boolean,
            "Compare digits as numbers: `\"10\"` after `\"9\"`.",
        ),
        op(
            "alternate",
            Shape::Text(Text::OneOf(&[
                Word {
                    name: "non-ignorable",
                    doc: "Spaces and punctuation count.",
                },
                Word {
                    name: "shifted",
                    doc: "Spaces and punctuation are ignored.",
                },
            ])),
            "Whether spaces and punctuation count.",
        ),
        op(
            "maxVariable",
            Shape::Text(Text::OneOf(&[
                Word {
                    name: "punct",
                    doc: "Ignore spaces and punctuation.",
                },
                Word {
                    name: "space",
                    doc: "Ignore spaces only.",
                },
            ])),
            "With `\"shifted\"`: what is ignored.",
        ),
        op(
            "backwards",
            Shape::Boolean,
            "Compare accents from the end (French dictionaries).",
        ),
        op("normalization", Shape::Boolean, "Normalise text before comparing."),
    ],
    other: None,
    single: false,
    operators: false,
};

/// A projection: fields kept (`1`), left out (`0`), or computed.
static PROJECTION: Object = Object {
    what: "a projection",
    keys: &[],
    other: Some(Other {
        names: Names::Fields,
        value: &Shape::Either(&[
            Shape::Integer(i64::MIN),
            Shape::Boolean,
            Shape::Object(&PROJECTION_OPERATORS),
            expression(),
        ]),
    }),
    single: false,
    operators: false,
};

static PROJECTION_OPERATORS: Object = Object {
    what: "a projection operator",
    keys: &[
        op(
            "$elemMatch",
            query(),
            "Return only the first item of the array that matches.",
        ),
        op(
            "$slice",
            Shape::Either(&[Shape::Integer(i64::MIN), Shape::List(&Shape::Integer(i64::MIN))]),
            "Return part of the array: `n`, `-n`, or `[skip, n]`.",
        ),
    ],
    other: None,
    single: true,
    operators: true,
};

// ---------------------------------------------------------------------------
// Shell commands
// ---------------------------------------------------------------------------

/// A shell method or constructor and what it takes.
#[derive(Debug)]
pub struct Method {
    pub name: &'static str,
    pub doc: &'static str,
    pub parameters: &'static [Parameter],
}

#[derive(Debug)]
pub struct Parameter {
    pub name: &'static str,
    pub shape: Shape,
    pub doc: &'static str,
    pub optional: bool,
}

const fn parameter(name: &'static str, shape: Shape, doc: &'static str) -> Parameter {
    Parameter {
        name,
        shape,
        doc,
        optional: false,
    }
}

const fn optional(name: &'static str, shape: Shape, doc: &'static str) -> Parameter {
    Parameter {
        name,
        shape,
        doc,
        optional: true,
    }
}

/// The methods a collection may be read with, in the guard's order.
pub static METHODS: [Method; 4] = [
    Method {
        name: "find",
        doc: "Finds the documents that match `filter`. May be followed by `.sort()`, `.projection()`, `.limit()` and `.skip()`.",
        parameters: &[
            optional(
                "filter",
                query(),
                "The documents to find; every document when left out.",
            ),
            optional(
                "projection",
                projection(),
                "The fields to return (`1`) or leave out (`0`).",
            ),
        ],
    },
    Method {
        name: "aggregate",
        doc: "Runs an aggregation pipeline. Only stages that read are allowed.",
        parameters: &[parameter("pipeline", pipeline(), "The stages, in order.")],
    },
    Method {
        name: "countDocuments",
        doc: "Counts the documents that match `filter`.",
        parameters: &[optional(
            "filter",
            query(),
            "The documents to count; every document when left out.",
        )],
    },
    Method {
        name: "distinct",
        doc: "The distinct values of one field.",
        parameters: &[
            parameter("field", FIELD, "The field whose distinct values to return."),
            optional("filter", query(), "Only documents that match this."),
        ],
    },
];

/// `db.getCollectionNames()`.
pub const COLLECTION_NAMES: Method = Method {
    name: "getCollectionNames",
    doc: "Lists the names of the database's collections.",
    parameters: &[],
};

/// What may follow `find(...)`, each once, in the guard's order.
pub static MODIFIERS: [Method; 4] = [
    Method {
        name: "sort",
        doc: "The order of the documents found.",
        parameters: &[parameter(
            "sort",
            sort(),
            "Fields, each `1` (ascending) or `-1` (descending).",
        )],
    },
    Method {
        name: "projection",
        doc: "The fields each document returns.",
        parameters: &[parameter(
            "projection",
            projection(),
            "Fields to return (`1`) or leave out (`0`).",
        )],
    },
    Method {
        name: "limit",
        doc: "The most documents to return.",
        parameters: &[parameter("limit", Shape::Integer(0), "A whole number, 0 or more.")],
    },
    Method {
        name: "skip",
        doc: "How many documents to skip first.",
        parameters: &[parameter("skip", Shape::Integer(0), "A whole number, 0 or more.")],
    },
];

/// The constructors a value may be written with, in the guard's order,
/// then `new Date`.
pub static CONSTRUCTORS: [Method; 8] = [
    Method {
        name: "ObjectId",
        doc: "An ObjectId.",
        parameters: &[parameter("hex", TEXT, "24 hex digits.")],
    },
    Method {
        name: "ISODate",
        doc: "A date.",
        parameters: &[parameter(
            "date",
            TEXT,
            "ISO 8601 text, such as `'2024-01-31T12:00:00Z'`.",
        )],
    },
    Method {
        name: "NumberLong",
        doc: "A 64-bit integer.",
        parameters: &[parameter(
            "value",
            Shape::Any,
            "A whole number, or text for large ones.",
        )],
    },
    Method {
        name: "NumberInt",
        doc: "A 32-bit integer.",
        parameters: &[parameter("value", Shape::Any, "A whole number.")],
    },
    Method {
        name: "NumberDecimal",
        doc: "A 128-bit decimal.",
        parameters: &[parameter("value", TEXT, "The number as text, so no digit is lost.")],
    },
    Method {
        name: "UUID",
        doc: "A UUID, stored as binary subtype 4.",
        parameters: &[parameter("uuid", TEXT, "`'xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx'`.")],
    },
    Method {
        name: "Timestamp",
        doc: "An internal timestamp.",
        parameters: &[
            parameter("seconds", Shape::Integer(0), "Seconds since the epoch."),
            parameter("increment", Shape::Integer(0), "The ordinal within that second."),
        ],
    },
    Method {
        name: "Date",
        doc: "A date: `new Date('...')`, read as `ISODate`.",
        parameters: &[parameter("date", TEXT, "ISO 8601 text.")],
    },
];

/// The method, modifier or constructor called `name`.
pub fn method(name: &str, modifier: bool) -> Option<&'static Method> {
    let list: &'static [Method] = if modifier { &MODIFIERS } else { &METHODS };
    list.iter()
        .chain(std::iter::once(&COLLECTION_NAMES))
        .find(|method| method.name == name)
}

pub fn constructor(name: &str) -> Option<&'static Method> {
    let name = if name == "new" { "Date" } else { name };
    CONSTRUCTORS.iter().find(|method| method.name == name)
}

/// The variables MongoDB itself defines, as `$$NAME`.
pub const SYSTEM_VARIABLES: &[Word] = &[
    Word {
        name: "NOW",
        doc: "The current date and time, the same throughout the command.",
    },
    Word {
        name: "CLUSTER_TIME",
        doc: "The current timestamp of a replica set or sharded cluster.",
    },
    Word {
        name: "ROOT",
        doc: "The document at the top of the stage.",
    },
    Word {
        name: "CURRENT",
        doc: "The document being read; `$field` is `$$CURRENT.field`.",
    },
    Word {
        name: "REMOVE",
        doc: "Leaves a field out when an expression gives it.",
    },
    Word {
        name: "DESCEND",
        doc: "`$redact`: keep the fields of this level and look further down.",
    },
    Word {
        name: "PRUNE",
        doc: "`$redact`: leave this level out.",
    },
    Word {
        name: "KEEP",
        doc: "`$redact`: keep this level and all below it.",
    },
    Word {
        name: "SEARCH_META",
        doc: "Atlas Search: metadata of the search.",
    },
    Word {
        name: "USER_ROLES",
        doc: "The roles of the user running the command.",
    },
];

// ---------------------------------------------------------------------------
// Pipeline stages
// ---------------------------------------------------------------------------

static UNWIND_FORMS: [Shape; 2] = [PATH, Shape::Object(&UNWIND)];
static UNION_WITH_FORMS: [Shape; 2] = [COLLECTION, Shape::Object(&UNION_WITH)];

/// A pipeline stage: exactly one of the stages that read.
pub static STAGE: Object = Object {
    what: "a pipeline stage",
    keys: &[
        op("$match", query(), "Keeps the documents that match a query filter."),
        op("$project", projection(), "Keeps (`1`), drops (`0`) or computes fields."),
        op(
            "$addFields",
            Shape::Object(&NEW_FIELDS),
            "Adds fields computed by expressions, keeping the others.",
        ),
        op(
            "$set",
            Shape::Object(&NEW_FIELDS),
            "Sets fields computed by expressions, keeping the others (the same as `$addFields`).",
        ),
        op(
            "$unset",
            Shape::Either(&[FIELD, Shape::List(&FIELD)]),
            "Leaves out one field, or a list of them.",
        ),
        op(
            "$group",
            Shape::Object(&GROUP),
            "Groups documents by `_id` and computes accumulators over each group.",
        ),
        op("$sort", sort(), "Orders the documents: fields, each `1` or `-1`."),
        op("$limit", Shape::Integer(1), "Passes on at most this many documents."),
        op("$skip", Shape::Integer(0), "Skips this many documents."),
        op(
            "$unwind",
            Shape::Either(&UNWIND_FORMS),
            "One document per item of an array field: `\"$tags\"`.",
        ),
        op(
            "$graphLookup",
            Shape::Object(&GRAPH_LOOKUP),
            "Follows references through a collection, recursively, into an array field.",
        ),
        op(
            "$bucket",
            Shape::Object(&BUCKET),
            "Groups documents into buckets between `boundaries`.",
        ),
        op(
            "$bucketAuto",
            Shape::Object(&BUCKET_AUTO),
            "Groups documents into a number of evenly filled buckets.",
        ),
        op(
            "$count",
            TEXT,
            "One document with the number of documents, under this field name.",
        ),
        op(
            "$sortByCount",
            expression(),
            "Groups by an expression and counts each group, largest first.",
        ),
        op("$sample", Shape::Object(&SAMPLE), "Picks `size` documents at random."),
        op(
            "$replaceRoot",
            Shape::Object(&REPLACE_ROOT),
            "Replaces each document with `newRoot`.",
        ),
        op(
            "$replaceWith",
            expression(),
            "Replaces each document with this one (the same as `$replaceRoot`).",
        ),
        op(
            "$densify",
            Shape::Object(&DENSIFY),
            "Adds documents to fill gaps in a series of numbers or dates.",
        ),
        op("$fill", Shape::Object(&FILL), "Fills null and missing field values."),
        op(
            "$setWindowFields",
            Shape::Object(&WINDOW_FIELDS),
            "Computes fields over windows of neighbouring documents, such as running totals.",
        ),
        op(
            "$geoNear",
            Shape::Object(&GEO_NEAR),
            "Documents nearest a point, nearest first, with their distance. Must come first.",
        ),
        op(
            "$redact",
            expression(),
            "Keeps or prunes parts of documents by an expression giving `$$DESCEND`, `$$PRUNE` or `$$KEEP`.",
        ),
        op(
            "$facet",
            Shape::Object(&FACETS),
            "Runs several pipelines over the same documents, each into a field.",
        ),
        op(
            "$lookup",
            Shape::Object(&LOOKUP),
            "Joins documents of another collection into an array field (`as`).",
        ),
        op(
            "$unionWith",
            Shape::Either(&UNION_WITH_FORMS),
            "Adds the documents of another collection, optionally through a pipeline.",
        ),
    ],
    other: None,
    single: true,
    operators: true,
};

static NEW_FIELDS: Object = Object {
    what: "new fields",
    keys: &[],
    other: Some(Other {
        names: Names::Fields,
        value: &EXPRESSION,
    }),
    single: false,
    operators: false,
};

static GROUP: Object = Object {
    what: "a `$group`",
    keys: &[must(
        "_id",
        expression(),
        "What to group by: `\"$field\"`, an object of fields, or `null` for one group.",
    )],
    other: Some(Other {
        names: Names::Free,
        value: &Shape::Object(&ACCUMULATOR),
    }),
    single: false,
    operators: false,
};

static OUTPUT: Object = Object {
    what: "output fields",
    keys: &[],
    other: Some(Other {
        names: Names::Free,
        value: &Shape::Object(&ACCUMULATOR),
    }),
    single: false,
    operators: false,
};

static UNWIND: Object = Object {
    what: "`$unwind`'s options",
    keys: &[
        must("path", PATH, "The array field, as `\"$field\"`."),
        op("includeArrayIndex", TEXT, "A new field to hold each item's position."),
        op(
            "preserveNullAndEmptyArrays",
            Shape::Boolean,
            "Keep documents whose array is missing, null or empty.",
        ),
    ],
    other: None,
    single: false,
    operators: false,
};

static GRAPH_LOOKUP: Object = Object {
    what: "`$graphLookup`'s options",
    keys: &[
        must("from", COLLECTION, "The collection to search."),
        must(
            "startWith",
            expression(),
            "Where to start: an expression such as `\"$reportsTo\"`.",
        ),
        must(
            "connectFromField",
            FOREIGN_FIELD,
            "The field of a found document to follow.",
        ),
        must("connectToField", FOREIGN_FIELD, "The field it is matched against."),
        must("as", TEXT, "The new array field for what is found."),
        op("maxDepth", Shape::Integer(0), "How many steps to follow at most."),
        op("depthField", TEXT, "A field to hold each found document's depth."),
        op(
            "restrictSearchWithMatch",
            query(),
            "Only follow documents that match this filter.",
        ),
    ],
    other: None,
    single: false,
    operators: false,
};

static BUCKET: Object = Object {
    what: "`$bucket`'s options",
    keys: &[
        must("groupBy", expression(), "What to bucket by, such as `\"$price\"`."),
        must(
            "boundaries",
            Shape::List(&Shape::Any),
            "The bucket edges, ascending: each bucket includes its lower edge.",
        ),
        op("default", Shape::Any, "The bucket for values outside the boundaries."),
        op(
            "output",
            Shape::Object(&OUTPUT),
            "Fields of each bucket, by accumulators; a `count` when left out.",
        ),
    ],
    other: None,
    single: false,
    operators: false,
};

static BUCKET_AUTO: Object = Object {
    what: "`$bucketAuto`'s options",
    keys: &[
        must("groupBy", expression(), "What to bucket by."),
        must("buckets", Shape::Integer(1), "How many buckets."),
        op(
            "output",
            Shape::Object(&OUTPUT),
            "Fields of each bucket, by accumulators.",
        ),
        op(
            "granularity",
            Shape::Text(Text::OneOf(&[
                Word {
                    name: "R5",
                    doc: "Renard series R5.",
                },
                Word {
                    name: "R10",
                    doc: "Renard series R10.",
                },
                Word {
                    name: "R20",
                    doc: "Renard series R20.",
                },
                Word {
                    name: "R40",
                    doc: "Renard series R40.",
                },
                Word {
                    name: "R80",
                    doc: "Renard series R80.",
                },
                Word {
                    name: "1-2-5",
                    doc: "1, 2, 5, 10, 20, 50, ...",
                },
                Word {
                    name: "E6",
                    doc: "E-series E6.",
                },
                Word {
                    name: "E12",
                    doc: "E-series E12.",
                },
                Word {
                    name: "E24",
                    doc: "E-series E24.",
                },
                Word {
                    name: "E48",
                    doc: "E-series E48.",
                },
                Word {
                    name: "E96",
                    doc: "E-series E96.",
                },
                Word {
                    name: "E192",
                    doc: "E-series E192.",
                },
                Word {
                    name: "POWERSOF2",
                    doc: "Powers of two.",
                },
            ])),
            "Round bucket edges to a preferred number series.",
        ),
    ],
    other: None,
    single: false,
    operators: false,
};

static SAMPLE: Object = Object {
    what: "`$sample`'s options",
    keys: &[must("size", Shape::Integer(0), "How many documents to pick.")],
    other: None,
    single: false,
    operators: false,
};

static REPLACE_ROOT: Object = Object {
    what: "`$replaceRoot`'s options",
    keys: &[must("newRoot", expression(), "The document that replaces each one.")],
    other: None,
    single: false,
    operators: false,
};

static DENSIFY: Object = Object {
    what: "`$densify`'s options",
    keys: &[
        must("field", FIELD, "The number or date field to fill gaps in."),
        op(
            "partitionByFields",
            Shape::List(&FIELD),
            "Fill each group of these fields on its own.",
        ),
        must("range", Shape::Object(&DENSIFY_RANGE), "The step, unit and bounds."),
    ],
    other: None,
    single: false,
    operators: false,
};

static DENSIFY_RANGE: Object = Object {
    what: "`$densify`'s range",
    keys: &[
        must("step", Shape::Number, "The gap between values."),
        op(
            "unit",
            Shape::Text(Text::OneOf(&[
                Word {
                    name: "millisecond",
                    doc: "Milliseconds.",
                },
                Word {
                    name: "second",
                    doc: "Seconds.",
                },
                Word {
                    name: "minute",
                    doc: "Minutes.",
                },
                Word {
                    name: "hour",
                    doc: "Hours.",
                },
                Word {
                    name: "day",
                    doc: "Days.",
                },
                Word {
                    name: "week",
                    doc: "Weeks.",
                },
                Word {
                    name: "month",
                    doc: "Months.",
                },
                Word {
                    name: "quarter",
                    doc: "Quarters.",
                },
                Word {
                    name: "year",
                    doc: "Years.",
                },
            ])),
            "For dates: the unit of `step`.",
        ),
        must(
            "bounds",
            Shape::Either(&[
                Shape::Text(Text::OneOf(&[
                    Word {
                        name: "full",
                        doc: "From the smallest value to the largest, across partitions.",
                    },
                    Word {
                        name: "partition",
                        doc: "From the smallest to the largest in each partition.",
                    },
                ])),
                Shape::List(&Shape::Any),
            ]),
            "`\"full\"`, `\"partition\"`, or `[lower, upper]`.",
        ),
    ],
    other: None,
    single: false,
    operators: false,
};

static FILL: Object = Object {
    what: "`$fill`'s options",
    keys: &[
        op(
            "partitionBy",
            expression(),
            "Fill each group of this expression on its own.",
        ),
        op(
            "partitionByFields",
            Shape::List(&FIELD),
            "Fill each group of these fields on its own.",
        ),
        op("sortBy", sort(), "The order, for `linear` and `locf`."),
        must("output", Shape::Object(&FILL_OUTPUT), "The fields to fill, and how."),
    ],
    other: None,
    single: false,
    operators: false,
};

static FILL_OUTPUT: Object = Object {
    what: "fields to fill",
    keys: &[],
    other: Some(Other {
        names: Names::Fields,
        value: &Shape::Object(&FILL_METHOD),
    }),
    single: false,
    operators: false,
};

static FILL_METHOD: Object = Object {
    what: "how to fill a field",
    keys: &[
        op("value", expression(), "Fill with this value."),
        op(
            "method",
            Shape::Text(Text::OneOf(&[
                Word {
                    name: "linear",
                    doc: "Interpolate between the values around the gap.",
                },
                Word {
                    name: "locf",
                    doc: "Carry the last value forward.",
                },
            ])),
            "Fill by `\"linear\"` interpolation or the last value (`\"locf\"`).",
        ),
    ],
    other: None,
    single: true,
    operators: false,
};

static WINDOW_FIELDS: Object = Object {
    what: "`$setWindowFields`'s options",
    keys: &[
        op(
            "partitionBy",
            expression(),
            "Compute each group of this expression on its own.",
        ),
        op("sortBy", sort(), "The order windows follow."),
        must(
            "output",
            Shape::Object(&WINDOW_OUTPUTS),
            "The fields to compute, each an operator and its `window`.",
        ),
    ],
    other: None,
    single: false,
    operators: false,
};

static WINDOW_OUTPUTS: Object = Object {
    what: "window outputs",
    keys: &[],
    other: Some(Other {
        names: Names::Free,
        value: &Shape::Object(&WINDOW_OUTPUT),
    }),
    single: false,
    operators: false,
};

static GEO_NEAR: Object = Object {
    what: "`$geoNear`'s options",
    keys: &[
        must("near", Shape::Any, "The point: GeoJSON or `[x, y]`."),
        must("distanceField", TEXT, "A new field for each document's distance."),
        op("spherical", Shape::Boolean, "Measure on a sphere."),
        op("maxDistance", Shape::Number, "The farthest a document may be."),
        op("minDistance", Shape::Number, "The nearest a document may be."),
        op("query", query(), "Only documents that also match this filter."),
        op("includeLocs", TEXT, "A new field for the location that matched."),
        op("distanceMultiplier", Shape::Number, "Multiply distances by this."),
        op("key", FIELD, "The geospatial index's field, when there are several."),
    ],
    other: None,
    single: false,
    operators: false,
};

static FACETS: Object = Object {
    what: "facets",
    keys: &[],
    other: Some(Other {
        names: Names::Free,
        value: &PIPELINE,
    }),
    single: false,
    operators: false,
};

static LOOKUP: Object = Object {
    what: "`$lookup`'s options",
    keys: &[
        op("from", COLLECTION, "The collection to join."),
        op("localField", FIELD, "The field of these documents to match."),
        op(
            "foreignField",
            FOREIGN_FIELD,
            "The field of the joined documents it must equal.",
        ),
        must("as", TEXT, "The new array field for the joined documents."),
        op(
            "let",
            Shape::Object(&VARIABLES),
            "Variables from these documents for `pipeline`, used as `$$name`.",
        ),
        op(
            "pipeline",
            pipeline(),
            "Stages run on the joined collection; they read `let`'s variables.",
        ),
    ],
    other: None,
    single: false,
    operators: false,
};

static UNION_WITH: Object = Object {
    what: "`$unionWith`'s options",
    keys: &[
        must("coll", COLLECTION, "The collection whose documents to add."),
        op("pipeline", pipeline(), "Stages run on that collection first."),
    ],
    other: None,
    single: false,
    operators: false,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::mql;

    #[test]
    fn commands_options_and_stages_are_exactly_those_the_guard_allows() {
        let commands: Vec<&str> = COMMANDS.iter().map(|c| c.name).collect();
        let allowed: Vec<&str> = mql::COMMANDS.iter().map(|(name, _)| *name).collect();
        assert_eq!(commands, allowed);
        for (command, (_, options)) in COMMANDS.iter().zip(mql::COMMANDS) {
            let mut written: Vec<&str> = command
                .options
                .iter()
                .map(|k| k.name)
                .filter(|name| *name != mql::DATABASE_KEY)
                .collect();
            let mut allowed = options.to_vec();
            written.sort_unstable();
            allowed.sort_unstable();
            assert_eq!(written, allowed, "{}", command.name);
            assert!(command.options.iter().any(|k| k.name == mql::DATABASE_KEY));
        }
        let stages: Vec<&str> = STAGE.keys.iter().map(|k| k.name).collect();
        assert_eq!(stages, mql::STAGES);
        let methods: Vec<&str> = METHODS.iter().map(|m| m.name).collect();
        assert_eq!(methods, mql::SHELL_METHODS);
        assert_eq!(COLLECTION_NAMES.name, mql::COLLECTION_NAMES);
        let modifiers: Vec<&str> = MODIFIERS.iter().map(|m| m.name).collect();
        assert_eq!(modifiers, mql::FIND_MODIFIERS);
        let constructors: Vec<&str> = CONSTRUCTORS.iter().map(|m| m.name).filter(|n| *n != "Date").collect();
        assert_eq!(constructors, mql::literals::HELPERS);
    }
}
