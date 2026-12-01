# Azure Data Explorer (Kusto) and Fabric Eventhouse

gridpnt queries Azure Data Explorer clusters and Microsoft Fabric
Eventhouses with KQL over their REST API. Every request asks the server to
run read-only.

| | |
|---|---|
| Connection type | `kusto` (also `adx`, `eventhouse`) |
| Query language | KQL |
| Default port | 443; 8080 for the local emulator |
| Read-only on the server | Yes: every request asks the server to run read-only |
| Write mode | Not available |
| Wizard | `gridpnt config add`, then choose `kusto`; or `gridpnt config add NAME --type kusto --host URL --database NAME` |

## Quick start

```ini
[telemetry]
type = kusto
host = https://mycluster.westeurope.kusto.windows.net
database = Telemetry      ; queries run in this database
```

```sh
az login
gridpnt telemetry
```

For a Fabric Eventhouse, `host` is the Eventhouse's query URI, which Fabric
shows on the Eventhouse's page (it ends in `.kusto.fabric.microsoft.com`).

## Sign-in methods

gridpnt uses `KUSTO_TOKEN` when it is set, and otherwise asks the Azure
CLI. A plain `http://` address, such as the local emulator's, gets no
token at all: a token is only ever sent over TLS.

### Azure CLI (Microsoft Entra ID)

Run `az login`. gridpnt then asks for a token with
`az account get-access-token --resource RESOURCE` when it first needs one,
and again before it expires. The resource is the cluster's own address,
such as `https://mycluster.westeurope.kusto.windows.net`; for a Fabric
Eventhouse it is `https://api.kusto.windows.net`. Set `oauth_resource` when
your cluster needs another. A viewer role on the database, such as
Database Viewer, is enough.

### Token in the environment

`KUSTO_TOKEN` holds a Microsoft Entra ID token you already have, for
example from a service principal. It is used as it is and not renewed.

### Local emulator

The Kusto emulator on this machine needs no sign-in:

```ini
[kusto_local]
type = kusto
host = http://localhost:8080
database = NetDefaultDB
```

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `kusto` | required |
| `host` | The cluster's or Eventhouse's query URI, or a host name | required |
| `port` | Port, when `host` has none | 443, or 8080 for a bare host name on this machine |
| `database` | Database that queries run in | required |
| `oauth_resource` (or `resource`) | Entra ID resource to ask the Azure CLI for | the cluster's address, or `https://api.kusto.windows.net` for Fabric |
| `sslmode` | `require` (also `verify-full`), `prefer` or `disable` | HTTPS, or plain HTTP for this machine |
| `trust_server_certificate` | `on` skips certificate checks, for a self-signed test server only | `off` |
| `pin` | Comma-separated `database` or `database.table` names: the only parts of the catalog gridpnt lists | everything |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from Kusto | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Plain `http://` to another machine is refused unless `sslmode = disable`.
Certificates are checked against your operating system's trust store; see
[TLS](../connections.md#tls) and [Proxies](../connections.md#proxies).
`token`, `client_secret`, `app_key` and other secrets are refused in
`connections.ini` ([Credentials](../connections.md#credentials)).

## What you can query

The catalog lists databases, their tables and materialised views, and each
one's columns with their KQL types. A user who may not list databases still
sees the connection's `database` and any pinned ones.

Queries are KQL: any number of `let` statements, then one query.

```kusto
StormEvents
| where StartTime >= datetime(2007-06-01)
| summarize events = count() by State
| top 10 by events
```

The read-only check allows only reading operators and refuses, among
others:

- control commands, except `.show databases`, `.show tables`,
  `.show table T schema as json`, `.show table T cslschema`,
  `.show materialized-views` and `.show functions`;
- `set` statements, and `alias`, `declare` and `restrict`;
- more than one query, and `fork` and `facet`;
- `evaluate` plugins that run code or call other services, such as
  `python`, `r`, `sql_request` and `http_request`;
- `externaldata`, `external_table` and `cluster()`.

Every request also asks the server to refuse writes, callouts, external
data, other clusters and sandboxed code, and to read the text only as KQL.
See [the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads KQL with an engine of its own that follows the
columns down a pipeline, from the catalog's tables through `extend`,
`project`, `summarize` and `join`. Completion offers the columns a stage
has and only the operators gridpnt runs. A table or column the cache
does not have is marked, once the cache lists every table it could be,
and so is an operator written in the wrong case, since Kusto's are
case-sensitive. See
[Your editor](../editor.md#kql).

## Notes

- **Limits.** The server is asked for one row past the 10,000-row cap, and
  reading stops there or at about 16 MiB.
- **Timeout and cancel.** The server's own timeout matches gridpnt's 10
  minutes. `Ctrl-c` sends `.cancel query` for the request; users may always
  cancel their own queries.
- **Privacy mode.** When an AI agent works in privacy mode, gridpnt refuses
  `pivot` and `bag_unpack`, since they name columns after cell values
  ([privacy mode](../connections.md#privacy-mode)).

## See also

- [Azure Monitor Logs](azure-monitor.md) and
  [Azure Application Insights](application-insights.md), also queried with
  KQL.
