# Microsoft Dataverse

Dataverse, the data platform under Power Apps and Dynamics 365, has a
read-only TDS endpoint that speaks SQL Server's protocol. gridpnt reaches
it with its own SQL Server client on port 5558, signed in with a Microsoft
Entra ID token for the environment.

| | |
|---|---|
| Connection type | `dataverse` |
| Query language | SQL (the read-only T-SQL that Dataverse's TDS endpoint runs) |
| Default port | 5558 |
| Read-only on the server | Yes: the TDS endpoint runs only reads |
| Write mode | Not available: `write = on` is refused |
| Wizard | `gridpnt config add NAME --type dataverse --host ENVIRONMENT.crm.dynamics.com` |

## Quick start

```ini
[crm]
type = dataverse
host = contoso.crm.dynamics.com
```

Sign in to the Azure CLI once, then open the connection:

```sh
az login
gridpnt crm
```

The database defaults to the environment's name, the first part of the
host (`contoso` here). The TDS endpoint must be turned on for the
environment, which an administrator does in the Power Platform admin
center. The wizard (`gridpnt config add` with no flags) offers `dataverse`
and asks for the host.

## Sign-in methods

### Microsoft Entra ID

The only method. Leave `auth` out, or set it to `entra` (also `azure` or
`aad`); any other value is refused.

- The access token is `DATAVERSE_TOKEN` when it is set. Otherwise gridpnt
  runs `az account get-access-token --resource https://HOST/`, the
  environment's own URL, and uses the account you signed in with
  `az login`.
- For a service principal, get a token for the environment's URL your own
  way and put it in `DATAVERSE_TOKEN`. The principal needs an application
  user in the environment with a security role that can read the tables.
- gridpnt sends a Dataverse token only to a Dataverse host: one ending in
  `.dynamics.com`, `.dynamics.cn`, `.microsoftdynamics.us`,
  `.appsplatform.us` or `.microsoftdynamics.de`. Any other `host` is
  refused when the connection is read.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `dataverse` | required |
| `host` | The environment's host, such as `contoso.crm.dynamics.com` | required |
| `port` | TCP port | 5558 |
| `database` | Database to open | the environment's name, from `host` |
| `auth` | `entra`, the only method | `entra` |
| `sslmode` | `require`, `prefer` or `disable` | `require` |
| `ssl_ca` | PEM file of CA certificates to trust instead of the operating system's store (`sslrootcert` works too) | the OS trust store |
| `tls_server_name` | Name the server's certificate must carry, when it is not `host` | `host` |
| `trust_server_certificate` | `on` accepts any certificate; not needed for Dataverse | `off` |
| `pin` | Comma-separated schemas, or `schema.table` names: the only ones the catalog lists | every schema |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads from Dataverse | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

`user` and `spn` are read too, but Entra ID sign-in uses neither. TLS
follows the shared rules in [TLS](../connections.md#tls).

## What you can query

The catalog lists schemas, then tables and views, then columns with their
types, as Dataverse's system views describe them. Tables go by their
logical names, such as `account` and `contact`.

```sql
SELECT TOP 10 name, revenue
FROM account
ORDER BY revenue DESC
```

gridpnt's read-only check is the same as on [SQL Server](sqlserver.md):
one read statement at a time, with writes, DDL, `SELECT ... INTO`, `EXEC`,
`SET` and `USE` refused. Dataverse refuses writes on its own as well. See
[Safety](../safety.md).

## In your editor

`gridpnt lsp` reads Dataverse's T-SQL as for
[SQL Server](sqlserver.md#in-your-editor): names in brackets and `TOP` row
limits.

## Notes

- Rows stop on the server one past the row cap, `Ctrl-c` and the timeout
  stop the query on the server, and values show as on
  [SQL Server](sqlserver.md#notes).
- Dataverse applies its own limits to what the TDS endpoint returns and how
  long a query may run; a query that hits them fails with Dataverse's
  message.

## See also

- [Microsoft SQL Server](sqlserver.md)
