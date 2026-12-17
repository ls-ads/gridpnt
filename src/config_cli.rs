//! `gridpnt config` subcommand: create, inspect, validate, and edit
//! `connections.ini` without ever storing passwords or tokens. (D-006, SAFE-009)

use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use crate::backend::snowflake::auth as sf_auth;
use crate::config::{self, Kind, SnowflakeAuth};
use crate::tui::theme;

mod menu;
use menu::Form;

/// The start of `gridpnt config --help`, up to `--type`; `config_usage`
/// adds the type names and the rest of the flags.
const CONFIG_USAGE: &str = "\
gridpnt config — manage connections.ini (never stores passwords or tokens)

usage:
  gridpnt config                    show config paths and configured connections
  gridpnt config set [NAME] [FLAGS] add a connection, or change the settings given of one;
                                    with only a name, asks its questions at a terminal
  gridpnt config list               list the connections, with what an agent may be allowed
  gridpnt config show NAME          print one connection's block from connections.ini
  gridpnt config remove NAME [--yes]  remove a connection; asks first unless --yes
  gridpnt config path               print the path to connections.ini
  gridpnt config edit               open connections.ini in $VISUAL / $EDITOR and validate it
  gridpnt config check [NAME]       validate connections.ini and colors.ini, or one connection

`gridpnt config add` is the old name of `set`. A change that lets an agent be granted more
(`--allow`), or that lowers the spend gate on an allowed connection (`--billed` from on to
unset or off, or from unset to off), asks for the connection's name, typed at a terminal.

Flags for `gridpnt config set NAME` (`--host=x` works as `--host x`, and `_` as `-`).
Each database's page says which settings it reads.

Every connection:
  --env LABEL        environment label shown in the status line (e.g. prod, dev)
  --pin LIST         the only parts of the catalog to list, comma-separated (most network databases)
  --write on|off     guarded write mode in the grid (default off; the SQL databases that offer it)
  --allow LIST       content to let `gridpnt mcp --allow-content` give an agent cell values,
                     comments and database errors here; queries and spend are on by default
  --deny LIST        the powers on by default to keep from an agent here, the whole list:
                     queries (its own read-only queries), spend (operations that cost
                     money), all (closes it to agents), or none
  --audit-statements placeholders|full
                     keep statements in the audit log with values as ? (default) or
                     whole; full is asked at a terminal with the name typed
  --proxy URL        the http(s):// proxy for its HTTP traffic, in place of HTTPS_PROXY and
                     the like; an allowed connection uses this one or none
  --billed on|off    off: this connection bills nothing by the statement, so an agent's
                     statements need no spend power (default on); see docs/agents.md
  -f, --force        replace an existing connection's settings rather than change them
  --type TYPE        the kind of database, one of:";

/// The rest of the flags of `gridpnt config set`, grouped, with the
/// databases that read each. It starts with a line break rather than `\`,
/// which would also swallow the indent of a first flag. tests/docs.rs checks
/// that the help names every flag in `add_flags`.
const ADD_FLAGS_USAGE: &str = "
Where the database is:
  --host HOST        host name, http(s):// URL or Unix socket path (most network databases)
  --port PORT        TCP port, when not the usual one (most network databases)
  --path FILE        SQLite, DuckDB, Access or data file, md: name or remote file URL;
                     an Excel Online workbook's OneDrive path; a DuckLake catalog
  --uri URL          Iceberg REST catalog
  --endpoint URL     SPARQL endpoint, or Delta Sharing server (token in DELTA_SHARING_TOKEN)
  --account NAME     Snowflake account (e.g. org-account), or Azure Table Storage account
  --account-id ID    Cloudflare D1: account
  --database-id ID   Cloudflare D1: database
  --project ID       Google Cloud project (BigQuery, Spanner, Firestore)
  --project-id ID    Dremio Cloud project (Dremio Software needs none)
  --instance NAME    Spanner instance
  --location NAME    BigQuery location (e.g. US, EU)
  --region NAME      AWS region (Athena, Redshift, DynamoDB, CloudWatch Logs, Neptune, OpenSearch,
                     ElastiCache, MemoryDB, Prometheus, Iceberg), or a Firebase database's region
  --cluster NAME     Redshift provisioned cluster
  --workgroup NAME   Athena workgroup, or Redshift Serverless workgroup
  --warehouse NAME   Databricks SQL warehouse id, Snowflake warehouse, or Iceberg catalog warehouse
  --controller URL   Pinot Controller (lists tables and schemas)
  --system NAME      Teradata Query Service system name
  --org ALIAS        Salesforce CLI org alias or username
  --target-org ALIAS same as --org
  --instance-url URL Salesforce instance, for a token in SF_ACCESS_TOKEN
  --spreadsheet ID   Google Sheets spreadsheet (the id in its URL)
  --drive ID         Excel Online: OneDrive or SharePoint drive holding the workbook (with --item)
  --item ID          Excel Online: drive item id of the workbook
  --site ID          Excel Online: SharePoint site of the workbook (with --path or --item)
  --share NAME       Delta Sharing share (with --profile FILE.share, or --endpoint URL)
  --storage LIST     Iceberg: where table files are (s3://, abfss://, https:// or a directory);
                     nothing else is read
  --data-path PATH   DuckLake: where the data files are, if not beside the catalog
  --endpoint-type T  Iceberg on AWS: glue | s3_tables (with --region)
  --replica-set NAME MongoDB, DocumentDB, FerretDB: replica set name
  --db-host HOST     Db2 REST: database host the service reaches
  --db-port PORT     Db2 REST: database port the service reaches
  --workspace ID     Azure Monitor: Log Analytics workspace ID (Sentinel's included)
  --app ID           Azure Monitor: Application Insights application ID, instead of --workspace

What to read:
  --database NAME    database (most databases)
  --schema NAME      default schema (Snowflake, Trino), or the ORDS schema (Oracle)
  --catalog NAME     default catalog (Trino, Athena), or a DuckLake's catalog:
                     a .ducklake file, sqlite:<file> or postgres:<connection>
  --keyspace NAME    Cassandra, ScyllaDB, YCQL: keyspace for names without one
  --namespace NAME   SurrealDB namespace, or Iceberg namespace for names without one
  --bucket NAME      Couchbase bucket (with --bucket-scope: where names in queries resolve)
  --bucket-scope NAME  Couchbase scope in that bucket
  --collection NAME  Qdrant, Weaviate, Chroma, Milvus, Zilliz, Pinecone or Solr collection
                     for queries that name none
  --container NAME   Cosmos DB container for queries with no `-- container:` line
  --table NAME       Azure Table Storage table for queries that name none
  --index NAME       Meilisearch index for searches that name none
  --dataset NAME     SPARQL store's dataset (Jena Fuseki)
  --repository NAME  SPARQL store's repository (GraphDB, AllegroGraph)
  --log-groups LIST  CloudWatch Logs Insights: log groups for queries that name none (comma-separated)
  --tenant NAME      Chroma tenant; X-Scope-OrgID for Prometheus, Mimir or Loki;
                     AccountID[:ProjectID] for VictoriaLogs
  --name NAME        DuckLake, Iceberg: the name queries use for the lake or catalog
                     (not the connection's name)

Signing in:
  --user USER        user name (most databases)
  --auth MODE        sign-in method where a database has several, e.g. pat, keypair, oauth,
                     azure, aws, gcloud, windows, ntlm (each database page lists its own)
  --profile NAME     Databricks profile (~/.databrickscfg), Snowflake connection
                     (~/.snowflake/connections.toml), AWS profile, or Delta Sharing profile file
  --role ROLE        Snowflake, Trino or Firebird role
  --client-id ID     OAuth client id: Databricks service principal, or Iceberg catalog
  --oauth2-server-uri URL  Iceberg: OAuth2 token endpoint, if not the catalog's own
  --oauth2-scope SCOPE  Iceberg: the scope the OAuth2 token is asked for
  --private-key-file FILE  Snowflake: PKCS#8 PEM private key for key-pair sign-in
  --private-key-path FILE  same as --private-key-file
  --oauth-resource URI  Entra ID scope or resource URI: Snowflake (auth = azure),
                     Azure Data Explorer
  --scope URI        same as --oauth-resource
  --credentials-file FILE  Google service account or ADC file (BigQuery, Spanner, Firestore,
                     Firebase, Sheets, Google Cloud's managed Prometheus)
  --userstore-key KEY  SAP HANA: hdbuserstore key for hdbsql
  --db-user USER     Redshift: database user (provisioned clusters)
  --secret-arn ARN   Redshift: AWS Secrets Manager secret, by its ARN
  --auth-source NAME  MongoDB, DocumentDB, FerretDB: authentication database (default admin)
  --auth-level LEVEL  SurrealDB: where the user is defined: root | namespace | database
  --spn SPN          PostgreSQL, SQL Server: Kerberos / SSPI service principal name
  --service NAME     OpenSearch with --auth aws: signing service, es | aoss
  --cache-name NAME  Redis family with ElastiCache or MemoryDB: the cache whose IAM token to mint
  --serverless on|off  Redis family with ElastiCache: the cache is serverless (default off)
  --nodes LIST       Redis family: a cluster's other nodes (host[:port], comma-separated) that may get the login
  --log-mech MECH    Teradata logon mechanism: DEFAULT, TD1, TD2, LDAP, KRB5 or JWT

TLS:
  --sslmode MODE     require | prefer | disable (most network databases)
  --ssl-ca FILE      PEM file of CA certificates to trust instead of the OS store
                     (PostgreSQL, MySQL, SQL Server, Cassandra, MongoDB, Redis)
  --sslrootcert FILE same as --ssl-ca (PostgreSQL's name)
  --tls-server-name NAME  name the server's certificate must carry, if not the host
                     (PostgreSQL, MySQL, SQL Server, Cassandra, MongoDB, Redis)
  --sslcert FILE     PostgreSQL, MySQL: client certificate (mTLS)
  --sslkey FILE      PostgreSQL, MySQL: the client certificate's private key
  --trust-server-certificate on|off  skip the certificate check, for test servers only
                     (most network databases; default off)
  --wire-crypt on|off  Firebird wire encryption (default on; off only for a server on this machine)
  --is-ssl-connection on|off  Db2 REST: whether the service reaches its database over TLS

Transport and client programs:
  --mode MODE        ords | sqlcl (Oracle), rest | cli (Db2), rest | hdbsql (SAP HANA), rest (Teradata)
  --connect TARGET   Oracle SQLcl: service, TNS alias or EZConnect target
  --sqlcl-path FILE  Oracle SQLcl program (default `sql` on PATH)
  --cli NAME         Db2 command-line client: db2 or clpplus
  --cli-path FILE    Db2 command-line program (default `db2` or `clpplus` on PATH)
  --hdbsql-path FILE  SAP HANA hdbsql program (default `hdbsql` on PATH)
  --transport MODE   Hive, Spark, Impala: binary | http
  --http-path PATH   Hive, Spark, Impala: HiveServer2 HTTP path (default cliservice)
  --sasl on|off      Hive, Spark, Impala: SASL PLAIN login on the binary transport
  --api-version N    Salesforce REST API version (e.g. 62.0)
  --version N        InfluxDB version: 1 (default), 2 or 3
  --protocol NAME    Trino: presto sends Presto's headers, as --type presto does
  --mdbtools DIR     Access: the folder holding the mdbtools programs (default: on PATH)

Query behaviour:
  --header on|off    Sheets, Excel Online: the first row names the columns (default on)
  --level LEVEL      rqlite read consistency: none (default), weak, linearizable or strong
  --multistage on|off  Pinot multi-stage engine, for joins and subqueries
  --multi-stage on|off  same as --multistage
  --max-bytes-billed N  BigQuery: hard cap on the bytes a query may bill
  --output-location URL  Athena: S3 location for query results
  --language NAME    InfluxDB 3: sql (default) or influxql
  --dialect NAME     Spanner: googlesql (default) or postgresql, the dialect the language server
                     reads the connection's queries in (gridpnt itself asks the database)
  --timespan SPAN    Azure Monitor: the ISO 8601 duration every query covers (e.g. P1D)";

/// The text of `gridpnt config --help`. The type names come from the parser
/// itself, so the list is always complete.
fn config_usage() -> String {
    format!("{CONFIG_USAGE}\n{}\n{ADD_FLAGS_USAGE}", type_list())
}

/// Every name `type =` accepts, wrapped to sit under `--type`.
fn type_list() -> String {
    const INDENT: &str = "                     ";
    const WIDTH: usize = 100;
    let mut lines = Vec::new();
    let mut line = String::from(INDENT);
    for name in config::type_names() {
        if line.len() > INDENT.len() && line.len() + 1 + name.len() > WIDTH {
            lines.push(std::mem::replace(&mut line, String::from(INDENT)));
        }
        if line.len() > INDENT.len() {
            line.push(' ');
        }
        line.push_str(name);
    }
    lines.push(line);
    lines.join("\n")
}

const STARTER_INI: &str = "\
# gridpnt connections — credentials are never stored here.
# Run `gridpnt config set` for an interactive setup wizard.
#
# [sf_free]
# type = snowflake
# profile = sf_free
#
# [work]
# type = databricks
# profile = DEFAULT
# warehouse = 1234567890abcdef
# env = prod
# pin = main.sales
";

pub fn run(args: &[String]) -> Result<(), String> {
    use std::io::IsTerminal;
    let stdin = io::stdin();
    let stdout = io::stdout();
    let terminal = stdin.is_terminal();
    if args.iter().any(|arg| arg == "--allow" || arg.starts_with("--allow=")) {
        check_allowance_folder()?;
    }
    run_at(args, None, &mut stdin.lock(), &mut stdout.lock(), terminal)
}

/// `gridpnt mcp` reads allowances only from the connections.ini in the
/// folder the operating system gives as the person's own (convention A12).
/// Refuse to write one anywhere else, where it would never be honoured.
fn check_allowance_folder() -> Result<(), String> {
    let own = crate::os_folder::config_dir().map_err(|why| {
        format!("cannot set an allowance: the operating system did not say where your own folder is ({why})")
    })?;
    let used = config::config_dir().ok_or("cannot determine gridpnt's config folder")?;
    let same = |a: &Path, b: &Path| match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()),
    };
    if !same(&own, &used) {
        return Err(format!(
            "allowances are read only from {}, the folder the operating system gives as yours; \
             this connections.ini is in {}",
            own.join("connections.ini").display(),
            used.display()
        ));
    }
    Ok(())
}

/// Testable entry point with explicit config file override and stdio
/// streams, as if a person typed `input` at a terminal.
pub fn run_with_io(
    args: &[String],
    config_file_override: Option<PathBuf>,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<(), String> {
    run_at(args, config_file_override, input, out, true)
}

/// The same, saying whether `input` is a person at a terminal. Questions
/// that confirm a change are asked only there: from a script or an agent's
/// shell, such a change is refused (convention §8).
pub fn run_at(
    args: &[String],
    config_file_override: Option<PathBuf>,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    terminal: bool,
) -> Result<(), String> {
    let path = match config_file_override {
        Some(p) => p,
        None => config::config_dir()
            .map(|d| d.join("connections.ini"))
            .ok_or("cannot determine gridpnt config directory (HOME / XDG_CONFIG_HOME / APPDATA not set)")?,
    };

    let sub = args.first().map(String::as_str);
    // `gridpnt config set --help`, `gridpnt config show NAME -h` and the
    // like show the same help as `gridpnt config --help`, wherever the
    // flag comes (convention §3).
    if args.iter().skip(1).any(|arg| arg == "--help" || arg == "-h") {
        return writeln!(out, "{}", config_usage()).map_err(|e| e.to_string());
    }
    match sub {
        None => cmd_overview(&path, out),
        Some("--help" | "-h" | "help") => writeln!(out, "{}", config_usage()).map_err(|e| e.to_string()),
        Some("path") => writeln!(out, "{}", path.display()).map_err(|e| e.to_string()),
        Some("list") => cmd_list(&path, out),
        Some("show") => {
            // A flag is not a name (`config show --json`).
            let [_, name] = args else {
                return Err("usage: gridpnt config show <connection>".into());
            };
            if name.starts_with('-') {
                return Err("usage: gridpnt config show <connection>".into());
            }
            cmd_show(&path, name, out)
        }
        Some("remove") => cmd_remove(&path, &args[1..], input, out, terminal),
        Some("check") => match args {
            [_] => cmd_check(&path, None, out),
            [_, name] if !name.starts_with('-') => cmd_check(&path, Some(name), out),
            _ => Err("usage: gridpnt config check [<connection>]".into()),
        },
        Some("edit") => cmd_edit(&path, input, out, terminal),
        // `add` is the old name of `set`, kept because so much shows it.
        Some("set" | "add") => cmd_set(&path, &args[1..], input, out, terminal),
        // The other old names say what replaced them.
        Some(old @ ("ls" | "rm" | "delete" | "validate" | "new")) => {
            let new = match old {
                "ls" => "list",
                "rm" | "delete" => "remove",
                "validate" => "check",
                _ => "set",
            };
            Err(format!("usage: `gridpnt config {old}` is now `gridpnt config {new}`"))
        }
        // One line, as every error is (IFACE-022); the help says the rest.
        Some(other) => Err(format!(
            "unknown `gridpnt config` subcommand `{other}`; see gridpnt config --help"
        )),
    }
}

fn cmd_overview(path: &Path, out: &mut dyn Write) -> Result<(), String> {
    let colors = path.parent().map(|d| d.join("colors.ini"));
    writeln!(out, "connections: {}", path.display()).map_err(|e| e.to_string())?;
    if let Some(c) = colors {
        writeln!(out, "colors:      {}", c.display()).map_err(|e| e.to_string())?;
    }
    writeln!(out).map_err(|e| e.to_string())?;
    cmd_list(path, out)
}

fn cmd_list(path: &Path, out: &mut dyn Write) -> Result<(), String> {
    let text = read_existing(path)?;
    let conns = config::connections(&config::parse_ini(&text)).map_err(|e| format!("{}: {e}", path.display()))?;
    if conns.is_empty() {
        writeln!(
            out,
            "No connections configured yet. Run `gridpnt config set` to create one."
        )
        .map_err(|e| e.to_string())?;
        return Ok(());
    }
    for conn in &conns {
        let mut tags = Vec::new();
        if let Some(env) = &conn.env {
            tags.push(format!("env={env}"));
        }
        if conn.write {
            tags.push("write=on".into());
        }
        // What an agent may be granted, even when it is nothing (IFACE-009).
        tags.push(format!("allow={}", conn.allow.to_setting()));
        match conn.billed {
            config::Billed::On => tags.push("billed=on".into()),
            config::Billed::Off => tags.push("billed=off".into()),
            config::Billed::Unset => {}
        }
        let suffix = format!(" [{}]", tags.join(", "));
        writeln!(
            out,
            "  {:<16} {:<11} {}{suffix}",
            conn.name,
            kind_name(&conn.kind),
            summary(&conn.kind)
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn cmd_show(path: &Path, name: &str, out: &mut dyn Write) -> Result<(), String> {
    let text = read_existing(path)?;
    let Some(block) = extract_section(&text, name) else {
        return Err(format!("connection [{name}] not found in {}", path.display()));
    };
    config::connections(&config::parse_ini(block))?;
    writeln!(out, "{block}").map_err(|e| e.to_string())
}

fn cmd_remove(
    path: &Path,
    args: &[String],
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    terminal: bool,
) -> Result<(), String> {
    const USAGE: &str = "usage: gridpnt config remove <connection> [--yes]";
    let yes = args.iter().any(|arg| arg == "--yes" || arg == "-y");
    let names: Vec<&String> = args.iter().filter(|arg| !(*arg == "--yes" || *arg == "-y")).collect();
    let [name] = names[..] else {
        return Err(USAGE.into());
    };
    if name.starts_with('-') {
        return Err(USAGE.into());
    }
    let text = read_existing(path)?;
    let Some(updated) = remove_section(&text, name) else {
        return Err(format!("connection [{name}] not found in {}", path.display()));
    };
    if !yes {
        if !terminal {
            return Err(format!("removing [{name}] needs --yes when not at a terminal"));
        }
        let question = format!("Remove [{name}] from {}? (y/N)", path.display());
        let answer = prompt_optional(input, out, &question)?;
        if !answer.is_some_and(|answer| answer.eq_ignore_ascii_case("y")) {
            return Err("cancelled".into());
        }
    }
    // Ensure remaining file still parses cleanly before writing.
    config::connections(&config::parse_ini(&updated))
        .map_err(|e| format!("internal error after removing [{name}]: {e}"))?;
    write_config_file(path, &updated)?;
    writeln!(out, "Removed [{name}] from {}", path.display()).map_err(|e| e.to_string())
}

fn cmd_check(path: &Path, name: Option<&String>, out: &mut dyn Write) -> Result<(), String> {
    let text = read_existing(path)?;
    if let Some(name) = name {
        let Some(block) = extract_section(&text, name) else {
            return Err(format!("connection [{name}] not found in {}", path.display()));
        };
        validate_ini_syntax(block).map_err(|e| format!("{}: {e}", path.display()))?;
        config::connections(&config::parse_ini(block)).map_err(|e| format!("{}: {e}", path.display()))?;
        return writeln!(out, "OK: [{name}] in {}", path.display()).map_err(|e| e.to_string());
    }
    validate_ini_syntax(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let conns = config::connections(&config::parse_ini(&text)).map_err(|e| format!("{}: {e}", path.display()))?;
    // Also check colors.ini if present in the same directory.
    if let Some(colors_path) = path.parent().map(|d| d.join("colors.ini"))
        && colors_path.exists()
    {
        let colors_text =
            fs::read_to_string(&colors_path).map_err(|e| format!("cannot read {}: {e}", colors_path.display()))?;
        theme::parse_colors(&colors_text).map_err(|e| format!("{}: {e}", colors_path.display()))?;
    }
    writeln!(
        out,
        "OK: {} ({} connection{})",
        path.display(),
        conns.len(),
        if conns.len() == 1 { "" } else { "s" }
    )
    .map_err(|e| e.to_string())
}

fn cmd_edit(path: &Path, input: &mut dyn BufRead, out: &mut dyn Write, terminal: bool) -> Result<(), String> {
    let original = read_existing(path)?;
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let draft = crate::private_file::TempFile::create(
        dir,
        "gridpnt-edit",
        "ini",
        if path.exists() { &original } else { STARTER_INI },
    )?;
    let editor = std::env::var("VISUAL")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var("EDITOR").ok().filter(|v| !v.is_empty()))
        .unwrap_or_else(|| if cfg!(windows) { "notepad".into() } else { "vi".into() });

    let mut parts = editor.split_whitespace();
    let program = parts.next().ok_or("EDITOR is empty")?;
    let status = crate::host_program::command(program)
        .and_then(|mut command| command.args(parts).arg(draft.path()).status())
        .map_err(|e| format!("could not launch editor `{editor}`: {e}"))?;
    if !status.success() {
        return Err(format!("editor `{editor}` exited with {status}"));
    }
    let edited = fs::read_to_string(draft.path()).map_err(|e| format!("cannot read edited config: {e}"))?;
    validate_ini_syntax(&edited)?;
    let after = config::connections(&config::parse_ini(&edited))?;
    if read_existing(path)? != original {
        return Err("connections.ini changed while the editor was open".into());
    }
    // Editing the file by hand is a route to allowing an agent more, so it
    // asks what `config set --allow` asks (convention 4).
    let before = config::connections(&config::parse_ini(&original)).unwrap_or_default();
    for conn in &after {
        // An allowed connection pointed somewhere else is granted afresh.
        let was = before
            .iter()
            .find(|c| c.name == conn.name && c.points_where(conn))
            .map(|c| c.allow)
            .unwrap_or_default();
        let added = conn.allow.more_than(&was);
        if !added.is_empty() {
            confirm_grant(&conn.name, &added, conn.billed, input, out, terminal)?;
        }
        let was_full = before.iter().any(|c| c.name == conn.name && c.audit_full_statements);
        if conn.audit_full_statements && !was_full {
            confirm_full_statements(&conn.name, input, out, terminal)?;
        }
        // The same connection pointed elsewhere starts from unset.
        let was_billed = before
            .iter()
            .find(|c| c.name == conn.name && c.kind == conn.kind)
            .map_or(config::Billed::Unset, |c| c.billed);
        if lowers_spend_gate(conn, was_billed) {
            confirm_lowered(&conn.name, was_billed, conn.billed, input, out, terminal)?;
        }
    }
    write_config_file(path, &edited)?;
    cmd_check(path, None, out)
}

// ---------------------------------------------------------------------------
// `gridpnt config set [NAME] [FLAGS]` (and its old name, `add`)
// ---------------------------------------------------------------------------

struct AddFlags {
    name: Option<String>,
    force: bool,
    entries: Vec<(String, String)>,
}

fn cmd_set(
    path: &Path,
    args: &[String],
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    terminal: bool,
) -> Result<(), String> {
    let mut parsed = parse_add_args(args)?;
    // `--allow content,queries` is written as `allow = content queries`.
    for (key, value) in &mut parsed.entries {
        if key == "allow" {
            *value = config::Powers::parse(value)?.to_setting();
        }
        // `--deny queries,spend` narrows what an agent gets by default
        // (IFACE-040); it is written as `deny = queries spend`.
        if key == "deny" {
            *value = config::Powers::parse_denial(value)
                .map_err(|e| format!("usage: {e}"))?
                .to_setting();
        }
    }
    let existing_text = read_existing(path)?;
    let existing_sections = config::parse_ini(&existing_text);

    let (name, entries) = if !parsed.entries.is_empty() {
        // Flag mode: the settings given change those of an existing
        // connection and leave the rest; --force replaces them all.
        let name = parsed
            .name
            .ok_or("usage: gridpnt config set NAME [FLAGS]: the connection's name comes before the flags")?;
        validate_name(&name)?;
        let entries = match existing_sections.iter().find(|s| s.name == name) {
            Some(existing) if !parsed.force => {
                // Settings of one database mean nothing to another, so a
                // new type replaces the connection, and only on purpose.
                let given_type = parsed
                    .entries
                    .iter()
                    .find(|(k, _)| k == "type")
                    .map(|(_, v)| v.as_str());
                if let (Some(given), Some(current)) = (given_type, existing.get("type"))
                    && given != current
                {
                    return Err(format!(
                        "connection [{name}] already exists as type {current}; pass --force to replace it with a {given} connection"
                    ));
                }
                let replacing = parsed.entries.iter().any(|(k, _)| k == "allow");
                let mut merged = merge(&existing.entries, parsed.entries);
                // `--allow` is the fix the parser names for the settings it
                // replaced, so it takes their place. (D-056)
                if replacing {
                    merged.retain(|(k, _)| !config::REPLACED_BY_ALLOW.contains(&k.as_str()));
                }
                merged
            }
            _ => parsed.entries,
        };
        (name, entries)
    } else if terminal {
        // Interactive wizard mode.
        interactive_add(parsed.name, parsed.force, &existing_sections, input, out)?
    } else {
        return Err("usage: gridpnt config set NAME FLAGS: without flags it asks its questions at a terminal".into());
    };

    for (k, v) in &entries {
        validate_value(k, v)?;
    }
    let block = format_section(&name, &entries);
    let updated = upsert_section(&existing_text, &name, &block);

    // Validate the resulting file with the real config parser before touching disk!
    let all_conns =
        config::connections(&config::parse_ini(&updated)).map_err(|e| format!("invalid connection config: {e}"))?;
    let saved = all_conns
        .iter()
        .find(|c| c.name == name)
        .ok_or("internal error: saved connection missing after parse")?;

    // A change that gives an agent more needs the person, at a terminal,
    // to type the connection's name: never a flag, so an agent with a
    // shell cannot grant itself more (IFACE-009, convention §8).
    let previous = config::connections(&existing_sections)
        .ok()
        .and_then(|conns| conns.into_iter().find(|c| c.name == name));
    // The allowance belongs to what the connection points at: pointing an
    // allowed connection somewhere else grants its powers there afresh.
    let moved = previous.as_ref().is_some_and(|before| !before.points_where(saved));
    let before = match &previous {
        Some(before) if !moved => before.allow,
        _ => config::Powers::default(),
    };
    let granted = saved.allow.more_than(&before);
    if !granted.is_empty() {
        confirm_grant(&name, &granted, saved.billed, input, out, terminal)?;
    }
    let was_full = previous.as_ref().is_some_and(|before| before.audit_full_statements);
    if saved.audit_full_statements && !was_full {
        confirm_full_statements(&name, input, out, terminal)?;
    }
    // A connection pointed somewhere else starts from unset.
    let was_billed = match &previous {
        Some(before) if !moved => before.billed,
        _ => config::Billed::Unset,
    };
    if lowers_spend_gate(saved, was_billed) {
        confirm_lowered(&name, was_billed, saved.billed, input, out, terminal)?;
    }

    write_config_file(path, &updated)?;
    writeln!(out, "\nSaved [{name}] to {}:\n", path.display()).map_err(|e| e.to_string())?;
    write!(out, "{block}").map_err(|e| e.to_string())?;
    writeln!(out, "\nOpen with: gridpnt {name}").map_err(|e| e.to_string())?;
    if let Some(hint) = credential_hint(&saved.kind) {
        writeln!(out, "Auth hint: {hint}").map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Allowing an agent more of a connection needs its name typed at a
/// terminal: never a flag, never away from one (convention 8.7). The
/// question names the connection's `billed` setting, so a `billed = off`
/// saved earlier is seen before an agent is allowed more. (SAFE-008)
fn confirm_grant(
    name: &str,
    powers: &[&str],
    billed: config::Billed,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    terminal: bool,
) -> Result<(), String> {
    let billed = billed_setting(billed);
    if !terminal {
        return Err(format!(
            "this allows an agent more of [{name}] ({}), with {billed}; run it at a terminal and type the connection's name",
            powers.join(", ")
        ));
    }
    let question = format!(
        "This allows an agent more of [{name}]: {}. Its spend gate: {billed}. Type the connection's name to confirm",
        powers.join(", ")
    );
    if prompt_optional(input, out, &question)?.as_deref() != Some(name) {
        return Err("cancelled: the name typed did not match".into());
    }
    Ok(())
}

/// A `billed` setting as the person writes it.
fn billed_setting(billed: config::Billed) -> &'static str {
    match billed {
        config::Billed::On => "billed = on",
        config::Billed::Unset => "billed unset",
        config::Billed::Off => "billed = off",
    }
}

/// How high a `billed` setting holds the spend gate: `on` asks for every
/// statement, unset for a host gridpnt recognises or does not know, `off`
/// for none.
fn gate_height(billed: config::Billed) -> u8 {
    match billed {
        config::Billed::On => 2,
        config::Billed::Unset => 1,
        config::Billed::Off => 0,
    }
}

/// Whether saving `conn`, whose `billed` was `was`, lowers the spend gate
/// so that it must be asked as a grant is: to `off` always, since a script
/// could otherwise set it before the person grants a power, and `on` to
/// unset where an agent is allowed anything. Each lets an agent's
/// statements run with less asked. (SAFE-008, IFACE-015)
fn lowers_spend_gate(conn: &config::Connection, was: config::Billed) -> bool {
    let lower = gate_height(conn.billed) < gate_height(was);
    lower && (conn.billed == config::Billed::Off || config::allowed(conn))
}

/// Lowering the spend gate (to `off`, or on an allowed connection) needs
/// the connection's name typed at a terminal: never a flag, never away
/// from one (convention 8.7).
fn confirm_lowered(
    name: &str,
    was: config::Billed,
    now: config::Billed,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    terminal: bool,
) -> Result<(), String> {
    let change = format!("{} to {}", billed_setting(was), billed_setting(now));
    if !terminal {
        return Err(format!(
            "{change} lowers the spend gate on [{name}], so an agent's statements there need less asked; \
             run it at a terminal and type the connection's name"
        ));
    }
    let question = format!(
        "This changes [{name}] from {change}, so an agent's statements there need less asked before \
         they run. Type the connection's name to confirm"
    );
    if prompt_optional(input, out, &question)?.as_deref() != Some(name) {
        return Err("cancelled: the name typed did not match".into());
    }
    Ok(())
}

/// Keeping whole statements in the audit log stores the values written in
/// them, so it is the person's choice, made at a terminal with the
/// connection's name typed: never by a script or an agent. (IFACE-020)
fn confirm_full_statements(
    name: &str,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    terminal: bool,
) -> Result<(), String> {
    if !terminal {
        return Err(format!(
            "audit_statements = full keeps the values written in [{name}]'s statements in the audit log; \
             run it at a terminal and type the connection's name"
        ));
    }
    let question = format!(
        "This keeps whole statements, values included, in the audit log for [{name}]. \
         Type the connection's name to confirm"
    );
    if prompt_optional(input, out, &question)?.as_deref() != Some(name) {
        return Err("cancelled: the name typed did not match".into());
    }
    Ok(())
}

/// `existing` settings with `given` ones put in place of the same key, and
/// the new ones added after.
fn merge(existing: &[(String, String)], given: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut merged = existing.to_vec();
    for (key, value) in given {
        match merged.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = value,
            None => merged.push((key, value)),
        }
    }
    merged
}

fn parse_add_args(args: &[String]) -> Result<AddFlags, String> {
    let mut name = None;
    let mut force = false;
    let mut entries = Vec::new();
    let mut i = 0;

    while i < args.len() {
        let arg = &args[i];
        if arg == "--force" || arg == "-f" {
            force = true;
            i += 1;
            continue;
        }
        if let Some(raw_flag) = arg.strip_prefix("--") {
            let (flag_name, inline_val) = match raw_flag.split_once('=') {
                Some((k, v)) => (k, Some(v.to_string())),
                None => (raw_flag, None),
            };
            // Reject plaintext secret flags outright (SAFE-009).
            if config::secret_key(flag_name) {
                return Err(format!(
                    "--{flag_name} is refused: gridpnt never stores secrets in connections.ini"
                ));
            }
            let key = flag_to_ini_key(flag_name)
                .ok_or_else(|| format!("unknown flag `--{flag_name}` (run `gridpnt config --help`)"))?;
            let val = match inline_val {
                Some(v) => {
                    i += 1;
                    v
                }
                None => {
                    let next = args
                        .get(i + 1)
                        .ok_or_else(|| format!("usage: flag `--{flag_name}` requires a value"))?;
                    i += 2;
                    next.clone()
                }
            };
            validate_value(key, &val)?;
            entries.push((key.to_string(), val));
        } else if !arg.starts_with('-') && name.is_none() {
            name = Some(arg.clone());
            i += 1;
        } else {
            return Err(format!("unexpected argument `{arg}` (run `gridpnt config --help`)"));
        }
    }
    Ok(AddFlags { name, force, entries })
}

/// Every flag `gridpnt config set` takes, with the setting it writes. A flag
/// may also be spelled with `_` for `-` (`--db_host`). The parser reads only
/// this list, and tests/docs.rs checks the help, the man page and
/// docs/cli.md against it, so a new flag cannot go undocumented.
#[rustfmt::skip]
pub fn add_flags() -> &'static [(&'static str, &'static str)] {
    &[
        ("type", "type"), ("profile", "profile"), ("account", "account"), ("host", "host"),
        ("mode", "mode"), ("connect", "connect"), ("cli", "cli"), ("sqlcl-path", "sqlcl_path"),
        ("cli-path", "cli_path"), ("hdbsql-path", "hdbsql_path"), ("userstore-key", "userstore_key"),
        ("db-host", "db_host"), ("db-port", "db_port"), ("is-ssl-connection", "is_ssl_connection"),
        ("port", "port"), ("database", "database"), ("namespace", "namespace"), ("bucket", "bucket"),
        ("collection", "collection"), ("table", "table"), ("index", "index"), ("level", "level"),
        ("spreadsheet", "spreadsheet"), ("header", "header"), ("drive", "drive"), ("item", "item"),
        ("site", "site"), ("org", "org"), ("target-org", "org"), ("instance-url", "instance_url"),
        ("api-version", "api_version"), ("tenant", "tenant"), ("log-groups", "log_groups"),
        ("ssl-ca", "ssl_ca"), ("cache-name", "cache_name"), ("nodes", "nodes"), ("sslrootcert", "sslrootcert"),
        ("tls-server-name", "tls_server_name"), ("bucket-scope", "scope"), ("auth-level", "auth_level"),
        ("container", "container"), ("controller", "controller"), ("multistage", "multistage"),
        ("multi-stage", "multistage"), ("project-id", "project_id"), ("system", "system"),
        ("transport", "transport"), ("http-path", "http_path"), ("sasl", "sasl"),
        ("log-mech", "log_mech"), ("schema", "schema"), ("user", "user"), ("warehouse", "warehouse"),
        ("role", "role"), ("wire-crypt", "wire_crypt"), ("auth-source", "auth_source"),
        ("replica-set", "replica_set"), ("keyspace", "keyspace"), ("instance", "instance"),
        ("account-id", "account_id"), ("database-id", "database_id"), ("service", "service"),
        ("auth", "auth"), ("path", "path"), ("private-key-file", "private_key_file"),
        ("private-key-path", "private_key_file"), ("oauth-resource", "oauth_resource"),
        ("scope", "oauth_resource"), ("project", "project"), ("location", "location"),
        ("credentials-file", "credentials_file"), ("max-bytes-billed", "max_bytes_billed"),
        ("catalog", "catalog"), ("uri", "uri"), ("storage", "storage"), ("data-path", "data_path"),
        ("endpoint-type", "endpoint_type"), ("share", "share"), ("endpoint", "endpoint"),
        ("dataset", "dataset"), ("repository", "repository"), ("region", "region"),
        ("workgroup", "workgroup"), ("cluster", "cluster"), ("db-user", "db_user"),
        ("secret-arn", "secret_arn"), ("output-location", "output_location"),
        ("client-id", "client_id"), ("sslmode", "sslmode"), ("sslcert", "sslcert"),
        ("sslkey", "sslkey"), ("spn", "spn"), ("trust-server-certificate", "trust_server_certificate"),
        ("pin", "pin"), ("env", "env"), ("write", "write"), ("allow", "allow"), ("deny", "deny"),
        ("audit-statements", "audit_statements"), ("proxy", "proxy"),
        ("workspace", "workspace"), ("app", "app"), ("timespan", "timespan"),
        ("oauth2-server-uri", "oauth2_server_uri"), ("oauth2-scope", "oauth2_scope"), ("name", "name"),
        ("protocol", "protocol"), ("version", "version"), ("language", "language"), ("dialect", "dialect"),
        ("serverless", "serverless"), ("mdbtools", "mdbtools"), ("billed", "billed"),
    ]
}

fn flag_to_ini_key(flag: &str) -> Option<&'static str> {
    let flag = flag.replace('_', "-");
    add_flags()
        .iter()
        .find(|(name, _)| *name == flag)
        .map(|(_, setting)| *setting)
}

fn interactive_add(
    initial_name: Option<String>,
    force: bool,
    existing: &[config::Section],
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<(String, Vec<(String, String)>), String> {
    writeln!(
        out,
        "Add a gridpnt connection (credentials are never stored in connections.ini)\n"
    )
    .map_err(|e| e.to_string())?;

    let name = match initial_name {
        Some(n) => {
            validate_name(&n)?;
            n
        }
        None => {
            let n = prompt_required(input, out, "Connection name (e.g. work, sf_free)")?;
            validate_name(&n)?;
            n
        }
    };

    if existing.iter().any(|s| s.name == name) && !force {
        let ans = prompt_optional(
            input,
            out,
            &format!("Connection [{name}] already exists. Overwrite? [y/N]"),
        )?;
        if !matches!(ans.as_deref(), Some("y" | "Y" | "yes" | "YES")) {
            return Err("cancelled".into());
        }
    }

    let choice = menu::ask(input, out)?;
    // The product's own name, whichever of its names was typed: the
    // questions differ by product, not by spelling.
    let backend = choice.product.name;
    let form = choice.product.form;
    let mut entries = vec![("type".to_string(), choice.ty)];

    match form {
        Form::Databricks => {
            let found = discover_databricks_profiles();
            let profile_prompt = if found.is_empty() {
                "Profile in ~/.databrickscfg [optional]".into()
            } else {
                format!("Profile in ~/.databrickscfg (found: {}) [optional]", found.join(", "))
            };
            let profile = prompt_optional(input, out, &profile_prompt)?;
            let host = if profile.is_none() {
                prompt_optional(
                    input,
                    out,
                    "Workspace host (e.g. adb-123.azuredatabricks.net) [optional if DATABRICKS_HOST set]",
                )?
            } else {
                None
            };
            let warehouse = prompt_required(input, out, "SQL warehouse id")?;
            let client_id = prompt_optional(input, out, "OAuth M2M client_id [optional]")?;
            let pin = prompt_optional(
                input,
                out,
                "Catalog/schema pins (e.g. main.sales, main.finance) [optional]",
            )?;
            push_opt(&mut entries, "profile", profile);
            push_opt(&mut entries, "host", host);
            entries.push(("warehouse".into(), warehouse));
            push_opt(&mut entries, "client_id", client_id);
            push_opt(&mut entries, "pin", pin);
        }
        Form::Snowflake => {
            let found = discover_snowflake_profiles();
            let profile_prompt = if found.is_empty() {
                "Profile in ~/.snowflake/connections.toml [optional]".into()
            } else {
                format!(
                    "Profile in ~/.snowflake/connections.toml (found: {}) [optional]",
                    found.join(", ")
                )
            };
            let profile = prompt_optional(input, out, &profile_prompt)?;
            push_opt(&mut entries, "profile", profile.clone());
            if profile.is_none() {
                let account = prompt_required(
                    input,
                    out,
                    "Account identifier (e.g. org-account or xy12345.us-east-2.aws)",
                )?;
                entries.push(("account".into(), account));
                push_opt(
                    &mut entries,
                    "user",
                    prompt_optional(input, out, "User (required for keypair) [optional]")?,
                );
                push_opt(
                    &mut entries,
                    "warehouse",
                    prompt_optional(input, out, "Warehouse (e.g. COMPUTE_WH) [optional]")?,
                );
                push_opt(&mut entries, "role", prompt_optional(input, out, "Role [optional]")?);
                push_opt(
                    &mut entries,
                    "database",
                    prompt_optional(input, out, "Default database [optional]")?,
                );
                push_opt(
                    &mut entries,
                    "schema",
                    prompt_optional(input, out, "Default schema [optional]")?,
                );
                let auth = prompt_optional(input, out, "Auth (auto / pat / keypair / oauth / azure) [auto]")?;
                if let Some(a) = &auth
                    && !a.eq_ignore_ascii_case("auto")
                {
                    entries.push(("auth".into(), a.clone()));
                }
                if auth
                    .as_deref()
                    .is_some_and(|a| matches!(a.to_ascii_lowercase().as_str(), "keypair" | "key_pair" | "jwt"))
                {
                    let key = prompt_required(input, out, "Private key file (PKCS#8 PEM, e.g. ~/.snowflake/key.p8)")?;
                    entries.push(("private_key_file".into(), key));
                } else if auth
                    .as_deref()
                    .is_some_and(|a| matches!(a.to_ascii_lowercase().as_str(), "azure" | "entra" | "aad"))
                {
                    let res = prompt_required(input, out, "Entra oauth_resource (scope or URI)")?;
                    entries.push(("oauth_resource".into(), res));
                }
            }
            push_opt(
                &mut entries,
                "pin",
                prompt_optional(
                    input,
                    out,
                    "Catalog/schema pins (e.g. SNOWFLAKE_SAMPLE_DATA.TPCH_SF1) [optional]",
                )?,
            );
        }
        Form::Dsql => {
            entries.push((
                "host".into(),
                prompt_required(input, out, "Cluster endpoint (e.g. abc123.dsql.us-east-1.on.aws)")?,
            ));
            push_opt(&mut entries, "user", prompt_optional(input, out, "Role [admin]")?);
        }
        Form::Postgres => {
            entries.push((
                "host".into(),
                prompt_required(input, out, "Host (or Unix socket directory)")?,
            ));
            let port = match backend {
                "cockroachdb" => "Port [26257]",
                "yugabytedb" => "Port [5433]",
                "materialize" => "Port [6875]",
                "risingwave" => "Port [4566]",
                _ => "Port [5432]",
            };
            push_opt(&mut entries, "port", prompt_optional(input, out, port)?);
            entries.push(("database".into(), prompt_required(input, out, "Database")?));
            push_opt(&mut entries, "user", prompt_optional(input, out, "User [optional]")?);
            let auth = prompt_optional(input, out, "Auth (standard / azure / aws / dsql / gcloud) [standard]")?;
            if let Some(a) = auth
                && !a.eq_ignore_ascii_case("standard")
            {
                entries.push(("auth".into(), a));
            }
            push_opt(
                &mut entries,
                "sslmode",
                prompt_optional(input, out, "SSL mode (require / prefer / disable) [auto]")?,
            );
            push_opt(
                &mut entries,
                "pin",
                prompt_optional(input, out, "Schema pins (e.g. public, analytics) [optional]")?,
            );
        }
        Form::Sparql => {
            if backend == "sparql" {
                entries.push((
                    "endpoint".into(),
                    prompt_required(
                        input,
                        out,
                        "SPARQL query endpoint (e.g. http://localhost:3030/ds/sparql)",
                    )?,
                ));
            } else {
                // A store's preset adds its port and path to the host.
                entries.push((
                    "host".into(),
                    prompt_required(
                        input,
                        out,
                        "Host or URL (e.g. localhost; the store's port and path are added)",
                    )?,
                ));
                let store = match backend {
                    "fuseki" => Some(("dataset", "Dataset")),
                    "graphdb" | "allegrograph" => Some(("repository", "Repository")),
                    "stardog" => Some(("database", "Database")),
                    _ => None,
                };
                if let Some((key, question)) = store {
                    entries.push((key.into(), prompt_required(input, out, question)?));
                }
            }
            push_opt(
                &mut entries,
                "user",
                prompt_optional(
                    input,
                    out,
                    "User for HTTP Basic auth [optional; password from SPARQL_PASSWORD, or set SPARQL_TOKEN]",
                )?,
            );
            // Neptune signs with AWS IAM unless told not to; the other
            // stores only when asked, and only for Neptune's hosts.
            let neptune = backend == "neptune-sparql";
            let question = if neptune {
                "Auth (iam / none) [iam]"
            } else {
                "Auth (none / iam, for Amazon Neptune) [none]"
            };
            let auth = prompt_optional(input, out, question)?;
            let iam = auth
                .as_deref()
                .map_or(neptune, |a| matches!(a.to_ascii_lowercase().as_str(), "iam" | "aws"));
            push_opt(&mut entries, "auth", auth);
            if iam {
                for (key, question) in [
                    ("region", "AWS region [from AWS config]"),
                    ("profile", "AWS profile [optional]"),
                ] {
                    push_opt(&mut entries, key, prompt_optional(input, out, question)?);
                }
            }
        }
        Form::Access => {
            entries.push((
                "path".into(),
                prompt_required(input, out, "Access file (.mdb or .accdb)")?,
            ));
            push_opt(
                &mut entries,
                "mdbtools",
                prompt_optional(
                    input,
                    out,
                    "Directory of the mdbtools programs [optional; default PATH]",
                )?,
            );
        }
        Form::Dataverse => {
            entries.push((
                "host".into(),
                prompt_required(input, out, "Dataverse environment (e.g. contoso.crm.dynamics.com)")?,
            ));
            push_opt(
                &mut entries,
                "pin",
                prompt_optional(input, out, "Schema or schema.table pins [optional]")?,
            );
        }
        Form::Mssql => {
            let host = prompt_required(input, out, "Host (or server\\INSTANCE)")?;
            let default_port = if host.contains('\\') { "0 (SQL Browser)" } else { "1433" };
            entries.push(("host".into(), host));
            push_opt(
                &mut entries,
                "port",
                prompt_optional(input, out, &format!("Port [{default_port}]"))?,
            );
            entries.push(("database".into(), prompt_required(input, out, "Database")?));
            // Fabric signs in with Entra ID only, and Azure SQL and Synapse
            // usually do; SQL Server itself defaults to a SQL login.
            let auth = match backend {
                "fabric" => "entra".to_string(),
                "azuresql" | "synapse" => {
                    prompt_optional(input, out, "Auth (entra / sql) [entra]")?.unwrap_or_else(|| "entra".into())
                }
                _ => prompt_optional(input, out, "Auth (sql / windows / ntlm / entra) [sql]")?
                    .unwrap_or_else(|| "sql".into()),
            };
            let entra = matches!(auth.to_ascii_lowercase().as_str(), "entra" | "azure" | "aad");
            if !auth.eq_ignore_ascii_case("sql") {
                entries.push(("auth".into(), auth));
            }
            // An Entra token names its own user.
            if !entra {
                push_opt(&mut entries, "user", prompt_optional(input, out, "User [optional]")?);
            }
            push_opt(
                &mut entries,
                "sslmode",
                prompt_optional(input, out, "SSL mode (require / prefer / disable) [auto]")?,
            );
            let tsc = prompt_optional(input, out, "Trust self-signed server cert (on / off) [off]")?;
            if tsc
                .as_deref()
                .is_some_and(|v| v.eq_ignore_ascii_case("on") || v.eq_ignore_ascii_case("yes"))
            {
                entries.push(("trust_server_certificate".into(), "on".into()));
            }
            push_opt(
                &mut entries,
                "pin",
                prompt_optional(input, out, "Schema pins (e.g. dbo, sales) [optional]")?,
            );
        }
        Form::Mysql => {
            entries.push((
                "host".into(),
                prompt_required(input, out, "Host (or Unix socket path)")?,
            ));
            let port = match backend {
                "oceanbase" => "Port [2881]",
                "tidb" => "Port [4000]",
                "starrocks" | "doris" => "Port [9030]",
                _ => "Port [3306]",
            };
            push_opt(&mut entries, "port", prompt_optional(input, out, port)?);
            push_opt(
                &mut entries,
                "database",
                prompt_optional(input, out, "Default database/schema [optional]")?,
            );
            push_opt(&mut entries, "user", prompt_optional(input, out, "User [optional]")?);
            let auth = prompt_optional(input, out, "Auth (standard / azure / aws / gcloud) [standard]")?;
            if let Some(a) = auth
                && !a.eq_ignore_ascii_case("standard")
            {
                entries.push(("auth".into(), a));
            }
            push_opt(
                &mut entries,
                "sslmode",
                prompt_optional(input, out, "SSL mode (require / prefer / disable) [auto]")?,
            );
            let tsc = prompt_optional(input, out, "Trust self-signed server cert (on / off) [off]")?;
            if tsc
                .as_deref()
                .is_some_and(|v| v.eq_ignore_ascii_case("on") || v.eq_ignore_ascii_case("yes"))
            {
                entries.push(("trust_server_certificate".into(), "on".into()));
            }
            push_opt(
                &mut entries,
                "pin",
                prompt_optional(input, out, "Schema pins (e.g. app, billing) [optional]")?,
            );
        }
        Form::DuckDb => {
            let path = if backend == "motherduck" {
                let database = prompt_required(
                    input,
                    out,
                    "MotherDuck database (e.g. md:sample_data; token from MOTHERDUCK_TOKEN)",
                )?;
                // A bare name means a MotherDuck database, never a local file.
                if database.starts_with("md:") || database.starts_with("motherduck:") {
                    database
                } else {
                    format!("md:{database}")
                }
            } else {
                prompt_required(
                    input,
                    out,
                    "Path or URI (DuckDB file, .parquet/.csv/.tsv/.json, md:<db>, or https:///s3:// URL)",
                )?
            };
            entries.push(("path".into(), path));
        }
        Form::Sqlite => {
            entries.push((
                "path".into(),
                prompt_required(input, out, "Path to SQLite database file")?,
            ));
        }
        Form::ClickHouse => {
            entries.push((
                "host".into(),
                prompt_required(
                    input,
                    out,
                    "Host or URL (e.g. https://xyz.clickhouse.cloud:8443 or 127.0.0.1)",
                )?,
            ));
            push_opt(&mut entries, "port", prompt_optional(input, out, "Port [auto]")?);
            push_opt(&mut entries, "user", prompt_optional(input, out, "User [default]")?);
            push_opt(
                &mut entries,
                "database",
                prompt_optional(input, out, "Default database [optional]")?,
            );
            push_opt(
                &mut entries,
                "pin",
                prompt_optional(input, out, "Database/table pins (e.g. analytics) [optional]")?,
            );
        }
        Form::BigQuery => {
            push_opt(
                &mut entries,
                "project",
                prompt_optional(input, out, "GCP project ID [optional if in credentials/env]")?,
            );
            push_opt(
                &mut entries,
                "location",
                prompt_optional(input, out, "Location (e.g. US, EU) [optional]")?,
            );
            push_opt(
                &mut entries,
                "credentials_file",
                prompt_optional(input, out, "Service account / ADC JSON path [optional]")?,
            );
            push_opt(
                &mut entries,
                "max_bytes_billed",
                prompt_optional(input, out, "Max bytes billed safety cap [optional]")?,
            );
            push_opt(
                &mut entries,
                "pin",
                prompt_optional(input, out, "Dataset/table pins (e.g. analytics) [optional]")?,
            );
        }
        Form::Trino => {
            entries.push((
                "host".into(),
                prompt_required(input, out, "Coordinator host or URL (e.g. https://trino.internal:8443)")?,
            ));
            push_opt(&mut entries, "port", prompt_optional(input, out, "Port [auto]")?);
            push_opt(&mut entries, "user", prompt_optional(input, out, "User [optional]")?);
            push_opt(
                &mut entries,
                "catalog",
                prompt_optional(input, out, "Default catalog [optional]")?,
            );
            push_opt(
                &mut entries,
                "schema",
                prompt_optional(input, out, "Default schema [optional]")?,
            );
            push_opt(
                &mut entries,
                "pin",
                prompt_optional(input, out, "Catalog/schema pins (e.g. iceberg.sales) [optional]")?,
            );
        }
        Form::Athena => {
            push_opt(
                &mut entries,
                "region",
                prompt_optional(input, out, "AWS region (e.g. us-east-1) [optional if AWS_REGION set]")?,
            );
            push_opt(
                &mut entries,
                "profile",
                prompt_optional(input, out, "AWS profile in ~/.aws/credentials [optional]")?,
            );
            push_opt(
                &mut entries,
                "workgroup",
                prompt_optional(input, out, "Athena workgroup (e.g. primary) [optional]")?,
            );
            push_opt(
                &mut entries,
                "output_location",
                prompt_optional(input, out, "S3 output location (s3://bucket/prefix/) [optional]")?,
            );
            push_opt(
                &mut entries,
                "catalog",
                prompt_optional(input, out, "Default catalog [AwsDataCatalog]")?,
            );
            push_opt(
                &mut entries,
                "database",
                prompt_optional(input, out, "Default database [optional]")?,
            );
            push_opt(
                &mut entries,
                "pin",
                prompt_optional(
                    input,
                    out,
                    "Catalog/database pins (e.g. AwsDataCatalog.sales) [optional]",
                )?,
            );
        }
        Form::LibSql => {
            entries.push((
                "host".into(),
                prompt_required(input, out, "Host or URL (e.g. libsql://mydb-org.turso.io or 127.0.0.1)")?,
            ));
            push_opt(&mut entries, "port", prompt_optional(input, out, "Port [auto]")?);
            push_opt(
                &mut entries,
                "pin",
                prompt_optional(input, out, "Table pins (e.g. users, orders) [optional]")?,
            );
        }
        Form::Redshift => {
            entries.push(("database".into(), prompt_required(input, out, "Database (e.g. dev)")?));
            let wg = prompt_optional(
                input,
                out,
                "Serverless workgroup name (leave blank for Provisioned cluster)",
            )?;
            if let Some(w) = wg {
                entries.push(("workgroup".into(), w));
            } else {
                entries.push((
                    "cluster".into(),
                    prompt_required(input, out, "Provisioned cluster identifier")?,
                ));
                push_opt(
                    &mut entries,
                    "db_user",
                    prompt_optional(input, out, "IAM db_user [optional if using secret_arn]")?,
                );
            }
            push_opt(
                &mut entries,
                "secret_arn",
                prompt_optional(input, out, "AWS Secrets Manager ARN [optional]")?,
            );
            push_opt(
                &mut entries,
                "region",
                prompt_optional(input, out, "AWS region (e.g. us-east-1) [optional if AWS_REGION set]")?,
            );
            push_opt(
                &mut entries,
                "profile",
                prompt_optional(input, out, "AWS profile in ~/.aws/credentials [optional]")?,
            );
            push_opt(
                &mut entries,
                "pin",
                prompt_optional(
                    input,
                    out,
                    "Schema/table pins (e.g. public, analytics.orders) [optional]",
                )?,
            );
        }
        Form::Enterprise => {
            let fields: &[(&str, &str)] = match backend {
                "oracle" => &[
                    ("host", "ORDS URL (blank for SQLcl)"),
                    ("schema", "ORDS schema alias [defaults to user]"),
                    ("connect", "SQLcl connect target [optional]"),
                ],
                "db2" => &[
                    ("host", "REST URL or CLPPlus database host [blank for catalog alias]"),
                    ("database", "Database"),
                    (
                        "db_host",
                        "Database host behind REST service [defaults to endpoint host]",
                    ),
                    ("port", "Database port [50000]"),
                    ("cli", "CLI program (db2 or clpplus) [optional]"),
                ],
                _ => &[
                    ("host", "Statement URL or hdbsql host:port"),
                    ("database", "Tenant database [optional]"),
                    ("userstore_key", "hdbuserstore key name [optional]"),
                ],
            };
            for &(key, label) in fields.iter().chain(&[
                ("user", "Database user [optional]"),
                ("pin", "Schema or schema.table pins [optional]"),
            ]) {
                push_opt(&mut entries, key, prompt_optional(input, out, label)?);
            }
        }
        Form::Search => {
            entries.push((
                "host".into(),
                prompt_required(input, out, "Host or URL (e.g. https://search.example.com or 127.0.0.1)")?,
            ));
            push_opt(
                &mut entries,
                "port",
                prompt_optional(input, out, "Port [9200 for a bare host]")?,
            );
            push_opt(
                &mut entries,
                "user",
                prompt_optional(input, out, "User for a password [optional]")?,
            );
            // AWS signing is for Amazon OpenSearch Service, which has no ES|QL.
            let question = if backend == "opensearch" {
                "Auth (auto / basic / apikey / bearer / aws / none) [auto]"
            } else {
                "Auth (auto / basic / apikey / bearer / none) [auto]"
            };
            let auth = prompt_optional(input, out, question)?;
            let aws = backend == "opensearch" && auth.as_deref().is_some_and(|a| a.eq_ignore_ascii_case("aws"));
            push_opt(&mut entries, "auth", auth.filter(|a| !a.eq_ignore_ascii_case("auto")));
            if aws {
                push_opt(
                    &mut entries,
                    "region",
                    prompt_optional(input, out, "AWS region [from ~/.aws/config]")?,
                );
                push_opt(
                    &mut entries,
                    "profile",
                    prompt_optional(input, out, "AWS profile [optional]")?,
                );
                push_opt(
                    &mut entries,
                    "service",
                    prompt_optional(input, out, "AWS service (es for a domain, aoss for Serverless) [es]")?,
                );
            }
            push_opt(
                &mut entries,
                "sslmode",
                prompt_optional(input, out, "SSL mode (require / prefer / disable) [auto]")?,
            );
            push_opt(
                &mut entries,
                "pin",
                prompt_optional(input, out, "Index, alias or data stream pins (e.g. logs-*) [optional]")?,
            );
        }
        Form::Redis => {
            entries.push((
                "host".into(),
                prompt_required(input, out, "Host (e.g. localhost or rediss://cache.example.com)")?,
            ));
            let port = if backend == "kvrocks" {
                "Port [6666]"
            } else {
                "Port [6379]"
            };
            push_opt(&mut entries, "port", prompt_optional(input, out, port)?);
            push_opt(
                &mut entries,
                "user",
                prompt_optional(input, out, "ACL user [optional]")?,
            );
            push_opt(
                &mut entries,
                "database",
                prompt_optional(input, out, "Database number [0]")?,
            );
            push_opt(
                &mut entries,
                "sslmode",
                prompt_optional(input, out, "TLS (require / prefer / disable) [prefer]")?,
            );
            push_opt(
                &mut entries,
                "trust_server_certificate",
                prompt_optional(input, out, "Trust an unverified server certificate (on / off) [off]")?,
            );
            // Managed clouds log in with a token instead of a password. (DB-042)
            let login = prompt_optional(
                input,
                out,
                "Login (password / elasticache / memorydb / google / azure) [password]",
            )?;
            if let Some(login) = login.filter(|l| !l.eq_ignore_ascii_case("password")) {
                let lower = login.to_ascii_lowercase();
                let aws = matches!(lower.as_str(), "elasticache" | "aws" | "memorydb");
                // An IAM or Entra token signs in as a user the login names.
                if (aws || matches!(lower.as_str(), "azure" | "entra")) && !entries.iter().any(|(key, _)| key == "user")
                {
                    entries.push((
                        "user".into(),
                        prompt_required(
                            input,
                            out,
                            "User the token signs in as (the IAM-enabled user, or on Azure the identity's object ID)",
                        )?,
                    ));
                }
                if aws {
                    entries.push((
                        "cache_name".into(),
                        prompt_required(input, out, "Cache or cluster name the IAM token is for")?,
                    ));
                    // Only ElastiCache has serverless caches.
                    if lower != "memorydb" {
                        push_opt(
                            &mut entries,
                            "serverless",
                            prompt_optional(input, out, "ElastiCache Serverless cache (on / off) [off]")?,
                        );
                    }
                    for (key, question) in [
                        ("region", "AWS region [from AWS config]"),
                        ("profile", "AWS profile [optional]"),
                    ] {
                        push_opt(&mut entries, key, prompt_optional(input, out, question)?);
                    }
                }
                entries.push(("auth".into(), login));
            }
            push_opt(
                &mut entries,
                "pin",
                prompt_optional(input, out, "Key patterns (e.g. user:*,order:*) [optional]")?,
            );
        }
        Form::Druid => {
            entries.push((
                "host".into(),
                prompt_required(
                    input,
                    out,
                    "Router or Broker URL (e.g. https://druid.example.com or http://localhost:8888)",
                )?,
            ));
            push_opt(
                &mut entries,
                "user",
                prompt_optional(
                    input,
                    out,
                    "User for HTTP Basic auth [optional; password from DRUID_PASSWORD]",
                )?,
            );
            push_opt(
                &mut entries,
                "pin",
                prompt_optional(input, out, "Schema or schema.table pins (e.g. druid) [optional]")?,
            );
        }
        Form::Hive => {
            entries.push((
                "host".into(),
                prompt_required(
                    input,
                    out,
                    "Host name, or an http(s):// URL for the HTTP transport (e.g. hive.example.com)",
                )?,
            ));
            let port = if backend == "impala" {
                "Port [21050, or 28000 over HTTP]"
            } else {
                "Port [10000, or 10001 over HTTP]"
            };
            for (key, question) in [
                ("port", port),
                ("user", "User [optional; password from HIVE_PASSWORD]"),
                ("database", "Database to start in [optional]"),
                ("pin", "Database or database.table pins [optional]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::InfluxDb => {
            entries.push((
                "host".into(),
                prompt_required(
                    input,
                    out,
                    "InfluxDB URL (e.g. https://influx.example.com or http://localhost:8086)",
                )?,
            ));
            let version = prompt_optional(input, out, "InfluxDB version (1 / 2 / 3) [1]")?;
            let v3 = version.as_deref() == Some("3");
            push_opt(&mut entries, "version", version);
            // Version 3 speaks SQL, or InfluxQL when asked, and always
            // queries one database.
            if v3 {
                push_opt(
                    &mut entries,
                    "language",
                    prompt_optional(input, out, "Query language (sql / influxql) [sql]")?,
                );
                entries.push(("database".into(), prompt_required(input, out, "Database")?));
            } else {
                push_opt(
                    &mut entries,
                    "database",
                    prompt_optional(input, out, "Default database [optional]")?,
                );
            }
            for (key, question) in [
                ("user", "User [optional; password from INFLUX_PASSWORD]"),
                ("pin", "Database or database.measurement pins [optional]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::Vector => {
            let url = match backend {
                "qdrant" => "Qdrant URL (e.g. https://qdrant.example.com or http://localhost:6333)",
                "weaviate" => "Weaviate URL (e.g. https://weaviate.example.com or http://localhost:8080)",
                "chroma" => "Chroma URL (e.g. https://chroma.example.com or http://localhost:8000)",
                "milvus" => "Milvus URL (e.g. https://milvus.example.com or http://localhost:19530)",
                "zilliz" => "Zilliz Cloud endpoint (e.g. https://in03-xxx.api.gcp-us-west1.zillizcloud.com)",
                _ => "Pinecone API URL [optional; https://api.pinecone.io]",
            };
            if backend == "pinecone" {
                push_opt(&mut entries, "host", prompt_optional(input, out, url)?);
            } else {
                entries.push(("host".into(), prompt_required(input, out, url)?));
            }
            if matches!(backend, "milvus" | "zilliz" | "chroma") {
                push_opt(
                    &mut entries,
                    "database",
                    prompt_optional(input, out, "Database [optional]")?,
                );
            }
            if backend == "chroma" {
                push_opt(
                    &mut entries,
                    "tenant",
                    prompt_optional(input, out, "Tenant [optional]")?,
                );
            }
            for (key, question) in [
                ("collection", "Collection for queries that name none [optional]"),
                ("pin", "Collection pins [optional]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::Neptune => {
            entries.push((
                "host".into(),
                prompt_required(
                    input,
                    out,
                    "Cluster endpoint (e.g. db.cluster-ro-abc.us-east-1.neptune.amazonaws.com)",
                )?,
            ));
            for (key, question) in [
                ("region", "AWS region [optional; from AWS_REGION or ~/.aws/config]"),
                ("profile", "AWS profile [optional]"),
                ("auth", "Authentication (iam / none) [iam]"),
                ("pin", "Label or relationship type pins [optional]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::Couchbase => {
            entries.push((
                "host".into(),
                prompt_required(
                    input,
                    out,
                    "Couchbase host or URL (e.g. cb.example.com, or http://localhost:8093)",
                )?,
            ));
            for (key, question) in [
                ("bucket", "Bucket where names in queries resolve [optional]"),
                ("scope", "Scope in that bucket [optional; needed with a bucket]"),
                ("user", "User [optional; password from COUCHBASE_PASSWORD]"),
                ("pin", "Bucket pins [optional]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::Documents => {
            let (url, user, database) = match backend {
                "surrealdb" => (
                    "SurrealDB URL (e.g. https://surreal.example.com or http://localhost:8000)",
                    "User [optional; password from SURREALDB_PASSWORD]",
                    "Database",
                ),
                "arangodb" => (
                    "ArangoDB URL (e.g. https://arango.example.com or http://localhost:8529)",
                    "User [optional; password from ARANGO_PASSWORD]",
                    "Database [_system]",
                ),
                _ => (
                    "CouchDB URL (e.g. https://couch.example.com or http://localhost:5984)",
                    "User [optional; password from COUCHDB_PASSWORD]",
                    "Default database for queries that name none [optional]",
                ),
            };
            entries.push(("host".into(), prompt_required(input, out, url)?));
            if backend == "surrealdb" {
                entries.push(("namespace".into(), prompt_required(input, out, "Namespace")?));
                entries.push(("database".into(), prompt_required(input, out, database)?));
            } else {
                push_opt(&mut entries, "database", prompt_optional(input, out, database)?);
            }
            let pins = if backend == "couchdb" {
                "Database pins [optional]"
            } else {
                "Table or collection pins [optional]"
            };
            push_opt(&mut entries, "user", prompt_optional(input, out, user)?);
            if backend == "surrealdb" && entries.iter().any(|(key, _)| key == "user") {
                let level = "Where the user is defined (root / namespace / database) [root]";
                push_opt(&mut entries, "auth_level", prompt_optional(input, out, level)?);
            }
            push_opt(&mut entries, "pin", prompt_optional(input, out, pins)?);
        }
        Form::QuestDb => {
            entries.push((
                "host".into(),
                prompt_required(
                    input,
                    out,
                    "QuestDB URL (e.g. https://questdb.example.com or http://localhost:9000)",
                )?,
            ));
            for (key, question) in [
                (
                    "user",
                    "User for HTTP Basic auth [optional; password from QUESTDB_PASSWORD]",
                ),
                ("pin", "Table pins [optional]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::Prometheus => {
            let example = if backend == "prometheus" {
                "Prometheus URL (e.g. https://prometheus.example.com or http://localhost:9090)"
            } else {
                "VictoriaMetrics URL (e.g. https://vm.example.com or http://localhost:8428)"
            };
            entries.push(("host".into(), prompt_required(input, out, example)?));
            let mut questions = vec![(
                "user",
                "User for HTTP Basic auth [optional; password from the environment]",
            )];
            // The managed services run Prometheus, never VictoriaMetrics.
            if backend == "prometheus" {
                questions.push((
                    "auth",
                    "Managed service auth (aws / google / azure) [optional; standard]",
                ));
            }
            questions.push(("tenant", "Tenant sent as X-Scope-OrgID (Mimir, Cortex) [optional]"));
            questions.push(("pin", "Metric name prefixes to list (e.g. http_, node_) [optional]"));
            for (key, question) in questions {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::Loki => {
            entries.push((
                "host".into(),
                prompt_required(
                    input,
                    out,
                    "Loki URL (e.g. https://logs.example.com or http://localhost:3100)",
                )?,
            ));
            for (key, question) in [
                (
                    "user",
                    "User for HTTP Basic auth [optional; password from LOKI_PASSWORD]",
                ),
                ("tenant", "Tenant sent as X-Scope-OrgID [optional]"),
                ("pin", "Label names to list (e.g. service_name, namespace) [optional]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::Iceberg => {
            match prompt_optional(
                input,
                out,
                "Iceberg REST catalog URL (e.g. https://catalog.example.com/api/catalog) [empty for AWS Glue or S3 Tables]",
            )? {
                Some(uri) => entries.push(("uri".into(), uri)),
                None => {
                    entries.push((
                        "endpoint_type".into(),
                        prompt_required(input, out, "AWS service (glue or s3_tables)")?,
                    ));
                    entries.push((
                        "region".into(),
                        prompt_required(input, out, "AWS region (e.g. us-east-1)")?,
                    ));
                }
            }
            entries.push((
                "warehouse".into(),
                prompt_required(
                    input,
                    out,
                    "Warehouse (its name, an AWS account ID, or a table bucket ARN)",
                )?,
            ));
            for (key, question) in [
                (
                    "client_id",
                    "OAuth2 client ID [optional; secret from ICEBERG_CLIENT_SECRET]",
                ),
                (
                    "storage",
                    "Where table files are, e.g. s3://bucket/warehouse/ [optional; nothing else is read]",
                ),
                ("namespace", "Namespace for table names without one [optional]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::DeltaSharing => {
            match prompt_optional(
                input,
                out,
                "Profile file from the provider (e.g. ~/.delta-sharing/sales.share) [empty to give an endpoint]",
            )? {
                Some(profile) => entries.push(("profile".into(), profile)),
                None => entries.push((
                    "endpoint".into(),
                    prompt_required(input, out, "Sharing server URL [token from DELTA_SHARING_TOKEN]")?,
                )),
            }
            entries.push(("share".into(), prompt_required(input, out, "Share name")?));
        }
        Form::DuckLake => {
            entries.push((
                "catalog".into(),
                prompt_required(
                    input,
                    out,
                    "DuckLake catalog (a .ducklake file, sqlite:<file> or postgres:<connection>)",
                )?,
            ));
            push_opt(
                &mut entries,
                "data_path",
                prompt_optional(
                    input,
                    out,
                    "Where its data files are, if not beside the catalog [optional]",
                )?,
            );
        }
        Form::Solr => {
            entries.push((
                "host".into(),
                prompt_required(
                    input,
                    out,
                    "Solr URL (e.g. https://search.example.com or http://localhost:8983)",
                )?,
            ));
            for (key, question) in [
                ("collection", "Collection for queries that name none [optional]"),
                (
                    "user",
                    "User for HTTP Basic auth [optional; password from SOLR_PASSWORD]",
                ),
                ("pin", "Collections to list [optional]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::Etcd => {
            entries.push((
                "host".into(),
                prompt_required(
                    input,
                    out,
                    "etcd URL (e.g. https://etcd.example.com:2379 or http://localhost:2379)",
                )?,
            ));
            for (key, question) in [
                ("user", "User to sign in as [optional; password from ETCD_PASSWORD]"),
                ("pin", "Key prefixes to list (e.g. /app/, /config/) [optional]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::AzureTable => {
            match prompt_optional(
                input,
                out,
                "Storage account name (e.g. mystorage) [empty to give an endpoint URL]",
            )? {
                Some(account) => entries.push(("account".into(), account)),
                None => entries.push((
                    "host".into(),
                    prompt_required(
                        input,
                        out,
                        "Table endpoint URL (e.g. https://acct.table.cosmos.azure.com or http://127.0.0.1:10002/devstoreaccount1)",
                    )?,
                )),
            }
            for (key, question) in [
                ("table", "Table for queries that name none [optional]"),
                ("pin", "Tables to list [optional; needed with a SAS for one table]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::Tdengine => {
            entries.push((
                "host".into(),
                prompt_required(
                    input,
                    out,
                    "TDengine REST URL (e.g. https://tdengine.example.com:6041 or http://localhost:6041)",
                )?,
            ));
            for (key, question) in [
                ("user", "User [password from TDENGINE_PASSWORD]"),
                ("database", "Database for names without one [optional]"),
                ("pin", "Databases to list [optional]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::Rqlite => {
            entries.push((
                "host".into(),
                prompt_required(
                    input,
                    out,
                    "rqlite URL (e.g. https://rqlite.example.com:4001 or http://localhost:4001)",
                )?,
            ));
            for (key, question) in [
                (
                    "user",
                    "User for HTTP Basic auth [optional; password from RQLITE_PASSWORD]",
                ),
                ("level", "Read consistency (none / weak / linearizable / strong) [none]"),
                ("pin", "Tables to list [optional]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::Meilisearch => {
            entries.push((
                "host".into(),
                prompt_required(
                    input,
                    out,
                    "Meilisearch URL (e.g. https://search.example.com or http://localhost:7700)",
                )?,
            ));
            for (key, question) in [
                ("index", "Index for searches that name none [optional]"),
                ("pin", "Indexes to list [optional; needed for a key with only `search`]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::Sheets => {
            entries.push((
                "spreadsheet".into(),
                prompt_required(
                    input,
                    out,
                    "Spreadsheet id (from its URL: docs.google.com/spreadsheets/d/<id>/edit)",
                )?,
            ));
            for (key, question) in [
                ("header", "First row names the columns (on / off) [on]"),
                (
                    "credentials_file",
                    "Service account or ADC JSON file [optional; else Google's default credentials]",
                ),
                ("pin", "Sheet names to list [optional]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::ExcelOnline => {
            let path = prompt_optional(
                input,
                out,
                "Workbook path in your OneDrive (e.g. /Reports/Q3.xlsx) [optional]",
            )?;
            if let Some(path) = path {
                entries.push(("path".into(), path));
            } else if let Some(site) = prompt_optional(
                input,
                out,
                "SharePoint site id (e.g. contoso.sharepoint.com,<id>,<id>) [optional]",
            )? {
                entries.push(("site".into(), site));
                let target = prompt_required(
                    input,
                    out,
                    "Workbook path in the site's documents (e.g. /Reports/Q3.xlsx), or its item id",
                )?;
                let key = if target.starts_with('/') { "path" } else { "item" };
                entries.push((key.into(), target));
            } else {
                entries.push(("drive".into(), prompt_required(input, out, "Drive id")?));
                entries.push(("item".into(), prompt_required(input, out, "Workbook item id")?));
            }
            for (key, question) in [
                ("header", "First row names the columns (on / off) [on]"),
                ("pin", "Worksheet names to list [optional]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::Salesforce => {
            match prompt_optional(
                input,
                out,
                "Salesforce CLI org alias or username (from `sf org login web`) [optional]",
            )? {
                Some(org) => entries.push(("org".into(), org)),
                None => entries.push((
                    "instance_url".into(),
                    prompt_required(
                        input,
                        out,
                        "Instance URL (e.g. https://acme.my.salesforce.com; token from SF_ACCESS_TOKEN)",
                    )?,
                )),
            }
            for (key, question) in [
                ("api_version", "REST API version (e.g. 62.0) [the CLI's, or 62.0]"),
                ("pin", "Objects to list (e.g. Account, Contact) [optional]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::Firebird => {
            entries.push((
                "host".into(),
                prompt_required(input, out, "Host (e.g. db.example.com or 127.0.0.1)")?,
            ));
            push_opt(&mut entries, "port", prompt_optional(input, out, "Port [3050]")?);
            entries.push((
                "database".into(),
                prompt_required(
                    input,
                    out,
                    "Database path on the server, or its alias (e.g. /var/lib/firebird/data/shop.fdb)",
                )?,
            ));
            for (key, question) in [
                (
                    "user",
                    "User [optional: else ISC_USER; password from ISC_PASSWORD or FIREBIRD_PASSWORD]",
                ),
                ("role", "SQL role [optional]"),
                ("pin", "Tables and views to list [optional]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::Firebase => {
            entries.push((
                "database".into(),
                prompt_required(input, out, "Database name (e.g. my-project-default-rtdb)")?,
            ));
            for (key, question) in [
                ("region", "Region (e.g. europe-west1) [optional; none for us-central1]"),
                (
                    "credentials_file",
                    "Service account or ADC JSON file [optional; else Google's default credentials]",
                ),
                ("host", "Emulator address (e.g. localhost:9000) [optional]"),
                ("pin", "Paths to list (e.g. users, chats/public) [optional]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::VictoriaLogs => {
            entries.push((
                "host".into(),
                prompt_required(
                    input,
                    out,
                    "VictoriaLogs URL (e.g. https://logs.example.com or http://localhost:9428)",
                )?,
            ));
            for (key, question) in [
                (
                    "user",
                    "User for HTTP Basic auth [optional; password from VICTORIALOGS_PASSWORD]",
                ),
                ("tenant", "Tenant as AccountID[:ProjectID] (e.g. 12:34) [optional]"),
                ("pin", "Stream field names to list (e.g. app, namespace) [optional]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::CloudWatchLogs => {
            for (key, question) in [
                (
                    "region",
                    "AWS region (e.g. us-east-1) [optional; from AWS_REGION or ~/.aws/config]",
                ),
                ("profile", "AWS profile [optional]"),
                (
                    "log_groups",
                    "Log groups a query reads when it names none (comma-separated) [optional]",
                ),
                ("pin", "Log group name prefixes to list (e.g. /aws/lambda/) [optional]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::Splunk => {
            entries.push((
                "host".into(),
                prompt_required(
                    input,
                    out,
                    "Splunk management URL (e.g. https://splunk.example.com:8089 or https://localhost:8089)",
                )?,
            ));
            for (key, question) in [
                (
                    "user",
                    "User for HTTP Basic auth [optional; password from SPLUNK_PASSWORD, or set SPLUNK_TOKEN]",
                ),
                (
                    "trust_server_certificate",
                    "Trust splunkd's default self-signed certificate (on / off) [off]",
                ),
                ("pin", "Index names to list (e.g. main, web) [optional]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::Teradata => {
            entries.push((
                "host".into(),
                prompt_required(input, out, "Query Service URL (e.g. https://qs.example.com:1443)")?,
            ));
            entries.push((
                "system".into(),
                prompt_required(input, out, "System name configured in the Query Service")?,
            ));
            for (key, question) in [
                ("user", "Database user [optional; password from TERADATA_PASSWORD]"),
                (
                    "log_mech",
                    "Logon mechanism (DEFAULT / TD1 / TD2 / LDAP / KRB5 / JWT) [optional]",
                ),
                ("pin", "Database or database.table pins [optional]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::Dremio => {
            entries.push((
                "host".into(),
                prompt_required(
                    input,
                    out,
                    "Dremio URL (e.g. https://dremio.example.com:9047, or https://api.dremio.cloud)",
                )?,
            ));
            for (key, question) in [
                ("user", "User to log in as [optional; password from DREMIO_PASSWORD]"),
                (
                    "project_id",
                    "Dremio Cloud project id [optional; token from DREMIO_TOKEN]",
                ),
                ("pin", "Source or space pins [optional]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::Pinot => {
            entries.push((
                "host".into(),
                prompt_required(
                    input,
                    out,
                    "Broker URL (e.g. https://broker.example.com or http://localhost:8099)",
                )?,
            ));
            for (key, question) in [
                (
                    "controller",
                    "Controller URL, which lists tables (e.g. http://localhost:9000) [optional]",
                ),
                (
                    "user",
                    "User for HTTP Basic auth [optional; password from PINOT_PASSWORD]",
                ),
                (
                    "multistage",
                    "Multi-stage engine for joins and subqueries (on / off) [off]",
                ),
                ("pin", "Table pins [optional]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::D1 => {
            entries.push((
                "account_id".into(),
                prompt_required(input, out, "Cloudflare account ID")?,
            ));
            entries.push((
                "database_id".into(),
                prompt_required(input, out, "D1 database ID (UUID)")?,
            ));
            push_opt(
                &mut entries,
                "pin",
                prompt_optional(input, out, "Table pins (e.g. users, orders) [optional]")?,
            );
        }
        Form::DynamoDb => {
            push_opt(
                &mut entries,
                "region",
                prompt_optional(input, out, "AWS region (e.g. eu-west-1) [optional if AWS_REGION set]")?,
            );
            push_opt(
                &mut entries,
                "profile",
                prompt_optional(input, out, "AWS profile in ~/.aws [optional]")?,
            );
            push_opt(
                &mut entries,
                "host",
                prompt_optional(
                    input,
                    out,
                    "Custom endpoint (e.g. http://127.0.0.1:8000 for DynamoDB Local) [optional]",
                )?,
            );
            push_opt(
                &mut entries,
                "pin",
                prompt_optional(input, out, "Table pins (e.g. orders, customers) [optional]")?,
            );
        }
        Form::Spanner | Form::Firestore => {
            let spanner = backend == "spanner";
            push_opt(
                &mut entries,
                "project",
                prompt_optional(
                    input,
                    out,
                    "Google Cloud project [from the credentials or GOOGLE_CLOUD_PROJECT]",
                )?,
            );
            if spanner {
                entries.push(("instance".into(), prompt_required(input, out, "Spanner instance")?));
                entries.push(("database".into(), prompt_required(input, out, "Spanner database")?));
            } else {
                push_opt(
                    &mut entries,
                    "database",
                    prompt_optional(input, out, "Firestore database [(default)]")?,
                );
            }
            push_opt(
                &mut entries,
                "credentials_file",
                prompt_optional(input, out, "Service account or ADC JSON file [optional]")?,
            );
            push_opt(
                &mut entries,
                "host",
                prompt_optional(input, out, "Emulator address (e.g. localhost:9020) [optional]")?,
            );
            push_opt(
                &mut entries,
                "pin",
                prompt_optional(
                    input,
                    out,
                    if spanner {
                        "Table pins [optional]"
                    } else {
                        "Collection pins [optional]"
                    },
                )?,
            );
        }
        Form::MongoDb => {
            entries.push((
                "host".into(),
                prompt_required(input, out, "Host or comma-separated host:port seeds")?,
            ));
            let tls = if backend == "documentdb" {
                "TLS (require / disable) [require; the OS must trust the Amazon RDS CA]"
            } else {
                "TLS (require / prefer / disable) [prefer]"
            };
            for (key, question) in [
                ("port", "Default port [27017]"),
                ("user", "User [optional]"),
                ("auth_source", "Authentication database [admin]"),
                ("database", "Default database [test]"),
                ("replica_set", "Replica set name [optional]"),
                ("sslmode", tls),
                (
                    "trust_server_certificate",
                    "Trust an unverified TLS certificate (on / off) [off]",
                ),
                ("pin", "Database or database.collection pins [optional]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
        Form::Cql => {
            entries.push((
                "host".into(),
                prompt_required(input, out, "Host (e.g. 10.0.0.5 or 127.0.0.1)")?,
            ));
            push_opt(&mut entries, "port", prompt_optional(input, out, "Port [9042]")?);
            push_opt(&mut entries, "user", prompt_optional(input, out, "User [optional]")?);
            push_opt(
                &mut entries,
                "keyspace",
                prompt_optional(input, out, "Default keyspace [optional]")?,
            );
            push_opt(
                &mut entries,
                "sslmode",
                prompt_optional(
                    input,
                    out,
                    "TLS (require / disable) [require, or disable on this machine]",
                )?,
            );
            push_opt(
                &mut entries,
                "pin",
                prompt_optional(input, out, "Keyspace or keyspace.table pins [optional]")?,
            );
        }
        Form::Neo4j => {
            entries.push((
                "host".into(),
                prompt_required(
                    input,
                    out,
                    "Host or URL (e.g. localhost or https://xxxxxxxx.databases.neo4j.io)",
                )?,
            ));
            push_opt(
                &mut entries,
                "port",
                prompt_optional(input, out, "HTTP port [7474, or 7473 with TLS]")?,
            );
            push_opt(
                &mut entries,
                "user",
                prompt_optional(input, out, "User for NEO4J_PASSWORD [neo4j]")?,
            );
            push_opt(
                &mut entries,
                "database",
                prompt_optional(input, out, "Database [neo4j]")?,
            );
            push_opt(
                &mut entries,
                "sslmode",
                prompt_optional(
                    input,
                    out,
                    "TLS (require / disable) [require, or disable on this machine]",
                )?,
            );
            push_opt(
                &mut entries,
                "pin",
                prompt_optional(
                    input,
                    out,
                    "Label or relationship type pins (e.g. Person, KNOWS) [optional]",
                )?,
            );
        }
        Form::AzureMonitor => {
            if backend == "appinsights" {
                entries.push((
                    "app".into(),
                    prompt_required(input, out, "Application Insights application ID")?,
                ));
            } else {
                let target = prompt_required(
                    input,
                    out,
                    "Log Analytics workspace ID (or `app:<id>` for Application Insights)",
                )?;
                match target.strip_prefix("app:") {
                    Some(app) => entries.push(("app".into(), app.trim().to_string())),
                    None => entries.push(("workspace".into(), target)),
                }
            }
            push_opt(
                &mut entries,
                "timespan",
                prompt_optional(
                    input,
                    out,
                    "Time span every query covers (ISO 8601, e.g. P1D) [optional]",
                )?,
            );
            push_opt(
                &mut entries,
                "pin",
                prompt_optional(input, out, "Table pins [optional]")?,
            );
        }
        Form::Kusto => {
            entries.push((
                "host".into(),
                prompt_required(
                    input,
                    out,
                    "Query URI (e.g. https://mycluster.westeurope.kusto.windows.net or http://localhost:8080)",
                )?,
            ));
            entries.push(("database".into(), prompt_required(input, out, "Database")?));
            push_opt(
                &mut entries,
                "oauth_resource",
                prompt_optional(input, out, "Entra ID resource for `az` [the cluster URI]")?,
            );
            push_opt(
                &mut entries,
                "pin",
                prompt_optional(input, out, "Database or database.table pins [optional]")?,
            );
        }
        Form::Cosmos => {
            entries.push((
                "host".into(),
                prompt_required(
                    input,
                    out,
                    "Account endpoint or host (e.g. https://myaccount.documents.azure.com:443/ or localhost)",
                )?,
            ));
            for (key, question) in [
                ("port", "Port [443, or 8081 for the emulator on this machine]"),
                ("database", "Database [optional: the one database the catalog shows]"),
                (
                    "container",
                    "Container for queries with no `-- container:` line [optional, needs a database]",
                ),
                (
                    "sslmode",
                    "TLS (require / disable) [require, or disable on this machine]",
                ),
                (
                    "trust_server_certificate",
                    "Trust an unverified TLS certificate, such as the emulator's (on / off) [off]",
                ),
                ("pin", "Database or database.container pins [optional]"),
            ] {
                push_opt(&mut entries, key, prompt_optional(input, out, question)?);
            }
        }
    }

    push_opt(
        &mut entries,
        "env",
        prompt_optional(input, out, "Environment label (e.g. prod, dev) [optional]")?,
    );
    // gridpnt only reads from the rest.
    if form.writes() {
        let write = prompt_optional(input, out, "Guarded write mode in TUI (on / off) [off]")?;
        if write
            .as_deref()
            .is_some_and(|v| v.eq_ignore_ascii_case("on") || v.eq_ignore_ascii_case("yes"))
        {
            entries.push(("write".into(), "on".into()));
        }
    }
    let allow = prompt_optional(
        input,
        out,
        "Powers gridpnt mcp may grant an agent (content, queries, spend, or none) [none]",
    )?;
    if let Some(allow) = allow {
        let powers = config::Powers::parse(&allow)?;
        if !powers.names().is_empty() {
            entries.push(("allow".into(), powers.to_setting()));
        }
    }

    Ok((name, entries))
}

fn push_opt(entries: &mut Vec<(String, String)>, key: &str, value: Option<String>) {
    if let Some(val) = value
        && !val.is_empty()
    {
        entries.push((key.to_string(), val));
    }
}

fn prompt_required(input: &mut dyn BufRead, out: &mut dyn Write, label: &str) -> Result<String, String> {
    loop {
        write!(out, "{label}: ").map_err(|e| e.to_string())?;
        out.flush().map_err(|e| e.to_string())?;
        let mut line = String::new();
        let n = input.read_line(&mut line).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err(format!("missing required value for `{label}` (end of input)"));
        }
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
        writeln!(out, "  (required)").map_err(|e| e.to_string())?;
    }
}

fn prompt_optional(input: &mut dyn BufRead, out: &mut dyn Write, label: &str) -> Result<Option<String>, String> {
    write!(out, "{label}: ").map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())?;
    let mut line = String::new();
    let n = input.read_line(&mut line).map_err(|e| e.to_string())?;
    if n == 0 {
        return Ok(None);
    }
    let trimmed = line.trim();
    Ok((!trimmed.is_empty()).then(|| trimmed.to_string()))
}

fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("connection name cannot be empty".into());
    }
    if name.contains(['[', ']', '=', '#', ';', '\r', '\n', '\0']) || name.chars().any(char::is_whitespace) {
        return Err(format!(
            "invalid connection name `{name}` (no whitespace, brackets, `#`, `;`, or `=`)"
        ));
    }
    config::check_not_a_command(name)
}

fn validate_value(key: &str, val: &str) -> Result<(), String> {
    if val.contains(['\r', '\n', '\0']) {
        return Err(format!("value for `{key}` cannot contain line breaks or NUL bytes"));
    }
    Ok(())
}

/// Catch stray or malformed lines in `connections.ini` that `parse_ini`
/// ignores (such as an unclosed `[section` header or a key outside a section).
fn validate_ini_syntax(text: &str) -> Result<(), String> {
    let mut seen_section = false;
    for (idx, raw_line) in text.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            let Some(name) = rest.strip_suffix(']') else {
                return Err(format!("line {line_no}: malformed section header `{line}`"));
            };
            validate_name(name.trim()).map_err(|e| format!("line {line_no}: {e}"))?;
            seen_section = true;
            continue;
        }
        if let Some((key, _)) = line.split_once('=') {
            if !seen_section {
                return Err(format!(
                    "line {line_no}: setting `{}` appears before any [section]",
                    key.trim()
                ));
            }
            if key.trim().is_empty() {
                return Err(format!("line {line_no}: missing setting name before `=`"));
            }
            continue;
        }
        return Err(format!(
            "line {line_no}: expected `[section]` or `key = value`, got `{line}`"
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// INI text manipulation (preserves existing comments & sections)
// ---------------------------------------------------------------------------

fn format_section(name: &str, entries: &[(String, String)]) -> String {
    let mut out = format!("[{name}]\n");
    for (k, v) in entries {
        out.push_str(&format!("{k} = {v}\n"));
    }
    out
}

/// Locate the byte range `[start, end)` of section `[name]` inside INI text,
/// stopping before any comment/blank lines that introduce the following section.
fn find_section_bounds(text: &str, name: &str) -> Option<(usize, usize)> {
    let mut lines: Vec<(usize, &str)> = Vec::new();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        lines.push((offset, line));
        offset += line.len();
    }

    let mut start_idx = None;
    let mut next_section_idx = lines.len();
    for (idx, (_, line)) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if let Some(sec) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if start_idx.is_some() {
                next_section_idx = idx;
                break;
            }
            if sec.trim() == name {
                start_idx = Some(idx);
            }
        }
    }
    let start_idx = start_idx?;
    let mut end_idx = next_section_idx;
    if next_section_idx < lines.len() {
        // Keep leading comments and blank lines right before the next `[section]`.
        while end_idx > start_idx + 1 {
            let trimmed = lines[end_idx - 1].1.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
                end_idx -= 1;
            } else {
                break;
            }
        }
    }
    let start = lines[start_idx].0;
    let end = if end_idx < lines.len() {
        lines[end_idx].0
    } else {
        text.len()
    };
    Some((start, end))
}

fn extract_section<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let (start, end) = find_section_bounds(text, name)?;
    Some(text[start..end].trim_end())
}

fn upsert_section(existing: &str, name: &str, block: &str) -> String {
    if let Some((start, end)) = find_section_bounds(existing, name) {
        let mut out = String::with_capacity(existing.len() + block.len());
        out.push_str(&existing[..start]);
        out.push_str(block);
        let tail = &existing[end..];
        if !tail.is_empty() {
            if !tail.starts_with('\n') {
                out.push('\n');
            }
            out.push_str(tail);
        }
        out
    } else if existing.trim().is_empty() {
        block.to_string()
    } else {
        let mut out = existing.trim_end_matches('\n').to_string();
        out.push_str("\n\n");
        out.push_str(block);
        out
    }
}

fn remove_section(existing: &str, name: &str) -> Option<String> {
    let (start, end) = find_section_bounds(existing, name)?;
    let before = existing[..start].trim_end_matches('\n');
    let after = existing[end..].trim_start_matches('\n');
    let mut out = String::new();
    if !before.is_empty() {
        out.push_str(before);
        out.push('\n');
    }
    if !after.is_empty() {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(after);
    }
    Some(out)
}

fn read_existing(path: &Path) -> Result<String, String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

fn write_config_file(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let tmp =
        crate::private_file::TempFile::create(path.parent().unwrap_or(Path::new(".")), "gridpnt-save", "ini", content)?;
    fs::rename(tmp.path(), path).map_err(|e| format!("cannot save {}: {e}", path.display()))
}

// ---------------------------------------------------------------------------
// Profile discovery & display helpers
// ---------------------------------------------------------------------------

fn discover_databricks_profiles() -> Vec<String> {
    let file = crate::env_folder::var("DATABRICKS_CONFIG_FILE")
        .or_else(|| config::home_dir().map(|h| h.join(".databrickscfg")));
    let Some(text) = file.and_then(|p| fs::read_to_string(p).ok()) else {
        return Vec::new();
    };
    config::parse_ini(&text).into_iter().map(|s| s.name).collect()
}

fn discover_snowflake_profiles() -> Vec<String> {
    let dir = crate::env_folder::var("SNOWFLAKE_HOME").or_else(|| config::home_dir().map(|h| h.join(".snowflake")));
    let Some(dir) = dir else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for file in ["connections.toml", "config.toml"] {
        if let Ok(text) = fs::read_to_string(dir.join(file)) {
            for p in sf_auth::parse_snowflake_toml(&text).profiles {
                if !names.contains(&p.name) {
                    names.push(p.name);
                }
            }
        }
    }
    names
}

/// The `type =` a connection's section gives.
pub fn kind_name(kind: &Kind) -> &'static str {
    match kind {
        Kind::Sqlite { .. } => "sqlite",
        Kind::DuckDb { .. } => "duckdb",
        Kind::Access { .. } => "access",
        Kind::DuckLake(_) => "ducklake",
        Kind::Iceberg(_) => "iceberg",
        Kind::DeltaSharing(_) => "deltasharing",
        Kind::Databricks(_) => "databricks",
        Kind::Snowflake(_) => "snowflake",
        Kind::ClickHouse(_) => "clickhouse",
        Kind::BigQuery(_) => "bigquery",
        Kind::Trino(t) => {
            if t.presto_headers {
                "presto"
            } else {
                "trino"
            }
        }
        Kind::Athena(_) => "athena",
        Kind::LibSql(_) => "libsql",
        Kind::Redshift(_) => "redshift",
        Kind::Oracle(_) => "oracle",
        Kind::Db2(_) => "db2",
        Kind::Hana(_) => "hana",
        Kind::Teradata(_) => "teradata",
        Kind::Search(s) => match s.engine {
            config::SearchEngine::Elasticsearch => "elasticsearch",
            config::SearchEngine::OpenSearch => "opensearch",
        },
        Kind::Redis(r) => match r.flavor {
            config::RedisFlavor::Redis => "redis",
            config::RedisFlavor::Valkey => "valkey",
        },
        Kind::MongoDb(_) => "mongodb",
        Kind::Spanner(_) => "spanner",
        Kind::Firestore(_) => "firestore",
        Kind::DynamoDb(_) => "dynamodb",
        Kind::D1(_) => "d1",
        Kind::Druid(_) => "druid",
        Kind::Pinot(_) => "pinot",
        Kind::Dremio(_) => "dremio",
        Kind::QuestDb(_) => "questdb",
        Kind::InfluxDb(_) => "influxdb",
        Kind::Couchbase(_) => "couchbase",
        Kind::Neptune(_) => "neptune",
        Kind::Vector(v) => match v.engine {
            config::VectorEngine::Qdrant => "qdrant",
            config::VectorEngine::Weaviate => "weaviate",
            config::VectorEngine::Chroma => "chroma",
            config::VectorEngine::Milvus => "milvus",
            config::VectorEngine::Zilliz => "zilliz",
            config::VectorEngine::Pinecone => "pinecone",
        },
        Kind::Documents(d) => match d.store {
            config::DocumentStore::SurrealDb => "surrealdb",
            config::DocumentStore::ArangoDb => "arangodb",
            config::DocumentStore::CouchDb => "couchdb",
        },
        Kind::Prometheus(p) => match p.flavor {
            config::PromFlavor::Prometheus => "prometheus",
            config::PromFlavor::VictoriaMetrics => "victoriametrics",
        },
        Kind::Loki(_) => "loki",
        Kind::Solr(_) => "solr",
        Kind::Sparql(s) => s.flavor.name(),
        Kind::VictoriaLogs(_) => "victorialogs",
        Kind::CloudWatchLogs(_) => "cloudwatchlogs",
        Kind::Splunk(_) => "splunk",
        Kind::Etcd(_) => "etcd",
        Kind::AzureTable(_) => "azuretable",
        Kind::Tdengine(_) => "tdengine",
        Kind::Rqlite(_) => "rqlite",
        Kind::Meilisearch(_) => "meilisearch",
        Kind::Sheets(_) => "sheets",
        Kind::ExcelOnline(_) => "excelonline",
        Kind::Salesforce(_) => "salesforce",
        Kind::Firebase(_) => "firebase",
        Kind::Firebird(_) => "firebird",
        Kind::Hive(h) => match h.flavor {
            config::HiveFlavor::Hive => "hive",
            config::HiveFlavor::Spark => "spark",
            config::HiveFlavor::Impala => "impala",
        },
        Kind::Cassandra(c) => match c.flavor {
            config::CqlFlavor::Cassandra => "cassandra",
            config::CqlFlavor::ScyllaDb => "scylladb",
            config::CqlFlavor::Ycql => "ycql",
        },
        Kind::Neo4j(_) => "neo4j",
        Kind::Kusto(_) => "kusto",
        Kind::AzureMonitor(_) => "azuremonitor",
        Kind::Cosmos(_) => "cosmos",
        Kind::Postgres(_) => "postgres",
        Kind::Mssql(m) if m.entra_resource.is_some() => "dataverse",
        Kind::Mssql(_) => "mssql",
        Kind::Mysql(_) => "mysql",
    }
}

fn summary(kind: &Kind) -> String {
    match kind {
        Kind::Sqlite { path } | Kind::DuckDb { path } | Kind::Access { path, .. } => path.display().to_string(),
        Kind::DuckLake(lake) => lake.catalog.clone(),
        Kind::DeltaSharing(share) => match (&share.profile, &share.endpoint) {
            (Some(profile), _) => format!("{} ({})", profile.display(), share.share),
            (None, Some(endpoint)) => format!("{} ({})", endpoint.trim_end_matches('/'), share.share),
            (None, None) => share.share.clone(),
        },
        Kind::Iceberg(ice) => match &ice.uri {
            Some(uri) => format!("{} ({})", uri.trim_end_matches('/'), ice.warehouse),
            None => ice.warehouse.clone(),
        },
        Kind::Databricks(d) => {
            let target = d.host.as_deref().or(d.profile.as_deref()).unwrap_or("env");
            format!("{target} (warehouse {})", d.warehouse)
        }
        Kind::Snowflake(s) => {
            let target = s
                .account
                .as_deref()
                .or(s.host.as_deref())
                .or(s.profile.as_deref())
                .unwrap_or("env");
            match &s.warehouse {
                Some(wh) => format!("{target} (warehouse {wh})"),
                None => target.to_string(),
            }
        }
        Kind::ClickHouse(c) => match &c.database {
            Some(db) => format!("{}/{db}", c.host),
            None => c.host.clone(),
        },
        Kind::BigQuery(b) => {
            let proj = b.project.as_deref().unwrap_or("env");
            match &b.location {
                Some(loc) => format!("{proj} ({loc})"),
                None => proj.to_string(),
            }
        }
        Kind::Trino(t) => match (&t.catalog, &t.schema) {
            (Some(c), Some(s)) => format!("{} ({c}.{s})", t.host),
            (Some(c), None) => format!("{} ({c})", t.host),
            _ => t.host.clone(),
        },
        Kind::Athena(a) => {
            let reg = a.region.as_deref().unwrap_or("env");
            match &a.workgroup {
                Some(wg) => format!("{reg} (workgroup {wg})"),
                None => reg.to_string(),
            }
        }
        Kind::LibSql(l) => l.host.clone(),
        Kind::Oracle(c) => match &c.transport {
            config::Oracle::Ords { url } => url,
            config::Oracle::Sqlcl { connect, .. } => connect,
        }
        .clone(),
        Kind::Db2(c) => match &c.transport {
            config::Db2::Rest { url, .. } => url,
            config::Db2::Clp { database, .. } => database,
            config::Db2::ClpPlus { target, .. } => target,
        }
        .clone(),
        Kind::Hana(c) => match &c.transport {
            config::Hana::Rest { url } => url.clone(),
            config::Hana::Hdbsql { key, node, .. } => key.as_ref().or(node.as_ref()).cloned().unwrap_or_default(),
        },
        Kind::Teradata(c) => match &c.transport {
            config::Teradata::QueryService { url, system, .. } => format!("{url}/systems/{system}"),
        },
        Kind::Redshift(r) => {
            let target = r.workgroup.as_deref().or(r.cluster.as_deref()).unwrap_or("redshift");
            format!("{target}/{}", r.database)
        }
        Kind::Search(s) => match s.port {
            Some(port) => format!("{}:{port}", s.host),
            None => s.host.clone(),
        },
        Kind::Redis(r) => format!("{}:{}/{}", r.host, r.port, r.database),
        Kind::D1(d) => format!("d1/{}", d.database_id),
        Kind::Druid(d) => match d.port {
            Some(port) => format!("{}:{port}", d.host.trim_end_matches('/')),
            None => d.host.trim_end_matches('/').to_string(),
        },
        Kind::Pinot(p) => match p.port {
            Some(port) => format!("{}:{port}", p.host.trim_end_matches('/')),
            None => p.host.trim_end_matches('/').to_string(),
        },
        Kind::Hive(h) => match (h.port, &h.transport) {
            (_, config::HiveTransport::Http { .. }) if h.host.contains("://") => h.host.clone(),
            (Some(port), _) => format!("{}:{port}", h.host),
            (None, transport) => {
                let http = matches!(transport, config::HiveTransport::Http { .. });
                format!("{}:{}", h.host, h.flavor.default_port(http))
            }
        },
        Kind::InfluxDb(i) => {
            let host = match i.port {
                Some(port) => format!("{}:{port}", i.host.trim_end_matches('/')),
                None => i.host.trim_end_matches('/').to_string(),
            };
            match &i.database {
                Some(database) => format!("{host}/{database}"),
                None => host,
            }
        }
        Kind::QuestDb(q) => match q.port {
            Some(port) => format!("{}:{port}", q.host.trim_end_matches('/')),
            None => q.host.trim_end_matches('/').to_string(),
        },
        Kind::Vector(v) => {
            let host = match v.port {
                Some(port) => format!("{}:{port}", v.host.trim_end_matches('/')),
                None => v.host.trim_end_matches('/').to_string(),
            };
            match &v.collection {
                Some(collection) => format!("{host}/{collection}"),
                None => host,
            }
        }
        Kind::Neptune(n) => match n.port {
            Some(port) => format!("{}:{port}", n.host.trim_end_matches('/')),
            None => n.host.trim_end_matches('/').to_string(),
        },
        Kind::Couchbase(c) => {
            let host = match c.port {
                Some(port) => format!("{}:{port}", c.host.trim_end_matches('/')),
                None => c.host.trim_end_matches('/').to_string(),
            };
            match (&c.bucket, &c.scope) {
                (Some(bucket), Some(scope)) => format!("{host}/{bucket}.{scope}"),
                _ => host,
            }
        }
        Kind::Documents(d) => {
            let host = match d.port {
                Some(port) => format!("{}:{port}", d.host.trim_end_matches('/')),
                None => d.host.trim_end_matches('/').to_string(),
            };
            match (&d.namespace, &d.database) {
                (Some(ns), Some(db)) => format!("{host}/{ns}/{db}"),
                (None, Some(db)) => format!("{host}/{db}"),
                _ => host,
            }
        }
        Kind::Prometheus(p) => match p.port {
            Some(port) => format!("{}:{port}", p.host.trim_end_matches('/')),
            None => p.host.trim_end_matches('/').to_string(),
        },
        Kind::Loki(l) => match l.port {
            Some(port) => format!("{}:{port}", l.host.trim_end_matches('/')),
            None => l.host.trim_end_matches('/').to_string(),
        },
        Kind::Sparql(s) => s.endpoint.clone(),
        Kind::Solr(s) => {
            let host = match s.port {
                Some(port) => format!("{}:{port}", s.host.trim_end_matches('/')),
                None => s.host.trim_end_matches('/').to_string(),
            };
            match &s.collection {
                Some(collection) => format!("{host} ({collection})"),
                None => host,
            }
        }
        Kind::VictoriaLogs(v) => match v.port {
            Some(port) => format!("{}:{port}", v.host.trim_end_matches('/')),
            None => v.host.trim_end_matches('/').to_string(),
        },
        Kind::Splunk(s) => match s.port {
            Some(port) => format!("{}:{port}", s.host.trim_end_matches('/')),
            None => s.host.trim_end_matches('/').to_string(),
        },
        Kind::Sheets(s) => format!("spreadsheet {}", s.spreadsheet),
        Kind::ExcelOnline(e) => match &e.workbook {
            config::Workbook::OneDrive { path } => format!("onedrive {path}"),
            config::Workbook::Drive { drive, item } => format!("drive {drive} item {item}"),
            config::Workbook::SitePath { site, path } => format!("site {site} {path}"),
            config::Workbook::SiteItem { site, item } => format!("site {site} item {item}"),
        },
        Kind::Salesforce(s) => match (&s.org, &s.instance_url) {
            (Some(org), _) => format!("org {org}"),
            (None, Some(url)) => url.clone(),
            (None, None) => "salesforce".into(),
        },
        Kind::Firebase(f) => match (&f.host, &f.database) {
            (Some(host), _) => host.clone(),
            (None, Some(database)) => match &f.region {
                Some(region) => format!("{database} ({region})"),
                None => database.clone(),
            },
            (None, None) => "firebase".into(),
        },
        Kind::Firebird(f) => {
            let crypt = if f.wire_crypt { "" } else { " (unencrypted)" };
            // Firebird's own spelling: host/port:database.
            format!("{}/{}:{}{crypt}", f.host, f.port, f.database)
        }
        Kind::Etcd(e) => match e.port {
            Some(port) => format!("{}:{port}", e.host.trim_end_matches('/')),
            None => e.host.trim_end_matches('/').to_string(),
        },
        Kind::AzureTable(a) => match &a.table {
            Some(table) => format!("{} ({table})", a.host.trim_end_matches('/')),
            None => a.host.trim_end_matches('/').to_string(),
        },
        Kind::Tdengine(t) => {
            let host = match t.port {
                Some(port) => format!("{}:{port}", t.host.trim_end_matches('/')),
                None => t.host.trim_end_matches('/').to_string(),
            };
            match &t.database {
                Some(database) => format!("{host}/{database}"),
                None => host,
            }
        }
        Kind::Rqlite(r) => {
            let host = match r.port {
                Some(port) => format!("{}:{port}", r.host.trim_end_matches('/')),
                None => r.host.trim_end_matches('/').to_string(),
            };
            format!("{host} (level {})", r.level)
        }
        Kind::Meilisearch(m) => {
            let host = match m.port {
                Some(port) => format!("{}:{port}", m.host.trim_end_matches('/')),
                None => m.host.trim_end_matches('/').to_string(),
            };
            match &m.index {
                Some(index) => format!("{host} ({index})"),
                None => host,
            }
        }
        Kind::CloudWatchLogs(c) => {
            let target = match (&c.host, &c.region) {
                (Some(host), _) => host.clone(),
                (None, Some(region)) => format!("logs.{region}"),
                (None, None) => "logs (default region)".into(),
            };
            match c.log_groups.len() {
                0 => target,
                1 => format!("{target} ({})", c.log_groups[0]),
                n => format!("{target} ({n} log groups)"),
            }
        }
        Kind::Dremio(d) => {
            let host = match d.port {
                Some(port) => format!("{}:{port}", d.host.trim_end_matches('/')),
                None => d.host.trim_end_matches('/').to_string(),
            };
            match &d.project_id {
                Some(project) => format!("{host} (project {project})"),
                None => host,
            }
        }
        Kind::DynamoDb(d) => match (&d.host, &d.region) {
            (Some(host), _) => host.clone(),
            (None, Some(region)) => format!("dynamodb.{region}"),
            (None, None) => "dynamodb (default region)".into(),
        },
        Kind::Spanner(s) => format!(
            "{}/{}/{}",
            s.project.as_deref().unwrap_or("(project from credentials)"),
            s.instance,
            s.database
        ),
        Kind::Firestore(f) => format!(
            "{}/{}",
            f.project.as_deref().unwrap_or("(project from credentials)"),
            f.database
        ),
        Kind::MongoDb(c) => {
            let hosts = c
                .seeds
                .iter()
                .map(|(host, port)| {
                    if host.contains(':') {
                        format!("[{host}]:{port}")
                    } else {
                        format!("{host}:{port}")
                    }
                })
                .collect::<Vec<_>>()
                .join(",");
            format!("{hosts}/{}", c.database)
        }
        Kind::Cassandra(c) => match &c.keyspace {
            Some(ks) => format!("{}:{}/{ks}", c.host, c.port),
            None => format!("{}:{}", c.host, c.port),
        },
        Kind::Neo4j(n) => {
            let host = match n.port {
                Some(port) => format!("{}:{port}", n.host),
                None => n.host.clone(),
            };
            match &n.database {
                Some(db) => format!("{host}/{db}"),
                None => host,
            }
        }
        Kind::Kusto(k) => format!("{}/{}", k.host.trim_end_matches('/'), k.database),
        Kind::AzureMonitor(m) => match &m.target {
            config::MonitorTarget::Workspace(id) => format!("workspace {id}"),
            config::MonitorTarget::App(id) => format!("app {id}"),
        },
        Kind::Cosmos(c) => {
            let mut target = match c.port {
                Some(port) => format!("{}:{port}", c.host.trim_end_matches('/')),
                None => c.host.trim_end_matches('/').to_string(),
            };
            for name in [&c.database, &c.container].into_iter().flatten() {
                target.push('/');
                target.push_str(name);
            }
            target
        }
        Kind::Postgres(p) => format!("{}:{}/{}", p.host, p.port, p.database),
        Kind::Mssql(m) => {
            if m.port == 0 {
                format!("{}/{}", m.host, m.database)
            } else {
                format!("{}:{}/{}", m.host, m.port, m.database)
            }
        }
        Kind::Mysql(m) => match &m.database {
            Some(db) => format!("{}:{}/{db}", m.host, m.port),
            None => format!("{}:{}", m.host, m.port),
        },
    }
}

fn credential_hint(kind: &Kind) -> Option<&'static str> {
    match kind {
        Kind::Sqlite { .. } | Kind::DuckDb { .. } | Kind::Access { .. } => None,
        Kind::DeltaSharing(_) => Some("the profile file holds the token; without one, export DELTA_SHARING_TOKEN"),
        Kind::DuckLake(_) => Some(
            "a PostgreSQL catalog takes PGPASSWORD or ~/.pgpass; S3 and Azure files use their own credential chains",
        ),
        Kind::Iceberg(ice) => Some(match ice.auth {
            crate::config::IcebergAuth::OAuth2 { .. } => "export ICEBERG_CLIENT_SECRET for the OAuth2 client",
            crate::config::IcebergAuth::Token => "export ICEBERG_TOKEN",
            crate::config::IcebergAuth::Aws { .. } => {
                "AWS credentials come from the environment, ~/.aws or the AWS CLI"
            }
            crate::config::IcebergAuth::None => "none needed for a catalog without authentication",
        }),
        Kind::Databricks(_) => Some(
            "set token in ~/.databrickscfg, DATABRICKS_TOKEN, DATABRICKS_CLIENT_SECRET, or run `databricks auth login`",
        ),
        Kind::Snowflake(s) => Some(match s.auth {
            SnowflakeAuth::KeyPair => "register your RSA public key with `ALTER USER <user> SET RSA_PUBLIC_KEY='...'`",
            SnowflakeAuth::Azure => "run `az login` before opening this connection",
            SnowflakeAuth::OAuth => "export SNOWFLAKE_TOKEN or put `token` in ~/.snowflake/connections.toml",
            SnowflakeAuth::Pat | SnowflakeAuth::Auto => {
                "export SNOWFLAKE_TOKEN (PAT), set `private_key_file`, or add a profile to ~/.snowflake/connections.toml"
            }
        }),
        Kind::Postgres(p) => Some(match p.auth {
            config::PostgresAuth::Standard => {
                "set PGPASSWORD or ~/.pgpass (0600); for a cloud login set `auth` to azure (`az login`), aws or dsql (AWS credentials and the `aws` CLI) or gcloud (`gcloud auth login`)"
            }
            config::PostgresAuth::Azure => "run `az login` (or export an Entra token as PGPASSWORD)",
            config::PostgresAuth::Aws => {
                "AWS credentials from the environment, ~/.aws or `aws sso login`, for `aws rds generate-db-auth-token` (or export a token as PGPASSWORD)"
            }
            config::PostgresAuth::Dsql => {
                "AWS credentials from the environment, ~/.aws or `aws sso login`, for `aws dsql` (or export an Aurora DSQL token as PGPASSWORD)"
            }
            config::PostgresAuth::Gcloud => {
                "run `gcloud auth login`, for `gcloud sql generate-login-token` (or export a token as PGPASSWORD)"
            }
        }),
        Kind::ClickHouse(_) => {
            Some("set CLICKHOUSE_PASSWORD or CLICKHOUSE_API_KEY (or use passwordless local default)")
        }
        Kind::BigQuery(_) => Some(
            "run `gcloud auth application-default login`, set GOOGLE_APPLICATION_CREDENTIALS, or set `credentials_file`",
        ),
        Kind::Trino(_) => Some("set TRINO_PASSWORD / TRINO_TOKEN (or PRESTO_PASSWORD / PRESTO_TOKEN)"),
        Kind::Athena(_) => {
            Some("configure ~/.aws/credentials, AWS_ACCESS_KEY_ID/AWS_SECRET_ACCESS_KEY, or run `aws sso login`")
        }
        Kind::LibSql(_) => Some("set TURSO_AUTH_TOKEN or LIBSQL_AUTH_TOKEN (or use local unauthenticated sqld)"),
        Kind::Oracle(_) => Some("export ORACLE_PASSWORD or ORACLE_TOKEN (ORDS)"),
        Kind::Db2(_) => Some("export DB2_PASSWORD or DB2_TOKEN (REST)"),
        Kind::Hana(_) => Some("use an hdbuserstore key, HANA_PASSWORD, or HANA_TOKEN (REST)"),
        Kind::Teradata(_) => Some("export TERADATA_PASSWORD (with `user`) or TERADATA_TOKEN"),
        Kind::Redshift(_) => {
            Some("configure ~/.aws/credentials, AWS_ACCESS_KEY_ID/AWS_SECRET_ACCESS_KEY, or run `aws sso login`")
        }
        Kind::Search(s) if s.auth == config::SearchAuth::Aws => {
            Some("configure ~/.aws/credentials, AWS_ACCESS_KEY_ID/AWS_SECRET_ACCESS_KEY, or run `aws sso login`")
        }
        Kind::Search(s) => Some(match s.engine {
            config::SearchEngine::Elasticsearch => {
                "export ELASTIC_API_KEY, ELASTIC_TOKEN, or ELASTIC_PASSWORD (none needed when security is off)"
            }
            config::SearchEngine::OpenSearch => {
                "export OPENSEARCH_API_KEY, OPENSEARCH_TOKEN, or OPENSEARCH_PASSWORD (none needed when security is off)"
            }
        }),
        Kind::Redis(r) => Some(match r.flavor {
            config::RedisFlavor::Redis => "set REDIS_PASSWORD or REDISCLI_AUTH for a password",
            config::RedisFlavor::Valkey => "set VALKEY_PASSWORD or REDISCLI_AUTH for a password",
        }),
        Kind::MongoDb(_) => Some("set MONGODB_PASSWORD when connecting with a user"),
        Kind::Spanner(_) | Kind::Firestore(_) => Some(
            "uses GOOGLE_APPLICATION_CREDENTIALS, credentials_file, GOOGLE_OAUTH_ACCESS_TOKEN or `gcloud auth application-default login` (none for an emulator)",
        ),
        Kind::DynamoDb(_) => Some("uses AWS credentials from the environment, ~/.aws, or the AWS CLI (SSO, roles)"),
        Kind::D1(_) => {
            Some("export CLOUDFLARE_API_TOKEN (a token with only the D1 Read permission keeps it read-only)")
        }
        Kind::Druid(_) => {
            Some("export DRUID_PASSWORD (with `user`) or DRUID_TOKEN (none needed without authentication)")
        }
        Kind::Pinot(_) => {
            Some("export PINOT_PASSWORD (with `user`) or PINOT_TOKEN (none needed without authentication)")
        }
        Kind::Dremio(_) => Some("export DREMIO_TOKEN (a personal access token), or DREMIO_PASSWORD with `user`"),
        Kind::QuestDb(_) => {
            Some("export QUESTDB_PASSWORD (with `user`) or QUESTDB_TOKEN (none needed without authentication)")
        }
        Kind::InfluxDb(_) => {
            Some("export INFLUX_TOKEN, or INFLUX_PASSWORD with `user` (none needed without authentication)")
        }
        Kind::Couchbase(_) => Some("export COUCHBASE_PASSWORD with `user`, or COUCHBASE_TOKEN"),
        Kind::Neptune(n) if n.iam => Some(
            "AWS credentials from the environment, ~/.aws or `aws sso login`; an IAM policy with only neptune-db:ReadDataViaQuery is safest",
        ),
        Kind::Neptune(_) => None,
        Kind::Vector(v) => Some(match v.engine {
            config::VectorEngine::Qdrant => {
                "export QDRANT_API_KEY (a read-only key is safest; none needed without authentication)"
            }
            config::VectorEngine::Weaviate => "export WEAVIATE_API_KEY (none needed without authentication)",
            config::VectorEngine::Chroma => "export CHROMA_TOKEN (none needed without authentication)",
            config::VectorEngine::Milvus => {
                "export MILVUS_TOKEN as user:password or an API key (none needed without authentication)"
            }
            config::VectorEngine::Zilliz => "export ZILLIZ_API_KEY",
            config::VectorEngine::Pinecone => "export PINECONE_API_KEY (a read-only key is safest)",
        }),
        Kind::Documents(d) => Some(match d.store {
            config::DocumentStore::SurrealDb => {
                "export SURREALDB_PASSWORD with `user`, or SURREALDB_TOKEN (a read-only user is safest)"
            }
            config::DocumentStore::ArangoDb => {
                "export ARANGO_PASSWORD with `user`, or ARANGO_TOKEN (a read-only user is safest)"
            }
            config::DocumentStore::CouchDb => {
                "export COUCHDB_PASSWORD with `user`, or COUCHDB_TOKEN (none needed for a database open to all readers)"
            }
        }),
        Kind::Prometheus(p) => Some(match p.flavor {
            config::PromFlavor::Prometheus => {
                "export PROMETHEUS_TOKEN, or PROMETHEUS_PASSWORD with `user` (none needed without authentication)"
            }
            config::PromFlavor::VictoriaMetrics => {
                "export VICTORIAMETRICS_TOKEN, or VICTORIAMETRICS_PASSWORD with `user` (none needed without authentication)"
            }
        }),
        Kind::Loki(_) => Some("export LOKI_TOKEN, or LOKI_PASSWORD with `user` (none needed without authentication)"),
        Kind::Solr(_) => Some("export SOLR_TOKEN, or SOLR_PASSWORD with `user` (none needed without authentication)"),
        Kind::Sparql(s) if s.iam => Some("AWS credentials come from the environment, ~/.aws or the AWS CLI"),
        Kind::Sparql(_) => {
            Some("export SPARQL_TOKEN, or SPARQL_PASSWORD with `user` (none needed for a public endpoint)")
        }
        Kind::VictoriaLogs(_) => {
            Some("export VICTORIALOGS_TOKEN, or VICTORIALOGS_PASSWORD with `user` (none needed without authentication)")
        }
        Kind::CloudWatchLogs(_) => Some(
            "AWS credentials from the environment, ~/.aws or `aws sso login`; a policy with only logs:DescribeLogGroups, GetLogGroupFields, StartQuery, GetQueryResults and StopQuery is safest. Every query is billed by the data it scans",
        ),
        Kind::Splunk(_) => Some(
            "export SPLUNK_TOKEN (an authentication token), or SPLUNK_PASSWORD with `user`; a role holding only the `search` capability, importing no other role, is safest",
        ),
        Kind::Sheets(_) => Some(
            "a service account JSON (credentials_file) the sheet is shared with as Viewer, GOOGLE_OAUTH_ACCESS_TOKEN, or `gcloud auth application-default login --scopes=https://www.googleapis.com/auth/spreadsheets.readonly,https://www.googleapis.com/auth/cloud-platform`; a token with only the spreadsheets.readonly scope is safest",
        ),
        Kind::ExcelOnline(_) => Some(
            "run `az login` or export GRAPH_TOKEN (a delegated Microsoft Graph token); an account with view-only access to the workbook is safest",
        ),
        Kind::Salesforce(s) if s.org.is_some() => Some(
            "run `sf org login web --alias <org>` first; a user whose profile grants only Read on the objects is safest",
        ),
        Kind::Salesforce(_) => Some(
            "export SF_ACCESS_TOKEN for the instance; a user whose profile grants only Read on the objects is safest",
        ),
        Kind::Firebase(_) => Some(
            "a service account JSON (credentials_file or GOOGLE_APPLICATION_CREDENTIALS) holding only the Firebase Realtime Database Viewer role, or export FIREBASE_DATABASE_TOKEN",
        ),
        Kind::Firebird(_) => Some(
            "export ISC_PASSWORD (or FIREBIRD_PASSWORD) for `user` or ISC_USER; a user granted only SELECT on what it reads, with no EXECUTE on procedures or functions and no USAGE on sequences, is safest",
        ),
        Kind::Etcd(_) => Some(
            "export ETCD_PASSWORD with `user` (none needed without authentication); a user whose role has only `read` on the keys it needs is safest",
        ),
        Kind::AzureTable(_) => Some(
            "run `az login`, or export AZURE_TABLE_SAS (a read-only SAS: sp=rl) or AZURE_TABLE_TOKEN; the Storage Table Data Reader role is safest",
        ),
        Kind::Tdengine(_) => Some(
            "export TDENGINE_PASSWORD with `user`; a user granted only READ (`GRANT READ ON db.* TO user`) is safest",
        ),
        Kind::Rqlite(_) => Some(
            "export RQLITE_PASSWORD with `user` (none needed without authentication); a user whose only permission is `query` is safest",
        ),
        Kind::Meilisearch(_) => Some(
            "export MEILISEARCH_API_KEY (none needed without a master key); a key whose only action is `search` is safest",
        ),
        Kind::Hive(h) => Some(match h.flavor {
            config::HiveFlavor::Hive => "export HIVE_PASSWORD for an LDAP `user` (none needed without authentication)",
            config::HiveFlavor::Spark => {
                "export SPARK_PASSWORD for an LDAP `user` (none needed without authentication)"
            }
            config::HiveFlavor::Impala => {
                "export IMPALA_PASSWORD for an LDAP `user` (none needed without authentication)"
            }
        }),
        Kind::Cassandra(c) => Some(match c.flavor {
            config::CqlFlavor::Cassandra => "export CASSANDRA_PASSWORD (none needed without authentication)",
            config::CqlFlavor::ScyllaDb => "export SCYLLA_PASSWORD (none needed without authentication)",
            config::CqlFlavor::Ycql => "export YCQL_PASSWORD (none needed without authentication)",
        }),
        Kind::Neo4j(_) => Some("export NEO4J_PASSWORD or NEO4J_TOKEN (none needed without authentication)"),
        Kind::Kusto(_) => Some("run `az login` or export KUSTO_TOKEN (none needed for the local emulator)"),
        Kind::AzureMonitor(_) => Some("run `az login` or export AZURE_MONITOR_TOKEN"),
        Kind::Cosmos(_) => {
            Some("export COSMOS_KEY (best: one of the account's read-only keys), or run `az login` for Entra ID")
        }
        Kind::Mssql(m) if m.entra_resource.is_some() => Some("run `az login`, or export DATAVERSE_TOKEN"),
        Kind::Mssql(m) if m.auth == config::MssqlAuth::Entra => Some("run `az login`, or export AZURE_SQL_TOKEN"),
        Kind::Mssql(_) => Some("set MSSQL_PASSWORD / SQLCMDPASSWORD, use Windows SSPI, or run `az login` for Entra"),
        Kind::Mysql(m) => Some(match m.auth {
            config::MysqlAuth::Standard => {
                "set MYSQL_PWD or ~/.my.cnf [client] (0600); for a cloud login set `auth` to azure (`az login`), aws (AWS credentials and the `aws` CLI) or gcloud (`gcloud auth login`)"
            }
            config::MysqlAuth::Azure => "run `az login` (or export an Entra token as MYSQL_PWD)",
            config::MysqlAuth::Aws => {
                "AWS credentials from the environment, ~/.aws or `aws sso login`, for `aws rds generate-db-auth-token` (or export a token as MYSQL_PWD)"
            }
            config::MysqlAuth::Gcloud => {
                "run `gcloud auth login`, for `gcloud sql generate-login-token` (or export a token as MYSQL_PWD)"
            }
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn upsert_and_remove_preserve_comments_and_other_sections() {
        let initial = "# header comment\n\n[first]\ntype = sqlite\npath = /tmp/a.db\n\n# keep me\n[second]\ntype = duckdb\npath = /tmp/b.csv\n";
        let updated = upsert_section(initial, "first", "[first]\ntype = sqlite\npath = /tmp/new.db\n");
        assert!(updated.contains("# header comment"));
        assert!(updated.contains("# keep me"));
        assert!(updated.contains("path = /tmp/new.db"));
        assert!(updated.contains("path = /tmp/b.csv"));

        let removed = remove_section(&updated, "first").unwrap();
        assert!(!removed.contains("[first]"));
        assert!(removed.contains("# keep me"));
        assert!(removed.contains("[second]"));
    }

    // -----------------------------------------------------------------------
    // Every setting the connection parser reads has a `config set` flag
    // -----------------------------------------------------------------------
    //
    // The settings the parser reads are found in two ways, because each is
    // blind where the other sees:
    //
    // - Reading the parser's source (src/config.rs and src/config/*.rs) finds
    //   every name written in quotes right after one of READERS. It sees every
    //   branch, so it finds a setting that only one mode or sign-in method
    //   reads. It cannot see a name in a list the parser loops over (most
    //   lists of secrets, and the SPARQL stores' `dataset` and `repository`),
    //   a name passed in a variable or built with `format!`, a name read by a
    //   helper that READERS does not list, or a name on another line than its
    //   reader.
    // - Noting what `Section::get` is asked for while the parser reads SAMPLES,
    //   a connection of every type, sees all of those: every way the parser
    //   reads a setting ends in `Section::get`. It sees only the paths the
    //   samples take, though.
    //
    // So a setting goes unseen only if it is read in an unusual way on a path
    // that no sample takes.

    /// Settings the parser reads that `gridpnt config set` has no flag for.
    /// Every other setting it reads needs a flag. A secret by
    /// `config::secret_key`'s rule needs no entry: the parser refuses it on
    /// every connection, and `config set` refuses it as a flag.
    #[rustfmt::skip]
    const NO_FLAG: &[&str] = &[
        // Other names for a setting whose flag writes its usual name.
        "db",                // `database`, for the document stores and vector databases
        "ns",                // `namespace`, for SurrealDB
        "private_key_path",  // `private_key_file`, for Snowflake
        "resource",          // `oauth_resource`, for Azure Data Explorer
        "spreadsheet_id",    // `spreadsheet`, for Google Sheets
        "target_org",        // `org`, for Salesforce
        // Settings that `allow` replaced, read only to refuse them with the fix.
        "agent_privacy",
        "agent_comments",
        "agent_queries",
        // Secrets that `config::secret_key` does not know by name. The
        // parsers read these only to refuse them.
        "access_key_id",     // the ID half of an AWS access key
        "account_key",       // an Azure storage account key
        "accountkey",        // the same, as Azure's connection strings spell it
        "app_key",           // an Azure Data Explorer application key
        "aws_access_key_id", // the ID half of an AWS access key
        "bearer",            // a bearer token
        "bearertoken",       // a Delta Sharing bearer token
        "connection_string", // an Azure connection string, which holds the account key
        "key",               // an API key, account key or service account key
        "master_key",        // a Meilisearch master key
        "sas",               // an Azure shared access signature
        "sfdx_auth_url",     // a Salesforce CLI login URL, which holds a refresh token
    ];

    /// A connection of every type for the parser to read: settings that make
    /// a valid section, then the types they are valid for. Each is as small
    /// as it can be, so that the parser also asks for the other names it
    /// tries when the usual one is missing.
    #[rustfmt::skip]
    const SAMPLES: &[(&str, &str)] = &[
        ("", "snowflake bigquery bq athena dynamodb firestore cloudwatchlogs cloudwatch logs-insights"),
        ("path = /data/shop.db", "sqlite access msaccess duckdb motherduck excelonline excel-online"),
        ("host = localhost",
         "clickhouse ch trino presto druid pinot dremio hive hiveserver2 spark sparksql spark-thrift impala \
          mysql mariadb tidb singlestore starrocks doris planetscale dolt vitess oceanbase \
          oracle hana saphana libsql turso rqlite tdengine taos \
          elasticsearch elastic es opensearch solr meilisearch meili \
          redis dragonfly dragonflydb garnet keydb kvrocks valkey etcd \
          mongodb ferretdb documentdb docdb cosmos cosmosdb couchbase cb n1ql arangodb arango couchdb couch \
          firebase rtdb firebase-rtdb cassandra scylla scylladb ycql neo4j neptune \
          virtuoso qlever oxigraph neptune-sparql influxdb influx questdb \
          prometheus victoriametrics victoria-metrics loki victorialogs splunk \
          qdrant weaviate chroma chromadb milvus zilliz pinecone"),
        ("host = localhost\ndatabase = shop",
         "postgres postgresql pg cockroachdb cockroach timescaledb supabase neon alloydb greenplum \
          yugabytedb yugabyte ysql materialize risingwave cratedb crate paradedb dsql aurora-dsql \
          mssql sqlserver azuresql fabric synapse db2 firebird kusto adx eventhouse"),
        ("host = localhost\nnamespace = app\ndatabase = shop", "surrealdb surreal"),
        ("host = localhost\nsystem = shop", "teradata vantage"),
        ("host = localhost\nrepository = shop", "fuseki jena graphdb stardog allegrograph"),
        ("host = contoso.crm.dynamics.com", "dataverse"),
        ("endpoint = https://example.com/sparql", "sparql"),
        ("warehouse = abc123", "databricks"),
        ("database = shop\nworkgroup = main", "redshift"),
        ("instance = main\ndatabase = shop", "spanner"),
        ("account_id = abc\ndatabase_id = def", "d1 cloudflare-d1"),
        ("catalog = /data/shop.ducklake", "ducklake"),
        ("uri = https://example.com/catalog\nwarehouse = main", "iceberg iceberg-rest"),
        ("endpoint = https://example.com/sharing\nshare = shop", "deltasharing delta-sharing"),
        ("account = shop", "azuretable azure-table azuretables"),
        ("workspace = abc",
         "azuremonitor azure-monitor loganalytics log-analytics sentinel appinsights applicationinsights"),
        ("spreadsheet = abc", "sheets googlesheets google-sheets gsheets"),
        ("org = shop", "salesforce sfdc"),
    ];

    /// What the parser's source writes right before a setting's name, in
    /// quotes, wherever it reads a setting by name.
    #[rustfmt::skip]
    const READERS: &[&str] = &[
        "get(",                    // section.get("pin"), self.get("pin")
        "setting(",                // most parsers' `setting` closure; Section::setting in enterprise.rs
        "optional(",               // config.rs's closures
        "required(",
        "set(",                    // lakehouse.rs
        "program(",                // enterprise.rs: program("cli_path", "db2")
        "optional_bool(section, ",
        "optional_bool(self, ",
        "optional_bool(s, ",
    ];

    /// Every setting name that the parser's source writes in quotes right
    /// after one of READERS.
    fn settings_named_in_the_source() -> BTreeSet<String> {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = vec![src.join("config.rs")];
        for entry in fs::read_dir(src.join("config")).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|ext| ext == "rs") {
                files.push(path);
            }
        }
        let mut names = BTreeSet::new();
        for file in files {
            let text = fs::read_to_string(&file).unwrap();
            // A file's own tests come last, and name settings only to check them.
            let code = text.lines().take_while(|line| line.trim() != "mod tests {");
            for line in code.filter(|line| !line.trim_start().starts_with("//")) {
                for reader in READERS {
                    for (at, _) in line.match_indices(reader) {
                        // A longer name that ends the same way is another call:
                        // `reset(` is not `set(`.
                        if line[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
                            continue;
                        }
                        let after = &line[at + reader.len()..];
                        if let Some((name, _)) = after.strip_prefix('"').and_then(|rest| rest.split_once('"')) {
                            names.insert(name.to_string());
                        }
                    }
                }
            }
        }
        names
    }

    /// Every setting the parser asks a section for while it reads SAMPLES.
    fn settings_read_from_the_samples() -> BTreeSet<String> {
        config::settings_read::while_running(|| {
            for (settings, types) in SAMPLES {
                for name in types.split_whitespace() {
                    let text = format!("[sample]\ntype = {name}\n{settings}");
                    if let Err(error) = config::connections(&config::parse_ini(&text)) {
                        panic!("the sample for `type = {name}` does not parse: {error}");
                    }
                }
            }
        })
    }

    /// Every setting the parser reads, found both ways.
    fn settings_the_parser_reads() -> BTreeSet<String> {
        let mut names = settings_named_in_the_source();
        names.extend(settings_read_from_the_samples());
        names
    }

    /// The settings that `gridpnt config set`'s flags write.
    fn settings_with_a_flag() -> BTreeSet<&'static str> {
        add_flags().iter().map(|(_, setting)| *setting).collect()
    }

    /// Without a sample of a type, the tests below would never run its parser.
    #[test]
    fn samples_have_every_connection_type() {
        let sampled: BTreeSet<&str> = SAMPLES.iter().flat_map(|(_, types)| types.split_whitespace()).collect();
        let accepted: BTreeSet<&str> = config::type_names().iter().copied().collect();
        let missing: Vec<_> = accepted.difference(&sampled).collect();
        let unknown: Vec<_> = sampled.difference(&accepted).collect();
        assert!(missing.is_empty(), "SAMPLES has no connection of type {missing:?}");
        assert!(
            unknown.is_empty(),
            "SAMPLES names types the parser does not accept: {unknown:?}"
        );
    }

    #[test]
    fn every_setting_the_parser_reads_has_a_flag() {
        let flagged = settings_with_a_flag();
        let missing: Vec<String> = settings_the_parser_reads()
            .into_iter()
            .filter(|name| !flagged.contains(name.as_str()))
            .filter(|name| !config::secret_key(name) && !NO_FLAG.contains(&name.as_str()))
            .collect();
        assert!(
            missing.is_empty(),
            "the connection parser reads settings that `gridpnt config set` has no flag for: {missing:?}\n\
             Give each one a flag in add_flags(), the help above it and the docs, or, if it must not have \
             one, add it to NO_FLAG with the reason."
        );
    }

    /// Every setting the connection parser reads, each one reviewed: it
    /// says where a database is, how to reach it and sign in, or how far to
    /// trust an agent with it, and none loads a plugin or changes how
    /// gridpnt behaves (ENG-003). A setting the parser starts reading fails
    /// here until it is reviewed and added; one it stops reading, until it
    /// is taken off.
    #[rustfmt::skip]
    const REVIEWED: &[&str] = &[
        // What the connection is, and the dialect its documents are read in.
        "type", "dialect", "language", "version", "mode", "cli",
        // Where the database is.
        "host", "port", "path", "uri", "endpoint", "endpoint_type", "instance", "instance_url", "connect",
        "nodes", "cluster", "replica_set", "controller", "region", "location", "project", "project_id",
        "account", "account_id", "tenant", "org", "target_org", "site", "drive", "item", "spreadsheet",
        "spreadsheet_id", "workspace", "app", "workgroup", "warehouse", "http_path", "database",
        "database_id", "db", "namespace", "ns", "catalog", "schema", "keyspace", "dataset", "repository",
        "collection", "container", "bucket", "index", "table", "share", "name", "storage", "data_path",
        "output_location", "log_groups", "system", "service", "serverless", "db_host", "db_port", "db_user",
        // How to reach it: programs, TLS, proxy and wire options.
        "cli_path", "hdbsql_path", "sqlcl_path", "mdbtools", "proxy", "transport", "protocol", "sslmode",
        "sslrootcert", "sslcert", "sslkey", "ssl_ca", "tls_server_name", "trust_server_certificate",
        "is_ssl_connection", "wire_crypt", "sasl", "multistage", "header", "level", "timespan",
        // How to sign in (never the secret itself).
        "user", "auth", "auth_source", "auth_level", "log_mech", "role", "profile", "scope", "spn",
        "oauth_resource", "resource", "oauth2_scope", "oauth2_server_uri", "client_id", "credentials_file",
        "private_key_file", "private_key_path", "secret_arn", "userstore_key", "cache_name", "api_version",
        "env", "pin",
        // How far to trust an agent, and what is spent and kept.
        "write", "allow", "deny", "audit_statements", "billed", "max_bytes_billed",
        // Secrets and replaced settings, read only to refuse them.
        "access_key_id", "access_token", "account_key", "accountkey", "agent_comments", "agent_privacy",
        "agent_queries", "api_key", "api_token", "apikey", "app_key", "auth_token", "aws_access_key_id",
        "aws_secret_access_key", "aws_session_token", "bearer", "bearer_token", "bearertoken",
        "client_secret", "connection_string", "consumer_secret", "database_secret", "key", "kusto_token",
        "ldap_password", "master_key", "motherduck_token", "password", "pat", "private_key", "refresh_token",
        "sas", "sas_token", "secret", "secret_access_key", "security_token", "session_token",
        "sfdx_auth_url", "token",
    ];

    #[test]
    fn every_setting_the_parser_reads_has_been_reviewed() {
        let reviewed: BTreeSet<String> = REVIEWED.iter().map(|name| name.to_string()).collect();
        let read = settings_the_parser_reads();
        let new: Vec<_> = read.difference(&reviewed).collect();
        let gone: Vec<_> = reviewed.difference(&read).collect();
        assert!(
            new.is_empty() && gone.is_empty(),
            "the connection parser reads settings nobody has reviewed: {new:?}; \
             REVIEWED lists settings it no longer reads: {gone:?}\n\
             A setting may say where a database is, how to reach it and sign in, or how far to trust an \
             agent with it; never load a plugin or change how gridpnt behaves (ENG-003)."
        );
    }

    // -----------------------------------------------------------------------
    // Each connection type's page documents what its parser accepts
    // -----------------------------------------------------------------------

    /// The text of every page that documents `type_name`: the database
    /// pages whose entry in docs/databases.json lists it among its types or
    /// the types it is opened with.
    fn pages_for(type_name: &str) -> Vec<(String, String)> {
        let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs");
        let grid: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(docs.join("databases.json")).unwrap()).unwrap();
        let mut pages = Vec::new();
        for database in grid["databases"].as_array().unwrap() {
            let lists = |key: &str| {
                database[key]
                    .as_array()
                    .is_some_and(|names| names.iter().any(|name| name.as_str() == Some(type_name)))
            };
            if lists("types") || lists("opened_with") {
                let id = database["id"].as_str().unwrap();
                let file = docs.join("databases").join(format!("{id}.md"));
                pages.push((id.to_string(), fs::read_to_string(file).unwrap().replace("\r\n", "\n")));
            }
        }
        pages
    }

    /// Every word an `auth` setting might take: each one the database pages
    /// write as `auth = WORD`, and each quoted word the parsers compare a
    /// value with in a match arm.
    fn sign_in_candidates() -> BTreeSet<String> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut words = BTreeSet::new();
        for entry in fs::read_dir(root.join("docs/databases")).unwrap() {
            let text = fs::read_to_string(entry.unwrap().path()).unwrap();
            for (at, _) in text.match_indices("auth = ") {
                let word: String = text[at + 7..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
                    .collect();
                if !word.is_empty() {
                    words.insert(word.to_lowercase());
                }
            }
        }
        let mut files = vec![root.join("src/config.rs")];
        for entry in fs::read_dir(root.join("src/config")).unwrap() {
            files.push(entry.unwrap().path());
        }
        for file in files {
            for line in fs::read_to_string(file).unwrap().lines() {
                let line = line.trim();
                if line.starts_with('"') && line.contains("=>") {
                    let arm = line.split("=>").next().unwrap();
                    for word in arm.split('"').skip(1).step_by(2) {
                        if !word.is_empty()
                            && word
                                .chars()
                                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-'))
                        {
                            words.insert(word.to_string());
                        }
                    }
                }
            }
        }
        words
    }

    /// Whether the parser takes `auth = word` for `type_name` with
    /// `settings`: it parses, or it fails for a reason that is not the
    /// sign-in method.
    fn takes_sign_in(type_name: &str, settings: &str, word: &str) -> bool {
        let text = format!("[sample]\ntype = {type_name}\n{settings}\nauth = {word}\n");
        match config::connections(&config::parse_ini(&text)) {
            Ok(_) => true,
            Err(error) => !error.contains("auth") && !error.contains(word),
        }
    }

    /// The text of every page of the documentation outside docs/databases:
    /// where the settings every connection takes are documented.
    fn shared_pages() -> String {
        let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs");
        let mut text = String::new();
        for entry in fs::read_dir(docs).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|ext| ext == "md") {
                text.push_str(&fs::read_to_string(path).unwrap());
            }
        }
        text
    }

    /// `pages`, and the database pages they link to: a page may document a
    /// sign-in method or a setting by sending the reader to the page of the
    /// database it shares them with ("as on the PostgreSQL page").
    fn with_linked_pages(pages: Vec<(String, String)>) -> Vec<(String, String)> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/databases");
        let mut all = pages.clone();
        for (_, text) in &pages {
            for (at, _) in text.match_indices("](") {
                let target: String = text[at + 2..].chars().take_while(|c| *c != ')' && *c != '#').collect();
                if target.ends_with(".md") && !target.contains('/') {
                    let id = target.trim_end_matches(".md").to_string();
                    if !all.iter().any(|(known, _)| *known == id)
                        && let Ok(linked) = fs::read_to_string(dir.join(&target))
                    {
                        all.push((id, linked.replace("\r\n", "\n")));
                    }
                }
            }
        }
        all
    }

    /// The settings the parser asks for while it reads `type_name`'s
    /// sample, with `extra` lines added.
    fn read_for(type_name: &str, settings: &str, extra: &str) -> BTreeSet<String> {
        config::settings_read::while_running(|| {
            let text = format!("[sample]\ntype = {type_name}\n{settings}\n{extra}");
            let _ = config::connections(&config::parse_ini(&text));
        })
    }

    /// Every setting a type's parser reads, and every sign-in method it
    /// takes, appears on that type's page or a database page it links to
    /// (ENG-010): settings in backquotes, methods as `auth = METHOD` or in
    /// backquotes. The settings the parser asks every type for (those every
    /// connection takes, and the addresses it collects from any section)
    /// must appear in the documentation outside the database pages.
    /// Settings read only to refuse them (secrets, and those `allow`
    /// replaced) are left out. The settings are those the parser asks for
    /// while it reads the type's sample, once with no sign-in method and
    /// once with each method it takes; a method is taken when the parser
    /// does not refuse it as a method, for a type that refuses a made-up
    /// one.
    #[test]
    fn every_type_page_documents_its_settings_and_sign_in_methods() {
        let candidates = sign_in_candidates();
        let shared = shared_pages();
        let refused = |name: &str| config::secret_key(name) || REFUSED_ONLY.contains(&name);
        let mut everywhere: Option<BTreeSet<String>> = None;
        for (settings, types) in SAMPLES {
            for type_name in types.split_whitespace() {
                let read = read_for(type_name, settings, "");
                everywhere = Some(match everywhere {
                    None => read,
                    Some(before) => before.intersection(&read).cloned().collect(),
                });
            }
        }
        let addresses = address_keys();
        let everywhere = everywhere.unwrap_or_default();
        let mut problems = BTreeSet::new();
        for name in everywhere
            .iter()
            .filter(|name| !refused(name) && !addresses.contains(*name))
        {
            if !names_setting(&shared, name) {
                problems.insert(format!(
                    "every type reads `{name}`, which no page outside docs/databases names"
                ));
            }
        }
        for (settings, types) in SAMPLES {
            for type_name in types.split_whitespace() {
                let pages = with_linked_pages(pages_for(type_name));
                if pages.is_empty() {
                    problems.insert(format!("{type_name}: no page"));
                    continue;
                }
                let on_page = |text: &str| pages.iter().any(|(_, page)| page.contains(text));
                let id = &pages[0].0;
                let mut read = read_for(type_name, settings, "");
                let methods: Vec<&String> =
                    if read.contains("auth") && !takes_sign_in(type_name, settings, "zz-no-such-method") {
                        candidates
                            .iter()
                            .filter(|word| takes_sign_in(type_name, settings, word))
                            .collect()
                    } else {
                        Vec::new()
                    };
                for method in &methods {
                    read.extend(read_for(type_name, settings, &format!("auth = {method}")));
                    if !on_page(&format!("auth = {method}")) && !on_page(&format!("`{method}`")) {
                        problems.insert(format!("{id} ({type_name}): sign-in method `auth = {method}`"));
                    }
                }
                let not_its_own = |name: &str| {
                    NOT_THE_TYPES
                        .iter()
                        .any(|(t, setting, _)| *t == type_name && *setting == name)
                };
                for name in read
                    .difference(&everywhere)
                    .filter(|name| !refused(name) && !not_its_own(name))
                {
                    let once = DOCUMENTED_ONCE.contains(&name.as_str()) && names_setting(&shared, name);
                    if !once && !pages.iter().any(|(_, page)| names_setting(page, name)) {
                        problems.insert(format!("{id} ({type_name}): setting `{name}`"));
                    }
                }
            }
        }
        assert!(
            problems.is_empty(),
            "{} things the parser accepts that the type's page does not document:\n{}",
            problems.len(),
            problems.into_iter().collect::<Vec<_>>().join("\n")
        );
    }

    /// Settings a shared parser reads for a type only to refuse a value,
    /// which the type otherwise ignores: (type, setting, why).
    #[rustfmt::skip]
    const NOT_THE_TYPES: &[(&str, &str, &str)] = &[
        ("firebase", "auth", "Firebase's old name for a database secret, refused"),
        ("firebase-rtdb", "auth", "Firebase's old name for a database secret, refused"),
        ("rtdb", "auth", "Firebase's old name for a database secret, refused"),
        ("couchdb", "auth_level", "a SurrealDB setting, refused elsewhere"),
        ("couch", "auth_level", "a SurrealDB setting, refused elsewhere"),
        ("couchdb", "namespace", "read by the document stores' shared parser; CouchDB has none"),
        ("couch", "namespace", "read by the document stores' shared parser; CouchDB has none"),
        ("couchdb", "ns", "read by the document stores' shared parser; CouchDB has none"),
        ("couch", "ns", "read by the document stores' shared parser; CouchDB has none"),
        ("teradata", "connect", "checked for credentials by the shared parser; an Oracle setting"),
        ("vantage", "connect", "checked for credentials by the shared parser; an Oracle setting"),
        ("teradata", "db_host", "checked for credentials by the shared parser; a Db2 setting"),
        ("vantage", "db_host", "checked for credentials by the shared parser; a Db2 setting"),
        ("teradata", "userstore_key", "checked for credentials by the shared parser; a SAP HANA setting"),
        ("vantage", "userstore_key", "checked for credentials by the shared parser; a SAP HANA setting"),
    ];

    /// The settings src/config.rs's ADDRESS_KEYS lists: read from every
    /// section to know where an allowed connection may go, whatever its
    /// type, so they are each type's own settings only where its page says.
    fn address_keys() -> BTreeSet<String> {
        let source = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/config.rs")).unwrap();
        let (_, rest) = source
            .split_once("const ADDRESS_KEYS: &[&str] = &[")
            .expect("ADDRESS_KEYS in src/config.rs");
        let (list, _) = rest.split_once("];").unwrap();
        list.split('"').skip(1).step_by(2).map(str::to_string).collect()
    }

    /// Settings that work the same on every type that reads them, each
    /// documented once outside docs/databases (the TLS section of
    /// docs/connections.md) rather than on every type's page.
    const DOCUMENTED_ONCE: &[&str] = &["ssl_ca", "sslrootcert", "tls_server_name"];

    /// Whether `text` names the setting `name`: `` `name` `` or `` `name = ``.
    fn names_setting(text: &str, name: &str) -> bool {
        text.contains(&format!("`{name}`")) || text.contains(&format!("`{name} ="))
    }

    /// Settings the parsers read only to refuse them, with the fix: those
    /// that `allow` replaced, and secrets that `config::secret_key` does not
    /// know by name. They need no documentation as settings.
    const REFUSED_ONLY: &[&str] = &[
        "agent_privacy",
        "agent_comments",
        "agent_queries",
        "access_key_id",
        "account_key",
        "accountkey",
        "app_key",
        "aws_access_key_id",
        "bearer",
        "bearertoken",
        "connection_string",
        "key",
        "master_key",
        "sas",
        "sfdx_auth_url",
    ];

    /// NO_FLAG stays short: an entry goes once the parser stops reading it or
    /// it gets a flag.
    #[test]
    fn no_flag_lists_only_settings_that_need_to_be_there() {
        let read = settings_the_parser_reads();
        let flagged = settings_with_a_flag();
        let stale: Vec<&str> = NO_FLAG
            .iter()
            .copied()
            .filter(|name| !read.contains(*name) || flagged.contains(name))
            .collect();
        assert!(
            stale.is_empty(),
            "NO_FLAG lists settings that the parser no longer reads, or that now have a flag: {stale:?}"
        );
    }
}
