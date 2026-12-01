# Microsoft SQL Server

gridpnt speaks SQL Server's own wire protocol, TDS 7.4, straight over TCP,
so it needs no driver, ODBC or client library. It reaches a server by name
and port, or a named instance through SQL Server Browser.

| | |
|---|---|
| Connection type | `mssql` (also `sqlserver`) |
| Query language | SQL (T-SQL) |
| Default port | 1433; a named instance (`HOST\INSTANCE`) is looked up through SQL Server Browser on UDP 1434 |
| Read-only on the server | No: SQL Server has no read-only session. Each query runs in a transaction that gridpnt always rolls back, but use a read-only login as well |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add NAME --type mssql --host HOST --database DB` |

## Quick start

```ini
[sales]
type = mssql
host = sql.example.com
database = sales
user = report_reader
```

The password comes from the environment, never from `connections.ini`,
where gridpnt refuses a `password =` line:

```sh
export MSSQL_PASSWORD='your-password'
gridpnt sales
```

`gridpnt config add` with no flags starts the wizard; choose `mssql` and it
asks for the host, port, database, sign-in method and the rest. See
[Credentials](../connections.md#credentials) for how gridpnt keeps secrets
out of files.

## Sign-in methods

`auth` picks the method. The same four methods work for
[Azure SQL](azure-sql.md), [Fabric](fabric.md) and [Synapse](synapse.md),
which use this client too; each service accepts only some of them.

### SQL login (`auth = sql`)

The default, for a login created with a password (`CREATE LOGIN ... WITH
PASSWORD`).

- `auth = sql`, `auth = password`, or no `auth` at all.
- The login name is `user`. Without it, gridpnt uses `MSSQL_USER`, then
  `SQLCMDUSER`, then your operating-system user name (`USER`, or `USERNAME`
  on Windows), and `sa` only when none of these is set.
- The password is `MSSQL_PASSWORD`, or else `SQLCMDPASSWORD`, the variable
  `sqlcmd` reads.

### Windows login (`auth = windows`)

On Windows, signs in as the account you are logged on with, with no
password, through Windows' own security support (SSPI Negotiate: Kerberos
when it can, NTLM otherwise).

- `auth = windows` (also `integrated`, `sspi` or `kerberos`).
- Kerberos needs the server's service principal name. gridpnt asks for
  `MSSQLSvc/HOST:PORT`, with the port it actually connects to; set `spn`
  when the server registered another name, for example behind a DNS alias.
- If Windows cannot sign you in and both a login name (as for a SQL login)
  and `MSSQL_PASSWORD` (or `SQLCMDPASSWORD`) are set, gridpnt tries NTLMv2
  with them instead.
- Linux and macOS have no SSPI, so there this method works only through that
  NTLMv2 fallback. It does not use Kerberos tickets from `kinit`. Use
  `auth = ntlm` instead.

```ini
[corp]
type = mssql
host = sql01.corp.example.com
database = sales
auth = windows
; spn = MSSQLSvc/sql01.corp.example.com:1433
```

### NTLM (`auth = ntlm`)

A Windows domain account and its password, from any operating system.
gridpnt does NTLMv2 itself, so nothing else needs installing.

- `auth = ntlm`
- `user = DOMAIN\name` (or `name@domain`). Without `user`, the same
  variables as for a SQL login name the account.
- The password is `MSSQL_PASSWORD`, or else `SQLCMDPASSWORD`. Both a name
  and a password are required.

```ini
[corp_from_linux]
type = mssql
host = sql01.corp.example.com
database = sales
auth = ntlm
user = CORP\report_reader
```

### Microsoft Entra ID (`auth = entra`)

For a server that accepts Microsoft Entra ID sign-in, such as Azure SQL.

- `auth = entra` (also `azure` or `aad`). `user` is not used.
- The access token is `AZURE_SQL_TOKEN` when it is set. Otherwise gridpnt
  runs `az account get-access-token --resource https://database.windows.net/`,
  so sign in with `az login` first.
- A token from anywhere else, such as a service principal or a managed
  identity, works too: put it in `AZURE_SQL_TOKEN`. It must be issued for
  `https://database.windows.net/`.

Environment variables gridpnt reads for SQL Server:

| Variable | Use |
|---|---|
| `MSSQL_PASSWORD`, `SQLCMDPASSWORD` | Password for `sql`, `ntlm` and the `windows` fallback, in that order |
| `MSSQL_USER`, `SQLCMDUSER` | Login name when `user` is not set |
| `AZURE_SQL_TOKEN` | Entra access token for `auth = entra` |

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `mssql` or `sqlserver` | required |
| `host` | Server name or address. `HOST\INSTANCE` names a named instance, and `.` or `(local)` mean this machine. The port goes in `port`, not here | required |
| `port` | TCP port. Set it for a named instance when SQL Server Browser is off | 1433, or the named instance's port from SQL Server Browser |
| `database` | Database to open | required |
| `user` | Login name; `DOMAIN\name` for NTLM | `MSSQL_USER`, `SQLCMDUSER`, then your operating-system user name |
| `auth` | `sql`, `windows`, `ntlm` or `entra` | `sql` |
| `spn` | Service principal name for `auth = windows` | `MSSQLSvc/HOST:PORT` |
| `sslmode` | `require`, `prefer` or `disable` (`verify-full` is read as `require`) | `prefer` for this machine, `require` for any other host |
| `ssl_ca` | PEM file of CA certificates to trust instead of the operating system's store (`sslrootcert` works too) | the OS trust store |
| `tls_server_name` | Name the server's certificate must carry, when it is not `host` | `host` |
| `trust_server_certificate` | `on` accepts any certificate, for a self-signed test server only | `off` |
| `pin` | Comma-separated schemas, or `schema.table` names: the only ones the catalog lists | every user schema |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` allows confirmed writes and DDL in the terminal interface ([write mode](../connections.md#write-mode)) | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

How the TLS settings behave ([TLS](../connections.md#tls) has the rules all
connections share):

- `require` encrypts the whole session and refuses a server without TLS.
- `prefer` encrypts what the server agrees to: the whole session, or only
  the login. A server with no TLS at all is reached unencrypted.
- `disable` encrypts nothing, and refuses a server that insists on
  encryption.
- Whenever TLS is used, even for the login only, the certificate is checked
  against the trust store. A local server with a self-signed certificate,
  such as SQL Server in a container, needs `trust_server_certificate = on`,
  which also accepts the certificate SQL Server generates for itself.

## What you can query

The catalog lists schemas, then their tables and views, then columns with
their type, `pk`, `not null` and `fk -> target`. Descriptions stored as
`MS_Description` extended properties show as comments. SQL Server's own
schemas and the fixed database roles are left out.

Queries are T-SQL, one statement at a time:

```sql
SELECT TOP 20 o.OrderID, c.CompanyName, o.OrderDate
FROM Sales.Orders AS o
JOIN Sales.Customers AS c ON c.CustomerID = o.CustomerID
ORDER BY o.OrderDate DESC
```

The read-only check refuses writes and DDL, `SELECT ... INTO`, `EXEC`,
`SET`, `USE`, `WAITFOR`, `OPENROWSET`, `OPENQUERY` and anything it does not
recognise. It also refuses text that databases read differently, such as a
`#` outside a string or a bracketed name with punctuation inside:
`[Order Details]` is fine, but write `[Order-Details]` as `"Order-Details"`
(gridpnt turns `QUOTED_IDENTIFIER` on). SQL Server must then report each
statement it ran as a `SELECT`, or gridpnt refuses the result. See
[Safety](../safety.md).

## In your editor

`gridpnt lsp` reads T-SQL with SQL Server's grammar: names in brackets,
`TOP`, `APPLY`, table hints, `OPTION`, `#temp` tables, `@variables` and
`@@globals`, and procedural code (`DECLARE`, `IF`, `WHILE`,
`BEGIN ... END`, `TRY ... CATCH`), whose statements need no `;` between
them. `GO` on a line of its own ends a batch, and a `.tsql` file opens as
T-SQL. A variable completes after `@` and where a value goes, shows its
type on hover, and has definitions, references and rename within its
batch; after `@@`, the globals complete.

A name that needs quotes goes in brackets; its case never needs them. A
code action adds `TOP 100` to a query with no limit, and writes `TOP n` as
`OFFSET 0 ROWS FETCH NEXT n ROWS ONLY` in a query with an `ORDER BY`, or
back. Temporary tables and SQL Server's own databases and schemas, such as
`sys`, `master` and `tempdb`, are never flagged unknown. The functions
users wrote are read from `sys.objects` and added to the built-in list.

Run still sends one statement at a time, from one `;` to the next, and the
read-only check refuses one that starts with `GO`, which only client tools
understand. See [Your editor](../editor.md#sql).

## Notes

- **Rows stop on the server.** gridpnt sets `SET ROWCOUNT` to one row past
  the row cap, so a large table is not sent in full.
- **Cancel means cancel.** `Ctrl-c` and the timeout send SQL Server's
  attention signal, which stops the query on the server, and the
  transaction is rolled back.
- **Locks.** Each session sets `LOCK_TIMEOUT` to 30 seconds, so a query
  blocked by another transaction fails after 30 seconds rather than waiting.
- **Read-only intent.** gridpnt logs in with `ApplicationIntent=ReadOnly`,
  so an availability group listener with read-only routing sends it to a
  readable secondary. With `write = on` it logs in without it, so writes
  reach the primary. Login redirects are followed up to twice.
- **Values.** Binary values show as `<blob N bytes>`. `decimal`, `numeric`
  and `money` keep every digit; dates and times show as ISO 8601 text, and
  `uniqueidentifier` as text.
- **TCP only.** A server that listens only on named pipes or shared memory,
  such as LocalDB, cannot be reached.
- **Versions.** The client speaks TDS 7.4, the protocol of SQL Server 2012
  and later.
- **The catalog is remembered** between runs. Press `R` on a schema or
  table to re-read it.

## See also

- [Azure SQL Database and Managed Instance](azure-sql.md)
- [Microsoft Fabric](fabric.md)
- [Azure Synapse Analytics](synapse.md)
- [Microsoft Dataverse](dataverse.md)
