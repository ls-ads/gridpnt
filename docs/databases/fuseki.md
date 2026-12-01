# Apache Jena Fuseki

Fuseki is Apache Jena's SPARQL server. gridpnt sends SPARQL 1.1 queries to
a dataset's query endpoint, `/DATASET/sparql`, over HTTP or HTTPS, and
never an update. Everything on [SPARQL 1.1 endpoints](sparql.md) applies;
this page gives the preset's defaults.

| | |
|---|---|
| Connection type | `fuseki` (also `jena`) |
| Query language | SPARQL 1.1 queries: `SELECT`, `ASK`, `CONSTRUCT` and `DESCRIBE` |
| Default port | 3030 |
| Read-only on the server | Only with a read-only user. gridpnt sends only queries, to the dataset's query endpoint, but Fuseki's own set-up decides who may update |
| Write mode | Not available: gridpnt only sends SPARQL queries, never updates |
| Wizard | `gridpnt config add`, then choose `fuseki`; or `gridpnt config add NAME --type fuseki --host HOST --dataset NAME` |

## Quick start

```ini
[people]
type = fuseki
host = localhost               ; http://localhost:3030/people/sparql
dataset = people
```

```sh
gridpnt people
```

A Fuseki that asks you to sign in takes `user`, with the password from
`SPARQL_PASSWORD`, which is never stored in `connections.ini`
([Credentials](../connections.md#credentials)):

```ini
[people_prod]
type = fuseki
host = https://fuseki.example.com/fuseki   ; behind a proxy, at a path
dataset = people
user = reader
```

```sh
export SPARQL_PASSWORD='your-password'
gridpnt people_prod
```

A bare host name gets port 3030, with HTTPS unless it is this machine. A
URL keeps its own scheme and port, and `/DATASET/sparql` goes after any
path it has.

## Sign-in methods

gridpnt uses `SPARQL_TOKEN` when it is set, otherwise `user` with
`SPARQL_PASSWORD`, otherwise nothing. It signs in with HTTP Basic or a
bearer token only.

### Password

HTTP Basic sign-in. `user` names the user and `SPARQL_PASSWORD` holds the
password, which is then required. Give the user read access to the
dataset only.

### Token

`SPARQL_TOKEN` holds a token, sent as `Authorization: Bearer TOKEN`, for a
Fuseki behind a proxy that takes one. It wins over `user` when both are
set.

### No sign-in

A Fuseki without authentication, such as one on your machine, needs
neither.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `fuseki` or `jena` | required |
| `host` | The server: a host name, or an `https://` or `http://` URL | required, unless `endpoint` is set |
| `port` | Port, when `host` has none | 3030 for a bare name; the scheme's own for a URL |
| `dataset` | The dataset to query: letters, digits, `.`, `_` and `-` (`repository` or `database` is read the same way) | required, unless `endpoint` is set |
| `endpoint` | The whole query endpoint URL, used instead of `host` and `dataset`, such as `http://localhost:3030/people/query` | built from `host` |
| `user` | User for HTTP Basic sign-in, with `SPARQL_PASSWORD` | none |
| `sslmode` | `disable` allows plain HTTP to a server on another machine; `require` makes a bare name use HTTPS even on this one | HTTPS, except for this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated class IRIs: the only classes the catalog lists | the classes in the dataset |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only sends SPARQL queries, never updates | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

`auth`, `region` and `profile` are read as for every SPARQL endpoint, but
`auth = iam` is for [Amazon Neptune](neptune.md) only.
Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)).

## What you can query

The catalog lists the classes in the dataset and, under each, the
predicates its instances use. A query is one SPARQL 1.1 query:

```sparql
PREFIX foaf: <http://xmlns.com/foaf/0.1/>
SELECT ?person ?name
WHERE { ?person a foaf:Person ; foaf:name ?name }
ORDER BY ?name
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
