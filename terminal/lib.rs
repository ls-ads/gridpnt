//! Gridpnt's Ratatui app hosted in a browser, with an in-memory SQLite worker.
//! Build with cargo build --release --target wasm32-unknown-unknown.
//! Run node smoke.mjs against the compiled artifact. Desktop tests live in ../.
#![cfg(target_family = "wasm")]
#![allow(dead_code)] // The desktop modules also expose native-only entry points.
include!("runtime.rs");

#[path = "../src/backend/types.rs"]
mod types;
#[path = "../src/worker/messages.rs"]
mod worker;
pub mod backend {
    pub use super::types::*;
    pub type Result<T> = std::result::Result<T, String>;
    // The browser catalog contains only column names.
    pub fn without_comment(detail: &str) -> &str {
        detail
    }
}
#[path = "../src/erd.rs"]
mod erd;
#[path = "../src/export.rs"]
mod export;
#[path = "../src/guard.rs"]
mod sql;
mod guard {
    pub use super::sql::{Kind, QueryLanguage, Verdict};
    pub fn classify_in(language: QueryLanguage, query: &str) -> Verdict {
        // Bound recursive EXPLAIN classification on the WebAssembly stack.
        if language != QueryLanguage::Sql || query.to_ascii_uppercase().matches("EXPLAIN").count() > 32 {
            return Verdict {
                kind: Kind::Unknown,
                reason: "expected SQLite with at most 32 EXPLAIN keywords".into(),
                missing_where: false,
            };
        }
        super::sql::classify(query)
    }
}

// Local paths, external editors and the on-disk agent queue stay on desktop.
mod config {
    pub fn config_dir() -> Option<std::path::PathBuf> {
        None
    }
    pub fn home_dir() -> Option<std::path::PathBuf> {
        None
    }
}
#[path = "../src/review/items.rs"]
mod items;
mod review {
    pub use super::items::*;
    pub struct ReviewStore;
    impl ReviewStore {
        pub fn disabled() -> Self {
            Self
        }
        pub fn running(&self, _: &str) -> String {
            "Local agent activity is available on desktop.".into()
        }
        pub fn stamp(&self) -> [Option<(std::time::SystemTime, u64)>; 2] {
            [None; 2]
        }
        pub fn load_for_connection(&self, _: &str, _: usize) -> Vec<ReviewItem> {
            vec![]
        }
        pub fn set_status(&self, _: &str, _: ProposalStatus) -> Result<bool, String> {
            Err("No local agent queue".into())
        }
    }
}

#[path = "../src/tui"]
mod tui {
    pub mod app;
    mod catalog;
    mod grid;
    mod keys;
    mod nested;
    mod text;
    mod theme;
}
use backend::{CatalogNode, NodeKind, ResultBudget, ResultSet, Value as CellValue};
use serde_json::{Value as Json, json};
use std::time::Duration;
use tui::app;
use worker::{Request, Response};

#[derive(serde::Deserialize)]
struct Table {
    name: String,
    columns: Vec<String>,
}

struct Browser {
    app: app::App,
    tables: Vec<Table>,
    effect: Json,
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

impl Browser {
    fn new(mut data: Json) -> Self {
        let tables = serde_json::from_value(data["tables"].take()).unwrap_or_default();
        let mut host = Self {
            app: app::App::new("SQLite".into(), Some("browser".into())),
            tables,
            effect: Json::Null,
        };
        host.service();
        host
    }

    fn children(&self, path: &[String]) -> backend::Result<Vec<CatalogNode>> {
        match path {
            [] => Ok(self
                .tables
                .iter()
                .map(|table| CatalogNode {
                    name: table.name.clone(),
                    kind: NodeKind::Table,
                    detail: String::new(),
                    has_children: !table.columns.is_empty(),
                })
                .collect()),
            [name] => self
                .tables
                .iter()
                .find(|table| &table.name == name)
                .map(|table| {
                    table
                        .columns
                        .iter()
                        .map(|column| CatalogNode {
                            name: column.clone(),
                            kind: NodeKind::Column,
                            detail: String::new(),
                            has_children: false,
                        })
                        .collect()
                })
                .ok_or_else(|| "Unknown table".into()),
            _ => Err("Invalid table path".into()),
        }
    }

    fn service(&mut self) {
        if self.app.take_edit_request().is_some() {
            self.app
                .on_edited(Err("External editors require desktop Gridpnt.".into()));
        }
        if self.app.take_cancel() {
            self.effect = json!({"type":"cancel"});
        }
        for request in self.app.take_requests() {
            let response = match request {
                Request::Children { path, .. } => Response::Children {
                    result: self.children(&path),
                    path,
                    billed: None,
                },
                Request::Skeleton { path } => Response::Skeleton {
                    result: self.children(&path).map(|columns| {
                        let names = columns.iter().map(|c| quoted(&c.name)).collect::<Vec<_>>().join(", ");
                        format!("SELECT {names} FROM {} LIMIT 100", quoted(&path[0]))
                    }),
                },
                Request::Erd { scope } => Response::Erd {
                    result: erd::build(&scope, &mut |p| self.children(p)),
                },
                Request::Export { path, format, result } => {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    self.effect = json!({"type":"download","name":name,"text":export::render(&result,format)});
                    Response::Exported {
                        path,
                        result: Ok(result.rows.len()),
                    }
                }
                Request::Preview { path } => {
                    if let [name] = path.as_slice() {
                        self.query(format!("SELECT * FROM {} LIMIT 100", quoted(name)));
                    } else {
                        self.finish(Err("Invalid table path".into()), Duration::ZERO);
                    }
                    continue;
                }
                Request::Run { sql } => {
                    self.query(sql);
                    continue;
                }
                Request::RunWrite { .. } => {
                    self.finish(Err("Read-only connection".into()), Duration::ZERO);
                    continue;
                }
            };
            self.app.on_response(response);
        }
        if let Some(text) = self.app.take_clipboard() {
            self.effect = json!({"type":"clipboard","text":text});
        }
    }

    fn query(&mut self, sql: String) {
        let verdict = guard::classify_in(guard::QueryLanguage::Sql, &sql);
        if verdict.allowed_read_only() {
            self.effect = json!({"type":"query","sql":sql});
        } else {
            self.finish(Err(format!("refused: {}", verdict.reason)), Duration::ZERO);
        }
    }
    fn finish(&mut self, result: backend::Result<ResultSet>, elapsed: Duration) {
        self.app.on_response(Response::Ran {
            result,
            elapsed,
            server_read_only_off: None,
        });
    }
    fn key(&mut self, key: crossterm::event::KeyEvent, _height: u16) -> bool {
        self.app.on_key(key);
        self.service();
        self.app.quit
    }
    fn draw(&mut self, frame: &mut ui::Frame) {
        self.app.draw(frame);
    }
    fn effect(&mut self) -> Json {
        self.effect.take()
    }
    fn update(&mut self, data: Json) {
        if self.app.read_in_progress() {
            let elapsed = Duration::from_millis(data["elapsed_ms"].as_u64().unwrap_or_default());
            self.finish(decode(data), elapsed);
        }
    }
}

fn decode(mut data: Json) -> backend::Result<ResultSet> {
    if let Some(e) = data["error"].as_str() {
        return Err(e.into());
    }
    let columns: Vec<String> = serde_json::from_value(data["columns"].take()).map_err(|_| "Invalid columns")?;
    if columns.is_empty() {
        return Err("No result columns".into());
    }
    let mut result = ResultSet {
        column_types: vec![String::new(); columns.len()],
        columns,
        truncated: data["truncated"].as_bool().unwrap_or_default(),
        rows: Vec::new(),
    };
    let mut budget = ResultBudget::new(10000);
    let Json::Array(rows) = data["rows"].take() else {
        return Err("Invalid rows".into());
    };
    for row in rows {
        let Json::Array(values) = row else {
            return Err("Invalid row".into());
        };
        if values.len() != result.columns.len() {
            return Err("Unexpected column count".into());
        }
        let cells = values
            .into_iter()
            .map(|v| match v {
                Json::Null => CellValue::Null,
                Json::Number(n) if n.is_i64() => CellValue::Integer(n.as_i64().unwrap()),
                Json::Number(n) => CellValue::Real(n.as_f64().unwrap_or_default()),
                Json::String(s) => CellValue::Text(s),
                other => CellValue::Text(other.to_string()),
            })
            .collect();
        if !budget.keep(&mut result, cells) {
            break;
        }
    }
    Ok(result)
}
