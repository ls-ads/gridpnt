//! Who gridpnt is to Cosmos DB, and how each request proves it. (SAFE-009)
//!
//! - `COSMOS_KEY`, an account key: every request is signed with it
//!   (HMAC-SHA256 over the verb, the resource type, the resource link and
//!   the date), so the key itself never leaves this machine. One of the
//!   account's read-only keys makes the server refuse any write. (SAFE-004)
//! - Otherwise a Microsoft Entra ID token from `az account get-access-token`,
//!   fetched when first needed and again when the server says it has
//!   expired. A data-plane reader role ("Cosmos DB Built-in Data Reader") is
//!   then the server-side read-only layer.

use std::time::{SystemTime, UNIX_EPOCH};

use ring::hmac;

use crate::backend::cloud_auth::{base64_decode, base64_encode, civil_from_days};
use crate::backend::{Result, auth_ext, endpoint};
use crate::config;

/// The Entra ID resource whose tokens Cosmos DB's data plane accepts.
const ENTRA_RESOURCE: &str = "https://cosmos.azure.com";

/// Fetches a fresh Entra ID access token.
pub type TokenSource = Box<dyn Fn() -> Result<String> + Send + Sync>;

pub enum Auth {
    /// A decoded account key. Requests are signed with it; it is never sent.
    Key(Vec<u8>),
    /// Entra ID access tokens: from the Azure CLI, or from a test.
    Entra(TokenSource),
}

pub struct Credentials {
    /// `https://host:port`, with no trailing slash.
    pub base_url: String,
    pub auth: Auth,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

impl Credentials {
    /// Borrow credentials: `COSMOS_KEY` from the environment, or else the
    /// Azure CLI's sign-in.
    pub fn from_config(cfg: &config::Cosmos) -> Result<Self> {
        let key = std::env::var("COSMOS_KEY").ok();
        Self::from_parts(cfg, key.as_deref())
    }

    /// `from_config` with the value of `COSMOS_KEY` passed in, so that tests
    /// need not change the environment.
    pub fn from_parts(cfg: &config::Cosmos, cosmos_key: Option<&str>) -> Result<Self> {
        let base_url = endpoint::base_url("Cosmos DB", &cfg.host, cfg.port, cfg.sslmode, default_port(&cfg.host))?;
        let auth = match cosmos_key.map(str::trim).filter(|key| !key.is_empty()) {
            Some(key) => Auth::Key(decode_key(key)?),
            // `az` runs only when the first request needs a token, so opening
            // a connection stays instant.
            // An Entra token covers every Cosmos DB account the user can
            // reach, so it travels only over HTTPS, as Kusto's does. The
            // emulator takes its well-known key in COSMOS_KEY.
            None if base_url.starts_with("http://") => {
                return Err(
                    "Cosmos DB's Entra sign-in is sent only over HTTPS; set COSMOS_KEY for the emulator".into(),
                );
            }
            None => Auth::Entra(Box::new(|| {
                auth_ext::az_access_token(&["--resource", ENTRA_RESOURCE])
                    .map_err(|e| format!("no Cosmos DB credentials: COSMOS_KEY is not set, and {e}"))
            })),
        };
        Ok(Credentials {
            base_url,
            auth,
            trust_server_certificate: cfg.trust_server_certificate,
            tls: cfg.tls.clone(),
        })
    }
}

/// The local emulator listens on port 8081; an account endpoint on 443.
fn default_port(host: &str) -> u16 {
    let host = host.trim();
    let name = match host.strip_prefix('[') {
        Some(inside) => inside.split(']').next().unwrap_or(inside),
        None => host.split([':', '/']).next().unwrap_or(host),
    };
    if endpoint::is_loopback(name) { 8081 } else { 443 }
}

/// An account key is base64, as the Azure portal shows it.
fn decode_key(key: &str) -> Result<Vec<u8>> {
    match base64_decode(key) {
        Ok(bytes) if !bytes.is_empty() => Ok(bytes),
        _ => Err("COSMOS_KEY is not a base64 account key (copy a key from the account's Keys page)".into()),
    }
}

/// The `Authorization` header of a request signed with an account key. The
/// server rebuilds the same text from the request and compares signatures:
/// the verb, the resource type and the date are lower-cased, and the
/// resource link keeps the database and container names exactly as they are.
pub(super) fn signed(key: &[u8], verb: &str, resource_type: &str, link: &str, date: &str) -> String {
    let text = format!(
        "{}\n{}\n{link}\n{}\n\n",
        verb.to_lowercase(),
        resource_type.to_lowercase(),
        date.to_lowercase()
    );
    let signature = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), text.as_bytes());
    encode(&format!(
        "type=master&ver=1.0&sig={}",
        base64_encode(signature.as_ref())
    ))
}

/// The `Authorization` header that carries an Entra ID token.
pub(super) fn with_token(token: &str) -> String {
    encode(&format!("type=aad&ver=1.0&sig={token}"))
}

/// Percent-encode everything except RFC 3986's unreserved characters. Used
/// for the `Authorization` value and for names in a URL path.
pub(super) fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The time now as an HTTP date, the form `x-ms-date` needs. The server
/// refuses a date more than 15 minutes from its own clock.
pub(super) fn now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    http_date(secs)
}

/// `secs` since 1970 as `Thu, 27 Apr 2017 00:51:12 GMT` (RFC 7231).
fn http_date(secs: u64) -> String {
    // 1 January 1970 was a Thursday.
    const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let days = secs / 86_400;
    let (year, month, day) = civil_from_days(days as i64);
    let seconds = secs % 86_400;
    format!(
        "{}, {day:02} {} {year:04} {:02}:{:02}:{:02} GMT",
        WEEKDAYS[(days % 7) as usize],
        MONTHS[month as usize - 1],
        seconds / 3600,
        seconds % 3600 / 60,
        seconds % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Microsoft's worked example in the Cosmos DB REST reference
    /// ("Access control on Cosmos DB resources", Example Encoding).
    #[test]
    fn signatures_match_the_documented_example() {
        let key =
            decode_key("dsZQi3KtZmCv1ljt3VNWNm7sQUF1y5rJfC6kv5JiwvW0EndXdDku/dkKBp8/ufDToSxLzR4y+O/0H/t4bQtVNw==")
                .unwrap();
        let header = signed(&key, "GET", "dbs", "dbs/ToDoList", "Thu, 27 Apr 2017 00:51:12 GMT");
        // The documentation shows the same value encoded with lower-case hex.
        assert_eq!(
            header.to_lowercase(),
            "type%3dmaster%26ver%3d1.0%26sig%3dc09PEVJrgp2uQRkr934kFbTqhByc7TVr3OHyqlu%2bc%2bc%3d".to_lowercase()
        );
        assert_eq!(
            header,
            "type%3Dmaster%26ver%3D1.0%26sig%3Dc09PEVJrgp2uQRkr934kFbTqhByc7TVr3OHyqlu%2Bc%2Bc%3D"
        );
    }

    #[test]
    fn tokens_are_carried_encoded() {
        assert_eq!(with_token("eyJ0.a-b_c"), "type%3Daad%26ver%3D1.0%26sig%3DeyJ0.a-b_c");
    }

    #[test]
    fn dates_are_http_dates() {
        assert_eq!(http_date(1_493_254_272), "Thu, 27 Apr 2017 00:51:12 GMT");
        assert_eq!(http_date(0), "Thu, 01 Jan 1970 00:00:00 GMT");
        assert_eq!(http_date(951_782_400), "Tue, 29 Feb 2000 00:00:00 GMT");
        assert!(now().ends_with(" GMT"));
    }

    #[test]
    fn keys_must_be_base64_and_hosts_get_their_default_port() {
        assert!(decode_key("not a key!").is_err());
        assert!(decode_key("").is_err());
        assert_eq!(default_port("localhost"), 8081);
        assert_eq!(default_port("127.0.0.1"), 8081);
        assert_eq!(default_port("[::1]"), 8081);
        assert_eq!(default_port("myaccount.documents.azure.com"), 443);
        let cfg = |host: &str| config::Cosmos {
            tls: Default::default(),
            host: host.into(),
            port: None,
            database: None,
            container: None,
            sslmode: None,
            trust_server_certificate: false,
            pins: Vec::new(),
        };
        let key = Some("c2VjcmV0");
        let local = Credentials::from_parts(&cfg("localhost"), key).unwrap();
        assert_eq!(local.base_url, "http://localhost:8081");
        assert!(matches!(local.auth, Auth::Key(ref k) if k == b"secret"));
        let account = Credentials::from_parts(&cfg("https://myaccount.documents.azure.com:443/"), key).unwrap();
        assert_eq!(account.base_url, "https://myaccount.documents.azure.com:443");
        assert_eq!(
            Credentials::from_parts(&cfg("myaccount.documents.azure.com"), key)
                .unwrap()
                .base_url,
            "https://myaccount.documents.azure.com:443"
        );
        // Without COSMOS_KEY, an Entra ID token is fetched only when needed,
        // and it travels only over HTTPS.
        assert!(matches!(
            Credentials::from_parts(&cfg("myaccount.documents.azure.com"), Some("  "))
                .unwrap()
                .auth,
            Auth::Entra(_)
        ));
        assert!(Credentials::from_parts(&cfg("localhost"), None).is_err());
        assert!(Credentials::from_parts(&cfg("http://cosmos.example.com"), key).is_err());
    }
}
