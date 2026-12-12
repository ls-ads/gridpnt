//! Which proxy, if any, carries gridpnt's HTTP traffic and that of the
//! programs it starts. (DIST-005, IFACE-009, IFACE-023)
//!
//! By default the usual variables decide: `HTTPS_PROXY`, `HTTP_PROXY`,
//! `ALL_PROXY` and `NO_PROXY`, in either case. A project's MCP
//! configuration can set those for the server it starts, and a proxy sees
//! where every request goes and can answer in the database's place, so an
//! allowed connection must not follow them: its proxy is the one its
//! definition names in `proxy`, or none. A definition that names a proxy
//! is followed whether or not the connection is allowed. Programs gridpnt
//! starts then get no proxy variables at all (`for_child`).
//!
//! The choice is made once for the process, when the connection is opened,
//! because some HTTP clients are built later, when a token is refreshed.
//! `gridpnt mcp`, the grid and the command line each open one connection.
//! The language server can open several; there a second connection that
//! names a different proxy is refused rather than sent through the first
//! one's.

use std::process::Command;
use std::sync::OnceLock;

/// Every variable that names a proxy or the hosts to reach without one.
pub const VARIABLES: &[&str] = &[
    "ALL_PROXY",
    "all_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "HTTP_PROXY",
    "http_proxy",
    "NO_PROXY",
    "no_proxy",
];

/// The proxy the process is bound to once `bind` has run: `Some(url)` for
/// the one a definition names, `None` for no proxy at all.
static BOUND: OnceLock<Option<String>> = OnceLock::new();

/// From now on, send every HTTP request, and point every program started,
/// through `named` (a definition's `proxy`), or straight to the server
/// when it is `None`, whatever the environment says.
pub fn bind(named: Option<&str>) -> Result<(), String> {
    let named = named.map(str::trim).filter(|url| !url.is_empty());
    if let Some(url) = named {
        ureq::Proxy::new(url).map_err(|e| format!("proxy `{url}` is not a proxy URL: {e}"))?;
    }
    let chosen = BOUND.get_or_init(|| named.map(str::to_string));
    if chosen.as_deref() != named {
        let was = chosen.as_deref().unwrap_or("no proxy");
        let now = named.unwrap_or("no proxy");
        return Err(format!(
            "this gridpnt already sends its HTTP traffic through {was}, so it cannot use {now} as well; \
             open the connection in a gridpnt of its own"
        ));
    }
    Ok(())
}

/// The proxy for an HTTP client built now: the bound one, else the
/// environment's, as ureq reads it by default.
pub fn for_agent() -> Option<ureq::Proxy> {
    match BOUND.get() {
        Some(Some(url)) => ureq::Proxy::new(url).ok(),
        Some(None) => None,
        None => ureq::Proxy::try_from_env(),
    }
}

/// A program for gridpnt to start, such as `duckdb` or a cloud's sign-in
/// tool, with the proxy variables taken away once the process is bound
/// (`for_child`). It starts through `host_program`, so a test build can
/// refuse to start a real one.
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> std::io::Result<Command> {
    let mut command = crate::host_program::command(program)?;
    for_child(&mut command);
    Ok(command)
}

/// Once the process is bound, a program gridpnt starts gets none of the
/// proxy variables in gridpnt's own environment, so a proxy the definition
/// did not name never carries its traffic. gridpnt hands a child no
/// environment value of its own (tests/credentials.rs), so a named proxy is
/// not passed on either: the program reaches the network directly or by
/// its own settings. Unbound, it inherits the environment as before.
pub fn for_child(command: &mut Command) {
    if BOUND.get().is_some() {
        strip(command);
    }
}

fn strip(command: &mut Command) {
    for name in VARIABLES {
        command.env_remove(name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(command: &Command) -> Vec<(String, Option<String>)> {
        command
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect()
    }

    #[test]
    fn a_program_started_gets_no_proxy_variable() {
        let mut command = Command::new("x");
        strip(&mut command);
        let env = env_of(&command);
        // Windows reads variable names without regard to case, so the
        // count differs by system; every one is removed either way.
        assert!(
            !env.is_empty() && env.iter().all(|(_, value)| value.is_none()),
            "{env:?}"
        );
    }
}
