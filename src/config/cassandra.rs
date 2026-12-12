//! Connection settings for Cassandra and ScyllaDB. (DB-020)
//!
//! ```ini
//! [shop]
//! type = cassandra          ; or scylladb
//! host = 10.0.0.5           ; port 9042 unless `port =` says otherwise
//! user = reader             ; the password comes from CASSANDRA_PASSWORD
//! keyspace = shop           ; optional: unqualified table names resolve here
//! pin = shop, sales.orders
//! ```
//!
//! Amazon Keyspaces signs in with SigV4 instead: `auth = sigv4`, with
//! `region` and `profile` as the AWS backends take them, and the
//! credentials from the AWS environment. (DB-041)
//!
//! The password never lives here. Plain TCP goes only to this machine unless
//! `sslmode = disable`; anything else uses TLS, as the HTTP backends do.

use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

/// The two speak the same protocol; the flavour only names the environment
/// variables and the messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CqlFlavor {
    Cassandra,
    ScyllaDb,
    /// YugabyteDB's Cassandra-compatible API. (DB-036)
    Ycql,
}

impl CqlFlavor {
    pub fn name(self) -> &'static str {
        match self {
            CqlFlavor::Cassandra => "Cassandra",
            CqlFlavor::ScyllaDb => "ScyllaDB",
            CqlFlavor::Ycql => "YugabyteDB YCQL",
        }
    }

    /// The start of this database's environment variable names.
    pub fn env_prefix(self) -> &'static str {
        match self {
            CqlFlavor::Cassandra => "CASSANDRA",
            CqlFlavor::ScyllaDb => "SCYLLA",
            CqlFlavor::Ycql => "YCQL",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cassandra {
    pub flavor: CqlFlavor,
    pub host: String,
    pub port: u16,
    pub user: Option<String>,
    /// Used for unqualified table names (gridpnt sends `USE` for it).
    pub keyspace: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    pub tls: TlsTrust,
    /// `keyspace` or `keyspace.table` names to list instead of everything.
    pub pins: Vec<String>,
    /// Sign in to Amazon Keyspaces with SigV4 (`auth = sigv4`) instead of a
    /// password. (DB-041)
    pub aws: Option<CqlAws>,
}

/// Where a Keyspaces SigV4 login finds its AWS credentials and region; the
/// credentials themselves come from the AWS environment, never this file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CqlAws {
    pub region: Option<String>,
    pub profile: Option<String>,
}

pub(super) fn connection(section: &Section, flavor: CqlFlavor) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if setting("password").is_some() || setting("token").is_some() {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use {}_PASSWORD",
            flavor.env_prefix()
        ));
    }
    let host = setting("host").ok_or_else(|| format!("connection [{name}] needs `host = ...`"))?;
    let port = match setting("port") {
        Some(raw) => raw
            .parse::<u16>()
            .map_err(|_| format!("connection [{name}] has invalid `port` value `{raw}`"))?,
        None => 9042,
    };
    let aws = match setting("auth").map(|a| a.to_ascii_lowercase()).as_deref() {
        None | Some("password") => None,
        Some("sigv4" | "aws" | "iam" | "keyspaces") => Some(CqlAws {
            region: setting("region"),
            profile: setting("profile"),
        }),
        Some(other) => {
            return Err(format!(
                "connection [{name}] has invalid `auth` value `{other}` (use `password` or `sigv4`)"
            ));
        }
    };
    Ok(Kind::Cassandra(Cassandra {
        flavor,
        host,
        port,
        user: setting("user"),
        keyspace: setting("keyspace"),
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
        aws,
    }))
}
