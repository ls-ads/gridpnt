//! XDR, the encoding every Firebird packet uses: big-endian 4-byte
//! integers, and byte strings as a length followed by the bytes, padded
//! with zeros to a multiple of four. (DB-054)
//!
//! Packets carry no length of their own, so a reader must know each
//! packet's layout to find where it ends. Reading never panics: a short or
//! malformed packet is an error, since it may come from a server or a
//! proxy gridpnt does not trust.

use super::status::ServerError;

/// The largest byte string accepted from the server. Firebird's own
/// messages, blob segments and rows are far smaller.
pub const MAX_BYTES: usize = 16 * 1024 * 1024;

/// Why a request failed.
#[derive(Debug)]
pub enum Failure {
    /// The server answered with an error; the connection still works.
    Server(ServerError),
    /// gridpnt refused what the server described (a statement that is not
    /// a plain SELECT); the connection still works.
    Refused(String),
    /// The connection cannot be used again (I/O error, timeout, cancel,
    /// or a reply that could not be read).
    Broken(String),
}

impl Failure {
    pub fn broken(message: impl Into<String>) -> Self {
        Failure::Broken(message.into())
    }

    pub fn message(&self) -> String {
        match self {
            Failure::Server(error) => error.message(),
            Failure::Refused(message) | Failure::Broken(message) => message.clone(),
        }
    }
}

pub type Outcome<T> = std::result::Result<T, Failure>;

/// One packet being built, starting with its operation code.
pub struct Packet(Vec<u8>);

impl Packet {
    pub fn new(op: i32) -> Self {
        let mut packet = Packet(Vec::with_capacity(64));
        packet.int(op);
        packet
    }

    pub fn int(&mut self, value: i32) -> &mut Self {
        self.0.extend_from_slice(&value.to_be_bytes());
        self
    }

    pub fn uint(&mut self, value: u32) -> &mut Self {
        self.0.extend_from_slice(&value.to_be_bytes());
        self
    }

    /// A byte string: its length, the bytes, then zeros to a multiple of four.
    pub fn bytes(&mut self, bytes: &[u8]) -> &mut Self {
        self.0.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        self.0.extend_from_slice(bytes);
        self.0.extend(std::iter::repeat_n(0, padding(bytes.len())));
        self
    }

    /// Eight bytes as they came (a blob id).
    pub fn quad(&mut self, quad: &[u8; 8]) -> &mut Self {
        self.0.extend_from_slice(quad);
        self
    }

    pub fn finish(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.0)
    }
}

/// Zero bytes needed after `len` bytes to reach a multiple of four.
pub fn padding(len: usize) -> usize {
    (4 - len % 4) % 4
}

/// Something XDR can be read from: the connection, or a byte slice.
pub trait Source {
    /// Fill `out` completely.
    fn read_into(&mut self, out: &mut [u8]) -> Outcome<()>;

    fn int(&mut self) -> Outcome<i32> {
        let mut b = [0u8; 4];
        self.read_into(&mut b)?;
        Ok(i32::from_be_bytes(b))
    }

    fn long(&mut self) -> Outcome<i64> {
        let mut b = [0u8; 8];
        self.read_into(&mut b)?;
        Ok(i64::from_be_bytes(b))
    }

    fn array<const N: usize>(&mut self) -> Outcome<[u8; N]> {
        let mut b = [0u8; N];
        self.read_into(&mut b)?;
        Ok(b)
    }

    /// `len` bytes and the padding after them.
    fn opaque(&mut self, len: usize) -> Outcome<Vec<u8>> {
        if len > MAX_BYTES {
            return Err(Failure::broken("Firebird sent a value too large to read"));
        }
        let mut out = vec![0u8; len + padding(len)];
        self.read_into(&mut out)?;
        out.truncate(len);
        Ok(out)
    }

    /// A byte string with its length first.
    fn bytes(&mut self) -> Outcome<Vec<u8>> {
        let mut len = self.int()? as u32;
        // Firebird widens a 16-bit length of 32 KiB or more with its sign
        // bit, so the top half is all ones; the length is the bottom half.
        if len >> 16 == 0xFFFF {
            len &= 0xFFFF;
        }
        self.opaque(len as usize)
    }
}

/// XDR in memory, for replies already read and for tests.
pub struct Slice<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Slice<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Slice { bytes, at: 0 }
    }

    pub fn is_empty(&self) -> bool {
        self.at >= self.bytes.len()
    }
}

impl Source for Slice<'_> {
    fn read_into(&mut self, out: &mut [u8]) -> Outcome<()> {
        let end = self
            .at
            .checked_add(out.len())
            .filter(|end| *end <= self.bytes.len())
            .ok_or_else(|| Failure::broken("Firebird sent a truncated reply"))?;
        out.copy_from_slice(&self.bytes[self.at..end]);
        self.at = end;
        Ok(())
    }
}

/// An integer in Firebird's parameter and information blocks: one to
/// eight bytes, lowest first, signed.
pub fn vax_integer(bytes: &[u8]) -> i64 {
    if bytes.is_empty() || bytes.len() > 8 {
        return 0;
    }
    let mut value: i64 = 0;
    for (shift, &b) in bytes.iter().enumerate() {
        value |= i64::from(b) << (8 * shift);
    }
    // Extend the sign of the top byte.
    let unused = 64 - 8 * bytes.len() as u32;
    (value << unused) >> unused
}

/// A `tag, length, value` item of a parameter block; values are at most
/// 255 bytes.
pub fn put_item(out: &mut Vec<u8>, tag: u8, value: &[u8]) -> std::result::Result<(), String> {
    let len = u8::try_from(value.len()).map_err(|_| "a Firebird login value is longer than 255 bytes".to_string())?;
    out.push(tag);
    out.push(len);
    out.extend_from_slice(value);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_are_padded_to_four_bytes() {
        let packet = Packet::new(9).bytes(b"abcde").int(-1).finish();
        assert_eq!(
            packet,
            [
                0, 0, 0, 9, 0, 0, 0, 5, b'a', b'b', b'c', b'd', b'e', 0, 0, 0, 255, 255, 255, 255
            ]
        );
        let mut r = Slice::new(&packet[4..]);
        assert_eq!(r.bytes().unwrap(), b"abcde");
        assert_eq!(r.int().unwrap(), -1);
        assert!(r.is_empty());
        assert_eq!(Packet::new(1).bytes(b"").finish().len(), 8);
    }

    #[test]
    fn reading_past_the_end_is_an_error_not_a_panic() {
        assert!(Slice::new(&[0, 0, 0, 9, b'a']).bytes().is_err());
        assert!(Slice::new(&[0, 0]).int().is_err());
        // A length near the top of the range is refused before allocating.
        assert!(Slice::new(&[0x7f, 0xff, 0xff, 0xff]).bytes().is_err());
    }

    #[test]
    fn a_sign_extended_short_length_is_read_as_its_low_half() {
        let mut packet = vec![0xFF, 0xFF, 0x80, 0x00];
        packet.extend(vec![b'x'; 0x8000]);
        assert_eq!(Slice::new(&packet).bytes().unwrap().len(), 0x8000);
    }

    #[test]
    fn little_endian_items_extend_their_sign() {
        assert_eq!(vax_integer(&[1]), 1);
        assert_eq!(vax_integer(&[0xff]), -1);
        assert_eq!(vax_integer(&[0x34, 0x12]), 0x1234);
        assert_eq!(vax_integer(&[0xfe, 0xff, 0xff, 0xff]), -2);
        assert_eq!(vax_integer(&[]), 0);
        let mut block = Vec::new();
        put_item(&mut block, 48, b"UTF8").unwrap();
        assert_eq!(block, [48, 4, b'U', b'T', b'F', b'8']);
        assert!(put_item(&mut block, 28, &[b'u'; 256]).is_err());
    }
}
