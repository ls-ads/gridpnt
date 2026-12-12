//! Connection settings for the document stores queried over HTTP: SurrealDB,
//! ArangoDB and CouchDB. (DB-035)
//!
//! ```ini
//! [graph]
//! type = surrealdb               ; SurrealQL; port 8000
//! host = https://surreal.example.com
//! namespace = app
//! database = main
//! user = reader                  ; password from SURREALDB_PASSWORD (or SURREALDB_TOKEN)
//! auth_level = database          ; where the user is defined: root (default), namespace or database
//!
//! [docs]
//! type = arangodb                ; AQL; port 8529
//! host = https://arango.example.com
//! database = shop                ; default _system
//! user = root                    ; password from ARANGO_PASSWORD (or ARANGO_TOKEN)
//!
//! [couch]
//! type = couchdb                 ; Mango (_find); port 5984
//! host = https://couch.example.com
//! database = people              ; optional default database
//! user = admin                   ; password from COUCHDB_PASSWORD
//! ```
//!
//! Secrets never live here; plain HTTP goes only to this machine unless
//! `sslmode = disable`.

use super::druid::port;
use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentStore {
    SurrealDb,
    ArangoDb,
    CouchDb,
}

impl DocumentStore {
    pub fn name(self) -> &'static str {
        match self {
            DocumentStore::SurrealDb => "SurrealDB",
            DocumentStore::ArangoDb => "ArangoDB",
            DocumentStore::CouchDb => "CouchDB",
        }
    }

    pub fn default_port(self) -> u16 {
        match self {
            DocumentStore::SurrealDb => 8000,
            DocumentStore::ArangoDb => 8529,
            DocumentStore::CouchDb => 5984,
        }
    }

    /// The environment variables for a password and a token.
    pub fn variables(self) -> (&'static str, &'static str) {
        match self {
            DocumentStore::SurrealDb => ("SURREALDB_PASSWORD", "SURREALDB_TOKEN"),
            DocumentStore::ArangoDb => ("ARANGO_PASSWORD", "ARANGO_TOKEN"),
            DocumentStore::CouchDb => ("COUCHDB_PASSWORD", "COUCHDB_TOKEN"),
        }
    }
}

/// Where a SurrealDB user is defined, as the SurrealDB CLI's `--auth-level`.
/// A password login must name it; a token carries its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SurrealAuthLevel {
    #[default]
    Root,
    Namespace,
    Database,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Documents {
    pub store: DocumentStore,
    pub host: String,
    pub port: Option<u16>,
    /// SurrealDB only: the namespace queries run in.
    pub namespace: Option<String>,
    /// The database queries run in (SurrealDB and ArangoDB need one; CouchDB's
    /// is a default for finds that name none).
    pub database: Option<String>,
    pub user: Option<String>,
    /// SurrealDB only: where `user` is defined.
    pub auth_level: SurrealAuthLevel,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Table, collection or database names to list instead of all of them.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section, store: DocumentStore) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if ["password", "token", "bearer"].iter().any(|key| setting(key).is_some()) {
        let (password, token) = store.variables();
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use {password} or {token}"
        ));
    }
    let host = setting("host").ok_or_else(|| format!("connection [{name}] needs `host = ...`"))?;
    let namespace = setting("namespace").or_else(|| setting("ns"));
    let mut database = setting("database").or_else(|| setting("db"));
    match store {
        DocumentStore::SurrealDb => {
            if namespace.is_none() || database.is_none() {
                return Err(format!(
                    "connection [{name}] needs `namespace = ...` and `database = ...`"
                ));
            }
        }
        DocumentStore::ArangoDb => {
            database.get_or_insert_with(|| "_system".into());
        }
        DocumentStore::CouchDb => {
            if let Some(db) = &database {
                crate::guard::mango::check_database(db).map_err(|e| format!("connection [{name}]: {e}"))?;
            }
        }
    }
    let auth_level = match setting("auth_level").map(|v| v.to_ascii_lowercase()).as_deref() {
        None | Some("root") => SurrealAuthLevel::Root,
        Some("namespace" | "ns") => SurrealAuthLevel::Namespace,
        Some("database" | "db") => SurrealAuthLevel::Database,
        Some(other) => {
            return Err(format!(
                "connection [{name}] has auth_level = {other}; use root, namespace or database"
            ));
        }
    };
    if auth_level != SurrealAuthLevel::Root && store != DocumentStore::SurrealDb {
        return Err(format!("connection [{name}]: auth_level is a SurrealDB setting"));
    }
    // Namespace and database names become header values and URL segments.
    for value in [&namespace, &database].into_iter().flatten() {
        if value
            .chars()
            .any(|c| c.is_control() || c == '/' && store != DocumentStore::CouchDb)
        {
            return Err(format!("connection [{name}] has an invalid namespace or database name"));
        }
    }
    Ok(Kind::Documents(Documents {
        store,
        host,
        port: port(name, setting("port"))?,
        namespace,
        database,
        user: setting("user"),
        auth_level,
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}
