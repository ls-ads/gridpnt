# Google BigQuery

gridpnt reads BigQuery through its REST API (v2): datasets and tables come
from free metadata calls, and queries run as BigQuery jobs. Before a query
runs, a free dry run estimates how much it would scan.

| | |
|---|---|
| Connection type | `bigquery` (also `bq`) |
| Query language | SQL (GoogleSQL) |
| Read-only on the server | No: give the account read-only roles, and set `max_bytes_billed` to cap cost |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add`, then choose `bigquery`; or `gridpnt config add NAME --type bigquery --project PROJECT` |

## Quick start

```ini
[bq_prod]
type = bigquery
project = my-gcp-project         ; the project whose datasets you browse, and which runs the jobs
location = US                    ; optional
max_bytes_billed = 10737418240   ; optional: BigQuery refuses a query that would bill more (10 GiB)
```

Sign in once with Google's own tools, then open it:

```sh
gcloud auth application-default login
gridpnt bq_prod
```

## Sign-in methods

gridpnt borrows a Google access token, with the BigQuery scope, from the
first of these it finds:

1. the connection's `credentials_file`;
2. `GOOGLE_OAUTH_ACCESS_TOKEN`;
3. the file named by `GOOGLE_APPLICATION_CREDENTIALS`, else the Application
   Default Credentials file that `gcloud` writes;
4. `gcloud auth print-access-token`.

The connection's own file comes first, so a least-privilege service
account set there is never overridden by your environment. A Google token
goes only to Google's API hosts (under `googleapis.com`) over HTTPS.
Tokens from a file or from `gcloud` are renewed after 45 minutes.

### Application Default Credentials

The usual choice on your own machine. Run
`gcloud auth application-default login` once; it writes
`~/.config/gcloud/application_default_credentials.json`
(`%APPDATA%\gcloud\application_default_credentials.json` on Windows), which
gridpnt reads, refreshing the token itself.

### Service account key file

For a dedicated read-only identity, download a service account's JSON key
and name it on the connection, or in `GOOGLE_APPLICATION_CREDENTIALS`:

```ini
[bq_reader]
type = bigquery
project = my-gcp-project
credentials_file = ~/.config/gridpnt/bq-reader.json
```

gridpnt signs the token request with the key itself. The file may also be
an `authorized_user` file such as the one `gcloud` writes; other kinds of
credential file (such as workload identity federation) are refused. Give
the account read-only roles, such as BigQuery Data Viewer and BigQuery Job
User.

### Access token

`GOOGLE_OAUTH_ACCESS_TOKEN` holds a token you already have. It is used as
it is and not renewed, so it suits short sessions and scripts.

### gcloud CLI

With none of the above, gridpnt runs `gcloud auth print-access-token`, so a
plain `gcloud auth login` works too.

### Project

The project is `project` on the connection, else the `project_id` (or
`quota_project_id`) in the credentials file, else `GOOGLE_CLOUD_PROJECT`,
else `GCLOUD_PROJECT`.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `bigquery` | required |
| `project` (or `database`) | Project whose datasets are listed and which runs the query jobs | the credentials file's project, else `GOOGLE_CLOUD_PROJECT` or `GCLOUD_PROJECT` |
| `location` | Processing location for jobs, such as `US`, `EU` or `europe-west2` | chosen by BigQuery |
| `credentials_file` | Service account or `authorized_user` JSON file, used before anything in the environment | none |
| `max_bytes_billed` | Hard cap in bytes: BigQuery itself refuses a query that would bill more | none |
| `host` | API endpoint instead of `https://bigquery.googleapis.com`: another `googleapis.com` endpoint, or an emulator on this machine | `https://bigquery.googleapis.com` |
| `pin` | Comma-separated `dataset` or `dataset.table` names: the only parts of the catalog gridpnt lists | everything |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` allows confirmed writes and DDL in the terminal interface ([write mode](../connections.md#write-mode)) | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

There are no TLS settings: certificates are checked against your operating
system's trust store ([TLS](../connections.md#tls)), and proxy variables are
honoured ([Proxies](../connections.md#proxies)). A `host` that is neither
under `googleapis.com` nor on this machine is refused; an emulator on this
machine is sent the stand-in token `owner`, never a real one. `token`,
`private_key` and other secrets are refused in `connections.ini`
([Credentials](../connections.md#credentials)).

## What you can query

The catalog shows the project's datasets, their tables and views
(materialised views count as views), then columns with their types
(`STRUCT` fields spelled out), `pk`, `not null` for `REQUIRED` columns, and
`fk -> target`. These come from BigQuery's metadata API and cost nothing.

Queries are GoogleSQL (legacy SQL is off), one statement at a time. Tables
in other projects, such as public datasets, can be named in full:

```sql
SELECT name, sum(number) AS total
FROM `bigquery-public-data.usa_names.usa_1910_2013`
GROUP BY name
ORDER BY total DESC
LIMIT 10
```

The read-only check lets through `SELECT` and `WITH` queries, and refuses
DML, DDL and scripting (`BEGIN`, `DECLARE`, `EXECUTE IMMEDIATE`, `CALL`,
`SET`). BigQuery has no read-only session, so the account's roles are the
real limit. See [the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads GoogleSQL. A path in one pair of backticks, such as
`my-project.analytics.people`, reads as its three names, so completion,
hover and the unknown-name check all find the table; a wildcard table such
as `analytics.events_*` is never flagged, and `_TABLE_SUFFIX` is known. It
reads `STRUCT` and `ARRAY` types, `UNNEST ... WITH OFFSET`, `QUALIFY`,
`* EXCEPT`, `@params` and pipe syntax (`FROM t |> WHERE ...`), where a row
limit is added as the step `|> LIMIT 100`. A name that needs quotes goes
in backticks, and the `INFORMATION_SCHEMA` views are offered with what
each holds.

The functions users wrote are read from `INFORMATION_SCHEMA.ROUTINES`, at
most once a day, and added to the built-in list. A project keeps them per
region, so they are read from the region of the connection's `location`,
or, when it names none, from both multi-regions, `region-us` and
`region-eu`. See [Your editor](../editor.md#sql).

## Notes

- **Cost check.** Before each query, a free dry run asks BigQuery how many
  bytes it would scan. At 1 GiB or more, the query is not run: gridpnt shows
  the estimate, and running the same query again goes ahead.
  `max_bytes_billed` is a separate, hard limit enforced by BigQuery.
- **Browsing is free.** Listing datasets, tables and columns uses metadata
  calls, not queries.
- **Limits.** A result keeps the first 10,000 rows or about 16 MiB, and the
  status line says TRUNCATED when it is cut short.
- **Cancel.** `Ctrl-c`, quitting and the 10-minute timeout cancel the job on
  the server.
- **Values.** `STRUCT` and `ARRAY` values are shown as JSON, `BYTES` as hex
  (`X'DEADBEEF'`), `TIMESTAMP` values in UTC as `2026-01-31 09:30:00 +00:00`,
  and `NUMERIC` and `BIGNUMERIC` exactly.
- **Profiling** skips `ARRAY`, `STRUCT` and `RANGE` columns, which BigQuery
  cannot group.
- **Write mode** runs confirmed statements as jobs too, without the dry-run
  warning. AI agents never write ([AI agents](../agents.md)).

## See also

- [Google Cloud Spanner](spanner.md), which signs in the same way.
