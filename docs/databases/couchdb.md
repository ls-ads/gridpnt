# Apache CouchDB

Apache CouchDB is a document database with an HTTP API. gridpnt reads it
with Mango queries, which it sends to CouchDB's `_find` endpoint over HTTP
or HTTPS.

| | |
|---|---|
| Connection type | `couchdb` (also `couch`) |
| Query language | Mango: one JSON find |
| Default port | 5984 |
| Read-only on the server | Yes: gridpnt sends only `_find` queries, which cannot write, and reads the database list and its own session |
| Write mode | Not available: gridpnt only reads from CouchDB |
| Wizard | `gridpnt config add`, then choose `couchdb`; or `gridpnt config add NAME --type couchdb --host URL --database DB --user USER` |

## Quick start

```ini
[couch]
type = couchdb
host = https://couch.example.com
database = people      ; optional: for finds that name no database
user = reader
```

gridpnt never stores the password. Export it before you open the
connection:

```sh
export COUCHDB_PASSWORD='your-password'
gridpnt couch
```

## Sign-in methods

### Password

`user` and the password from `COUCHDB_PASSWORD`, sent as HTTP Basic
authentication. With `user` set, the password is required. A user who is
a member of the databases it reads, and not an admin, is enough.

### Bearer token

When `COUCHDB_TOKEN` is set, gridpnt sends it as a bearer token instead,
for a server that accepts JSON Web Tokens. It wins over
`COUCHDB_PASSWORD`.

### No credentials

A database open to all readers needs none: leave `user` out.

`password =`, `token =` and `bearer =` in `connections.ini` are refused.
See [Credentials](../connections.md#credentials).

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `couchdb` or `couch` | required |
| `host` | A host name (port 5984 added), or an `http://` or `https://` URL | required |
| `port` | TCP port | 5984; an `https://` URL without a port uses 443 |
| `database` | Database for finds that name none, and listed when the user may not list databases; `db` is the same setting | none |
| `user` | User for HTTP Basic authentication, with `COUCHDB_PASSWORD` | none |
| `sslmode` | `require` (also `verify-full`), `prefer` or `disable` for a host name | HTTPS, or plain HTTP to this machine |
| `trust_server_certificate` | `on` skips the certificate check, for self-signed test servers only | `off` |
| `pin` | Comma-separated database names: the only ones listed, and the list itself when the user may not see it | every database |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from CouchDB | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

A database name follows CouchDB's rule: a lower-case letter, then
lower-case letters, digits and `_ $ ( ) + - /`. Certificates are checked
against your operating system's trust store (`ssl_ca` is not read for
CouchDB); see [TLS](../connections.md#tls) and
[Proxies](../connections.md#proxies).

## What you can query

The catalog shows databases (not CouchDB's own, whose names start with
`_`), then fields with their types, sampled from 50 documents when you
open one. CouchDB 3 lists databases only to server admins and answers
anyone else as if the password were wrong. When the session itself is
good, gridpnt shows `database` and the pins instead, so set them to the
databases the user may read.

A query is one JSON object:

```json
{"database": "people", "selector": {"age": {"$gt": 40}}, "fields": ["_id", "name", "age"], "limit": 50}
```

`selector` is required. The other keys are CouchDB's own read options
(`fields`, `sort`, `limit`, `skip`, `use_index`, `bookmark`, `r`,
`stale`, `update`, `stable`, `execution_stats`, `conflicts`) and gridpnt's
`database`, which picks the database; without it the find runs in the
connection's `database`. The read-only check refuses unknown or repeated
keys, values of the wrong type, a database name CouchDB would not accept
and text after the object. `_find` itself cannot write. See
[Safety](../safety.md).

## Notes

- **Limits.** gridpnt asks for at most one document past the row cap
  (CouchDB's own default is 25), lowering a larger `limit`, and reads the
  reply as it arrives.
- **Cancel.** `Ctrl-c` stops waiting; CouchDB finishes the find on its
  own.
- **Values.** Each top-level field is a column, in the order CouchDB sends
  them; nested objects and arrays show as JSON.
- **The catalog is remembered** between runs. Press `R` on a database to
  re-read it.

## See also

- [Couchbase](couchbase.md) and [MongoDB](mongodb.md), other document
  stores.
