//! DuckDB through the installed CLI (DB-007, D-029). Only the target, its
//! label, and the detected CLI version live between queries, so an idle
//! gridpnt holds no lock on the file.

mod catalog;
use super::csv;
mod plan;
mod process;
mod statement;
mod values;
mod version;

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{ChildStdout, Command};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::{Backend, Cancel, CatalogNode, Limits, Result, ResultSet};
use process::{Operation, TempDir};
use statement::Plan;
use version::Version;

/// DuckDB's own time limit is set this much past gridpnt's, so gridpnt's
/// timeout message comes first. DuckDB's limit matters only if gridpnt has
/// gone (its terminal closed, say) and nothing else would stop the query.
const ENGINE_TIMEOUT_GRACE: Duration = Duration::from_secs(5);
const METADATA_LIMIT: usize = 50_000;

enum Source {
    Database {
        path: PathBuf,
        db_name: String,
    },
    MotherDuck {
        uri: String,
        db_name: String,
    },
    DataFile {
        path_literal: String,
        view: String,
        reader: &'static str,
        is_tsv: bool,
        remote: bool,
    },
}

pub struct DuckDb {
    source: Source,
    version: Version,
    label: String,
    cancelled: Arc<AtomicBool>,
}

/// SQLite remains the fallback for files without a recognised extension or header.
pub fn recognizes(path: &Path) -> bool {
    if let Some(raw) = path.to_str()
        && (is_motherduck_uri(raw) || is_remote_url(raw))
    {
        return true;
    }
    reader_for(path).is_some() || has_magic(path)
}

pub fn is_motherduck_uri(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.starts_with("md:") || trimmed.starts_with("motherduck:")
}

pub fn is_remote_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.starts_with("https://")
        || trimmed.starts_with("http://")
        || trimmed.starts_with("s3://")
        || trimmed.starts_with("gs://")
        || trimmed.starts_with("r2://")
        || trimmed.starts_with("hf://")
}

pub fn validate_motherduck_uri(raw: &str) -> Result<(String, Option<String>)> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix("md:")
        .or_else(|| trimmed.strip_prefix("motherduck:"))
        .ok_or("MotherDuck URI must start with `md:` or `motherduck:`")?;
    let low = trimmed.to_ascii_lowercase();
    if low.contains("motherduck_token=") || low.contains("token=") {
        return Err("MotherDuck URI must not embed tokens; export MOTHERDUCK_TOKEN in the environment instead".into());
    }
    if trimmed.contains(['\r', '\n', '\0']) {
        return Err("MotherDuck URI contains invalid control characters".into());
    }
    let (db_part, _) = rest.split_once('?').unwrap_or((rest, ""));
    let db_name = db_part.trim().trim_start_matches('/').to_string();
    let db_opt = (!db_name.is_empty()).then_some(db_name);
    Ok((trimmed.to_string(), db_opt))
}

pub fn parse_remote_data_url(raw: &str) -> Result<(&'static str, bool, String)> {
    let trimmed = raw.trim();
    if trimmed.contains(['\r', '\n', '\0']) {
        return Err("remote DuckDB URL contains invalid control characters".into());
    }
    let Some((scheme, after_scheme)) = trimmed.split_once("://") else {
        return Err("remote DuckDB URL must include a scheme (`https://`, `s3://`, `gs://`, `r2://`, `hf://`)".into());
    };
    let authority = after_scheme.split('/').next().unwrap_or("");
    if authority.contains('@') {
        return Err("remote DuckDB URL must not embed credentials (`user:pass@host`)".into());
    }
    if scheme.eq_ignore_ascii_case("http") {
        let host = authority.split(':').next().unwrap_or("");
        if !matches!(host, "127.0.0.1" | "localhost" | "[::1]") {
            return Err(format!(
                "refusing plain HTTP remote DuckDB URL to non-local host `{host}` (use `https://`)"
            ));
        }
    }
    let path_without_query = after_scheme.split(['?', '#']).next().unwrap_or(after_scheme);
    if path_without_query.contains(['*', '?', '[']) {
        return Err("DuckDB remote URLs cannot contain glob characters (*, ?, [)".into());
    }
    let file_name = path_without_query
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .ok_or("remote DuckDB URL must point to a .parquet, .csv, .tsv, or .json file")?;
    let file_path = Path::new(file_name);
    let (reader, is_tsv) = reader_for(file_path).ok_or_else(|| {
        format!("unsupported remote file `{file_name}` (expected .parquet, .csv, .tsv, .json, .jsonl, or .ndjson)")
    })?;
    let stem = file_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .ok_or("missing DuckDB view name for remote URL")?;
    Ok((reader, is_tsv, stem.to_string()))
}

fn has_magic(path: &Path) -> bool {
    let mut header = [0; 12];
    path.is_file() && File::open(path).and_then(|mut f| f.read_exact(&mut header)).is_ok() && &header[8..] == b"DUCK"
}

fn reader_for(path: &Path) -> Option<(&'static str, bool)> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "parquet" => Some(("read_parquet", false)),
        "csv" => Some(("read_csv", false)),
        "tsv" => Some(("read_csv", true)),
        "json" | "jsonl" | "ndjson" => Some(("read_json", false)),
        _ => None,
    }
}

fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

impl DuckDb {
    pub fn open(path: &Path) -> Result<Self> {
        let version = version::check()?;
        if let Some(raw) = path.to_str() {
            if is_motherduck_uri(raw) {
                let (uri, requested_db) = validate_motherduck_uri(raw)?;
                let label = requested_db.clone().unwrap_or_else(|| uri.clone());
                let mut db = Self {
                    source: Source::MotherDuck {
                        uri,
                        db_name: requested_db.clone().unwrap_or_default(),
                    },
                    version,
                    label,
                    cancelled: Arc::default(),
                };
                if requested_db.is_none() {
                    let operation = Operation::start(&db.cancelled, Duration::from_secs(30));
                    let out = db.raw_csv("SELECT current_database()", 1, &operation)?;
                    let discovered = out
                        .rows
                        .first()
                        .and_then(|r| r.first())
                        .and_then(|c| c.clone())
                        .unwrap_or_default();
                    if let Source::MotherDuck {
                        db_name: ref mut slot, ..
                    } = db.source
                    {
                        *slot = discovered;
                    }
                }
                return Ok(db);
            }
            if is_remote_url(raw) {
                let (reader, is_tsv, view) = parse_remote_data_url(raw)?;
                return Ok(Self {
                    source: Source::DataFile {
                        path_literal: literal(raw.trim()),
                        view: view.clone(),
                        reader,
                        is_tsv,
                        remote: true,
                    },
                    version,
                    label: view,
                    cancelled: Arc::default(),
                });
            }
        }

        let path = std::path::absolute(path).map_err(|e| e.to_string())?;
        let file = path
            .metadata()
            .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        if !file.is_file() {
            return Err(format!("{} is not a regular file", path.display()));
        }
        let label = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if has_magic(&path) {
            let mut db = Self {
                source: Source::Database {
                    path,
                    db_name: String::new(),
                },
                version,
                label,
                cancelled: Arc::default(),
            };
            // Discover the exact catalog name DuckDB assigns (which differs from
            // the filename stem for dotted or reserved names like `temp.duckdb`)
            // and fail early on corrupt or incompatible-version files.
            let operation = Operation::start(&db.cancelled, Duration::from_secs(30));
            let out = db.raw_csv("SELECT current_database()", 1, &operation)?;
            let db_name = out
                .rows
                .first()
                .and_then(|r| r.first())
                .and_then(|c| c.clone())
                .unwrap_or_default();
            if let Source::Database {
                db_name: ref mut slot, ..
            } = db.source
            {
                *slot = db_name;
            }
            Ok(db)
        } else if let Some((reader, is_tsv)) = reader_for(&path) {
            let text = path.to_str().ok_or("DuckDB needs a UTF-8 data file path")?;
            // These characters trigger glob expansion while DuckDB binds the view,
            // before safe mode can restrict access to the one selected file.
            if text.contains(['*', '?', '[']) {
                return Err("DuckDB data file paths cannot contain glob characters (*, ?, [)".into());
            }
            let view = path
                .file_stem()
                .and_then(|s| s.to_str())
                .ok_or("missing DuckDB view name")?;
            Ok(Self {
                source: Source::DataFile {
                    path_literal: literal(text),
                    view: view.into(),
                    reader,
                    is_tsv,
                    remote: false,
                },
                version,
                label,
                cancelled: Arc::default(),
            })
        } else {
            Err(format!(
                "{} is not a DuckDB database or a supported data file",
                path.display()
            ))
        }
    }

    pub fn with_label(mut self, label: String) -> Self {
        self.label = label;
        self
    }

    fn command(&self, sql: &str, null: &str, time_limit: Duration, temp_dir: &Path) -> Result<Command> {
        let mut cmd = Command::new("duckdb");
        match &self.source {
            Source::Database { path, .. } => cmd.arg(path).arg("-readonly"),
            Source::MotherDuck { .. } | Source::DataFile { .. } => cmd.arg(":memory:"),
        };
        if self.version >= (1, 5, 1) {
            cmd.arg("-no-init");
        } else {
            cmd.args(["-init", version::NULL_DEVICE]);
        }
        if self.version >= (2, 0, 0) {
            cmd.arg("-no-agent");
        }
        cmd.args(["-bail", "-csv", "-header", "-nullvalue", null]);
        for setting in [
            "SET autoload_known_extensions = false",
            "SET autoinstall_known_extensions = false",
            "SET allow_community_extensions = false",
            "SET allow_persistent_secrets = false",
        ] {
            cmd.arg("-cmd").arg(setting);
        }
        if self.version >= (1, 5, 0) {
            // Warnings go to stdout and would corrupt CSV output (e.g. `SHOW t` on 2.0.1).
            cmd.arg("-cmd").arg("SET logging_level = 'error'");
        }
        if self.version >= (2, 0, 0) {
            cmd.arg("-cmd")
                .arg(format!("SET max_execution_time = {}", time_limit.as_millis()));
        }
        let temp_str = temp_dir
            .to_str()
            .ok_or("DuckDB temporary directory path must be valid UTF-8")?;
        cmd.arg("-cmd")
            .arg(format!("SET temp_directory = {}", literal(temp_str)));

        match &self.source {
            Source::DataFile {
                path_literal,
                view,
                reader,
                is_tsv,
                remote,
            } => {
                if *remote {
                    // Explicit pre-installed `httpfs` load for remote URLs; never auto-installs.
                    cmd.arg("-cmd").arg("LOAD httpfs");
                }
                let name = self.quote_ident(view);
                let options = if *is_tsv {
                    "hive_partitioning = false, delim = '\\t'"
                } else {
                    "hive_partitioning = false"
                };
                cmd.arg("-cmd").arg(format!(
                    "CREATE VIEW {name} AS SELECT * FROM {reader}({path_literal}, {options})"
                ));
                cmd.arg("-cmd").arg(format!("SET allowed_paths = [{path_literal}]"));
            }
            Source::MotherDuck { uri, db_name } => {
                // Explicit pre-installed `motherduck` extension load + read-only ATTACH.
                cmd.arg("-cmd").arg("LOAD motherduck");
                cmd.arg("-cmd").arg(format!("ATTACH {} (READ_ONLY)", literal(uri)));
                if !db_name.is_empty() {
                    cmd.arg("-cmd").arg(format!("USE {}", self.quote_ident(db_name)));
                }
            }
            Source::Database { .. } => {}
        }
        // The CLI applies these options from left to right. Safe mode locks the
        // configuration on 1.5+; older releases need an explicit lock too.
        cmd.arg("-cmd").arg(".safe_mode");
        if self.version < (1, 5, 0) {
            cmd.arg("-cmd").arg("SET lock_configuration = true");
        }
        cmd.arg("-c").arg(sql);
        Ok(cmd)
    }

    fn raw_csv(&self, sql: &str, cap: usize, operation: &Operation) -> Result<csv::Output> {
        let null = random_null_marker()?;
        self.raw_sql(sql, &null, operation, |stdout| csv::read(stdout, &null, cap))
    }

    fn raw_sql(
        &self,
        sql: &str,
        null: &str,
        operation: &Operation,
        read: impl FnOnce(BufReader<&mut ChildStdout>) -> Result<csv::Output>,
    ) -> Result<csv::Output> {
        let time_limit = operation.remaining()? + ENGINE_TIMEOUT_GRACE;
        let temp = TempDir::create()?;
        let cmd = self.command(sql, null, time_limit, temp.path())?;
        // Keep `temp` alive until `operation.run` has reaped the child process.
        let outcome = operation.run(cmd, read);
        drop(temp);
        outcome
    }
}

fn random_null_marker() -> Result<String> {
    let mut random = [0; 16];
    getrandom::getrandom(&mut random).map_err(|e| format!("no randomness available: {e}"))?;
    Ok(format!("gridpnt_null_{:032x}", u128::from_be_bytes(random)))
}

impl Backend for DuckDb {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        self.catalog(path)
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        match (&self.source, path) {
            (Source::Database { db_name, .. } | Source::MotherDuck { db_name, .. }, [schema, name]) => {
                // Qualify with the database name whenever a schema matches the
                // database name or a built-in catalog (`temp`, `system`, `memory`).
                let collides = (!db_name.is_empty() && schema.eq_ignore_ascii_case(db_name))
                    || matches!(schema.to_ascii_lowercase().as_str(), "temp" | "system" | "memory");
                if collides && !db_name.is_empty() {
                    Some(format!(
                        "{}.{}.{}",
                        self.quote_ident(db_name),
                        self.quote_ident(schema),
                        self.quote_ident(name)
                    ))
                } else {
                    Some(format!("{}.{}", self.quote_ident(schema), self.quote_ident(name)))
                }
            }
            (Source::DataFile { view, .. }, [name]) if name == view => Some(self.quote_ident(name)),
            _ => None,
        }
    }

    fn query(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        if sql.trim_start().starts_with('.') {
            return Err("refused: DuckDB shell commands cannot be run as SQL".into());
        }
        let operation = Operation::start(&self.cancelled, limits.timeout);
        match statement::prepare(sql, limits.row_cap) {
            Plan::Explain { wrapped, original } => {
                let null = random_null_marker()?;
                let output = self
                    .raw_sql(&wrapped, &null, &operation, |stdout| {
                        plan::read(stdout, limits.row_cap, &wrapped, &original)
                    })
                    .map_err(|e| statement::clean_error(&e, false))?;
                operation.remaining()?;
                Ok(values::result(output, None))
            }
            Plan::Query {
                wrapped,
                describe,
                describe_fallback,
                has_pivot,
            } => {
                let output = self
                    .raw_csv(&wrapped, limits.row_cap, &operation)
                    .map_err(|e| statement::clean_error(&e, has_pivot))?;
                // Primary DESCRIBE keeps duplicate column names; fallback handles
                // headerless empty SHOW results on DuckDB < 2.0.
                let described = self
                    .raw_csv(&describe, METADATA_LIMIT, &operation)
                    .ok()
                    .or_else(|| self.raw_csv(&describe_fallback, METADATA_LIMIT, &operation).ok());
                operation.remaining()?;
                Ok(values::result(output, described))
            }
        }
    }

    fn canceller(&self) -> Cancel {
        let cancelled = Arc::clone(&self.cancelled);
        Box::new(move || cancelled.store(true, Ordering::SeqCst))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_motherduck_uris_and_refuses_embedded_tokens() {
        assert!(is_motherduck_uri("md:sample_data"));
        assert!(is_motherduck_uri("motherduck:analytics"));
        assert!(recognizes(Path::new("md:sample_data")));
        assert_eq!(
            validate_motherduck_uri("md:sample_data").unwrap(),
            ("md:sample_data".into(), Some("sample_data".into()))
        );
        assert_eq!(validate_motherduck_uri("md:").unwrap(), ("md:".into(), None));
        assert!(validate_motherduck_uri("md:db?motherduck_token=eyJsecret").is_err());
        assert!(validate_motherduck_uri("motherduck:db?token=abc").is_err());
    }

    #[test]
    fn validates_remote_data_urls_and_refuses_invalid_inputs() {
        assert!(recognizes(Path::new("s3://bucket/path/sales.parquet")));
        assert!(recognizes(Path::new("https://cdn.example.com/data/events.jsonl")));
        assert_eq!(
            parse_remote_data_url("s3://bucket/path/sales.parquet").unwrap(),
            ("read_parquet", false, "sales".into())
        );
        assert_eq!(
            parse_remote_data_url("https://cdn.example.com/data/events.tsv?v=2").unwrap(),
            ("read_csv", true, "events".into())
        );
        assert_eq!(
            parse_remote_data_url("http://127.0.0.1:8080/test.csv").unwrap(),
            ("read_csv", false, "test".into())
        );
        assert!(parse_remote_data_url("http://example.com/sales.parquet").is_err());
        assert!(parse_remote_data_url("https://user:pass@example.com/sales.parquet").is_err());
        assert!(parse_remote_data_url("s3://bucket/sales_*.parquet").is_err());
        assert!(parse_remote_data_url("https://example.com/file.exe").is_err());
    }
}
