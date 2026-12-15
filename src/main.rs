use std::io::Write as _;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use gridpnt::audit::AuditLog;
use gridpnt::backend::access::Access;
use gridpnt::backend::athena::{self, Athena};
use gridpnt::backend::azuremonitor::AzureMonitor;
use gridpnt::backend::azuretable::AzureTable;
use gridpnt::backend::bigquery::{self, BigQuery};
use gridpnt::backend::billing;
use gridpnt::backend::cassandra::Cassandra;
use gridpnt::backend::clickhouse::{self, ClickHouse};
use gridpnt::backend::cloudwatchlogs::CloudWatchLogs;
use gridpnt::backend::cosmos::Cosmos;
use gridpnt::backend::couchbase::Couchbase;
use gridpnt::backend::d1::D1;
use gridpnt::backend::databricks::{Databricks, auth};
use gridpnt::backend::deltasharing::DeltaSharing;
use gridpnt::backend::docstore::DocStore;
use gridpnt::backend::dremio::Dremio;
use gridpnt::backend::druid::Druid;
use gridpnt::backend::duckdb::{self, DuckDb};
use gridpnt::backend::dynamodb::DynamoDb;
use gridpnt::backend::etcd::Etcd;
use gridpnt::backend::excelonline::ExcelOnline;
use gridpnt::backend::firebase::Firebase;
use gridpnt::backend::firebird::Firebird;
use gridpnt::backend::firestore::Firestore;
use gridpnt::backend::hive::Hive;
use gridpnt::backend::influxdb::InfluxDb;
use gridpnt::backend::kusto::Kusto;
use gridpnt::backend::libsql::{self, LibSql};
use gridpnt::backend::loki::Loki;
use gridpnt::backend::meilisearch::Meilisearch;
use gridpnt::backend::mongodb::MongoDb;
use gridpnt::backend::mssql::Mssql;
use gridpnt::backend::mysql::Mysql;
use gridpnt::backend::neo4j::Neo4j;
use gridpnt::backend::neptune::Neptune;
use gridpnt::backend::pinot::Pinot;
use gridpnt::backend::postgres::Postgres;
use gridpnt::backend::prometheus::Prometheus;
use gridpnt::backend::questdb::QuestDb;
use gridpnt::backend::redis::Redis;
use gridpnt::backend::redshift::{self, Redshift};
use gridpnt::backend::rqlite::Rqlite;
use gridpnt::backend::salesforce::Salesforce;
use gridpnt::backend::search::{self, Search};
use gridpnt::backend::sheets::Sheets;
use gridpnt::backend::snowflake::{self, Snowflake};
use gridpnt::backend::solr::Solr;
use gridpnt::backend::spanner::Spanner;
use gridpnt::backend::sparql::Sparql;
use gridpnt::backend::splunk::Splunk;
use gridpnt::backend::sqlite::Sqlite;
use gridpnt::backend::tdengine::Tdengine;
use gridpnt::backend::trino::{self, Trino};
use gridpnt::backend::vector::VectorStore;
use gridpnt::backend::victorialogs::VictoriaLogs;
use gridpnt::backend::{Backend, db2, hana, oracle, teradata};
use gridpnt::cache::CatalogCache;
use gridpnt::config::{self, AgentPolicy, Connection, Kind};
use gridpnt::lsp::catalog::Opener;
use gridpnt::lsp::context as lsp_context;
use gridpnt::lsp::dialect as lsp_dialect;
use gridpnt::lsp::{Configured, LspServer};
use gridpnt::operations;
use gridpnt::privacy::AgentSession;
use gridpnt::{config_cli, erd, exec, mcp, proposal_cli, remote, tui};

const USAGE: &str = "\
gridpnt — one safe, fast door to every database

usage:
  gridpnt <connection>   open a connection from connections.ini in the grid
  gridpnt <file>         open a SQLite, DuckDB or Access database, or a data file
  gridpnt view <target>  open a connection or file in the grid, whatever its name
  gridpnt config [...]   path, list, show, set, edit, check or remove connections
  gridpnt mcp <target> [--allow-content] [--allow-queries] [--allow-spend] [--budget SIZE]
                         run an MCP server on stdio for a connection or file;
                         an agent holds only the powers granted (see mcp --help)
  gridpnt lsp [target]   run the language server on stdio
  gridpnt send [--to TARGET] [FILE]
                         send SQL (from FILE or standard input) to a
                         running gridpnt by connection name or pid:NUMBER
  gridpnt erd <target> [--schema NAME] [TABLE...]
                         print a Mermaid ERD of tables from their declared keys
  gridpnt tools [TARGET] [--json]
                         list the operations below as the MCP server lists them
  gridpnt status [TARGET] [--json]
                         where a connection stands, without opening it
  gridpnt install TARGET [CONNECTION] [--allow-content] [--run]
                         register gridpnt mcp with an agent, once per machine
  gridpnt help           show this help (also --help, -h)
  gridpnt --version      show the version (also -V)

Every command takes --help. Connections open read-only unless their section
sets write = on.

Keys:
  j k h l             move                gg G    first / last row
  Ctrl-d Ctrl-u       half page           0 $     first / last column
  l / h  (catalog)    open / close        Enter   preview table
  Tab, Ctrl-w h/l     switch pane         :       run a query
  gt gT               data / review view  Ctrl-l  redraw
  /  n  N             search              y  Y    copy cell / row
  Ctrl-c              cancel, else quit   ?       all keys
  q                   quit";

const INSTALL_USAGE: &str = "\
usage: gridpnt install TARGET [CONNECTION] [--scope user|project] [LAUNCH FLAGS] [--run] [--replace] [--json]

Print how to register gridpnt's MCP server with an agent harness. TARGET is
mcp-claude-code or mcp-opencode. With no CONNECTION it is one registration
for you, made once, that serves every connection you set up; with one,
`gridpnt mcp CONNECTION` for this folder alone. Without --run it prints the
line and changes nothing.

  --scope S          with no CONNECTION: user (the default, every session of
                     yours) or project (this folder's .mcp.json)
  --allow-content    the launch flag that lets agents see cell values; it
                     also prints the line you run once per connection, at a
                     terminal, to allow it there: install never runs that
  --deny-queries     launch with no queries of the agent's own
  --deny-spend       launch with no operations that cost money
  --budget SIZE      the most one statement may bill (10GB, 2GiB)
  --run              run exactly the printed line: `claude mcp add`, or merge
                     the server into opencode.json (yours, or this folder's)
  --replace          with --run, replace a different registration of the
                     same name at that scope; without it, one is refused
  --json             print the registration, or what --run did, as JSON

The launch flags are spelled as gridpnt mcp spells them and go into the
line unchanged. An identical registration already there is left as it is.";

const STATUS_USAGE: &str = "\
usage: gridpnt status [TARGET] [--json]

Where a connection stands, or every connection without TARGET, read from
gridpnt's own files without opening the connection: whether it is across a
network, whether writes are on, the catalog cache and the proposals by
status. --json prints what the MCP tool status returns.";

const TOOLS_USAGE: &str = "\
usage: gridpnt tools [TARGET] [--json]

List the operations gridpnt offers on the command line and as MCP tools,
with each tool's name. --json prints them exactly as the MCP server's
tools/list does for TARGET (or for a database across a network, without one).";

const VIEW_USAGE: &str = "\
usage: gridpnt view <connection|file>

Open a connection or a file in the grid. Use it for a connection whose name
is also a command word.";

const MCP_USAGE: &str = "\
usage: gridpnt mcp [<connection|file>] [--allow-content] [--deny-queries] [--deny-spend] [--budget SIZE]

Run a Model Context Protocol server on standard input and output. With no
connection it serves every connection in your own connections.ini that
you have not closed with `deny = all`, and each call names its connection; a `.gridpnt.ini` in the
folder it starts in may set `connection = NAME` as the default. With one, it
serves that connection or file alone. It is read-only: an agent never
writes to a database. On a connection of yours, or a file, the agent may
run its own read-only queries and operations that cost money (each with
confirm: true) unless you deny them; it sees cell values only if you grant
content:

  --allow-content    cell values, catalog comments and database errors, where
                     `gridpnt config set NAME --allow content` allows them too
  --deny-queries     no queries of its own (run_query)
  --deny-spend       no operations that cost money
  --budget SIZE      the most one statement may bill (10GB, 2GiB), where the
                     database can say in advance; over it nothing runs

`gridpnt config set NAME --deny queries,spend` denies them for one
connection. --allow-queries and --allow-spend are accepted and change
nothing. For one connection, --allow-content on a connection that does not
allow content refuses to start; serving every connection, it is withheld
there.";

const LSP_USAGE: &str = "\
usage: gridpnt lsp [<connection|file>]

Run the language server on standard input and output. Documents use the
connection chosen for them, else the one a `gridpnt:` first line names, else
the target.";

const SEND_USAGE: &str = "\
usage: gridpnt send [--to TARGET] [FILE]

Send SQL from FILE, or from standard input when there is no FILE or it is -,
to a gridpnt running on this machine.

  --to TARGET   a connection's name, name:NAME, or pid:NUMBER (also --to=TARGET)";

const ERD_USAGE: &str = "\
usage: gridpnt erd <connection|file> [--schema NAME] [TABLE...]

The old form of gridpnt erd show TARGET [TABLES] [--schema NAME]: print a
Mermaid ERD of tables from the keys their database declares.

  --schema NAME   the schema to draw, or to find each TABLE in (also --schema=NAME)";

/// How a command failed. A usage error (wrong arguments) exits with 2, any
/// other failure with 1 (convention §6.4).
enum Failure {
    Usage(String),
    Error(String),
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        // These are about the arguments, wherever they were raised.
        const USAGE_ERRORS: [&str; 4] = [
            "usage:",
            "unknown flag",
            "unexpected argument",
            "unknown `gridpnt config` subcommand",
        ];
        if USAGE_ERRORS.iter().any(|start| message.starts_with(start)) {
            Failure::Usage(message)
        } else {
            Failure::Error(message)
        }
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        Failure::from(message.to_string())
    }
}

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // `--json` is global: before the command it means what it means after
    // it (IFACE-005).
    while args.first().is_some_and(|word| word == "--json") && args.len() > 1 {
        args.remove(0);
        args.push("--json".into());
    }
    match dispatch(&args) {
        Ok(code) => code,
        // One line on standard error, `--json` or not, saying where the
        // help is (IFACE-022).
        Err(Failure::Usage(message)) => {
            let mut line = operations::error_line(&message);
            if !line.contains("--help") {
                line.push_str(&format!("; see {} --help", help_for(&args)));
            }
            eprintln!("gridpnt: {line}");
            ExitCode::from(2)
        }
        Err(Failure::Error(message)) => {
            eprintln!("gridpnt: {}", operations::error_line(&message));
            ExitCode::FAILURE
        }
    }
}

/// The command whose help a usage error points to: the one typed, as far
/// as it is a command, else gridpnt's own.
fn help_for(args: &[String]) -> String {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words[..] {
        [noun, verb, ..] if operations::by_command(noun, verb).is_some() => format!("gridpnt {noun} {verb}"),
        [word, ..]
            if operations::is_noun(word)
                || [
                    "config", "mcp", "lsp", "send", "run", "erd", "tools", "install", "status", "view",
                ]
                .contains(&word) =>
        {
            format!("gridpnt {word}")
        }
        _ => "gridpnt".into(),
    }
}

/// Whether `-h` or `--help` is among a command's words, wherever it is:
/// `gridpnt mcp NAME --help` asks for help as `gridpnt mcp --help` does.
fn asks_for_help(args: &[String]) -> bool {
    args.iter().any(|arg| arg == "--help" || arg == "-h")
}

/// Whether `gridpnt erd` was given its old form, a target first rather
/// than a verb.
fn is_old_erd(rest: &[String]) -> bool {
    rest.first().is_some_and(|word| {
        !word.starts_with('-')
            && !operations::OPERATIONS
                .iter()
                .any(|op| op.noun == "erd" && op.verb == word)
    })
}

/// Print a command's help on standard output: asked for, it is not an error.
fn help(text: &str) -> Result<ExitCode, Failure> {
    println!("{text}");
    Ok(ExitCode::SUCCESS)
}

fn dispatch(args: &[String]) -> Result<ExitCode, Failure> {
    let Some((command, rest)) = args.split_first() else {
        // Bare `gridpnt` has no target to open: usage, all on standard error.
        eprintln!("{USAGE}");
        print_connections(&mut std::io::stderr());
        return Ok(ExitCode::from(2));
    };
    match command.as_str() {
        "--help" | "-h" | "help" if rest.is_empty() => {
            println!("{USAGE}\n\n{}", operations_help());
            print_connections(&mut std::io::stdout());
            Ok(ExitCode::SUCCESS)
        }
        "--version" | "-V" if rest.is_empty() => {
            // The commit and its date tell two alpha builds apart (build.rs).
            println!(
                "gridpnt {} ({} {})",
                env!("CARGO_PKG_VERSION"),
                env!("GRIDPNT_COMMIT"),
                env!("GRIDPNT_COMMIT_DATE")
            );
            Ok(ExitCode::SUCCESS)
        }
        "config" => {
            config_cli::run(rest)?;
            Ok(ExitCode::SUCCESS)
        }
        // `run` was send's old name. The convention keeps `run` for
        // executing (IFACE-008), so it is refused with the name to use.
        "run" => Err(Failure::Usage("usage: `gridpnt run` is now `gridpnt send`".into())),
        "send" if asks_for_help(rest) => help(SEND_USAGE),
        "send" => {
            send(rest)?;
            Ok(ExitCode::SUCCESS)
        }
        "mcp" if asks_for_help(rest) => help(MCP_USAGE),
        "mcp" => {
            serve_mcp(rest)?;
            Ok(ExitCode::SUCCESS)
        }
        // `gridpnt erd TARGET ...` is `erd show`'s old form, kept working.
        "erd" if is_old_erd(rest) && asks_for_help(rest) => help(ERD_USAGE),
        "erd" if is_old_erd(rest) => {
            print_erd(rest)?;
            Ok(ExitCode::SUCCESS)
        }
        "lsp" if asks_for_help(rest) => help(LSP_USAGE),
        "lsp" => Ok(ExitCode::from(serve_lsp(rest)?)),
        "tools" if asks_for_help(rest) => help(TOOLS_USAGE),
        "tools" => print_tools(rest),
        "install" if asks_for_help(rest) => help(INSTALL_USAGE),
        "install" => install(rest),
        "status" if asks_for_help(rest) => help(STATUS_USAGE),
        "status" => print_status(rest),
        noun if operations::is_noun(noun) => run_operation(noun, rest),
        "view" if asks_for_help(rest) => help(VIEW_USAGE),
        "view" => match rest {
            [target] if !target.starts_with('-') => view(target),
            _ => Err(Failure::Usage(
                "usage: gridpnt view <connection|file>; see gridpnt view --help".into(),
            )),
        },
        target if !target.starts_with('-') && rest.is_empty() => view(target),
        _ => Err(Failure::Usage(
            "usage: gridpnt <connection|file>, or a command; see gridpnt --help".into(),
        )),
    }
}

/// The operations' part of `gridpnt --help`, from the operation table.
fn operations_help() -> String {
    let mut text = String::from(
        "Operations (each is also an MCP tool; gridpnt NOUN VERB --help shows one, \
         and --json prints what the tool returns):",
    );
    for op in operations::OPERATIONS {
        text.push_str(&format!("\n  {}", op.usage()));
    }
    text
}

/// `gridpnt install TARGET [CONNECTION] [--scope S] [LAUNCH FLAGS] [--run]
/// [--replace] [--json]` (IFACE-010, IFACE-041).
fn install(args: &[String]) -> Result<ExitCode, Failure> {
    use gridpnt::install::{Launch, Scope};
    let usage = || {
        Failure::Usage(
            "usage: gridpnt install TARGET [CONNECTION] [--scope user|project] [--allow-content] [--deny-queries] \
             [--deny-spend] [--budget SIZE] [--run] [--replace] [--json]; see gridpnt install --help"
                .into(),
        )
    };
    let mut words = Vec::new();
    let (mut json_out, mut run, mut replace) = (false, false, false);
    let mut launch = Launch::default();
    let mut scope = None;
    // `--allow LIST`, as shipped before the flags took `gridpnt mcp`'s
    // spelling (IFACE-041): only content still takes a flag.
    let old_allow = |list: &str, launch: &mut Launch| -> Result<(), Failure> {
        let powers = config::Powers::parse(list).map_err(|e| Failure::Usage(format!("usage: {e}")))?;
        launch.content |= powers.content;
        Ok(())
    };
    let mut rest = args.iter();
    while let Some(word) = rest.next() {
        match word.as_str() {
            "--json" => json_out = true,
            "--run" => run = true,
            "--replace" => replace = true,
            "--scope" => scope = Some(Scope::parse(rest.next().ok_or_else(usage)?).map_err(Failure::Usage)?),
            "--allow-content" => launch.content = true,
            "--deny-queries" => launch.deny_queries = true,
            "--deny-spend" => launch.deny_spend = true,
            // On by default (IFACE-040): accepted, as `gridpnt mcp` accepts
            // them, and they change nothing.
            "--allow-queries" | "--allow-spend" => {}
            "--budget" => {
                let size = rest.next().ok_or("usage: --budget needs a size, such as 10GB")?;
                gridpnt::privacy::parse_size(size).map_err(|e| Failure::Usage(format!("usage: {e}")))?;
                launch.budget = Some(size.clone());
            }
            flag if flag.starts_with("--budget=") => {
                let size = &flag["--budget=".len()..];
                gridpnt::privacy::parse_size(size).map_err(|e| Failure::Usage(format!("usage: {e}")))?;
                launch.budget = Some(size.to_string());
            }
            "--allow" => old_allow(rest.next().ok_or_else(usage)?, &mut launch)?,
            flag if flag.starts_with("--allow=") => old_allow(&flag["--allow=".len()..], &mut launch)?,
            flag if flag.starts_with('-') => return Err(usage()),
            word => words.push(word),
        }
    }
    let (target, connection) = match words[..] {
        [target] => (target, None),
        [target, connection] => (target, Some(connection)),
        _ => return Err(usage()),
    };
    // A pinned registration is the folder's; `--scope` is for the unpinned
    // one, which is the person's unless they say otherwise.
    if connection.is_some() && scope.is_some() {
        return Err(usage());
    }
    let scope = scope.unwrap_or(Scope::User);
    let snippet = gridpnt::install::snippet(target, connection, &launch, scope)?;
    if !run {
        if json_out {
            println!("{snippet}");
        } else {
            print!("{}", gridpnt::install::as_text(&snippet));
        }
        return Ok(ExitCode::SUCCESS);
    }
    let folder = if connection.is_none() && scope == Scope::User && target == "mcp-opencode" {
        // opencode reads the person's own servers from its config folder.
        let folder = config::home_dir()
            .ok_or("the system reports no home folder for opencode's config")?
            .join(".config")
            .join("opencode");
        std::fs::create_dir_all(&folder).map_err(|e| format!("cannot make {}: {e}", folder.display()))?;
        folder
    } else {
        std::env::current_dir().map_err(|e| e.to_string())?
    };
    // Where `claude` itself keeps `.claude.json`.
    let claude_home = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|dir| !dir.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(config::home_dir);
    let done = gridpnt::install::run(&snippet, &folder, claude_home.as_deref(), replace)?;
    if json_out {
        println!("{done}");
        return Ok(ExitCode::SUCCESS);
    }
    println!("{}", gridpnt::install::said(&done));
    for note in done["notes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
    {
        println!("{note}");
    }
    if let Some(allowance) = done.get("allowance") {
        let command: Vec<&str> = allowance["command"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .collect();
        println!(
            "Still yours to do, {}:\n{}",
            allowance["how"].as_str().unwrap_or_default(),
            command.join(" ")
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// `gridpnt status [TARGET] [--json]`: where each connection stands, from
/// gridpnt's own files; the connection is never opened (IFACE-024).
fn print_status(args: &[String]) -> Result<ExitCode, Failure> {
    let json_out = args.iter().any(|arg| arg == "--json");
    let targets: Vec<&String> = args.iter().filter(|arg| *arg != "--json").collect();
    let connections = match targets[..] {
        [] => config::load_connections()?,
        [target] if !target.starts_with('-') => vec![resolve(target)?],
        _ => {
            return Err(Failure::Usage(
                "usage: gridpnt status [TARGET] [--json]; see gridpnt status --help".into(),
            ));
        }
    };
    let review = gridpnt::review::ReviewStore::default_location();
    let audit = AuditLog::default_location();
    let mut overviews = Vec::new();
    for connection in &connections {
        let cache = CatalogCache::for_connection(&connection.name);
        overviews.push(gridpnt::status::overview(gridpnt::status::Inputs {
            connection: &connection.name,
            env: connection.env.as_deref(),
            network: reaches_network(&connection.kind),
            writes: connection.write,
            // The person at the command line holds every power.
            powers: config::Powers {
                content: true,
                queries: true,
                spend: true,
            },
            server_read_only_off: cache.server_read_only_off(),
            tls: gridpnt::status::tls(connection.tls, None, &cache),
            billed: billing::status_word(connection.billed, &connection.kind),
            cache: &cache,
            review: &review,
        }));
        let _ = audit.append(&gridpnt::audit::AuditEntry {
            time: gridpnt::audit::now_utc(),
            actor: command_line_actor(),
            connection: connection.name.clone(),
            tool: "status",
            statement: String::new(),
            classification: "none",
            row_count: None,
            truncated: false,
            elapsed_ms: 0,
            outcome: "ok",
            error: None,
        });
    }
    let value = match (targets.len(), overviews.as_slice()) {
        (1, [one]) => one.clone(),
        _ => serde_json::json!({ "connections": overviews }),
    };
    if json_out {
        println!("{value}");
    } else {
        print!("{}", operations::render_text(&value));
    }
    Ok(ExitCode::SUCCESS)
}

/// `gridpnt tools [TARGET] [--json]`.
fn print_tools(args: &[String]) -> Result<ExitCode, Failure> {
    let json_out = args.iter().any(|arg| arg == "--json");
    let targets: Vec<&String> = args.iter().filter(|arg| *arg != "--json").collect();
    let network = match targets[..] {
        [] => true,
        [target] if !target.starts_with('-') => reaches_network(&resolve(target)?.kind),
        _ => {
            return Err(Failure::Usage(
                "usage: gridpnt tools [TARGET] [--json]; see gridpnt tools --help".into(),
            ));
        }
    };
    if json_out {
        println!("{}", serde_json::json!({ "tools": mcp::tools(network) }));
    } else {
        for op in operations::OPERATIONS {
            match op.command_only {
                None => println!("{:<20} {:<18} {}", op.command(), op.tool, op.description),
                Some(why) => println!(
                    "{:<20} {:<18} {} Command line only: {why}.",
                    op.command(),
                    "-",
                    op.description
                ),
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// `gridpnt NOUN VERB TARGET ...`: one operation, run for the person at
/// the command line, who holds every power (IFACE-004).
fn run_operation(noun: &str, rest: &[String]) -> Result<ExitCode, Failure> {
    let verbs: Vec<&str> = operations::OPERATIONS
        .iter()
        .filter(|op| op.noun == noun)
        .map(|op| op.verb)
        .collect();
    let choices = || {
        Failure::Usage(format!(
            "usage: gridpnt {noun} {} TARGET ...; see gridpnt --help",
            verbs.join("|")
        ))
    };
    if rest.first().is_none_or(|word| word == "--help" || word == "-h") && asks_for_help(rest) {
        let usages: Vec<String> = operations::OPERATIONS
            .iter()
            .filter(|op| op.noun == noun)
            .map(|op| format!("usage: {}", op.usage()))
            .collect();
        return help(&usages.join("\n"));
    }
    let Some((verb, rest)) = rest.split_first() else {
        return Err(choices());
    };
    let Some(op) = operations::by_command(noun, verb) else {
        return Err(choices());
    };
    if asks_for_help(rest) {
        return help(&op.help());
    }
    let usage = || Failure::Usage(format!("usage: {}; see gridpnt {} --help", op.usage(), op.command()));
    let Some((target, words)) = rest.split_first().filter(|(target, _)| !target.starts_with('-')) else {
        return Err(usage());
    };
    let (budget, words) = take_budget(words).map_err(Failure::Usage)?;
    let (mut args, json_out) = operations::parse_command_line(op, &words).map_err(Failure::Usage)?;
    // A statement can come on standard input, as `gridpnt send` takes it.
    if op.params.iter().any(|p| p.name == "sql") && args.get("sql").is_none() {
        use std::io::{IsTerminal, Read};
        if std::io::stdin().is_terminal() {
            return Err(usage());
        }
        let mut sql = String::new();
        std::io::stdin().read_to_string(&mut sql).map_err(|e| e.to_string())?;
        args["sql"] = serde_json::json!(sql.trim());
    }
    operations::check_arguments(op, &args).map_err(|e| Failure::Usage(format!("usage: {}", e.as_str())))?;

    let connection = resolve(target)?;
    let network = reaches_network(&connection.kind);
    let dialect = lsp_dialect::for_connection(&connection.kind);
    let writes = connection.write;
    let kind = gridpnt::config_cli::kind_name(&connection.kind);
    let opened = open(connection, false)?;
    let tls = opened.tls;
    let full_statements = opened.full_statements;
    let addresses = opened.addresses.clone();
    let billed = opened.billed;
    refuse_unheld_budget(budget, opened.backend.as_ref(), &opened.name, kind).map_err(Failure::Usage)?;
    let mut session = AgentSession::new(
        opened.backend,
        opened.name,
        opened.env,
        AgentPolicy::default(),
        AuditLog::default_location(),
    )
    .with_network(network)
    .with_tls(tls)
    .with_full_statements(full_statements)
    .with_addresses(addresses)
    .with_dialect(dialect, writes)
    .with_actor(command_line_actor())
    .as_the_person()
    .with_billed(billed)
    .with_budget(budget);
    let id = args.get("id").and_then(serde_json::Value::as_str).unwrap_or_default();
    let value = match op.tool {
        "apply_proposal" => {
            // The person is there when standard input is a terminal; where
            // standard error goes says nothing about who is typing
            // (convention A16).
            use std::io::IsTerminal;
            let terminal = std::io::stdin().is_terminal();
            let mut write = |sql: &str| write_as_the_person(target, sql);
            proposal_cli::apply(
                &mut session,
                id,
                &mut std::io::stdin().lock(),
                &mut std::io::stderr(),
                terminal,
                &mut write,
            )
        }
        "reject_proposal" => {
            use std::io::IsTerminal;
            proposal_cli::reject(&mut session, id, std::io::stdin().is_terminal())
        }
        _ => operations::run(&mut session, op, &args).map_err(|e| e.as_str().to_string()),
    };
    // The table's operations record themselves; these are run here.
    if op.command_only.is_some() {
        session.record_operation(op.tool, if value.is_ok() { "ok" } else { "error" });
    }
    let value = value?;
    if json_out {
        println!("{value}");
    } else {
        // A diagram or a formatted statement prints as itself, to be
        // redirected into a file; other results as text.
        match op.tool {
            "show_erd" => print!("{}", value["mermaid"].as_str().unwrap_or_default()),
            "format_query" => println!("{}", value["sql"].as_str().unwrap_or_default().trim_end()),
            _ => print!("{}", operations::render_text(&value)),
        }
    }
    // `query check` fails when the statement has errors (IFACE-003).
    if value["errors"].as_u64().is_some_and(|errors| errors > 0) {
        return Ok(ExitCode::from(1));
    }
    Ok(ExitCode::SUCCESS)
}

/// Who the audit log says ran a command: the person at a terminal, or a
/// script (the family's pair of values).
fn command_line_actor() -> String {
    use std::io::IsTerminal;
    if std::io::stdin().is_terminal() {
        "cli:terminal".into()
    } else {
        "cli:script".into()
    }
}

/// Run a write the person confirmed, on a handle opened for writing: only
/// for a connection whose section sets `write = on` (SAFE-006).
fn write_as_the_person(target: &str, sql: &str) -> Result<(), String> {
    let opened = open(resolve(target)?, true)?;
    if !opened.write_enabled {
        return Err(format!(
            "{} is read-only; set write = on in its section to apply a write",
            opened.name
        ));
    }
    let mut backend = opened.backend;
    exec::run_confirmed_write(backend.as_mut(), sql).map_err(|e| e.to_string())?;
    Ok(())
}

/// Open a target in the grid.
fn view(target: &str) -> Result<ExitCode, Failure> {
    let connection = resolve(target)?;
    let dialect = lsp_dialect::for_connection(&connection.kind);
    let opened = open(connection, true)?;
    tui::run(
        opened.backend,
        opened.env,
        opened.write_enabled,
        opened.tls_unverified,
        opened.full_statements,
        dialect,
    )
    .map_err(|e| e.to_string())?;
    Ok(ExitCode::SUCCESS)
}
struct Opened {
    backend: Box<dyn Backend>,
    name: String,
    env: Option<String>,
    write_enabled: bool,
    /// Certificate checks are off for it (`trust_server_certificate`).
    tls_unverified: bool,
    /// `off`, `unverified` or `verified`.
    tls: &'static str,
    /// The audit log keeps whole statements (`audit_statements = full`).
    full_statements: bool,
    /// Its host, port, database, path and the like.
    addresses: Vec<String>,
    /// Its `billed` setting.
    billed: config::Billed,
}

/// All three interfaces give a named connection priority over a file path.
fn resolve(target: &str) -> Result<Connection, String> {
    if let Some(connection) = config::load_connections()?.into_iter().find(|c| c.name == target) {
        return Ok(connection);
    }
    let path = Path::new(target);
    Ok(Connection {
        name: path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| target.into()),
        env: None,
        write: false,
        deny: config::Powers::default(),
        allow: config::Powers::default(),
        tls_unverified: false,
        tls: "off",
        audit_full_statements: false,
        proxy: None,
        billed: config::Billed::Unset,
        addresses: vec![target.to_string()],
        kind: if gridpnt::backend::access::recognizes(path) {
            Kind::Access {
                path: path.into(),
                tools: None,
            }
        } else if duckdb::recognizes(path) {
            Kind::DuckDb { path: path.into() }
        } else {
            Kind::Sqlite { path: path.into() }
        },
    })
}

/// `allow_write` is `true` only for the interactive TUI (never for `mcp`/`lsp`,
/// enforcing `AGENT-002` at the backend handle level).
fn open(connection: Connection, allow_write: bool) -> Result<Opened, String> {
    // An allowed connection's target comes from its definition alone.
    let bound = config::allowed(&connection);
    let Connection {
        name,
        env,
        write,
        kind,
        tls_unverified,
        tls,
        audit_full_statements,
        addresses,
        proxy,
        billed,
        ..
    } = connection;
    // A proxy the definition names carries its traffic whatever the
    // environment says (`gridpnt mcp` binds an allowed connection's first).
    if proxy.is_some() {
        gridpnt::backend::proxy::bind(proxy.as_deref())?;
    }
    let write_enabled = allow_write && write;
    let pins = kind.pins().to_vec();
    let backend: Box<dyn Backend> = match kind {
        Kind::Sqlite { path } => {
            let sqlite = if write_enabled {
                Sqlite::open_writable(&path)?
            } else {
                Sqlite::open(&path)?
            };
            Box::new(sqlite.with_label(name.clone()))
        }
        Kind::DuckDb { path } => Box::new(DuckDb::open(&path)?.with_label(name.clone())),
        Kind::DuckLake(settings) => Box::new(DuckDb::open_ducklake(&settings)?.with_label(name.clone())),
        Kind::Iceberg(settings) => Box::new(DuckDb::open_iceberg(&settings)?.with_label(name.clone())),
        Kind::DeltaSharing(settings) => Box::new(DeltaSharing::from_config(name.clone(), &settings)?),
        Kind::Access { path, tools } => Box::new(Access::open(&path, tools.as_deref())?.with_label(name.clone())),
        Kind::Databricks(settings) => {
            let credentials = auth::from_system(&settings)?;
            Box::new(
                Databricks::new(name.clone(), credentials, settings.warehouse, &settings.pins)
                    .with_write_enabled(write_enabled),
            )
        }
        Kind::Snowflake(settings) => {
            let credentials = snowflake::auth::from_system(&settings, bound)?;
            Box::new(Snowflake::new(name.clone(), credentials, &settings.pins).with_write_enabled(write_enabled))
        }
        Kind::ClickHouse(settings) => {
            let credentials = clickhouse::Credentials::from_config(&settings)?;
            Box::new(ClickHouse::new(name.clone(), credentials, &settings.pins).with_write_enabled(write_enabled))
        }
        Kind::BigQuery(settings) => {
            let credentials = bigquery::Credentials::from_config(&settings)?;
            Box::new(BigQuery::new(name.clone(), credentials, &settings.pins).with_write_enabled(write_enabled))
        }
        Kind::Trino(settings) => {
            let credentials = trino::Credentials::from_config(&settings)?;
            Box::new(Trino::new(name.clone(), credentials, &settings.pins).with_write_enabled(write_enabled))
        }
        Kind::Athena(settings) => {
            let credentials = athena::Credentials::from_config(&settings)?;
            Box::new(Athena::new(name.clone(), credentials, &settings.pins).with_write_enabled(write_enabled))
        }
        Kind::Oracle(s) => Box::new(oracle::open(name.clone(), s, oracle::credentials(), write_enabled)?),
        Kind::Db2(s) => Box::new(db2::open(name.clone(), s, db2::credentials(), write_enabled)?),
        Kind::Hana(s) => Box::new(hana::open(name.clone(), s, hana::credentials(), write_enabled)?),
        Kind::Teradata(s) => Box::new(teradata::open(name.clone(), s, teradata::credentials(), write_enabled)?),
        Kind::Redis(settings) => Box::new(Redis::from_config(name.clone(), &settings)),
        Kind::Cassandra(settings) => Box::new(Cassandra::from_config(name.clone(), &settings)?),
        Kind::Neo4j(settings) => Box::new(Neo4j::from_config(name.clone(), &settings)?),
        Kind::MongoDb(settings) => Box::new(MongoDb::from_config(name.clone(), &settings)?),
        Kind::DynamoDb(settings) => Box::new(DynamoDb::from_config(name.clone(), &settings)?),
        Kind::D1(settings) => Box::new(D1::from_config(name.clone(), &settings)?),
        Kind::Kusto(settings) => Box::new(Kusto::from_config(name.clone(), &settings)?),
        Kind::AzureMonitor(settings) => Box::new(AzureMonitor::from_config(name.clone(), &settings)?),
        Kind::Cosmos(settings) => Box::new(Cosmos::from_config(name.clone(), &settings)?),
        Kind::Spanner(settings) => Box::new(Spanner::from_config(name.clone(), &settings)?),
        Kind::Firestore(settings) => Box::new(Firestore::from_config(name.clone(), &settings)?),
        Kind::Druid(settings) => Box::new(Druid::from_config(name.clone(), &settings)?),
        Kind::Pinot(settings) => Box::new(Pinot::from_config(name.clone(), &settings)?),
        Kind::Dremio(settings) => Box::new(Dremio::from_config(name.clone(), &settings)?),
        Kind::Hive(settings) => Box::new(Hive::from_config(name.clone(), &settings)?),
        Kind::Prometheus(settings) => Box::new(Prometheus::from_config(name.clone(), &settings)?),
        Kind::Loki(settings) => Box::new(Loki::from_config(name.clone(), &settings)?),
        Kind::Solr(settings) => Box::new(Solr::from_config(name.clone(), &settings)?),
        Kind::Sparql(settings) => Box::new(Sparql::from_config(name.clone(), &settings)?),
        Kind::VictoriaLogs(settings) => Box::new(VictoriaLogs::from_config(name.clone(), &settings)?),
        Kind::CloudWatchLogs(settings) => Box::new(CloudWatchLogs::from_config(name.clone(), &settings)?),
        Kind::Splunk(settings) => Box::new(Splunk::from_config(name.clone(), &settings)?),
        Kind::Etcd(settings) => Box::new(Etcd::from_config(name.clone(), &settings)?),
        Kind::AzureTable(settings) => Box::new(AzureTable::from_config(name.clone(), &settings)?),
        Kind::Tdengine(settings) => Box::new(Tdengine::from_config(name.clone(), &settings)?),
        Kind::Rqlite(settings) => Box::new(Rqlite::from_config(name.clone(), &settings)?),
        Kind::Meilisearch(settings) => Box::new(Meilisearch::from_config(name.clone(), &settings)?),
        Kind::Sheets(settings) => Box::new(Sheets::from_config(name.clone(), &settings)?),
        Kind::ExcelOnline(settings) => Box::new(ExcelOnline::from_config(name.clone(), &settings)?),
        Kind::Salesforce(settings) => Box::new(Salesforce::from_config(name.clone(), &settings)?),
        Kind::Firebase(settings) => Box::new(Firebase::from_config(name.clone(), &settings)?),
        Kind::Firebird(settings) => Box::new(Firebird::connect(name.clone(), &settings)?),
        Kind::QuestDb(settings) => Box::new(QuestDb::from_config(name.clone(), &settings)?),
        Kind::InfluxDb(settings) => Box::new(InfluxDb::from_config(name.clone(), &settings)?),
        Kind::Documents(settings) => Box::new(DocStore::from_config(name.clone(), &settings)?),
        Kind::Couchbase(settings) => Box::new(Couchbase::from_config(name.clone(), &settings)?),
        Kind::Neptune(settings) => Box::new(Neptune::from_config(name.clone(), &settings)?),
        Kind::Vector(settings) => Box::new(VectorStore::from_config(name.clone(), &settings)?),
        Kind::Search(settings) => {
            let credentials = search::Credentials::from_config(&settings)?;
            Box::new(Search::new(name.clone(), credentials, &settings.pins))
        }
        Kind::LibSql(settings) => {
            let credentials = libsql::Credentials::from_config(&settings)?;
            Box::new(LibSql::new(name.clone(), credentials, &settings.pins).with_write_enabled(write_enabled))
        }
        Kind::Redshift(settings) => {
            let credentials = redshift::Credentials::from_config(&settings)?;
            Box::new(Redshift::new(name.clone(), credentials, &settings.pins).with_write_enabled(write_enabled))
        }
        Kind::Postgres(settings) => {
            Box::new(Postgres::connect(name.clone(), &settings)?.with_write_enabled(write_enabled))
        }
        Kind::Mssql(settings) => {
            let ms = if write_enabled {
                Mssql::connect_writable(name.clone(), &settings)?
            } else {
                Mssql::connect(name.clone(), &settings)?
            };
            Box::new(ms)
        }
        Kind::Mysql(settings) => {
            let my = if write_enabled {
                Mysql::connect_writable(name.clone(), &settings)?
            } else {
                Mysql::connect(name.clone(), &settings)?
            };
            Box::new(my)
        }
    };
    // A catalog remembered under other pins is forgotten before any face
    // reads it, so only what the pins name is cached and searched (CAT-002).
    if let Some(file) = backend.cache_name().and_then(|name| CatalogCache::file_for(&name)) {
        CatalogCache::unread(file).hold_to_pins(&pins);
    }
    // Note how the connection just made is protected, where `status`,
    // which never connects, looks (DIST-003).
    if let (Some(negotiated), Some(file)) = (backend.negotiated_tls(), CatalogCache::file_for(&name)) {
        CatalogCache::unread(file).record_negotiated_tls(negotiated);
    }
    Ok(Opened {
        backend,
        name,
        env,
        write_enabled,
        tls_unverified,
        tls,
        full_statements: audit_full_statements,
        addresses,
        billed,
    })
}

/// `gridpnt mcp <target> [--allow-content] [--allow-queries] [--allow-spend]`:
/// run an MCP server on stdio for one connection or file.
fn serve_mcp(args: &[String]) -> Result<(), String> {
    const USAGE: &str = "usage: gridpnt mcp [<connection|file>] [--allow-content] [--deny-queries] [--deny-spend] \
                         [--budget SIZE]; see gridpnt mcp --help";
    let mut target = None;
    let mut launch = Launch::default();
    let (budget, args) = take_budget(args)?;
    for arg in &args {
        match arg.as_str() {
            "--allow-content" => launch.content = true,
            // On by default: accepted so old registrations keep working,
            // and changes nothing (IFACE-040).
            "--allow-queries" | "--allow-spend" => {}
            "--deny-queries" => launch.deny.queries = true,
            "--deny-spend" => launch.deny.spend = true,
            other if !other.starts_with('-') && target.is_none() => target = Some(other),
            _ => return Err(USAGE.into()),
        }
    }
    match target {
        Some(target) => mcp::run(agent_session(target, launch, budget, false)?),
        None => mcp::run(unpinned(launch, budget)?),
    }
    .map_err(|e| e.to_string())
}

/// What `gridpnt mcp` was started with: whether it may grant content, and
/// the default-on powers it denies (IFACE-040).
#[derive(Clone, Copy, Default)]
struct Launch {
    content: bool,
    deny: config::Powers,
}

impl Launch {
    /// The most this server grants any connection.
    fn most(&self) -> config::Powers {
        let all = config::Powers::parse("content queries spend").unwrap_or_default();
        config::Powers::for_agent(self.content, &all, &self.deny, true)
    }
}

/// `gridpnt mcp` with no connection: every connection in the person's own
/// connections.ini that they have not closed to agents (`deny = all`),
/// each call naming its own, or taking the one the folder's `.gridpnt.ini`
/// names (IFACE-039, IFACE-040).
fn unpinned(launch: Launch, budget: Option<u64>) -> Result<mcp::Sessions, String> {
    let own = config::own_connections_file();
    // No folder of the person's: nothing is open to an agent, which every
    // tool says (convention A17).
    let entries = match &own {
        Ok(own) => config::agent_entries(own)?,
        Err(_) => Vec::new(),
    };
    let defined = match &own {
        Ok(own) => config::load_connections_from(own).unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    let names: Vec<String> = entries
        .into_iter()
        .filter(|entry| !entry.closed())
        .map(|entry| entry.name)
        .collect();
    let default = config::project_connection(&std::env::current_dir().map_err(|e| e.to_string())?);
    // Every connection served comes from the person's own file, so its home
    // files and catalog cache come from the folders the system reports.
    if !names.is_empty() {
        config::pin_os_home()?;
        config::pin_os_cache();
    }
    let network = defined
        .iter()
        .filter(|c| names.contains(&c.name))
        .any(|c| reaches_network(&c.kind));
    let open = move |name: &str| agent_session(name, launch, budget, true);
    Ok(mcp::Sessions::new(
        names,
        default,
        launch.most(),
        network,
        Box::new(open),
    ))
}

/// The agent's session on `target`, opened as `gridpnt mcp TARGET` opens
/// it, with the powers IFACE-040 gives: queries and spend unless denied,
/// on a connection in the person's own connections.ini or a local file,
/// and content only where launch and connection both allow it.
/// `unpinned`: a connection without content allowed withholds it rather
/// than refusing to start.
fn agent_session(target: &str, launch: Launch, budget: Option<u64>, unpinned: bool) -> Result<AgentSession, String> {
    let own = config::own_connections_file();
    // A connection gets powers as the person's own file defines it, so a
    // connections.ini planted where APPDATA or HOME points cannot point a
    // name at another database (IFACE-011). Anything else is the
    // environment's definition, or a file, and gets no default power.
    let load = || -> Result<(config::Connection, bool), String> {
        if let Ok(own) = &own
            && let Some(connection) = config::load_connections_from(own)?
                .into_iter()
                .find(|c| c.name == target)
        {
            return Ok((connection, true));
        }
        if launch.content && !unpinned {
            return Err(match &own {
                Ok(own) => format!(
                    "{target} is not a connection in {}, the connections.ini the operating system gives as \
                     yours, so content cannot be granted for it; add it there with `gridpnt config set {target} \
                     --type ... --allow content`, or start `gridpnt mcp {target}` without --allow-content",
                    own.display()
                ),
                Err(why) => {
                    format!("no power can be granted: {why}; start `gridpnt mcp {target}` without --allow-content")
                }
            });
        }
        Ok((resolve(target)?, false))
    };
    let (mut connection, from_own) = match load() {
        Ok(loaded) => loaded,
        // A setting `allow` replaced no longer stops the server: it starts,
        // and every tool answers with the one sentence naming the command
        // to run, which the agent can pass on (convention A17).
        Err(error) => match config::replaced_setting_in_connections() {
            Some(sentence) => return Ok(AgentSession::stopped(target.to_string(), sentence)),
            None => return Err(error),
        },
    };
    // Pinned, content the connection does not allow refuses to start,
    // naming both halves of the grant (convention 8.3).
    if launch.content
        && !unpinned
        && let Ok(own) = &own
    {
        config::grant(&config::Powers::parse("content")?, own, target)?;
    }
    let local_file = !from_own && is_local_file(target);
    let denied = config::Powers::parse_denial(&[launch.deny.names(), connection.deny.names()].concat().join(" "))?;
    let granted = config::Powers::for_agent(launch.content, &connection.allow, &denied, from_own || local_file);
    // A connection of the person's that an agent holds anything on is bound
    // as an allowed one; one it holds nothing on is left as written.
    let bound = from_own && (config::allowed(&connection) || !granted.names().is_empty());
    if bound {
        // The connection's `~/` paths and default credential files come
        // from the home folder the operating system reports, not the HOME
        // a project's MCP configuration may have set; the definition is
        // read again so its `~/` paths are taken from there too.
        config::pin_os_home().map_err(|why| {
            format!("{target} is served to an agent, so its home files cannot be read from HOME: {why}")
        })?;
        connection = load()?.0;
        // What the agent holds is the connection's allowance from here on,
        // so its relative paths are read from the person's own folder and
        // it is bound as any allowed connection is.
        if !config::allowed(&connection) && !granted.names().is_empty() {
            connection.allow = granted;
            if let Some(folder) = own.as_ref().ok().and_then(|own| own.parent()) {
                config::anchor_paths(&mut connection, folder);
            }
        }
    }
    // An allowance is bound to the database the definition names, so a
    // target the environment would fill in is refused (IFACE-009, IFACE-023).
    config::refuse_unbound_target(&connection)?;
    if bound {
        // Its traffic goes through the proxy its definition names, or none:
        // never one a project's MCP configuration names in HTTPS_PROXY and
        // the like, which would see where every request goes (IFACE-023).
        gridpnt::backend::proxy::bind(connection.proxy.as_deref())?;
        // Its catalog cache is read from the folder the operating system
        // reports, never one GRIDPNT_HOME or XDG_CACHE_HOME points at,
        // where a planted catalog could feed the agent names.
        config::pin_os_cache();
    }
    let network = reaches_network(&connection.kind);
    let dialect = lsp_dialect::for_connection(&connection.kind);
    let writes = connection.write;
    let kind = gridpnt::config_cli::kind_name(&connection.kind);
    let opened = open(connection, false)?;
    let tls = opened.tls;
    let full_statements = opened.full_statements;
    let addresses = opened.addresses.clone();
    // `billed = off` is taken only from the person's own connections.ini;
    // any other definition may be a file the environment names.
    let billed = match opened.billed {
        config::Billed::Off if !from_own => config::Billed::Unset,
        billed => billed,
    };
    refuse_unheld_budget(budget, opened.backend.as_ref(), &opened.name, kind)?;
    let session = AgentSession::new(
        opened.backend,
        opened.name,
        opened.env,
        AgentPolicy::granted(&granted),
        AuditLog::default_location(),
    )
    .with_network(network)
    .with_tls(tls)
    .with_full_statements(full_statements)
    .with_addresses(addresses)
    .with_dialect(dialect, writes)
    .with_spend(granted.spend)
    .with_billed(billed)
    .with_budget(budget);
    Ok(session)
}

/// Whether `target` is a file on this machine rather than a connection's
/// name: a SQLite, DuckDB or Access file the person points gridpnt at.
fn is_local_file(target: &str) -> bool {
    Path::new(target).is_file()
        && !config::load_connections()
            .unwrap_or_default()
            .iter()
            .any(|c| c.name == target)
}

/// Whether a connection reaches its database over a network: everything
/// but a local SQLite, DuckDB or Access file.
fn reaches_network(kind: &Kind) -> bool {
    match kind {
        Kind::Sqlite { .. } | Kind::Access { .. } => false,
        Kind::DuckDb { path } => {
            let path = path.to_string_lossy();
            duckdb::is_remote_url(&path) || duckdb::is_motherduck_uri(&path)
        }
        _ => true,
    }
}

/// `gridpnt lsp [<target>]`: run the language server on stdio. With a
/// target, documents use that connection unless they say otherwise; a named
/// connection is served from its on-disk catalog cache if it cannot be
/// opened right now (e.g. offline). Without one, documents pick theirs with
/// a `gridpnt:` directive or a command. (EDIT-006)
fn serve_lsp(args: &[String]) -> Result<u8, String> {
    let target = match args {
        [] => None,
        [target] if !target.starts_with('-') => Some(target),
        _ => return Err("usage: gridpnt lsp [<connection|file>]; see gridpnt lsp --help".into()),
    };

    // A broken connections.ini must not stop the language server; it then
    // knows only its target.
    let connections = config::load_connections().unwrap_or_default();
    // The language server reads a connection's remembered catalog without
    // opening it, so it too forgets one made under other pins (CAT-002).
    for connection in connections.iter().filter(|c| !lsp_dialect::is_local(&c.kind)) {
        if let Some(file) = CatalogCache::file_for(&connection.name) {
            CatalogCache::unread(file).hold_to_pins(connection.kind.pins());
        }
    }
    let configured: Vec<Configured> = connections
        .iter()
        .map(|connection| Configured {
            name: connection.name.clone(),
            dialect: lsp_dialect::for_connection(&connection.kind),
            write: connection.write,
            local: lsp_dialect::is_local(&connection.kind),
            cache: None,
            pinned: !connection.kind.pins().is_empty(),
            store: lsp_dialect::store_for_connection(&connection.kind),
        })
        .collect();
    // Opens a connection by name, read-only, for the language server's own
    // catalog and function-list reads; the language server cannot import a
    // backend itself.
    let opener: Opener = Arc::new(|name: &str| {
        let connection = config::load_connections()?
            .into_iter()
            .find(|connection| connection.name == name)
            .ok_or_else(|| format!("no connection called {name}"))?;
        open(connection, false).map(|opened| opened.backend)
    });

    let server = match target {
        None => LspServer::without_target(),
        Some(target) => {
            let connection = resolve(target)?;
            let dialect = lsp_dialect::for_connection(&connection.kind);
            let local = lsp_dialect::is_local(&connection.kind);
            let (name, write) = (connection.name.clone(), connection.write);
            let (backend, cache) = if local {
                (Some(open(connection, false)?.backend), CatalogCache::default())
            } else {
                let cache = CatalogCache::for_connection(&connection.name);
                (open(connection, false).ok().map(|c| c.backend), cache)
            };
            LspServer::launched(&name, dialect, write, backend, cache, local)
        }
    };
    server
        .with_connections(configured, Some(opener))
        .run()
        .map_err(|e| e.to_string())
}

/// `gridpnt erd <target> [--schema NAME] [TABLE...]`: print a Mermaid
/// entity-relationship diagram of the tables named, or of every table in a
/// schema, from the keys the catalog declares. It opens the connection
/// read-only and reads only the catalog, as the catalog pane does; no query
/// is run. (MODEL-001)
fn print_erd(args: &[String]) -> Result<(), String> {
    const USAGE: &str = "usage: gridpnt erd <connection|file> [--schema NAME] [TABLE...]; see gridpnt erd --help";
    if matches!(args, [flag] if flag == "--help" || flag == "-h") {
        println!("{USAGE}");
        return Ok(());
    }
    let Some((target, rest)) = args.split_first().filter(|(target, _)| !target.starts_with('-')) else {
        return Err(USAGE.into());
    };
    let mut schema: Option<String> = None;
    let mut tables: Vec<String> = Vec::new();
    let mut rest = rest.iter();
    while let Some(arg) = rest.next() {
        let value = if arg == "--schema" {
            rest.next().cloned()
        } else if let Some(value) = arg.strip_prefix("--schema=") {
            Some(value.to_string())
        } else if arg.starts_with('-') {
            return Err(USAGE.into());
        } else {
            tables.push(arg.clone());
            continue;
        };
        match value {
            Some(value) if !value.is_empty() && schema.is_none() => schema = Some(value),
            _ => return Err(USAGE.into()),
        }
    }
    let mut opened = open(resolve(target)?, false)?;
    let diagram = erd::from_names(opened.backend.as_mut(), schema.as_deref(), &tables)?;
    // A reader that stops early, such as `head`, is not an error.
    let mut out = std::io::stdout().lock();
    match out.write_all(diagram.text.as_bytes()).and_then(|()| out.flush()) {
        Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => {
            Err(format!("cannot write the diagram: {error}"))
        }
        _ => Ok(()),
    }
}

/// `gridpnt send [--to TARGET] [FILE]`: send SQL to a running gridpnt.
fn send(args: &[String]) -> Result<(), String> {
    const USAGE: &str = "usage: gridpnt send [--to TARGET] [FILE]; see gridpnt send --help";
    let mut to: Option<&str> = None;
    let mut file: Option<&String> = None;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let target = if arg == "--to" {
            rest.next().ok_or(USAGE)?.as_str()
        } else if let Some(value) = arg.strip_prefix("--to=") {
            value
        } else if arg.starts_with('-') && arg != "-" {
            return Err(USAGE.into());
        } else if file.is_none() {
            file = Some(arg);
            continue;
        } else {
            return Err(USAGE.into());
        };
        if target.is_empty() || to.is_some() {
            return Err(USAGE.into());
        }
        to = Some(target);
    }
    let sql = match file.filter(|file| *file != "-") {
        Some(file) => std::fs::read_to_string(file).map_err(|e| format!("cannot read {file}: {e}"))?,
        None => std::io::read_to_string(std::io::stdin()).map_err(|e| format!("cannot read standard input: {e}"))?,
    };
    // A `gridpnt:` directive line is for the language server; no database
    // is ever sent it. (EDIT-006)
    remote::send(lsp_context::strip_directive(&sql), to)
}

/// List the connections after the usage, on the stream the usage went to.
fn print_connections(out: &mut dyn std::io::Write) {
    let Some(file) = config::config_dir().map(|dir| dir.join("connections.ini")) else {
        return;
    };
    // Nothing useful can be done if the help itself cannot be written.
    let _ = match config::load_connections() {
        Ok(connections) if connections.is_empty() => {
            writeln!(out, "\nNo connections yet. Define them in {}", file.display())
        }
        Ok(connections) => {
            let names: Vec<String> = connections.iter().map(|c| format!("  {}", c.name)).collect();
            writeln!(out, "\nConnections ({}):\n{}", file.display(), names.join("\n"))
        }
        Err(error) => writeln!(out, "\n{error}"),
    };
}

/// A `--budget` the connection's database cannot hold a statement to, since
/// it cannot say what a statement will bill before running it, is a usage
/// error naming the database: ignored, it would promise a limit that is not
/// there (IFACE-015).
fn refuse_unheld_budget(budget: Option<u64>, backend: &dyn Backend, name: &str, kind: &str) -> Result<(), String> {
    if budget.is_none() || backend.honours_budget() {
        return Ok(());
    }
    Err(format!(
        "usage: --budget is refused for {name}: its database ({kind}) cannot say what a statement will bill \
         before running it, so the budget could not be held; leave --budget out (only bigquery honours it)"
    ))
}

/// Take `--budget SIZE` (or `--budget=SIZE`) out of the arguments: the most
/// one statement may bill, where the database can say in advance. It is the
/// person's alone, given at launch or per command, never by an agent
/// (IFACE-015).
fn take_budget(args: &[String]) -> Result<(Option<u64>, Vec<String>), String> {
    let mut budget = None;
    let mut rest = Vec::new();
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let value = if word == "--budget" {
            Some(words.next().ok_or("--budget needs a size, such as 10GB")?.clone())
        } else {
            word.strip_prefix("--budget=").map(str::to_string)
        };
        match value {
            Some(value) => budget = Some(gridpnt::privacy::parse_size(&value)?),
            None => rest.push(word.clone()),
        }
    }
    Ok((budget, rest))
}
