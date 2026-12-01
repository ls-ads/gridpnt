//! Redis commands, one per line, as gridpnt runs them on Redis, Valkey and
//! every compatible server, with the module reads and FalkorDB's graph
//! commands it allows. (EDIT-005, D-052)
//!
//! The command table below follows the guard's allowlist argument for
//! argument (`guard::redis`), so completion offers only commands gridpnt
//! runs and only options the guard accepts. Arguments are read the way the
//! guard reads them: words separated by spaces or tabs, a quoted part (`"`
//! with backslash escapes, `'` with only `\'`) belonging to its word.
//!
//! Each argument gets a role from its command's parameters: a key, another
//! parameter, an option word or an option's value. Keys complete from
//! whatever the catalog cache holds (the keys of every cached database),
//! best first when their type is the one the command reads.
//!
//! `GRAPH.RO_QUERY`'s query string is Cypher. Requests inside it go to the
//! Cypher service (see `embedded`), which is whatever the server routes the
//! Cypher dialect to: once the Cypher engine is registered there, the
//! string gets its completion, hover and diagnostics with no change here.

use std::ops::Range;
use std::sync::Arc;

use super::toolkit::{
    self, COLLECTION, COMMAND, EMBEDDED, NAME, OPTION, cached_node, closest, starts_with_ignore_case, statement_at,
    syntax_errors,
};
use crate::backend::{CatalogNode, NodeKind};
use crate::guard::QueryLanguage;
use crate::lsp::analysis::{self, Statement};
use crate::lsp::catalog::View;
use crate::lsp::complete::{best, completion_list};
use crate::lsp::context::Context;
use crate::lsp::dialect;
use crate::lsp::document::Document;
use crate::lsp::features::{BASIC_KINDS, KindTable, SemanticToken, SymbolKind, TokenType};
use crate::lsp::service::{
    self, CodeAction, Completion, CompletionKind, CompletionList, Diagnostic, Edit, Features, Highlight, Hover,
    InlayHint, LanguageService, Query, Severity, SignatureHelp, SignatureInfo,
};
use crate::lsp::syntax::parser::{Lexeme, Parser, SyntaxError};
use crate::lsp::syntax::{Node, SyntaxKind};
use crate::lsp::words;

// ---------------------------------------------------------------------------
// The commands gridpnt runs
// ---------------------------------------------------------------------------

/// What follows a command's parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rest {
    /// Nothing but the options.
    None,
    /// The parameter at this index repeats.
    Repeat(usize),
    /// Anything: the command's own syntax, which gridpnt does not check
    /// further (module searches and time series queries).
    Free,
}

/// A read command, as the guard allows it.
#[derive(Debug)]
pub struct Command {
    pub name: &'static str,
    /// The kind of value it reads, as Redis's documentation groups them.
    pub group: &'static str,
    /// Positional parameters in order; one in brackets may be left out.
    params: &'static [&'static str],
    rest: Rest,
    /// Option words and the names of the values each takes.
    options: &'static [(&'static str, &'static [&'static str])],
    pub summary: &'static str,
}

const fn c(
    name: &'static str,
    group: &'static str,
    params: &'static [&'static str],
    rest: Rest,
    options: &'static [(&'static str, &'static [&'static str])],
    summary: &'static str,
) -> Command {
    Command {
        name,
        group,
        params,
        rest,
        options,
        summary,
    }
}

use Rest::{Free, Repeat};
const N: Rest = Rest::None;

const SCAN_OPTIONS: &[(&str, &[&str])] = &[("MATCH", &["pattern"]), ("COUNT", &["count"])];
const RANGE_OPTIONS: &[(&str, &[&str])] = &[
    ("BYSCORE", &[]),
    ("BYLEX", &[]),
    ("REV", &[]),
    ("LIMIT", &["offset", "count"]),
    ("WITHSCORES", &[]),
];
const GEO_OPTIONS: &[(&str, &[&str])] = &[
    ("ASC", &[]),
    ("DESC", &[]),
    ("COUNT", &["count"]),
    ("ANY", &[]),
    ("WITHCOORD", &[]),
    ("WITHDIST", &[]),
    ("WITHHASH", &[]),
];

/// Every command the guard lets through, with its parameters as the guard
/// counts them.
pub static COMMANDS: &[Command] = &[
    // Server and keys.
    c(
        "PING",
        "connection",
        &["[message]"],
        N,
        &[],
        "Answers PONG, or the message given.",
    ),
    c("ECHO", "connection", &["message"], N, &[], "Answers the message given."),
    c(
        "TIME",
        "server",
        &[],
        N,
        &[],
        "The server's clock: seconds and microseconds since 1970.",
    ),
    c(
        "DBSIZE",
        "server",
        &[],
        N,
        &[],
        "How many keys the selected database holds.",
    ),
    c(
        "TYPE",
        "generic",
        &["key"],
        N,
        &[],
        "The type of the value at `key`: string, list, set, zset, hash, stream or a module's type.",
    ),
    c(
        "TTL",
        "generic",
        &["key"],
        N,
        &[],
        "Seconds until `key` expires; -1 when it never does, -2 when it does not exist.",
    ),
    c(
        "PTTL",
        "generic",
        &["key"],
        N,
        &[],
        "Milliseconds until `key` expires; -1 when it never does, -2 when it does not exist.",
    ),
    c(
        "EXPIRETIME",
        "generic",
        &["key"],
        N,
        &[],
        "When `key` expires, in seconds since 1970; -1 when it never does.",
    ),
    c(
        "PEXPIRETIME",
        "generic",
        &["key"],
        N,
        &[],
        "When `key` expires, in milliseconds since 1970; -1 when it never does.",
    ),
    c(
        "EXISTS",
        "generic",
        &["key"],
        Repeat(0),
        &[],
        "How many of the keys given exist.",
    ),
    c(
        "SCAN",
        "generic",
        &["cursor"],
        N,
        &[("MATCH", &["pattern"]), ("COUNT", &["count"]), ("TYPE", &["type"])],
        "Walks the keys a batch at a time: start at cursor 0 and pass each reply's cursor back until it is 0 again.",
    ),
    c(
        "OBJECT",
        "generic",
        &["subcommand", "key"],
        N,
        &[],
        "How Redis stores `key`: ENCODING, REFCOUNT, IDLETIME or FREQ.",
    ),
    c(
        "MEMORY",
        "server",
        &["subcommand", "key"],
        N,
        &[("SAMPLES", &["count"])],
        "MEMORY USAGE: the bytes `key` and its value take.",
    ),
    c(
        "SORT_RO",
        "generic",
        &["key"],
        N,
        &[
            ("BY", &["pattern"]),
            ("LIMIT", &["offset", "count"]),
            ("GET", &["pattern"]),
            ("ASC", &[]),
            ("DESC", &[]),
            ("ALPHA", &[]),
        ],
        "The elements of a list, set or sorted set at `key`, sorted, without storing the result.",
    ),
    // Strings and bitmaps.
    c("GET", "string", &["key"], N, &[], "The string value of `key`."),
    c(
        "MGET",
        "string",
        &["key"],
        Repeat(0),
        &[],
        "The string values of several keys.",
    ),
    c(
        "STRLEN",
        "string",
        &["key"],
        N,
        &[],
        "The length of the string at `key`.",
    ),
    c(
        "GETRANGE",
        "string",
        &["key", "start", "end"],
        N,
        &[],
        "The part of the string at `key` from `start` to `end` (inclusive; negative counts from the end).",
    ),
    c(
        "SUBSTR",
        "string",
        &["key", "start", "end"],
        N,
        &[],
        "GETRANGE under its old name.",
    ),
    c(
        "LCS",
        "string",
        &["key1", "key2"],
        N,
        &[
            ("LEN", &[]),
            ("IDX", &[]),
            ("MINMATCHLEN", &["len"]),
            ("WITHMATCHLEN", &[]),
        ],
        "The longest common subsequence of two strings.",
    ),
    c(
        "GETBIT",
        "bitmap",
        &["key", "offset"],
        N,
        &[],
        "The bit at `offset` in the string at `key`.",
    ),
    c(
        "BITCOUNT",
        "bitmap",
        &["key", "[start]", "[end]", "[unit]"],
        N,
        &[],
        "How many bits are set in the string at `key`, or in the part from `start` to `end` (bytes, or bits with BIT).",
    ),
    c(
        "BITPOS",
        "bitmap",
        &["key", "bit", "[start]", "[end]", "[unit]"],
        N,
        &[],
        "Where the first bit set to `bit` (0 or 1) is.",
    ),
    c(
        "BITFIELD_RO",
        "bitmap",
        &["key"],
        N,
        &[("GET", &["encoding", "offset"])],
        "Reads integers of any width at any bit offset; each GET names an encoding such as u8 or i16 and an offset (#n counts in units of the width).",
    ),
    // Hashes.
    c(
        "HGET",
        "hash",
        &["key", "field"],
        N,
        &[],
        "The value of `field` in the hash at `key`.",
    ),
    c(
        "HMGET",
        "hash",
        &["key", "field"],
        Repeat(1),
        &[],
        "The values of several fields of the hash at `key`.",
    ),
    c(
        "HGETALL",
        "hash",
        &["key"],
        N,
        &[],
        "Every field and value of the hash at `key`.",
    ),
    c(
        "HKEYS",
        "hash",
        &["key"],
        N,
        &[],
        "The field names of the hash at `key`.",
    ),
    c("HVALS", "hash", &["key"], N, &[], "The values of the hash at `key`."),
    c(
        "HLEN",
        "hash",
        &["key"],
        N,
        &[],
        "How many fields the hash at `key` has.",
    ),
    c(
        "HEXISTS",
        "hash",
        &["key", "field"],
        N,
        &[],
        "Whether the hash at `key` has `field`.",
    ),
    c(
        "HSTRLEN",
        "hash",
        &["key", "field"],
        N,
        &[],
        "The length of the value of `field` in the hash at `key`.",
    ),
    c(
        "HRANDFIELD",
        "hash",
        &["key", "[count]"],
        N,
        &[("WITHVALUES", &[])],
        "Random fields of the hash at `key`; a negative count may repeat them.",
    ),
    c(
        "HSCAN",
        "hash",
        &["key", "cursor"],
        N,
        &[("MATCH", &["pattern"]), ("COUNT", &["count"]), ("NOVALUES", &[])],
        "Walks the fields of the hash at `key` a batch at a time, from cursor 0.",
    ),
    // Lists.
    c(
        "LRANGE",
        "list",
        &["key", "start", "stop"],
        N,
        &[],
        "The elements of the list at `key` from `start` to `stop` (inclusive; -1 is the last).",
    ),
    c("LLEN", "list", &["key"], N, &[], "The length of the list at `key`."),
    c(
        "LINDEX",
        "list",
        &["key", "index"],
        N,
        &[],
        "The element at `index` in the list at `key` (negative counts from the end).",
    ),
    c(
        "LPOS",
        "list",
        &["key", "element"],
        N,
        &[("RANK", &["rank"]), ("COUNT", &["num-matches"]), ("MAXLEN", &["len"])],
        "Where `element` is in the list at `key`.",
    ),
    // Sets.
    c("SMEMBERS", "set", &["key"], N, &[], "Every member of the set at `key`."),
    c(
        "SCARD",
        "set",
        &["key"],
        N,
        &[],
        "How many members the set at `key` has.",
    ),
    c(
        "SISMEMBER",
        "set",
        &["key", "member"],
        N,
        &[],
        "Whether `member` is in the set at `key`.",
    ),
    c(
        "SMISMEMBER",
        "set",
        &["key", "member"],
        Repeat(1),
        &[],
        "Whether each member given is in the set at `key`.",
    ),
    c(
        "SRANDMEMBER",
        "set",
        &["key", "[count]"],
        N,
        &[],
        "Random members of the set at `key`; a negative count may repeat them.",
    ),
    c(
        "SSCAN",
        "set",
        &["key", "cursor"],
        N,
        SCAN_OPTIONS,
        "Walks the members of the set at `key` a batch at a time, from cursor 0.",
    ),
    c(
        "SINTER",
        "set",
        &["key"],
        Repeat(0),
        &[],
        "The members every set given has.",
    ),
    c(
        "SUNION",
        "set",
        &["key"],
        Repeat(0),
        &[],
        "The members any set given has.",
    ),
    c(
        "SDIFF",
        "set",
        &["key"],
        Repeat(0),
        &[],
        "The members of the first set that the others lack.",
    ),
    c(
        "SINTERCARD",
        "set",
        &["numkeys", "key"],
        Repeat(1),
        &[("LIMIT", &["limit"])],
        "How many members the `numkeys` sets have in common.",
    ),
    // Sorted sets.
    c(
        "ZCARD",
        "sorted set",
        &["key"],
        N,
        &[],
        "How many members the sorted set at `key` has.",
    ),
    c(
        "ZSCORE",
        "sorted set",
        &["key", "member"],
        N,
        &[],
        "The score of `member` in the sorted set at `key`.",
    ),
    c(
        "ZMSCORE",
        "sorted set",
        &["key", "member"],
        Repeat(1),
        &[],
        "The scores of several members of the sorted set at `key`.",
    ),
    c(
        "ZRANK",
        "sorted set",
        &["key", "member"],
        N,
        &[("WITHSCORE", &[])],
        "The rank of `member`, lowest score first.",
    ),
    c(
        "ZREVRANK",
        "sorted set",
        &["key", "member"],
        N,
        &[("WITHSCORE", &[])],
        "The rank of `member`, highest score first.",
    ),
    c(
        "ZCOUNT",
        "sorted set",
        &["key", "min", "max"],
        N,
        &[],
        "How many members have scores from `min` to `max`.",
    ),
    c(
        "ZLEXCOUNT",
        "sorted set",
        &["key", "min", "max"],
        N,
        &[],
        "How many members lie from `min` to `max` in lexical order (`[a`, `(a`, `-`, `+`).",
    ),
    c(
        "ZRANGE",
        "sorted set",
        &["key", "start", "stop"],
        N,
        RANGE_OPTIONS,
        "Members of the sorted set at `key` by rank, or by score or lexical order with BYSCORE or BYLEX.",
    ),
    c(
        "ZRANGEBYSCORE",
        "sorted set",
        &["key", "min", "max"],
        N,
        RANGE_OPTIONS,
        "Members with scores from `min` to `max` (`(` excludes, `-inf` and `+inf` are open).",
    ),
    c(
        "ZRANGEBYLEX",
        "sorted set",
        &["key", "min", "max"],
        N,
        RANGE_OPTIONS,
        "Members from `min` to `max` in lexical order.",
    ),
    c(
        "ZREVRANGE",
        "sorted set",
        &["key", "start", "stop"],
        N,
        RANGE_OPTIONS,
        "Members by rank, highest score first.",
    ),
    c(
        "ZREVRANGEBYSCORE",
        "sorted set",
        &["key", "max", "min"],
        N,
        RANGE_OPTIONS,
        "Members with scores from `max` down to `min`.",
    ),
    c(
        "ZREVRANGEBYLEX",
        "sorted set",
        &["key", "max", "min"],
        N,
        RANGE_OPTIONS,
        "Members from `max` down to `min` in lexical order.",
    ),
    c(
        "ZRANDMEMBER",
        "sorted set",
        &["key", "[count]"],
        N,
        &[("WITHSCORES", &[])],
        "Random members of the sorted set at `key`.",
    ),
    c(
        "ZSCAN",
        "sorted set",
        &["key", "cursor"],
        N,
        SCAN_OPTIONS,
        "Walks the members of the sorted set at `key` a batch at a time, from cursor 0.",
    ),
    c(
        "ZINTER",
        "sorted set",
        &["numkeys", "key"],
        Repeat(1),
        &[
            ("WEIGHTS", &["weight"]),
            ("AGGREGATE", &["SUM | MIN | MAX"]),
            ("WITHSCORES", &[]),
        ],
        "The members the `numkeys` sorted sets share, their scores combined.",
    ),
    c(
        "ZUNION",
        "sorted set",
        &["numkeys", "key"],
        Repeat(1),
        &[
            ("WEIGHTS", &["weight"]),
            ("AGGREGATE", &["SUM | MIN | MAX"]),
            ("WITHSCORES", &[]),
        ],
        "The members of any of the `numkeys` sorted sets, their scores combined.",
    ),
    c(
        "ZDIFF",
        "sorted set",
        &["numkeys", "key"],
        Repeat(1),
        &[("WITHSCORES", &[])],
        "The members of the first sorted set that the others lack.",
    ),
    c(
        "ZINTERCARD",
        "sorted set",
        &["numkeys", "key"],
        Repeat(1),
        &[("LIMIT", &["limit"])],
        "How many members the `numkeys` sorted sets share.",
    ),
    // Streams.
    c(
        "XLEN",
        "stream",
        &["key"],
        N,
        &[],
        "How many entries the stream at `key` has.",
    ),
    c(
        "XRANGE",
        "stream",
        &["key", "start", "end"],
        N,
        &[("COUNT", &["count"])],
        "Stream entries with IDs from `start` to `end` (`-` and `+` are the ends).",
    ),
    c(
        "XREVRANGE",
        "stream",
        &["key", "end", "start"],
        N,
        &[("COUNT", &["count"])],
        "Stream entries from `end` back to `start`.",
    ),
    c(
        "XINFO",
        "stream",
        &["subcommand", "key", "[group]"],
        N,
        &[("FULL", &[]), ("COUNT", &["count"])],
        "About a stream: XINFO STREAM key [FULL [COUNT n]], XINFO GROUPS key or XINFO CONSUMERS key group.",
    ),
    // Geospatial.
    c(
        "GEOPOS",
        "geo",
        &["key", "member"],
        Repeat(1),
        &[],
        "The longitude and latitude of members.",
    ),
    c(
        "GEOHASH",
        "geo",
        &["key", "member"],
        Repeat(1),
        &[],
        "The geohash strings of members.",
    ),
    c(
        "GEODIST",
        "geo",
        &["key", "member1", "member2", "[unit]"],
        N,
        &[],
        "The distance between two members, in m, km, ft or mi.",
    ),
    c(
        "GEOSEARCH",
        "geo",
        &["key"],
        N,
        &[
            ("FROMMEMBER", &["member"]),
            ("FROMLONLAT", &["longitude", "latitude"]),
            ("BYRADIUS", &["radius", "unit"]),
            ("BYBOX", &["width", "height", "unit"]),
            ("ASC", &[]),
            ("DESC", &[]),
            ("COUNT", &["count"]),
            ("ANY", &[]),
            ("WITHCOORD", &[]),
            ("WITHDIST", &[]),
            ("WITHHASH", &[]),
        ],
        "Members within a radius or box of a member (FROMMEMBER) or a point (FROMLONLAT).",
    ),
    c(
        "GEORADIUS_RO",
        "geo",
        &["key", "longitude", "latitude", "radius", "unit"],
        N,
        GEO_OPTIONS,
        "Members within `radius` of a point.",
    ),
    c(
        "GEORADIUSBYMEMBER_RO",
        "geo",
        &["key", "member", "radius", "unit"],
        N,
        GEO_OPTIONS,
        "Members within `radius` of a member.",
    ),
    // JSON.
    c(
        "JSON.GET",
        "json",
        &["key", "[path]"],
        Repeat(1),
        &[],
        "The JSON at `key`, or at the paths given (`$` is the root).",
    ),
    c(
        "JSON.MGET",
        "json",
        &["key", "path"],
        Free,
        &[],
        "The value at `path` in each JSON key given: JSON.MGET key [key ...] path.",
    ),
    c(
        "JSON.TYPE",
        "json",
        &["key", "[path]"],
        N,
        &[],
        "The JSON type at `path`.",
    ),
    c(
        "JSON.STRLEN",
        "json",
        &["key", "[path]"],
        N,
        &[],
        "The length of the JSON string at `path`.",
    ),
    c(
        "JSON.ARRLEN",
        "json",
        &["key", "[path]"],
        N,
        &[],
        "The length of the JSON array at `path`.",
    ),
    c(
        "JSON.OBJKEYS",
        "json",
        &["key", "[path]"],
        N,
        &[],
        "The keys of the JSON object at `path`.",
    ),
    c(
        "JSON.OBJLEN",
        "json",
        &["key", "[path]"],
        N,
        &[],
        "How many keys the JSON object at `path` has.",
    ),
    // Search.
    c("FT._LIST", "search", &[], N, &[], "The names of the search indexes."),
    c(
        "FT.INFO",
        "search",
        &["index"],
        N,
        &[],
        "About a search index: its schema, size and settings.",
    ),
    c(
        "FT.SEARCH",
        "search",
        &["index", "query"],
        Free,
        &[],
        "Documents matching a query, with RETURN, SORTBY, LIMIT, PARAMS and DIALECT options.",
    ),
    c(
        "FT.AGGREGATE",
        "search",
        &["index", "query"],
        Free,
        &[],
        "Groups and reduces matching documents (GROUPBY, REDUCE, SORTBY, APPLY, LIMIT); never WITHCURSOR, whose cursor would live on the server.",
    ),
    c(
        "FT.EXPLAIN",
        "search",
        &["index", "query"],
        Free,
        &[],
        "How the search engine reads a query.",
    ),
    c(
        "FT.TAGVALS",
        "search",
        &["index", "field"],
        N,
        &[],
        "The distinct values of a TAG field.",
    ),
    c(
        "FT.SYNDUMP",
        "search",
        &["index"],
        N,
        &[],
        "The synonym groups of a search index.",
    ),
    // Time series.
    c(
        "TS.GET",
        "time series",
        &["key"],
        N,
        &[("LATEST", &[])],
        "The last sample of the time series at `key`.",
    ),
    c(
        "TS.RANGE",
        "time series",
        &["key", "fromTimestamp", "toTimestamp"],
        Free,
        &[],
        "Samples from `fromTimestamp` to `toTimestamp` (`-` and `+` are the ends), with COUNT, AGGREGATION and filter options.",
    ),
    c(
        "TS.REVRANGE",
        "time series",
        &["key", "fromTimestamp", "toTimestamp"],
        Free,
        &[],
        "TS.RANGE, newest sample first.",
    ),
    c(
        "TS.MRANGE",
        "time series",
        &["fromTimestamp", "toTimestamp"],
        Free,
        &[],
        "Samples of every series matching FILTER label=value ...",
    ),
    c(
        "TS.MREVRANGE",
        "time series",
        &["fromTimestamp", "toTimestamp"],
        Free,
        &[],
        "TS.MRANGE, newest sample first.",
    ),
    c(
        "TS.MGET",
        "time series",
        &["FILTER", "filterExpr"],
        Free,
        &[],
        "The last sample of every series matching FILTER label=value ...",
    ),
    c(
        "TS.QUERYINDEX",
        "time series",
        &["filterExpr"],
        Repeat(0),
        &[],
        "The keys of the series matching label=value filters.",
    ),
    c(
        "TS.INFO",
        "time series",
        &["key"],
        N,
        &[("DEBUG", &[])],
        "About the time series at `key`: its size, labels and rules.",
    ),
    // Probabilistic.
    c(
        "BF.EXISTS",
        "bloom filter",
        &["key", "item"],
        N,
        &[],
        "Whether `item` may be in the Bloom filter (never a false no).",
    ),
    c(
        "BF.MEXISTS",
        "bloom filter",
        &["key", "item"],
        Repeat(1),
        &[],
        "BF.EXISTS for several items.",
    ),
    c(
        "BF.INFO",
        "bloom filter",
        &["key", "[info]"],
        N,
        &[],
        "About the Bloom filter: CAPACITY, SIZE, FILTERS, ITEMS or EXPANSION.",
    ),
    c(
        "BF.CARD",
        "bloom filter",
        &["key"],
        N,
        &[],
        "About how many items were added to the Bloom filter.",
    ),
    c(
        "CF.EXISTS",
        "cuckoo filter",
        &["key", "item"],
        N,
        &[],
        "Whether `item` may be in the cuckoo filter.",
    ),
    c(
        "CF.MEXISTS",
        "cuckoo filter",
        &["key", "item"],
        Repeat(1),
        &[],
        "CF.EXISTS for several items.",
    ),
    c(
        "CF.COUNT",
        "cuckoo filter",
        &["key", "item"],
        N,
        &[],
        "About how often `item` was added to the cuckoo filter.",
    ),
    c("CF.INFO", "cuckoo filter", &["key"], N, &[], "About the cuckoo filter."),
    c(
        "CMS.QUERY",
        "count-min sketch",
        &["key", "item"],
        Repeat(1),
        &[],
        "About how often each item was counted.",
    ),
    c(
        "CMS.INFO",
        "count-min sketch",
        &["key"],
        N,
        &[],
        "About the count-min sketch: width, depth and total count.",
    ),
    c(
        "TOPK.QUERY",
        "top-k",
        &["key", "item"],
        Repeat(1),
        &[],
        "Whether each item is among the top k.",
    ),
    c(
        "TOPK.LIST",
        "top-k",
        &["key"],
        N,
        &[("WITHCOUNT", &[])],
        "The top k items, with their counts after WITHCOUNT.",
    ),
    c("TOPK.INFO", "top-k", &["key"], N, &[], "About the top-k sketch."),
    c(
        "TDIGEST.QUANTILE",
        "t-digest",
        &["key", "quantile"],
        Repeat(1),
        &[],
        "The values at the quantiles given (0 to 1).",
    ),
    c(
        "TDIGEST.CDF",
        "t-digest",
        &["key", "value"],
        Repeat(1),
        &[],
        "The fraction of observations at or below each value.",
    ),
    c(
        "TDIGEST.RANK",
        "t-digest",
        &["key", "value"],
        Repeat(1),
        &[],
        "How many observations are below each value.",
    ),
    c(
        "TDIGEST.REVRANK",
        "t-digest",
        &["key", "value"],
        Repeat(1),
        &[],
        "How many observations are above each value.",
    ),
    c(
        "TDIGEST.BYRANK",
        "t-digest",
        &["key", "rank"],
        Repeat(1),
        &[],
        "The values at the ranks given.",
    ),
    c(
        "TDIGEST.BYREVRANK",
        "t-digest",
        &["key", "rank"],
        Repeat(1),
        &[],
        "The values at the ranks given, counted from the top.",
    ),
    c(
        "TDIGEST.TRIMMED_MEAN",
        "t-digest",
        &["key", "low_cut_quantile", "high_cut_quantile"],
        N,
        &[],
        "The mean of the observations between two quantiles.",
    ),
    c("TDIGEST.MIN", "t-digest", &["key"], N, &[], "The smallest observation."),
    c("TDIGEST.MAX", "t-digest", &["key"], N, &[], "The largest observation."),
    c("TDIGEST.INFO", "t-digest", &["key"], N, &[], "About the t-digest."),
    // Vector sets (Redis 8).
    c(
        "VSIM",
        "vector set",
        &["key"],
        Free,
        &[
            ("ELE", &["element"]),
            ("FP32", &["blob"]),
            ("VALUES", &["num"]),
            ("WITHSCORES", &[]),
            ("WITHATTRIBS", &[]),
            ("COUNT", &["count"]),
            ("EF", &["search-exploration-factor"]),
            ("FILTER", &["expression"]),
            ("FILTER-EF", &["max-filtering-effort"]),
            ("TRUTH", &[]),
            ("NOTHREAD", &[]),
            ("EPSILON", &["delta"]),
        ],
        "The elements most similar to an element (ELE) or a vector (FP32 or VALUES).",
    ),
    c(
        "VCARD",
        "vector set",
        &["key"],
        N,
        &[],
        "How many elements the vector set has.",
    ),
    c(
        "VDIM",
        "vector set",
        &["key"],
        N,
        &[],
        "How many dimensions the vector set's vectors have.",
    ),
    c("VINFO", "vector set", &["key"], N, &[], "About the vector set."),
    c(
        "VEMB",
        "vector set",
        &["key", "element"],
        N,
        &[("RAW", &[])],
        "The vector of an element.",
    ),
    c(
        "VLINKS",
        "vector set",
        &["key", "element"],
        N,
        &[("WITHSCORES", &[])],
        "The neighbours of an element in the vector set's graph.",
    ),
    c(
        "VGETATTR",
        "vector set",
        &["key", "element"],
        N,
        &[],
        "The JSON attributes of an element.",
    ),
    c(
        "VISMEMBER",
        "vector set",
        &["key", "element"],
        N,
        &[],
        "Whether the element is in the vector set.",
    ),
    c(
        "VRANDMEMBER",
        "vector set",
        &["key", "[count]"],
        N,
        &[],
        "Random elements of the vector set.",
    ),
    // FalkorDB.
    c(
        "GRAPH.LIST",
        "graph",
        &[],
        N,
        &[],
        "The names of the graphs (FalkorDB).",
    ),
    c(
        "GRAPH.RO_QUERY",
        "graph",
        &["graph", "query"],
        Free,
        &[("TIMEOUT", &["milliseconds"])],
        "Runs a read-only Cypher query on a graph (FalkorDB); the server refuses any write inside it.",
    ),
];

/// The command called `name`, in any case.
pub fn lookup(name: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|c| c.name.eq_ignore_ascii_case(name))
}

/// The values a parameter takes from a fixed set.
fn choices(command: &str, parameter: &str) -> &'static [&'static str] {
    match (command, parameter) {
        ("OBJECT", "subcommand") => &["ENCODING", "REFCOUNT", "IDLETIME", "FREQ"],
        ("MEMORY", "subcommand") => &["USAGE"],
        ("XINFO", "subcommand") => &["STREAM", "GROUPS", "CONSUMERS"],
        ("BITCOUNT" | "BITPOS", "[unit]") => &["BYTE", "BIT"],
        (_, "unit" | "[unit]") => &["M", "KM", "FT", "MI"],
        (_, "type") => &["string", "list", "set", "zset", "hash", "stream", "ReJSON-RL"],
        (_, "SUM | MIN | MAX") => &["SUM", "MIN", "MAX"],
        ("BF.INFO", "[info]") => &["CAPACITY", "SIZE", "FILTERS", "ITEMS", "EXPANSION"],
        ("TS.MGET", "FILTER") => &["FILTER", "LATEST", "WITHLABELS", "SELECTED_LABELS"],
        (_, "encoding") => &["u8", "i8", "u16", "i16", "u32", "i32", "i64"],
        _ => &[],
    }
}

/// What an option word does.
fn option_summary(option: &str) -> &'static str {
    match option {
        "MATCH" => "Only names matching a glob pattern, such as `user:*`.",
        "COUNT" => "How many to return, or how much work each call does.",
        "TYPE" => "Only keys of this type.",
        "NOVALUES" => "Field names only, without their values.",
        "WITHSCORES" | "WITHSCORE" => "Return each member's score too.",
        "WITHVALUES" => "Return each field's value too.",
        "BYSCORE" => "`start` and `stop` are scores, not ranks.",
        "BYLEX" => "`start` and `stop` are lexical bounds (`[a`, `(a`, `-`, `+`).",
        "REV" => "Highest first.",
        "LIMIT" => "Skip `offset` results, then return at most `count`.",
        "RANK" => "Which match to start from; negative counts from the end.",
        "MAXLEN" => "Look at no more than this many elements.",
        "SAMPLES" => "How many nested values to sample; 0 counts them all.",
        "LEN" => "Only the length of the match.",
        "IDX" => "The positions of the matches.",
        "MINMATCHLEN" => "Skip matches shorter than this.",
        "WITHMATCHLEN" => "Give each match's length.",
        "BY" => "Sort by the values of other keys (`weight_*`).",
        "GET" => "Return values found through a pattern, or (BITFIELD_RO) read an integer.",
        "ASC" => "Smallest first.",
        "DESC" => "Largest first.",
        "ALPHA" => "Sort as text rather than numbers.",
        "FROMMEMBER" => "Search around a member.",
        "FROMLONLAT" => "Search around a longitude and latitude.",
        "BYRADIUS" => "Search within a radius.",
        "BYBOX" => "Search within a box.",
        "ANY" => "Stop at the first `count` found rather than the nearest.",
        "WITHCOORD" => "Return each member's coordinates.",
        "WITHDIST" => "Return each member's distance.",
        "WITHHASH" => "Return each member's geohash.",
        "WEIGHTS" => "A factor for each set's scores.",
        "AGGREGATE" => "How scores combine: SUM, MIN or MAX.",
        "FULL" => "Every detail of the stream.",
        "LATEST" => "Include the latest, still open, bucket of a compaction.",
        "WITHCOUNT" => "Give each item's count.",
        "TIMEOUT" => "Stop the query after this many milliseconds.",
        _ => "",
    }
}

/// Whether a parameter names a key, which completes from the catalog.
fn is_key(parameter: &str) -> bool {
    matches!(parameter, "key" | "key1" | "key2" | "graph")
}

/// The type of value each command's keys hold, as `TYPE` names it, so the
/// keys that fit come first.
fn key_type(command: &Command) -> Option<&'static str> {
    Some(match command.group {
        "string" | "bitmap" => "string",
        "hash" => "hash",
        "list" => "list",
        "set" => "set",
        "sorted set" | "geo" => "zset",
        "stream" => "stream",
        "json" => "ReJSON-RL",
        "time series" => "TSDB-TYPE",
        "graph" => "graphdata",
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Reading a line
// ---------------------------------------------------------------------------

/// What an argument is to its command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    /// A positional parameter, by index into the command's parameters.
    Param(usize),
    /// An option word, by index into the command's options.
    Option(usize),
    /// The `n`th value after an option word.
    Value(usize, usize),
    /// Anything a free-form command takes.
    Free,
    /// An argument the command does not take.
    Extra,
}

/// The role of each argument of `command` (the arguments after its name).
fn roles(command: &Command, args: &[String]) -> Vec<Role> {
    let mut out = Vec::with_capacity(args.len());
    let required = command.params.iter().filter(|p| !p.starts_with('[')).count();
    let option_at = |arg: &str| {
        command
            .options
            .iter()
            .position(|(word, _)| word.eq_ignore_ascii_case(arg))
    };
    // JSON.MGET's last argument is the path; every one before it a key.
    if command.name == "JSON.MGET" {
        return (0..args.len())
            .map(|i| Role::Param(usize::from(i + 1 == args.len() && i > 0)))
            .collect();
    }
    let mut param = 0;
    let mut i = 0;
    while i < args.len() {
        let option = if param >= required { option_at(&args[i]) } else { None };
        if let Some(o) = option {
            out.push(Role::Option(o));
            i += 1;
            let values = command.options[o].1.len();
            for v in 0..values {
                if i < args.len() {
                    out.push(Role::Value(o, v));
                    i += 1;
                }
            }
            continue;
        }
        let role = if param < command.params.len() {
            param += 1;
            Role::Param(param - 1)
        } else {
            match command.rest {
                Rest::Repeat(at) => Role::Param(at),
                Rest::Free => Role::Free,
                Rest::None => Role::Extra,
            }
        };
        out.push(role);
        i += 1;
    }
    out
}

/// One argument as written: its range in the statement and its text with
/// quotes and escapes taken out.
#[derive(Debug, Clone)]
struct Argument {
    range: Range<usize>,
    value: String,
    quoted: bool,
}

/// Split a line into its arguments, as the guard does but never failing.
fn split(text: &str) -> Vec<Argument> {
    lex(text)
        .into_iter()
        .scan(0usize, |at, lexeme| {
            let start = *at;
            *at += lexeme.len;
            Some((start, lexeme))
        })
        .filter(|(_, l)| l.kind != SyntaxKind::WHITESPACE)
        .map(|(start, l)| {
            let raw = &text[start..start + l.len];
            Argument {
                range: start..start + l.len,
                value: unquote(raw),
                quoted: raw.starts_with(['"', '\'']),
            }
        })
        .collect()
}

/// An argument's value: its quoted parts unescaped as redis-cli reads them.
fn unquote(raw: &str) -> String {
    let mut out = String::new();
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '"' && c != '\'' {
            out.push(c);
            continue;
        }
        let quote = c;
        while let Some(c) = chars.next() {
            if c == quote {
                break;
            }
            if c == '\\' && (quote == '"' || chars.peek() == Some(&'\'')) {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some(other) => out.push(other),
                    None => {}
                }
            } else {
                out.push(c);
            }
        }
    }
    out
}

/// Lexemes of one line: spaces and tabs, and words, each word running to
/// the next space with any quoted part inside it. A quote that never
/// closes makes the rest `UNTERMINATED`; text right after a closing quote
/// starts a word of its own, which the parser reports.
fn lex(text: &str) -> Vec<Lexeme> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        if matches!(bytes[i], b' ' | b'\t') {
            while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
                i += 1;
            }
            out.push(Lexeme {
                kind: SyntaxKind::WHITESPACE,
                len: i - start,
            });
            continue;
        }
        let mut kind = if matches!(bytes[i], b'"' | b'\'') {
            SyntaxKind::STRING
        } else {
            SyntaxKind::WORD
        };
        while i < bytes.len() && !matches!(bytes[i], b' ' | b'\t') {
            let quote = bytes[i];
            if quote != b'"' && quote != b'\'' {
                i += 1;
                continue;
            }
            i += 1;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'\\' && (quote == b'"' || bytes.get(i + 1) == Some(&b'\'')) {
                    i += 2;
                    continue;
                }
                i += 1;
                if bytes[i - 1] == quote {
                    closed = true;
                    break;
                }
            }
            i = i.min(bytes.len());
            if !closed {
                kind = SyntaxKind::UNTERMINATED;
            }
            // A quoted part ends its word.
            break;
        }
        // Keep lexemes on character boundaries.
        while !text.is_char_boundary(i) {
            i += 1;
        }
        out.push(Lexeme { kind, len: i - start });
    }
    out
}

/// Read one line into a tree whose tokens say what each argument is.
fn parse(text: &str) -> (Arc<Node>, Vec<SyntaxError>) {
    let lexemes = lex(text);
    let args = split(text);
    let values: Vec<String> = args.iter().map(|a| a.value.clone()).collect();
    let command = values.first().and_then(|name| lookup(name));
    let roles = command.map(|c| roles(c, &values[1..])).unwrap_or_default();
    let mut p = Parser::new(text, &lexemes);
    let root = p.start();
    let mut index = 0;
    let mut previous_end = None;
    let mut errors = Vec::new();
    let mut offset = 0;
    for lexeme in &lexemes {
        let start = offset;
        offset += lexeme.len;
        if lexeme.kind == SyntaxKind::WHITESPACE {
            continue;
        }
        if previous_end == Some(start) {
            errors.push(SyntaxError {
                range: start..offset,
                message: "a space must follow a quoted argument".into(),
            });
        }
        if lexeme.kind == SyntaxKind::UNTERMINATED {
            errors.push(SyntaxError {
                range: start..offset,
                message: "this quote is never closed".into(),
            });
        }
        let quoted_end = text[start..offset].ends_with(['"', '\'']) && lexeme.kind != SyntaxKind::UNTERMINATED;
        previous_end = quoted_end.then_some(offset);
        let kind = if index == 0 {
            COMMAND
        } else {
            let role = roles.get(index - 1).copied();
            match (command, role) {
                (Some(c), Some(Role::Param(at))) if c.name == "GRAPH.RO_QUERY" && at == 1 => EMBEDDED,
                (Some(c), Some(Role::Param(at))) if is_key(c.params.get(at).copied().unwrap_or("")) => COLLECTION,
                (_, Some(Role::Option(_))) => OPTION,
                _ if lexeme.kind != SyntaxKind::WORD => lexeme.kind,
                _ if is_number(&text[start..offset]) => SyntaxKind::NUMBER,
                _ => NAME,
            }
        };
        p.bump_as(kind);
        index += 1;
    }
    root.complete(&mut p, SyntaxKind::STATEMENT);
    let (tree, mut parse_errors) = p.finish();
    parse_errors.extend(errors);
    (tree, parse_errors)
}

fn is_number(word: &str) -> bool {
    let digits = word.strip_prefix(['-', '+']).unwrap_or(word);
    !digits.is_empty() && digits.parse::<f64>().is_ok() && !digits.starts_with(['i', 'I', 'n', 'N'])
}

// ---------------------------------------------------------------------------
// The service
// ---------------------------------------------------------------------------

pub static REDIS_KINDS: KindTable = KindTable {
    tokens: &[
        (COMMAND, TokenType::Function),
        (OPTION, TokenType::Keyword),
        (COLLECTION, TokenType::Variable),
        (EMBEDDED, TokenType::String),
        (SyntaxKind::STRING, TokenType::String),
        (SyntaxKind::UNTERMINATED, TokenType::String),
        (SyntaxKind::NUMBER, TokenType::Number),
        (SyntaxKind::LINE_COMMENT, TokenType::Comment),
        (SyntaxKind::DIRECTIVE, TokenType::Comment),
    ],
    folds: &[],
    symbols: &[(SyntaxKind::STATEMENT, SymbolKind::Event)],
};

/// The argument typed before `at`: where it starts in the document, and
/// its text up to `at`, quotes included. A quoted argument may hold
/// spaces (`"my key"`), so the line's own reading of its arguments says
/// where one starts; outside any, the word before the cursor does.
fn typed_argument<'q>(q: &'q Query<'_>, at: usize) -> (usize, &'q str) {
    let text = q.text();
    let at = at.min(text.len());
    if let Some((statement, rel)) = statement_at(q, at)
        && let Some(arg) = Line::of(statement)
            .args
            .iter()
            .find(|a| a.range.start < rel && rel <= a.range.end)
    {
        let start = statement.range.start + arg.range.start;
        return (start, &text[start..at]);
    }
    toolkit::typed_prefix(text, at, |c| !c.is_whitespace())
}

pub struct RedisService;

/// A line's command and arguments, with the cursor's place among them.
struct Line<'a> {
    statement: &'a Statement,
    args: Vec<Argument>,
    command: Option<&'static Command>,
    roles: Vec<Role>,
}

impl<'a> Line<'a> {
    fn of(statement: &'a Statement) -> Line<'a> {
        let args = split(&statement.text);
        let command = args.first().and_then(|a| lookup(&a.value));
        let values: Vec<String> = args.iter().skip(1).map(|a| a.value.clone()).collect();
        let roles = command.map(|c| roles(c, &values)).unwrap_or_default();
        Line {
            statement,
            args,
            command,
            roles,
        }
    }

    /// The argument the cursor is in or at the end of, by index.
    fn argument_at(&self, rel: usize) -> Option<usize> {
        self.args
            .iter()
            .position(|a| a.range.start <= rel && rel <= a.range.end)
    }

    /// The index the next argument typed at `rel` would have.
    fn index_at(&self, rel: usize) -> usize {
        self.argument_at(rel)
            .unwrap_or_else(|| self.args.iter().filter(|a| a.range.end <= rel).count())
    }

    /// The role an argument at index `index` (from the command name, which
    /// is 0) has, typed or about to be.
    fn role(&self, index: usize, typed: Option<&str>) -> Option<Role> {
        let command = self.command?;
        let mut values: Vec<String> = self
            .args
            .iter()
            .skip(1)
            .take(index.saturating_sub(1))
            .map(|a| a.value.clone())
            .collect();
        values.push(typed.unwrap_or("").to_string());
        roles(command, &values).last().copied()
    }
}

impl LanguageService for RedisService {
    fn features(&self) -> Features {
        Features::COMPLETION
            .union(Features::HOVER)
            .union(Features::SIGNATURE_HELP)
            .union(Features::FORMATTING)
            .union(Features::RANGE_FORMATTING)
            .union(Features::INLAY_HINTS)
    }

    fn parse_statement(&self, text: &str, _language: QueryLanguage) -> (Arc<Node>, Vec<SyntaxError>) {
        parse(text)
    }

    fn kinds(&self) -> &'static KindTable {
        &REDIS_KINDS
    }

    fn completion_range(&self, q: &Query<'_>, at: usize) -> Option<Range<usize>> {
        match embedded::completion_range(q, at) {
            Some(inside) => inside,
            None => {
                let (start, typed) = typed_argument(q, at);
                Some(start..start + typed.len())
            }
        }
    }

    fn completion(&self, q: &Query<'_>, at: usize) -> CompletionList {
        if let Some(list) = embedded::completion(q, at) {
            return list;
        }
        let (prefix_start, prefix) = typed_argument(q, at);
        let mut out = Vec::new();
        let mut more = false;
        let line = statement_at(q, at).map(|(statement, rel)| (Line::of(statement), rel));
        let index = line.as_ref().map_or(0, |(line, rel)| {
            let before = rel.saturating_sub(at - prefix_start);
            line.args.iter().filter(|a| a.range.end <= before).count()
        });
        if index == 0 {
            for command in COMMANDS {
                if starts_with_ignore_case(command.name, prefix) {
                    out.push(Completion {
                        label: toolkit::cased(command.name, prefix),
                        kind: CompletionKind::Function,
                        detail: syntax(command),
                        filter_text: None,
                        rank: 0,
                        snippet: None,
                    });
                }
            }
            return completion_list(out);
        }
        let Some((line, _)) = line else {
            return CompletionList::default();
        };
        let Some(command) = line.command else {
            return CompletionList::default();
        };
        let role = line.role(index, Some(prefix));
        let parameter = match role {
            Some(Role::Param(at)) => command.params.get(at).copied(),
            Some(Role::Value(o, v)) => command.options[o].1.get(v).copied(),
            _ => None,
        };
        // Option words, where one may stand.
        let used: Vec<String> = line.args.iter().map(|a| a.value.to_ascii_uppercase()).collect();
        let options_allowed = match role {
            Some(Role::Option(_) | Role::Extra | Role::Free) => true,
            Some(Role::Param(at)) => {
                command.params[at..].iter().all(|p| p.starts_with('[')) || at >= command.params.len()
            }
            _ => false,
        };
        if options_allowed {
            for (word, values) in command.options {
                if starts_with_ignore_case(word, prefix) && (!used.contains(&word.to_string()) || *word == "GET") {
                    let detail = if values.is_empty() {
                        option_summary(word).to_string()
                    } else {
                        format!("{word} {}", values.join(" "))
                    };
                    out.push(Completion {
                        label: toolkit::cased(word, prefix),
                        kind: CompletionKind::Keyword,
                        detail,
                        filter_text: None,
                        rank: 1,
                        snippet: None,
                    });
                }
            }
        }
        if let Some(parameter) = parameter {
            for choice in choices(command.name, parameter) {
                if starts_with_ignore_case(choice, prefix) {
                    out.push(Completion {
                        label: choice.to_string(),
                        kind: CompletionKind::Keyword,
                        detail: parameter.to_string(),
                        filter_text: None,
                        rank: 0,
                        snippet: None,
                    });
                }
            }
            if is_key(parameter) {
                more |= key_items(q.catalog, prefix, key_type(command), &mut out);
            }
            if parameter == "pattern" {
                pattern_items(q.catalog, prefix, &mut out);
            }
        }
        let mut list = completion_list(out);
        list.incomplete |= more;
        list
    }

    fn completion_documentation(&self, _q: &Query<'_>, label: &str) -> Option<String> {
        lookup(label).map(card).or_else(|| {
            let summary = option_summary(&label.to_ascii_uppercase());
            (!summary.is_empty()).then(|| summary.to_string())
        })
    }

    fn hover(&self, q: &Query<'_>, at: usize) -> Option<Hover> {
        if let Some(hover) = embedded::hover(q, at) {
            return Some(hover);
        }
        let (statement, rel) = statement_at(q, at)?;
        let line = Line::of(statement);
        let index = line.argument_at(rel)?;
        let arg = &line.args[index];
        let range = Some(statement.range.start + arg.range.start..statement.range.start + arg.range.end);
        if index == 0 {
            let markdown = match line.command {
                Some(command) => card(command),
                None => format!(
                    "`{}` is not one of the read commands gridpnt runs, so it is refused. gridpnt runs only commands that read, such as GET, HGETALL, SCAN and ZRANGE.",
                    arg.value
                ),
            };
            return Some(Hover { markdown, range });
        }
        let command = line.command?;
        let markdown = match line.roles.get(index - 1)? {
            Role::Option(o) => {
                let (word, values) = command.options[*o];
                let mut md = format!("**{word}**");
                if !values.is_empty() {
                    md.push_str(&format!(" `{}`", values.join(" ")));
                }
                md.push_str(&format!(" — option of {}", command.name));
                let summary = option_summary(word);
                if !summary.is_empty() {
                    md.push_str(&format!("\n\n{summary}"));
                }
                md
            }
            Role::Param(p) if is_key(command.params[*p]) => {
                key_card(q.catalog, &arg.value).unwrap_or_else(|| format!("**key** `{}`", arg.value))
            }
            Role::Param(p) => format!(
                "`{}`: parameter of {}",
                command.params[*p].trim_matches(['[', ']']),
                syntax_line(command)
            ),
            Role::Value(o, v) => format!(
                "`{}` of {} in {}",
                command.options[*o].1[*v], command.options[*o].0, command.name
            ),
            Role::Free => return None,
            Role::Extra => format!("{} does not take this argument: {}", command.name, syntax_line(command)),
        };
        Some(Hover { markdown, range })
    }

    fn signature_help(&self, q: &Query<'_>, at: usize) -> Option<SignatureHelp> {
        if embedded::inside(q, at) {
            return embedded::signature_help(q, at);
        }
        let (statement, rel) = statement_at(q, at)?;
        let line = Line::of(statement);
        let command = line.command?;
        let index = line.index_at(rel);
        if index == 0 {
            return None;
        }
        let typed = line.argument_at(rel).map(|i| line.args[i].value.clone());
        let parameters = parameter_labels(command);
        let active_parameter = match line.role(index, typed.as_deref()) {
            Some(Role::Param(p)) => p.min(command.params.len()),
            Some(Role::Option(o) | Role::Value(o, _)) => {
                command.params.len() + usize::from(command.rest != Rest::None) + o
            }
            _ => parameters.len(),
        };
        Some(SignatureHelp {
            signatures: vec![SignatureInfo {
                label: syntax_line(command),
                documentation: command.summary.to_string(),
                parameters,
            }],
            active_signature: 0,
            active_parameter,
        })
    }

    fn definition(&self, q: &Query<'_>, at: usize) -> Vec<Range<usize>> {
        embedded::ranges(q, at, |s, q, at| s.definition(q, at))
    }

    fn references(&self, q: &Query<'_>, at: usize, include_declaration: bool) -> Vec<Range<usize>> {
        embedded::ranges(q, at, |s, q, at| s.references(q, at, include_declaration))
    }

    fn highlights(&self, q: &Query<'_>, at: usize) -> Vec<Highlight> {
        embedded::highlights(q, at)
    }

    fn diagnostics(&self, q: &Query<'_>) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        // Text the guard refused is reported by the guard's own verdict;
        // the parser's word on the same text would only repeat it.
        let refused: Vec<&Statement> = q
            .analysis
            .statements
            .iter()
            .filter(|s| !s.verdict.allowed_read_only())
            .collect();
        out.extend(syntax_errors(q).into_iter().filter(|d| {
            !refused
                .iter()
                .any(|s| s.range.start <= d.range.start && d.range.end <= s.range.end)
        }));
        for statement in refused {
            if let Some(found) = arity(statement) {
                out.push(found);
            }
        }
        out.extend(embedded::diagnostics(q));
        out
    }

    fn code_actions(&self, q: &Query<'_>, range: Range<usize>) -> Vec<CodeAction> {
        let Some((statement, _)) = statement_at(q, range.start) else {
            return Vec::new();
        };
        let line = Line::of(statement);
        let Some(first) = line.args.first() else {
            return Vec::new();
        };
        let start = statement.range.start;
        let name_range = start + first.range.start..start + first.range.end;
        let mut out = Vec::new();
        if line.command.is_none() {
            if let Some(action) = read_only_alternative(&line, start) {
                out.push(action);
            } else if let Some(near) = closest(&first.value, COMMANDS.iter().map(|c| c.name)) {
                out.push(CodeAction {
                    title: words::change_to(near),
                    kind: "quickfix",
                    edits: vec![Edit {
                        range: name_range,
                        new_text: near.to_string(),
                    }],
                    command: None,
                });
            }
        }
        out
    }

    fn format(&self, q: &Query<'_>, range: Option<Range<usize>>) -> Vec<Edit> {
        toolkit::format_statements(q, range, |statement| {
            // One space between arguments; a line the guard cannot read is
            // left as it is.
            if statement
                .tree
                .tokens(0)
                .iter()
                .any(|t| t.item.kind == SyntaxKind::UNTERMINATED)
            {
                return None;
            }
            let args = split(&statement.text);
            Some(
                args.iter()
                    .map(|a| &statement.text[a.range.clone()])
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        })
    }

    fn inlay_hints(&self, q: &Query<'_>, range: Range<usize>) -> Vec<InlayHint> {
        let mut out = Vec::new();
        for statement in &q.analysis.statements {
            if statement.range.end < range.start || statement.range.start > range.end {
                continue;
            }
            let line = Line::of(statement);
            let Some(command) = line.command else { continue };
            for (arg, role) in line.args.iter().skip(1).zip(&line.roles) {
                let Role::Param(p) = role else { continue };
                let name = command.params[*p].trim_matches(['[', ']']);
                let offset = statement.range.start + arg.range.start;
                if !arg.quoted && is_number(&arg.value) && range.contains(&offset) {
                    out.push(InlayHint {
                        offset,
                        label: format!("{name}:"),
                    });
                }
            }
        }
        out
    }

    fn semantic_tokens(&self, q: &Query<'_>, range: Option<Range<usize>>) -> Vec<SemanticToken> {
        let mut tokens = crate::lsp::features::semantic_tokens(&q.analysis.tree, &REDIS_KINDS, range.clone());
        embedded::semantic_tokens(q, range, &mut tokens);
        tokens
    }
}

/// A command's arguments as Redis's documentation writes them.
fn syntax(command: &Command) -> String {
    parameter_labels(command).join(" ")
}

/// `NAME arguments`.
fn syntax_line(command: &Command) -> String {
    let rest = syntax(command);
    if rest.is_empty() {
        command.name.to_string()
    } else {
        format!("{} {rest}", command.name)
    }
}

/// The parameters for signature help: the positional ones, what repeats,
/// then each option.
fn parameter_labels(command: &Command) -> Vec<String> {
    let mut out: Vec<String> = command.params.iter().map(|p| p.to_string()).collect();
    match command.rest {
        Rest::Repeat(at) => out.push(format!("[{} ...]", command.params[at].trim_matches(['[', ']']))),
        Rest::Free => out.push("[...]".into()),
        Rest::None => {}
    }
    for (word, values) in command.options {
        if values.is_empty() {
            out.push(format!("[{word}]"));
        } else {
            out.push(format!("[{word} {}]", values.join(" ")));
        }
    }
    out
}

/// A command's hover card.
fn card(command: &Command) -> String {
    format!(
        "```redis\n{}\n```\n\n{}\n\n*{}, read*",
        syntax_line(command),
        command.summary,
        command.group
    )
}

/// The keys of every cached database that match `prefix`, the keys of
/// type `wanted` first. True when more matched than fit.
fn key_items(view: &View, prefix: &str, wanted: Option<&str>, out: &mut Vec<Completion>) -> bool {
    let databases: Vec<String> = view
        .cached(&[])
        .map(|dbs| {
            dbs.iter()
                .filter(|d| d.kind == NodeKind::Schema)
                .map(|d| d.name.clone())
                .collect()
        })
        .unwrap_or_default();
    let mut more = false;
    for db in databases {
        let Some(keys) = view.cached(std::slice::from_ref(&db)) else {
            continue;
        };
        let typed: Vec<&CatalogNode> = keys.iter().filter(|k| k.kind == NodeKind::Table).collect();
        let (found, over) = best(
            typed.into_iter(),
            |node: &CatalogNode| &node.name,
            prefix.trim_start_matches(['"', '\'']),
        );
        more |= over;
        for (rank, node) in found {
            let fits = wanted.is_none_or(|w| node.detail.split(',').next().is_some_and(|t| t.eq_ignore_ascii_case(w)));
            out.push(Completion {
                label: quote_key(&node.name),
                kind: CompletionKind::Variable,
                detail: format!("{} (db {db})", node.detail),
                filter_text: None,
                rank: rank + if fits { 0 } else { 2 },
                snippet: None,
            });
        }
    }
    more
}

/// Patterns for `MATCH`: each cached key's first part before a `:`, with
/// `*` after it.
fn pattern_items(view: &View, prefix: &str, out: &mut Vec<Completion>) {
    let mut seen = std::collections::BTreeSet::new();
    for (path, nodes) in view.listings() {
        if path.len() != 1 {
            continue;
        }
        for node in nodes.iter().filter(|n| n.kind == NodeKind::Table) {
            if let Some((head, _)) = node.name.split_once(':') {
                seen.insert(format!("{head}:*"));
            }
        }
    }
    for pattern in seen {
        out.extend(toolkit::name_item(
            &pattern,
            CompletionKind::Keyword,
            "pattern",
            prefix,
            1,
        ));
    }
}

/// A key as an argument: as it is when plain, else double-quoted, as the
/// catalog writes keys that need it.
fn quote_key(name: &str) -> String {
    let plain = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_:.@/-".contains(&b))
        && !name.contains("--")
        && !name.contains("//");
    if plain || name.starts_with('"') {
        name.to_string()
    } else {
        format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

/// What the catalog says of the key `name`.
fn key_card(view: &View, name: &str) -> Option<String> {
    let databases = view.cached(&[])?;
    for db in databases.iter().filter(|d| d.kind == NodeKind::Schema) {
        if let Some(node) = cached_node(view, std::slice::from_ref(&db.name), name) {
            return Some(format!(
                "**key** `{}` — {} (database {})",
                node.name, node.detail, db.name
            ));
        }
    }
    None
}

/// Where and why the arguments of a refused line do not fit its command.
fn arity(statement: &Statement) -> Option<Diagnostic> {
    let line = Line::of(statement);
    let command = line.command?;
    let start = statement.range.start;
    let whole = start + line.args[0].range.start..start + line.args.last()?.range.end;
    let usage = syntax_line(command);
    let diagnostic = |range: Range<usize>, message: String| Diagnostic {
        range,
        severity: Severity::Error,
        message,
        code: Some("arity".into()),
    };
    // An argument the command does not take.
    for (arg, role) in line.args.iter().skip(1).zip(&line.roles) {
        if *role == Role::Extra {
            return Some(diagnostic(
                start + arg.range.start..start + arg.range.end,
                format!("{} does not take `{}`: {usage}", command.name, arg.value),
            ));
        }
    }
    // Parameters left out.
    let given = line.roles.iter().filter(|r| matches!(r, Role::Param(_))).count();
    let required: Vec<&str> = command.params.iter().filter(|p| !p.starts_with('[')).copied().collect();
    if given < required.len() {
        let missing = required[given..].join(" ");
        return Some(diagnostic(whole, format!("{} needs {missing}: {usage}", command.name)));
    }
    // An option without all its values.
    for (i, role) in line.roles.iter().enumerate() {
        let Role::Option(o) = role else { continue };
        let (word, values) = command.options[*o];
        let given = line.roles[i + 1..]
            .iter()
            .take_while(|r| matches!(r, Role::Value(v, _) if v == o))
            .count();
        if given < values.len() {
            let arg = &line.args[i + 1];
            return Some(diagnostic(
                start + arg.range.start..start + arg.range.end,
                format!("{word} takes {}", values.join(" ")),
            ));
        }
    }
    if command.name == "FT.AGGREGATE" {
        return Some(diagnostic(
            whole,
            "FT.AGGREGATE runs without WITHCURSOR, whose cursor would stay open on the server".into(),
        ));
    }
    Some(diagnostic(whole, format!("gridpnt runs {} as: {usage}", command.name)))
}

/// A read command that does what a refused one was asked to.
fn read_only_alternative(line: &Line<'_>, start: usize) -> Option<CodeAction> {
    let name = line.args.first()?.value.to_ascii_uppercase();
    let whole = start + line.args[0].range.start..start + line.args.last()?.range.end;
    let name_range = start + line.args[0].range.start..start + line.args[0].range.end;
    let rest = |from: usize| -> String {
        line.args
            .iter()
            .skip(from)
            .map(|a| &line.statement.text[a.range.clone()])
            .collect::<Vec<_>>()
            .join(" ")
    };
    let rename = |to: &str| CodeAction {
        title: format!("Use {}, which only reads", words::code(to)),
        kind: "quickfix",
        edits: vec![Edit {
            range: name_range.clone(),
            new_text: to.to_string(),
        }],
        command: None,
    };
    let writes = |words: &[&str]| {
        line.args
            .iter()
            .skip(1)
            .any(|a| words.iter().any(|w| a.value.eq_ignore_ascii_case(w)))
    };
    Some(match name.as_str() {
        "KEYS" => {
            let pattern = line.args.get(1).map_or("*".to_string(), |_| rest(1));
            CodeAction {
                title: "Browse the keys with `SCAN`".into(),
                kind: "quickfix",
                edits: vec![Edit {
                    range: whole,
                    new_text: format!("SCAN 0 MATCH {pattern} COUNT 1000"),
                }],
                command: None,
            }
        }
        "SORT" if !writes(&["STORE"]) => rename("SORT_RO"),
        "GEORADIUS" if !writes(&["STORE", "STOREDIST"]) => rename("GEORADIUS_RO"),
        "GEORADIUSBYMEMBER" if !writes(&["STORE", "STOREDIST"]) => rename("GEORADIUSBYMEMBER_RO"),
        "BITFIELD" if !writes(&["SET", "INCRBY", "OVERFLOW"]) => rename("BITFIELD_RO"),
        "GRAPH.QUERY" => rename("GRAPH.RO_QUERY"),
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// The Cypher inside GRAPH.RO_QUERY
// ---------------------------------------------------------------------------

/// FalkorDB's `GRAPH.RO_QUERY graph "query"` holds a Cypher query. Requests
/// inside the string are answered by the Cypher service, on the string's
/// unquoted text, and the answers mapped back into the line: completion,
/// hover, signature help, definition, references, highlights, the
/// service's own diagnostics and semantic tokens.
///
/// The service is whatever `service::for_dialect` gives the Cypher profile
/// (the `cypher` engine of this module), so this module needs no change
/// when that engine does. It reads the query without a catalog: a Redis
/// connection's catalog lists keys, not a graph's labels.
mod embedded {
    use super::*;

    /// The query string of a `GRAPH.RO_QUERY` line: its text unescaped, and
    /// for each byte of it (and its end) the document offset it came from.
    pub(super) struct Embedded {
        pub(super) text: String,
        pub(super) map: Vec<usize>,
        /// The string token, quotes included, in the document.
        pub(super) token: Range<usize>,
        /// Whether the closing quote is there.
        closed: bool,
    }

    impl Embedded {
        /// The offset in the embedded text of a document offset.
        fn inner(&self, at: usize) -> Option<usize> {
            if at < self.token.start || at > self.token.end {
                return None;
            }
            Some(self.map.iter().position(|&m| m >= at).unwrap_or(self.text.len()))
        }

        fn outer(&self, range: &Range<usize>) -> Range<usize> {
            let at = |i: usize| self.map.get(i).copied().unwrap_or(self.token.end);
            at(range.start)..at(range.end).max(at(range.start))
        }
    }

    fn cypher() -> (&'static dialect::Dialect, &'static dyn LanguageService) {
        let dialect = dialect::by_name("cypher").unwrap_or_else(dialect::generic);
        (dialect, service::for_dialect(dialect))
    }

    /// The query string of the statement around `at`, if it is in one.
    fn find(q: &Query<'_>, at: usize) -> Option<Embedded> {
        let (statement, _) = statement_at(q, at)?;
        let found = of(statement)?;
        let before_end = if found.closed {
            at < found.token.end
        } else {
            at <= found.token.end
        };
        (found.token.start < at && before_end).then_some(found)
    }

    pub(super) fn of(statement: &Statement) -> Option<Embedded> {
        let line = Line::of(statement);
        if line.command?.name != "GRAPH.RO_QUERY" {
            return None;
        }
        let arg = line.args.get(2)?;
        let raw = &statement.text[arg.range.clone()];
        let quote = raw.chars().next().filter(|c| *c == '"' || *c == '\'')?;
        let base = statement.range.start + arg.range.start;
        let mut text = String::new();
        let mut map = Vec::new();
        let bytes = raw.as_bytes();
        let mut i = 1;
        while i < bytes.len() {
            if bytes[i] == quote as u8 {
                break;
            }
            let escaped = bytes[i] == b'\\' && (quote == '"' || bytes.get(i + 1) == Some(&b'\''));
            let from = i;
            let c = if escaped {
                i += 1;
                match bytes.get(i) {
                    Some(b'n') => '\n',
                    Some(b't') => '\t',
                    _ => raw[i..].chars().next().unwrap_or(' '),
                }
            } else {
                raw[i..].chars().next().unwrap_or(' ')
            };
            let width = if escaped { 1 } else { c.len_utf8() };
            for _ in 0..c.len_utf8() {
                map.push(base + from);
            }
            text.push(c);
            i += width.max(raw[i..].chars().next().map_or(1, char::len_utf8));
        }
        map.push(base + i.min(raw.len()));
        Some(Embedded {
            text,
            map,
            token: base..base + raw.len(),
            closed: i < raw.len(),
        })
    }

    /// Answer `ask` for the query string around `at` with the Cypher
    /// service, on a document of its own.
    fn with<R>(q: &Query<'_>, found: &Embedded, ask: impl FnOnce(&dyn LanguageService, &Query<'_>) -> R) -> R {
        let (dialect, service) = cypher();
        let context = Context {
            connection: None,
            dialect,
            directive: None,
            body_start: 0,
            chosen_by: "GRAPH.RO_QUERY",
            notes: Vec::new(),
        };
        let document = Document::new(&q.document.uri, "cypher", q.document.version, found.text.clone());
        let analysis = analysis::analyze(&found.text, &context, None);
        let catalog = View::empty();
        let inner = Query {
            document: &document,
            analysis: &analysis,
            context: &context,
            catalog: &catalog,
            cancel: q.cancel,
        };
        ask(service, &inner)
    }

    pub(super) fn inside(q: &Query<'_>, at: usize) -> bool {
        find(q, at).is_some()
    }

    pub(super) fn completion(q: &Query<'_>, at: usize) -> Option<CompletionList> {
        let found = find(q, at)?;
        let inner = found.inner(at)?;
        Some(with(q, &found, |service, q| service.completion(q, inner)))
    }

    /// What a completion in the query string replaces, as the Cypher
    /// service says: `Some(None)` when the cursor is in the string but
    /// that service leaves the range to the editor.
    pub(super) fn completion_range(q: &Query<'_>, at: usize) -> Option<Option<Range<usize>>> {
        let found = find(q, at)?;
        let inner = found.inner(at)?;
        let range = with(q, &found, |service, q| service.completion_range(q, inner));
        Some(range.map(|range| found.outer(&range)))
    }

    pub(super) fn hover(q: &Query<'_>, at: usize) -> Option<Hover> {
        let found = find(q, at)?;
        let inner = found.inner(at)?;
        let hover = with(q, &found, |service, q| service.hover(q, inner))?;
        Some(Hover {
            markdown: hover.markdown,
            range: hover.range.map(|r| found.outer(&r)),
        })
    }

    pub(super) fn signature_help(q: &Query<'_>, at: usize) -> Option<SignatureHelp> {
        let found = find(q, at)?;
        let inner = found.inner(at)?;
        with(q, &found, |service, q| service.signature_help(q, inner))
    }

    pub(super) fn ranges(
        q: &Query<'_>,
        at: usize,
        ask: impl FnOnce(&dyn LanguageService, &Query<'_>, usize) -> Vec<Range<usize>>,
    ) -> Vec<Range<usize>> {
        let Some(found) = find(q, at) else {
            return Vec::new();
        };
        let Some(inner) = found.inner(at) else {
            return Vec::new();
        };
        with(q, &found, |service, q| ask(service, q, inner))
            .iter()
            .map(|r| found.outer(r))
            .collect()
    }

    pub(super) fn highlights(q: &Query<'_>, at: usize) -> Vec<Highlight> {
        let Some(found) = find(q, at) else {
            return Vec::new();
        };
        let Some(inner) = found.inner(at) else {
            return Vec::new();
        };
        with(q, &found, |service, q| service.highlights(q, inner))
            .into_iter()
            .map(|h| Highlight {
                range: found.outer(&h.range),
                write: h.write,
            })
            .collect()
    }

    /// The Cypher service's own diagnostics (its syntax errors), not the
    /// Cypher guard's: FalkorDB itself refuses a write inside RO_QUERY.
    pub(super) fn diagnostics(q: &Query<'_>) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for statement in &q.analysis.statements {
            let Some(found) = of(statement) else { continue };
            let found_diagnostics = with(q, &found, |service, q| service.diagnostics(q));
            out.extend(found_diagnostics.into_iter().map(|d| Diagnostic {
                range: found.outer(&d.range),
                ..d
            }));
        }
        out
    }

    /// The Cypher service's semantic tokens in place of the string's own,
    /// when that service has a kind table of its own (the generic one
    /// colours nothing a string does not).
    pub(super) fn semantic_tokens(q: &Query<'_>, range: Option<Range<usize>>, tokens: &mut Vec<SemanticToken>) {
        let (_, service) = cypher();
        if std::ptr::eq(service.kinds(), &BASIC_KINDS) {
            return;
        }
        for statement in &q.analysis.statements {
            let Some(found) = of(statement) else { continue };
            if let Some(range) = &range
                && (found.token.end <= range.start || found.token.start >= range.end)
            {
                continue;
            }
            let inner = with(q, &found, |service, q| service.semantic_tokens(q, None));
            if inner.is_empty() {
                continue;
            }
            tokens.retain(|t| t.range != found.token);
            tokens.extend(inner.into_iter().map(|t| SemanticToken {
                range: found.outer(&t.range),
                token_type: t.token_type,
            }));
        }
        tokens.sort_by_key(|t| t.range.start);
    }
}

#[cfg(test)]
mod tests {
    use super::super::toolkit::fixture::Fixture;
    use super::*;
    use crate::guard;

    const KEYS: &[super::super::toolkit::fixture::Listing<'static>] = &[
        (&[], &[("0", NodeKind::Schema, "")]),
        (
            &["0"],
            &[
                ("user:1", NodeKind::Table, "hash"),
                ("user:2", NodeKind::Table, "hash, TTL 60s"),
                ("visits", NodeKind::Table, "string"),
                ("my key", NodeKind::Table, "string"),
                ("ranking", NodeKind::Table, "zset"),
            ],
        ),
    ];

    #[test]
    fn every_command_in_the_table_is_one_the_guard_runs() {
        for command in COMMANDS {
            // The fewest arguments the table says it takes.
            let mut line = command.name.to_string();
            for param in command.params.iter().filter(|p| !p.starts_with('[')) {
                line.push(' ');
                line.push_str(match *param {
                    "numkeys" => "1",
                    "subcommand" => choices(command.name, "subcommand")[0],
                    "cursor" | "start" | "stop" | "end" | "index" | "offset" | "count" | "bit" => "0",
                    "unit" => "km",
                    "FILTER" => "FILTER",
                    _ => "x",
                });
            }
            if command.name == "GEOSEARCH" {
                line.push_str(" FROMMEMBER a BYRADIUS 1 km");
            }
            if command.name == "BITFIELD_RO" {
                line.push_str(" GET u8 0");
            }
            if command.name == "TS.MRANGE" || command.name == "TS.MREVRANGE" {
                line.push_str(" FILTER a=1");
            }
            if command.name == "VSIM" {
                line.push_str(" ELE a");
            }
            let verdict = guard::classify_in(QueryLanguage::Redis, &line);
            assert!(verdict.allowed_read_only(), "{line}: {}", verdict.reason);
        }
    }

    #[test]
    fn arguments_get_roles_from_their_command() {
        let f = Fixture::new("redis", "ZRANGE ranking 0 -1 WITHSCORES");
        let kinds: Vec<SyntaxKind> = toolkit::significant(&f.analysis.statements[0].tree, 0)
            .iter()
            .map(|t| t.item.kind)
            .collect();
        assert_eq!(
            kinds,
            [COMMAND, COLLECTION, SyntaxKind::NUMBER, SyntaxKind::NUMBER, OPTION]
        );
        let quoted = Fixture::new("redis", "GET \"a b\" x\"y z\"");
        assert_eq!(split(quoted.text())[1].value, "a b");
        assert_eq!(split(quoted.text())[2].value, "xy z");
    }

    #[test]
    fn commands_complete_at_the_start_of_a_line() {
        let f = Fixture::new("redis", "hge‸");
        assert_eq!(f.labels(), ["hget", "hgetall"]);
        // Only reads: nothing that writes is offered.
        let f = Fixture::new("redis", "SE‸");
        assert!(f.labels().is_empty(), "{:?}", f.labels());
    }

    #[test]
    fn keys_complete_from_the_catalog_with_the_right_type_first() {
        let f = Fixture::with_catalog("redis", "HGETALL ‸", KEYS);
        let labels = f.labels();
        assert_eq!(&labels[..2], ["user:1", "user:2"]);
        assert!(labels.contains(&"\"my key\"".to_string()), "{labels:?}");
        let f = Fixture::with_catalog("redis", "GET vis‸", KEYS);
        assert_eq!(f.labels(), ["visits"]);
        // Options once the parameters are given, and patterns after MATCH.
        let f = Fixture::with_catalog("redis", "ZRANGE ranking 0 -1 W‸", KEYS);
        assert_eq!(f.labels(), ["WITHSCORES"]);
        let f = Fixture::with_catalog("redis", "SCAN 0 MATCH ‸", KEYS);
        assert_eq!(f.labels(), ["user:*"]);
        let f = Fixture::new("redis", "OBJECT ‸");
        assert_eq!(f.labels(), ["ENCODING", "FREQ", "IDLETIME", "REFCOUNT"]);
        // A quoted key typed with a space in it is one argument: it is
        // matched, and replaced, from its opening quote.
        let f = Fixture::with_catalog("redis", "GET \"my k‸", KEYS);
        assert_eq!(f.labels(), ["\"my key\""]);
        let q = f.query();
        assert_eq!(f.service().completion_range(&q, f.cursor), Some(4..9));
    }

    #[test]
    fn hover_signature_and_hints_explain_the_arguments() {
        let f = Fixture::with_catalog("redis", "HGET‸ALL user:1", KEYS);
        assert!(f.hover().contains("HGETALL key"), "{}", f.hover());
        let f = Fixture::with_catalog("redis", "HGETALL user‸:2", KEYS);
        assert_eq!(f.hover(), "**key** `user:2` — hash, TTL 60s (database 0)");
        let f = Fixture::new("redis", "SET‸ a b");
        assert!(f.hover().contains("not one of the read commands"), "{}", f.hover());
        let f = Fixture::new("redis", "LRANGE l 0 ‸");
        let help = f.service().signature_help(&f.query(), f.cursor).unwrap();
        assert_eq!(help.signatures[0].label, "LRANGE key start stop");
        assert_eq!(help.active_parameter, 2);
        let f = Fixture::new("redis", "ZRANGE z 0 1 LIMIT ‸");
        let help = f.service().signature_help(&f.query(), f.cursor).unwrap();
        assert_eq!(
            help.signatures[0].parameters[help.active_parameter],
            "[LIMIT offset count]"
        );
        let f = Fixture::new("redis", "LRANGE l 0 9");
        let hints: Vec<String> = f
            .service()
            .inlay_hints(&f.query(), 0..f.text().len())
            .into_iter()
            .map(|h| h.label)
            .collect();
        assert_eq!(hints, ["start:", "stop:"]);
    }

    #[test]
    fn wrong_arity_is_pointed_at_only_where_the_guard_refuses() {
        let f = Fixture::new(
            "redis",
            "GET a b\nHGET h\nZRANGE z 0 1 STORE\nZRANGE z 0 1 LIMIT 0\nGET a",
        );
        assert_eq!(
            f.messages(),
            [
                "GET does not take `b`: GET key",
                "HGET needs field: HGET key field",
                "ZRANGE does not take `STORE`: ZRANGE key start stop [BYSCORE] [BYLEX] [REV] [LIMIT offset count] [WITHSCORES]",
                "LIMIT takes offset count",
            ]
        );
        let ranges: Vec<String> = f.texts(&f.diagnostics().iter().map(|d| d.range.clone()).collect::<Vec<_>>());
        assert_eq!(ranges[0], "b");
    }

    #[test]
    fn refused_commands_offer_the_read_that_does_the_same() {
        let f = Fixture::new("redis", "KEYS user:*‸");
        let actions = f.actions();
        assert_eq!(actions[0].title, "Browse the keys with `SCAN`");
        assert_eq!(f.apply(actions[0].edits.clone()), "SCAN 0 MATCH user:* COUNT 1000");
        let f = Fixture::new("redis", "SORT list DESC‸");
        assert_eq!(f.apply(f.actions()[0].edits.clone()), "SORT_RO list DESC");
        let f = Fixture::new("redis", "HGETAL h‸");
        assert_eq!(f.actions()[0].title, "Change to `HGETALL`");
    }

    #[test]
    fn formatting_leaves_one_space_between_arguments() {
        let f = Fixture::new("redis", "GET   a\nMGET\ta  \"b  c\"\nGET 'open");
        assert_eq!(f.formatted(), "GET a\nMGET a \"b  c\"\nGET 'open");
    }

    #[test]
    fn the_graph_query_is_a_cypher_string_handed_to_the_cypher_service() {
        let f = Fixture::new("redis", "GRAPH.RO_QUERY social \"MATCH (p:Person) RETURN p.name\"");
        let kinds: Vec<SyntaxKind> = toolkit::significant(&f.analysis.statements[0].tree, 0)
            .iter()
            .map(|t| t.item.kind)
            .collect();
        assert_eq!(kinds, [COMMAND, COLLECTION, EMBEDDED]);
        // Offsets in the unquoted query map back into the line, escapes
        // and all.
        let f = Fixture::new("redis", r#"GRAPH.RO_QUERY g "MATCH (n {name: \"a\"}) RETURN n""#);
        let found = embedded::of(&f.analysis.statements[0]).unwrap();
        assert_eq!(found.text, r#"MATCH (n {name: "a"}) RETURN n"#);
        let inner = found.text.find("RETURN").unwrap();
        let outer = found.map[inner];
        assert_eq!(&f.text()[outer..outer + 6], "RETURN");
        assert_eq!(found.map[found.text.len()], f.text().len() - 1);
    }

    /// Inside the query string the Cypher service answers, as it would in
    /// a Cypher document, and its ranges land back on the line.
    #[test]
    fn the_cypher_service_answers_inside_the_graph_query() {
        // Completion: the query's variables, then functions; clauses.
        let f = Fixture::new("redis", "GRAPH.RO_QUERY social \"MATCH (person:Person) RETURN pe‸\"");
        assert_eq!(f.labels()[0], "person");
        let f = Fixture::new("redis", "GRAPH.RO_QUERY social \"MATCH (person:Person) RET‸\"");
        assert_eq!(f.labels(), ["RETURN"]);
        // Hover over a function, and signature help in its call.
        let f = Fixture::new("redis", "GRAPH.RO_QUERY social \"MATCH (p:Person) RETURN cou‸nt(p)\"");
        assert!(f.hover().starts_with("```cypher\ncount("), "{}", f.hover());
        let f = Fixture::new(
            "redis",
            "GRAPH.RO_QUERY social \"MATCH (p:Person) RETURN toUpper(p.name‸)\"",
        );
        let q = f.query();
        let help = f.service().signature_help(&q, f.cursor).unwrap();
        assert!(help.signatures[0].label.starts_with("toUpper("), "{help:?}");
        // A variable after an escaped quote: hover, definition and
        // references, at their places in the line.
        let text = r#"GRAPH.RO_QUERY social "MATCH (p {name: \"a\"}) RETURN p‸""#;
        let f = Fixture::new("redis", text);
        assert_eq!(f.hover(), "**p** — node");
        let q = f.query();
        let bound = f.text().find("(p").unwrap() + 1;
        let definition = bound..bound + 1;
        assert_eq!(f.service().definition(&q, f.cursor), [definition]);
        assert_eq!(f.service().references(&q, f.cursor, true).len(), 2);
        // The Cypher service's own diagnostics, on the line.
        let f = Fixture::new("redis", "GRAPH.RO_QUERY social \"MATCH (p) RETURN\"");
        let found = f.diagnostics();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].message, "expected an expression");
        assert!(found[0].range.start > f.text().find('"').unwrap(), "{found:?}");
        let f = Fixture::new("redis", "GRAPH.RO_QUERY social \"MATCH (p:Person) RETURN p.name\"");
        assert!(f.diagnostics().is_empty(), "{:?}", f.diagnostics());
        // Colours: Cypher's, in place of the one string token.
        let q = f.query();
        let tokens: Vec<(String, TokenType)> = f
            .service()
            .semantic_tokens(&q, None)
            .into_iter()
            .map(|t| (f.text()[t.range].to_string(), t.token_type))
            .collect();
        for wanted in [
            ("MATCH", TokenType::Keyword),
            ("Person", TokenType::Class),
            ("name", TokenType::Property),
        ] {
            assert!(
                tokens.contains(&(wanted.0.to_string(), wanted.1)),
                "{wanted:?} in {tokens:?}"
            );
        }
    }

    #[test]
    fn the_corpus_formats_stably_and_every_prefix_reads() {
        super::super::toolkit::fixture::corpus(
            "redis",
            &[
                "PING",
                "GET a",
                "MGET a b c",
                "GETRANGE k 0 -1",
                "HGET h f",
                "HRANDFIELD h 2 WITHVALUES",
                "HSCAN h 0",
                "LRANGE l 0 9",
                "LPOS l x COUNT 1",
                "SSCAN s 0 COUNT 1000",
                "SINTERCARD 2 a b",
                "ZRANGE z 0 -1 WITHSCORES",
                "ZRANGEBYLEX z - +",
                "ZREVRANGEBYSCORE z +inf -inf",
                "ZRANK z x",
                "ZINTER 2 a b",
                "XRANGE x - + COUNT 3",
                "XINFO STREAM x",
                "XINFO CONSUMERS x g",
                "GEOSEARCH g FROMMEMBER a BYRADIUS 1 km",
                "GEORADIUS_RO g 1 2 3 km",
                "BITCOUNT k",
                "BITFIELD_RO k GET u8 0",
                "LCS a b LEN",
                "SORT_RO list DESC",
                "SCAN 0 MATCH user:* COUNT 10",
                "OBJECT ENCODING k",
                "MEMORY USAGE k SAMPLES 3",
                "JSON.GET doc $.name",
                "JSON.MGET a b $.name",
                "FT.SEARCH idx \"red shoes\" LIMIT 0 5",
                "FT.AGGREGATE idx * GROUPBY 1 @brand REDUCE COUNT 0 AS n",
                "TS.MRANGE - + WITHLABELS FILTER sensor=1",
                "TOPK.LIST tk WITHCOUNT",
                "VSIM vs ELE a COUNT 5 WITHSCORES",
                "GRAPH.RO_QUERY social \"MATCH (p:Person) RETURN p.name LIMIT 5\"",
                "GRAPH.LIST",
                "GET 'a; SET b 1'",
                r#"ECHO "escapes \a\b\n\r\t\\\"""#,
            ],
        );
    }

    #[test]
    fn deep_nesting_and_two_mebibytes_are_read() {
        let depth = super::super::toolkit::fixture::DEPTH;
        let deep = format!("ECHO {}x{}", "(".repeat(depth), ")".repeat(depth));
        let big = format!("MGET{}", " key".repeat(600_000));
        super::super::toolkit::fixture::robustness("redis", &deep, &big);
    }
}
