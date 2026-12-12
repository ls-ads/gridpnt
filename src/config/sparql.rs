//! Connection settings for SPARQL 1.1 endpoints, with presets for the
//! common stores. (DB-053)
//!
//! ```ini
//! [kg]
//! type = fuseki                ; or graphdb, stardog, virtuoso, allegrograph,
//!                              ; qlever, oxigraph, neptune-sparql
//! host = localhost             ; with the preset's port and path
//! dataset = people             ; Fuseki's dataset (GraphDB and AllegroGraph:
//!                              ; repository; Stardog: database)
//! user = reader                ; optional: password from SPARQL_PASSWORD
//!
//! [any]
//! type = sparql
//! endpoint = https://query.example.org/sparql   ; any query endpoint
//! ```
//!
//! Secrets never live here: `SPARQL_TOKEN`, or `user` with
//! `SPARQL_PASSWORD`. `neptune-sparql` signs with IAM from the AWS
//! environment unless `auth = none`, as `type = neptune` does, and refuses
//! the same stored credentials; any other store signs only with
//! `auth = iam`, and only for Neptune's hosts.

use super::druid::port;
use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

/// The store an endpoint belongs to, which picks its usual port and path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SparqlFlavor {
    Generic,
    Fuseki,
    GraphDb,
    Stardog,
    Virtuoso,
    AllegroGraph,
    QLever,
    Oxigraph,
    Neptune,
}

impl SparqlFlavor {
    /// The default port, and the endpoint's path with `{}` for the
    /// dataset, repository or database when it takes one.
    fn preset(self) -> Option<(u16, &'static str)> {
        Some(match self {
            SparqlFlavor::Generic => return None,
            SparqlFlavor::Fuseki => (3030, "/{}/sparql"),
            SparqlFlavor::GraphDb => (7200, "/repositories/{}"),
            SparqlFlavor::Stardog => (5820, "/{}/query"),
            SparqlFlavor::Virtuoso => (8890, "/sparql"),
            SparqlFlavor::AllegroGraph => (10035, "/repositories/{}"),
            SparqlFlavor::QLever => (7001, "/"),
            SparqlFlavor::Oxigraph => (7878, "/query"),
            SparqlFlavor::Neptune => (8182, "/sparql"),
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            SparqlFlavor::Generic => "sparql",
            SparqlFlavor::Fuseki => "fuseki",
            SparqlFlavor::GraphDb => "graphdb",
            SparqlFlavor::Stardog => "stardog",
            SparqlFlavor::Virtuoso => "virtuoso",
            SparqlFlavor::AllegroGraph => "allegrograph",
            SparqlFlavor::QLever => "qlever",
            SparqlFlavor::Oxigraph => "oxigraph",
            SparqlFlavor::Neptune => "neptune-sparql",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sparql {
    pub flavor: SparqlFlavor,
    /// The query endpoint: a URL, or a host the preset completes.
    pub endpoint: String,
    /// The port the preset's endpoint uses, when the host names none.
    pub port: Option<u16>,
    pub user: Option<String>,
    /// Sign requests with AWS SigV4 for `neptune-db` (Neptune IAM): on by
    /// default for `neptune-sparql`, off for the other stores.
    pub iam: bool,
    pub region: Option<String>,
    pub profile: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Class IRIs to list instead of the classes the store holds.
    pub pins: Vec<String>,
}

/// A dataset, repository or database name, which becomes a path segment.
fn segment(name: &str, key: &str, value: &str) -> Result<String, String> {
    let plain = !value.is_empty()
        && !value.starts_with('.')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if plain {
        Ok(value.to_string())
    } else {
        Err(format!(
            "connection [{name}] has an invalid `{key}` (letters, digits, `.`, `_` and `-`)"
        ))
    }
}

pub(super) fn connection(section: &Section, flavor: SparqlFlavor) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if flavor == SparqlFlavor::Neptune {
        // The same settings `type = neptune` refuses.
        super::neptune::refuse_credentials(section)?;
    } else if ["password", "token", "bearer"].iter().any(|key| setting(key).is_some()) {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use SPARQL_TOKEN or SPARQL_PASSWORD"
        ));
    }
    let port = port(name, setting("port"))?;
    // A URL given whole keeps its own port; one the preset builds gets the
    // preset's port unless `port` says otherwise.
    let (endpoint, preset_port) = match (setting("endpoint"), flavor.preset()) {
        (Some(endpoint), _) => (endpoint, None),
        (None, None) => return Err(format!("connection [{name}] needs `endpoint = https://.../sparql`")),
        (None, Some((default_port, path))) => {
            let host = setting("host").ok_or_else(|| format!("connection [{name}] needs `host` (or `endpoint`)"))?;
            let path = if path.contains("{}") {
                let store = ["dataset", "repository", "database"]
                    .iter()
                    .find_map(|key| setting(key).map(|v| (*key, v)))
                    .ok_or_else(|| {
                        format!(
                            "connection [{name}] needs the {} to query (`dataset`, `repository` or `database`)",
                            flavor.name()
                        )
                    })?;
                path.replace("{}", &segment(name, store.0, &store.1)?)
            } else {
                path.to_string()
            };
            let bare = !host.contains("://");
            (
                format!("{}{path}", host.trim_end_matches('/')),
                bare.then_some(default_port),
            )
        }
    };
    let iam = match setting("auth").map(|a| a.to_ascii_lowercase()).as_deref() {
        // Neptune signs with IAM unless told otherwise, as `type = neptune`
        // does; other stores only when asked.
        None => flavor == SparqlFlavor::Neptune,
        Some("iam" | "aws") => true,
        Some("none" | "basic" | "token") => false,
        Some(other) => {
            return Err(format!(
                "connection [{name}] has an unknown `auth = {other}` (use iam, aws, basic, token or none)"
            ));
        }
    };
    Ok(Kind::Sparql(Sparql {
        flavor,
        endpoint,
        port: port.or(preset_port),
        user: setting("user"),
        iam,
        region: setting("region"),
        profile: setting("profile"),
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}
