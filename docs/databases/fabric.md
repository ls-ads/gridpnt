# Microsoft Fabric (SQL endpoints and warehouses)

A Fabric warehouse, and the SQL analytics endpoint of a lakehouse, speak
SQL Server's protocol, so gridpnt reaches them with its own SQL Server
client (TDS 7.4 over TLS), signed in with Microsoft Entra ID.

| | |
|---|---|
| Connection type | `fabric` (`mssql` and `sqlserver` work the same) |
| Query language | SQL (T-SQL, as Fabric supports it) |
| Default port | 1433 |
| Read-only on the server | A lakehouse's SQL analytics endpoint is read-only itself; a warehouse is not, so use an identity that may only read it. Each query also runs in a transaction that gridpnt always rolls back |
| Write mode | Supported with `write = on`, for a warehouse; a SQL analytics endpoint takes no writes |
| Wizard | `gridpnt config add`, then choose `fabric`; or `gridpnt config add NAME --type fabric --host HOST --database DB --auth entra` |

## Quick start

```ini
[fabric]
type = fabric
host = xyz.datawarehouse.fabric.microsoft.com
database = SalesLakehouse
auth = entra
```

`host` is the SQL connection string Fabric shows in the item's settings,
and `database` is the warehouse's or lakehouse's name. Sign in to the Azure
CLI once, then open the connection:

```sh
az login
gridpnt fabric
```

Keep `auth = entra`: without it gridpnt tries a SQL login, the default for
this client, which Fabric refuses. The wizard (`gridpnt config add` with no
flags) writes it for you when you choose `fabric`, and does not ask how to
sign in.

## Sign-in methods

### Microsoft Entra ID (`auth = entra`)

The only method Fabric accepts.

- `auth = entra` (also `azure` or `aad`). `user` is not used.
- The access token is `AZURE_SQL_TOKEN` when it is set. Otherwise gridpnt
  runs `az account get-access-token --resource https://database.windows.net/`
  and uses the account you signed in with `az login`.
- For a service principal, get a token for `https://database.windows.net/`
  your own way and put it in `AZURE_SQL_TOKEN`. The principal needs access
  to the workspace or to the item.

The other `auth` values gridpnt knows (`sql`, `windows`, `ntlm`, described
on the [SQL Server](sqlserver.md#sign-in-methods) page) are accepted in
`connections.ini`, but Fabric refuses them when you connect.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `fabric`, `mssql` or `sqlserver` | required |
| `host` | The item's SQL connection string, such as `xyz.datawarehouse.fabric.microsoft.com` | required |
| `port` | TCP port | 1433 |
| `database` | The warehouse or lakehouse to open | required |
| `auth` | `entra` | `sql`, which Fabric refuses |
| `sslmode` | `require`, `prefer` or `disable` | `require` |
| `ssl_ca` | PEM file of CA certificates to trust instead of the operating system's store (`sslrootcert` works too) | the OS trust store |
| `tls_server_name` | Name the server's certificate must carry, when it is not `host` | `host` |
| `trust_server_certificate` | `on` accepts any certificate; not needed for Fabric | `off` |
| `pin` | Comma-separated schemas, or `schema.table` names: the only ones the catalog lists | every user schema |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` allows confirmed writes and DDL in the terminal interface ([write mode](../connections.md#write-mode)) | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

`user` and `spn` are read too, but Entra ID sign-in uses neither. TLS
follows the shared rules in [TLS](../connections.md#tls).

## What you can query

The catalog lists schemas, then tables and views, then columns with their
types. Where Fabric does not let gridpnt read `sys.extended_properties` or
`sys.indexes`, it lists the same entries without comments or `pk` marks.

```sql
SELECT TOP 100 region, SUM(amount) AS total
FROM dbo.sales
GROUP BY region
ORDER BY total DESC
```

The read-only check is the same as on [SQL Server](sqlserver.md): one read
statement at a time, with writes, DDL, `SELECT ... INTO`, `EXEC`, `SET` and
`USE` refused, and the server must report each statement as a `SELECT`.
See [Safety](../safety.md).

## In your editor

`gridpnt lsp` reads Fabric's T-SQL as for
[SQL Server](sqlserver.md#in-your-editor): names in brackets, `GO`
batches, `@variables` and `TOP` row limits.

## Notes

- Rows stop on the server one past the row cap, `Ctrl-c` and the timeout
  stop the query on the server, and values show as on
  [SQL Server](sqlserver.md#notes).
- A Fabric Eventhouse is a different engine, queried with KQL: see
  [Azure Data Explorer (Kusto) and Fabric Eventhouse](kusto.md).

## See also

- [Microsoft SQL Server](sqlserver.md)
- [Azure SQL Database and Managed Instance](azure-sql.md)
- [Azure Synapse Analytics](synapse.md)
- [Azure Data Explorer (Kusto) and Fabric Eventhouse](kusto.md)
