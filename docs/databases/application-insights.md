# Azure Application Insights

gridpnt queries an Application Insights app with KQL through the
Application Insights query API. It is the same connection type as
[Azure Monitor Logs](azure-monitor.md), which describes the settings the two
share; a connection reads an app when it names one with `app`.

| | |
|---|---|
| Connection type | `appinsights` (also `applicationinsights`, or any name of [Azure Monitor Logs](azure-monitor.md)) |
| Query language | KQL |
| Read-only on the server | Yes: the query API only runs queries |
| Write mode | Not available |
| Wizard | `gridpnt config add`, then choose `appinsights`; or `gridpnt config add NAME --type appinsights --app APPLICATION-ID` |

## Quick start

```ini
[app_logs]
type = appinsights
app = 00000000-0000-0000-0000-000000000000   ; the app's Application ID
timespan = P1D                               ; optional: every query covers the last day
```

```sh
az login
gridpnt app_logs
```

The Application ID is on the app's API Access page in the Azure portal.
Choose `appinsights` in the wizard and it asks for this ID; with flags,
`--app ID` sets it and `--timespan P1D` the time span.

## Sign-in methods

gridpnt uses `AZURE_MONITOR_TOKEN` when it is set, and otherwise asks the
Azure CLI. Either way the token goes only to `api.applicationinsights.io`,
or its US Government (`api.applicationinsights.us`) and China
(`api.applicationinsights.azure.cn`) counterparts, over HTTPS. Any other
`host` is refused. Application Insights API keys are not used.

### Azure CLI (Microsoft Entra ID)

Run `az login`. gridpnt asks for a token with
`az account get-access-token --resource https://api.applicationinsights.io`
(or the sovereign cloud's address) when it first needs one, and again
before it expires. A reader role on the app, such as Monitoring Reader, is
enough.

### Token in the environment

`AZURE_MONITOR_TOKEN` holds a Microsoft Entra ID token you already have for
`https://api.applicationinsights.io`. It is used as it is and not renewed.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `appinsights` or `applicationinsights` | required |
| `app` | The app's Application ID (letters, digits and `-`) | required |
| `timespan` | ISO 8601 time span applied to every query, such as `P1D` or `PT6H` | none: only the query's own time filter |
| `host` | The API's address, for a sovereign cloud, such as `https://api.applicationinsights.us` | `https://api.applicationinsights.io` |
| `sslmode` | `require` (also `verify-full`), `prefer` or `disable` | HTTPS |
| `trust_server_certificate` | `on` skips certificate checks, for a test server only | `off` |
| `pin` | Comma-separated table names: the only tables gridpnt lists | every table |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from Application Insights | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

With `workspace` in place of `app`, the same connection reads a Log
Analytics workspace instead, whatever its type is called; see
[Azure Monitor Logs](azure-monitor.md). Setting both is refused.
Certificates are checked against your operating system's trust store; see
[TLS](../connections.md#tls) and [Proxies](../connections.md#proxies).
`token`, `api_key`, `key` and other secrets are refused in
`connections.ini` ([Credentials](../connections.md#credentials)).

## What you can query

The catalog lists the app's tables, such as `requests`, `dependencies`,
`exceptions`, `traces`, `pageViews` and `customEvents`, and their columns
with their types, from the API's metadata.

Queries are KQL: any number of `let` statements, then one query.

```kusto
requests
| where success == false
| summarize failures = count() by name
| order by failures desc
```

A workspace-based app also keeps its data in a Log Analytics workspace,
where the same records sit in tables such as `AppRequests`. To query them
there, connect to the workspace through
[Azure Monitor Logs](azure-monitor.md).

The read-only check is the one
[Azure Monitor Logs](azure-monitor.md#what-you-can-query) uses: only reading
operators, no `set` statements, no plugins that run code or call other
services, no `externaldata`, `external_table` or `cluster()`, and no control
commands. See [the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads KQL here as for
[Azure Data Explorer](kusto.md#in-your-editor): completion of the
app's tables and of the columns each stage of a query has, and only of
the operators gridpnt runs, with warnings for a table or column the
cache does not have. See [Your editor](../editor.md#kql).

## Notes

- **Limits.** gridpnt appends `| take` with one row past the 10,000-row cap,
  so the server stops there. Previews read 100 rows.
- **Timeout and cancel.** Each request asks the server to give up at
  gridpnt's timeout. `Ctrl-c` stops gridpnt waiting; the server stops at
  that limit.
- **Privacy mode.** When an AI agent works in privacy mode, gridpnt refuses
  `pivot` and `bag_unpack`, since they name columns after cell values
  ([privacy mode](../connections.md#privacy-mode)).

## See also

- [Azure Monitor Logs (Log Analytics)](azure-monitor.md), which shares this
  connection type.
- [Azure Data Explorer (Kusto) and Fabric Eventhouse](kusto.md), also
  queried with KQL.
