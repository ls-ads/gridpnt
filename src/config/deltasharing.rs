//! Connection settings for a Delta Sharing share, read through DuckDB.
//! (DB-048)
//!
//! ```ini
//! [shared]
//! type = deltasharing
//! profile = ~/.delta-sharing/sales.share   ; a recipient's profile file
//! share = sales                            ; the share to read
//! ```
//!
//! The profile file is the credential file a provider gives a recipient:
//! its `endpoint` and `bearerToken` stay there and are read when
//! connecting. Without one, `endpoint = https://...` and the token from
//! `DELTA_SHARING_TOKEN`. (SAFE-009)

use std::path::PathBuf;

use super::{Kind, Section, SslMode, TlsTrust, expand_home, parse_sslmode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeltaSharing {
    /// A recipient's profile file, holding the endpoint and the token.
    pub profile: Option<PathBuf>,
    /// The sharing server, when there is no profile file.
    pub endpoint: Option<String>,
    /// The share to read.
    pub share: String,
    pub sslmode: Option<SslMode>,
    /// The CA file and server name to check the sharing server against. (DB-039)
    pub tls: TlsTrust,
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if ["token", "bearer_token", "bearertoken", "password"]
        .iter()
        .any(|key| setting(key).is_some())
    {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use a profile file or DELTA_SHARING_TOKEN"
        ));
    }
    let profile = setting("profile").map(|p| expand_home(&p));
    let endpoint = setting("endpoint");
    if profile.is_none() == endpoint.is_none() {
        return Err(format!(
            "connection [{name}] needs either `profile = <file.share>` or `endpoint = https://...`"
        ));
    }
    Ok(Kind::DeltaSharing(DeltaSharing {
        profile,
        endpoint,
        share: setting("share").ok_or_else(|| format!("connection [{name}] needs `share = <name>`"))?,
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        tls: super::tls_trust(section)?,
    }))
}
