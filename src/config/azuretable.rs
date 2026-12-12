//! Connection settings for Azure Table Storage, and Azure Cosmos DB for
//! Table, which speaks the same REST protocol. (DB-052)
//!
//! ```ini
//! [tables]
//! type = azuretable
//! account = mystorage        ; means https://mystorage.table.core.windows.net
//! ; host = https://myaccount.table.cosmos.azure.com   ; Cosmos DB for Table
//! ; host = http://127.0.0.1:10002/devstoreaccount1    ; Azurite
//! table = people             ; optional: for queries that name none
//! pin = people, orders       ; optional tables to list
//! ```
//!
//! Secrets never live here: a SAS token from `AZURE_TABLE_SAS`, a bearer
//! token from `AZURE_TABLE_TOKEN`, or a Microsoft Entra token from `az`.

use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AzureTable {
    /// The table endpoint: `host`, or the storage `account`'s public one.
    pub host: String,
    /// The table for queries that name none.
    pub table: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Tables to list instead of every table.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    let secrets = [
        "sas",
        "sas_token",
        "key",
        "account_key",
        "accountkey",
        "connection_string",
        "token",
        "password",
    ];
    if secrets.iter().any(|key| setting(key).is_some()) {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use AZURE_TABLE_SAS, AZURE_TABLE_TOKEN or `az login`"
        ));
    }
    let host = match (setting("host"), setting("account")) {
        (Some(host), None) => host,
        (None, Some(account)) => {
            // Storage account names are 3 to 24 lower-case letters and digits.
            let valid = (3..=24).contains(&account.len())
                && account.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
            if !valid {
                return Err(format!(
                    "connection [{name}] has an invalid `account` (3 to 24 lower-case letters and digits)"
                ));
            }
            format!("https://{account}.table.core.windows.net")
        }
        (Some(_), Some(_)) => {
            return Err(format!("connection [{name}] sets both `host` and `account`; keep one"));
        }
        (None, None) => {
            return Err(format!(
                "connection [{name}] needs `account = <storage account>` or `host = <table endpoint URL>`"
            ));
        }
    };
    let table = setting("table");
    if let Some(table) = &table {
        crate::guard::azuretable::check_table(table).map_err(|e| format!("connection [{name}]: {e}"))?;
    }
    Ok(Kind::AzureTable(AzureTable {
        host,
        table,
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}
