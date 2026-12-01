# Teradata

gridpnt reaches Teradata Vantage through Teradata's Query Service, a REST
API in front of the database, over HTTPS. No Teradata driver or client is
needed on your machine.

| | |
|---|---|
| Connection type | `teradata` (also `vantage`) |
| Query language | SQL (Teradata dialect) |
| Default port | 1443, the Query Service's usual port, for a bare host name |
| Read-only on the server | No: the Query Service has no read-only session, so use a user granted only `SELECT` |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add NAME --type teradata --host HOST --system SYSTEM --user USER` |

## Quick start

```ini
[td]
type = teradata
host = https://qs.example.com:1443
system = tdprod
user = analyst
```

```sh
export TERADATA_PASSWORD='your-password'
gridpnt td
```

`system` is the name the Query Service gives the database system. If the
service sits under a path, such as `/api/query`, include it in `host`.
`gridpnt config add` with no flags starts the wizard; choose `teradata`.

## Sign-in methods

Secrets come from the environment only
([Credentials](../connections.md#credentials)).

### Password

HTTP Basic sign-in to the Query Service as a database user.

- `user` names the user.
- The password is `TERADATA_PASSWORD`, or else `TD_PASSWORD`.

### Token

A bearer token the Query Service accepts, such as a JWT.

- Export `TERADATA_TOKEN`, or `TD_TOKEN`.
- When a token is set it is used, even if a user and password are set too.

### Logon mechanism (`log_mech`)

With either method, `log_mech` tells the Query Service how to log on to the
database: `TD2` (Teradata's own passwords), `LDAP` (a directory password),
`KRB5` (Kerberos), `JWT`, `TD1` or `DEFAULT`, in any case. Without it, the
Query Service uses its default.

```ini
[td_ldap]
type = teradata
host = https://qs.example.com:1443
system = tdprod
user = analyst
log_mech = LDAP
```

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `teradata` or `vantage` | required |
| `host` | The Query Service's URL, with any path prefix; a bare name gets `https://` and port 1443 | required |
| `system` | The system's name in the Query Service (letters, digits, `_`, `-` and `.`) | required |
| `user` | Database user | none |
| `log_mech` | `DEFAULT`, `TD1`, `TD2`, `LDAP`, `KRB5` or `JWT` | the Query Service's default |
| `mode` | Only `rest` is accepted | `rest` |
| `sslmode` | `disable` allows plain `http://` to a Query Service on another machine; `require` refuses `http://` even on this one | `http://` only for this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated databases, or `database.table` names: the only ones the catalog lists | every database but Teradata's own |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` allows confirmed writes and DDL in the terminal interface ([write mode](../connections.md#write-mode)) | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)). `host` may not hold
credentials.

## What you can query

The catalog comes from the `DBC` views: databases and users (leaving out
`DBC` and Teradata's other system databases), then tables and views, then
columns with their type, `pk`, `not null` and `fk -> target`.

```sql
SELECT TOP 10 order_id, customer_id, amount
FROM sales.orders
ORDER BY order_date DESC
```

The read-only check refuses writes, DDL, `CALL`, `SET` and anything it does
not recognise, which includes Teradata's short `SEL` and a statement that
starts with `LOCKING ROW FOR ACCESS`: write `SELECT` and leave the locking
modifier out. The Query Service cannot back the check up with a read-only
session, so the user's own grants are the real limit. See
[Safety](../safety.md).

## In your editor

`gridpnt lsp` reads Teradata SQL: `SEL`, `INS`, `UPD` and `DEL`, `EQ` and
the other comparison words, `TOP`, `SAMPLE`, `QUALIFY`, `LOCKING`,
attributes such as `(FORMAT 'YYYY-MM-DD')`, macros, stored procedures and
BTEQ's commands, such as `.LOGON`. Since the read-only check refuses
`SEL`, a code action writes the short keywords in full.

A code action adds `TOP 100` to a query with no limit, and others write a
query's `TOP n` as `SAMPLE n`, which takes rows at random, or, with an
`ORDER BY`, as `QUALIFY ROW_NUMBER() OVER (ORDER BY ...) <= n`, which
keeps the order. Names compare in any case, so only their characters call
for quotes. `DBC` and Teradata's other system databases are never flagged
unknown, and functions are read from `DBC.FunctionsV`. See
[Your editor](../editor.md#sql).

## Notes

- **Rows stop on the server.** Each query carries `row_limit`, so the
  Query Service returns one row past the row cap and says when there were
  more.
- **Cancel means cancel.** Each query carries `query_timeout` and its own
  client ID; `Ctrl-c` and the timeout find the query by that ID and abort it
  on the database.
- **Query band.** Each query sets `ApplicationName=gridpnt` in its query
  band, so a DBA can see where it came from.
- **Values.** `DECIMAL` keeps every digit, and `BYTE` and `VARBYTE` show as
  `<blob N bytes>`.
- **The catalog is remembered** between runs. Press `R` on a database or
  table to re-read it.
