# Apache Impala

gridpnt reads Apache Impala through its HiveServer2 interface, speaking the
Thrift protocol itself over TCP or HTTP(S), with no JDBC or ODBC driver.

| | |
|---|---|
| Connection type | `impala` |
| Query language | SQL (Impala dialect) |
| Default port | 21050 over TCP, 28000 over HTTP |
| Read-only on the server | No: Impala has no read-only session, so grant only `SELECT` (Ranger or Sentry) |
| Write mode | Not available |
| Wizard | `gridpnt config add`, then choose `impala`; or `gridpnt config add NAME --type impala --host HOST` |

## Quick start

```ini
[impala]
type = impala
host = impala.example.com   ; TCP, port 21050
user = analyst              ; password from IMPALA_PASSWORD
database = sales            ; optional: the database a session starts in
```

```sh
export IMPALA_PASSWORD=your-ldap-password
gridpnt impala
```

## Sign-in methods

Kerberos is not supported; use LDAP (or no authentication) on the Impala
daemon that gridpnt connects to.

### User and password (LDAP)

Set `user` and export `IMPALA_PASSWORD` (`HIVE_PASSWORD` works too). Over
TCP, a connection with a `user` logs in with SASL PLAIN, which Impala checks
against LDAP. Over HTTP, the pair goes in an HTTP Basic header.

### No authentication

Without `user`, gridpnt connects without SASL, as an Impala daemon without
authentication expects, and opens its session as `anonymous`. Set
`sasl = on` if your server wants a SASL login anyway.

### HTTP transport

For Impala's HTTP endpoint, often behind a gateway or load balancer, make
`host` an `https://` URL, or set `transport = http`. Requests go to
`cliservice` unless the URL has a path of its own or `http_path` names one:

```ini
[impala_http]
type = impala
host = https://impala.example.com:28000/cliservice
user = analyst
```

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `impala` | required |
| `host` | Impala daemon's host name, or an `http(s)://` URL for the HTTP transport | required |
| `port` | Port, when `host` has none | 21050 over TCP, 28000 over HTTP |
| `transport` | `binary` (TCP) or `http` | `http` when `host` is a URL, else `binary` |
| `http_path` | Path for the HTTP transport | `cliservice` |
| `sasl` | SASL PLAIN login on TCP | `on` with a `user`, `off` without |
| `user` | User to log in as | `anonymous` |
| `database` | Database each session starts in (letters, digits and `_`) | the server's default |
| `sslmode` | `require` (also `verify-full`), `prefer` or `disable` | TLS, except on this machine |
| `trust_server_certificate` | `on` skips certificate checks, for a self-signed test server only | `off` |
| `pin` | Comma-separated `database` or `database.table` names: the only parts of the catalog gridpnt lists | everything |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from Impala | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

TLS is used unless the host is this machine or `sslmode = disable`;
`sslmode = require` uses it on this machine too. Plain `http://` to another
machine is refused unless `sslmode = disable`. Certificates are checked
against your operating system's trust store ([TLS](../connections.md#tls)).
Over HTTP the usual proxy variables are honoured; over TCP they are not
([Proxies](../connections.md#proxies)).
`password` is refused in `connections.ini`
([Credentials](../connections.md#credentials)).

## What you can query

The catalog lists databases, their tables and views, then columns with
their types and `not null`, and `pk` where the server reports primary keys.

Queries are Impala SQL, one statement at a time:

```sql
SELECT region, count(*) AS orders
FROM sales.orders
GROUP BY region
ORDER BY orders DESC
```

The read-only check lets through `SELECT`, `WITH`, `VALUES`, `SHOW`,
`DESCRIBE` and `EXPLAIN`. It refuses writes, DDL, `SET`,
`INVALIDATE METADATA`, `REFRESH`, `COMPUTE STATS` and anything else it does
not recognise. See [the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads Impala's SQL with the Spark SQL dialect, as for
[Databricks](databricks.md#in-your-editor), join hints such as
`JOIN [SHUFFLE]` included. Impala's built-in functions are read with their
signatures from `_impala_builtins`, its scalar, aggregate and analytic
functions each by their own `SHOW`, and so are the functions users wrote
in the current database.

## Notes

- **Limits.** Results are fetched 1,000 rows at a time, up to the 10,000-row
  cap or about 16 MiB.
- **Cancel.** Statements run asynchronously with a server-side timeout equal
  to gridpnt's 10 minutes. `Ctrl-c` and the timeout cancel the operation on
  the server, through a new session when the connection dropped.

## See also

- [Apache Hive](hive.md) and [Apache Spark Thrift Server](spark.md), which
  speak the same protocol.
