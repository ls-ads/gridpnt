# Splunk

Splunk Enterprise and Splunk Cloud Platform are searched with SPL. gridpnt
runs each query as a search job through the REST API on the management
port: it starts the job, waits for it to finish and reads its results.

| | |
|---|---|
| Connection type | `splunk` |
| Query language | SPL |
| Default port | 8089, the management port, over HTTPS even on this machine |
| Read-only on the server | No: some SPL commands write, so give gridpnt a role with only the `search` capability. gridpnt's check runs only commands that read |
| Write mode | Not available: gridpnt only reads from Splunk |
| Wizard | `gridpnt config add`, then choose `splunk`; or `gridpnt config add NAME --type splunk --host HOST` |

## Quick start

```ini
[siem]
type = splunk
host = splunk.example.com
trust_server_certificate = on   ; for splunkd's default self-signed certificate
```

```sh
export SPLUNK_TOKEN='your-token'
gridpnt siem
```

`trust_server_certificate = on` is there for the self-signed certificate
splunkd uses until you give it another; with a certificate your system
trusts, leave it out.

For Splunk Cloud Platform, `host` is the stack's management address,
`https://<stack>.splunkcloud.com:8089`, where your stack allows REST API
access. Its certificate is checked like any other, so leave
`trust_server_certificate` off.

## Sign-in methods

Splunk always asks who you are, so gridpnt refuses to connect without one
of these.

### Authentication token

`SPLUNK_TOKEN` holds an authentication token, made in Splunk Web under
Settings, Tokens, and is sent as `Authorization: Bearer ...`. When it is
set, gridpnt ignores `user`.

### Password

`user` with `SPLUNK_PASSWORD` is sent as HTTP Basic. A user name may not
contain `:`.

The token and password never come from `connections.ini`: `password`,
`token` and `bearer` settings are refused
([Credentials](../connections.md#credentials)).

### A role that can only read

Give gridpnt's user a role of its own that imports no other role and holds
only the `search` capability, plus `get_metadata` for the catalog's source
types and `input_file` for `inputlookup`, with the indexes it may search
limited (`srchIndexesAllowed`). Importing the built-in `user` role would
bring `run_collect`, `run_mcollect`, `output_file`, `run_sendalert`,
`run_dump`, `run_custom_command` and `rest_access_server_endpoints`, which
let commands write or act, and a capability imported from another role
cannot be taken away.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `splunk` | required |
| `host` | The management port's URL, or a bare host name | required |
| `port` | Port, when `host` has none | 8089 for a bare name; the scheme's own for a URL |
| `user` | User for HTTP Basic sign-in | none |
| `sslmode` | `disable` lets a bare host name use plain HTTP; splunkd speaks HTTPS on the management port unless told otherwise | `require`: HTTPS, on this machine too |
| `trust_server_certificate` | `on` accepts any certificate, such as splunkd's default self-signed one | `off` |
| `pin` | Comma-separated index names: the only indexes the catalog lists | every index you may search |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads from Splunk | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)). splunkd's default
certificate is self-signed: give splunkd a certificate your system trusts,
or add its authority to the trust store, rather than turn the check off.
`host` may not carry credentials.

## What you can query

The catalog lists the enabled indexes you may search, with their event
counts. Under each index are the source types found in it over all time,
from `| metadata type=sourcetypes`, a search job of its own; under each
source type are the fields every event has: `_time`, `host`, `source`,
`sourcetype` and `_raw`. A source type previews as
`search index=<index> sourcetype="<sourcetype>"`.

```text
# range 24h
index=web sourcetype=access_combined status>=500
| stats count by host, status
| sort -count
```

- **The search.** The text before the first `|` is a search, sent to the
  `search` command as Splunk's own search bar sends it. A query that
  starts with `|`, such as `| tstats count where index=web by sourcetype`,
  is sent as it is.
- **Time.** A first line `# range <duration>` sets how far back the job
  reaches; without it, the last hour, unless the search sets `earliest=`
  itself. SPL takes no step.
- **Rows** have `_time` first, in UTC as ISO 8601, then the fields in the
  order Splunk lists them, then `_raw`. Splunk's bookkeeping fields (`_bkt`,
  `_cd`, `_si` and the like) are left out unless the query names them, and
  a field with several values shows them as a JSON list.

The check is an allowlist, applied to the main search and to every
subsearch in `[...]`, nested at most ten deep. After each `|`, and at the
start of a subsearch, only these commands run: `search`, `where`, `eval`,
`fields`, `table`, `rename`, `sort`, `head`, `tail`, `dedup`, `stats`,
`eventstats`, `streamstats`, `chart`, `timechart`, `top`, `rare`, `bin`
(or `bucket`), `rex`, `regex`, `spath`, `fillnull`, `makemv`, `mvexpand`,
`nomv`, `convert`, `addtotals`, `addcoltotals`, `accum`, `delta`,
`fieldformat`, `transaction`, `reverse`, `uniq`, `return`, `format`,
`untable`, `xyseries`, `join`, `append`, `appendcols`, `appendpipe`,
`union`, `lookup`, `inputlookup`, `tstats`, `metadata`, `eventcount`,
`makeresults`, `iplocation`, `geostats`, `predict`, `anomalydetection`,
`cluster`, `kmeans`, `contingency`, `correlate`, `fieldsummary`,
`datamodel`, `from`, `multisearch`, `set`, `sistats`, `sichart`,
`sitimechart`, `sitop`, `sirare`, `mstats` and `mcatalog`.

Everything else is refused, such as `collect`, `outputlookup`, `delete`,
`sendemail`, `script`, `rest` and `map`. The check also refuses:

- a saved search (`savedsearch=`, `savedsplunk=`, or a `savedsearch:`
  dataset), since it can hold any command;
- a lookup that is not named plainly, or takes an option that writes,
  such as `append`, `allow_updates` or `create_empty` (except
  `inputlookup append=t`, which only adds rows to the results);
- `from` and `union` reading anything but data models, lookups and
  subsearches;
- a search that starts with a word that starts a statement in SQL, such as
  `select`, which Splunk would only search for; quote it to search for it;
- a backtick anywhere (a macro or a comment, which gridpnt cannot see
  into), a backslash outside quotes, `;`, two or more backslashes before a
  closing quote, and text that is not plain ASCII outside double quotes.

See [the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads SPL with an engine of its own that follows fields
through the pipeline. Completion offers the commands gridpnt runs,
indexes after `index=`, source types after `sourcetype=`, and the fields
there are at the cursor, and on a `# range` line durations alone; an
index the cache does not have is marked; and a field made by `eval`,
`rename` or `stats ... as` can be renamed.
Formatting puts each command on a line of its own and keeps the spaces
inside it, one for several, since in SPL a space can change what is
searched. See [Your editor](../editor.md#spl-and-esql).

## Notes

- **Limits.** The job keeps at most one result past the 10,000-row cap
  (`max_count`), and gridpnt reads that many, so an extra one shows the
  result was cut off. A job Splunk finalised early is marked cut off too.
  Rows also stop at about 16 MiB.
- **Timeout and cancel.** Each job carries gridpnt's timeout as
  `max_time`, so Splunk stops it even if gridpnt has gone. `Ctrl-c` and
  the timeout cancel the job on the server. A finished job is kept for two
  minutes, time enough to read its results.
- **Privacy mode.** Fields Splunk extracts from the events' text are data,
  so when a result holds a column the query did not write and Splunk did
  not name itself, or uses a command that names columns after values (such
  as `chart`, `timechart` or `xyseries`), AI agents in privacy mode see
  the columns by position ([privacy mode](../connections.md#privacy-mode)).
- **Errors** start with the HTTP status, or the type of the message a
  failed job left, such as `[Splunk FATAL]`.
- **The catalog is remembered** between runs. Press `R` on an index to
  re-read it.

## See also

- [Grafana Loki](loki.md) and [VictoriaLogs](victorialogs.md).
- [Amazon CloudWatch Logs Insights](cloudwatch-logs.md) and
  [Azure Monitor Logs](azure-monitor.md).
