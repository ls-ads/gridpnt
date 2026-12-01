# VictoriaLogs

VictoriaLogs is a log database from the makers of VictoriaMetrics. gridpnt
queries it with LogsQL through its HTTP query API, under
`/select/logsql/`.

| | |
|---|---|
| Connection type | `victorialogs` |
| Query language | LogsQL |
| Default port | 9428 for a bare host name; a URL keeps its own port |
| Read-only on the server | Yes: LogsQL cannot write, and gridpnt calls only the read endpoints under `/select/logsql/` |
| Write mode | Not available: gridpnt only reads from VictoriaLogs |
| Wizard | `gridpnt config add`, then choose `victorialogs`; or `gridpnt config add NAME --type victorialogs --host HOST` |

## Quick start

```ini
[vlogs]
type = victorialogs
host = https://logs.example.com
tenant = 12:34          ; optional AccountID:ProjectID
```

```sh
gridpnt vlogs
```

## Sign-in methods

gridpnt sends `VICTORIALOGS_TOKEN` when it is set, else a password for
`user`, else nothing. VictoriaLogs takes writes and deletions on the same
port, so put a proxy such as `vmauth` in front that lets these credentials
reach only `/select/`; then the server keeps them read-only too.

### Token

`VICTORIALOGS_TOKEN` is sent as `Authorization: Bearer ...`. When it is
set, gridpnt ignores `user`.

### Password

`user` with `VICTORIALOGS_PASSWORD` (then required) is sent as HTTP Basic.
A user name may not contain `:`.

### No credentials

A VictoriaLogs without authentication needs neither.

`tenant` is separate from signing in: `AccountID` or
`AccountID:ProjectID`, both whole numbers, sent as the `AccountID` and
`ProjectID` headers (the project is 0 when left out). Without it,
VictoriaLogs uses tenant `0:0`. The password and token never come from
`connections.ini`: `password`, `token` and `bearer` settings are refused
([Credentials](../connections.md#credentials)).

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `victorialogs` | required |
| `host` | The server's URL, which may include a path, or a bare host name | required |
| `port` | Port, when `host` has none | 9428 for a bare name; the scheme's own for a URL |
| `user` | User for HTTP Basic sign-in | none |
| `tenant` | `AccountID` or `AccountID:ProjectID`, such as `12:34` | tenant `0:0` |
| `sslmode` | `disable` allows plain HTTP to a server on another machine; `require` makes a bare host name use HTTPS even on this machine. `prefer` and `verify-full` are accepted too | HTTPS, except a bare host name on this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated stream field names: the only ones the catalog lists | every stream field |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads from VictoriaLogs | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)). `host` may not carry
credentials.

## What you can query

Stream fields say where logs come from, so the catalog lists them like
schemas and tables. At the top are the stream field names seen in the last
6 hours. Under each are its values, each one the stream filter
`_stream:{field="value"}`, which previews as a query. Under a value are the
field names of those logs, `_time` first and `_msg` last.

A query starts with a filter (`*` matches every log), then any number of
pipes:

```text
# range 1h
_stream:{app="nginx"} error | fields _time, status, _msg | sort by (_time desc)
```

```text
_time:1h error | stats by (app) count() as errors | sort by (errors desc)
```

- **Time.** Without a `# range` line, the query's own `_time` filter sets
  the time range. A first line `# range <duration>` adds a range ending
  now; LogsQL takes no step.
- **Rows** are logs, newest first: `_time` (ISO 8601 UTC, to the
  nanosecond), the other fields in the order VictoriaLogs sent them, then
  `_msg`.

LogsQL cannot write (even its `delete` pipe only drops fields from the
results), but the check still makes sure the text reads as LogsQL:

- a query may not start with a word that starts a statement in SQL, such
  as `select`, `show` or `with`, since LogsQL would quietly search the logs
  for it; quote the word to search for it;
- a function among the filters must be one of LogsQL's filters, such as
  `in(...)`, `range(...)`, `seq(...)`, `re(...)` or `i(...)`;
- every `|` is followed by one of LogsQL's documented pipes, such as
  `fields`, `stats`, `sort`, `limit`, `extract` or `unpack_json`;
- a stream filter `{...}` holds only label matchers, and brackets balance;
- `;`, a backslash outside quotes or before a closing quote, and text that
  is not plain ASCII outside quotes are refused.

See [the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads LogsQL with an engine of its own. Completion offers
`field:` filters, durations after `_time:`, the stream filters and
values in the catalog above, and the pipes with what each takes. A pipe
missing what it needs, such as `limit` with no number, is an error, and
a field a query names, as with `as`, can be renamed. See
[Your editor](../editor.md#logql-logsql-and-logs-insights).

## Notes

- **Limits.** Each query asks for one log past the 10,000-row cap
  (`limit`). The reply is read one log at a time and dropped past the cap,
  which closes the connection and stops the query on the server. Rows also
  stop at about 16 MiB.
- **Timeout and cancel.** Every query carries a server-side `timeout`
  equal to gridpnt's. `Ctrl-c` stops gridpnt waiting, and the server stops
  at that timeout.
- **Fixed requests.** gridpnt calls only `query`, `field_names`,
  `stream_field_names` and `stream_field_values` under `/select/logsql/`:
  never `/insert/`, `/delete/` or `tail`, which never ends.
- **Privacy mode.** `unpack_json`, `unpack_logfmt` and `unpack_syslog`
  with no `fields (...)` list name fields after what the logs hold, so AI
  agents in privacy mode see those columns by position
  ([privacy mode](../connections.md#privacy-mode)).
- **The catalog is remembered** between runs. Press `R` on a stream field
  to re-read it.

## See also

- [Grafana Loki](loki.md) and [Splunk](splunk.md).
- [Amazon CloudWatch Logs Insights](cloudwatch-logs.md).
- [VictoriaMetrics](victoriametrics.md), for metrics.
