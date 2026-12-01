# MySQL

MySQL is the open-source relational database. gridpnt speaks its
client/server protocol itself, over TCP with TLS or over a Unix socket, so
there is no client library to install.

The same connection type opens managed MySQL, such as Amazon RDS and Aurora
MySQL, Azure Database for MySQL and Google Cloud SQL, and the
MySQL-compatible databases listed under [See also](#see-also).

| | |
|---|---|
| Connection type | `mysql` |
| Query language | SQL (MySQL dialect) |
| Default port | 3306 |
| Read-only on the server | Yes: the session is read-only and every query runs in a `READ ONLY` transaction |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add`, then choose `mysql`; or `gridpnt config add NAME --type mysql --host HOST` |

## Quick start

```ini
[shop]
type = mysql
host = db.example.com
database = shop        ; optional: the schema for names without one
user = readonly
```

gridpnt never stores the password. Export it before you open the
connection:

```sh
export MYSQL_PWD='your-password'
gridpnt shop
```

Or keep it in the `[client]` section of `~/.my.cnf`, and make the file
private with `chmod 600 ~/.my.cnf`:

```ini
[client]
user = readonly
password = your-password
```

## Sign-in methods

The server decides how you sign in. Without `auth`, gridpnt answers
whatever MySQL asks for; `auth` tells it to fetch a cloud token and send
that as the password.

### Password

For an ordinary account. This is the default (`auth = standard`;
`password`, `native` and `sha2` mean the same).

- The password comes from `MYSQL_PWD`, else from `password` in the
  `[client]` section of your option file. That file is `MYSQL_CNF` if set,
  else `~/.my.cnf` (or `my.ini` in your home folder on Windows). On Linux
  and macOS gridpnt reads the password only when the file is private to
  you, and ignores the whole file when anyone may write to it.
- The user is `user`, else `MYSQL_USER`, else the option file's `user`,
  else your login name (`USER` or `USERNAME`), else `root`.
- gridpnt answers `caching_sha2_password`, `mysql_native_password`,
  `sha256_password` and `mysql_clear_password`. Some of these send the
  password itself (`mysql_clear_password` and `sha256_password` always,
  `caching_sha2_password` when the server asks for the full password), and
  gridpnt does that only over TLS or a Unix socket. Any other plugin is
  refused with an error that names it.
- `password =` in `connections.ini` is refused. See
  [Credentials](../connections.md#credentials).

### Unix socket login

Accounts that use `auth_socket` (MySQL) or `unix_socket` (MariaDB) sign in
as your operating-system user, with no password. Set `host` to the server's
socket file; gridpnt sends `user`, or your login name. Unix sockets work on
Linux and macOS only. `auth = socket` is accepted and means the same as
leaving `auth` out.

```ini
[local]
type = mysql
host = /run/mysqld/mysqld.sock
```

### Client certificate

For accounts created with `REQUIRE X509` or `REQUIRE SUBJECT`. Set
`sslcert` and `sslkey` to PEM files. Without them, gridpnt looks at
`MYSQL_SSL_CERT` and `MYSQL_SSL_KEY`, then at `ssl-cert` and `ssl-key` in
the option file's `[client]` section. It needs both, as full paths, since
gridpnt does not expand `~` in these two settings. The certificate travels
in the TLS handshake, so it is used over TCP only, never over a Unix
socket. `auth = cert` is accepted and means the same as leaving `auth` out.

### AWS IAM for Amazon RDS and Aurora

`auth = aws` (or `iam`) signs in to Amazon RDS for MySQL or MariaDB, or
Aurora MySQL, with an IAM token instead of a password. gridpnt runs

```sh
aws rds generate-db-auth-token --hostname HOST --port PORT --username USER
```

and sends the token as the password. The AWS CLI uses its own setup:
`AWS_PROFILE`, `AWS_REGION`, `~/.aws/config` or `aws sso login`. If
`MYSQL_PWD` is set, gridpnt sends that as the token and does not run the
CLI.

- The account is created with
  `IDENTIFIED WITH AWSAuthenticationPlugin AS 'RDS'`.
- The server takes the token as a clear-text password, so it needs TLS.
  On a host that is neither this machine nor a Unix socket, `sslmode`
  must be `require`, which is what an unset `sslmode` means there.
  `prefer` or `disable` is refused there before gridpnt asks for a token,
  whether or not `MYSQL_PWD` holds one.
- RDS certificates come from Amazon's own certificate authorities. Download
  Amazon's certificate bundle and name it in `ssl_ca`.

```ini
[rds_mysql]
type = mysql
host = mydb.abc123.eu-west-1.rds.amazonaws.com
user = iam_reader
auth = aws
ssl_ca = ~/rds-global-bundle.pem
```

### Entra ID for Azure Database for MySQL

`auth = azure` (or `entra`, `aad`) signs in with a Microsoft Entra ID token.
Run `az login` first. gridpnt runs

```sh
az account get-access-token --resource-type oss-rdbms
```

and sends the token as the password. Set `user` to the Entra user or group
name the server knows. If `MYSQL_PWD` is set, gridpnt sends that as the
token instead. The token needs TLS, as for AWS.

### Google Cloud SQL IAM

`auth = gcloud` (or `google`, `cloudsql`) signs in to Cloud SQL for MySQL
with an IAM database login. Sign in to the `gcloud` CLI first; gridpnt runs
`gcloud sql generate-login-token` and sends the token as the password. If
`MYSQL_PWD` is set, gridpnt sends that as the token instead. The token
needs TLS, as for AWS. To check the server's certificate, save the
instance's server CA certificate as a PEM file and name it in `ssl_ca`;
when you connect by IP address, put the name the certificate carries in
`tls_server_name`.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `mysql` | required |
| `host` | Host name or IP address, or the path of a Unix socket file, starting with `/` | required |
| `port` | TCP port | 3306 |
| `database` | Schema for table names given without one | none |
| `user` | Account name | `MYSQL_USER`, the option file's `user`, your login name, then `root` |
| `auth` | `standard`, `aws`, `azure` or `gcloud` (see [Sign-in methods](#sign-in-methods)) | `standard` |
| `sslmode` | `require` (TLS with the certificate checked), `prefer` (TLS when the server offers it, still checked) or `disable`; `verify-full` means `require` | `disable` on a Unix socket, `prefer` on `localhost`, `127.0.0.1` and `::1`, `require` elsewhere |
| `ssl_ca` | PEM file of CA certificates to trust instead of the system store; `sslrootcert` is the same setting, so set only one | the system store |
| `tls_server_name` | Name the server's certificate must carry, when it is not `host` | `host` |
| `trust_server_certificate` | `on` skips the certificate check, for self-signed test servers only | `off` |
| `sslcert`, `sslkey` | Client certificate and its key, PEM files given as full paths | `MYSQL_SSL_CERT`, `MYSQL_SSL_KEY`, then the option file |
| `pin` | Comma-separated schemas or `schema.table` names: the only ones listed | everything |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` allows confirmed writes and DDL in the terminal interface ([write mode](../connections.md#write-mode)) | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

`~/` at the start of `ssl_ca` (or `sslrootcert`) is your home directory.
The shared TLS rules are in [TLS](../connections.md#tls). gridpnt connects
straight to the server, so proxy variables such as `HTTPS_PROXY` do not
apply. `password` and other secrets are refused in `connections.ini`.

## What you can query

The catalog shows schemas (MySQL calls them databases), then their tables
and views, then columns with their full type (such as `varchar(255)` or
`int unsigned`) and `pk`, `not null` and `fk -> table.column` markers.
Table comments are shown when you select a table. `information_schema`,
`mysql`, `performance_schema` and `sys` are hidden, and `pin` narrows the
list further.

Queries are MySQL SQL, one statement at a time. `USE` is refused, so name
tables as `schema.table`, or set `database` for names without a schema:

```sql
SELECT status, COUNT(*) AS orders, SUM(total) AS revenue
FROM shop.orders
WHERE created_at >= NOW() - INTERVAL 30 DAY
GROUP BY status
```

The read-only check lets through `SELECT`, `WITH`, `VALUES`, `SHOW`,
`DESCRIBE` and `EXPLAIN` of a read. It refuses writes and DDL, session and
admin commands (`SET`, `USE`, `LOCK`, `FLUSH`, `KILL`, `HANDLER`, `CALL` and
the like), `INTO OUTFILE` and `INTO DUMPFILE`, `LOAD_FILE()`, `FOR UPDATE`,
and text that MySQL reads differently from other databases: `#` comments,
`/*! ... */` comments (which MySQL runs), `--` with no space after it, and a
backslash before a quote. A second statement is refused by the check and
by the server, since gridpnt never turns on multiple statements, and a
server's request to read a file from your machine is refused too. See
[Safety](../safety.md).

## Notes

- **Limits.** A query keeps up to 10,000 rows (a preview 1,000). gridpnt
  sets `sql_select_limit` one row past that, so the server stops early and
  a cut-off result is always marked. After 10 minutes gridpnt stops the
  query with `KILL QUERY`.
- **Cancel.** `Ctrl-c` sends `KILL QUERY` on a second connection. If the
  server has not stopped two seconds later, gridpnt closes the connection;
  open it again to carry on.
- **Values.** `DECIMAL` and `BIGINT UNSIGNED` keep every digit, `BIT` shows
  as a number and `JSON` as text. Binary strings, `BLOB`, spatial values and
  `VECTOR` show as `<blob N bytes>`.
- **Self-signed certificates.** A MySQL server usually makes itself a
  self-signed certificate and offers TLS with it, and `prefer` checks the
  certificate whenever the server offers TLS. For a server on this machine,
  connect through the Unix socket, or set `sslmode = disable` (or
  `trust_server_certificate = on`).
- **No TLS on the server.** A remote server without TLS needs
  `sslmode = disable`. `mysql_native_password` works then, and
  `caching_sha2_password` only while the server still has your password
  cached; gridpnt never sends the password itself over plain TCP. Token
  logins (`auth = aws`, `azure` or `gcloud`) are refused then.
- **Older servers.** MySQL 5.6 and early 5.7 get their read-only session
  through `tx_read_only`, chosen automatically. Pre-4.1 passwords
  (`old_password`) are not supported. Some MySQL 5.7 builds lack the modern
  TLS ciphers gridpnt requires; reach those through the Unix socket, or with
  `sslmode = disable` on a network you trust.
- **The catalog is remembered** between runs. Press `R` on a schema or
  table to re-read it.

## See also

- Compatible databases with pages of their own: [MariaDB](mariadb.md),
  [TiDB](tidb.md), [SingleStore](singlestore.md),
  [PlanetScale](planetscale.md), [Vitess](vitess.md), [Dolt](dolt.md),
  [OceanBase](oceanbase.md), [StarRocks](starrocks.md) and
  [Apache Doris](doris.md).
- [PostgreSQL](postgresql.md), whose page has the same shape.
