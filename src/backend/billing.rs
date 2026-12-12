//! The services that bill each statement gridpnt sends them, by what it
//! reads or scans or per command, and why. A backend for one of them returns its reason
//! from `Backend::statement_cost`, and an agent then needs the spend power
//! and confirmation before each statement (SAFE-008, IFACE-015).
//!
//! Kept in one place so the list can be read, and checked against the
//! services' pricing, as a whole. Each reason is gridpnt's own fixed text,
//! never the database's, so it is safe to show without the content power.
//!
//! Not here, on purpose:
//! - Services paid for by capacity that runs whether gridpnt asks or not
//!   (a provisioned cluster, Spanner, Kusto, Neptune), which a statement
//!   does not add to.
//! - Snowflake and Databricks, whose warehouses bill while they run: those
//!   backends warn whenever a statement would start a stopped one.
//! - CloudWatch Logs Insights, whose backend warns before every query itself.
//!
//! Those last warn of their own accord, whatever the person's `billed`
//! says (`Warns`), and `status` says so too: what it reports is what the
//! gate does (`status_word`).
//!
//! Some services speak a protocol of their own kind's: Amazon Keyspaces,
//! Astra DB and Cosmos DB speak CQL, Upstash and ElastiCache Serverless
//! speak Redis, Turso speaks libSQL, and so on. Their host names change
//! (FIPS, dual-stack and VPC endpoints, custom domains, proxies), so a
//! connection of such a type is taken to be billed unless its host is
//! plainly one's own: this machine, a private address, a name only a local
//! network resolves. Such a host is a `Cost::MayBe`, which only an agent
//! over MCP is stopped for; the person at the command line is asked only
//! for a `Cost::Billed`, a service known by its type or host. The person
//! says otherwise with `billed = off`, or marks a service reached by a
//! private address or an internal name with `billed = on`, both of which
//! the session honours (`AgentSession::with_billed`). See `may_bill`.
//!
//! On the document stores here that learn a table's fields from a sample of
//! its documents (Firestore, Cosmos DB, DynamoDB, Azure Table storage, the
//! Firebase Realtime Database), the same reason is returned from
//! `Backend::sampling_cost` for the listing that reads that sample, which
//! an agent then needs the spend power and confirmation for too.

pub const ATHENA: &str = "Athena bills each query by the data it scans";
pub const BIGQUERY: &str = "BigQuery bills each query by the data it scans, unless the project pays for capacity";
pub const DYNAMODB: &str = "DynamoDB bills each read of an on-demand table by the data it reads";
pub const FIRESTORE: &str = "Firestore bills each query by the documents it reads";
pub const COSMOS: &str = "Cosmos DB bills each query by the request units it uses";
pub const D1: &str = "Cloudflare D1 bills each query by the rows it reads";
pub const TURSO: &str = "Turso bills each query by the rows it reads";
pub const REDSHIFT_SERVERLESS: &str = "Redshift Serverless bills the compute each query runs on";
pub const PINECONE: &str = "Pinecone bills each read by the read units it uses";
pub const ZILLIZ: &str = "Zilliz Cloud bills each read on a serverless cluster by the compute it uses";
pub const CHROMA_CLOUD: &str = "Chroma Cloud bills each query by the data it reads";
pub const FIREBASE: &str = "the Firebase Realtime Database bills each read by the data it downloads";
pub const AZURE_TABLE: &str = "Azure Table storage bills each request";
pub const MOTHERDUCK: &str = "MotherDuck bills the compute each query runs on";
pub const AURORA_DSQL: &str = "Aurora DSQL bills each statement by the work it does";
pub const SYNAPSE_SERVERLESS: &str = "Synapse's serverless SQL pool bills each query by the data it processes";
pub const KEYSPACES: &str = "Amazon Keyspaces bills each read of an on-demand table";
pub const ASTRA: &str = "Astra DB bills each read";
pub const ELASTICACHE_SERVERLESS: &str = "ElastiCache Serverless bills each command by the compute and data it uses";
pub const UPSTASH: &str = "Upstash Redis bills each command";

/// A connection the person marked `billed = on`, which no host or type
/// gives a reason for.
pub const MARKED: &str = "this connection is marked `billed = on`, as a service that bills each statement";

/// Why a statement costs money, and how sure gridpnt is that it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cost {
    /// A service known to bill each statement: by its type, by its host,
    /// or by the person's `billed = on`. Everyone is asked before it runs:
    /// an agent needs the spend power and confirmation, the person `--yes`.
    Billed(&'static str),
    /// A type a billed service speaks, on a remote host gridpnt does not
    /// recognise: it may bill, or may be the person's own server. Only an
    /// agent over MCP is stopped, until the person marks it `billed = off`.
    MayBe(&'static str),
}

impl Cost {
    pub fn reason(self) -> &'static str {
        match self {
            Cost::Billed(reason) | Cost::MayBe(reason) => reason,
        }
    }
}

/// The kinds of connection a billed service speaks, each with gridpnt's
/// own reason, given for a host that is neither recognised nor one's own.
pub const MAY_BE_POSTGRES: &str = "this PostgreSQL connection may be a service that bills each statement, \
     such as Aurora DSQL or Redshift Serverless";
pub const MAY_BE_MYSQL: &str = "this MySQL connection may be a service that bills each statement, \
     such as TiDB Cloud Serverless";
pub const MAY_BE_MSSQL: &str = "this SQL Server connection may be a service that bills each query, \
     such as Synapse's serverless SQL pool";
pub const MAY_BE_CQL: &str = "this CQL connection may be a service that bills each read, \
     such as Amazon Keyspaces, Astra DB or Cosmos DB";
pub const MAY_BE_MONGODB: &str = "this MongoDB connection may be a service that bills each query, \
     such as Cosmos DB for MongoDB";
pub const MAY_BE_REDIS: &str = "this Redis connection may be a service that bills each command, \
     such as Upstash or ElastiCache Serverless";
pub const MAY_BE_LIBSQL: &str = "this libSQL connection may be a service that bills each query, \
     such as Turso";

/// Why each statement on a connection of a type that a billed service
/// speaks (`maybe`, one of the `MAY_BE_` reasons) costs money, at `host`:
/// the service's own reason where the host is recognised, none where the
/// host is one's own, and `maybe` for any other host.
pub fn may_bill(host: &str, maybe: &'static str) -> Option<Cost> {
    by_host(host)
        .map(Cost::Billed)
        .or_else(|| (!unbilled_host(host)).then_some(Cost::MayBe(maybe)))
}

/// A PostgreSQL connection's cost: Aurora DSQL is known by its host or by
/// its own login, as other services are by their hosts.
pub fn postgres(host: &str, dsql_login: bool) -> Option<Cost> {
    match by_host(host) {
        Some(reason) => Some(Cost::Billed(reason)),
        None if dsql_login => Some(Cost::Billed(AURORA_DSQL)),
        None => may_bill(host, MAY_BE_POSTGRES),
    }
}

/// A PostgreSQL, MySQL or SQL Server connection's cost from its
/// settings: one function each, which both the backend's gate and
/// `status` call, so the two cannot drift apart.
pub fn of_postgres(cfg: &crate::config::Postgres) -> Option<Cost> {
    postgres(&cfg.host, cfg.auth == crate::config::PostgresAuth::Dsql)
}

pub fn of_mysql(cfg: &crate::config::Mysql) -> Option<Cost> {
    may_bill(&cfg.host, MAY_BE_MYSQL)
}

pub fn of_mssql(cfg: &crate::config::Mssql) -> Option<Cost> {
    may_bill(&cfg.host, MAY_BE_MSSQL)
}

/// A Redis connection's cost: one the person marked `serverless = on` is
/// ElastiCache Serverless, whatever its host.
pub fn redis(host: &str, serverless: bool) -> Option<Cost> {
    if serverless {
        Some(Cost::Billed(ELASTICACHE_SERVERLESS))
    } else {
        may_bill(host, MAY_BE_REDIS)
    }
}

/// A MongoDB connection's cost, by the first of its seeds that says one.
pub fn mongodb<'a>(seeds: impl IntoIterator<Item = &'a str>) -> Option<Cost> {
    seeds.into_iter().find_map(|host| may_bill(host, MAY_BE_MONGODB))
}

/// The cost of each statement on a connection as configured, without
/// opening it, for `status`: what its backend's `statement_cost` says once
/// opened, from the same settings.
pub fn of_kind(kind: &crate::config::Kind) -> Option<Cost> {
    use crate::config::{Kind, VectorEngine};
    let billed = |reason| Some(Cost::Billed(reason));
    match kind {
        Kind::Athena(_) => billed(ATHENA),
        Kind::AzureTable(_) => billed(AZURE_TABLE),
        Kind::BigQuery(_) => billed(BIGQUERY),
        Kind::Cosmos(_) => billed(COSMOS),
        Kind::D1(_) => billed(D1),
        Kind::DynamoDb(_) => billed(DYNAMODB),
        Kind::Firebase(_) => billed(FIREBASE),
        Kind::Firestore(_) => billed(FIRESTORE),
        Kind::DuckDb { path } => path
            .to_str()
            .is_some_and(crate::backend::duckdb::is_motherduck_uri)
            .then_some(Cost::Billed(MOTHERDUCK)),
        Kind::Redshift(c) => c.workgroup.is_some().then_some(Cost::Billed(REDSHIFT_SERVERLESS)),
        Kind::Vector(c) => match c.engine {
            VectorEngine::Pinecone => billed(PINECONE),
            VectorEngine::Zilliz => billed(ZILLIZ),
            _ => by_host(&c.host).map(Cost::Billed),
        },
        Kind::Postgres(c) => of_postgres(c),
        Kind::Mysql(c) => of_mysql(c),
        Kind::Mssql(c) => of_mssql(c),
        Kind::Cassandra(c) => may_bill(c.host.trim().trim_start_matches('[').trim_end_matches(']'), MAY_BE_CQL),
        Kind::MongoDb(c) => mongodb(c.seeds.iter().map(|(host, _)| host.as_str())),
        Kind::Redis(c) => redis(&c.host, c.serverless),
        Kind::LibSql(c) => may_bill(&c.host, MAY_BE_LIBSQL),
        _ => None,
    }
}

/// `cost`, a backend's word or `of_kind`'s, as the person's `billed`
/// setting leaves it: `off` takes it away, and `on` makes it, or none, a
/// known cost.
pub fn as_set(billed: crate::config::Billed, cost: Option<Cost>) -> Option<Cost> {
    use crate::config::Billed;
    match (billed, cost) {
        (Billed::Off, _) => None,
        (Billed::On, Some(Cost::Billed(reason))) => Some(Cost::Billed(reason)),
        (Billed::On, _) => Some(Cost::Billed(MARKED)),
        (Billed::Unset, cost) => cost,
    }
}

/// A warning a backend gives of its own accord before a statement that
/// costs money, whatever the person's `billed` setting says: the
/// statement is refused with `Warning::Money`, and an agent needs the
/// spend power and confirmation to go ahead (SAFE-008, IFACE-015).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Warns {
    /// Before every query: CloudWatch Logs Insights bills each one by the
    /// data it scans.
    EveryQuery,
    /// Before a statement that would start a stopped warehouse, or one
    /// whose state cannot be told: Snowflake and Databricks, whose
    /// warehouses bill while they run.
    WarehouseStart,
}

/// What `status` says when only a warehouse starting costs money.
pub const WHEN_A_WAREHOUSE_STARTS: &str = "when a warehouse starts";

/// Every value `status` gives for `billed`, and no other: docs/cli.md,
/// docs/agents.md and the `status` tool's description list exactly these,
/// and tests/docs.rs holds them to it. (SAFE-008, IFACE-024)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BilledStatus {
    /// Every statement is asked for as costing money.
    Yes,
    /// Only a statement that would start a warehouse is.
    WhenAWarehouseStarts,
    /// A type a billed service speaks, on a host gridpnt does not
    /// recognise: only an agent is stopped for it.
    Unknown,
    /// Nothing is.
    No,
}

impl BilledStatus {
    /// The whole list, in the order the docs give it.
    pub const ALL: [BilledStatus; 4] = [
        BilledStatus::Yes,
        BilledStatus::WhenAWarehouseStarts,
        BilledStatus::Unknown,
        BilledStatus::No,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            BilledStatus::Yes => "yes",
            BilledStatus::WhenAWarehouseStarts => WHEN_A_WAREHOUSE_STARTS,
            BilledStatus::Unknown => "unknown",
            BilledStatus::No => "no",
        }
    }
}

/// The warning a connection's backend gives of its own accord, from its
/// type, without opening it: what its `Backend::warns_of_cost` says once
/// opened.
pub fn warns_of_kind(kind: &crate::config::Kind) -> Option<Warns> {
    use crate::config::Kind;
    match kind {
        Kind::CloudWatchLogs(_) => Some(Warns::EveryQuery),
        Kind::Snowflake(_) | Kind::Databricks(_) => Some(Warns::WarehouseStart),
        _ => None,
    }
}

/// What `status` says of a connection's billing, as the gate will act on
/// it: `yes` where every statement is asked for as costing money (a
/// service known to bill each one, one marked `billed = on`, or a backend
/// that warns before every query), `when a warehouse starts` where only a
/// statement that would start one is, `unknown` for a type a billed
/// service speaks on a host gridpnt does not recognise, which only an
/// agent is stopped for, and `no` where nothing is. `cost` is as the
/// person's `billed` setting leaves it (`as_set`); a backend's own warning
/// stands whatever that setting says. (SAFE-008)
pub fn word(cost: Option<Cost>, warns: Option<Warns>) -> &'static str {
    let status = match (cost, warns) {
        (Some(Cost::Billed(_)), _) | (_, Some(Warns::EveryQuery)) => BilledStatus::Yes,
        (_, Some(Warns::WarehouseStart)) => BilledStatus::WhenAWarehouseStarts,
        (Some(Cost::MayBe(_)), None) => BilledStatus::Unknown,
        (None, None) => BilledStatus::No,
    };
    status.as_str()
}

/// What `gridpnt status` says of a connection as configured, without
/// opening it; `AgentSession::status` says the same from the opened
/// backend, and a test holds the two together.
pub fn status_word(billed: crate::config::Billed, kind: &crate::config::Kind) -> &'static str {
    word(as_set(billed, of_kind(kind)), warns_of_kind(kind))
}

/// Whether `url` (a URL, a bare host or a socket path) plainly reaches no
/// billed service: a Unix socket or named pipe, this machine, a private,
/// link-local or unique-local address, a name with no dot in it (a
/// container's or a local network's), or a name under `.localhost`,
/// `.local`, `.internal` or `.svc`, which only a local network resolves.
pub fn unbilled_host(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return true;
    }
    let host = host_of(trimmed);
    // A SQL Server named instance, `host\instance`.
    let host = host.split('\\').next().unwrap_or(&host);
    if host.is_empty() || host == "localhost" || host == "." {
        return true;
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
            std::net::IpAddr::V6(ip) => {
                let first = ip.segments()[0];
                ip.is_loopback() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
            }
        };
    }
    !host.contains('.')
        || [".localhost", ".local", ".internal", ".svc"]
            .iter()
            .any(|suffix| host.ends_with(suffix))
}

/// The reason for a service recognised by the host name in `url` (a URL or
/// a bare host), where its host alone says the service bills per statement.
/// `None` for any other host, a self-hosted server or a test server among
/// them.
pub fn by_host(url: &str) -> Option<&'static str> {
    let host = host_of(url);
    let ends = |suffix: &str| host.ends_with(suffix);
    if ends(".turso.io") {
        Some(TURSO)
    } else if ends(".on.aws") && host.contains(".dsql.") {
        Some(AURORA_DSQL)
    } else if ends("-ondemand.sql.azuresynapse.net") {
        Some(SYNAPSE_SERVERLESS)
    } else if (ends(".amazonaws.com") || ends(".api.aws"))
        && host
            .split('.')
            .any(|label| label == "cassandra" || label == "cassandra-fips")
    {
        // `cassandra.<region>.amazonaws.com`, its FIPS and dual-stack
        // names, and a VPC endpoint's `vpce-<id>.cassandra.<region>...`.
        Some(KEYSPACES)
    } else if ends(".cassandra.cosmos.azure.com") || ends(".mongo.cosmos.azure.com") {
        // Cosmos DB's Cassandra and MongoDB (request unit) APIs; its
        // vCore MongoDB clusters (`mongocluster`) bill by the hour.
        Some(COSMOS)
    } else if ends(".redshift-serverless.amazonaws.com") {
        Some(REDSHIFT_SERVERLESS)
    } else if ends(".astra.datastax.com") {
        // Its Data API (`apps.astra`) and its CQL proxy (`db.astra`).
        Some(ASTRA)
    } else if host == "api.trychroma.com" {
        Some(CHROMA_CLOUD)
    } else if ends(".cache.amazonaws.com") && host.contains(".serverless.") {
        // `<name>-<id>.serverless.<region>.cache.amazonaws.com`; a
        // cluster's nodes, billed by the hour, have no `serverless` part.
        Some(ELASTICACHE_SERVERLESS)
    } else if ends(".upstash.io") {
        Some(UPSTASH)
    } else {
        None
    }
}

/// The host in `url`, lower case: what follows any `scheme://` and comes
/// before any port, path or query.
fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    // The authority ends at the path, query or fragment; any user name
    // before an `@` in it is not the host.
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let host = if let Some(bracketed) = host.strip_prefix('[') {
        // `[IPv6]:port`.
        bracketed.split(']').next().unwrap_or(bracketed)
    } else if host.matches(':').count() > 1 {
        // A bare IPv6 address has no port.
        host
    } else {
        &host[..host.find(':').unwrap_or(host.len())]
    };
    host.trim_end_matches('.').to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The backend a connection's definition makes, without reaching any
    /// server: the PostgreSQL, MySQL and SQL Server backends over a socket
    /// that goes nowhere, the HTTP ones at a loopback port nothing answers.
    fn unconnected(kind: &crate::config::Kind) -> Box<dyn crate::backend::Backend> {
        use crate::backend::cloud_auth::AwsCredentials;
        use crate::backend::{cloudwatchlogs, databricks, snowflake};
        use crate::config::Kind;
        let nowhere = "http://127.0.0.1:9".to_string();
        match kind {
            Kind::Postgres(c) => Box::new(crate::backend::postgres::Postgres::unconnected("t".into(), c)),
            Kind::Mysql(c) => Box::new(crate::backend::mysql::Mysql::unconnected("t".into(), c)),
            Kind::Mssql(c) => Box::new(crate::backend::mssql::Mssql::unconnected("t".into(), c)),
            Kind::Cassandra(c) => Box::new(crate::backend::cassandra::Cassandra::from_config("t".into(), c).unwrap()),
            Kind::MongoDb(c) => Box::new(crate::backend::mongodb::MongoDb::from_config("t".into(), c).unwrap()),
            Kind::Redis(c) => Box::new(crate::backend::redis::Redis::from_config("t".into(), c)),
            Kind::LibSql(c) => Box::new(crate::backend::libsql::LibSql::new(
                "t".into(),
                crate::backend::libsql::Credentials::from_config(c).unwrap(),
                &[],
            )),
            Kind::Vector(c) => Box::new(crate::backend::vector::VectorStore::from_config("t".into(), c).unwrap()),
            Kind::Snowflake(c) => Box::new(snowflake::Snowflake::new(
                "t".into(),
                snowflake::auth::Credentials {
                    tls: Default::default(),
                    host: nowhere,
                    source: snowflake::auth::TokenSource::Pat("test-only".into()),
                    warehouse: c.warehouse.clone(),
                    role: None,
                    database: None,
                    schema: None,
                },
                &c.pins,
            )),
            Kind::Databricks(c) => Box::new(databricks::Databricks::new(
                "t".into(),
                databricks::auth::Credentials {
                    tls: Default::default(),
                    host: nowhere,
                    source: databricks::auth::TokenSource::Fixed("test-only".into()),
                },
                c.warehouse.clone(),
                &c.pins,
            )),
            Kind::CloudWatchLogs(c) => Box::new(cloudwatchlogs::CloudWatchLogs::new(
                "t".into(),
                cloudwatchlogs::Credentials {
                    tls: Default::default(),
                    base_url: nowhere,
                    region: "us-east-1".into(),
                    aws: AwsCredentials {
                        access_key_id: "AKIDEXAMPLE".into(),
                        secret_access_key: "test-only".into(),
                        session_token: None,
                    },
                    trust_server_certificate: false,
                },
                &["app".into()],
                &c.pins,
            )),
            other => panic!("no backend for {other:?}"),
        }
    }

    /// The session the gate runs in, over the backend `kind` makes, with
    /// the connection's `billed` setting: every MCP tool and command goes
    /// through it.
    fn gate(kind: &crate::config::Kind, billed: crate::config::Billed) -> crate::privacy::AgentSession {
        crate::privacy::AgentSession::with_cache(
            unconnected(kind),
            "t".into(),
            None,
            crate::config::AgentPolicy::default(),
            crate::cache::CatalogCache::default(),
            crate::audit::AuditLog::disabled(),
        )
        .with_billed(billed)
    }

    /// What `gridpnt status` says of a connection, from its definition
    /// alone, and what the session the gate runs in says of the backend
    /// built from the same definition, must agree: for every type that
    /// may bill, on a recognised, an unrecognised and a private host, with
    /// `billed` unset, on and off. Snowflake and Databricks warn before
    /// starting a warehouse, and CloudWatch Logs Insights before every
    /// query, whatever `billed` says. (SAFE-008)
    #[test]
    fn status_and_the_gate_agree_on_every_billable_type_and_host() {
        use crate::config::{connection, parse_ini};
        let cases: &[(&str, &[&str])] = &[
            (
                "type = postgres\ndatabase = d",
                &[
                    "abc.dsql.us-east-1.on.aws",
                    "wg.123.us-east-1.redshift-serverless.amazonaws.com",
                    "db.example.com",
                    "10.0.0.5",
                    "localhost",
                ],
            ),
            (
                "type = mysql\ndatabase = d",
                &["x.upstash.io", "db.example.com", "192.168.1.9", "localhost"],
            ),
            (
                "type = mssql\ndatabase = d",
                &[
                    "ws-ondemand.sql.azuresynapse.net",
                    "db.example.com",
                    "172.16.0.2",
                    "localhost",
                ],
            ),
            (
                "type = cassandra",
                &[
                    "cassandra.us-east-1.amazonaws.com",
                    "acct.cassandra.cosmos.azure.com",
                    "db.example.com",
                    "10.1.2.3",
                    "localhost",
                ],
            ),
            (
                "type = mongodb",
                &["acct.mongo.cosmos.azure.com", "db.example.com", "10.1.2.3", "localhost"],
            ),
            (
                "type = redis",
                &[
                    "x.upstash.io",
                    "c-1.serverless.use1.cache.amazonaws.com",
                    "cache.example.com",
                    "10.1.2.3",
                    "localhost",
                ],
            ),
            (
                "type = libsql",
                &["mydb-org.turso.io", "db.example.com", "10.1.2.3", "localhost"],
            ),
            (
                "type = chroma",
                &["api.trychroma.com", "db.example.com", "10.1.2.3", "localhost"],
            ),
            (
                "type = snowflake\nwarehouse = WH",
                &["acct.snowflakecomputing.com", "10.1.2.3"],
            ),
            (
                "type = databricks\nwarehouse = wh1",
                &["adb-1.azuredatabricks.net", "10.1.2.3"],
            ),
            (
                "type = cloudwatchlogs\nregion = us-east-1",
                &["https://logs.us-east-1.amazonaws.com", "http://127.0.0.1:4566"],
            ),
        ];
        let mut seen = std::collections::BTreeSet::new();
        for (settings, hosts) in cases {
            for host in *hosts {
                for billed in ["", "billed = on\n", "billed = off\n"] {
                    let text = format!("[t]\n{settings}\nhost = {host}\n{billed}");
                    let section = parse_ini(&text).remove(0);
                    let conn = connection(&section).unwrap_or_else(|e| panic!("{text}: {e}"));
                    let at_the_gate = gate(&conn.kind, conn.billed).status()["billed"].clone();
                    let word = status_word(conn.billed, &conn.kind);
                    assert_eq!(
                        serde_json::json!(word),
                        at_the_gate,
                        "status and the gate differ for\n{text}"
                    );
                    seen.insert(word);
                }
            }
        }
        // Every value status can give is among the cases, `when a
        // warehouse starts` included.
        for status in BilledStatus::ALL {
            assert!(seen.contains(status.as_str()), "no case gives `{}`", status.as_str());
        }
    }

    /// Whatever the cost and the backend's own warning, `status` says one
    /// of the listed values. (SAFE-008)
    #[test]
    fn every_billed_word_is_a_listed_value() {
        let listed: Vec<&str> = BilledStatus::ALL.iter().map(|s| s.as_str()).collect();
        for cost in [None, Some(Cost::Billed(MARKED)), Some(Cost::MayBe(MAY_BE_POSTGRES))] {
            for warns in [None, Some(Warns::EveryQuery), Some(Warns::WarehouseStart)] {
                let said = word(cost, warns);
                assert!(listed.contains(&said), "{cost:?} {warns:?} says {said}");
            }
        }
    }

    /// CloudWatch Logs Insights bills every query, `billed = off` or not:
    /// the gate refuses an agent without the spend power before anything
    /// is sent, which is why `status` says `yes` for it.
    #[test]
    fn cloudwatch_logs_is_gated_whatever_billed_says() {
        use crate::config::{connection, parse_ini};
        for billed in ["", "billed = off\n"] {
            let text = format!("[t]\ntype = cloudwatchlogs\nregion = us-east-1\n{billed}");
            let conn = connection(&parse_ini(&text).remove(0)).unwrap();
            assert_eq!(status_word(conn.billed, &conn.kind), "yes", "{text}");
            let refused = gate(&conn.kind, conn.billed).run_query("fields @message").unwrap_err();
            assert!(refused.as_str().contains("--allow-spend"), "{text}: {refused}");
        }
    }

    #[test]
    fn hosts_that_bill_each_statement_are_known_by_name() {
        for (url, reason) in [
            ("https://mydb-org.turso.io", TURSO),
            ("libsql://MyDB-org.Turso.io:443/", TURSO),
            ("abc123.dsql.us-east-1.on.aws", AURORA_DSQL),
            ("ws-ondemand.sql.azuresynapse.net", SYNAPSE_SERVERLESS),
            ("cassandra.eu-west-1.amazonaws.com", KEYSPACES),
            ("https://id-region.apps.astra.datastax.com", ASTRA),
            ("https://api.trychroma.com", CHROMA_CLOUD),
            (
                "my-cache-abc123.serverless.use1.cache.amazonaws.com",
                ELASTICACHE_SERVERLESS,
            ),
            (
                "rediss://My-Cache-x.Serverless.eu-west-1.cache.amazonaws.com:6379",
                ELASTICACHE_SERVERLESS,
            ),
            ("rediss://default@eager-fox-12345.upstash.io:6379", UPSTASH),
            ("eu1-eager-fox-12345.upstash.io", UPSTASH),
            // Keyspaces' FIPS, dual-stack and VPC endpoints.
            ("cassandra-fips.us-east-1.amazonaws.com", KEYSPACES),
            ("cassandra.us-east-1.api.aws", KEYSPACES),
            ("vpce-0abc-def.cassandra.us-east-1.vpce.amazonaws.com", KEYSPACES),
            // Cosmos DB's Cassandra and MongoDB APIs bill request units.
            ("acct.cassandra.cosmos.azure.com", COSMOS),
            ("acct.mongo.cosmos.azure.com", COSMOS),
            // Redshift Serverless reached as PostgreSQL.
            (
                "wg.123456789012.eu-west-1.redshift-serverless.amazonaws.com",
                REDSHIFT_SERVERLESS,
            ),
            // Astra's CQL proxy.
            ("0123abcd-us-east1.db.astra.datastax.com", ASTRA),
        ] {
            assert_eq!(by_host(url), Some(reason), "{url}");
        }
        for url in [
            "http://127.0.0.1:8080",
            "https://turso.io.example.com",
            "ws.sql.azuresynapse.net",
            "db.example.on.aws",
            "redshift.eu-west-1.amazonaws.com",
            "https://chroma.example.com",
            "https://user@evil.example/?x=.turso.io",
            "https://evil.example/a@b.turso.io",
            // A cluster of nodes bills by the hour, whatever it is sent.
            "my-cluster.abc123.ng.0001.use1.cache.amazonaws.com",
            "clustercfg.my-cluster.abc123.use1.cache.amazonaws.com",
            "serverless.example.com",
            "upstash.io.example.com",
            "redis://user@evil.example/?x=.upstash.io",
        ] {
            assert_eq!(by_host(url), None, "{url}");
        }
    }

    #[test]
    fn a_type_a_billed_service_speaks_is_billed_unless_its_host_is_ones_own() {
        for host in [
            "",
            "/var/run/postgresql",
            "localhost",
            "LOCALHOST:5432",
            "127.0.0.1",
            "[::1]:6379",
            "::1",
            "10.0.0.5",
            "172.16.4.2",
            "192.168.1.20:9042",
            "169.254.1.1",
            "[fd00::1]",
            "fe80::1",
            "db",
            "redis:6379",
            "db.localhost",
            "nas.local",
            "ip-10-0-0-5.ec2.internal",
            "pg.default.svc",
            "host.docker.internal",
            "libsql://127.0.0.1:8080",
            "http://localhost:8080/",
            r"SQLHOST\SQLEXPRESS",
            r".\SQLEXPRESS",
        ] {
            assert!(unbilled_host(host), "{host}");
            assert_eq!(may_bill(host, MAY_BE_REDIS), None, "{host}");
        }
        for host in [
            "db.example.com",
            "8.8.8.8",
            "2001:db8::1",
            "[2001:db8::1]:5432",
            "172.32.0.1",
            "https://db.example.com",
            "localhost.example.com",
            "evil.example/x.local",
        ] {
            assert!(!unbilled_host(host), "{host}");
            assert_eq!(may_bill(host, MAY_BE_REDIS), Some(Cost::MayBe(MAY_BE_REDIS)), "{host}");
        }
        // A recognised service gives its own reason.
        assert_eq!(may_bill("a.upstash.io", MAY_BE_REDIS), Some(Cost::Billed(UPSTASH)));
        assert_eq!(
            may_bill("wg.1.us-east-1.redshift-serverless.amazonaws.com", MAY_BE_POSTGRES),
            Some(Cost::Billed(REDSHIFT_SERVERLESS))
        );
    }
}
