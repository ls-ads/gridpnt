//! DuckDB through the installed CLI (DB-007). Only the target and its label
//! live between queries, so an idle gridpnt holds no lock on the file.

mod catalog;
mod csv;
mod plan;
mod process;
mod values;
mod version;

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::{Backend, Cancel, CatalogNode, Limits, Result, ResultSet};
use process::Operation;

/// DuckDB's own time limit is set this much past gridpnt's, so gridpnt's
/// timeout message comes first. DuckDB's limit matters only if gridpnt has
/// gone (its terminal closed, say) and nothing else would stop the query.
const ENGINE_TIMEOUT_GRACE: Duration = Duration::from_secs(5);

enum Source {
    Database(PathBuf),
    DataFile {
        path_literal: String,
        view: String,
        reader: &'static str,
    },
}

pub struct DuckDb {
    source: Source,
    label: String,
    cancelled: Arc<AtomicBool>,
}

/// SQLite remains the fallback for files without a recognised extension or header.
pub fn recognizes(path: &Path) -> bool {
    reader_for(path).is_some() || has_magic(path)
}

fn has_magic(path: &Path) -> bool {
    let mut header = [0; 12];
    path.is_file() && File::open(path).and_then(|mut f| f.read_exact(&mut header)).is_ok() && &header[8..] == b"DUCK"
}

fn reader_for(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "parquet" => Some("read_parquet"),
        "csv" | "tsv" => Some("read_csv"),
        "json" | "jsonl" | "ndjson" => Some("read_json"),
        _ => None,
    }
}

fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

impl DuckDb {
    pub fn open(path: &Path) -> Result<Self> {
        version::check()?;
        let path = std::path::absolute(path).map_err(|e| e.to_string())?;
        let file = path
            .metadata()
            .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        if !file.is_file() {
            return Err(format!("{} is not a regular file", path.display()));
        }
        let label = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let source = if has_magic(&path) {
            Source::Database(path)
        } else if let Some(reader) = reader_for(&path) {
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
            Source::DataFile {
                path_literal: literal(text),
                view: view.into(),
                reader,
            }
        } else {
            return Err(format!(
                "{} is not a DuckDB database or a supported data file",
                path.display()
            ));
        };
        Ok(Self {
            source,
            label,
            cancelled: Arc::default(),
        })
    }

    pub fn with_label(mut self, label: String) -> Self {
        self.label = label;
        self
    }

    fn command(&self, sql: &str, null: &str, time_limit: Duration) -> Command {
        let mut cmd = Command::new("duckdb");
        match &self.source {
            Source::Database(path) => cmd.arg(path).arg("-readonly"),
            Source::DataFile { .. } => cmd.arg(":memory:"),
        };
        cmd.args(["-no-init", "-no-agent", "-bail", "-csv", "-header", "-nullvalue", null]);
        for setting in [
            "SET autoload_known_extensions = false",
            "SET autoinstall_known_extensions = false",
            "SET allow_community_extensions = false",
        ] {
            cmd.arg("-cmd").arg(setting);
        }
        cmd.arg("-cmd")
            .arg(format!("SET max_execution_time = {}", time_limit.as_millis()));
        if let Source::DataFile {
            path_literal,
            view,
            reader,
        } = &self.source
        {
            let name = self.quote_ident(view);
            cmd.arg("-cmd")
                .arg(format!("CREATE VIEW {name} AS SELECT * FROM {reader}({path_literal})"));
            cmd.arg("-cmd").arg(format!("SET allowed_paths = [{path_literal}]"));
        }
        // The CLI applies these options from left to right. Safe mode locks the
        // configuration, including the file exception above, before user SQL runs.
        cmd.arg("-cmd").arg(".safe_mode").arg("-c").arg(sql);
        cmd
    }

    fn sql(&self, sql: &str, cap: usize, operation: &Operation) -> Result<csv::Output> {
        if sql.starts_with('.') {
            return Err("refused: DuckDB shell commands cannot be run as SQL".into());
        }
        let mut random = [0; 16];
        getrandom::getrandom(&mut random).map_err(|e| format!("no randomness available: {e}"))?;
        let null = format!("gridpnt_null_{:032x}", u128::from_be_bytes(random));
        let time_limit = operation.remaining()? + ENGINE_TIMEOUT_GRACE;
        operation.run(self.command(sql, &null, time_limit), |stdout| {
            if plan::is_explain(sql) {
                plan::read(stdout, cap)
            } else {
                csv::read(stdout, &null, cap)
            }
        })
    }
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
            (Source::Database(_), [schema, name]) => {
                Some(format!("{}.{}", self.quote_ident(schema), self.quote_ident(name)))
            }
            (Source::DataFile { view, .. }, [name]) if name == view => Some(self.quote_ident(name)),
            _ => None,
        }
    }

    fn query(&mut self, sql: &str, limits: &Limits) -> Result<ResultSet> {
        let operation = Operation::start(&self.cancelled, limits.timeout);
        let output = self.sql(sql, limits.row_cap, &operation)?;
        // Some statements run successfully but cannot be described. Keep their
        // text values. Match types by position since column names may repeat.
        let describe = self
            .sql(&format!("DESCRIBE {sql}"), output.header.len(), &operation)
            .ok();
        operation.remaining()?;
        Ok(values::result(output, describe))
    }

    fn canceller(&self) -> Cancel {
        let cancelled = Arc::clone(&self.cancelled);
        Box::new(move || cancelled.store(true, Ordering::SeqCst))
    }
}
