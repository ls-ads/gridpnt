# Redis

Redis is the in-memory key-value store. gridpnt speaks its protocol (RESP)
itself, over TCP with TLS, and runs one read command at a time. It works
with standalone servers, Redis Cluster, Redis 8 and its modules, and the
managed Redis services of AWS, Google Cloud and Azure.

The same client opens [Valkey](valkey.md), [Dragonfly](dragonfly.md),
[Microsoft Garnet](garnet.md), [KeyDB](keydb.md),
[Apache Kvrocks](kvrocks.md) and [FalkorDB](falkordb.md).

| | |
|---|---|
| Connection type | `redis` |
| Query language | Redis commands (reads only) |
| Default port | 6379 |
| Read-only on the server | No: Redis has no read-only session, so sign in as an ACL user that may only read |
| Write mode | Not available: gridpnt only reads from Redis |
| Wizard | `gridpnt config set`, then choose `redis`; or `gridpnt config set NAME --type redis --host HOST --user USER` |

## Quick start

```ini
[cache]
type = redis
host = cache.example.com
user = reader              ; an ACL user; leave out for the default user
pin = user:*, order:*      ; optional key patterns to list
```

gridpnt never stores the password. Export it before you open the
connection:

```sh
export REDIS_PASSWORD='your-password'
gridpnt cache
```

A server that is not on this machine is reached over TLS. One without TLS
needs `sslmode = disable`.

## Sign-in methods

Without `auth`, gridpnt signs in with a password, or with none.
`auth` tells it to log in to a managed service with a cloud token instead.

### Password and ACL users

For `requirepass` and for ACL users. This is the default
(`auth = password`; `standard` means the same).

- The password comes from `REDIS_PASSWORD`, else `REDISCLI_AUTH`, the
  variable `redis-cli` reads.
- The user is `user`, else Redis's `default` user. A named user is always
  signed in, with an empty password if none is set, so its commands never
  run with the default user's rights instead.
- gridpnt sends `HELLO 3` with the credentials and speaks RESP3. A server
  without `HELLO` (Redis 5 and older) gets `AUTH` and RESP2.
- `password =` and `rediscli_auth =` in `connections.ini` are refused, and
  so is a host written with `user:password@`. See
  [Credentials](../connections.md#credentials).

Give gridpnt an ACL user that may only read, for example
`ACL SETUSER reader on >your-password ~* +@read -@dangerous`, or narrower
command and key rules. A database other than 0 also needs `SELECT`, and
module or vector-set reads need `COMMAND INFO` (`+command|info`), which
gridpnt asks first.

### No password

A server without `requirepass` or ACL users needs nothing: leave `user`
out and set no password.

### Amazon ElastiCache and MemoryDB

`auth = elasticache` (or `aws`) and `auth = memorydb` sign in to an
IAM-enabled user with an IAM token, which gridpnt makes itself (a SigV4
signed request for `connect`, valid 15 minutes) from your AWS credentials.

- `user` is the IAM-enabled user's name, and `cache_name` the replication
  group or cache (ElastiCache) or cluster (MemoryDB) the token is for.
  Both are required.
- `serverless = on` is for an ElastiCache Serverless cache.
- AWS credentials are read from environment variables, `~/.aws` or the AWS CLI, as
  on the [DynamoDB page](dynamodb.md#sign-in-methods); `region` and
  `profile` work as there.
- The token is sent only over TLS, and only to hosts under
  `amazonaws.com` (or `amazonaws.com.cn`).

```ini
[elasticache]
type = redis
host = master.my-group.abc123.euw1.cache.amazonaws.com
user = gridpnt-reader
auth = elasticache
cache_name = my-group
region = eu-west-1
```

The wizard asks for these when you answer its login question with
`elasticache` or `memorydb`: the user if you gave none, the cache, whether
it is serverless (ElastiCache only), the region and the profile. With
flags they are `--user`, `--cache-name`, `--serverless on`, `--region` and
`--profile`.

### Google Cloud Memorystore

`auth = google` (or `gcp`, `memorystore`) signs in with a Google access
token, from `GOOGLE_OAUTH_ACCESS_TOKEN`, else the file named by
`GOOGLE_APPLICATION_CREDENTIALS` or the Application Default Credentials
file, else `gcloud auth print-access-token`. The token is sent only over
TLS. Memorystore listens on private addresses, so gridpnt cannot check
the host's name: set `ssl_ca` to the instance's certificate authority, so
that only the real server is trusted.

```ini
[memorystore]
type = redis
host = 10.0.0.3
auth = google
ssl_ca = ~/memorystore-server-ca.pem
```

### Azure Managed Redis and Azure Cache for Redis

`auth = azure` (or `entra`) signs in with a Microsoft Entra ID token. Run
`az login` first; gridpnt runs

```sh
az account get-access-token --resource https://redis.azure.com
```

and sends the token as the password. `user` is required: the object ID of
the identity the token is for. The token is sent only over TLS, and only
to hosts under `redis.azure.net` or `redis.cache.windows.net`.

## Cluster nodes

Following a redirect, or scanning a primary, means signing in to that node
with your password or token. A server could name any host there, so
gridpnt goes only to:

- the configured `host`, on any port;
- a host listed in `nodes`, such as
  `nodes = node-1.example.com:6379, node-2.example.com, 10.0.0.12`
  (commas or spaces between them; a port is optional and, if given, must
  match);
- over TLS with the certificate check on, an IP address whose certificate
  verifies for the configured name (`tls_server_name`, else `host`), or a
  host whose certificate verifies for its own name when that is in the
  configured name's own domain.

The configured name's own domain is the part after its first dot, and
counts only when it has at least three labels and is not a provider's
shared domain: `host = cache.prod.example.com` admits
`node-3.prod.example.com`, but `host = cache.example.com` admits no other
name, and neither does `redis.co.uk`. The shared domains are those of the
clouds and hosts gridpnt knows: `amazonaws.com`, `amazonaws.com.cn`,
`api.aws`, `on.aws`, `azure.com`, `azure.net`, `azure.cn`, `windows.net`,
`chinacloudapi.cn`, `azuresynapse.net`, `azuredatabricks.net`,
`googleapis.com`, `snowflakecomputing.com`, `snowflakecomputing.cn`,
`datastax.com`, `clickhouse.cloud`, `turso.io`, `upstash.io`,
`redis-cloud.com`, `redislabs.com`, `aivencloud.com` and
`ondigitalocean.com`. Under one of those, where another customer's
certificate or the provider's wildcard would verify too, no certificate
vouches for a node: list the nodes in `nodes`.

These hold even for a host in `nodes`:

- an ElastiCache or MemoryDB token goes only to hosts under
  `amazonaws.com`, and an Azure token only under Azure's Redis domains;
- a Memorystore token reaches a node the configuration does not name only
  when `ssl_ca` names the instance's CA;
- when `host` is a public address, gridpnt never follows the cluster to a
  private one (loopback, 10/8, 172.16/12, 192.168/16, link-local,
  100.64/10, fc00::/7).

Any other node is refused in a message that names it, and nothing is sent
to it.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `redis` | required |
| `host` | Host name or IP address, `host:port`, `[IPv6]:port`, or `rediss://host[:port][/database]`, which also turns TLS on. `redis://` URLs are refused | required |
| `port` | TCP port; wins over a port in `host` | 6379 |
| `database` | Database number; wins over one in a `rediss://` URL | 0 |
| `user` | ACL user | `default` |
| `auth` | `password`, `elasticache`, `memorydb`, `google` or `azure` (see [Sign-in methods](#sign-in-methods)) | `password` |
| `nodes` | A cluster's other nodes, `host[:port]` separated by commas or spaces: redirects to them carry your credentials (see [Cluster nodes](#cluster-nodes)) | none |
| `cache_name` | ElastiCache cache or replication group, or MemoryDB cluster, an IAM token is for | none |
| `serverless` | `on` for an ElastiCache Serverless cache | `off` |
| `region` | AWS region for an IAM token | `AWS_REGION`, `AWS_DEFAULT_REGION`, else the profile's region |
| `profile` | AWS profile for an IAM token | `AWS_PROFILE`, `AWS_DEFAULT_PROFILE`, else `default` |
| `sslmode` | `require` (TLS everywhere, checked), `disable` (plain TCP) or `prefer` (the same as leaving it out); `verify-full` means `require`. A `rediss://` host cannot be `disable` | TLS, except plain TCP when the host is this machine |
| `ssl_ca` | PEM file of CA certificates to trust instead of the system store; `sslrootcert` is the same setting, so set only one | the system store |
| `tls_server_name` | Name the server's certificate must carry, when it is not the host | `host` |
| `trust_server_certificate` | `on` skips the certificate check, for self-signed test servers only | `off` |
| `pin` | Comma-separated key patterns (`SCAN MATCH` patterns such as `user:*`): the only keys listed | every key |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from Redis | `off` |
| `allow` | The powers `gridpnt mcp` may grant AI agents ([privacy mode](../connections.md#privacy-mode)) | `none` |

Plain TCP is used without `sslmode` only when the host's name is this
machine and the address it reaches is too. `~/` at the start of `ssl_ca`
is your home directory. The shared TLS rules are in
[TLS](../connections.md#tls). gridpnt connects straight to the server, so
proxy variables such as `HTTPS_PROXY` do not apply.

## What you can query

The catalog shows databases: the connection's own, and any other that
`INFO keyspace` reports with keys (when the user may not run it, only the
connection's own). Under a database are its keys, each with its type and
TTL, found with `SCAN` over the pinned patterns (or `*`). The list stops
at 10,000 keys, or after 100 `SCAN` calls (about 100,000 keys looked at),
and says when it is incomplete; narrow it with `pin`.
Selecting a key previews it with the command for its type (`GET`,
`HGETALL`, `LRANGE`, `SSCAN`, `ZRANGE`, `XRANGE` or `JSON.GET`).

A query is one command on one line, written as for `redis-cli`:

```text
HGETALL user:42
```

```text
SCAN 0 MATCH order:* COUNT 1000
```

```text
GET "first name"
```

Quote an argument that holds spaces, `;`, `|`, `#`, `(`, `)`, a backtick,
`/*`, `*/`, `//`, `--` or `&&`; inside double quotes, `\n`, `\t` and
`\xHH` escapes work. The commands that run:

| Kind | Commands |
|---|---|
| Keys and strings | `GET`, `MGET`, `STRLEN`, `GETRANGE`, `SUBSTR`, `GETBIT`, `BITCOUNT`, `BITPOS`, `BITFIELD_RO`, `LCS`, `EXISTS`, `TYPE`, `TTL`, `PTTL`, `EXPIRETIME`, `PEXPIRETIME`, `OBJECT` (`ENCODING`, `REFCOUNT`, `IDLETIME`, `FREQ`), `MEMORY USAGE`, `SORT_RO`, `SCAN`, `DBSIZE` |
| Hashes | `HGET`, `HMGET`, `HGETALL`, `HKEYS`, `HVALS`, `HLEN`, `HEXISTS`, `HSTRLEN`, `HRANDFIELD`, `HSCAN` |
| Lists | `LLEN`, `LINDEX`, `LRANGE`, `LPOS` |
| Sets | `SMEMBERS`, `SCARD`, `SISMEMBER`, `SMISMEMBER`, `SRANDMEMBER`, `SINTER`, `SUNION`, `SDIFF`, `SINTERCARD`, `SSCAN` |
| Sorted sets | `ZCARD`, `ZSCORE`, `ZMSCORE`, `ZCOUNT`, `ZLEXCOUNT`, `ZRANGE`, `ZRANGEBYSCORE`, `ZRANGEBYLEX`, `ZREVRANGE`, `ZREVRANGEBYSCORE`, `ZREVRANGEBYLEX`, `ZRANK`, `ZREVRANK`, `ZRANDMEMBER`, `ZINTER`, `ZUNION`, `ZDIFF`, `ZINTERCARD`, `ZSCAN` |
| Streams | `XLEN`, `XRANGE`, `XREVRANGE`, `XINFO STREAM`, `XINFO GROUPS`, `XINFO CONSUMERS` |
| Geo | `GEOPOS`, `GEOHASH`, `GEODIST`, `GEOSEARCH`, `GEORADIUS_RO`, `GEORADIUSBYMEMBER_RO` |
| Server | `PING`, `ECHO`, `TIME` |
| JSON | `JSON.GET`, `JSON.MGET`, `JSON.TYPE`, `JSON.STRLEN`, `JSON.ARRLEN`, `JSON.OBJKEYS`, `JSON.OBJLEN` |
| Query Engine | `FT.SEARCH`, `FT.AGGREGATE` (without `WITHCURSOR`), `FT.INFO`, `FT.EXPLAIN`, `FT.TAGVALS`, `FT.SYNDUMP`, `FT._LIST` |
| Time series | `TS.GET`, `TS.MGET`, `TS.RANGE`, `TS.REVRANGE`, `TS.MRANGE`, `TS.MREVRANGE`, `TS.INFO`, `TS.QUERYINDEX` |
| Probabilistic | `BF.EXISTS`, `BF.MEXISTS`, `BF.INFO`, `BF.CARD`, `CF.EXISTS`, `CF.MEXISTS`, `CF.COUNT`, `CF.INFO`, `CMS.QUERY`, `CMS.INFO`, `TOPK.QUERY`, `TOPK.LIST`, `TOPK.INFO`, `TDIGEST.QUANTILE`, `TDIGEST.CDF`, `TDIGEST.RANK`, `TDIGEST.REVRANK`, `TDIGEST.BYRANK`, `TDIGEST.BYREVRANK`, `TDIGEST.MIN`, `TDIGEST.MAX`, `TDIGEST.INFO`, `TDIGEST.TRIMMED_MEAN` |
| Vector sets | `VSIM`, `VCARD`, `VDIM`, `VEMB`, `VGETATTR`, `VINFO`, `VLINKS`, `VRANDMEMBER`, `VISMEMBER` |
| Graphs ([FalkorDB](falkordb.md)) | `GRAPH.RO_QUERY`, `GRAPH.LIST` |

Each command's arguments are checked against its reading options too. A
module or vector-set command runs only after the server's own
`COMMAND INFO` flags it read-only.

The read-only check refuses everything else: writes, scripts and
functions (`EVAL`, `FCALL`), transactions, blocking reads, `SELECT` (the
connection picks the database), administrative commands, `INFO` (it
exposes the server's configuration) and `KEYS` (use `SCAN`).
`FT.AGGREGATE ... WITHCURSOR` is refused, since its cursor stays on the
server. See [Safety](../safety.md).

## In your editor

`gridpnt lsp` reads each line as one command. Completion offers only the
commands in the table above, their options, and the cached keys, those
of the type the command reads first; hover and signature help explain
each argument. A command gridpnt runs, given arguments it does not take,
is marked where they go wrong, and a refused `KEYS` or `SORT` gets a
quick fix to `SCAN` or `SORT_RO`. See
[Your editor](../editor.md#redis-commands).

## Notes

- **Cost.** ElastiCache Serverless and Upstash Redis bill each command, so
  an agent needs the `spend` power and `confirm: true` for every command it
  sends (see [AI agents](../agents.md)). gridpnt knows them by their hosts
  (`*.serverless.<region>.cache.amazonaws.com`, `*.upstash.io`) or by
  `serverless = on`. Since either may sit behind another name, any host
  that is not plainly your own (this machine, a private address, a name
  with no dot or under `.local` or `.internal`) is gated the same way until
  you set `billed = off` on the connection (see
  [AI agents](../agents.md)). Listing the catalog, which sends `SCAN`,
  `TYPE` and `TTL`, is not confirmed: it is bounded instead, to 1,100
  commands for the whole listing, across every primary of a cluster: 100
  `SCAN` calls, and a `TYPE` and `TTL` for each of the first 500 keys
  found. Keys past those (up to 10,000) are listed as `type not asked`,
  and the list says it is incomplete. A refresh within 30 seconds reuses
  the last listing.
- **Limits.** A result keeps up to 10,000 rows (a preview 1,000) and
  16 MiB. A reply cut off there is not read to its end: the connection is
  closed and the next query opens a new one.
- **Results.** A single value is one `value` column, a list is `index` and
  `value`, a hash or map is `field` and `value`, and the `SCAN` family adds
  a `next_cursor` column to carry on from (an empty page shows its cursor
  beside a NULL key). Text that is not UTF-8 shows as `<blob N bytes>`;
  nested replies show as JSON.
- **Cancel.** `Ctrl-c` closes the socket, and the next query reconnects.
  A command the server is already running may still finish.
- **Redis Cluster.** A command follows `MOVED` and `ASK` redirects (up to
  five) to the node that holds the key, and the catalog scans every
  healthy primary, using its announced host name when it has one. See
  [Cluster nodes](#cluster-nodes) for which nodes get your credentials.
- **Redis Sentinel** is not supported: gridpnt does not ask Sentinel for
  the primary, so point `host` at a server. (`type = sentinel` is
  Microsoft Sentinel, on the [Azure Monitor](azure-monitor.md) page.)
- **No side effects.** gridpnt names its connection `gridpnt`
  (`CLIENT SETNAME`) and asks for `CLIENT NO-TOUCH ON`, so its reads leave
  keys' LRU and LFU data alone where the server and ACL allow it.
- **Database.** Typed commands run in the connection's `database`;
  previews from the catalog run in the database they were picked from.
- **The catalog is remembered** between runs. Press `R` on a database to
  scan it again.

## See also

- Servers that speak Redis's protocol, with pages of their own:
  [Valkey](valkey.md), [Dragonfly](dragonfly.md),
  [Microsoft Garnet](garnet.md), [KeyDB](keydb.md),
  [Apache Kvrocks](kvrocks.md) and [FalkorDB](falkordb.md).
- [etcd](etcd.md), another key-value store.
