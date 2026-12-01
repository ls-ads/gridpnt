# rqlite

rqlite is a distributed database that keeps SQLite in step across nodes
with Raft. gridpnt queries one node over HTTP or HTTPS, through its
`/db/query` endpoint and no other.

| | |
|---|---|
| Connection type | `rqlite` |
| Query language | SQL (SQLite dialect) |
| Default port | 4001 |
| Read-only on the server | Yes: gridpnt calls only `/db/query`, which rqlite runs on a read-only connection |
| Write mode | Not available: gridpnt only reads from rqlite |
| Wizard | `gridpnt config add NAME --type rqlite --host HOST` |

## Quick start

```ini
[cluster]
type = rqlite
host = https://rqlite.example.com:4001
user = reader
```

```sh
export RQLITE_PASSWORD='your-password'
gridpnt cluster
```

A node with no authentication needs no `user` and no password. `gridpnt
config add` with no flags starts the wizard; choose `rqlite`.

## Sign-in methods

### Password

HTTP Basic sign-in as an rqlite user.

- `user` names the user; the password is `RQLITE_PASSWORD`, which is then
  required. It never comes from `connections.ini`
  ([Credentials](../connections.md#credentials)).
- A user whose only permission is `query` cannot write even past gridpnt.
  In rqlite's credentials file that looks like
  `{"username": "reader", "password": "...", "perms": ["query"]}`.

### None

Leave `user` out for a node without authentication.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `rqlite` | required |
| `host` | The node's URL, or a bare host name | required |
| `port` | Port, when `host` has none | 4001 for a bare name; the scheme's own for a URL |
| `user` | User for HTTP Basic sign-in | none |
| `level` | Read consistency: `none`, `weak`, `linearizable` or `strong` | `none` |
| `sslmode` | `disable` allows plain HTTP to a node on another machine; `require` makes a bare name use HTTPS even on this one | HTTPS, except for this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated table names: the only ones the catalog lists | every table |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads from rqlite | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)). `host` may not hold
credentials.

`level = none`, the default, reads the node you name without asking the
leader: the cheapest read, which may lag a little behind the leader. The
other levels involve the leader, which makes them slower and fresher.
gridpnt follows no HTTP redirects, so if your nodes are set to redirect
such reads rather than forward them, point `host` at the leader.

## What you can query

The catalog lists tables and views, then columns with their declared type,
`pk`, `not null` and `fk -> target`. SQLite's own `sqlite_` tables are left
out.

```sql
SELECT id, name
FROM people
ORDER BY name
```

The read-only check refuses writes, DDL, `PRAGMA` statements, `ATTACH` and
anything it does not recognise. rqlite's query endpoint refuses writes as
well. See [Safety](../safety.md).

## Notes

- **Rows.** A query with no `LIMIT` of its own gets `LIMIT` one past the
  row cap, on a line of its own; the reply is read as it arrives and
  dropped one row past the cap.
- **Cancel.** `Ctrl-c` stops gridpnt waiting at once; the request itself
  goes on until rqlite answers or the timeout closes its connection.
- **Values.** Binary values, which rqlite sends as base64, show as
  `<blob N bytes>`.
- **The catalog is remembered** between runs. Press `R` on a table to
  re-read it.

## See also

- [SQLite](sqlite.md)
- [libSQL and Turso](libsql.md)
