//! Azure Cosmos DB for NoSQL over its REST API, queried with Cosmos DB SQL.
//! (DB-023, D-035)
//!
//! - Read-only twice over: every query passes the SQL guard (here as well as
//!   in `exec`), and Cosmos DB's query API has no statement that writes.
//!   gridpnt sends only `GET`s of databases and containers and query
//!   `POST`s. One of the account's read-only keys, or the "Cosmos DB
//!   Built-in Data Reader" role, makes the server refuse writes as well.
//!   (SAFE-002, SAFE-004)
//! - A query runs in one container, named by the query's first line or by
//!   the connection's `container`; see `text`.
//! - Caps: results arrive in pages of at most 1,000 items and are read as
//!   they arrive; reading stops one item past the row cap or before 16 MiB of
//!   cells, and the rest of the reply is dropped. (SAFE-005)
//! - Cancel and timeout: Cosmos DB cannot cancel a query, so gridpnt stops
//!   waiting at once and asks for no further page. A page the server is
//!   already working on ends on its own (the service bounds each page to a
//!   few seconds of work), and its reply is dropped.
//! - The gateway refuses ORDER BY, TOP, OFFSET LIMIT, aggregates, DISTINCT
//!   and GROUP BY across partitions, because only Cosmos DB's own SDKs merge
//!   such results. gridpnt explains that instead of fanning the query out.
//! - Credentials come from `COSMOS_KEY` or the Azure CLI, never the config.
//!   (SAFE-009)

mod auth;
mod catalog;
mod client;
mod rows;
mod text;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

pub use auth::{Auth, Credentials, TokenSource};
pub use text::GUIDANCE;

use super::enterprise::{Operation, http};
use super::{Backend, Cancel, CatalogNode, Limits, QueryLanguage, Result, ResultSet, billing};
use crate::config::{self, check_cosmos_name};
use crate::guard;
use client::{Client, MAX_ITEM_COUNT};
use rows::Grid;
use text::Named;

/// The most pages read for one query, so a server that always answers with
/// a continuation cannot keep gridpnt reading until the timeout.
const MAX_PAGES: usize = 10_000;

pub struct Cosmos {
    client: Client,
    label: String,
    /// The connection's default database and container.
    database: Option<String>,
    container: Option<String>,
    /// `database` or `database.container` names to list instead of all.
    pins: Vec<String>,
    /// Raised by cancel; a running operation notices within one poll.
    epoch: Arc<AtomicU64>,
    /// Whether listing a table's fields may read a sample of its documents,
    /// which the service bills (SAFE-008).
    sampling: bool,
}

/// The container a query runs in.
#[derive(Debug, Clone)]
struct Target {
    database: String,
    container: String,
}

impl Cosmos {
    pub fn new(label: String, creds: Credentials, cfg: &config::Cosmos) -> Self {
        Cosmos {
            client: Client::new(creds),
            label,
            database: cfg.database.clone(),
            container: cfg.container.clone(),
            pins: cfg.pins.clone(),
            epoch: Arc::default(),
            sampling: true,
        }
    }

    pub fn from_config(label: String, cfg: &config::Cosmos) -> Result<Self> {
        Ok(Self::new(label, Credentials::from_config(cfg)?, cfg))
    }

    /// The container and the exact text to send, once the whole input and
    /// that text have each passed the guard. (SAFE-002)
    fn checked<'a>(&self, text: &'a str) -> Result<(Target, &'a str)> {
        let read_only = |text: &str| {
            let verdict = guard::classify_in(QueryLanguage::Sql, text);
            if verdict.allowed_read_only() {
                Ok(())
            } else {
                Err(format!("refused (read-only): {}", verdict.reason))
            }
        };
        read_only(text)?;
        let (named, query) = text::split(text)?;
        read_only(query)?;
        if text::has_comment(query) {
            return Err(text::NO_COMMENTS.into());
        }
        Ok((self.target(named)?, query))
    }

    fn target(&self, named: Option<Named>) -> Result<Target> {
        let target = |database: &str, container: String| Target {
            database: database.to_string(),
            container,
        };
        match (named, &self.database, &self.container) {
            (
                Some(Named {
                    database: Some(db),
                    container,
                }),
                ..,
            ) => Ok(target(&db, container)),
            (
                Some(Named {
                    database: None,
                    container,
                }),
                Some(db),
                _,
            ) => Ok(target(db, container)),
            (Some(_), None, _) => Err(text::NEEDS_DATABASE.into()),
            (None, Some(db), Some(container)) => Ok(target(db, container.clone())),
            (None, ..) => Err(text::NEEDS_CONTAINER.into()),
        }
    }

    /// Read `query` in `target` into a grid of at most `cap` rows.
    fn run(&self, target: Target, query: String, cap: usize, op: &Operation) -> Result<Grid> {
        let client = self.client.clone();
        http::run(op, move |op, _| {
            let mut grid = Grid::new(cap);
            fill(&client, &target, &query, &mut grid, &op)?;
            Ok(grid)
        })
    }
}

/// Read `query` page by page into `grid` until the grid stops or the
/// results end. Each page asks for no more than the grid still wants,
/// counting the one item that shows the result is cut off.
fn fill(client: &Client, target: &Target, query: &str, grid: &mut Grid, op: &Operation) -> Result<()> {
    let mut continuation: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let wanted = grid.missing().clamp(1, MAX_ITEM_COUNT);
        continuation = client.query_page(
            &target.database,
            &target.container,
            query,
            continuation.as_deref(),
            wanted,
            grid,
            op,
        )?;
        if continuation.is_none() {
            return Ok(());
        }
        // Cancelled or out of time between pages: ask for no more.
        op.remaining()?;
    }
    grid.cut_off();
    Ok(())
}

impl Backend for Cosmos {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn statement_cost(&self) -> Option<crate::backend::billing::Cost> {
        Some(billing::Cost::Billed(billing::COSMOS))
    }

    fn sampling_cost(&self, path: &[String]) -> Option<&'static str> {
        matches!(path, [_, _]).then_some(billing::COSMOS)
    }

    fn set_sampling(&mut self, allowed: bool) {
        self.sampling = allowed;
    }

    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        self.catalog(path)
    }

    /// Cosmos DB reads a field whose name is not an identifier as `c["name"]`.
    fn quote_ident(&self, name: &str) -> String {
        format!("[{}]", serde_json::Value::from(name))
    }

    fn ident_needs_quoting(&self, name: &str) -> bool {
        !text::is_identifier(name)
    }

    /// The container line that runs a query in the container at `path`.
    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [database, container] = path else {
            return None;
        };
        // A name the server sent that a container line cannot hold is not offered.
        let fits = |name: &str| check_cosmos_name(name).is_ok() && name.trim() == name;
        (fits(database) && fits(container)).then(|| format!("-- container: {database}/{container}"))
    }

    fn preview_sql(&self, path: &[String]) -> Option<String> {
        Some(format!("{}\nSELECT * FROM c", self.relation_sql(path)?))
    }

    /// No `TOP` or `OFFSET LIMIT`: the gateway refuses them across
    /// partitions, and gridpnt's row cap applies anyway. A field whose name
    /// is not an identifier needs `c["name"]`, which the guard refuses, so
    /// such a container gets `SELECT *`.
    fn select_skeleton(&self, relation: &str, columns: &[String]) -> String {
        if columns.is_empty() || !columns.iter().all(|c| text::is_identifier(c)) {
            return format!("{relation}\nSELECT *\nFROM c");
        }
        let fields: Vec<String> = columns.iter().map(|c| format!("c.{c}")).collect();
        format!("{relation}\nSELECT\n    {}\nFROM c", fields.join(",\n    "))
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        let (target, query) = self.checked(text)?;
        let op = Operation::new(&self.epoch, limits.timeout);
        Ok(self.run(target, query.to_string(), limits.row_cap, &op)?.finish())
    }

    /// Cosmos DB has no exact `COUNT(DISTINCT ...)` or derived tables, and
    /// the gateway refuses aggregates across partitions.
    fn supports_sql_profiling(&self) -> bool {
        false
    }

    /// A query names its container in a comment line, not in `FROM`, so
    /// SQL completion would find no relation; name completion offers the
    /// sampled fields instead.
    fn supports_sql_lsp(&self) -> bool {
        false
    }

    fn column_names_from_values(&self, text: &str, columns: &[String]) -> bool {
        match text::split(text) {
            Ok((_, query)) => text::names_from_values(query, columns),
            Err(_) => true,
        }
    }

    fn canceller(&self) -> Cancel {
        let epoch = Arc::clone(&self.epoch);
        Box::new(move || {
            epoch.fetch_add(1, Ordering::SeqCst);
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn backend(database: Option<&str>, container: Option<&str>) -> Cosmos {
        let cfg = config::Cosmos {
            tls: Default::default(),
            host: "localhost".into(),
            port: Some(1),
            database: database.map(str::to_string),
            container: container.map(str::to_string),
            sslmode: None,
            trust_server_certificate: false,
            pins: Vec::new(),
        };
        let creds = Credentials::from_parts(&cfg, Some("c2VjcmV0")).unwrap();
        Cosmos::new("cosmos".into(), creds, &cfg)
    }

    fn path(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn previews_and_skeletons_name_their_container_and_pass_the_guard() {
        let cosmos = backend(None, None);
        let preview = cosmos.preview_sql(&path(&["shop", "we\"ird"])).unwrap();
        assert_eq!(preview, "-- container: shop/we\"ird\nSELECT * FROM c");
        let relation = cosmos.relation_sql(&path(&["shop", "orders"])).unwrap();
        let listed = cosmos.select_skeleton(&relation, &["id".into(), "status".into()]);
        assert_eq!(
            listed,
            "-- container: shop/orders\nSELECT\n    c.id,\n    c.status\nFROM c"
        );
        let awkward = cosmos.select_skeleton(&relation, &["id".into(), cosmos.quote_ident("first-name")]);
        assert_eq!(awkward, "-- container: shop/orders\nSELECT *\nFROM c");
        for text in [&preview, &listed, &awkward] {
            assert!(cosmos.checked(text).is_ok(), "{text}");
        }
        assert!(cosmos.relation_sql(&path(&["shop"])).is_none());
        assert!(cosmos.relation_sql(&path(&["shop", "a\nDELETE FROM c"])).is_none());
        assert!(cosmos.relation_sql(&path(&["shop", " padded"])).is_none());
        assert_eq!(cosmos.quote_ident("first-name"), "[\"first-name\"]");
        assert!(cosmos.ident_needs_quoting("value") && !cosmos.ident_needs_quoting("status"));
    }

    #[test]
    fn the_container_comes_from_the_first_line_or_the_connection() {
        let target = |cosmos: &Cosmos, text: &str| {
            cosmos
                .checked(text)
                .map(|(t, query)| (format!("{}/{}", t.database, t.container), query.to_string()))
        };
        let bare = backend(None, None);
        assert_eq!(
            target(&bare, "-- container: shop/orders\nSELECT * FROM c").unwrap(),
            ("shop/orders".to_string(), "SELECT * FROM c".to_string())
        );
        assert_eq!(target(&bare, "SELECT * FROM c").unwrap_err(), text::NEEDS_CONTAINER);
        assert_eq!(
            target(&bare, "-- container: orders\nSELECT * FROM c").unwrap_err(),
            text::NEEDS_DATABASE
        );
        let defaults = backend(Some("shop"), Some("orders"));
        assert_eq!(target(&defaults, "SELECT * FROM c").unwrap().0, "shop/orders");
        assert_eq!(
            target(&defaults, "/* container: people */ SELECT * FROM c").unwrap().0,
            "shop/people"
        );
        assert_eq!(
            target(&defaults, "-- container: archive/old\nSELECT * FROM c")
                .unwrap()
                .0,
            "archive/old"
        );
    }

    #[test]
    fn writes_other_comments_and_hidden_text_are_refused_before_sending() {
        let mut cosmos = backend(Some("shop"), Some("orders"));
        let limits = Limits {
            row_cap: 10,
            timeout: Duration::from_secs(1),
        };
        for text in [
            "DELETE FROM c",
            "-- container: shop/orders\nDELETE FROM c",
            "-- container: shop/orders\rDELETE FROM c",
            "SELECT * FROM c; DELETE FROM c",
            "SELECT c.update FROM c",
        ] {
            let error = cosmos.query(text, &limits).unwrap_err();
            assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
        }
        for text in [
            "SELECT * FROM c -- note",
            "SELECT c.price -- c.discount\nFROM c",
            "SELECT * FROM c /* note */",
            "-- note\nSELECT * FROM c",
            "-- container: shop/orders\n-- second line\nSELECT * FROM c",
        ] {
            assert_eq!(cosmos.query(text, &limits).unwrap_err(), text::NO_COMMENTS, "{text}");
        }
    }

    #[test]
    fn privacy_names_follow_the_query_shape() {
        let cosmos = backend(Some("shop"), Some("orders"));
        let cols = vec!["alice@example.com".to_string()];
        assert!(cosmos.column_names_from_values("-- container: shop/x\nSELECT VALUE c.byUser FROM c", &cols));
        assert!(!cosmos.column_names_from_values("-- container: shop/x\nSELECT * FROM c", &cols));
        assert!(cosmos.column_names_from_values("-- container: a/b/c\nSELECT * FROM c", &cols));
    }
}
