# Firebird

gridpnt speaks Firebird's own wire protocol directly, with its own SRP
login and wire encryption, so it needs no Firebird client library. It
works with Firebird 3, 4 and 5.

| | |
|---|---|
| Connection type | `firebird` |
| Query language | SQL (Firebird dialect) |
| Default port | 3050 |
| Read-only on the server | Yes: every statement runs in its own read-only transaction, which is then rolled back |
| Write mode | Not available: gridpnt only reads from Firebird |
| Wizard | `gridpnt config add NAME --type firebird --host HOST --database DB --user USER` |

## Quick start

```ini
[shop]
type = firebird
host = db.example.com
database = /var/lib/firebird/data/shop.fdb
user = READER
```

```sh
export ISC_PASSWORD='your-password'
gridpnt shop
```

`database` is a path on the server, or an alias from the server's
`databases.conf`. `gridpnt config add` with no flags starts the wizard;
choose `firebird`.

## Sign-in methods

### Password (SRP)

- The user is `user`, or else `ISC_USER`.
- The password is `ISC_PASSWORD`, or else `FIREBIRD_PASSWORD`, never
  `connections.ini` ([Credentials](../connections.md#credentials)).
- gridpnt logs in with SRP (`Srp256`, or `Srp`), which Firebird 3 and later
  offer by default. Legacy authentication and Windows logins are not
  supported.
- `role` signs in with an SQL role.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `firebird` | required |
| `host` | Server name or address | required |
| `port` | TCP port | 3050 |
| `database` | A database path on the server, or an alias | required |
| `user` | User to log in as | `ISC_USER` |
| `role` | SQL role to sign in with | none |
| `wire_crypt` | `off` turns wire encryption off, allowed only for a server on this machine | `on` |
| `pin` | Comma-separated tables and views: the only ones the catalog lists | all of them |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads from Firebird | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Firebird has no TLS, so there are no TLS settings. Its own wire encryption
(ChaCha64, ChaCha or Arc4, whichever the server offers), keyed by the
login, protects the connection, and gridpnt requires it: a server that
cannot encrypt is refused unless it is on this machine and `wire_crypt =
off` is set.

## What you can query

Firebird 3 to 5 have no schemas, so the catalog lists tables and views,
then columns with their type, `pk`, `not null` and `fk -> target`. A table's
or view's description shows as its comment.

```sql
SELECT FIRST 10 ORDER_ID, CUSTOMER_ID, TOTAL
FROM ORDERS
ORDER BY ORDER_DATE DESC
```

Each statement must be a plain `SELECT`, as the server itself describes it.
The read-only check also refuses what a read-only transaction would still
allow: advancing a sequence (`GEN_ID`, `NEXT VALUE FOR`), setting context
variables (`RDB$SET_CONTEXT`), `WITH LOCK`, `EXECUTE BLOCK`,
`EXECUTE PROCEDURE`, autonomous transactions and the profiler. Selectable
procedures and stored functions may be read from, since their writes fail
inside a read-only transaction. The two things left, moving a sequence
on or calling external code, the server stops only for a user without the
right: connect as one granted `SELECT` on what it reads, with no
`EXECUTE` on procedures or functions and no `USAGE` on sequences. See
[Safety](../safety.md).

## In your editor

`gridpnt lsp` reads Firebird SQL with PSQL: `FIRST` and `SKIP`, `ROWS`,
`PLAN`, `EXECUTE BLOCK`, routines, `DECLARE VARIABLE` and isql's
`SET TERM`, so a block between `SET TERM` lines reads without errors.
Firebird reads a bare name in upper case, so a catalog name with
lower-case letters completes in double quotes, and the Quote action writes
a name in upper case; a name with a `$`, such as `RDB$RELATIONS`,
completes whole.

A code action adds `FETCH FIRST 100 ROWS ONLY` to a query with no limit,
and writes `FIRST n` as `FETCH FIRST n ROWS ONLY`, or back, and `ROWS n`
as `FETCH FIRST`. The `RDB$`, `MON$` and `SEC$` tables are never flagged
unknown. The functions users wrote are read from `RDB$FUNCTIONS` and added
to the built-in list. See [Your editor](../editor.md#sql).

## Notes

- **Rows** are fetched in batches until one past the row cap or about
  16 MiB of values.
- **Values.** Text blobs are read up to 32 KiB each and shown cut short
  past that; other blobs show as `<blob N bytes>`. `INT128` and scaled
  integers keep every digit. On Firebird 4 and 5, `DECFLOAT` and the time
  zone types arrive as text. Arrays show as `<array>`.
- **Cancel.** `Ctrl-c` and the timeout drop the connection, which stops the
  statement on the server; the next query connects again. On Firebird 4
  and 5, each statement also carries the server's own timeout.
- **Reconnects.** A connection that broke while idle, after a server
  restart say, is opened again once before a query fails.
- **The catalog is remembered** between runs. Press `R` on a table to
  re-read it.
