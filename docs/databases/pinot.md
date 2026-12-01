# Apache Pinot

gridpnt sends queries to a Pinot Broker and reads tables and schemas from
the Pinot Controller, both over HTTP(S).

| | |
|---|---|
| Connection type | `pinot` |
| Query language | SQL (Pinot SQL) |
| Default port | 8099 for the Broker, 9000 for the Controller |
| Read-only on the server | Yes: a Broker only runs queries |
| Write mode | Not available |
| Wizard | `gridpnt config add`, then choose `pinot`; or `gridpnt config add NAME --type pinot --host BROKER --controller CONTROLLER` |

## Quick start

```ini
[metrics]
type = pinot
host = https://broker.example.com          ; queries go here
controller = https://pinot.example.com     ; lists tables and schemas
```

Open it with `gridpnt metrics`. Without `controller`, queries still run,
but the catalog is empty and says to set it.

## Sign-in methods

gridpnt sends `PINOT_TOKEN` if it is set, else `user` with
`PINOT_PASSWORD`, else nothing. The same credentials go to the Broker and
the Controller.

### User and password

For Pinot's basic authentication: set `user` and export `PINOT_PASSWORD`.
They go in an HTTP Basic header. Give the user READ access to the tables it
needs.

### Bearer token

For a cluster that takes bearer tokens, export `PINOT_TOKEN`; it is sent as
`Authorization: Bearer` and used even when `user` is set.

### No authentication

A cluster without access control needs neither.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `pinot` | required |
| `host` | A Broker's address: a host name, or an `https://` or `http://` URL | required |
| `port` | The Broker's port, when `host` has none | 8099 for a host name; a URL without a port uses its scheme's port |
| `controller` | The Controller's address, which lists tables and schemas | none: the catalog is empty |
| `user` | User for HTTP Basic authentication | none |
| `multistage` | `on` runs queries on the multi-stage engine, for joins and subqueries | `off` |
| `sslmode` | `require` (also `verify-full`), `prefer` or `disable`, for both addresses | HTTPS, or plain HTTP for this machine |
| `trust_server_certificate` | `on` skips certificate checks, for a self-signed test server only | `off` |
| `pin` | Comma-separated table names: the only tables gridpnt lists | every table |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from Pinot | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

A bare host name gets HTTPS unless it is this machine; a bare Controller
name gets port 9000. Plain `http://` to another machine is refused unless
you set `sslmode = disable`. Certificates are checked against your
operating system's trust store; see [TLS](../connections.md#tls) and
[Proxies](../connections.md#proxies). `password` and `token` are refused in
`connections.ini` ([Credentials](../connections.md#credentials)).

## What you can query

The catalog lists tables, then each table's columns from its schema:
dimensions, metrics and date-time columns, with their types and `pk` for
primary key columns.

Queries are Pinot SQL, one statement at a time:

```sql
SELECT Carrier, count(*) AS flights
FROM airlineStats
GROUP BY Carrier
ORDER BY flights DESC
LIMIT 10
```

Pinot returns only 10 rows for a query without `LIMIT`, so give one;
previews ask for 100. Joins and subqueries need `multistage = on`.

The read-only check lets through `SELECT` and `WITH` queries. It refuses
everything else, `EXPLAIN PLAN FOR` included, and a `SET` of query options
before the query, since that makes two statements. See
[the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads Pinot SQL with Calcite's grammar, which reserves most
of standard SQL's words, so a column called `timestamp` or `value`
completes in double quotes. It reads `LIMIT offset, count` and query
options after a query, as `OPTION(timeoutMs = 10000)`, which completion
offers. Pinot returns only 10 rows from a query with no `LIMIT`, so a code
action adds `LIMIT 100`. Functions come from a built-in list, Pinot's own
such as `DISTINCTCOUNTHLL` included. See [Your editor](../editor.md#sql).

## Notes

- **Limits.** The reply is read as it arrives and dropped one row past the
  10,000-row cap. Pinot cannot stop sooner by itself.
- **Cancel.** Each query carries gridpnt's 10-minute timeout (`timeoutMs`)
  and its own ID; `Ctrl-c` asks the Broker to stop it, which works when
  query cancellation is turned on in the cluster.
- **Profiling** is not offered: Pinot's single-stage engine caps groups and
  has no subqueries.

## See also

- [Apache Druid](druid.md), another real-time analytics store.
