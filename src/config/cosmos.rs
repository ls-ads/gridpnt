//! Connection settings for Azure Cosmos DB for NoSQL. (DB-023)
//!
//! ```ini
//! [orders]
//! type = cosmos                ; or cosmosdb
//! host = https://myaccount.documents.azure.com:443/
//! database = shop              ; optional: the one database the catalog shows
//! container = orders           ; optional: where a query with no container line runs
//! pin = shop.orders            ; optional database or database.container pins
//! ```
//!
//! Credentials never live here: an account key comes from `COSMOS_KEY`
//! (preferably one of the account's read-only keys), or else gridpnt borrows
//! a Microsoft Entra ID token from the Azure CLI. (SAFE-009)

use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode, secret_key};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cosmos {
    /// The account endpoint (`https://<account>.documents.azure.com:443/`),
    /// a host name, or the local emulator (`localhost`, port 8081).
    pub host: String,
    pub port: Option<u16>,
    /// When set, the catalog shows only this database and never lists the
    /// account's databases; a container line naming only a container means
    /// a container in it.
    pub database: Option<String>,
    /// Where a query runs when it does not start with a container line.
    /// Needs `database`.
    pub container: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// `database` or `database.container` names to list instead of all.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    if section
        .entries
        .iter()
        .any(|(key, value)| !value.is_empty() && holds_secret(key))
    {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; export COSMOS_KEY (an account key) or sign in with `az login`"
        ));
    }
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    let host = setting("host").ok_or_else(|| format!("connection [{name}] needs `host = ...`"))?;
    let port = match setting("port") {
        Some(raw) => Some(
            raw.parse::<u16>()
                .ok()
                .filter(|port| *port != 0)
                .ok_or_else(|| format!("connection [{name}] has invalid `port` value `{raw}`"))?,
        ),
        None => None,
    };
    let database = setting("database");
    let container = setting("container");
    for (key, value) in [("database", &database), ("container", &container)] {
        if let Some(value) = value
            && let Err(reason) = check_name(value)
        {
            return Err(format!("connection [{name}] has invalid `{key}`: {reason}"));
        }
    }
    if container.is_some() && database.is_none() {
        return Err(format!(
            "connection [{name}] sets `container` without `database`; name the database it is in"
        ));
    }
    Ok(Kind::Cosmos(Cosmos {
        host,
        port,
        database,
        container,
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}

/// Settings that would hold an account key, a token or a connection string
/// (which carries `AccountKey=`), in any spelling.
fn holds_secret(key: &str) -> bool {
    let key = key.to_ascii_lowercase().replace('-', "_");
    secret_key(&key)
        || key.ends_with("key")
        || matches!(
            key.as_str(),
            "connection_string" | "connectionstring" | "conn_str" | "bearer"
        )
}

/// A database or container id as Cosmos DB allows it: not empty, at most 255
/// characters, no `/`, `\`, `?` or `#`, no control characters, and no
/// trailing space. (gridpnt separates a database from a container with `/`,
/// which is why that character can never be part of a name.)
pub fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("the name is empty".into());
    }
    if name.chars().count() > 255 {
        return Err("Cosmos DB names have at most 255 characters".into());
    }
    if name
        .chars()
        .any(|c| matches!(c, '/' | '\\' | '?' | '#') || c.is_control())
    {
        return Err("Cosmos DB names cannot contain `/`, `\\`, `?`, `#` or control characters".into());
    }
    if name.ends_with(' ') {
        return Err("Cosmos DB names cannot end with a space".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_cosmos_rules() {
        assert!(check_name("orders-v2.archive").is_ok());
        assert!(check_name("Ünïcode name").is_ok());
        for bad in ["", "a/b", "a\\b", "a?b", "a#b", "a\nb", "trailing "] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
        assert!(check_name(&"x".repeat(256)).is_err());
    }

    #[test]
    fn key_settings_are_secrets() {
        for key in [
            "key",
            "master_key",
            "account-key",
            "accountkey",
            "COSMOS_KEY",
            "primary_key",
            "token",
            "password",
            "connection_string",
            "connectionString",
        ] {
            assert!(holds_secret(key), "{key}");
        }
        for key in [
            "host",
            "database",
            "container",
            "pin",
            "sslmode",
            "trust_server_certificate",
        ] {
            assert!(!holds_secret(key), "{key}");
        }
    }
}
