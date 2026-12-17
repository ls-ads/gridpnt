use std::path::PathBuf;
use std::time::Duration;

use crate::backend::{CatalogNode, Result, ResultSet};
use crate::erd::{Diagram, Scope};
use crate::export::Format;

#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    /// Load the catalog entries under `path`. With `refresh`, ask the
    /// database even if the answer is remembered from before.
    Children { path: Vec<String>, refresh: bool },
    /// Show the contents of the table or view at `path`.
    Preview { path: Vec<String> },
    /// Build a runnable `SELECT` skeleton for the table or view at `path`. (EDIT-004)
    Skeleton { path: Vec<String> },
    /// Draw an entity-relationship diagram of `scope` as Mermaid text. (MODEL-001)
    Erd { scope: Scope },
    /// Run read-only SQL the user typed.
    Run { sql: String },
    /// Run a single human-confirmed write or DDL statement on a write-enabled
    /// connection. (SAFE-006)
    RunWrite { sql: String },
    /// Write a loaded result set to disk off the UI thread. (GRID-003, PERF-002)
    Export {
        path: PathBuf,
        format: Format,
        result: ResultSet,
    },
}

#[derive(Debug)]
pub enum Response {
    Children {
        path: Vec<String>,
        result: Result<Vec<CatalogNode>>,
        /// Why this listing read billed documents, when it did: the grid
        /// says so the first time (SAFE-008).
        billed: Option<&'static str>,
    },
    Skeleton {
        result: Result<String>,
    },
    Erd {
        result: Result<Diagram>,
    },
    Ran {
        result: Result<ResultSet>,
        elapsed: Duration,
        /// Why the server's read-only mode is not in force, if it is not.
        /// (SAFE-004)
        server_read_only_off: Option<String>,
    },
    Exported {
        path: PathBuf,
        result: Result<usize>,
    },
}
