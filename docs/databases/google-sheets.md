# Google Sheets

gridpnt reads one Google Sheets spreadsheet through the Sheets API v4. A
query is an A1 range, such as `People!A1:D50`, and the range's first row
names the columns. gridpnt only ever sends two kinds of `GET`: one for the
spreadsheet's list of sheets and one for a range's values.

| | |
|---|---|
| Connection type | `sheets` (also `googlesheets`, `google-sheets`, `gsheets`) |
| Query language | A1 ranges, such as `People`, `People!A1:D50` or `'Q1 budget'!B:D` |
| Read-only on the server | Only with read-only access. A service account's token gets only the read-only Sheets scope, and an account with Viewer access cannot change the spreadsheet with any token |
| Write mode | Not available: gridpnt only reads from Google Sheets |
| Wizard | `gridpnt config add`, then choose `sheets`; or `gridpnt config add NAME --type sheets --spreadsheet ID` |

## Quick start

The spreadsheet's ID is the long part of its URL, between `/d/` and
`/edit`: `docs.google.com/spreadsheets/d/ID/edit`.

```ini
[budget]
type = sheets
spreadsheet = 1AbCdEfGhIjKlMnOpQrStUvWxYz0123456789abcdefg
credentials_file = /home/me/keys/sheets-reader.json   ; a service account
```

Share the spreadsheet with the service account's email address as a
Viewer, then open it:

```sh
gridpnt budget
```

Without `credentials_file`, gridpnt uses Google's usual credentials on
your machine; see below. Nothing secret is stored in `connections.ini`
([Credentials](../connections.md#credentials)). `gridpnt config add` with
no flags starts the wizard; choose `sheets` and it asks for the ID, the
header setting, the credentials file and pins.

## Sign-in methods

gridpnt takes the first of these it finds:

1. the connection's `credentials_file`;
2. `GOOGLE_OAUTH_ACCESS_TOKEN`;
3. the file `GOOGLE_APPLICATION_CREDENTIALS` names or, when that is not
   set, the application default credentials that `gcloud` keeps
   (`~/.config/gcloud/application_default_credentials.json`, or
   `%APPDATA%\gcloud\application_default_credentials.json` on Windows);
4. `gcloud auth print-access-token`.

The token goes only to Google's API hosts (`*.googleapis.com`) over
HTTPS, and is fetched again after 45 minutes, or when Google refuses it.

### Service account

The safest choice. Create a service account, download its JSON key, and
share the spreadsheet with the account's email address as a Viewer. Name
the key file in `credentials_file`, or in `GOOGLE_APPLICATION_CREDENTIALS`.
gridpnt signs its own request for a token with only the
`https://www.googleapis.com/auth/spreadsheets.readonly` scope, so the
token cannot change any spreadsheet.

### Application default credentials (your Google account)

To read spreadsheets your own account can open, log in once with the
Sheets scope:

```sh
gcloud auth application-default login --scopes=https://www.googleapis.com/auth/spreadsheets.readonly,https://www.googleapis.com/auth/cloud-platform
```

gridpnt reads the file this writes and turns its refresh token into access
tokens. A login without the Sheets scope gives tokens that the Sheets API
refuses with `[Sheets PERMISSION_DENIED]`.

### Access token

`GOOGLE_OAUTH_ACCESS_TOKEN` holds a token you already have. It is used as
it is and not renewed, and needs a scope that may read spreadsheets.

### gcloud CLI

Last of all, gridpnt runs `gcloud auth print-access-token` for the
account you logged in to `gcloud` with. That token reads Sheets only if
your `gcloud` login asked for a scope that allows it.

A credentials file must be a service account key (`service_account`) or
application default credentials (`authorized_user`); other kinds, such as
workload identity federation's, are refused. The metadata server of a
Google Cloud machine is not used.

### When sign-in fails

| Message | What to do |
|---|---|
| `[Sheets PERMISSION_DENIED]` | Share the spreadsheet with the account (a service account's email address), or sign in with a scope that may read Sheets. |
| `[Sheets NOT_FOUND]` | Check the spreadsheet's ID, or the sheet's name. |
| `[Sheets UNAUTHENTICATED]` | The token is not valid; sign in again. |
| `cannot read Google credentials file` | Check the path in `credentials_file` or `GOOGLE_APPLICATION_CREDENTIALS`. |
| `no Google credentials found` | Set one of the above up, or install `gcloud`. |

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `sheets`, `googlesheets`, `google-sheets` or `gsheets` | required |
| `spreadsheet` | The spreadsheet's ID from its URL: letters, digits, `-` and `_` (`spreadsheet_id` works too) | required |
| `header` | `off` names the columns A, B, C and reads a range's first row as data | `on` |
| `credentials_file` | A service account key or application default credentials file | Google's usual credentials |
| `host` | The Sheets API's address, for a test server on this machine, which gets no token | `https://sheets.googleapis.com` |
| `sslmode` | For a test server: `disable` allows plain HTTP, `require` makes a bare name use HTTPS on this machine | HTTPS, except for this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated sheet names: the only sheets the catalog lists | every sheet |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads from Google Sheets | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

`private_key`, `token`, `access_token`, `client_secret`, `password` and
`key` are refused: an API key is a secret too. Certificates are checked
against your operating system's trust store ([TLS](../connections.md#tls)),
and proxy variables such as `HTTPS_PROXY` are honoured
([Proxies](../connections.md#proxies)).

| Variable | Use |
|---|---|
| `GOOGLE_OAUTH_ACCESS_TOKEN` | An access token, used as it is |
| `GOOGLE_APPLICATION_CREDENTIALS` | A service account key or application default credentials file |

## What you can query

The catalog lists the spreadsheet's sheets in their order, with their size
(`1000 rows × 26 columns`, and `hidden` for a hidden sheet); chart and
data source sheets have no cells and are left out. Under each sheet are
its columns: the first row's cells, or the column letters with
`header = off`.

A query is one A1 range:

| Range | What it reads |
|---|---|
| `People` | The whole sheet |
| `'Q1 budget'` | A sheet whose name needs quotes |
| `People!A1:D50` | A rectangle |
| `People!B2` | One cell |
| `People!A:D` | Whole columns |
| `People!2:5` | Whole rows |
| `People!A5:D` | Columns A to D, from row 5 down |

```text
'Q1 budget'!B4:F
```

A sheet name that is not plain ASCII letters, digits and `_`, or that
reads like a cell (`A1`) or an R1C1 reference (`R2C3`), goes in single
quotes, with a quote inside doubled: `'Jon''s data'!A1`. The range's first
row names the columns unless `header = off`: an empty header cell is named
by its column letter, and a repeated name gets its letter added, as in
`name (E)`.

Nothing but a range is accepted: no formula (`=`), no URL, no second
range, no `$` or R1C1 reference, and no cells without a sheet name. A name
on its own is always a sheet's name, never a named range. gridpnt sends
the sheet name quoted and builds the cell address itself, so it reads
exactly the cells the query names. Previewing a sheet reads it whole, up
to the preview's 1,000 rows, and `Y` copies `'Sheet'!A1:Z100`. See
[the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` completes sheet names, quoted when they need it, and after
`!` the columns by letter with their headers, or the whole grid, such as
`A1:Z1000`; hover shows the cells a range covers; and a range that
starts past the sheet's last row or column is marked. Since the catalog
is not remembered, the language server has it only while it may open
the connection: run `gridpnt lsp NAME` with this connection's name, or
choose the connection with
[`gridpnt.useConnection`](../editor.md#commands). See
[Your editor](../editor.md#a1-ranges).

## Notes

- **Rows.** gridpnt asks only for the header, the row cap (10,000) and one
  more row, so a longer range shows as TRUNCATED and the rest is never
  read. Each query first reads the sheet's size and cuts the range to it,
  since Google refuses a range past the sheet's edge.
- **Trailing empty rows** are dropped, as Google drops them. Empty rows
  exactly where the cap cuts the range can hide rows below them from the
  TRUNCATED mark.
- **Values.** Numbers keep their type, without the sheet's formatting.
  Dates and times show as the sheet formats them. Empty cells are NULL.
- **Privacy mode.** Header cells are values from the sheet, so with
  `agent_privacy` on, agents see those columns by position, as `column_1`
  and so on, in results and in the catalog alike.
- **The catalog is not remembered**, since the header cells are data. It
  is read again each time you open the connection.
- **Cancel.** `Ctrl-c` and the 10-minute timeout stop gridpnt waiting.
- **Errors** start with `[Sheets STATUS]`, Google's status name, such as
  `[Sheets NOT_FOUND]`.

## See also

- [Excel Online](excel-online.md), for workbooks in OneDrive and
  SharePoint.
