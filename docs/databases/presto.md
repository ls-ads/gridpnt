# Presto

gridpnt reads Presto (PrestoDB) through the same client REST API
(`/v1/statement`) it uses for Trino, sending Presto's own `X-Presto-*`
headers instead of Trino's.

| | |
|---|---|
| Connection type | `presto` |
| Query language | SQL (Presto dialect) |
| Default port | 443 over HTTPS, 8080 over plain HTTP |
| Read-only on the server | No: Presto has no read-only session, so use a user whose access control allows only reads |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add`, then choose `presto`; or `gridpnt config add NAME --type presto --host HOST` |

## Quick start

```ini
[presto_prod]
type = presto
host = https://presto.example.com:8443
user = analyst
catalog = hive           ; optional default catalog
schema = sales           ; optional default schema
```

```sh
export PRESTO_PASSWORD=your-password
gridpnt presto_prod
```

`gridpnt config add` with no flags starts the wizard; choose `presto` and
it saves `type = presto`, which sends Presto's headers. A `type = trino`
connection sends Trino's; add `protocol = presto` (`--protocol presto`) to
send Presto's from it instead.

## Sign-in methods

gridpnt sends a token if one is set, else a password if one is set, else no
credentials at all. Each is read from the `TRINO_` variable first, then the
`PRESTO_` one.

### Password

For password authentication on the coordinator, such as LDAP: `user` with
`PRESTO_PASSWORD` (or `TRINO_PASSWORD`), sent as HTTP Basic authentication.

### Bearer token

For JWT authentication on the coordinator: put the token in `PRESTO_TOKEN`
(or `TRINO_TOKEN`). gridpnt sends it as a bearer token and does not renew
it.

### No authentication

A coordinator without authentication needs only a user name, which Presto
uses for access control. It is `user`, else `TRINO_USER`, `PRESTO_USER`,
`USER` or `USERNAME`, else `gridpnt`.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `presto` | required |
| `host` | Coordinator address: a host name, or an `https://` or `http://` URL | required |
| `port` | Port, when `host` has none | 443 over HTTPS, 8080 over HTTP; a URL without a port uses its scheme's port |
| `user` | User name sent with every request (`X-Presto-User`) | `TRINO_USER`, `PRESTO_USER`, `USER`, `USERNAME`, else `gridpnt` |
| `catalog` (or `database`) | Catalog that unqualified names resolve in | none |
| `schema` | Schema that unqualified names resolve in | none |
| `role` | Sent as `X-Presto-Role` | none |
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
and views, then columns with their types.

Queries are Presto SQL, one statement at a time:

```sql
SELECT region, count(*) AS orders
FROM hive.sales.orders
GROUP BY region
ORDER BY orders DESC
```

The read-only check lets through `SELECT`, `WITH`, `VALUES`, `SHOW`,
`DESCRIBE` and `EXPLAIN`, and refuses writes, DDL, `CALL`, `SET SESSION`,
`USE` and transactions. Presto has no read-only session, so the
coordinator's access control is the real limit. See
[the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads Presto's SQL with the Trino dialect, as for
[Trino](trino.md#in-your-editor).

## Notes

- **Limits.** A result keeps the first 10,000 rows or about 16 MiB, and the
  status line says TRUNCATED when it is cut short.
- **Cancel.** `Ctrl-c`, quitting, the 10-minute timeout, and stopping early
  at the row cap all ask the coordinator to end the query.
- **Credentials stay put.** gridpnt follows the coordinator's next-page
  links only on the same scheme, host and port.

## See also

- [Trino and Starburst](trino.md).
- [Amazon Athena](athena.md).
