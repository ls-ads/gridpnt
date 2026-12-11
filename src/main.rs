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
use gridpnt::privacy::AgentSession;
use gridpnt::{config_cli, erd, mcp, remote, tui};

const USAGE: &str = "\
gridpnt — one safe, fast door to every database

Usage:
  gridpnt <connection>   open a connection from connections.ini
  gridpnt <file>         open a SQLite, DuckDB or Access database, or a data file
  gridpnt config [...]   add, list, show, edit, remove, or validate connections.ini
  gridpnt mcp <target>   run an MCP server on stdio for a connection or file
  gridpnt lsp [target]   run the language server on stdio
  gridpnt run [--to TARGET] [FILE]
                         send SQL (from FILE or standard input) to a
                         running gridpnt by connection name or pid:NUMBER
  gridpnt erd <target> [--schema NAME] [TABLE...]
                         print a Mermaid ERD of tables from their declared keys
  gridpnt --help         show this help
  gridpnt --version      show the version

Connections open read-only unless their section sets write = on.

Keys:
  j k h l             move                gg G    first / last row
  Ctrl-d Ctrl-u       half page           0 $     first / last column
  l / h  (catalog)    open / close        Enter   preview table
  Tab, Ctrl-w h/l     switch pane         :       run a query
  /  n  N             search              y  Y    copy cell / row
  Ctrl-c              cancel query        ?       all keys
  q                   quit";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.first().is_some_and(|arg| arg == "config") {
        return match config_cli::run(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("gridpnt: {error}");
                ExitCode::FAILURE
            }
        };
    }

    if args.first().is_some_and(|arg| arg == "run") {
        return match send(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("gridpnt: {error}");
                ExitCode::FAILURE
            }
        };
    }

    if args.first().is_some_and(|arg| arg == "mcp") {
        return match serve_mcp(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("gridpnt: {error}");
                ExitCode::FAILURE
            }
        };
    }

    if args.first().is_some_and(|arg| arg == "erd") {
        return match print_erd(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("gridpnt: {error}");
                ExitCode::FAILURE
            }
        };
    }

    if args.first().is_some_and(|arg| arg == "lsp") {
        return match serve_lsp(&args[1..]) {
            Ok(code) => ExitCode::from(code),
            Err(error) => {
                eprintln!("gridpnt: {error}");
                ExitCode::FAILURE
            }
        };
    }

    let target = match args.as_slice() {
        [flag] if flag == "--help" || flag == "-h" => {
            println!("{USAGE}");
            print_connections();
            return ExitCode::SUCCESS;
        }
        [flag] if flag == "--version" || flag == "-V" => {
            println!("gridpnt {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        [target] if !target.starts_with('-') => target,
        _ => {
            eprintln!("{USAGE}");
            print_connections();
            return ExitCode::FAILURE;
        }
    };

    let outcome = tui::theme::load()
        .and_then(|theme| open(resolve(target)?, true).map(|opened| (opened, theme)))
        .and_then(|(opened, theme)| {
            tui::run(opened.backend, opened.env, opened.write_enabled, theme).map_err(|e| e.to_string())
        });
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("gridpnt: {error}");
            ExitCode::FAILURE
        }
    }
}

struct Opened {
    backend: Box<dyn Backend>,
    name: String,
    env: Option<String>,
    write_enabled: bool,
    agent: AgentPolicy,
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
        agent: AgentPolicy::default(),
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
    let Connection {
        name,
        env,
        write,
        agent,
        kind,
    } = connection;
    let write_enabled = allow_write && write;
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
            let credentials = snowflake::auth::from_system(&settings)?;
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
    Ok(Opened {
        backend,
        name,
        env,
        write_enabled,
        agent,
    })
}

/// `gridpnt mcp <target>`: run an MCP server on stdio for one connection or file.
fn serve_mcp(args: &[String]) -> Result<(), String> {
    let [target] = args else {
        return Err("usage: gridpnt mcp <connection|file>".into());
    };
    if target.starts_with('-') {
        return Err("usage: gridpnt mcp <connection|file>".into());
    }
    let connection = resolve(target)?;
    let network = reaches_network(&connection.kind);
    let opened = open(connection, false)?;
    let session = AgentSession::new(
        opened.backend,
        opened.name,
        opened.env,
        opened.agent,
        AuditLog::default_location(),
    )
    .with_network(network);
    mcp::run(session).map_err(|e| e.to_string())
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
        _ => return Err("usage: gridpnt lsp [<connection|file>]".into()),
    };

    // A broken connections.ini must not stop the language server; it then
    // knows only its target.
    let configured: Vec<Configured> = config::load_connections()
        .unwrap_or_default()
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
    const USAGE: &str = "usage: gridpnt erd <connection|file> [--schema NAME] [TABLE...]";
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

/// `gridpnt run [--to TARGET] [FILE]`: send SQL to a running gridpnt.
fn send(args: &[String]) -> Result<(), String> {
    let (to, file) = match args {
        [] => (None, None),
        [file] if file != "--to" => (None, Some(file)),
        [flag, target] if flag == "--to" => (Some(target.as_str()), None),
        [flag, target, file] if flag == "--to" => (Some(target.as_str()), Some(file)),
        _ => return Err("usage: gridpnt run [--to TARGET] [FILE]".into()),
    };
    let sql = match file.filter(|file| *file != "-") {
        Some(file) => std::fs::read_to_string(file).map_err(|e| format!("cannot read {file}: {e}"))?,
        None => std::io::read_to_string(std::io::stdin()).map_err(|e| format!("cannot read standard input: {e}"))?,
    };
    // A `gridpnt:` directive line is for the language server; no database
    // is ever sent it. (EDIT-006)
    remote::send(lsp_context::strip_directive(&sql), to)
}

fn print_connections() {
    let Some(file) = config::config_dir().map(|dir| dir.join("connections.ini")) else {
        return;
    };
    match config::load_connections() {
        Ok(connections) if connections.is_empty() => {
            println!("\nNo connections yet. Define them in {}", file.display())
        }
        Ok(connections) => {
            println!("\nConnections ({}):", file.display());
            for connection in connections {
                println!("  {}", connection.name);
            }
        }
        Err(error) => println!("\n{error}"),
    }
}
