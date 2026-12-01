//! The engine for the JSON-shaped query languages: MongoDB (MQL, its
//! command documents and its shell form), CouchDB's Mango, Firestore, the
//! vector stores, Solr's JSON requests, etcd, Azure Table, Meilisearch and
//! Firebase's Realtime Database. (EDIT-005, D-052)
//!
//! - `lexer`, `parser`: one tolerant parser for them all, with a lossless
//!   tree; `tree` reads it, and finds where the cursor stands.
//! - `schema`, `lang`: what may stand where, one schema per language, built
//!   on the allowlists its guard enforces.
//! - `stmt`, `catalog`: a statement with its language, and the catalog
//!   names it can use.
//! - `complete`, `docs`, `check`, `format`, `outline`, `actions`, `shell`,
//!   `bind`: the features.
//! - `odata`, `meili`: the filter languages inside Azure Table's and
//!   Meilisearch's strings.
//! - `service`: the language services the server calls.

mod actions;
pub mod bind;
mod catalog;
mod check;
mod complete;
mod docs;
pub mod format;
pub mod lang;
pub mod lexer;
pub mod meili;
pub mod odata;
mod outline;
pub mod parser;
pub mod schema;
pub mod service;
mod shell;
pub mod stmt;
pub mod tree;
