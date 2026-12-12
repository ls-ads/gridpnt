//! Redis and Valkey over RESP. A primary relies on its ACL for server-side
//! read-only access. The guard also checks every command before framing it.

mod catalog;
mod json;
mod resp;
mod rows;
mod token;
mod wire;

use std::collections::HashSet;
use std::time::{Duration, Instant};

use super::{Backend, Cancel, CatalogNode, Limits, QueryLanguage, Result, ResultSet, billing};
use crate::{config, guard};
use catalog::{KeyType, Types};

const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a key listing is reused rather than sent again. (SAFE-008)
const LISTING_REUSE: Duration = Duration::from_secs(30);

/// The last key listing, kept for `LISTING_REUSE`.
struct Listed {
    db: u32,
    at: Instant,
    nodes: Vec<CatalogNode>,
}

pub struct Redis {
    label: String,
    session: wire::Session,
    // Only retain the types from one database. A warm disk cache or a switch
    // to another database can recover the type of one key with TYPE.
    types_db: u32,
    types: Types,
    /// Module and vector-set commands the server has flagged read-only.
    read_only_commands: HashSet<Vec<u8>>,
    /// Why each command costs money, on a service that bills per command:
    /// ElastiCache Serverless or Upstash (SAFE-008, IFACE-015).
    statement_cost: Option<&'static str>,
    listed: Option<Listed>,
}

/// Vector-set commands (Redis 8), named without a module prefix.
const VECTOR_SET_READS: &[&[u8]] = &[
    b"VSIM",
    b"VCARD",
    b"VDIM",
    b"VEMB",
    b"VGETATTR",
    b"VINFO",
    b"VLINKS",
    b"VRANDMEMBER",
    b"VISMEMBER",
];

/// Whether the server must confirm a command reads: module commands
/// (`JSON.`, `FT.`, `TS.`, `GRAPH.` ...) and vector sets. (DB-042)
fn needs_server_flags(name: &[u8]) -> bool {
    name.contains(&b'.') || VECTOR_SET_READS.contains(&name)
}

/// Whether `COMMAND INFO` flags the command `readonly` and not `write`;
/// `None` when the server does not know it (it will refuse it itself).
fn flagged_read_only(reply: &resp::Reply) -> Option<bool> {
    use resp::Reply;
    let Reply::Group(_, commands) = reply else {
        return Some(false);
    };
    let Some(Reply::Group(_, info)) = commands.first() else {
        return match commands.first() {
            Some(Reply::Null) => None,
            _ => Some(false),
        };
    };
    let Some(Reply::Group(_, flags)) = info.get(2) else {
        return Some(false);
    };
    let has = |flag: &[u8]| {
        flags
            .iter()
            .any(|f| matches!(f, Reply::Bytes(b) if b.eq_ignore_ascii_case(flag)))
    };
    Some(has(b"readonly") && !has(b"write"))
}

impl Redis {
    pub fn from_config(label: String, cfg: &config::Redis) -> Self {
        Self {
            label,
            session: wire::Session::new(cfg),
            types_db: cfg.database,
            types: Types::new(),
            read_only_commands: HashSet::new(),
            statement_cost: statement_cost(cfg),
            listed: None,
        }
    }

    fn guarded_query(&mut self, database: u32, text: &str, limits: &Limits) -> Result<ResultSet> {
        let verdict = guard::classify_in(QueryLanguage::Redis, text);
        if !verdict.allowed_read_only() {
            return Err(format!("refused (read-only): {}", verdict.reason));
        }
        let args = guard::redis::arguments(text)?;
        // The guard lists module commands that read; the server, which knows
        // its own modules' versions, must agree before one runs.
        if let Some(name) = args.first().filter(|name| needs_server_flags(name))
            && !self.read_only_commands.contains(name)
        {
            let ask = [b"COMMAND".to_vec(), b"INFO".to_vec(), name.clone()];
            let reply = self.session.run(database, limits.timeout, |conn| conn.command(&ask))?;
            match flagged_read_only(&reply) {
                Some(true) => {
                    self.read_only_commands.insert(name.clone());
                }
                Some(false) => {
                    return Err(format!(
                        "refused (read-only): the server does not flag {} as read-only",
                        String::from_utf8_lossy(name)
                    ));
                }
                None => {}
            }
        }
        self.session
            .run_redirected(database, limits.timeout, |conn| conn.query(&args, limits.row_cap))
    }
}

/// Why each command on `cfg` costs money: a cache the person marked
/// `serverless = on` is ElastiCache Serverless, whatever its host; any
/// other is known by its host, or may bill unless its host is plainly
/// one's own.
fn statement_cost(cfg: &config::Redis) -> Option<&'static str> {
    if cfg.serverless {
        Some(billing::ELASTICACHE_SERVERLESS)
    } else {
        billing::may_bill(&cfg.host, billing::MAY_BE_REDIS)
    }
}

fn database(name: &str) -> Result<u32> {
    name.parse().map_err(|_| "invalid Redis database number".into())
}

impl Backend for Redis {
    fn label(&self) -> String {
        self.label.clone()
    }
    fn cache_name(&self) -> Option<String> {
        Some(self.label.clone())
    }
    fn statement_cost(&self) -> Option<&'static str> {
        self.statement_cost
    }
    fn query_language(&self) -> QueryLanguage {
        QueryLanguage::Redis
    }

    fn children(&mut self, path: &[String]) -> Result<Vec<CatalogNode>> {
        match path {
            [] => {
                let db = self.session.cfg.database;
                self.session
                    .run(db, CATALOG_TIMEOUT, |conn| catalog::databases(conn, db))
            }
            [db] => {
                let db = database(db)?;
                // A refresh soon after a listing reuses it: on a service that
                // bills each command, refreshing in a loop would otherwise
                // send a listing's commands again and again. (SAFE-008)
                if let Some(listed) = self
                    .listed
                    .as_ref()
                    .filter(|l| l.db == db && l.at.elapsed() < LISTING_REUSE)
                {
                    return Ok(listed.nodes.clone());
                }
                let start = Instant::now();
                let pins = self.session.cfg.pins.clone();
                // One budget of commands for the whole listing. (SAFE-008)
                let mut budget = catalog::Budget::new();
                let mut nodes = Vec::new();
                let mut types = Types::new();
                let mut incomplete = false;
                // A cluster spreads keys over its primaries: browse each one,
                // asking every key's type of the node that holds it. (DB-042)
                if let Some(primaries) = self.session.primaries(CATALOG_TIMEOUT)? {
                    for primary in primaries {
                        let mut node = wire::Session::new(&primary);
                        let remaining = CATALOG_TIMEOUT.saturating_sub(start.elapsed());
                        let keys = node.run(0, remaining, |conn| catalog::scan(conn, &pins, &mut budget))?;
                        // A separate run: one cut short leaves the rest of
                        // its SCAN reply unread, and the next connects anew.
                        let remaining = CATALOG_TIMEOUT.saturating_sub(start.elapsed());
                        let (found, found_types, cut) =
                            node.run(0, remaining, |conn| catalog::details(conn, keys, &mut budget))?;
                        nodes.extend(found);
                        types.extend(found_types);
                        incomplete |= cut;
                    }
                } else {
                    let keys = self
                        .session
                        .run(db, CATALOG_TIMEOUT, |conn| catalog::scan(conn, &pins, &mut budget))?;
                    let remaining = CATALOG_TIMEOUT.saturating_sub(start.elapsed());
                    let (found, found_types, cut) = self
                        .session
                        .run(db, remaining, |conn| catalog::details(conn, keys, &mut budget))?;
                    nodes = found;
                    types = found_types;
                    incomplete = cut;
                }
                nodes.sort_by(|a, b| a.name.cmp(&b.name));
                if incomplete {
                    nodes.push(catalog::incomplete_notice());
                }
                self.types_db = db;
                self.types = types;
                self.listed = Some(Listed {
                    db,
                    at: Instant::now(),
                    nodes: nodes.clone(),
                });
                Ok(nodes)
            }
            _ => Ok(Vec::new()),
        }
    }

    fn quote_ident(&self, name: &str) -> String {
        catalog::quote(&catalog::key_bytes(name).unwrap_or_else(|| name.as_bytes().to_vec()))
    }

    fn relation_sql(&self, path: &[String]) -> Option<String> {
        let [db, key] = path else { return None };
        database(db).ok()?;
        Some(catalog::quote(&catalog::key_bytes(key)?))
    }

    fn prepare_relation(&mut self, path: &[String]) -> Result<()> {
        let [db, name] = path else { return Ok(()) };
        let db = database(db)?;
        if self.types_db == db && self.types.contains_key(name) {
            return Ok(());
        }
        let key = catalog::key_bytes(name).ok_or("not a Redis key")?;
        let ty = self.session.run_redirected(db, CATALOG_TIMEOUT, |conn| {
            catalog::type_name(conn.command(&[b"TYPE", key.as_slice()])?)
        })?;
        if db != self.types_db {
            self.types.clear();
            self.types_db = db;
        }
        self.types.insert(name.clone(), KeyType::parse(&ty));
        Ok(())
    }

    fn preview_sql(&self, path: &[String]) -> Option<String> {
        let [db, name] = path else { return None };
        let key = self.relation_sql(path)?;
        let ty = if db.parse().ok() == Some(self.types_db) {
            self.types.get(name).copied()
        } else {
            None
        };
        Some(ty.unwrap_or(KeyType::Other).preview(&key))
    }

    fn select_skeleton(&self, relation: &str, _: &[String]) -> String {
        let ty = guard::redis::arguments(&format!("GET {relation}"))
            .ok()
            .and_then(|args| args.get(1).and_then(|b| self.types.get(&catalog::name(b)).copied()));
        ty.unwrap_or(KeyType::Other).preview(relation)
    }

    fn query(&mut self, text: &str, limits: &Limits) -> Result<ResultSet> {
        self.guarded_query(self.session.cfg.database, text, limits)
    }

    fn query_preview(&mut self, path: &[String], text: &str, limits: &Limits) -> Result<ResultSet> {
        let [db, _key] = path else {
            return Err("not a Redis key".into());
        };
        self.guarded_query(database(db)?, text, limits)
    }

    fn canceller(&self) -> Cancel {
        self.session.canceller()
    }
}

#[cfg(test)]
mod tests {
    use super::resp::{Group, Reply};
    use super::{flagged_read_only, needs_server_flags};

    fn info(flags: &[&str]) -> Reply {
        let flags = flags.iter().map(|f| Reply::Bytes(f.as_bytes().to_vec())).collect();
        Reply::Group(
            Group::Array,
            vec![Reply::Group(
                Group::Array,
                vec![
                    Reply::Bytes(b"json.get".to_vec()),
                    Reply::Int(-2),
                    Reply::Group(Group::Set, flags),
                ],
            )],
        )
    }

    #[test]
    fn module_commands_run_only_when_the_server_flags_them_read_only() {
        assert_eq!(flagged_read_only(&info(&["readonly", "fast"])), Some(true));
        assert_eq!(flagged_read_only(&info(&["write", "denyoom"])), Some(false));
        assert_eq!(flagged_read_only(&info(&["readonly", "write"])), Some(false));
        assert_eq!(flagged_read_only(&info(&[])), Some(false));
        // Unknown to the server, which then refuses the command itself.
        assert_eq!(flagged_read_only(&Reply::Group(Group::Array, vec![Reply::Null])), None);
        assert_eq!(flagged_read_only(&Reply::Bytes(b"OK".to_vec())), Some(false));
        assert!(needs_server_flags(b"JSON.GET") && needs_server_flags(b"VSIM"));
        assert!(!needs_server_flags(b"GET") && !needs_server_flags(b"HGETALL"));
    }
}
