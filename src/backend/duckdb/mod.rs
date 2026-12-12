//! DuckDB through the installed CLI (DB-007, D-029). Only the target, its
//! label, and the detected CLI version live between queries, so an idle
//! gridpnt holds no lock on the file.
//!
//! Besides databases, it opens data files (Parquet, CSV, TSV, JSON), Excel
//! workbooks (`.xlsx`, one view per sheet) and Delta Lake or Apache Iceberg
//! table directories (DB-038). Workbooks and tables need DuckDB's `excel`,
//! `delta` or `iceberg` extension installed beforehand: gridpnt loads it by
//! name and never installs anything.

mod catalog;
mod lake;
mod spatial;
use super::csv;
mod plan;
mod process;
mod statement;
mod values;
mod version;
mod xlsx;

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{ChildStdout, Command};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use super::{Backend, Cancel, CatalogNode, Limits, Result, ResultSet, billing};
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
    /// Files or a table directory read through table functions, as views.
    DataFile {
        /// Each view, and the table function call behind it, such as
        /// `read_xlsx('book.xlsx', sheet = 'People')`.
        views: Vec<(String, String)>,
        /// What DuckDB may read once the views exist.
        access: Access,
        /// Pre-installed extensions to load first.
        extensions: Vec<&'static str>,
        /// Credentials for remote files (Azure's credential chain).
        secrets: Secrets,
    },
    /// A lakehouse catalog attached read-only: DuckLake or an Iceberg REST
    /// catalog. (DB-048)
    Catalog(lake::Lake),
}

/// What a data file's DuckDB may read in safe mode.
enum Access {
    /// `allowed_paths`: exactly these files or URLs (SQL literals), such as
    /// a shapefile and its sidecar files.
    Files(Vec<String>),
    /// `allowed_directories`: everything under these directories or URL
    /// prefixes (SQL literals ending in a separator).
    Directories(Vec<String>),
}

impl Access {
    fn setting(&self) -> String {
        match self {
            Access::Files(literals) => format!("SET allowed_paths = [{}]", literals.join(", ")),
            Access::Directories(literals) => format!("SET allowed_directories = [{}]", literals.join(", ")),
        }
    }
}

/// Credentials DuckDB needs, created before safe mode. The statements reach
/// DuckDB on standard input, never as arguments, and the values they carry
/// are cut out of any error before it is shown. (SAFE-009)
#[derive(Default)]
struct Secrets {
    /// `CREATE SECRET ...` statements.
    statements: Vec<String>,
    /// The secret values inside them.
    values: Vec<String>,
}

impl Secrets {
    /// `error` with every secret value replaced.
    fn redact(&self, error: String) -> String {
        self.values
            .iter()
            .filter(|value| !value.is_empty())
            .fold(error, |error, value| error.replace(value.as_str(), "[secret]"))
    }
}

/// A table directory DuckDB reads with an extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TableFormat {
    Delta,
    Iceberg,
}

pub struct DuckDb {
    source: Source,
    version: Version,
    label: String,
    cancelled: Arc<AtomicBool>,
    /// Another backend's cancel counter and its value when that backend's
    /// query began (see `process::Operation::watching`).
    outer: Option<(Arc<AtomicU64>, u64)>,
}

/// SQLite remains the fallback for files without a recognised extension or header.
pub fn recognizes(path: &Path) -> bool {
    if let Some(raw) = path.to_str()
        && (is_motherduck_uri(raw) || is_remote_url(raw))
    {
        return true;
    }
    reader_for(path).is_some()
        || is_workbook(path)
        || spatial::is_spatial(path)
        || table_format(path).is_some()
        || has_magic(path)
}

fn is_workbook(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("xlsx"))
}

/// A Delta Lake table keeps its log in `_delta_log`; an Iceberg table keeps
/// `*.metadata.json` files in `metadata`.
fn table_format(path: &Path) -> Option<TableFormat> {
    if !path.is_dir() {
        return None;
    }
    if path.join("_delta_log").is_dir() {
        return Some(TableFormat::Delta);
    }
    let metadata = std::fs::read_dir(path.join("metadata")).ok()?;
    let has_metadata = metadata
        .filter_map(|entry| entry.ok())
        .any(|entry| entry.file_name().to_string_lossy().ends_with(".metadata.json"));
    has_metadata.then_some(TableFormat::Iceberg)
}

/// The newest `*.metadata.json` of an Iceberg table without a version hint,
/// by the number its name starts with (`v3.metadata.json`,
/// `00003-<uuid>.metadata.json`), without the suffix.
fn latest_iceberg_version(dir: &Path) -> Option<String> {
    let number = |name: &str| -> u64 {
        let digits: String = name
            .trim_start_matches('v')
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        digits.parse().unwrap_or(0)
    };
    std::fs::read_dir(dir.join("metadata"))
        .ok()?
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.strip_suffix(".metadata.json").map(str::to_string)
        })
        .max_by_key(|name| (number(name), name.clone()))
}

/// Whether `sql` names `view`: bare, double-quoted, or in a string literal.
pub(crate) fn mentions(sql: &str, view: &str) -> bool {
    let sql = sql.to_lowercase();
    let view = view.to_lowercase();
    sql.contains(&view) || sql.contains(&view.replace('"', "\"\"")) || sql.contains(&view.replace('\'', "''"))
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
        || azure_location(trimmed).is_some()
}

/// An Azure storage URL (`az://`, `azure://`, `abfss://`), as its scheme
/// and the rest. (DB-048)
fn azure_location(raw: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = raw.split_once("://")?;
    matches!(scheme.to_ascii_lowercase().as_str(), "az" | "azure" | "abfss").then_some((scheme, rest))
}

/// Azure storage credentials: a connection string from
/// `AZURE_STORAGE_CONNECTION_STRING` (Azurite's, say), else Azure's own
/// credential chain (environment, managed identity, `az login`) for the
/// account the URL or `AZURE_STORAGE_ACCOUNT` names. (SAFE-009)
fn azure_secret(scheme: &str, rest: &str) -> Result<Secrets> {
    if let Ok(connection) = std::env::var("AZURE_STORAGE_CONNECTION_STRING")
        && !connection.trim().is_empty()
    {
        let connection = connection.trim().to_string();
        let mut values = vec![connection.clone()];
        values.extend(
            connection
                .split(';')
                .filter_map(|part| part.split_once('='))
                .filter(|(key, _)| {
                    key.eq_ignore_ascii_case("AccountKey") || key.eq_ignore_ascii_case("SharedAccessSignature")
                })
                .map(|(_, value)| value.to_string()),
        );
        return Ok(Secrets {
            statements: vec![format!(
                "CREATE SECRET gridpnt_azure (TYPE azure, CONNECTION_STRING {})",
                literal(&connection)
            )],
            values,
        });
    }
    let account = lake::azure_account(scheme, rest)?;
    Ok(Secrets {
        statements: vec![format!(
            "CREATE SECRET gridpnt_azure (TYPE azure, PROVIDER credential_chain, ACCOUNT_NAME {})",
            literal(&account)
        )],
        values: Vec::new(),
    })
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
        return Err(
            "remote DuckDB URL must include a scheme (`https://`, `s3://`, `gs://`, `r2://`, `hf://`, `az://`, `abfss://`)".into(),
        );
    };
    let authority = after_scheme.split('/').next().unwrap_or("");
    // `abfss://container@account.dfs.core.windows.net/` names a container,
    // not a user, before its `@`.
    let container_at = scheme.eq_ignore_ascii_case("abfss")
        && authority.split_once('@').is_some_and(|(container, host)| {
            !container.is_empty()
                && container
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && !host.contains('@')
        });
    if authority.contains('@') && !container_at {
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
        .ok_or("remote DuckDB URL must point to a .parquet, .csv, .tsv, .json or .avro file")?;
    let file_path = Path::new(file_name);
    let (reader, is_tsv) = reader_for(file_path).ok_or_else(|| {
        format!(
            "unsupported remote file `{file_name}` (expected .parquet, .csv, .tsv, .json, .jsonl, .ndjson or .avro)"
        )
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
        "avro" => Some(("read_avro", false)),
        _ => None,
    }
}

/// The extension a reader comes from, when it is not built in.
fn reader_extension(reader: &str) -> Option<&'static str> {
    (reader == "read_avro").then_some("avro")
}

pub(crate) fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// The table function call that reads a data file.
fn file_reader(reader: &str, path_literal: &str, is_tsv: bool) -> String {
    if reader == "read_avro" {
        return format!("read_avro({path_literal})");
    }
    let options = if is_tsv {
        "hive_partitioning = false, delim = '\\t'"
    } else {
        "hive_partitioning = false"
    };
    format!("{reader}({path_literal}, {options})")
}

/// These characters trigger glob expansion while DuckDB binds a view,
/// before safe mode can restrict access to the one selected path.
fn refuse_globs(text: &str) -> Result<()> {
    if text.contains(['*', '?', '[']) {
        return Err("DuckDB data file paths cannot contain glob characters (*, ?, [)".into());
    }
    Ok(())
}

/// A workbook's views, one per sheet, read with the `excel` extension.
fn workbook_source(path: &Path) -> Result<Source> {
    let text = path.to_str().ok_or("DuckDB needs a UTF-8 workbook path")?;
    refuse_globs(text)?;
    let path_literal = literal(text);
    let views = match xlsx::sheet_names(path) {
        Ok(sheets) => sheets
            .into_iter()
            .map(|sheet| {
                let call = format!("read_xlsx({path_literal}, sheet = {})", literal(&sheet));
                (sheet, call)
            })
            .collect(),
        // A workbook gridpnt cannot list still shows its first sheet.
        Err(_) => {
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("sheet");
            vec![(stem.to_string(), format!("read_xlsx({path_literal})"))]
        }
    };
    Ok(Source::DataFile {
        views,
        access: Access::Files(vec![path_literal]),
        extensions: vec!["excel"],
        secrets: Secrets::default(),
    })
}

/// A table directory's one view, named after the directory, and that name.
fn table_source(path: &Path) -> Result<(Source, String)> {
    let format = table_format(path)
        .ok_or_else(|| format!("{} is a directory, not a Delta Lake or Iceberg table", path.display()))?;
    let text = path.to_str().ok_or("DuckDB needs a UTF-8 table path")?;
    refuse_globs(text)?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("missing DuckDB view name")?
        .to_string();
    let dir = literal(text);
    let (call, extension) = match format {
        TableFormat::Delta => (format!("delta_scan({dir})"), "delta"),
        TableFormat::Iceberg => {
            // Without a version hint, read the newest metadata file.
            let hinted = path.join("metadata").join("version-hint.text").is_file();
            let version_args = match latest_iceberg_version(path) {
                Some(latest) if !hinted => format!(
                    ", version = {}, version_name_format = '%s%s.metadata.json'",
                    literal(&latest)
                ),
                _ => String::new(),
            };
            (
                format!("iceberg_scan({dir}, allow_moved_paths = true{version_args})"),
                "iceberg",
            )
        }
    };
    let source = Source::DataFile {
        views: vec![(name.clone(), call)],
        access: Access::Directories(vec![literal(&format!("{text}{}", std::path::MAIN_SEPARATOR))]),
        extensions: vec![extension],
        secrets: Secrets::default(),
    };
    Ok((source, name))
}

/// A clearer message for an extension DuckDB does not have installed.
fn extension_hint(extension: &str, error: String) -> String {
    if !(error.contains("Extension \"") && error.contains("not found")) {
        return error;
    }
    let (missing, install) = match extension {
        // Iceberg reads its Avro manifest files through the avro extension,
        // which it loads itself and cannot load unless it is installed.
        "iceberg" => (
            "iceberg extension, or the avro extension it needs,".to_string(),
            "INSTALL iceberg; INSTALL avro".to_string(),
        ),
        other => (format!("{other} extension"), format!("INSTALL {other}")),
    };
    format!(
        "DuckDB's {missing} is not installed. Run `duckdb -c \"{install}\"` once; gridpnt never installs extensions."
    )
}

impl DuckDb {
    /// A MotherDuck connection that has started nothing, the installed
    /// DuckDB included: for tests of what it says it costs, which send it
    /// nothing.
    #[cfg(test)]
    pub(crate) fn unconnected(path: &Path) -> Self {
        let uri = path.to_string_lossy().into_owned();
        DuckDb {
            source: Source::MotherDuck {
                uri: uri.clone(),
                db_name: String::new(),
            },
            version: version::MINIMUM,
            label: uri,
            cancelled: Arc::default(),
            outer: None,
        }
    }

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
                    outer: None,
                };
                if requested_db.is_none() {
                    let operation =
                        Operation::start(&db.cancelled, Duration::from_secs(30)).watching(db.outer.as_ref());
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
                let path_literal = literal(raw.trim());
                // Remote files need the pre-installed `httpfs`, or `azure`
                // for Azure storage, which signs in through its credentials.
                let (store, secrets) = match azure_location(raw.trim()) {
                    Some((scheme, rest)) => ("azure", azure_secret(scheme, rest)?),
                    None => ("httpfs", Secrets::default()),
                };
                let mut extensions = vec![store];
                extensions.extend(reader_extension(reader));
                let source = Source::DataFile {
                    views: vec![(view.clone(), file_reader(reader, &path_literal, is_tsv))],
                    access: Access::Files(vec![path_literal]),
                    extensions,
                    secrets,
                };
                if store == "azure" || reader == "read_avro" {
                    return Self::checked(source, version, view);
                }
                return Ok(Self {
                    source,
                    version,
                    label: view,
                    cancelled: Arc::default(),
                    outer: None,
                });
            }
        }

        let path = std::path::absolute(path).map_err(|e| e.to_string())?;
        let file = path
            .metadata()
            .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        if file.is_dir() {
            return Self::open_table(path, version);
        }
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
                outer: None,
            };
            // Discover the exact catalog name DuckDB assigns (which differs from
            // the filename stem for dotted or reserved names like `temp.duckdb`)
            // and fail early on corrupt or incompatible-version files.
            let operation = Operation::start(&db.cancelled, Duration::from_secs(30)).watching(db.outer.as_ref());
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
        } else if is_workbook(&path) {
            Self::open_workbook(path, version, label)
        } else if spatial::is_spatial(&path) {
            Self::checked(spatial::source(&path)?, version, label)
        } else if let Some((reader, is_tsv)) = reader_for(&path) {
            let text = path.to_str().ok_or("DuckDB needs a UTF-8 data file path")?;
            refuse_globs(text)?;
            let view = path
                .file_stem()
                .and_then(|s| s.to_str())
                .ok_or("missing DuckDB view name")?;
            let path_literal = literal(text);
            let source = Source::DataFile {
                views: vec![(view.into(), file_reader(reader, &path_literal, is_tsv))],
                access: Access::Files(vec![path_literal]),
                extensions: reader_extension(reader).into_iter().collect(),
                secrets: Secrets::default(),
            };
            if reader == "read_avro" {
                return Self::checked(source, version, label);
            }
            Ok(Self {
                source,
                version,
                label,
                cancelled: Arc::default(),
                outer: None,
            })
        } else {
            Err(format!(
                "{} is not a DuckDB database or a supported data file",
                path.display()
            ))
        }
    }

    /// An Excel workbook: one view per sheet, read by the `excel` extension.
    fn open_workbook(path: PathBuf, version: Version, label: String) -> Result<Self> {
        Self::checked(workbook_source(&path)?, version, label)
    }

    /// A Delta Lake or Apache Iceberg table directory, read by its extension.
    fn open_table(path: PathBuf, version: Version) -> Result<Self> {
        let (source, name) = table_source(&path)?;
        Self::checked(source, version, name)
    }

    /// Views over remote files whose URLs are credentials in themselves
    /// (presigned URLs from Delta Sharing): each URL is allowed exactly,
    /// travels only on standard input, and is cut out of errors. `views`
    /// pairs a view's name with the query behind it. (DB-048, SAFE-009)
    pub(crate) fn over_presigned_files(
        label: String,
        views: Vec<(String, String)>,
        urls: Vec<String>,
        outer: (Arc<AtomicU64>, u64),
    ) -> Result<Self> {
        Ok(Self {
            source: Source::DataFile {
                views,
                access: Access::Files(urls.iter().map(|url| literal(url)).collect()),
                extensions: vec!["httpfs"],
                secrets: Secrets {
                    statements: Vec::new(),
                    values: urls,
                },
            },
            version: version::check()?,
            label,
            cancelled: Arc::default(),
            outer: Some(outer),
        })
    }

    /// A DuckLake, attached read-only. (DB-048)
    pub fn open_ducklake(cfg: &crate::config::DuckLake) -> Result<Self> {
        let lake = lake::ducklake(cfg)?;
        let label = lake.name.clone();
        Self::checked(Source::Catalog(lake), version::check()?, label)
    }

    /// An Iceberg REST catalog (or AWS Glue or S3 Tables), attached
    /// read-only. (DB-048)
    pub fn open_iceberg(cfg: &crate::config::Iceberg) -> Result<Self> {
        let lake = lake::iceberg(cfg)?;
        let label = lake.name.clone();
        Self::checked(Source::Catalog(lake), version::check()?, label)
    }

    /// A source that needs an extension, checked once on opening so a
    /// missing extension, a catalog it cannot reach, or a table it cannot
    /// read says so at once.
    fn checked(source: Source, version: Version, label: String) -> Result<Self> {
        let extensions: Vec<&'static str> = match &source {
            Source::DataFile { extensions, .. } => extensions.clone(),
            Source::Catalog(lake) => lake.extensions.clone(),
            _ => Vec::new(),
        };
        let db = Self {
            source,
            version,
            label,
            cancelled: Arc::default(),
            outer: None,
        };
        let operation = Operation::start(&db.cancelled, Duration::from_secs(30)).watching(db.outer.as_ref());
        db.raw_csv("SELECT 1", 1, &operation).map_err(|e| {
            // The extension the error names, else the first one needed.
            let missing = extensions
                .iter()
                .find(|name| e.contains(&format!("{name}.duckdb_extension")))
                .or(extensions.first())
                .copied()
                .unwrap_or("");
            extension_hint(missing, e)
        })?;
        Ok(db)
    }

    /// The credentials this source gives DuckDB, if any.
    fn secrets(&self) -> &Secrets {
        static NONE: Secrets = Secrets {
            statements: Vec::new(),
            values: Vec::new(),
        };
        match &self.source {
            Source::DataFile { secrets, .. } => secrets,
            Source::Catalog(lake) => &lake.secrets,
            Source::Database { .. } | Source::MotherDuck { .. } => &NONE,
        }
    }

    pub fn with_label(mut self, label: String) -> Self {
        self.label = label;
        self
    }

    /// The DuckDB command for `sql`, and what to write to its standard input.
    ///
    /// Settings and extension loads are arguments. The rest runs in order:
    /// credentials, the attach, the allowlist, safe mode, the views, then
    /// `sql`. Without credentials these are `-cmd` arguments and `-c`; with
    /// them, all of it goes on standard input instead, so no secret is ever
    /// an argument, with the credentials' own output discarded. (SAFE-009)
    fn command(
        &self,
        sql: &str,
        null: &str,
        time_limit: Duration,
        temp_dir: &Path,
    ) -> Result<(Command, Option<Vec<u8>>)> {
        let mut cmd = crate::backend::proxy::command("duckdb").map_err(|e| format!("cannot run duckdb: {e}"))?;
        match &self.source {
            Source::Database { path, .. } => cmd.arg(path).arg("-readonly"),
            Source::MotherDuck { .. } | Source::DataFile { .. } | Source::Catalog(_) => cmd.arg(":memory:"),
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

        let no_secrets = Secrets::default();
        let mut secrets = &no_secrets;
        let mut steps: Vec<String> = Vec::new();
        // Views are made after safe mode, so even what binding one reads (a
        // table's metadata, a workbook's sheet) stays within the allowed path.
        let mut views_to_make = Vec::new();
        match &self.source {
            Source::DataFile {
                views,
                access,
                extensions,
                secrets: own,
            } => {
                for extension in extensions {
                    // Loaded by name from those already installed; never installed here.
                    cmd.arg("-cmd").arg(format!("LOAD {extension}"));
                }
                secrets = own;
                for (view, call) in views {
                    // Making a view reads its source, so a workbook's many
                    // sheets become views only when this SQL names them.
                    if views.len() == 1 || mentions(sql, view) {
                        let name = self.quote_ident(view);
                        views_to_make.push(format!("CREATE VIEW {name} AS SELECT * FROM {call}"));
                    }
                }
                steps.push(access.setting());
            }
            Source::MotherDuck { uri, db_name } => {
                // Explicit pre-installed `motherduck` extension load + read-only ATTACH.
                cmd.arg("-cmd").arg("LOAD motherduck");
                steps.push(format!("ATTACH {} (READ_ONLY)", literal(uri)));
                if !db_name.is_empty() {
                    steps.push(format!("USE {}", self.quote_ident(db_name)));
                }
            }
            Source::Catalog(lake) => {
                for extension in &lake.extensions {
                    cmd.arg("-cmd").arg(format!("LOAD {extension}"));
                }
                secrets = &lake.secrets;
                steps.push(lake.attach.clone());
                if let Some(target) = &lake.use_target {
                    steps.push(format!("USE {target}"));
                }
                steps.push(lake.access.setting());
            }
            Source::Database { .. } => {}
        }
        // Safe mode locks the configuration on 1.5+; older releases need an
        // explicit lock too.
        steps.push(".safe_mode".into());
        if self.version < (1, 5, 0) {
            steps.push("SET lock_configuration = true".into());
        }
        steps.extend(views_to_make);
        // Hidden values (presigned URLs in views, say) also keep the whole
        // setup off the command line.
        if secrets.statements.is_empty() && secrets.values.is_empty() {
            for step in steps {
                cmd.arg("-cmd").arg(step);
            }
            cmd.arg("-c").arg(sql);
            return Ok((cmd, None));
        }
        let mut script = String::new();
        if !secrets.statements.is_empty() {
            script.push_str(&format!(".output {}\n", version::NULL_DEVICE));
            for statement in &secrets.statements {
                script.push_str(statement);
                script.push_str(";\n");
            }
            script.push_str(".output\n");
        }
        for step in steps {
            script.push_str(&step);
            script.push_str(if step.starts_with('.') { "\n" } else { ";\n" });
        }
        // `sql` is one statement; its text sits inside a string literal
        // (see `statement`), so no line of it can start a dot command.
        script.push_str(sql);
        script.push_str("\n;\n");
        Ok((cmd, Some(script.into_bytes())))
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
        let (cmd, input) = self.command(sql, null, time_limit, temp.path())?;
        // Keep `temp` alive until `operation.run` has reaped the child process.
        let outcome = operation.run(cmd, input.as_deref(), read);
        drop(temp);
        outcome.map_err(|error| self.secrets().redact(error))
    }
}

fn random_null_marker() -> Result<String> {
    let mut random = [0; 16];
    getrandom::getrandom(&mut random).map_err(|e| format!("no randomness available: {e}"))?;
    Ok(format!("gridpnt_null_{:032x}", u128::from_be_bytes(random)))
}

impl Backend for DuckDb {
    /// Its tables and columns are a declared schema (AGENT-006).
    fn catalog_is_schema(&self) -> bool {
        true
    }

    fn label(&self) -> String {
        self.label.clone()
    }

    /// MotherDuck bills the compute each query runs on; a file on this
    /// machine costs nothing.
    fn statement_cost(&self) -> Option<crate::backend::billing::Cost> {
        matches!(self.source, Source::MotherDuck { .. }).then_some(billing::Cost::Billed(billing::MOTHERDUCK))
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
            (Source::DataFile { views, .. }, [name]) if views.iter().any(|(view, _)| view == name) => {
                Some(self.quote_ident(name))
            }
            (Source::Catalog(lake), [schema, name]) => Some(format!(
                "{}.{}.{}",
                self.quote_ident(&lake.name),
                self.quote_ident(schema),
                self.quote_ident(name)
            )),
            _ => None,
        }
    }

    fn query(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        if sql.trim_start().starts_with('.') {
            return Err("refused: DuckDB shell commands cannot be run as SQL".into());
        }
        let operation = Operation::start(&self.cancelled, limits.timeout).watching(self.outer.as_ref());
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

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gridpnt-duck-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn table_directories_are_read_by_their_extension_within_the_directory() {
        let root = temp_dir("tables");
        let delta = root.join("orders");
        std::fs::create_dir_all(delta.join("_delta_log")).unwrap();
        assert_eq!(table_format(&delta), Some(TableFormat::Delta));
        assert!(recognizes(&delta));
        let (source, name) = table_source(&delta).unwrap();
        assert_eq!(name, "orders");
        let Source::DataFile {
            views,
            access,
            extensions,
            ..
        } = source
        else {
            panic!("not a data source")
        };
        assert_eq!(views[0].1, format!("delta_scan({})", literal(delta.to_str().unwrap())));
        assert_eq!(extensions, ["delta"]);
        let within = format!("{}{}", delta.to_str().unwrap(), std::path::MAIN_SEPARATOR);
        assert!(matches!(access, Access::Directories(ref d) if *d == [literal(&within)]));

        // Without a version hint, the newest metadata file by number.
        let iceberg = root.join("lineitem");
        std::fs::create_dir_all(iceberg.join("metadata")).unwrap();
        for file in [
            "v1.metadata.json",
            "v12.metadata.json",
            "v2.metadata.json",
            "snap-1.avro",
        ] {
            std::fs::write(iceberg.join("metadata").join(file), "{}").unwrap();
        }
        assert_eq!(table_format(&iceberg), Some(TableFormat::Iceberg));
        let call = |dir: &Path| match table_source(dir).unwrap().0 {
            Source::DataFile { views, .. } => views[0].1.clone(),
            _ => panic!("not a data source"),
        };
        assert!(
            call(&iceberg)
                .ends_with("allow_moved_paths = true, version = 'v12', version_name_format = '%s%s.metadata.json')"),
            "{}",
            call(&iceberg)
        );
        std::fs::write(iceberg.join("metadata").join("version-hint.text"), "12").unwrap();
        assert!(
            call(&iceberg).ends_with("allow_moved_paths = true)"),
            "{}",
            call(&iceberg)
        );

        let plain = root.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        assert!(!recognizes(&plain));
        assert!(table_source(&plain).is_err());
        assert!(recognizes(Path::new("book.XLSX")));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// These tests only look at the command built, never start it; a
    /// name for a DuckDB that does not exist lets a test build make one
    /// (src/host_program.rs).
    fn a_duckdb_never_started() {
        crate::host_program::allow_for_tests(std::env::temp_dir().join("gridpnt-never-started").join("duckdb"));
    }

    #[test]
    fn a_workbook_makes_only_the_views_a_statement_names() {
        a_duckdb_never_started();
        let sheet = |name: &str| {
            (
                name.to_string(),
                format!("read_xlsx('b.xlsx', sheet = {})", literal(name)),
            )
        };
        let db = DuckDb {
            source: Source::DataFile {
                views: vec![sheet("People"), sheet("Odd sheet's name"), sheet("Numbers")],
                access: Access::Files(vec!["'b.xlsx'".into()]),
                extensions: vec!["excel"],
                secrets: Secrets::default(),
            },
            version: (2, 0, 1),
            label: "b.xlsx".into(),
            cancelled: Arc::default(),
            outer: None,
        };
        let args = |sql: &str| -> Vec<String> {
            let (cmd, input) = db
                .command(sql, "NULL", Duration::from_secs(5), Path::new("tmp"))
                .unwrap();
            assert!(input.is_none(), "no secrets, so nothing on standard input");
            cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect()
        };
        let views = |sql: &str| args(sql).into_iter().filter(|a| a.starts_with("CREATE VIEW")).count();
        let sent = args("SELECT * FROM \"Odd sheet's name\"");
        let at = |start: &str| sent.iter().position(|a| a.starts_with(start)).unwrap();
        // The extension loads first; views bind only once reads are confined.
        assert!(at("LOAD excel") < at("SET allowed_paths = ['b.xlsx']"));
        assert!(at("SET allowed_paths") < at(".safe_mode") && at(".safe_mode") < at("CREATE VIEW"));
        assert!(sent[at("CREATE VIEW")].starts_with("CREATE VIEW \"Odd sheet's name\" AS SELECT * FROM read_xlsx"));
        assert_eq!(views("SELECT * FROM \"Odd sheet's name\""), 1);
        // The catalog names a sheet in a string literal.
        assert_eq!(views("SELECT 1 WHERE table_name = 'Odd sheet''s name'"), 1);
        assert_eq!(views("select * from people join numbers using (id)"), 2);
        assert_eq!(views("SELECT 1"), 0);
    }

    #[test]
    fn secrets_go_on_standard_input_never_as_arguments_and_never_into_errors() {
        a_duckdb_never_started();
        let secret = "s3cret-'value";
        let lake = lake::Lake {
            extensions: vec!["iceberg"],
            secrets: Secrets {
                statements: vec![format!("CREATE SECRET s (TYPE iceberg, TOKEN {})", literal(secret))],
                values: vec![secret.into(), secret.replace('\'', "''")],
            },
            attach: "ATTACH 'w' AS \"ice\" (TYPE iceberg, URI 'https://c.example.com', SECRET s, READ_ONLY)".into(),
            name: "ice".into(),
            use_target: None,
            access: Access::Directories(vec!["'https://c.example.com/'".into()]),
        };
        let db = DuckDb {
            source: Source::Catalog(lake),
            version: (2, 0, 1),
            label: "ice".into(),
            cancelled: Arc::default(),
            outer: None,
        };
        let (cmd, input) = db
            .command("SELECT 1", "NULL", Duration::from_secs(5), Path::new("tmp"))
            .unwrap();
        let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert!(args.iter().all(|a| !a.contains("s3cret")), "{args:?}");
        assert!(!args.iter().any(|a| a == "-c"), "the query goes on standard input too");
        assert!(args.iter().any(|a| a == "LOAD iceberg"));
        let script = String::from_utf8(input.expect("a script on standard input")).unwrap();
        let at = |part: &str| {
            script
                .find(part)
                .unwrap_or_else(|| panic!("{part} missing from {script}"))
        };
        // Credentials first, their output discarded, then the attach, the
        // allowlist, safe mode and the query.
        assert!(script.starts_with(&format!(".output {}\n", version::NULL_DEVICE)));
        assert!(at("CREATE SECRET") < at(".output\n") && at(".output\n") < at("ATTACH"));
        assert!(at("ATTACH") < at("SET allowed_directories") && at("SET allowed_directories") < at(".safe_mode"));
        assert!(at(".safe_mode") < at("SELECT 1"));
        assert!(script.ends_with("SELECT 1\n;\n"));
        let error = db.secrets().redact(format!(
            "Parser Error near '{}' and {secret}",
            secret.replace('\'', "''")
        ));
        assert!(!error.contains("s3cret"), "{error}");
    }

    #[test]
    fn a_missing_extension_says_how_to_install_it() {
        let error = "IO Error: Extension \"/x/.duckdb/extensions/v2.0.1/linux_amd64/excel.duckdb_extension\" not found.\nExtension \"excel\" is an existing extension.";
        assert_eq!(
            extension_hint("excel", error.into()),
            "DuckDB's excel extension is not installed. Run `duckdb -c \"INSTALL excel\"` once; gridpnt never installs extensions."
        );
        assert_eq!(extension_hint("excel", "Binder Error: x".into()), "Binder Error: x");
        // DuckDB 2.0's iceberg extension refuses to load without avro.
        let error = "Invalid Input Error: ... \"The iceberg extension requires the avro extension, but it could not be loaded.\nExtension \"/x/avro.duckdb_extension\" not found.";
        assert_eq!(
            extension_hint("iceberg", error.into()),
            "DuckDB's iceberg extension, or the avro extension it needs, is not installed. Run `duckdb -c \"INSTALL iceberg; INSTALL avro\"` once; gridpnt never installs extensions."
        );
    }
}
