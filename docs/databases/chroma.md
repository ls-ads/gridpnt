# Chroma

gridpnt reads Chroma collections over Chroma's v2 HTTP API, in one tenant
and database. A query is one JSON object that names a single read: the
records nearest a vector, records by id, or records in Chroma's own order.

| | |
|---|---|
| Connection type | `chroma` (also `chromadb`) |
| Query language | JSON: one read per query, the same form on every vector database |
| Default port | 8000 |
| Read-only on the server | No: gridpnt calls only Chroma's read endpoints, and its own check is the barrier it relies on |
| Write mode | Not available: gridpnt only reads from Chroma |
| Wizard | `gridpnt config add`, then choose `chroma`; or `gridpnt config add NAME --type chroma --host URL` |

## Quick start

```ini
[notes]
type = chroma
host = localhost               ; http://localhost:8000
collection = docs              ; for queries that name no collection
```

```sh
gridpnt notes
```

A server without authentication needs nothing more. For one with token
authentication, or for Chroma Cloud, export the token first:

```ini
[notes_cloud]
type = chroma
host = https://api.trychroma.com
tenant = 00000000-0000-0000-0000-000000000000   ; your tenant's ID
database = production
```

```sh
export CHROMA_TOKEN='your-token'
gridpnt notes_cloud
```

The token comes from the environment, never from `connections.ini`
([Credentials](../connections.md#credentials)). `gridpnt config add` with
no flags starts the wizard; choose `chroma` and it asks for the URL, the
database, the tenant, a default collection and pins.

## Sign-in methods

### Token

`CHROMA_TOKEN` holds the token, or a Chroma Cloud API key. gridpnt sends it
both ways Chroma reads one, as `X-Chroma-Token: TOKEN` and as
`Authorization: Bearer TOKEN`, so it works whichever header the server is
set to read. If your Chroma can issue a token that only reads, use that
one.

### No sign-in

Leave `CHROMA_TOKEN` unset for a server without authentication, such as
Chroma running on your machine.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `chroma` or `chromadb` | required |
| `host` | The server: a host name, or an `https://` or `http://` URL | required |
| `port` | Port, when `host` has none | 8000 for a bare name; the scheme's own for a URL |
| `tenant` | The tenant that holds the database | `default_tenant` |
| `database` | The database that holds the collections (`db` works too) | `default_database` |
| `collection` | Collection for queries that name none | none |
| `sslmode` | `disable` allows plain HTTP to a server on another machine; `require` makes a bare name use HTTPS even on this one | HTTPS, except for this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated collection names: the only ones the catalog lists | every collection |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads from Chroma | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)). `host` may not hold
credentials, and gridpnt follows no redirects.

## What you can query

The catalog lists the database's collections, with their dimension when
Chroma knows it (`vector[384]`). Under each are `id`, `document`, `vector`,
and the metadata fields found in a sample of 50 records, with the JSON
types seen.

A query is one JSON object, with these keys:

| Key | What it does |
|---|---|
| `collection` | The collection to read, by name; the connection's `collection` when left out |
| `vector` | Search: the records nearest this embedding, nearest first |
| `ids` | Fetch these records, by id |
| `filter` | Chroma's `where` filter on metadata, such as `{"year": {"$gt": 2020}}` |
| `limit` | How many records to return; never more than one past the row cap |
| `fields` | Which of `document` and the metadata fields to show; all of them when left out |
| `include_vectors` | `true` adds each record's embedding to the row |

`namespace` and `using` are accepted but mean nothing to Chroma. With
neither `vector` nor `ids`, records are read in Chroma's order. A search:

```json
{
  "collection": "docs",
  "vector": [0.12, -0.03, 0.88],
  "filter": {"source": {"$eq": "handbook"}},
  "limit": 5
}
```

A real query vector has as many numbers as the collection's embeddings.
Fetching by id:

```json
{"collection": "docs", "ids": ["doc-1", "doc-2"]}
```

Rows hold `id`, then `distance` for a search, then `document`, the
metadata fields and, with `include_vectors`, `vector`. A metadata field
called `document`, `id`, `score`, `distance` or `vector` is shown as
`payload.document` and so on.

The read-only check accepts only the keys a vector query has, each once
and with the right type, and nothing after the object, so no write can be
named; `vector` with `ids`, or a filter with `ids`, is refused. gridpnt
searches with the embedding you give it and never asks Chroma to embed
text, so `query_texts` and document filters (`where_document`) are not
available. See [the read-only check](../safety.md#the-read-only-check).

## Notes

- **Rows.** A read asks for at most one record past the row cap (10,000),
  so a longer answer shows as TRUNCATED. A collection's preview reads 100
  records.
- **Ids** are strings in Chroma; a number in `ids` is sent as a string.
- **Cancel.** `Ctrl-c` and the 10-minute timeout stop gridpnt waiting; the
  request is not withdrawn from Chroma.
- **Values.** An embedding shows as `<vector 384d>`. Metadata values keep
  their JSON types.
- **Versions.** gridpnt uses Chroma's v2 API
  (`/api/v2/tenants/.../databases/...`), so the server must answer it.
- **Errors** start with `[Chroma ERROR]`, the error's name, such as
  `[Chroma InvalidArgumentError]`, or `[Chroma http_STATUS]`.
- **The catalog is remembered** between runs. Press `R` on a collection
  to re-read it.

## See also

The same JSON query reads [Qdrant](qdrant.md), [Weaviate](weaviate.md),
[Milvus](milvus.md), [Zilliz Cloud](zilliz.md) and
[Pinecone](pinecone.md).
