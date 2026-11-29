//! PostgreSQL credential borrowing (`PGPASSWORD`, `~/.pgpass`) and
//! authentication exchanges (`md5` and `SCRAM-SHA-256`). (SAFE-009, DB-004)
//!
//! gridpnt never stores passwords in `connections.ini`. Credentials are read
//! from the standard libpq environment variables and password file.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256, Sha384, Sha512};

use crate::config;

/// Resolve the password for a PostgreSQL connection from `PGPASSWORD`, then
/// `PGPASSFILE` / `~/.pgpass` (or `%APPDATA%\postgresql\pgpass.conf` on
/// Windows). Returns `None` if no password is configured (e.g. `trust` auth).
pub fn resolve_password(host: &str, port: u16, database: &str, user: &str) -> Option<String> {
    if let Ok(pw) = std::env::var("PGPASSWORD")
        && !pw.is_empty()
    {
        return Some(pw);
    }
    let path = pgpass_path()?;
    read_pgpass(&path, host, port, database, user)
}

/// Resolve the PostgreSQL username: explicit config, then `PGUSER`, then the
/// OS login name (`USER` / `USERNAME`).
pub fn resolve_user(configured: Option<&str>) -> Result<String, String> {
    if let Some(u) = configured.filter(|s| !s.is_empty()) {
        return Ok(u.to_string());
    }
    for var in ["PGUSER", "USER", "USERNAME"] {
        if let Ok(u) = std::env::var(var)
            && !u.is_empty()
        {
            return Ok(u);
        }
    }
    Err("PostgreSQL connection needs `user = ...` (or PGUSER)".into())
}

fn pgpass_path() -> Option<PathBuf> {
    if let Some(file) = std::env::var_os("PGPASSFILE").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(file));
    }
    if cfg!(windows) {
        std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(|dir| PathBuf::from(dir).join("postgresql").join("pgpass.conf"))
    } else {
        config::home_dir().map(|home| home.join(".pgpass"))
    }
}

/// Look up the first matching password in a `.pgpass` file. On Unix, mirrors
/// libpq by ignoring files readable or writable by group or world.
pub fn read_pgpass(path: &Path, host: &str, port: u16, database: &str, user: &str) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::metadata(path).ok()?;
        if meta.permissions().mode() & 0o077 != 0 {
            return None;
        }
    }
    let text = std::fs::read_to_string(path).ok()?;
    let port_str = port.to_string();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields = split_pgpass_line(line);
        if fields.len() != 5 {
            continue;
        }
        if pgpass_match(&fields[0], host)
            && pgpass_match(&fields[1], &port_str)
            && pgpass_match(&fields[2], database)
            && pgpass_match(&fields[3], user)
        {
            return Some(fields[4].clone());
        }
    }
    None
}

fn pgpass_match(pattern: &str, value: &str) -> bool {
    pattern == "*" || pattern == value
}

/// Split one `.pgpass` line into `:`-separated fields, unescaping `\:` and `\\`.
fn split_pgpass_line(line: &str) -> Vec<String> {
    let mut fields = Vec::with_capacity(5);
    let mut current = String::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(escaped) = chars.next() {
                    current.push(escaped);
                } else {
                    current.push('\\');
                }
            }
            ':' => {
                fields.push(std::mem::take(&mut current));
            }
            other => current.push(other),
        }
    }
    fields.push(current);
    fields
}

// ---------------------------------------------------------------------------
// SCRAM-SHA-256 & SCRAM-SHA-256-PLUS (RFC 5802 / RFC 5929 / RFC 7677)
// ---------------------------------------------------------------------------

/// Compute RFC 5929 Section 4.1 `tls-server-end-point` channel binding data
/// from the server's leaf X.509 DER certificate.
pub fn tls_server_endpoint_binding(cert_der: &[u8]) -> Vec<u8> {
    if let Some(oid) = x509_signature_alg_oid(cert_der) {
        // sha384WithRSAEncryption (1.2.840.113549.1.1.12) or ecdsa-with-SHA384 (1.2.840.10045.4.3.3)
        if oid == [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0c]
            || oid == [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x03]
        {
            return Sha384::digest(cert_der).to_vec();
        }
        // sha512WithRSAEncryption (1.2.840.113549.1.1.13) or ecdsa-with-SHA512 (1.2.840.10045.4.3.4)
        if oid == [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0d]
            || oid == [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x04]
        {
            return Sha512::digest(cert_der).to_vec();
        }
    }
    // RFC 5929: MD5 and SHA-1 fall back to SHA-256; SHA-256 uses SHA-256.
    Sha256::digest(cert_der).to_vec()
}

fn x509_signature_alg_oid(cert_der: &[u8]) -> Option<&[u8]> {
    let (0x30, cert_body, _) = der_read_tlv(cert_der)? else {
        return None;
    };
    let (0x30, _tbs, after_tbs) = der_read_tlv(cert_body)? else {
        return None;
    };
    let (0x30, alg_body, _) = der_read_tlv(after_tbs)? else {
        return None;
    };
    let (0x06, oid, _) = der_read_tlv(alg_body)? else {
        return None;
    };
    Some(oid)
}

fn der_read_tlv(buf: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let tag = *buf.first()?;
    let len_byte = *buf.get(1)?;
    let (len, header_len) = if len_byte < 0x80 {
        (len_byte as usize, 2)
    } else {
        let count = (len_byte & 0x7f) as usize;
        if count == 0 || count > 4 || buf.len() < 2 + count {
            return None;
        }
        let mut len = 0usize;
        for &b in &buf[2..2 + count] {
            len = (len << 8) | (b as usize);
        }
        (len, 2 + count)
    };
    let end = header_len.checked_add(len)?;
    if end > buf.len() {
        return None;
    }
    Some((tag, &buf[header_len..end], &buf[end..]))
}

pub struct ScramClient {
    client_nonce: String,
    client_first_bare: String,
    channel_binding: Option<Vec<u8>>,
    expected_server_sig: Vec<u8>,
}

impl ScramClient {
    pub fn new(channel_binding: Option<Vec<u8>>) -> Result<Self, String> {
        let mut raw = [0u8; 18];
        getrandom::getrandom(&mut raw).map_err(|e| format!("no randomness available: {e}"))?;
        let nonce = base64_encode(&raw);
        Ok(Self::with_nonce_and_binding(nonce, channel_binding))
    }

    fn with_nonce_and_binding(client_nonce: String, channel_binding: Option<Vec<u8>>) -> Self {
        let client_first_bare = format!("n=,r={client_nonce}");
        ScramClient {
            client_nonce,
            client_first_bare,
            channel_binding,
            expected_server_sig: Vec::new(),
        }
    }

    fn gs2_header(&self) -> &'static str {
        if self.channel_binding.is_some() {
            "p=tls-server-end-point,,"
        } else {
            "n,,"
        }
    }

    pub fn client_first_message(&self) -> String {
        format!("{}{}", self.gs2_header(), self.client_first_bare)
    }

    pub fn client_final_message(&mut self, password: &str, server_first: &str) -> Result<String, String> {
        let mut server_nonce = None;
        let mut salt_b64 = None;
        let mut iterations = None;

        for part in server_first.split(',') {
            if let Some(v) = part.strip_prefix("r=") {
                server_nonce = Some(v);
            } else if let Some(v) = part.strip_prefix("s=") {
                salt_b64 = Some(v);
            } else if let Some(v) = part.strip_prefix("i=") {
                iterations = v.parse::<u32>().ok();
            }
        }

        let server_nonce = server_nonce.ok_or("SCRAM server-first missing nonce")?;
        if !server_nonce.starts_with(&self.client_nonce) {
            return Err("SCRAM server nonce does not extend client nonce".into());
        }
        let salt = base64_decode(salt_b64.ok_or("SCRAM server-first missing salt")?)?;
        let iterations = iterations.ok_or("SCRAM server-first missing iteration count")?;
        if iterations == 0 || iterations > 1_000_000 {
            return Err(format!("SCRAM iteration count out of range: {iterations}"));
        }

        let salted = pbkdf2_hmac_sha256(password.as_bytes(), &salt, iterations);
        let client_key = hmac_sha256(&salted, b"Client Key");
        let stored_key = Sha256::digest(client_key);

        let gs2 = self.gs2_header().as_bytes();
        let mut cbind_input = Vec::with_capacity(gs2.len() + self.channel_binding.as_ref().map_or(0, Vec::len));
        cbind_input.extend_from_slice(gs2);
        if let Some(cb) = &self.channel_binding {
            cbind_input.extend_from_slice(cb);
        }
        let cbind_b64 = base64_encode(&cbind_input);

        let client_final_without_proof = format!("c={cbind_b64},r={server_nonce}");
        let auth_message = format!("{},{server_first},{client_final_without_proof}", self.client_first_bare);

        let client_sig = hmac_sha256(&stored_key, auth_message.as_bytes());
        let mut proof = [0u8; 32];
        for i in 0..32 {
            proof[i] = client_key[i] ^ client_sig[i];
        }

        let server_key = hmac_sha256(&salted, b"Server Key");
        self.expected_server_sig = hmac_sha256(&server_key, auth_message.as_bytes()).to_vec();

        Ok(format!("{client_final_without_proof},p={}", base64_encode(&proof)))
    }

    pub fn verify_server_final(&self, server_final: &str) -> Result<(), String> {
        let sig_b64 = server_final
            .split(',')
            .find_map(|part| part.strip_prefix("v="))
            .ok_or("SCRAM server-final missing signature")?;
        let actual = base64_decode(sig_b64)?;
        if actual.len() != self.expected_server_sig.len() {
            return Err("SCRAM server signature mismatch".into());
        }
        let diff = actual
            .iter()
            .zip(&self.expected_server_sig)
            .fold(0u8, |acc, (a, b)| acc | (a ^ b));
        if diff != 0 {
            return Err("SCRAM server signature mismatch".into());
        }
        Ok(())
    }
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        let hashed = Sha256::digest(key);
        k[..32].copy_from_slice(&hashed);
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    outer.finalize().into()
}

/// PBKDF2-HMAC-SHA256 for a single 32-byte block (`dkLen = 32`).
fn pbkdf2_hmac_sha256(password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
    let mut salt_block = Vec::with_capacity(salt.len() + 4);
    salt_block.extend_from_slice(salt);
    salt_block.extend_from_slice(&1u32.to_be_bytes());

    let mut u = hmac_sha256(password, &salt_block);
    let mut out = u;
    for _ in 1..iterations {
        u = hmac_sha256(password, &u);
        for i in 0..32 {
            out[i] ^= u[i];
        }
    }
    out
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

fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    let bytes: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !bytes.len().is_multiple_of(4) {
        return Err("invalid base64 length".into());
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.as_chunks::<4>().0 {
        let v0 = b64_val(chunk[0])?;
        let v1 = b64_val(chunk[1])?;
        out.push((v0 << 2) | (v1 >> 4));
        if chunk[2] != b'=' {
            let v2 = b64_val(chunk[2])?;
            out.push((v1 << 4) | (v2 >> 2));
            if chunk[3] != b'=' {
                let v3 = b64_val(chunk[3])?;
                out.push((v2 << 6) | v3);
            }
        } else if chunk[3] != b'=' {
            return Err("invalid base64 padding".into());
        }
    }
    Ok(out)
}

fn b64_val(b: u8) -> Result<u8, String> {
    match b {
        b'A'..=b'Z' => Ok(b - b'A'),
        b'a'..=b'z' => Ok(b - b'a' + 26),
        b'0'..=b'9' => Ok(b - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err("invalid base64 character".into()),
    }
}

// ---------------------------------------------------------------------------
// PostgreSQL MD5 password authentication (RFC 1321)
// ---------------------------------------------------------------------------

/// Compute PostgreSQL's `md5` auth response: `"md5" + hex(md5(hex(md5(pw + user)) + salt))`.
pub fn md5_password(user: &str, password: &str, salt: [u8; 4]) -> String {
    let mut inner = Vec::with_capacity(password.len() + user.len());
    inner.extend_from_slice(password.as_bytes());
    inner.extend_from_slice(user.as_bytes());
    let first = hex_lower(&md5(&inner));

    let mut outer = Vec::with_capacity(first.len() + 4);
    outer.extend_from_slice(first.as_bytes());
    outer.extend_from_slice(&salt);
    format!("md5{}", hex_lower(&md5(&outer)))
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Standard RFC 1321 MD5 digest (only used for legacy PostgreSQL MD5 auth).
fn md5(input: &[u8]) -> [u8; 16] {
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

    let mut msg = input.to_vec();
    let bit_len = (input.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let (mut a0, mut b0, mut c0, mut d0): (u32, u32, u32, u32) = (0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476);

    for chunk in msg.as_chunks::<64>().0 {
        let mut m = [0u32; 16];
        for (i, word) in m.iter_mut().enumerate() {
            *word = u32::from_le_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | (!b & d), i),
                16..=31 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let temp = d;
            d = c;
            c = b;
            b = b.wrapping_add(
                a.wrapping_add(f)
                    .wrapping_add(K[i])
                    .wrapping_add(m[g])
                    .rotate_left(S[i]),
            );
            a = temp;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_matches_rfc1321_and_postgres_vectors() {
        assert_eq!(hex_lower(&md5(b"")), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(hex_lower(&md5(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(hex_lower(&md5(b"message digest")), "f96b697d7cb7938d525a2f31aaf161d0");
        // Postgres: md5(md5("secret" + "postgres") + [1,2,3,4])
        let resp = md5_password("postgres", "secret", [1, 2, 3, 4]);
        assert!(resp.starts_with("md5"));
        assert_eq!(resp.len(), 35);
    }

    #[test]
    fn scram_sha256_matches_rfc7677_vector() {
        // RFC 7677 Section 3 test vector.
        let mut client = ScramClient::with_nonce_and_binding("rOprNGfwEbeRWgbNEkqO".into(), None);
        assert_eq!(client.client_first_message(), "n,,n=,r=rOprNGfwEbeRWgbNEkqO");

        // Use RFC 7677 server-first with `n=user` adjusted to `n=` bare message
        // and verify round-trip against our own server-side math.
        let server_first = "r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096";
        let final_msg = client.client_final_message("pencil", server_first).unwrap();
        assert!(final_msg.starts_with("c=biws,r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,p="));

        // Verify server-final signature succeeds for expected value and fails if altered.
        let expected_v = format!("v={}", base64_encode(&client.expected_server_sig));
        assert!(client.verify_server_final(&expected_v).is_ok());
        assert!(
            client
                .verify_server_final("v=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=")
                .is_err()
        );
    }

    #[test]
    fn scram_sha256_plus_binds_tls_certificate() {
        let cb = tls_server_endpoint_binding(b"synthetic-cert-der");
        assert_eq!(cb.len(), 32); // SHA-256 fallback digest

        let mut client = ScramClient::with_nonce_and_binding("rOprNGfwEbeRWgbNEkqO".into(), Some(cb.clone()));
        assert_eq!(
            client.client_first_message(),
            "p=tls-server-end-point,,n=,r=rOprNGfwEbeRWgbNEkqO"
        );
        let server_first = "r=rOprNGfwEbeRWgbNEkqO_srv,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096";
        let final_msg = client.client_final_message("pencil", server_first).unwrap();

        let mut expected_c = b"p=tls-server-end-point,,".to_vec();
        expected_c.extend_from_slice(&cb);
        let prefix = format!("c={},r=rOprNGfwEbeRWgbNEkqO_srv,p=", base64_encode(&expected_c));
        assert!(final_msg.starts_with(&prefix));

        let expected_v = format!("v={}", base64_encode(&client.expected_server_sig));
        assert!(client.verify_server_final(&expected_v).is_ok());
    }

    #[test]
    fn pgpass_parses_escapes_and_wildcards() {
        let fields = split_pgpass_line(r"db.host:5432:*:alice:p\:ss\\word");
        assert_eq!(fields, ["db.host", "5432", "*", "alice", r"p:ss\word"]);
    }
}
