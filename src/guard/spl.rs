//! The validator for SPL, Splunk's search language. (DB-046)
//!
//! A query is a pipeline of commands joined by `|`, and a command may hold
//! subsearches in `[ ... ]`, each a pipeline of its own. Some commands write
//! (`collect`, `outputlookup`, `delete` ...) or act (`sendemail`, `script`,
//! `rest` ...), so this validator is an allowlist, and it fails closed:
//!
//! - header lines as in `logs`: a `# range` line without a step, never log
//!   groups;
//! - the text lexes as Splunk reads it: words, double-quoted strings (a
//!   backslash escapes the character after it), single-quoted field names,
//!   `|`, `[`, `]`, `=`, `(`, `)` and `,`, with spaces, tabs and line breaks
//!   between them. Refused, because readers could take them differently or
//!   gridpnt cannot see what they expand to: a backtick anywhere (a macro or
//!   a comment), a backslash outside quotes, `;`, two or more backslashes
//!   before a closing quote, a quote that never closes or spans lines, a
//!   field name holding `|`, `[`, `]`, `"`, `\` or `;`, control characters,
//!   Unicode line separators, and other non-ASCII text outside double quotes;
//! - brackets balance and nest at most `MAX_DEPTH` deep;
//! - at the top level the text before the first `|` is a search: gridpnt
//!   sends it to the `search` command (see `job_search`), so a command's
//!   name there is only a word to find, though a SQL statement's first word
//!   is refused. Every command after a `|`, and the first command of every
//!   subsearch, is one of `COMMANDS`, compared without regard to case;
//! - a lookup is named plainly and takes no option that writes or appends;
//!   `from` and `union` read data models, lookups and subsearches, never a
//!   saved search, and no search names a saved search to run.

use super::logs;
use super::logsql::OTHER_LANGUAGES;
use super::{Kind, Verdict};

/// The commands gridpnt runs. Each only reads; `bucket` is `bin`.
const COMMANDS: &[&str] = &[
    "search",
    "where",
    "eval",
    "fields",
    "table",
    "rename",
    "sort",
    "head",
    "tail",
    "dedup",
    "stats",
    "eventstats",
    "streamstats",
    "chart",
    "timechart",
    "top",
    "rare",
    "bin",
    "bucket",
    "rex",
    "regex",
    "spath",
    "fillnull",
    "makemv",
    "mvexpand",
    "nomv",
    "convert",
    "addtotals",
    "addcoltotals",
    "accum",
    "delta",
    "fieldformat",
    "transaction",
    "reverse",
    "uniq",
    "return",
    "format",
    "untable",
    "xyseries",
    "join",
    "append",
    "appendcols",
    "appendpipe",
    "union",
    "lookup",
    "inputlookup",
    "tstats",
    "metadata",
    "eventcount",
    "makeresults",
    "iplocation",
    "geostats",
    "predict",
    "anomalydetection",
    "cluster",
    "kmeans",
    "contingency",
    "correlate",
    "fieldsummary",
    "datamodel",
    "from",
    "multisearch",
    "set",
    "sistats",
    "sichart",
    "sitimechart",
    "sitop",
    "sirare",
    "mstats",
    "mcatalog",
];

/// Options that make `outputlookup` write or append. A lookup command that
/// names one is refused, so a lookup is only ever read.
const LOOKUP_WRITES: &[&str] = &[
    "append",
    "allow_updates",
    "create_context",
    "create_empty",
    "createinapp",
    "override_if_empty",
    "key_field",
    "output_format",
];

/// Commands that name output columns after field values: the split-by
/// values of `chart` and `timechart` and their summary forms, `xyseries`,
/// `contingency` and `geostats`, and `untable` and `transpose`, which swap
/// names and values.
const NAMES_FROM_VALUES: &[&str] = &[
    "chart",
    "timechart",
    "sichart",
    "sitimechart",
    "xyseries",
    "untable",
    "transpose",
    "contingency",
    "geostats",
];

/// Names Splunk gives result columns whatever the data holds: its default
/// fields, and the columns of commands that name their own output (`top`,
/// `metadata`, `eventcount`, `fieldsummary`, `iplocation`, `transaction`,
/// `cluster` and `addtotals`).
const SPLUNK_FIELDS: &[&str] = &[
    "_time",
    "_raw",
    "host",
    "source",
    "sourcetype",
    "index",
    "splunk_server",
    "splunk_server_group",
    "linecount",
    "punct",
    "eventtype",
    "tag",
    "timestartpos",
    "timeendpos",
    "date_hour",
    "date_mday",
    "date_minute",
    "date_month",
    "date_second",
    "date_wday",
    "date_year",
    "date_zone",
    "count",
    "percent",
    "firstTime",
    "lastTime",
    "recentTime",
    "totalCount",
    "type",
    "server",
    "field",
    "distinct_count",
    "is_exact",
    "max",
    "mean",
    "min",
    "numeric_count",
    "stdev",
    "values",
    "City",
    "Country",
    "Region",
    "lat",
    "lon",
    "duration",
    "eventcount",
    "closed_txn",
    "field_match_sum",
    "cluster_count",
    "cluster_label",
    "Total",
];

/// How deep subsearches may nest.
const MAX_DEPTH: usize = 10;

const SUBSEARCH_START: &str =
    "a subsearch starts with `search` or a command gridpnt runs, such as [search index=web | fields clientip]";
const DATASETS: &str = "`from` and `union` read data models (datamodel:<name>), lookups (lookup:<name> or \
inputlookup:<name>) and subsearches, never a saved search";
const LOOKUP_NAME: &str = "name the lookup plainly after its options, such as users.csv: letters, digits, `_`, \
`-` and `.`, not starting with `.`";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token<'a> {
    /// A run of plain characters: a command's name, an option, a term.
    Word(&'a str),
    /// A double-quoted string.
    Str,
    /// A single-quoted field name.
    Field,
    Pipe,
    Open,
    Close,
    Eq,
    /// `(`, `)` or `,`.
    Punct,
}

/// One command's tokens at its own level, with its subsearches parsed.
#[derive(Debug)]
enum Item<'a> {
    Token(Token<'a>),
    Subsearch(Vec<Command<'a>>),
}

type Command<'a> = Vec<Item<'a>>;

pub(super) fn classify(text: &str) -> Verdict {
    match check_text(text) {
        Ok(Kind::Read) => Verdict::new(Kind::Read, "read"),
        Ok(kind) => Verdict::new(kind, "nothing to run"),
        Err(reason) => Verdict::new(Kind::Unknown, reason),
    }
}

fn check_text(text: &str) -> Result<Kind, String> {
    let (header, query) = logs::split(text)?;
    if header.log_groups.is_some() {
        return Err("only CloudWatch Logs Insights queries name log groups".into());
    }
    if header.range.is_some_and(|r| r.step.is_some()) {
        return Err("a Splunk search takes `# range <duration>` without a step".into());
    }
    let tokens = lex(query)?;
    if tokens.is_empty() {
        return Ok(Kind::Empty);
    }
    let commands = pipeline(&tokens, &mut 0, 0)?;
    check_pipeline(&commands, true)?;
    Ok(Kind::Read)
}

/// What Splunk is asked to run for a query the guard allowed (the text
/// after its header lines): the query as written when it starts with `|` or
/// with the `search` command, else the query after `search `, as Splunk's
/// own search bar sends it. Either way, the text before the first `|` is
/// the search the guard read.
pub fn job_search(query: &str) -> String {
    let query = query.trim_matches([' ', '\t', '\r', '\n']);
    let explicit = match lex(query).ok().and_then(|tokens| tokens.first().copied()) {
        Some(Token::Pipe) => true,
        Some(Token::Word(word)) => word.eq_ignore_ascii_case("search"),
        _ => false,
    };
    if explicit {
        query.to_string()
    } else {
        format!("search {query}")
    }
}

/// Whether the columns of a result of `text` may be named after stored
/// values, so privacy mode shows positional names instead. (D-024) They may
/// be when the query uses a command that names columns after values, or
/// when a column is neither one Splunk names itself nor written in the
/// query: a field Splunk extracted from the events' text, such as a
/// `key=value` pair or a JSON key. Text that cannot be read counts as
/// naming columns after values.
pub fn names_columns_from_values(text: &str, columns: &[String]) -> bool {
    let Ok((_, query)) = logs::split(text) else {
        return true;
    };
    let Ok(tokens) = lex(query) else {
        return true;
    };
    let value_named = tokens.windows(2).any(|pair| match pair {
        [Token::Pipe | Token::Open, Token::Word(name)] => {
            NAMES_FROM_VALUES.iter().any(|c| c.eq_ignore_ascii_case(name))
        }
        _ => false,
    });
    value_named
        || columns
            .iter()
            .any(|column| !SPLUNK_FIELDS.contains(&column.as_str()) && !mentions(query, column))
}

/// Whether `name` is written in `query` with no letter, digit or `_`
/// against either end, as a query writes a field it names.
pub fn mentions(query: &str, name: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    !name.is_empty()
        && query.char_indices().any(|(at, _)| {
            query[at..].starts_with(name)
                && !query[..at].chars().next_back().is_some_and(word)
                && !query[at + name.len()..].chars().next().is_some_and(word)
        })
}

/// `text` as a double-quoted SPL string.
pub fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Whether `name` is a plain name for a lookup or an index: letters,
/// digits, `_`, `-` and `.`, not starting with `.`, and never `..`, so it
/// can reach no other directory.
pub fn is_plain_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.contains("..")
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
}

/// The commands of the pipeline that starts at `tokens[*at]`, up to the
/// `]` that closes it (in a subsearch) or the end of the text.
fn pipeline<'a>(tokens: &[Token<'a>], at: &mut usize, depth: usize) -> Result<Vec<Command<'a>>, &'static str> {
    let mut commands = Vec::new();
    let mut command = Vec::new();
    loop {
        let Some(&token) = tokens.get(*at) else {
            if depth > 0 {
                return Err("a `[` is never closed");
            }
            break;
        };
        *at += 1;
        match token {
            Token::Pipe => commands.push(std::mem::take(&mut command)),
            Token::Open if depth == MAX_DEPTH => return Err("subsearches nest at most ten deep"),
            Token::Open => command.push(Item::Subsearch(pipeline(tokens, at, depth + 1)?)),
            Token::Close if depth == 0 => return Err("a `]` has no `[`"),
            Token::Close => break,
            token => command.push(Item::Token(token)),
        }
    }
    commands.push(command);
    Ok(commands)
}

/// Check a pipeline's commands and, through them, its subsearches. At the
/// top level the first command is the search before any `|`; a subsearch
/// starts with a command, or with `|` and a command.
fn check_pipeline(commands: &[Command], top: bool) -> Result<(), String> {
    for (n, command) in commands.iter().enumerate() {
        for item in command {
            if let Item::Subsearch(subsearch) = item {
                check_pipeline(subsearch, false)?;
            }
        }
        if n == 0 && command.is_empty() && commands.len() > 1 {
            // A leading `|`: the next command generates the results.
            continue;
        }
        if n == 0 && top {
            check_search_start(command)?;
            check_arguments("search", command)?;
            continue;
        }
        let name = match command.first() {
            Some(Item::Token(Token::Word(name))) => name.to_ascii_lowercase(),
            None if n == 0 => return Err("a subsearch is empty".into()),
            None => return Err("a `|` stands where a command belongs".into()),
            Some(_) if n == 0 => return Err(SUBSEARCH_START.into()),
            Some(_) => return Err("a command's name follows each `|`".into()),
        };
        if !COMMANDS.contains(&name.as_str()) {
            return Err(if n == 0 && !top {
                SUBSEARCH_START.to_string()
            } else {
                format!(
                    "`{name}` is not a command gridpnt runs; it runs only commands that read, such as stats, table, eval and lookup"
                )
            });
        }
        check_arguments(&name, &command[1..])?;
    }
    Ok(())
}

/// The search before the first `|` may start with any word to find, except
/// a SQL statement's first word: Splunk would only search for that word.
fn check_search_start(command: &Command) -> Result<(), String> {
    if let Some(Item::Token(Token::Word(word))) = command.first()
        && OTHER_LANGUAGES.iter().any(|w| w.eq_ignore_ascii_case(word))
    {
        return Err(
            "this reads like SQL, and Splunk would search the events for the word; quote a word to search for it"
                .into(),
        );
    }
    Ok(())
}

/// What a command's own tokens (its subsearches are checked apart) may hold.
fn check_arguments(name: &str, arguments: &[Item]) -> Result<(), String> {
    let tokens: Vec<Token> = arguments
        .iter()
        .filter_map(|item| match item {
            Item::Token(token) => Some(*token),
            Item::Subsearch(_) => None,
        })
        .collect();
    // `savedsearch=<name>` (or the older `savedsplunk=`) in a search, and a
    // `savedsearch:<name>` dataset, would run a saved search, which may write.
    let saved_search = tokens.windows(2).any(|pair| match pair {
        [Token::Word(word), Token::Eq] => {
            word.eq_ignore_ascii_case("savedsearch") || word.eq_ignore_ascii_case("savedsplunk")
        }
        _ => false,
    }) || tokens.iter().any(|token| match token {
        Token::Word(word) => word
            .get(..12)
            .is_some_and(|head| head.eq_ignore_ascii_case("savedsearch:")),
        _ => false,
    });
    if saved_search {
        return Err("a saved search can hold any command, so gridpnt runs none".into());
    }
    match name {
        "inputlookup" | "lookup" => lookup(name, &tokens),
        "from" => from(arguments),
        "union" => union(arguments),
        _ => Ok(()),
    }
}

/// A lookup command names its lookup plainly, after any options, and takes
/// none of the options that make `outputlookup` write or append, except
/// `inputlookup append=t`, which adds the lookup's rows to the results.
fn lookup(name: &str, tokens: &[Token]) -> Result<(), String> {
    for pair in tokens.windows(2) {
        if let [Token::Word(option), Token::Eq] = pair
            && LOOKUP_WRITES.iter().any(|w| w.eq_ignore_ascii_case(option))
            && !(name == "inputlookup" && option.eq_ignore_ascii_case("append"))
        {
            return Err(format!(
                "`{option}=` belongs to writing a lookup; gridpnt only reads them"
            ));
        }
    }
    let mut i = 0;
    while let Some([Token::Word(_), Token::Eq, ..]) = tokens.get(i..) {
        i += 3;
    }
    match tokens.get(i) {
        Some(Token::Word(name)) if is_plain_name(name) => Ok(()),
        _ => Err(LOOKUP_NAME.into()),
    }
}

/// `from <type>:<name>` or `from <type> <name>`, where the name may be quoted.
fn from(arguments: &[Item]) -> Result<(), String> {
    match arguments {
        [Item::Token(Token::Word(spec))] => dataset(spec, false),
        [Item::Token(Token::Word(spec)), Item::Token(Token::Str)] if spec.ends_with(':') => dataset(spec, true),
        [Item::Token(Token::Word(kind)), Item::Token(Token::Word(name))] if !kind.contains(':') => {
            dataset(&format!("{kind}:{name}"), false)
        }
        [Item::Token(Token::Word(kind)), Item::Token(Token::Str)] if !kind.contains(':') => {
            dataset(&format!("{kind}:"), true)
        }
        _ => Err(DATASETS.into()),
    }
}

/// `union` reads subsearches and datasets, and takes options such as
/// `maxout=100`.
fn union(arguments: &[Item]) -> Result<(), String> {
    let mut rest = arguments;
    while !rest.is_empty() {
        rest = match rest {
            [Item::Subsearch(_), after @ ..] => after,
            [
                Item::Token(Token::Word(_)),
                Item::Token(Token::Eq),
                Item::Token(_),
                after @ ..,
            ] => after,
            [Item::Token(Token::Word(spec)), Item::Token(Token::Str), after @ ..] if spec.ends_with(':') => {
                dataset(spec, true)?;
                after
            }
            [Item::Token(Token::Word(spec)), after @ ..] if spec.contains(':') => {
                dataset(spec, false)?;
                after
            }
            _ => return Err(DATASETS.into()),
        };
    }
    Ok(())
}

/// A dataset `<type>:<name>`: a data model, or a plainly named lookup
/// (`from` calls that type `lookup`, `union` calls it `inputlookup`).
fn dataset(spec: &str, quoted: bool) -> Result<(), String> {
    let (kind, name) = spec.split_once(':').unwrap_or((spec, ""));
    let allowed = match kind.to_ascii_lowercase().as_str() {
        "datamodel" => quoted || !name.is_empty(),
        "lookup" | "inputlookup" => !quoted && is_plain_name(name),
        _ => false,
    };
    if allowed { Ok(()) } else { Err(DATASETS.into()) }
}

fn lex(text: &str) -> Result<Vec<Token<'_>>, &'static str> {
    if text.contains('`') {
        return Err("a backtick runs a macro or starts a comment, which gridpnt cannot check");
    }
    logs::refuse_control_characters(text)?;
    let b = text.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        let c = b[i];
        i += 1;
        let token = match c {
            b' ' | b'\t' | b'\r' | b'\n' => continue,
            b'"' => {
                i = string_end(b, i)?;
                Token::Str
            }
            b'\'' => {
                i = field_end(b, i)?;
                Token::Field
            }
            b'|' => Token::Pipe,
            b'[' => Token::Open,
            b']' => Token::Close,
            b'=' => Token::Eq,
            b'(' | b')' | b',' => Token::Punct,
            b'\\' => {
                return Err(
                    "a backslash outside quotes escapes the next character, even a `|`; put the text in double quotes",
                );
            }
            b';' => return Err("`;` ends a statement in SPL2; put it in double quotes to search for it"),
            c if is_word_byte(c) => {
                while b.get(i).is_some_and(|c| is_word_byte(*c)) {
                    i += 1;
                }
                Token::Word(&text[start..i])
            }
            _ => return Err("unsupported character; put text that is not plain ASCII in double quotes"),
        };
        tokens.push(token);
    }
    Ok(tokens)
}

/// A character of a word: printable ASCII other than quotes, brackets and
/// the characters the lexer reads on their own.
fn is_word_byte(c: u8) -> bool {
    c.is_ascii_graphic() && !b"\"'|[]=(),\\;`".contains(&c)
}

/// Just past a double-quoted string that opened before `i`. A backslash
/// escapes the character after it, so `\"` is a quote inside the string.
/// Two or more backslashes before a quote are refused: one reader takes
/// them as escaped backslashes and ends the string there, another escapes
/// the quote and reads on.
fn string_end(b: &[u8], mut i: usize) -> Result<usize, &'static str> {
    while let Some(&c) = b.get(i) {
        match c {
            b'\\' => {
                let run = b[i..].iter().take_while(|c| **c == b'\\').count();
                i += run;
                if b.get(i) == Some(&b'"') {
                    if run % 2 == 0 {
                        return Err(
                            "two or more backslashes before a quote end the string for some readers and not others",
                        );
                    }
                    i += 1;
                }
            }
            b'"' => return Ok(i + 1),
            b'\n' | b'\r' => return Err("a quoted string cannot span lines"),
            _ => i += 1,
        }
    }
    Err("a double quote is never closed")
}

/// Just past a single-quoted field name that opened before `i`. It holds
/// only what could stand outside quotes without being syntax, so a reader
/// that takes single quotes as plain characters finds the same commands.
fn field_end(b: &[u8], mut i: usize) -> Result<usize, &'static str> {
    while let Some(&c) = b.get(i) {
        i += 1;
        match c {
            b'\'' => return Ok(i),
            b' ' | b'\t' | b'=' | b'(' | b')' | b',' => {}
            c if is_word_byte(c) => {}
            _ => {
                return Err(
                    "a single-quoted field name holds no `|`, `[`, `]`, double quote, backslash, `;`, line break or non-ASCII text",
                );
            }
        }
    }
    Err("a single quote is never closed; put text in double quotes")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_goes_to_the_search_command_unless_it_names_a_command_itself() {
        assert_eq!(job_search("index=web error"), "search index=web error");
        assert_eq!(job_search("  \nindex=web\n"), "search index=web");
        assert_eq!(job_search("search index=web"), "search index=web");
        assert_eq!(job_search("SEARCH index=web"), "SEARCH index=web");
        assert_eq!(job_search("| tstats count"), "| tstats count");
        assert_eq!(job_search("\n| makeresults"), "| makeresults");
        // A word that only starts with `search` is a term to find.
        assert_eq!(job_search("searches failed"), "search searches failed");
        assert_eq!(job_search("delete failed"), "search delete failed");
        assert_eq!(
            job_search("[search index=a | return host]"),
            "search [search index=a | return host]"
        );
        assert_eq!(job_search("\"collect\""), "search \"collect\"");
    }

    #[test]
    fn strings_end_where_splunk_ends_them() {
        let kinds = |text| lex(text).unwrap();
        assert_eq!(kinds(r#""a \" | b" | c"#), [Token::Str, Token::Pipe, Token::Word("c")]);
        assert_eq!(kinds(r#""C:\\Windows" x"#), [Token::Str, Token::Word("x")]);
        assert_eq!(kinds("'a b'=x"), [Token::Field, Token::Eq, Token::Word("x")]);
        assert_eq!(
            kinds("x>=5,y(z)"),
            [
                Token::Word("x>"),
                Token::Eq,
                Token::Word("5"),
                Token::Punct,
                Token::Word("y"),
                Token::Punct,
                Token::Word("z"),
                Token::Punct
            ]
        );
        for bad in [
            r#""a\\" | b"#,
            r#""\\\\""#,
            "\"a\nb\"",
            "\"a",
            "'a|b'",
            "'a",
            "a\\b",
            "a;b",
            "a`b`",
        ] {
            assert!(lex(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn columns_named_by_the_data_or_by_values_are_found() {
        let columns = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        // Named in the query, or by Splunk itself.
        assert!(!names_columns_from_values(
            "index=web | stats count by host",
            &columns(&["host", "count"])
        ));
        assert!(!names_columns_from_values(
            "index=web | stats avg(bytes) as \"avg bytes\"",
            &columns(&["avg bytes"])
        ));
        assert!(!names_columns_from_values(
            "index=web | fields status",
            &columns(&["_time", "status", "_raw"])
        ));
        assert!(!names_columns_from_values(
            "| metadata type=sourcetypes index=main",
            &columns(&["firstTime", "sourcetype", "totalCount"])
        ));
        // A field Splunk extracted from the events' text.
        assert!(names_columns_from_values(
            "index=web",
            &columns(&["_time", "user_alice", "_raw"])
        ));
        // A name inside another word was not written by the query.
        assert!(names_columns_from_values(
            "index=web | stats count by username",
            &columns(&["user"])
        ));
        assert!(names_columns_from_values("| makeresults | eval a=1", &columns(&["m"])));
        // Commands that name columns after values, wherever they stand.
        for text in [
            "index=web | chart count over host by status",
            "index=web | TIMECHART count by status",
            "index=web | xyseries host status count",
            "index=web [| untable a b c] | stats count",
            "index=web | contingency host status",
        ] {
            assert!(names_columns_from_values(text, &columns(&["host", "count"])), "{text}");
        }
        assert!(names_columns_from_values("index=web 'unterminated", &[]));
    }

    #[test]
    fn mentions_need_a_boundary_at_both_ends() {
        assert!(mentions("stats count by host", "host"));
        assert!(mentions("stats avg(bytes) by host", "avg(bytes)"));
        assert!(mentions("rename a AS \"b c\"", "b c"));
        assert!(mentions("xa.a.a", "a.a"), "a later, overlapping match counts");
        assert!(!mentions("stats count by hostname", "host"));
        assert!(!mentions("chart count by letter", "e"));
        assert!(!mentions("anything", ""));
    }

    #[test]
    fn plain_names_and_quotes() {
        for good in ["users.csv", "users_kv", "bad-ips.csv", "main", "_internal"] {
            assert!(is_plain_name(good), "{good}");
        }
        for bad in ["", ".hidden", "../x", "a/b", "a..b", "a b", "a\\b", "ünï"] {
            assert!(!is_plain_name(bad), "{bad}");
        }
        assert_eq!(quote("we\"ird\\"), "\"we\\\"ird\\\\\"");
    }
}
