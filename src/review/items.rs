use serde::{Deserialize, Serialize};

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
