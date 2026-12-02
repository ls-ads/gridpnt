# Trino and Starburst

gridpnt reads Trino through its client REST API (`/v1/statement`) over
HTTP(S). Starburst Enterprise and Starburst Galaxy run Trino, so they are
reached the same way, with `type = trino`.

| | |
|---|---|
| Connection type | `trino` |
| Query language | SQL (Trino dialect) |
| Default port | 443 over HTTPS, 8080 over plain HTTP |
| Read-only on the server | No: Trino has no read-only session, so use a user whose access control allows only reads |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add`, then choose `trino`; or `gridpnt config add NAME --type trino --host HOST` |

## Quick start

```ini
[trino_prod]
type = trino
host = https://trino.example.com:8443
user = analyst
catalog = iceberg        ; optional default catalog
schema = sales           ; optional default schema
```

```sh
export TRINO_PASSWORD=your-password
gridpnt trino_prod
```

## Sign-in methods

gridpnt sends `TRINO_TOKEN` if it is set, else a password if one is set,
else no credentials at all. `PRESTO_TOKEN` and `PRESTO_PASSWORD` work in
place of the `TRINO_` names.

### Password

For password authentication on the coordinator (LDAP, a password file, or
Starburst Galaxy's user and password): `user` with `TRINO_PASSWORD`, sent as
HTTP Basic authentication. Trino normally accepts passwords only over
HTTPS.

### Bearer token

For JWT or OAuth 2.0 authentication on the coordinator: put the token in
`TRINO_TOKEN`. gridpnt sends it as a bearer token and does not renew it.

### No authentication

A coordinator without authentication needs only a user name, which Trino
uses for access control. It is `user`, else `TRINO_USER`, `PRESTO_USER`,
`USER` or `USERNAME`, else `gridpnt`.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `trino` (`presto` sends Presto's headers instead; see [Presto](presto.md)) | required |
| `host` | Coordinator address: a host name, or an `https://` or `http://` URL | required |
| `port` | Port, when `host` has none | 443 over HTTPS, 8080 over HTTP; a URL without a port uses its scheme's port |
| `user` | User name sent with every request (`X-Trino-User`) | `TRINO_USER`, `PRESTO_USER`, `USER`, `USERNAME`, else `gridpnt` |
| `catalog` (or `database`) | Catalog that unqualified names resolve in | none |
| `schema` | Schema that unqualified names resolve in | none |
| `role` | Sent as `X-Trino-Role`, such as `system=ROLE{analyst}` | none |
| `protocol` | `presto` sends Presto's headers from a `type = trino` connection | `trino` |
| `sslmode` | `require` (also `verify-full`), `prefer` or `disable` | HTTPS, or plain HTTP for this machine |
| `trust_server_certificate` | `on` skips certificate checks, for a self-signed test server only | `off` |
| `pin` | Comma-separated `catalog` or `catalog.schema` names: the only parts of the catalog gridpnt lists | everything |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` allows confirmed writes and DDL in the terminal interface ([write mode](../connections.md#write-mode)) | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

A bare host name gets HTTPS unless it is this machine. Plain `http://` to
another machine is refused unless you set `sslmode = disable`. Certificates
are checked against your operating system's trust store; see
[TLS](../connections.md#tls) and [Proxies](../connections.md#proxies).
`password` and `token` are refused in `connections.ini`
([Credentials](../connections.md#credentials)).

## What you can query

The catalog lists catalogs, schemas (without `information_schema`), tables
and views, then columns with their types. Tables come from each catalog's
`information_schema`, or from `SHOW TABLES` for a connector without one.

Queries are Trino SQL, one statement at a time, across any catalog the
coordinator has:

```sql
SELECT o.orderpriority, count(*) AS orders
FROM tpch.tiny.orders AS o
GROUP BY o.orderpriority
ORDER BY o.orderpriority
```

The read-only check lets through `SELECT`, `WITH`, `VALUES`, `SHOW`,
`DESCRIBE` and `EXPLAIN`, and refuses writes, DDL, `CALL`, `SET SESSION`,
`USE` and transactions. Trino has no read-only session, so the coordinator's
access control is the real limit. See
[the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads Trino SQL: `UNNEST ... WITH ORDINALITY`, whose columns
complete, `MATCH_RECOGNIZE`, lambdas, `ROW`, `MAP` and `ARRAY` types,
`FOR VERSION AS OF`, every form of `SHOW` and `DESCRIBE`, and
`EXPLAIN (TYPE ...)`. The `information_schema` views and the
`system.runtime` and `system.metadata` tables are offered with what each
holds, and never flagged unknown. Code actions add `LIMIT 100` to a query
with no limit, and write it as `FETCH FIRST` and back. Functions are read
with `SHOW FUNCTIONS`. Trino reads every name in lower case, quoted or
not, so a code action that quotes a name writes it in lower case. Presto,
Athena and Starburst are read the same way.
See [Your editor](../editor.md#sql).

## Notes

- **Limits.** A result keeps the first 10,000 rows or about 16 MiB, and the
  status line says TRUNCATED when it is cut short.
- **Cancel.** `Ctrl-c`, quitting, the 10-minute timeout, and stopping early
  at the row cap all ask the coordinator to end the query.
- **Credentials stay put.** gridpnt follows the coordinator's next-page
  links only on the same scheme, host and port, so a token is never sent
  elsewhere.
- **Starburst Galaxy** shows each cluster's address and the user name to
  sign in with in its connection details; use them as `host` and `user`,
  with your password in `TRINO_PASSWORD`.

## See also

- [Presto](presto.md), the project Trino came from.
- [Amazon Athena](athena.md), which runs a Trino-based engine.
