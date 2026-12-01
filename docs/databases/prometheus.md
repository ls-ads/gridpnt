# Prometheus

Prometheus is a monitoring system with its own time-series database.
gridpnt queries it with PromQL through the Prometheus HTTP API, which also
serves Grafana Mimir, Cortex and the managed Prometheus services of AWS,
Google Cloud and Azure.

| | |
|---|---|
| Connection type | `prometheus` |
| Query language | PromQL |
| Default port | 9090 for a bare host name; a URL keeps its own port |
| Read-only on the server | Yes: PromQL cannot write, and gridpnt calls only the query, label and metadata APIs |
| Write mode | Not available: gridpnt only reads from Prometheus |
| Wizard | `gridpnt config add`, then choose `prometheus`; or `gridpnt config add NAME --type prometheus --host HOST` |

## Quick start

```ini
[monitoring]
type = prometheus
host = https://prometheus.example.com
pin = http_, node_      ; optional metric name prefixes
```

```sh
gridpnt monitoring
```

A Prometheus without authentication needs nothing else. Behind a proxy
that checks a token, export it first:

```sh
export PROMETHEUS_TOKEN='your-token'
```

## Sign-in methods

`auth` picks between your own server's credentials (the default) and a
managed service's own sign-in. Each cloud's credential goes only to that
cloud's own hosts, over HTTPS; with any other `host`, gridpnt refuses to
connect rather than send it. The managed-service sign-ins are for
`type = prometheus` only: [VictoriaMetrics](victoriametrics.md) refuses
them when `connections.ini` is read.

### Token or password (`auth = standard`)

The default; `token` and `basic` mean the same.

- `PROMETHEUS_TOKEN` is sent as `Authorization: Bearer ...`.
- Otherwise, `user` with `PROMETHEUS_PASSWORD` (then required) is sent as
  HTTP Basic. A user name may not contain `:`.
- With neither, gridpnt sends no credentials.

For a multi-tenant server such as Grafana Mimir or Cortex, `tenant` names
the tenant, sent as the `X-Scope-OrgID` header on every request:

```ini
[mimir]
type = prometheus
host = https://mimir.example.com/prometheus
tenant = team-a
```

### Amazon Managed Service for Prometheus (`auth = aws`)

`auth = aws` (also `sigv4` or `amp`) signs every request with AWS
Signature Version 4 for the `aps` service. `host` is the workspace's
address, and must be `https://` under `amazonaws.com` (or
`amazonaws.com.cn`):

```ini
[amp]
type = prometheus
host = https://aps-workspaces.eu-west-1.amazonaws.com/workspaces/ws-01234567-89ab-cdef-0123-456789abcdef
auth = aws
```

- The region is `region`, else the one in an `aps-workspaces.<region>`
  host name, else `AWS_REGION` or `AWS_DEFAULT_REGION`, else the profile's
  `region` in `~/.aws/config` (or `AWS_CONFIG_FILE`).
- The keys come from the usual AWS places, in this order. With no
  `profile` on the connection, `AWS_ACCESS_KEY_ID` and
  `AWS_SECRET_ACCESS_KEY` (with `AWS_SESSION_TOKEN`) come first. Then the
  profile's keys in `~/.aws/credentials` (or `AWS_SHARED_CREDENTIALS_FILE`):
  the profile is `profile`, else `AWS_PROFILE` or `AWS_DEFAULT_PROFILE`,
  else `default`. Last, gridpnt asks the AWS CLI
  (`aws configure export-credentials`), which covers `aws sso login`,
  assumed roles and `credential_process`.
- An IAM policy that allows only the workspace's query actions
  (`aps:QueryMetrics`, `aps:GetLabels`, `aps:GetSeries` and
  `aps:GetMetricMetadata`) keeps it read-only.

### Google Cloud Managed Service for Prometheus (`auth = google`)

`auth = google` (also `gcp` or `gmp`) sends a Google access token for
reading Cloud Monitoring (the `monitoring.read` scope). `host` is the
project's Prometheus API, and must be `https://` under `googleapis.com`:

```ini
[gmp]
type = prometheus
host = https://monitoring.googleapis.com/v1/projects/my-project/location/global/prometheus
auth = google
credentials_file = ~/keys/prometheus-reader.json   ; optional
```

The token comes from the first of these that gridpnt finds:

1. `credentials_file`: a service account key, or user credentials, as
   JSON (`~/` is your home directory);
2. `GOOGLE_OAUTH_ACCESS_TOKEN`, a token you already have, used as it is;
3. `GOOGLE_APPLICATION_CREDENTIALS`, or else the application default
   credentials that `gcloud auth application-default login` writes
   (`~/.config/gcloud/application_default_credentials.json`, or
   `%APPDATA%\gcloud\application_default_credentials.json` on Windows);
4. `gcloud auth print-access-token`.

gridpnt mints a new token every 45 minutes. The Monitoring Viewer role is
enough.

### Azure Monitor managed service for Prometheus (`auth = azure`)

`auth = azure` (also `entra`) sends a Microsoft Entra ID token. Run
`az login` first; gridpnt runs

```sh
az account get-access-token --resource https://prometheus.monitor.azure.com
```

and asks again every 45 minutes. `host` is the Azure Monitor workspace's
query endpoint, and must be `https://` under
`prometheus.monitor.azure.com`:

```ini
[azprom]
type = prometheus
host = https://my-workspace-abcd.westeurope.prometheus.monitor.azure.com
auth = azure
```

The Monitoring Data Reader role on the workspace is enough.

### No credentials

A Prometheus without authentication needs no `user` and no token.

Environment variables gridpnt reads for Prometheus:

| Variable | Use |
|---|---|
| `PROMETHEUS_TOKEN` | Bearer token for `auth = standard` |
| `PROMETHEUS_PASSWORD` | Password for `user` |
| `AWS_REGION`, `AWS_DEFAULT_REGION`, `AWS_PROFILE`, `AWS_DEFAULT_PROFILE`, `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN`, `AWS_CONFIG_FILE`, `AWS_SHARED_CREDENTIALS_FILE` | `auth = aws` |
| `GOOGLE_OAUTH_ACCESS_TOKEN`, `GOOGLE_APPLICATION_CREDENTIALS` | `auth = google` |

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `prometheus` | required |
| `host` | The server's URL, which may include a path such as a managed workspace's, or a bare host name | required |
| `port` | Port, when `host` has none | 9090 for a bare name; the scheme's own for a URL |
| `user` | User for HTTP Basic sign-in | none |
| `auth` | `standard`, `aws`, `google` or `azure` (see [Sign-in methods](#sign-in-methods)) | `standard` |
| `region` | For `auth = aws`: the AWS region | from the host name, then your AWS setup |
| `profile` | For `auth = aws`: the AWS profile | `AWS_PROFILE`, `AWS_DEFAULT_PROFILE`, then `default` |
| `credentials_file` | For `auth = google`: a service account key or user credentials file | the Google credential chain |
| `tenant` | Sent as `X-Scope-OrgID`, for Grafana Mimir, Cortex and other multi-tenant servers | none |
| `sslmode` | `disable` allows plain HTTP to a server on another machine; `require` makes a bare host name use HTTPS even on this machine. `prefer` and `verify-full` are accepted too | HTTPS, except a bare host name on this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated metric name prefixes: the only metrics the catalog lists | every metric |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads from Prometheus | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)). `host` may not carry
credentials, and `password`, `token` and `bearer` settings are refused
([Credentials](../connections.md#credentials)).

## What you can query

The catalog lists metric names, at most 20,000, each with its type (such
as `counter` or `histogram`) when the server keeps metadata. Under each
metric are the label names it had over the last 24 hours, then
`timestamp` and `value`.

A query runs at the current time:

```text
sum by (job) (rate(http_requests_total{status=~"5.."}[5m]))
```

To ask for a range, start with a line `# range <duration>`, optionally
followed by `step <duration>`. The range ends now; without a step, gridpnt
picks one that gives about 250 points (at least one second). Durations are
written as PromQL writes them: `250ms`, `30s`, `5m`, `1h30m`, `7d`, `2w`,
`1y`.

```text
# range 6h step 5m
sum by (job) (rate(http_requests_total[5m]))
```

Each series becomes a row, or in a range query one row per sample: its
labels as columns, `__name__` first, then `timestamp` and `value`.

PromQL cannot write, but the check still makes sure the text reads as one
PromQL expression, so text meant for another language never runs: it must
lex as PromQL, brackets must balance, `{...}` may hold only label matchers
such as `job="api"`, `[...]` only a duration or a subquery such as
`30m:1m`, a duration may stand only there or after `offset`, two operands
may not stand side by side, and the text may not end on an operator. Other
`#` lines are comments. See
[the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads PromQL with an engine of its own. Completion offers
metric names, their labels and durations; hover shows a metric's type
and labels; and a query is checked as Prometheus checks it, so `rate`
given no range is an error, with a quick fix that adds `[5m]`. On the
`# range` line, completion offers durations and `step`, and hover says
what the line asks for. See
[Your editor](../editor.md#promql-and-metricsql).

## Notes

- **Limits.** Each query asks for at most one series past the 10,000-row
  cap (`limit`, where the server takes it), and the table stops at the cap
  or at about 16 MiB.
- **Timeout and cancel.** Every query carries a server-side `timeout`
  equal to gridpnt's. `Ctrl-c` stops gridpnt waiting, and the server stops
  at that timeout.
- **Values.** Timestamps show as ISO 8601 UTC to the millisecond. `NaN` and
  infinities stay text, and native histograms show as JSON.
- **Errors** start with Prometheus's own error type, such as
  `[Prometheus bad_data]`.
- **The catalog is remembered** between runs. Press `R` on a metric to
  re-read it.

## See also

- [VictoriaMetrics](victoriametrics.md), which serves the same API.
- [Grafana Loki](loki.md), whose metric queries read like PromQL results.
- [InfluxDB](influxdb.md).
