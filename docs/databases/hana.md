# SAP HANA

gridpnt reaches SAP HANA in one of two ways: through SAP's `hdbsql`
command-line client installed on your machine, or over HTTPS through a SQL
REST gateway that runs statements for it.

| | |
|---|---|
| Connection type | `hana` (also `saphana`) |
| Query language | SQL (SAP HANA dialect) |
| Default port | 30015 for `hdbsql` (instance 00's SQL port) |
| Read-only on the server | Yes: `hdbsql` runs every query in a read-only transaction (`SET TRANSACTION READ ONLY`) that is then rolled back, and the REST gateway is asked to run each query read-only |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add NAME --type hana --userstore-key KEY` |

## Quick start

The simplest way in is a key in SAP's secure user store, which holds the
host, user and password, so gridpnt needs nothing else. `hdbsql` must be on
your `PATH`:

```ini
[hana_reports]
type = hana
userstore_key = REPORTING
```

Create the key once with SAP's `hdbuserstore` tool, then open the
connection with `gridpnt hana_reports`.

Without a key, give the host, port and user, and export the password:

```ini
[hana_tenant]
type = hana
host = hana.example.com:30015
database = HXE
user = REPORT_READER
```

```sh
export HANA_PASSWORD='your-password'
gridpnt hana_tenant
```

Through a REST gateway, give its address:

```ini
[hana_rest]
type = hana
host = https://hana-gateway.example.com
user = REPORT_READER
```

`mode = hdbsql` or `mode = rest` chooses the way in. Without `mode`,
gridpnt uses `hdbsql` when `userstore_key` or `hdbsql_path` is set or
`host` is not an `http://` or `https://` URL, and the REST gateway
otherwise. `gridpnt config add` with no flags starts the wizard; choose
`hana`.

## Sign-in methods

Secrets come from the environment only
([Credentials](../connections.md#credentials)).

### Secure user store key, `hdbsql`

- `userstore_key` names a key made with `hdbuserstore`. gridpnt passes only
  the key's name to `hdbsql` (`-U KEY`); the host, user and password stay
  in SAP's store. `host`, `user` and the password variables are then not
  used.

### Password, `hdbsql`

- `host` names the server (`HOST:PORT`, or `HOST` with `port`), and `user`
  the database user, with letters, digits and `_ . $ # -` only.
- The password is `HANA_PASSWORD`, or else `HDB_PASSWORD`. It reaches
  `hdbsql` on its standard input, never on its command line, and may not
  contain a double quote.

### Password, REST gateway

HTTP Basic sign-in: `user` with `HANA_PASSWORD`, or else `HDB_PASSWORD`.

### Token, REST gateway

A bearer token in `HANA_TOKEN`, or else `HDB_TOKEN`. When a token is set
it is used, even if a user and password are set too.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `hana` or `saphana` | required |
| `mode` | `hdbsql` or `rest` | chosen from the other settings, as above |
| `host` | `hdbsql`: the server as `HOST` or `HOST:PORT`. REST: the gateway's URL; a bare `https://HOST` gets `/v1/statement`, and a URL with a path is used as it is | required without `userstore_key` |
| `port` | `hdbsql`: the SQL port, when `host` has none | 30015 |
| `database` | `hdbsql`: the tenant database to open | `hdbsql`'s default |
| `userstore_key` | `hdbsql`: a secure user store key | none |
| `hdbsql_path` | The `hdbsql` program to run | `hdbsql` on your `PATH` |
| `user` | Database user | none |
| `sslmode` | REST: `disable` allows plain `http://` to a gateway on another machine; `require` refuses `http://` even on this one | `http://` only for this machine |
| `trust_server_certificate` | REST: `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated schemas, or `SCHEMA.TABLE` names: the only ones the catalog lists | every schema but SAP's own |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` allows confirmed writes and DDL in the terminal interface ([write mode](../connections.md#write-mode)) | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

gridpnt starts `hdbsql` with `-e`, so the connection is encrypted and the
server must accept TLS. A REST gateway's certificate is checked against
your operating system's trust store ([TLS](../connections.md#tls)), and
proxy variables such as `HTTPS_PROXY` are honoured
([Proxies](../connections.md#proxies)). `host` and `userstore_key` may not
hold credentials.

## What you can query

The catalog lists schemas (leaving out `SYS`, `SYSTEM`, `UIS` and the
`_SYS_` and `SAP_` schemas), then tables and views, then columns with their
type, `pk`, `not null` and `fk -> target`.

```sql
SELECT TOP 10 "ORDER_ID", "TOTAL"
FROM "SALES"."ORDERS"
ORDER BY "CREATED_AT" DESC
```

The read-only check refuses writes, DDL, `CALL`, `SET` and anything it does
not recognise; see [Safety](../safety.md). `hdbsql` takes a statement as
one line: comments are dropped, a line break inside a quoted value is
refused, and a read must start with `SELECT`, `WITH` or `VALUES`.

## In your editor

`gridpnt lsp` reads SAP HANA SQL with SQLScript: `TOP`, `WITH HINT`,
`DUMMY`, `DO BEGIN ... END` blocks, `v := value`, `:v` binds and
`::ROWCOUNT`. HANA reads a bare name in upper case, so a catalog name with
lower-case letters completes in double quotes, and the Quote action writes
a name in upper case. A code action adds `TOP 100` to a query with no
limit, and writes `TOP n` as `LIMIT n`, or back. `DUMMY`, the `SYS`,
`PUBLIC` and `_SYS_` schemas and the `M_` monitoring views are never
flagged unknown. The functions users wrote are read from `SYS.FUNCTIONS`
and added to the built-in list. See [Your editor](../editor.md#sql).

## Notes

- **`hdbsql` starts for every query**, catalog reads included, with
  autocommit off. `Ctrl-c` and the timeout stop it. Values arrive as text.
- **REST gateway.** The gateway is asked for one row past the row cap, and
  results also stop at about 16 MiB. A gateway that runs a statement in the
  background may answer with a URL to poll; gridpnt follows it only on the
  same host, and `Ctrl-c` or the timeout sends `DELETE` to it. Numbers keep
  every digit, and binary values show as `<blob N bytes>`.
- **Write mode** ends a confirmed statement with `COMMIT` in `hdbsql`, and
  asks the REST gateway to run it without `readOnly`.
- **The catalog is remembered** between runs. Press `R` on a schema or
  table to re-read it.

## See also

- [Oracle Database](oracle.md) and [IBM Db2](db2.md), reached the same two
  ways.
