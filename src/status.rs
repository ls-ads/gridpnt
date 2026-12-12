//! `gridpnt status` and the MCP tool `status`: where a connection stands,
//! read from gridpnt's own files with no call to the database (IFACE-024).
//! It is an agent's first call, so it holds nothing the person wrote: no
//! statement, no reason, no cell value.

use std::time::UNIX_EPOCH;

use serde_json::{Value as Json, json};

use crate::audit;
use crate::cache::CatalogCache;
use crate::config::Powers;
use crate::review::{ProposalStatus, ReviewStore};

/// What the overview is made from: the connection as defined, and who asks.
pub struct Inputs<'a> {
    pub connection: &'a str,
    pub env: Option<&'a str>,
    /// Whether reaching it crosses a network.
    pub network: bool,
    /// `write = on`.
    pub writes: bool,
    /// The powers the caller holds: an agent's grant, or all of them for
    /// the person at the command line.
    pub powers: Powers,
    /// Why the server's own read-only mode is not in force, when a query
    /// found that it is not. (SAFE-004)
    pub server_read_only_off: Option<String>,
    /// Whether certificates are checked; false only where the person set
    /// `trust_server_certificate = on`. Not content: an agent may see it.
    pub tls_verified: bool,
    pub cache: &'a CatalogCache,
    pub review: &'a ReviewStore,
}

pub fn overview(inputs: Inputs) -> Json {
    let mut proposals = json!({ "pending": 0, "executed": 0, "rejected": 0 });
    for proposal in inputs.review.proposals_for(inputs.connection) {
        let key = match proposal.status {
            ProposalStatus::Pending => "pending",
            ProposalStatus::Executed => "executed",
            ProposalStatus::Rejected => "rejected",
        };
        proposals[key] = json!(proposals[key].as_u64().unwrap_or(0) + 1);
    }
    let cached = inputs.cache.entries().count();
    let updated = inputs
        .cache
        .path()
        .and_then(|file| std::fs::metadata(file).ok())
        .and_then(|meta| meta.modified().ok())
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|since| audit::format_utc(since.as_secs()));
    let mut out = json!({
        "connection": inputs.connection,
        "network": inputs.network,
        "writes": inputs.writes,
        "powers": {
            "content": inputs.powers.content,
            "queries": inputs.powers.queries,
            "spend": inputs.powers.spend,
        },
        "catalog_cache": { "listings": cached },
        "proposals": proposals,
    });
    if let Some(env) = inputs.env {
        out["env"] = json!(env);
    }
    if inputs.network {
        out["tls_verified"] = json!(inputs.tls_verified);
    }
    if let Some(reason) = inputs.server_read_only_off {
        out["server_read_only"] = json!({ "in_force": false, "reason": reason });
    }
    if let Some(updated) = updated.filter(|_| cached > 0) {
        out["catalog_cache"]["updated"] = json!(updated);
    }
    out
}
