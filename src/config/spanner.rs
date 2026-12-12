//! Connection settings for Google Cloud Spanner. (DB-025)
//!
//! ```ini
//! [ledger]
//! type = spanner
//! project = my-project            ; optional when the credentials name it
//! instance = main
//! database = ledger
//! pin = accounts, entries         ; optional table names
//! ; host = localhost:9020 (or SPANNER_EMULATOR_HOST) for the emulator
//! ; dialect = postgresql          ; a PostgreSQL-dialect database
//! ```
//!
//! The backend finds a database's dialect itself; `dialect` tells the
//! language server, which reads documents before any connection opens.
//!
//! Credentials never live here: a service-account or ADC file
//! (`credentials_file`, `GOOGLE_APPLICATION_CREDENTIALS`), a token in
//! `GOOGLE_OAUTH_ACCESS_TOKEN`, or `gcloud`.

use std::path::PathBuf;

use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spanner {
    pub project: Option<String>,
    pub instance: String,
    pub database: String,
    /// Path to a service-account or ADC JSON file (never inline keys).
    pub credentials_file: Option<PathBuf>,
    /// `https://spanner.googleapis.com` unless set; a loopback address is the emulator.
    pub host: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Table names to list instead of all of them.
    pub pins: Vec<String>,
    /// The database speaks Spanner's PostgreSQL dialect (`dialect =
    /// postgresql`) rather than GoogleSQL.
    pub postgres: bool,
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    refuse_secrets(section)?;
    let required = |key: &str| setting(key).ok_or_else(|| format!("connection [{name}] needs `{key} = ...`"));
    let postgres = match setting("dialect").map(|v| v.to_ascii_lowercase()).as_deref() {
        None | Some("googlesql" | "google_standard_sql") => false,
        Some("postgresql" | "postgres" | "pg") => true,
        Some(other) => {
            return Err(format!(
                "connection [{name}] has invalid `dialect` value `{other}` (use `googlesql` or `postgresql`)"
            ));
        }
    };
    Ok(Kind::Spanner(Spanner {
        project: setting("project"),
        instance: required("instance")?,
        database: required("database")?,
        credentials_file: setting("credentials_file").map(PathBuf::from),
        host: setting("host"),
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
        postgres,
    }))
}

/// Google credentials are files or tokens borrowed from the system, never
/// settings. (SAFE-009)
pub(super) fn refuse_secrets(section: &Section) -> Result<(), String> {
    let name = &section.name;
    let secret = [
        "private_key",
        "token",
        "access_token",
        "client_secret",
        "password",
        "key",
    ]
    .iter()
    .any(|key| section.get(key).is_some_and(|v| !v.is_empty()));
    if secret {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use credentials_file, GOOGLE_APPLICATION_CREDENTIALS, GOOGLE_OAUTH_ACCESS_TOKEN, or `gcloud auth application-default login`"
        ));
    }
    Ok(())
}
