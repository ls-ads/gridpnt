//! The SQL engine every SQL dialect uses (D-052, wave L2): one error
//! tolerant parser driven by per-dialect profiles, a semantic model of
//! each statement's names, and the language features built on both.
//!
//! - `profile`, `dialects`: what tells one dialect from another (data plus
//!   a few grammar hooks), and which profile reads which dialect.
//! - `lexer`, `parser`, `grammar`, `syntax`, `keywords`: the lossless
//!   lexer, the parser's view of its tokens, the shared grammar, and the
//!   tree's kinds.
//! - `model`: scopes, relations, CTEs and output columns; what each name
//!   reads.
//! - `service`: the `LanguageService` the server routes SQL documents to,
//!   with one module per feature: `complete`, `info` (hover and signature
//!   help), `navigate`, `format`, `actions`, `check` (diagnostics),
//!   `hints`, and `catalog` (the questions asked of the catalog).
//!
//! Nothing here does I/O: catalog listings come from the `View` a request
//! hands in, and columns not cached are fetched only where the old
//! completion and hover fetched them.

pub mod actions;
pub mod catalog;
pub mod check;
pub mod complete;
pub mod dialects;
pub mod format;
pub mod grammar;
pub mod hints;
pub mod info;
pub mod keywords;
pub mod lexer;
pub mod model;
pub mod navigate;
pub mod parser;
pub mod profile;
pub mod service;
pub mod syntax;
pub mod variables;
