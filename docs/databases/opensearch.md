# OpenSearch

OpenSearch is the open-source search and analytics engine that began as a
fork of Elasticsearch. gridpnt queries it with OpenSearch SQL through the
SQL plugin's REST endpoint (`POST /_plugins/_sql`), on your own cluster or
on Amazon OpenSearch Service, including OpenSearch Serverless.

| | |
|---|---|
| Connection type | `opensearch` |
| Query language | SQL (OpenSearch SQL) |
| Default port | 9200 for a bare host name; a URL keeps its own port |
| Read-only on the server | No: OpenSearch SQL can run `DELETE` where the cluster allows it. gridpnt refuses it, but use a user that can only read as well |
| Write mode | Not available: gridpnt only reads from OpenSearch |
| Wizard | `gridpnt config add`, then choose `opensearch`; or `gridpnt config add NAME --type opensearch --host HOST` (add `--auth aws --region REGION` for Amazon OpenSearch Service) |

## Quick start

Your own cluster, with a password:

```ini
[search]
type = opensearch
host = https://opensearch.example.com
user = reader
```

```sh
export OPENSEARCH_PASSWORD='your-password'
gridpnt search
```

A domain on Amazon OpenSearch Service, signed with your AWS credentials:

```ini
[aws_search]
type = opensearch
host = https://search-mydomain-abc123.eu-west-1.es.amazonaws.com
auth = aws
region = eu-west-1
```

```sh
aws sso login
gridpnt aws_search
```

## Sign-in methods

`auth` picks the method. Without it (or with `auth = auto`), gridpnt uses
the first of these that is set: `OPENSEARCH_API_KEY`, then
`OPENSEARCH_TOKEN`, then `OPENSEARCH_PASSWORD`; with none of them set it
sends no credentials. When `auth` names a method, gridpnt uses that one
only, and for `basic`, `bearer` and `apikey` its variable must be set.

Credentials travel only in the request headers, and gridpnt follows no
redirects, so they never reach another host. Whichever method you use, map
gridpnt's user or IAM identity to a role that can only read, such as the
security plugin's built-in `readall` role.

### Password (`auth = basic`)

- HTTP Basic sign-in with `OPENSEARCH_PASSWORD`.
- The user is `user`, else `OPENSEARCH_USER`, else `OPENSEARCH_USERNAME`,
  else `admin`. That last one is the administrator, so name a read-only user
  instead.
- `password` means the same as `basic`. A user name may not contain `:`.

### AWS Signature Version 4 (`auth = aws`)

For Amazon OpenSearch Service. `auth = aws` (also `iam` or `sigv4`) signs
every request with your AWS credentials, so no password is involved.

gridpnt signs only for Amazon's own endpoints: `host` must be an HTTPS
address under `amazonaws.com` (or `amazonaws.com.cn` in China), such as a
domain's or a Serverless collection's endpoint, or a test server on this
machine. For any other host, a custom domain endpoint included, the
connection does not open (`refusing to sign requests for HOST`), so give
the domain's own endpoint under `amazonaws.com`. The host is checked when
you open the connection, before any AWS credential is read.
`gridpnt config check` reads only the file, so it does not report this.

- `service` is the service to sign for: `es` (the default) for a managed
  domain, `aoss` for OpenSearch Serverless.
- The region is `region`, else `AWS_REGION` or `AWS_DEFAULT_REGION`, else
  the profile's `region` in `~/.aws/config` (or the file `AWS_CONFIG_FILE`
  names).
- The keys come from the usual AWS places, in this order. With no
  `profile` on the connection, `AWS_ACCESS_KEY_ID` and
  `AWS_SECRET_ACCESS_KEY` (with `AWS_SESSION_TOKEN`) come first. Then the
  profile's keys in `~/.aws/credentials` (or `AWS_SHARED_CREDENTIALS_FILE`):
  the profile is `profile`, else `AWS_PROFILE` or `AWS_DEFAULT_PROFILE`,
  else `default`. Last, gridpnt asks the AWS CLI
  (`aws configure export-credentials`), which covers `aws sso login`,
  assumed roles and `credential_process`.

```ini
[logs_serverless]
type = opensearch
host = https://abc123xyz.eu-west-1.aoss.amazonaws.com
auth = aws
service = aoss
profile = reader
```

### Bearer token (`auth = bearer`)

`OPENSEARCH_TOKEN` is sent as `Authorization: Bearer ...`, for a cluster
whose security plugin accepts tokens, such as JSON Web Tokens. `token`
means the same as `bearer`.

### API key (`auth = apikey`)

`OPENSEARCH_API_KEY` is sent as `Authorization: ApiKey ...` (an `id:key`
pair is encoded first), for a cluster or proxy that accepts that scheme.
`api_key` and `api-key` mean the same as `apikey`. Since `auto` tries this
variable first, leave it unset if your cluster does not use it.

### No credentials (`auth = none`)

For a local cluster with the security plugin turned off.

Environment variables gridpnt reads for OpenSearch:

| Variable | Use |
|---|---|
| `OPENSEARCH_PASSWORD` | Password for `auth = basic` |
| `OPENSEARCH_USER`, `OPENSEARCH_USERNAME` | User name when `user` is not set |
| `OPENSEARCH_TOKEN` | Bearer token for `auth = bearer` |
| `OPENSEARCH_API_KEY` | API key for `auth = apikey`, and the first choice for `auto` |
| `AWS_REGION`, `AWS_DEFAULT_REGION`, `AWS_PROFILE`, `AWS_DEFAULT_PROFILE`, `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN`, `AWS_CONFIG_FILE`, `AWS_SHARED_CREDENTIALS_FILE` | `auth = aws` |

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `opensearch` | required |
| `host` | A host name, or an `https://` (or `http://`) URL, which may include a path for a cluster behind a proxy. With `auth = aws`, an HTTPS address under `amazonaws.com` | required |
| `port` | Port, when `host` has none | 9200 for a bare name; the scheme's own for a URL |
| `user` | User for a password | `OPENSEARCH_USER`, `OPENSEARCH_USERNAME`, then `admin` |
| `auth` | `auto`, `basic`, `aws`, `bearer`, `apikey` or `none` (see [Sign-in methods](#sign-in-methods)) | `auto` |
| `service` | For `auth = aws`: `es` for a managed domain, `aoss` for OpenSearch Serverless | `es` |
| `region` | For `auth = aws`: the AWS region | `AWS_REGION`, `AWS_DEFAULT_REGION`, then `~/.aws/config` |
| `profile` | For `auth = aws`: the AWS profile | `AWS_PROFILE`, `AWS_DEFAULT_PROFILE`, then `default` |
| `sslmode` | `disable` allows plain HTTP to a server on another machine; `require` makes a bare host name use HTTPS even on this machine. `prefer` and `verify-full` are accepted too | HTTPS, except a bare host name on this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated index, alias or data stream names, patterns such as `logs-*` allowed: the only ones the catalog lists | everything except names that start with `.` |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads from OpenSearch | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)). An `https://` address
with no port, as Amazon's endpoints are written, uses 443. `host` may not
carry credentials, and `password`, `api_key`, `token`, `bearer` and `key`
settings are refused ([Credentials](../connections.md#credentials)).

## What you can query

The catalog lists indices, data streams and aliases; an alias shows the
indices it points to. Names that start with `.` belong to the cluster
itself and are left out unless a pin names them. Under each are its
fields, read from the mapping: object fields as dotted names such as
`user.name`, multi-fields such as `name.keyword`, runtime fields, and a
`nested` field as one entry. A field whose type differs between the
indices behind an alias shows every type, such as `long | keyword`.

Queries are OpenSearch SQL, one statement at a time. Write a name with
characters SQL does not allow bare, such as `logs-2024`, in backticks:

```sql
SELECT host, COUNT(*) AS errors
FROM `logs-2024`
WHERE status >= 500
GROUP BY host
ORDER BY errors DESC
LIMIT 20
```

The read-only check is the one SQL databases share: a `SELECT` (or `SHOW`,
`DESCRIBE`, or `EXPLAIN` of a read), and nothing that writes, changes
structure or changes the session. It refuses `DELETE`, which OpenSearch's
SQL plugin can run where the cluster enables it, a second statement, and
text that databases read differently, such as `#` or `//` comments. See
[the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads OpenSearch SQL: an index or field whose name SQL does
not allow bare, such as `logs-2024` or `@timestamp`, completes in
backticks, and the relevance functions in `WHERE`, such as `match_phrase`
and `multi_match`, take lists of fields and `name = value` options, which
are never flagged as columns. `_id`, `_index`, `_routing` and `_score` are
known on every index. A code action adds `LIMIT 100` to a query with no
limit, and functions come from a built-in list. See
[Your editor](../editor.md#sql).

## Notes

- **Limits.** OpenSearch returns at most 10,000 rows by itself, so a
  result of exactly 10,000 rows is marked cut off. gridpnt never sends
  `fetch_size`, since with it OpenSearch cuts aggregations to 200 rows
  without saying so. When OpenSearch answers with a cursor for more pages,
  gridpnt marks the result cut off and closes the cursor rather than
  follow it. A result also stops at about 16 MiB.
- **Cancel.** Each query carries an `X-Opaque-Id`. `Ctrl-c` and the
  10-minute timeout find the query's task and cancel it, when your user may
  list and cancel tasks; otherwise `Ctrl-c` only stops gridpnt waiting. A
  timeout also closes the connection, which stops the query either way.
- **Values.** Column names follow the query's aliases. Nested fields,
  arrays and objects show as JSON, and `binary` fields show as
  `<blob N bytes>`.
- **Profiling.** The profiling tools for AI agents are not offered, since
  OpenSearch's distinct counts are approximate.
- **Versions.** gridpnt uses the `_plugins/_sql` endpoint of OpenSearch
  1.0 and later. A domain that still runs Elasticsearch is not reached by
  this type.
- **The catalog is remembered** between runs. Press `R` on an index to
  re-read it.

## See also

- [Elasticsearch](elasticsearch.md), which shares this client but speaks
  ES|QL.
- [Apache Solr](solr.md) and [Meilisearch](meilisearch.md).
