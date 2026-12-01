# Qdrant

gridpnt reads Qdrant collections over Qdrant's REST API, on HTTP or HTTPS.
A query is one JSON object that names a single read: the points nearest a
vector, points by id, or points in Qdrant's own order. Qdrant Cloud works
the same way as a server of your own.

| | |
|---|---|
| Connection type | `qdrant` |
| Query language | JSON: one read per query, the same form on every vector database |
| Default port | 6333 |
| Read-only on the server | Only with a read-only API key. gridpnt calls only Qdrant's read endpoints, but the key decides what the server allows |
| Write mode | Not available: gridpnt only reads from Qdrant |
| Wizard | `gridpnt config add`, then choose `qdrant`; or `gridpnt config add NAME --type qdrant --host URL` |

## Quick start

```ini
[embeddings]
type = qdrant
host = qdrant.example.com      ; HTTPS on port 6333
collection = docs              ; for queries that name no collection
```

```sh
export QDRANT_API_KEY='your-api-key'
gridpnt embeddings
```

The key comes from the environment, never from `connections.ini`, which
refuses `api_key`, `apikey`, `key`, `token` and `password` lines
([Credentials](../connections.md#credentials)). A bare host name gets
HTTPS and port 6333, which is what a Qdrant Cloud cluster answers on; a
server on this machine gets plain HTTP:

```ini
[local_vectors]
type = qdrant
host = localhost               ; http://localhost:6333, no key needed
```

`gridpnt config add` with no flags starts the wizard; choose `qdrant` and
it asks for the URL, a default collection and pins.

## Sign-in methods

### API key

`QDRANT_API_KEY` holds the key, which gridpnt sends in Qdrant's `api-key`
header on every request. Use a key that can only read: a self-hosted
server takes one in its `read_only_api_key` setting, and Qdrant Cloud can
create read-only keys. A JSON Web Token from Qdrant's access control goes
in the same variable.

### No sign-in

Leave `QDRANT_API_KEY` unset for a server without authentication, such as
Qdrant in a container on your machine.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `qdrant` | required |
| `host` | The server: a host name, or an `https://` or `http://` URL | required |
| `port` | Port, when `host` has none | 6333 for a bare name; the scheme's own for a URL |
| `collection` | Collection for queries that name none | none |
| `sslmode` | `disable` allows plain HTTP to a server on another machine; `require` makes a bare name use HTTPS even on this one | HTTPS, except for this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated collection names: the only ones the catalog lists | every collection |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads from Qdrant | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)). `host` may not hold
credentials, and gridpnt follows no redirects.

## What you can query

The catalog lists collections. Under each are `id`, `vector` with its size
and distance (such as `vector[768] Cosine`, or each named vector), and the
payload fields found in a sample of 50 points, with the JSON types seen.

A query is one JSON object, with these keys:

| Key | What it does |
|---|---|
| `collection` | The collection to read; the connection's `collection` when left out |
| `vector` | Search: the points nearest this vector, best score first |
| `ids` | Fetch these points, by id (integers or UUID strings) |
| `filter` | Qdrant's own filter object, with `must`, `should` and `must_not` |
| `limit` | How many points to return; never more than one past the row cap |
| `fields` | The payload fields to return; all of them when left out |
| `using` | The named vector to search, in a collection that has several |
| `include_vectors` | `true` adds each point's vector to the row |

With neither `vector` nor `ids`, points are read in Qdrant's order. A
search for the five nearest English documents:

```json
{
  "collection": "docs",
  "vector": [0.12, -0.03, 0.88],
  "filter": {"must": [{"key": "lang", "match": {"value": "en"}}]},
  "fields": ["title", "url"],
  "limit": 5
}
```

A real query vector has as many numbers as the collection's vectors. To
fetch points by id:

```json
{"collection": "docs", "ids": [42, 43]}
```

Rows hold `id`, then `score` for a search, then the payload's fields and,
with `include_vectors`, `vector`. A payload field called `id`, `score`,
`distance` or `vector` is shown as `payload.id` and so on, so it never
hides the point's own.

The read-only check accepts only these keys, each once and with the right
type, and nothing after the object, so no write can be named. A `filter`
together with `ids`, or both `vector` and `ids`, is refused too. gridpnt
searches with the vector you give it and never asks Qdrant to embed text.
See [the read-only check](../safety.md#the-read-only-check).

## Notes

- **Rows.** A read asks for at most one point past the row cap (10,000),
  so a longer answer shows as TRUNCATED. A scan scrolls in pages of up to
  1,000 points. A collection's preview reads 100 points.
- **Cancel.** `Ctrl-c` and the 10-minute timeout stop gridpnt waiting. A
  search also carries Qdrant's own `timeout`, so Qdrant gives up on it at
  the same deadline.
- **Values.** A vector shows as `<vector 768d>` and a sparse vector as
  `<sparse vector 12>`; named vectors show as an object of those. Nested
  payload values show as JSON.
- **Versions.** Searches use Qdrant's Query API (`/points/query`), which
  arrived in Qdrant 1.10.
- **Errors** start with `[Qdrant http_STATUS]`, such as
  `[Qdrant http_403]` for a key that may not read the collection.
- **The catalog is remembered** between runs. Press `R` on a collection
  to re-read it.

## See also

The same JSON query reads [Weaviate](weaviate.md), [Chroma](chroma.md),
[Milvus](milvus.md), [Zilliz Cloud](zilliz.md) and
[Pinecone](pinecone.md).
