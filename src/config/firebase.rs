//! Connection settings for a Firebase Realtime Database. (DB-051)
//!
//! ```ini
//! [app]
//! type = firebase
//! database = my-project-default-rtdb   ; the database's name
//! region = europe-west1                ; optional: for one outside us-central1
//! credentials_file = ~/keys/rtdb-viewer.json   ; optional
//! pin = users, chats/public            ; optional paths to list
//! ; host = https://my-db.europe-west1.firebasedatabase.app, or localhost:9000
//! ;        (or FIREBASE_DATABASE_EMULATOR_HOST) for the emulator
//! ```
//!
//! Credentials never live here: a service-account or ADC file,
//! `FIREBASE_DATABASE_TOKEN`, `GOOGLE_OAUTH_ACCESS_TOKEN`, or `gcloud`. A
//! legacy database secret is a secret too.

use std::path::PathBuf;

use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Firebase {
    /// The database's name, such as `my-project-default-rtdb`.
    pub database: Option<String>,
    /// The database's region, when not `us-central1`.
    pub region: Option<String>,
    /// The database's URL, or the emulator's address.
    pub host: Option<String>,
    /// Path to a service-account or ADC JSON file (never inline keys).
    pub credentials_file: Option<PathBuf>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Paths to list instead of the root's keys.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if [
        "secret",
        "auth",
        "database_secret",
        "token",
        "access_token",
        "private_key",
        "key",
        "password",
    ]
    .iter()
    .any(|key| setting(key).is_some())
    {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use credentials_file, FIREBASE_DATABASE_TOKEN or GOOGLE_APPLICATION_CREDENTIALS"
        ));
    }
    let database = setting("database");
    let region = setting("region");
    let host = setting("host");
    if let Some(database) = &database {
        check_label("database", database).map_err(|e| format!("connection [{name}]: {e}"))?;
    }
    if let Some(region) = &region {
        check_label("region", region).map_err(|e| format!("connection [{name}]: {e}"))?;
    }
    if database.is_none() && host.is_none() {
        return Err(format!(
            "connection [{name}] needs `database = <name>` (such as my-project-default-rtdb) or `host = <database URL>`"
        ));
    }
    Ok(Kind::Firebase(Firebase {
        database,
        region,
        host,
        credentials_file: setting("credentials_file").map(PathBuf::from),
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}

/// A database name or a region: lowercase letters, digits and `-`, since
/// it becomes part of a host name.
fn check_label(what: &str, value: &str) -> Result<(), String> {
    let valid = !value.is_empty()
        && value.len() <= 63
        && !value.starts_with('-')
        && !value.ends_with('-')
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if valid {
        Ok(())
    } else {
        Err(format!(
            "`{value}` is not a {what} name (lowercase letters, digits and `-`)"
        ))
    }
}
