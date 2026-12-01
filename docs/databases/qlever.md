# QLever

QLever is a SPARQL engine built for very large knowledge graphs. gridpnt
sends SPARQL 1.1 queries to a QLever server over HTTP or HTTPS, and never
an update. Everything on [SPARQL 1.1 endpoints](sparql.md) applies; this
page gives the preset's defaults.

| | |
|---|---|
| Connection type | `qlever` |
| Query language | SPARQL 1.1 queries: `SELECT`, `ASK`, `CONSTRUCT` and `DESCRIBE` |
| Default port | 7001 |
| Read-only on the server | Only while gridpnt lacks QLever's access token. gridpnt sends only queries, and QLever changes nothing without that token, so never give it to gridpnt |
| Write mode | Not available: gridpnt only sends SPARQL queries, never updates |
| Wizard | `gridpnt config add`, then choose `qlever`; or `gridpnt config add NAME --type qlever --host HOST` |

## Quick start

```ini
[wikidata]
type = qlever
host = localhost               ; http://localhost:7001/
pin = http://wikiba.se/ontology#Item
```

```sh
gridpnt wikidata
```

A bare host name gets port 7001, with HTTPS unless it is this machine, and
the query goes to the server's root, `/`. A QLever published at a path,
behind a proxy, is easiest given whole:

```ini
[wikidata_public]
type = qlever
endpoint = https://qlever.example.org/api/wikidata
```

On a graph the size of Wikidata, listing every class is slow, so `pin`
the classes you want in the catalog.

## Sign-in methods

gridpnt uses `SPARQL_TOKEN` when it is set, otherwise `user` with
`SPARQL_PASSWORD`, otherwise nothing.

### No sign-in

The usual way: QLever answers queries without signing in.

### Password

HTTP Basic sign-in, for a QLever behind a proxy that asks for it. `user`
names the user and `SPARQL_PASSWORD` holds the password, which is then
required. Neither is ever stored in `connections.ini`
([Credentials](../connections.md#credentials)).

### Token

`SPARQL_TOKEN` holds a token, sent as `Authorization: Bearer TOKEN`, for a
proxy that takes one. Do not put QLever's own access token here: queries
do not need it, and it is what allows changes.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `qlever` | required |
| `host` | The server: a host name, or an `https://` or `http://` URL | required, unless `endpoint` is set |
| `port` | Port, when `host` has none | 7001 for a bare name; the scheme's own for a URL |
| `endpoint` | The whole query endpoint URL, used instead of `host` | `host` with `/` |
| `user` | User for HTTP Basic sign-in, with `SPARQL_PASSWORD` | none |
| `sslmode` | `disable` allows plain HTTP to a server on another machine; `require` makes a bare name use HTTPS even on this one | HTTPS, except for this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated class IRIs: the only classes the catalog lists | the classes in the graph |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only sends SPARQL queries, never updates | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

`auth`, `region` and `profile` are read as for every SPARQL endpoint, but
`auth = iam` is for [Amazon Neptune](neptune.md) only.
Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)).

## What you can query

The catalog lists the classes in the graph, or the ones you `pin`, and
under each the predicates its instances use. A query is one SPARQL 1.1
query:

```sparql
PREFIX wd: <http://www.wikidata.org/entity/>
PREFIX wdt: <http://www.wikidata.org/prop/direct/>
SELECT ?city ?population
WHERE { ?city wdt:P31 wd:Q515 ; wdt:P1082 ?population }
ORDER BY DESC(?population)
LIMIT 20
```

Previewing a class shows its instances' triples, and `Y` copies a
`SELECT` with an `OPTIONAL` for each predicate. The read-only check
refuses SPARQL Update, `SERVICE` and more than one operation;
[SPARQL 1.1 endpoints](sparql.md#what-you-can-query) has the full list, and
[the read-only check](../safety.md#the-read-only-check) the reasons.

## In your editor

`gridpnt lsp` reads queries with its SPARQL engine, as for every
[SPARQL endpoint](sparql.md#in-your-editor): completion of the classes
and predicates above, written with the query's prefixes, rename of
variables and prefixes, and a warning for a prefix the query uses
without declaring. See [Your editor](../editor.md#sparql).

## Notes

- A query with no `LIMIT` gets one past the row cap, and reading stops
  there; results, values, cancel and errors are as on
  [SPARQL 1.1 endpoints](sparql.md#notes).
- **The catalog is remembered** between runs. Press `R` on a class to
  re-read it.

## See also

- [SPARQL 1.1 endpoints](sparql.md), for any other store.
