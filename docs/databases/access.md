# Microsoft Access

gridpnt reads Access files (`.mdb` and `.accdb`) with the open-source
mdbtools programs. For each query it loads the tables the query names into
an in-memory SQLite database and runs the query there, so the Access file
itself is only ever read.

| | |
|---|---|
| Connection type | `access` (also `msaccess`) |
| Query language | SQL (SQLite dialect, over the tables the query names) |
| Read-only on the server | Yes: mdbtools only reads the file, and each query runs on a read-only, in-memory copy of the tables it names |
| Write mode | Not available: gridpnt only reads Access files |
| Wizard | `gridpnt config add`, then choose `access`; or `gridpnt config add NAME --type access --path FILE` |

## Quick start

Install mdbtools (`apt install mdbtools`, `dnf install mdbtools` or
`brew install mdbtools`), then open the file by its path:

```sh
gridpnt shop.accdb
```

Or give it a name in `connections.ini`:

```ini
[shop]
type = access
path = ~/data/shop.accdb
; mdbtools = /opt/mdbtools/bin    ; only if the programs are not on PATH
```

A path ending in `.mdb` or `.accdb`, in any case, opens as an Access file.

## Sign-in methods

### None

gridpnt signs in to nothing: it needs permission to read the file. There is
no setting for an Access database password.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `access` or `msaccess` | required |
| `path` | The `.mdb` or `.accdb` file; a leading `~/` means your home directory | required |
| `mdbtools` | Directory holding `mdb-tables`, `mdb-schema` and `mdb-export` | your `PATH` |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads Access files | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

`gridpnt config add NAME --type access --path FILE --mdbtools DIR` sets
`mdbtools`; the wizard (`gridpnt config add` with no flags, then `access`)
asks for it.

## What you can query

The catalog lists the file's tables (from `mdb-tables`), then their
columns with the types `mdb-schema` gives them. Saved Access queries are
not listed.

Queries are SQLite's SQL, not Access SQL, so use `LIMIT` rather than `TOP`
and SQLite's functions rather than Access's:

```sql
SELECT c.CompanyName, count(*) AS orders
FROM Customers AS c
JOIN Orders AS o ON o.CustomerID = c.CustomerID
GROUP BY c.CompanyName
ORDER BY orders DESC
LIMIT 10
```

gridpnt loads a table when its name appears in the query, binding every
value rather than running anything from the file as SQL. The read-only
check refuses writes, DDL, `PRAGMA`, `ATTACH` and anything it does not
recognise, and SQLite's own read-only checks then apply as for a
[SQLite](sqlite.md) file. See [Safety](../safety.md).

## Notes

- **Values.** Numbers stay numbers. Dates become ISO 8601 text, such as
  `2024-05-01` or `2024-05-01 13:45:00`, and binary data becomes hex text.
- **Size.** One query may load up to 256 MiB of table data; past that it
  fails and says the tables are too large.
- **Every query loads afresh**, so a big table costs its loading time on
  each query that names it.
- **Cancel.** `Ctrl-c` and the timeout stop mdbtools or the SQLite query,
  whichever is running.
- gridpnt was checked with mdbtools 1.0.1.

## See also

- [SQLite](sqlite.md)
