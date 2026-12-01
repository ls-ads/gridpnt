//! Firebird's SRP login, the `Srp256` and `Srp` plugins. (DB-054, D-042)
//!
//! Secure Remote Password (RFC 2945, RFC 5054) lets the client prove it
//! knows the password without sending it, and leaves both sides holding the
//! same session key, which then keys the wire encryption.
//!
//! Firebird's version differs from the RFCs in ways a client must copy
//! exactly, so each is named where it happens:
//!
//! - one 1024-bit group (the prime below, generator 2);
//! - SHA-1 for every step except the proof, which the plugin names:
//!   SHA-256 for `Srp256`, SHA-1 for `Srp`;
//! - numbers are hashed as big-endian bytes without leading zeros, and the
//!   salt as the text the server sends;
//! - in the proof, `H(N) xor H(g)` is instead `H(N)^H(g) mod N`, and
//!   `a + u*x` is reduced modulo `N`;
//! - public keys and proofs travel as hexadecimal text.
//!
//! Firebird sends no server proof. The server shows that it knows the
//! password's verifier by being able to encrypt its next reply with the
//! session key, which the connection checks.

use ring::digest;

use super::bigint::BigUint;
use crate::backend::Result;

/// The group's prime, as Firebird defines it.
const PRIME_HEX: &str = "E67D2E994B2F900C3F41F08F5BB2627ED0D49EE1FE767A52EFCD565C\
                         D6E768812C3E1E9CE8F0A8BEA6CB13CD29DDEBF7A96D4A93B55D488D\
                         F099A15C89DCB0640738EB2CBDD9A8F7BAB561AB1B0DC1C6CDABF303\
                         264A08D1BCA932D1F1EE428B619D970F342ABA9A65793B8B2F041AE5\
                         364350C16F735F56ECBCA87BD57B29E7";

/// Random bytes in a private key, as Firebird uses.
const PRIVATE_KEY_BYTES: usize = 128;

/// The longest salt (in characters) and public key (in hex digits) a server
/// may send, the bounds Firebird's own client applies.
const MAX_SALT: usize = 64;
const MAX_KEY_HEX: usize = 256;

/// The two plugins, which differ only in the hash of the proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plugin {
    Srp256,
    Srp,
}

impl Plugin {
    pub fn name(self) -> &'static str {
        match self {
            Plugin::Srp256 => "Srp256",
            Plugin::Srp => "Srp",
        }
    }

    pub fn from_name(name: &[u8]) -> Option<Self> {
        match name {
            b"Srp256" => Some(Plugin::Srp256),
            b"Srp" => Some(Plugin::Srp),
            _ => None,
        }
    }

    fn proof_hash(self) -> &'static digest::Algorithm {
        match self {
            Plugin::Srp256 => &digest::SHA256,
            Plugin::Srp => &digest::SHA1_FOR_LEGACY_USE_ONLY,
        }
    }
}

/// The group's prime `N`, generator `g` and multiplier `k`.
pub struct Group {
    prime: BigUint,
    generator: BigUint,
    multiplier: BigUint,
}

impl Group {
    pub fn new() -> Self {
        let prime = BigUint::from_hex(PRIME_HEX).unwrap_or_default();
        let generator = BigUint::from_u64(2);
        // k = H(N, g padded to the length of N)
        let n = prime.to_bytes_be();
        let g = generator.to_bytes_be();
        let mut padded = vec![0u8; n.len().saturating_sub(g.len())];
        padded.extend_from_slice(&g);
        let multiplier = hash_int(&digest::SHA1_FOR_LEGACY_USE_ONLY, &[&n, &padded]);
        Group {
            prime,
            generator,
            multiplier,
        }
    }

    pub fn prime(&self) -> &BigUint {
        &self.prime
    }

    /// `x = H(salt, H(account ":" password))`
    fn user_hash(&self, account: &str, salt: &[u8], password: &str) -> BigUint {
        let inner = sha1(&[account.as_bytes(), b":", password.as_bytes()]);
        hash_int(&digest::SHA1_FOR_LEGACY_USE_ONLY, &[salt, &inner])
    }

    /// `u = H(A, B)`
    fn scramble(&self, client_public: &BigUint, server_public: &BigUint) -> BigUint {
        hash_int(
            &digest::SHA1_FOR_LEGACY_USE_ONLY,
            &[&client_public.to_bytes_be(), &server_public.to_bytes_be()],
        )
    }

    /// The proof `M = H(H(N)^H(g) mod N, H(I), s, A, B, K)`.
    fn proof(
        &self,
        plugin: Plugin,
        account: &str,
        salt: &[u8],
        client_public: &BigUint,
        server_public: &BigUint,
        session_key: &[u8],
    ) -> Vec<u8> {
        let hn = hash_int(&digest::SHA1_FOR_LEGACY_USE_ONLY, &[&self.prime.to_bytes_be()]);
        let hg = hash_int(&digest::SHA1_FOR_LEGACY_USE_ONLY, &[&self.generator.to_bytes_be()]);
        let n1 = hn.mod_pow(&hg, &self.prime);
        let n2 = hash_int(&digest::SHA1_FOR_LEGACY_USE_ONLY, &[account.as_bytes()]);
        let mut ctx = digest::Context::new(plugin.proof_hash());
        ctx.update(&n1.to_bytes_be());
        ctx.update(&n2.to_bytes_be());
        ctx.update(salt);
        ctx.update(&client_public.to_bytes_be());
        ctx.update(&server_public.to_bytes_be());
        ctx.update(session_key);
        ctx.finish().as_ref().to_vec()
    }

    /// The verifier the server keeps for a password: `g^x mod N`.
    pub fn verifier(&self, account: &str, password: &str, salt: &[u8]) -> BigUint {
        let x = self.user_hash(account, salt, password);
        self.generator.mod_pow(&x, &self.prime)
    }
}

impl Default for Group {
    fn default() -> Self {
        Group::new()
    }
}

/// What the client sends first and what it proves with afterwards.
pub struct ClientKey {
    group: Group,
    private: BigUint,
    public: BigUint,
}

/// The client's answer to the server's salt and key.
#[derive(Debug)]
pub struct ClientProof {
    /// `M`, sent to the server as hexadecimal text.
    pub proof: Vec<u8>,
    /// `K`, which keys the wire encryption.
    pub session_key: Vec<u8>,
}

impl ClientKey {
    /// A fresh key from the operating system's random numbers.
    pub fn generate() -> Result<Self> {
        let mut bytes = [0u8; PRIVATE_KEY_BYTES];
        getrandom::getrandom(&mut bytes).map_err(|e| format!("no random numbers for the Firebird login: {e}"))?;
        Ok(ClientKey::from_private(&bytes))
    }

    /// A key from given private bytes (tests use fixed ones).
    pub fn from_private(bytes: &[u8]) -> Self {
        let group = Group::new();
        let private = BigUint::from_bytes_be(bytes).modulo(&group.prime);
        let public = group.generator.mod_pow(&private, &group.prime);
        ClientKey { group, private, public }
    }

    /// `A` as the hexadecimal text Firebird expects.
    pub fn public_hex(&self) -> String {
        self.public.to_hex()
    }

    /// Answer the server's salt and public key (`data`, as the server sends
    /// it) for `account`, which is the user name in the form the server
    /// stores it.
    pub fn prove(&self, plugin: Plugin, account: &str, password: &str, data: &[u8]) -> Result<ClientProof> {
        let (salt, server_hex) = split_server_data(data)?;
        let server_public = std::str::from_utf8(server_hex)
            .ok()
            .and_then(BigUint::from_hex)
            .ok_or("Firebird sent an unreadable SRP public key")?;
        let group = &self.group;
        // A server key that is a multiple of N would make the session key
        // predictable (RFC 5054, section 2.5.4).
        if server_public.modulo(&group.prime).is_zero() {
            return Err("Firebird sent an invalid SRP public key".into());
        }
        let u = group.scramble(&self.public, &server_public);
        if u.is_zero() {
            return Err("Firebird's SRP keys give an invalid scramble".into());
        }
        let x = group.user_hash(account, salt, password);
        // S = (B - k * g^x) ^ (a + u * x) mod N
        let gx = group.generator.mod_pow(&x, &group.prime);
        let kgx = group.multiplier.mul(&gx).modulo(&group.prime);
        let base = server_public.mod_sub(&kgx, &group.prime);
        let exponent = self.private.add(&u.mul(&x)).modulo(&group.prime);
        let secret = base.mod_pow(&exponent, &group.prime);
        let session_key = sha1(&[&secret.to_bytes_be()]).to_vec();
        let proof = group.proof(plugin, account, salt, &self.public, &server_public, &session_key);
        Ok(ClientProof { proof, session_key })
    }
}

/// The server's side of the login, for the loopback test server and for
/// checking the client against it.
pub struct ServerKey {
    group: Group,
    private: BigUint,
    public: BigUint,
    verifier: BigUint,
}

impl ServerKey {
    /// `B = k*v + g^b mod N` for a verifier and private bytes.
    pub fn new(verifier: BigUint, private: &[u8]) -> Self {
        let group = Group::new();
        let private = BigUint::from_bytes_be(private).modulo(&group.prime);
        let gb = group.generator.mod_pow(&private, &group.prime);
        let public = group
            .multiplier
            .mul(&verifier)
            .modulo(&group.prime)
            .add(&gb)
            .modulo(&group.prime);
        ServerKey {
            group,
            private,
            public,
            verifier,
        }
    }

    /// The data a server sends: the salt's length and text, then the
    /// length of `B` in hex and the hex, each length two bytes, low first.
    pub fn data(&self, salt: &[u8]) -> Vec<u8> {
        let key = self.public.to_hex();
        let mut out = Vec::with_capacity(4 + salt.len() + key.len());
        out.extend_from_slice(&(salt.len() as u16).to_le_bytes());
        out.extend_from_slice(salt);
        out.extend_from_slice(&(key.len() as u16).to_le_bytes());
        out.extend_from_slice(key.as_bytes());
        out
    }

    /// The session key from the client's `A`: `K = H((A * v^u)^b mod N)`.
    pub fn session_key(&self, client_public_hex: &str) -> Option<Vec<u8>> {
        let group = &self.group;
        let client_public = BigUint::from_hex(client_public_hex)?;
        let u = group.scramble(&client_public, &self.public);
        let vu = self.verifier.mod_pow(&u, &group.prime);
        let avu = client_public.mul(&vu).modulo(&group.prime);
        let secret = avu.mod_pow(&self.private, &group.prime);
        Some(sha1(&[&secret.to_bytes_be()]).to_vec())
    }

    /// The proof a client who knows the password sends.
    pub fn expected_proof(
        &self,
        plugin: Plugin,
        account: &str,
        salt: &[u8],
        client_public_hex: &str,
        session_key: &[u8],
    ) -> Option<Vec<u8>> {
        let client_public = BigUint::from_hex(client_public_hex)?;
        Some(
            self.group
                .proof(plugin, account, salt, &client_public, &self.public, session_key),
        )
    }
}

/// The salt and the hex text of `B` from the server's data.
fn split_server_data(data: &[u8]) -> Result<(&[u8], &[u8])> {
    let bad = || "Firebird sent malformed SRP data".to_string();
    let salt_len = usize::from(u16::from_le_bytes([
        *data.first().ok_or_else(bad)?,
        *data.get(1).ok_or_else(bad)?,
    ]));
    if salt_len > MAX_SALT {
        return Err(bad());
    }
    let salt = data.get(2..2 + salt_len).ok_or_else(bad)?;
    let rest = &data[2 + salt_len..];
    let key_len = usize::from(u16::from_le_bytes([
        *rest.first().ok_or_else(bad)?,
        *rest.get(1).ok_or_else(bad)?,
    ]));
    if key_len == 0 || key_len > MAX_KEY_HEX || rest.len() != 2 + key_len {
        return Err(bad());
    }
    Ok((salt, &rest[2..]))
}

/// The user name as the server stores it, which is what SRP hashes:
/// upper case, unless written in double quotes, which keep the exact
/// spelling (with `""` for a quote inside).
pub fn account_name(user: &str) -> String {
    match user.strip_prefix('"').and_then(|rest| rest.strip_suffix('"')) {
        Some(inner) if !inner.is_empty() => inner.replace("\"\"", "\""),
        _ => user.to_ascii_uppercase(),
    }
}

fn sha1(parts: &[&[u8]]) -> [u8; 20] {
    let mut ctx = digest::Context::new(&digest::SHA1_FOR_LEGACY_USE_ONLY);
    for part in parts {
        ctx.update(part);
    }
    let mut out = [0u8; 20];
    out.copy_from_slice(ctx.finish().as_ref());
    out
}

fn hash_int(algorithm: &'static digest::Algorithm, parts: &[&[u8]]) -> BigUint {
    let mut ctx = digest::Context::new(algorithm);
    for part in parts {
        ctx.update(part);
    }
    BigUint::from_bytes_be(ctx.finish().as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_bytes(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    // Values from an independent calculation with Python's integers and
    // hashlib, for fixed private keys.
    const SALT: &[u8] = b"0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF";
    const CLIENT_PUBLIC: &str = "A00351556AE080AEB51AD94421A346C27189B18105A382DB77B29D0125B211A51C3F8DEDA7C0076AA4F63E590971DB94B99E6DA207A8C78004C9EAFE572F02A043ACCF316D83194BC6DCA49517CE6E3E39E7FD62F91FD75E28D06F364548E0CF4CAF6876F385E7E482EA8FAAF610348C34950443526538546E049E3A2FD80C2C";
    const VERIFIER: &str = "41C2A03A2A20C4CF44858C274329783020E3139D6243573A18F5A2AC121B7C0EAE9E845EEFC8B078E857C3CB1D45BCD88ABF85BF08A087FBEA0AFBC5D8B617EB570BA66AAEF88F552582B85A0ADA156B2192E3163A2F4F36EB90AA930F86E69EBB51DC7CC4B9FF3C08591E31355FFF7859DF6965D92C7DA372F87FA14B098FA9";
    const SERVER_PUBLIC: &str = "C8853FAC591D3AF2ACE55AC27A82813E61C11414A44BB04F275D07FEB99EAE7713FB626F4EC725F9483B61B286E83E5605E4987FE0295A8CA9B30B93B0AD8CAEBB67E34D678E30B46B5823A84F8F443802EE6D36F15EBE958721432702519BF17B17B8CA12B2D9695A164A387FE638E0E20AEA6FFF7F7EC24E31BAB04313F48A";

    fn fixed_client() -> ClientKey {
        ClientKey::from_private(&(1..=128).collect::<Vec<u8>>())
    }

    fn fixed_server() -> ServerKey {
        let group = Group::new();
        ServerKey::new(
            group.verifier("GRIDPNT", "s3cret pw", SALT),
            &(200..232).collect::<Vec<u8>>(),
        )
    }

    #[test]
    fn the_multiplier_is_firebirds() {
        // k for Firebird's group, as published with its SRP plugin.
        assert_eq!(
            Group::new().multiplier.to_hex(),
            "DFC212B4BD69674855CFCEB30002B5C306AC60B5"
        );
    }

    #[test]
    fn keys_verifier_and_proofs_match_an_independent_calculation() {
        let client = fixed_client();
        assert_eq!(client.public_hex(), CLIENT_PUBLIC);
        assert_eq!(Group::new().verifier("GRIDPNT", "s3cret pw", SALT).to_hex(), VERIFIER);
        let server = fixed_server();
        assert_eq!(server.public.to_hex(), SERVER_PUBLIC);

        let data = server.data(SALT);
        let srp256 = client.prove(Plugin::Srp256, "GRIDPNT", "s3cret pw", &data).unwrap();
        assert_eq!(
            hex_bytes(&srp256.session_key),
            "1e033cb75289cd2494eb7f74d5ffd6c2aa97d2ec"
        );
        assert_eq!(
            hex_bytes(&srp256.proof),
            "ddbdff7d2c17ab5bcb2d81c083ce319986554699a8206f4ae277105c7659bb8f"
        );
        let srp = client.prove(Plugin::Srp, "GRIDPNT", "s3cret pw", &data).unwrap();
        assert_eq!(hex_bytes(&srp.proof), "7803e4f874ef11b691a361c1c877d22d180c0fc5");

        // The server side agrees on the key and accepts the proof.
        let key = server.session_key(&client.public_hex()).unwrap();
        assert_eq!(key, srp256.session_key);
        assert_eq!(
            server
                .expected_proof(Plugin::Srp256, "GRIDPNT", SALT, &client.public_hex(), &key)
                .unwrap(),
            srp256.proof
        );
    }

    #[test]
    fn a_wrong_password_gives_a_different_key_and_proof() {
        let client = fixed_client();
        let server = fixed_server();
        let wrong = client
            .prove(Plugin::Srp256, "GRIDPNT", "not it", &server.data(SALT))
            .unwrap();
        assert_ne!(Some(wrong.session_key), server.session_key(&client.public_hex()));
    }

    #[test]
    fn malformed_or_unsafe_server_data_is_refused() {
        let client = fixed_client();
        let prove = |data: &[u8]| client.prove(Plugin::Srp256, "U", "p", data);
        assert!(prove(&[]).is_err());
        assert!(prove(&[5, 0, b'a']).is_err());
        // A key of zero, or the prime itself, is a multiple of N.
        let mut zero = vec![2, 0, b's', b'a', 1, 0];
        zero.push(b'0');
        assert!(prove(&zero).unwrap_err().contains("invalid"));
        let mut prime = vec![2, 0, b's', b'a'];
        prime.extend_from_slice(&(PRIME_HEX.len() as u16).to_le_bytes());
        prime.extend_from_slice(PRIME_HEX.as_bytes());
        assert!(prove(&prime).unwrap_err().contains("invalid"));
        // Trailing bytes after the key are not ignored.
        let mut long = fixed_server().data(SALT);
        long.push(b'0');
        assert!(prove(&long).is_err());
        let mut unreadable = vec![1, 0, b's', 2, 0];
        unreadable.extend_from_slice(b"zz");
        assert!(prove(&unreadable).is_err());
    }

    #[test]
    fn user_names_take_the_form_the_server_stores() {
        assert_eq!(account_name("reader"), "READER");
        assert_eq!(account_name("\"Mixed Case\""), "Mixed Case");
        assert_eq!(account_name("\"say \"\"hi\"\"\""), "say \"hi\"");
        assert_eq!(account_name("\"\""), "\"\"");
    }

    #[test]
    fn plugins_are_known_by_name() {
        assert_eq!(Plugin::from_name(b"Srp256"), Some(Plugin::Srp256));
        assert_eq!(Plugin::from_name(b"Srp"), Some(Plugin::Srp));
        assert_eq!(Plugin::from_name(b"Legacy_Auth"), None);
        assert_eq!(Plugin::Srp256.name(), "Srp256");
    }
}
