//! Connection settings for Google Cloud Firestore. (DB-025)
//!
//! ```ini
//! [app]
//! type = firestore
//! project = my-project            ; optional when the credentials name it
//! database = (default)            ; optional
//! pin = users, orders             ; optional collection ids
//! ; host = localhost:8080 (or FIRESTORE_EMULATOR_HOST) for the emulator
//! ```

use std::path::PathBuf;

use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Firestore {
    pub project: Option<String>,
    /// `(default)` unless set.
    pub database: String,
    /// Path to a service-account or ADC JSON file (never inline keys).
    pub credentials_file: Option<PathBuf>,
    /// `https://firestore.googleapis.com` unless set; a loopback address is the emulator.
    pub host: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Collection ids to list instead of all of them.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    super::spanner::refuse_secrets(section)?;
    Ok(Kind::Firestore(Firestore {
        project: setting("project"),
        database: setting("database").unwrap_or_else(|| "(default)".into()),
        credentials_file: setting("credentials_file").map(PathBuf::from),
        host: setting("host"),
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}
