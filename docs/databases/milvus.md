# Milvus

gridpnt reads Milvus collections over Milvus's REST API v2
(`/v2/vectordb`), on HTTP or HTTPS. A query is one JSON object that names a
single read: the entities nearest a vector, entities by primary key, or
entities that match a Milvus filter expression. For the managed service,
see [Zilliz Cloud](zilliz.md).

| | |
|---|---|
| Connection type | `milvus` |
| Query language | JSON: one read per query, the same form on every vector database |
| Default port | 19530 |
| Read-only on the server | Only with a read-only role. gridpnt calls only Milvus's read endpoints, but the user's role decides what the server allows |
| Write mode | Not available: gridpnt only reads from Milvus |
| Wizard | `gridpnt config add`, then choose `milvus`; or `gridpnt config add NAME --type milvus --host URL` |

## Quick start

```ini
[vectors]
type = milvus
host = milvus.example.com      ; HTTPS on port 19530
database = default             ; optional
collection = articles          ; for queries that name no collection
```

```sh
export MILVUS_TOKEN='reader:your-password'
gridpnt vectors
```

The token comes from the environment, never from `connections.ini`
([Credentials](../connections.md#credentials)). A bare host name gets port
19530, with HTTPS unless it is this machine, so `host = localhost` reaches
a Milvus in a container at `http://localhost:19530`.

`gridpnt config add` with no flags starts the wizard; choose `milvus` and
it asks for the URL, the database, a default collection and pins.

## Sign-in methods

### User and password

When Milvus has authentication on, put the user and password in
`MILVUS_TOKEN` as `user:password`. gridpnt sends it as
`Authorization: Bearer user:password`, which is how Milvus's REST API takes
them. Give that user a role that may only read the collections it needs.

### API key

An API key goes in `MILVUS_TOKEN` as it is, and is sent the same way.

### No sign-in

Leave `MILVUS_TOKEN` unset for a server without authentication, which is
how Milvus starts unless you turn it on.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `milvus` | required |
| `host` | The server: a host name, or an `https://` or `http://` URL | required |
| `port` | Port, when `host` has none | 19530 for a bare name; the scheme's own for a URL |
| `database` | The database the collections are in (`db` works too) | Milvus's default database |
| `collection` | Collection for queries that name none | none |
| `sslmode` | `disable` allows plain HTTP to a server on another machine; `require` makes a bare name use HTTPS even on this one | HTTPS, except for this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated collection names: the only ones the catalog lists | every collection |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads from Milvus | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)). `host` may not hold
credentials, and gridpnt follows no redirects.

## What you can query

The catalog lists the database's collections. Under each are its fields,
as Milvus describes them, with their type, a vector's size and the
primary key marked: `int64 pk`, `varchar`, `floatvector[768]`.

A query is one JSON object, with these keys:

| Key | What it does |
|---|---|
| `collection` | The collection to read; the connection's `collection` when left out |
| `vector` | Search: the entities nearest this vector |
| `ids` | Fetch these entities, by primary key |
| `filter` | A Milvus boolean expression, as a string, such as `"year > 2020"` |
| `limit` | How many entities to return; never more than one past the row cap |
| `fields` | The fields to return; every field but the vectors when left out |
| `using` | The vector field to search; the collection's first vector field when left out |
| `include_vectors` | `true` adds the vector fields to the row |

`namespace` is accepted but means nothing to Milvus. With neither `vector`
nor `ids`, entities are read in Milvus's order, filtered by `filter` when
it is there. A search:

```json
{
  "collection": "articles",
  "vector": [0.12, -0.03, 0.88],
  "filter": "year > 2020 and lang == \"en\"",
  "fields": ["title", "year"],
  "limit": 5
}
```

A real query vector has as many numbers as the field's vectors. Reading by
filter alone:

```json
{"collection": "articles", "filter": "year > 2020", "limit": 100}
```

Rows hold the primary key under its own name, then `distance` for a
search, then the other fields. A field called `id`, `score`, `distance` or
`vector` that is not the primary key is shown as `payload.id` and so on.

The read-only check accepts only the keys a vector query has, each once
and with the right type, and nothing after the object, so no write can be
named; `vector` with `ids`, or a filter with `ids`, is refused, and so is a
filter that is not a string. gridpnt searches with the vector you give it
and never asks Milvus to embed text. See
[the read-only check](../safety.md#the-read-only-check).

## Notes

- **Rows.** A read asks for at most one entity past the row cap (10,000),
  so a longer answer shows as TRUNCATED. Milvus gives at most 16,384
  entities to any one read, which is more than that, so its own limit
  never cuts a result short. A collection's preview reads 100 entities.
- **Cancel.** `Ctrl-c` and the 10-minute timeout stop gridpnt waiting; the
  request is not withdrawn from Milvus.
- **Values.** A vector shows as `<vector 768d>` and a sparse vector as
  `<sparse vector 12>`. JSON and array fields show as JSON.
- **Versions.** gridpnt needs the REST API v2 (`/v2/vectordb`), which
  Milvus serves from version 2.4, on the same port as its other clients.
- **Errors** start with `[Milvus CODE]`, Milvus's own error code, or
  `[Milvus http_STATUS]`.
- **The catalog is remembered** between runs. Press `R` on a collection
  to re-read it.

## See also

- [Zilliz Cloud](zilliz.md), managed Milvus.
- The same JSON query reads [Qdrant](qdrant.md), [Weaviate](weaviate.md),
  [Chroma](chroma.md) and [Pinecone](pinecone.md).
