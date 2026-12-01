//! The sheet names of an `.xlsx` workbook. DuckDB's `excel` extension reads
//! a sheet it is told the name of, but cannot list them, so gridpnt reads
//! `xl/workbook.xml` from the workbook's ZIP archive itself. A small DEFLATE
//! decoder (RFC 1951, after zlib's `puff`) keeps this free of new crates.
//! Every size is bounded, so a crafted workbook cannot exhaust memory.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::backend::Result;

/// The most a workbook's sheet list may take, packed or unpacked.
const ENTRY_LIMIT: usize = 8 * 1024 * 1024;
/// The most the archive's central directory may take.
const DIRECTORY_LIMIT: usize = 16 * 1024 * 1024;

/// The workbook's sheet names, in workbook order.
pub fn sheet_names(path: &Path) -> Result<Vec<String>> {
    let xml = read_entry(path, "xl/workbook.xml")?;
    let xml = String::from_utf8(xml).map_err(|_| "the workbook's sheet list is not UTF-8")?;
    let names = parse_sheet_names(&xml);
    if names.is_empty() {
        return Err("the workbook lists no sheets".into());
    }
    Ok(names)
}

fn u16_at(bytes: &[u8], at: usize) -> Result<usize> {
    bytes
        .get(at..at + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]) as usize)
        .ok_or_else(|| "the workbook's ZIP archive is cut short".into())
}

fn u32_at(bytes: &[u8], at: usize) -> Result<usize> {
    bytes
        .get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
        .ok_or_else(|| "the workbook's ZIP archive is cut short".into())
}

fn read_at(file: &mut File, at: usize, len: usize) -> Result<Vec<u8>> {
    let mut bytes = vec![0; len];
    file.seek(SeekFrom::Start(at as u64))
        .and_then(|_| file.read_exact(&mut bytes))
        .map_err(|e| format!("cannot read the workbook: {e}"))?;
    Ok(bytes)
}

/// The unpacked bytes of the archive member `name`.
fn read_entry(path: &Path, name: &str) -> Result<Vec<u8>> {
    let mut file = File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let len = file.metadata().map_err(|e| e.to_string())?.len() as usize;
    // The end-of-directory record is the last 22 bytes, before a comment of
    // up to 64 KiB.
    let tail_len = len.min(22 + 65_535);
    let tail = read_at(&mut file, len - tail_len, tail_len)?;
    let end = (0..tail.len().saturating_sub(21))
        .rev()
        .find(|&i| tail[i..i + 4] == [0x50, 0x4b, 0x05, 0x06])
        .ok_or("not a ZIP archive")?;
    let entries = u16_at(&tail, end + 10)?;
    let directory_len = u32_at(&tail, end + 12)?;
    let directory_at = u32_at(&tail, end + 16)?;
    if entries == 0xffff || directory_len == 0xffff_ffff || directory_at == 0xffff_ffff {
        return Err("ZIP64 workbooks are not read".into());
    }
    if directory_len > DIRECTORY_LIMIT || directory_at + directory_len > len {
        return Err("the workbook's ZIP directory is too large".into());
    }
    let directory = read_at(&mut file, directory_at, directory_len)?;
    let mut at = 0;
    for _ in 0..entries {
        if u32_at(&directory, at)? != 0x0201_4b50 {
            return Err("the workbook's ZIP directory is damaged".into());
        }
        let method = u16_at(&directory, at + 10)?;
        let packed = u32_at(&directory, at + 20)?;
        let unpacked = u32_at(&directory, at + 24)?;
        let name_len = u16_at(&directory, at + 28)?;
        let skip = u16_at(&directory, at + 30)? + u16_at(&directory, at + 32)?;
        let header_at = u32_at(&directory, at + 42)?;
        let member = directory
            .get(at + 46..at + 46 + name_len)
            .ok_or("the workbook's ZIP directory is cut short")?;
        at += 46 + name_len + skip;
        if member != name.as_bytes() {
            continue;
        }
        if packed > ENTRY_LIMIT || unpacked > ENTRY_LIMIT {
            return Err(format!("{name} is too large"));
        }
        let header = read_at(&mut file, header_at, 30)?;
        if u32_at(&header, 0)? != 0x0403_4b50 {
            return Err("the workbook's ZIP archive is damaged".into());
        }
        let data_at = header_at + 30 + u16_at(&header, 26)? + u16_at(&header, 28)?;
        let data = read_at(&mut file, data_at, packed)?;
        return match method {
            0 => Ok(data),
            8 => inflate(&data, unpacked),
            other => Err(format!(
                "{name} is packed with method {other}, which gridpnt does not read"
            )),
        };
    }
    Err(format!("the workbook has no {name}"))
}

/// The `name` of each `<sheet>` element (any namespace prefix), unescaped.
fn parse_sheet_names(xml: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = xml;
    while let Some(open) = rest.find('<') {
        rest = &rest[open + 1..];
        let end = rest.find('>').unwrap_or(rest.len());
        let tag = &rest[..end];
        let element = tag.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
        let local = element.rsplit(':').next().unwrap_or(element);
        if local == "sheet"
            && let Some(name) = attribute(tag, "name")
        {
            names.push(unescape(name));
        }
        rest = &rest[end..];
    }
    names
}

/// The raw value of attribute `key` in a start tag's text.
fn attribute<'a>(tag: &'a str, key: &str) -> Option<&'a str> {
    let mut rest = tag;
    while let Some(at) = rest.find(key) {
        let before = rest[..at].chars().last();
        let after = rest[at + key.len()..].trim_start();
        rest = &rest[at + key.len()..];
        if !before.is_some_and(char::is_whitespace) {
            continue;
        }
        let Some(value) = after.strip_prefix('=') else { continue };
        let value = value.trim_start();
        let quote = value.chars().next()?;
        if quote != '"' && quote != '\'' {
            continue;
        }
        return value[1..].split(quote).next();
    }
    None
}

fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let Some(semi) = rest.find(';') else { break };
        let entity = &rest[1..semi];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => entity
                .strip_prefix("#x")
                .map(|hex| u32::from_str_radix(hex, 16))
                .or_else(|| entity.strip_prefix('#').map(str::parse))
                .and_then(|n| n.ok())
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

// ---------------------------------------------------------------------------
// DEFLATE (RFC 1951)
// ---------------------------------------------------------------------------

/// Reads bits from the least significant end of each byte first.
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    held: u32,
    count: u32,
}

impl Bits<'_> {
    fn take(&mut self, n: u32) -> Result<u32> {
        while self.count < n {
            let byte = *self.data.get(self.at).ok_or("the packed sheet list is cut short")?;
            self.at += 1;
            self.held |= u32::from(byte) << self.count;
            self.count += 8;
        }
        let value = self.held & ((1u32 << n) - 1);
        self.held >>= n;
        self.count -= n;
        Ok(value)
    }

    /// Drop the bits left in the current byte.
    fn align(&mut self) {
        self.held = 0;
        self.count = 0;
    }
}

/// A canonical Huffman code: how many codes of each length, and the symbols
/// in code order.
struct Huffman {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Result<Self> {
        let mut counts = [0u16; 16];
        for &len in lengths {
            counts[len as usize] += 1;
        }
        let mut left: i32 = 1;
        for &count in &counts[1..] {
            left = (left << 1) - i32::from(count);
            if left < 0 {
                return Err("the packed sheet list has an invalid code".into());
            }
        }
        let mut offsets = [0u16; 16];
        for len in 1..15 {
            offsets[len + 1] = offsets[len] + counts[len];
        }
        let mut symbols = vec![0; lengths.len()];
        for (symbol, &len) in lengths.iter().enumerate() {
            if len != 0 {
                symbols[offsets[len as usize] as usize] = symbol as u16;
                offsets[len as usize] += 1;
            }
        }
        Ok(Huffman { counts, symbols })
    }

    fn decode(&self, bits: &mut Bits) -> Result<u16> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..16 {
            code |= bits.take(1)? as i32;
            let count = i32::from(self.counts[len]);
            if code - count < first {
                return Ok(self.symbols[(index + code - first) as usize]);
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err("the packed sheet list has an invalid code".into())
    }
}

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258,
];
const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DISTANCE_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145,
    8193, 12289, 16385, 24577,
];
const DISTANCE_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13,
];
/// The order code-length code lengths come in a dynamic block.
const CODE_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

/// Unpack a raw DEFLATE stream that should unpack to `expected` bytes.
fn inflate(data: &[u8], expected: usize) -> Result<Vec<u8>> {
    let mut bits = Bits {
        data,
        at: 0,
        held: 0,
        count: 0,
    };
    let mut out = Vec::with_capacity(expected.min(ENTRY_LIMIT));
    loop {
        let last = bits.take(1)? == 1;
        match bits.take(2)? {
            0 => {
                bits.align();
                let header = bits
                    .data
                    .get(bits.at..bits.at + 4)
                    .ok_or("the packed sheet list is cut short")?;
                let len = usize::from(u16::from_le_bytes([header[0], header[1]]));
                if len != usize::from(!u16::from_le_bytes([header[2], header[3]])) {
                    return Err("the packed sheet list has a damaged block".into());
                }
                bits.at += 4;
                let stored = bits
                    .data
                    .get(bits.at..bits.at + len)
                    .ok_or("the packed sheet list is cut short")?;
                out.extend_from_slice(stored);
                bits.at += len;
            }
            1 => {
                let mut lengths = [8u8; 288];
                lengths[144..256].fill(9);
                lengths[256..280].fill(7);
                let lengths_code = Huffman::new(&lengths)?;
                let distance_code = Huffman::new(&[5u8; 30])?;
                codes(&mut bits, &mut out, &lengths_code, &distance_code)?;
            }
            2 => {
                let literals = bits.take(5)? as usize + 257;
                let distances = bits.take(5)? as usize + 1;
                let code_lengths = bits.take(4)? as usize + 4;
                let mut order = [0u8; 19];
                for &slot in &CODE_ORDER[..code_lengths] {
                    order[slot] = bits.take(3)? as u8;
                }
                let lengths_of_lengths = Huffman::new(&order)?;
                let mut lengths = vec![0u8; literals + distances];
                let mut i = 0;
                while i < lengths.len() {
                    let symbol = lengths_of_lengths.decode(&mut bits)?;
                    let (value, repeat) = match symbol {
                        0..=15 => (symbol as u8, 1),
                        16 => {
                            let previous = *lengths[..i].last().ok_or("the packed sheet list repeats nothing")?;
                            (previous, 3 + bits.take(2)? as usize)
                        }
                        17 => (0, 3 + bits.take(3)? as usize),
                        _ => (0, 11 + bits.take(7)? as usize),
                    };
                    if i + repeat > lengths.len() {
                        return Err("the packed sheet list has too many code lengths".into());
                    }
                    lengths[i..i + repeat].fill(value);
                    i += repeat;
                }
                let lengths_code = Huffman::new(&lengths[..literals])?;
                let distance_code = Huffman::new(&lengths[literals..])?;
                codes(&mut bits, &mut out, &lengths_code, &distance_code)?;
            }
            _ => return Err("the packed sheet list has an invalid block".into()),
        }
        if out.len() > expected.clamp(1, ENTRY_LIMIT) {
            return Err("the packed sheet list unpacks to more than its stated size".into());
        }
        if last {
            break;
        }
    }
    if out.len() != expected {
        return Err("the packed sheet list unpacks to the wrong size".into());
    }
    Ok(out)
}

/// One block's literals and back-references, up to its end code.
fn codes(bits: &mut Bits, out: &mut Vec<u8>, lengths: &Huffman, distances: &Huffman) -> Result<()> {
    loop {
        let symbol = lengths.decode(bits)? as usize;
        match symbol {
            0..=255 => out.push(symbol as u8),
            256 => return Ok(()),
            257..=285 => {
                let i = symbol - 257;
                let len = usize::from(LENGTH_BASE[i]) + bits.take(u32::from(LENGTH_EXTRA[i]))? as usize;
                let d = distances.decode(bits)? as usize;
                if d >= 30 {
                    return Err("the packed sheet list has an invalid distance".into());
                }
                let distance = usize::from(DISTANCE_BASE[d]) + bits.take(u32::from(DISTANCE_EXTRA[d]))? as usize;
                if distance > out.len() {
                    return Err("the packed sheet list refers back too far".into());
                }
                if out.len() + len > ENTRY_LIMIT {
                    return Err("the packed sheet list is too large".into());
                }
                let start = out.len() - distance;
                for k in 0..len {
                    out.push(out[start + k]);
                }
            }
            _ => return Err("the packed sheet list has an invalid code".into()),
        }
        if out.len() > ENTRY_LIMIT {
            return Err("the packed sheet list is too large".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    // Reference streams from Python's zlib (raw DEFLATE, wbits = -15).
    const DYNAMIC: &str = "75d4314ec3501444d1ad44de009919db8951429f9a15202512145004f62f12aa6b31e99ebeeeaf8ede3b7cbf5f2e3f9bafb7cfcb7178bdcf1a367f6fa7f371b8cdd7e78fdb703d9d353cbd1cfed5466dd4ae755007756a3da21e518fb59e504fa8a75acfa867d473ad77a877a877b5dea3dea3ded77a41bda05e6aad2d79b6f4d9f60f2bcf156817154945537554515564557715614559755ad156c455d71579455f75605158245637169145657566d15984569736a54d69776953da94f683dd5d2def6a7bbbb4296d4abb4b9bd2a6b4bbb4296d4abb4b9bd2a6b4bbb4296d4abb4b9bd2a6b4bbb4296d4abb4b87d2a174ba74281d4aa74b87d2a1741e1cead5a55e9dea2e1d4a87d2e9d2a174289d2e1d4a87d2e9d2a174289d2e1d4a87d2e9d2a174289dbbf42f";

    #[test]
    fn deflate_streams_of_every_block_kind_unpack() {
        // Stored.
        let stored = [1, 7, 0, 248, 255, 103, 114, 105, 100, 112, 110, 116];
        assert_eq!(inflate(&stored, 7).unwrap(), b"gridpnt");
        // Fixed Huffman codes with back-references.
        let fixed = [75, 76, 196, 7, 146, 20, 50, 82, 115, 114, 242, 145, 73, 0];
        assert_eq!(
            inflate(&fixed, 49).unwrap(),
            b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaab hello hello hello"
        );
        // Dynamic Huffman codes.
        let expected: Vec<u8> = (1..40)
            .flat_map(|i| format!("<sheet name=\"Sheet{i}\" sheetId=\"{i}\" r:id=\"rId{i}\"/>").into_bytes())
            .collect();
        assert_eq!(inflate(&hex(DYNAMIC), expected.len()).unwrap(), expected);
        // Several blocks: two stored, then a final fixed one.
        let blocks = hex("000300fcff616263000000ffffaba8acaa002300");
        assert_eq!(inflate(&blocks, 12).unwrap(), b"abcxyzxyzxyz");
    }

    #[test]
    fn damaged_or_oversized_streams_are_refused() {
        let fixed = [75, 76, 196, 7, 146, 20, 50, 82, 115, 114, 242, 145, 73, 0];
        assert!(inflate(&fixed[..6], 49).is_err(), "cut short");
        assert!(inflate(&fixed, 10).is_err(), "more than stated");
        assert!(inflate(&[7], 1).is_err(), "block type 3");
        // A back-reference before the start of the output.
        assert!(inflate(&[0x63, 0x00, 0x02, 0x00], 3).is_err());
        let stored = [1, 7, 0, 0, 0, 103];
        assert!(inflate(&stored, 7).is_err(), "LEN and NLEN disagree");
    }

    #[test]
    fn sheet_names_come_from_sheet_elements_with_any_prefix() {
        let xml = r#"<?xml version="1.0"?><workbook xmlns:x="m"><x:sheets>
            <x:sheet name="People" sheetId="1" r:id="rId1"/>
            <sheet sheetId="2" name='Odd sheet&apos;s &amp; &#x41;' state="hidden"/>
            <sheetView/><definedName name="NotASheet"/></x:sheets></workbook>"#;
        assert_eq!(parse_sheet_names(xml), ["People", "Odd sheet's & A"]);
        assert_eq!(unescape("a &unknown; b"), "a &unknown; b");
    }

    #[test]
    fn a_stored_workbook_archive_is_read() {
        // A two-member ZIP archive, both stored, written by hand.
        fn member(name: &str, data: &[u8], offset: u32) -> (Vec<u8>, Vec<u8>) {
            let mut local = vec![0x50, 0x4b, 0x03, 0x04, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            local.extend((data.len() as u32).to_le_bytes());
            local.extend((data.len() as u32).to_le_bytes());
            local.extend((name.len() as u16).to_le_bytes());
            local.extend([0, 0]);
            local.extend(name.as_bytes());
            local.extend(data);
            let mut central = vec![0x50, 0x4b, 0x01, 0x02, 20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            central.extend((data.len() as u32).to_le_bytes());
            central.extend((data.len() as u32).to_le_bytes());
            central.extend((name.len() as u16).to_le_bytes());
            central.extend([0; 12]);
            central.extend(offset.to_le_bytes());
            central.extend(name.as_bytes());
            (local, central)
        }
        let workbook = br#"<workbook><sheets><sheet name="One"/><sheet name="Two"/></sheets></workbook>"#;
        let (first, first_entry) = member("[Content_Types].xml", b"<Types/>", 0);
        let (second, second_entry) = member("xl/workbook.xml", workbook, first.len() as u32);
        let mut archive = [first, second].concat();
        let directory_at = archive.len() as u32;
        let directory = [first_entry, second_entry].concat();
        archive.extend(&directory);
        archive.extend([0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 2, 0, 2, 0]);
        archive.extend((directory.len() as u32).to_le_bytes());
        archive.extend(directory_at.to_le_bytes());
        archive.extend([0, 0]);
        let dir = std::env::temp_dir().join(format!("gridpnt-xlsx-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("book.xlsx");
        std::fs::write(&path, &archive).unwrap();
        assert_eq!(sheet_names(&path).unwrap(), ["One", "Two"]);
        std::fs::write(&path, b"not a zip").unwrap();
        assert!(sheet_names(&path).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
