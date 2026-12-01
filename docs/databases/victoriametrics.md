# VictoriaMetrics

VictoriaMetrics is a time-series database that serves the Prometheus query
API. gridpnt queries it with PromQL, as it queries
[Prometheus](prometheus.md), and this page covers what differs.

| | |
|---|---|
| Connection type | `victoriametrics` (also `victoria-metrics`) |
| Query language | PromQL |
| Default port | 8428 for a bare host name; a URL keeps its own port |
| Read-only on the server | Yes: PromQL cannot write, and gridpnt calls only the query, label and metadata APIs |
| Write mode | Not available: gridpnt only reads from VictoriaMetrics |
| Wizard | `gridpnt config add`, then choose `victoriametrics`; or `gridpnt config add NAME --type victoriametrics --host HOST` |

## Quick start

A single-node server:

```ini
[vm]
type = victoriametrics
host = https://vm.example.com
pin = http_, node_      ; optional metric name prefixes
```

```sh
gridpnt vm
```

For the cluster version, point `host` at `vmselect` with the tenant's
path, which gridpnt keeps:

```ini
[vm_cluster]
type = victoriametrics
host = https://vmselect.example.com:8481/select/0/prometheus
```

## Sign-in methods

VictoriaMetrics itself, or a proxy such as `vmauth` in front of it,
decides what it asks for.

### Token

`VICTORIAMETRICS_TOKEN` is sent as `Authorization: Bearer ...`. When it is
set, gridpnt uses it and ignores `user`.

### Password

`user` with `VICTORIAMETRICS_PASSWORD` (then required) is sent as HTTP
Basic. A user name may not contain `:`.

### No credentials

With neither set, gridpnt sends no credentials.

The password and token never come from `connections.ini`: `password`,
`token` and `bearer` settings are refused
([Credentials](../connections.md#credentials)).

The managed-service sign-ins on the
[Prometheus](prometheus.md#sign-in-methods) page are for a cloud's
managed Prometheus, which is never a VictoriaMetrics server, so this type
refuses them. `auth = aws`, `google` or `azure` (or their other names
`sigv4`, `amp`, `gcp`, `gmp` and `entra`) stops `connections.ini` from
loading, and `gridpnt config check` and `gridpnt config add` report it
too; the wizard does not ask for one. Use `type = prometheus` for a
managed service. `auth = standard` (also `token` or `basic`) is accepted
and changes nothing.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `victoriametrics` or `victoria-metrics` | required |
| `host` | The server's URL, which may include a path such as a cluster tenant's, or a bare host name | required |
| `port` | Port, when `host` has none | 8428 for a bare name; the scheme's own for a URL |
| `user` | User for HTTP Basic sign-in | none |
| `auth` | `standard` (also `token` or `basic`), which changes nothing; a managed service's `aws`, `google` or `azure` is refused (see [Sign-in methods](#sign-in-methods)) | `standard` |
| `tenant` | Sent as the `X-Scope-OrgID` header, for a proxy that reads it | none |
| `sslmode` | `disable` allows plain HTTP to a server on another machine; `require` makes a bare host name use HTTPS even on this machine. `prefer` and `verify-full` are accepted too | HTTPS, except a bare host name on this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated metric name prefixes: the only metrics the catalog lists | every metric |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads from VictoriaMetrics | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)). `host` may not carry
credentials.

## What you can query

Everything on the Prometheus page's
[What you can query](prometheus.md#what-you-can-query) applies: the catalog
of metric names and their labels, instant queries, `# range` lines and
results with one row per series or sample.

```text
# range 1h step 1m
sum by (instance) (rate(node_cpu_seconds_total{mode!="idle"}[5m]))
```

VictoriaMetrics speaks MetricsQL, which adds to PromQL. gridpnt checks
every query as PromQL, so MetricsQL additions that do not read as PromQL,
such as a `keep_metric_names` modifier, are refused. See
[the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads a VictoriaMetrics connection's documents as
MetricsQL: completion and hover know MetricsQL's own functions, such as
`rollup`, and types are not checked, since MetricsQL is lenient about
them. Completion leaves out MetricsQL's `default`, `if`, `ifnot`, `limit`
and `keep_metric_names`, and `or` between label matchers, since the
read-only check refuses them, as above. See
[Your editor](../editor.md#promql-and-metricsql).

## Notes

- **Limits.** VictoriaMetrics is sent no series `limit`; the table stops at
  the 10,000-row cap or at about 16 MiB.
- **Timeout and cancel.** Every query carries a server-side `timeout`
  equal to gridpnt's. `Ctrl-c` stops gridpnt waiting, and the server stops
  at that timeout.
- **Errors** start with `[VictoriaMetrics`, then the error type the server
  reports or `http_` and the HTTP status.
- **The catalog is remembered** between runs. Press `R` on a metric to
  re-read it.

## See also

- [Prometheus](prometheus.md), whose page has the full query details.
- [VictoriaLogs](victorialogs.md), for logs.
