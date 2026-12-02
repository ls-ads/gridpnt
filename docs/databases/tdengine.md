# TDengine

TDengine is a time-series database built for data from devices and
sensors. gridpnt runs SQL through its REST interface, taosAdapter
(`POST /rest/sql`), so no TDengine client library is needed.

| | |
|---|---|
| Connection type | `tdengine` (also `taos`) |
| Query language | SQL (TDengine dialect) |
| Default port | 6041 (taosAdapter) |
| Read-only on the server | No: the REST interface runs any statement, so use a user granted only `READ` |
| Write mode | Not available: gridpnt only reads from TDengine |
| Wizard | `gridpnt config add`, then choose `tdengine`; or `gridpnt config add NAME --type tdengine --host HOST --user USER` |

## Quick start

```ini
[iot]
type = tdengine
host = https://tdengine.example.com:6041
user = reader
database = power        ; optional: where names without a database resolve
```

```sh
export TDENGINE_PASSWORD='your-password'
gridpnt iot
```

## Sign-in methods

### Password

- `user` names the user; the password is `TDENGINE_PASSWORD`, which is
  then required. It is sent as HTTP Basic, and a user name may not
  contain `:`.
- The password never comes from `connections.ini`: `password` and `token`
  settings are refused ([Credentials](../connections.md#credentials)).
- Without `user`, gridpnt sends no credentials, for a server or proxy that
  asks for none.

Give gridpnt a user that can only read. As an administrator, in the `taos`
shell:

```sql
CREATE USER reader PASS 'your-password' SYSINFO 0;
GRANT READ ON power.* TO reader;
```

Grant `READ` on each database the user may see.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `tdengine` or `taos` | required |
| `host` | taosAdapter's URL, or a bare host name | required |
| `port` | Port, when `host` has none | 6041 for a bare name; the scheme's own for a URL |
| `user` | User for HTTP Basic sign-in | none |
| `database` | The database where names without one resolve. A letter or `_`, then letters, digits and `_`, at most 64 | none |
| `sslmode` | `disable` allows plain HTTP to a server on another machine; `require` makes a bare host name use HTTPS even on this machine. `prefer` and `verify-full` are accepted too | HTTPS, except a bare host name on this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated database names: the only ones the catalog lists | every database except `information_schema` and `performance_schema` |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads from TDengine | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)). `host` may not carry
credentials.

## What you can query

The catalog lists databases; TDengine's own `information_schema` and
`performance_schema` only when a pin names them. Under each database are
its super tables and normal tables. A super table's child tables, one per
device and possibly millions, are not listed, but you can query them by
name. Under each table are its columns from `DESCRIBE`, with the length of
`varchar`, `nchar`, `binary`, `varbinary` and `geometry` columns, and tags
marked `tag`.

Queries are TDengine SQL, one statement at a time, windows included:

```sql
SELECT _wstart, AVG(current) AS avg_current
FROM power.meters
WHERE ts > NOW - 1h
INTERVAL(10m) FILL(PREV)
```

The read-only check lets through `SELECT` (with `INTERVAL`,
`STATE_WINDOW`, `SESSION`, `EVENT_WINDOW`, `PARTITION BY` and the rest),
`SHOW`, `DESCRIBE` and `EXPLAIN`. It refuses TDengine's statements that
write, act on the cluster or start background work: `INSERT` (from values,
a query or a file), `DELETE`, `CREATE` and `DROP` of streams, topics and
TSMAs, `ALTER`, `KILL`, `COMPACT`, `TRIM`, `FLUSH`, the vgroup moves
(`BALANCE`, `REDISTRIBUTE`, `MERGE`, `SPLIT`), `RESTORE`, `USE`, `GRANT`
and the like, and a second statement. See
[the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads TDengine SQL: after a table, completion offers
`PARTITION BY` and the windows (`INTERVAL`, `SESSION`, `STATE_WINDOW`,
`EVENT_WINDOW` and `COUNT_WINDOW`), with `SLIDING` and `FILL`; durations
such as `10m` and `NOW - 1h` read cleanly; and pseudo-columns such as
`tbname`, `_wstart` and `_wend` are never flagged unknown. A name that
needs quotes, such as a column called `match`, completes in backticks, and
so does one with capitals, as TDengine reads a bare name in lower case.
The outline lists a super table's columns and tags. The functions users
created are read from `information_schema.ins_functions` and added to the
built-in list. See [Your editor](../editor.md#sql).

## Notes

- **Limits.** A `SELECT` with no `LIMIT` of its own gets `LIMIT` one row
  past the 10,000-row cap, on a line of its own. Every reply is read as it
  arrives and dropped one row past the cap, which also bounds `SHOW` and
  `DESCRIBE`.
- **Cancel.** `Ctrl-c` stops gridpnt waiting at once; the request itself
  goes on until TDengine answers or the timeout closes its connection, and
  TDengine ends a query whose client went away.
- **Profiling.** TDengine has no `COUNT(DISTINCT ...)`, so the profiling
  tools for AI agents are not offered.
- **Values.** Binary values, which TDengine sends as hex, show as
  `<blob N bytes>`. `DECIMAL` values and unsigned numbers too large for a
  64-bit integer keep every digit, and JSON tags show as JSON.
- **Errors** start with TDengine's error code, such as
  `[TDengine 0x2600]`, or the HTTP status.
- **The catalog is remembered** between runs. Press `R` on a database or
  table to re-read it.

## See also

- [InfluxDB](influxdb.md), [QuestDB](questdb.md) and
  [TimescaleDB](timescaledb.md), other time-series databases.
