# Amazon CloudWatch Logs Insights

CloudWatch Logs Insights is the query language of Amazon CloudWatch Logs.
gridpnt runs it through the CloudWatch Logs API, starting a query and
reading its results, and signs every request with AWS Signature Version 4.

| | |
|---|---|
| Connection type | `cloudwatchlogs` (also `cloudwatch`, `logs-insights`) |
| Query language | The CloudWatch Logs Insights query language |
| Read-only on the server | Yes: the language cannot write, and gridpnt calls only five actions, which list log groups and fields and start, read and stop queries |
| Write mode | Not available: gridpnt only reads from CloudWatch Logs |
| Wizard | `gridpnt config add`, then choose `cloudwatchlogs`; or `gridpnt config add NAME --type cloudwatchlogs --region REGION --log-groups GROUPS` |

## Quick start

```ini
[aws_logs]
type = cloudwatchlogs
region = eu-west-1
profile = reader
log_groups = /aws/lambda/api, /ecs/web
```

```sh
aws sso login --profile reader
gridpnt aws_logs
```

Logs Insights bills every query by the data it scans, so the first time
you send a query, gridpnt returns a warning instead of running it. Send
the same query again, unchanged, to run it. A table preview works the same
way.

## Sign-in methods

### AWS credentials

The one method: your AWS credentials, which never go in
`connections.ini`. gridpnt finds them where the AWS tools do.

- **Region:** `region`, else `AWS_REGION` or `AWS_DEFAULT_REGION`, else the
  profile's `region` in `~/.aws/config` (or the file `AWS_CONFIG_FILE`
  names). A region starting with `cn-` uses `amazonaws.com.cn`.
- **Keys:** with no `profile` on the connection, `AWS_ACCESS_KEY_ID` and
  `AWS_SECRET_ACCESS_KEY` (with `AWS_SESSION_TOKEN`) come first. Then the
  profile's keys in `~/.aws/credentials` (or `AWS_SHARED_CREDENTIALS_FILE`):
  the profile is `profile`, else `AWS_PROFILE` or `AWS_DEFAULT_PROFILE`,
  else `default`. Last, gridpnt asks the AWS CLI
  (`aws configure export-credentials`), which covers `aws sso login`,
  assumed roles and `credential_process`.
- **Where signatures go:** only to an `https://` host under
  `amazonaws.com` (or `amazonaws.com.cn`), or to a test server on this
  machine, which works without AWS credentials.
- **Refused settings:** `aws_access_key_id`, `access_key_id`,
  `aws_secret_access_key`, `secret_access_key`, `aws_session_token`,
  `session_token`, `password` and `token`
  ([Credentials](../connections.md#credentials)).

An IAM policy that allows only the five actions gridpnt calls keeps it
read-only on the server:

```json
{
  "Version": "2012-10-17",
  "Statement": [{
    "Effect": "Allow",
    "Action": ["logs:DescribeLogGroups", "logs:GetLogGroupFields",
               "logs:StartQuery", "logs:GetQueryResults", "logs:StopQuery"],
    "Resource": "*"
  }]
}
```

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `cloudwatchlogs`, `cloudwatch` or `logs-insights` | required |
| `region` | AWS region | `AWS_REGION`, `AWS_DEFAULT_REGION`, then `~/.aws/config` |
| `profile` | AWS profile; SSO and roles work | `AWS_PROFILE`, `AWS_DEFAULT_PROFILE`, then `default` |
| `log_groups` | Comma-separated log groups a query reads when it names none: at most 50, each 1 to 512 letters, digits and `_ - / . #` | none |
| `host` | Another endpoint: an `https://` URL under `amazonaws.com`, such as a VPC endpoint, or a test server on this machine | `https://logs.<region>.amazonaws.com` |
| `sslmode` | Matters only for a test server on this machine, where `require` makes a bare host name use HTTPS. AWS endpoints are always reached over HTTPS | HTTPS, except a bare host name on this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated log group name prefixes, such as `/aws/lambda/`: the only log groups the catalog lists | every log group |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads from CloudWatch Logs | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)).

## What you can query

The catalog lists log groups, at most 10,000, each with its class and
stored size, such as `STANDARD, 1.2 GB stored`. Under each are the fields
Logs Insights found in its recent events, with the share of events that
hold each one, such as `in 85% of events`; `@timestamp` first and
`@message` last.

```text
-- log groups: /aws/lambda/api, /aws/lambda/jobs
# range 6h
fields @timestamp, @message, @logStream
| filter @message like /ERROR/
| sort @timestamp desc
| limit 50
```

```text
stats count(*) as errors by bin(5m)
| sort errors desc
```

- **Log groups.** A first line `-- log groups: <name>, <name>` names the
  log groups a query reads, at most 50. Without it, the connection's
  `log_groups` are read; with neither, gridpnt says to name them.
- **Time.** A first line `# range <duration>` sets how far back the query
  reaches from now; without it, the last hour. Logs Insights takes no step.
- These two lines come first, in either order and each at most once, and
  gridpnt removes them before it sends the query.
- **Rows** have `@timestamp` first (ISO 8601 UTC, to the millisecond),
  then the other fields in the order the query names them, then
  `@message`. `@ptr`, a record's internal pointer, is left out.

The check runs only the commands `display`, `fields`, `filter`,
`filterIndex`, `where`, `stats`, `sort`, `limit`, `parse`, `dedup`,
`pattern`, `diff`, `unmask` and `unnest`. `SOURCE`, `join`, `lookup` and
subqueries (a `|` inside brackets) are refused, since they read other log
groups or tables, as are `;`, `{`, `}`, `:`, text that is not plain ASCII
outside quotes, and a backslash before a closing quote. See
[the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads Logs Insights with an engine of its own: completion
of the commands gridpnt runs, the fields the catalog found in each log
group, functions and aggregations. On the `-- log groups:` line it
completes the cached log groups, shows each one's size and fields on
hover, and marks a name the cache does not have, with a quick fix for a
misspelling. See
[Your editor](../editor.md#logql-logsql-and-logs-insights).

## Notes

- **Cost.** Every query is warned about first and runs when sent again
  unchanged. After it runs, the next send of the same query is warned
  about again, as is any query sent after a different one.
- **Limits.** Each query asks for one row past the 10,000-row cap, but at
  most 10,000, the most one reply of results holds; a reply of exactly
  10,000 rows is then marked cut off. A `limit` command in the query
  itself may ask for fewer.
- **Timeout and cancel.** `Ctrl-c` and the 10-minute timeout send
  StopQuery, which stops the query on the server. Logs Insights itself ends
  any query after 60 minutes.
- **The catalog is remembered** between runs. Press `R` on a log group to
  re-read it.

## See also

- [Grafana Loki](loki.md), [VictoriaLogs](victorialogs.md) and
  [Splunk](splunk.md).
- [Azure Monitor Logs](azure-monitor.md).
- [Amazon Athena](athena.md), which also signs in with AWS credentials.
