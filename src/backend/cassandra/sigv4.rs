//! Amazon Keyspaces' SigV4 login over CQL's SASL exchange. (DB-041)
//!
//! Keyspaces takes, in place of a password, a SigV4 signature over a fixed
//! `PUT /authenticate` request whose body is a nonce the server sends:
//!
//! 1. The client answers AUTHENTICATE with `SigV4\0\0`.
//! 2. The server's AUTH_CHALLENGE carries `nonce=<32 characters>`.
//! 3. The client answers `signature=…,access_key=…,amzdate=…` (and
//!    `,session_token=…` for temporary credentials), signed for the service
//!    `cassandra` in the connection's region.
//!
//! This follows AWS's own driver plugin for Keyspaces; the key derivation
//! and the final HMAC are the shared SigV4 ones in `cloud_auth`.

use crate::backend::cloud_auth::{self, AwsCredentials};

/// The first SASL response, which asks for a nonce.
pub(super) const INITIAL_RESPONSE: &[u8] = b"SigV4\0\0";

/// The service name Keyspaces signs for.
const SERVICE: &str = "cassandra";

/// The nonce in a challenge: the 32 characters after `nonce=`, up to a comma.
pub(super) fn nonce(challenge: &[u8]) -> Result<&str, String> {
    let text = std::str::from_utf8(challenge).map_err(|_| "Keyspaces sent a challenge that is not text")?;
    let start = text
        .find("nonce=")
        .ok_or("Keyspaces sent a challenge without a nonce")?
        + "nonce=".len();
    let nonce = text[start..].split(',').next().unwrap_or_default();
    if nonce.len() != 32 {
        return Err(format!("Keyspaces sent a nonce of {} characters, not 32", nonce.len()));
    }
    Ok(nonce)
}

/// The signed answer to `nonce`, at `millis` since 1970 (UTC).
pub(super) fn response(creds: &AwsCredentials, region: &str, nonce: &str, millis: u64) -> String {
    let timestamp = iso_timestamp(millis);
    let date = &cloud_auth::format_amz_date(millis / 1000)[..8];
    let scope = format!("{date}/{region}/{SERVICE}/aws4_request");
    let encode = |s: &str| cloud_auth::aws_uri_encode(s, true);
    let mut query = [
        "X-Amz-Algorithm=AWS4-HMAC-SHA256".to_string(),
        format!("X-Amz-Credential={}%2F{}", creds.access_key_id, encode(&scope)),
        format!("X-Amz-Date={}", encode(&timestamp)),
        "X-Amz-Expires=900".to_string(),
    ];
    query.sort();
    let canonical_request = format!(
        "PUT\n/authenticate\n{}\nhost:{SERVICE}\n\nhost\n{}",
        query.join("&"),
        cloud_auth::sha256_hex(nonce.as_bytes())
    );
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{timestamp}\n{scope}\n{}",
        cloud_auth::sha256_hex(canonical_request.as_bytes())
    );
    let signature = cloud_auth::sigv4_signature(&creds.secret_access_key, date, region, SERVICE, &string_to_sign);
    let mut answer = format!(
        "signature={signature},access_key={},amzdate={timestamp}",
        creds.access_key_id
    );
    if let Some(token) = &creds.session_token {
        answer.push_str(",session_token=");
        answer.push_str(token.trim());
    }
    answer
}

/// `2020-06-09T22:41:51.226Z`: ISO 8601 with milliseconds, as Keyspaces
/// expects in `amzdate`.
fn iso_timestamp(millis: u64) -> String {
    let compact = cloud_auth::format_amz_date(millis / 1000);
    format!(
        "{}-{}-{}T{}:{}:{}.{:03}Z",
        &compact[0..4],
        &compact[4..6],
        &compact[6..8],
        &compact[9..11],
        &compact[11..13],
        &compact[13..15],
        millis % 1000
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nonce_is_the_32_characters_after_nonce_equals() {
        assert_eq!(
            nonce(b"nonce=1234abcd1234abcd1234abcd1234abcd").unwrap(),
            "1234abcd1234abcd1234abcd1234abcd"
        );
        assert_eq!(
            nonce(b"x=1,nonce=1234abcd1234abcd1234abcd1234abcd,y=2").unwrap(),
            "1234abcd1234abcd1234abcd1234abcd"
        );
        assert!(nonce(b"nonce=too_short").is_err());
        assert!(nonce(b"nothing to see here").is_err());
    }

    #[test]
    fn timestamps_carry_milliseconds() {
        // 2020-06-09T22:41:51.226Z
        assert_eq!(iso_timestamp(1_591_742_511_226), "2020-06-09T22:41:51.226Z");
        assert_eq!(iso_timestamp(1_591_742_511_000), "2020-06-09T22:41:51.000Z");
    }

    #[test]
    fn the_response_names_the_key_the_time_and_any_session_token() {
        let mut creds = AwsCredentials {
            access_key_id: "AKIDEXAMPLE".into(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into(),
            session_token: None,
        };
        let nonce = "1234abcd1234abcd1234abcd1234abcd";
        let answer = response(&creds, "us-east-1", nonce, 1_591_742_511_226);
        let (signature, rest) = answer.split_once(',').unwrap();
        let signature = signature.strip_prefix("signature=").unwrap();
        assert_eq!(signature.len(), 64);
        assert!(signature.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(rest, "access_key=AKIDEXAMPLE,amzdate=2020-06-09T22:41:51.226Z");
        // The same inputs sign the same; a different nonce does not.
        assert_eq!(answer, response(&creds, "us-east-1", nonce, 1_591_742_511_226));
        assert_ne!(
            answer,
            response(
                &creds,
                "us-east-1",
                "ffffffffffffffffffffffffffffffff",
                1_591_742_511_226
            )
        );
        creds.session_token = Some("session".into());
        assert!(response(&creds, "us-east-1", nonce, 0).ends_with(",session_token=session"));
    }
}
