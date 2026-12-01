# OpenLink Virtuoso

gridpnt sends SPARQL 1.1 queries to Virtuoso's SPARQL endpoint, `/sparql`,
over HTTP or HTTPS, and never an update. Everything on
[SPARQL 1.1 endpoints](sparql.md) applies; this page gives the preset's
defaults and what gridpnt does differently for Virtuoso.

| | |
|---|---|
| Connection type | `virtuoso` |
| Query language | SPARQL 1.1 queries: `SELECT`, `ASK`, `CONSTRUCT` and `DESCRIBE` |
| Default port | 8890 |
| Read-only on the server | Only with a read-only user. Virtuoso will run an update sent to its query endpoint by a user allowed to make one, so gridpnt refuses updates itself; make sure the endpoint's user may not update |
| Write mode | Not available: gridpnt only sends SPARQL queries, never updates |
| Wizard | `gridpnt config add`, then choose `virtuoso`; or `gridpnt config add NAME --type virtuoso --host HOST` |

## Quick start

```ini
[virtuoso]
type = virtuoso
host = localhost               ; http://localhost:8890/sparql
```

```sh
gridpnt virtuoso
```

A bare host name gets port 8890, with HTTPS unless it is this machine. A
URL keeps its own scheme and port, and `/sparql` goes after any path it
has, so a Virtuoso published at `https://data.example.org/sparql` is
`host = https://data.example.org`. Use the `virtuoso` type rather than
`sparql` even for a whole URL (`endpoint = ...`), since gridpnt then keeps
to Virtuoso's limits.

## Sign-in methods

gridpnt uses `SPARQL_TOKEN` when it is set, otherwise `user` with
`SPARQL_PASSWORD`, otherwise nothing. It signs in with HTTP Basic or a
bearer token only, so an endpoint that asks for another scheme, such as
Digest, cannot be signed in to.

### No sign-in

The usual way: Virtuoso's `/sparql` endpoint answers anyone, as Virtuoso's
own `SPARQL` user.

### Password

HTTP Basic sign-in, for an endpoint that takes it. `user` names the user
and `SPARQL_PASSWORD` holds the password, which is then required. Neither
is ever stored in `connections.ini`
([Credentials](../connections.md#credentials)).

### Token

`SPARQL_TOKEN` holds a token, sent as `Authorization: Bearer TOKEN`, for
an endpoint behind a proxy that takes one.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `virtuoso` | required |
| `host` | The server: a host name, or an `https://` or `http://` URL | required, unless `endpoint` is set |
| `port` | Port, when `host` has none | 8890 for a bare name; the scheme's own for a URL |
| `endpoint` | The whole query endpoint URL, used instead of `host` | `host` with `/sparql` |
| `user` | User for HTTP Basic sign-in, with `SPARQL_PASSWORD` | none |
| `sslmode` | `disable` allows plain HTTP to a server on another machine; `require` makes a bare name use HTTPS even on this one | HTTPS, except for this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated class IRIs: the only classes the catalog lists | the classes in the store |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only sends SPARQL queries, never updates | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

`auth`, `region` and `profile` are read as for every SPARQL endpoint, but
`auth = iam` is for [Amazon Neptune](neptune.md) only.
Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)).

## What you can query

The catalog lists the classes in the store and, under each, the predicates
its instances use. Virtuoso's own classes (in
`http://www.openlinksw.com/schemas/virtrdf#`) are left out. A query is one
SPARQL 1.1 query:

```sparql
PREFIX dbo: <http://dbpedia.org/ontology/>
SELECT ?city ?population
FROM <http://dbpedia.org>
WHERE { ?city a dbo:City ; dbo:populationTotal ?population }
ORDER BY DESC(?population)
LIMIT 20
```

Previewing a class shows its instances' triples, and `Y` copies a
`SELECT` with an `OPTIONAL` for each predicate. The read-only check
refuses SPARQL Update, `SERVICE`, more than one operation, and Virtuoso's
`DEFINE` pragmas, which can fetch remote graphs into the store;
[SPARQL 1.1 endpoints](sparql.md#what-you-can-query) has the full list, and
[the read-only check](../safety.md#the-read-only-check) the reasons.

## In your editor

`gridpnt lsp` reads queries with its SPARQL engine, as for every
[SPARQL endpoint](sparql.md#in-your-editor): completion of the classes
and predicates above, written with the query's prefixes, rename of
variables and prefixes, and a warning for a prefix the query uses
without declaring. See [Your editor](../editor.md#sparql).

## Notes

- **At most 10,000 rows.** Virtuoso refuses a larger `LIMIT` on a sorted
  query (its `MaxSortedTopRows`), so the `LIMIT` gridpnt adds to a query
  without one stops at 10,000, and an answer of a full 10,000 rows shows
  as TRUNCATED. A query whose own `LIMIT` is larger may be refused by
  Virtuoso.
- Results, values, cancel and errors are as on
  [SPARQL 1.1 endpoints](sparql.md#notes).
- **The catalog is remembered** between runs. Press `R` on a class to
  re-read it.

## See also

- [SPARQL 1.1 endpoints](sparql.md), for any other store.
