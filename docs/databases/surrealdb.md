# SurrealDB

SurrealDB is a multi-model database: documents, graph relations and
key-value records in one. gridpnt sends SurrealQL to its `/sql` endpoint
over HTTP or HTTPS.

| | |
|---|---|
| Connection type | `surrealdb` (also `surreal`) |
| Query language | SurrealQL |
| Default port | 8000 |
| Read-only on the server | No: sign in as a user with the `VIEWER` role |
| Write mode | Not available: gridpnt only reads from SurrealDB |
| Wizard | `gridpnt config add`, then choose `surrealdb`; or `gridpnt config add NAME --type surrealdb --host URL --namespace NS --database DB --user USER --auth-level database` |

## Quick start

```ini
[surreal]
type = surrealdb
host = https://surreal.example.com
namespace = app
database = main
user = reader
auth_level = database      ; where the user is defined
```

gridpnt never stores the password. Export it before you open the
connection:

```sh
export SURREALDB_PASSWORD='your-password'
gridpnt surreal
```

## Sign-in methods

### Password

`user` and the password from `SURREALDB_PASSWORD`, sent as HTTP Basic
authentication. With `user` set, the password is required. `auth_level`
says where the user is defined, as the SurrealDB CLI's `--auth-level`
does:

- `root` (the default): a root user;
- `namespace` (or `ns`): a user of `namespace`;
- `database` (or `db`): a user of `database` in `namespace`.

The safest is a database user with only the `VIEWER` role, created in
SurrealQL with
`DEFINE USER reader ON DATABASE PASSWORD 'your-password' ROLES VIEWER`.

### Token

When `SURREALDB_TOKEN` is set, gridpnt sends it as a bearer token instead
of a password. A token carries its own namespace and database, so
`auth_level` is not used. It wins over `SURREALDB_PASSWORD`.

### No credentials

A server started without authentication needs none: leave `user` out.

`password =`, `token =` and `bearer =` in `connections.ini` are refused.
See [Credentials](../connections.md#credentials).

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `surrealdb` or `surreal` | required |
| `host` | A host name (port 8000 added), or an `http://` or `https://` URL. `ws://` addresses are refused: gridpnt uses HTTP | required |
| `port` | TCP port | 8000; an `https://` URL without a port uses 443 |
| `namespace` | Namespace queries run in; `ns` is the same setting | required |
| `database` | Database queries run in; `db` is the same setting | required |
| `user` | User for HTTP Basic authentication, with `SURREALDB_PASSWORD` | none |
| `auth_level` | `root`, `namespace` (`ns`) or `database` (`db`): where `user` is defined | `root` |
| `sslmode` | `require` (also `verify-full`), `prefer` or `disable` for a host name | HTTPS, or plain HTTP to this machine |
| `trust_server_certificate` | `on` skips the certificate check, for self-signed test servers only | `off` |
| `pin` | Comma-separated table names: the only ones listed | every table |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from SurrealDB | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Namespace and database names may not hold `/` or control characters.
Certificates are checked against your operating system's trust store
(`ssl_ca` is not read for SurrealDB); see [TLS](../connections.md#tls) and
[Proxies](../connections.md#proxies).

## What you can query

The catalog shows the database's tables, from `INFO FOR DB`, each marked
schemafull or schemaless. Under a table are its defined fields and their
types, from `INFO FOR TABLE`, or for a schemaless table the fields of 50
sampled records.

Queries are SurrealQL, one statement at a time:

```text
SELECT name, age, ->knows->person.name AS friends
FROM person
WHERE age >= 18
ORDER BY age DESC
LIMIT 20
```

The read-only check lets through `SELECT` (but not `LIVE SELECT`),
`INFO FOR ...` and `SHOW CHANGES FOR TABLE ...`. Anywhere outside strings
and quoted names it refuses words that write, define or change the
session (`CREATE`, `UPDATE`, `UPSERT`, `DELETE`, `INSERT`, `RELATE`,
`DEFINE`, `REMOVE`, `ALTER`, `REBUILD`, `ACCESS`, `USE`, `LET`, `BEGIN`,
`COMMIT`, `CANCEL`, `KILL`, `LIVE`, `SLEEP`, `OPTION`, `THROW`), since a
subquery such as `(CREATE person)` writes. It also refuses custom
functions (`fn::`), network functions (`http::`), `api::`, `ml::`,
`file::` and `sequence::` functions, embedded JavaScript, file pointers
and the methods that write files, `;`, comments, and unquoted non-ASCII
text. A regex literal (`/^A/`) may not hold quotes, `;`, `#` or line
breaks, since SurrealDB could then read the text around it differently.
See [Safety](../safety.md).

## In your editor

`gridpnt lsp` reads SurrealQL with an engine of its own. Completion
offers tables, the fields of the tables a `SELECT` reads, and namespaced
functions such as `string::len`; a table the cache does not have is
marked; and formatting puts each clause of a `SELECT` on a line of its
own. A `LET` parameter is followed through the rest of its statement,
though the read-only check above refuses `LET` itself. gridpnt runs one
statement at a time, so a `LET` in another statement sets nothing: a
parameter with no `LET` before it in its own statement is marked, since
SurrealDB reads it as `NONE`. See
[Your editor](../editor.md#aql-and-surrealql).

## Notes

- **Timeout.** gridpnt adds a `TIMEOUT` clause for its own time limit to
  a `SELECT`, so SurrealDB stops the query then too. If SurrealDB cannot
  parse the query with the clause, gridpnt sends it as you wrote it, so
  the error names your own mistake.
- **Limits.** The reply is read as it arrives, and reading stops one row
  past the row cap (10,000 rows, a preview 1,000).
- **Cancel.** `Ctrl-c` stops waiting; a `SELECT` ends at its `TIMEOUT`.
- **Values.** Each top-level field is a column; record ids show as text,
  nested objects and arrays as JSON.
- **Versions.** SurrealDB 1.x and 2.x and later: gridpnt sends the
  namespace and database headers in both spellings.
- **Privacy mode.** When field names may come from stored values, as with
  `SELECT VALUE` or `x.*`, agents see the columns by position. See
  [privacy mode](../connections.md#privacy-mode).
- **The catalog is remembered** between runs. Press `R` on a table to
  re-read it.

## See also

- [ArangoDB](arangodb.md) and [Neo4j](neo4j.md), other databases with
  graph queries.
