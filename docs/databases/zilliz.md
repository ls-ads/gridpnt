# Zilliz Cloud

Zilliz Cloud is managed Milvus. gridpnt reads a cluster over the same REST
API v2 (`/v2/vectordb`) as [Milvus](milvus.md), over HTTPS, signed in with
an API key. A query is one JSON object that names a single read.

| | |
|---|---|
| Connection type | `zilliz` |
| Query language | JSON: one read per query, the same form on every vector database |
| Default port | 443 |
| Read-only on the server | Only with a read-only key. gridpnt calls only the read endpoints, but the key's role decides what the cluster allows |
| Write mode | Not available: gridpnt only reads from Zilliz |
| Wizard | `gridpnt config add`, then choose `zilliz`; or `gridpnt config add NAME --type zilliz --host URL` |

## Quick start

Copy the cluster's public endpoint from the Zilliz Cloud console:

```ini
[zilliz]
type = zilliz
host = https://in03-0123456789abcdef.api.gcp-us-west1.zillizcloud.com
collection = articles          ; for queries that name no collection
```

```sh
export ZILLIZ_API_KEY='your-api-key'
gridpnt zilliz
```

A URL keeps its own port, so paste the endpoint as the console shows it,
port and all. A bare host name gets HTTPS on port 443. The key comes from
the environment, never from `connections.ini`
([Credentials](../connections.md#credentials)).

`gridpnt config add` with no flags starts the wizard; choose `zilliz` and
it asks for the endpoint, the database, a default collection and pins.

## Sign-in methods

### API key

`ZILLIZ_API_KEY` holds an API key, sent as `Authorization: Bearer KEY` on
every request. Give the key a role that may only read the cluster.

### Cluster user

A cluster user's name and password also go in `ZILLIZ_API_KEY`, written
`user:password`, and are sent the same way.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `zilliz` | required |
| `host` | The cluster's public endpoint: an `https://` URL, or a host name | required |
| `port` | Port, when `host` has none | 443 for a bare name; the scheme's own for a URL |
| `database` | The database the collections are in, on a cluster with several (`db` works too) | the cluster's default database |
| `collection` | Collection for queries that name none | none |
| `sslmode` | `disable` allows plain HTTP to a server on another machine, which a cluster never needs; `require` makes a bare name use HTTPS even on this one | HTTPS, except for this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated collection names: the only ones the catalog lists | every collection |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads from Zilliz | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)). `host` may not hold
credentials, and gridpnt follows no redirects.

## What you can query

The catalog lists the database's collections. Under each are its fields,
with their type, a vector's size and the primary key marked: `int64 pk`,
`varchar`, `floatvector[768]`.

A query is one JSON object, exactly as on
[Milvus](milvus.md#what-you-can-query): `collection`, then `vector` to
search or `ids` to fetch by primary key,
`filter` as a Milvus boolean expression string, `limit`, `fields`, `using`
for the vector field to search, and `include_vectors`. With neither
`vector` nor `ids`, entities are read in the cluster's order.

```json
{
  "collection": "articles",
  "vector": [0.12, -0.03, 0.88],
  "filter": "year > 2020",
  "fields": ["title", "year"],
  "limit": 5
}
```

A real query vector has as many numbers as the field's vectors. Rows hold
the primary key under its own name, then `distance` for a search, then the
other fields.

The read-only check accepts only the keys a vector query has, each once
and with the right type, and nothing after the object, so no write can be
named. See [the read-only check](../safety.md#the-read-only-check).

## Notes

- **Rows.** A read asks for at most one entity past the row cap (10,000),
  so a longer answer shows as TRUNCATED. The cluster gives at most 16,384
  entities to any one read, as Milvus does, which is more than that, so
  its own limit never cuts a result short. A collection's preview reads
  100 entities.
- **Cancel.** `Ctrl-c` and the 10-minute timeout stop gridpnt waiting; the
  request is not withdrawn from the cluster.
- **Values.** A vector shows as `<vector 768d>` and a sparse vector as
  `<sparse vector 12>`.
- **Errors** start with `[Zilliz CODE]`, the cluster's error code, or
  `[Zilliz http_STATUS]`.
- **The catalog is remembered** between runs. Press `R` on a collection
  to re-read it.

## See also

- [Milvus](milvus.md), for a server of your own.
- The same JSON query reads [Qdrant](qdrant.md), [Weaviate](weaviate.md),
  [Chroma](chroma.md) and [Pinecone](pinecone.md).
