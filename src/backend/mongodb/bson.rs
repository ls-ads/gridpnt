//! BSON documents retain field order. In particular the first key selects the command.

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Document(pub Vec<(String, Bson)>);

impl Document {
    pub fn get(&self, key: &str) -> Option<&Bson> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn take(&mut self, key: &str) -> Option<Bson> {
        let index = self.0.iter().position(|(k, _)| k == key)?;
        Some(self.0.remove(index).1)
    }

    pub fn push(&mut self, key: &str, value: impl Into<Bson>) {
        self.0.push((key.into(), value.into()));
    }

    pub fn name(&self) -> &str {
        self.0.first().map_or("", |(key, _)| key)
    }

    pub fn text(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(Bson::text)
    }

    pub fn integer(&self, key: &str) -> Option<i64> {
        self.get(key).and_then(Bson::integer)
    }
}

macro_rules! bson_doc {
    ($($k:expr => $v:expr),* $(,)?) => {
        $crate::backend::mongodb::bson::Document(vec![$(($k.into(), $v.into())),*])
    };
}
pub(crate) use bson_doc as doc;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Bson {
    Double(f64),
    String(String),
    Doc(Document),
    Array(Vec<Bson>),
    Binary(u8, Vec<u8>),
    Undefined,
    ObjectId([u8; 12]),
    Bool(bool),
    Date(i64),
    Null,
    Regex(String, String),
    DbPointer(String, [u8; 12]),
    Code(String),
    Symbol(String),
    CodeScope(String, Document),
    Int(i32),
    Timestamp { time: u32, increment: u32 },
    Long(i64),
    Decimal(u128),
    Min,
    Max,
}

impl Bson {
    pub fn document(&self) -> Option<&Document> {
        if let Self::Doc(v) = self { Some(v) } else { None }
    }
    pub fn array(&self) -> Option<&[Bson]> {
        if let Self::Array(v) = self { Some(v) } else { None }
    }
    pub fn text(&self) -> Option<&str> {
        if let Self::String(v) = self { Some(v) } else { None }
    }
    pub fn integer(&self) -> Option<i64> {
        match self {
            Self::Int(n) => Some(i64::from(*n)),
            Self::Long(n) => Some(*n),
            _ => None,
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Double(_) => "double",
            Self::String(_) => "string",
            Self::Doc(_) => "object",
            Self::Array(_) => "array",
            Self::Binary(..) => "binData",
            Self::Undefined => "undefined",
            Self::ObjectId(_) => "objectId",
            Self::Bool(_) => "bool",
            Self::Date(_) => "date",
            Self::Null => "null",
            Self::Regex(..) => "regex",
            Self::DbPointer(..) => "dbPointer",
            Self::Code(_) => "javascript",
            Self::Symbol(_) => "symbol",
            Self::CodeScope(..) => "javascriptWithScope",
            Self::Int(_) => "int",
            Self::Timestamp { .. } => "timestamp",
            Self::Long(_) => "long",
            Self::Decimal(_) => "decimal",
            Self::Min => "minKey",
            Self::Max => "maxKey",
        }
    }
}

impl From<&str> for Bson {
    fn from(v: &str) -> Self {
        Self::String(v.into())
    }
}
impl From<String> for Bson {
    fn from(v: String) -> Self {
        Self::String(v)
    }
}
impl From<i32> for Bson {
    fn from(v: i32) -> Self {
        Self::Int(v)
    }
}
impl From<i64> for Bson {
    fn from(v: i64) -> Self {
        Self::Long(v)
    }
}
impl From<bool> for Bson {
    fn from(v: bool) -> Self {
        Self::Bool(v)
    }
}
impl From<Document> for Bson {
    fn from(v: Document) -> Self {
        Self::Doc(v)
    }
}
