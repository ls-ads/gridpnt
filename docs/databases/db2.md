# IBM Db2

gridpnt reaches Db2 in one of two ways: over HTTPS through the Db2 REST
service, or through an IBM command-line client installed on your machine,
either the classic `db2` command line processor (CLP) for a cataloged
database or CLPPlus for a host and port.

| | |
|---|---|
| Connection type | `db2` |
| Query language | SQL (Db2 dialect) |
| Default port | 50000, the database's port (for CLPPlus, and for the REST service's own connection) |
| Read-only on the server | No: Db2 has no read-only session here. The command-line clients roll back after every query, but use a user with read-only privileges |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add NAME --type db2 --host https://REST-HOST:PORT --database DB --user USER` |

## Quick start

Through the Db2 REST service, give its address and the database it should
connect to:

```ini
[db2_reports]
type = db2
host = https://rest.example.com:50050
db_host = db.example.com
db_port = 50001
database = SAMPLE
user = report_reader
```

```sh
export DB2_PASSWORD='your-password'
gridpnt db2_reports
```

With the classic command line processor, name a database alias cataloged
on this machine. `db2` must be on your `PATH`:

```ini
[db2_local]
type = db2
database = SAMPLE
```

With CLPPlus, give the database's host and port:

```ini
[db2_net]
type = db2
cli = clpplus
host = db.example.com
port = 50000
database = SAMPLE
user = report_reader
```

`mode = rest` or `mode = cli` chooses the way in. Without `mode`, gridpnt
uses a command-line client when `cli` or `cli_path` is set or `host` is not
an `http://` or `https://` URL (or there is no `host`), and the REST service
otherwise. The client is `clpplus` when there is a `host`, else `db2`.
`gridpnt config add` with no flags starts the wizard; choose `db2`.

## Sign-in methods

Secrets come from the environment only
([Credentials](../connections.md#credentials)).

### Password, REST service

- `user` names the database user; the password is `DB2_PASSWORD`.
- gridpnt signs in at the service's `/v1/auth`, passing `db_host`,
  `db_port`, `database` and `is_ssl_connection` for the service's own
  connection to Db2, and asks for a token that lasts two hours. When the
  service refuses an expired token, gridpnt signs in again once.

### Token, REST service

- Export `DB2_TOKEN`, a token the REST service issued.
- It is used first. If it expires and `user` and `DB2_PASSWORD` are not
  set as well, queries fail with an authentication error until you export
  a fresh token.

### Password, `db2` command line processor

- `user` names the user; the password is `DB2_PASSWORD`, which is then
  required.
- gridpnt sends `CONNECT TO ALIAS USER name USING "password"` on the
  client's standard input, never on its command line. The password may not
  contain a double quote.

### Your own sign-in, `db2` command line processor

Without `user`, gridpnt sends a plain `CONNECT TO ALIAS`, so Db2 decides
how you sign in, as it does when you type `db2 connect to ALIAS` yourself:
for a local database, that is your operating-system login.

### Password, CLPPlus

- `user` and `DB2_PASSWORD` are both required.
- gridpnt sends `CONNECT name@HOST:PORT/DATABASE` and then the password on
  CLPPlus's standard input.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `db2` | required |
| `mode` | `rest` or `cli` | chosen from the other settings, as above |
| `host` | REST: the REST service's URL. CLPPlus: the database host, which may include `:PORT` | none |
| `database` | REST: the database the service connects to. `db2`: a cataloged database alias. CLPPlus: the database name, or with no `host`, a data source name CLPPlus knows | required for the command-line clients |
| `db_host` | REST: the database host, as the service reaches it | the REST URL's host |
| `db_port` | REST: the database port, as the service reaches it | `port`, else 50000 |
| `port` | CLPPlus: the database port (also the REST fallback for `db_port`) | 50000 |
| `is_ssl_connection` | REST: whether the service connects to Db2 over TLS (`on` or `off`) | `on`, or `off` with `sslmode = disable` |
| `cli` | `db2` or `clpplus` | `clpplus` with a `host`, else `db2` |
| `cli_path` | The client program to run | `db2` or `clpplus` on your `PATH` |
| `user` | Database user | none |
| `sslmode` | `disable` allows plain `http://` to a REST service on another machine; `require` refuses `http://` even on this one | `http://` only for this machine |
| `trust_server_certificate` | `on` accepts any REST service certificate, for a test server only | `off` |
| `pin` | Comma-separated schemas, or `SCHEMA.TABLE` names: the only ones the catalog lists | every schema but Db2's own |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` allows confirmed writes and DDL in the terminal interface ([write mode](../connections.md#write-mode)) | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

The REST service's certificate is checked against your operating system's
trust store ([TLS](../connections.md#tls)), and proxy variables such as
`HTTPS_PROXY` are honoured ([Proxies](../connections.md#proxies)). `host`
and `db_host` may not hold credentials.

## What you can query

The catalog lists schemas (leaving out `SYS` schemas, `SQLJ` and
`NULLID`), then tables, views, materialised query tables and nicknames,
then columns with their type, `pk`, `not null` and `fk -> target`.

```sql
SELECT empno, lastname, salary
FROM db2inst1.employee
ORDER BY salary DESC
FETCH FIRST 10 ROWS ONLY
```

The read-only check refuses writes, DDL, `CALL`, `SET` and anything it does
not recognise; see [Safety](../safety.md). The command-line clients take a
statement as one line: comments are dropped, a line break inside a quoted
value is refused, and a read must start with `SELECT`, `WITH` or `VALUES`.

## In your editor

`gridpnt lsp` reads Db2 SQL with SQL PL: special registers such as
`CURRENT DATE`, labelled durations such as `- 30 DAYS`, isolation clauses,
`FINAL TABLE`, compound statements and handlers, and scripts whose
statements end in `@` (`--#SET TERMINATOR @`). Variables and parameters
have definitions, references, rename and hover within their batch.

Db2 reads a bare name in upper case, so a catalog name with lower-case
letters completes in double quotes, and the Quote action writes a name in
upper case. Code actions add `FETCH FIRST 100 ROWS ONLY` to a query with
no limit, write it as `LIMIT` or back, and add `WITH UR`, so a query reads
without waiting for locks. The `SYSIBM`, `SYSCAT`, `SYSFUN`, `SYSPROC`,
`SYSSTAT`, `SYSTOOLS`, `SYSIBMADM` and `SESSION` schemas are never flagged
unknown. Functions, built-in and user-defined, are read from
`SYSCAT.ROUTINES`. See [Your editor](../editor.md#sql).

## Notes

- **REST jobs.** A query runs as a job that gridpnt polls; `Ctrl-c` and the
  timeout stop the job on the service. Results stop one row past the row
  cap or at about 16 MiB, numbers keep every digit, and binary values show
  as `<blob N bytes>`.
- **Command-line clients** start for every query, catalog reads included,
  with autocommit off and a `ROLLBACK` at the end. `Ctrl-c` and the timeout
  stop the client. Values arrive as text. gridpnt clears `DB2OPTIONS` for
  `db2`, so your own options cannot change its output.
- **Write mode** ends a confirmed statement with `COMMIT` on the
  command-line clients, and sends it to the REST service as a statement
  rather than a query.
- **The catalog is remembered** between runs. Press `R` on a schema or
  table to re-read it.

## See also

- [Oracle Database](oracle.md) and [SAP HANA](hana.md), reached the same two
  ways.
