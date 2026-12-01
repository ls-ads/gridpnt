//! Connection settings for lakehouse catalogs read through DuckDB. (DB-048)
//!
//! ```ini
//! [lake]
//! type = ducklake
//! catalog = /data/lake/metadata.ducklake   ; or sqlite:<file>, or postgres:<connection>
//! data_path = s3://bucket/lake/            ; where the data files are, if not beside the catalog
//!
//! [ice]
//! type = iceberg                           ; an Iceberg REST catalog
//! uri = https://catalog.example.com/api/catalog
//! warehouse = analytics
//! client_id = reader                       ; OAuth2; the secret from ICEBERG_CLIENT_SECRET
//! storage = s3://bucket/warehouse/         ; where table files are; nothing else is read
//! namespace = sales                        ; optional: for table names without one
//! ```
//!
//! AWS Glue and S3 Tables take `endpoint_type = glue` or `s3_tables` and a
//! `region`, with credentials from the AWS environment. Secrets never live
//! here: `ICEBERG_CLIENT_SECRET`, `ICEBERG_TOKEN`, `PGPASSWORD` or
//! `~/.pgpass`. (SAFE-009)

use super::{Kind, Section, SslMode, parse_pins, parse_sslmode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuckLake {
    /// The metadata catalog: a DuckDB file, `sqlite:<file>`, or
    /// `postgres:<libpq connection string>`.
    pub catalog: String,
    /// Where the data files are, when not beside a file catalog.
    pub data_path: Option<String>,
    /// The name queries use for the lake (by default the catalog file's).
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IcebergAuth {
    /// A catalog that asks for no credentials.
    None,
    /// OAuth2 client credentials; the secret from `ICEBERG_CLIENT_SECRET`.
    OAuth2 {
        client_id: String,
        /// The token endpoint, if not the catalog's own `/v1/oauth/tokens`.
        server_uri: Option<String>,
        scope: Option<String>,
    },
    /// A bearer token from `ICEBERG_TOKEN`.
    Token,
    /// AWS Glue or S3 Tables, signed with the AWS environment's credentials.
    Aws {
        /// `glue` or `s3_tables`.
        endpoint_type: String,
        region: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Iceberg {
    /// The REST catalog's URL (none for Glue and S3 Tables).
    pub uri: Option<String>,
    /// The warehouse, catalog name, account ID or table bucket ARN.
    pub warehouse: String,
    pub auth: IcebergAuth,
    /// Where table files may be read from: URL prefixes or directories.
    pub storage: Vec<String>,
    /// The namespace for table names written without one.
    pub namespace: Option<String>,
    /// The name queries use for the catalog (by default `iceberg`).
    pub name: Option<String>,
    pub sslmode: Option<SslMode>,
}

/// Names that become SQL identifiers: letters, digits and `_`.
fn plain(name: &str, key: &str, value: &str) -> Result<String, String> {
    let mut chars = value.chars();
    let valid = chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if valid {
        Ok(value.to_string())
    } else {
        Err(format!(
            "connection [{name}] has an invalid `{key}` (letters, digits and `_`)"
        ))
    }
}

fn refuse_secrets(section: &Section, hint: &str) -> Result<(), String> {
    let name = &section.name;
    let set = |key: &str| section.get(key).is_some_and(|v| !v.is_empty());
    if ["password", "token", "client_secret", "secret", "bearer"]
        .iter()
        .any(|key| set(key))
    {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use {hint}"
        ));
    }
    Ok(())
}

pub(super) fn ducklake(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    refuse_secrets(section, "PGPASSWORD or ~/.pgpass")?;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    let catalog = setting("catalog")
        .or_else(|| setting("path"))
        .ok_or_else(|| format!("connection [{name}] needs `catalog = <file.ducklake>` (or sqlite:/postgres:)"))?;
    if let Some(conn) = catalog.strip_prefix("postgres:")
        && conn.to_ascii_lowercase().contains("password")
    {
        return Err(format!(
            "connection [{name}] must not put a password in the catalog; use PGPASSWORD or ~/.pgpass"
        ));
    }
    Ok(Kind::DuckLake(DuckLake {
        catalog,
        data_path: setting("data_path"),
        name: setting("name").map(|n| plain(name, "name", &n)).transpose()?,
    }))
}

pub(super) fn iceberg(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    refuse_secrets(section, "ICEBERG_CLIENT_SECRET or ICEBERG_TOKEN")?;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    let warehouse = setting("warehouse").ok_or_else(|| {
        format!("connection [{name}] needs `warehouse = ...` (the warehouse, account ID or table bucket ARN)")
    })?;
    let endpoint_type = setting("endpoint_type").map(|t| t.to_ascii_lowercase());
    let auth = match (setting("auth").map(|a| a.to_ascii_lowercase()), endpoint_type) {
        (_, Some(kind)) => {
            if !matches!(kind.as_str(), "glue" | "s3_tables") {
                return Err(format!(
                    "connection [{name}] has an unknown `endpoint_type` (glue or s3_tables)"
                ));
            }
            let region = setting("region").ok_or_else(|| format!("connection [{name}] needs `region` for {kind}"))?;
            if !region.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                return Err(format!("connection [{name}] has an invalid `region`"));
            }
            IcebergAuth::Aws {
                endpoint_type: kind,
                region,
            }
        }
        (Some(auth), None) if auth == "none" => IcebergAuth::None,
        (Some(auth), None) if auth == "token" => IcebergAuth::Token,
        (Some(auth), None) if auth != "oauth2" => {
            return Err(format!(
                "connection [{name}] has an unknown `auth` (none, oauth2 or token)"
            ));
        }
        (auth, None) => match setting("client_id") {
            Some(client_id) => IcebergAuth::OAuth2 {
                client_id,
                server_uri: setting("oauth2_server_uri"),
                scope: setting("oauth2_scope"),
            },
            None if auth.is_some() => {
                return Err(format!("connection [{name}] needs `client_id` for OAuth2"));
            }
            None => IcebergAuth::None,
        },
    };
    if !matches!(auth, IcebergAuth::Aws { .. }) && setting("uri").is_none() {
        return Err(format!(
            "connection [{name}] needs `uri = https://...` (the REST catalog's URL)"
        ));
    }
    Ok(Kind::Iceberg(Iceberg {
        uri: setting("uri"),
        warehouse,
        auth,
        storage: parse_pins(section.get("storage")),
        namespace: setting("namespace").map(|n| plain(name, "namespace", &n)).transpose()?,
        name: setting("name").map(|n| plain(name, "name", &n)).transpose()?,
        sslmode: parse_sslmode(name, setting("sslmode"))?,
    }))
}
