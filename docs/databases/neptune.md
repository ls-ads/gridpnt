# Amazon Neptune

Amazon Neptune is AWS's managed graph database. gridpnt queries property
graphs with openCypher over HTTPS (`type = neptune`), signing each request
with AWS Signature Version 4 unless you say the cluster has no IAM
authentication. With `type = neptune-sparql`, it sends SPARQL to the same
cluster's RDF endpoint instead, signed the same way. See
[Sign-in methods](#sign-in-methods).

| | |
|---|---|
| Connection type | `neptune` (openCypher); `neptune-sparql` (SPARQL) |
| Query language | openCypher; SPARQL with `neptune-sparql` |
| Default port | 8182 |
| Read-only on the server | No: use an IAM policy that allows only `neptune-db:ReadDataViaQuery`, or the cluster's reader endpoint. SPARQL connections only ever send queries, never updates |
| Write mode | Not available: gridpnt only reads from Neptune |
| Wizard | `gridpnt config add`, then choose `neptune`; or `gridpnt config add NAME --type neptune --host ENDPOINT --region REGION`. For SPARQL, choose `neptune-sparql`, or `gridpnt config add NAME --type neptune-sparql --host ENDPOINT --region REGION` |

## Quick start

```ini
[neptune]
type = neptune
host = db.cluster-ro-abc.us-east-1.neptune.amazonaws.com   ; the reader endpoint
region = us-east-1
```

gridpnt uses the AWS credentials you already have. With IAM Identity
Center (SSO), sign in first:

```sh
aws sso login
gridpnt neptune
```

For SPARQL on the same cluster:

```ini
[neptune_rdf]
type = neptune-sparql
host = db.cluster-ro-abc.us-east-1.neptune.amazonaws.com   ; https://...:8182/sparql
region = us-east-1
```

## Sign-in methods

Both types sign every request with AWS Signature Version 4 for the
`neptune-db` service, which is Neptune's IAM database authentication,
unless you set `auth = none`. They take different `auth` values, and send
different things without IAM:

| | `type = neptune` (openCypher) | `type = neptune-sparql` (SPARQL) |
|---|---|---|
| IAM signing | On unless `auth = none` | On unless `auth = none` (or `basic` or `token`) |
| `auth` values | `iam` (the default) or `none`; anything else, `aws` included, is refused | `iam` (the default) or `aws` sign; `none`, `basic` and `token` do not; anything else is refused |
| Without IAM | Sends no credentials | Sends `SPARQL_TOKEN`, or `user` with `SPARQL_PASSWORD`, when set |

### IAM signing

On an openCypher connection, gridpnt signs the queries, the graph-summary
read behind the catalog, and the status calls that cancel makes. On a
SPARQL connection, it signs each query and sends no `SPARQL_TOKEN` or
password. When the credentials carry a session token, it goes with each
request.

gridpnt signs only for Neptune's own endpoints: an `https://` host whose
name ends in `.neptune.amazonaws.com` (or `.neptune.amazonaws.com.cn` in
China), or a test server on this machine. For any other host, such as a
proxy or a name of your own in front of the cluster, the connection does
not open (`refusing to sign requests for HOST`), and the error suggests
`auth = none` for a server without IAM. The host is checked when you open
the connection, before any AWS credential is read. `gridpnt config check`
reads only the file, so it does not report this.

If no AWS credentials can be found, the connection does not open either,
and the error suggests `auth = none` for a cluster without IAM
authentication.

A `type = sparql` connection with `auth = iam` (or `aws`) signs by the same
rules, so it too signs only for Neptune's own endpoints.

### AWS credentials and region

When either type signs, gridpnt finds AWS credentials in this order:

- When the connection names no `profile`, `AWS_ACCESS_KEY_ID` and
  `AWS_SECRET_ACCESS_KEY` (with `AWS_SESSION_TOKEN` for temporary keys).
- Otherwise the keys of the profile in `~/.aws/credentials` (or
  `AWS_SHARED_CREDENTIALS_FILE`): `profile` on the connection, else
  `AWS_PROFILE` or `AWS_DEFAULT_PROFILE`, else `default`.
- When that profile has no keys, the AWS CLI's
  `aws configure export-credentials`, which covers IAM Identity Center
  (SSO), assumed roles, web identity and `credential_process`. For SSO,
  run `aws sso login` first.

The region is `region` on the connection, else `AWS_REGION` or
`AWS_DEFAULT_REGION`, else the profile's `region` in `~/.aws/config` (or
`AWS_CONFIG_FILE`).

An IAM policy that allows only `neptune-db:ReadDataViaQuery` keeps
gridpnt read-only on the server. On an openCypher connection, the catalog
also reads the graph summary (`neptune-db:GetGraphSummary`), and cancel
uses the query status API (`neptune-db:GetQueryStatus` and
`neptune-db:CancelQuery`); without them, the catalog samples the graph
instead and cancel only stops waiting.

### Without IAM authentication

A cluster without IAM database authentication takes unsigned requests.

- `type = neptune`: set `auth = none`. No credentials of any kind are
  sent.
- `type = neptune-sparql`: set `auth = none` (`basic` and `token` do the
  same). The connection then acts as any [SPARQL endpoint](sparql.md)
  does: it sends `SPARQL_TOKEN` as a bearer token, or `user` with
  `SPARQL_PASSWORD` over HTTP Basic, when they are set, and nothing
  otherwise. Neptune itself does not use them.

Both types refuse the same credential settings in `connections.ini`:
`aws_access_key_id`, `access_key_id`, `aws_secret_access_key`,
`secret_access_key`, `aws_session_token`, `session_token`, `bearer`,
`password` and `token`. See [Credentials](../connections.md#credentials).

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `neptune` or `neptune-sparql` | required |
| `host` | The cluster, reader or instance endpoint, to which port 8182 is added; or an `https://` URL, which keeps its own port (443 if it names none). `neptune-sparql` adds the `/sparql` path. With IAM, an HTTPS host under `neptune.amazonaws.com` | required |
| `endpoint` | `neptune-sparql` only: the full query URL, instead of `host` | none |
| `port` | TCP port | 8182 |
| `auth` | `neptune`: `iam` or `none`. `neptune-sparql`: `iam` (also `aws`) signs; `none`, `basic` and `token` do not. See [Sign-in methods](#sign-in-methods) | `iam` (signed), for both types |
| `region` | AWS region, used when signing | `AWS_REGION`, `AWS_DEFAULT_REGION`, else the profile's region |
| `profile` | AWS profile in `~/.aws`, used when signing | `AWS_PROFILE`, `AWS_DEFAULT_PROFILE`, else `default` |
| `user` | `neptune-sparql` without IAM only: user for HTTP Basic, with `SPARQL_PASSWORD` | none |
| `sslmode` | `require` (also `verify-full`), `prefer` or `disable` for a host name | HTTPS, or plain HTTP to this machine |
| `trust_server_certificate` | `on` skips the certificate check, for tests only | `off` |
| `pin` | `neptune`: comma-separated labels and relationship types. `neptune-sparql`: class IRIs. The only ones listed | everything |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from Neptune | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store; see
[TLS](../connections.md#tls) and [Proxies](../connections.md#proxies).

## What you can query

### openCypher

The catalog has two groups, "Node labels" and "Relationship types". They
come from Neptune's graph summary when the cluster keeps statistics, else
from a sample of 10,000 elements. Under each label or type are its
properties and their types, from a sample of 100.

```cypher
MATCH (a:Airport {code: 'LHR'})-[r:ROUTE]->(b:Airport)
RETURN b.code AS destination, r.dist AS distance
ORDER BY distance DESC
LIMIT 20
```

The read-only check is the [Neo4j](neo4j.md#what-you-can-query) one:
a statement starts with a reading clause, and words that change data
(`CREATE`, `MERGE`, `SET`, `DELETE` and the like) are refused anywhere, as
are procedures outside a short list. See [Safety](../safety.md).

### SPARQL

The catalog lists the classes the graph's subjects have and, under each,
the predicates its instances use.

```sparql
PREFIX foaf: <http://xmlns.com/foaf/0.1/>
SELECT ?name ?mbox
WHERE { ?person a foaf:Person ; foaf:name ?name ; foaf:mbox ?mbox }
LIMIT 20
```

A query is one `SELECT`, `ASK`, `CONSTRUCT` or `DESCRIBE`, sent as a
query, never as an update. The read-only check refuses SPARQL Update's
words (`INSERT`, `DELETE`, `LOAD`, `CLEAR`, `CREATE`, `DROP` and the
like), `SERVICE` (which would make Neptune query another host) and a
second operation after `;`.

## In your editor

`gridpnt lsp` reads a `neptune` connection's openCypher with its
[Cypher](../editor.md#cypher) engine, which completes and checks the
labels, relationship types and properties of the catalog above. It
reads a `neptune-sparql` connection's queries with its
[SPARQL](../editor.md#sparql) engine, which offers the classes and
predicates above, written with the query's prefixes.

## Notes

- **Timeout.** Each openCypher query starts with Neptune's
  `USING QUERY:TIMEOUTMILLISECONDS` hint, so Neptune stops it at
  gridpnt's time limit.
- **Cancel.** `Ctrl-c` finds the query in `/openCypher/status` and cancels
  it, when exactly one running query has its text; otherwise the timeout
  hint stops it.
- **Limits.** Results are read as they arrive, and reading stops one row
  past the row cap (10,000 rows, a preview 1,000). A SPARQL query without
  a `LIMIT` gets one just past the cap.
- **Values.** openCypher nodes, relationships and maps show as JSON.
  SPARQL values are typed by their XSD datatype, and `CONSTRUCT` and
  `DESCRIBE` answers become `subject`, `predicate` and `object` rows.
- **The catalog is remembered** between runs. Press `R` on a group or
  label to re-read it.

## See also

- [SPARQL endpoints](sparql.md), where `neptune-sparql` is one of the
  presets, with the SPARQL check in full.
- [Neo4j](neo4j.md), queried with Cypher.
- [FalkorDB](falkordb.md) and [ArangoDB](arangodb.md), other graph
  databases.
