//! The services that bill each statement gridpnt sends them, by what it
//! reads or scans, and why. A backend for one of them returns its reason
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
    } else if host.starts_with("cassandra.") && ends(".amazonaws.com") {
        Some(KEYSPACES)
    } else if ends(".apps.astra.datastax.com") {
        Some(ASTRA)
    } else if host == "api.trychroma.com" {
        Some(CHROMA_CLOUD)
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
    let host = &host[..host.find(':').unwrap_or(host.len())];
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
        ] {
            assert_eq!(by_host(url), None, "{url}");
        }
    }
}
