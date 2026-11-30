use super::Options;
use gridpnt::backend::cloud_auth::base64_encode;
use ring::{digest, hmac};
use serde_json::{Value as Json, json};

#[derive(Default)]
pub(super) struct Scram {
    bare: String,
    challenge: String,
    pub authenticated: bool,
    verified: bool,
}
impl Scram {
    pub fn answer(&mut self, cmd: &Json, opts: &Options) -> Json {
        let bytes: Vec<u8> = serde_json::from_value(cmd["payload"]["$bin"].clone()).unwrap();
        let message = String::from_utf8(bytes).unwrap();
        let failed = json!({"ok":0,"code":18,"errmsg":"mock credentials rejected"});
        if cmd["$db"] != "accounts" {
            return failed;
        }
        if cmd["saslStart"] == 1 {
            if cmd["mechanism"] != opts.mechanism || !message.starts_with("n,,n=reader,r=") {
                return failed;
            }
            self.bare = message[3..].into();
            let nonce = message.split(",r=").nth(1).unwrap();
            self.challenge = format!("r={nonce}server,s=c2FsdHltb2Nr,i=4096");
            return json!({"ok":1,"done":false,"conversationId":7,"payload":{"$bin":self.challenge.as_bytes()}});
        }
        if cmd["conversationId"] != 7 {
            return failed;
        }
        if self.verified && message.is_empty() {
            self.authenticated = true;
            return json!({"ok":1,"done":true,"conversationId":7,"payload":{"$bin":[]}});
        }
        let Some((without_proof, proof)) = message.rsplit_once(",p=") else {
            return failed;
        };
        let transcript = format!("{},{},{without_proof}", self.bare, self.challenge);
        // Fixed PBKDF2 vectors generated independently for reader / pencil and salt "saltymock".
        let (alg, hash, salted): (_, _, &[u8]) = if opts.mechanism == "SCRAM-SHA-256" {
            (
                hmac::HMAC_SHA256,
                &digest::SHA256,
                &[
                    124, 93, 62, 209, 188, 14, 62, 48, 191, 122, 27, 32, 163, 45, 21, 230, 190, 57, 105, 199, 239, 152,
                    149, 1, 83, 9, 58, 254, 110, 14, 97, 133,
                ],
            )
        } else {
            (
                hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
                &digest::SHA1_FOR_LEGACY_USE_ONLY,
                &[
                    57, 135, 183, 230, 167, 94, 240, 112, 229, 195, 124, 184, 109, 58, 71, 103, 55, 112, 185, 51,
                ],
            )
        };
        let sign = |k: &[u8], m: &[u8]| hmac::sign(&hmac::Key::new(alg, k), m);
        let client = sign(salted, b"Client Key");
        let signature = sign(digest::digest(hash, client.as_ref()).as_ref(), transcript.as_bytes());
        let expected: Vec<_> = signature
            .as_ref()
            .iter()
            .zip(client.as_ref())
            .map(|(s, c)| s ^ c)
            .collect();
        if base64_encode(&expected) != proof {
            return failed;
        }
        let server = sign(salted, b"Server Key");
        let signature = sign(server.as_ref(), transcript.as_bytes());
        let signature = if opts.bad_signature {
            "AAAA".into()
        } else {
            base64_encode(signature.as_ref())
        };
        self.verified = true;
        self.authenticated = !opts.extra_exchange;
        json!({"ok":1,"done":self.authenticated,"conversationId":7,"payload":{"$bin":format!("v={signature}").as_bytes()}})
    }
}
