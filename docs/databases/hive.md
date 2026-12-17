# Apache Hive

gridpnt reads Apache Hive through HiveServer2, speaking its Thrift protocol
itself over TCP or HTTP(S). No JDBC driver or client library is needed.

| | |
|---|---|
| Connection type | `hive` (also `hiveserver2`) |
| Query language | SQL (HiveQL) |
| Default port | 10000 over TCP, 10001 over HTTP |
| Read-only on the server | No: HiveServer2 has no read-only session, so grant only `SELECT` (Ranger or SQL standard authorization) |
| Write mode | Not available |
| Wizard | `gridpnt config set`, then choose `hive`; or `gridpnt config set NAME --type hive --host HOST` |

## Quick start

```ini
[warehouse]
type = hive
host = hive.example.com    ; TCP, port 10000
user = analyst             ; password from HIVE_PASSWORD
database = sales           ; optional: the database a session starts in
```

```sh
export HIVE_PASSWORD=your-ldap-password
gridpnt warehouse
```

## Sign-in methods

Kerberos is not supported; use LDAP (or no authentication) on the
HiveServer2 that gridpnt connects to.

### User and password (LDAP)

Set `user` and export `HIVE_PASSWORD`. Over TCP, gridpnt logs in with SASL
PLAIN, which HiveServer2 checks against LDAP or its custom authentication.
Over HTTP, the same pair goes in an HTTP Basic header. Either way the
password never appears in `connections.ini`.

### No authentication

Without `user`, gridpnt logs in as `anonymous`; HiveServer2 refuses an
empty password even when it checks none. A `user` with no password variable
is sent with the password `anonymous`, for servers that only want a name.
For a server set to `NOSASL`, also set `sasl = off`.

### HTTP transport

For HiveServer2 in HTTP mode, often behind a gateway, make `host` an
`https://` URL, or set `transport = http`. Requests go to the path
`cliservice` unless the URL has a path of its own or `http_path` names one.
Sign-in is the same as above.

```ini
[hive_http]
type = hive
host = https://gateway.example.com:8443/gateway/default/hive
user = analyst
```

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `hive` | required |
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
| `write` | `on` is refused: gridpnt only reads from Hive | `off` |
| `allow` | The powers `gridpnt mcp` may grant AI agents ([privacy mode](../connections.md#privacy-mode)) | `none` |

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
their types, `not null`, and `pk` where the server records primary keys.
When HiveServer2 supplies cross-reference metadata, the catalog also shows
each declared foreign key and its target. Servers without that metadata
still show the columns.

Queries are HiveQL, one statement at a time:

```sql
SELECT region, count(*) AS orders
FROM sales.orders
WHERE dt >= '2026-01-01'
GROUP BY region
```

The read-only check lets through `SELECT`, `WITH`, `SHOW`, `DESCRIBE` and
`EXPLAIN`. It refuses writes (`INSERT`, `LOAD DATA`), DDL, `SET`, `MSCK`,
`ADD JAR`, `dfs` and anything else it does not recognise. HiveServer2 has no
read-only session, so the user's privileges are the real limit: grant only
`SELECT`. See [the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads HiveQL with the Spark SQL dialect, as for
[Databricks](databricks.md#in-your-editor), and a `.hql` file opens in it.
`${var}` substitutions read as parameters, and a name such as `2024_sales`
completes without quotes. Functions are read with `SHOW FUNCTIONS`, each
described with `DESCRIBE FUNCTION` when first needed.

## Notes

- **Limits.** Results are fetched 1,000 rows at a time, up to the 10,000-row
  cap or about 16 MiB.
- **Cancel.** Statements run asynchronously with a server-side timeout equal
  to gridpnt's 10 minutes. `Ctrl-c` and the timeout cancel the operation on
  the server, through a new session when the connection dropped.

## See also

- [Apache Spark Thrift Server](spark.md) and [Apache Impala](impala.md),
  which speak the same protocol.
- [Trino and Starburst](trino.md), which can also read Hive tables.
