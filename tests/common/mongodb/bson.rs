//! Independent encodings for the subset of BSON used by the mock server.
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;
use std::io::{self, Read};

pub(super) fn encode(doc: &Json) -> Vec<u8> {
    pack(&mut doc.as_object().unwrap().iter().map(|(k, v)| (k.clone(), v)))
}
fn pack(fields: &mut dyn Iterator<Item = (String, &Json)>) -> Vec<u8> {
    let mut out = vec![0; 4];
    for (key, v) in fields {
        let (tag, body) = match v {
            Json::Null => (10, vec![]),
            Json::Bool(b) => (8, vec![u8::from(*b)]),
            Json::String(s) => {
                let mut b = ((s.len() + 1) as i32).to_le_bytes().to_vec();
                b.extend(s.bytes());
                b.push(0);
                (2, b)
            }
            Json::Number(n) => match n.as_i64() {
                Some(i) if i32::try_from(i).is_ok() => (16, (i as i32).to_le_bytes().to_vec()),
                Some(i) => (18, i.to_le_bytes().to_vec()),
                None => (1, n.as_f64().unwrap().to_le_bytes().to_vec()),
            },
            Json::Array(a) => (4, pack(&mut a.iter().enumerate().map(|(i, v)| (i.to_string(), v)))),
            Json::Object(o) if o.contains_key("$bin") => {
                let bytes = o["$bin"].as_array().unwrap();
                let mut b = (bytes.len() as i32).to_le_bytes().to_vec();
                b.push(0);
                b.extend(bytes.iter().map(|v| v.as_u64().unwrap() as u8));
                (5, b)
            }
            Json::Object(o) if o.contains_key("$long") => (18, o["$long"].as_i64().unwrap().to_le_bytes().to_vec()),
            Json::Object(_) => (3, encode(v)),
        };
        out.push(tag);
        out.extend(key.bytes());
        out.push(0);
        out.extend(body);
    }
    out.push(0);
    let length = (out.len() as i32).to_le_bytes();
    out[..4].copy_from_slice(&length);
    out
}

fn bytes<const N: usize>(s: &mut &[u8]) -> io::Result<[u8; N]> {
    let mut v = [0; N];
    s.read_exact(&mut v)?;
    Ok(v)
}
fn take<'a>(s: &mut &'a [u8], size: usize) -> io::Result<&'a [u8]> {
    let (v, rest) = s.split_at_checked(size).ok_or(io::ErrorKind::InvalidData)?;
    *s = rest;
    Ok(v)
}
fn name(s: &mut &[u8]) -> io::Result<String> {
    let n = s.iter().position(|b| *b == 0).ok_or(io::ErrorKind::InvalidData)?;
    let v = String::from_utf8_lossy(take(s, n)?).into_owned();
    take(s, 1)?;
    Ok(v)
}
pub(super) fn decode(mut data: &[u8]) -> io::Result<(String, Json)> {
    let fields = document(&mut data, 0)?;
    Ok((
        fields.first().map(|(k, _)| k.clone()).unwrap_or_default(),
        json!(fields.into_iter().collect::<BTreeMap<_, _>>()),
    ))
}
fn document(data: &mut &[u8], depth: usize) -> io::Result<Vec<(String, Json)>> {
    if depth > 70 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let len = i32::from_le_bytes(bytes(data)?);
    let mut s = take(data, len.checked_sub(4).ok_or(io::ErrorKind::InvalidData)? as usize)?;
    let mut fields = vec![];
    loop {
        let [tag] = bytes(&mut s)?;
        if tag == 0 {
            break;
        }
        let k = name(&mut s)?;
        let v = match tag {
            1 => json!(f64::from_le_bytes(bytes(&mut s)?)),
            2 => {
                let n = i32::from_le_bytes(bytes(&mut s)?) as usize;
                let text = take(&mut s, n)?.strip_suffix(&[0]).ok_or(io::ErrorKind::InvalidData)?;
                json!(String::from_utf8_lossy(text))
            }
            3 => json!(document(&mut s, depth + 1)?.into_iter().collect::<BTreeMap<_, _>>()),
            4 => Json::Array(document(&mut s, depth + 1)?.into_iter().map(|(_, v)| v).collect()),
            5 => {
                let n = i32::from_le_bytes(bytes(&mut s)?) as usize;
                let [_] = bytes(&mut s)?;
                json!({"$bin":take(&mut s,n)?})
            }
            7 => json!({"$oid":bytes::<12>(&mut s)?}),
            8 => json!(bytes::<1>(&mut s)?[0] != 0),
            9 => json!({"$date":i64::from_le_bytes(bytes(&mut s)?)}),
            10 => Json::Null,
            11 => json!({"$regex":name(&mut s)?,"$options":name(&mut s)?}),
            16 => json!(i32::from_le_bytes(bytes(&mut s)?)),
            17 => json!({"$inc":u32::from_le_bytes(bytes(&mut s)?),"$time":u32::from_le_bytes(bytes(&mut s)?)}),
            18 => json!(i64::from_le_bytes(bytes(&mut s)?)),
            19 => json!({"$decimal":bytes::<16>(&mut s)?}),
            _ => return Err(io::ErrorKind::InvalidData.into()),
        };
        fields.push((k, v));
    }
    Ok(fields)
}
