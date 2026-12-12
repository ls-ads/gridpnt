//! Finding the workspace address and a token for it.
//!
//! gridpnt stores no credentials of its own. It looks, in order, at:
//!
//! 1. the connection's own `host`, else the `host` of its profile in
//!    `~/.databrickscfg`, else `DATABRICKS_HOST`;
//! 2. for the token: the profile's `token`, else `DATABRICKS_TOKEN`, else
//!    OAuth M2M service principal (`client_id` + `DATABRICKS_CLIENT_SECRET` or
//!    profile `client_secret` exchanged at `{host}/oidc/v1/token`), else
//!    the Databricks CLI (`databricks auth token`), with automatic Azure CLI
//!    Entra ID fallback (`az account get-access-token`) on `*.azuredatabricks.net`.
//!
//! A token is only ever used with the host it was configured for, so a
//! token for one workspace is never sent to another.

use std::time::Duration;

use serde::Deserialize;
use ureq::Agent;

use crate::backend::Result;
use crate::backend::auth_ext;
use crate::config::{self, Section};

/// Official Azure Databricks Microsoft Entra ID application resource ID.
const AZURE_DATABRICKS_RESOURCE: &str = "2ff814a6-3304-4ab8-85cb-cd0e6f879c1d";

/// Where the bearer token comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenSource {
    /// A personal access token found in a profile or the environment.
    Fixed(String),
    /// Direct OAuth 2.0 M2M client-credentials flow against `{host}/oidc/v1/token`.
    OAuthM2m {
        host: String,
        client_id: String,
        client_secret: String,
        /// The workspace's CA file and server name, for the token call.
        tls: crate::config::TlsTrust,
    },
    /// Ask the Databricks CLI each time one is needed (with automatic Azure CLI
    /// fallback on `*.azuredatabricks.net`). These tokens expire after about
    /// an hour, so the client asks again when one is rejected.
    Cli { host: String, profile: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credentials {
    /// Workspace URL with scheme and no trailing slash.
    pub host: String,
    pub source: TokenSource,
    /// The CA file and server name to check the workspace against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

/// Work out credentials from the real environment and `~/.databrickscfg`.
pub fn from_system(connection: &config::Databricks) -> Result<Credentials> {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let file = var("DATABRICKS_CONFIG_FILE")
        .map(Into::into)
        .or_else(|| config::home_dir().map(|home| home.join(".databrickscfg")));
    let text = file.and_then(|path| std::fs::read_to_string(path).ok());
    let profiles = config::parse_ini(text.as_deref().unwrap_or(""));
    resolve(connection, &var, &profiles)
}

/// The same decision with its inputs passed in, so it can be tested.
pub fn resolve(
    connection: &config::Databricks,
    var: &dyn Fn(&str) -> Option<String>,
    profiles: &[Section],
) -> Result<Credentials> {
    let profile_name = connection
        .profile
        .clone()
        .or_else(|| var("DATABRICKS_CONFIG_PROFILE"))
        .unwrap_or_else(|| "DEFAULT".into());
    let profile = profiles.iter().find(|section| section.name == profile_name);
    if profile.is_none() && connection.profile.is_some() {
        return Err(format!("profile [{profile_name}] was not found in .databrickscfg"));
    }

    let profile_host = profile.and_then(|p| p.get("host")).map(normalise_host).transpose()?;
    let env_host = var("DATABRICKS_HOST").map(|h| normalise_host(&h)).transpose()?;
    let host = match &connection.host {
        Some(host) => normalise_host(host)?,
        None => profile_host
            .clone()
            .or_else(|| env_host.clone())
            .ok_or("no workspace address: set `host` on the connection or in a .databrickscfg profile")?,
    };

    let matching_profile = profile.filter(|_| profile_host.as_ref() == Some(&host));
    let env_matches_host = env_host.as_ref().is_none_or(|h| *h == host);

    let profile_token = matching_profile
        .and_then(|p| p.get("token"))
        .filter(|token| !token.is_empty());
    // An environment token with no DATABRICKS_HOST beside it is taken to
    // be meant for whichever workspace is being opened.
    let env_token = var("DATABRICKS_TOKEN").filter(|_| env_matches_host);

    let client_id = connection
        .client_id
        .clone()
        .or_else(|| {
            matching_profile
                .and_then(|p| p.get("client_id"))
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        })
        .or_else(|| var("DATABRICKS_CLIENT_ID").filter(|_| env_matches_host));
    let client_secret = matching_profile
        .and_then(|p| p.get("client_secret"))
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .or_else(|| var("DATABRICKS_CLIENT_SECRET").filter(|_| env_matches_host));

    let source = if let Some(token) = profile_token {
        TokenSource::Fixed(token.to_string())
    } else if let Some(token) = env_token {
        TokenSource::Fixed(token)
    } else if let (Some(client_id), Some(client_secret)) = (client_id, client_secret) {
        TokenSource::OAuthM2m {
            host: host.clone(),
            client_id,
            client_secret,
            tls: connection.tls.clone(),
        }
    } else {
        TokenSource::Cli {
            host: host.clone(),
            profile: matching_profile.map(|p| p.name.clone()),
        }
    };
    Ok(Credentials {
        host,
        source,
        tls: connection.tls.clone(),
    })
}

/// Tidy a workspace address: add `https://`, drop a trailing slash. Plain
/// `http://` is refused except for this machine, because a token sent over
/// it could be read by anyone on the network.
pub fn normalise_host(host: &str) -> Result<String> {
    let host = host.trim().trim_end_matches('/');
    if let Some(rest) = host.strip_prefix("http://") {
        let name = rest.split([':', '/']).next().unwrap_or("");
        return if name == "127.0.0.1" || name == "localhost" {
            Ok(host.to_string())
        } else {
            Err(format!("refusing to use {host}: it is not https"))
        };
    }
    if host.is_empty() {
        return Err("workspace address is empty".into());
    }
    if host.starts_with("https://") {
        Ok(host.to_string())
    } else {
        Ok(format!("https://{host}"))
    }
}

impl TokenSource {
    /// Produce a token, exchanging OAuth M2M credentials or running the CLI when needed.
    pub fn token(&self) -> Result<String> {
        match self {
            TokenSource::Fixed(token) => Ok(token.clone()),
            TokenSource::OAuthM2m {
                host,
                client_id,
                client_secret,
                tls,
            } => oauth_m2m_token(host, client_id, client_secret, tls),
            TokenSource::Cli { host, profile } => cli_token(host, profile.as_deref()),
        }
    }

    pub fn can_refresh(&self) -> bool {
        matches!(self, TokenSource::Cli { .. } | TokenSource::OAuthM2m { .. })
    }
}

#[derive(Deserialize)]
struct OAuthTokenReply {
    access_token: String,
}

fn oauth_m2m_token(host: &str, client_id: &str, client_secret: &str, tls: &crate::config::TlsTrust) -> Result<String> {
    let config = Agent::config_builder()
        // The proxy the definition names, never one an allowed
        // connection's environment would choose (IFACE-023).
        .proxy(crate::backend::proxy::for_agent())
        .timeout_global(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        .user_agent(concat!("gridpnt/", env!("CARGO_PKG_VERSION")));
    let agent = crate::backend::tls::http::agent(config, false, tls);

    let url = format!("{host}/oidc/v1/token");
    let basic = format!(
        "Basic {}",
        base64_encode(format!("{client_id}:{client_secret}").as_bytes())
    );
    let mut response = agent
        .post(&url)
        .header("Authorization", &basic)
        .content_type("application/x-www-form-urlencoded")
        .send("grant_type=client_credentials&scope=all-apis")
        .map_err(|e| format!("cannot reach Databricks OAuth endpoint {url}: {e}"))?;

    let status = response.status().as_u16();
    let text = response
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("could not read Databricks OAuth reply: {e}"))?;
    if !(200..300).contains(&status) {
        return Err(format!(
            "Databricks OAuth M2M token exchange failed (HTTP {status}): {}",
            text.trim()
        ));
    }
    let parsed: OAuthTokenReply =
        serde_json::from_str(&text).map_err(|e| format!("unexpected reply from Databricks OAuth endpoint: {e}"))?;
    if parsed.access_token.is_empty() {
        return Err("Databricks OAuth endpoint returned an empty access_token".into());
    }
    Ok(parsed.access_token)
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = chunk.get(1).copied().unwrap_or(0) as usize;
        let b2 = chunk.get(2).copied().unwrap_or(0) as usize;
        out.push(TABLE[b0 >> 2] as char);
        out.push(TABLE[((b0 & 3) << 4) | (b1 >> 4)] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((b1 & 0x0f) << 2) | (b2 >> 6)] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 { TABLE[b2 & 0x3f] as char } else { '=' });
    }
    out
}

fn is_azure_databricks_host(host: &str) -> bool {
    let without_scheme = host
        .strip_prefix("https://")
        .or_else(|| host.strip_prefix("http://"))
        .unwrap_or(host);
    let authority = without_scheme.split('/').next().unwrap_or("");
    let hostname = authority.split(':').next().unwrap_or("");
    hostname.to_ascii_lowercase().ends_with(".azuredatabricks.net")
}

fn cli_token(host: &str, profile: Option<&str>) -> Result<String> {
    let (flag, target) = match profile {
        Some(profile) => ("--profile", profile),
        None => ("--host", host),
    };
    let login = format!("databricks auth login {flag} {target}");
    match crate::backend::proxy::command("databricks")
        .and_then(|mut cmd| cmd.args(["auth", "token", flag, target, "--output", "json"]).output())
    {
        Ok(output) if output.status.success() => serde_json::from_slice::<OAuthTokenReply>(&output.stdout)
            .map(|parsed| parsed.access_token)
            .map_err(|_| "the Databricks CLI did not return a token".to_string()),
        Ok(output) => {
            if is_azure_databricks_host(host)
                && let Ok(token) = auth_ext::az_access_token(&["--resource", AZURE_DATABRICKS_RESOURCE])
            {
                return Ok(token);
            }
            // Say what the CLI said: it knows why there is no token.
            let said = String::from_utf8_lossy(&output.stderr);
            let said = said.trim().trim_start_matches("Error: ");
            Err(format!("the Databricks CLI gave no token ({said}). Try: {login}"))
        }
        Err(error) => {
            if is_azure_databricks_host(host)
                && let Ok(token) = auth_ext::az_access_token(&["--resource", AZURE_DATABRICKS_RESOURCE])
            {
                return Ok(token);
            }
            // Missing is the usual case, answered below; any other reason
            // (one a test build gives included) is said as it is.
            if error.kind() != std::io::ErrorKind::NotFound {
                return Err(format!("could not run the Databricks CLI: {error}"));
            }
            let az_hint = if is_azure_databricks_host(host) {
                ", or sign in with Azure CLI (`az login`)"
            } else {
                ""
            };
            Err(format!(
                "no token for {host}. Either put one in ~/.databrickscfg, set DATABRICKS_TOKEN \
                 (or DATABRICKS_CLIENT_ID + DATABRICKS_CLIENT_SECRET), or install the Databricks CLI \
                 and run: {login}{az_hint}"
            ))
        }
    }
}
