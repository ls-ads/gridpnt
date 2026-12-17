# Google Cloud Spanner

gridpnt reads Cloud Spanner through its REST API. Every statement runs in a
single-use read-only transaction, so Spanner itself refuses writes.
Databases in both the GoogleSQL and the PostgreSQL dialect work.

| | |
|---|---|
| Connection type | `spanner` |
| Query language | SQL (GoogleSQL or PostgreSQL dialect) |
| Read-only on the server | Yes: every statement runs in a read-only transaction |
| Write mode | Not available |
| Wizard | `gridpnt config set`, then choose `spanner`; or `gridpnt config set NAME --type spanner --instance INSTANCE --database DATABASE`, with `--dialect postgresql` for a PostgreSQL-dialect database |

## Quick start

```ini
[ledger]
type = spanner
project = my-project      ; optional when the credentials name it
instance = main
database = ledger
```

Sign in once with Google's own tools, then open it:

```sh
gcloud auth application-default login
gridpnt ledger
```

## Sign-in methods

gridpnt borrows a Google access token, with the Spanner data scope, from
the first of these it finds:

1. the connection's `credentials_file`;
2. `GOOGLE_OAUTH_ACCESS_TOKEN`;
3. the file named by `GOOGLE_APPLICATION_CREDENTIALS`, else the Application
   Default Credentials file that `gcloud` writes;
4. `gcloud auth print-access-token`.

The connection's own file comes first, so a least-privilege service
account set there is never overridden by your environment. A Google token
goes only to Google's API hosts (under `googleapis.com`) over HTTPS.

### Application Default Credentials

The usual choice on your own machine. Run
`gcloud auth application-default login` once; it writes
`~/.config/gcloud/application_default_credentials.json`
(`%APPDATA%\gcloud\application_default_credentials.json` on Windows), which
gridpnt reads, refreshing the token itself.

### Service account key file

For a dedicated identity, name a service account's JSON key on the
connection, or in `GOOGLE_APPLICATION_CREDENTIALS`:

```ini
[ledger]
type = spanner
instance = main
database = ledger
credentials_file = ~/.config/gridpnt/spanner-reader.json
```

gridpnt signs the token request with the key itself. The file may also be
an `authorized_user` file such as the one `gcloud` writes; other kinds are
refused. A role that can only read, such as Cloud Spanner Database Reader,
is enough.

### Access token

`GOOGLE_OAUTH_ACCESS_TOKEN` holds a token you already have. It is used as
it is and not renewed.

### gcloud CLI

With none of the above, gridpnt runs `gcloud auth print-access-token`, so a
plain `gcloud auth login` works too.

### Emulator

The Spanner emulator needs no sign-in, and never gets a token. Point
`host` at its REST port on this machine (`host = localhost:9020`), or set
`SPANNER_EMULATOR_HOST` as Google's own tools read it.

### Project

The project is `project` on the connection, else the `project_id` (or
`quota_project_id`) in the credentials file, else `GOOGLE_CLOUD_PROJECT`,
else `GCLOUD_PROJECT`.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `spanner` | required |
| `project` | Google Cloud project | the credentials file's, else `GOOGLE_CLOUD_PROJECT` or `GCLOUD_PROJECT` |
| `instance` | Spanner instance ID | required |
| `database` | Database ID | required |
| `credentials_file` | Service account or `authorized_user` JSON file, used before anything in the environment | none |
| `host` | API address instead of `https://spanner.googleapis.com`: another `googleapis.com` endpoint, or the emulator on this machine | `SPANNER_EMULATOR_HOST`, else `https://spanner.googleapis.com` |
| `sslmode` | `require` (also `verify-full`), `prefer` or `disable` for `host` | HTTPS, or plain HTTP for this machine |
| `trust_server_certificate` | `on` skips certificate checks for `host`, never for Google's token endpoint | `off` |
| `pin` | Comma-separated table names, as the catalog shows them: the only ones gridpnt lists | every table |
| `dialect` | The dialect `gridpnt lsp` reads the connection's documents in: `googlesql` (also `google_standard_sql`), or `postgresql` (also `postgres` or `pg`) for a database in Spanner's PostgreSQL dialect ([In your editor](#in-your-editor)). Anything else is refused. gridpnt itself finds a database's dialect when it connects. `gridpnt config set` sets it with `--dialect` | `googlesql` |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from Spanner | `off` |
| `allow` | The powers `gridpnt mcp` may grant AI agents ([privacy mode](../connections.md#privacy-mode)) | `none` |

A `host` that is neither under `googleapis.com` nor on this machine is
refused, so a Google token cannot be sent elsewhere. Certificates are
checked against your operating system's trust store; see
[TLS](../connections.md#tls) and [Proxies](../connections.md#proxies).
`token`, `private_key`, `key` and other secrets are refused in
`connections.ini` ([Credentials](../connections.md#credentials)).

## What you can query

The catalog lists the database's tables and views (named `schema.table`
outside the default schema), then columns with their Spanner types, `pk`
and `not null`, all from `INFORMATION_SCHEMA`. For both GoogleSQL and
PostgreSQL databases, the catalog also shows the target table and column
for each foreign key that Spanner reports. If the connection cannot read
the relationships, the columns remain available.

Queries are in the database's own dialect, one statement at a time. The
dialect is found once per connection and decides how names are quoted:

```sql
SELECT AccountId, Balance
FROM Accounts
WHERE Balance > 1000
ORDER BY Balance DESC
```

The read-only check lets through `SELECT` and `WITH` queries, and refuses
DML, DDL and everything else. Spanner refuses DML in a read-only
transaction anyway, and DDL cannot be sent through this API at all. See
[the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads a Spanner database's documents as GoogleSQL, with
Spanner's hints (`@{FORCE_INDEX=...}`), `THEN RETURN` and
`INSERT OR UPDATE`. It reads documents before it opens any connection, so
it cannot ask a database which dialect it speaks: set
`dialect = postgresql` (`--dialect postgresql` with `gridpnt config set`)
on a connection to a PostgreSQL-dialect database, and its documents are
read as PostgreSQL. See [Your editor](../editor.md#sql).

## Notes

- **Limits.** Results stream and stop one row past the 10,000-row cap, or at
  about 16 MiB.
- **Cancel.** `Ctrl-c` and the 10-minute timeout delete the session, which
  stops the statement on the server; the next statement opens a new one.
- **Sessions.** One session is opened on first use and kept. Spanner drops a
  session that sits idle for an hour; gridpnt then opens a new one and tries
  again.

## See also

- [Google BigQuery](bigquery.md), which signs in the same way.
