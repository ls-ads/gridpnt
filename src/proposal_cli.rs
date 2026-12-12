//! `gridpnt proposal apply` and `proposal reject`: the person settling what
//! an agent proposed, on the command line as in the grid's review queue
//! (IFACE-037). Neither is an MCP tool: running or rejecting a proposal is
//! the person's act (convention §9), so both refuse away from a terminal.
//!
//! Applying goes through the same guard as the grid. A read runs as the
//! person, with every power; a write needs the connection's name typed,
//! never `--yes` (IFACE-016), and the connection's `write = on`.

use std::io::{BufRead, Write};

use serde_json::{Value as Json, json};

use crate::guard;
use crate::privacy::AgentSession;
use crate::review::ProposalStatus;

/// Run pending proposal `id`. `write` runs a confirmed write on a handle
/// opened for writing, and says how it went.
pub fn apply(
    session: &mut AgentSession,
    id: &str,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    terminal: bool,
    write: &mut dyn FnMut(&str) -> Result<(), String>,
) -> Result<Json, String> {
    at_a_terminal(terminal, "apply")?;
    let proposal = session.pending_proposal(id).map_err(|e| e.as_str().to_string())?;
    let statement = proposal.statement;
    let verdict = guard::classify_in(session.query_language(), &statement);
    if verdict.allowed_read_only() {
        let result = session.run_query(&statement).map_err(|e| e.as_str().to_string())?;
        session
            .settle_proposal(id, ProposalStatus::Executed)
            .map_err(|e| e.as_str().to_string())?;
        let result = serde_json::to_value(result).map_err(|e| e.to_string())?;
        return Ok(json!({ "proposal_id": id, "status": "executed", "result": result }));
    }
    if !verdict.is_confirmed_write() {
        return Err(format!("refused: {}", verdict.reason));
    }
    let connection = session.connection().to_string();
    write!(
        out,
        "Proposal {id} writes to {connection}:\n  {statement}\nType the connection's name to apply it: "
    )
    .and_then(|()| out.flush())
    .map_err(|e| e.to_string())?;
    let mut typed = String::new();
    input.read_line(&mut typed).map_err(|e| e.to_string())?;
    if typed.trim() != connection {
        return Err(format!("nothing was applied: the name typed was not {connection}"));
    }
    write(&statement)?;
    session
        .settle_proposal(id, ProposalStatus::Executed)
        .map_err(|e| e.as_str().to_string())?;
    Ok(json!({ "proposal_id": id, "status": "executed" }))
}

/// Reject pending proposal `id` without running it.
pub fn reject(session: &mut AgentSession, id: &str, terminal: bool) -> Result<Json, String> {
    at_a_terminal(terminal, "reject")?;
    session
        .settle_proposal(id, ProposalStatus::Rejected)
        .map_err(|e| e.as_str().to_string())?;
    Ok(json!({ "proposal_id": id, "status": "rejected" }))
}

fn at_a_terminal(terminal: bool, verb: &str) -> Result<(), String> {
    if terminal {
        Ok(())
    } else {
        Err(format!(
            "`gridpnt proposal {verb}` needs a terminal: settling a proposal is the person's act; \
             run it at a terminal"
        ))
    }
}
