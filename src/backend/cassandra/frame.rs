//! The CQL protocol's notation: `[int]`, `[string]`, `[bytes]` and friends,
//! all big-endian. Reading never panics: a short or malformed body is an
//! error, since it may come from a server or proxy we do not trust.

use crate::backend::Result;

pub(super) struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Reader { bytes, at: 0 }
    }

    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self
            .at
            .checked_add(n)
            .filter(|end| *end <= self.bytes.len())
            .ok_or("the server sent a truncated CQL message")?;
        let slice = &self.bytes[self.at..end];
        self.at = end;
        Ok(slice)
    }

    pub fn short(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }

    pub fn int(&mut self) -> Result<i32> {
        Ok(i32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    /// A `[string]`: a short length, then UTF-8.
    pub fn string(&mut self) -> Result<String> {
        let len = self.short()? as usize;
        Ok(String::from_utf8_lossy(self.take(len)?).into_owned())
    }

    /// A `[bytes]`: an int length, then the bytes; a negative length is null.
    pub fn bytes(&mut self) -> Result<Option<&'a [u8]>> {
        let len = self.int()?;
        if len < 0 {
            return Ok(None);
        }
        Ok(Some(self.take(len as usize)?))
    }

    pub fn string_list(&mut self) -> Result<Vec<String>> {
        let n = self.short()?;
        (0..n).map(|_| self.string()).collect()
    }

    /// Skip a `[bytes map]` (custom payload), which gridpnt never uses.
    pub fn skip_bytes_map(&mut self) -> Result<()> {
        for _ in 0..self.short()? {
            self.string()?;
            self.bytes()?;
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.at >= self.bytes.len()
    }

    /// How many bytes have been read.
    pub fn position(&self) -> usize {
        self.at
    }
}

pub(super) fn put_short(buf: &mut Vec<u8>, value: u16) {
    buf.extend_from_slice(&value.to_be_bytes());
}

pub(super) fn put_int(buf: &mut Vec<u8>, value: i32) {
    buf.extend_from_slice(&value.to_be_bytes());
}

pub(super) fn put_string(buf: &mut Vec<u8>, text: &str) -> Result<()> {
    let len = u16::try_from(text.len()).map_err(|_| "a CQL string is too long")?;
    put_short(buf, len);
    buf.extend_from_slice(text.as_bytes());
    Ok(())
}

pub(super) fn put_long_string(buf: &mut Vec<u8>, text: &str) -> Result<()> {
    let len = i32::try_from(text.len()).map_err(|_| "the query is too long")?;
    put_int(buf, len);
    buf.extend_from_slice(text.as_bytes());
    Ok(())
}

pub(super) fn put_bytes(buf: &mut Vec<u8>, bytes: &[u8]) -> Result<()> {
    let len = i32::try_from(bytes.len()).map_err(|_| "a CQL value is too long")?;
    put_int(buf, len);
    buf.extend_from_slice(bytes);
    Ok(())
}

pub(super) fn put_string_map(buf: &mut Vec<u8>, entries: &[(&str, &str)]) -> Result<()> {
    put_short(buf, entries.len() as u16);
    for (key, value) in entries {
        put_string(buf, key)?;
        put_string(buf, value)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_past_the_end_is_an_error_not_a_panic() {
        let mut r = Reader::new(&[0, 5, b'a']);
        assert!(r.string().is_err());
        let mut r = Reader::new(&[0xff, 0xff, 0xff, 0xff]);
        assert_eq!(r.bytes().unwrap(), None);
        let mut r = Reader::new(&[0x7f, 0xff, 0xff, 0xff]);
        assert!(r.bytes().is_err());
    }

    #[test]
    fn strings_and_maps_round_trip() {
        let mut buf = Vec::new();
        put_string_map(&mut buf, &[("CQL_VERSION", "3.0.0")]).unwrap();
        let mut r = Reader::new(&buf);
        assert_eq!(r.short().unwrap(), 1);
        assert_eq!(r.string().unwrap(), "CQL_VERSION");
        assert_eq!(r.string().unwrap(), "3.0.0");
        assert!(r.is_empty());
    }
}
