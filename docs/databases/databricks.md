# Databricks

gridpnt reads Databricks over its REST APIs: the catalog comes from Unity
Catalog, and queries run on a SQL warehouse through the SQL Statement
Execution API. Databricks on AWS, Azure and Google Cloud work the same way.

| | |
|---|---|
| Connection type | `databricks` |
| Query language | SQL (Databricks SQL) |
| Read-only on the server | No: Databricks has no read-only session, so use a token that can only read |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config set`, then choose `databricks`; or `gridpnt config set NAME --type databricks --warehouse ID` |

## Quick start

If you already use the Databricks CLI, name its profile and your SQL
warehouse:

```ini
[work]
type = databricks
profile = DEFAULT              ; a profile in ~/.databrickscfg
warehouse = 1234567890abcdef   ; the SQL warehouse ID
```

Open it with `gridpnt work`. The token comes from that profile: its
`token`, or the login the Databricks CLI keeps for it. gridpnt never stores
a token of its own.

The warehouse ID is the last part of the warehouse's HTTP path, which its
Connection details tab shows as `/sql/1.0/warehouses/1234567890abcdef`.
Queries run only on a SQL warehouse; all-purpose clusters are not used.

`gridpnt config set` with no flags starts the wizard, which lists the
profiles it finds in `~/.databrickscfg` and asks for the rest.

Without a profile, give the workspace address and export a token:

```ini
[work]
type = databricks
host = adb-1234567890123456.7.azuredatabricks.net
warehouse = 1234567890abcdef
```

```sh
export DATABRICKS_TOKEN=your-personal-access-token
gridpnt work
```

## Sign-in methods

gridpnt looks for a token in this order and uses the first it finds:

1. the `token` of the connection's profile in `~/.databrickscfg`;
2. `DATABRICKS_TOKEN`;
3. an OAuth client ID and secret for a service principal;
4. the Databricks CLI (`databricks auth token`);
5. on Azure Databricks, the Azure CLI, when the Databricks CLI gives no
   token.

A credential is only ever sent to the workspace it belongs to. A profile's
`token`, `client_id` and `client_secret` are used only when the profile's
`host` is the workspace being opened, and `DATABRICKS_TOKEN`,
`DATABRICKS_CLIENT_ID` and `DATABRICKS_CLIENT_SECRET` only when
`DATABRICKS_HOST` is unset or names that same workspace.

### Personal access token in a profile

The simplest choice for your own account. Keep the token in a profile of
`~/.databrickscfg`, the Databricks CLI's own file, and name the profile on
the connection:

```ini
; ~/.databrickscfg
[DEFAULT]
host  = https://adb-1234567890123456.7.azuredatabricks.net
token = your-personal-access-token
```

`profile` picks the profile. Without it, gridpnt uses the profile named in
`DATABRICKS_CONFIG_PROFILE`, else `DEFAULT`. `DATABRICKS_CONFIG_FILE` points
at another file instead of `~/.databrickscfg`. A profile named on the
connection that is not in the file is an error; a missing `DEFAULT` profile
is not.

### Token in the environment

`DATABRICKS_TOKEN` holds a personal access token, which suits scripts and
CI. It is used when the profile has no token.

### OAuth for a service principal

For an unattended reader, use a service principal with an OAuth secret
(machine-to-machine OAuth). Set its client ID as `client_id` on the
connection, or as `client_id` in the profile, or in `DATABRICKS_CLIENT_ID`.
The secret comes from `DATABRICKS_CLIENT_SECRET` or the profile's
`client_secret`, never from `connections.ini`.

```ini
[reader]
type = databricks
host = dbc-a1b2c3d4-e5f6.cloud.databricks.com
warehouse = 1234567890abcdef
client_id = 00000000-0000-0000-0000-000000000000
```

```sh
export DATABRICKS_CLIENT_SECRET=your-oauth-secret
```

gridpnt exchanges the ID and secret at the workspace's `/oidc/v1/token`
endpoint for a token with the `all-apis` scope, and fetches a new one when
the workspace refuses the old one.

### Databricks CLI login

When none of the above gives a token, gridpnt asks the Databricks CLI for
one: `databricks auth token --profile NAME` when the connection's profile is
for this workspace, otherwise `databricks auth token --host WORKSPACE`. Any
sign-in the CLI manages works, including OAuth in your browser:

```sh
databricks auth login --host https://adb-1234567890123456.7.azuredatabricks.net
```

These tokens last about an hour. When the workspace refuses one, gridpnt
asks the CLI again. If the CLI is missing or has no login, the error names
the `databricks auth login` command to run.

### Azure CLI (Microsoft Entra ID)

On Azure Databricks (`*.azuredatabricks.net`), when the Databricks CLI is
missing or gives no token, gridpnt runs `az account get-access-token` for a
Microsoft Entra ID token for Azure Databricks, whose application ID is
`2ff814a6-3304-4ab8-85cb-cd0e6f879c1d`. Run `az login` first.

### Workspace address

The address is the connection's `host`, else the profile's `host`, else
`DATABRICKS_HOST`. `https://` is added when it is missing. Plain `http://` is
refused except for `localhost` and `127.0.0.1`, so a token never crosses the
network unencrypted.

### When sign-in fails

| Message | What to do |
|---|---|
| `profile [NAME] was not found in .databrickscfg` | The profile named on the connection is not in `~/.databrickscfg` (or the file `DATABRICKS_CONFIG_FILE` names). |
| `no workspace address` | Set `host` on the connection or in the profile, or set `DATABRICKS_HOST`. |
| `no token for WORKSPACE` | No credential was found and the Databricks CLI is not installed. Use one of the methods above. |
| `the Databricks CLI gave no token` | Run the `databricks auth login` command the message names. |
| `Databricks OAuth M2M token exchange failed` | Check the service principal's client ID and secret, and that it belongs to this workspace. |
| `Databricks said no (HTTP 403)` | Signed in, but the identity may not use the warehouse or read that object. |

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `databricks` | required |
| `warehouse` | ID of the SQL warehouse that runs queries | required |
| `profile` | Profile in `~/.databrickscfg` that gives the address and credentials | `DATABRICKS_CONFIG_PROFILE`, else `DEFAULT` |
| `host` | Workspace address, such as `adb-1234567890123456.7.azuredatabricks.net` | the profile's `host`, else `DATABRICKS_HOST` |
| `client_id` | Service principal's OAuth client ID; the secret comes from `DATABRICKS_CLIENT_SECRET` | the profile's `client_id`, else `DATABRICKS_CLIENT_ID` |
| `pin` | Comma-separated `catalog` or `catalog.schema` names: the only parts of the catalog gridpnt lists | everything |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` allows confirmed writes and DDL in the terminal interface ([write mode](../connections.md#write-mode)) | `off` |
| `allow` | The powers `gridpnt mcp` may grant AI agents ([privacy mode](../connections.md#privacy-mode)) | `none` |

There are no TLS settings: certificates are checked against your operating
system's trust store ([TLS](../connections.md#tls)), and proxy variables
such as `HTTPS_PROXY` are honoured ([Proxies](../connections.md#proxies)).
`token`, `client_secret` and other secrets are refused in `connections.ini`
([Credentials](../connections.md#credentials)).

Environment variables gridpnt reads for Databricks:

| Variable | Use |
|---|---|
| `DATABRICKS_CONFIG_FILE` | Another file instead of `~/.databrickscfg` |
| `DATABRICKS_CONFIG_PROFILE` | The profile when the connection names none |
| `DATABRICKS_HOST` | The workspace when neither the connection nor the profile names one |
| `DATABRICKS_TOKEN` | A personal access token |
| `DATABRICKS_CLIENT_ID` | A service principal's client ID |
| `DATABRICKS_CLIENT_SECRET` | A service principal's OAuth secret |

## What you can query

The catalog comes from Unity Catalog: catalogs, schemas, tables and views
(materialised and metric views are listed as views), then columns with
their types, `pk`, `not null` and `fk -> target` from Unity Catalog's
primary and foreign key constraints. Comments are shown when you select an
entry. With `pin`, gridpnt lists only the pinned catalogs and schemas and
never asks the server for the rest.

Queries are Databricks SQL, one statement at a time:

```sql
SELECT order_date, sum(amount) AS total
FROM main.sales.orders
WHERE order_date >= date_sub(current_date(), 30)
GROUP BY order_date
ORDER BY order_date
```

The read-only check lets through `SELECT`, `WITH`, `VALUES`, `SHOW`,
`DESCRIBE` and `EXPLAIN`, and refuses writes, DDL, `SET`, `USE`,
`OPTIMIZE`, `VACUUM` and anything it does not recognise. Databricks has no
read-only session to back this up, so the token's own permissions are the
real limit: use one that can read only what you mean to read. See
[the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads Databricks SQL: three-part Unity Catalog names,
completed a part at a time, `LATERAL VIEW`, `QUALIFY`, `PIVOT`, lambdas,
the `:path` of JSON values with `::` casts, `:param` markers, and pipe
syntax (`FROM t |> WHERE ...`), where a row limit is added as the step
`|> LIMIT 100`. A name that needs quotes goes in backticks. The `system`
tables, such as `system.query.history` and `system.billing.usage`, are
offered with what each holds, and never flagged unknown. A code action
writes `x::type` as `CAST(x AS type)` and back.

Functions are read with `SHOW FUNCTIONS`, which gives their names alone;
each is described with `DESCRIBE FUNCTION` the first time you hover over
it, complete it or type its arguments, up to 32 a session. The language
server never starts a stopped warehouse. The first statement it sends asks
for the server's version; when the warehouse is not running, gridpnt
refuses it. Once a statement it sends for functions fails, at the start or
later because the warehouse stopped, the language server reads and
describes no more functions for the rest of the session. Its catalog
comes from Unity Catalog, which needs no warehouse. See
[Your editor](../editor.md#sql).

## Notes

- **Browsing is free.** The catalog comes from Unity Catalog, not from a
  warehouse, so browsing never starts one.
- **Starting a warehouse costs money.** When the warehouse is not running,
  the query that would start it is not sent: gridpnt says so, and running
  the query again goes ahead. gridpnt asks the warehouse's state before
  every query, so one that has stopped by itself since is warned about
  again.
- **Big results are cut short, not refused.** gridpnt keeps the first
  10,000 rows or about 16 MiB, whichever comes first, and the status line
  says TRUNCATED. A table preview reads 1,000 rows.
- **Cancel means cancel.** `Ctrl-c` and the 10-minute timeout cancel the
  statement on the warehouse.
- **The catalog is remembered** between runs. Press `R` on a schema or
  table to re-read it.
- **Values.** Arrays, maps, structs and VARIANT values are shown as JSON,
  with numbers unquoted and struct fields in their declared order. Binary
  values are shown as hex, such as `X'DEADBEEF'`, and timestamps in UTC,
  such as `2026-01-31 09:30:00`.
- **Delta Sharing tables** in Unity Catalog can show no columns the first
  time while Databricks loads their metadata; gridpnt waits briefly and
  asks again.
- **Write mode** runs a confirmed statement on the same warehouse, with the
  same warehouse check. AI agents never write, even with `write = on`
  ([AI agents](../agents.md)).

## See also

- [Delta Sharing](delta-sharing.md), to read a share someone sends you.
- [Apache Iceberg REST catalogs](iceberg.md), which include Unity Catalog's.
- [Apache Spark Thrift Server](spark.md).
