# InfluxDB

InfluxDB is a time-series database. gridpnt reads InfluxDB 1.x and 2.x
with InfluxQL, and InfluxDB 3 with SQL or InfluxQL, over its HTTP API:
`/query` for InfluxQL, and `/api/v3/query_sql` for SQL on version 3.

| | |
|---|---|
| Connection type | `influxdb` (also `influx`) |
| Query language | InfluxQL on versions 1 and 2; SQL on version 3, or InfluxQL with `language = influxql` |
| Default port | 8086 for versions 1 and 2, 8181 for version 3 |
| Read-only on the server | No: InfluxDB 1.x runs some writes even through its query endpoint, so use a user or token that can only read |
| Write mode | Not available: gridpnt only reads from InfluxDB |
| Wizard | `gridpnt config add`, then choose `influxdb`; it asks for the version. Or `gridpnt config add NAME --type influxdb --host HOST --version 2`; without `--version` it is version 1 |

## Quick start

InfluxDB 3, with a token:

```ini
[telemetry]
type = influxdb
host = https://influx.example.com
version = 3
database = telegraf
```

```sh
export INFLUX_TOKEN='your-token'
gridpnt telemetry
```

InfluxDB 1.x, with a user and password:

```ini
[metrics]
type = influxdb
host = influx.internal.example.com
database = telegraf
user = reader
```

```sh
export INFLUX_PASSWORD='your-password'
gridpnt metrics
```

The wizard asks for the version, and for version 3 the query language and
the database. With flags, `--version` and `--language` set them:

```sh
gridpnt config add telemetry --type influxdb --version 3 \
  --host https://influx.example.com --database telegraf
```

## Sign-in methods

gridpnt sends `INFLUX_TOKEN` when it is set, else a password for `user`,
else nothing. Neither ever comes from `connections.ini`: `password`,
`token` and `bearer` settings are refused
([Credentials](../connections.md#credentials)).

### Token

`INFLUX_TOKEN` is sent in the form each version expects:

- **Version 2:** as `Authorization: Token ...`. Use an API token that can
  only read the buckets you need.
- **Version 3:** as `Authorization: Bearer ...`. Use a token that can only
  read the database, where your edition has such tokens.
- **Version 1:** as `Authorization: Bearer ...`, for a server that accepts
  JSON Web Tokens signed with its shared secret.

### Password

`user` names the user; the password is `INFLUX_PASSWORD`, which is then
required. It is sent as HTTP Basic, and a user name may not contain `:`.

- **Version 1:** an InfluxDB user. Grant it only `READ` on the databases
  it needs, for example `GRANT READ ON "telegraf" TO "reader"`.
- **Version 2:** the user name and password of a v1 compatibility
  authorization, which InfluxDB 2 checks on its `/query` endpoint.

### No credentials

For a server without authentication, set neither.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `influxdb` or `influx` | required |
| `host` | The server's URL, or a bare host name | required |
| `port` | Port, when `host` has none | 8086, or 8181 for version 3, for a bare name; the scheme's own for a URL |
| `version` | `1`, `2` or `3` | `1` |
| `database` | The database queries run in, sent as `db`. On version 2 it is a database name mapped to a bucket. Required for version 3 | none |
| `language` | Version 3 only: `sql` or `influxql`. `sql` is refused before version 3 | `sql` on version 3, else `influxql` |
| `user` | User for HTTP Basic sign-in | none |
| `sslmode` | `disable` allows plain HTTP to a server on another machine; `require` makes a bare host name use HTTPS even on this machine. `prefer` and `verify-full` are accepted too | HTTPS, except a bare host name on this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated databases, or `database.measurement` names: the only ones the catalog lists | everything |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads from InfluxDB | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)). `host` may not carry
credentials.

## What you can query

With InfluxQL, the catalog lists databases, then each database's
measurements, then a measurement's `time`, its tags (marked `tag`) and its
fields with their types. With SQL on version 3, it lists the tables of the
connection's database, then each table's columns with their type and
`not null`; a pin there is `database.table`.

InfluxQL:

```text
SELECT mean("usage_idle") FROM "cpu"
WHERE time > now() - 1h
GROUP BY time(5m), "host"
```

SQL, on version 3:

```sql
SELECT host, avg(usage_idle) AS idle
FROM cpu
WHERE time > now() - INTERVAL '1 hour'
GROUP BY host
ORDER BY idle
```

The InfluxQL check runs one statement, and only a read:

- `SELECT` without `INTO`, which would write the result into a
  measurement. `INTO` is refused anywhere outside strings and quoted
  names, even inside a regex.
- `SHOW` with a read-only InfluxQL keyword: `DATABASES`,
  `MEASUREMENTS`, `MEASUREMENT`, `SERIES`, `TAG`, `FIELD`, `RETENTION`,
  `SHARDS`, `SHARD`, `STATS`, `DIAGNOSTICS`, `QUERIES`, `USERS`, `GRANTS`,
  `CONTINUOUS` and `SUBSCRIPTIONS`.
- `EXPLAIN` or `EXPLAIN ANALYZE` of a `SELECT`.

It refuses `DELETE`, `CREATE`, `DROP`, `ALTER`, `GRANT`, `REVOKE`, `SET`
and `KILL`, a `;`, comments, backticks, and text that is not plain ASCII
outside quotes (double-quote such names). A regex may not hold quotes,
`;`, `--` or line breaks, so it can never be read as anything else; write
`\x27` or `\x22` for a quote. SQL on version 3 gets the check SQL databases
share. See [the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads InfluxQL with a grammar of its own, and SQL on
InfluxDB 3 with that of DataFusion, the engine InfluxDB 3 runs. In
InfluxQL, completion offers each database's measurements as `db..m`, and
after `db..` or `db.rp.` that database's; it offers `fill(...)`'s choices
and the forms of `SHOW`, and reads regular expressions (`=~ /^web/`) and
durations (`now() - 1h`) as such. A keyword used as a name, such as
`name`, is an error until it is written in double quotes.

In SQL, `date_bin`, `date_bin_gapfill` and the `selector_` functions
complete with their signatures, and functions are read with
`SHOW FUNCTIONS`. A bare name reads in lower case, as in PostgreSQL, so a
measurement or column with capitals, such as `Cpu`, completes in double
quotes. InfluxQL's functions come from a built-in list. See
[Your editor](../editor.md#sql).

## Notes

- **Limits.** InfluxQL replies are read chunk by chunk (`chunked=true`)
  and SQL replies line by line, and both stop one row past the 10,000-row
  cap, or at about 16 MiB.
- **Series.** InfluxQL series become one table: a `name` column when
  several measurements answer, a column for each tag a `GROUP BY` names,
  then the values. On SQL, a column a row leaves out is NULL.
- **Previews** read `SELECT * FROM "database".."measurement" LIMIT 100`,
  in the database's default retention policy; on SQL,
  `SELECT * FROM "table" LIMIT 100`.
- **Cancel.** `Ctrl-c` stops gridpnt waiting at once; the request itself
  goes on until its rows are read or the timeout closes its connection,
  which ends a streamed query on the server.
- **InfluxDB 2.** InfluxQL reaches a bucket through a database and
  retention policy mapping, so `SHOW DATABASES` lists those mappings.
- **Errors** start with a kind gridpnt reads from the message, such as
  `[InfluxDB PARSE]` or `[InfluxDB DATABASE_NOT_FOUND]`.
- **The catalog is remembered** between runs. Press `R` on a database or
  measurement to re-read it.

## See also

- [QuestDB](questdb.md), [TDengine](tdengine.md) and
  [TimescaleDB](timescaledb.md), other time-series databases.
- [Prometheus](prometheus.md) and [VictoriaMetrics](victoriametrics.md),
  for metrics queried with PromQL.
