//! Connection settings for one Google Sheets spreadsheet. (DB-049)
//!
//! ```ini
//! [budget]
//! type = sheets
//! spreadsheet = 1BxiMVs0XRA5nFMdKvBdBZjgmUUqptlbs74OgvE2upms  ; from the sheet's URL
//! header = on                 ; optional: `off` names columns A, B, C ...
//! credentials_file = ~/keys/sheets-reader.json   ; optional
//! pin = Budget, Actuals       ; optional sheet names to list
//! ```
//!
//! Credentials never live here: a service-account or ADC file
//! (`credentials_file`, `GOOGLE_APPLICATION_CREDENTIALS`), a token in
//! `GOOGLE_OAUTH_ACCESS_TOKEN`, or `gcloud`. An API key is a secret too.

use std::path::PathBuf;

use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sheets {
    /// The spreadsheet's id, the long part of its URL.
    pub spreadsheet: String,
    /// Whether the first row of a range names the columns (the default).
    pub header: bool,
    /// Path to a service-account or ADC JSON file (never inline keys).
    pub credentials_file: Option<PathBuf>,
    /// `https://sheets.googleapis.com` unless set; for a test server.
    pub host: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Sheet names to list instead of all of them.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    super::spanner::refuse_secrets(section)?;
    let spreadsheet = setting("spreadsheet")
        .or_else(|| setting("spreadsheet_id"))
        .ok_or_else(|| format!("connection [{name}] needs `spreadsheet = <id from the sheet's URL>`"))?;
    check_id(&spreadsheet).map_err(|e| format!("connection [{name}]: {e}"))?;
    Ok(Kind::Sheets(Sheets {
        spreadsheet,
        header: optional_bool(section, "header")?.unwrap_or(true),
        credentials_file: setting("credentials_file").map(PathBuf::from),
        host: setting("host"),
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}

/// A spreadsheet id is letters, digits, `-` and `_`, since it becomes part
/// of a URL path.
pub fn check_id(id: &str) -> Result<(), String> {
    let valid =
        !id.is_empty() && id.len() <= 200 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if valid {
        Ok(())
    } else {
        Err(format!(
            "`{id}` is not a spreadsheet id (the part of its URL after /d/)"
        ))
    }
}
