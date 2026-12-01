//! MongoDB's operators: in a query filter, in an aggregation expression, in
//! `$group` and in `$setWindowFields`. The guard refuses a few operators
//! wherever they stand (JavaScript, output, internals); none of those is
//! listed here, and the parity test checks it.

use crate::lsp::json::schema::{Inner, Key, Names, Object, Other, Shape, Text, Word};

pub(super) const fn op(name: &'static str, value: Shape, doc: &'static str) -> Key {
    Key {
        name,
        value,
        doc,
        required: false,
    }
}

pub(super) const fn must(name: &'static str, value: Shape, doc: &'static str) -> Key {
    Key {
        name,
        value,
        doc,
        required: true,
    }
}

const fn word(name: &'static str, doc: &'static str) -> Word {
    Word { name, doc }
}

const TEXT: Shape = Shape::Text(Text::Free);

// ---------------------------------------------------------------------------
// Query filters
// ---------------------------------------------------------------------------

/// A query filter: conditions on fields, and the operators that join them.
pub static QUERY: Object = Object {
    what: "a query filter",
    keys: &[
        op("$and", queries(), "Matches when every filter in the list matches."),
        op(
            "$or",
            queries(),
            "Matches when at least one filter in the list matches.",
        ),
        op("$nor", queries(), "Matches when no filter in the list matches."),
        op(
            "$expr",
            expression(),
            "Matches when an aggregation expression is true, so fields can be compared with each other.",
        ),
        op(
            "$text",
            Shape::Object(&TEXT_SEARCH),
            "A text search on the collection's text index.",
        ),
        op(
            "$jsonSchema",
            Shape::Any,
            "Matches documents valid against a JSON Schema.",
        ),
        op("$comment", TEXT, "A comment kept with the query in logs and profiles."),
        op(
            "$sampleRate",
            Shape::Number,
            "Matches a random share of documents: a number from 0 to 1.",
        ),
    ],
    other: Some(Other {
        names: Names::Fields,
        value: &CONDITION,
    }),
    single: false,
    operators: true,
};

pub static QUERY_SHAPE: Shape = Shape::Object(&QUERY);

/// A query filter, written where a value is needed.
pub const fn query() -> Shape {
    Shape::Object(&QUERY)
}

const fn queries() -> Shape {
    Shape::List(&QUERY_SHAPE)
}

/// What a field must be: a value it equals, or operators.
pub static CONDITION: Shape = Shape::Either(&CONDITION_OPTIONS);
static CONDITION_OPTIONS: [Shape; 2] = [Shape::Object(&FIELD_OPERATORS), Shape::Any];

const fn condition() -> Shape {
    Shape::Either(&CONDITION_OPTIONS)
}

static ELEM_MATCH: [Shape; 2] = [Shape::Object(&QUERY), Shape::Either(&CONDITION_OPTIONS)];
static GEO_OR_POINT: [Shape; 2] = [Shape::Object(&GEO), Shape::Any];

static TEXT_SEARCH: Object = Object {
    what: "a text search",
    keys: &[
        must(
            "$search",
            TEXT,
            "The words to search for; quoted phrases and `-negations` work.",
        ),
        op("$language", TEXT, "The language for stop words and stemming."),
        op("$caseSensitive", Shape::Boolean, "Match case exactly."),
        op(
            "$diacriticSensitive",
            Shape::Boolean,
            "Tell accented letters from plain ones.",
        ),
    ],
    other: None,
    single: false,
    operators: true,
};

/// Operators on one field.
static FIELD_OPERATORS: Object = Object {
    what: "a field condition",
    keys: &[
        op("$eq", Shape::Any, "The field equals this value."),
        op(
            "$ne",
            Shape::Any,
            "The field does not equal this value (or is missing).",
        ),
        op("$gt", Shape::Any, "The field is greater than this value."),
        op("$gte", Shape::Any, "The field is greater than or equal to this value."),
        op("$lt", Shape::Any, "The field is less than this value."),
        op("$lte", Shape::Any, "The field is less than or equal to this value."),
        op("$in", ANY_LIST, "The field equals one of the values in the list."),
        op("$nin", ANY_LIST, "The field equals none of the values in the list."),
        op(
            "$exists",
            Shape::Boolean,
            "`true`: the field is present; `false`: it is missing.",
        ),
        op(
            "$type",
            Shape::Either(&[Shape::Text(Text::OneOf(BSON_TYPES)), Shape::Integer(i64::MIN), ANY_LIST]),
            "The field's BSON type is this one: a name such as `\"string\"` or a number.",
        ),
        op("$regex", TEXT, "The field matches this regular expression (PCRE)."),
        op(
            "$options",
            TEXT,
            "Flags for `$regex`: `i` case-insensitive, `m` multi-line, `x` extended, `s` dot matches newlines.",
        ),
        op("$not", condition(), "The field does not meet this condition."),
        op(
            "$elemMatch",
            Shape::Either(&ELEM_MATCH),
            "The field is an array with at least one item meeting every condition given.",
        ),
        op(
            "$size",
            Shape::Integer(0),
            "The field is an array of exactly this many items.",
        ),
        op(
            "$all",
            ANY_LIST,
            "The field is an array holding every value in the list.",
        ),
        op(
            "$mod",
            Shape::Tuple(&[Shape::Number, Shape::Number]),
            "`[divisor, remainder]`: the field divided by the divisor leaves the remainder.",
        ),
        op("$bitsAllClear", Shape::Any, "Every one of these bit positions is 0."),
        op("$bitsAllSet", Shape::Any, "Every one of these bit positions is 1."),
        op("$bitsAnyClear", Shape::Any, "At least one of these bit positions is 0."),
        op("$bitsAnySet", Shape::Any, "At least one of these bit positions is 1."),
        op(
            "$geoWithin",
            Shape::Object(&GEO),
            "The field's location lies within a shape: `$geometry`, `$box`, `$polygon`, `$center` or `$centerSphere`.",
        ),
        op(
            "$geoIntersects",
            Shape::Object(&GEO),
            "The field's shape intersects a GeoJSON `$geometry`.",
        ),
        op(
            "$near",
            Shape::Either(&GEO_OR_POINT),
            "Locations nearest a point, nearest first. Needs a geospatial index.",
        ),
        op(
            "$nearSphere",
            Shape::Either(&GEO_OR_POINT),
            "Locations nearest a point on a sphere, nearest first.",
        ),
        op(
            "$maxDistance",
            Shape::Number,
            "With `$near`: the farthest a match may be.",
        ),
        op(
            "$minDistance",
            Shape::Number,
            "With `$near`: the nearest a match may be.",
        ),
        op("$comment", TEXT, "A comment kept with the query in logs and profiles."),
        EJSON_OID,
        EJSON_DATE,
        EJSON_INT,
        EJSON_LONG,
        EJSON_DOUBLE,
        EJSON_DECIMAL,
        EJSON_TIMESTAMP,
        EJSON_REGEX,
        EJSON_BINARY,
        EJSON_MIN_KEY,
        EJSON_MAX_KEY,
        EJSON_UNDEFINED,
        EJSON_SYMBOL,
        EJSON_DB_POINTER,
        EJSON_UUID,
    ],
    other: Some(Other {
        names: Names::Free,
        value: &CONDITION,
    }),
    single: false,
    operators: true,
};

const ANY_LIST: Shape = Shape::List(&Shape::Any);

static GEO: Object = Object {
    what: "a geospatial shape",
    keys: &[
        op(
            "$geometry",
            Shape::Any,
            "A GeoJSON shape: `{\"type\": \"Point\", \"coordinates\": [lng, lat]}`.",
        ),
        op(
            "$box",
            Shape::Any,
            "A rectangle: `[[x1, y1], [x2, y2]]` (flat coordinates).",
        ),
        op(
            "$polygon",
            Shape::Any,
            "A polygon: a list of `[x, y]` points (flat coordinates).",
        ),
        op(
            "$center",
            Shape::Any,
            "A circle: `[[x, y], radius]` (flat coordinates).",
        ),
        op(
            "$centerSphere",
            Shape::Any,
            "A circle on a sphere: `[[lng, lat], radius in radians]`.",
        ),
        op("$maxDistance", Shape::Number, "The farthest a match may be."),
        op("$minDistance", Shape::Number, "The nearest a match may be."),
    ],
    other: None,
    single: false,
    operators: true,
};

/// The type names `$type` and `$convert` take.
pub const BSON_TYPES: &[Word] = &[
    word("double", "A 64-bit floating point number."),
    word("string", "A UTF-8 string."),
    word("object", "An embedded document."),
    word("array", "An array."),
    word("binData", "Binary data."),
    word("objectId", "An ObjectId."),
    word("bool", "`true` or `false`."),
    word("date", "A date."),
    word("null", "`null`."),
    word("regex", "A regular expression."),
    word("javascript", "JavaScript code."),
    word("int", "A 32-bit integer."),
    word("timestamp", "An internal timestamp."),
    word("long", "A 64-bit integer."),
    word("decimal", "A 128-bit decimal."),
    word("minKey", "The value below every other."),
    word("maxKey", "The value above every other."),
    word("number", "Any number: double, int, long or decimal."),
];

// ---------------------------------------------------------------------------
// Extended JSON
// ---------------------------------------------------------------------------

const EJSON_OID: Key = op("$oid", TEXT, "Extended JSON: an ObjectId, as 24 hex digits.");
const EJSON_DATE: Key = op(
    "$date",
    Shape::Any,
    "Extended JSON: a date, as ISO 8601 text or `{\"$numberLong\": \"<ms>\"}`.",
);
const EJSON_INT: Key = op("$numberInt", TEXT, "Extended JSON: a 32-bit integer, as text.");
const EJSON_LONG: Key = op("$numberLong", TEXT, "Extended JSON: a 64-bit integer, as text.");
const EJSON_DOUBLE: Key = op("$numberDouble", TEXT, "Extended JSON: a double, as text.");
const EJSON_DECIMAL: Key = op("$numberDecimal", TEXT, "Extended JSON: a 128-bit decimal, as text.");
const EJSON_TIMESTAMP: Key = op(
    "$timestamp",
    Shape::Any,
    "Extended JSON: an internal timestamp, `{\"t\": <seconds>, \"i\": <increment>}`.",
);
const EJSON_REGEX: Key = op(
    "$regularExpression",
    Shape::Any,
    "Extended JSON: a regular expression, `{\"pattern\": \"...\", \"options\": \"i\"}`.",
);
const EJSON_BINARY: Key = op(
    "$binary",
    Shape::Any,
    "Extended JSON: binary data, `{\"base64\": \"...\", \"subType\": \"00\"}`.",
);
const EJSON_MIN_KEY: Key = op(
    "$minKey",
    Shape::Integer(1),
    "Extended JSON: MinKey, written `{\"$minKey\": 1}`.",
);
const EJSON_MAX_KEY: Key = op(
    "$maxKey",
    Shape::Integer(1),
    "Extended JSON: MaxKey, written `{\"$maxKey\": 1}`.",
);
const EJSON_UNDEFINED: Key = op(
    "$undefined",
    Shape::Boolean,
    "Extended JSON: the deprecated undefined value, `{\"$undefined\": true}`.",
);
const EJSON_SYMBOL: Key = op("$symbol", TEXT, "Extended JSON: the deprecated symbol type.");
const EJSON_DB_POINTER: Key = op(
    "$dbPointer",
    Shape::Any,
    "Extended JSON: the deprecated DBPointer, `{\"$ref\": \"...\", \"$id\": {\"$oid\": \"...\"}}`.",
);
const EJSON_UUID: Key = op("$uuid", TEXT, "Extended JSON: a UUID, as `xxxxxxxx-xxxx-...` text.");

/// The Extended JSON wrappers, in the guard's order.
pub const EXTENDED_JSON: [&Key; 15] = [
    &EJSON_OID,
    &EJSON_DATE,
    &EJSON_INT,
    &EJSON_LONG,
    &EJSON_DOUBLE,
    &EJSON_DECIMAL,
    &EJSON_TIMESTAMP,
    &EJSON_REGEX,
    &EJSON_BINARY,
    &EJSON_MIN_KEY,
    &EJSON_MAX_KEY,
    &EJSON_UNDEFINED,
    &EJSON_SYMBOL,
    &EJSON_DB_POINTER,
    &EJSON_UUID,
];

// ---------------------------------------------------------------------------
// Aggregation expressions
// ---------------------------------------------------------------------------

/// An aggregation expression: `"$field"`, `"$$variable"`, a literal, an
/// operator object, or a list of expressions.
pub static EXPRESSION: Shape = Shape::Either(&EXPRESSION_OPTIONS);
static EXPRESSION_OPTIONS: [Shape; 6] = [
    Shape::Text(Text::Inner(Inner::Path)),
    Shape::Number,
    Shape::Boolean,
    Shape::Null,
    Shape::Object(&EXPRESSION_OBJECT),
    Shape::List(&EXPRESSION),
];

/// An expression, written where a value is needed.
pub const fn expression() -> Shape {
    Shape::Either(&EXPRESSION_OPTIONS)
}

/// A list of expressions.
pub const fn expressions() -> Shape {
    Shape::List(&EXPRESSION)
}

/// An expression's operators. Other keys make an object literal whose
/// values are expressions.
pub static EXPRESSION_OBJECT: Object = Object {
    what: "an expression",
    keys: &[
        // Arithmetic.
        op("$abs", expression(), "The absolute value of a number."),
        op("$add", expressions(), "Adds numbers, or milliseconds to a date."),
        op("$ceil", expression(), "The smallest integer not less than a number."),
        op("$divide", expressions(), "`[a, b]`: a divided by b."),
        op("$exp", expression(), "e raised to a power."),
        op("$floor", expression(), "The largest integer not greater than a number."),
        op("$ln", expression(), "The natural logarithm."),
        op("$log", expressions(), "`[number, base]`: the logarithm in that base."),
        op("$log10", expression(), "The base-10 logarithm."),
        op("$mod", expressions(), "`[a, b]`: the remainder of a divided by b."),
        op("$multiply", expressions(), "Multiplies numbers."),
        op(
            "$pow",
            expressions(),
            "`[number, exponent]`: a number raised to a power.",
        ),
        op("$round", expressions(), "`[number, place]`: rounds to a decimal place."),
        op("$sqrt", expression(), "The square root."),
        op(
            "$subtract",
            expressions(),
            "`[a, b]`: a minus b; dates give milliseconds.",
        ),
        op(
            "$trunc",
            expressions(),
            "`[number, place]`: truncates to a decimal place.",
        ),
        // Arrays.
        op(
            "$arrayElemAt",
            expressions(),
            "`[array, index]`: the item at an index; negative counts from the end.",
        ),
        op(
            "$arrayToObject",
            expression(),
            "Turns `[[k, v], ...]` or `[{k, v}, ...]` into an object.",
        ),
        op("$concatArrays", expressions(), "Joins arrays into one."),
        op(
            "$filter",
            Shape::Object(&FILTER_ARGS),
            "The items of an array for which `cond` is true; `as` names the item (`$$this` by default).",
        ),
        op(
            "$first",
            expression(),
            "The first item of an array (in `$group`, of the group).",
        ),
        op(
            "$firstN",
            Shape::Object(&N_ARGS),
            "The first `n` items of `input` (in `$group`, of the group).",
        ),
        op(
            "$in",
            expressions(),
            "`[value, array]`: whether the array holds the value.",
        ),
        op(
            "$indexOfArray",
            expressions(),
            "`[array, value, start, end]`: where the value first appears, or -1.",
        ),
        op("$isArray", expression(), "Whether the value is an array."),
        op(
            "$last",
            expression(),
            "The last item of an array (in `$group`, of the group).",
        ),
        op(
            "$lastN",
            Shape::Object(&N_ARGS),
            "The last `n` items of `input` (in `$group`, of the group).",
        ),
        op(
            "$map",
            Shape::Object(&MAP_ARGS),
            "Applies `in` to every item of `input`; `as` names the item (`$$this` by default).",
        ),
        op(
            "$maxN",
            Shape::Object(&N_ARGS),
            "The `n` largest items of `input` (in `$group`, of the group).",
        ),
        op(
            "$minN",
            Shape::Object(&N_ARGS),
            "The `n` smallest items of `input` (in `$group`, of the group).",
        ),
        op("$objectToArray", expression(), "Turns an object into `[{k, v}, ...]`."),
        op("$range", expressions(), "`[start, end, step]`: a list of integers."),
        op(
            "$reduce",
            Shape::Object(&REDUCE_ARGS),
            "Folds an array: `in` combines `$$value` (starting at `initialValue`) with each `$$this`.",
        ),
        op("$reverseArray", expression(), "The array's items in reverse order."),
        op("$size", expression(), "The number of items in an array."),
        op(
            "$slice",
            expressions(),
            "`[array, n]` or `[array, position, n]`: part of an array.",
        ),
        op(
            "$sortArray",
            Shape::Object(&SORT_ARRAY_ARGS),
            "The items of `input` sorted by `sortBy`.",
        ),
        op(
            "$zip",
            Shape::Object(&ZIP_ARGS),
            "Transposes arrays: the first items together, then the second, ...",
        ),
        // Booleans.
        op("$and", expressions(), "True when every expression is true."),
        op("$not", expressions(), "True when the expression is false."),
        op("$or", expressions(), "True when at least one expression is true."),
        // Comparisons.
        op(
            "$cmp",
            expressions(),
            "`[a, b]`: -1, 0 or 1 as a is less than, equal to or greater than b.",
        ),
        op("$eq", expressions(), "`[a, b]`: whether a equals b."),
        op("$gt", expressions(), "`[a, b]`: whether a is greater than b."),
        op(
            "$gte",
            expressions(),
            "`[a, b]`: whether a is greater than or equal to b.",
        ),
        op("$lt", expressions(), "`[a, b]`: whether a is less than b."),
        op("$lte", expressions(), "`[a, b]`: whether a is less than or equal to b."),
        op("$ne", expressions(), "`[a, b]`: whether a differs from b."),
        // Conditions.
        op(
            "$cond",
            Shape::Either(&COND_FORMS),
            "`{if, then, else}` or `[if, then, else]`: one of two values.",
        ),
        op(
            "$ifNull",
            expressions(),
            "`[a, ..., fallback]`: the first value that is not null or missing.",
        ),
        op(
            "$switch",
            Shape::Object(&SWITCH_ARGS),
            "The `then` of the first branch whose `case` is true, else `default`.",
        ),
        // Dates.
        op(
            "$dateAdd",
            Shape::Object(&DATE_ADD_ARGS),
            "Adds `amount` `unit`s to `startDate`.",
        ),
        op(
            "$dateDiff",
            Shape::Object(&DATE_DIFF_ARGS),
            "How many `unit`s lie between `startDate` and `endDate`.",
        ),
        op(
            "$dateFromParts",
            Shape::Object(&DATE_PARTS_ARGS),
            "A date from its parts: `year`, `month`, `day`, `hour`, ...",
        ),
        op(
            "$dateFromString",
            Shape::Object(&DATE_FROM_STRING_ARGS),
            "A date read from `dateString`, by `format`.",
        ),
        op(
            "$dateSubtract",
            Shape::Object(&DATE_ADD_ARGS),
            "Subtracts `amount` `unit`s from `startDate`.",
        ),
        op(
            "$dateToParts",
            Shape::Object(&DATE_TO_PARTS_ARGS),
            "A date's parts, as an object.",
        ),
        op(
            "$dateToString",
            Shape::Object(&DATE_TO_STRING_ARGS),
            "A date written by `format`, such as `\"%Y-%m-%d\"`.",
        ),
        op(
            "$dateTrunc",
            Shape::Object(&DATE_TRUNC_ARGS),
            "A date cut down to the start of its `unit`.",
        ),
        op("$dayOfMonth", expression(), "The day of the month, 1 to 31."),
        op("$dayOfWeek", expression(), "The day of the week, 1 (Sunday) to 7."),
        op("$dayOfYear", expression(), "The day of the year, 1 to 366."),
        op("$hour", expression(), "The hour, 0 to 23."),
        op(
            "$isoDayOfWeek",
            expression(),
            "The ISO day of the week, 1 (Monday) to 7.",
        ),
        op("$isoWeek", expression(), "The ISO week number, 1 to 53."),
        op("$isoWeekYear", expression(), "The ISO week-numbering year."),
        op("$millisecond", expression(), "The millisecond, 0 to 999."),
        op("$minute", expression(), "The minute, 0 to 59."),
        op("$month", expression(), "The month, 1 to 12."),
        op("$second", expression(), "The second, 0 to 60."),
        op("$toDate", expression(), "Converts a value to a date."),
        op("$week", expression(), "The week of the year, 0 to 53."),
        op("$year", expression(), "The year."),
        // Literals, objects and fields.
        op(
            "$literal",
            Shape::Any,
            "This value as it is, without reading `$` in it.",
        ),
        op(
            "$getField",
            Shape::Either(&GET_FIELD_FORMS),
            "A field's value by name, including names with `.` or `$`.",
        ),
        op("$rand", Shape::Any, "A random number from 0 to 1."),
        op(
            "$mergeObjects",
            expressions(),
            "Merges objects into one; later fields win.",
        ),
        op(
            "$setField",
            Shape::Object(&SET_FIELD_ARGS),
            "An object with a field set to a value.",
        ),
        op(
            "$unsetField",
            Shape::Object(&GET_FIELD_ARGS),
            "An object without a field.",
        ),
        op(
            "$toHashedIndexKey",
            expression(),
            "The hash a hashed index stores for a value.",
        ),
        // Sets.
        op(
            "$allElementsTrue",
            expressions(),
            "Whether every item of an array is true.",
        ),
        op(
            "$anyElementTrue",
            expressions(),
            "Whether any item of an array is true.",
        ),
        op(
            "$setDifference",
            expressions(),
            "`[a, b]`: the items of a that are not in b.",
        ),
        op(
            "$setEquals",
            expressions(),
            "Whether arrays hold the same distinct items.",
        ),
        op("$setIntersection", expressions(), "The items every array holds."),
        op(
            "$setIsSubset",
            expressions(),
            "`[a, b]`: whether every item of a is in b.",
        ),
        op("$setUnion", expressions(), "The items any array holds."),
        // Strings.
        op("$concat", expressions(), "Joins strings."),
        op(
            "$indexOfBytes",
            expressions(),
            "`[string, substring]`: the byte where it first appears, or -1.",
        ),
        op(
            "$indexOfCP",
            expressions(),
            "`[string, substring]`: the character where it first appears, or -1.",
        ),
        op(
            "$ltrim",
            Shape::Object(&TRIM_ARGS),
            "A string without whitespace (or `chars`) at its start.",
        ),
        op(
            "$regexFind",
            Shape::Object(&REGEX_ARGS),
            "The first match of `regex` in `input`.",
        ),
        op(
            "$regexFindAll",
            Shape::Object(&REGEX_ARGS),
            "Every match of `regex` in `input`.",
        ),
        op(
            "$regexMatch",
            Shape::Object(&REGEX_ARGS),
            "Whether `regex` matches `input`.",
        ),
        op(
            "$replaceOne",
            Shape::Object(&REPLACE_ARGS),
            "`input` with its first `find` replaced.",
        ),
        op(
            "$replaceAll",
            Shape::Object(&REPLACE_ARGS),
            "`input` with every `find` replaced.",
        ),
        op(
            "$rtrim",
            Shape::Object(&TRIM_ARGS),
            "A string without whitespace (or `chars`) at its end.",
        ),
        op(
            "$split",
            expressions(),
            "`[string, delimiter]`: the parts between delimiters.",
        ),
        op("$strLenBytes", expression(), "A string's length in UTF-8 bytes."),
        op("$strLenCP", expression(), "A string's length in characters."),
        op(
            "$strcasecmp",
            expressions(),
            "`[a, b]`: compares strings without regard to case.",
        ),
        op(
            "$substr",
            expressions(),
            "Deprecated: use `$substrBytes` or `$substrCP`.",
        ),
        op("$substrBytes", expressions(), "`[string, start, length]` in bytes."),
        op("$substrCP", expressions(), "`[string, start, length]` in characters."),
        op("$toLower", expression(), "A string in lower case."),
        op("$toUpper", expression(), "A string in upper case."),
        op(
            "$trim",
            Shape::Object(&TRIM_ARGS),
            "A string without whitespace (or `chars`) at either end.",
        ),
        // Text search.
        op(
            "$meta",
            Shape::Text(Text::OneOf(META)),
            "Metadata of the document: `\"textScore\"`, `\"indexKey\"`, ...",
        ),
        // Types.
        op(
            "$convert",
            Shape::Object(&CONVERT_ARGS),
            "Converts `input` to the type `to`, with `onError` and `onNull` fallbacks.",
        ),
        op("$isNumber", expression(), "Whether the value is a number."),
        op("$toBool", expression(), "Converts a value to a boolean."),
        op("$toDecimal", expression(), "Converts a value to a 128-bit decimal."),
        op("$toDouble", expression(), "Converts a value to a double."),
        op("$toInt", expression(), "Converts a value to a 32-bit integer."),
        op("$toLong", expression(), "Converts a value to a 64-bit integer."),
        op("$toObjectId", expression(), "Converts a value to an ObjectId."),
        op("$toString", expression(), "Converts a value to a string."),
        op("$type", expression(), "The BSON type of a value, as a name."),
        // Variables.
        op(
            "$let",
            Shape::Object(&LET_ARGS),
            "Names values in `vars` for use as `$$name` in `in`.",
        ),
        // Statistics.
        op("$avg", expressions(), "The average of numbers."),
        op("$max", expressions(), "The largest value."),
        op("$min", expressions(), "The smallest value."),
        op("$sum", expressions(), "The sum of numbers."),
        op("$stdDevPop", expressions(), "The population standard deviation."),
        op("$stdDevSamp", expressions(), "The sample standard deviation."),
        op(
            "$median",
            Shape::Object(&MEDIAN_ARGS),
            "The median of `input`, by `method` (`\"approximate\"`).",
        ),
        op(
            "$percentile",
            Shape::Object(&PERCENTILE_ARGS),
            "The percentiles `p` of `input`, by `method` (`\"approximate\"`).",
        ),
        // Trigonometry.
        op("$sin", expression(), "The sine of an angle in radians."),
        op("$cos", expression(), "The cosine of an angle in radians."),
        op("$tan", expression(), "The tangent of an angle in radians."),
        op("$asin", expression(), "The inverse sine, in radians."),
        op("$acos", expression(), "The inverse cosine, in radians."),
        op("$atan", expression(), "The inverse tangent, in radians."),
        op(
            "$atan2",
            expressions(),
            "`[y, x]`: the inverse tangent of y/x, in radians.",
        ),
        op("$asinh", expression(), "The inverse hyperbolic sine."),
        op("$acosh", expression(), "The inverse hyperbolic cosine."),
        op("$atanh", expression(), "The inverse hyperbolic tangent."),
        op("$sinh", expression(), "The hyperbolic sine."),
        op("$cosh", expression(), "The hyperbolic cosine."),
        op("$tanh", expression(), "The hyperbolic tangent."),
        op("$degreesToRadians", expression(), "Converts degrees to radians."),
        op("$radiansToDegrees", expression(), "Converts radians to degrees."),
        // Bits.
        op("$bitAnd", expressions(), "The bitwise AND of integers."),
        op("$bitNot", expression(), "The bitwise NOT of an integer."),
        op("$bitOr", expressions(), "The bitwise OR of integers."),
        op("$bitXor", expressions(), "The bitwise XOR of integers."),
        EJSON_OID,
        EJSON_DATE,
        EJSON_INT,
        EJSON_LONG,
        EJSON_DOUBLE,
        EJSON_DECIMAL,
        EJSON_TIMESTAMP,
        EJSON_REGEX,
        EJSON_BINARY,
        EJSON_MIN_KEY,
        EJSON_MAX_KEY,
        EJSON_UNDEFINED,
        EJSON_SYMBOL,
        EJSON_DB_POINTER,
        EJSON_UUID,
    ],
    other: Some(Other {
        names: Names::Free,
        value: &EXPRESSION,
    }),
    single: false,
    operators: true,
};

/// What `$meta` names.
const META: &[Word] = &[
    word("textScore", "How well the document matched a `$text` search."),
    word("indexKey", "The index key the document was found by."),
    word("searchScore", "Atlas Search: the document's score."),
    word("searchHighlights", "Atlas Search: the highlighted passages."),
    word("vectorSearchScore", "Atlas Vector Search: the document's score."),
];

const fn args(what: &'static str, keys: &'static [Key]) -> Object {
    Object {
        what,
        keys,
        other: None,
        single: false,
        operators: false,
    }
}

static FILTER_ARGS: Object = args(
    "`$filter`'s arguments",
    &[
        must("input", expression(), "The array to filter."),
        op(
            "as",
            TEXT,
            "The name of each item in `cond`, as `$$name`; `this` when left out.",
        ),
        must("cond", expression(), "Keep the items for which this is true."),
        op("limit", expression(), "The most items to keep."),
    ],
);

static MAP_ARGS: Object = args(
    "`$map`'s arguments",
    &[
        must("input", expression(), "The array to map."),
        op(
            "as",
            TEXT,
            "The name of each item in `in`, as `$$name`; `this` when left out.",
        ),
        must("in", expression(), "What each item becomes."),
    ],
);

static REDUCE_ARGS: Object = args(
    "`$reduce`'s arguments",
    &[
        must("input", expression(), "The array to fold."),
        must("initialValue", expression(), "The value `$$value` starts at."),
        must("in", expression(), "Combines `$$value` with each item, `$$this`."),
    ],
);

static N_ARGS: Object = args(
    "the arguments",
    &[
        must(
            "input",
            expression(),
            "The array, or (in `$group`) the expression to collect.",
        ),
        must("n", expression(), "How many items."),
    ],
);

static SORT_ARRAY_ARGS: Object = args(
    "`$sortArray`'s arguments",
    &[
        must("input", expression(), "The array to sort."),
        must(
            "sortBy",
            Shape::Either(&SORT_BY_FORMS),
            "`1` or `-1` for plain items; `{field: 1}` for objects.",
        ),
    ],
);

static ZIP_ARGS: Object = args(
    "`$zip`'s arguments",
    &[
        must("inputs", expressions(), "The arrays to transpose."),
        op(
            "useLongestLength",
            Shape::Boolean,
            "Go on to the longest array, padding with `defaults`.",
        ),
        op("defaults", expressions(), "What shorter arrays are padded with."),
    ],
);

static COND_ARGS: Object = args(
    "`$cond`'s arguments",
    &[
        must("if", expression(), "The condition."),
        must("then", expression(), "The value when it is true."),
        must("else", expression(), "The value when it is false."),
    ],
);

static SWITCH_ARGS: Object = args(
    "`$switch`'s arguments",
    &[
        must(
            "branches",
            Shape::List(&Shape::Object(&BRANCH)),
            "`{case, then}` pairs, tried in order.",
        ),
        op("default", expression(), "The value when no `case` is true."),
    ],
);

static BRANCH: Object = args(
    "a branch",
    &[
        must("case", expression(), "The condition."),
        must("then", expression(), "The value when it is true."),
    ],
);

/// The units of time the date operators take.
const UNITS: &[Word] = &[
    word("year", "Years."),
    word("quarter", "Quarters."),
    word("month", "Months."),
    word("week", "Weeks."),
    word("day", "Days."),
    word("hour", "Hours."),
    word("minute", "Minutes."),
    word("second", "Seconds."),
    word("millisecond", "Milliseconds."),
];

static UNIT_FORMS: [Shape; 2] = [Shape::Text(Text::OneOf(UNITS)), Shape::Either(&EXPRESSION_OPTIONS)];

const fn unit() -> Shape {
    Shape::Either(&UNIT_FORMS)
}

static COND_FORMS: [Shape; 2] = [Shape::Object(&COND_ARGS), Shape::List(&EXPRESSION)];
static GET_FIELD_FORMS: [Shape; 2] = [TEXT, Shape::Object(&GET_FIELD_ARGS)];
static SORT_BY_FORMS: [Shape; 2] = [Shape::Integer(i64::MIN), Shape::Object(&SORT)];
static CONVERT_TO_FORMS: [Shape; 2] = [Shape::Text(Text::OneOf(BSON_TYPES)), Shape::Either(&EXPRESSION_OPTIONS)];

static DATE_ADD_ARGS: Object = args(
    "the arguments",
    &[
        must("startDate", expression(), "The date to start from."),
        must("unit", unit(), "The unit of `amount`."),
        must("amount", expression(), "How many units."),
        op("timezone", expression(), "The time zone, such as `\"Europe/Oslo\"`."),
    ],
);

static DATE_DIFF_ARGS: Object = args(
    "`$dateDiff`'s arguments",
    &[
        must("startDate", expression(), "The earlier date."),
        must("endDate", expression(), "The later date."),
        must("unit", unit(), "The unit to count."),
        op("timezone", expression(), "The time zone."),
        op("startOfWeek", expression(), "For weeks: the day a week starts on."),
    ],
);

static DATE_PARTS_ARGS: Object = args(
    "`$dateFromParts`'s arguments",
    &[
        op("year", expression(), "The year."),
        op("month", expression(), "The month, 1 to 12."),
        op("day", expression(), "The day, 1 to 31."),
        op("hour", expression(), "The hour."),
        op("minute", expression(), "The minute."),
        op("second", expression(), "The second."),
        op("millisecond", expression(), "The millisecond."),
        op("isoWeekYear", expression(), "The ISO week-numbering year."),
        op("isoWeek", expression(), "The ISO week."),
        op("isoDayOfWeek", expression(), "The ISO day of the week."),
        op("timezone", expression(), "The time zone."),
    ],
);

static DATE_FROM_STRING_ARGS: Object = args(
    "`$dateFromString`'s arguments",
    &[
        must("dateString", expression(), "The text to read."),
        op("format", expression(), "Its format, such as `\"%Y-%m-%d\"`."),
        op("timezone", expression(), "The time zone."),
        op("onError", expression(), "The value when the text cannot be read."),
        op("onNull", expression(), "The value when the text is null or missing."),
    ],
);

static DATE_TO_PARTS_ARGS: Object = args(
    "`$dateToParts`'s arguments",
    &[
        must("date", expression(), "The date."),
        op("timezone", expression(), "The time zone."),
        op("iso8601", Shape::Boolean, "Give ISO week parts instead."),
    ],
);

static DATE_TO_STRING_ARGS: Object = args(
    "`$dateToString`'s arguments",
    &[
        must("date", expression(), "The date."),
        op("format", expression(), "The format, such as `\"%Y-%m-%dT%H:%M:%S\"`."),
        op("timezone", expression(), "The time zone."),
        op("onNull", expression(), "The value when the date is null or missing."),
    ],
);

static DATE_TRUNC_ARGS: Object = args(
    "`$dateTrunc`'s arguments",
    &[
        must("date", expression(), "The date."),
        must("unit", unit(), "The unit to cut down to."),
        op("binSize", expression(), "How many units each bin holds."),
        op("timezone", expression(), "The time zone."),
        op("startOfWeek", expression(), "For weeks: the day a week starts on."),
    ],
);

static GET_FIELD_ARGS: Object = args(
    "the arguments",
    &[
        must("field", expression(), "The field's name."),
        op("input", expression(), "The object; the current document when left out."),
    ],
);

static SET_FIELD_ARGS: Object = args(
    "`$setField`'s arguments",
    &[
        must("field", expression(), "The field's name."),
        must("input", expression(), "The object."),
        must("value", expression(), "The value to set."),
    ],
);

static TRIM_ARGS: Object = args(
    "the arguments",
    &[
        must("input", expression(), "The string."),
        op(
            "chars",
            expression(),
            "The characters to trim; whitespace when left out.",
        ),
    ],
);

static REGEX_ARGS: Object = args(
    "the arguments",
    &[
        must("input", expression(), "The string to search."),
        must("regex", expression(), "The regular expression."),
        op("options", expression(), "Flags: `i`, `m`, `x`, `s`."),
    ],
);

static REPLACE_ARGS: Object = args(
    "the arguments",
    &[
        must("input", expression(), "The string."),
        must("find", expression(), "The text to replace."),
        must("replacement", expression(), "What replaces it."),
    ],
);

static CONVERT_ARGS: Object = args(
    "`$convert`'s arguments",
    &[
        must("input", expression(), "The value."),
        must("to", Shape::Either(&CONVERT_TO_FORMS), "The type to convert to."),
        op("onError", expression(), "The value when it cannot be converted."),
        op("onNull", expression(), "The value when the input is null or missing."),
    ],
);

static LET_ARGS: Object = args(
    "`$let`'s arguments",
    &[
        must(
            "vars",
            Shape::Object(&VARIABLES),
            "The variables, by name; use them as `$$name` in `in`.",
        ),
        must("in", expression(), "The expression that uses them."),
    ],
);

/// Variables named by the user, each an expression.
pub static VARIABLES: Object = Object {
    what: "variables",
    keys: &[],
    other: Some(Other {
        names: Names::Free,
        value: &EXPRESSION,
    }),
    single: false,
    operators: false,
};

static MEDIAN_ARGS: Object = args(
    "`$median`'s arguments",
    &[
        must("input", expression(), "The numbers."),
        must(
            "method",
            Shape::Text(Text::OneOf(&[word("approximate", "The only method MongoDB has.")])),
            "How it is computed.",
        ),
    ],
);

static PERCENTILE_ARGS: Object = args(
    "`$percentile`'s arguments",
    &[
        must("input", expression(), "The numbers."),
        must("p", expression(), "The percentiles, from 0 to 1, as a list."),
        must(
            "method",
            Shape::Text(Text::OneOf(&[word("approximate", "The only method MongoDB has.")])),
            "How it is computed.",
        ),
    ],
);

/// A sort specification: fields, each `1` or `-1`, or `{$meta: ...}`.
pub static SORT: Object = Object {
    what: "a sort",
    keys: &[],
    other: Some(Other {
        names: Names::Fields,
        value: &Shape::Either(&[Shape::Integer(i64::MIN), Shape::Object(&META_SORT)]),
    }),
    single: false,
    operators: false,
};

static META_SORT: Object = Object {
    what: "a metadata sort",
    keys: &[op(
        "$meta",
        Shape::Text(Text::OneOf(META)),
        "Sort by metadata, such as `\"textScore\"`.",
    )],
    other: None,
    single: true,
    operators: true,
};

// ---------------------------------------------------------------------------
// Accumulators and window operators
// ---------------------------------------------------------------------------

/// One output field of `$group` or `$bucket`: an accumulator.
pub static ACCUMULATOR: Object = Object {
    what: "an accumulator",
    keys: &ACCUMULATORS,
    other: None,
    single: true,
    operators: true,
};

static ACCUMULATORS: [Key; 22] = [
    op("$addToSet", expression(), "The distinct values, as an array."),
    op("$avg", expression(), "The average of the numbers."),
    op(
        "$bottom",
        Shape::Object(&TOP_ARGS),
        "The last document's `output`, in `sortBy` order.",
    ),
    op(
        "$bottomN",
        Shape::Object(&TOP_N_ARGS),
        "The last `n` documents' `output`, in `sortBy` order.",
    ),
    op("$count", Shape::Object(&EMPTY), "How many documents: `{}`."),
    op("$first", expression(), "The value from the first document."),
    op(
        "$firstN",
        Shape::Object(&N_ARGS),
        "The values from the first `n` documents.",
    ),
    op("$last", expression(), "The value from the last document."),
    op(
        "$lastN",
        Shape::Object(&N_ARGS),
        "The values from the last `n` documents.",
    ),
    op("$max", expression(), "The largest value."),
    op("$maxN", Shape::Object(&N_ARGS), "The `n` largest values."),
    op(
        "$median",
        Shape::Object(&MEDIAN_ARGS),
        "The median, by `method` (`\"approximate\"`).",
    ),
    op("$mergeObjects", expression(), "The objects merged into one."),
    op("$min", expression(), "The smallest value."),
    op("$minN", Shape::Object(&N_ARGS), "The `n` smallest values."),
    op(
        "$percentile",
        Shape::Object(&PERCENTILE_ARGS),
        "The percentiles `p`, by `method` (`\"approximate\"`).",
    ),
    op("$push", expression(), "Every value, as an array."),
    op("$stdDevPop", expression(), "The population standard deviation."),
    op("$stdDevSamp", expression(), "The sample standard deviation."),
    op("$sum", expression(), "The sum; `{$sum: 1}` counts documents."),
    op(
        "$top",
        Shape::Object(&TOP_ARGS),
        "The first document's `output`, in `sortBy` order.",
    ),
    op(
        "$topN",
        Shape::Object(&TOP_N_ARGS),
        "The first `n` documents' `output`, in `sortBy` order.",
    ),
];

static EMPTY: Object = args("an empty object", &[]);

static TOP_ARGS: Object = args(
    "the arguments",
    &[
        must("sortBy", Shape::Object(&SORT), "The order."),
        must("output", expression(), "What to take from the document."),
    ],
);

static TOP_N_ARGS: Object = args(
    "the arguments",
    &[
        must("n", expression(), "How many documents."),
        must("sortBy", Shape::Object(&SORT), "The order."),
        must("output", expression(), "What to take from each document."),
    ],
);

/// One output field of `$setWindowFields`: an accumulator or a window
/// function, and the window it covers.
pub static WINDOW_OUTPUT: Object = Object {
    what: "a window output",
    keys: &[
        ACCUMULATORS[0],
        ACCUMULATORS[1],
        ACCUMULATORS[2],
        ACCUMULATORS[3],
        ACCUMULATORS[4],
        ACCUMULATORS[5],
        ACCUMULATORS[6],
        ACCUMULATORS[7],
        ACCUMULATORS[8],
        ACCUMULATORS[9],
        ACCUMULATORS[10],
        ACCUMULATORS[11],
        ACCUMULATORS[12],
        ACCUMULATORS[13],
        ACCUMULATORS[14],
        ACCUMULATORS[15],
        ACCUMULATORS[16],
        ACCUMULATORS[17],
        ACCUMULATORS[18],
        ACCUMULATORS[19],
        ACCUMULATORS[20],
        ACCUMULATORS[21],
        op(
            "$covariancePop",
            expressions(),
            "The population covariance of two numbers.",
        ),
        op(
            "$covarianceSamp",
            expressions(),
            "The sample covariance of two numbers.",
        ),
        op(
            "$denseRank",
            Shape::Object(&EMPTY),
            "The rank in `sortBy` order, without gaps: `{}`.",
        ),
        op(
            "$derivative",
            Shape::Object(&RATE_ARGS),
            "The rate of change of `input` per `unit`.",
        ),
        op(
            "$documentNumber",
            Shape::Object(&EMPTY),
            "The position in `sortBy` order: `{}`.",
        ),
        op(
            "$expMovingAvg",
            Shape::Object(&EMA_ARGS),
            "The exponential moving average of `input`, by `N` or `alpha`.",
        ),
        op(
            "$integral",
            Shape::Object(&RATE_ARGS),
            "The area under `input`, per `unit`.",
        ),
        op("$linearFill", expression(), "Fills nulls by linear interpolation."),
        op("$locf", expression(), "Fills nulls with the last value before them."),
        op(
            "$rank",
            Shape::Object(&EMPTY),
            "The rank in `sortBy` order, with gaps: `{}`.",
        ),
        op(
            "$shift",
            Shape::Object(&SHIFT_ARGS),
            "The `output` of the document `by` places away, or `default`.",
        ),
        op(
            "window",
            Shape::Object(&WINDOW),
            "The documents the operator covers: `documents` or `range` bounds.",
        ),
    ],
    other: None,
    single: false,
    operators: true,
};

static RATE_ARGS: Object = args(
    "the arguments",
    &[
        must("input", expression(), "The value."),
        op("unit", Shape::Text(Text::OneOf(UNITS)), "The time unit, for dates."),
    ],
);

static EMA_ARGS: Object = args(
    "`$expMovingAvg`'s arguments",
    &[
        must("input", expression(), "The value."),
        op("N", Shape::Integer(1), "How many documents the average weighs most."),
        op("alpha", Shape::Number, "The decay, from 0 to 1."),
    ],
);

static SHIFT_ARGS: Object = args(
    "`$shift`'s arguments",
    &[
        must("output", expression(), "What to take from the other document."),
        must(
            "by",
            Shape::Integer(i64::MIN),
            "How many places away; negative is before.",
        ),
        op("default", expression(), "The value when there is no such document."),
    ],
);

static WINDOW: Object = args(
    "a window",
    &[
        op(
            "documents",
            Shape::Tuple(&[Shape::Any, Shape::Any]),
            "`[lower, upper]` positions, relative to the current document, or `\"unbounded\"` and `\"current\"`.",
        ),
        op(
            "range",
            Shape::Tuple(&[Shape::Any, Shape::Any]),
            "`[lower, upper]` values of the `sortBy` field, relative to the current one.",
        ),
        op("unit", Shape::Text(Text::OneOf(UNITS)), "The unit of a date `range`."),
    ],
);

// ---------------------------------------------------------------------------
// Update operators (documentation only)
// ---------------------------------------------------------------------------

/// Update operators, for hover only: gridpnt reads, and the guard refuses
/// every update command, so they are never offered.
pub const UPDATE_OPERATORS: &[Word] = &[
    word("$inc", "Update operator: adds to a field."),
    word("$mul", "Update operator: multiplies a field."),
    word("$rename", "Update operator: renames a field."),
    word("$setOnInsert", "Update operator: sets fields when an upsert inserts."),
    word("$currentDate", "Update operator: sets a field to the current date."),
    word("$pull", "Update operator: removes matching items from an array."),
    word("$pullAll", "Update operator: removes the listed values from an array."),
    word("$pop", "Update operator: removes an array's first or last item."),
    word(
        "$each",
        "Update operator: adds several items with `$push` or `$addToSet`.",
    ),
    word("$position", "Update operator: where `$push` inserts."),
    word("$bit", "Update operator: a bitwise update of a field."),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::mql;

    #[test]
    fn no_operator_offered_is_one_the_guard_refuses() {
        for object in [
            &QUERY,
            &FIELD_OPERATORS,
            &EXPRESSION_OBJECT,
            &ACCUMULATOR,
            &WINDOW_OUTPUT,
            &GEO,
            &TEXT_SEARCH,
        ] {
            for key in object.keys {
                assert!(
                    !mql::is_refused_operator(key.name),
                    "{} offers {}",
                    object.what,
                    key.name
                );
            }
        }
    }

    #[test]
    fn the_extended_json_wrappers_are_the_guards() {
        let names: Vec<&str> = EXTENDED_JSON.iter().map(|key| key.name).collect();
        assert_eq!(names, crate::guard::mql::literals::EXTENDED_JSON);
    }
}
