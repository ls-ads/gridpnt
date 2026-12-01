# QuestDB

QuestDB is a time-series database queried with SQL. gridpnt runs queries
through its HTTP API (`/api/v1/sql/execute`, or `/exec` on servers without
it), with a server-side timeout and a cancel that stops the query on the
server.

| | |
|---|---|
| Connection type | `questdb` |
| Query language | SQL (QuestDB dialect) |
| Default port | 9000 |
| Read-only on the server | No: the HTTP API runs any statement. Make the server read-only (`http.security.readonly`) or, on QuestDB Enterprise, use a user that can only read |
| Write mode | Not available: gridpnt only reads from QuestDB |
| Wizard | `gridpnt config add`, then choose `questdb`; or `gridpnt config add NAME --type questdb --host HOST` |

## Quick start

```ini
[ticks]
type = questdb
host = https://questdb.example.com
user = reader
```

```sh
export QUESTDB_PASSWORD='your-password'
gridpnt ticks
```

A server without authentication needs no `user` and no password.

## Sign-in methods

gridpnt sends `QUESTDB_TOKEN` when it is set, else a password for `user`,
else nothing. Neither ever comes from `connections.ini`: `password`,
`token` and `bearer` settings are refused
([Credentials](../connections.md#credentials)).

### Password

`user` names the user; the password is `QUESTDB_PASSWORD`, which is then
required. It is sent as HTTP Basic, and a user name may not contain `:`.

### Token (QuestDB Enterprise)

`QUESTDB_TOKEN` is sent as `Authorization: Bearer ...`. When it is set,
gridpnt uses it and ignores `user`.

### No credentials

For a server without authentication, set neither.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `questdb` | required |
| `host` | The server's URL, or a bare host name | required |
| `port` | Port, when `host` has none | 9000 for a bare name; the scheme's own for a URL |
| `user` | User for HTTP Basic sign-in | none |
| `sslmode` | `disable` allows plain HTTP to a server on another machine; `require` makes a bare host name use HTTPS even on this machine. `prefer` and `verify-full` are accepted too | HTTPS, except a bare host name on this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated table names: the only ones the catalog lists | every table |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads from QuestDB | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)). `host` may not carry
credentials.

## What you can query

The catalog lists tables from `tables()`, with materialised views shown as
views, then each table's columns from `table_columns()` with their type,
and `designated timestamp` or `indexed` where that applies.

Queries are QuestDB SQL, one statement at a time:

```sql
SELECT timestamp, symbol, avg(price) AS avg_price
FROM trades
WHERE timestamp > dateadd('h', -1, now())
SAMPLE BY 5m
```

The read-only check is the one SQL databases share: a `SELECT` (or `WITH`,
`SHOW`, `DESCRIBE`, or `EXPLAIN` of a read), and nothing that writes,
changes structure or changes the session. It refuses `INSERT`, `UPDATE`,
`COPY`, `CREATE`, `DROP`, `ALTER`, `TRUNCATE`, `VACUUM`, `BACKUP`, `SET`,
anything it does not recognise, a second statement, and text that
databases read differently. See
[the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads QuestDB SQL: after a table, completion offers
`SAMPLE BY`, `LATEST ON` and the time joins (`ASOF`, `LT` and
`SPLICE JOIN`), then `FILL(...)`'s choices and `ALIGN TO`. Durations such
as `1h` read as numbers, and `DECLARE @x := value`, intervals written as
strings and geohash literals read cleanly. A code action adds `LIMIT 100`
to a query with no limit, and functions are read from `functions()`. See
[Your editor](../editor.md#sql).

## Notes

- **Limits.** Each query asks QuestDB for one row past the 10,000-row cap
  (`limit`) and for the full count, so a cut-off result is always marked.
- **Timeout and cancel.** Every query carries a `Statement-Timeout`, so
  QuestDB gives up when gridpnt does, and a comment that tags it.
  `Ctrl-c` and the timeout find the tagged query in `query_activity()` and
  run `CANCEL QUERY` on it. An older server with only `/exec` ignores
  `Statement-Timeout`.
- **Profiling.** The profiling tools for AI agents do not count distinct
  values in floating-point, decimal, boolean, binary, geohash, `long256`,
  interval and array columns, which QuestDB's `count_distinct` cannot
  count alongside other aggregates.
- **PostgreSQL protocol.** QuestDB also answers PostgreSQL's protocol on
  port 8812, so `type = postgres` reaches it too. There, whole-table
  profiling fails on floating-point columns, so prefer `type = questdb`.
- **Values.** Column types show as QuestDB names them, such as `SYMBOL`,
  `LONG` and `TIMESTAMP`.
- **Errors** start with a kind gridpnt reads from the message, such as
  `[QuestDB NOT_FOUND]`, and give the character where QuestDB stopped.
- **The catalog is remembered** between runs. Press `R` on a table to
  re-read it.

## See also

- [InfluxDB](influxdb.md), [TDengine](tdengine.md) and
  [TimescaleDB](timescaledb.md), other time-series databases.
- [PostgreSQL](postgresql.md), whose protocol QuestDB also speaks.
