//! Lakehouse catalogs DuckDB attaches read-only: DuckLake, and Iceberg REST
//! catalogs including AWS Glue and S3 Tables. (DB-048)
//!
//! Each is one `ATTACH ... (READ_ONLY)` made before safe mode, so DuckDB
//! itself refuses every write and every maintenance call, plus an allowlist
//! of the directories and URL prefixes the catalog and its files live
//! under. DuckDB checks the catalog's own HTTP calls against that list too,
//! so a query reaches no other file and no other host. Credentials come from
//! the environment and reach DuckDB only on standard input (see `Secrets`);
//! a PostgreSQL catalog's password stays in `PGPASSWORD` or `~/.pgpass`,
//! which libpq reads itself. (SAFE-009)

use std::path::{MAIN_SEPARATOR, Path};

use super::{Access, Secrets, literal};
use crate::backend::{Result, endpoint};
use crate::config::{self, IcebergAuth};

pub(super) struct Lake {
    /// Extensions to load by name, never to install.
    pub extensions: Vec<&'static str>,
    pub secrets: Secrets,
    /// `ATTACH ... AS <name> (..., READ_ONLY)`.
    pub attach: String,
    /// The name queries use for the catalog.
    pub name: String,
    /// What `USE` points at, so names without a catalog resolve, if anything.
    pub use_target: Option<String>,
    /// What DuckDB may read once attached.
    pub access: Access,
}

/// A double-quoted SQL identifier.
fn ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// A secret value from the environment.
fn env(var: &str, what: &str) -> Result<String> {
    std::env::var(var)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(|v| v.trim().to_string())
        .ok_or_else(|| format!("{what} needs {var} in the environment"))
}

/// Remember `value` so it is cut out of errors, in both its plain and its
/// SQL-quoted form.
fn hide(secrets: &mut Secrets, value: &str) {
    secrets.values.push(value.to_string());
    let quoted = value.replace('\'', "''");
    if quoted != value {
        secrets.values.push(quoted);
    }
}

/// An absolute local path, as text DuckDB can take.
fn local(path: &str) -> Result<String> {
    let absolute = std::path::absolute(Path::new(path.trim())).map_err(|e| e.to_string())?;
    absolute
        .to_str()
        .map(str::to_string)
        .ok_or_else(|| "DuckDB needs UTF-8 paths".into())
}

/// The directory holding `file`, ending in a separator.
fn directory_of(file: &str) -> Result<String> {
    let parent = Path::new(file)
        .parent()
        .and_then(Path::to_str)
        .ok_or("the catalog file has no directory")?;
    Ok(format!("{}{MAIN_SEPARATOR}", parent.trim_end_matches(MAIN_SEPARATOR)))
}

/// Where table files live, as an allowlist entry ending in a separator,
/// with the extension and credentials DuckDB needs to read there: a local
/// directory, S3 (the AWS credential chain), Azure (its credential chain),
/// or a public `https://` or `gs://` prefix.
fn storage(location: &str, extensions: &mut Vec<&'static str>, secrets: &mut Secrets) -> Result<String> {
    let location = location.trim();
    if location.contains(['\r', '\n', '\0', '*', '?', '[']) {
        return Err(format!("`{location}` is not a storage location gridpnt reads"));
    }
    let Some((scheme, rest)) = location.split_once("://") else {
        let dir = local(location)?;
        return Ok(format!("{}{MAIN_SEPARATOR}", dir.trim_end_matches(MAIN_SEPARATOR)));
    };
    if rest.split('/').next().is_some_and(|authority| authority.is_empty()) {
        return Err(format!("`{location}` names no bucket or container"));
    }
    let mut add = |name: &'static str| {
        if !extensions.contains(&name) {
            extensions.push(name);
        }
    };
    match scheme.to_ascii_lowercase().as_str() {
        "s3" => {
            add("httpfs");
            add("aws");
            if !secrets.statements.iter().any(|s| s.contains("gridpnt_s3")) {
                secrets
                    .statements
                    .push("CREATE SECRET gridpnt_s3 (TYPE s3, PROVIDER credential_chain)".into());
            }
        }
        "az" | "azure" | "abfss" => {
            add("azure");
            let account = azure_account(scheme, rest)?;
            if !secrets.statements.iter().any(|s| s.contains("gridpnt_azure")) {
                secrets.statements.push(format!(
                    "CREATE SECRET gridpnt_azure (TYPE azure, PROVIDER credential_chain, ACCOUNT_NAME {})",
                    literal(&account)
                ));
            }
        }
        "gs" | "gcs" | "https" => add("httpfs"),
        "http" => {
            let host = rest.split(['/', ':']).next().unwrap_or("");
            if !endpoint::is_loopback(host) {
                return Err(format!("refusing plain HTTP storage on `{host}`; use https://"));
            }
            add("httpfs");
        }
        _ => return Err(format!("`{location}` is not a storage location gridpnt reads")),
    }
    Ok(format!("{}/", location.trim_end_matches('/')))
}

/// The storage account: in an `abfss://container@account.dfs...` URL, or
/// else from `AZURE_STORAGE_ACCOUNT`.
pub(super) fn azure_account(scheme: &str, rest: &str) -> Result<String> {
    let authority = rest.split('/').next().unwrap_or("");
    let from_url = scheme
        .eq_ignore_ascii_case("abfss")
        .then(|| authority.split_once('@'))
        .flatten()
        .and_then(|(_, host)| host.split('.').next())
        .map(str::to_string);
    let account = match from_url {
        Some(account) => account,
        None => std::env::var("AZURE_STORAGE_ACCOUNT")
            .ok()
            .filter(|a| !a.trim().is_empty())
            .ok_or(
                "an az:// location needs AZURE_STORAGE_ACCOUNT, or use abfss://container@account.dfs.core.windows.net/",
            )?,
    };
    if account.is_empty() || !account.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()) {
        return Err("an Azure storage account name is lowercase letters and digits".into());
    }
    Ok(account)
}

/// A DuckLake: its metadata in a DuckDB or SQLite file (whose directory,
/// with the data files usually beside it, is allowed) or in PostgreSQL
/// (which needs `data_path`).
pub(super) fn ducklake(cfg: &config::DuckLake) -> Result<Lake> {
    let mut extensions = vec!["ducklake"];
    let mut secrets = Secrets::default();
    let mut allowed = Vec::new();
    let (target, stem) = if let Some(conn) = cfg.catalog.strip_prefix("postgres:") {
        extensions.push("postgres");
        (format!("postgres:{conn}"), None)
    } else if let Some(file) = cfg.catalog.strip_prefix("sqlite:") {
        extensions.push("sqlite");
        let file = local(file)?;
        allowed.push(literal(&directory_of(&file)?));
        let stem = file_stem(&file);
        (format!("sqlite:{file}"), stem)
    } else {
        let file = local(&cfg.catalog)?;
        allowed.push(literal(&directory_of(&file)?));
        let stem = file_stem(&file);
        (file, stem)
    };
    match &cfg.data_path {
        Some(data) => allowed.push(literal(&storage(data, &mut extensions, &mut secrets)?)),
        None if target.starts_with("postgres:") => {
            return Err("a DuckLake with a PostgreSQL catalog needs `data_path` (where its files are)".into());
        }
        None => {}
    }
    let name = cfg.name.clone().or(stem).unwrap_or_else(|| "lake".into());
    Ok(Lake {
        extensions,
        secrets,
        attach: format!(
            "ATTACH {} AS {} (READ_ONLY)",
            literal(&format!("ducklake:{target}")),
            ident(&name)
        ),
        use_target: Some(ident(&name)),
        name,
        access: Access::Directories(allowed),
    })
}

/// The file's name without extension, when it is a plain identifier.
fn file_stem(file: &str) -> Option<String> {
    let stem = Path::new(file).file_stem()?.to_str()?;
    let mut chars = stem.chars();
    let plain = chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    plain.then(|| stem.to_string())
}

/// An Iceberg REST catalog, or AWS Glue or S3 Tables through theirs.
pub(super) fn iceberg(cfg: &config::Iceberg) -> Result<Lake> {
    let name = cfg.name.clone().unwrap_or_else(|| "iceberg".into());
    let mut extensions = vec!["iceberg"];
    let mut secrets = Secrets::default();
    let mut allowed = Vec::new();
    let mut options = vec!["TYPE iceberg".to_string()];
    match &cfg.auth {
        IcebergAuth::Aws { endpoint_type, region } => {
            extensions.extend(["httpfs", "aws"]);
            secrets.statements.push(format!(
                "CREATE SECRET gridpnt_aws (TYPE s3, PROVIDER credential_chain, REGION {})",
                literal(region)
            ));
            options.push(format!("ENDPOINT_TYPE {}", literal(endpoint_type)));
            options.push("SECRET gridpnt_aws".into());
            let service = if endpoint_type == "glue" { "glue" } else { "s3tables" };
            allowed.push(literal(&format!("https://{service}.{region}.amazonaws.com/")));
        }
        auth => {
            let uri = cfg.uri.as_deref().ok_or("an Iceberg REST catalog needs `uri`")?;
            let base = endpoint::base_url("Iceberg", uri, None, cfg.sslmode, 443)?;
            options.push(format!("URI {}", literal(&base)));
            allowed.push(literal(&format!("{base}/")));
            match auth {
                IcebergAuth::OAuth2 {
                    client_id,
                    server_uri,
                    scope,
                } => {
                    let secret = env("ICEBERG_CLIENT_SECRET", "Iceberg OAuth2")?;
                    let server = match server_uri {
                        Some(server) => endpoint::base_url("Iceberg", server, None, cfg.sslmode, 443)?,
                        None => format!("{base}/v1/oauth/tokens"),
                    };
                    // The token may be refreshed during a query.
                    allowed.push(literal(&server));
                    let scope = scope
                        .as_deref()
                        .map(|s| format!(", OAUTH2_SCOPE {}", literal(s)))
                        .unwrap_or_default();
                    secrets.statements.push(format!(
                        "CREATE SECRET gridpnt_iceberg (TYPE iceberg, CLIENT_ID {}, CLIENT_SECRET {}, OAUTH2_SERVER_URI {}{scope})",
                        literal(client_id),
                        literal(&secret),
                        literal(&server)
                    ));
                    hide(&mut secrets, &secret);
                    options.push("SECRET gridpnt_iceberg".into());
                }
                IcebergAuth::Token => {
                    let token = env("ICEBERG_TOKEN", "Iceberg token authentication")?;
                    secrets.statements.push(format!(
                        "CREATE SECRET gridpnt_iceberg (TYPE iceberg, TOKEN {})",
                        literal(&token)
                    ));
                    hide(&mut secrets, &token);
                    options.push("SECRET gridpnt_iceberg".into());
                }
                _ => options.push("AUTHORIZATION_TYPE 'none'".into()),
            }
        }
    }
    for location in &cfg.storage {
        allowed.push(literal(&storage(location, &mut extensions, &mut secrets)?));
    }
    options.push("READ_ONLY".into());
    Ok(Lake {
        attach: format!(
            "ATTACH {} AS {} ({})",
            literal(&cfg.warehouse),
            ident(&name),
            options.join(", ")
        ),
        // An Iceberg catalog has no `main` schema, so `USE` needs a namespace.
        use_target: cfg
            .namespace
            .as_deref()
            .map(|namespace| format!("{}.{}", ident(&name), ident(namespace))),
        name,
        extensions,
        secrets,
        access: Access::Directories(allowed),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iceberg_cfg(auth: IcebergAuth) -> config::Iceberg {
        config::Iceberg {
            uri: Some("https://catalog.example.com/api/catalog".into()),
            warehouse: "analytics".into(),
            auth,
            storage: vec!["s3://bucket/warehouse".into()],
            namespace: Some("sales".into()),
            name: None,
            sslmode: None,
        }
    }

    #[test]
    fn an_iceberg_catalog_is_attached_read_only_and_allowed_only_its_own_places() {
        let lake = iceberg(&iceberg_cfg(IcebergAuth::None)).unwrap();
        assert_eq!(
            lake.attach,
            "ATTACH 'analytics' AS \"iceberg\" (TYPE iceberg, URI 'https://catalog.example.com/api/catalog', AUTHORIZATION_TYPE 'none', READ_ONLY)"
        );
        assert_eq!(lake.use_target.as_deref(), Some("\"iceberg\".\"sales\""));
        assert_eq!(
            lake.access.setting(),
            "SET allowed_directories = ['https://catalog.example.com/api/catalog/', 's3://bucket/warehouse/']"
        );
        assert_eq!(lake.extensions, ["iceberg", "httpfs", "aws"]);
        assert_eq!(
            lake.secrets.statements,
            ["CREATE SECRET gridpnt_s3 (TYPE s3, PROVIDER credential_chain)"]
        );
    }

    #[test]
    fn aws_catalogs_use_the_credential_chain_and_reach_only_their_service() {
        let mut cfg = iceberg_cfg(IcebergAuth::Aws {
            endpoint_type: "s3_tables".into(),
            region: "eu-west-1".into(),
        });
        cfg.uri = None;
        cfg.storage.clear();
        let lake = iceberg(&cfg).unwrap();
        assert!(
            lake.attach
                .contains("ENDPOINT_TYPE 's3_tables', SECRET gridpnt_aws, READ_ONLY")
        );
        assert_eq!(
            lake.access.setting(),
            "SET allowed_directories = ['https://s3tables.eu-west-1.amazonaws.com/']"
        );
        assert!(lake.secrets.values.is_empty());
    }

    #[test]
    fn plain_http_catalogs_and_odd_storage_are_refused() {
        let mut cfg = iceberg_cfg(IcebergAuth::None);
        cfg.uri = Some("http://catalog.example.com".into());
        assert!(iceberg(&cfg).err().unwrap().contains("plain HTTP"));
        for location in [
            "ftp://x/y",
            "s3:///nobucket",
            "s3://bucket/*",
            "http://example.com/data",
        ] {
            let mut cfg = iceberg_cfg(IcebergAuth::None);
            cfg.storage = vec![location.into()];
            assert!(iceberg(&cfg).is_err(), "{location}");
        }
    }

    #[test]
    fn a_ducklake_file_catalog_allows_its_directory_and_a_postgres_one_needs_a_data_path() {
        let lake = ducklake(&config::DuckLake {
            catalog: "/data/lake/metadata.ducklake".into(),
            data_path: None,
            name: None,
        })
        .unwrap();
        assert_eq!(lake.name, "metadata");
        assert!(lake.attach.ends_with("AS \"metadata\" (READ_ONLY)"), "{}", lake.attach);
        assert!(lake.attach.starts_with("ATTACH 'ducklake:"), "{}", lake.attach);
        assert!(lake.secrets.statements.is_empty());
        let pg = config::DuckLake {
            catalog: "postgres:dbname=lake host=db.example.com".into(),
            data_path: None,
            name: Some("lake".into()),
        };
        assert!(ducklake(&pg).err().unwrap().contains("data_path"));
        let pg = config::DuckLake {
            data_path: Some("abfss://lake@acct01.dfs.core.windows.net/files".into()),
            ..pg
        };
        let lake = ducklake(&pg).unwrap();
        assert_eq!(lake.extensions, ["ducklake", "postgres", "azure"]);
        assert_eq!(
            lake.secrets.statements,
            ["CREATE SECRET gridpnt_azure (TYPE azure, PROVIDER credential_chain, ACCOUNT_NAME 'acct01')"]
        );
        assert_eq!(
            lake.access.setting(),
            "SET allowed_directories = ['abfss://lake@acct01.dfs.core.windows.net/files/']"
        );
    }
}
