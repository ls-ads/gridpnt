# Apache Spark Thrift Server

gridpnt reads Spark SQL through the Spark Thrift Server, which speaks
HiveServer2's protocol. gridpnt speaks that Thrift protocol itself, over TCP
or HTTP(S), with no JDBC driver.

| | |
|---|---|
| Connection type | `spark` (also `sparksql`, `spark-thrift`) |
| Query language | SQL (Spark SQL) |
| Default port | 10000 over TCP, 10001 over HTTP |
| Read-only on the server | No: the Thrift Server has no read-only session, so give the user read-only access |
| Write mode | Not available |
| Wizard | `gridpnt config add`, then choose `spark`; or `gridpnt config add NAME --type spark --host HOST` |

## Quick start

```ini
[lake]
type = spark
host = spark.example.com   ; TCP, port 10000
user = analyst             ; password from SPARK_PASSWORD
database = sales           ; optional: the database a session starts in
```

```sh
export SPARK_PASSWORD=your-password
gridpnt lake
```

## Sign-in methods

Kerberos is not supported; use a password (or no authentication) on the
Thrift Server that gridpnt connects to.

### User and password

Set `user` and export `SPARK_PASSWORD` (`HIVE_PASSWORD` works too). Over
TCP, gridpnt logs in with SASL PLAIN; over HTTP, the pair goes in an HTTP
Basic header.

### No authentication

Without `user`, gridpnt logs in as `anonymous` with the password
`anonymous`, since the server refuses an empty one. A `user` with no
password variable is sent with the password `anonymous`. For a server set
to `NOSASL`, also set `sasl = off`.

### HTTP transport

When the Thrift Server runs in HTTP mode, make `host` an `https://` URL, or
set `transport = http`. Requests go to `cliservice` unless the URL has a
path of its own or `http_path` names one:

```ini
[lake_http]
type = spark
host = https://spark.example.com:10001/cliservice
user = analyst
```

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `spark` | required |
| `host` | Server host name, or an `http(s)://` URL for the HTTP transport | required |
| `port` | Port, when `host` has none | 10000 over TCP, 10001 over HTTP |
| `transport` | `binary` (TCP) or `http` | `http` when `host` is a URL, else `binary` |
| `http_path` | Path for the HTTP transport | `cliservice` |
| `sasl` | `off` for a server set to `NOSASL` (TCP only) | `on` |
| `user` | User to log in as | `anonymous` |
| `database` | Database each session starts in (letters, digits and `_`) | the server's default |
| `sslmode` | `require` (also `verify-full`), `prefer` or `disable` | TLS, except on this machine |
| `trust_server_certificate` | `on` skips certificate checks, for a self-signed test server only | `off` |
| `pin` | Comma-separated `database` or `database.table` names: the only parts of the catalog gridpnt lists | everything |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from Spark | `off` |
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

Queries are Spark SQL, one statement at a time:

```sql
SELECT region, sum(amount) AS total
FROM sales.orders
GROUP BY region
ORDER BY total DESC
```

The read-only check lets through `SELECT`, `WITH`, `VALUES`, `SHOW`,
`DESCRIBE` and `EXPLAIN`. It refuses writes, DDL, `SET`, `CACHE TABLE`,
`REFRESH`, `ADD JAR` and anything else it does not recognise. See
[the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads Spark SQL as for
[Databricks](databricks.md#in-your-editor): `LATERAL VIEW`,
`DISTRIBUTE BY`, `SORT BY` and `CLUSTER BY`, names in backticks, and
functions read with `SHOW FUNCTIONS`, each described with
`DESCRIBE FUNCTION` when first needed.

## Notes

- **Limits.** Results are fetched 1,000 rows at a time, up to the 10,000-row
  cap or about 16 MiB.
- **Cancel.** Statements run asynchronously with a server-side timeout equal
  to gridpnt's 10 minutes. `Ctrl-c` and the timeout cancel the operation on
  the server, through a new session when the connection dropped.

## See also

- [Apache Hive](hive.md) and [Apache Impala](impala.md), which speak the
  same protocol.
- [Databricks](databricks.md), for Spark SQL on Databricks.
