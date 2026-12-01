# Pinecone

gridpnt reads Pinecone indexes over Pinecone's REST API. It asks the
control plane, `https://api.pinecone.io`, for the indexes and each index's
own host, then reads from that host. A query is one JSON object that names
a single read: the records nearest a vector, records by id, or records in
Pinecone's order.

| | |
|---|---|
| Connection type | `pinecone` |
| Query language | JSON: one read per query, the same form on every vector database |
| Read-only on the server | Only with a read-only API key. gridpnt calls only Pinecone's read endpoints, but the key decides what Pinecone allows |
| Write mode | Not available: gridpnt only reads from Pinecone |
| Wizard | `gridpnt config add`, then choose `pinecone`; or `gridpnt config add NAME --type pinecone` |

## Quick start

```ini
[pinecone]
type = pinecone
collection = docs-index        ; the index for queries that name none
```

```sh
export PINECONE_API_KEY='your-api-key'
gridpnt pinecone
```

No `host` is needed: gridpnt uses `https://api.pinecone.io`. The key comes
from the environment, never from `connections.ini`
([Credentials](../connections.md#credentials)). `gridpnt config add` with
no flags starts the wizard; choose `pinecone`.

## Sign-in methods

### API key

`PINECONE_API_KEY` holds the key, sent in Pinecone's `Api-Key` header with
`X-Pinecone-API-Version: 2025-04`. Use a key whose role may only read.

gridpnt sends the key only to the control plane and to index hosts under
`pinecone.io`, over HTTPS. When the control plane names an index host
anywhere else, gridpnt refuses to send the key there and says so.

### Pinecone Local

Pinecone Local, the emulator, runs on your machine. Point `host` at its
control plane; it needs no real key, and the key goes only to index hosts
on this machine:

```ini
[pinecone_local]
type = pinecone
host = http://localhost:5080
```

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `pinecone` | required |
| `host` | The control plane, for Pinecone Local | `https://api.pinecone.io` |
| `port` | Port, when `host` has none | the scheme's own |
| `collection` | Index for queries that name none | none |
| `sslmode` | `disable` allows plain HTTP to a control plane on another machine; `require` makes a bare name use HTTPS even on this one | HTTPS, except for this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated index names: the only ones the catalog lists | every index |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads from Pinecone | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)). `host` may not hold
credentials, and gridpnt follows no redirects.

## What you can query

The catalog lists the indexes, with their dimension and metric
(`vector[1536] cosine`). Under each are `id`, `vector`, and the metadata
fields found in up to 50 records of the default namespace, with the JSON
types seen. A pod-based index cannot list its records, so its metadata
fields stay unknown.

A query is one JSON object, with these keys:

| Key | What it does |
|---|---|
| `collection` | The index to read; the connection's `collection` when left out |
| `vector` | Search: the records nearest this vector, best score first |
| `ids` | Fetch these records, by id |
| `filter` | Pinecone's metadata filter, such as `{"genre": {"$eq": "drama"}}`; with `vector` only |
| `limit` | How many records to return (`topK` for a search); never more than one past the row cap, and for a search never more than 10,000 |
| `fields` | Which metadata fields to show; all of them when left out |
| `namespace` | The namespace to read; the default namespace when left out |
| `include_vectors` | `true` adds each record's values to the row |

`using` is accepted but means nothing to Pinecone. With neither `vector`
nor `ids`, gridpnt lists the namespace's ids and fetches those records,
which only a serverless index can do. A search:

```json
{
  "collection": "docs-index",
  "vector": [0.12, -0.03, 0.88],
  "filter": {"year": {"$gte": 2020}},
  "namespace": "articles",
  "limit": 5
}
```

A real query vector has as many numbers as the index's dimension. Fetching
by id:

```json
{"collection": "docs-index", "ids": ["doc-1", "doc-2"], "namespace": "articles"}
```

Rows hold `id`, then `score` for a search, then the metadata fields and,
with `include_vectors`, `vector`. A metadata field called `id`, `score`,
`distance` or `vector` is shown as `payload.id` and so on.

The read-only check accepts only the keys a vector query has, each once
and with the right type, and nothing after the object, so no write can be
named. `vector` with `ids` is refused, and a filter goes only with a
search. gridpnt searches with the vector you give it and never asks
Pinecone to embed text. See
[the read-only check](../safety.md#the-read-only-check).

## Notes

- **Rows.** A read asks for at most one record past the row cap (10,000),
  so a longer answer shows as TRUNCATED. A fetch by id and a scan go 100
  ids at a time, as far as one past the cap. A search asks for no more
  than 10,000, Pinecone's largest `topK`, so a search that returns 10,000
  records is marked TRUNCATED, as there may have been more, unless its own
  `limit` asked for no more than 10,000. An index's preview reads 100
  records.
- **Cancel.** `Ctrl-c` and the 10-minute timeout stop gridpnt waiting; the
  request is not withdrawn from Pinecone.
- **Values.** A vector shows as `<vector 1536d>`; a record's sparse values
  are not shown. Metadata values keep their JSON types.
- **Errors** start with `[Pinecone CODE]`, such as `[Pinecone NOT_FOUND]`
  from the control plane, or `[Pinecone http_STATUS]`.
- **The catalog is remembered** between runs. Press `R` on an index to
  re-read it.

## See also

The same JSON query reads [Qdrant](qdrant.md), [Weaviate](weaviate.md),
[Chroma](chroma.md), [Milvus](milvus.md) and [Zilliz Cloud](zilliz.md).
