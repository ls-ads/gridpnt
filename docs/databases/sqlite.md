# SQLite

gridpnt opens SQLite database files directly, with SQLite built into
gridpnt itself, so there is nothing else to install.

| | |
|---|---|
| Connection type | `sqlite` |
| Query language | SQL (SQLite dialect) |
| Read-only on the server | Yes: the file is opened read-only, with `query_only` on, and SQLite refuses anything but reading as it prepares each statement |
| Write mode | Supported with `write = on` in `connections.ini`; a file opened by its path is always read-only |
| Wizard | `gridpnt config set NAME --type sqlite --path FILE` |

## Quick start

Open a file by its path:

```sh
gridpnt shop.db
```

Or give it a name in `connections.ini`:

```ini
[scratch]
type = sqlite
path = /home/me/scratch.db
```

and open it with `gridpnt scratch`. The same names work for
`gridpnt mcp` and `gridpnt lsp`.

gridpnt treats a path as SQLite unless it is an Access file (`.mdb`,
`.accdb`) or something DuckDB reads (a DuckDB database, a data file such as
`.parquet` or `.csv`, a URL, or a table directory). It never creates a
file: a path that does not exist, or a file that is not a SQLite database,
is an error.

## Sign-in methods

### None

SQLite files have no users or passwords. gridpnt needs permission to read
the file, and with `write = on` to write it.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `sqlite` | required |
| `path` | The database file. Use a full path: `~` is not expanded, and a relative path is taken from the directory you start gridpnt in | required |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` allows confirmed writes and DDL in the terminal interface ([write mode](../connections.md#write-mode)) | `off` |
| `allow` | The powers `gridpnt mcp` may grant AI agents ([privacy mode](../connections.md#privacy-mode)) | `none` |

## What you can query

The catalog lists tables and views, then columns with their declared type,
`pk`, `not null` and `fk -> target`. SQLite's own `sqlite_` tables are left
out.

```sql
SELECT c.name, count(*) AS orders
FROM customers AS c
JOIN orders AS o ON o.customer_id = c.id
GROUP BY c.name
ORDER BY orders DESC
LIMIT 20
```

The read-only check refuses writes, DDL, `PRAGMA`, `ATTACH`, `VACUUM` and
anything it does not recognise. SQLite then checks each statement itself:
it must be one SQLite calls read-only, and it may only read. Table-valued
functions such as `pragma_table_info('orders')` are reads, so they work.
See [Safety](../safety.md).

## Notes

- **Values.** Binary values show as `<blob N bytes>`.
- **Cancel.** `Ctrl-c` and the timeout interrupt the query inside SQLite.
- **WAL databases.** A database in WAL mode needs a writable directory for
  its `-shm` file. In a read-only directory, gridpnt opens it as an
  immutable file when no uncheckpointed `-wal` data sits beside it, and
  otherwise says why it cannot.
- **Write mode.** With `write = on`, ordinary queries still run under the
  same read-only checks. A confirmed write or DDL statement runs alone in a
  `BEGIN IMMEDIATE` transaction, and the checks come back straight after.
  Opening a file by its path never allows writes.
- **Catalog.** The list of tables is remembered between runs, so a file
  of many tables shows at once. The copy is used only while the file's
  schema version (in its header), size and modification time, and those
  of its `-wal` file, are what they were when it was read; any difference
  means the file is read afresh. The grid also reads the file again in the
  background once it has drawn, so a change shows within moments. The
  first open of a file with many thousands of tables waits for SQLite to
  read its whole schema.

## See also

- [libSQL and Turso](libsql.md), [Cloudflare D1](d1.md) and
  [rqlite](rqlite.md), which are SQLite behind a server.
- [Microsoft Access](access.md), whose files gridpnt reads into SQLite.
