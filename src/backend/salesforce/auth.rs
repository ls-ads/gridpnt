//! Borrowing a Salesforce token from the Salesforce CLI (`sf`), which the
//! user has logged in with `sf org login web`. (SAFE-009)
//!
//! - `sf org display --target-org <org> --json` gives the org's instance
//!   URL. Since May 2026 the CLI leaves the access token out of that output,
//!   so the token comes from `sf org auth show-access-token --target-org
//!   <org> --json`, and from `display` only on an older CLI that has no
//!   such command.
//! - Only the org's alias or username is passed, as one argument; no secret
//!   is ever put on a command line. The token is kept in memory, sent only
//!   to the org's own host, and never printed or written to a log: neither
//!   the CLI's output nor a parser's message about it ends up in an error.

use serde_json::Value as Json;

use crate::backend::Result;

/// What `sf org display` says about an org.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Org {
    pub instance_url: String,
    /// The org's API version, if the CLI says.
    pub api_version: Option<String>,
    /// A token, from an older CLI that still shows one.
    pub access_token: Option<String>,
}

/// The CLI's program name.
pub fn program() -> &'static str {
    if cfg!(windows) { "sf.cmd" } else { "sf" }
}

/// The org's instance URL and a fresh token, through `program`.
pub fn login(program: &str, org: &str) -> Result<(Org, String)> {
    // `display` also renews a stored token that has expired.
    let shown = display(program, org)?;
    let token = match show_access_token(program, org) {
        Ok(token) => token,
        Err(error) => shown.access_token.clone().ok_or(error)?,
    };
    Ok((shown, token))
}

/// Run `sf org display --target-org <org> --json`.
pub fn display(program: &str, org: &str) -> Result<Org> {
    let stdout = run(program, &["org", "display", "--target-org", org, "--json"])?;
    parse_display(&stdout)
}

/// Run `sf org auth show-access-token --target-org <org> --json`.
pub fn show_access_token(program: &str, org: &str) -> Result<String> {
    let stdout = run(
        program,
        &["org", "auth", "show-access-token", "--target-org", org, "--json"],
    )?;
    parse_token(&stdout)
}

fn run(program: &str, args: &[&str]) -> Result<Vec<u8>> {
    let output = crate::backend::proxy::command(program)
        .and_then(|mut cmd| cmd.args(args).output())
        .map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "the Salesforce CLI (`sf`) was not found on PATH; install it and run `sf org login web`, or set SF_ACCESS_TOKEN with `instance_url`".to_string()
        } else {
            format!("could not run the Salesforce CLI: {e}")
        }
    })?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    // With `--json` a failure is a JSON object with a message, which never
    // holds a token; anything else is summed up by its first stderr line.
    let reply: Json = serde_json::from_slice(&output.stdout).unwrap_or(Json::Null);
    let message = reply["message"]
        .as_str()
        .map(str::to_string)
        .or_else(|| {
            String::from_utf8_lossy(&output.stderr)
                .lines()
                .next()
                .map(str::to_string)
        })
        .unwrap_or_default();
    Err(match message.trim() {
        "" => "the Salesforce CLI failed; run `sf org login web` for this org".into(),
        message => format!("Salesforce CLI: {message}"),
    })
}

fn parse_display(stdout: &[u8]) -> Result<Org> {
    let reply: Json = serde_json::from_slice(stdout)
        .map_err(|_| "the Salesforce CLI's `org display` reply was not JSON".to_string())?;
    let result = &reply["result"];
    let instance_url = result["instanceUrl"]
        .as_str()
        .filter(|url| !url.is_empty())
        .ok_or("the Salesforce CLI did not give the org's instance URL; run `sf org login web` again")?
        .trim_end_matches('/')
        .to_string();
    Ok(Org {
        instance_url,
        api_version: result["apiVersion"].as_str().map(str::to_string),
        access_token: result["accessToken"].as_str().filter(|t| usable(t)).map(str::to_string),
    })
}

fn parse_token(stdout: &[u8]) -> Result<String> {
    let reply: Json = serde_json::from_slice(stdout)
        .map_err(|_| "the Salesforce CLI's `org auth show-access-token` reply was not JSON".to_string())?;
    reply["result"]["accessToken"]
        .as_str()
        .filter(|t| usable(t))
        .map(str::to_string)
        .ok_or_else(|| "the Salesforce CLI gave no access token; run `sf org login web` again".to_string())
}

/// Whether `token` looks like a token rather than a placeholder the CLI
/// shows in its place (such as `[REDACTED]`).
fn usable(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    token.len() >= 20
        && token.bytes().all(|b| b.is_ascii_graphic())
        && !token.contains(['*', '<', '>', '[', ']', '"'])
        && !lower.contains("redacted")
        && !lower.contains("hidden")
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "00D000000000001!AQ4AQJustAFakeSessionId";

    #[test]
    fn display_gives_the_instance_and_an_older_cli_a_token() {
        let old = format!(
            r#"{{"status": 0, "result": {{"id": "00D", "apiVersion": "62.0", "accessToken": "{TOKEN}", "instanceUrl": "https://acme.my.salesforce.com/", "username": "a@b.c"}}}}"#
        );
        let org = parse_display(old.as_bytes()).unwrap();
        assert_eq!(org.instance_url, "https://acme.my.salesforce.com");
        assert_eq!(org.api_version.as_deref(), Some("62.0"));
        assert_eq!(org.access_token.as_deref(), Some(TOKEN));
        for redacted in [
            "[REDACTED]",
            "********************",
            "<hidden: use show-access-token>",
            "",
        ] {
            let new = format!(
                r#"{{"status": 0, "result": {{"accessToken": "{redacted}", "instanceUrl": "https://acme.my.salesforce.com"}}}}"#
            );
            assert_eq!(parse_display(new.as_bytes()).unwrap().access_token, None, "{redacted}");
        }
        assert!(parse_display(br#"{"status": 0, "result": {}}"#).is_err());
        let token = format!(r#"{{"status": 0, "result": {{"accessToken": "{TOKEN}"}}, "warnings": []}}"#);
        assert_eq!(parse_token(token.as_bytes()).unwrap(), TOKEN);
        // A reply that is not JSON is never quoted back.
        let error = parse_token(format!("oops {TOKEN}").as_bytes()).unwrap_err();
        assert!(!error.contains(TOKEN), "{error}");
    }
}
