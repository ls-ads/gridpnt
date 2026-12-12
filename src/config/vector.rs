//! Connection settings for vector databases: Qdrant, Weaviate, Chroma,
//! Milvus (and Zilliz Cloud) and Pinecone. (DB-037)
//!
//! ```ini
//! [embeddings]
//! type = qdrant                  ; or weaviate, chroma, milvus, zilliz, pinecone
//! host = https://qdrant.example.com
//! collection = docs              ; optional: for queries that name none
//! ; database = default           ; Milvus database, or Chroma database
//! ; tenant = default_tenant      ; Chroma tenant
//! ```
//!
//! API keys come from the environment only: QDRANT_API_KEY, WEAVIATE_API_KEY,
//! CHROMA_TOKEN, MILVUS_TOKEN (`user:password` or a key), ZILLIZ_API_KEY,
//! PINECONE_API_KEY. Pinecone needs no `host`: its API is
//! `https://api.pinecone.io`, which finds each index's own host. Plain HTTP
//! goes only to this machine unless `sslmode = disable`.

use super::druid::port;
use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VectorEngine {
    Qdrant,
    Weaviate,
    Chroma,
    Milvus,
    /// Zilliz Cloud: managed Milvus.
    Zilliz,
    Pinecone,
}

impl VectorEngine {
    pub fn name(self) -> &'static str {
        match self {
            VectorEngine::Qdrant => "Qdrant",
            VectorEngine::Weaviate => "Weaviate",
            VectorEngine::Chroma => "Chroma",
            VectorEngine::Milvus => "Milvus",
            VectorEngine::Zilliz => "Zilliz",
            VectorEngine::Pinecone => "Pinecone",
        }
    }

    pub fn default_port(self) -> u16 {
        match self {
            VectorEngine::Qdrant => 6333,
            VectorEngine::Weaviate => 8080,
            VectorEngine::Chroma => 8000,
            VectorEngine::Milvus => 19530,
            VectorEngine::Zilliz | VectorEngine::Pinecone => 443,
        }
    }

    /// The environment variable holding the API key or token.
    pub fn key_variable(self) -> &'static str {
        match self {
            VectorEngine::Qdrant => "QDRANT_API_KEY",
            VectorEngine::Weaviate => "WEAVIATE_API_KEY",
            VectorEngine::Chroma => "CHROMA_TOKEN",
            VectorEngine::Milvus => "MILVUS_TOKEN",
            VectorEngine::Zilliz => "ZILLIZ_API_KEY",
            VectorEngine::Pinecone => "PINECONE_API_KEY",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vector {
    pub engine: VectorEngine,
    pub host: String,
    pub port: Option<u16>,
    /// Milvus database, or Chroma database.
    pub database: Option<String>,
    /// Chroma tenant.
    pub tenant: Option<String>,
    /// The collection (Pinecone index, Weaviate class) for queries that name none.
    pub collection: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Collections to list instead of all of them.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section, engine: VectorEngine) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if ["api_key", "apikey", "key", "token", "password"]
        .iter()
        .any(|key| setting(key).is_some())
    {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use {}",
            engine.key_variable()
        ));
    }
    let host = match (setting("host"), engine) {
        (Some(host), _) => host,
        (None, VectorEngine::Pinecone) => "https://api.pinecone.io".into(),
        (None, _) => return Err(format!("connection [{name}] needs `host = ...`")),
    };
    Ok(Kind::Vector(Vector {
        engine,
        host,
        port: port(name, setting("port"))?,
        database: setting("database").or_else(|| setting("db")),
        tenant: setting("tenant"),
        collection: setting("collection"),
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}
