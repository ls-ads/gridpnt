# Excel Online

gridpnt reads one Excel workbook stored in OneDrive or SharePoint, through
the Microsoft Graph workbook API. A query is an A1 range, such as
`People!A1:D50`, and the range's first row names the columns. gridpnt only
ever sends `GET` requests, opens no workbook session and saves nothing.

| | |
|---|---|
| Connection type | `excelonline` (also `excel-online`) |
| Query language | A1 ranges, such as `People`, `People!A1:D50` or `'Q1 budget'!B:D` |
| Read-only on the server | Only with view-only access. Graph's workbook API wants a token that may write even to read, so the file's own sharing is the barrier: use an account that can only view the workbook |
| Write mode | Not available: gridpnt only reads from Excel Online |
| Wizard | `gridpnt config add`, then choose `excelonline`; or `gridpnt config add NAME --type excelonline --path /Reports/Q3.xlsx` |

## Quick start

A workbook in your own OneDrive, by its path:

```ini
[q3]
type = excelonline
path = /Reports/Q3.xlsx
```

Sign in to the Azure CLI once, then open it:

```sh
az login
gridpnt q3
```

No token is stored in `connections.ini`
([Credentials](../connections.md#credentials)). `gridpnt config add` with
no flags starts the wizard; choose `excelonline` and it asks for the
OneDrive path, or a SharePoint site, or a drive and item.

### Where the workbook is

Name it in one of four ways:

| Settings | Workbook |
|---|---|
| `path` | A file in your own OneDrive, by its path, such as `/Reports/Q3.xlsx` |
| `site` and `path` | A file in a SharePoint site's default document library, by its path from the library's root, such as `/Reports/Q3.xlsx`, without `/Shared Documents` |
| `site` and `item` | A file in a SharePoint site's default document library, by its item ID |
| `drive` and `item` | A file in any drive, by the drive's ID and the item's ID |

```ini
[q3_team]
type = excelonline
site = contoso.sharepoint.com,00000000-0000-0000-0000-000000000000,00000000-0000-0000-0000-000000000000
path = /Reports/Q3.xlsx
```

A site ID is three parts: the host name, the site collection's ID and the
site's ID, separated by commas, as Graph gives it in a site's `id`.
Graph Explorer shows it for
`https://graph.microsoft.com/v1.0/sites/contoso.sharepoint.com:/sites/Team`.
Each folder or file name in a path must be a plain name: not `.` or `..`,
and without `:`, `?`, `#`, `%` or `\`.

## Sign-in methods

gridpnt uses `GRAPH_TOKEN` when it is set, and otherwise asks the Azure
CLI. The token goes only to Microsoft Graph's hosts, over HTTPS:
`graph.microsoft.com`, and the national clouds' `graph.microsoft.us`,
`dod-graph.microsoft.us` and `microsoftgraph.chinacloudapi.cn`.

### Azure CLI (Microsoft Entra ID)

Run `az login`. gridpnt then runs
`az account get-access-token --resource https://graph.microsoft.com` (or
the national cloud's Graph address, from `host`) when it first needs a
token, and again after 45 minutes. The token is for the account you
signed in with, which is what a `path` in your own OneDrive needs.

### Token in the environment

`GRAPH_TOKEN` holds a Microsoft Graph token you already have, issued for a
signed-in user (a delegated token) with permission to read the file. It
is used as it is and not renewed.

### When sign-in fails

| Message | What to do |
|---|---|
| `no token for Microsoft Graph` | Run `az login`, or export `GRAPH_TOKEN`. |
| `refusing to send a Microsoft Graph token to HOST` | `host` is not a Graph host; leave it out for the public cloud. |
| `[ExcelOnline http_401]` or `[ExcelOnline InvalidAuthenticationToken]` | The token is not valid for Graph; sign in again. |
| `[ExcelOnline itemNotFound]` | Check the path or IDs, and that the account can open the file. |

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `excelonline` or `excel-online` | required |
| `path` | The workbook's path: in your OneDrive, or with `site` from the root of the site's library | one way of naming the workbook is required |
| `site` | A SharePoint site's ID, with `path` or `item` | none |
| `drive` | A drive's ID, with `item` | none |
| `item` | The workbook's item ID, with `drive` or `site` | none |
| `header` | `off` names the columns A, B, C and reads a range's first row as data | `on` |
| `host` | Microsoft Graph's address in a national cloud: `https://graph.microsoft.us`, `https://dod-graph.microsoft.us` or `https://microsoftgraph.chinacloudapi.cn` | `https://graph.microsoft.com` |
| `sslmode` | For a test server: `disable` allows plain HTTP, `require` makes a bare name use HTTPS on this machine | HTTPS, except for this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated worksheet names: the only worksheets the catalog lists | every worksheet |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads from Excel Online | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

`token`, `access_token`, `client_secret`, `password`, `key` and `api_key`
are refused. A test server on this machine (`host = http://localhost:PORT`)
gets `GRAPH_TOKEN` if it is set and never a token from `az`. Certificates
are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)); `az` follows its own
proxy settings.

## What you can query

The catalog lists the workbook's worksheets in their order, marking
hidden ones. Under each are its columns: the first row's cells, or the
column letters with `header = off`.

A query is one A1 range:

| Range | What it reads |
|---|---|
| `People` | The cells the worksheet uses |
| `'Q1 budget'` | A worksheet whose name needs quotes |
| `People!A1:D50` | A rectangle |
| `People!B2` | One cell |
| `People!A:D` | Whole columns |
| `People!2:5` | Whole rows |
| `People!A5:D` | Columns A to D, from row 5 down |

```text
'Q1 budget'!B4:F
```

A worksheet name that is not plain ASCII letters, digits and `_`, or that
reads like a cell (`A1`) or an R1C1 reference (`R2C3`), goes in single
quotes, with a quote inside doubled: `'Jon''s data'!A1`. The range's first
row names the columns unless `header = off`: an empty header cell is named
by its column letter, and a repeated name gets its letter added, as in
`name (E)`.

Nothing but a range is accepted: no formula (`=`), no URL, no second
range, no `$` or R1C1 reference, and no cells without a worksheet name. A
name on its own is always a worksheet's name, never a named range or a
table. gridpnt sends the worksheet name quoted and builds the cell address
itself, so it reads exactly the cells the query names. Previewing a
worksheet reads it whole, up to the preview's 1,000 rows, and `Y` copies
`'Sheet'!A1:Z100`. See
[the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` completes worksheet names, quoted when they need it, and
after `!` the columns by letter with their headers; hover shows the
cells a range covers; and a worksheet the catalog does not have is
marked. Since the catalog is not remembered, the language server has it
only while it may open the connection: run `gridpnt lsp NAME` with this
connection's name, or choose the connection with
[`gridpnt.useConnection`](../editor.md#commands). See
[Your editor](../editor.md#a1-ranges).

## Notes

- **Rows.** Each query first asks where the worksheet's values end (its
  used range) and cuts the range to it, then asks only for the header, the
  row cap (10,000) and one more row, so a longer range shows as TRUNCATED
  and the rest is never read.
- **Values** are Excel's own: numbers keep their type, and dates are
  Excel's serial numbers, such as `45658` for 1 January 2025. Empty cells
  are NULL, and trailing empty rows are dropped.
- **Privacy mode.** Header cells are values from the workbook, so with
  `agent_privacy` on, agents see those columns by position, as `column_1`
  and so on, in results and in the catalog alike.
- **The catalog is not remembered**, since the header cells are data. It
  is read again each time you open the connection.
- **Cancel.** `Ctrl-c` and the 10-minute timeout stop gridpnt waiting.
- **Errors** start with `[ExcelOnline CODE]`, Graph's innermost error
  code, or `[ExcelOnline http_STATUS]`.

## See also

- [Google Sheets](google-sheets.md)
- [Files](files.md), to open an `.xlsx` file on disk with DuckDB.
