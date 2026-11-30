//! MongoDB's two SCRAM mechanisms differ both in their hash and in how
//! the password is prepared. The server must prove it knows the same secret.
use super::{
    bson::{Bson, Document, doc},
    saslprep, scalar,
    wire::Connection,
};
use crate::backend::{
    Result,
    auth_ext::md5,
    cloud_auth::{base64_encode, hex_lower},
    enterprise::Operation,
};
use ring::{digest, hmac, pbkdf2};
use std::collections::HashMap;
use std::num::NonZeroU32;

const INVALID: &str = "[MongoDB AuthenticationFailed] invalid SCRAM response";
struct Mechanism {
    name: &'static str,
    hmac: hmac::Algorithm,
    digest: &'static digest::Algorithm,
    pbkdf2: pbkdf2::Algorithm,
}
impl Mechanism {
    fn select(hello: &Document) -> Self {
        let sha256 = hello
            .get("saslSupportedMechs")
            .and_then(Bson::array)
            .is_some_and(|list| list.iter().any(|v| v.text() == Some("SCRAM-SHA-256")));
        if sha256 {
            Self {
                name: "SCRAM-SHA-256",
                hmac: hmac::HMAC_SHA256,
                digest: &digest::SHA256,
                pbkdf2: pbkdf2::PBKDF2_HMAC_SHA256,
            }
        } else {
            Self {
                name: "SCRAM-SHA-1",
                hmac: hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
                digest: &digest::SHA1_FOR_LEGACY_USE_ONLY,
                pbkdf2: pbkdf2::PBKDF2_HMAC_SHA1,
            }
        }
    }

    fn proof(
        &self,
        user: &str,
        password: &str,
        salt: &[u8],
        iterations: NonZeroU32,
        transcript: &str,
    ) -> Result<(String, hmac::Key)> {
        let prepared = if self.name == "SCRAM-SHA-256" {
            saslprep::password(password)?
        } else {
            hex_lower(&md5(format!("{user}:mongo:{password}").as_bytes()))
        };
        let mut salted = vec![0; self.digest.output_len()];
        pbkdf2::derive(self.pbkdf2, iterations, salt, prepared.as_bytes(), &mut salted);
        let key = |bytes: &[u8]| hmac::Key::new(self.hmac, bytes);
        let salted = key(&salted);
        let client_key = hmac::sign(&salted, b"Client Key");
        let stored_key = digest::digest(self.digest, client_key.as_ref());
        let signature = hmac::sign(&key(stored_key.as_ref()), transcript.as_bytes());
        let proof: Vec<u8> = client_key
            .as_ref()
            .iter()
            .zip(signature.as_ref())
            .map(|(a, b)| a ^ b)
            .collect();
        let server_key = hmac::sign(&salted, b"Server Key");
        Ok((base64_encode(&proof), key(server_key.as_ref())))
    }
}

fn attributes(text: &str) -> Result<HashMap<&str, &str>> {
    let mut fields = HashMap::new();
    for pair in text.split(',') {
        let (k, v) = pair.split_once('=').ok_or(INVALID)?;
        if k.len() != 1 || k == "m" || fields.insert(k, v).is_some() {
            return Err(INVALID.into());
        }
    }
    Ok(fields)
}

fn payload(doc: &Document) -> Result<&str> {
    let Some(Bson::Binary(0, data)) = doc.get("payload") else {
        return Err(INVALID.into());
    };
    if data.len() > 16 * 1024 {
        return Err(INVALID.into());
    }
    std::str::from_utf8(data).map_err(|_| INVALID.into())
}

pub(super) fn login(
    conn: &mut Connection,
    hello: &Document,
    db: &str,
    user: &str,
    password: &str,
    op: &Operation,
) -> Result<()> {
    let mech = Mechanism::select(hello);
    let mut random = [0; 24];
    getrandom::getrandom(&mut random).map_err(|_| "could not generate MongoDB SCRAM nonce")?;
    let nonce = base64_encode(&random);
    let user_escape = user.replace('=', "=3D").replace(',', "=2C");
    let bare = format!("n={user_escape},r={nonce}");
    let start = doc!("saslStart" => 1,"mechanism" => mech.name,"payload" => Bson::Binary(0,format!("n,,{bare}").into_bytes()),"options" => doc!("skipEmptyExchange" => true));
    let first = conn.request(db, start, op.remaining()?)?;
    let Some(Bson::Int(id)) = first.get("conversationId") else {
        return Err(INVALID.into());
    };
    if first.get("done") != Some(&Bson::Bool(false)) {
        return Err(INVALID.into());
    }
    let challenge = payload(&first)?;
    let fields = attributes(challenge)?;
    let r = fields
        .get("r")
        .filter(|r| r.starts_with(&nonce) && r.len() > nonce.len() && r.bytes().all(|b| b.is_ascii_graphic()))
        .ok_or(INVALID)?;
    let salt = fields
        .get("s")
        .and_then(|s| scalar::base64(s))
        .filter(|s| !s.is_empty())
        .ok_or(INVALID)?;
    let iters = fields
        .get("i")
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|n| (4096..=1_000_000).contains(n))
        .and_then(NonZeroU32::new)
        .ok_or(INVALID)?;
    let final_bare = format!("c=biws,r={r}");
    let transcript = format!("{bare},{challenge},{final_bare}");
    let (proof, server_key) = mech.proof(user, password, &salt, iters, &transcript)?;
    let mut advance = |msg: String| -> Result<Document> {
        let cmd = doc!("saslContinue" => 1,"conversationId" => *id,"payload" => Bson::Binary(0,msg.into_bytes()));
        let reply = conn.request(db, cmd, op.remaining()?)?;
        if reply.get("conversationId") != Some(&Bson::Int(*id)) {
            return Err(INVALID.into());
        }
        Ok(reply)
    };
    let reply = advance(format!("{final_bare},p={proof}"))?;
    let final_fields = attributes(payload(&reply)?)?;
    if final_fields.contains_key("e") {
        return Err(INVALID.into());
    }
    let signature = final_fields.get("v").and_then(|s| scalar::base64(s)).ok_or(INVALID)?;
    hmac::verify(&server_key, transcript.as_bytes(), &signature)
        .map_err(|_| "[MongoDB AuthenticationFailed] SCRAM server signature mismatch")?;
    match reply.get("done") {
        Some(Bson::Bool(true)) => Ok(()),
        Some(Bson::Bool(false)) => {
            let end = advance(String::new())?;
            if end.get("done") != Some(&Bson::Bool(true)) || !payload(&end)?.is_empty() {
                return Err(INVALID.into());
            }
            Ok(())
        }
        _ => Err(INVALID.into()),
    }
}
