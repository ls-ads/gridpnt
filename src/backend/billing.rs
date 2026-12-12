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
//! Some services speak a protocol of their own kind's: Amazon Keyspaces,
//! Astra DB and Cosmos DB speak CQL, Upstash and ElastiCache Serverless
//! speak Redis, Turso speaks libSQL, and so on. Their host names change
//! (FIPS, dual-stack and VPC endpoints, custom domains, proxies), so a
//! connection of such a type is taken to be billed unless its host is
//! plainly one's own: this machine, a private address, a name only a local
//! network resolves. The person says otherwise with `billed = off`, which
//! the agent session honours (`AgentSession::with_billed`). See `may_bill`.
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

/// The kinds of connection a billed service speaks, each with gridpnt's
/// own reason, given for a host that is neither recognised nor one's own.
pub const MAY_BE_POSTGRES: &str = "this PostgreSQL connection may be a service that bills each statement, \
     such as Aurora DSQL or Redshift Serverless; if it is not, set `billed = off` on it";
pub const MAY_BE_MYSQL: &str = "this MySQL connection may be a service that bills each statement, \
     such as TiDB Cloud Serverless; if it is not, set `billed = off` on it";
pub const MAY_BE_MSSQL: &str = "this SQL Server connection may be a service that bills each query, \
     such as Synapse's serverless SQL pool; if it is not, set `billed = off` on it";
pub const MAY_BE_CQL: &str = "this CQL connection may be a service that bills each read, \
     such as Amazon Keyspaces, Astra DB or Cosmos DB; if it is not, set `billed = off` on it";
pub const MAY_BE_MONGODB: &str = "this MongoDB connection may be a service that bills each query, \
     such as Cosmos DB for MongoDB; if it is not, set `billed = off` on it";
pub const MAY_BE_REDIS: &str = "this Redis connection may be a service that bills each command, \
     such as Upstash or ElastiCache Serverless; if it is not, set `billed = off` on it";
pub const MAY_BE_LIBSQL: &str = "this libSQL connection may be a service that bills each query, \
     such as Turso; if it is not, set `billed = off` on it";

/// Why each statement on a connection of a type that a billed service
/// speaks (`maybe`, one of the `MAY_BE_` reasons) costs money, at `host`:
/// the service's own reason where the host is recognised, none where the
/// host is one's own, and `maybe` for any other host.
pub fn may_bill(host: &str, maybe: &'static str) -> Option<&'static str> {
    by_host(host).or_else(|| (!unbilled_host(host)).then_some(maybe))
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
            assert_eq!(may_bill(host, MAY_BE_REDIS), Some(MAY_BE_REDIS), "{host}");
        }
        // A recognised service gives its own reason.
        assert_eq!(may_bill("a.upstash.io", MAY_BE_REDIS), Some(UPSTASH));
        assert_eq!(
            may_bill("wg.1.us-east-1.redshift-serverless.amazonaws.com", MAY_BE_POSTGRES),
            Some(REDSHIFT_SERVERLESS)
        );
    }
}
