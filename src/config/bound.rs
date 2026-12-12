//! An allowance is bound to one database: the one the connection's own
//! definition names. (IFACE-009, IFACE-023)
//!
//! Two things could otherwise move it. A relative file path follows the
//! folder a program was started in, so an allowed connection's paths are
//! read from the folder of the connections.ini that defines it. And some
//! databases take their server, account, project or region from the
//! environment when the definition leaves it out; a project's MCP
//! configuration can set that environment for the server it starts, so an
//! allowed connection must name its target itself. Credentials from the
//! environment are a different matter and still work: they decide who
//! signs in, not where.
//!
//! Where the line falls: a token, key, user or password, AWS keys
//! included, is a credential. An account, host, project, region,
//! database, schema, Snowflake role or warehouse (what may be read, and
//! what is billed), and an AWS profile (which account is read), are the
//! target.
//!
//! A connection with no allowance is left exactly as written, so the
//! person's own use of it at a terminal is unchanged.

use std::path::{Path, PathBuf};

use super::{Connection, Db2, Kind, Oracle};

/// Whether any power may be granted on `connection`: its `allow` setting
/// is not none.
pub fn allowed(connection: &Connection) -> bool {
    !connection.allow.names().is_empty()
}

/// Read an allowed connection's relative file paths from `folder`, the
/// folder of the connections.ini that defines it. Absolute paths, URLs,
/// MotherDuck and `:memory:` are left alone, as is every connection with
/// no allowance.
pub fn anchor_paths(connection: &mut Connection, folder: &Path) {
    if !allowed(connection) {
        return;
    }
    let anchor = |path: &mut PathBuf| {
        if is_relative_file(&path.to_string_lossy()) {
            *path = folder.join(&*path);
        }
    };
    let anchor_text = |text: &mut String| {
        if is_relative_file(text) {
            *text = folder.join(&*text).to_string_lossy().into_owned();
        }
    };
    match &mut connection.kind {
        Kind::Sqlite { path } | Kind::DuckDb { path } | Kind::Access { path, .. } => anchor(path),
        Kind::DuckLake(lake) => {
            match lake.catalog.strip_prefix("sqlite:") {
                Some(file) => {
                    let mut file = file.to_string();
                    anchor_text(&mut file);
                    lake.catalog = format!("sqlite:{file}");
                }
                None => anchor_text(&mut lake.catalog),
            }
            if let Some(data) = &mut lake.data_path {
                anchor_text(data);
            }
        }
        Kind::Iceberg(iceberg) => iceberg.storage.iter_mut().for_each(anchor_text),
        Kind::DeltaSharing(share) => {
            if let Some(profile) = &mut share.profile {
                anchor(profile);
            }
        }
        _ => {}
    }
}

/// A local path written relative to some folder: not a URL, not
/// MotherDuck, not a `postgres:` catalog, not `:memory:`, and with no root.
fn is_relative_file(text: &str) -> bool {
    let text = text.trim();
    let path = Path::new(text);
    !text.is_empty()
        && !text.contains("://")
        && !text.starts_with("md:")
        && !text.starts_with("motherduck:")
        && !text.starts_with("postgres:")
        && text != ":memory:"
        && path.is_relative()
        && !path.has_root()
}

/// A part of the target an allowed connection leaves to the environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unbound {
    /// The setting the definition needs, such as `host`; `None` when no
    /// setting can stand in, so the variables must be unset instead.
    pub setting: Option<&'static str>,
    /// How to write it, when the setting's name alone does not say.
    pub hint: &'static str,
    /// The environment variables that would decide it instead.
    pub variables: Vec<&'static str>,
}

impl Unbound {
    fn setting(setting: &'static str, variables: &[&'static str]) -> Unbound {
        Unbound {
            setting: Some(setting),
            hint: "",
            variables: variables.to_vec(),
        }
    }

    fn with_hint(mut self, hint: &'static str) -> Unbound {
        self.hint = hint;
        self
    }
}

const AWS_REGION: &[&str] = &["AWS_REGION", "AWS_DEFAULT_REGION", "AWS_PROFILE", "AWS_CONFIG_FILE"];
const GOOGLE_PROJECT: &[&str] = &[
    "GOOGLE_CLOUD_PROJECT",
    "GCLOUD_PROJECT",
    "GOOGLE_APPLICATION_CREDENTIALS",
];

/// The parts of an allowed connection's target that would come from the
/// environment rather than its definition, given `var` (a variable's
/// value, if set and not empty). Empty for a connection with no allowance.
///
/// A setting the backend always needs, such as Databricks' `host`, is
/// listed whether or not its variable is set today, since the variable can
/// be set by whoever starts the server. A variable that only redirects
/// when it happens to be set, such as an emulator's, is listed while set.
pub fn targets_from_environment(connection: &Connection, var: &dyn Fn(&str) -> Option<String>) -> Vec<Unbound> {
    if !allowed(connection) {
        return Vec::new();
    }
    let in_environment = |name: &str| var(name).is_some();
    let mut unbound = Vec::new();
    match &connection.kind {
        Kind::Databricks(c) if c.host.is_none() => unbound.push(Unbound::setting(
            "host",
            &["DATABRICKS_HOST", "DATABRICKS_CONFIG_PROFILE", "DATABRICKS_CONFIG_FILE"],
        )),
        Kind::Snowflake(c) => {
            if c.account.is_none() && c.host.is_none() {
                unbound.push(Unbound::setting(
                    "account",
                    &[
                        "SNOWFLAKE_ACCOUNT",
                        "SNOWFLAKE_HOST",
                        "SNOWFLAKE_DEFAULT_CONNECTION_NAME",
                        "SNOWFLAKE_HOME",
                    ],
                ));
            }
            if c.database.is_none() && in_environment("SNOWFLAKE_DATABASE") {
                unbound.push(Unbound::setting("database", &["SNOWFLAKE_DATABASE"]));
            }
            if c.schema.is_none() && in_environment("SNOWFLAKE_SCHEMA") {
                unbound.push(Unbound::setting("schema", &["SNOWFLAKE_SCHEMA"]));
            }
            // The role decides what may be read, the warehouse what is
            // billed: target, not credential. A profile's values for all
            // four are not used at all (`snowflake::auth::resolve`).
            if c.role.is_none() && in_environment("SNOWFLAKE_ROLE") {
                unbound.push(Unbound::setting("role", &["SNOWFLAKE_ROLE"]));
            }
            if c.warehouse.is_none() && in_environment("SNOWFLAKE_WAREHOUSE") {
                unbound.push(Unbound::setting("warehouse", &["SNOWFLAKE_WAREHOUSE"]));
            }
        }
        Kind::BigQuery(c) if c.project.is_none() => unbound.push(Unbound::setting("project", GOOGLE_PROJECT)),
        Kind::Spanner(c) => {
            if c.project.is_none() {
                unbound.push(Unbound::setting("project", GOOGLE_PROJECT));
            }
            if c.host.is_none() && in_environment("SPANNER_EMULATOR_HOST") {
                unbound.push(Unbound::setting("host", &["SPANNER_EMULATOR_HOST"]));
            }
        }
        Kind::Firestore(c) => {
            if c.project.is_none() {
                unbound.push(Unbound::setting("project", GOOGLE_PROJECT));
            }
            if c.host.is_none() && in_environment("FIRESTORE_EMULATOR_HOST") {
                unbound.push(Unbound::setting("host", &["FIRESTORE_EMULATOR_HOST"]));
            }
        }
        Kind::Firebase(c) if c.host.is_none() && in_environment("FIREBASE_DATABASE_EMULATOR_HOST") => {
            unbound.push(Unbound::setting("host", &["FIREBASE_DATABASE_EMULATOR_HOST"]));
        }
        Kind::Athena(c) => unbound.extend(aws_target(&c.region, &c.host, &c.profile, &in_environment)),
        Kind::Redshift(c) => unbound.extend(aws_target(&c.region, &c.host, &c.profile, &in_environment)),
        Kind::DynamoDb(c) => unbound.extend(aws_target(&c.region, &c.host, &c.profile, &in_environment)),
        Kind::CloudWatchLogs(c) => unbound.extend(aws_target(&c.region, &c.host, &c.profile, &in_environment)),
        Kind::DuckDb { path } => {
            let path = path.to_string_lossy();
            if is_azure(&path) {
                if !names_azure_account(&path) {
                    unbound.push(azure_account("path"));
                }
                // A connection string names its own account and endpoint,
                // and no setting overrides it.
                if in_environment("AZURE_STORAGE_CONNECTION_STRING") {
                    unbound.push(Unbound {
                        setting: None,
                        hint: "",
                        variables: vec!["AZURE_STORAGE_CONNECTION_STRING"],
                    });
                }
            }
        }
        Kind::DuckLake(lake) => {
            if let Some(conn) = lake.catalog.strip_prefix("postgres:") {
                unbound.extend(libpq_target(conn, &in_environment));
            }
            if lake
                .data_path
                .as_deref()
                .is_some_and(|d| is_azure(d) && !names_azure_account(d))
            {
                unbound.push(azure_account("data_path"));
            }
        }
        Kind::Iceberg(iceberg) => {
            if iceberg.storage.iter().any(|s| is_azure(s) && !names_azure_account(s)) {
                unbound.push(azure_account("storage"));
            }
        }
        // A bare SQLcl alias is looked up in the tnsnames.ora TNS_ADMIN
        // points to.
        Kind::Oracle(c) => {
            if let Oracle::Sqlcl { connect, .. } = &c.transport
                && !connect.contains(['/', ':'])
                && in_environment("TNS_ADMIN")
            {
                unbound.push(Unbound::setting("connect", &["TNS_ADMIN"]).with_hint("as host:port/service"));
            }
        }
        // The classic CLP finds its database alias in the catalog of the
        // instance DB2INSTANCE names.
        Kind::Db2(c) if matches!(c.transport, Db2::Clp { .. }) && in_environment("DB2INSTANCE") => {
            unbound.push(Unbound::setting("host", &["DB2INSTANCE"]).with_hint("with cli = clpplus"));
        }
        _ => {}
    }
    unbound
}

/// `targets_from_environment` with the process's own environment, as an
/// error naming the connection, each setting to add and the variables it
/// would otherwise have used.
pub fn refuse_unbound_target(connection: &Connection) -> Result<(), String> {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    let unbound = targets_from_environment(connection, &var);
    if unbound.is_empty() {
        return Ok(());
    }
    let name = &connection.name;
    let what: Vec<String> = unbound
        .iter()
        .map(|u| {
            let variables = u.variables.join(" or ");
            match u.setting {
                Some(setting) => {
                    let how = if u.hint.is_empty() {
                        String::new()
                    } else {
                        format!(" {}", u.hint)
                    };
                    format!("set `{setting}`{how} in its definition (otherwise {variables} decides it)")
                }
                None => format!("unset {variables} (no setting overrides it)"),
            }
        })
        .collect();
    Err(format!(
        "connection [{name}] allows an agent powers, so its definition must name the database, but part of \
         it would come from the environment: {}. Change [{name}] in connections.ini, or take the allowance \
         back with `gridpnt config set {name} --allow none`.",
        what.join("; ")
    ))
}

/// What an AWS database whose endpoint does not name the account leaves to
/// the environment. The region picks the endpoint unless `host` names one.
/// The account is the signed-in one's: keys in AWS_ACCESS_KEY_ID say who
/// signs in, a credential like any other, but AWS_PROFILE picks one of the
/// person's profiles, and so the account read, so it may not decide for a
/// definition that names no `profile` of its own.
fn aws_target(
    region: &Option<String>,
    host: &Option<String>,
    profile: &Option<String>,
    in_environment: &dyn Fn(&str) -> bool,
) -> Vec<Unbound> {
    let mut unbound = Vec::new();
    if region.is_none() && host.is_none() {
        unbound.push(Unbound::setting("region", AWS_REGION));
    }
    if profile.is_none() && (in_environment("AWS_PROFILE") || in_environment("AWS_DEFAULT_PROFILE")) {
        unbound.push(Unbound::setting("profile", &["AWS_PROFILE", "AWS_DEFAULT_PROFILE"]));
    }
    unbound
}

/// An Azure storage URL.
fn is_azure(location: &str) -> bool {
    location
        .trim()
        .split_once("://")
        .is_some_and(|(scheme, _)| matches!(scheme.to_ascii_lowercase().as_str(), "az" | "azure" | "abfss"))
}

/// Whether an Azure URL names its storage account
/// (`abfss://container@account.dfs.core.windows.net/`); otherwise the
/// account comes from AZURE_STORAGE_ACCOUNT.
fn names_azure_account(location: &str) -> bool {
    location.trim().split_once("://").is_some_and(|(scheme, rest)| {
        scheme.eq_ignore_ascii_case("abfss")
            && rest
                .split('/')
                .next()
                .and_then(|authority| authority.split_once('@'))
                .is_some_and(|(_, host)| !host.is_empty())
    })
}

fn azure_account(setting: &'static str) -> Unbound {
    Unbound::setting(setting, &["AZURE_STORAGE_ACCOUNT"])
        .with_hint("as abfss://container@account.dfs.core.windows.net/...")
}

/// What a libpq connection string leaves to PGHOST, PGDATABASE and
/// PGPORT, for a DuckLake catalog in PostgreSQL.
fn libpq_target(conn: &str, in_environment: &dyn Fn(&str) -> bool) -> Vec<Unbound> {
    let conn = conn.trim();
    let (host, database, port) = if let Some(rest) = conn
        .strip_prefix("postgresql://")
        .or_else(|| conn.strip_prefix("postgres://"))
    {
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let authority = authority.rsplit('@').next().unwrap_or("");
        let host = authority.trim_start_matches('[');
        let host = !host.is_empty() && !host.starts_with(':');
        let database = !path.split('?').next().unwrap_or("").is_empty();
        let port = authority.rsplit_once(':').is_some_and(|(_, p)| !p.contains(']'));
        (host, database, port)
    } else {
        let keys: Vec<String> = conn
            .split_whitespace()
            .filter_map(|pair| pair.split_once('='))
            .filter(|(_, value)| !value.is_empty())
            .map(|(key, _)| key.trim().to_ascii_lowercase())
            .collect();
        let has = |key: &str| keys.iter().any(|k| k == key);
        (has("host") || has("hostaddr"), has("dbname"), has("port"))
    };
    let mut unbound = Vec::new();
    if !host {
        unbound.push(Unbound::setting("catalog", &["PGHOST", "PGHOSTADDR", "PGSERVICE"]).with_hint("with host="));
    }
    if !database {
        unbound.push(Unbound::setting("catalog", &["PGDATABASE", "PGSERVICE"]).with_hint("with dbname="));
    }
    if !port && in_environment("PGPORT") {
        unbound.push(Unbound::setting("catalog", &["PGPORT"]).with_hint("with port="));
    }
    unbound
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{connections, parse_ini};

    fn connection(ini: &str) -> Connection {
        connections(&parse_ini(ini)).unwrap().remove(0)
    }

    fn allowed(ini: &str) -> Connection {
        connection(&format!("{ini}allow = queries\n"))
    }

    /// The settings named, with `env` as the environment.
    fn unbound(connection: &Connection, env: &[&str]) -> Vec<Option<&'static str>> {
        let var = |name: &str| env.contains(&name).then(|| "set".to_string());
        targets_from_environment(connection, &var)
            .into_iter()
            .map(|u| u.setting)
            .collect()
    }

    #[test]
    fn a_connection_with_no_allowance_is_never_refused() {
        let c = connection("[w]\ntype = databricks\nwarehouse = abc\n");
        assert!(unbound(&c, &["DATABRICKS_HOST"]).is_empty());
        assert!(refuse_unbound_target(&c).is_ok());
    }

    #[test]
    fn databricks_needs_its_host() {
        let c = allowed("[w]\ntype = databricks\nwarehouse = abc\n");
        assert_eq!(unbound(&c, &[]), [Some("host")]);
        let c = allowed("[w]\ntype = databricks\nwarehouse = abc\nprofile = work\n");
        assert_eq!(unbound(&c, &["DATABRICKS_CONFIG_FILE"]), [Some("host")]);
        let c = allowed("[w]\ntype = databricks\nwarehouse = abc\nhost = https://x.cloud.databricks.com\n");
        assert!(unbound(&c, &["DATABRICKS_HOST", "DATABRICKS_TOKEN"]).is_empty());
        let error = refuse_unbound_target(&allowed("[w]\ntype = databricks\nwarehouse = abc\n")).unwrap_err();
        assert!(error.contains("[w]") && error.contains("set `host`") && error.contains("DATABRICKS_HOST"));
    }

    #[test]
    fn snowflake_needs_its_account_and_any_database_the_environment_sets() {
        let c = allowed("[s]\ntype = snowflake\n");
        assert_eq!(unbound(&c, &[]), [Some("account")]);
        let c = allowed("[s]\ntype = snowflake\naccount = org-acct\n");
        assert!(unbound(&c, &["SNOWFLAKE_TOKEN", "SNOWFLAKE_ACCOUNT"]).is_empty());
        assert_eq!(
            unbound(&c, &["SNOWFLAKE_DATABASE", "SNOWFLAKE_SCHEMA"]),
            [Some("database"), Some("schema")]
        );
        let c = allowed("[s]\ntype = snowflake\nhost = https://h\ndatabase = d\nschema = s\n");
        assert!(unbound(&c, &["SNOWFLAKE_DATABASE", "SNOWFLAKE_SCHEMA"]).is_empty());
    }

    #[test]
    fn snowflake_refuses_a_role_or_warehouse_from_the_environment() {
        let c = allowed("[s]\ntype = snowflake\naccount = org-acct\n");
        assert_eq!(
            unbound(&c, &["SNOWFLAKE_ROLE", "SNOWFLAKE_WAREHOUSE"]),
            [Some("role"), Some("warehouse")]
        );
        // Credentials and the profile that holds them are not the target.
        assert!(unbound(&c, &["SNOWFLAKE_USER", "SNOWFLAKE_TOKEN", "SNOWFLAKE_HOME"]).is_empty());
        let c = allowed("[s]\ntype = snowflake\naccount = org-acct\nrole = r\nwarehouse = w\n");
        assert!(unbound(&c, &["SNOWFLAKE_ROLE", "SNOWFLAKE_WAREHOUSE"]).is_empty());
    }

    #[test]
    fn aws_databases_refuse_aws_profile_unless_they_name_a_profile() {
        for ini in [
            "[a]\ntype = athena\nregion = r\n",
            "[a]\ntype = redshift\ndatabase = d\nworkgroup = w\nregion = r\n",
            "[a]\ntype = dynamodb\nregion = r\n",
            "[a]\ntype = cloudwatchlogs\nlog_group = g\nregion = r\n",
        ] {
            let c = allowed(ini);
            assert_eq!(unbound(&c, &["AWS_PROFILE"]), [Some("profile")], "{ini}");
            assert_eq!(unbound(&c, &["AWS_DEFAULT_PROFILE"]), [Some("profile")], "{ini}");
            // Keys are credentials: they say who signs in.
            assert!(
                unbound(&c, &["AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY"]).is_empty(),
                "{ini}"
            );
            let c = allowed(&format!("{ini}profile = mine\n"));
            assert!(unbound(&c, &["AWS_PROFILE", "AWS_DEFAULT_PROFILE"]).is_empty(), "{ini}");
        }
    }

    #[test]
    fn google_databases_need_their_project_and_refuse_an_emulator_variable() {
        let c = allowed("[b]\ntype = bigquery\n");
        assert_eq!(unbound(&c, &[]), [Some("project")]);
        let c = allowed("[b]\ntype = bigquery\nproject = p\n");
        assert!(unbound(&c, &["GOOGLE_CLOUD_PROJECT", "GOOGLE_APPLICATION_CREDENTIALS"]).is_empty());

        let c = allowed("[s]\ntype = spanner\ninstance = i\ndatabase = d\n");
        assert_eq!(unbound(&c, &[]), [Some("project")]);
        let c = allowed("[s]\ntype = spanner\nproject = p\ninstance = i\ndatabase = d\n");
        assert!(unbound(&c, &[]).is_empty());
        assert_eq!(unbound(&c, &["SPANNER_EMULATOR_HOST"]), [Some("host")]);
        let c = allowed("[s]\ntype = spanner\nproject = p\ninstance = i\ndatabase = d\nhost = localhost:9020\n");
        assert!(unbound(&c, &["SPANNER_EMULATOR_HOST"]).is_empty());

        let c = allowed("[f]\ntype = firestore\nproject = p\n");
        assert_eq!(unbound(&c, &["FIRESTORE_EMULATOR_HOST"]), [Some("host")]);
        let c = allowed("[f]\ntype = firestore\n");
        assert_eq!(unbound(&c, &[]), [Some("project")]);

        let c = allowed("[r]\ntype = firebase\ndatabase = my-db\n");
        assert!(unbound(&c, &[]).is_empty());
        assert_eq!(unbound(&c, &["FIREBASE_DATABASE_EMULATOR_HOST"]), [Some("host")]);
        let c = allowed("[r]\ntype = firebase\ndatabase = my-db\nhost = https://my-db.firebaseio.com\n");
        assert!(unbound(&c, &["FIREBASE_DATABASE_EMULATOR_HOST"]).is_empty());
    }

    #[test]
    fn aws_databases_need_their_region_unless_a_host_names_the_endpoint() {
        for ini in [
            "[a]\ntype = athena\n",
            "[a]\ntype = redshift\ndatabase = d\nworkgroup = w\n",
            "[a]\ntype = dynamodb\n",
            "[a]\ntype = cloudwatchlogs\nlog_group = g\n",
        ] {
            let c = allowed(ini);
            assert_eq!(unbound(&c, &[]), [Some("region")], "{ini}");
            let c = allowed(&format!("{ini}region = eu-west-1\n"));
            assert!(unbound(&c, &["AWS_REGION", "AWS_DEFAULT_REGION"]).is_empty(), "{ini}");
            let c = allowed(&format!("{ini}host = http://127.0.0.1:8000\n"));
            assert!(unbound(&c, &["AWS_REGION"]).is_empty(), "{ini}");
        }
    }

    #[test]
    fn azure_storage_must_name_its_account() {
        let c = allowed("[d]\ntype = duckdb\npath = az://container/file.parquet\n");
        assert_eq!(unbound(&c, &[]), [Some("path")]);
        let c = allowed("[d]\ntype = duckdb\npath = abfss://c@acct.dfs.core.windows.net/f.parquet\n");
        assert!(unbound(&c, &["AZURE_STORAGE_ACCOUNT"]).is_empty());
        assert_eq!(unbound(&c, &["AZURE_STORAGE_CONNECTION_STRING"]), [None]);
        let c = allowed("[d]\ntype = duckdb\npath = shop.duckdb\n");
        assert!(unbound(&c, &["AZURE_STORAGE_CONNECTION_STRING"]).is_empty());

        let c = allowed("[l]\ntype = ducklake\ncatalog = lake.ducklake\ndata_path = az://c/lake/\n");
        assert_eq!(unbound(&c, &[]), [Some("data_path")]);
        let c = allowed("[i]\ntype = iceberg\nuri = https://cat\nwarehouse = w\nstorage = az://c/w/\n");
        assert_eq!(unbound(&c, &[]), [Some("storage")]);
    }

    #[test]
    fn a_postgres_ducklake_catalog_names_its_host_and_database() {
        let lake = |conn: &str| {
            allowed(&format!(
                "[l]\ntype = ducklake\ncatalog = postgres:{conn}\ndata_path = s3://b/\n"
            ))
        };
        assert!(unbound(&lake("host=db dbname=lake"), &[]).is_empty());
        assert_eq!(unbound(&lake("dbname=lake"), &[]), [Some("catalog")]);
        assert_eq!(unbound(&lake("host=db"), &[]), [Some("catalog")]);
        assert_eq!(unbound(&lake("host=db dbname=lake"), &["PGPORT"]), [Some("catalog")]);
        assert!(unbound(&lake("host=db dbname=lake port=5433"), &["PGPORT"]).is_empty());
        assert!(unbound(&lake("postgresql://db:5432/lake"), &["PGPORT"]).is_empty());
        assert_eq!(unbound(&lake("postgresql:///lake"), &[]), [Some("catalog")]);
    }

    #[test]
    fn client_catalogs_the_environment_picks_are_refused_while_set() {
        let c = allowed("[o]\ntype = oracle\nconnect = sales\n");
        assert!(unbound(&c, &[]).is_empty());
        assert_eq!(unbound(&c, &["TNS_ADMIN"]), [Some("connect")]);
        let c = allowed("[o]\ntype = oracle\nconnect = db.example.com:1521/sales\n");
        assert!(unbound(&c, &["TNS_ADMIN"]).is_empty());

        let c = allowed("[d]\ntype = db2\ndatabase = sample\n");
        assert_eq!(unbound(&c, &["DB2INSTANCE"]), [Some("host")]);
        assert!(unbound(&c, &[]).is_empty());
    }

    #[test]
    fn databases_named_wholly_by_their_definition_are_never_refused() {
        for ini in [
            "[p]\ntype = postgres\nhost = db\ndatabase = shop\n",
            "[m]\ntype = mysql\nhost = db\n",
            "[c]\ntype = clickhouse\nhost = db\n",
            "[s]\ntype = sqlite\npath = shop.db\n",
        ] {
            let c = allowed(ini);
            assert!(
                unbound(
                    &c,
                    &[
                        "PGHOST",
                        "PGDATABASE",
                        "MYSQL_HOST",
                        "AWS_REGION",
                        "GOOGLE_CLOUD_PROJECT"
                    ]
                )
                .is_empty(),
                "{ini}"
            );
        }
    }

    #[test]
    fn an_allowed_connections_relative_paths_are_read_from_its_files_folder() {
        let folder = Path::new("cfg");
        let anchored = |ini: &str| {
            let mut c = allowed(ini);
            anchor_paths(&mut c, folder);
            c.kind
        };
        assert_eq!(
            anchored("[s]\ntype = sqlite\npath = shop.db\n"),
            Kind::Sqlite {
                path: folder.join("shop.db")
            }
        );
        assert_eq!(
            anchored("[d]\ntype = duckdb\npath = data/shop.duckdb\n"),
            Kind::DuckDb {
                path: folder.join("data/shop.duckdb")
            }
        );
        for left in ["md:shop", "https://x/y.parquet", ":memory:", "s3://b/f.parquet"] {
            assert_eq!(
                anchored(&format!("[d]\ntype = duckdb\npath = {left}\n")),
                Kind::DuckDb { path: left.into() },
                "{left}"
            );
        }
        let absolute = std::env::temp_dir().join("shop.db");
        assert_eq!(
            anchored(&format!("[s]\ntype = sqlite\npath = {}\n", absolute.display())),
            Kind::Sqlite { path: absolute }
        );
        let Kind::Access { path, .. } = anchored("[a]\ntype = access\npath = old.mdb\n") else {
            panic!()
        };
        assert_eq!(path, folder.join("old.mdb"));
        let Kind::DuckLake(lake) = anchored("[l]\ntype = ducklake\ncatalog = sqlite:meta.sqlite\ndata_path = files/\n")
        else {
            panic!()
        };
        assert_eq!(lake.catalog, format!("sqlite:{}", folder.join("meta.sqlite").display()));
        assert_eq!(lake.data_path.unwrap(), folder.join("files/").display().to_string());

        // Without an allowance the path stays as written.
        let mut c = connection("[s]\ntype = sqlite\npath = shop.db\n");
        anchor_paths(&mut c, folder);
        assert_eq!(c.kind, Kind::Sqlite { path: "shop.db".into() });
    }
}
