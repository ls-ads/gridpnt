//! Shared cloud authentication & signing primitives (zero extra crates):
//!
//! - **AWS Signature Version 4 (SigV4)** signing via `ring::hmac` + `sha2`,
//!   plus credential & region resolution from env vars, `~/.aws/credentials`,
//!   `~/.aws/config`, and `aws configure export-credentials` (SSO / assume-role).
//!   Shared by Amazon Athena (`DB-014`), Redshift Data API, and OpenSearch.
//! - **Google Cloud OAuth 2.0** access tokens from Service Account JSON keys
//!   (native RS256 JWT via `ring` exchanged at `token_uri`), Application Default
//!   Credentials (`authorized_user`), `GOOGLE_OAUTH_ACCESS_TOKEN`, or
//!   `gcloud auth print-access-token`. Powers Google BigQuery (`DB-012`).
//!
//! No secrets are ever stored in `connections.ini` (`SAFE-009`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use ring::hmac;
use ring::rand::SystemRandom;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use ureq::Agent;

use crate::backend::Result;
use crate::config;

// ---------------------------------------------------------------------------
// AWS Signature Version 4 (SigV4) & Credential Resolution
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsCredentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigV4Headers {
    pub authorization: String,
    pub amz_date: String,
    pub content_sha256: String,
    pub session_token: Option<String>,
}

/// Sign an HTTP request with AWS Signature Version 4 at the current UTC clock.
#[allow(clippy::too_many_arguments)]
pub fn sign_aws_v4(
    creds: &AwsCredentials,
    region: &str,
    service: &str,
    method: &str,
    canonical_uri: &str,
    query_params: &[(&str, &str)],
    extra_headers: &[(&str, &str)],
    payload: &[u8],
) -> Result<SigV4Headers> {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "system clock is before 1970")?
        .as_secs();
    let amz_date = format_amz_date(secs);
    Ok(sign_aws_v4_at(
        creds,
        region,
        service,
        method,
        canonical_uri,
        query_params,
        extra_headers,
        payload,
        &amz_date,
    ))
}

/// Pure deterministic SigV4 signer (takes explicit `YYYYMMDDTHHMMSSZ` timestamp
/// so tests verify against official AWS SigV4 vectors bit-for-bit).
#[allow(clippy::too_many_arguments)]
pub fn sign_aws_v4_at(
    creds: &AwsCredentials,
    region: &str,
    service: &str,
    method: &str,
    canonical_uri: &str,
    query_params: &[(&str, &str)],
    extra_headers: &[(&str, &str)],
    payload: &[u8],
    amz_date: &str,
) -> SigV4Headers {
    let date_stamp = &amz_date[..8.min(amz_date.len())];
    let payload_hash = sha256_hex(payload);

    // Canonical query string: URI-encoded key=value sorted by encoded key then value.
    let mut encoded_query: Vec<(String, String)> = query_params
        .iter()
        .map(|(k, v)| (aws_uri_encode(k, true), aws_uri_encode(v, true)))
        .collect();
    encoded_query.sort();
    let canonical_query: String = encoded_query
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");

    // Canonical headers: lowercased, trimmed, sorted lexicographically.
    let mut headers: BTreeMap<String, String> = BTreeMap::new();
    for (k, v) in extra_headers {
        let key = k.trim().to_ascii_lowercase();
        let val = collapse_header_ws(v);
        headers
            .entry(key)
            .and_modify(|existing| {
                existing.push(',');
                existing.push_str(&val);
            })
            .or_insert(val);
    }
    headers
        .entry("x-amz-date".into())
        .or_insert_with(|| amz_date.to_string());
    if let Some(tok) = &creds.session_token {
        headers
            .entry("x-amz-security-token".into())
            .or_insert_with(|| tok.trim().to_string());
    }

    let mut canonical_headers = String::new();
    let mut signed_headers_list = Vec::with_capacity(headers.len());
    for (k, v) in &headers {
        canonical_headers.push_str(k);
        canonical_headers.push(':');
        canonical_headers.push_str(v);
        canonical_headers.push('\n');
        signed_headers_list.push(k.as_str());
    }
    let signed_headers = signed_headers_list.join(";");

    let uri = if canonical_uri.is_empty() { "/" } else { canonical_uri };
    let canonical_request = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        method.to_ascii_uppercase(),
        uri,
        canonical_query,
        canonical_headers,
        signed_headers,
        payload_hash
    );

    let credential_scope = format!("{date_stamp}/{region}/{service}/aws4_request");
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{}",
        sha256_hex(canonical_request.as_bytes())
    );

    let signature = sigv4_signature(&creds.secret_access_key, date_stamp, region, service, &string_to_sign);

    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}",
        creds.access_key_id
    );

    SigV4Headers {
        authorization,
        amz_date: amz_date.to_string(),
        content_sha256: payload_hash,
        session_token: creds.session_token.clone(),
    }
}

/// The SigV4 signing key for one day, region and service: the HMAC chain
/// every SigV4 signature starts from.
pub fn sigv4_signing_key(secret_access_key: &str, date_stamp: &str, region: &str, service: &str) -> [u8; 32] {
    let k_date = hmac_sha256(format!("AWS4{secret_access_key}").as_bytes(), date_stamp.as_bytes());
    let k_region = hmac_sha256(&k_date, region.as_bytes());
    let k_service = hmac_sha256(&k_region, service.as_bytes());
    hmac_sha256(&k_service, b"aws4_request")
}

/// The hex SigV4 signature of `string_to_sign`, shared by the HTTP signer,
/// the presigner and Keyspaces' CQL login. (DB-041)
pub fn sigv4_signature(
    secret_access_key: &str,
    date_stamp: &str,
    region: &str,
    service: &str,
    string_to_sign: &str,
) -> String {
    let key = sigv4_signing_key(secret_access_key, date_stamp, region, service);
    hex_lower(&hmac_sha256(&key, string_to_sign.as_bytes()))
}

/// A SigV4 presigned `GET https://{host}/?{params}`, valid for `expires`
/// seconds from `amz_date`, signing `host` and `headers` and the empty body's
/// hash, as botocore's query signer does for services other than S3. Returns
/// `host/?query` with no scheme: the form ElastiCache and MemoryDB take as an
/// IAM login token. (DB-042)
#[allow(clippy::too_many_arguments)]
pub fn presign_aws_v4_at(
    creds: &AwsCredentials,
    region: &str,
    service: &str,
    host: &str,
    params: &[(&str, &str)],
    headers: &[(&str, &str)],
    expires: u32,
    amz_date: &str,
) -> String {
    let date_stamp = &amz_date[..8.min(amz_date.len())];
    let credential_scope = format!("{date_stamp}/{region}/{service}/aws4_request");
    let mut signed: BTreeMap<String, String> = headers
        .iter()
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), collapse_header_ws(v)))
        .collect();
    signed.insert("host".into(), host.to_ascii_lowercase());
    let signed_headers = signed.keys().cloned().collect::<Vec<_>>().join(";");
    let mut query: Vec<(String, String)> = params.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    query.extend([
        ("X-Amz-Algorithm".to_string(), "AWS4-HMAC-SHA256".to_string()),
        (
            "X-Amz-Credential".to_string(),
            format!("{}/{credential_scope}", creds.access_key_id),
        ),
        ("X-Amz-Date".to_string(), amz_date.to_string()),
        ("X-Amz-Expires".to_string(), expires.to_string()),
        ("X-Amz-SignedHeaders".to_string(), signed_headers.clone()),
    ]);
    if let Some(token) = &creds.session_token {
        query.push(("X-Amz-Security-Token".to_string(), token.trim().to_string()));
    }
    let mut encoded: Vec<(String, String)> = query
        .iter()
        .map(|(k, v)| (aws_uri_encode(k, true), aws_uri_encode(v, true)))
        .collect();
    encoded.sort();
    let canonical_query = encoded
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");
    let canonical_headers: String = signed.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
    let canonical_request = format!(
        "GET\n/\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{}",
        sha256_hex(b"")
    );
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{}",
        sha256_hex(canonical_request.as_bytes())
    );
    let signature = sigv4_signature(&creds.secret_access_key, date_stamp, region, service, &string_to_sign);
    format!("{host}/?{canonical_query}&X-Amz-Signature={signature}")
}

/// `presign_aws_v4_at` now, signing only `host`.
pub fn presign_aws_v4(
    creds: &AwsCredentials,
    region: &str,
    service: &str,
    host: &str,
    params: &[(&str, &str)],
    expires: u32,
) -> Result<String> {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "system clock is before 1970")?
        .as_secs();
    Ok(presign_aws_v4_at(
        creds,
        region,
        service,
        host,
        params,
        &[],
        expires,
        &format_amz_date(secs),
    ))
}

/// Resolve AWS credentials and region from environment variables,
/// `~/.aws/credentials` + `~/.aws/config`, or `aws configure export-credentials`.
pub fn resolve_aws_from_system(profile: Option<&str>, region: Option<&str>) -> Result<(AwsCredentials, String)> {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let home = config::home_dir();
    let creds_file = var("AWS_SHARED_CREDENTIALS_FILE")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|h| h.join(".aws").join("credentials")));
    let config_file = var("AWS_CONFIG_FILE")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|h| h.join(".aws").join("config")));

    let creds_text = creds_file.and_then(|p| std::fs::read_to_string(p).ok());
    let config_text = config_file.and_then(|p| std::fs::read_to_string(p).ok());

    let resolved_region = resolve_aws_region(profile, region, &var, config_text.as_deref())
        .ok_or("no AWS region configured: set `region = us-east-1` on the connection, AWS_REGION, or ~/.aws/config")?;

    if let Some(creds) = resolve_aws_static(profile, &var, creds_text.as_deref()) {
        return Ok((creds, resolved_region));
    }

    // Fall back to AWS CLI v2 `aws configure export-credentials` (handles SSO,
    // assume-role, WebIdentity, and credential_process transparently).
    let effective_profile = profile
        .map(str::to_string)
        .or_else(|| var("AWS_PROFILE"))
        .or_else(|| var("AWS_DEFAULT_PROFILE"));
    let creds = aws_cli_export_credentials(effective_profile.as_deref())?;
    Ok((creds, resolved_region))
}

pub fn resolve_aws_region(
    profile: Option<&str>,
    explicit_region: Option<&str>,
    var: &dyn Fn(&str) -> Option<String>,
    aws_config_ini: Option<&str>,
) -> Option<String> {
    if let Some(r) = explicit_region.filter(|s| !s.is_empty()) {
        return Some(r.to_string());
    }
    if let Some(r) = var("AWS_REGION").or_else(|| var("AWS_DEFAULT_REGION")) {
        return Some(r);
    }
    let text = aws_config_ini?;
    let prof = profile
        .map(str::to_string)
        .or_else(|| var("AWS_PROFILE"))
        .or_else(|| var("AWS_DEFAULT_PROFILE"))
        .unwrap_or_else(|| "default".into());
    let sections = config::parse_ini(text);
    let target_a = format!("profile {prof}");
    sections
        .iter()
        .find(|s| s.name == prof || s.name == target_a)
        .and_then(|s| s.get("region"))
        .map(str::to_string)
}

pub fn resolve_aws_static(
    profile: Option<&str>,
    var: &dyn Fn(&str) -> Option<String>,
    aws_creds_ini: Option<&str>,
) -> Option<AwsCredentials> {
    // When no explicit profile is pinned on the connection, env vars win (standard AWS SDK chain).
    if profile.is_none()
        && let (Some(ak), Some(sk)) = (var("AWS_ACCESS_KEY_ID"), var("AWS_SECRET_ACCESS_KEY"))
    {
        return Some(AwsCredentials {
            access_key_id: ak,
            secret_access_key: sk,
            session_token: var("AWS_SESSION_TOKEN"),
        });
    }
    let text = aws_creds_ini?;
    let prof = profile
        .map(str::to_string)
        .or_else(|| var("AWS_PROFILE"))
        .or_else(|| var("AWS_DEFAULT_PROFILE"))
        .unwrap_or_else(|| "default".into());
    let sections = config::parse_ini(text);
    let sec = sections.iter().find(|s| s.name == prof)?;
    let ak = sec.get("aws_access_key_id")?.to_string();
    let sk = sec.get("aws_secret_access_key")?.to_string();
    let st = sec.get("aws_session_token").map(str::to_string);
    Some(AwsCredentials {
        access_key_id: ak,
        secret_access_key: sk,
        session_token: st,
    })
}

#[derive(Deserialize)]
struct AwsExportedCreds {
    #[serde(rename = "AccessKeyId")]
    access_key_id: String,
    #[serde(rename = "SecretAccessKey")]
    secret_access_key: String,
    #[serde(rename = "SessionToken")]
    session_token: Option<String>,
}

fn aws_cli_export_credentials(profile: Option<&str>) -> Result<AwsCredentials> {
    let program = if cfg!(windows) { "aws.cmd" } else { "aws" };
    let out = crate::backend::proxy::command(program)
        .and_then(|mut cmd| {
            cmd.args(["configure", "export-credentials", "--format", "process"]);
            if let Some(p) = profile {
                cmd.args(["--profile", p]);
            }
            cmd.output()
        })
        .map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "no AWS credentials found in environment or ~/.aws/credentials, and AWS CLI (`aws`) was not found on PATH"
                .into()
        } else {
            format!("could not run AWS CLI: {e}")
        }
    })?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let msg = stderr.trim();
        return Err(if msg.is_empty() {
            "AWS CLI could not export credentials (run `aws sso login` or configure ~/.aws/credentials)".into()
        } else {
            format!("AWS CLI: {msg}")
        });
    }
    let parsed: AwsExportedCreds =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("unexpected reply from AWS CLI: {e}"))?;
    Ok(AwsCredentials {
        access_key_id: parsed.access_key_id,
        secret_access_key: parsed.secret_access_key,
        session_token: parsed.session_token.filter(|s| !s.is_empty()),
    })
}

// ---------------------------------------------------------------------------
// Google Cloud OAuth 2.0 Token Resolution (BigQuery)
// ---------------------------------------------------------------------------

pub const BIGQUERY_OAUTH_SCOPE: &str = "https://www.googleapis.com/auth/bigquery";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GcpTokenSource {
    /// Static or test bearer token (e.g. `GOOGLE_OAUTH_ACCESS_TOKEN`).
    Bearer(String),
    /// Service Account JSON key file (signed locally with RS256 via `ring`).
    ServiceAccount {
        client_email: String,
        private_key_pem: String,
        token_uri: String,
        scope: String,
    },
    /// Application Default Credentials `authorized_user` refresh token.
    AuthorizedUser {
        client_id: String,
        client_secret: String,
        refresh_token: String,
        token_uri: String,
    },
    /// Borrow a short-lived token from `gcloud auth print-access-token`.
    GcloudCli,
}

#[derive(Deserialize)]
struct GcpCredFile {
    #[serde(rename = "type")]
    cred_type: String,
    client_email: Option<String>,
    private_key: Option<String>,
    token_uri: Option<String>,
    client_id: Option<String>,
    client_secret: Option<String>,
    refresh_token: Option<String>,
    quota_project_id: Option<String>,
    project_id: Option<String>,
}

#[derive(Deserialize)]
struct OAuthTokenReply {
    access_token: String,
}

/// Whether `base_url` is one of Google's API hosts over HTTPS, the only
/// place a Google token may go. Regional, private (`private.googleapis.com`,
/// `restricted.googleapis.com`) and Private Service Connect endpoints are all
/// under googleapis.com.
pub fn is_google_api(base_url: &str) -> bool {
    let Some(rest) = base_url.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or(rest);
    let host = match authority.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => host,
        _ => authority,
    };
    let host = host.to_ascii_lowercase();
    host.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        && (host == "googleapis.com" || host.ends_with(".googleapis.com"))
}

/// Whether `host` (a name, no port) is one of AWS's own: under
/// amazonaws.com, or amazonaws.com.cn in China. An AWS signature goes to no
/// other host. (SAFE-009)
pub fn is_aws_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    host.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        && (host.ends_with(".amazonaws.com") || host.ends_with(".amazonaws.com.cn"))
}

/// Resolve GCP OAuth token source (and optional default project ID) from the
/// connection's own `credentials_file` first (so a least-privilege service
/// account is never overridden by the environment), then
/// `GOOGLE_OAUTH_ACCESS_TOKEN`, `GOOGLE_APPLICATION_CREDENTIALS`,
/// `~/.config/gcloud/application_default_credentials.json`, or `gcloud`.
pub fn resolve_gcp_from_system(
    credentials_file: Option<&Path>,
    scope: &str,
) -> Result<(GcpTokenSource, Option<String>)> {
    if let Some(path) = credentials_file.map(expand_tilde_path) {
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("cannot read Google credentials file {}: {e}", path.display()))?;
        return parse_gcp_credentials_json(&text, scope);
    }
    if let Ok(tok) = std::env::var("GOOGLE_OAUTH_ACCESS_TOKEN")
        && !tok.trim().is_empty()
    {
        return Ok((GcpTokenSource::Bearer(tok.trim().to_string()), None));
    }

    let candidate_file = std::env::var("GOOGLE_APPLICATION_CREDENTIALS")
        .ok()
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(default_adc_path);

    if let Some(path) = candidate_file
        && path.exists()
    {
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("cannot read Google credentials file {}: {e}", path.display()))?;
        return parse_gcp_credentials_json(&text, scope);
    }

    Ok((GcpTokenSource::GcloudCli, None))
}

/// Parse a Google Service Account or ADC `authorized_user` JSON payload.
pub fn parse_gcp_credentials_json(text: &str, scope: &str) -> Result<(GcpTokenSource, Option<String>)> {
    let parsed: GcpCredFile =
        serde_json::from_str(text).map_err(|e| format!("invalid Google credentials JSON: {e}"))?;
    let project = parsed.project_id.or(parsed.quota_project_id).filter(|s| !s.is_empty());
    let token_uri = parsed
        .token_uri
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "https://oauth2.googleapis.com/token".into());

    match parsed.cred_type.as_str() {
        "service_account" => {
            let client_email = parsed
                .client_email
                .filter(|s| !s.is_empty())
                .ok_or("Google service_account JSON is missing `client_email`")?;
            let private_key_pem = parsed
                .private_key
                .filter(|s| !s.is_empty())
                .ok_or("Google service_account JSON is missing `private_key`")?;
            Ok((
                GcpTokenSource::ServiceAccount {
                    client_email,
                    private_key_pem,
                    token_uri,
                    scope: scope.to_string(),
                },
                project,
            ))
        }
        "authorized_user" => {
            let client_id = parsed
                .client_id
                .filter(|s| !s.is_empty())
                .ok_or("Google ADC JSON is missing `client_id`")?;
            let client_secret = parsed
                .client_secret
                .filter(|s| !s.is_empty())
                .ok_or("Google ADC JSON is missing `client_secret`")?;
            let refresh_token = parsed
                .refresh_token
                .filter(|s| !s.is_empty())
                .ok_or("Google ADC JSON is missing `refresh_token`")?;
            Ok((
                GcpTokenSource::AuthorizedUser {
                    client_id,
                    client_secret,
                    refresh_token,
                    token_uri,
                },
                project,
            ))
        }
        other => Err(format!(
            "unsupported Google credentials type `{other}` (expected `service_account` or `authorized_user`)"
        )),
    }
}

impl GcpTokenSource {
    pub fn can_refresh(&self) -> bool {
        !matches!(self, GcpTokenSource::Bearer(_))
    }

    /// Acquire a fresh OAuth 2.0 bearer access token.
    pub fn fetch_token(&self, agent: &Agent) -> Result<String> {
        match self {
            GcpTokenSource::Bearer(t) => Ok(t.clone()),
            GcpTokenSource::ServiceAccount {
                client_email,
                private_key_pem,
                token_uri,
                scope,
            } => {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_err(|_| "system clock is before 1970")?
                    .as_secs();
                let assertion = sign_gcp_jwt(client_email, scope, token_uri, private_key_pem, now)?;
                let form = format!(
                    "grant_type={}&assertion={}",
                    aws_uri_encode("urn:ietf:params:oauth:grant-type:jwt-bearer", true),
                    aws_uri_encode(&assertion, true)
                );
                exchange_oauth_form(agent, token_uri, &form)
            }
            GcpTokenSource::AuthorizedUser {
                client_id,
                client_secret,
                refresh_token,
                token_uri,
            } => {
                let form = format!(
                    "grant_type=refresh_token&client_id={}&client_secret={}&refresh_token={}",
                    aws_uri_encode(client_id, true),
                    aws_uri_encode(client_secret, true),
                    aws_uri_encode(refresh_token, true)
                );
                exchange_oauth_form(agent, token_uri, &form)
            }
            GcpTokenSource::GcloudCli => gcloud_access_token(),
        }
    }
}

/// Sign a Google OAuth2 service-account JWT assertion using `ring` RS256.
pub fn sign_gcp_jwt(client_email: &str, scope: &str, token_uri: &str, pem: &str, now_secs: u64) -> Result<String> {
    let der = decode_pkcs8_pem(pem)?;
    let key_pair = RsaKeyPair::from_pkcs8(&der).map_err(|_| "invalid PKCS#8 RSA private key in Google JSON")?;
    let header = json!({ "alg": "RS256", "typ": "JWT" });
    let claims = json!({
        "iss": client_email,
        "scope": scope,
        "aud": token_uri,
        "iat": now_secs,
        "exp": now_secs + 3600,
    });
    let h = base64url_encode(header.to_string().as_bytes());
    let p = base64url_encode(claims.to_string().as_bytes());
    let signing_input = format!("{h}.{p}");
    let mut sig = vec![0u8; key_pair.public().modulus_len()];
    let rng = SystemRandom::new();
    key_pair
        .sign(&RSA_PKCS1_SHA256, &rng, signing_input.as_bytes(), &mut sig)
        .map_err(|_| "failed to sign Google OAuth JWT")?;
    Ok(format!("{signing_input}.{}", base64url_encode(&sig)))
}

fn exchange_oauth_form(agent: &Agent, token_uri: &str, form_body: &str) -> Result<String> {
    let mut resp = agent
        .post(token_uri)
        .content_type("application/x-www-form-urlencoded")
        .send(form_body)
        .map_err(|e| format!("cannot reach Google OAuth endpoint {token_uri}: {e}"))?;
    let status = resp.status().as_u16();
    let text = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("could not read Google OAuth reply: {e}"))?;
    if !(200..300).contains(&status) {
        return Err(format!("Google OAuth token exchange failed (HTTP {status})"));
    }
    let parsed: OAuthTokenReply =
        serde_json::from_str(&text).map_err(|e| format!("unexpected Google OAuth token reply: {e}"))?;
    if parsed.access_token.is_empty() {
        return Err("Google OAuth returned an empty access token".into());
    }
    Ok(parsed.access_token)
}

fn gcloud_access_token() -> Result<String> {
    let program = if cfg!(windows) { "gcloud.cmd" } else { "gcloud" };
    let out = crate::backend::proxy::command(program)
        .and_then(|mut cmd| cmd.args(["auth", "print-access-token"]).output())
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "no Google credentials found (`GOOGLE_APPLICATION_CREDENTIALS` or ADC), and `gcloud` was not found on PATH"
                    .into()
            } else {
                format!("could not run `gcloud`: {e}")
            }
        })?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let msg = stderr.trim();
        return Err(if msg.is_empty() {
            "gcloud could not print an access token; run `gcloud auth application-default login`".into()
        } else {
            format!("gcloud: {msg}")
        });
    }
    let token = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if token.is_empty() {
        return Err("gcloud returned an empty access token".into());
    }
    Ok(token)
}

fn default_adc_path() -> Option<PathBuf> {
    if cfg!(windows) {
        config::app_data_dir().map(|dir| dir.join("gcloud").join("application_default_credentials.json"))
    } else {
        config::home_dir().map(|h| {
            h.join(".config")
                .join("gcloud")
                .join("application_default_credentials.json")
        })
    }
}

fn expand_tilde_path(path: &Path) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path.to_path_buf();
    };
    if let Some(rest) = text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\"))
        && let Some(home) = config::home_dir()
    {
        return home.join(rest);
    }
    path.to_path_buf()
}

// ---------------------------------------------------------------------------
// Crypto & Encoding Helpers (zero external crates beyond ring/sha2)
// ---------------------------------------------------------------------------

pub fn sha256_hex(data: &[u8]) -> String {
    hex_lower(&Sha256::digest(data))
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let k = hmac::Key::new(hmac::HMAC_SHA256, key);
    let tag = hmac::sign(&k, data);
    tag.as_ref().try_into().unwrap()
}

pub fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    out
}

pub fn aws_uri_encode(input: &str, encode_slash: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') || (!encode_slash && byte == b'/')
        {
            out.push(byte as char);
        } else {
            use std::fmt::Write;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

fn collapse_header_ws(val: &str) -> String {
    let mut out = String::with_capacity(val.len());
    let mut prev_ws = false;
    for ch in val.trim().chars() {
        if ch.is_ascii_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out
}

/// Format Unix epoch seconds as AWS SigV4 `YYYYMMDDTHHMMSSZ` (UTC).
pub fn format_amz_date(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (y, m, d) = civil_from_days(days);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;
    format!("{y:04}{m:02}{d:02}T{hh:02}{mm:02}{ss:02}Z")
}

pub(crate) fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

fn decode_pkcs8_pem(pem: &str) -> Result<Vec<u8>> {
    if pem.contains("BEGIN ENCRYPTED PRIVATE KEY") {
        return Err("encrypted private keys are not supported".into());
    }
    let start = pem
        .find("-----BEGIN PRIVATE KEY-----")
        .ok_or("expected an unencrypted PKCS#8 `-----BEGIN PRIVATE KEY-----` block")?;
    let body = &pem[start + "-----BEGIN PRIVATE KEY-----".len()..];
    let end = body
        .find("-----END PRIVATE KEY-----")
        .ok_or("unterminated `-----BEGIN PRIVATE KEY-----` block")?;
    base64_decode(&body[..end])
}

pub fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
        let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn base64url_encode(bytes: &[u8]) -> String {
    base64_encode(bytes)
        .replace('+', "-")
        .replace('/', "_")
        .trim_end_matches('=')
        .to_string()
}

pub(crate) fn base64_decode(text: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u32;
    for b in text.bytes() {
        if b.is_ascii_whitespace() || b == b'=' {
            continue;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err("invalid base64 character in private key".into()),
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    /// AWS's published example of a query-string signature (IAM ListUsers,
    /// 2015-08-30, signing content-type and host).
    #[test]
    fn a_presigned_url_matches_awss_published_example() {
        let creds = super::AwsCredentials {
            access_key_id: "AKIDEXAMPLE".into(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into(),
            session_token: None,
        };
        let url = super::presign_aws_v4_at(
            &creds,
            "us-east-1",
            "iam",
            "iam.amazonaws.com",
            &[("Action", "ListUsers"), ("Version", "2010-05-08")],
            &[("Content-Type", "application/x-www-form-urlencoded; charset=utf-8")],
            60,
            "20150830T123600Z",
        );
        assert!(
            url.ends_with("&X-Amz-Signature=37ac2f4fde00b0ac9bd9eadeb459b1bbee224158d66e7ae5fcadb70b2d181d02"),
            "{url}"
        );
        assert!(url.starts_with("iam.amazonaws.com/?Action=ListUsers&Version=2010-05-08&X-Amz-Algorithm="));
    }

    #[test]
    fn google_tokens_go_only_to_googleapis_over_https() {
        use super::is_google_api;
        for ok in [
            "https://spanner.googleapis.com",
            "https://bigquery.googleapis.com:443/bigquery/v2",
            "https://spanner.us-central1.rep.googleapis.com",
            "https://restricted.googleapis.com",
            "https://firestore-myendpoint.p.googleapis.com",
        ] {
            assert!(is_google_api(ok), "{ok}");
        }
        for refused in [
            "http://spanner.googleapis.com",
            "https://spanner.googleapis.com.evil.example",
            "https://evilgoogleapis.com",
            "https://evil.example",
            "https://evil.example#.googleapis.com",
            "https://user@x.googleapis.com",
            "https://x.googleapis.com?.evil",
        ] {
            assert!(!is_google_api(refused), "{refused}");
        }
    }

    #[test]
    fn aws_signatures_go_only_to_amazonaws_hosts() {
        use super::is_aws_host;
        for ok in [
            "logs.eu-west-1.amazonaws.com",
            "vpce-1.logs.cn-north-1.amazonaws.com.cn",
            "Search-X.US-East-1.ES.AmazonAWS.com",
        ] {
            assert!(is_aws_host(ok), "{ok}");
        }
        for refused in [
            "amazonaws.com.evil.example",
            "evilamazonaws.com",
            "amazonaws.com",
            "evil.example#.amazonaws.com",
            "evil.example",
        ] {
            assert!(!is_aws_host(refused), "{refused}");
        }
    }

    use super::*;

    #[test]
    fn aws_sigv4_matches_official_aws_iam_test_vector() {
        // Official AWS Signature Version 4 specification example:
        // https://docs.aws.amazon.com/general/latest/gr/sigv4-signed-request-examples.html
        let creds = AwsCredentials {
            access_key_id: "AKIDEXAMPLE".into(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into(),
            session_token: None,
        };
        let sig = sign_aws_v4_at(
            &creds,
            "us-east-1",
            "iam",
            "GET",
            "/",
            &[("Action", "ListUsers"), ("Version", "2010-05-08")],
            &[
                ("Content-Type", "application/x-www-form-urlencoded; charset=utf-8"),
                ("Host", "iam.amazonaws.com"),
            ],
            b"",
            "20150830T123600Z",
        );
        assert_eq!(
            sig.authorization,
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/iam/aws4_request, SignedHeaders=content-type;host;x-amz-date, Signature=5d672d79c15b13162d9279b0855cfba6789a8edb4c82c400e06b5924a6f2b5d7"
        );
    }

    /// The "get-vanilla" case of AWS's SigV4 test suite: a bare `GET /` to
    /// example.amazonaws.com, service `service`, signing only host and date.
    /// The whole Authorization header is asserted, final signature included.
    #[test]
    fn aws_sigv4_matches_the_test_suites_get_vanilla_case() {
        let creds = AwsCredentials {
            access_key_id: "AKIDEXAMPLE".into(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into(),
            session_token: None,
        };
        let sig = sign_aws_v4_at(
            &creds,
            "us-east-1",
            "service",
            "GET",
            "/",
            &[],
            &[("Host", "example.amazonaws.com")],
            b"",
            "20150830T123600Z",
        );
        assert_eq!(
            sig.authorization,
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/service/aws4_request, SignedHeaders=host;x-amz-date, Signature=5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31"
        );
    }

    #[test]
    fn signing_key_matches_awss_published_derivation_example() {
        // AWS's "Examples of how to derive a signing key for Signature
        // Version 4", for the IAM service.
        let key = sigv4_signing_key(
            "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
            "20120215",
            "us-east-1",
            "iam",
        );
        assert_eq!(
            hex_lower(&key),
            "f4780e2d9f65fa895f9c67b32ce1baf0b0d8a43505a000a1a9e090d414db404d"
        );
    }

    #[test]
    fn aws_region_and_static_credentials_resolve_profiles() {
        let cfg = "[default]\nregion = us-west-2\n[profile analytics]\nregion = eu-central-1\n";
        let creds_ini = "[default]\naws_access_key_id = AK1\naws_secret_access_key = SK1\n\n[analytics]\naws_access_key_id = AK2\naws_secret_access_key = SK2\naws_session_token = TOK2\n";
        assert_eq!(
            resolve_aws_region(Some("analytics"), None, &|_| None, Some(cfg)).as_deref(),
            Some("eu-central-1")
        );
        let c = resolve_aws_static(Some("analytics"), &|_| None, Some(creds_ini)).unwrap();
        assert_eq!(c.access_key_id, "AK2");
        assert_eq!(c.session_token.as_deref(), Some("TOK2"));
    }

    #[test]
    fn parses_gcp_service_account_and_authorized_user_json() {
        let sa = r#"{
            "type": "service_account",
            "project_id": "demo-proj",
            "client_email": "svc@demo-proj.iam.gserviceaccount.com",
            "private_key": "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n"
        }"#;
        let (src, proj) = parse_gcp_credentials_json(sa, BIGQUERY_OAUTH_SCOPE).unwrap();
        assert_eq!(proj.as_deref(), Some("demo-proj"));
        assert!(matches!(src, GcpTokenSource::ServiceAccount { .. }));

        let adc = r#"{
            "type": "authorized_user",
            "quota_project_id": "adc-proj",
            "client_id": "cid",
            "client_secret": "csec",
            "refresh_token": "rtok"
        }"#;
        let (src2, proj2) = parse_gcp_credentials_json(adc, BIGQUERY_OAUTH_SCOPE).unwrap();
        assert_eq!(proj2.as_deref(), Some("adc-proj"));
        assert!(matches!(src2, GcpTokenSource::AuthorizedUser { .. }));
    }

    #[test]
    fn formats_amz_date_utc() {
        // 2015-08-30T12:36:00Z = 1440938160
        assert_eq!(format_amz_date(1_440_938_160), "20150830T123600Z");
    }
}
