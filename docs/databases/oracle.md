# Oracle Database

gridpnt reaches Oracle in one of two ways: over HTTPS through ORDS, Oracle
REST Data Services, and its REST-Enabled SQL service; or through Oracle's
SQLcl command-line client installed on your machine. Neither needs Oracle's
client libraries.

| | |
|---|---|
| Connection type | `oracle` |
| Query language | SQL (Oracle dialect) |
| Read-only on the server | Yes: every query runs in a read-only transaction (`SET TRANSACTION READ ONLY`) that is then rolled back |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add NAME --type oracle --host https://ORDS-HOST --schema SCHEMA --user USER` |

## Quick start

Over ORDS, give its address and the schema's ORDS alias:

```ini
[reports]
type = oracle
host = https://ords.example.com
schema = reports
user = report_reader
```

```sh
export ORACLE_PASSWORD='your-password'
gridpnt reports
```

gridpnt sends each query to `https://ords.example.com/ords/reports/_/sql`.
The schema must be REST-enabled in ORDS, and ORDS must have REST-Enabled
SQL turned on.

With SQLcl instead, give a connect target and make sure `sql` (SQLcl's
program) is on your `PATH`:

```ini
[reports_sqlcl]
type = oracle
connect = //db.example.com:1521/ORCLPDB1
user = report_reader
```

`mode = ords` or `mode = sqlcl` chooses the way in. Without `mode`, gridpnt
uses SQLcl when `connect` or `sqlcl_path` is set or `host` is not an
`http://` or `https://` URL, and ORDS otherwise. `gridpnt config add` with
no flags starts the wizard; choose `oracle`.

## Sign-in methods

Secrets come from the environment only
([Credentials](../connections.md#credentials)).

### Password over ORDS

HTTP Basic sign-in as a database user.

- `user` names the user.
- The password is `ORACLE_PASSWORD`, or else `ORA_PASSWORD`.

### Token over ORDS

A bearer token that ORDS accepts, such as an OAuth access token ORDS
issued to a client.

- Export `ORACLE_TOKEN`, or `ORDS_TOKEN`.
- When a token is set it is used, even if a user and password are set too.
- With a token and no `user`, set `schema`, or give the full `/_/sql` URL
  as `host`.

### Password with SQLcl

- `user` names the user, with letters, digits and `_ . $ # -` only.
- The password is `ORACLE_PASSWORD`, or else `ORA_PASSWORD`. It may not
  contain a double quote.
- gridpnt starts SQLcl as `sql -S /nolog` and sends `CONNECT` with the user
  and password on SQLcl's standard input, never on its command line. SQLcl
  does not use a token here.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `oracle` | required |
| `mode` | `ords` or `sqlcl` | chosen from the other settings, as above |
| `host` | ORDS: the ORDS base URL, or a full URL ending in `/_/sql`. SQLcl: a connect target, when `connect` is not set | required for ORDS |
| `schema` | ORDS alias of the schema, made into `/ords/SCHEMA/_/sql` (letters, digits, `_`, `-` and `$`; give the full URL for any other alias) | `user` |
| `connect` | SQLcl connect target: a TNS alias SQLcl can resolve, or an Easy Connect string such as `//host:1521/service` | `host` |
| `sqlcl_path` | The SQLcl program to run | `sql` on your `PATH` |
| `user` | Database user | none |
| `sslmode` | `disable` allows plain `http://` to ORDS on another machine; `require` refuses `http://` even on this one | `http://` only for this machine |
| `trust_server_certificate` | `on` accepts any ORDS certificate, for a test server only | `off` |
| `pin` | Comma-separated schemas, or `SCHEMA.TABLE` names: the only ones the catalog lists | every schema but Oracle's own |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` allows confirmed writes and DDL in the terminal interface ([write mode](../connections.md#write-mode)) | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

ORDS certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)). `host` and `connect`
may not hold credentials: a user name or password in them is refused.

Environment variables gridpnt reads for Oracle:

| Variable | Use |
|---|---|
| `ORACLE_PASSWORD`, `ORA_PASSWORD` | Password for `user`, in that order |
| `ORACLE_TOKEN`, `ORDS_TOKEN` | Bearer token for ORDS, in that order |

## What you can query

The catalog lists schemas (users, leaving out Oracle's own such as `SYS`,
`SYSTEM`, `APEX_` and `ORDS_` schemas), then tables and views, then columns
with their type, `pk`, `not null` and `fk -> target`. Names are as Oracle
stores them, usually upper case, and pins must match them exactly.

```sql
SELECT order_id, customer_id, total
FROM reports.orders
ORDER BY order_date DESC
FETCH FIRST 20 ROWS ONLY
```

The read-only check refuses writes and DDL, PL/SQL blocks (`BEGIN`,
`DECLARE`), `EXECUTE IMMEDIATE`, calls into packages such as `DBMS_SQL`,
`UTL_HTTP` and `UTL_FILE`, and `q'...'` strings, which other databases read
differently. See [Safety](../safety.md).

Both ways in send a statement as one line: comments are dropped (optimiser
hints are kept), and a line break inside a quoted value is refused. A read
must start with `SELECT`, `WITH` or `VALUES`; `DESCRIBE`, `SHOW` and
`EXPLAIN` are refused.

## In your editor

`gridpnt lsp` reads Oracle SQL with PL/SQL and SQL\*Plus: hierarchical
queries, `(+)` joins, `q'[...]'` strings, database links
(`orders@remote`), and blocks, routines and packages, which read without
errors though each `;` cuts them into pieces. A `/` or a SQL\*Plus command
such as `SET SERVEROUTPUT ON` on a line of its own ends a statement, and a
`.plsql` file opens as Oracle. Variables have definitions, references,
rename and hover within their batch.

Oracle reads a bare name in upper case, so a catalog name with lower-case
letters completes in double quotes, and the Quote action writes a name in
upper case. A code action adds `FETCH FIRST 100 ROWS ONLY` to a query with
no limit, and another writes `FETCH FIRST n ROWS ONLY` with `ROWNUM`, for
servers before 12c, or back; an ordered query goes in a subquery first,
since `ROWNUM` counts rows before they are sorted. `DUAL`, the `V$` and
`GV$` views, the `ALL_`, `DBA_`, `USER_` and `CDB_` views and Oracle's own
packages are never flagged unknown. The functions users wrote are read
from `ALL_PROCEDURES` and added to the built-in list. See
[Your editor](../editor.md#sql).

## Notes

- **Rows.** ORDS is asked for one row past the row cap; results also stop
  at about 16 MiB. Through ORDS, numbers keep every digit and binary values
  show as `<blob N bytes>`; through SQLcl every value arrives as text.
- **Cancel.** With ORDS, `Ctrl-c` and the timeout stop gridpnt waiting, but
  the statement may run on in the database until it ends. With SQLcl they
  stop the SQLcl process, which ends its session.
- **SQLcl starts for every query**, catalog reads included, and signs in
  each time, so it is slower than ORDS.
- **Write mode** runs a confirmed statement without the read-only
  transaction: ORDS commits it, and SQLcl ends with `COMMIT`.
- **The catalog is remembered** between runs. Press `R` on a schema or
  table to re-read it.

## See also

- [IBM Db2](db2.md) and [SAP HANA](hana.md), reached the same two ways.
