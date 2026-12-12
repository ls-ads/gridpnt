//! Connection settings for Couchbase's query service (SQL++). (DB-034)
//!
//! ```ini
//! [travel]
//! type = couchbase               ; query service: port 8093, or 18093 over TLS
//! host = cb.example.com
//! bucket = travel-sample         ; optional, with `scope`: where names in
//! scope = inventory              ; queries resolve (`SELECT * FROM airline`)
//! user = reader                  ; password from COUCHBASE_PASSWORD
//! ```
//!
//! Secrets never live here; plain HTTP goes only to this machine unless
//! `sslmode = disable`. gridpnt only reads from Couchbase.

use super::druid::port;
use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Couchbase {
    pub host: String,
    pub port: Option<u16>,
    pub bucket: Option<String>,
    pub scope: Option<String>,
    pub user: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Buckets to list instead of all of them.
    pub pins: Vec<String>,
}

impl Couchbase {
    /// `default:<bucket>.<scope>` when both are set.
    pub fn query_context(&self) -> Option<String> {
        let (bucket, scope) = (self.bucket.as_ref()?, self.scope.as_ref()?);
        Some(format!("default:`{bucket}`.`{scope}`"))
    }
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if ["password", "token"].iter().any(|key| setting(key).is_some()) {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use COUCHBASE_PASSWORD"
        ));
    }
    let host = setting("host").ok_or_else(|| format!("connection [{name}] needs `host = ...`"))?;
    let (bucket, scope) = (setting("bucket"), setting("scope"));
    if bucket.is_some() != scope.is_some() {
        return Err(format!(
            "connection [{name}] needs both `bucket` and `scope` to set where names resolve, or neither"
        ));
    }
    // Couchbase allows letters, digits and `_ - % .` in bucket names, and
    // the same less `.` in scope names; a backtick would end the quoting.
    for value in [&bucket, &scope].into_iter().flatten() {
        if value.chars().any(|c| c == '`' || c.is_control()) {
            return Err(format!("connection [{name}] has an invalid bucket or scope name"));
        }
    }
    Ok(Kind::Couchbase(Couchbase {
        host,
        port: port(name, setting("port"))?,
        bucket,
        scope,
        user: setting("user"),
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}
