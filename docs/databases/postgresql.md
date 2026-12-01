# PostgreSQL

PostgreSQL is the open-source relational database. gridpnt speaks its wire
protocol (version 3) itself, over TCP with TLS or over a Unix socket, so
there is no client library to install.

The same connection type opens managed PostgreSQL, such as Amazon RDS and
Aurora, Azure Database for PostgreSQL and Google Cloud SQL. They differ only
in how you sign in.

| | |
|---|---|
| Connection type | `postgres` (also `postgresql` and `pg`) |
| Query language | SQL (PostgreSQL dialect) |
| Default port | 5432 |
| Read-only on the server | Yes: the session starts read-only and every query runs in a `READ ONLY` transaction |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add`, then choose `postgres`; or `gridpnt config add NAME --type postgres --host HOST --database DB` |

## Quick start

```ini
[pg_prod]
type = postgres
host = db.example.com
database = analytics
user = readonly
env = prod
```

gridpnt never stores the password. Export it before you open the
connection:

```sh
export PGPASSWORD='your-password'
gridpnt pg_prod
```

Or keep it in `~/.pgpass`, one line per server, and make the file private
with `chmod 600 ~/.pgpass`:

```text
db.example.com:5432:analytics:readonly:your-password
```

## Sign-in methods

The server decides how you sign in. Without `auth`, gridpnt answers
whatever PostgreSQL asks for; `auth` tells it to fetch a cloud token and
send that as the password.

### Password

For an ordinary database user. This is the default (`auth = standard`;
`password` and `scram` mean the same).

- The password comes from `PGPASSWORD`, else from the password file:
  `PGPASSFILE` if set, else `~/.pgpass` (`%APPDATA%\postgresql\pgpass.conf`
  on Windows). Its lines read `host:port:database:user:password`, and `*`
  matches any value in the first four fields. On Linux and macOS the file
  is ignored when group or others can read or write it.
- The user is `user`, else `PGUSER`, else your login name (`USER` or
  `USERNAME`).
- gridpnt answers SCRAM-SHA-256-PLUS (bound to the TLS connection),
  SCRAM-SHA-256, md5 and clear-text requests. A clear-text password is
  sent only over TLS, a Unix socket or this machine's loopback, never
  anywhere else.
- `password =` in `connections.ini` is refused. See
  [Credentials](../connections.md#credentials).

### Trust and peer

A server that trusts your address, or that checks your operating-system
user over a Unix socket (`peer`), needs no password. Point `host` at the
socket directory and gridpnt adds `.s.PGSQL.<port>`; a full socket path
works too. Unix sockets work on Linux and macOS only.

```ini
[local]
type = postgres
host = /var/run/postgresql
database = app
```

`auth = peer` is accepted and means the same as leaving `auth` out.

### Client certificate

For a server that checks client certificates (`cert` in `pg_hba.conf`).
Set `sslcert` and `sslkey` to PEM files, or export `PGSSLCERT` and
`PGSSLKEY`; gridpnt needs both. Write full paths, since gridpnt does not
expand `~` in these two settings. The certificate travels in the TLS
handshake, so `sslmode` must not be `disable`. `auth = cert` is accepted
and means the same as leaving `auth` out.

```ini
[pg_cert]
type = postgres
host = db.example.com
database = analytics
user = reader
sslcert = /home/me/.postgresql/reader.crt
sslkey = /home/me/.postgresql/reader.key
```

### AWS IAM for Amazon RDS and Aurora

`auth = aws` (or `iam`) signs in to Amazon RDS for PostgreSQL or Aurora
PostgreSQL with an IAM token instead of a password. gridpnt runs

```sh
aws rds generate-db-auth-token --hostname HOST --port PORT --username USER
```

and sends the token as the password. The AWS CLI uses its own setup:
`AWS_PROFILE`, `AWS_REGION`, `~/.aws/config` or `aws sso login`. If
`PGPASSWORD` is set, gridpnt sends that as the token and does not run the
CLI.

- The database user needs the `rds_iam` role.
- The token needs TLS. On a host other than this machine, gridpnt refuses
  to ask for a token unless `sslmode` is `require`, which is what an unset
  `sslmode` means there.
- RDS certificates come from Amazon's own certificate authorities. Download
  Amazon's certificate bundle and name it in `sslrootcert`.

```ini
[rds]
type = postgres
host = mydb.abc123.eu-west-1.rds.amazonaws.com
database = app
user = iam_reader
auth = aws
sslrootcert = ~/rds-global-bundle.pem
```

### Aurora DSQL

`auth = dsql` signs in with an Aurora DSQL token. `type = dsql` sets this
and the other defaults DSQL needs; see [Amazon Aurora DSQL](aurora-dsql.md).

### Entra ID for Azure Database for PostgreSQL

`auth = azure` (or `entra`, `aad`) signs in with a Microsoft Entra ID token.
Run `az login` first. gridpnt runs

```sh
az account get-access-token --resource-type oss-rdbms
```

and sends the token as the password. Set `user` to the Entra user or group
name the server knows. If `PGPASSWORD` is set, gridpnt sends that as the
token instead. The token needs TLS, as for AWS.

### Google Cloud SQL IAM

`auth = gcloud` (or `google`, `cloudsql`) signs in to Cloud SQL for
PostgreSQL with an IAM database login. Sign in to the `gcloud` CLI first;
gridpnt runs `gcloud sql generate-login-token` and sends the token as the
password. If `PGPASSWORD` is set, gridpnt sends that as the token instead.
The token needs TLS. To check the server's certificate, save the
instance's server CA certificate as a PEM file and name it in
`sslrootcert`; when you connect by IP address, put the name the
certificate carries in `tls_server_name`.

### Windows login

On Windows, when the server asks for Kerberos (GSSAPI or SSPI), gridpnt
signs in as your current Windows logon through SSPI, with no password. The
service principal name is `postgres/<host>` unless `spn` says otherwise.
`auth` can stay unset; `kerberos`, `sspi` and `integrated` mean the same.
On Linux and macOS gridpnt cannot answer a Kerberos request, and says so.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `postgres` or `postgresql` | required |
| `host` | Host name or IP address, or a Unix socket directory (or socket file) starting with `/` | required |
| `port` | TCP port; on a Unix socket, the number in the socket's name | 5432 |
| `database` | The database to open | required |
| `user` | Database user | `PGUSER`, else your login name |
| `auth` | `standard`, `aws`, `azure`, `gcloud` or `dsql` (see [Sign-in methods](#sign-in-methods)) | `standard` |
| `sslmode` | `require` (TLS with the certificate checked), `prefer` (TLS when the server offers it, still checked) or `disable`; `verify-full` means `require` | `disable` on a Unix socket, `prefer` on `localhost`, `127.0.0.1` and `::1`, `require` elsewhere |
| `sslrootcert` | PEM file of CA certificates to trust instead of the system store; `ssl_ca` is the same setting, so set only one | the system store |
| `tls_server_name` | Name the server's certificate must carry, when it is not `host` | `host` |
| `trust_server_certificate` | `on` skips the certificate check, for self-signed test servers only | `off` |
| `sslcert`, `sslkey` | Client certificate and its key, PEM files given as full paths | `PGSSLCERT`, `PGSSLKEY` |
| `spn` | Service principal name for Windows login | `postgres/<host>` |
| `pin` | Comma-separated schemas or `schema.table` names: the only ones listed | everything |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` allows confirmed writes and DDL in the terminal interface ([write mode](../connections.md#write-mode)) | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

`~/` at the start of `sslrootcert` (or `ssl_ca`) is your home directory.
The shared TLS rules are in [TLS](../connections.md#tls). gridpnt connects
straight to the server, so proxy variables such as `HTTPS_PROXY` do not
apply. `password` and other secrets are refused in `connections.ini`.

## What you can query

The catalog shows the schemas of the database you opened, then their
tables, views, materialised views, partitioned tables and foreign tables,
then columns with their type and `pk`, `not null` and `fk -> table.column`
markers. Comments on schemas, tables and views (`COMMENT ON`) are shown
when you select one. `pg_catalog`, `information_schema` and the temporary
and TOAST schemas are hidden, and `pin` narrows the list further.

Queries are PostgreSQL SQL, one statement at a time:

```sql
SELECT customer_id, count(*) AS orders, sum(total) AS spent
FROM sales.orders
WHERE ordered_at >= now() - interval '30 days'
GROUP BY customer_id
ORDER BY spent DESC
LIMIT 20
```

The read-only check lets through `SELECT`, `WITH`, `VALUES`, `SHOW` and
`EXPLAIN` of a read. It refuses writes (`COPY` included) and DDL, session
and admin commands (`SET`, `BEGIN`, `LOCK`, `VACUUM`, `CALL` and the like),
`SELECT ... INTO`, `FOR UPDATE`, `nextval()` and `setval()`, functions that
reach the server's files (`pg_read_file()`, `lo_import()` and the like),
dollar-quoted strings (`$$ ... $$`) and a second statement. A `SELECT` that
calls a function which writes passes the check, but PostgreSQL's read-only
transaction refuses the write. See [Safety](../safety.md).

## Notes

- **Limits.** A query keeps up to 10,000 rows (a preview 1,000), and
  PostgreSQL stops sending one row past that, so a cut-off result is always
  marked. Each query runs under a `statement_timeout` of 10 minutes.
- **Cancel.** `Ctrl-c` sends PostgreSQL's cancel request on a separate
  connection. The server stops the query and the connection stays open.
- **Values.** `numeric` keeps every digit, `NaN` and infinities show as
  such, and `bytea` shows as `<blob N bytes>`. JSON, arrays, dates and the
  rest show as PostgreSQL prints them.
- **Connection poolers.** gridpnt asks for a read-only session in its
  startup message. If a pooler such as PgBouncer or Supavisor refuses that,
  gridpnt connects again without it; every query still runs in a
  `READ ONLY` transaction.
- **Self-signed certificates.** `prefer` checks the certificate whenever
  the server offers TLS. A local server that offers TLS with a self-signed
  certificate (Debian and Ubuntu packages do) fails that check: use the
  Unix socket, `sslmode = disable` or `trust_server_certificate = on`.
- **No TLS on the server.** A remote server without TLS needs
  `sslmode = disable`. SCRAM and md5 passwords still work then, but gridpnt
  does not send a clear-text password or a token.
- **The catalog is remembered** between runs. Press `R` on a schema or
  table to re-read it.
- **Other servers** that speak PostgreSQL's protocol work too: when one
  lacks part of PostgreSQL's catalog, gridpnt falls back to simpler catalog
  queries, and then may show no `pk` or `fk` markers. QuestDB answers on
  port 8812, but its own type suits it better ([QuestDB](questdb.md)).

## See also

- Compatible databases with pages of their own:
  [CockroachDB](cockroachdb.md), [YugabyteDB](yugabytedb.md),
  [TimescaleDB](timescaledb.md), [Supabase](supabase.md), [Neon](neon.md),
  [AlloyDB](alloydb.md), [Greenplum](greenplum.md),
  [ParadeDB](paradedb.md), [Materialize](materialize.md),
  [RisingWave](risingwave.md), [CrateDB](cratedb.md),
  [Amazon Aurora DSQL](aurora-dsql.md) and [Amazon Redshift](redshift.md).
- [MySQL](mysql.md), whose page has the same shape.
