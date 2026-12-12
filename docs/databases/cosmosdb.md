# Azure Cosmos DB

Azure Cosmos DB for NoSQL is Azure's globally distributed document
database. gridpnt reads it through its REST API over HTTPS and queries it
with Cosmos DB's own SQL.

Cosmos DB's Table API has a page of its own:
[Azure Table Storage](azure-table.md).

| | |
|---|---|
| Connection type | `cosmos` (also `cosmosdb`) |
| Query language | SQL (Cosmos DB's query language) |
| Default port | 443; 8081 for the emulator on this machine |
| Read-only on the server | Yes: Cosmos DB's query API cannot write, and gridpnt sends only reads; a read-only key or a reader role makes the server refuse writes as well |
| Write mode | Not available: gridpnt only reads from Cosmos DB |
| Wizard | `gridpnt config set`, then choose `cosmos`; or `gridpnt config set NAME --type cosmos --host https://ACCOUNT.documents.azure.com --database DB --container CONTAINER` |

## Quick start

```ini
[docs]
type = cosmos
host = https://myaccount.documents.azure.com:443/
database = shop          ; optional: the one database the catalog shows
container = orders       ; optional: where queries without a container line run
```

gridpnt never stores the key. Export a read-only key of the account
before you open the connection:

```sh
export COSMOS_KEY='your-read-only-key'
gridpnt docs
```

Or leave `COSMOS_KEY` unset and sign in with `az login`.

## Sign-in methods

gridpnt uses `COSMOS_KEY` when it is set, and Microsoft Entra ID
otherwise.

### Account key

`COSMOS_KEY` holds one of the account's keys, as the portal's Keys page
shows it. gridpnt signs each request with it (HMAC-SHA256), so the key
itself never leaves your machine. Use one of the read-only keys: then
Cosmos DB refuses any write as well.

The signature carries the time, and Cosmos DB refuses a request more than
15 minutes from its own clock, so keep your clock right. Settings that
would hold a key, such as `key`, `master_key`, `account_key` or
`connection_string`, are refused in `connections.ini`. See
[Credentials](../connections.md#credentials).

### Entra ID

Without `COSMOS_KEY`, gridpnt borrows a Microsoft Entra ID token from the
Azure CLI. Run `az login` first. When the first request needs a token,
gridpnt runs

```sh
az account get-access-token --resource https://cosmos.azure.com
```

and runs it again when Cosmos DB says the token has expired. Give the
identity a data-plane role that only reads, such as "Cosmos DB Built-in
Data Reader", on the account. The token covers every account you can
reach, so it is sent only over HTTPS.

### Emulator

The emulator takes its documented account key: export it in `COSMOS_KEY`.
`host = localhost` means `http://localhost:8081`. If your emulator serves
HTTPS, write `host = https://localhost:8081`, and set
`trust_server_certificate = on` unless your system trusts the emulator's
certificate. An Entra token is never sent over plain HTTP.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `cosmos` or `cosmosdb` | required |
| `host` | The account endpoint (`https://<account>.documents.azure.com:443/`), a host name, or `localhost` for the emulator | required |
| `port` | TCP port | 443, or 8081 on this machine |
| `database` | The one database the catalog shows, without listing the account's databases; also the database for a container line that names only a container | none |
| `container` | Container for queries without a container line; needs `database` | none |
| `sslmode` | `require` (also `verify-full`), `prefer` or `disable` for a host name | HTTPS, or plain HTTP to this machine |
| `trust_server_certificate` | `on` skips the certificate check, for the emulator or other test servers only | `off` |
| `pin` | Comma-separated databases or `database.container` names: the only ones listed | everything |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from Cosmos DB | `off` |
| `allow` | The powers `gridpnt mcp` may grant AI agents ([privacy mode](../connections.md#privacy-mode)) | `none` |

Database and container names may not contain `/`, `\`, `?`, `#` or
control characters, nor end with a space, as in Cosmos DB itself.
Certificates are checked against your operating system's trust store; see
[TLS](../connections.md#tls) and [Proxies](../connections.md#proxies).

## What you can query

The catalog shows databases (or only `database`, when set), then their
containers with each one's partition key, then fields with their types,
sampled from 50 documents when you open a container. A pin naming
containers (`shop.orders`) has them read one by one, so the rest of the
database is never listed.

A query runs in one container. Cosmos DB SQL cannot name one (the `c` in
`FROM c` is only an alias), so start the query with a container line:

```sql
-- container: shop/orders
SELECT c.id, c.customer, c.total
FROM c
WHERE c.status = 'open' AND c.total > 100
```

`/* container: shop/orders */ SELECT ...` does the same on one line, for
the `:` prompt. With `database` set, `-- container: orders` is enough, and
a query with no container line runs in `container`.

The read-only check is gridpnt's SQL check: one `SELECT`, nothing that
writes, no second statement. Cosmos DB SQL has no comments (it would read
`--` as two minus signs), so any comment other than the first container
line is refused rather than sent. An array of strings in brackets
(`['open', 'held']`) is refused too, since brackets quote a name in other
SQL dialects; write `c.status IN ('open', 'held')` instead. See
[Safety](../safety.md).

Cosmos DB's gateway cannot merge `ORDER BY`, `TOP`, `OFFSET LIMIT`,
aggregates, `DISTINCT` or `GROUP BY` across partitions. Such a query gets
an error that says so, rather than being run once per partition: filter
on the partition key (`WHERE c.<key> = ...`) to run it in one partition.

## In your editor

In `gridpnt lsp`, a statement's container line tells the editor which
container's properties to offer. After `c.`, completion lists the
properties sampled from that container (in the grid or by an agent; the
language server reads no sample itself), hover shows a property's type, and
Expand `*` writes them out as `c.id, c.total`, with a name that needs it
written `c["first-name"]`. With no container line, no properties are
offered, even with `container` set. `FROM c` names no table and properties
are only sampled, so no name is ever flagged unknown.

A code action adds `TOP 100` to a query with no limit, and writes `TOP n`
as `OFFSET 0 LIMIT n`, or back. Cosmos DB SQL cannot quote a name, so a
new alias must be a plain word, and no Quote action is offered. Functions
come from a built-in list of Cosmos DB's own, such as `ARRAY_CONTAINS`.
See [Your editor](../editor.md#sql).

## Notes

- **Cost.** Cosmos DB bills each query by the request units it uses, the
  sample the catalog reads to learn fields included. The grid's footer says so the
  first time browsing reads one. An agent needs the `spend` power and
  `confirm: true` for every query and for that sample; without them the
  catalog lists no fields and says the fields were not sampled (see
  [AI agents](../agents.md)). `gridpnt lsp` never reads the sample: it
  offers fields the grid or an agent has already read.
- **Limits.** Results arrive in pages of up to 1,000 items and are read as
  they arrive. Reading stops one item past the row cap (10,000 rows, a
  preview 1,000) or at 16 MiB.
- **Cancel.** Cosmos DB cannot cancel a query. `Ctrl-c` stops waiting at
  once and asks for no further page; a page the server is working on ends
  on its own.
- **Values.** Each top-level property is a column; nested objects and
  arrays show as JSON.
- **Privacy mode.** When column names come from stored values, as with
  `SELECT VALUE` of a nested object, agents see the columns by position.
  See [privacy mode](../connections.md#privacy-mode).
- **The catalog is remembered** between runs. Press `R` on a database or
  container to re-read it.

## See also

- [Azure Table Storage](azure-table.md), which also opens Cosmos DB for
  Table.
- [MongoDB](mongodb.md) and [Couchbase](couchbase.md), other document
  stores.
