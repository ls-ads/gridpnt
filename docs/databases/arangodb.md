# ArangoDB

ArangoDB is a multi-model database: documents, graphs and key-value data
in one. gridpnt runs AQL through its HTTP cursor API, over HTTP or HTTPS.

| | |
|---|---|
| Connection type | `arangodb` (also `arango`) |
| Query language | AQL |
| Default port | 8529 |
| Read-only on the server | No: sign in as a user with read-only (`ro`) access to the database |
| Write mode | Not available: gridpnt only reads from ArangoDB |
| Wizard | `gridpnt config add`, then choose `arangodb`; or `gridpnt config add NAME --type arangodb --host URL --database DB --user USER` |

## Quick start

```ini
[arango]
type = arangodb
host = https://arango.example.com
database = shop            ; _system by default
user = reader
```

gridpnt never stores the password. Export it before you open the
connection:

```sh
export ARANGO_PASSWORD='your-password'
gridpnt arango
```

## Sign-in methods

### Password

`user` and the password from `ARANGO_PASSWORD`, sent as HTTP Basic
authentication. With `user` set, the password is required. A user with
read-only (`ro`) access to the database keeps gridpnt read-only on the
server too.

### Token

When `ARANGO_TOKEN` is set, gridpnt sends it as a bearer token (a JWT)
instead. It wins over `ARANGO_PASSWORD`.

### No credentials

A server with authentication turned off needs none: leave `user` out.

`password =`, `token =` and `bearer =` in `connections.ini` are refused.
See [Credentials](../connections.md#credentials).

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `arangodb` or `arango` | required |
| `host` | A host name (port 8529 added), or an `http://` or `https://` URL | required |
| `port` | TCP port | 8529; an `https://` URL without a port uses 443 |
| `database` | The database to query; `db` is the same setting | `_system` |
| `user` | User for HTTP Basic authentication, with `ARANGO_PASSWORD` | none |
| `sslmode` | `require` (also `verify-full`), `prefer` or `disable` for a host name | HTTPS, or plain HTTP to this machine |
| `trust_server_certificate` | `on` skips the certificate check, for self-signed test servers only | `off` |
| `pin` | Comma-separated collection names: the only ones listed | every collection |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from ArangoDB | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store
(`ssl_ca` is not read for ArangoDB); see [TLS](../connections.md#tls) and
[Proxies](../connections.md#proxies).

## What you can query

The catalog shows the database's collections (not the system ones), each
marked document or edge, then fields with their types, sampled from 50
documents when you open one.

Queries are AQL, one query at a time:

```text
FOR o IN orders
  FILTER o.status == "shipped" AND o.total > 100
  SORT o.total DESC
  LIMIT 20
  RETURN { id: o._key, customer: o.customer, total: o.total }
```

A query starts with `FOR`, `RETURN`, `LET` or `WITH` (whose collection
list must be followed by `FOR`, `LET` or `RETURN`). The read-only check
refuses the data-modification operations `INSERT`, `UPDATE`, `REPLACE`,
`REMOVE` and `UPSERT` anywhere outside strings and quoted names (unless
the word is an attribute after `.`), user-defined functions
(`group::name`), `CALL` and `APPLY`, `;`, comments and unquoted non-ASCII
text. AQL's own functions cannot change data. See [Safety](../safety.md).

## In your editor

`gridpnt lsp` reads AQL with an engine of its own. Completion offers
collections, the variables in scope and, after `doc.`, the attributes
sampled from the collection a `FOR` iterates; variables can be renamed;
a collection the cache does not have is marked; and formatting puts each
operation on a line of its own, indented under its `FOR`. See
[Your editor](../editor.md#aql-and-surrealql).

## Notes

- **Limits.** Results come in batches of up to 1,000, and gridpnt stops
  asking one row past the row cap (10,000 rows, a preview 1,000); a cursor
  left open is deleted.
- **Timeout and cancel.** Each query carries `maxRuntime`, so ArangoDB
  kills it at gridpnt's time limit, and `Ctrl-c` finds it in the running
  queries and kills it on the server.
- **Values.** Each top-level attribute is a column, in the order ArangoDB
  sends them; nested objects and arrays show as JSON. A query that returns
  plain values has one `value` column.
- **Privacy mode.** Agents see column names only when the query returns an
  object it writes out (`RETURN { name: o.name }`) or whole documents of a
  collection. Otherwise, and for computed names (`{ [x]: y }`, `ZIP`,
  `JSON_PARSE`), the columns go by position, since their names could be
  stored values. See [privacy mode](../connections.md#privacy-mode).
- **The catalog is remembered** between runs. Press `R` on a collection to
  re-read it.

## See also

- [SurrealDB](surrealdb.md), [Neo4j](neo4j.md) and [MongoDB](mongodb.md).
