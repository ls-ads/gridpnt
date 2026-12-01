# ClickHouse

gridpnt reads ClickHouse, self-hosted or ClickHouse Cloud, over its HTTP
interface. Every read is sent with ClickHouse's `readonly` setting, so the
server refuses writes as well.

| | |
|---|---|
| Connection type | `clickhouse` (also `ch`) |
| Query language | SQL (ClickHouse dialect) |
| Default port | 8443 over HTTPS, 8123 over plain HTTP |
| Read-only on the server | Yes: every read runs with `readonly = 2` |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add`, then choose `clickhouse`; or `gridpnt config add NAME --type clickhouse --host HOST` |

## Quick start

```ini
[ch_prod]
type = clickhouse
host = https://abc123.eu-west-1.aws.clickhouse.cloud:8443
user = analyst
database = analytics      ; optional: the database unqualified names resolve in
```

```sh
export CLICKHOUSE_PASSWORD=your-password
gridpnt ch_prod
```

For a server on this machine, `host = 127.0.0.1` is enough: it uses plain
HTTP on port 8123 and the `default` user.

## Sign-in methods

### User and password

The user is `user`, else `CLICKHOUSE_USER`, else `default`. The password
comes from `CLICKHOUSE_PASSWORD`, or from `CLICKHOUSE_API_KEY` when that is
not set. Both travel in the `X-ClickHouse-User` and `X-ClickHouse-Key`
headers, never in the URL. Create a user with only `SELECT` on what it
needs, or a profile with `readonly = 1`, which gridpnt also works with.

### No password

A server whose user has no password, such as a fresh local server's
`default` user: set neither variable.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `clickhouse` | required |
| `host` | Server address: a host name, or an `https://` or `http://` URL | required |
| `port` | Port, when `host` has none | 8443 over HTTPS, 8123 over HTTP; a URL without a port uses its scheme's port |
| `user` | ClickHouse user | `CLICKHOUSE_USER`, else `default` |
| `database` | Database that unqualified names resolve in | the user's default |
| `sslmode` | `require` (also `verify-full`), `prefer` or `disable` | HTTPS, or plain HTTP for this machine |
| `trust_server_certificate` | `on` skips certificate checks, for a self-signed test server only | `off` |
| `pin` | Comma-separated `database` or `database.table` names: the only parts of the catalog gridpnt lists | everything |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` allows confirmed writes and DDL in the terminal interface ([write mode](../connections.md#write-mode)) | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

A bare host name gets HTTPS unless it is this machine. Plain `http://` to
another machine is refused unless you set `sslmode = disable`. Certificates
are checked against your operating system's trust store; see
[TLS](../connections.md#tls) and [Proxies](../connections.md#proxies).
`password`, `api_key` and other secrets are refused in `connections.ini`
([Credentials](../connections.md#credentials)).

## What you can query

The catalog lists databases (without the information schema), their tables
and views, then columns with their types, `pk` for primary key columns and
`not null` for every column that is not `Nullable`.

Queries are ClickHouse SQL, one statement at a time:

```sql
SELECT toStartOfDay(event_time) AS day, count() AS events
FROM analytics.events
WHERE event_time >= now() - INTERVAL 7 DAY
GROUP BY day
ORDER BY day
```

The read-only check lets through `SELECT`, `WITH`, `SHOW`, `DESCRIBE` and
`EXPLAIN`. It refuses writes, DDL, `SYSTEM`, `KILL`, `OPTIMIZE` and `SET`,
and table functions that reach files or other servers, such as `file`,
`url`, `s3`, `remote`, `mysql` and `postgresql`. ClickHouse then runs each
read with `readonly = 2`, which refuses writes and DDL on the server too.
See [the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads ClickHouse SQL: `PREWHERE`, `FINAL`, `SAMPLE`,
`ARRAY JOIN`, `LIMIT n BY`, `WITH TOTALS`, `SETTINGS` and `FORMAT`,
`{name:Type}` parameters, lambdas and parametric aggregates such as
`quantile(0.9)(x)`. Most function names, and types such as `UInt64`, are
case-sensitive: types complete in their own case, and a quick fix writes a
function such as `todate` as `toDate`. A name that needs quotes goes in
backticks. The `system` tables, such as `system.query_log` and
`system.parts`, are offered with what each holds, and never flagged
unknown.

Code actions add `LIMIT 100` to a query with no limit, write it as
`FETCH FIRST` and back, and write `x::type` as `CAST(x AS type)` and back.
Functions are read from `system.functions`. See
[Your editor](../editor.md#sql).

## Notes

- **Locked-down users.** If the user's profile already fixes
  `readonly = 1`, ClickHouse will not let gridpnt set its limits; gridpnt
  then sends the query without them, still read-only by the profile.
- **Limits.** ClickHouse is asked to stop one row past the 10,000-row cap
  (`max_result_rows`) and at gridpnt's 10-minute timeout
  (`max_execution_time`). A result also stops at about 16 MiB.
- **Cancel.** Each query has its own `query_id`; `Ctrl-c`, quitting and the
  timeout send `KILL QUERY` for it.
- **Values.** 64-bit integers and decimals arrive as text and stay exact.
- **Write mode** sends confirmed statements without `readonly`. AI agents
  never write ([AI agents](../agents.md)).
