# libSQL and Turso

libSQL is the fork of SQLite behind Turso. gridpnt reaches a libSQL server
(`sqld`) or a Turso database over HTTPS, sending each query through the
Hrana protocol's `/v2/pipeline` endpoint.

| | |
|---|---|
| Connection type | `libsql` (also `turso`) |
| Query language | SQL (SQLite dialect) |
| Default port | 443 over HTTPS; 8080 for a bare host name on this machine, which uses plain HTTP |
| Read-only on the server | Yes: every query runs in a `BEGIN READONLY` transaction that is then rolled back |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add NAME --type turso --host libsql://DATABASE-ORG.turso.io` |

## Quick start

```ini
[turso_prod]
type = turso
host = libsql://mydb-org.turso.io
```

```sh
export TURSO_AUTH_TOKEN='your-database-token'
gridpnt turso_prod
```

Turso's command-line tool makes a token for one database with
`turso db tokens create mydb`; add `--read-only` for a token that cannot
write. `gridpnt config add` with no flags starts the wizard; choose
`libsql`.

## Sign-in methods

Secrets come from the environment only
([Credentials](../connections.md#credentials)).

### Token

- Export `TURSO_AUTH_TOKEN`, or else `LIBSQL_AUTH_TOKEN`. gridpnt sends it
  as a bearer token.

### None

A local `sqld` started without authentication needs nothing:

```ini
[local_sqld]
type = libsql
host = 127.0.0.1
```

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `libsql` or `turso` | required |
| `host` | `libsql://NAME`, `https://NAME`, `http://NAME` or a bare name. `libsql://` means HTTPS, or plain HTTP for this machine | required |
| `port` | Port, when `host` has none | the scheme's own (443 for HTTPS); 8080 for a bare name reached over plain HTTP |
| `sslmode` | `disable` allows plain HTTP to a server on another machine; `require` makes a bare name or `libsql://` use HTTPS even on this one | HTTPS, except for this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated table names: the only ones the catalog lists | every table |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` allows confirmed writes and DDL in the terminal interface ([write mode](../connections.md#write-mode)) | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)).

## What you can query

The catalog lists tables and views, then columns with their declared type,
`pk`, `not null` and `fk -> target`. Internal tables (`sqlite_`,
`_litestream_` and `libsql_` names) are left out.

```sql
SELECT id, email, created_at
FROM users
ORDER BY created_at DESC
LIMIT 20
```

The read-only check refuses writes, DDL, `PRAGMA`, `ATTACH` and anything
it does not recognise. The server then runs each read inside
`BEGIN READONLY`, and gridpnt also refuses a reply that says rows were
written. See [Safety](../safety.md).

## Notes

- **Rows** stop at the row cap or about 16 MiB of values. Binary values show
  as `<blob N bytes>`.
- **Cancel.** `Ctrl-c` and the timeout stop gridpnt waiting at once; a
  query already running on the server may finish there.
- **Write mode** sends a confirmed statement on its own, without the
  read-only transaction.
- **The catalog is remembered** between runs. Press `R` on a table to
  re-read it.

## See also

- [SQLite](sqlite.md)
- [Cloudflare D1](d1.md)
- [rqlite](rqlite.md)
