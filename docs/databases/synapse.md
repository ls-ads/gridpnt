# Azure Synapse Analytics

Synapse's dedicated SQL pools and its serverless SQL pool speak SQL
Server's protocol, so gridpnt reaches them with its own SQL Server client
(TDS 7.4 over TLS), signed in with Microsoft Entra ID or a SQL login.

| | |
|---|---|
| Connection type | `synapse` (`mssql` and `sqlserver` work the same) |
| Query language | SQL (T-SQL, as Synapse supports it) |
| Default port | 1433 |
| Read-only on the server | No: there is no read-only session. Each query runs in a transaction that gridpnt always rolls back, but use a read-only user as well |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add`, then choose `synapse`; or `gridpnt config add NAME --type synapse --host HOST --database DB --auth entra` |

## Quick start

```ini
[synapse]
type = synapse
host = myworkspace-ondemand.sql.azuresynapse.net
database = master
auth = entra
```

That reaches the serverless SQL pool, where `database` is `master` or a
database you created. For a dedicated SQL pool, drop `-ondemand` from the
host and name the pool as `database`. Sign in to the Azure CLI once, then
open the connection:

```sh
az login
gridpnt synapse
```

The wizard (`gridpnt config add` with no flags) offers it as `synapse`; it
asks how to sign in, with `entra` the answer it takes when you press
`Enter`.

## Sign-in methods

### Microsoft Entra ID (`auth = entra`)

- `auth = entra` (also `azure` or `aad`). `user` is not used.
- The access token is `AZURE_SQL_TOKEN` when it is set. Otherwise gridpnt
  runs `az account get-access-token --resource https://database.windows.net/`
  and uses the account you signed in with `az login`.
- For a service principal or a managed identity, get a token for
  `https://database.windows.net/` your own way and put it in
  `AZURE_SQL_TOKEN`.

### SQL login (`auth = sql`)

The default when `auth` is left out, for the workspace's SQL admin or
another SQL user.

- `user` names the login. Without it, gridpnt uses `MSSQL_USER`, then
  `SQLCMDUSER`, then your operating-system user name.
- The password is `MSSQL_PASSWORD`, or else `SQLCMDPASSWORD`.

### Windows and NTLM sign-in

`auth = windows` and `auth = ntlm` are accepted in `connections.ini`, as on
[SQL Server](sqlserver.md#sign-in-methods), but Synapse does not take
Windows logins.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `synapse`, `mssql` or `sqlserver` | required |
| `host` | The workspace's SQL endpoint, such as `myworkspace.sql.azuresynapse.net` or `myworkspace-ondemand.sql.azuresynapse.net` | required |
| `port` | TCP port | 1433 |
| `database` | Database or dedicated pool to open | required |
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

TLS follows the shared rules in [TLS](../connections.md#tls).

## What you can query

The catalog lists schemas, then tables and views, then columns with their
types. Where Synapse does not let gridpnt read `sys.extended_properties` or
`sys.indexes`, it lists the same entries without comments or `pk` marks.

```sql
SELECT TOP 100 product_id, SUM(quantity) AS sold
FROM dbo.sales
GROUP BY product_id
ORDER BY sold DESC
```

The read-only check is the same as on [SQL Server](sqlserver.md): one read
statement at a time, with writes, DDL, `SELECT ... INTO`, `EXEC`, `SET`,
`USE` and `OPENROWSET` refused, and the server must report each statement
as a `SELECT`. `OPENROWSET` is refused even though serverless SQL pools use
it to read files, so query those files through views or external tables
that someone has made. See [Safety](../safety.md).

## In your editor

`gridpnt lsp` reads Synapse's T-SQL as for
[SQL Server](sqlserver.md#in-your-editor): names in brackets, `GO`
batches, `@variables` and `TOP` row limits.

## Notes

- Rows stop on the server one past the row cap, `Ctrl-c` and the timeout
  stop the query on the server, and values show as on
  [SQL Server](sqlserver.md#notes).

## See also

- [Microsoft SQL Server](sqlserver.md)
- [Azure SQL Database and Managed Instance](azure-sql.md)
- [Microsoft Fabric](fabric.md)
