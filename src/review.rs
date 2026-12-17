//! Local agent statement review queue and audit history reader. (AGENT-007)
//!
//! Bridges `gridpnt mcp` and the TUI with no daemon:
//! - Agent-proposed statements live in `$XDG_STATE_HOME/gridpnt/proposals.jsonl`
//!   (`%LOCALAPPDATA%\gridpnt\proposals.jsonl` on Windows), private `0600`.
//! - Agent-run statements are read directly from `audit.jsonl` (`AGENT-006`).
//!
//! When the human presses `a` in the TUI, `ReviewStore::load_for_connection`
//! reads both files on demand so idle CPU remains zero (`PERF-004`).

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{audit, config};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalStatus {
    Pending,
    Executed,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    pub id: String,
    pub time: String,
    pub connection: String,
    pub statement: String,
    pub classification: String,
    #[serde(default)]
    pub missing_where: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub status: ProposalStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewSource {
    Proposed {
        id: String,
        status: ProposalStatus,
    },
    AgentRun {
        tool: String,
        outcome: String,
        row_count: Option<usize>,
    },
}

/// One item displayed in the TUI Agent Review overlay (`a`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewItem {
    pub source: ReviewSource,
    pub time: String,
    pub statement: String,
    pub classification: String,
    pub missing_where: bool,
    pub note: Option<String>,
}

impl ReviewItem {
    pub fn pending_proposal_id(&self) -> Option<&str> {
        match &self.source {
            ReviewSource::Proposed {
                id,
                status: ProposalStatus::Pending,
            } => Some(id.as_str()),
            _ => None,
        }
    }
}

/// Deserialization shape matching `audit::AuditEntry` lines in `audit.jsonl`.
#[derive(Debug, Deserialize)]
struct AuditLine {
    time: String,
    /// Who acted; logs from before actors were recorded hold only agents.
    #[serde(default)]
    actor: Option<String>,
    connection: String,
    tool: String,
    statement: String,
    classification: String,
    row_count: Option<usize>,
    outcome: String,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ReviewStore {
    audit_file: Option<PathBuf>,
    proposals_file: Option<PathBuf>,
}

pub(crate) struct RunningQuery {
    path: PathBuf,
    _lock: fs::File,
}
impl Drop for RunningQuery {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[derive(Serialize, Deserialize)]
struct Active {
    connection: String,
    actor: String,
    content: bool,
    spend: bool,
}

impl ReviewStore {
    // Keep SQL and results out of the activity channel. A shared lock disappears
    // on process exit, so an abandoned file cannot report a phantom query.
    pub(crate) fn start_query(&self, connection: &str, actor: &str, powers: config::Powers) -> Option<RunningQuery> {
        if !actor.starts_with("mcp:") {
            return None;
        }
        let dir = self.audit_file.as_ref()?.parent()?.join("active");
        let path = dir.join(format!("{}.json", random_id()));
        ensure_private_parent(&path).ok()?;
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&path).ok()?;
        serde_json::to_writer(
            &mut file,
            &Active {
                connection: connection.into(),
                actor: actor.into(),
                content: powers.content,
                spend: powers.spend,
            },
        )
        .ok()?;
        file.lock_shared().ok()?;
        Some(RunningQuery { path, _lock: file })
    }

    pub(crate) fn running(&self, connection: &str) -> String {
        let Some(dir) = self.audit_file.as_ref().and_then(|p| p.parent()) else {
            return String::new();
        };
        let Ok(files) = fs::read_dir(dir.join("active")) else {
            return String::new();
        };
        let mut lines = files
            .flatten()
            .filter_map(|entry| {
                if !entry.file_type().ok()?.is_file() {
                    return None;
                }
                let f = fs::File::open(entry.path()).ok()?;
                if !matches!(f.try_lock(), Err(fs::TryLockError::WouldBlock)) {
                    return None;
                }
                let secs = f.metadata().ok()?.modified().ok()?.elapsed().ok()?.as_secs();
                let item: Active = serde_json::from_reader(f).ok()?;
                (item.connection == connection).then(|| {
                    format!(
                        "{} · read-only query · {}s · content {} · spend {}",
                        item.actor, secs, item.content, item.spend
                    )
                })
            })
            .collect::<Vec<_>>();
        lines.sort();
        lines.join("\n")
    }

    pub(crate) fn stamp(&self) -> [Option<(std::time::SystemTime, u64)>; 2] {
        [&self.audit_file, &self.proposals_file].map(|path| {
            let m = fs::metadata(path.as_ref()?).ok()?;
            Some((m.modified().ok()?, m.len()))
        })
    }

    /// Default store inside gridpnt's private state directory.
    pub fn default_location() -> Self {
        let dir = config::state_dir();
        ReviewStore {
            audit_file: dir.as_ref().map(|d| d.join("audit.jsonl")),
            proposals_file: dir.map(|d| d.join("proposals.jsonl")),
        }
    }

    /// Store rooted in an explicit directory (for tests).
    pub fn in_dir(dir: PathBuf) -> Self {
        ReviewStore {
            audit_file: Some(dir.join("audit.jsonl")),
            proposals_file: Some(dir.join("proposals.jsonl")),
        }
    }

    /// No-op store (for tests that do not exercise the review queue).
    pub fn disabled() -> Self {
        ReviewStore {
            audit_file: None,
            proposals_file: None,
        }
    }

    /// Append a new pending proposal for human review in the TUI.
    pub fn propose(
        &self,
        connection: &str,
        statement: &str,
        classification: &str,
        missing_where: bool,
        reason: Option<String>,
    ) -> io::Result<Proposal> {
        let proposal = Proposal {
            id: random_id(),
            time: audit::now_utc(),
            connection: connection.to_string(),
            statement: statement.to_string(),
            classification: classification.to_string(),
            missing_where,
            reason: reason.filter(|r| !r.trim().is_empty()),
            status: ProposalStatus::Pending,
        };
        let Some(file) = &self.proposals_file else {
            return Ok(proposal);
        };
        let mut line = serde_json::to_string(&proposal).map_err(io::Error::other)?;
        line.push('\n');
        ensure_private_parent(file)?;
        open_private_append(file)?.write_all(line.as_bytes())?;
        Ok(proposal)
    }

    /// Update the status of proposal `id` (`Executed` or `Rejected`) atomically.
    pub fn set_status(&self, id: &str, status: ProposalStatus) -> io::Result<bool> {
        let Some(file) = &self.proposals_file else {
            return Ok(false);
        };
        let mut proposals = read_proposals(file);
        let mut updated = false;
        for p in &mut proposals {
            if p.id == id {
                p.status = status;
                updated = true;
            }
        }
        if !updated {
            return Ok(false);
        }
        write_proposals_atomic(file, &proposals)?;
        Ok(true)
    }

    /// Load pending proposals (newest first), then resolved proposals and
    /// recent agent-run statements for `connection`.
    pub fn load_for_connection(&self, connection: &str, limit: usize) -> Vec<ReviewItem> {
        let mut pending = Vec::new();
        let mut history = Vec::new();

        if let Some(file) = &self.proposals_file {
            for p in read_proposals(file)
                .into_iter()
                .rev()
                .filter(|p| p.connection == connection)
            {
                let is_pending = p.status == ProposalStatus::Pending;
                let item = ReviewItem {
                    source: ReviewSource::Proposed {
                        id: p.id,
                        status: p.status,
                    },
                    time: p.time,
                    statement: p.statement,
                    classification: p.classification,
                    missing_where: p.missing_where,
                    note: p.reason,
                };
                if is_pending {
                    pending.push(item);
                } else {
                    history.push(item);
                }
            }
        }

        if let Some(file) = &self.audit_file
            && let Ok(text) = fs::read_to_string(file)
        {
            for line in text.lines().rev() {
                let Ok(entry) = serde_json::from_str::<AuditLine>(line) else {
                    continue;
                };
                // Proposals are listed from the queue itself; older logs call
                // them propose_statement. The queue shows what agents ran,
                // so neither the person's own statements nor an operation
                // without a statement belongs in it.
                let by_agent = entry.actor.as_deref().is_none_or(|actor| actor.starts_with("mcp"));
                if entry.connection != connection
                    || !by_agent
                    || entry.statement.is_empty()
                    || matches!(entry.tool.as_str(), "add_proposal" | "propose_statement")
                {
                    continue;
                }
                history.push(ReviewItem {
                    source: ReviewSource::AgentRun {
                        tool: entry.tool,
                        outcome: entry.outcome,
                        row_count: entry.row_count,
                    },
                    time: entry.time,
                    statement: entry.statement,
                    classification: entry.classification,
                    missing_where: false,
                    note: entry.error,
                });
                if history.len() >= limit {
                    break;
                }
            }
        }

        pending.extend(history);
        pending.truncate(limit);
        pending
    }

    /// Every proposal for `connection`, newest first: what `proposal list`
    /// pages through.
    pub fn proposals_for(&self, connection: &str) -> Vec<Proposal> {
        let Some(file) = &self.proposals_file else {
            return Vec::new();
        };
        let mut found: Vec<Proposal> = read_proposals(file)
            .into_iter()
            .filter(|p| p.connection == connection)
            .collect();
        found.reverse();
        found
    }

    /// Proposal `id`, if it was made for `connection`.
    pub fn proposal(&self, connection: &str, id: &str) -> Option<Proposal> {
        self.proposals_for(connection).into_iter().find(|p| p.id == id)
    }
}

fn read_proposals(file: &Path) -> Vec<Proposal> {
    let Ok(text) = fs::read_to_string(file) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| serde_json::from_str::<Proposal>(line).ok())
        .collect()
}

fn write_proposals_atomic(file: &Path, proposals: &[Proposal]) -> io::Result<()> {
    ensure_private_parent(file)?;
    let mut content = String::new();
    for p in proposals {
        let line = serde_json::to_string(p).map_err(io::Error::other)?;
        content.push_str(&line);
        content.push('\n');
    }
    let tmp = file.with_extension(format!("jsonl.tmp.{}", std::process::id()));
    let mut open = OpenOptions::new();
    open.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.mode(0o600);
    }
    open.open(&tmp)?.write_all(content.as_bytes())?;
    fs::rename(&tmp, file)?;
    Ok(())
}

fn ensure_private_parent(file: &Path) -> io::Result<()> {
    if let Some(dir) = file.parent() {
        let mut make_dir = DirBuilder::new();
        make_dir.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            make_dir.mode(0o700);
        }
        make_dir.create(dir)?;
    }
    Ok(())
}

fn open_private_append(file: &Path) -> io::Result<fs::File> {
    let mut open = OpenOptions::new();
    open.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.mode(0o600);
    }
    open.open(file)
}

fn random_id() -> String {
    let mut bytes = [0u8; 4];
    let _ = getrandom::getrandom(&mut bytes);
    format!("{:02x}{:02x}{:02x}{:02x}", bytes[0], bytes[1], bytes[2], bytes[3])
}

#[cfg(test)]
mod tests {
    #[test]
    fn activity_is_scoped_and_disappears_on_exit() {
        let root = std::env::temp_dir().join(format!("gridpnt-live-{}", random_id()));
        let s = ReviewStore::in_dir(root.clone());
        let q = s
            .start_query(
                "test",
                "mcp:client",
                config::Powers {
                    content: false,
                    queries: true,
                    spend: true,
                },
            )
            .unwrap();
        assert!(s.running("test").contains("content false · spend true"));
        assert!(s.running("other").is_empty());
        drop(q);
        assert!(s.running("test").is_empty());
        std::fs::remove_dir(root.join("active")).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
    use super::*;

    #[test]
    fn proposals_persist_update_status_and_merge_with_audit_history() {
        let dir = std::env::temp_dir().join(format!("gridpnt-review-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = ReviewStore::in_dir(dir.clone());
        let audit = audit::AuditLog::at(dir.join("audit.jsonl"));

        audit
            .append(&audit::AuditEntry {
                time: "2026-11-29T00:00:01Z".into(),
                actor: "mcp:test".into(),
                connection: "dev".into(),
                tool: "run_query",
                statement: "SELECT count(*) FROM orders".into(),
                classification: "read",
                row_count: Some(1),
                truncated: false,
                elapsed_ms: 4,
                outcome: "ok",
                error: None,
            })
            .unwrap();
        // Another connection's entry must not show up under `dev`.
        audit
            .append(&audit::AuditEntry {
                time: "2026-11-29T00:00:02Z".into(),
                actor: "mcp:test".into(),
                connection: "other".into(),
                tool: "run_query",
                statement: "SELECT 1".into(),
                classification: "read",
                row_count: Some(1),
                truncated: false,
                elapsed_ms: 1,
                outcome: "ok",
                error: None,
            })
            .unwrap();

        let p = store
            .propose("dev", "DELETE FROM temp_rows", "write", true, Some("cleanup".into()))
            .unwrap();

        let items = store.load_for_connection("dev", 50);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].pending_proposal_id(), Some(p.id.as_str()));
        assert!(items[0].missing_where);
        assert_eq!(items[1].statement, "SELECT count(*) FROM orders");

        assert!(store.set_status(&p.id, ProposalStatus::Rejected).unwrap());
        let items = store.load_for_connection("dev", 50);
        assert!(items.iter().all(|i| i.pending_proposal_id().is_none()));
        assert!(matches!(
            items[0].source,
            ReviewSource::Proposed {
                status: ProposalStatus::Rejected,
                ..
            }
        ));

        let _ = fs::remove_dir_all(&dir);
    }
}
