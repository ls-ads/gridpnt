# Azure Monitor Logs (Log Analytics)

gridpnt queries a Log Analytics workspace, Microsoft Sentinel's included,
with KQL through the Azure Monitor Logs query API. The same connection type
reads an Application Insights app; see
[Azure Application Insights](application-insights.md).

| | |
|---|---|
| Connection type | `azuremonitor` (also `azure-monitor`, `loganalytics`, `log-analytics`, `sentinel`; `appinsights` and `applicationinsights` are further names for it) |
| Query language | KQL |
| Read-only on the server | Yes: the Logs query API only runs queries |
| Write mode | Not available |
| Wizard | `gridpnt config add`, then choose `azuremonitor`; or `gridpnt config add NAME --type azuremonitor --workspace ID` |

## Quick start

```ini
[logs]
type = azuremonitor
workspace = 00000000-0000-0000-0000-000000000000   ; the workspace ID
timespan = P1D                                     ; optional: every query covers the last day
```

```sh
az login
gridpnt logs
```

The workspace ID is on the workspace's Overview page in the Azure portal.
Microsoft Sentinel keeps its data in a Log Analytics workspace: use that
workspace's ID, with `type = sentinel` if you prefer the name. For an
Application Insights app, use `app` instead of `workspace`, as
[Azure Application Insights](application-insights.md) explains. With
flags, `--workspace ID`, `--app ID` and `--timespan P1D` set these.

## Sign-in methods

gridpnt uses `AZURE_MONITOR_TOKEN` when it is set, and otherwise asks the
Azure CLI. Either way the token goes only to Azure Monitor's own query
hosts over HTTPS: `api.loganalytics.io` and `api.applicationinsights.io`,
or their US Government (`.us`) and China (`.azure.cn`) counterparts. Any
other `host` is refused.

### Azure CLI (Microsoft Entra ID)

Run `az login`. gridpnt asks for a token for the API's own address
(`az account get-access-token --resource https://api.loganalytics.io`, or
the Application Insights or sovereign-cloud address) when it first needs
one, and again before it expires. A reader role, such as Log Analytics
Reader, is enough.

### Token in the environment

`AZURE_MONITOR_TOKEN` holds a Microsoft Entra ID token you already have,
for the same API. It is used as it is and not renewed.

### Test server on this machine

A `host` on this machine gets `AZURE_MONITOR_TOKEN` if it is set, and no
token otherwise.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `azuremonitor` | required |
| `workspace` | Log Analytics workspace ID (letters, digits and `-`) | set this or `app` |
| `app` | Application Insights application ID, instead of `workspace` ([Azure Application Insights](application-insights.md)) | set this or `workspace` |
| `timespan` | ISO 8601 time span applied to every query, such as `P1D` or `PT6H` | none: only the query's own time filter |
| `host` | The API's address, for a sovereign cloud | `https://api.loganalytics.io`, or `https://api.applicationinsights.io` for `app` |
| `sslmode` | `require` (also `verify-full`), `prefer` or `disable` | HTTPS |
| `trust_server_certificate` | `on` skips certificate checks, for a test server only | `off` |
| `pin` | Comma-separated table names: the only tables gridpnt lists | every table |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from Azure Monitor Logs (or, with `app`, from Application Insights) | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store; see
[TLS](../connections.md#tls) and [Proxies](../connections.md#proxies).
`token`, `api_key`, `client_secret` and other secrets are refused in
`connections.ini` ([Credentials](../connections.md#credentials)).

## What you can query

The catalog lists the workspace's tables and their columns with their
types, from the API's metadata.

Queries are KQL: any number of `let` statements, then one query.

```kusto
Heartbeat
| summarize last_seen = max(TimeGenerated) by Computer
| order by last_seen desc
```

The read-only check is the same as for
[Azure Data Explorer](kusto.md#what-you-can-query): only reading operators,
no `set` statements, no plugins that run code or call other services, and
no `externaldata`, `external_table` or `cluster()`. Control commands are
refused outright, since the Logs query API runs only queries. See
[the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads KQL here as for
[Azure Data Explorer](kusto.md#in-your-editor): completion of the
workspace's tables and of the columns each stage of a query has, and only of
the operators gridpnt runs, with warnings for a table or column the
cache does not have. See [Your editor](../editor.md#kql).

## Notes

- **Limits.** gridpnt appends `| take` with one row past the 10,000-row cap,
  so the server stops there. The API returns at most 64 MB. Previews read
  100 rows.
- **Timeout and cancel.** Each request asks the server to give up at
  gridpnt's timeout. `Ctrl-c` stops gridpnt waiting; the server stops at
  that limit.
- **Privacy mode.** When an AI agent works in privacy mode, gridpnt refuses
  `pivot` and `bag_unpack`, since they name columns after cell values
  ([privacy mode](../connections.md#privacy-mode)).

## See also

- [Azure Application Insights](application-insights.md), which shares this
  connection type.
- [Azure Data Explorer (Kusto) and Fabric Eventhouse](kusto.md).
