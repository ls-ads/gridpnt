# Weaviate

gridpnt reads Weaviate over HTTP or HTTPS: the catalog from its REST
schema, and every query as a GraphQL `Get` that gridpnt writes from one JSON
object. Weaviate Cloud works the same way as a server of your own.

| | |
|---|---|
| Connection type | `weaviate` |
| Query language | JSON: one read per query, the same form on every vector database |
| Default port | 8080 |
| Read-only on the server | Only with a key that may only read. gridpnt sends only GraphQL `Get` queries, but Weaviate's own authorization decides what the key may do |
| Write mode | Not available: gridpnt only reads from Weaviate |
| Wizard | `gridpnt config add`, then choose `weaviate`; or `gridpnt config add NAME --type weaviate --host URL` |

## Quick start

```ini
[articles]
type = weaviate
host = https://my-cluster.c0.europe-west3.gcp.weaviate.cloud
collection = Article           ; the class for queries that name none
```

```sh
export WEAVIATE_API_KEY='your-api-key'
gridpnt articles
```

The key comes from the environment, never from `connections.ini`
([Credentials](../connections.md#credentials)). A URL keeps its own port,
so a Weaviate Cloud cluster is reached on 443; a bare host name gets port
8080, with HTTPS unless it is this machine:

```ini
[local_weaviate]
type = weaviate
host = localhost               ; http://localhost:8080, no key needed
```

`gridpnt config add` with no flags starts the wizard; choose `weaviate`.

## Sign-in methods

### API key

`WEAVIATE_API_KEY` holds the key, sent as `Authorization: Bearer KEY` on
every request. Weaviate can keep a key to reading: list its user as a
read-only user, or give it the `viewer` role when role-based access
control is on. Any other bearer token Weaviate accepts, such as one from
its OIDC sign-in, goes in the same variable.

### No sign-in

Leave `WEAVIATE_API_KEY` unset for a server that allows anonymous access,
such as Weaviate in a container on your machine.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `weaviate` | required |
| `host` | The server: a host name, or an `https://` or `http://` URL | required |
| `port` | Port, when `host` has none | 8080 for a bare name; the scheme's own for a URL |
| `collection` | Class for queries that name none | none |
| `sslmode` | `disable` allows plain HTTP to a server on another machine; `require` makes a bare name use HTTPS even on this one | HTTPS, except for this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated class names: the only ones the catalog lists | every class |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads from Weaviate | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)). `host` may not hold
credentials, and gridpnt follows no redirects.

## What you can query

The catalog lists the classes in the schema (`/v1/schema`). Under each are
`id`, `vector`, and the class's properties with their data types, such as
`text`, `int` or `text[]`.

A query is one JSON object, with these keys:

| Key | What it does |
|---|---|
| `collection` | The class to read; the connection's `collection` when left out |
| `vector` | Search: the objects nearest this vector (`nearVector`), nearest first |
| `ids` | Fetch these objects, by UUID |
| `filter` | A `where` filter, written in JSON as Weaviate's GraphQL takes it |
| `limit` | How many objects to return; never more than one past the row cap, nor more than 10,000 |
| `fields` | The properties to return; every property in the schema when left out |
| `namespace` | The tenant, for a multi-tenant class |
| `using` | The named vector to search (`targetVectors`) |
| `include_vectors` | `true` adds each object's vector to the row |

With neither `vector` nor `ids`, objects are read in Weaviate's order. A
search with a filter:

```json
{
  "collection": "Article",
  "vector": [0.12, -0.03, 0.88],
  "filter": {"path": ["year"], "operator": "GreaterThan", "valueInt": 2020},
  "fields": ["title", "year"],
  "limit": 5
}
```

A real query vector has as many numbers as the class's vectors. Filters
combine as they do in GraphQL:
`{"operator": "And", "operands": [{...}, {...}]}`. Fetching by id:

```json
{"collection": "Article", "ids": ["36ddd591-2dee-4e7e-a3cc-eb86d30a4303"]}
```

Rows hold `id`, then `distance` for a search, then the properties and,
with `include_vectors`, `vector`. A property called `id`, `score`,
`distance` or `vector` is shown as `payload.id` and so on.

Class and property names must be GraphQL names (letters, digits and `_`),
every key of a filter likewise, and an `operator` an operator's name, so a
filter can only ever be a filter. The read-only check accepts only the keys
above, each once and with the right type, and nothing after the object, so
no write can be named; `vector` with `ids`, or a filter with `ids`, is
refused. gridpnt searches with the vector you give it and never asks
Weaviate to embed text. See
[the read-only check](../safety.md#the-read-only-check).

## Notes

- **Rows.** A read asks for at most one object past the row cap (10,000)
  and never more than 10,000, Weaviate's usual `QUERY_MAXIMUM_RESULTS`.
  Since Weaviate gives no more than that to any one read, a search, scan
  or fetch that returns 10,000 objects is marked TRUNCATED, as there may
  have been more, unless the query's own `limit` asked for no more than
  10,000. A class's preview reads 100 objects.
- **Cross-references.** Without `fields`, gridpnt asks for every property
  by name. GraphQL cannot return a cross-reference that way, so on a class
  that has one, list the plain properties you want in `fields`.
- **Cancel.** `Ctrl-c` and the 10-minute timeout stop gridpnt waiting; the
  request is not withdrawn from Weaviate.
- **Values.** A vector shows as `<vector 768d>`, and named vectors as an
  object of those. Nested values show as JSON.
- **Errors** start with `[Weaviate graphql]` for a query Weaviate refused,
  or `[Weaviate http_STATUS]`.
- **The catalog is remembered** between runs. Press `R` on a class to
  re-read it.

## See also

The same JSON query reads [Qdrant](qdrant.md), [Chroma](chroma.md),
[Milvus](milvus.md), [Zilliz Cloud](zilliz.md) and
[Pinecone](pinecone.md).
