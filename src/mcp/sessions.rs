//! One MCP server for every connection the person set up
//! (IFACE-039, convention A19).
//!
//! `gridpnt mcp` started with no connection serves every connection in the
//! person's own connections.ini that they have not closed with
//! `deny = all`: setting one up at a terminal is what makes it theirs to
//! give an agent. Each call
//! names its connection in `connection`, or takes the folder's default;
//! each connection is opened the first time a call names it, exactly as a
//! pinned server would open it, so its powers, read-only guard, `billed`
//! setting and audit log are the ones a pinned server would have.

use serde_json::{Value as Json, json};

use super::Served;
use crate::config::Powers;
use crate::privacy::AgentSession;

/// The sentence every tool answers when no connection is open to an agent.
const NOTHING: &str = "No connection is open to an agent yet: the person sets one up at a terminal with \
                       `gridpnt config set NAME`, or opens a closed one with `gridpnt config set NAME --deny none`, \
                       and any session can then use it";

/// Opens the session for a connection, as `gridpnt mcp NAME` would.
pub type Open = Box<dyn FnMut(&str) -> Result<AgentSession, String>>;

pub struct Sessions {
    /// The connections an agent may name, in the file's order.
    names: Vec<String>,
    /// The folder's default connection, if it names one.
    default: Option<String>,
    /// The most any connection is granted: the launch's defaults and flags.
    ceiling: Powers,
    /// Whether any connection is across a network, for the tools' hints.
    network: bool,
    open: Open,
    opened: Vec<(String, AgentSession)>,
    actor: Option<String>,
}

impl Sessions {
    pub fn new(names: Vec<String>, default: Option<String>, ceiling: Powers, network: bool, open: Open) -> Self {
        Sessions {
            names,
            default,
            ceiling,
            network,
            open,
            opened: Vec::new(),
            actor: None,
        }
    }

    fn choices(&self) -> String {
        self.names.join(", ")
    }

    /// Asked for a connection the person has not allowed: the same words
    /// whether it exists or not, so an agent learns nothing of the others.
    fn refused(&self, name: &str) -> String {
        format!(
            "`{name}` is not a connection an agent may use here; name one of {} in `connection`",
            self.choices()
        )
    }

    fn name_one(&self) -> String {
        format!(
            "Name the connection this call is for in `connection`: one of {}",
            self.choices()
        )
    }
}

impl Served for Sessions {
    fn session_for(&mut self, args: &mut Json) -> Result<&mut AgentSession, String> {
        if self.names.is_empty() {
            return Err(NOTHING.into());
        }
        let named = match args.as_object_mut().and_then(|fields| fields.remove("connection")) {
            Some(Json::String(name)) => Some(name),
            Some(_) => return Err(self.name_one()),
            None => None,
        };
        let Some(name) = named.or_else(|| self.default.clone()) else {
            return Err(self.name_one());
        };
        if !self.names.contains(&name) {
            return Err(self.refused(&name));
        }
        if let Some(index) = self.opened.iter().position(|(opened, _)| *opened == name) {
            return Ok(&mut self.opened[index].1);
        }
        let mut session = (self.open)(&name)?;
        if let Some(actor) = &self.actor {
            session.set_actor(actor.clone());
        }
        self.opened.push((name, session));
        Ok(&mut self.opened.last_mut().expect("just pushed").1)
    }

    fn instructions(&self) -> String {
        let state = |held: bool| if held { "granted" } else { "not granted" };
        let connections = if self.names.is_empty() {
            format!("{NOTHING}.")
        } else {
            let default = match &self.default {
                Some(name) => format!(" A call that names none uses {name}."),
                None => String::new(),
            };
            format!(
                "Name the connection in `connection` on every call: {}.{default}",
                self.choices()
            )
        };
        format!(
            "gridpnt is the person's one door to their databases: it reads the catalog, profiles tables and \
             queues statements for the person to review, and never writes. {connections} \
             Start with status, then list_catalog or search_catalog, then show_table; \
             profile_table, check_key and check_duplicates count without returning values; add_proposal queues a \
             statement for the person to review and never runs it; check_query and format_query look at a \
             statement without running it. Powers, at most: content {} (cell values, comments and database \
             errors; only where the connection allows it too, which the person sets with \
             `gridpnt config set NAME --allow content`), queries {} (run_query) and spend {} (operations that cost \
             money, each with confirm: true), both on unless the person denies them with `--deny-queries`, \
             `--deny-spend` or `gridpnt config set NAME --deny ...`. An agent never writes to a database.",
            state(self.ceiling.content),
            state(self.ceiling.queries),
            state(self.ceiling.spend),
        )
    }

    fn tools(&self) -> Vec<Json> {
        let mut tools = super::tools(self.network);
        for tool in &mut tools {
            let schema = &mut tool["inputSchema"];
            if !schema["properties"].is_object() {
                schema["properties"] = json!({});
            }
            schema["properties"]["connection"] = json!({
                "type": "string",
                "description": "The connection this call is for: one the person set up, as the instructions list"
            });
        }
        tools
    }

    fn set_actor(&mut self, actor: String) {
        for (_, session) in &mut self.opened {
            session.set_actor(actor.clone());
        }
        self.actor = Some(actor);
    }
}
