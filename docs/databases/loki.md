# Grafana Loki

Grafana Loki is a log store that indexes the labels of log streams rather
than the text of the lines. gridpnt queries it with LogQL through its HTTP
API, on your own servers or on Grafana Cloud.

| | |
|---|---|
| Connection type | `loki` |
| Query language | LogQL |
| Default port | 3100 for a bare host name; a URL keeps its own port |
| Read-only on the server | Yes: LogQL cannot write, and gridpnt calls only Loki's read endpoints |
| Write mode | Not available: gridpnt only reads from Loki |
| Wizard | `gridpnt config add`, then choose `loki`; or `gridpnt config add NAME --type loki --host HOST` |

## Quick start

```ini
[logs]
type = loki
host = https://loki.example.com
tenant = team-a         ; optional, for a multi-tenant Loki
```

```sh
gridpnt logs
```

On Grafana Cloud, sign in with the stack's Loki user ID and an access
policy token:

```ini
[cloud_logs]
type = loki
host = https://logs-prod-000.grafana.net
user = 123456
```

```sh
export LOKI_PASSWORD='your-access-policy-token'
gridpnt cloud_logs
```

## Sign-in methods

gridpnt sends `LOKI_TOKEN` when it is set, else a password for `user`,
else nothing. A tenant, or a Grafana Cloud access policy, that may only
read logs keeps it read-only on the server too.

### Token

`LOKI_TOKEN` is sent as `Authorization: Bearer ...`, for a Loki behind a
proxy that checks tokens. When it is set, gridpnt ignores `user`.

### Password

`user` with `LOKI_PASSWORD` (then required) is sent as HTTP Basic. A user
name may not contain `:`. On Grafana Cloud, `user` is the stack's Loki user
ID and the password an access policy token that may read logs.

### No credentials

A Loki without authentication needs neither.

`tenant` is separate from signing in: it names the tenant, sent as the
`X-Scope-OrgID` header on every request, for a Loki with more than one.
The password and token never come from `connections.ini`: `password`,
`token` and `bearer` settings are refused
([Credentials](../connections.md#credentials)).

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `loki` | required |
| `host` | Loki's URL, which may include a path, or a bare host name | required |
| `port` | Port, when `host` has none | 3100 for a bare name; the scheme's own for a URL |
| `user` | User for HTTP Basic sign-in | none |
| `tenant` | Sent as `X-Scope-OrgID` | none |
| `sslmode` | `disable` allows plain HTTP to a server on another machine; `require` makes a bare host name use HTTPS even on this machine. `prefer` and `verify-full` are accepted too | HTTPS, except a bare host name on this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated label names: the only labels the catalog lists | every label |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads from Loki | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)). `host` may not carry
credentials.

## What you can query

Stream labels say where logs come from (an app, a namespace, a pod), so
the catalog lists them like schemas and tables. At the top are the label
names seen in the last 6 hours (Loki's own, such as `__stream_shard__`,
left out). Under each label are its values, each one the streams
`{label="value"}`, which previews as a log query. Under a value are the
labels of those streams, between `timestamp` and `line`.

A log query starts with a stream selector and returns lines:

```text
# range 6h
{app="api", env="prod"} |= "error" | json | status >= 500
```

A metric query starts with a function or an aggregation:

```text
# range 1d step 1h
sum by (app) (count_over_time({env="prod"} |= "error" [1h]))
```

- **Time.** A log query covers the last hour, as Loki itself would,
  unless a first line `# range <duration>` says otherwise. A metric query
  runs at the current time, or over a range with
  `# range <duration> [step <duration>]`; without a step, gridpnt picks one
  that gives about 250 points. Only a metric query takes a step.
- **Lines** become rows, newest first: `timestamp` (ISO 8601 UTC, to the
  nanosecond), the stream's labels, then `line`. A label a parser names
  `timestamp` or `line`, such as a JSON log's own `timestamp`, shows as
  `timestamp_extracted` or `line_extracted`, as Loki names it.
- **Metric results** read as Prometheus results do: the labels, then
  `timestamp` and `value`.

LogQL cannot write, but the check still makes sure the text reads as one
LogQL query. It starts with a stream selector holding only label matchers
such as `app="api"`, with `(`, or with one of LogQL's functions and
aggregations (`rate`, `count_over_time`, `bytes_rate`, `sum_over_time`,
`quantile_over_time`, `sum`, `avg`, `topk`, `sort`, `label_replace` and the
rest). After a `|` comes a stage (`json`, `logfmt`, `regexp`, `pattern`,
`unpack`, `line_format`, `label_format`, `drop`, `keep`, `decolorize` or
`unwrap`) or a label filter such as `status >= 500`, and a line filter
(`|=`, `!=`, `|~`, `!~`, `|>`, `!>`) takes a string or `ip(...)`. Refused:
`;`, `@`, `$`, a backslash outside a string, text that is not plain ASCII
outside strings, and flags other than `logfmt`'s `--strict` and
`--keep-empty`. See
[the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads LogQL with an engine of its own. Completion offers
the stream selectors and label values in the catalog above, the stages,
line filters and durations; a query is checked as Loki checks it, so
`rate` without a range is an error, with a quick fix that adds `[5m]`;
and a label a query names, as in `json status="response.status"`, can
be renamed, with its uses in `line_format` and `label_format` templates,
as `{{.status}}`. On the `# range` line, completion offers durations, and
`step` for a metric query. See
[Your editor](../editor.md#logql-logsql-and-logs-insights).

## Notes

- **Limits.** A log query asks for one line past the 10,000-row cap, but
  never more than 5,000, the most Loki returns unless its
  `max_entries_limit_per_query` is raised; a reply of exactly 5,000 lines
  is then marked cut off. Metric results stop at the cap. Rows also stop at
  about 16 MiB.
- **Timeout and cancel.** `Ctrl-c` and the timeout stop gridpnt waiting;
  Loki's own `query_timeout` bounds the work it has started.
- **Fixed requests.** gridpnt calls only `query`, `query_range`, `labels`,
  `label/<name>/values` and `series` under `/loki/api/v1/`, never the
  delete or shutdown endpoints.
- **Privacy mode.** With `| json` or `| logfmt` and no list of what to
  extract, or `| unpack`, label names come from the log lines, so AI
  agents in privacy mode see the columns by position
  ([privacy mode](../connections.md#privacy-mode)).
- **The catalog is remembered** between runs. Press `R` on a label to
  re-read it.

## See also

- [VictoriaLogs](victorialogs.md) and [Splunk](splunk.md).
- [Amazon CloudWatch Logs Insights](cloudwatch-logs.md).
- [Prometheus](prometheus.md), for metrics.
