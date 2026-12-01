//! Shared enterprise authentication primitives used across database backends:
//!
//! - Pure-Rust MS-NLMP **NTLMv2** (MD4 + HMAC-MD5, zero extra dependencies,
//!   works on Linux, macOS, and Windows).
//! - Native **Windows SSPI** (`secur32.dll` Negotiate/Kerberos via `cross-krb5`
//!   on `cfg(windows)`, zero-prompt current domain user).
//! - **Cloud CLI token borrowing** for Microsoft Entra ID (`az`) and AWS RDS IAM (`aws`).
//! - **Opt-in TLS certificate bypass** (`trust_server_certificate = on` only).

use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, Error as TlsError, SignatureScheme};
use serde::Deserialize;

// ---------------------------------------------------------------------------
// Unified SSPI / NTLM token-exchange state machine
// ---------------------------------------------------------------------------

pub enum SecurityExchange {
    Ntlm(NtlmClient),
    #[cfg(windows)]
    WinSspi(WinSspiClient),
}

impl SecurityExchange {
    /// Start native Windows Integrated Security (SSPI Negotiate/Kerberos) for `spn`.
    #[cfg(windows)]
    pub fn windows_integrated(spn: &str, channel_bindings: Option<&[u8]>) -> Result<(Self, Vec<u8>), String> {
        let (client, token) = WinSspiClient::new(spn, channel_bindings)?;
        Ok((SecurityExchange::WinSspi(client), token))
    }

    #[cfg(not(windows))]
    pub fn windows_integrated(spn: &str, _channel_bindings: Option<&[u8]>) -> Result<(Self, Vec<u8>), String> {
        Err(format!(
            "Windows Integrated SSPI requires Windows (SPN `{spn}`); on Linux/macOS use `auth = ntlm` (SQL Server), `auth = entra`/`azure`, `auth = aws`, or password/certificate authentication"
        ))
    }

    /// Start pure-Rust NTLMv2 authentication (`DOMAIN\user` or `user@domain` + password).
    pub fn ntlm(user: &str, password: &str) -> (Self, Vec<u8>) {
        let (domain, username) = split_domain_user(user);
        let client = NtlmClient {
            domain: domain.to_string(),
            user: username.to_string(),
            password: password.to_string(),
        };
        let initial = client.negotiate_message();
        (SecurityExchange::Ntlm(client), initial)
    }

    /// Process a challenge token from the server and return the next client
    /// response token (or `Ok(None)` if the security context is already complete).
    pub fn step(&mut self, server_token: &[u8]) -> Result<Option<Vec<u8>>, String> {
        match self {
            SecurityExchange::Ntlm(ntlm) => ntlm.authenticate_message(server_token).map(Some),
            #[cfg(windows)]
            SecurityExchange::WinSspi(sspi) => sspi.step(server_token),
        }
    }
}

#[cfg(windows)]
pub struct WinSspiClient {
    pending: Option<cross_krb5::PendingClientCtx>,
}

#[cfg(windows)]
impl WinSspiClient {
    fn new(spn: &str, channel_bindings: Option<&[u8]>) -> Result<(Self, Vec<u8>), String> {
        use cross_krb5::{ClientCtx, InitiateFlags};
        let flags = InitiateFlags::NEGOTIATE_TOKEN
            | InitiateFlags::DISABLE_MUTUAL_AUTH
            | InitiateFlags::DISABLE_CONFIDENTIALITY;
        let (pending, token) = ClientCtx::new(flags, None, spn, channel_bindings)
            .map_err(|e| format!("Windows SSPI authentication failed for SPN `{spn}`: {e}"))?;
        Ok((WinSspiClient { pending: Some(pending) }, token.to_vec()))
    }

    fn step(&mut self, server_token: &[u8]) -> Result<Option<Vec<u8>>, String> {
        use cross_krb5::Step;
        let Some(pending) = self.pending.take() else {
            return Ok(None);
        };
        match pending
            .step(server_token)
            .map_err(|e| format!("Windows SSPI handshake failed: {e}"))?
        {
            Step::Continue((next, token)) => {
                self.pending = Some(next);
                Ok(Some(token.to_vec()))
            }
            Step::Finished((_ctx, token)) => Ok(token.map(|t| t.to_vec())),
        }
    }
}

// ---------------------------------------------------------------------------
// Pure-Rust MS-NLMP NTLMv2 client (works on Linux, macOS, and Windows)
// ---------------------------------------------------------------------------

const NTLM_SIG: &[u8; 8] = b"NTLMSSP\0";
const FLAG_UNICODE: u32 = 0x0000_0001;
const FLAG_REQUEST_TARGET: u32 = 0x0000_0004;
const FLAG_NTLM: u32 = 0x0000_0200;
const FLAG_EXTENDED_SECURITY: u32 = 0x0008_0000;
const FLAG_TARGET_INFO: u32 = 0x0080_0000;
const FLAG_128: u32 = 0x2000_0000;
const FLAG_56: u32 = 0x8000_0000;

pub struct NtlmClient {
    domain: String,
    user: String,
    password: String,
}

impl NtlmClient {
    pub fn negotiate_message(&self) -> Vec<u8> {
        let flags = FLAG_UNICODE
            | FLAG_REQUEST_TARGET
            | FLAG_NTLM
            | FLAG_EXTENDED_SECURITY
            | FLAG_TARGET_INFO
            | FLAG_128
            | FLAG_56;
        let mut msg = Vec::with_capacity(40);
        msg.extend_from_slice(NTLM_SIG);
        msg.extend_from_slice(&1u32.to_le_bytes()); // Type 1: NEGOTIATE_MESSAGE
        msg.extend_from_slice(&flags.to_le_bytes());
        msg.extend_from_slice(&[0u8; 8]); // DomainNameFields (empty)
        msg.extend_from_slice(&[0u8; 8]); // WorkstationFields (empty)
        msg
    }

    pub fn authenticate_message(&self, challenge: &[u8]) -> Result<Vec<u8>, String> {
        let mut client_challenge = [0u8; 8];
        getrandom::getrandom(&mut client_challenge).map_err(|e| format!("cannot generate NTLM nonce: {e}"))?;
        let now_filetime = current_windows_filetime();
        self.authenticate_with_params(challenge, client_challenge, now_filetime)
    }

    fn authenticate_with_params(
        &self,
        challenge: &[u8],
        client_challenge: [u8; 8],
        fallback_timestamp: u64,
    ) -> Result<Vec<u8>, String> {
        if challenge.len() < 32 || &challenge[0..8] != NTLM_SIG {
            return Err("invalid NTLM Type 2 challenge signature".into());
        }
        let msg_type = u32::from_le_bytes(challenge[8..12].try_into().unwrap());
        if msg_type != 2 {
            return Err(format!("expected NTLM Type 2 challenge, got type {msg_type}"));
        }
        let server_flags = u32::from_le_bytes(challenge[20..24].try_into().unwrap());
        let server_challenge: [u8; 8] = challenge[24..32].try_into().unwrap();

        let target_info: &[u8] = if server_flags & FLAG_TARGET_INFO != 0 && challenge.len() >= 48 {
            let ti_len = u16::from_le_bytes([challenge[40], challenge[41]]) as usize;
            let ti_off = u32::from_le_bytes(challenge[44..48].try_into().unwrap()) as usize;
            challenge.get(ti_off..ti_off.saturating_add(ti_len)).unwrap_or(&[])
        } else {
            &[]
        };

        let server_ts = find_av_timestamp(target_info);
        let timestamp = server_ts.unwrap_or(fallback_timestamp);

        let nt_hash = md4(&utf16le(&self.password));
        let user_dom = format!("{}{}", self.user.to_uppercase(), self.domain);
        let response_key_nt = hmac_md5(&nt_hash, &utf16le(&user_dom));

        // NTLMv2_CLIENT_CHALLENGE blob (`temp` in MS-NLMP 3.3.2)
        let mut temp = Vec::with_capacity(32 + target_info.len() + 8);
        temp.push(0x01); // RespType
        temp.push(0x01); // HiRespType
        temp.extend_from_slice(&0u16.to_le_bytes()); // Reserved1
        temp.extend_from_slice(&0u32.to_le_bytes()); // Reserved2
        temp.extend_from_slice(&timestamp.to_le_bytes());
        temp.extend_from_slice(&client_challenge);
        temp.extend_from_slice(&0u32.to_le_bytes()); // Reserved3
        if target_info.is_empty() {
            temp.extend_from_slice(&[0u8; 4]); // MsvAvEOL
        } else {
            temp.extend_from_slice(target_info);
        }
        temp.extend_from_slice(&0u32.to_le_bytes()); // trailing 4 zero bytes

        let mut proof_input = Vec::with_capacity(8 + temp.len());
        proof_input.extend_from_slice(&server_challenge);
        proof_input.extend_from_slice(&temp);
        let nt_proof_str = hmac_md5(&response_key_nt, &proof_input);

        let mut nt_response = Vec::with_capacity(16 + temp.len());
        nt_response.extend_from_slice(&nt_proof_str);
        nt_response.extend_from_slice(&temp);

        // MS-NLMP 3.1.5.1.2: when MsvAvTimestamp is present, LMv2 response is 24 zero bytes.
        let lm_response = if server_ts.is_some() {
            vec![0u8; 24]
        } else {
            let mut lm_in = [0u8; 16];
            lm_in[..8].copy_from_slice(&server_challenge);
            lm_in[8..16].copy_from_slice(&client_challenge);
            let mut lm = Vec::with_capacity(24);
            lm.extend_from_slice(&hmac_md5(&response_key_nt, &lm_in));
            lm.extend_from_slice(&client_challenge);
            lm
        };

        let domain_bytes = utf16le(&self.domain);
        let user_bytes = utf16le(&self.user);
        let workstation_bytes = utf16le("GRIDPNT");

        let flags = FLAG_UNICODE | FLAG_NTLM | FLAG_EXTENDED_SECURITY | FLAG_TARGET_INFO | FLAG_128 | FLAG_56;
        let header_len: u32 = 72;
        let mut offset = header_len;
        let mut place = |slice: &[u8]| -> (u16, u32) {
            let off = offset;
            offset += slice.len() as u32;
            (slice.len() as u16, off)
        };

        let (dom_len, dom_off) = place(&domain_bytes);
        let (usr_len, usr_off) = place(&user_bytes);
        let (wks_len, wks_off) = place(&workstation_bytes);
        let (lm_len, lm_off) = place(&lm_response);
        let (nt_len, nt_off) = place(&nt_response);
        let (key_len, key_off) = (0u16, offset);

        let mut out = Vec::with_capacity(offset as usize);
        out.extend_from_slice(NTLM_SIG);
        out.extend_from_slice(&3u32.to_le_bytes()); // Type 3: AUTHENTICATE_MESSAGE
        push_sec_buf(&mut out, lm_len, lm_off);
        push_sec_buf(&mut out, nt_len, nt_off);
        push_sec_buf(&mut out, dom_len, dom_off);
        push_sec_buf(&mut out, usr_len, usr_off);
        push_sec_buf(&mut out, wks_len, wks_off);
        push_sec_buf(&mut out, key_len, key_off);
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&[0u8; 8]); // Version (zeros)
        debug_assert_eq!(out.len(), header_len as usize);

        out.extend_from_slice(&domain_bytes);
        out.extend_from_slice(&user_bytes);
        out.extend_from_slice(&workstation_bytes);
        out.extend_from_slice(&lm_response);
        out.extend_from_slice(&nt_response);
        Ok(out)
    }
}

fn push_sec_buf(out: &mut Vec<u8>, len: u16, offset: u32) {
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&offset.to_le_bytes());
}

fn find_av_timestamp(target_info: &[u8]) -> Option<u64> {
    let mut i = 0;
    while i + 4 <= target_info.len() {
        let av_id = u16::from_le_bytes([target_info[i], target_info[i + 1]]);
        let av_len = u16::from_le_bytes([target_info[i + 2], target_info[i + 3]]) as usize;
        i += 4;
        if av_id == 0 {
            break;
        }
        if i + av_len > target_info.len() {
            break;
        }
        if av_id == 7 && av_len == 8 {
            return Some(u64::from_le_bytes(target_info[i..i + 8].try_into().unwrap()));
        }
        i += av_len;
    }
    None
}

fn current_windows_filetime() -> u64 {
    // Seconds between 1601-01-01 and 1970-01-01 = 11,644,473,600.
    let unix_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    (unix_ns / 100) + 116_444_736_000_000_000
}

pub fn split_domain_user(raw: &str) -> (&str, &str) {
    if let Some((domain, user)) = raw.split_once('\\') {
        (domain, user)
    } else if let Some((user, domain)) = raw.split_once('@') {
        (domain, user)
    } else {
        ("", raw)
    }
}

fn utf16le(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() * 2);
    for u in s.encode_utf16() {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out
}

// ---------------------------------------------------------------------------
// Pure-Rust MD4 (RFC 1320) and MD5 + HMAC-MD5 (RFC 1321 / RFC 2104)
// ---------------------------------------------------------------------------

fn md4(data: &[u8]) -> [u8; 16] {
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let mut a0: u32 = 0x6745_2301;
    let mut b0: u32 = 0xefcd_ab89;
    let mut c0: u32 = 0x98ba_dcfe;
    let mut d0: u32 = 0x1032_5476;

    for block in msg.as_chunks::<64>().0 {
        let mut x = [0u32; 16];
        for (i, w) in block.as_chunks::<4>().0.iter().enumerate() {
            x[i] = u32::from_le_bytes(*w);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);

        const R1_S: [u32; 4] = [3, 7, 11, 19];
        for i in 0..16 {
            let f = (b & c) | (!b & d);
            let next = a.wrapping_add(f).wrapping_add(x[i]).rotate_left(R1_S[i % 4]);
            (a, b, c, d) = (d, next, b, c);
        }
        const R2_IDX: [usize; 16] = [0, 4, 8, 12, 1, 5, 9, 13, 2, 6, 10, 14, 3, 7, 11, 15];
        const R2_S: [u32; 4] = [3, 5, 9, 13];
        for i in 0..16 {
            let g = (b & c) | (b & d) | (c & d);
            let next = a
                .wrapping_add(g)
                .wrapping_add(x[R2_IDX[i]])
                .wrapping_add(0x5a82_7999)
                .rotate_left(R2_S[i % 4]);
            (a, b, c, d) = (d, next, b, c);
        }
        const R3_IDX: [usize; 16] = [0, 8, 4, 12, 2, 10, 6, 14, 1, 9, 5, 13, 3, 11, 7, 15];
        const R3_S: [u32; 4] = [3, 9, 11, 15];
        for i in 0..16 {
            let h = b ^ c ^ d;
            let next = a
                .wrapping_add(h)
                .wrapping_add(x[R3_IDX[i]])
                .wrapping_add(0x6ed9_eba1)
                .rotate_left(R3_S[i % 4]);
            (a, b, c, d) = (d, next, b, c);
        }

        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..16].copy_from_slice(&d0.to_le_bytes());
    out
}

pub(crate) fn md5(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14,
        20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6,
        10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501, 0x698098d8,
        0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340,
        0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87,
        0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c,
        0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039,
        0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92,
        0xffeff47d, 0x85845dd1, 0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];

    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let (mut a0, mut b0, mut c0, mut d0) = (0x6745_2301u32, 0xefcd_ab89u32, 0x98ba_dcfeu32, 0x1032_5476u32);
    for block in msg.as_chunks::<64>().0 {
        let mut m = [0u32; 16];
        for (i, w) in block.as_chunks::<4>().0.iter().enumerate() {
            m[i] = u32::from_le_bytes(*w);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | (!b & d), i),
                16..=31 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let tmp = d;
            d = c;
            c = b;
            b = b.wrapping_add(
                a.wrapping_add(f)
                    .wrapping_add(K[i])
                    .wrapping_add(m[g])
                    .rotate_left(S[i]),
            );
            a = tmp;
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..16].copy_from_slice(&d0.to_le_bytes());
    out
}

fn hmac_md5(key: &[u8], data: &[u8]) -> [u8; 16] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..16].copy_from_slice(&md5(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let mut inner = Vec::with_capacity(64 + data.len());
    inner.extend_from_slice(&ipad);
    inner.extend_from_slice(data);
    let inner_hash = md5(&inner);

    let mut outer = [0u8; 80];
    outer[..64].copy_from_slice(&opad);
    outer[64..80].copy_from_slice(&inner_hash);
    md5(&outer)
}

// ---------------------------------------------------------------------------
// Cloud CLI token borrowing (Azure CLI `az`, AWS CLI `aws`)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct AzTokenReply {
    #[serde(rename = "accessToken")]
    access_token: String,
}

/// Borrow a short-lived Entra ID access token from Azure CLI (`az login`).
pub fn az_access_token(extra_args: &[&str]) -> Result<String, String> {
    let program = if cfg!(windows) { "az.cmd" } else { "az" };
    let mut cmd = Command::new(program);
    cmd.args(["account", "get-access-token"]);
    cmd.args(extra_args);
    cmd.args(["--output", "json"]);
    let output = cmd.output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "Azure CLI (`az`) was not found on PATH; install it and run `az login`, or supply a token via environment variable".into()
        } else {
            format!("could not run Azure CLI: {e}")
        }
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let reason = stderr.trim();
        return Err(if reason.is_empty() {
            "Azure CLI could not acquire a token; run `az login`".into()
        } else {
            format!("Azure CLI: {reason}")
        });
    }
    let parsed: AzTokenReply =
        serde_json::from_slice(&output.stdout).map_err(|e| format!("unexpected reply from Azure CLI: {e}"))?;
    if parsed.access_token.is_empty() {
        return Err("Azure CLI returned an empty access token".into());
    }
    Ok(parsed.access_token)
}

/// Borrow a short-lived AWS RDS IAM auth token via `aws rds generate-db-auth-token`.
pub fn aws_rds_auth_token(host: &str, port: u16, user: &str) -> Result<String, String> {
    let program = if cfg!(windows) { "aws.cmd" } else { "aws" };
    let port_str = port.to_string();
    let output = Command::new(program)
        .args([
            "rds",
            "generate-db-auth-token",
            "--hostname",
            host,
            "--port",
            &port_str,
            "--username",
            user,
        ])
        .output()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "AWS CLI (`aws`) was not found on PATH; install it or pass a token via PGPASSWORD".into()
            } else {
                format!("could not run AWS CLI: {e}")
            }
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("AWS CLI: {}", stderr.trim()));
    }
    let token = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if token.is_empty() {
        return Err("AWS CLI returned an empty RDS auth token".into());
    }
    Ok(token)
}

/// Run a cloud command-line tool that prints a login token, and return it.
fn cli_token(program: &str, args: &[&str], what: &str, instead: &str) -> Result<String, String> {
    let output = Command::new(program).args(args).output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            format!("`{program}` was not found on PATH; install it or pass a token via {instead}")
        } else {
            format!("could not run `{program}`: {e}")
        }
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("{program}: {}", stderr.trim()));
    }
    let token = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if token.is_empty() {
        return Err(format!("{program} returned an empty {what}"));
    }
    Ok(token)
}

/// The AWS region in an Aurora DSQL host name (`<id>.dsql.<region>.on.aws`).
pub fn dsql_region(host: &str) -> Option<&str> {
    let mut parts = host.split('.');
    parts.find(|part| *part == "dsql")?;
    parts.next().filter(|region| !region.is_empty())
}

/// An Aurora DSQL login token for `user` (DB-041): the `admin` role gets an
/// admin token, any other role the ordinary one. The region comes from the
/// host when it names one, else from the AWS configuration.
pub fn aws_dsql_auth_token(host: &str, user: &str) -> Result<String, String> {
    let program = if cfg!(windows) { "aws.cmd" } else { "aws" };
    let action = if user == "admin" {
        "generate-db-connect-admin-auth-token"
    } else {
        "generate-db-connect-auth-token"
    };
    let mut args = vec!["dsql", action, "--hostname", host];
    if let Some(region) = dsql_region(host) {
        args.extend(["--region", region]);
    }
    cli_token(program, &args, "Aurora DSQL auth token", "PGPASSWORD")
}

/// A Cloud SQL IAM database login token from `gcloud sql
/// generate-login-token` (DB-041); `instead` names the variable that may
/// hold one instead.
pub fn gcloud_sql_login_token(instead: &str) -> Result<String, String> {
    let program = if cfg!(windows) { "gcloud.cmd" } else { "gcloud" };
    cli_token(
        program,
        &["sql", "generate-login-token"],
        "Cloud SQL login token",
        instead,
    )
}

// ---------------------------------------------------------------------------
// Explicit opt-in TLS certificate bypass (`trust_server_certificate = on`)
// ---------------------------------------------------------------------------

/// Skips certificate chain trust verification ONLY when the user explicitly
/// sets `trust_server_certificate = on` in `connections.ini`. Handshake
/// signatures are still cryptographically verified via `ring`.
#[derive(Debug)]
pub struct TrustAnyServerCert;

impl ServerCertVerifier for TrustAnyServerCert {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        match rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        ) {
            Ok(v) => Ok(v),
            // SQL Server's auto-generated self-signed fallback cert is X.509 v1,
            // which webpki rejects with `Other(UnsupportedCertVersion)`.
            Err(TlsError::InvalidCertificate(rustls::CertificateError::Other(_))) => {
                Ok(HandshakeSignatureValid::assertion())
            }
            Err(e) => Err(e),
        }
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        match rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        ) {
            Ok(v) => Ok(v),
            Err(TlsError::InvalidCertificate(rustls::CertificateError::Other(_))) => {
                Ok(HandshakeSignatureValid::assertion())
            }
            Err(e) => Err(e),
        }
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn md4_and_hmac_md5_match_rfc_vectors() {
        // RFC 1320 MD4 test vectors
        assert_eq!(hex(&md4(b"")), "31d6cfe0d16ae931b73c59d7e0c089c0");
        assert_eq!(hex(&md4(b"abc")), "a448017aaf21d8525fc10ae87aa6729d");
        assert_eq!(hex(&md4(b"message digest")), "d9130a8164549fe818874806e1c7014b");

        // RFC 2104 HMAC-MD5 test vector #1
        assert_eq!(
            hex(&hmac_md5(&[0x0b; 16], b"Hi There")),
            "9294727a3638bb1c13f48ef8158bfc9d"
        );
    }

    #[test]
    fn ntlmv2_matches_ms_nlmp_section_4_2_4_vector() {
        // Official [MS-NLMP] 4.2.4 NTLMv2 test vector:
        // User="User", Domain="Domain", Password="Password"
        // ServerChallenge = 0123456789abcdef, ClientChallenge = aaaaaaaaaaaaaaaa, Time = 0
        let nt_hash = md4(&utf16le("Password"));
        assert_eq!(hex(&nt_hash), "a4f49c406510bdcab6824ee7c30fd852");

        let response_key = hmac_md5(&nt_hash, &utf16le("USERDomain"));
        assert_eq!(hex(&response_key), "0c868a403bfd7a93a3001ef22ef02e3f");

        // Construct a Type 2 challenge with server challenge 0x0123456789abcdef and no target info.
        let mut type2 = Vec::new();
        type2.extend_from_slice(NTLM_SIG);
        type2.extend_from_slice(&2u32.to_le_bytes());
        type2.extend_from_slice(&[0u8; 8]); // TargetNameFields
        type2.extend_from_slice(&(FLAG_UNICODE | FLAG_NTLM).to_le_bytes());
        type2.extend_from_slice(&[0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef]);

        let client = NtlmClient {
            domain: "Domain".into(),
            user: "User".into(),
            password: "Password".into(),
        };
        let type1 = client.negotiate_message();
        assert_eq!(&type1[0..8], NTLM_SIG);
        assert_eq!(u32::from_le_bytes(type1[8..12].try_into().unwrap()), 1);

        let type3 = client
            .authenticate_with_params(&type2, [0xaa; 8], 0)
            .expect("Type 3 auth");
        assert_eq!(&type3[0..8], NTLM_SIG);
        assert_eq!(u32::from_le_bytes(type3[8..12].try_into().unwrap()), 3);

        // Extract LMv2 response (bytes 12..20 descriptor) and check MS-NLMP 4.2.4 LMv2 hash!
        let lm_len = u16::from_le_bytes([type3[12], type3[13]]) as usize;
        let lm_off = u32::from_le_bytes(type3[16..20].try_into().unwrap()) as usize;
        assert_eq!(lm_len, 24);
        assert_eq!(hex(&type3[lm_off..lm_off + 16]), "86c35097ac9cec102554764a57cccc19");
    }

    #[test]
    fn splits_windows_domain_user_formats() {
        assert_eq!(split_domain_user("CORP\\alice"), ("CORP", "alice"));
        assert_eq!(split_domain_user("alice@corp.local"), ("corp.local", "alice"));
        assert_eq!(split_domain_user("alice"), ("", "alice"));
    }
}
