//! The parts of Apache Thrift's binary protocol that HiveServer2 speaks:
//! strict message headers and the eleven value types. A reply is read into
//! a small tree of fields by id, within a byte budget and a depth limit,
//! since gridpnt reads only a few fields of each reply. Public so the tests'
//! loopback HiveServer2 can speak the same protocol. (DB-029)

use std::io::Read;

pub const STOP: u8 = 0;
pub const BOOL: u8 = 2;
pub const BYTE: u8 = 3;
pub const DOUBLE: u8 = 4;
pub const I16: u8 = 6;
pub const I32: u8 = 8;
pub const I64: u8 = 10;
pub const STRING: u8 = 11;
pub const STRUCT: u8 = 12;
pub const MAP: u8 = 13;
pub const SET: u8 = 14;
pub const LIST: u8 = 15;

pub const CALL: u8 = 1;
pub const REPLY: u8 = 2;
pub const EXCEPTION: u8 = 3;

const VERSION_1: u32 = 0x8001_0000;
const VERSION_MASK: u32 = 0xffff_0000;
/// Deeper than any TCLIService message nests.
const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Bool(bool),
    Byte(i8),
    I16(i16),
    I32(i32),
    I64(i64),
    Double(f64),
    /// A Thrift `string` or `binary`.
    Binary(Vec<u8>),
    Struct(Struct),
    /// A list or set, with its element type.
    List(u8, Vec<Value>),
    /// A map, with its key and value types.
    Map(u8, u8, Vec<(Value, Value)>),
}

impl Value {
    pub fn string(text: &str) -> Value {
        Value::Binary(text.as_bytes().to_vec())
    }

    pub fn type_id(&self) -> u8 {
        match self {
            Value::Bool(_) => BOOL,
            Value::Byte(_) => BYTE,
            Value::I16(_) => I16,
            Value::I32(_) => I32,
            Value::I64(_) => I64,
            Value::Double(_) => DOUBLE,
            Value::Binary(_) => STRING,
            Value::Struct(_) => STRUCT,
            Value::List(..) => LIST,
            Value::Map(..) => MAP,
        }
    }
}

/// A struct (or union): its fields by id, in the order they came.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Struct(pub Vec<(i16, Value)>);

impl Struct {
    pub fn new() -> Self {
        Struct(Vec::new())
    }

    pub fn with(mut self, id: i16, value: Value) -> Self {
        self.0.push((id, value));
        self
    }

    pub fn get(&self, id: i16) -> Option<&Value> {
        self.0.iter().find(|(field, _)| *field == id).map(|(_, value)| value)
    }

    pub fn i32(&self, id: i16) -> Option<i32> {
        match self.get(id) {
            Some(Value::I32(v)) => Some(*v),
            _ => None,
        }
    }

    pub fn i64(&self, id: i16) -> Option<i64> {
        match self.get(id) {
            Some(Value::I64(v)) => Some(*v),
            _ => None,
        }
    }

    pub fn bool(&self, id: i16) -> Option<bool> {
        match self.get(id) {
            Some(Value::Bool(v)) => Some(*v),
            _ => None,
        }
    }

    pub fn binary(&self, id: i16) -> Option<&[u8]> {
        match self.get(id) {
            Some(Value::Binary(v)) => Some(v),
            _ => None,
        }
    }

    pub fn string(&self, id: i16) -> Option<String> {
        self.binary(id).map(|b| String::from_utf8_lossy(b).into_owned())
    }

    pub fn strukt(&self, id: i16) -> Option<&Struct> {
        match self.get(id) {
            Some(Value::Struct(v)) => Some(v),
            _ => None,
        }
    }

    pub fn list(&self, id: i16) -> Option<&[Value]> {
        match self.get(id) {
            Some(Value::List(_, v)) => Some(v),
            _ => None,
        }
    }

    pub fn map(&self, id: i16) -> Option<&[(Value, Value)]> {
        match self.get(id) {
            Some(Value::Map(_, _, v)) => Some(v),
            _ => None,
        }
    }

    /// The one field of a union: its id and value.
    pub fn union(&self) -> Option<(i16, &Value)> {
        self.0.first().map(|(id, value)| (*id, value))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub name: String,
    pub kind: u8,
    pub seq: i32,
    pub body: Struct,
}

/// One message: the strict header, then the body struct.
pub fn encode(name: &str, kind: u8, seq: i32, body: &Struct) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(VERSION_1 | u32::from(kind)).to_be_bytes());
    put_binary(&mut out, name.as_bytes());
    out.extend_from_slice(&seq.to_be_bytes());
    put_struct(&mut out, body);
    out
}

fn put_binary(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as i32).to_be_bytes());
    out.extend_from_slice(bytes);
}

fn put_struct(out: &mut Vec<u8>, s: &Struct) {
    for (id, value) in &s.0 {
        out.push(value.type_id());
        out.extend_from_slice(&id.to_be_bytes());
        put_value(out, value);
    }
    out.push(STOP);
}

fn put_value(out: &mut Vec<u8>, value: &Value) {
    match value {
        Value::Bool(v) => out.push(u8::from(*v)),
        Value::Byte(v) => out.push(*v as u8),
        Value::I16(v) => out.extend_from_slice(&v.to_be_bytes()),
        Value::I32(v) => out.extend_from_slice(&v.to_be_bytes()),
        Value::I64(v) => out.extend_from_slice(&v.to_be_bytes()),
        Value::Double(v) => out.extend_from_slice(&v.to_bits().to_be_bytes()),
        Value::Binary(v) => put_binary(out, v),
        Value::Struct(v) => put_struct(out, v),
        Value::List(ty, items) => {
            out.push(*ty);
            out.extend_from_slice(&(items.len() as i32).to_be_bytes());
            for item in items {
                put_value(out, item);
            }
        }
        Value::Map(key, val, pairs) => {
            out.push(*key);
            out.push(*val);
            out.extend_from_slice(&(pairs.len() as i32).to_be_bytes());
            for (k, v) in pairs {
                put_value(out, k);
                put_value(out, v);
            }
        }
    }
}

/// Read one message, reading at most `limit` bytes of it.
pub fn decode(reader: &mut impl Read, limit: u64) -> Result<Message, String> {
    let mut input = Input {
        inner: reader,
        left: limit,
    };
    let header = input.u32()?;
    if header & VERSION_MASK != VERSION_1 {
        return Err("the reply is not a Thrift binary-protocol message".into());
    }
    let kind = (header & 0xff) as u8;
    let name = String::from_utf8_lossy(&input.binary()?).into_owned();
    let seq = input.i32()?;
    let body = input.strukt(0)?;
    Ok(Message { name, kind, seq, body })
}

struct Input<'a, R> {
    inner: &'a mut R,
    left: u64,
}

impl<R: Read> Input<'_, R> {
    fn take(&mut self, n: usize) -> Result<Vec<u8>, String> {
        if n as u64 > self.left {
            return Err("the reply is larger than gridpnt reads".into());
        }
        self.left -= n as u64;
        let mut buf = vec![0; n];
        self.inner.read_exact(&mut buf).map_err(|e| match e.kind() {
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => "request timed out".to_string(),
            std::io::ErrorKind::UnexpectedEof => "connection closed by the server".to_string(),
            _ => format!("could not read the reply: {e}"),
        })?;
        Ok(buf)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], String> {
        let bytes = self.take(N)?;
        Ok(bytes.try_into().expect("take returns N bytes"))
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.array::<1>()?[0])
    }

    fn i16(&mut self) -> Result<i16, String> {
        Ok(i16::from_be_bytes(self.array()?))
    }

    fn i32(&mut self) -> Result<i32, String> {
        Ok(i32::from_be_bytes(self.array()?))
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_be_bytes(self.array()?))
    }

    fn i64(&mut self) -> Result<i64, String> {
        Ok(i64::from_be_bytes(self.array()?))
    }

    fn binary(&mut self) -> Result<Vec<u8>, String> {
        let n = self.i32()?;
        let n = usize::try_from(n).map_err(|_| "negative length in the reply")?;
        self.take(n)
    }

    /// A count of elements, each at least one byte long.
    fn count(&mut self) -> Result<usize, String> {
        let n = self.i32()?;
        match usize::try_from(n) {
            Ok(n) if n as u64 <= self.left => Ok(n),
            _ => Err("bad element count in the reply".into()),
        }
    }

    fn strukt(&mut self, depth: usize) -> Result<Struct, String> {
        if depth > MAX_DEPTH {
            return Err("the reply nests too deeply".into());
        }
        let mut fields = Vec::new();
        loop {
            let ty = self.u8()?;
            if ty == STOP {
                return Ok(Struct(fields));
            }
            let id = self.i16()?;
            fields.push((id, self.value(ty, depth + 1)?));
        }
    }

    fn value(&mut self, ty: u8, depth: usize) -> Result<Value, String> {
        Ok(match ty {
            BOOL => Value::Bool(self.u8()? != 0),
            BYTE => Value::Byte(self.u8()? as i8),
            DOUBLE => Value::Double(f64::from_bits(self.i64()? as u64)),
            I16 => Value::I16(self.i16()?),
            I32 => Value::I32(self.i32()?),
            I64 => Value::I64(self.i64()?),
            STRING => Value::Binary(self.binary()?),
            STRUCT => Value::Struct(self.strukt(depth)?),
            LIST | SET => {
                let elem = self.u8()?;
                let n = self.count()?;
                let mut items = Vec::with_capacity(n.min(4096));
                for _ in 0..n {
                    items.push(self.value(elem, depth + 1)?);
                }
                Value::List(elem, items)
            }
            MAP => {
                let (key, val) = (self.u8()?, self.u8()?);
                let n = self.count()?;
                let mut pairs = Vec::with_capacity(n.min(4096));
                for _ in 0..n {
                    pairs.push((self.value(key, depth + 1)?, self.value(val, depth + 1)?));
                }
                Value::Map(key, val, pairs)
            }
            other => return Err(format!("unknown Thrift type {other} in the reply")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip() {
        let body = Struct::new()
            .with(1, Value::Struct(Struct::new().with(1, Value::I32(9))))
            .with(2, Value::string("SELECT 1"))
            .with(
                3,
                Value::Map(STRING, STRING, vec![(Value::string("k"), Value::string("v"))]),
            )
            .with(4, Value::Bool(true))
            .with(5, Value::List(I64, vec![Value::I64(-1), Value::I64(7)]))
            .with(6, Value::Double(1.5));
        let bytes = encode("ExecuteStatement", CALL, 7, &body);
        assert_eq!(&bytes[..4], &[0x80, 0x01, 0x00, 0x01]);
        let message = decode(&mut &bytes[..], 1024).unwrap();
        assert_eq!(message.name, "ExecuteStatement");
        assert_eq!((message.kind, message.seq), (CALL, 7));
        assert_eq!(message.body, body);
        assert_eq!(message.body.string(2).as_deref(), Some("SELECT 1"));
    }

    #[test]
    fn hostile_replies_are_refused_within_the_budget() {
        let bytes = encode("x", REPLY, 1, &Struct::new().with(1, Value::string("hello")));
        assert!(decode(&mut &bytes[..], 8).unwrap_err().contains("larger"));
        // A list claiming two billion elements in a few bytes.
        let mut list = encode("x", REPLY, 1, &Struct::new());
        list.pop();
        list.extend_from_slice(&[LIST, 0, 1, I32, 0x7f, 0xff, 0xff, 0xff]);
        assert!(decode(&mut &list[..], 1 << 20).unwrap_err().contains("count"));
        assert!(
            decode(&mut &b"GET / HTTP/1.1"[..], 1024)
                .unwrap_err()
                .contains("not a Thrift")
        );
        // Nesting past the limit.
        let mut deep = Struct::new();
        for _ in 0..100 {
            deep = Struct::new().with(1, Value::Struct(deep));
        }
        let bytes = encode("x", REPLY, 1, &deep);
        assert!(decode(&mut &bytes[..], 1 << 20).unwrap_err().contains("deeply"));
    }
}
