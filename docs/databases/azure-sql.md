# Azure SQL Database and Managed Instance

Azure SQL Database and Azure SQL Managed Instance speak SQL Server's
protocol, so gridpnt reaches them with its own SQL Server client (TDS 7.4
over TLS), signed in with Microsoft Entra ID or a SQL login.

| | |
|---|---|
| Connection type | `azuresql` (`mssql` and `sqlserver` work the same) |
| Query language | SQL (T-SQL) |
| Default port | 1433 (a Managed Instance's public endpoint listens on 3342: set `port`) |
| Read-only on the server | No: there is no read-only session. Each query runs in a transaction that gridpnt always rolls back, but use a read-only user as well |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add`, then choose `azuresql`; or `gridpnt config add NAME --type azuresql --host HOST --database DB --auth entra` |

## Quick start

```ini
[azure]
type = azuresql
host = myserver.database.windows.net
database = sales
auth = entra
```

Sign in to the Azure CLI once, then open the connection:

```sh
az login
gridpnt azure
```

gridpnt asks the Azure CLI for a fresh token each time it connects. A
Managed Instance's host looks like
`myinstance.0123456789ab.database.windows.net`. The wizard (`gridpnt
config add` with no flags) offers it as `azuresql`; it asks how to sign in,
with `entra` the answer it takes when you press `Enter`.

## Sign-in methods

### Microsoft Entra ID (`auth = entra`)

The usual choice, and the only one when the server allows Entra ID
sign-in only.

- `auth = entra` (also `azure` or `aad`). `user` is not used.
- The access token is `AZURE_SQL_TOKEN` when it is set. Otherwise gridpnt
  runs `az account get-access-token --resource https://database.windows.net/`
  and uses the account you signed in with `az login`.
- For a service principal or a managed identity, get a token for
  `https://database.windows.net/` your own way and put it in
  `AZURE_SQL_TOKEN`.
- Your Entra identity needs a user in the database, such as one made with
  `CREATE USER [name@example.com] FROM EXTERNAL PROVIDER`. Give it only the
  `db_datareader` role for browsing.

### SQL login (`auth = sql`)

The default when `auth` is left out, for a contained user or server login
with a password.

- `user` names the login. Without it, gridpnt uses `MSSQL_USER`, then
  `SQLCMDUSER`, then your operating-system user name.
- The password is `MSSQL_PASSWORD`, or else `SQLCMDPASSWORD`.

```ini
[azure_sql_login]
type = azuresql
host = myserver.database.windows.net
database = sales
user = report_reader
```

### Windows and NTLM sign-in

`auth = windows` and `auth = ntlm` are accepted as on
[SQL Server](sqlserver.md#sign-in-methods), but they work only against a
server that accepts Windows logins. Azure SQL Database does not.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `azuresql`, `mssql` or `sqlserver` | required |
| `host` | The server's name, such as `myserver.database.windows.net` | required |
| `port` | TCP port | 1433 |
| `database` | Database to open | required |
| `auth` | `entra` or `sql` (also `windows` or `ntlm`, see above) | `sql` |
| `user` | Login name for `auth = sql` | `MSSQL_USER`, `SQLCMDUSER`, then your operating-system user name |
| `spn` | Service principal name, for `auth = windows` only | `MSSQLSvc/HOST:PORT` |
| `sslmode` | `require`, `prefer` or `disable` | `require` |
| `ssl_ca` | PEM file of CA certificates to trust instead of the operating system's store (`sslrootcert` works too) | the OS trust store |
| `tls_server_name` | Name the server's certificate must carry, when it is not `host` | `host` |
| `trust_server_certificate` | `on` accepts any certificate; not needed for Azure | `off` |
| `pin` | Comma-separated schemas, or `schema.table` names: the only ones the catalog lists | every user schema |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` allows confirmed writes and DDL in the terminal interface ([write mode](../connections.md#write-mode)) | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Azure's certificates are checked against your operating system's trust
store, so the defaults need no change ([TLS](../connections.md#tls)).

## What you can query

The catalog lists schemas, then tables and views, then columns with their
type, `pk`, `not null` and `fk -> target`, and `MS_Description` comments.

```sql
SELECT TOP 20 CustomerID, CompanyName
FROM SalesLT.Customer
ORDER BY CompanyName
```

The read-only check is the same as on [SQL Server](sqlserver.md): one read
statement at a time, with writes, DDL, `SELECT ... INTO`, `EXEC`, `SET` and
`USE` refused, and the server must report each statement as a `SELECT`.
See [Safety](../safety.md).

## In your editor

`gridpnt lsp` reads Azure SQL's T-SQL as for
[SQL Server](sqlserver.md#in-your-editor): names in brackets, `GO`
batches, `@variables` and `TOP` row limits.

## Notes

- **Redirects.** Inside Azure, Azure SQL Database usually sends a client on
  from its gateway to the node that holds the database (the Redirect
  connection policy). gridpnt follows that, so the node's port, in the
  range 11000 to 11999, must be reachable too.
- **Paused databases.** A serverless database that has paused refuses the
  first login while it resumes; try again after a minute.
- Rows stop on the server one past the row cap, `Ctrl-c` and the timeout
  stop the query on the server, and values show as on
  [SQL Server](sqlserver.md#notes).

## See also

- [Microsoft SQL Server](sqlserver.md)
- [Microsoft Fabric](fabric.md)
- [Azure Synapse Analytics](synapse.md)
