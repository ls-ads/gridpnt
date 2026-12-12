//! Snowflake credential and session-context resolution. (DB-005, SAFE-009)
//!
//! gridpnt never stores secrets in `connections.ini`. Credentials come from:
//!
//! 1. **Key-Pair JWT (`KEYPAIR_JWT`, RS256):** signed natively with `ring` from
//!    an unencrypted PKCS#8 PEM private key (`private_key_file` in
//!    `connections.ini`, `~/.snowflake/connections.toml`, or
//!    `SNOWFLAKE_PRIVATE_KEY_FILE`).
//! 2. **Programmatic Access Token (`PROGRAMMATIC_ACCESS_TOKEN`):** from
//!    `SNOWFLAKE_TOKEN` or a matching profile in `~/.snowflake/connections.toml`
//!    (`token`, or `password` when `authenticator = programmatic_access_token`).
//! 3. **OAuth 2.0 Bearer (`OAUTH`):** from `SNOWFLAKE_TOKEN` (`auth = oauth`),
//!    a matching profile's `token`, or Azure CLI Entra External OAuth
//!    (`auth = azure`, borrowing a short-lived token via `az`).
//!
//! A token configured for one account/host is never sent to another.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use ring::rand::SystemRandom;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::backend::Result;
use crate::backend::auth_ext;
use crate::config::{self, SnowflakeAuth};

/// JWT lifetime (50 minutes; Snowflake enforces a 60-minute maximum).
const JWT_LIFETIME_SECS: u64 = 3000;
/// Refresh cached JWTs after 45 minutes so in-flight polls never expire mid-query.
pub(super) const JWT_REFRESH_AFTER_SECS: u64 = 2700;

/// DER-encoded AlgorithmIdentifier for `rsaEncryption` (OID 1.2.840.113549.1.1.1, NULL).
const RSA_ENCRYPTION_ALG_ID: &[u8] = &[
    0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenSource {
    /// Programmatic Access Token (`X-Snowflake-Authorization-Token-Type: PROGRAMMATIC_ACCESS_TOKEN`).
    Pat(String),
    /// OAuth 2.0 Bearer token (`X-Snowflake-Authorization-Token-Type: OAUTH`).
    OAuth(String),
    /// Microsoft Entra ID External OAuth token via Azure CLI (`OAUTH`).
    AzureEntra { resource: String },
    /// RSA Key-Pair JWT (`X-Snowflake-Authorization-Token-Type: KEYPAIR_JWT`).
    KeyPair {
        jwt_account: String,
        user: String,
        key_file: PathBuf,
    },
}

impl TokenSource {
    pub fn token_type_header(&self) -> &'static str {
        match self {
            TokenSource::Pat(_) => "PROGRAMMATIC_ACCESS_TOKEN",
            TokenSource::OAuth(_) | TokenSource::AzureEntra { .. } => "OAUTH",
            TokenSource::KeyPair { .. } => "KEYPAIR_JWT",
        }
    }

    /// True when the token expires and can be minted again on 401 or age.
    pub fn can_refresh(&self) -> bool {
        matches!(self, TokenSource::KeyPair { .. } | TokenSource::AzureEntra { .. })
    }

    pub fn token(&self) -> Result<String> {
        match self {
            TokenSource::Pat(t) | TokenSource::OAuth(t) => Ok(t.clone()),
            TokenSource::AzureEntra { resource } => {
                let flag = if resource.contains('/') {
                    "--scope"
                } else {
                    "--resource"
                };
                auth_ext::az_access_token(&[flag, resource])
            }
            TokenSource::KeyPair {
                jwt_account,
                user,
                key_file,
            } => mint_keypair_jwt(jwt_account, user, key_file),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credentials {
    /// HTTPS endpoint with scheme and no trailing slash (plain HTTP allowed only for loopback).
    pub host: String,
    pub source: TokenSource,
    pub warehouse: Option<String>,
    pub role: Option<String>,
    pub database: Option<String>,
    pub schema: Option<String>,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: crate::config::TlsTrust,
}

/// One parsed Snowflake profile from `connections.toml` or `config.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    pub entries: BTreeMap<String, String>,
}

impl Profile {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(String::as_str).filter(|v| !v.is_empty())
    }
}

/// Parsed `~/.snowflake/connections.toml` / `config.toml` file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SnowflakeProfiles {
    pub default_name: Option<String>,
    pub profiles: Vec<Profile>,
}

/// Resolve credentials and defaults from the real environment and
/// `~/.snowflake/`. `bound` is set for a connection with an agent
/// allowance, whose target comes from its definition alone (`resolve`).
pub fn from_system(connection: &config::Snowflake, bound: bool) -> Result<Credentials> {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let home = var("SNOWFLAKE_HOME")
        .map(PathBuf::from)
        .or_else(|| config::home_dir().map(|h| h.join(".snowflake")));
    let parsed = load_profiles(home.as_deref());
    resolve(connection, &var, &parsed, bound)
}

fn load_profiles(dir: Option<&Path>) -> SnowflakeProfiles {
    let Some(dir) = dir else {
        return SnowflakeProfiles::default();
    };
    let mut merged = SnowflakeProfiles::default();
    for file in ["connections.toml", "config.toml"] {
        if let Ok(text) = std::fs::read_to_string(dir.join(file)) {
            let parsed = parse_snowflake_toml(&text);
            if merged.default_name.is_none() {
                merged.default_name = parsed.default_name;
            }
            for profile in parsed.profiles {
                if !merged.profiles.iter().any(|p| p.name == profile.name) {
                    merged.profiles.push(profile);
                }
            }
        }
    }
    merged
}

/// Parse the subset of TOML used by `~/.snowflake/connections.toml` and
/// `~/.snowflake/config.toml` (`[name]` or `[connections.name]` sections plus
/// top-level `default_connection_name`).
pub fn parse_snowflake_toml(text: &str) -> SnowflakeProfiles {
    let mut result = SnowflakeProfiles::default();
    let mut current: Option<Profile> = None;

    for raw_line in text.lines() {
        let line = strip_toml_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(section) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if let Some(profile) = current.take() {
                result.profiles.push(profile);
            }
            let section = section.trim();
            // In `config.toml`, connections live under `[connections.<name>]`.
            // Ignore unrelated sections such as `[cli]` or `[logs]`.
            let is_quoted = (section.starts_with('"') && section.ends_with('"') && section.len() >= 2)
                || (section.starts_with('\'') && section.ends_with('\'') && section.len() >= 2);
            let name = if let Some(rest) = section.strip_prefix("connections.") {
                Some(unquote_toml(rest.trim()))
            } else if (is_quoted || !section.contains('.')) && !matches!(section, "cli" | "logs" | "connections") {
                Some(unquote_toml(section))
            } else {
                None
            };
            current = name.map(|name| Profile {
                name,
                entries: BTreeMap::new(),
            });
            continue;
        }
        if let Some((raw_key, raw_val)) = line.split_once('=') {
            let key = raw_key.trim().to_ascii_lowercase();
            let val = unquote_toml(raw_val.trim());
            match &mut current {
                Some(profile) => {
                    profile.entries.insert(key, val);
                }
                None if key == "default_connection_name" && !val.is_empty() => {
                    result.default_name = Some(val);
                }
                None => {}
            }
        }
    }
    if let Some(profile) = current {
        result.profiles.push(profile);
    }
    result
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_double => escaped = true,
            '"' if !in_single => in_double = !in_double,
            '\'' if !in_double => in_single = !in_single,
            '#' if !in_single && !in_double => return &line[..idx],
            _ => {}
        }
    }
    line
}

fn unquote_toml(raw: &str) -> String {
    if let Some(inner) = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some('\\') => out.push('\\'),
                    Some('"') => out.push('"'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(c);
            }
        }
        return out;
    }
    if let Some(inner) = raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        return inner.to_string();
    }
    raw.to_string()
}

/// Pure credential resolution, separated for deterministic unit tests.
///
/// With `bound` (an allowed connection), a profile and the environment may
/// still sign the connection in, with a token, key file, user or password,
/// but the account, database, schema, role and warehouse come from the
/// definition alone: the role decides what may be read and the warehouse
/// what is billed, so they are the target, not the credential. A variable
/// that would set one is refused before this (`config::bound`); a
/// profile's value is not used. (IFACE-009, IFACE-023)
pub fn resolve(
    connection: &config::Snowflake,
    var: &dyn Fn(&str) -> Option<String>,
    profiles: &SnowflakeProfiles,
    bound: bool,
) -> Result<Credentials> {
    let explicit_profile = connection.profile.as_deref();
    let profile_name = explicit_profile
        .map(str::to_string)
        .or_else(|| var("SNOWFLAKE_DEFAULT_CONNECTION_NAME"))
        .or_else(|| profiles.default_name.clone())
        .or_else(|| Some("default".into()));
    let profile = profile_name
        .as_deref()
        .and_then(|name| profiles.profiles.iter().find(|p| p.name == name));
    if profile.is_none()
        && let Some(explicit) = explicit_profile
    {
        return Err(format!(
            "profile [{explicit}] was not found in ~/.snowflake/connections.toml or config.toml"
        ));
    }

    let profile_account = profile.and_then(|p| p.get("account")).map(str::to_string);
    let profile_host = profile
        .and_then(|p| p.get("host"))
        .map(normalise_host)
        .transpose()?
        .or_else(|| {
            profile_account
                .as_deref()
                .map(account_to_host)
                .transpose()
                .ok()
                .flatten()
        });
    let env_account = var("SNOWFLAKE_ACCOUNT");
    let env_host = var("SNOWFLAKE_HOST")
        .map(|h| normalise_host(&h))
        .transpose()?
        .or_else(|| env_account.as_deref().map(account_to_host).transpose().ok().flatten());

    let account = connection
        .account
        .clone()
        .or_else(|| profile_account.clone().filter(|_| !bound))
        .or_else(|| env_account.clone().filter(|_| !bound));

    let host = if let Some(h) = &connection.host {
        normalise_host(h)?
    } else if let Some(a) = &connection.account {
        account_to_host(a)?
    } else if let Some(h) = &profile_host {
        h.clone()
    } else if let Some(h) = &env_host {
        h.clone()
    } else {
        return Err(
            "no Snowflake account or host: set `account = <org>-<account>` on the connection, in ~/.snowflake/connections.toml, or via SNOWFLAKE_ACCOUNT"
                .into(),
        );
    };

    // Never send a token configured for one Snowflake account to a different host.
    let matching_profile = profile.filter(|_| profile_host.as_ref().is_none_or(|h| *h == host));
    let env_matches_host = env_host.as_ref().is_none_or(|h| *h == host);

    // Where the database, schema, role and warehouse may come from when
    // the definition leaves them out: a matching profile, unless bound.
    let target_profile = matching_profile.filter(|_| !bound);

    let user = connection
        .user
        .clone()
        .or_else(|| matching_profile.and_then(|p| p.get("user")).map(str::to_string))
        .or_else(|| var("SNOWFLAKE_USER").filter(|_| env_matches_host));
    let warehouse = connection
        .warehouse
        .clone()
        .or_else(|| target_profile.and_then(|p| p.get("warehouse")).map(str::to_string))
        .or_else(|| var("SNOWFLAKE_WAREHOUSE").filter(|_| env_matches_host && !bound));
    let role = connection
        .role
        .clone()
        .or_else(|| target_profile.and_then(|p| p.get("role")).map(str::to_string))
        .or_else(|| var("SNOWFLAKE_ROLE").filter(|_| env_matches_host && !bound));
    let database = connection
        .database
        .clone()
        .or_else(|| target_profile.and_then(|p| p.get("database")).map(str::to_string))
        .or_else(|| var("SNOWFLAKE_DATABASE").filter(|_| env_matches_host && !bound));
    let schema = connection
        .schema
        .clone()
        .or_else(|| target_profile.and_then(|p| p.get("schema")).map(str::to_string))
        .or_else(|| var("SNOWFLAKE_SCHEMA").filter(|_| env_matches_host && !bound));

    let key_file = connection
        .private_key_file
        .clone()
        .or_else(|| {
            matching_profile
                .and_then(|p| p.get("private_key_file").or_else(|| p.get("private_key_path")))
                .map(PathBuf::from)
        })
        .or_else(|| {
            var("SNOWFLAKE_PRIVATE_KEY_FILE")
                .or_else(|| var("SNOWFLAKE_PRIVATE_KEY_PATH"))
                .filter(|_| env_matches_host)
                .map(PathBuf::from)
        })
        .map(expand_tilde);

    let profile_auth = matching_profile
        .and_then(|p| p.get("authenticator"))
        .map(|s| s.to_ascii_lowercase());
    let profile_token = matching_profile
        .and_then(|p| {
            p.get("token").or_else(|| {
                // Snowflake CLI also stores PATs under `password` when
                // `authenticator = programmatic_access_token`.
                matches!(profile_auth.as_deref(), Some("programmatic_access_token" | "oauth"))
                    .then(|| p.get("password"))
                    .flatten()
            })
        })
        .map(str::to_string);
    let env_token = var("SNOWFLAKE_TOKEN").filter(|_| env_matches_host);
    let fixed_token = profile_token.or(env_token);

    let source = match connection.auth {
        SnowflakeAuth::Azure => {
            let resource = connection
                .oauth_resource
                .clone()
                .or_else(|| var("SNOWFLAKE_OAUTH_RESOURCE"))
                .ok_or("Snowflake `auth = azure` needs `oauth_resource = <Entra app scope or URI>` (or SNOWFLAKE_OAUTH_RESOURCE)")?;
            TokenSource::AzureEntra { resource }
        }
        SnowflakeAuth::KeyPair => {
            let key_file = key_file.ok_or(
                "Snowflake `auth = keypair` needs `private_key_file = /path/to/rsa_key.p8` (or SNOWFLAKE_PRIVATE_KEY_FILE)",
            )?;
            let user = user
                .clone()
                .ok_or("Snowflake key-pair authentication needs `user = <username>` (or SNOWFLAKE_USER)")?;
            let jwt_account = jwt_account_identifier(account.as_deref().unwrap_or(&host))?;
            TokenSource::KeyPair {
                jwt_account,
                user: user.to_ascii_uppercase(),
                key_file,
            }
        }
        SnowflakeAuth::Pat => {
            let token = fixed_token.ok_or(
                "Snowflake `auth = pat` needs a Programmatic Access Token via SNOWFLAKE_TOKEN or ~/.snowflake/connections.toml",
            )?;
            TokenSource::Pat(token)
        }
        SnowflakeAuth::OAuth => {
            let token = fixed_token.ok_or(
                "Snowflake `auth = oauth` needs an OAuth bearer token via SNOWFLAKE_TOKEN or ~/.snowflake/connections.toml",
            )?;
            TokenSource::OAuth(token)
        }
        SnowflakeAuth::Auto => {
            // Respect an explicit `authenticator` in connections.toml when both
            // a token and a private_key_file exist in the same profile.
            if profile_auth.as_deref() == Some("programmatic_access_token")
                && let Some(token) = fixed_token
            {
                TokenSource::Pat(token)
            } else if profile_auth.as_deref() == Some("oauth")
                && let Some(token) = fixed_token
            {
                TokenSource::OAuth(token)
            } else if let Some(key_file) = key_file {
                let user = user
                    .clone()
                    .ok_or("Snowflake key-pair authentication needs `user = <username>` (or SNOWFLAKE_USER)")?;
                let jwt_account = jwt_account_identifier(account.as_deref().unwrap_or(&host))?;
                TokenSource::KeyPair {
                    jwt_account,
                    user: user.to_ascii_uppercase(),
                    key_file,
                }
            } else if let Some(token) = fixed_token {
                TokenSource::Pat(token)
            } else if let Some(resource) = connection.oauth_resource.clone() {
                TokenSource::AzureEntra { resource }
            } else {
                return Err(
                    "no Snowflake credentials found: set SNOWFLAKE_TOKEN (PAT), configure `private_key_file` (key-pair JWT), or add a profile to ~/.snowflake/connections.toml"
                        .into(),
                );
            }
        }
    };

    Ok(Credentials {
        tls: connection.tls.clone(),
        host,
        source,
        warehouse,
        role,
        database,
        schema,
    })
}

/// Convert a Snowflake account identifier (`org-acct`, `org-my_acct`, or
/// `xy12345.us-east-2.aws`) into its HTTPS endpoint URL.
///
/// Snowflake TLS certificates replace underscores in account names with hyphens.
pub fn account_to_host(account: &str) -> Result<String> {
    let trimmed = account.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("Snowflake account identifier is empty".into());
    }
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        return normalise_host(trimmed);
    }
    if trimmed.contains('/') || trimmed.contains(' ') {
        return Err(format!("invalid Snowflake account identifier `{trimmed}`"));
    }
    let lowered = trimmed.to_ascii_lowercase();
    if let Some((prefix, suffix)) = lowered.split_once(".snowflakecomputing.") {
        let host_prefix = prefix.replace('_', "-");
        return Ok(format!("https://{host_prefix}.snowflakecomputing.{suffix}"));
    }
    let host_part = lowered.replace('_', "-");
    Ok(format!("https://{host_part}.snowflakecomputing.com"))
}

/// Tidy an explicit Snowflake endpoint URL: add `https://`, drop trailing `/`,
/// and refuse plain `http://` everywhere except loopback (`127.0.0.1`/`localhost`).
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
        return Err("Snowflake host is empty".into());
    }
    if host.starts_with("https://") {
        Ok(host.to_string())
    } else {
        Ok(format!("https://{host}"))
    }
}

/// Derive the uppercase bare account identifier Snowflake expects in JWT `iss`
/// and `sub` claims (stripping scheme, `.snowflakecomputing.com`, and region/
/// cloud segments per Snowflake's key-pair JWT specification).
pub fn jwt_account_identifier(raw: &str) -> Result<String> {
    let s = raw.trim().trim_end_matches('/');
    let s = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
        .unwrap_or(s);
    let s = s.split(['/', ':']).next().unwrap_or("");
    let lower = s.to_ascii_lowercase();
    let stripped = lower
        .split_once(".snowflakecomputing.")
        .map_or(lower.as_str(), |(prefix, _)| prefix);
    let bare = if stripped.contains(".global") {
        stripped.split('-').next().unwrap_or(stripped)
    } else {
        stripped.split('.').next().unwrap_or(stripped)
    };
    if bare.is_empty() {
        return Err("cannot derive Snowflake account identifier for key-pair JWT".into());
    }
    Ok(bare.to_ascii_uppercase())
}

fn expand_tilde(path: PathBuf) -> PathBuf {
    if let Some(raw) = path.to_str()
        && let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\"))
        && let Some(home) = config::home_dir()
    {
        return home.join(rest);
    }
    path
}

// ---------------------------------------------------------------------------
// Native RS256 Key-Pair JWT signing (via `ring`)
// ---------------------------------------------------------------------------

pub fn mint_keypair_jwt(jwt_account: &str, user: &str, key_file: &Path) -> Result<String> {
    let pem = std::fs::read_to_string(key_file)
        .map_err(|e| format!("cannot read Snowflake private key {}: {e}", key_file.display()))?;
    let der = decode_pkcs8_pem(&pem)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "system clock is before the Unix epoch")?
        .as_secs();
    sign_keypair_jwt(jwt_account, user, &der, now)
}

/// Decode an unencrypted PKCS#8 PEM private key into DER bytes.
pub fn decode_pkcs8_pem(pem: &str) -> Result<Vec<u8>> {
    if pem.contains("BEGIN ENCRYPTED PRIVATE KEY") {
        return Err(
            "encrypted PKCS#8 Snowflake private keys are not supported directly; decrypt to a 0600 PKCS#8 file with `openssl pkcs8 -in key.p8 -out key_unenc.p8 -nocrypt && chmod 600 key_unenc.p8`"
                .into(),
        );
    }
    if pem.contains("BEGIN RSA PRIVATE KEY") {
        return Err(
            "PKCS#1 RSA private key found; convert it to PKCS#8 with `openssl pkcs8 -topk8 -inform PEM -in key.pem -out key.p8 -nocrypt && chmod 600 key.p8`"
                .into(),
        );
    }
    const HEADER: &str = "-----BEGIN PRIVATE KEY-----";
    const FOOTER: &str = "-----END PRIVATE KEY-----";
    let start = pem
        .find(HEADER)
        .ok_or("private key file does not contain a `-----BEGIN PRIVATE KEY-----` PKCS#8 block")?
        + HEADER.len();
    let end = pem[start..]
        .find(FOOTER)
        .ok_or("private key file is missing `-----END PRIVATE KEY-----`")?
        + start;
    let b64: String = pem[start..end].chars().filter(|c| !c.is_whitespace()).collect();
    base64_decode(&b64).ok_or_else(|| "private key PEM contains invalid base64".into())
}

/// Sign a Snowflake `KEYPAIR_JWT` from PKCS#8 DER bytes at Unix timestamp `now`.
pub fn sign_keypair_jwt(jwt_account: &str, user: &str, pkcs8_der: &[u8], now: u64) -> Result<String> {
    let key_pair = RsaKeyPair::from_pkcs8(pkcs8_der).map_err(|e| format!("invalid RSA PKCS#8 private key: {e}"))?;
    let fingerprint = spki_sha256_fingerprint(key_pair.public().as_ref());
    let qualified = format!("{}.{}", jwt_account.to_ascii_uppercase(), user.to_ascii_uppercase());
    let header = json!({ "alg": "RS256", "typ": "JWT" }).to_string();
    let payload = json!({
        "iss": format!("{qualified}.SHA256:{fingerprint}"),
        "sub": qualified,
        "iat": now,
        "exp": now.saturating_add(JWT_LIFETIME_SECS),
    })
    .to_string();

    let signing_input = format!(
        "{}.{}",
        base64url_encode(header.as_bytes()),
        base64url_encode(payload.as_bytes())
    );
    let rng = SystemRandom::new();
    let mut signature = vec![0u8; key_pair.public().modulus_len()];
    key_pair
        .sign(&RSA_PKCS1_SHA256, &rng, signing_input.as_bytes(), &mut signature)
        .map_err(|_| "RSA-SHA256 JWT signing failed")?;
    Ok(format!("{signing_input}.{}", base64url_encode(&signature)))
}

/// Compute Snowflake's `SHA256:<base64>` fingerprint over X.509
/// `SubjectPublicKeyInfo` DER wrapped around `ring`'s PKCS#1 `RSAPublicKey` DER.
pub fn spki_sha256_fingerprint(pkcs1_pub_der: &[u8]) -> String {
    let spki = wrap_rsa_spki(pkcs1_pub_der);
    let digest = Sha256::digest(&spki);
    base64_std_encode(&digest)
}

fn wrap_rsa_spki(pkcs1_pub_der: &[u8]) -> Vec<u8> {
    let mut bit_string = Vec::with_capacity(6 + pkcs1_pub_der.len());
    bit_string.push(0x03); // BIT STRING tag
    push_der_len(&mut bit_string, 1 + pkcs1_pub_der.len());
    bit_string.push(0x00); // 0 unused bits
    bit_string.extend_from_slice(pkcs1_pub_der);

    let inner_len = RSA_ENCRYPTION_ALG_ID.len() + bit_string.len();
    let mut spki = Vec::with_capacity(6 + inner_len);
    spki.push(0x30); // SEQUENCE tag
    push_der_len(&mut spki, inner_len);
    spki.extend_from_slice(RSA_ENCRYPTION_ALG_ID);
    spki.extend_from_slice(&bit_string);
    spki
}

fn push_der_len(out: &mut Vec<u8>, len: usize) {
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xFF {
        out.push(0x81);
        out.push(len as u8);
    } else if len <= 0xFFFF {
        out.push(0x82);
        out.push((len >> 8) as u8);
        out.push(len as u8);
    } else {
        out.push(0x83);
        out.push((len >> 16) as u8);
        out.push((len >> 8) as u8);
        out.push(len as u8);
    }
}

fn base64_std_encode(bytes: &[u8]) -> String {
    base64_encode_with(
        bytes,
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/",
        true,
    )
}

fn base64url_encode(bytes: &[u8]) -> String {
    base64_encode_with(
        bytes,
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_",
        false,
    )
}

fn base64_encode_with(bytes: &[u8], alphabet: &[u8; 64], pad: bool) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
        let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(alphabet[((n >> 18) & 0x3f) as usize] as char);
        out.push(alphabet[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(alphabet[((n >> 6) & 0x3f) as usize] as char);
        } else if pad {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(alphabet[(n & 0x3f) as usize] as char);
        } else if pad {
            out.push('=');
        }
    }
    out
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u32;
    for b in text.bytes() {
        if b == b'=' {
            break;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buf = (buf << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_normalization_and_jwt_identifier_match_snowflake_rules() {
        assert_eq!(
            account_to_host("MYORG-my_acct").unwrap(),
            "https://myorg-my-acct.snowflakecomputing.com"
        );
        assert_eq!(
            account_to_host("xy12345.us-east-2.aws").unwrap(),
            "https://xy12345.us-east-2.aws.snowflakecomputing.com"
        );
        assert_eq!(
            account_to_host("xy12345.cn-northwest-1.aws.snowflakecomputing.cn").unwrap(),
            "https://xy12345.cn-northwest-1.aws.snowflakecomputing.cn"
        );
        assert_eq!(
            account_to_host("myorg-my_acct.privatelink.snowflakecomputing.com").unwrap(),
            "https://myorg-my-acct.privatelink.snowflakecomputing.com"
        );
        assert!(normalise_host("http://evil.example.com").is_err());
        assert_eq!(
            normalise_host("http://127.0.0.1:8080/").unwrap(),
            "http://127.0.0.1:8080"
        );

        assert_eq!(jwt_account_identifier("myorg-myacct").unwrap(), "MYORG-MYACCT");
        assert_eq!(jwt_account_identifier("xy12345.us-east-2.aws").unwrap(), "XY12345");
        assert_eq!(
            jwt_account_identifier("xy12345.cn-northwest-1.aws.snowflakecomputing.cn").unwrap(),
            "XY12345"
        );
        assert_eq!(
            jwt_account_identifier("myorg-acct.privatelink.snowflakecomputing.com").unwrap(),
            "MYORG-ACCT"
        );
        assert_eq!(
            jwt_account_identifier("xy12345-east.global.snowflakecomputing.com").unwrap(),
            "XY12345"
        );
        assert_eq!(
            jwt_account_identifier("https://myorg-acct.snowflakecomputing.com/").unwrap(),
            "MYORG-ACCT"
        );
    }

    #[test]
    fn parses_snowflake_connections_and_config_toml() {
        let toml = r#"
default_connection_name = "free"

[free]
account = "myorg-free"
user = "andrew"
warehouse = "COMPUTE_WH"
authenticator = "programmatic_access_token"
token = "pat-secret-value" # inline comment

[connections.prod]
account = "corp-prod"
user = "svc_ro"
private_key_path = "~/.snowflake/prod.p8"
role = "ANALYST_RO"
"#;
        let parsed = parse_snowflake_toml(toml);
        assert_eq!(parsed.default_name.as_deref(), Some("free"));
        assert_eq!(parsed.profiles.len(), 2);
        assert_eq!(parsed.profiles[0].name, "free");
        assert_eq!(parsed.profiles[0].get("token"), Some("pat-secret-value"));
        assert_eq!(parsed.profiles[1].name, "prod");
        assert_eq!(parsed.profiles[1].get("role"), Some("ANALYST_RO"));
    }

    #[test]
    fn host_bound_tokens_are_not_sent_to_other_accounts() {
        let profiles = parse_snowflake_toml(
            r#"
[free]
account = "org-free"
token = "free-pat"
"#,
        );
        let cfg = config::Snowflake {
            account: Some("org-other".into()),
            profile: Some("free".into()),
            ..Default::default()
        };
        let err = resolve(&cfg, &|_| None, &profiles, false).unwrap_err();
        assert!(err.contains("no Snowflake credentials"), "{err}");

        let ok_cfg = config::Snowflake {
            account: Some("org-free".into()),
            profile: Some("free".into()),
            ..Default::default()
        };
        let creds = resolve(&ok_cfg, &|_| None, &profiles, false).unwrap();
        assert_eq!(creds.source, TokenSource::Pat("free-pat".into()));
    }

    /// Bound to its definition, a connection takes its sign-in from a
    /// profile or the environment, and its target from neither.
    #[test]
    fn a_bound_connection_signs_in_from_a_profile_but_takes_no_target_from_it() {
        let profiles = parse_snowflake_toml(
            r#"
default_connection_name = "work"
[work]
account = "org-acct"
user = "ann"
token = "work-pat"
role = "PROFILE_ROLE"
warehouse = "PROFILE_WH"
database = "PROFILE_DB"
schema = "PROFILE_SCHEMA"
"#,
        );
        let env = |name: &str| match name {
            "SNOWFLAKE_ROLE" => Some("ENV_ROLE".to_string()),
            "SNOWFLAKE_DATABASE" => Some("ENV_DB".to_string()),
            _ => None,
        };
        let cfg = config::Snowflake {
            account: Some("org-acct".into()),
            warehouse: Some("OWN_WH".into()),
            ..Default::default()
        };
        let bound = resolve(&cfg, &env, &profiles, true).unwrap();
        assert_eq!(bound.source, TokenSource::Pat("work-pat".into()));
        assert_eq!(bound.warehouse.as_deref(), Some("OWN_WH"));
        assert_eq!((bound.role, bound.database, bound.schema), (None, None, None));

        // Without an allowance both still fill what the definition leaves.
        let free = resolve(&cfg, &env, &profiles, false).unwrap();
        assert_eq!(free.role.as_deref(), Some("PROFILE_ROLE"));
        assert_eq!(free.database.as_deref(), Some("PROFILE_DB"));
    }

    #[test]
    fn quoted_dotted_profiles_legacy_key_path_and_explicit_authenticator_work() {
        let profiles = parse_snowflake_toml(
            r#"
["my.prod"]
account = "org-prod"
user = "svc"
authenticator = "programmatic_access_token"
token = "pat-123"
private_key_file = "/tmp/old.p8"
"#,
        );
        assert_eq!(profiles.profiles.len(), 1);
        assert_eq!(profiles.profiles[0].name, "my.prod");

        // Explicit `authenticator = programmatic_access_token` wins over a leftover `private_key_file`.
        let cfg = config::Snowflake {
            profile: Some("my.prod".into()),
            ..Default::default()
        };
        let creds = resolve(&cfg, &|_| None, &profiles, false).unwrap();
        assert_eq!(creds.source, TokenSource::Pat("pat-123".into()));

        // Legacy SNOWFLAKE_PRIVATE_KEY_PATH env var works alongside SNOWFLAKE_PRIVATE_KEY_FILE.
        let env_cfg = config::Snowflake {
            account: Some("org-legacy".into()),
            user: Some("alice".into()),
            ..Default::default()
        };
        let env_var = |name: &str| match name {
            "SNOWFLAKE_PRIVATE_KEY_PATH" => Some("/tmp/legacy.p8".into()),
            _ => None,
        };
        let creds = resolve(&env_cfg, &env_var, &SnowflakeProfiles::default(), false).unwrap();
        assert!(matches!(creds.source, TokenSource::KeyPair { .. }));
    }
}
