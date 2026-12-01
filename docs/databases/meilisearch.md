# Meilisearch

Meilisearch is an open-source search engine. gridpnt sends it search
requests, one JSON object each, over its HTTP API, and reads its catalog
from the index and settings routes.

| | |
|---|---|
| Connection type | `meilisearch` (also `meili`) |
| Query language | JSON search request |
| Default port | 7700 |
| Read-only on the server | Yes: gridpnt sends only searches and reads of the index list, an index and its settings |
| Write mode | Not available: gridpnt only reads from Meilisearch |
| Wizard | `gridpnt config add`, then choose `meilisearch`; or `gridpnt config add NAME --type meilisearch --host HOST --index INDEX` |

## Quick start

```ini
[movies]
type = meilisearch
host = https://search.example.com
index = movies          ; for searches that name none
```

```sh
export MEILISEARCH_API_KEY='your-search-key'
gridpnt movies
```

## Sign-in methods

### API key

- `MEILISEARCH_API_KEY` is sent as `Authorization: Bearer ...`.
- Use a key whose only action is `search`, on the indexes it may read.
  Add `indexes.get` and `settings.get`, which also only read, for the full
  catalog.
- A key with `search` alone cannot list the indexes, so set `pin` to the
  indexes it may read (or `index` to one of them); gridpnt then lists those
  without asking the server.
- The key never comes from `connections.ini`: `api_key`, `key`,
  `master_key`, `token` and `password` settings are refused
  ([Credentials](../connections.md#credentials)).

### No key

A Meilisearch started without a master key needs no key: leave
`MEILISEARCH_API_KEY` unset.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `meilisearch` or `meili` | required |
| `host` | The server's URL, or a bare host name | required |
| `port` | Port, when `host` has none | 7700 for a bare name; the scheme's own for a URL |
| `index` | The index for searches that name none. Letters, digits, `-` and `_` | none |
| `sslmode` | `disable` allows plain HTTP to a server on another machine; `require` makes a bare host name use HTTPS even on this machine. `prefer` and `verify-full` are accepted too | HTTPS, except a bare host name on this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated index names: the only ones the catalog lists, without asking the server | every index |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads from Meilisearch | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)). `host` may not carry
credentials.

## What you can query

The catalog lists the indexes, at most 1,000. Under each are its fields:
the primary key, then the fields a sample of 20 documents holds (with the
JSON type seen), then any filterable or sortable attributes no sampled
document holds. Each is marked `primary key`, `filterable` or `sortable`
where it is one. When the key may not list indexes but the connection has
an `index`, that index is listed.

A query is one search, as a JSON object:

```json
{"index": "movies", "q": "matrix", "filter": "year > 2000",
 "sort": ["year:desc"], "limit": 20}
```

- `index` is gridpnt's own key: it picks the index and is not sent.
  Without it, the connection's `index` is used.
- The other keys are Meilisearch's search parameters, each with the type
  Meilisearch documents: `q`, `filter` (a string, or a list of strings and
  lists of strings), `sort`, `limit`, `offset`, `facets`, `distinct`,
  `attributesToRetrieve`, `attributesToCrop`, `cropLength`, `cropMarker`,
  `attributesToHighlight`, `highlightPreTag`, `highlightPostTag`,
  `showMatchesPosition`, `matchingStrategy` (`last`, `all` or
  `frequency`), `showRankingScore`, `showRankingScoreDetails`,
  `rankingScoreThreshold` (0 to 1), `attributesToSearchOn`, `locales` and
  `retrieveVectors`.
- Hits become rows, their fields as columns in the order Meilisearch sent
  them.
- With `facets`, the rows are the facet counts instead: `facet`, `value`
  and `count`, then `min` and `max` for numeric facets.

```json
{"index": "movies", "q": "", "facets": ["genres", "year"]}
```

The read-only check refuses `hybrid`, `vector` and `media`, because an
embedder may call an outside service, and bill for it, on every query;
`page` and `hitsPerPage` (use `limit` and `offset`, which gridpnt can cap
without changing the page); and any key that is not a search parameter, so
a document, a setting, a key or a task can never be named. See
[the read-only check](../safety.md#the-read-only-check).

## In your editor

Besides what [Your editor](../editor.md#the-json-languages) lists for
every JSON language, `gridpnt lsp` reads the `filter` string as
Meilisearch's filter language as you type. Completion offers the index's
fields, filterable ones first, `_geoRadius`, `_geoBoundingBox`,
`_geoPolygon` and `NOT` where a condition starts; the operators after a
field; and `AND`, `OR` and `TO` after a condition. The read-only check
lets any filter through, since Meilisearch reads it, so a filter
Meilisearch would refuse is marked as an error of its own, with the code
`filter`, where it goes wrong. In `sort`, completion offers `field:asc`
and `field:desc`, sortable fields first.

## Notes

- **Limits.** A search asks for one hit past the 10,000-row cap: its own
  `limit` is lowered to that, never raised, and a facet search with no
  `limit` fetches no hits. Meilisearch itself stops at the index's
  `maxTotalHits` (1,000 unless its pagination settings say otherwise)
  whatever the limit, so a search that got fewer hits than it asked for
  while the reply counts more is marked cut off.
- **Cancel.** `Ctrl-c` stops gridpnt waiting at once; the request itself
  goes on until Meilisearch answers or the timeout closes its connection.
- **Fixed requests.** gridpnt calls only the index list, one index, its
  settings and its search route. Documents, tasks, keys, dumps, snapshots,
  swaps and settings changes are never called.
- **Values.** Nested objects and lists show as JSON.
- **Errors** start with Meilisearch's own error code, such as
  `[Meilisearch invalid_search_filter]`.
- **The catalog is remembered** between runs. Press `R` on an index to
  re-read it.

## See also

- [Elasticsearch](elasticsearch.md), [OpenSearch](opensearch.md) and
  [Apache Solr](solr.md).
