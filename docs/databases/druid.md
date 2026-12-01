# Apache Druid

gridpnt reads Apache Druid through its SQL API, on the Router or a Broker,
and reads each reply as it arrives.

| | |
|---|---|
| Connection type | `druid` |
| Query language | SQL (Druid SQL) |
| Default port | 8888 (the Router) |
| Read-only on the server | Yes: Druid's SQL query API cannot write |
| Write mode | Not available |
| Wizard | `gridpnt config add`, then choose `druid`; or `gridpnt config add NAME --type druid --host URL` |

## Quick start

```ini
[events]
type = druid
host = https://druid.example.com   ; the Router (or a Broker)
user = analyst                     ; optional; password from DRUID_PASSWORD
```

```sh
export DRUID_PASSWORD=your-password
gridpnt events
```

A local Druid needs only `host = localhost`, which uses plain HTTP on port
8888.

## Sign-in methods

gridpnt sends `DRUID_TOKEN` if it is set, else `user` with
`DRUID_PASSWORD`, else nothing.

### User and password

For Druid's basic security: set `user` and export `DRUID_PASSWORD`. They
go in an HTTP Basic header. Give the user READ permission on the
datasources it needs and nothing more.

### Bearer token

For a cluster that takes bearer tokens, export `DRUID_TOKEN`; it is sent
as `Authorization: Bearer` and used even when `user` is set.

### No authentication

A cluster without authentication needs neither.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `druid` | required |
| `host` | The Router's or a Broker's address: a host name, or an `https://` or `http://` URL | required |
| `port` | Port, when `host` has none | 8888 for a host name; a URL without a port uses its scheme's port |
| `user` | User for HTTP Basic authentication | none |
| `sslmode` | `require` (also `verify-full`), `prefer` or `disable` | HTTPS, or plain HTTP for this machine |
| `trust_server_certificate` | `on` skips certificate checks, for a self-signed test server only | `off` |
| `pin` | Comma-separated `schema` or `schema.table` names: the only parts of the catalog gridpnt lists | everything |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from Druid | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

A bare host name gets HTTPS unless it is this machine. Plain `http://` to
another machine is refused unless you set `sslmode = disable`. Certificates
are checked against your operating system's trust store; see
[TLS](../connections.md#tls) and [Proxies](../connections.md#proxies).
`password` and `token` are refused in `connections.ini`
([Credentials](../connections.md#credentials)).

## What you can query

The catalog is Druid's `INFORMATION_SCHEMA`: schemas such as `druid` (your
datasources), `lookup`, `sys` and `view`, their tables, and columns with
Druid's SQL types and `not null`.

Queries are Druid SQL, one statement at a time:

```sql
SELECT channel, count(*) AS edits
FROM wikipedia
WHERE __time >= CURRENT_TIMESTAMP - INTERVAL '1' DAY
GROUP BY channel
ORDER BY edits DESC
```

The read-only check lets through `SELECT` and `WITH` queries and refuses
everything else, `EXPLAIN PLAN FOR` included, since it does not know that
form. Druid's SQL query API cannot write in any case: ingestion (`INSERT`
and `REPLACE`) goes through a separate task API that gridpnt never calls.
See [the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads Druid SQL with Calcite's grammar, which reserves most
of standard SQL's words, so a column called `user`, `value` or `timestamp`
completes in double quotes. It reads `__time` and the functions on it,
such as `TIME_FLOOR`, and SQL-based ingestion (`PARTITIONED BY`,
`CLUSTERED BY`), which it formats though gridpnt never runs it.

For a query of a datasource that does not name `__time`, a code action
adds `__time >= CURRENT_TIMESTAMP - INTERVAL '1' DAY` to its `WHERE`, so
Druid reads only the last day's segments. The `INFORMATION_SCHEMA` and
`sys` schemas are never flagged unknown, and functions are read from
`INFORMATION_SCHEMA.ROUTINES`, on Druid 27 and later. See
[Your editor](../editor.md#sql).

## Notes

- **Limits.** Druid is asked to stop one row past the 10,000-row cap
  (`sqlOuterLimit`), and reading stops there too.
- **Cancel.** Each query carries its own ID and gridpnt's 10-minute timeout;
  `Ctrl-c` asks Druid to stop it.
- **Profiling** is not offered: Druid counts distinct values approximately
  unless a query asks otherwise.

## See also

- [Apache Pinot](pinot.md), another real-time analytics store.
