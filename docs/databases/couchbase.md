# Couchbase

Couchbase is a distributed document database. gridpnt sends SQL++ (also
called N1QL) to its query service over HTTP or HTTPS, and asks the
service to run every request read-only.

| | |
|---|---|
| Connection type | `couchbase` (also `cb` and `n1ql`) |
| Query language | SQL++ (N1QL) |
| Default port | 8093, or 18093 over TLS |
| Read-only on the server | Yes: every request carries `readonly: true`, so the query service refuses writes |
| Write mode | Not available: gridpnt only reads from Couchbase |
| Wizard | `gridpnt config add`, then choose `couchbase`; or `gridpnt config add NAME --type couchbase --host HOST --user USER --bucket BUCKET --bucket-scope SCOPE` |

## Quick start

```ini
[travel]
type = couchbase
host = cb.example.com      ; https://cb.example.com:18093
bucket = travel-sample     ; optional, with scope: where names in queries resolve
scope = inventory
user = reader
```

gridpnt never stores the password. Export it before you open the
connection:

```sh
export COUCHBASE_PASSWORD='your-password'
gridpnt travel
```

## Sign-in methods

### Password

The usual choice: `user` and the password from `COUCHBASE_PASSWORD`, sent
as HTTP Basic authentication. With `user` set, the password is required.
A user that may only read and query the buckets it needs is enough, since
`readonly: true` stops writes either way.

### Bearer token

When `COUCHBASE_TOKEN` is set, gridpnt sends it as a bearer token instead
of a password, for a cluster set up to accept tokens. It wins over
`COUCHBASE_PASSWORD`.

### No credentials

With neither `user` nor `COUCHBASE_TOKEN`, gridpnt sends no credentials.

`password =` and `token =` in `connections.ini` are refused. See
[Credentials](../connections.md#credentials).

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `couchbase` or `cb` | required |
| `host` | A host name (the query service's port is added), or an `http://` or `https://` URL. `couchbase://` addresses are refused: gridpnt talks to the query service over HTTP | required |
| `port` | The query service's port | 8093 over HTTP, 18093 over HTTPS; an `https://` URL without a port uses 443 |
| `bucket`, `scope` | Together, where names without a bucket resolve (the query context `default:bucket.scope`); set both or neither | none |
| `user` | User for HTTP Basic authentication, with `COUCHBASE_PASSWORD` | none |
| `sslmode` | `require` (also `verify-full`), `prefer` or `disable` for a host name | HTTPS, or plain HTTP to this machine |
| `trust_server_certificate` | `on` skips the certificate check, for self-signed test servers only | `off` |
| `pin` | Comma-separated bucket names: the only ones listed | every bucket |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from Couchbase | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Bucket and scope names may not hold a backtick. Certificates are checked
against your operating system's trust store, so a private certificate
authority must be added there (`ssl_ca` is not read for Couchbase). See
[TLS](../connections.md#tls) and [Proxies](../connections.md#proxies).

## What you can query

The catalog shows buckets, then their scopes (including `_default`), then
collections, then fields with their types, which Couchbase's `INFER`
learns from 50 documents without returning any values.

Queries are SQL++, one statement at a time:

```sql
SELECT a.name, a.icao, a.country
FROM `travel-sample`.inventory.airline AS a
WHERE a.country = "France"
ORDER BY a.name
LIMIT 20
```

With `bucket` and `scope` set, `FROM airline` is enough.

The read-only check is gridpnt's SQL check: `SELECT`, `WITH` and
`EXPLAIN` of a read run, one statement at a time. It refuses writes
(`INSERT`, `UPSERT`, `UPDATE`, `DELETE`, `MERGE`), DDL such as
`CREATE INDEX`, advancing a sequence (`NEXT VALUE FOR`, `NEXTVAL FOR`) and
a second statement; Couchbase itself refuses writes, sequences and
`EXECUTE FUNCTION` in a read-only request. `USE KEYS "key"` works. An
array of strings in brackets, as in `USE KEYS ["a", "b"]` or
`IN ["a", "b"]`, is refused, since brackets quote a name in other SQL
dialects: write one key per `USE KEYS`, or `x = "a" OR x = "b"`. See
[Safety](../safety.md).

## In your editor

`gridpnt lsp` reads SQL++: completion offers a collection by its whole
path, bucket, scope and collection, with any part that needs it in
backticks, and after an alias and a `.`, the collection's sampled fields.
The variables that `ANY ... SATISFIES`, `ARRAY ... FOR` and `LET` bind are
known, and since the catalog only samples documents, a field missing from
the sample is never flagged unknown. A `.n1ql` or `.sqlpp` file opens as
SQL++. The functions users created are read from `system:functions` and
added to the built-in list. See [Your editor](../editor.md#sql).

## Notes

- **Limits.** Results are read as they arrive, and reading stops one row
  past the row cap (10,000 rows, a preview 1,000). Each request carries
  `timeout`, so Couchbase stops it at gridpnt's time limit.
- **Cancel.** `Ctrl-c` stops waiting and asks Couchbase to stop the
  request through `/admin/active_requests`, which only administrators may
  do; otherwise the request's own `timeout` stops it.
- **Values.** `SELECT *` shows the documents' fields as columns; nested
  objects and arrays show as JSON.
- **The catalog is remembered** between runs. Press `R` on a bucket, scope
  or collection to re-read it.

## See also

- [Apache CouchDB](couchdb.md) and [MongoDB](mongodb.md), other document
  stores.
