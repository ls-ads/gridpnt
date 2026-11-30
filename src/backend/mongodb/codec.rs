//! BSON lengths include their own prefix. A separate bounded reader for each
//! container prevents a bad inner length from consuming the following element.

use super::bson::{Bson, Document};
use crate::backend::Result;
use std::collections::HashSet;

pub(super) const MAX_MESSAGE: usize = 48_000_000;
pub(crate) const MAX_DEPTH: usize = 64;
const INVALID: &str = "invalid MongoDB BSON";
const MAX_ELEMENTS: usize = 500_000;

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (value, rest) = self.0.split_at_checked(n).ok_or(INVALID)?;
        self.0 = rest;
        Ok(value)
    }
    fn bytes<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.take(N)?.try_into().map_err(|_| INVALID.into())
    }
    fn byte(&mut self) -> Result<u8> {
        Ok(self.bytes::<1>()?[0])
    }
    fn int(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.bytes()?))
    }
    fn len(&mut self) -> Result<usize> {
        usize::try_from(self.int()?).map_err(|_| INVALID.into())
    }
    fn cstring(&mut self) -> Result<&'a str> {
        let end = self.0.iter().position(|b| *b == 0).ok_or(INVALID)?;
        let text = std::str::from_utf8(self.take(end)?).map_err(|_| INVALID)?;
        self.take(1)?;
        Ok(text)
    }
    fn string(&mut self) -> Result<String> {
        let n = self.len()?;
        let bytes = self.take(n)?.strip_suffix(&[0]).ok_or(INVALID)?;
        std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| INVALID.into())
    }
    fn container(&mut self) -> Result<Reader<'a>> {
        let length = self.len()?.checked_sub(4).ok_or(INVALID)?;
        Ok(Reader(self.take(length)?))
    }

    fn document(&mut self, depth: usize, budget: &mut usize, array: bool) -> Result<Document> {
        if depth > MAX_DEPTH {
            return Err("MongoDB BSON nesting limit exceeded".into());
        }
        let mut sub = self.container()?;
        let mut fields = Vec::new();
        let mut seen = HashSet::new();
        loop {
            let tag = sub.byte()?;
            if tag == 0 {
                break;
            }
            *budget = budget.checked_sub(1).ok_or("MongoDB BSON element limit exceeded")?;
            let name = sub.cstring()?;
            if (array && name != fields.len().to_string()) || (!array && !seen.insert(name)) {
                return Err(INVALID.into());
            }
            let value = sub.value(tag, depth + 1, budget)?;
            fields.push((name.to_owned(), value));
        }
        if !sub.0.is_empty() {
            return Err(INVALID.into());
        }
        Ok(Document(fields))
    }

    fn value(&mut self, tag: u8, depth: usize, budget: &mut usize) -> Result<Bson> {
        Ok(match tag {
            1 => Bson::Double(f64::from_le_bytes(self.bytes()?)),
            2 => Bson::String(self.string()?),
            3 => Bson::Doc(self.document(depth, budget, false)?),
            4 => Bson::Array(
                self.document(depth, budget, true)?
                    .0
                    .into_iter()
                    .map(|(_, v)| v)
                    .collect(),
            ),
            5 => {
                let length = self.len()?;
                let subtype = self.byte()?;
                let mut data = Reader(self.take(length)?);
                if subtype == 2 && data.len()? != data.0.len() {
                    return Err(INVALID.into());
                }
                if subtype == 4 && data.0.len() != 16 {
                    return Err(INVALID.into());
                }
                Bson::Binary(subtype, data.0.to_vec())
            }
            6 => Bson::Undefined,
            7 => Bson::ObjectId(self.bytes()?),
            8 => Bson::Bool(match self.byte()? {
                0 => false,
                1 => true,
                _ => return Err(INVALID.into()),
            }),
            9 => Bson::Date(i64::from_le_bytes(self.bytes()?)),
            10 => Bson::Null,
            11 => Bson::Regex(self.cstring()?.into(), self.cstring()?.into()),
            12 => Bson::DbPointer(self.string()?, self.bytes()?),
            13 => Bson::Code(self.string()?),
            14 => Bson::Symbol(self.string()?),
            15 => {
                let mut scope = self.container()?;
                let value = Bson::CodeScope(scope.string()?, scope.document(depth, budget, false)?);
                if !scope.0.is_empty() {
                    return Err(INVALID.into());
                }
                value
            }
            16 => Bson::Int(self.int()?),
            17 => Bson::Timestamp {
                increment: u32::from_le_bytes(self.bytes()?),
                time: u32::from_le_bytes(self.bytes()?),
            },
            18 => Bson::Long(i64::from_le_bytes(self.bytes()?)),
            19 => Bson::Decimal(u128::from_le_bytes(self.bytes()?)),
            127 => Bson::Max,
            255 => Bson::Min,
            _ => return Err(INVALID.into()),
        })
    }
}

pub(super) fn decode(bytes: &[u8]) -> Result<Document> {
    if bytes.len() > MAX_MESSAGE {
        return Err(INVALID.into());
    }
    let mut reader = Reader(bytes);
    let mut budget = MAX_ELEMENTS;
    let doc = reader.document(0, &mut budget, false)?;
    if !reader.0.is_empty() {
        return Err(INVALID.into());
    }
    Ok(doc)
}

fn length(n: usize) -> Result<[u8; 4]> {
    if n > MAX_MESSAGE {
        return Err("MongoDB message too large".into());
    }
    Ok((n as i32).to_le_bytes())
}
fn cstring(out: &mut Vec<u8>, text: &str) -> Result<()> {
    if text.contains('\0') {
        return Err(INVALID.into());
    }
    out.extend_from_slice(text.as_bytes());
    out.push(0);
    Ok(())
}
fn string(out: &mut Vec<u8>, text: &str) -> Result<()> {
    out.extend(length(text.len() + 1)?);
    out.extend_from_slice(text.as_bytes());
    out.push(0);
    Ok(())
}
fn finish(out: &mut [u8], start: usize) -> Result<()> {
    let len = length(out.len() - start)?;
    out[start..start + 4].copy_from_slice(&len);
    Ok(())
}

pub(super) fn encode(doc: &Document) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    write_doc(&mut out, doc, 0)?;
    Ok(out)
}
fn write_doc(out: &mut Vec<u8>, doc: &Document, depth: usize) -> Result<()> {
    let start = out.len();
    out.extend([0; 4]);
    for (name, val) in &doc.0 {
        element(out, name, val, depth)?;
    }
    out.push(0);
    finish(out, start)
}

fn element(out: &mut Vec<u8>, key: &str, val: &Bson, depth: usize) -> Result<()> {
    if depth > MAX_DEPTH || out.len() > MAX_MESSAGE {
        return Err(INVALID.into());
    }
    let tag = out.len();
    out.push(0);
    cstring(out, key)?;
    out[tag] = match val {
        Bson::Double(v) => {
            out.extend(v.to_le_bytes());
            1
        }
        Bson::String(v) => {
            string(out, v)?;
            2
        }
        Bson::Doc(v) => {
            write_doc(out, v, depth + 1)?;
            3
        }
        Bson::Array(v) => {
            let start = out.len();
            out.extend([0; 4]);
            for (i, v) in v.iter().enumerate() {
                element(out, &i.to_string(), v, depth + 1)?;
            }
            out.push(0);
            finish(out, start)?;
            4
        }
        Bson::Binary(subtype, data) => {
            let old = *subtype == 2;
            out.extend(length(data.len() + if old { 4 } else { 0 })?);
            out.push(*subtype);
            if old {
                out.extend(length(data.len())?);
            }
            out.extend_from_slice(data);
            5
        }
        Bson::Undefined => 6,
        Bson::ObjectId(v) => {
            out.extend(v);
            7
        }
        Bson::Bool(v) => {
            out.push(u8::from(*v));
            8
        }
        Bson::Date(v) => {
            out.extend(v.to_le_bytes());
            9
        }
        Bson::Null => 10,
        Bson::Regex(p, f) => {
            cstring(out, p)?;
            cstring(out, f)?;
            11
        }
        Bson::DbPointer(ns, id) => {
            string(out, ns)?;
            out.extend(id);
            12
        }
        Bson::Code(v) => {
            string(out, v)?;
            13
        }
        Bson::Symbol(v) => {
            string(out, v)?;
            14
        }
        Bson::CodeScope(v, d) => {
            let start = out.len();
            out.extend([0; 4]);
            string(out, v)?;
            write_doc(out, d, depth + 1)?;
            finish(out, start)?;
            15
        }
        Bson::Int(v) => {
            out.extend(v.to_le_bytes());
            16
        }
        Bson::Timestamp { time, increment } => {
            out.extend(increment.to_le_bytes());
            out.extend(time.to_le_bytes());
            17
        }
        Bson::Long(v) => {
            out.extend(v.to_le_bytes());
            18
        }
        Bson::Decimal(v) => {
            out.extend(v.to_le_bytes());
            19
        }
        Bson::Max => 127,
        Bson::Min => 255,
    };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::mongodb::bson::doc;

    #[test]
    fn every_bson_tag_round_trips_and_rejects_a_short_body() {
        let vals = [
            Bson::Double(-3.5),
            Bson::from("utf8 \0é"),
            Bson::Doc(doc!("b" => 2,"a" => 1)),
            Bson::Array(vec![Bson::Null, 2.into()]),
            Bson::Undefined,
            Bson::ObjectId([0xab; 12]),
            Bson::Bool(true),
            Bson::Date(i64::MIN),
            Bson::Null,
            Bson::Regex("a".into(), "im".into()),
            Bson::DbPointer("d.c".into(), [99; 12]),
            Bson::Code("void 0".into()),
            Bson::Symbol("s".into()),
            Bson::CodeScope("x".into(), doc!("x" => 1)),
            Bson::Int(i32::MIN),
            Bson::Timestamp {
                time: u32::MAX,
                increment: 42,
            },
            Bson::Long(i64::MAX),
            Bson::Decimal(0x30400000000000000000000000000001),
            Bson::Min,
            Bson::Max,
        ];
        for val in vals
            .into_iter()
            .chain((0..=255).map(|k| Bson::Binary(k, vec![19; if k == 4 { 16 } else { 3 }])))
        {
            let doc = doc!("v" => val);
            let bytes = encode(&doc).unwrap();
            assert_eq!(decode(&bytes).unwrap(), doc);
            for i in 0..bytes.len() {
                assert!(decode(&bytes[..i]).is_err());
            }
        }
    }

    #[test]
    fn malformed_elements_fail_inside_their_own_container() {
        let frame = |tag, body: &[u8]| {
            let mut v = ((8 + body.len()) as i32).to_le_bytes().to_vec();
            v.extend([tag, b'v', 0]);
            v.extend(body);
            v.push(0);
            v
        };
        for (tag, body) in [
            (2, &[0, 0, 0, 0][..]),
            (2, &[2, 0, 0, 0, 0xff, 0]),
            (8, &[3]),
            (3, &[6, 0, 0, 0, 0, 0]),
            (3, &[255; 4]),
            (5, &[4, 0, 0, 0, 2, 12, 0, 0, 0]),
            (5, &[1, 0, 0, 0, 4, 0]),
            (11, b"no terminator"),
            (15, &[4, 0, 0, 0]),
            (0x22, &[]),
        ] {
            assert!(decode(&frame(tag, body)).is_err());
        }
        let v = encode(&doc!("x" => 1,"x" => 2)).unwrap();
        assert!(decode(&v).is_err());
        let invalid_array = encode(&doc!("1" => 2)).unwrap();
        assert!(decode(&frame(4, &invalid_array)).is_err());
        let mut inner = encode(&doc!()).unwrap();
        for _ in 0..MAX_DEPTH + 2 {
            inner = frame(3, &inner);
        }
        assert!(decode(&inner).is_err());
    }
}
