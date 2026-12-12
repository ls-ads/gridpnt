//! Connection settings for Elasticsearch and OpenSearch. (DB-019)
//!
//! ```ini
//! [logs]
//! type = elasticsearch        ; or opensearch
//! host = https://search.example.com
//! user = elastic              ; for a password in ELASTIC_PASSWORD
//! pin = logs-*, orders
//! ```
//!
//! Credentials never live here. They come from the environment
//! (`ELASTIC_API_KEY`, `ELASTIC_TOKEN`, `ELASTIC_PASSWORD`, or the
//! `OPENSEARCH_` equivalents) or, for OpenSearch with `auth = aws`, from AWS.
//! Elasticsearch has no `auth = aws`: Amazon's managed service has no ES|QL.

use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

/// The two engines share the REST API for browsing but query in different
/// languages: ES|QL for Elasticsearch, SQL for OpenSearch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchEngine {
    Elasticsearch,
    OpenSearch,
}

impl SearchEngine {
    pub fn name(self) -> &'static str {
        match self {
            SearchEngine::Elasticsearch => "Elasticsearch",
            SearchEngine::OpenSearch => "OpenSearch",
        }
    }

    /// The start of this engine's environment variable names.
    pub fn env_prefix(self) -> &'static str {
        match self {
            SearchEngine::Elasticsearch => "ELASTIC",
            SearchEngine::OpenSearch => "OPENSEARCH",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchAuth {
    /// Whichever credential the environment holds: an API key, then a
    /// bearer token, then a password; none when nothing is set.
    Auto,
    Basic,
    ApiKey,
    Bearer,
    /// AWS Signature Version 4 (Amazon OpenSearch Service or Serverless).
    Aws,
    /// No credentials, for a local cluster with security turned off.
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Search {
    pub engine: SearchEngine,
    /// A host name or an `https://` URL.
    pub host: String,
    pub port: Option<u16>,
    /// The user for a password; defaults to `elastic` or `admin`.
    pub user: Option<String>,
    pub auth: SearchAuth,
    pub region: Option<String>,
    pub profile: Option<String>,
    /// The SigV4 service: `es` for a managed domain, `aoss` for Serverless.
    pub aws_service: String,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Index, alias or data stream names (patterns allowed) to list instead
    /// of everything in the cluster.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section, engine: SearchEngine) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    let prefix = engine.env_prefix();
    if ["password", "api_key", "apikey", "token", "bearer", "key"]
        .iter()
        .any(|key| setting(key).is_some())
    {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use {prefix}_API_KEY, {prefix}_TOKEN, or {prefix}_PASSWORD"
        ));
    }
    let host = setting("host").ok_or_else(|| format!("connection [{name}] needs `host = ...`"))?;
    let port = match setting("port") {
        Some(raw) => Some(
            raw.parse::<u16>()
                .map_err(|_| format!("connection [{name}] has invalid `port` value `{raw}`"))?,
        ),
        None => None,
    };
    let auth = match setting("auth").map(|a| a.to_ascii_lowercase()).as_deref() {
        None | Some("auto") => SearchAuth::Auto,
        Some("basic" | "password") => SearchAuth::Basic,
        Some("apikey" | "api_key" | "api-key") => SearchAuth::ApiKey,
        Some("bearer" | "token") => SearchAuth::Bearer,
        Some("aws" | "iam" | "sigv4") => SearchAuth::Aws,
        Some("none") => SearchAuth::None,
        Some(other) => {
            return Err(format!(
                "connection [{name}] has invalid `auth` value `{other}` (use auto, basic, apikey, bearer, aws, or none)"
            ));
        }
    };
    // AWS signs only for Amazon OpenSearch Service, whose domains run
    // OpenSearch or Elasticsearch 7.10 at most: none has the ES|QL that
    // `type = elasticsearch` queries with (8.11 and later).
    if engine == SearchEngine::Elasticsearch && auth == SearchAuth::Aws {
        return Err(format!(
            "connection [{name}]: `auth = aws` is for Amazon OpenSearch Service, which has no ES|QL (its domains run OpenSearch, or Elasticsearch 7.10 at most); for an OpenSearch domain or OpenSearch Serverless, use `type = opensearch` with `auth = aws`"
        ));
    }
    let aws_service = setting("service").unwrap_or_else(|| "es".into()).to_ascii_lowercase();
    if !matches!(aws_service.as_str(), "es" | "aoss") {
        return Err(format!(
            "connection [{name}] has invalid `service` value `{aws_service}` (use `es` for a managed domain or `aoss` for Serverless)"
        ));
    }
    Ok(Kind::Search(Search {
        engine,
        host,
        port,
        user: setting("user"),
        auth,
        region: setting("region"),
        profile: setting("profile"),
        aws_service,
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}
