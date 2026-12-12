# Azure Table Storage

Azure Table Storage keeps schemaless entities in tables, inside an Azure
storage account. gridpnt reads it through the Table service's REST API
over HTTPS. The same connection type opens Azure Cosmos DB for Table,
which speaks the same protocol.

| | |
|---|---|
| Connection type | `azuretable` (also `azure-table`, `azuretables`) |
| Query language | JSON query: a table, an OData filter, properties and a row count |
| Default port | 443; 10002 for Azurite on this machine |
| Read-only on the server | Yes: gridpnt sends only `GET`s of tables and entities |
| Write mode | Not available: gridpnt only reads from Azure Table Storage |
| Wizard | `gridpnt config set`, then choose `azuretable`; or `gridpnt config set NAME --type azuretable --account ACCOUNT` |

## Quick start

```ini
[tables]
type = azuretable
account = mystorage        ; https://mystorage.table.core.windows.net
table = people             ; optional: for queries that name none
```

Sign in with the Azure CLI, then open it:

```sh
az login
gridpnt tables
```

For Cosmos DB for Table, give the endpoint instead of `account`:

```ini
[cosmos_tables]
type = azuretable
host = https://myaccount.table.cosmos.azure.com
```

## Sign-in methods

gridpnt uses the first of these it finds: `AZURE_TABLE_SAS`, then
`AZURE_TABLE_TOKEN`, then the Azure CLI. Credentials go only to Azure's
table hosts over HTTPS (`*.table.core.windows.net`, the US Government and
China clouds' table hosts, and `*.table.cosmos.azure.com`), or to this
machine; any other `host` is refused.

### Entra ID through the Azure CLI

Run `az login` first. gridpnt runs
`az account get-access-token --resource https://storage.azure.com/` (for
Cosmos DB for Table, `--resource https://cosmos.azure.com`) and gets a new
token after 45 minutes. Give the identity a role that only reads, such as
"Storage Table Data Reader" (for Cosmos DB, its built-in data reader
role). An `az` token never goes to this machine.

### SAS token

`AZURE_TABLE_SAS` holds a shared access signature: its query string
(`sv=...&sig=...`, a leading `?` is fine), which gridpnt adds to every
URL. A SAS that grants only read and list (`sp=rl`) keeps the connection
read-only on the server. A SAS for one table (`sp=r`) cannot list tables,
so set `pin` to that table.

### Bearer token

`AZURE_TABLE_TOKEN` holds a Microsoft Entra access token you already
have. It is sent as it is and not renewed.

### Azurite

Azurite, the local emulator, is reached at
`host = http://127.0.0.1:10002/devstoreaccount1`. It gets only what you
export: a SAS in `AZURE_TABLE_SAS` or a token in `AZURE_TABLE_TOKEN`; with
neither, requests carry no credentials.

Account keys and connection strings are not supported, and settings that
would hold them (`key`, `account_key`, `connection_string`, `sas`,
`sas_token`, `token`, `password`) are refused in `connections.ini`. See
[Credentials](../connections.md#credentials).

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `azuretable`, `azure-table` or `azuretables` | required |
| `account` | Storage account name, 3 to 24 lower-case letters and digits; means `https://<account>.table.core.windows.net` | set `account` or `host` |
| `host` | The table endpoint's URL: a national cloud's, Cosmos DB for Table's (`https://<account>.table.cosmos.azure.com`), or Azurite's | set `account` or `host` |
| `table` | Table for queries that name none | none |
| `sslmode` | `require` (also `verify-full`), `prefer` or `disable` for `host` | HTTPS, or plain HTTP to this machine |
| `trust_server_certificate` | `on` skips the certificate check, for tests only | `off` |
| `pin` | Comma-separated table names: listed without asking the service, which a SAS for one table needs | every table |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from Azure Table Storage | `off` |
| `allow` | The powers `gridpnt mcp` may grant AI agents ([privacy mode](../connections.md#privacy-mode)) | `none` |

Set `account` or `host`, not both. Certificates are checked against your
operating system's trust store; see [TLS](../connections.md#tls) and
[Proxies](../connections.md#proxies).

## What you can query

The catalog shows tables (or the pinned ones), then each table's
properties and their types, from a sample of 20 entities, since a table
has no schema of its own.

A query is one JSON object:

```json
{"table": "people", "filter": "PartitionKey eq 'eu' and Age gt 30", "select": ["Name", "Age"], "top": 100}
```

`table` may be left out for the connection's own. `filter`, `select` and
`top` become the OData options `$filter`, `$select` and `$top`.

The filter is held to the grammar the service documents: comparisons
(`eq`, `ne`, `gt`, `ge`, `lt`, `le`) between property names and literals
(`'text'` with `''` for a quote, numbers, `123L`, `true`, `false`,
`datetime'...'`, `guid'...'`, `X'...'` or `binary'...'`), joined by `and`,
`or`, `not` and parentheses, with keywords in lower case. Functions,
arithmetic, paths, lists, parameter aliases and anything else are
refused, as are unknown or repeated keys and table or property names the
service would not accept. See [Safety](../safety.md).

## In your editor

Besides what [Your editor](../editor.md#the-json-languages) lists for
every JSON language, `gridpnt lsp` reads the `filter` string as OData as
you type. Completion offers the table's properties, `PartitionKey`,
`RowKey`, `Timestamp` and `not` where a property goes; `eq`, `ne`, `gt`,
`ge`, `lt` and `le` after one; `true`, `false`, `datetime''`, `guid''`
and `X''` where a value goes; and `and` and `or` after a comparison.
When the read-only check refuses a filter, its reason is shown where the
filter goes wrong, and the filter is highlighted word by word.

## Notes

- **Cost.** Azure Table storage bills each request, the sample the
  catalog reads to learn properties included. The grid's footer says so the
  first time browsing reads one. An agent needs the `spend` power and
  `confirm: true` for every query and for that sample; without them the
  catalog lists only `PartitionKey`, `RowKey` and `Timestamp` and says the fields were not sampled (see
  [AI agents](../agents.md)). `gridpnt lsp` never reads the sample: it
  offers fields the grid or an agent has already read.
- **Limits.** Entities come a page at a time (up to 1,000 each), with
  `$top` set to what is still wanted, until one past the row cap (10,000
  rows, a preview 1,000) or the query's own `top`.
- **Cancel.** `Ctrl-c` stops gridpnt waiting at once and asks for no
  further page; a page already asked for goes on until the service answers
  or the timeout closes its connection.
- **Values.** `PartitionKey`, `RowKey` and `Timestamp` come first, then
  the other properties in the order the service sent them. 64-bit numbers
  keep every digit; binary values show by their size.
- **The catalog is remembered** between runs. Press `R` on a table to
  re-read it.

## See also

- [Azure Cosmos DB](cosmosdb.md), for Cosmos DB's NoSQL API.
- [Amazon DynamoDB](dynamodb.md), another key-value store in the cloud.
