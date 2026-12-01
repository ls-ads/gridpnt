# Elasticsearch

Elasticsearch is a search and analytics engine. gridpnt queries it with
ES|QL through its REST API (`POST /_query`), so it needs Elasticsearch 8.11
or newer, on your own servers or hosted.

| | |
|---|---|
| Connection type | `elasticsearch` (also `elastic`, `es`) |
| Query language | ES\|QL |
| Default port | 9200 for a bare host name; a URL keeps its own port |
| Read-only on the server | Yes: ES\|QL has no command that changes data |
| Write mode | Not available: gridpnt only reads from Elasticsearch |
| Wizard | `gridpnt config add`, then choose `elasticsearch`; or `gridpnt config add NAME --type elasticsearch --host HOST` |

## Quick start

```ini
[logs]
type = elasticsearch
host = https://search.example.com
user = reader
pin = logs-*, orders
```

gridpnt never stores the password. Export it before you open the
connection:

```sh
export ELASTIC_PASSWORD='your-password'
gridpnt logs
```

With an API key instead, leave `user` out and export `ELASTIC_API_KEY`.
`gridpnt config add` with no flags starts the wizard; choose
`elasticsearch` and it asks for the host, port, user, sign-in method,
`sslmode` and pins.

## Sign-in methods

`auth` picks the method. Without it (or with `auth = auto`), gridpnt uses
the first of these that is set: `ELASTIC_API_KEY`, then `ELASTIC_TOKEN`,
then `ELASTIC_PASSWORD`; with none of them set it sends no credentials.
When `auth` names a method, gridpnt uses that one only, and for `apikey`,
`bearer` and `basic` its variable must be set.

There is no AWS signing for this type. `auth = aws` (also `iam` or
`sigv4`) is refused when `connections.ini` is read, so
`gridpnt config check` and `gridpnt config add` report it too, and the
wizard does not offer it. AWS signing is for Amazon OpenSearch Service,
whose domains run OpenSearch, or Elasticsearch 7.10 at most: none of them
has ES|QL. For an OpenSearch domain or OpenSearch Serverless, use
[OpenSearch](opensearch.md) with `auth = aws`.

Credentials travel only in the `Authorization` header, and gridpnt follows
no redirects, so they never reach another host. Whichever method you use,
give gridpnt a role that can only read: Elasticsearch's `read` and
`view_index_metadata` privileges on the indices you need.

### API key (`auth = apikey`)

- `ELASTIC_API_KEY` holds the key as Elasticsearch hands it out, already
  encoded, or as `id:api_key`, which gridpnt encodes.
- It is sent as `Authorization: ApiKey ...`.
- `api_key` and `api-key` mean the same as `apikey`.

### Bearer token (`auth = bearer`)

- `ELASTIC_TOKEN` is sent as `Authorization: Bearer ...`: a token your
  cluster accepts, such as a service account token.
- `token` means the same as `bearer`.

### Password (`auth = basic`)

- HTTP Basic sign-in with `ELASTIC_PASSWORD`.
- The user is `user`, else `ELASTIC_USER`, else `ELASTIC_USERNAME`, else
  `elastic`. That last one is the built-in superuser, so name a read-only
  user instead.
- `password` means the same as `basic`. A user name may not contain `:`.

### No credentials (`auth = none`)

For a local cluster with security turned off. gridpnt sends no
`Authorization` header.

Environment variables gridpnt reads for Elasticsearch:

| Variable | Use |
|---|---|
| `ELASTIC_API_KEY` | API key for `auth = apikey`, and the first choice for `auto` |
| `ELASTIC_TOKEN` | Bearer token for `auth = bearer` |
| `ELASTIC_PASSWORD` | Password for `auth = basic` |
| `ELASTIC_USER`, `ELASTIC_USERNAME` | User name when `user` is not set |

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `elasticsearch`, `elastic` or `es` | required |
| `host` | A host name, or an `https://` (or `http://`) URL, which may include a path for a cluster behind a proxy | required |
| `port` | Port, when `host` has none | 9200 for a bare name; the scheme's own for a URL |
| `user` | User for a password | `ELASTIC_USER`, `ELASTIC_USERNAME`, then `elastic` |
| `auth` | `auto`, `basic`, `apikey`, `bearer` or `none` (see [Sign-in methods](#sign-in-methods)); `aws` is refused | `auto` |
| `sslmode` | `disable` allows plain HTTP to a server on another machine; `require` makes a bare host name use HTTPS even on this machine. `prefer` and `verify-full` are accepted too | HTTPS, except a bare host name on this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated index, alias or data stream names, patterns such as `logs-*` allowed: the only ones the catalog lists | everything except names that start with `.` |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads from Elasticsearch | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)). A hosted cluster's
`https://` address with no port uses 443. `host` may not carry
credentials, and `password`, `api_key`, `token`, `bearer` and `key`
settings are refused ([Credentials](../connections.md#credentials)).

## What you can query

The catalog lists indices, data streams and aliases; an alias shows the
indices it points to. Names that start with `.` belong to the cluster
itself and are left out unless a pin names them. Under each are its
fields, read from the mapping:

- object fields as dotted names, such as `user.name`;
- multi-fields such as `name.keyword`, and runtime fields;
- a `nested` field as one entry, since ES|QL does not read into it;
- a field whose type differs between the indices behind an alias or data
  stream with every type, such as `long | keyword`.

Queries are ES|QL, one at a time:

```text
FROM logs-*
| WHERE http.response.status_code >= 500
| STATS errors = COUNT(*) BY host.name
| SORT errors DESC
| LIMIT 20
```

A query starts with `FROM`, `ROW`, `SHOW` or `TS`. Every command after a
`|` must be one that reads and reshapes rows: `WHERE`, `EVAL`, `STATS`,
`INLINE STATS` (or `INLINESTATS`), `KEEP`, `DROP`, `RENAME`, `SORT`,
`LIMIT`, `DISSECT`, `GROK`, `MV_EXPAND`, `ENRICH`, `LOOKUP JOIN`, `SAMPLE`
and `CHANGE_POINT`. Anything else is refused, so a command added in a later
Elasticsearch release stays refused until gridpnt knows it.

The read-only check also refuses `COMPLETION`, `RERANK` and
`TEXT_EMBEDDING()`, which send rows to an inference endpoint that may cost
money, and `FORK` (a `|` inside brackets). It refuses a `;`, nested
`/* */` comments, a string that spans lines or uses an escape other than
`\t`, `\n`, `\r`, `\"` and `\\`, and spaces ES|QL does not accept. See
[the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads ES|QL with an engine of its own that follows columns
through the pipeline, from the fields of the indexes `FROM` names
through `EVAL`, `STATS`, `RENAME`, `KEEP` and the rest. Completion
offers the columns at the cursor and only the commands gridpnt runs; a
column no index or command has is marked, once the indexes' fields are
cached; and a column the query makes can be renamed. See
[Your editor](../editor.md#spl-and-esql).

## Notes

- **Limits.** gridpnt adds `| LIMIT` with one row past the 10,000-row cap,
  on a line of its own so that a trailing `//` comment cannot swallow it.
  Elasticsearch also stops at 10,000 rows by itself, without always saying
  so, so a result of exactly 10,000 rows is marked cut off. A result also
  stops at about 16 MiB. A preview reads 1,000 rows.
- **Partial results.** When some shards fail, Elasticsearch marks the
  result partial. gridpnt shows an error then, never an incomplete table.
- **Cancel.** Each query carries an `X-Opaque-Id`. `Ctrl-c` and the
  10-minute timeout find the query's task and cancel it, when your user may
  list and cancel tasks; otherwise `Ctrl-c` only stops gridpnt waiting and
  the cluster finishes the query. A timeout also closes the connection,
  which stops the query either way.
- **Values.** Multi-valued fields and objects show as JSON, `unsigned_long`
  values keep every digit, booleans show as `true` or `false`, and `binary`
  fields show as `<blob N bytes>`.
- **Profiling.** The profiling tools for AI agents are not offered, since
  Elasticsearch's distinct counts are approximate.
- **Older versions.** An Elasticsearch older than 8.11 has no `_query`
  endpoint, and gridpnt says ES|QL needs 8.11 or newer.
- **The catalog is remembered** between runs. Press `R` on an index to
  re-read it.

## See also

- [OpenSearch](opensearch.md), which shares this client but speaks SQL.
- [Apache Solr](solr.md) and [Meilisearch](meilisearch.md).
