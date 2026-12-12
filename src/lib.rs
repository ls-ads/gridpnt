//! gridpnt: one safe, fast door to every database, in the terminal, the editor
//! and for AI agents.
//!
//! Layout, from the database outward:
//!
//! - `backend` — one module per database, all behind the `Backend` trait.
//! - `cache`   — the catalog remembered on disk between runs.
//! - `config`  — the user's connections.
//! - `env_folder` — the folders the environment names (HOME, APPDATA, the
//!   XDG folders); a test build keeps them inside the test's own areas.
//! - `os_folder` — the person's own config folder, as the system reports it.
//! - `host_program` — the one door for starting a program of the person's
//!   (a cloud CLI, DuckDB, an editor); a test build starts only stand-ins.
//! - `guard`   — classifies SQL so read-only mode can refuse non-reads.
//! - `exec`    — the single path by which SQL reaches a backend.
//! - `export`  — formats query results as CSV, JSON, or Markdown.
//! - `erd`     — draws chosen tables and their declared keys as a Mermaid ERD.
//! - `audit`   — append-only local log for agent-executed statements.
//! - `profile` — whole-table structural profiling (counts only).
//! - `privacy` — the core boundary enforcing privacy mode and audit logging for MCP.
//! - `operations` — the operations the CLI and MCP offer, defined once.
//! - `proposal_cli` — the person applying or rejecting a proposal at a terminal.
//! - `mcp`     — Model Context Protocol server over stdio.
//! - `lsp`     — the language server for every query language (LSP).
//! - `remote`  — accepts SQL sent by `gridpnt send` from an editor.
//! - `worker`  — runs backend calls on a thread so the UI never waits.
//! - `tui`     — the terminal interface.
//!
//! The interfaces never talk to a backend directly, and no SQL reaches a
//! backend without passing the guard.

pub mod audit;
pub mod backend;
pub mod cache;
pub mod config;
pub mod config_cli;
mod env_folder;
pub mod erd;
pub mod exec;
pub mod export;
pub mod guard;
pub mod host_program;
pub mod install;
pub mod lsp;
pub mod mcp;
pub mod operations;
pub mod os_folder;
pub mod privacy;
mod private_file;
pub mod profile;
pub mod proposal_cli;
pub mod remote;
pub mod review;
pub mod status;
pub mod tui;
pub mod worker;
