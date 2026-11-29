//! MySQL / MariaDB credential borrowing (`MYSQL_PWD`, `~/.my.cnf`) and
//! pure-Rust wire authentication helpers (`mysql_native_password`,
//! `caching_sha2_password`). (SAFE-009, DB-006)
//!
//! gridpnt never stores passwords in `connections.ini`. Credentials are
//! borrowed from the standard MySQL environment variables and client option
//! file (`~/.my.cnf`), or from cloud CLIs (`az`, `aws`).

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::config;

/// Relevant `[client]` entries parsed from `~/.my.cnf`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MyCnfClient {
    pub user: Option<String>,
    pub password: Option<String>,
    pub ssl_cert: Option<PathBuf>,
    pub ssl_key: Option<PathBuf>,
}

/// Resolve the MySQL username: explicit config, `MYSQL_USER`, `~/.my.cnf`,
/// OS login name (`USER` / `USERNAME`), then `"root"`.
pub fn resolve_user(configured: Option<&str>) -> String {
    if let Some(u) = configured.filter(|s| !s.is_empty()) {
        return u.to_string();
    }
    if let Ok(u) = std::env::var("MYSQL_USER")
        && !u.is_empty()
    {
        return u;
    }
    if let Some(u) = load_my_cnf().user
        && !u.is_empty()
    {
        return u;
    }
    for var in ["USER", "USERNAME"] {
        if let Ok(u) = std::env::var(var)
            && !u.is_empty()
        {
            return u;
        }
    }
    "root".to_string()
}

/// Resolve a password from `MYSQL_PWD`, then `~/.my.cnf` (`[client]` section).
/// Returns `None` if neither provides one (e.g. passwordless local or
/// `unix_socket` / `auth_socket` accounts).
pub fn resolve_password() -> Option<String> {
    if let Ok(pw) = std::env::var("MYSQL_PWD")
        && !pw.is_empty()
    {
        return Some(pw);
    }
    load_my_cnf().password.filter(|pw| !pw.is_empty())
}

/// Resolve optional client TLS certificate/key paths from `connections.ini`,
/// `MYSQL_SSL_CERT` / `MYSQL_SSL_KEY`, or `~/.my.cnf`.
pub fn resolve_client_tls(cfg_cert: Option<&Path>, cfg_key: Option<&Path>) -> (Option<PathBuf>, Option<PathBuf>) {
    let cnf = load_my_cnf();
    let cert = cfg_cert
        .map(Path::to_path_buf)
        .or_else(|| {
            std::env::var_os("MYSQL_SSL_CERT")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        })
        .or(cnf.ssl_cert);
    let key = cfg_key
        .map(Path::to_path_buf)
        .or_else(|| {
            std::env::var_os("MYSQL_SSL_KEY")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        })
        .or(cnf.ssl_key);
    (cert, key)
}

fn my_cnf_path() -> Option<PathBuf> {
    if let Some(file) = std::env::var_os("MYSQL_CNF").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(file));
    }
    let home = config::home_dir()?;
    let dot = home.join(".my.cnf");
    if dot.exists() {
        return Some(dot);
    }
    if cfg!(windows) {
        let win = home.join("my.ini");
        if win.exists() {
            return Some(win);
        }
    }
    None
}

fn load_my_cnf() -> MyCnfClient {
    let Some(path) = my_cnf_path() else {
        return MyCnfClient::default();
    };
    read_my_cnf(&path)
}

/// Read `[client]` settings from a `my.cnf` file. On Unix, world-writable files
/// are ignored altogether, and `password` is only read when the file is not
/// group- or world-accessible (`mode & 0o077 == 0`).
pub fn read_my_cnf(path: &Path) -> MyCnfClient {
    let allow_password = check_my_cnf_permissions(path);
    let Some(allow_password) = allow_password else {
        return MyCnfClient::default();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return MyCnfClient::default();
    };
    let mut parsed = parse_my_cnf(&text);
    if !allow_password {
        parsed.password = None;
    }
    parsed
}

/// Returns `None` if the file should be ignored completely, `Some(true)` if
/// reading passwords is safe, or `Some(false)` to read non-secret fields only.
fn check_my_cnf_permissions(path: &Path) -> Option<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::metadata(path).ok()?;
        let mode = meta.permissions().mode();
        if mode & 0o002 != 0 {
            return None;
        }
        Some(mode & 0o077 == 0)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Some(true)
    }
}

/// Parse the `[client]` section of a MySQL option file (`~/.my.cnf`).
pub fn parse_my_cnf(text: &str) -> MyCnfClient {
    let mut out = MyCnfClient::default();
    let mut in_client = false;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(section) = line.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
            in_client = section.trim().eq_ignore_ascii_case("client");
            continue;
        }
        if !in_client {
            continue;
        }
        let Some((key, raw_val)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase().replace('_', "-");
        let val = unquote_my_cnf_value(raw_val.trim());
        match key.as_str() {
            "user" => out.user = Some(val),
            "password" => out.password = Some(val),
            "ssl-cert" => out.ssl_cert = Some(PathBuf::from(val)),
            "ssl-key" => out.ssl_key = Some(PathBuf::from(val)),
            _ => {}
        }
    }
    out
}

fn unquote_my_cnf_value(val: &str) -> String {
    if val.len() >= 2
        && ((val.starts_with('"') && val.ends_with('"')) || (val.starts_with('\'') && val.ends_with('\'')))
    {
        let inner = &val[1..val.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\'
                && let Some(next) = chars.next()
            {
                out.push(next);
            } else {
                out.push(c);
            }
        }
        return out;
    }
    // Strip inline `#` or `;` comments on unquoted values only when preceded by whitespace.
    let val = val.split(" #").next().unwrap_or(val);
    let val = val.split(" ;").next().unwrap_or(val);
    val.trim().to_string()
}

// ---------------------------------------------------------------------------
// MySQL wire password-scrambling algorithms
// ---------------------------------------------------------------------------

/// Strip a trailing NUL terminator that servers sometimes append to 20-byte
/// auth plugin data in `InitialHandshake` / `AuthSwitchRequest`.
pub fn normalize_scramble(raw: &[u8]) -> &[u8] {
    if raw.len() == 21 && raw[20] == 0 {
        &raw[..20]
    } else if raw.last() == Some(&0) && raw.len() > 20 {
        &raw[..raw.len() - 1]
    } else {
        raw
    }
}

/// `mysql_native_password`: `SHA1(password) XOR SHA1(scramble || SHA1(SHA1(password)))`.
/// Returns an empty vector when `password` is empty (required by the protocol).
pub fn mysql_native_password(password: &str, scramble: &[u8]) -> Vec<u8> {
    if password.is_empty() {
        return Vec::new();
    }
    let salt = normalize_scramble(scramble);
    let stage1 = sha1(password.as_bytes());
    let stage2 = sha1(&stage1);
    let mut buf = Vec::with_capacity(salt.len() + 20);
    buf.extend_from_slice(salt);
    buf.extend_from_slice(&stage2);
    let mix = sha1(&buf);
    let mut out = Vec::with_capacity(20);
    for i in 0..20 {
        out.push(stage1[i] ^ mix[i]);
    }
    out
}

/// `caching_sha2_password` fast-auth scramble:
/// `SHA256(password) XOR SHA256(SHA256(SHA256(password)) || scramble)`.
/// Note that the concatenation order is `stage2 || scramble` (opposite of
/// `mysql_native_password`). Returns an empty vector when `password` is empty.
pub fn caching_sha2_password(password: &str, scramble: &[u8]) -> Vec<u8> {
    if password.is_empty() {
        return Vec::new();
    }
    let salt = normalize_scramble(scramble);
    let stage1: [u8; 32] = Sha256::digest(password.as_bytes()).into();
    let stage2: [u8; 32] = Sha256::digest(stage1).into();
    let mut hasher = Sha256::new();
    hasher.update(stage2);
    hasher.update(salt);
    let mix: [u8; 32] = hasher.finalize().into();
    let mut out = Vec::with_capacity(32);
    for i in 0..32 {
        out.push(stage1[i] ^ mix[i]);
    }
    out
}

/// Pure-Rust RFC 3174 / FIPS 180-4 SHA-1 (used solely for `mysql_native_password`).
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    for block in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (i, chunk) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*chunk);
        }
        for t in 16..80 {
            w[t] = (w[t - 3] ^ w[t - 8] ^ w[t - 14] ^ w[t - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (t, &wt) in w.iter().enumerate() {
            let (f, k) = match t {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wt);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }

        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn sha1_matches_rfc3174_vectors() {
        assert_eq!(hex(&sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(hex(&sha1(b"abc")), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            hex(&sha1(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
    }

    #[test]
    fn mysql_native_password_matches_known_vector() {
        assert!(mysql_native_password("", b"12345678901234567890").is_empty());
        let salt = b"12345678901234567890";
        let resp = mysql_native_password("secret", salt);
        assert_eq!(resp.len(), 20);
        // Verify server-side check property: SHA1(resp XOR SHA1(salt || stage2)) == stage2.
        let stage1 = sha1(b"secret");
        let stage2 = sha1(&stage1);
        let mut mix_in = Vec::new();
        mix_in.extend_from_slice(salt);
        mix_in.extend_from_slice(&stage2);
        let mix = sha1(&mix_in);
        let recovered_stage1: Vec<u8> = resp.iter().zip(mix.iter()).map(|(a, b)| a ^ b).collect();
        assert_eq!(sha1(&recovered_stage1), stage2);
        // Trailing NUL byte in 21-byte scramble produces the same response.
        let mut salt21 = salt.to_vec();
        salt21.push(0);
        assert_eq!(mysql_native_password("secret", &salt21), resp);
    }

    #[test]
    fn caching_sha2_password_matches_server_verification() {
        assert!(caching_sha2_password("", b"12345678901234567890").is_empty());
        let salt = b"abcdefghijklmnopqrst";
        let resp = caching_sha2_password("s3cr3t!", salt);
        assert_eq!(resp.len(), 32);
        // Server verifies: SHA256(resp XOR SHA256(stage2 || salt)) == stage2.
        let stage1: [u8; 32] = Sha256::digest(b"s3cr3t!").into();
        let stage2: [u8; 32] = Sha256::digest(stage1).into();
        let mut h = Sha256::new();
        h.update(stage2);
        h.update(salt);
        let mix: [u8; 32] = h.finalize().into();
        let recovered: Vec<u8> = resp.iter().zip(mix.iter()).map(|(a, b)| a ^ b).collect();
        let check: [u8; 32] = Sha256::digest(&recovered).into();
        assert_eq!(check, stage2);
    }

    #[test]
    fn parses_my_cnf_client_section() {
        let text = "\
# global comment
[mysqld]
user = mysql
password = wrong

[client]
user = analyst
password = \"pa#ss\\\"word\"
ssl_cert = /etc/mysql/client-cert.pem
ssl-key = '/etc/mysql/client-key.pem'

[mysql]
user = ignored
";
        let parsed = parse_my_cnf(text);
        assert_eq!(parsed.user.as_deref(), Some("analyst"));
        assert_eq!(parsed.password.as_deref(), Some("pa#ss\"word"));
        assert_eq!(parsed.ssl_cert, Some(PathBuf::from("/etc/mysql/client-cert.pem")));
        assert_eq!(parsed.ssl_key, Some(PathBuf::from("/etc/mysql/client-key.pem")));
    }

    #[cfg(unix)]
    #[test]
    fn my_cnf_skips_password_when_group_or_world_readable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("gridpnt-mycnf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("my.cnf");
        std::fs::write(&file, "[client]\nuser = bob\npassword = secret\n").unwrap();

        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        let loose = read_my_cnf(&file);
        assert_eq!(loose.user.as_deref(), Some("bob"));
        assert_eq!(loose.password, None);

        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        let strict = read_my_cnf(&file);
        assert_eq!(strict.user.as_deref(), Some("bob"));
        assert_eq!(strict.password.as_deref(), Some("secret"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
