//! Connections: the one thing (besides colours) a user configures.
//!
//! They live in `connections.ini` in gridpnt's config directory:
//!
//! ```ini
//! [work]
//! type = databricks
//! profile = DEFAULT          ; a profile in ~/.databrickscfg, or use host =
//! warehouse = 1234567890abcdef
//! env = prod                 ; shown permanently in the status line
//! pin = main.sales, main.finance, analytics
//!
//! [scratch]
//! type = sqlite
//! path = /home/me/scratch.db
//! ```
//!
//! gridpnt never stores a password or token here. Credentials come from the
//! database vendor's own tooling.

mod azuremonitor;
mod azuretable;
mod bound;
mod cassandra;
mod cloudwatchlogs;
mod cosmos;
mod couchbase;
mod d1;
mod deltasharing;
mod documents;
mod dremio;
mod druid;
mod dynamodb;
mod enterprise;
mod etcd;
mod excelonline;
mod firebase;
mod firebird;
mod firestore;
mod hive;
mod influxdb;
mod kusto;
mod lakehouse;
mod loki;
mod meilisearch;
mod mongodb;
mod neo4j;
mod neptune;
mod pinot;
mod prometheus;
mod questdb;
mod redis;
mod rqlite;
mod salesforce;
mod search;
mod sheets;
mod solr;
mod spanner;
mod sparql;
mod splunk;
mod tdengine;
mod vector;
pub use azuremonitor::{AzureMonitor, MonitorTarget};
pub use azuretable::AzureTable;
pub use bound::{Unbound, allowed, anchor_paths, refuse_unbound_target, targets_from_environment};
mod victorialogs;
pub use cassandra::{Cassandra, CqlAws, CqlFlavor};
pub use cloudwatchlogs::CloudWatchLogs;
pub use cosmos::{Cosmos, check_name as check_cosmos_name};
pub use couchbase::Couchbase;
pub use d1::D1;
pub use deltasharing::DeltaSharing;
pub use documents::{DocumentStore, Documents, SurrealAuthLevel};
pub use dremio::Dremio;
pub use druid::Druid;
pub use dynamodb::DynamoDb;
pub use enterprise::{Db2, Enterprise, Hana, Oracle, Teradata};
pub use etcd::Etcd;
pub use excelonline::{ExcelOnline, Workbook};
pub use firebase::Firebase;
pub use firebird::Firebird;
pub use firestore::Firestore;
pub use hive::{Hive, HiveFlavor, HiveTransport};
pub use influxdb::{InfluxDb, InfluxVersion};
pub use kusto::Kusto;
pub use lakehouse::{DuckLake, Iceberg, IcebergAuth};
pub use loki::Loki;
pub use meilisearch::Meilisearch;
pub use mongodb::MongoDb;
pub use neo4j::Neo4j;
pub use neptune::Neptune;
pub use pinot::Pinot;
pub use prometheus::{PromAuth, PromFlavor, Prometheus};
pub use questdb::QuestDb;
pub use redis::{Redis, RedisAuth, RedisFlavor};
pub use rqlite::Rqlite;
pub use salesforce::{
    Salesforce, check_api_version as check_salesforce_api_version, check_org as check_salesforce_org,
};
pub use search::{Search, SearchAuth, SearchEngine};
pub use sheets::{Sheets, check_id as check_spreadsheet_id};
pub use solr::Solr;
pub use spanner::Spanner;
pub use sparql::{Sparql, SparqlFlavor};
pub use splunk::Splunk;
pub use tdengine::{Tdengine, check_database as check_tdengine_database};
pub use vector::{Vector, VectorEngine};
pub use victorialogs::VictoriaLogs;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// One `[section]` of an INI file and its `key = value` lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub name: String,
    pub entries: Vec<(String, String)>,
}

impl Section {
    pub fn get(&self, key: &str) -> Option<&str> {
        #[cfg(test)]
        settings_read::note(key);
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }
}

/// In unit tests only: the names of the settings the parser asks a section
/// for, so that a test can check each one has a `gridpnt config set` flag
/// (see the tests at the end of `config_cli.rs`).
#[cfg(test)]
pub(crate) mod settings_read {
    use std::cell::RefCell;
    use std::collections::BTreeSet;

    thread_local! {
        // `Some` only while a test is noting names. Every thread has its
        // own, so tests that run side by side never mix their notes.
        static NOTED: RefCell<Option<BTreeSet<String>>> = const { RefCell::new(None) };
    }

    /// Run `parse`, and return the name of every setting it asked for.
    pub fn while_running(parse: impl FnOnce()) -> BTreeSet<String> {
        NOTED.set(Some(BTreeSet::new()));
        parse();
        NOTED.take().unwrap_or_default()
    }

    /// Called by `Section::get`; does nothing outside `while_running`.
    pub(super) fn note(key: &str) {
        NOTED.with_borrow_mut(|noted| {
            if let Some(noted) = noted {
                noted.insert(key.to_string());
            }
        });
    }
}

/// Parse INI text. This small format is shared with `~/.databrickscfg`.
/// Lines starting with `#` or `;` are comments, as is ` ;` or ` #` after a
/// value. Lines before the first section are ignored.
pub fn parse_ini(text: &str) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
            sections.push(Section {
                name: name.trim().to_string(),
                entries: Vec::new(),
            });
        } else if let (Some((key, value)), Some(section)) = (line.split_once('='), sections.last_mut()) {
            let value = value.split(" ;").next().unwrap_or(value);
            let value = value.split(" #").next().unwrap_or(value);
            section.entries.push((key.trim().to_string(), value.trim().to_string()));
        }
    }
    sections
}

/// The powers the person may grant an agent on one connection (IFACE-012,
/// D-056). `allow = content queries` in the connection's section of the
/// person's own `connections.ini` allows them; `gridpnt mcp` grants each
/// only when started with its `--allow-` flag as well.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Powers {
    /// Cell values, catalog comments and raw database error text.
    pub content: bool,
    /// The agent's own read-only queries.
    pub queries: bool,
    /// Operations that cost money, such as starting a stopped warehouse.
    pub spend: bool,
}

/// Every power's name, as `allow` and the `--allow-` flags write it.
pub const POWER_NAMES: [&str; 3] = ["content", "queries", "spend"];

impl Powers {
    /// Read `content queries`, `content,queries` or `none`.
    pub fn parse(text: &str) -> Result<Powers, String> {
        let mut powers = Powers::default();
        let words: Vec<&str> = text
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|word| !word.is_empty())
            .collect();
        if words == ["none"] {
            return Ok(powers);
        }
        for word in words {
            match word {
                "content" => powers.content = true,
                "queries" => powers.queries = true,
                "spend" => powers.spend = true,
                other => {
                    return Err(format!(
                        "`{other}` is not a power; the powers are {}, or none",
                        POWER_NAMES.join(", ")
                    ));
                }
            }
        }
        Ok(powers)
    }

    /// The powers held, by name.
    pub fn names(&self) -> Vec<&'static str> {
        [
            (self.content, "content"),
            (self.queries, "queries"),
            (self.spend, "spend"),
        ]
        .into_iter()
        .filter_map(|(held, name)| held.then_some(name))
        .collect()
    }

    /// How `allow =` writes them: `content queries`, or `none`.
    pub fn to_setting(&self) -> String {
        let names = self.names();
        if names.is_empty() {
            "none".into()
        } else {
            names.join(" ")
        }
    }

    /// The powers in both.
    pub fn and(&self, other: &Powers) -> Powers {
        Powers {
            content: self.content && other.content,
            queries: self.queries && other.queries,
            spend: self.spend && other.spend,
        }
    }

    /// The powers in `self` that `before` did not have.
    pub fn more_than(&self, before: &Powers) -> Vec<&'static str> {
        let added = Powers {
            content: self.content && !before.content,
            queries: self.queries && !before.queries,
            spend: self.spend && !before.spend,
        };
        added.names()
    }

    /// Read a denial, `queries spend`, `all` or `none`: content is off
    /// unless allowed, so it is no power to deny (IFACE-040).
    pub fn parse_denial(text: &str) -> Result<Powers, String> {
        if text.trim() == "all" {
            return Ok(Powers {
                queries: true,
                spend: true,
                ..Powers::default()
            });
        }
        let powers = Powers::parse(text)?;
        if powers.content {
            return Err("content cannot be denied: an agent gets it only where it is allowed".into());
        }
        Ok(powers)
    }

    /// What an agent holds on a connection: content only where both the
    /// launch and the connection allow it; queries and spend unless the
    /// launch or the connection denies them, and only where `defaults`,
    /// the connection being the person's own or a local file (IFACE-040).
    pub fn for_agent(content: bool, allow: &Powers, denied: &Powers, defaults: bool) -> Powers {
        Powers {
            content: content && allow.content,
            queries: defaults && !denied.queries,
            spend: defaults && !denied.spend,
        }
    }
}

/// A connection in the person's own connections.ini, with what it allows
/// and denies an agent.
#[derive(Debug, Clone)]
pub struct AgentEntry {
    pub name: String,
    pub allow: Powers,
    pub deny: Powers,
}

impl AgentEntry {
    /// The person closed it to agents: every power on by default denied
    /// and content not allowed (`deny = all`).
    pub fn closed(&self) -> bool {
        self.deny.queries && self.deny.spend && !self.allow.content
    }
}

/// Every connection in `file`, the person's own connections.ini: each is
/// the person's to give an agent, having made it at a terminal. A missing
/// file has none (IFACE-039, IFACE-040).
pub fn agent_entries(file: &Path) -> Result<Vec<AgentEntry>, String> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot read {}: {e}", file.display())),
    };
    parse_ini(&text)
        .into_iter()
        .map(|section| {
            let read = |key: &str, parse: fn(&str) -> Result<Powers, String>| {
                section
                    .get(key)
                    .map(parse)
                    .transpose()
                    .map(Option::unwrap_or_default)
                    .map_err(|e| format!("{}: [{}] {key}: {e}", file.display(), section.name))
            };
            Ok(AgentEntry {
                name: section.name.clone(),
                allow: read("allow", Powers::parse)?,
                deny: read("deny", Powers::parse_denial)?,
            })
        })
        .collect()
}

/// The connection `.gridpnt.ini` in `folder` names with `connection = NAME`,
/// the default for an unpinned server's calls that name none. It only
/// chooses among the connections the person allowed (IFACE-039).
pub fn project_connection(folder: &Path) -> Option<String> {
    let text = std::fs::read_to_string(folder.join(".gridpnt.ini")).ok()?;
    text.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        (key.trim() == "connection" && !value.trim().is_empty()).then(|| value.trim().to_string())
    })
}

/// What `asked` gets on connection `name`: all of it if `file`, the
/// person's own connections.ini, allows it for `name`; otherwise an error
/// naming each power missing and the file read.
pub fn grant(asked: &Powers, file: &Path, name: &str) -> Result<Powers, String> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("cannot read {}: {e}", file.display())),
    };
    let allowed = match parse_ini(&text).into_iter().find(|section| section.name == name) {
        Some(section) => match section.get("allow") {
            Some(allow) => Powers::parse(allow).map_err(|e| format!("{}: [{name}] allow: {e}", file.display()))?,
            None => Powers::default(),
        },
        None => Powers::default(),
    };
    let missing = asked.more_than(&allowed);
    if missing.is_empty() {
        return Ok(*asked);
    }
    // Both halves of the grant, as convention 8.3 asks.
    let flags: Vec<String> = missing.iter().map(|power| format!("--allow-{power}")).collect();
    let wanted = Powers::parse(
        &allowed
            .names()
            .into_iter()
            .chain(missing.iter().copied())
            .collect::<Vec<_>>()
            .join(" "),
    )?;
    Err(format!(
        "{} {} not allowed for [{name}] in {}, the connections.ini the operating system gives as yours; \
         allow {} with `gridpnt config set {name} --allow {}`, or start `gridpnt mcp` without {}",
        flags.join(" and "),
        if flags.len() == 1 { "is" } else { "are" },
        file.display(),
        if missing.len() == 1 { "it" } else { "them" },
        wanted.names().join(","),
        if missing.len() == 1 { "it" } else { "them" },
    ))
}

/// Privacy and capability rules for one agent session, from the powers the
/// person granted it. Never changeable by an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentPolicy {
    /// Never return cell values or raw database errors; on without `content`.
    pub privacy: bool,
    /// Whether catalog, table and column comments reach the agent; on only
    /// with `content`.
    pub comments: bool,
    /// Whether `run_query` runs; on only with `queries`.
    pub queries: bool,
}

impl AgentPolicy {
    /// The session rules for the powers granted: content brings cell
    /// values, comments and raw errors; queries, the agent's own queries.
    pub fn granted(powers: &Powers) -> AgentPolicy {
        AgentPolicy {
            privacy: !powers.content,
            comments: powers.content,
            queries: powers.queries,
        }
    }
}

impl Default for AgentPolicy {
    fn default() -> Self {
        AgentPolicy {
            privacy: true,
            comments: false,
            queries: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    pub name: String,
    /// A label such as `prod` or `dev`, always visible while connected.
    pub env: Option<String>,
    /// Opt-in guarded write mode (`write = on`). Defaults to `false` (read-only). (SAFE-001, SAFE-006)
    pub write: bool,
    /// The powers an agent may be granted on it (`allow =`).
    pub allow: Powers,
    /// The powers on by default that the person turned off for an agent
    /// (`deny =`, IFACE-040).
    pub deny: Powers,
    /// `trust_server_certificate = on`: the person turned certificate
    /// checks off for this connection, so it says so wherever it shows.
    pub tls_unverified: bool,
    /// How the connection is protected on the wire: `off`, `unverified`
    /// or `verified` (DIST-003).
    pub tls: &'static str,
    /// `audit_statements = full`: the audit log keeps statements whole,
    /// literals included. Off unless the person turned it on at a terminal.
    pub audit_full_statements: bool,
    /// `proxy`: the HTTP proxy its traffic goes through. An allowed
    /// connection uses this one or none, never one the environment names
    /// (`backend::proxy`).
    pub proxy: Option<String>,
    /// `billed`: the person's word on whether this connection bills each
    /// statement, where its type and host do not settle it (SAFE-008,
    /// IFACE-015).
    pub billed: Billed,
    /// Where it is: the values of its host, port, database, path and the
    /// like, as written. An agent's view of a database error leaves them
    /// out (IFACE-023).
    pub addresses: Vec<String>,
    pub kind: Kind,
}

/// A connection's `billed` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Billed {
    /// Not set: its type and host say whether its statements are billed
    /// (`backend::billing`).
    #[default]
    Unset,
    /// `billed = on`: a service that bills each statement, whatever its
    /// host, so one reached by a private address or an internal name is
    /// asked for as a recognised one is. It only adds a gate, so setting
    /// it needs nothing typed.
    On,
    /// `billed = off`: it bills nothing by the statement, so an agent
    /// needs no spend power for its statements. Setting it where an agent
    /// is allowed anything needs the name typed at a terminal.
    Off,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Sqlite {
        path: PathBuf,
    },
    DuckDb {
        path: PathBuf,
    },
    /// A DuckLake, read through DuckDB. (DB-048)
    DuckLake(DuckLake),
    /// An Iceberg REST catalog (or Glue or S3 Tables), read through DuckDB. (DB-048)
    Iceberg(Iceberg),
    /// A Delta Sharing share, its files read through DuckDB. (DB-048)
    DeltaSharing(DeltaSharing),
    /// A Microsoft Access file, read through the mdbtools programs (in
    /// `tools`, or on `PATH`). (DB-050)
    Access {
        path: PathBuf,
        tools: Option<PathBuf>,
    },
    Databricks(Databricks),
    Snowflake(Snowflake),
    ClickHouse(ClickHouse),
    BigQuery(BigQuery),
    Trino(Trino),
    Athena(Athena),
    LibSql(LibSql),
    Redshift(Redshift),
    Oracle(Enterprise<Oracle>),
    Db2(Enterprise<Db2>),
    Hana(Enterprise<Hana>),
    Teradata(Enterprise<Teradata>),
    Search(Search),
    Cassandra(Cassandra),
    Neo4j(Neo4j),
    Redis(Redis),
    MongoDb(MongoDb),
    DynamoDb(DynamoDb),
    D1(D1),
    Kusto(Kusto),
    AzureMonitor(AzureMonitor),
    Cosmos(Cosmos),
    Spanner(Spanner),
    Firestore(Firestore),
    Druid(Druid),
    Pinot(Pinot),
    Dremio(Dremio),
    Hive(Hive),
    Prometheus(Prometheus),
    Loki(Loki),
    Solr(Solr),
    /// A SPARQL 1.1 endpoint. (DB-053)
    Sparql(Sparql),
    VictoriaLogs(VictoriaLogs),
    CloudWatchLogs(CloudWatchLogs),
    Splunk(Splunk),
    /// Small REST stores, each read through an allowlist of calls. (DB-052)
    Etcd(Etcd),
    AzureTable(AzureTable),
    Tdengine(Tdengine),
    Rqlite(Rqlite),
    Meilisearch(Meilisearch),
    Sheets(Sheets),
    ExcelOnline(ExcelOnline),
    Salesforce(Salesforce),
    Firebase(Firebase),
    /// Firebird 3 to 5, spoken to directly over TCP. (DB-054)
    Firebird(Firebird),
    QuestDb(QuestDb),
    InfluxDb(InfluxDb),
    Documents(Documents),
    Couchbase(Couchbase),
    Neptune(Neptune),
    Vector(Vector),
    Postgres(Postgres),
    Mssql(Mssql),
    Mysql(Mysql),
}

impl Kind {
    /// The `pin` setting: the parts of the catalog to list instead of all
    /// of it. Empty for the types that take no pins.
    pub fn pins(&self) -> &[String] {
        match self {
            Kind::Sqlite { .. }
            | Kind::DuckDb { .. }
            | Kind::DuckLake(_)
            | Kind::Iceberg(_)
            | Kind::DeltaSharing(_)
            | Kind::Access { .. } => &[],
            Kind::Databricks(c) => &c.pins,
            Kind::Snowflake(c) => &c.pins,
            Kind::ClickHouse(c) => &c.pins,
            Kind::BigQuery(c) => &c.pins,
            Kind::Trino(c) => &c.pins,
            Kind::Athena(c) => &c.pins,
            Kind::LibSql(c) => &c.pins,
            Kind::Redshift(c) => &c.pins,
            Kind::Oracle(c) => &c.pins,
            Kind::Db2(c) => &c.pins,
            Kind::Hana(c) => &c.pins,
            Kind::Teradata(c) => &c.pins,
            Kind::Search(c) => &c.pins,
            Kind::Cassandra(c) => &c.pins,
            Kind::Neo4j(c) => &c.pins,
            Kind::Redis(c) => &c.pins,
            Kind::MongoDb(c) => &c.pins,
            Kind::DynamoDb(c) => &c.pins,
            Kind::D1(c) => &c.pins,
            Kind::Kusto(c) => &c.pins,
            Kind::AzureMonitor(c) => &c.pins,
            Kind::Cosmos(c) => &c.pins,
            Kind::Spanner(c) => &c.pins,
            Kind::Firestore(c) => &c.pins,
            Kind::Druid(c) => &c.pins,
            Kind::Pinot(c) => &c.pins,
            Kind::Dremio(c) => &c.pins,
            Kind::Hive(c) => &c.pins,
            Kind::Prometheus(c) => &c.pins,
            Kind::Loki(c) => &c.pins,
            Kind::Solr(c) => &c.pins,
            Kind::Sparql(c) => &c.pins,
            Kind::VictoriaLogs(c) => &c.pins,
            Kind::CloudWatchLogs(c) => &c.pins,
            Kind::Splunk(c) => &c.pins,
            Kind::Etcd(c) => &c.pins,
            Kind::AzureTable(c) => &c.pins,
            Kind::Tdengine(c) => &c.pins,
            Kind::Rqlite(c) => &c.pins,
            Kind::Meilisearch(c) => &c.pins,
            Kind::Sheets(c) => &c.pins,
            Kind::ExcelOnline(c) => &c.pins,
            Kind::Salesforce(c) => &c.pins,
            Kind::Firebase(c) => &c.pins,
            Kind::Firebird(c) => &c.pins,
            Kind::QuestDb(c) => &c.pins,
            Kind::InfluxDb(c) => &c.pins,
            Kind::Documents(c) => &c.pins,
            Kind::Couchbase(c) => &c.pins,
            Kind::Neptune(c) => &c.pins,
            Kind::Vector(c) => &c.pins,
            Kind::Postgres(c) => &c.pins,
            Kind::Mssql(c) => &c.pins,
            Kind::Mysql(c) => &c.pins,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SslMode {
    Disable,
    Prefer,
    Require,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PostgresAuth {
    /// Standard PostgreSQL negotiation (trust, cleartext, md5, SCRAM-SHA-256,
    /// SCRAM-SHA-256-PLUS, client cert, peer, or SSPI/GSSAPI when requested).
    #[default]
    Standard,
    /// Borrow a short-lived Microsoft Entra ID token via `az` CLI.
    Azure,
    /// Borrow a short-lived AWS RDS IAM token via `aws` CLI.
    Aws,
    /// Borrow an Aurora DSQL token via `aws dsql`. (DB-041)
    Dsql,
    /// Borrow a Cloud SQL IAM login token via `gcloud sql`. (DB-041)
    Gcloud,
}

/// Trust for a TLS server beyond the OS store. (DB-039)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TlsTrust {
    /// A PEM file of CA certificates to trust instead of the OS store
    /// (`ssl_ca`, or PostgreSQL's `sslrootcert`), such as Amazon RDS's bundle.
    pub ca_file: Option<PathBuf>,
    /// The name the server's certificate must carry when it differs from the
    /// host connected to (`tls_server_name`).
    pub server_name: Option<String>,
}

/// Read `ssl_ca` (or `sslrootcert`) and `tls_server_name`.
pub(crate) fn tls_trust(section: &Section) -> Result<TlsTrust, String> {
    let setting = |key: &str| section.get(key).map(str::trim).filter(|v| !v.is_empty());
    let ca_file = match (setting("ssl_ca"), setting("sslrootcert")) {
        (Some(_), Some(_)) => {
            return Err(format!(
                "connection [{}] sets both `ssl_ca` and `sslrootcert`; they name the same file, so keep one",
                section.name
            ));
        }
        (Some(path), None) | (None, Some(path)) => Some(expand_home(path)),
        (None, None) => None,
    };
    Ok(TlsTrust {
        ca_file,
        server_name: setting("tls_server_name").map(str::to_string),
    })
}

/// A path with a leading `~/` taken from the home directory: the one the
/// operating system reports once it is pinned (`pin_os_home`), else HOME,
/// then USERPROFILE.
pub(crate) fn expand_home(path: &str) -> PathBuf {
    let Some(rest) = path.strip_prefix("~/") else {
        return PathBuf::from(path);
    };
    let home = match PINNED_HOME.get() {
        Some(pinned) => Some(pinned.home.clone()),
        None => std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from),
    };
    home.map_or_else(|| PathBuf::from(path), |home| home.join(rest))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Postgres {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: Option<String>,
    /// `None` means `prefer` on loopback hosts and `require` everywhere else.
    pub sslmode: Option<SslMode>,
    pub sslcert: Option<PathBuf>,
    pub sslkey: Option<PathBuf>,
    /// Skip certificate verification, for self-signed test servers only.
    pub trust_server_certificate: bool,
    pub tls: TlsTrust,
    pub auth: PostgresAuth,
    /// Optional SPN override for Kerberos / SSPI (defaults to `postgres/<host>`).
    pub spn: Option<String>,
    /// Optional `schema` or `schema.table` pins. Empty means list all user schemas.
    pub pins: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MssqlAuth {
    /// SQL Server username + password (`MSSQL_PASSWORD` / `SQLCMDPASSWORD`).
    #[default]
    Sql,
    /// Windows Integrated Authentication (native Windows SSPI Negotiate/Kerberos
    /// on Windows; falls back to NTLMv2 when `DOMAIN\user` + password are supplied).
    Integrated,
    /// Pure-Rust NTLMv2 authentication (`DOMAIN\user` + `MSSQL_PASSWORD` / `SQLCMDPASSWORD`).
    Ntlm,
    /// Microsoft Entra ID / Azure AD access token (`AZURE_SQL_TOKEN` or `az` CLI).
    Entra,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mssql {
    pub host: String,
    /// TCP port. `0` means resolve a named instance (`host\instance`) via SQL Browser UDP 1434.
    pub port: u16,
    pub database: String,
    pub user: Option<String>,
    pub auth: MssqlAuth,
    /// Optional SPN override for Kerberos / SSPI (defaults to `MSSQLSvc/<host>:<port>`).
    pub spn: Option<String>,
    /// `None` means `prefer` on loopback hosts and `require` everywhere else.
    pub sslmode: Option<SslMode>,
    /// Explicit opt-in to skip TLS certificate chain verification for internal/dev
    /// self-signed SQL Server certificates. Defaults to `false`.
    pub trust_server_certificate: bool,
    pub tls: TlsTrust,
    /// Optional `schema` or `schema.table` pins. Empty means list all user schemas.
    pub pins: Vec<String>,
    /// The resource an Entra token is asked for when it is not Azure SQL's:
    /// a Dataverse environment's own URL. (DB-049)
    pub entra_resource: Option<String>,
}

/// Whether `host` is a Dataverse environment (`contoso.crm.dynamics.com`,
/// or a national cloud's), so a token for it goes nowhere else.
pub fn is_dataverse_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    host.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        && [
            ".dynamics.com",
            ".dynamics.cn",
            ".microsoftdynamics.us",
            ".appsplatform.us",
            ".microsoftdynamics.de",
        ]
        .iter()
        .any(|suffix| host.ends_with(suffix) && host.len() > suffix.len())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MysqlAuth {
    /// Standard MySQL / MariaDB authentication (`mysql_native_password`,
    /// `caching_sha2_password`, `sha256_password`, `mysql_clear_password` over
    /// TLS/Unix socket, client certificates, or local `unix_socket` / `auth_socket`).
    #[default]
    Standard,
    /// Borrow a short-lived Microsoft Entra ID token via `az` CLI.
    Azure,
    /// Borrow a short-lived AWS RDS IAM token via `aws` CLI.
    Aws,
    /// Borrow a Cloud SQL IAM login token via `gcloud sql`. (DB-041)
    Gcloud,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mysql {
    pub host: String,
    pub port: u16,
    /// Optional default database/schema selected at connect time.
    pub database: Option<String>,
    pub user: Option<String>,
    pub auth: MysqlAuth,
    /// `None` means `disable` on Unix sockets, `prefer` on loopback hosts,
    /// and `require` everywhere else.
    pub sslmode: Option<SslMode>,
    pub sslcert: Option<PathBuf>,
    pub sslkey: Option<PathBuf>,
    /// Explicit opt-in to skip TLS certificate chain verification for internal/dev
    /// self-signed MySQL/MariaDB certificates. Defaults to `false`.
    pub trust_server_certificate: bool,
    pub tls: TlsTrust,
    /// Optional `schema` or `schema.table` pins. Empty means list all user schemas.
    pub pins: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Databricks {
    /// Workspace URL. If absent it comes from the profile or environment.
    pub host: Option<String>,
    /// Profile name in `~/.databrickscfg`.
    pub profile: Option<String>,
    /// Optional OAuth M2M service principal `client_id` (secret always comes
    /// from `DATABRICKS_CLIENT_SECRET`, never `connections.ini`).
    pub client_id: Option<String>,
    /// SQL warehouse id that runs the queries.
    pub warehouse: String,
    /// The only parts of the catalog gridpnt will list: `catalog` or
    /// `catalog.schema`. Empty means everything.
    pub pins: Vec<String>,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SnowflakeAuth {
    /// Detect from private key file, `~/.snowflake/connections.toml` authenticator,
    /// or `SNOWFLAKE_TOKEN`.
    #[default]
    Auto,
    /// Programmatic Access Token (`PROGRAMMATIC_ACCESS_TOKEN`).
    Pat,
    /// RSA Key-Pair JWT (`KEYPAIR_JWT`), signed locally with `ring`.
    KeyPair,
    /// OAuth 2.0 Bearer token (`OAUTH`).
    OAuth,
    /// Microsoft Entra ID External OAuth token borrowed via Azure CLI (`az`).
    Azure,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Snowflake {
    /// Account identifier (`org-account` or `xy12345.us-east-2.aws`).
    pub account: Option<String>,
    /// Explicit endpoint URL (overrides `account` hostname; useful for proxies or tests).
    pub host: Option<String>,
    /// Profile name in `~/.snowflake/connections.toml` or `~/.snowflake/config.toml`.
    pub profile: Option<String>,
    /// Snowflake user name (required for key-pair JWT authentication).
    pub user: Option<String>,
    /// Virtual warehouse for queries (never sent on metadata `SHOW` commands).
    pub warehouse: Option<String>,
    /// Optional Snowflake role.
    pub role: Option<String>,
    /// Optional default database context.
    pub database: Option<String>,
    /// Optional default schema context.
    pub schema: Option<String>,
    pub auth: SnowflakeAuth,
    /// Path to an unencrypted PKCS#8 PEM private key for `KEYPAIR_JWT`.
    pub private_key_file: Option<PathBuf>,
    /// Scope or resource URI for `auth = azure` (`az account get-access-token`).
    pub oauth_resource: Option<String>,
    /// Optional `DATABASE` or `DATABASE.SCHEMA` catalog pins.
    pub pins: Vec<String>,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClickHouse {
    /// Endpoint URL or hostname (e.g. `https://xyz.clickhouse.cloud:8443` or `127.0.0.1`).
    pub host: String,
    pub port: Option<u16>,
    pub user: Option<String>,
    pub database: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Optional `database` or `database.table` pins.
    pub pins: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BigQuery {
    /// GCP project ID (optional when inferred from credentials file or GOOGLE_CLOUD_PROJECT).
    pub project: Option<String>,
    /// Optional BigQuery processing location (e.g. `US`, `EU`).
    pub location: Option<String>,
    /// Optional path to a Service Account or ADC JSON file (never inline keys).
    pub credentials_file: Option<PathBuf>,
    /// Optional endpoint override (defaults to `https://bigquery.googleapis.com`).
    pub host: Option<String>,
    /// Optional hard server-side `maximumBytesBilled` safety cap.
    pub max_bytes_billed: Option<u64>,
    /// Optional `dataset` or `dataset.table` pins.
    pub pins: Vec<String>,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Trino {
    pub host: String,
    pub port: Option<u16>,
    pub user: Option<String>,
    pub catalog: Option<String>,
    pub schema: Option<String>,
    pub role: Option<String>,
    /// True when connecting to a PrestoDB coordinator (`X-Presto-*` headers).
    pub presto_headers: bool,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Optional `catalog` or `catalog.schema` pins.
    pub pins: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Athena {
    /// AWS region (optional if set via AWS_REGION or ~/.aws/config).
    pub region: Option<String>,
    /// AWS profile in ~/.aws/credentials / ~/.aws/config.
    pub profile: Option<String>,
    /// Optional Athena workgroup (recommended — controls S3 output location & bytes-scanned cutoff).
    pub workgroup: Option<String>,
    /// Optional S3 result location (`s3://bucket/prefix/`).
    pub output_location: Option<String>,
    /// Optional default catalog (e.g. `AwsDataCatalog`).
    pub catalog: Option<String>,
    /// Optional default database.
    pub database: Option<String>,
    /// Optional VPC / proxy / mock endpoint URL override.
    pub host: Option<String>,
    /// Optional `catalog` or `catalog.database` pins.
    pub pins: Vec<String>,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LibSql {
    /// Endpoint URL (`libsql://mydb-org.turso.io`, `https://...`, or `127.0.0.1`).
    pub host: String,
    pub port: Option<u16>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Optional table name pins.
    pub pins: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Redshift {
    /// Target Redshift database name (required by the Redshift Data API).
    pub database: String,
    /// AWS region (optional if set via AWS_REGION or ~/.aws/config).
    pub region: Option<String>,
    /// AWS profile in ~/.aws/credentials / ~/.aws/config.
    pub profile: Option<String>,
    /// Redshift Serverless workgroup name (mutually exclusive with `cluster`).
    pub workgroup: Option<String>,
    /// Redshift Provisioned cluster identifier (mutually exclusive with `workgroup`).
    pub cluster: Option<String>,
    /// Optional IAM database user for Provisioned clusters.
    pub db_user: Option<String>,
    /// Optional AWS Secrets Manager ARN reference (`arn:aws:secretsmanager:...`).
    pub secret_arn: Option<String>,
    /// Optional VPC / proxy / mock endpoint URL override.
    pub host: Option<String>,
    /// Optional `schema` or `schema.table` pins.
    pub pins: Vec<String>,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
}

/// Secret-bearing options can never be saved, including vendor-prefixed spellings.
pub(crate) fn secret_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase().replace('-', "_");
    matches!(
        k.as_str(),
        "password"
            | "passwd"
            | "pwd"
            | "token"
            | "pat"
            | "secret"
            | "passphrase"
            | "private_key"
            | "private_key_passphrase"
            | "api_key"
            | "apikey"
            | "secret_access_key"
            | "aws_secret_access_key"
    ) || ["_password", "_token", "_secret"]
        .iter()
        .any(|suffix| k.ends_with(suffix))
}

/// Every name that `type =` accepts. `connection` refuses any other name
/// before it reads the rest of a section, so a new name works only once it
/// is listed here, and `tests/docs.rs` checks that each one has a database
/// page.
#[rustfmt::skip]
pub fn type_names() -> &'static [&'static str] {
    &[
        // Files, and the lakehouses read through DuckDB.
        "sqlite", "access", "msaccess", "duckdb", "motherduck", "ducklake", "iceberg", "iceberg-rest",
        "deltasharing", "delta-sharing",
        // Warehouses and query engines.
        "databricks", "snowflake", "clickhouse", "ch", "bigquery", "bq", "trino", "presto", "athena",
        "redshift", "druid", "pinot", "dremio", "hive", "hiveserver2", "spark", "sparksql",
        "spark-thrift", "impala",
        // Relational databases, and the engines that speak their protocols.
        "postgres", "postgresql", "pg", "cockroachdb", "cockroach", "timescaledb", "supabase", "neon",
        "alloydb", "greenplum", "yugabytedb", "yugabyte", "ysql", "materialize", "risingwave",
        "cratedb", "crate", "paradedb", "dsql", "aurora-dsql",
        "mssql", "sqlserver", "azuresql", "fabric", "synapse", "dataverse",
        "mysql", "mariadb", "tidb", "singlestore", "starrocks", "doris", "planetscale", "dolt",
        "vitess", "oceanbase",
        "oracle", "db2", "hana", "saphana", "teradata", "vantage", "firebird", "libsql", "turso",
        "d1", "cloudflare-d1", "spanner", "rqlite", "tdengine", "taos",
        // Search engines.
        "elasticsearch", "elastic", "es", "opensearch", "solr", "meilisearch", "meili",
        // Key-value stores.
        "redis", "dragonfly", "dragonflydb", "garnet", "keydb", "kvrocks", "valkey", "etcd",
        "dynamodb", "azuretable", "azure-table", "azuretables",
        // Document stores.
        "mongodb", "ferretdb", "documentdb", "docdb", "cosmos", "cosmosdb", "firestore",
        "couchbase", "cb", "n1ql", "surrealdb", "surreal", "arangodb", "arango", "couchdb", "couch",
        "firebase", "rtdb", "firebase-rtdb",
        // Wide-column stores.
        "cassandra", "scylla", "scylladb", "ycql",
        // Graph databases and SPARQL endpoints.
        "neo4j", "neptune", "sparql", "fuseki", "jena", "graphdb", "stardog", "virtuoso",
        "allegrograph", "qlever", "oxigraph", "neptune-sparql",
        // Time series, metrics and logs.
        "influxdb", "influx", "questdb", "prometheus", "victoriametrics", "victoria-metrics",
        "kusto", "adx", "eventhouse", "azuremonitor", "azure-monitor", "loganalytics",
        "log-analytics", "sentinel", "appinsights", "applicationinsights", "loki", "victorialogs",
        "cloudwatchlogs", "cloudwatch", "logs-insights", "splunk",
        // Vector databases.
        "qdrant", "weaviate", "chroma", "chromadb", "milvus", "zilliz", "pinecone",
        // Spreadsheets and other services.
        "sheets", "googlesheets", "google-sheets", "gsheets", "excelonline", "excel-online",
        "salesforce", "sfdc",
    ]
}

/// Turn parsed sections into connections.
/// Words gridpnt's command line keeps for commands, now or as the datapnt
/// convention plans them. A connection with one of these names could not be
/// opened as `gridpnt NAME`, so none may have one (IFACE-007); `gridpnt --
/// TARGET` opens any target explicitly.
pub const COMMAND_WORDS: [&str; 22] = [
    "catalog",
    "check",
    "config",
    "duplicates",
    "erd",
    "format",
    "help",
    "install",
    "key",
    "lsp",
    "mcp",
    "proposal",
    "query",
    "run",
    "send",
    "settings",
    "status",
    "table",
    "tools",
    "version",
    "-",
    "--",
];

/// Refuse a connection name that is a command word, saying what to do.
pub fn check_not_a_command(name: &str) -> Result<(), String> {
    if COMMAND_WORDS.contains(&name.to_ascii_lowercase().as_str()) {
        return Err(format!(
            "connection name `{name}` is a gridpnt command word; rename the connection (command words: {}); \
             a file with such a name opens as a path, `gridpnt ./{name}`, or as `gridpnt -- {name}`",
            COMMAND_WORDS[..20].join(", ")
        ));
    }
    Ok(())
}

pub fn connections(sections: &[Section]) -> Result<Vec<Connection>, String> {
    sections.iter().map(connection).collect()
}

pub(crate) fn connection(section: &Section) -> Result<Connection, String> {
    let name = &section.name;
    check_not_a_command(name)?;
    let required = |key: &str| {
        section
            .get(key)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| format!("connection [{name}] needs `{key} = ...`"))
    };
    let optional = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);

    // Only listed names reach the arms below, so `type_names` is exactly the
    // set of names accepted, and the docs can be checked against it.
    let ty = required("type")?;
    if !type_names().contains(&ty) {
        return Err(format!("connection [{name}] has unknown type `{ty}`"));
    }
    let kind = match ty {
        "sqlite" => Kind::Sqlite {
            path: PathBuf::from(required("path")?),
        },
        "access" | "msaccess" => Kind::Access {
            path: expand_home(required("path")?),
            tools: optional("mdbtools").map(|dir| expand_home(&dir)),
        },
        "duckdb" | "motherduck" => {
            if section.get("token").is_some_and(|v| !v.is_empty())
                || section.get("motherduck_token").is_some_and(|v| !v.is_empty())
                || section.get("password").is_some_and(|v| !v.is_empty())
            {
                return Err(format!(
                    "connection [{name}] must not store secrets in connections.ini; export MOTHERDUCK_TOKEN instead"
                ));
            }
            let raw_path = required("path")?;
            let low = raw_path.to_ascii_lowercase();
            if low.contains("motherduck_token=") || low.contains("token=") {
                return Err(format!(
                    "connection [{name}] must not embed tokens in `path`; export MOTHERDUCK_TOKEN instead"
                ));
            }
            Kind::DuckDb {
                path: PathBuf::from(raw_path),
            }
        }
        "databricks" => {
            if section.get("client_secret").is_some_and(|v| !v.is_empty())
                || section.get("token").is_some_and(|v| !v.is_empty())
            {
                return Err(format!(
                    "connection [{name}] must not store secrets in connections.ini; use ~/.databrickscfg, DATABRICKS_TOKEN, or DATABRICKS_CLIENT_SECRET"
                ));
            }
            Kind::Databricks(Databricks {
                tls: tls_trust(section)?,
                host: optional("host"),
                profile: optional("profile"),
                client_id: optional("client_id"),
                warehouse: required("warehouse")?.to_string(),
                pins: parse_pins(section.get("pin")),
            })
        }
        "snowflake" => {
            if section.get("password").is_some_and(|v| !v.is_empty())
                || section.get("token").is_some_and(|v| !v.is_empty())
                || section.get("private_key").is_some_and(|v| !v.is_empty())
                || section.get("client_secret").is_some_and(|v| !v.is_empty())
            {
                return Err(format!(
                    "connection [{name}] must not store secrets in connections.ini; use SNOWFLAKE_TOKEN, private_key_file, or ~/.snowflake/connections.toml"
                ));
            }
            let auth = match optional("auth") {
                None => SnowflakeAuth::Auto,
                Some(raw) => match raw.to_ascii_lowercase().as_str() {
                    "auto" => SnowflakeAuth::Auto,
                    "pat" | "programmatic_access_token" => SnowflakeAuth::Pat,
                    "keypair" | "key_pair" | "jwt" | "snowflake_jwt" => SnowflakeAuth::KeyPair,
                    "oauth" => SnowflakeAuth::OAuth,
                    "azure" | "entra" | "aad" => SnowflakeAuth::Azure,
                    _ => {
                        return Err(format!(
                            "connection [{name}] has invalid `auth` value `{raw}` (use `auto`, `pat`, `keypair`, `oauth`, or `azure`)"
                        ));
                    }
                },
            };
            Kind::Snowflake(Snowflake {
                tls: tls_trust(section)?,
                account: optional("account"),
                host: optional("host"),
                profile: optional("profile"),
                user: optional("user"),
                warehouse: optional("warehouse"),
                role: optional("role"),
                database: optional("database"),
                schema: optional("schema"),
                auth,
                private_key_file: optional("private_key_file")
                    .or_else(|| optional("private_key_path"))
                    .map(PathBuf::from),
                oauth_resource: optional("oauth_resource").or_else(|| optional("scope")),
                pins: parse_pins(section.get("pin")),
            })
        }
        "clickhouse" | "ch" => {
            if section.get("password").is_some_and(|v| !v.is_empty())
                || section.get("token").is_some_and(|v| !v.is_empty())
                || section.get("api_key").is_some_and(|v| !v.is_empty())
                || section.get("key").is_some_and(|v| !v.is_empty())
            {
                return Err(format!(
                    "connection [{name}] must not store secrets in connections.ini; use CLICKHOUSE_PASSWORD or CLICKHOUSE_API_KEY"
                ));
            }
            let port = match optional("port") {
                Some(raw) => Some(
                    raw.parse::<u16>()
                        .map_err(|_| format!("connection [{name}] has invalid `port` `{raw}`"))?,
                ),
                None => None,
            };
            let sslmode = parse_sslmode(name, optional("sslmode"))?;
            let trust_server_certificate = optional_bool(section, "trust_server_certificate")?.unwrap_or(false);
            Kind::ClickHouse(ClickHouse {
                host: required("host")?.to_string(),
                port,
                user: optional("user"),
                database: optional("database"),
                sslmode,
                trust_server_certificate,
                tls: tls_trust(section)?,
                pins: parse_pins(section.get("pin")),
            })
        }
        "bigquery" | "bq" => {
            if section.get("private_key").is_some_and(|v| !v.is_empty())
                || section.get("token").is_some_and(|v| !v.is_empty())
                || section.get("client_secret").is_some_and(|v| !v.is_empty())
                || section.get("password").is_some_and(|v| !v.is_empty())
            {
                return Err(format!(
                    "connection [{name}] must not store secrets in connections.ini; use credentials_file, GOOGLE_APPLICATION_CREDENTIALS, or `gcloud auth application-default login`"
                ));
            }
            let max_bytes_billed = match optional("max_bytes_billed") {
                Some(raw) => Some(
                    raw.parse::<u64>()
                        .map_err(|_| format!("connection [{name}] has invalid `max_bytes_billed` `{raw}`"))?,
                ),
                None => None,
            };
            Kind::BigQuery(BigQuery {
                tls: tls_trust(section)?,
                project: optional("project").or_else(|| optional("database")),
                location: optional("location"),
                credentials_file: optional("credentials_file").map(PathBuf::from),
                host: optional("host"),
                max_bytes_billed,
                pins: parse_pins(section.get("pin")),
            })
        }
        "trino" | "presto" => {
            if section.get("password").is_some_and(|v| !v.is_empty())
                || section.get("token").is_some_and(|v| !v.is_empty())
            {
                return Err(format!(
                    "connection [{name}] must not store secrets in connections.ini; use TRINO_PASSWORD/TRINO_TOKEN (or PRESTO_PASSWORD/PRESTO_TOKEN)"
                ));
            }
            let port = match optional("port") {
                Some(raw) => Some(
                    raw.parse::<u16>()
                        .map_err(|_| format!("connection [{name}] has invalid `port` `{raw}`"))?,
                ),
                None => None,
            };
            let sslmode = parse_sslmode(name, optional("sslmode"))?;
            let trust_server_certificate = optional_bool(section, "trust_server_certificate")?.unwrap_or(false);
            let presto_headers = required("type")?.eq_ignore_ascii_case("presto")
                || optional("protocol").is_some_and(|p| p.eq_ignore_ascii_case("presto"));
            Kind::Trino(Trino {
                host: required("host")?.to_string(),
                port,
                user: optional("user"),
                catalog: optional("catalog").or_else(|| optional("database")),
                schema: optional("schema"),
                role: optional("role"),
                presto_headers,
                sslmode,
                trust_server_certificate,
                tls: tls_trust(section)?,
                pins: parse_pins(section.get("pin")),
            })
        }
        "athena" => {
            if section.get("secret_access_key").is_some_and(|v| !v.is_empty())
                || section.get("aws_secret_access_key").is_some_and(|v| !v.is_empty())
                || section.get("session_token").is_some_and(|v| !v.is_empty())
                || section.get("token").is_some_and(|v| !v.is_empty())
                || section.get("password").is_some_and(|v| !v.is_empty())
            {
                return Err(format!(
                    "connection [{name}] must not store AWS secrets in connections.ini; use ~/.aws/credentials, AWS_ACCESS_KEY_ID/AWS_SECRET_ACCESS_KEY, or `aws sso login`"
                ));
            }
            Kind::Athena(Athena {
                tls: tls_trust(section)?,
                region: optional("region"),
                profile: optional("profile"),
                workgroup: optional("workgroup"),
                output_location: optional("output_location"),
                catalog: optional("catalog"),
                database: optional("database"),
                host: optional("host"),
                pins: parse_pins(section.get("pin")),
            })
        }
        "libsql" | "turso" => {
            if section.get("token").is_some_and(|v| !v.is_empty())
                || section.get("auth_token").is_some_and(|v| !v.is_empty())
                || section.get("password").is_some_and(|v| !v.is_empty())
            {
                return Err(format!(
                    "connection [{name}] must not store secrets in connections.ini; use TURSO_AUTH_TOKEN or LIBSQL_AUTH_TOKEN"
                ));
            }
            let port = match optional("port") {
                Some(raw) => Some(
                    raw.parse::<u16>()
                        .map_err(|_| format!("connection [{name}] has invalid `port` `{raw}`"))?,
                ),
                None => None,
            };
            let sslmode = parse_sslmode(name, optional("sslmode"))?;
            let trust_server_certificate = optional_bool(section, "trust_server_certificate")?.unwrap_or(false);
            Kind::LibSql(LibSql {
                host: required("host")?.to_string(),
                port,
                sslmode,
                trust_server_certificate,
                tls: tls_trust(section)?,
                pins: parse_pins(section.get("pin")),
            })
        }
        ty @ ("oracle" | "db2" | "hana" | "saphana" | "teradata" | "vantage") => enterprise::connection(section, ty)?,
        "elasticsearch" | "elastic" | "es" => search::connection(section, SearchEngine::Elasticsearch)?,
        "opensearch" => search::connection(section, SearchEngine::OpenSearch)?,
        // Dragonfly, Garnet, KeyDB and Kvrocks speak RESP. (DB-040)
        "redis" | "dragonfly" | "dragonflydb" | "garnet" | "keydb" => {
            redis::connection(section, RedisFlavor::Redis, 6379)?
        }
        "kvrocks" => redis::connection(section, RedisFlavor::Redis, 6666)?,
        "valkey" => redis::connection(section, RedisFlavor::Valkey, 6379)?,
        // FerretDB speaks the MongoDB protocol. (DB-040)
        "mongodb" | "ferretdb" => mongodb::connection(section)?,
        "dynamodb" => dynamodb::connection(section)?,
        "d1" | "cloudflare-d1" => d1::connection(section)?,
        "spanner" => spanner::connection(section)?,
        "firestore" => firestore::connection(section)?,
        "druid" => druid::connection(section)?,
        "pinot" => pinot::connection(section)?,
        "dremio" => dremio::connection(section)?,
        "hive" | "hiveserver2" => hive::connection(section, HiveFlavor::Hive)?,
        "spark" | "sparksql" | "spark-thrift" => hive::connection(section, HiveFlavor::Spark)?,
        "impala" => hive::connection(section, HiveFlavor::Impala)?,
        "prometheus" => prometheus::connection(section, PromFlavor::Prometheus)?,
        // Log Analytics (and Sentinel) workspaces and Application Insights. (DB-043)
        "azuremonitor"
        | "azure-monitor"
        | "loganalytics"
        | "log-analytics"
        | "sentinel"
        | "appinsights"
        | "applicationinsights" => azuremonitor::connection(section)?,
        // Log stores, each read through its own query language. (DB-044, DB-045)
        "loki" => loki::connection(section)?,
        "victorialogs" => victorialogs::connection(section)?,
        "cloudwatchlogs" | "cloudwatch" | "logs-insights" => cloudwatchlogs::connection(section)?,
        // Splunk Enterprise and Splunk Cloud, read with SPL. (DB-046)
        "splunk" => splunk::connection(section)?,
        // Search engines read through their own query APIs. (DB-047)
        "solr" => solr::connection(section)?,
        // Small REST stores whose read-only user is the server's own. (DB-052)
        "etcd" => etcd::connection(section)?,
        "azuretable" | "azure-table" | "azuretables" => azuretable::connection(section)?,
        "tdengine" | "taos" => tdengine::connection(section)?,
        "rqlite" => rqlite::connection(section)?,
        "meilisearch" | "meili" => meilisearch::connection(section)?,
        // SPARQL endpoints, any or by store. (DB-053)
        "sparql" => sparql::connection(section, SparqlFlavor::Generic)?,
        "fuseki" | "jena" => sparql::connection(section, SparqlFlavor::Fuseki)?,
        "graphdb" => sparql::connection(section, SparqlFlavor::GraphDb)?,
        "stardog" => sparql::connection(section, SparqlFlavor::Stardog)?,
        "virtuoso" => sparql::connection(section, SparqlFlavor::Virtuoso)?,
        "allegrograph" => sparql::connection(section, SparqlFlavor::AllegroGraph)?,
        "qlever" => sparql::connection(section, SparqlFlavor::QLever)?,
        "oxigraph" => sparql::connection(section, SparqlFlavor::Oxigraph)?,
        "neptune-sparql" => sparql::connection(section, SparqlFlavor::Neptune)?,
        // Software-as-a-service data, read through each service's own API. (DB-049, DB-051)
        "sheets" | "googlesheets" | "google-sheets" | "gsheets" => sheets::connection(section)?,
        "excelonline" | "excel-online" => excelonline::connection(section)?,
        "salesforce" | "sfdc" => salesforce::connection(section)?,
        "firebase" | "rtdb" | "firebase-rtdb" => firebase::connection(section)?,
        // Firebird 3 to 5, spoken to directly with no client library. (DB-054)
        "firebird" => firebird::connection(section)?,
        // Lakehouse catalogs attached read-only in DuckDB. (DB-048)
        "ducklake" => lakehouse::ducklake(section)?,
        "iceberg" | "iceberg-rest" => lakehouse::iceberg(section)?,
        "deltasharing" | "delta-sharing" => deltasharing::connection(section)?,
        "questdb" => questdb::connection(section)?,
        "influxdb" | "influx" => influxdb::connection(section)?,
        "surrealdb" | "surreal" => documents::connection(section, DocumentStore::SurrealDb)?,
        "arangodb" | "arango" => documents::connection(section, DocumentStore::ArangoDb)?,
        "couchdb" | "couch" => documents::connection(section, DocumentStore::CouchDb)?,
        // N1QL is Couchbase's old name for its SQL++.
        "couchbase" | "cb" | "n1ql" => couchbase::connection(section)?,
        "neptune" => neptune::connection(section)?,
        "qdrant" => vector::connection(section, VectorEngine::Qdrant)?,
        "weaviate" => vector::connection(section, VectorEngine::Weaviate)?,
        "chroma" | "chromadb" => vector::connection(section, VectorEngine::Chroma)?,
        "milvus" => vector::connection(section, VectorEngine::Milvus)?,
        "zilliz" => vector::connection(section, VectorEngine::Zilliz)?,
        "pinecone" => vector::connection(section, VectorEngine::Pinecone)?,
        "victoriametrics" | "victoria-metrics" => prometheus::connection(section, PromFlavor::VictoriaMetrics)?,
        "cassandra" => cassandra::connection(section, CqlFlavor::Cassandra)?,
        "scylla" | "scylladb" => cassandra::connection(section, CqlFlavor::ScyllaDb)?,
        // YugabyteDB answers CQL on 9042, as Cassandra does. (DB-036)
        "ycql" => cassandra::connection(section, CqlFlavor::Ycql)?,
        // Amazon DocumentDB speaks the MongoDB wire protocol, always over TLS.
        "documentdb" | "docdb" => mongodb::documentdb(section)?,
        "neo4j" => neo4j::connection(section)?,
        "kusto" | "adx" | "eventhouse" => kusto::connection(section)?,
        "cosmos" | "cosmosdb" => cosmos::connection(section)?,
        "redshift" => {
            if section.get("secret_access_key").is_some_and(|v| !v.is_empty())
                || section.get("aws_secret_access_key").is_some_and(|v| !v.is_empty())
                || section.get("session_token").is_some_and(|v| !v.is_empty())
                || section.get("token").is_some_and(|v| !v.is_empty())
                || section.get("password").is_some_and(|v| !v.is_empty())
                || section.get("secret").is_some_and(|v| !v.is_empty())
            {
                return Err(format!(
                    "connection [{name}] must not store AWS or database secrets in connections.ini; use ~/.aws/credentials, AWS_ACCESS_KEY_ID/AWS_SECRET_ACCESS_KEY, `aws sso login`, or `secret_arn`"
                ));
            }
            let database = required("database")?.to_string();
            let workgroup = optional("workgroup");
            let cluster = optional("cluster");
            if workgroup.is_none() && cluster.is_none() {
                return Err(format!(
                    "connection [{name}] needs either `workgroup = ...` (Serverless) or `cluster = ...` (Provisioned)"
                ));
            }
            if workgroup.is_some() && cluster.is_some() {
                return Err(format!(
                    "connection [{name}] cannot set both `workgroup` and `cluster`; choose one"
                ));
            }
            let secret_arn = optional("secret_arn");
            if let Some(arn) = &secret_arn
                && !arn.starts_with("arn:")
            {
                return Err(format!(
                    "connection [{name}] `secret_arn` must be an AWS Secrets Manager ARN (starting with `arn:`), never a raw secret"
                ));
            }
            let db_user = optional("db_user").or_else(|| optional("user"));
            Kind::Redshift(Redshift {
                tls: tls_trust(section)?,
                database,
                region: optional("region"),
                profile: optional("profile"),
                workgroup,
                cluster,
                db_user,
                secret_arn,
                host: optional("host"),
                pins: parse_pins(section.get("pin")),
            })
        }
        ty @ ("postgres" | "postgresql" | "pg" | "cockroachdb" | "cockroach" | "timescaledb" | "supabase" | "neon"
        | "alloydb" | "greenplum" | "yugabytedb" | "yugabyte" | "ysql" | "materialize" | "risingwave"
        | "cratedb" | "crate" | "paradedb" | "dsql" | "aurora-dsql") => {
            if section.get("password").is_some_and(|v| !v.is_empty()) {
                return Err(format!(
                    "connection [{name}] must not store `password` in connections.ini; use PGPASSWORD or ~/.pgpass"
                ));
            }
            let default_port = match ty {
                "cockroachdb" | "cockroach" => 26257,
                // YugabyteDB's YSQL listens on 5433. (DB-036)
                "yugabytedb" | "yugabyte" | "ysql" => 5433,
                // PostgreSQL-protocol engines on their own ports. (DB-040)
                "materialize" => 6875,
                "risingwave" => 4566,
                _ => 5432,
            };
            let port = parse_port(name, optional("port"), default_port)?;
            let sslmode = parse_sslmode(name, optional("sslmode"))?;
            // Aurora DSQL logs in with its own IAM token, as the `admin` role
            // unless told otherwise, to the one `postgres` database. (DB-041)
            let dsql = matches!(ty, "dsql" | "aurora-dsql");
            let auth = match optional("auth") {
                None if dsql => PostgresAuth::Dsql,
                None => PostgresAuth::Standard,
                Some(raw) => match raw.to_ascii_lowercase().as_str() {
                    "standard" | "password" | "scram" | "cert" | "peer" | "integrated" | "kerberos" | "sspi" => {
                        PostgresAuth::Standard
                    }
                    "azure" | "entra" | "aad" => PostgresAuth::Azure,
                    "aws" | "iam" => PostgresAuth::Aws,
                    "dsql" => PostgresAuth::Dsql,
                    "gcloud" | "google" | "cloudsql" => PostgresAuth::Gcloud,
                    _ => {
                        return Err(format!(
                            "connection [{name}] has invalid `auth` value `{raw}` (use `standard`, `azure`, `aws`, `dsql`, or `gcloud`)"
                        ));
                    }
                },
            };
            let database = match optional("database") {
                Some(database) => database,
                None if dsql => "postgres".into(),
                None => required("database")?.to_string(),
            };
            let user = optional("user").or_else(|| dsql.then(|| "admin".to_string()));
            Kind::Postgres(Postgres {
                host: required("host")?.to_string(),
                port,
                database,
                user,
                sslmode,
                sslcert: optional("sslcert").map(PathBuf::from),
                sslkey: optional("sslkey").map(PathBuf::from),
                trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
                tls: tls_trust(section)?,
                auth,
                spn: optional("spn"),
                pins: parse_pins(section.get("pin")),
            })
        }
        ty @ ("mssql" | "sqlserver" | "azuresql" | "fabric" | "synapse" | "dataverse") => {
            if section.get("password").is_some_and(|v| !v.is_empty()) {
                return Err(format!(
                    "connection [{name}] must not store `password` in connections.ini; use MSSQL_PASSWORD or SQLCMDPASSWORD"
                ));
            }
            // Dataverse's TDS endpoint: SQL Server's protocol on port 5558,
            // read-only, signed in with an Entra token for the environment's
            // own URL. (DB-049)
            let dataverse = ty == "dataverse";
            let host = required("host")?.to_string();
            if dataverse && !is_dataverse_host(&host) {
                return Err(format!(
                    "connection [{name}]: a Dataverse `host` is the environment's name, such as contoso.crm.dynamics.com"
                ));
            }
            let default_port = if dataverse {
                5558
            } else if host.contains('\\') {
                0
            } else {
                1433
            };
            let port = parse_port(name, optional("port"), default_port)?;
            let sslmode = parse_sslmode(name, optional("sslmode"))?;
            let auth = match optional("auth") {
                None if dataverse => MssqlAuth::Entra,
                Some(raw) if dataverse && !matches!(raw.to_ascii_lowercase().as_str(), "entra" | "azure" | "aad") => {
                    return Err(format!("connection [{name}]: Dataverse signs in with Entra ID only"));
                }
                None => MssqlAuth::Sql,
                Some(raw) => match raw.to_ascii_lowercase().as_str() {
                    "sql" | "password" => MssqlAuth::Sql,
                    "integrated" | "windows" | "sspi" | "kerberos" => MssqlAuth::Integrated,
                    "ntlm" => MssqlAuth::Ntlm,
                    "entra" | "azure" | "aad" => MssqlAuth::Entra,
                    _ => {
                        return Err(format!(
                            "connection [{name}] has invalid `auth` value `{raw}` (use `sql`, `integrated`, `ntlm`, or `entra`)"
                        ));
                    }
                },
            };
            let trust_server_certificate = optional_bool(section, "trust_server_certificate")?.unwrap_or(false);
            let database = match optional("database") {
                Some(database) => database,
                // The environment's name, as its TDS endpoint expects.
                None if dataverse => host.split('.').next().unwrap_or_default().to_string(),
                None => required("database")?.to_string(),
            };
            Kind::Mssql(Mssql {
                entra_resource: dataverse.then(|| format!("https://{}/", host.to_ascii_lowercase())),
                host,
                port,
                database,
                user: optional("user"),
                auth,
                spn: optional("spn"),
                sslmode,
                trust_server_certificate,
                tls: tls_trust(section)?,
                pins: parse_pins(section.get("pin")),
            })
        }
        ty @ ("mysql" | "mariadb" | "tidb" | "singlestore" | "starrocks" | "doris" | "planetscale" | "dolt"
        | "vitess" | "oceanbase") => {
            if section.get("password").is_some_and(|v| !v.is_empty()) {
                return Err(format!(
                    "connection [{name}] must not store `password` in connections.ini; use MYSQL_PWD or ~/.my.cnf"
                ));
            }
            let default_port = match ty {
                "tidb" => 4000,
                "starrocks" | "doris" => 9030,
                // OceanBase's MySQL mode listens on 2881. (DB-040)
                "oceanbase" => 2881,
                _ => 3306,
            };
            let port = parse_port(name, optional("port"), default_port)?;
            let sslmode = parse_sslmode(name, optional("sslmode"))?;
            let auth = match optional("auth") {
                None => MysqlAuth::Standard,
                Some(raw) => match raw.to_ascii_lowercase().as_str() {
                    "standard" | "password" | "native" | "sha2" | "cert" | "socket" => MysqlAuth::Standard,
                    "azure" | "entra" | "aad" => MysqlAuth::Azure,
                    "aws" | "iam" => MysqlAuth::Aws,
                    "gcloud" | "google" | "cloudsql" => MysqlAuth::Gcloud,
                    _ => {
                        return Err(format!(
                            "connection [{name}] has invalid `auth` value `{raw}` (use `standard`, `azure`, `aws`, or `gcloud`)"
                        ));
                    }
                },
            };
            let trust_server_certificate = optional_bool(section, "trust_server_certificate")?.unwrap_or(false);
            Kind::Mysql(Mysql {
                host: required("host")?.to_string(),
                port,
                database: optional("database"),
                user: optional("user"),
                auth,
                sslmode,
                sslcert: optional("sslcert").map(PathBuf::from),
                sslkey: optional("sslkey").map(PathBuf::from),
                trust_server_certificate,
                tls: tls_trust(section)?,
                pins: parse_pins(section.get("pin")),
            })
        }
        other => return Err(format!("connection [{name}] has unknown type `{other}`")),
    };
    // Also catch unused, repeated and vendor-prefixed secret options.
    if section.entries.iter().any(|(key, _)| secret_key(key)) {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use environment credentials instead"
        ));
    }
    let write = optional_bool(section, "write")?.unwrap_or(false);
    if write && matches!(&kind, Kind::Mssql(m) if m.entra_resource.is_some()) {
        return Err(format!(
            "connection [{name}]: gridpnt only reads from Dataverse, whose TDS endpoint is read-only"
        ));
    }
    if write && matches!(kind, Kind::DuckDb { .. }) {
        return Err(format!("connection [{name}]: writes are not supported for DuckDB yet"));
    }
    if write && matches!(kind, Kind::Access { .. }) {
        return Err(format!("connection [{name}]: gridpnt only reads Access files"));
    }
    if write && matches!(kind, Kind::DuckLake(_) | Kind::Iceberg(_) | Kind::DeltaSharing(_)) {
        return Err(format!(
            "connection [{name}]: gridpnt only reads lakehouse catalogs, which DuckDB attaches read-only"
        ));
    }
    if write && let Kind::Search(search) = &kind {
        return Err(format!(
            "connection [{name}]: gridpnt only reads from {}",
            search.engine.name()
        ));
    }
    if write && matches!(kind, Kind::MongoDb(_)) {
        return Err(format!("connection [{name}]: gridpnt only reads from MongoDB"));
    }
    if write && matches!(kind, Kind::DynamoDb(_)) {
        return Err(format!("connection [{name}]: gridpnt only reads from DynamoDB"));
    }
    if write && matches!(kind, Kind::D1(_)) {
        return Err(format!("connection [{name}]: gridpnt only reads from Cloudflare D1"));
    }
    if write && matches!(kind, Kind::Spanner(_)) {
        return Err(format!("connection [{name}]: gridpnt only reads from Spanner"));
    }
    if write && matches!(kind, Kind::Firestore(_)) {
        return Err(format!("connection [{name}]: gridpnt only reads from Firestore"));
    }
    if write && matches!(kind, Kind::Druid(_)) {
        return Err(format!("connection [{name}]: gridpnt only reads from Druid"));
    }
    if write && matches!(kind, Kind::Pinot(_)) {
        return Err(format!("connection [{name}]: gridpnt only reads from Pinot"));
    }
    if write && matches!(kind, Kind::Dremio(_)) {
        return Err(format!("connection [{name}]: gridpnt only reads from Dremio"));
    }
    if write && let Kind::Documents(d) = &kind {
        return Err(format!(
            "connection [{name}]: gridpnt only reads from {}",
            d.store.name()
        ));
    }
    if write && matches!(kind, Kind::Couchbase(_)) {
        return Err(format!("connection [{name}]: gridpnt only reads from Couchbase"));
    }
    if write && matches!(kind, Kind::Neptune(_)) {
        return Err(format!("connection [{name}]: gridpnt only reads from Neptune"));
    }
    if write && let Kind::Vector(v) = &kind {
        return Err(format!(
            "connection [{name}]: gridpnt only reads from {}",
            v.engine.name()
        ));
    }
    if write && matches!(kind, Kind::InfluxDb(_)) {
        return Err(format!("connection [{name}]: gridpnt only reads from InfluxDB"));
    }
    if write && matches!(kind, Kind::QuestDb(_)) {
        return Err(format!("connection [{name}]: gridpnt only reads from QuestDB"));
    }
    if write && let Kind::Prometheus(p) = &kind {
        return Err(format!(
            "connection [{name}]: gridpnt only reads from {}",
            p.flavor.name()
        ));
    }
    if write && matches!(kind, Kind::Loki(_)) {
        return Err(format!("connection [{name}]: gridpnt only reads from Loki"));
    }
    if write && matches!(kind, Kind::VictoriaLogs(_)) {
        return Err(format!("connection [{name}]: gridpnt only reads from VictoriaLogs"));
    }
    if write && matches!(kind, Kind::CloudWatchLogs(_)) {
        return Err(format!("connection [{name}]: gridpnt only reads from CloudWatch Logs"));
    }
    if write && matches!(kind, Kind::Splunk(_)) {
        return Err(format!("connection [{name}]: gridpnt only reads from Splunk"));
    }
    if write && matches!(kind, Kind::Sparql(_)) {
        return Err(format!(
            "connection [{name}]: gridpnt only sends SPARQL queries, never updates"
        ));
    }
    if write && matches!(kind, Kind::Solr(_)) {
        return Err(format!("connection [{name}]: gridpnt only reads from Solr"));
    }
    if write && matches!(kind, Kind::Sheets(_)) {
        return Err(format!("connection [{name}]: gridpnt only reads from Google Sheets"));
    }
    if write && matches!(kind, Kind::ExcelOnline(_)) {
        return Err(format!("connection [{name}]: gridpnt only reads from Excel Online"));
    }
    if write && matches!(kind, Kind::Salesforce(_)) {
        return Err(format!("connection [{name}]: gridpnt only reads from Salesforce"));
    }
    if write && matches!(kind, Kind::Firebase(_)) {
        return Err(format!(
            "connection [{name}]: gridpnt only reads from the Firebase Realtime Database"
        ));
    }
    if write && matches!(kind, Kind::Firebird(_)) {
        return Err(format!("connection [{name}]: gridpnt only reads from Firebird"));
    }
    let rest_store = match &kind {
        Kind::Etcd(_) => Some("etcd"),
        Kind::AzureTable(_) => Some("Azure Table Storage"),
        Kind::Tdengine(_) => Some("TDengine"),
        Kind::Rqlite(_) => Some("rqlite"),
        Kind::Meilisearch(_) => Some("Meilisearch"),
        _ => None,
    };
    if write && let Some(engine) = rest_store {
        return Err(format!("connection [{name}]: gridpnt only reads from {engine}"));
    }
    if write && let Kind::Hive(hive) = &kind {
        return Err(format!(
            "connection [{name}]: gridpnt only reads from {}",
            hive.flavor.name()
        ));
    }
    if write && let Kind::Cassandra(cql) = &kind {
        return Err(format!(
            "connection [{name}]: gridpnt only reads from {}",
            cql.flavor.name()
        ));
    }
    if write && matches!(kind, Kind::Neo4j(_)) {
        return Err(format!("connection [{name}]: gridpnt only reads from Neo4j"));
    }
    if write && matches!(kind, Kind::Kusto(_)) {
        return Err(format!("connection [{name}]: gridpnt only reads from Kusto"));
    }
    if write && let Kind::AzureMonitor(monitor) = &kind {
        let service = match monitor.target {
            MonitorTarget::Workspace(_) => "Azure Monitor Logs",
            MonitorTarget::App(_) => "Application Insights",
        };
        return Err(format!("connection [{name}]: gridpnt only reads from {service}"));
    }
    if write && matches!(kind, Kind::Cosmos(_)) {
        return Err(format!("connection [{name}]: gridpnt only reads from Cosmos DB"));
    }
    if write && let Kind::Redis(redis) = &kind {
        return Err(format!(
            "connection [{name}]: gridpnt only reads from {}",
            redis.flavor.name()
        ));
    }
    // The settings `allow` replaced granted an agent more by themselves;
    // say what to write instead rather than quietly ignore them (D-056).
    if let Some(sentence) = replaced_setting(section) {
        return Err(sentence);
    }
    let allow = match section.get("allow") {
        Some(text) => Powers::parse(text).map_err(|e| format!("connection [{name}]: allow: {e}"))?,
        None => Powers::default(),
    };
    let deny = match section.get("deny") {
        Some(text) => Powers::parse_denial(text).map_err(|e| format!("connection [{name}]: deny: {e}"))?,
        None => Powers::default(),
    };

    Ok(Connection {
        name: name.clone(),
        env: optional("env"),
        write,
        allow,
        deny,
        tls_unverified: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: tls_state(section, &kind)?,
        audit_full_statements: match section.get("audit_statements").map(str::trim) {
            None | Some("") | Some("placeholders") => false,
            Some("full") => true,
            Some(other) => {
                return Err(format!(
                    "connection [{name}]: audit_statements is `{other}`; use `placeholders` or `full`"
                ));
            }
        },
        proxy: parse_proxy(name, optional("proxy"))?,
        billed: match optional_bool(section, "billed")? {
            None => Billed::Unset,
            Some(true) => Billed::On,
            Some(false) => Billed::Off,
        },
        addresses: ADDRESS_KEYS
            .iter()
            .filter_map(|key| section.get(key))
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .collect(),
        kind,
    })
}

/// What `status` says of TLS on a connection whose `sslmode = prefer` may
/// have settled for plain text, before a connection has said. (DIST-003)
pub const TLS_MAY_BE_OFF: &str = "may be off";

/// `off` when the definition turns TLS off (`sslmode = disable`, a plain
/// `http://` address) or does not require it on this machine, where TLS
/// may be skipped; `may be off` where `sslmode = prefer` lets PostgreSQL,
/// MySQL or SQL Server carry on in plain text when the server offers no
/// TLS, until a connection says what was negotiated (see
/// `CatalogCache::negotiated_tls`); `unverified` with
/// `trust_server_certificate = on`; `verified` otherwise.
fn tls_state(section: &Section, kind: &Kind) -> Result<&'static str, String> {
    let sslmode = section.get("sslmode").map(|v| v.trim().to_ascii_lowercase());
    let values: Vec<&str> = ADDRESS_KEYS.iter().filter_map(|key| section.get(key)).collect();
    let plain_http = values
        .iter()
        .any(|v| v.trim().to_ascii_lowercase().starts_with("http://"));
    let local = section.get("host").is_some_and(|host| {
        let host = host.trim().to_ascii_lowercase();
        let host = host.split("://").last().unwrap_or(&host);
        let host = host.trim_start_matches('[');
        ["localhost", "127.0.0.1", "::1"].iter().any(|l| host.starts_with(l))
    });
    let required = matches!(sslmode.as_deref(), Some("require" | "verify-full"));
    if sslmode.as_deref() == Some("disable") || plain_http || (local && !required) {
        return Ok("off");
    }
    let falls_back = matches!(kind, Kind::Postgres(_) | Kind::Mysql(_) | Kind::Mssql(_));
    if falls_back && sslmode.as_deref() == Some("prefer") {
        return Ok(TLS_MAY_BE_OFF);
    }
    if optional_bool(section, "trust_server_certificate")?.unwrap_or(false) {
        return Ok("unverified");
    }
    Ok("verified")
}

/// A `proxy` setting: an `http://` or `https://` URL naming a host, and
/// no user or password, since connections.ini holds no secrets.
fn parse_proxy(name: &str, raw: Option<String>) -> Result<Option<String>, String> {
    let Some(raw) = raw else { return Ok(None) };
    let url = raw.trim().trim_end_matches('/');
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .ok_or_else(|| {
            format!("connection [{name}]: proxy `{url}` must be an http:// or https:// URL, such as http://proxy:3128")
        })?;
    if rest.contains('@') {
        return Err(format!(
            "connection [{name}]: proxy must not carry a user or password; connections.ini holds no secrets"
        ));
    }
    if rest.is_empty() || rest.contains(['/', '?', '#', ' ']) {
        return Err(format!(
            "connection [{name}]: proxy `{url}` must be a URL with a host and nothing after it"
        ));
    }
    Ok(Some(url.to_string()))
}

impl Connection {
    /// Whether `self` reaches its database the way `other` does: the same
    /// database settings and the same proxy. An allowance belongs to
    /// where a connection points, so moving it means granting afresh.
    pub fn points_where(&self, other: &Connection) -> bool {
        self.kind == other.kind && self.proxy == other.proxy
    }
}

/// The settings that say where a database is.
const ADDRESS_KEYS: &[&str] = &[
    "host",
    "port",
    "database",
    "path",
    "uri",
    "endpoint",
    "account",
    "instance",
    "workspace",
    "cluster",
    "workgroup",
    "data_path",
    "output_location",
    "storage",
];

/// Parse an optional `on`/`off` setting. Unknown text fails closed rather than
/// silently falling back to a default.
fn optional_bool(section: &Section, key: &str) -> Result<Option<bool>, String> {
    let Some(raw) = section.get(key).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    match raw.to_ascii_lowercase().as_str() {
        "on" | "true" | "yes" => Ok(Some(true)),
        "off" | "false" | "no" => Ok(Some(false)),
        _ => Err(format!(
            "connection [{}] has invalid `{key}` value `{raw}` (use `on` or `off`)",
            section.name
        )),
    }
}

fn parse_port(name: &str, raw: Option<String>, default: u16) -> Result<u16, String> {
    match raw {
        Some(raw) => raw
            .parse::<u16>()
            .map_err(|_| format!("connection [{name}] has invalid `port` value `{raw}`")),
        None => Ok(default),
    }
}

fn parse_sslmode(name: &str, raw: Option<String>) -> Result<Option<SslMode>, String> {
    match raw {
        Some(raw) => Ok(Some(match raw.to_ascii_lowercase().as_str() {
            "disable" => SslMode::Disable,
            "prefer" => SslMode::Prefer,
            "require" | "verify-full" => SslMode::Require,
            _ => {
                return Err(format!(
                    "connection [{name}] has invalid `sslmode` value `{raw}` (use `require`, `prefer`, or `disable`)"
                ));
            }
        })),
        None => Ok(None),
    }
}

fn parse_pins(raw: Option<&str>) -> Vec<String> {
    raw.unwrap_or("")
        .split(',')
        .map(|pin| pin.trim().to_string())
        .filter(|pin| !pin.is_empty())
        .collect()
}

/// The home folder the operating system reports, once `pin_os_home` has
/// asked for it.
static PINNED_HOME: OnceLock<crate::os_folder::OwnHome> = OnceLock::new();

/// From now on, read `~/` paths and default credential files from the home
/// folder the operating system reports, never from HOME, USERPROFILE or
/// APPDATA. `gridpnt mcp` calls this before it loads a connection with an
/// agent allowance, because a project's MCP configuration can set those
/// variables for the server it starts and so choose which `~/.pgpass` or
/// `~/.databrickscfg` decides where the agent signs in (IFACE-011,
/// convention A12). When the operating system cannot say, this fails and
/// the server must not start: falling back to HOME is the hole this closes.
///
/// gridpnt's own config and state folders do not follow it: they are
/// bookkeeping, moved by GRIDPNT_HOME and the XDG variables by design, and
/// the definition and allowance are already read from the operating
/// system's folder (`own_connections_file`). The catalog cache is pinned
/// on its own (`pin_os_cache`), since it feeds names to an agent.
pub fn pin_os_home() -> Result<(), String> {
    if PINNED_HOME.get().is_some() {
        return Ok(());
    }
    let own = crate::os_folder::home()
        .map_err(|why| format!("the operating system did not say which folder is your home ({why})"))?;
    let _ = PINNED_HOME.set(own);
    Ok(())
}

/// The user's home folder: the operating system's once pinned
/// (`pin_os_home`), else USERPROFILE on Windows and HOME elsewhere.
pub fn home_dir() -> Option<PathBuf> {
    match PINNED_HOME.get() {
        Some(pinned) => Some(pinned.home.clone()),
        None => environment_home(),
    }
}

/// The Roaming AppData folder on Windows, where `postgresql\pgpass.conf`
/// and gcloud's credentials live: the operating system's once pinned, else
/// APPDATA.
pub fn app_data_dir() -> Option<PathBuf> {
    match PINNED_HOME.get() {
        Some(pinned) => pinned.app_data.clone(),
        None => std::env::var_os("APPDATA").filter(|v| !v.is_empty()).map(PathBuf::from),
    }
}

/// The home folder the environment names, for gridpnt's own folders.
fn environment_home() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// `GRIDPNT_HOME`, when set: one folder holding all of gridpnt's own files,
/// with the cache and state in `cache` and `state` inside it (convention
/// §10.1). It moves files, never trust: an agent's allowance, and the
/// definition of a connection a power is granted for, are read only from
/// the folder the operating system reports (`own_connections_file`).
pub fn gridpnt_home() -> Option<PathBuf> {
    std::env::var_os("GRIDPNT_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Where `connections.ini` lives: `GRIDPNT_HOME`, or `%APPDATA%\gridpnt` on
/// Windows, `$XDG_CONFIG_HOME/gridpnt` or `~/.config/gridpnt` elsewhere.
pub fn config_dir() -> Option<PathBuf> {
    if let Some(home) = gridpnt_home() {
        return Some(home);
    }
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| environment_home().map(|home| home.join(".config")))
    };
    base.map(|dir| dir.join("gridpnt"))
}

/// The cache folder the operating system reports, once `pin_os_cache` has
/// asked for it: `None` inside when the system could not say, and then
/// nothing is cached.
static PINNED_CACHE: OnceLock<Option<PathBuf>> = OnceLock::new();

/// From now on, keep the catalog cache, and the read-only note beside it,
/// only in the folder the operating system reports (`os_folder::cache_dir`),
/// never where GRIDPNT_HOME, XDG_CACHE_HOME or LOCALAPPDATA point.
/// `gridpnt mcp` calls this for a connection with an agent allowance: a
/// project's MCP configuration can set those variables, and a catalog
/// planted there would hand the agent names the database never gave.
/// When the system cannot say, nothing is cached, which costs only speed.
pub fn pin_os_cache() {
    PINNED_CACHE.get_or_init(|| crate::os_folder::cache_dir().ok());
}

/// Where caches live: the operating system's folder once pinned
/// (`pin_os_cache`), else `GRIDPNT_HOME`'s `cache`, `%LOCALAPPDATA%\gridpnt`
/// on Windows, `$XDG_CACHE_HOME/gridpnt` or `~/.cache/gridpnt` elsewhere.
pub fn cache_dir() -> Option<PathBuf> {
    if let Some(pinned) = PINNED_CACHE.get() {
        return pinned.clone();
    }
    if let Some(home) = gridpnt_home() {
        return Some(home.join("cache"));
    }
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| environment_home().map(|home| home.join(".cache")))
    };
    base.map(|dir| dir.join("gridpnt"))
}

/// Where state such as the MCP audit log lives: `%LOCALAPPDATA%\gridpnt` on
/// Windows, `$XDG_STATE_HOME/gridpnt` or `~/.local/state/gridpnt` elsewhere.
pub fn state_dir() -> Option<PathBuf> {
    if let Some(home) = gridpnt_home() {
        return Some(home.join("state"));
    }
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_STATE_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| environment_home().map(|home| home.join(".local").join("state")))
    };
    base.map(|dir| dir.join("gridpnt"))
}

/// Read every connection the user has defined. A missing file is not an
/// error; it just means there are none yet.
/// Settings an agent's power was once granted by, which `allow` replaced
/// (D-056). They are read only to say what to write instead.
pub const REPLACED_BY_ALLOW: [&str; 3] = ["agent_privacy", "agent_comments", "agent_queries"];

/// The one sentence for a connection that still has a setting `allow`
/// replaced, naming the command that fixes it.
fn replaced_setting(section: &Section) -> Option<String> {
    let name = &section.name;
    let old = REPLACED_BY_ALLOW.iter().find(|old| section.get(old).is_some())?;
    Some(format!(
        "connection [{name}]: `{old}` is replaced by `allow`: write `allow = content queries` (or fewer), \
         or run `gridpnt config set {name} --allow content,queries`, and start `gridpnt mcp` with the \
         matching --allow- flags"
    ))
}

/// The sentence for the first connection, in the connections.ini files
/// `gridpnt mcp` reads, that still has a setting `allow` replaced. Such a
/// file no longer stops the server: it starts, and every tool answers with
/// this sentence, so the agent can tell the person what to run (convention
/// A17).
pub fn replaced_setting_in_connections() -> Option<String> {
    let files = [
        config_dir().map(|dir| dir.join("connections.ini")),
        own_connections_file().ok(),
    ];
    files.into_iter().flatten().find_map(|file| {
        let text = std::fs::read_to_string(file).ok()?;
        parse_ini(&text).iter().find_map(replaced_setting)
    })
}

pub fn load_connections() -> Result<Vec<Connection>, String> {
    let Some(path) = config_dir().map(|dir| dir.join("connections.ini")) else {
        return Ok(Vec::new());
    };
    load_connections_from(&path)
}

/// The person's own connections.ini, in the folder the operating system
/// gives as theirs: the only file a power is granted from, and the one a
/// granted connection is defined by (IFACE-011, convention A12).
pub fn own_connections_file() -> Result<PathBuf, String> {
    crate::os_folder::config_dir()
        .map(|dir| dir.join("connections.ini"))
        .map_err(|why| format!("the operating system did not say where your own connections.ini is ({why})"))
}

/// The connections in `path`; none if it does not exist. An allowed
/// connection's relative file paths are read from the folder `path` is in,
/// not the one gridpnt was started in (`bound::anchor_paths`).
pub fn load_connections_from(path: &Path) -> Result<Vec<Connection>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let mut found = connections(&parse_ini(&text)).map_err(|e| format!("{}: {e}", path.display()))?;
            let folder = path.parent().unwrap_or(Path::new(""));
            for connection in &mut found {
                anchor_paths(connection, folder);
            }
            Ok(found)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(format!("cannot read {}: {error}", path.display())),
    }
}
