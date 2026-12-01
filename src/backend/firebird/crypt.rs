//! The stream ciphers Firebird's wire encryption uses, written in-house:
//! Arc4, which every Firebird 3, 4 and 5 server offers, and ChaCha20, which
//! Firebird 4 and 5 prefer. (DB-054, D-042)
//!
//! Both are keyed from the SRP session key, one cipher for each direction,
//! and run for the life of the connection: every byte sent or received
//! after the switch passes through exactly once, in order.
//!
//! - `Arc4` is RC4 keyed with the 20-byte session key itself, with no bytes
//!   of keystream dropped (Firebird's choice).
//! - `ChaCha` takes the SHA-256 of the session key as its 256-bit key and
//!   a nonce the server sends. Firebird's `ChaCha` plugin uses a 12-byte
//!   nonce and a 32-bit block counter (RFC 8439); `ChaCha64` uses an 8-byte
//!   nonce and a 64-bit counter (the original design). Both count from 0.

use ring::digest;

/// A keystream XORed over the bytes in place.
pub trait StreamCipher: Send {
    fn apply(&mut self, data: &mut [u8]);
}

/// RC4, as Firebird's `Arc4` plugin runs it.
pub struct Arc4 {
    state: [u8; 256],
    i: u8,
    j: u8,
}

impl Arc4 {
    pub fn new(key: &[u8]) -> Self {
        let mut state = [0u8; 256];
        for (n, slot) in state.iter_mut().enumerate() {
            *slot = n as u8;
        }
        if !key.is_empty() {
            let mut j = 0u8;
            for i in 0..256 {
                j = j.wrapping_add(state[i]).wrapping_add(key[i % key.len()]);
                state.swap(i, usize::from(j));
            }
        }
        Arc4 { state, i: 0, j: 0 }
    }
}

impl StreamCipher for Arc4 {
    fn apply(&mut self, data: &mut [u8]) {
        for byte in data {
            self.i = self.i.wrapping_add(1);
            self.j = self.j.wrapping_add(self.state[usize::from(self.i)]);
            self.state.swap(usize::from(self.i), usize::from(self.j));
            let k = self.state[usize::from(self.i)].wrapping_add(self.state[usize::from(self.j)]);
            *byte ^= self.state[usize::from(k)];
        }
    }
}

/// ChaCha20 with either nonce layout.
pub struct ChaCha {
    /// The 16-word input block: constants, key, counter, nonce.
    input: [u32; 16],
    /// `true` for the 64-bit counter (`ChaCha64`), `false` for 32 bits.
    wide_counter: bool,
    /// Keystream left over from the last block.
    block: [u8; 64],
    used: usize,
}

impl ChaCha {
    /// Firebird's `ChaCha` (12-byte nonce) or `ChaCha64` (8-byte nonce),
    /// keyed from the session key. `None` for any other nonce length.
    ///
    /// The server sends `ChaCha`'s nonce as 16 bytes: the 12 of the nonce
    /// and a 4-byte big-endian starting counter, which Firebird sets to 0.
    pub fn firebird(session_key: &[u8], nonce: &[u8]) -> Option<Self> {
        let stretched = digest::digest(&digest::SHA256, session_key);
        let mut key = [0u8; 32];
        key.copy_from_slice(stretched.as_ref());
        match nonce.len() {
            8 => Some(ChaCha::with_wide_counter(&key, nonce.try_into().ok()?, 0)),
            12 => Some(ChaCha::with_narrow_counter(&key, nonce.try_into().ok()?, 0)),
            16 => {
                let counter = u32::from_be_bytes(nonce[12..16].try_into().ok()?);
                Some(ChaCha::with_narrow_counter(&key, nonce[..12].try_into().ok()?, counter))
            }
            _ => None,
        }
    }

    /// RFC 8439: a 32-bit block counter and a 12-byte nonce.
    pub fn with_narrow_counter(key: &[u8; 32], nonce: &[u8; 12], counter: u32) -> Self {
        let mut input = key_block(key);
        input[12] = counter;
        for (slot, chunk) in input[13..16].iter_mut().zip(nonce.chunks(4)) {
            *slot = u32::from_le_bytes(chunk.try_into().unwrap_or_default());
        }
        ChaCha {
            input,
            wide_counter: false,
            block: [0; 64],
            used: 64,
        }
    }

    /// The original layout: a 64-bit block counter and an 8-byte nonce.
    pub fn with_wide_counter(key: &[u8; 32], nonce: &[u8; 8], counter: u64) -> Self {
        let mut input = key_block(key);
        input[12] = counter as u32;
        input[13] = (counter >> 32) as u32;
        for (slot, chunk) in input[14..16].iter_mut().zip(nonce.chunks(4)) {
            *slot = u32::from_le_bytes(chunk.try_into().unwrap_or_default());
        }
        ChaCha {
            input,
            wide_counter: true,
            block: [0; 64],
            used: 64,
        }
    }

    /// Compute the next 64 bytes of keystream and advance the counter.
    fn refill(&mut self) {
        let mut x = self.input;
        for _ in 0..10 {
            // Column rounds, then diagonal rounds.
            quarter_round(&mut x, 0, 4, 8, 12);
            quarter_round(&mut x, 1, 5, 9, 13);
            quarter_round(&mut x, 2, 6, 10, 14);
            quarter_round(&mut x, 3, 7, 11, 15);
            quarter_round(&mut x, 0, 5, 10, 15);
            quarter_round(&mut x, 1, 6, 11, 12);
            quarter_round(&mut x, 2, 7, 8, 13);
            quarter_round(&mut x, 3, 4, 9, 14);
        }
        for (i, word) in x.iter().enumerate() {
            let out = word.wrapping_add(self.input[i]);
            self.block[i * 4..i * 4 + 4].copy_from_slice(&out.to_le_bytes());
        }
        self.input[12] = self.input[12].wrapping_add(1);
        // With 32 bits the counter would wrap after 256 GiB on one
        // connection; Firebird drops the connection long before. With 64
        // bits the carry moves into the next word.
        if self.wide_counter && self.input[12] == 0 {
            self.input[13] = self.input[13].wrapping_add(1);
        }
        self.used = 0;
    }
}

impl StreamCipher for ChaCha {
    fn apply(&mut self, data: &mut [u8]) {
        for byte in data {
            if self.used == 64 {
                self.refill();
            }
            *byte ^= self.block[self.used];
            self.used += 1;
        }
    }
}

/// The constant words and the key, ready for counter and nonce.
fn key_block(key: &[u8; 32]) -> [u32; 16] {
    // "expand 32-byte k"
    let mut input = [
        0x6170_7865,
        0x3320_646e,
        0x7962_2d32,
        0x6b20_6574,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
    ];
    for (slot, chunk) in input[4..12].iter_mut().zip(key.chunks(4)) {
        *slot = u32::from_le_bytes(chunk.try_into().unwrap_or_default());
    }
    input
}

fn quarter_round(x: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    x[a] = x[a].wrapping_add(x[b]);
    x[d] = (x[d] ^ x[a]).rotate_left(16);
    x[c] = x[c].wrapping_add(x[d]);
    x[b] = (x[b] ^ x[c]).rotate_left(12);
    x[a] = x[a].wrapping_add(x[b]);
    x[d] = (x[d] ^ x[a]).rotate_left(8);
    x[c] = x[c].wrapping_add(x[d]);
    x[b] = (x[b] ^ x[c]).rotate_left(7);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn key() -> [u8; 32] {
        let mut key = [0u8; 32];
        for (i, k) in key.iter_mut().enumerate() {
            *k = i as u8;
        }
        key
    }

    #[test]
    fn rc4_matches_the_published_vectors() {
        let run = |key: &[u8], text: &[u8]| {
            let mut data = text.to_vec();
            Arc4::new(key).apply(&mut data);
            hex(&data)
        };
        assert_eq!(run(b"Key", b"Plaintext"), "bbf316e8d940af0ad3");
        assert_eq!(run(b"Wiki", b"pedia"), "1021bf0420");
        assert_eq!(run(b"Secret", b"Attack at dawn"), "45a01f645fc35b383552544b9bf5");
        // A 20-byte key, as SRP's session key is (checked against OpenSSL).
        let key20: Vec<u8> = (0..20).collect();
        assert_eq!(
            run(&key20, &[0u8; 64]),
            "5e9740e23708b69e4ad4509c357605ddfced9d3b5675c6406a64717b98df2a490afd25d834283636abcbcd1ff6729377f988c21e62a2963ab68eb1f43d0d7bd2"
        );
    }

    #[test]
    fn chacha_matches_rfc_8439() {
        // Section 2.4.2: the "sunscreen" text, counter 1.
        let nonce = [0, 0, 0, 0, 0, 0, 0, 0x4a, 0, 0, 0, 0];
        let mut data = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it."
            .to_vec();
        ChaCha::with_narrow_counter(&key(), &nonce, 1).apply(&mut data);
        assert_eq!(
            hex(&data),
            "6e2e359a2568f98041ba0728dd0d6981e97e7aec1d4360c20a27afccfd9fae0bf91b65c5524733ab8f593dabcd62b3571639d624e65152ab8f530c359f0861d807ca0dbf500d6a6156a38e088a22b65e52bc514d16ccf806818ce91ab77937365af90bbf74a35be6b40b8eedf2785e42874d"
        );
    }

    #[test]
    fn both_counter_layouts_match_openssl_and_stream_across_calls() {
        // Keystream (zeros encrypted) computed with OpenSSL.
        let nonce8 = [1, 2, 3, 4, 5, 6, 7, 8];
        let mut wide = vec![0u8; 200];
        let mut cipher = ChaCha::with_wide_counter(&key(), &nonce8, 0);
        // Uneven pieces must give the same stream as one call.
        let (a, rest) = wide.split_at_mut(3);
        cipher.apply(a);
        let (b, c) = rest.split_at_mut(70);
        cipher.apply(b);
        cipher.apply(c);
        assert_eq!(
            hex(&wide),
            "8cea583fc7886a36cbaffaa595edd2e3a0d76956217379cdc6eabcd330936f24cc93ffa78f45908885cfa0eac4a5dd95726a1318f4471646d17af1d6b9b0b6cbefe6a5f8a58ca89c10bfe8d68aec275e958c64511c4d281c1bd534e26ce8a58537100f8d6a6f568f7d19870eda79eeb24e809a7f6b1ef702c7843a7c1167d0ed2fd6dad7326a405bc7ccfc066e4e76449de2a396cade5e2377d700c31291445b764766a2faea38ea47f95dc6c1221355c37af06cb9978c1693fe198a8540b53e7fc07bbe5d88ff1e"
        );
        let iv: Vec<u8> = (0xA0..0xAC).collect();
        let mut narrow = vec![0u8; 130];
        ChaCha::with_narrow_counter(&key(), iv.as_slice().try_into().unwrap(), 0).apply(&mut narrow);
        assert_eq!(
            hex(&narrow),
            "f7baf7e4cc1bfeaea3e5885e99ca209f520adea739997a357f85ab6e14007197598afb967692ece398007de8563b9c10de4228eca19f9510dc4a4954687797330cab785f4de6c2ada00ff314fcfafdfb9d5ed3bf436a60a3b4d8dbb17162c30c6c80168aaec9ff8ac6ccf5bd1d5178464ac44a38090c6b8127540b404c2aa5c8b1fb"
        );
    }

    #[test]
    fn firebird_nonces_choose_the_layout_and_the_key_is_stretched() {
        let session = [7u8; 20];
        let mut stretched = [0u8; 32];
        stretched.copy_from_slice(digest::digest(&digest::SHA256, &session).as_ref());
        let mut from_server = ChaCha::firebird(&session, &[9u8; 8]).unwrap();
        let mut direct = ChaCha::with_wide_counter(&stretched, &[9u8; 8], 0);
        let (mut x, mut y) = ([0u8; 80], [0u8; 80]);
        from_server.apply(&mut x);
        direct.apply(&mut y);
        assert_eq!(x, y);
        // Sixteen bytes: twelve of nonce, then a big-endian counter.
        let mut iv16 = [5u8; 16];
        iv16[12..].copy_from_slice(&2u32.to_be_bytes());
        let mut sixteen = ChaCha::firebird(&session, &iv16).unwrap();
        let mut twelve = ChaCha::with_narrow_counter(&stretched, &[5u8; 12], 2);
        let (mut x, mut y) = ([0u8; 70], [0u8; 70]);
        sixteen.apply(&mut x);
        twelve.apply(&mut y);
        assert_eq!(x, y);
        assert!(ChaCha::firebird(&session, &[0u8; 10]).is_none());
    }

    #[test]
    fn the_wide_counter_carries_into_its_second_word() {
        let mut cipher = ChaCha::with_wide_counter(&key(), &[0; 8], u64::from(u32::MAX));
        let mut block = [0u8; 128];
        cipher.apply(&mut block);
        assert_eq!(cipher.input[12], 1);
        assert_eq!(cipher.input[13], 1);
    }
}
