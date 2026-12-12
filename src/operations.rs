//! The operations gridpnt offers outside the grid, defined once (IFACE-001,
//! IFACE-002). The MCP server lists each as a tool, `verb_noun`, and the
//! command line offers each as `gridpnt NOUN VERB TARGET`, with the same
//! parameters, defaults, limits, checks and result. `gridpnt tools` prints
//! this table as the MCP server lists it.
//!
//! Every operation runs through `privacy::AgentSession`, so what a face is
//! given depends only on the powers its session holds: an agent's are set
//! by the person, and the command line is the person and holds them all.

use serde::Serialize;
use serde_json::{Map, Value as Json, json};

use crate::privacy::{
    AgentSession, DEFAULT_LIST_LIMIT, DEFAULT_SEARCH_LIMIT, MAX_LIST_LIMIT, MAX_SEARCH_LIMIT, SafeError,
};
use crate::profile::MAX_PROFILE_COLUMNS;

/// What a parameter holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// A string.
    Text,
    /// A list of names, such as a table's path or some columns. On the
    /// command line a path is written with dots (`main.sales.orders`) and
    /// columns with commas (`id,email`).
    Names { separator: char, max: Option<u64> },
    /// A whole number within limits, with a default.
    Count { min: u64, max: u64, default: u64 },
    /// On or off; on the command line, a flag that takes no value.
    Flag,
}

/// One parameter of an operation.
#[derive(Debug)]
pub struct Param {
    pub name: &'static str,
    pub shape: Shape,
    pub required: bool,
    /// An empty string or list is refused.
    pub non_empty: bool,
    /// On the command line it is given without its flag name, after the
    /// target, in the order of the table.
    pub positional: bool,
    pub description: &'static str,
}

/// One operation.
#[derive(Debug)]
pub struct Operation {
    /// The command line's `NOUN VERB`.
    pub noun: &'static str,
    pub verb: &'static str,
    /// The MCP tool's name: `verb_noun` (convention §2).
    pub tool: &'static str,
    pub description: &'static str,
    pub params: &'static [Param],
    /// Changes nothing and gives the same answer when repeated.
    pub reads: bool,
    /// Asks the database; open-world when that is across a network.
    pub asks_database: bool,
    /// Why the operation is the person's alone, when it is: it is then
    /// offered on the command line only and never listed or run over MCP
    /// (convention §9).
    pub command_only: Option<&'static str>,
}

const PATH: &str =
    "The table's or view's path, as the catalog shows it: [\"people\"] or [\"main\", \"sales\", \"orders\"].";
const CURSOR: &str = "The next_cursor of the previous page, to get the next one.";

const fn path(description: &'static str, required: bool) -> Param {
    Param {
        name: "path",
        shape: Shape::Names {
            separator: '.',
            max: None,
        },
        required,
        non_empty: required,
        positional: true,
        description,
    }
}

const fn columns(description: &'static str, required: bool, max: Option<u64>) -> Param {
    Param {
        name: "columns",
        shape: Shape::Names { separator: ',', max },
        required,
        non_empty: required,
        positional: false,
        description,
    }
}

const REFRESH: Param = Param {
    name: "refresh",
    shape: Shape::Flag,
    required: false,
    non_empty: false,
    positional: false,
    description: "Read again from the database instead of the catalog cache. On a connection that is billed, or may be, any listing the cache does not hold, a refresh included, needs the spend power and confirm.",
};

/// Going ahead with something the database warned about: what costs money
/// (with the spend power) or loads the server. `--yes` on the command line
/// (convention 8.7).
const CONFIRM: Param = Param {
    name: "confirm",
    shape: Shape::Flag,
    required: false,
    non_empty: false,
    positional: false,
    description: "Go ahead with a statement the database warned about: one that costs money, such as starting a stopped warehouse or a large scan (which also needs the spend power), or one that loads the server. Without it such a statement is refused and nothing runs.",
};

/// Going ahead with a listing the cache does not hold on a connection
/// that is billed, or may be, and letting the catalog read a few documents
/// to learn a table's fields on a service that bills each read (both with
/// the spend power). `--yes` on the command line, as `CONFIRM` is
/// (SAFE-008, IFACE-015).
const SAMPLE: Param = Param {
    name: "confirm",
    shape: Shape::Flag,
    required: false,
    non_empty: false,
    positional: false,
    description: "On a connection that is billed, or may be, go ahead with a listing the catalog cache does not hold, which sends commands to the database; also needs the spend power. Where a service bills each document read (Firestore, Cosmos DB, DynamoDB, Azure Table storage, the Firebase Realtime Database), read a few documents to learn a table's fields, with the spend power; without it the fields are not sampled and the answer says so.",
};

const fn cursor() -> Param {
    Param {
        name: "cursor",
        shape: Shape::Text,
        required: false,
        non_empty: true,
        positional: false,
        description: CURSOR,
    }
}

const fn proposal_id(description: &'static str) -> Param {
    Param {
        name: "id",
        shape: Shape::Text,
        required: true,
        non_empty: true,
        positional: true,
        description,
    }
}

const fn sql(description: &'static str) -> Param {
    Param {
        name: "sql",
        shape: Shape::Text,
        required: true,
        non_empty: true,
        positional: true,
        description,
    }
}

/// Every operation, in the order `tools/list` and `--help` show them.
pub const OPERATIONS: &[Operation] = &[
    // A standard command of the family (convention §4), so a word of its
    // own rather than `NOUN VERB`.
    Operation {
        noun: "status",
        verb: "",
        tool: "status",
        description: "Where the connection stands, from gridpnt's own files with no call to the database: whether it is across a network, whether writes are on, the powers held, the catalog cache, the proposals by status, and whether statements are billed. `billed` is always one of `yes` (every statement is asked for as costing money), `when a warehouse starts` (only a statement that would start a stopped warehouse is), `unknown` (a host gridpnt does not recognise; you need the spend power) or `no`. A good first call.",
        params: &[],
        reads: true,
        asks_database: false,
        command_only: None,
    },
    Operation {
        noun: "catalog",
        verb: "list",
        tool: "list_catalog",
        description: "List what the catalog holds under a path: the catalogs, schemas, tables or columns one level down ([] or none for the top). Uses the catalog cache unless refresh is set.",
        params: &[
            path("Where to list, as the catalog shows it; [] or none for the top.", false),
            REFRESH,
            Param {
                name: "limit",
                shape: Shape::Count {
                    min: 1,
                    max: MAX_LIST_LIMIT as u64,
                    default: DEFAULT_LIST_LIMIT as u64,
                },
                required: false,
                non_empty: false,
                positional: false,
                description: "How many entries to return.",
            },
            cursor(),
            SAMPLE,
        ],
        reads: true,
        asks_database: true,
        command_only: None,
    },
    Operation {
        noun: "catalog",
        verb: "search",
        tool: "search_catalog",
        description: "Find names containing a pattern in the parts of the catalog already read, ignoring case unless the pattern has capitals. Never reads the rest of the catalog.",
        params: &[
            Param {
                name: "pattern",
                shape: Shape::Text,
                required: true,
                non_empty: true,
                positional: true,
                description: "The text to look for in names.",
            },
            Param {
                name: "path",
                shape: Shape::Names {
                    separator: '.',
                    max: None,
                },
                required: false,
                non_empty: false,
                positional: false,
                description: "Look only under this path, reading it first if it is not cached.",
            },
            Param {
                name: "limit",
                shape: Shape::Count {
                    min: 1,
                    max: MAX_SEARCH_LIMIT as u64,
                    default: DEFAULT_SEARCH_LIMIT as u64,
                },
                required: false,
                non_empty: false,
                positional: false,
                description: "How many matches to return.",
            },
            cursor(),
            SAMPLE,
        ],
        reads: true,
        asks_database: true,
        command_only: None,
    },
    Operation {
        noun: "table",
        verb: "show",
        tool: "show_table",
        description: "The columns of a table or view: each name, and its type as the catalog shows it, with marks such as pk, not null and fk -> table where the database declares them.",
        params: &[path(PATH, true), REFRESH, SAMPLE],
        reads: true,
        asks_database: true,
        command_only: None,
    },
    Operation {
        noun: "table",
        verb: "profile",
        tool: "profile_table",
        description: "Profile a whole table: its row count and, for each column, non-null and null counts, the null rate, the distinct count and whether it is unique. Counts only, never cell values or minimums and maximums.",
        params: &[
            path(PATH, true),
            columns(
                "The columns to profile; the first 100 when none are given.",
                false,
                Some(MAX_PROFILE_COLUMNS as u64),
            ),
            CONFIRM,
        ],
        reads: true,
        asks_database: true,
        command_only: None,
    },
    Operation {
        noun: "key",
        verb: "check",
        tool: "check_key",
        description: "Check whether columns form a candidate key: the table is not empty, and they hold no nulls and no duplicate combinations. Counts only.",
        params: &[
            path(PATH, true),
            columns("The columns that would form the key.", true, None),
            CONFIRM,
        ],
        reads: true,
        asks_database: true,
        command_only: None,
    },
    Operation {
        noun: "duplicates",
        verb: "check",
        tool: "check_duplicates",
        description: "Count the duplicate combinations of columns: how many groups, how many rows are in them, and the largest. Never returns the duplicated values.",
        params: &[
            path(PATH, true),
            columns("The columns to group by.", true, None),
            CONFIRM,
        ],
        reads: true,
        asks_database: true,
        command_only: None,
    },
    Operation {
        noun: "query",
        verb: "run",
        tool: "run_query",
        description: "Run one read-only statement; needs the queries power. Without the content power it returns the result's shape only: column names, types, the row count and whether it was cut off, never cell values.",
        params: &[sql("One read-only statement."), CONFIRM],
        reads: true,
        asks_database: true,
        command_only: None,
    },
    Operation {
        noun: "query",
        verb: "format",
        tool: "format_query",
        description: "Format one statement as the language server does, in this connection's dialect. Asks nothing of the database.",
        params: &[sql("The statement to format.")],
        reads: true,
        asks_database: false,
        command_only: None,
    },
    Operation {
        noun: "query",
        verb: "check",
        tool: "check_query",
        description: "Check one statement without running it: the guard's verdict (whether it would run as a read, and why not), syntax errors, and names the catalog gridpnt has read does not hold. Asks nothing of the database; on the command line it exits 1 when there are errors.",
        params: &[sql("The statement to check.")],
        reads: true,
        asks_database: false,
        command_only: None,
    },
    Operation {
        noun: "erd",
        verb: "show",
        tool: "show_erd",
        description: "Draw a Mermaid entity-relationship diagram of tables from their declared keys: the tables named, or every table in `schema`, or at the top of a database without schemas. Names, types and keys only; at most 200 tables.",
        params: &[
            Param {
                name: "tables",
                shape: Shape::Names {
                    separator: ',',
                    max: Some(200),
                },
                required: false,
                non_empty: false,
                positional: true,
                description: "The tables, as the catalog names them; written with commas on the command line: orders,customers.",
            },
            Param {
                name: "schema",
                shape: Shape::Text,
                required: false,
                non_empty: true,
                positional: false,
                description: "The schema the tables are in, or whose every table is drawn.",
            },
            SAMPLE,
        ],
        reads: true,
        asks_database: true,
        command_only: None,
    },
    Operation {
        noun: "proposal",
        verb: "add",
        tool: "add_proposal",
        description: "Queue one statement (a read, a write or DDL) for the person to review, edit, run or reject in gridpnt's review queue. It is never run by this call.",
        params: &[
            sql("One statement for the person to review."),
            Param {
                name: "reason",
                shape: Shape::Text,
                required: false,
                non_empty: false,
                positional: false,
                description: "A short note on why it is proposed.",
            },
        ],
        // A proposal is saved for the person: not read-only, and each call
        // queues another. It never touches the database.
        reads: false,
        asks_database: false,
        command_only: None,
    },
    Operation {
        noun: "proposal",
        verb: "list",
        tool: "list_proposals",
        description: "List the statements proposed for this connection, newest first, with each one's status: pending, executed or rejected. Never a result of running one. Without the content power the statements and reasons are withheld.",
        params: &[
            Param {
                name: "limit",
                shape: Shape::Count {
                    min: 1,
                    max: MAX_LIST_LIMIT as u64,
                    default: DEFAULT_LIST_LIMIT as u64,
                },
                required: false,
                non_empty: false,
                positional: false,
                description: "How many proposals a page holds.",
            },
            cursor(),
        ],
        reads: true,
        asks_database: false,
        command_only: None,
    },
    Operation {
        noun: "proposal",
        verb: "show",
        tool: "show_proposal",
        description: "Show one proposal's status: pending, executed or rejected. Never a result of running it. Without the content power its statement and reason are withheld.",
        params: &[proposal_id(
            "The proposal's id, as `add_proposal` or `list_proposals` gave it.",
        )],
        reads: true,
        asks_database: false,
        command_only: None,
    },
    Operation {
        noun: "proposal",
        verb: "apply",
        tool: "apply_proposal",
        description: "Run a pending proposal, as the person, through the same guard as the grid; a write needs the connection's name typed at a terminal and the connection's write = on.",
        params: &[proposal_id("The proposal's id, as `proposal list` shows it.")],
        reads: false,
        asks_database: true,
        command_only: Some("applying a proposal is the person's act"),
    },
    Operation {
        noun: "proposal",
        verb: "reject",
        tool: "reject_proposal",
        description: "Reject a pending proposal without running it.",
        params: &[proposal_id("The proposal's id, as `proposal list` shows it.")],
        reads: false,
        asks_database: false,
        command_only: Some("rejecting a proposal is the person's act"),
    },
];

/// The operation with this MCP tool name. One that is the person's alone
/// has no tool: over MCP there is no such name (convention §9).
pub fn by_tool(name: &str) -> Option<&'static Operation> {
    OPERATIONS
        .iter()
        .find(|op| op.tool == name && op.command_only.is_none())
}

/// The operation with this command-line `NOUN VERB`.
pub fn by_command(noun: &str, verb: &str) -> Option<&'static Operation> {
    OPERATIONS.iter().find(|op| op.noun == noun && op.verb == verb)
}

/// The nouns the command line takes as the first word of an operation.
pub fn is_noun(word: &str) -> bool {
    OPERATIONS.iter().any(|op| op.noun == word)
}

/// An MCP tool's name from before the convention, and its name now.
pub fn renamed_tool(old: &str) -> Option<&'static str> {
    match old {
        "describe_table" => Some("show_table"),
        "check_candidate_key" => Some("check_key"),
        "propose_statement" => Some("add_proposal"),
        _ => None,
    }
}

impl Param {
    /// Its name on the command line: `confirm` is `--yes` there, as every
    /// datapnt tool spells it (convention 8.7).
    pub fn flag_name(&self) -> &'static str {
        if self.name == "confirm" { "yes" } else { self.name }
    }

    fn schema(&self) -> Json {
        let mut schema = match self.shape {
            Shape::Text => json!({ "type": "string" }),
            Shape::Names { max, .. } => {
                let mut list = json!({ "type": "array", "items": { "type": "string" } });
                if let Some(max) = max {
                    list["maxItems"] = json!(max);
                }
                list
            }
            Shape::Count { min, max, .. } => json!({ "type": "integer", "minimum": min, "maximum": max }),
            Shape::Flag => json!({ "type": "boolean" }),
        };
        match self.shape {
            Shape::Text if self.non_empty => schema["minLength"] = json!(1),
            Shape::Names { .. } if self.non_empty => schema["minItems"] = json!(1),
            _ => {}
        }
        schema["description"] = json!(self.full_description());
        schema
    }

    /// The description, with the default and the limit where there are
    /// some, so every face states them the same way.
    pub fn full_description(&self) -> String {
        match self.shape {
            Shape::Count { max, default, .. } => format!("{} {default} unless set, at most {max}.", self.description),
            Shape::Names { max: Some(max), .. } => format!("{} At most {max}.", self.description),
            _ => self.description.to_string(),
        }
    }
}

impl Operation {
    /// The command line's words for it: `catalog list`.
    pub fn command(&self) -> String {
        format!("{} {}", self.noun, self.verb).trim_end().to_string()
    }

    /// The JSON schema of its arguments, which `check_arguments` enforces.
    pub fn input_schema(&self) -> Json {
        let mut properties = Map::new();
        for param in self.params {
            properties.insert(param.name.to_string(), param.schema());
        }
        let required: Vec<&str> = self.params.iter().filter(|p| p.required).map(|p| p.name).collect();
        let mut schema = json!({ "type": "object", "additionalProperties": false, "properties": properties });
        if !required.is_empty() {
            schema["required"] = json!(required);
        }
        schema
    }

    /// The MCP tool, as `tools/list` shows it. `network` says whether the
    /// session's database is across a network.
    pub fn tool_json(&self, network: bool) -> Json {
        json!({
            "name": self.tool,
            "description": self.description,
            "inputSchema": self.input_schema(),
            "annotations": {
                "readOnlyHint": self.reads,
                // No operation destroys anything: no face of gridpnt but the
                // grid writes to a database, and only after its name is typed.
                "destructiveHint": false,
                "idempotentHint": self.reads,
                "openWorldHint": self.asks_database && network,
            }
        })
    }

    /// The command line's usage line: `gridpnt table show TARGET PATH
    /// [--refresh] [--json]`.
    pub fn usage(&self) -> String {
        // `status` without a target covers every connection.
        let target = if self.tool == "status" { "[TARGET]" } else { "TARGET" };
        let mut words = vec![format!("gridpnt {} {target}", self.command())];
        for param in self.params {
            let value = param.name.to_uppercase();
            words.push(match (param.positional, param.required, param.shape) {
                // On the command line a statement can come on standard
                // input instead.
                (true, true, _) if param.name == "sql" => format!("[{value}]"),
                (true, true, _) => value,
                (true, false, _) => format!("[{value}]"),
                (false, _, Shape::Flag) => format!("[--{}]", param.flag_name()),
                (false, true, _) => format!("--{} {value}", param.name),
                (false, false, _) => format!("[--{} {value}]", param.name),
            });
        }
        words.push("[--json]".into());
        words.join(" ")
    }

    /// `gridpnt NOUN VERB --help`.
    pub fn help(&self) -> String {
        let mut text = format!("usage: {}\n\n{}\n\n", self.usage(), self.description);
        for param in self.params {
            let name = if param.positional {
                param.name.to_uppercase()
            } else {
                match param.shape {
                    Shape::Flag => format!("--{}", param.flag_name()),
                    _ => format!("--{} {}", param.name, param.name.to_uppercase()),
                }
            };
            let form = match param.shape {
                Shape::Names { separator: '.', .. } => " Written with dots: main.sales.orders.",
                Shape::Names { .. } => " Written with commas: id,email.",
                _ => "",
            };
            text.push_str(&format!("  {name:<18} {}{form}\n", param.full_description()));
        }
        // Every value a flag takes is named (convention §3).
        let on_off = match self.params.iter().find(|p| p.shape == Shape::Flag) {
            Some(flag) => format!(
                "\nAn on/off flag such as --{} also takes =on|off (or =true|false, =yes|no).",
                flag.flag_name()
            ),
            None => String::new(),
        };
        match self.command_only {
            Some(why) => text.push_str(&format!(
                "  {:<18} Print the result as JSON.\n\n\
                 Command line only, at a terminal: {why}, so it is not an MCP tool.\n\
                 Every --name value also takes --name=value. TARGET is a connection's name or a file.{on_off}",
                "--json"
            )),
            None => text.push_str(&format!(
                "  {:<18} Print the result as JSON, exactly as the MCP tool {} returns it.\n\n\
                 Every --name value also takes --name=value. TARGET is a connection's name or a file.{on_off}",
                "--json", self.tool
            )),
        }
        text
    }
}

/// Check a call's arguments against the operation's schema, so what every
/// face is told is exactly what is enforced: unknown names, missing
/// required ones, wrong types and values out of range are refused, never
/// ignored or clamped (convention §7.5).
pub fn check_arguments(op: &Operation, args: &Json) -> Result<(), SafeError> {
    let Some(given) = args.as_object() else {
        return Err(SafeError::own("the arguments must be a JSON object"));
    };
    for key in given.keys() {
        if !op.params.iter().any(|p| p.name == key) {
            let valid: Vec<&str> = op.params.iter().map(|p| p.name).collect();
            return Err(SafeError::own(format!(
                "unknown argument `{key}`; {} takes {}",
                op.tool,
                valid.join(", ")
            )));
        }
    }
    for param in op.params {
        let key = param.name;
        let value = match given.get(key) {
            None | Some(Json::Null) if param.required => {
                return Err(SafeError::own(format!("argument `{key}` is required")));
            }
            None | Some(Json::Null) => continue,
            Some(value) => value,
        };
        match param.shape {
            Shape::Text => {
                let text = value
                    .as_str()
                    .ok_or_else(|| SafeError::own(format!("argument `{key}` must be a string")))?;
                if param.non_empty && text.is_empty() {
                    return Err(SafeError::own(format!("argument `{key}` must not be empty")));
                }
            }
            Shape::Names { max, .. } => {
                let items = value
                    .as_array()
                    .filter(|items| items.iter().all(Json::is_string))
                    .ok_or_else(|| SafeError::own(format!("argument `{key}` must be a list of strings")))?;
                if param.non_empty && items.is_empty() {
                    return Err(SafeError::own(format!("argument `{key}` must not be empty")));
                }
                if let Some(max) = max
                    && items.len() as u64 > max
                {
                    return Err(SafeError::own(format!(
                        "argument `{key}` has {} items; at most {max} are allowed",
                        items.len()
                    )));
                }
            }
            Shape::Count { min, max, .. } => {
                let n = value
                    .as_u64()
                    .ok_or_else(|| SafeError::own(format!("argument `{key}` must be a whole number")))?;
                if n < min || n > max {
                    return Err(SafeError::own(format!(
                        "argument `{key}` is {n}; it must be from {min} to {max}"
                    )));
                }
            }
            Shape::Flag => {
                if !value.is_boolean() {
                    return Err(SafeError::own(format!("argument `{key}` must be true or false")));
                }
            }
        }
    }
    Ok(())
}

/// Run an operation whose arguments `check_arguments` passed, returning
/// its result as JSON: the one schema every face shows.
pub fn run(session: &mut AgentSession, op: &Operation, args: &Json) -> Result<Json, SafeError> {
    // Confirmation holds for this call only.
    session.set_confirm(args.get("confirm").and_then(Json::as_bool).unwrap_or(false));
    let result = run_confirmed(session, op, args);
    session.set_confirm(false);
    if !writes_its_statements(op) {
        session.record_operation(op.tool, if result.is_ok() { "ok" } else { "error" });
    }
    result
}

/// Whether an operation's own statements reach the audit log already, so
/// it needs no entry of its own: running and proposing queries, and the
/// profiling, which runs its aggregates as statements.
pub fn writes_its_statements(op: &Operation) -> bool {
    matches!(
        op.tool,
        "run_query" | "add_proposal" | "profile_table" | "check_key" | "check_duplicates"
    )
}

fn run_confirmed(session: &mut AgentSession, op: &Operation, args: &Json) -> Result<Json, SafeError> {
    let text = |key: &str| args.get(key).and_then(Json::as_str);
    let names = |key: &str| -> Option<Vec<String>> {
        args.get(key)
            .and_then(Json::as_array)
            .map(|items| items.iter().filter_map(Json::as_str).map(String::from).collect())
    };
    let count = |key: &str| args.get(key).and_then(Json::as_u64).map(|n| n as usize);
    let flag = |key: &str| args.get(key).and_then(Json::as_bool).unwrap_or(false);
    // `check_arguments` has made sure required arguments are there.
    let path = || names("path").unwrap_or_default();
    let columns = || names("columns").unwrap_or_default();

    match op.tool {
        "status" => Ok(session.status()),
        "list_catalog" => to_json(session.list_catalog(&path(), flag("refresh"), count("limit"), text("cursor"))?),
        "search_catalog" => to_json(session.search_catalog(
            text("pattern").unwrap_or_default(),
            names("path").as_deref(),
            count("limit"),
            text("cursor"),
        )?),
        "show_table" => to_json(session.describe_table(&path(), flag("refresh"))?),
        "profile_table" => to_json(session.profile_table(&path(), names("columns").as_deref())?),
        "check_key" => to_json(session.check_candidate_key(&path(), &columns())?),
        "check_duplicates" => to_json(session.check_duplicates(&path(), &columns())?),
        "run_query" => to_json(session.run_query(text("sql").unwrap_or_default())?),
        "format_query" => to_json(session.format_query(text("sql").unwrap_or_default())?),
        "check_query" => to_json(session.check_query(text("sql").unwrap_or_default())?),
        "show_erd" => to_json(session.show_erd(text("schema"), &names("tables").unwrap_or_default())?),
        "add_proposal" => to_json(session.propose_statement(text("sql").unwrap_or_default(), text("reason"))?),
        "list_proposals" => to_json(session.list_proposals(count("limit"), text("cursor"))?),
        "show_proposal" => to_json(session.show_proposal(text("id").unwrap_or_default())?),
        other => Err(SafeError::own(format!("there is no operation `{other}`"))),
    }
}

fn to_json(value: impl Serialize) -> Result<Json, SafeError> {
    let value = serde_json::to_value(value).map_err(|e| SafeError::own(format!("serialization error: {e}")))?;
    Ok(compact(value, true))
}

/// A result without its null and empty fields, which say nothing; `false`
/// and `0` stay, and so do a page's `items` and `next_cursor`, always
/// present at the top (convention A3).
fn compact(value: Json, top: bool) -> Json {
    match value {
        Json::Object(fields) => Json::Object(
            fields
                .into_iter()
                .filter_map(|(key, value)| {
                    let kept = top && (key == "items" || key == "next_cursor");
                    let value = compact(value, false);
                    (kept || !is_empty(&value)).then_some((key, value))
                })
                .collect(),
        ),
        Json::Array(items) => Json::Array(items.into_iter().map(|item| compact(item, false)).collect()),
        other => other,
    }
}

fn is_empty(value: &Json) -> bool {
    match value {
        Json::Null => true,
        Json::String(text) => text.is_empty(),
        Json::Array(items) => items.is_empty(),
        Json::Object(fields) => fields.is_empty(),
        _ => false,
    }
}

/// Read an operation's arguments from the command line's words after
/// `NOUN VERB TARGET`: positional values in order, then `--name value`,
/// `--name=value` or, for an on/off parameter, `--name`. Also says whether
/// `--json` was given. Errors start with `usage:`.
pub fn parse_command_line(op: &Operation, words: &[String]) -> Result<(Json, bool), String> {
    let usage = || format!("usage: {}; see gridpnt {} --help", op.usage(), op.command());
    let mut args = Map::new();
    let mut json_out = false;
    let mut positional = op.params.iter().filter(|p| p.positional);
    let mut rest = words.iter();
    while let Some(word) = rest.next() {
        if word == "--json" {
            json_out = true;
            continue;
        }
        let Some(flag) = word.strip_prefix("--") else {
            let param = positional.next().ok_or_else(usage)?;
            args.insert(param.name.into(), value_from_text(param, word)?);
            continue;
        };
        let (name, inline) = match flag.split_once('=') {
            Some((name, value)) => (name, Some(value.to_string())),
            None => (flag, None),
        };
        let param = op.params.iter().find(|p| p.flag_name() == name).ok_or_else(usage)?;
        if args.contains_key(param.name) {
            return Err(usage());
        }
        let value = match (param.shape, inline) {
            (Shape::Flag, None) => Json::Bool(true),
            (Shape::Flag, Some(text)) => match text.as_str() {
                "on" | "true" | "yes" => Json::Bool(true),
                "off" | "false" | "no" => Json::Bool(false),
                _ => return Err(usage()),
            },
            (_, Some(text)) => value_from_text(param, &text)?,
            (_, None) => value_from_text(param, rest.next().ok_or_else(usage)?)?,
        };
        args.insert(param.name.into(), value);
    }
    Ok((Json::Object(args), json_out))
}

/// A parameter's value as typed on the command line.
fn value_from_text(param: &Param, text: &str) -> Result<Json, String> {
    Ok(match param.shape {
        Shape::Text => json!(text),
        Shape::Names { separator, .. } => {
            if text.is_empty() {
                json!([])
            } else {
                json!(text.split(separator).collect::<Vec<_>>())
            }
        }
        // Not a number stays text, so `check_arguments` refuses it with the
        // sentence an agent gets for the same mistake (IFACE-033).
        Shape::Count { .. } => text.parse::<u64>().map_or_else(|_| json!(text), |n| json!(n)),
        Shape::Flag => Json::Bool(true),
    })
}

/// An error as the one line the command line prints after `gridpnt: `
/// (IFACE-022): a message of several lines, such as a database's error
/// with its detail, has its lines joined with `; `.
pub fn error_line(message: &str) -> String {
    message
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("; ")
}

/// A result as text for a person: each field on a line of its own, and a
/// list of records as a table.
pub fn render_text(value: &Json) -> String {
    let mut out = String::new();
    render_into(&mut out, value, 0);
    out
}

fn render_into(out: &mut String, value: &Json, indent: usize) {
    let pad = " ".repeat(indent);
    let Json::Object(fields) = value else {
        out.push_str(&format!("{pad}{}\n", scalar(value)));
        return;
    };
    for (key, value) in fields {
        match value {
            Json::Array(items) if items.iter().all(Json::is_object) && !items.is_empty() => {
                out.push_str(&format!("{pad}{key}:\n"));
                table_into(out, items, indent + 2);
            }
            Json::Object(_) => {
                out.push_str(&format!("{pad}{key}:\n"));
                render_into(out, value, indent + 2);
            }
            _ => out.push_str(&format!("{pad}{key}: {}\n", scalar(value))),
        }
    }
}

/// Records as aligned columns, one per key in the order first seen.
fn table_into(out: &mut String, rows: &[Json], indent: usize) {
    let mut keys: Vec<&str> = Vec::new();
    for row in rows {
        for key in row.as_object().into_iter().flat_map(|row| row.keys()) {
            if !keys.contains(&key.as_str()) {
                keys.push(key);
            }
        }
    }
    let cells: Vec<Vec<String>> = rows
        .iter()
        .map(|row| keys.iter().map(|key| scalar(&row[*key])).collect())
        .collect();
    let widths: Vec<usize> = keys
        .iter()
        .enumerate()
        .map(|(i, key)| {
            cells
                .iter()
                .map(|row| row[i].chars().count())
                .chain([key.len()])
                .max()
                .unwrap_or(0)
        })
        .collect();
    let line = |values: Vec<String>| {
        let padded: Vec<String> = values
            .iter()
            .zip(&widths)
            .map(|(value, width)| format!("{value:<width$}"))
            .collect();
        format!("{}{}\n", " ".repeat(indent), padded.join("  ").trim_end())
    };
    out.push_str(&line(keys.iter().map(|key| key.to_string()).collect()));
    for row in cells {
        out.push_str(&line(row));
    }
}

/// A value on one line: strings as they are, lists joined with commas.
fn scalar(value: &Json) -> String {
    match value {
        Json::Null => String::new(),
        // A time reads as `YYYY-MM-DD HH:MM:SS` in text (IFACE-032).
        Json::String(text) => crate::audit::text_time(text).unwrap_or_else(|| text.clone()),
        Json::Array(items) => items.iter().map(scalar).collect::<Vec<_>>().join(", "),
        other => other.to_string(),
    }
}
