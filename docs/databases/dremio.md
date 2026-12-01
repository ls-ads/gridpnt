# Dremio

gridpnt reads Dremio Software and Dremio Cloud through Dremio's REST API.
Each query runs as a Dremio job, and the catalog shows sources, spaces,
folders and datasets.

| | |
|---|---|
| Connection type | `dremio` |
| Query language | SQL (Dremio dialect) |
| Default port | 9047 |
| Read-only on the server | No: Dremio has no read-only session, so use a user that may only `SELECT` |
| Write mode | Not available |
| Wizard | `gridpnt config add`, then choose `dremio`; or `gridpnt config add NAME --type dremio --host URL` |

## Quick start

Dremio Software, with a user and password:

```ini
[lake]
type = dremio
host = https://dremio.example.com:9047
user = analyst            ; logs in with DREMIO_PASSWORD
```

```sh
export DREMIO_PASSWORD=your-password
gridpnt lake
```

Dremio Cloud, with a personal access token:

```ini
[lake_cloud]
type = dremio
host = https://api.dremio.cloud
project_id = 00000000-0000-0000-0000-000000000000
```

```sh
export DREMIO_TOKEN=your-personal-access-token
gridpnt lake_cloud
```

## Sign-in methods

### Personal access token

Export `DREMIO_TOKEN`. gridpnt sends it as a bearer token, and uses it
whenever it is set, even when `user` is set too. Dremio Cloud accepts only
this.

### User and password

For Dremio Software: set `user` and export `DREMIO_PASSWORD`. gridpnt logs
in once (`/apiv2/login`) and logs in again when Dremio ends the session.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `dremio` | required |
| `host` | Dremio's address: a host name, or an `https://` URL such as `https://api.dremio.cloud` | required |
| `port` | Port, when `host` has none | 9047 for a host name; a URL without a port uses its scheme's port |
| `user` | User to log in as with `DREMIO_PASSWORD` (Dremio Software) | none |
| `project_id` | Dremio Cloud project; requests then go to `/v0/projects/ID` | none (Dremio Software) |
| `sslmode` | `require` (also `verify-full`), `prefer` or `disable` | HTTPS, or plain HTTP for this machine |
| `trust_server_certificate` | `on` skips certificate checks, for a self-signed test server only | `off` |
| `pin` | Comma-separated top-level sources or spaces: the only ones gridpnt lists | everything |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from Dremio | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

A bare host name gets HTTPS unless it is this machine. Plain `http://` to
another machine is refused unless you set `sslmode = disable`. Certificates
are checked against your operating system's trust store; see
[TLS](../connections.md#tls) and [Proxies](../connections.md#proxies).
`password`, `token` and `pat` are refused in `connections.ini`
([Credentials](../connections.md#credentials)).

## What you can query

The catalog follows Dremio's own: sources and spaces, the folders in them
to any depth, and datasets (views are marked as views), then columns with
their types. Files in a source that are not datasets yet are left out,
since querying one would promote it.

Queries are Dremio SQL, one statement at a time; quote any part of a path
that is not a plain name:

```sql
SELECT customer_id, sum(amount) AS total
FROM marketing."sales-2026".orders
GROUP BY customer_id
ORDER BY total DESC
```

The read-only check lets through `SELECT`, `WITH`, `VALUES`, `SHOW` and
`DESCRIBE`, and refuses writes, DDL, `ALTER`, `REFRESH` and anything it does
not recognise, `EXPLAIN PLAN FOR` included. Dremio has no read-only
session, so the user's privileges are the real limit. See
[the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads Dremio SQL with Calcite's grammar. Completion follows
a path through sources, spaces and folders a part at a time, in double
quotes where a part is not a plain name, as in
`marketing."sales-2026".orders`, and offers `BRANCH`, `TAG`, `SNAPSHOT`
and the like after a table's `AT`. Code actions add `LIMIT 100` to a query
with no limit, and write it as `FETCH FIRST` and back. Functions come from
a built-in list, `FLATTEN` included. See [Your editor](../editor.md#sql).

## Notes

- **Limits.** Results are read 500 rows a page, only up to the 10,000-row
  cap; the job's row count shows when there were more.
- **Cancel.** `Ctrl-c` and the 10-minute timeout cancel the job on the
  server.
