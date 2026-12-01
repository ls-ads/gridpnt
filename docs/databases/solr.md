# Apache Solr

Apache Solr is the search platform built on Lucene. gridpnt asks it in one
of two ways over its HTTP API: a JSON request, sent to a collection's
`/select` handler on any Solr, or SQL, sent to the SQL handler of a
SolrCloud cluster. It reads a standalone server's cores as well as
SolrCloud collections.

| | |
|---|---|
| Connection type | `solr` |
| Query language | JSON request (Solr's JSON Request API), or SQL on SolrCloud |
| Default port | 8983; `/solr` is added to an address with no path |
| Read-only on the server | Yes: gridpnt calls only the search handler, the SQL handler (which runs only `SELECT`) and the lists of collections and fields |
| Write mode | Not available: gridpnt only reads from Solr |
| Wizard | `gridpnt config add`, then choose `solr`; or `gridpnt config add NAME --type solr --host HOST --collection NAME` |

## Quick start

```ini
[products]
type = solr
host = https://solr.example.com     ; gridpnt adds /solr
collection = products               ; for JSON requests that name none
user = reader
```

```sh
export SOLR_PASSWORD='your-password'
gridpnt products
```

A Solr without authentication needs no `user` and no password.

## Sign-in methods

gridpnt sends `SOLR_TOKEN` when it is set, else a password for `user`,
else nothing. A Solr user with only the `read`, `schema-read` and
`collection-admin-read` permissions (`core-admin-read` on a standalone
server) is enough for everything gridpnt does.

### Password (Basic Authentication plugin)

- `user` names the user; the password is `SOLR_PASSWORD`, which is then
  required.
- It is sent as HTTP Basic. A user name may not contain `:`.

### Token (JWT Authentication plugin)

- `SOLR_TOKEN` is sent as `Authorization: Bearer ...`.
- When it is set, gridpnt uses it and ignores `user`.

### No credentials

Leave out `user` and `SOLR_TOKEN` for a Solr without authentication.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `solr` | required |
| `host` | Solr's URL, or a bare host name. `/solr` is added when the address has no path; give the whole path when Solr lives elsewhere, such as `https://search.example.com/custom/solr` | required |
| `port` | Port, when `host` has none | 8983 for a bare name; the scheme's own for a URL |
| `user` | User for HTTP Basic sign-in | none |
| `collection` | The collection (or core) for JSON requests that name none, and the one whose SQL handler runs SQL. Letters, digits, `.`, `_` and `-` | none |
| `sslmode` | `disable` allows plain HTTP to a server on another machine; `require` makes a bare host name use HTTPS even on this machine. `prefer` and `verify-full` are accepted too | HTTPS, except a bare host name on this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated collection (or core) names: the only ones the catalog lists | every collection |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads from Solr | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)). `host` may not carry
credentials, and `password`, `token` and `bearer` settings are refused
([Credentials](../connections.md#credentials)).

## What you can query

The catalog lists a SolrCloud cluster's collections, or a standalone
server's cores. Under each are its fields: first those the schema declares,
with their type (and `[]` when multi-valued), then any others found in a
sample of 20 documents, since fields matched by a dynamic pattern such as
`*_s` are not declared. Solr's own fields, such as `_version_` and
`_root_`, are left out.

### JSON requests

A query that starts with `{` is a JSON request:

```json
{"collection": "products", "query": "name:ipod", "filter": ["inStock:true"],
 "fields": ["id", "name", "price"], "sort": "price asc", "limit": 20}
```

- `collection` is gridpnt's own key: it picks the collection and is not
  sent. Without it, the connection's `collection` is used.
- The other keys are those of a search: `query` (`*:*` when left out),
  `filter`, `fields`, `sort`, `limit`, `offset`, `facet`, `queries`, and
  `params`, which may hold only query-parsing parameters: `defType`, `df`,
  `q.op`, `sow`, `qf`, `mm`, `mm.autoRelax`, `pf`, `pf2`, `pf3`, `ps`,
  `ps2`, `ps3`, `qs`, `tie`, `bq`, `bf`, `boost`, `uf`,
  `lowercaseOperators`, `stopwords` and `q.alt`.
- Documents become rows, their fields as columns in the order Solr sent
  them.
- With a `facet` object, the rows are the facets instead: `facet`,
  `bucket`, `count`, then each statistic the request names, with a first
  row for statistics of the whole result.

```json
{"collection": "products", "facet": {"categories": {"type": "terms",
 "field": "cat", "facet": {"avg_price": "avg(price)"}}}}
```

### SQL

A query that does not start with `{` is SQL, for the SQL handler:

```sql
SELECT cat, count(*) AS n
FROM products
GROUP BY cat
ORDER BY n DESC
```

SQL needs SolrCloud and, from Solr 9, its `sql` module (for example
`SOLR_MODULES=sql`); a standalone server answers JSON requests only, and
gridpnt says so. The statement goes to the SQL handler of the connection's
`collection`, else of the cluster's first collection by name; its `FROM`
names the collection it reads.

### The read-only check

SQL gets the check SQL databases share: one `SELECT`, and nothing that
writes or changes the session. A JSON request is checked against
allowlists, so it cannot reach another handler, response writer, host or
file:

- only the keys listed above, each with the type Solr expects;
- query parsers, in `{!...}` local parameters, `defType` and query objects,
  only from those that read: `lucene`, `edismax`, `dismax`, `func`,
  `frange`, `field`, `term`, `terms`, `prefix`, `raw`, `bool`, `boost`,
  `complexphrase`, `surround`, `knn`, `vectorSimilarity`, `child`,
  `parent`, `collapse`, `rerank`, `geofilt`, `bbox`, `join`, `graph`,
  `mlt`, `simple`, `payload_score`, `payload_check`, `significantTerms`,
  `hash` and `minhash`, each with its own local parameters only;
- result transformers in `fields` only from `[docid]`, `[shard]`,
  `[explain]`, `[child]`, `[json]`, `[xml]`, `[value]`, `[elevated]`,
  `[excluded]` and `[geo]`.

Refused anywhere in a request: the keys `qt`, `wt`, `shards`, `shards.*`,
`stream.*`, `zkHost`, `solrUrl` and `expandMacros`, `${...}` macros, the
`xmlparser` parser, the `[subquery]` and `[features]` transformers, and
control characters. See
[the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads each statement of a Solr document with the engine it
is written for; see
[Your editor](../editor.md#what-each-language-gets). A JSON request gets
what every JSON language gets, with completion inside its strings too:
after `{!` in a query, the query parsers above, then local parameters;
elsewhere in a query, fields, as `field:`; in `sort`, fields and
`score`, then `asc` or `desc`; and after `[` in `fields`, the result
transformers above. SQL is read with a grammar of Solr's own, on
Calcite's: a name that needs quotes goes in backticks, a column called
`value` or `timestamp` among them, as Calcite reserves those words, and
`score` is never flagged unknown. It gets everything
[SQL](../editor.md#sql) gets, syntax errors and formatting included.

## Notes

- **Limits.** A JSON request asks for one document past the 10,000-row
  cap: its own `limit` is lowered to that, never raised, and a facet
  request with no `limit` fetches no documents. SQL with no `LIMIT` of its
  own gets one, one row past the cap, on a line of its own. Rows are read
  as they arrive and stop at the cap.
- **Timeout and cancel.** A JSON request carries `timeAllowed`, so Solr
  stops searching at gridpnt's timeout and says the results are partial,
  which shows as cut off. `Ctrl-c` stops gridpnt waiting at once; the
  request itself goes on until Solr answers or the timeout closes its
  connection.
- **Fixed requests.** gridpnt calls only the collections or cores list,
  each collection's `schema/fields`, `select` and `sql`. Every request
  carries `wt=json` and the query requests `expandMacros=false`.
- **Values.** Multi-valued fields show as JSON lists.
- **Errors** start with the name of Solr's exception, such as
  `[Solr SyntaxError]`, or the HTTP status.
- **The catalog is remembered** between runs. Press `R` on a collection to
  re-read it.

## See also

- [Elasticsearch](elasticsearch.md) and [OpenSearch](opensearch.md).
- [Meilisearch](meilisearch.md).
