# Valkey

Valkey is the open-source key-value store that continues Redis under the
Linux Foundation. gridpnt speaks its protocol (RESP) itself, over TCP with
TLS, with the same client and the same read-only commands as
[Redis](redis.md).

| | |
|---|---|
| Connection type | `valkey` |
| Query language | Redis commands (reads only) |
| Default port | 6379 |
| Read-only on the server | No: Valkey has no read-only session, so sign in as an ACL user that may only read |
| Write mode | Not available: gridpnt only reads from Valkey |
| Wizard | `gridpnt config set`, then choose `valkey`; or `gridpnt config set NAME --type valkey --host HOST --user USER` |

## Quick start

```ini
[sessions]
type = valkey
host = valkey.example.com
user = reader
pin = session:*            ; optional key patterns to list
```

gridpnt never stores the password. Export it before you open the
connection:

```sh
export VALKEY_PASSWORD='your-password'
gridpnt sessions
```

A server that is not on this machine is reached over TLS. One without TLS
needs `sslmode = disable`.

## Sign-in methods

### Password and ACL users

The default (`auth = password`).

- The password comes from `VALKEY_PASSWORD`, else `REDISCLI_AUTH`.
- The user is `user`, else the `default` user. A named user is always
  signed in, with an empty password if none is set, so its commands never
  run with the default user's rights instead.
- gridpnt sends `HELLO 3` with the credentials and speaks RESP3.
- `password =` in `connections.ini` is refused, and so is a host written
  with `user:password@`. See [Credentials](../connections.md#credentials).

An ACL user such as
`ACL SETUSER reader on >your-password ~* +@read -@dangerous` keeps gridpnt
to reads on the server too. A database other than 0 also needs `SELECT`.

### No password

A server without a password or ACL users needs nothing: leave `user` out.

### Managed Valkey

The cloud logins on the [Redis page](redis.md#amazon-elasticache-and-memorydb)
work here too: `auth = elasticache` and `auth = memorydb` for Amazon
ElastiCache and MemoryDB (with `user`, `cache_name`, and `serverless` for
ElastiCache Serverless), and `auth = google` for Memorystore, set with
`ssl_ca`. A token is sent only over TLS. `auth = azure` is accepted too,
for hosts under Azure's Redis domains.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `valkey` | required |
| `host` | Host name or IP address, `host:port`, `[IPv6]:port`, or `rediss://host[:port][/database]`, which also turns TLS on | required |
| `port` | TCP port; wins over a port in `host` | 6379 |
| `database` | Database number | 0 |
| `user` | ACL user | `default` |
| `auth` | `password`, `elasticache`, `memorydb`, `google` or `azure` | `password` |
| `nodes` | A cluster's other nodes, `host[:port]` separated by commas or spaces, that redirects may reach with your credentials, as on the [Redis page](redis.md#cluster-nodes) | none |
| `cache_name`, `serverless`, `region`, `profile` | For an IAM token, as on the [Redis page](redis.md#settings) | none |
| `sslmode` | `require` (TLS everywhere, checked), `disable` (plain TCP) or `prefer` (the same as leaving it out); `verify-full` means `require` | TLS, except plain TCP when the host is this machine |
| `ssl_ca` | PEM file of CA certificates to trust instead of the system store; `sslrootcert` is the same setting, so set only one | the system store |
| `tls_server_name` | Name the server's certificate must carry, when it is not the host | `host` |
| `trust_server_certificate` | `on` skips the certificate check, for self-signed test servers only | `off` |
| `pin` | Comma-separated key patterns (`SCAN MATCH` patterns): the only keys listed | every key |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from Valkey | `off` |
| `allow` | The powers `gridpnt mcp` may grant AI agents ([privacy mode](../connections.md#privacy-mode)) | `none` |

The shared TLS rules are in [TLS](../connections.md#tls). gridpnt connects
straight to the server, so proxy variables such as `HTTPS_PROXY` do not
apply.

## What you can query

The catalog shows databases, then keys with their type and TTL, found
with `SCAN` over the pinned patterns, as on [Redis](redis.md).

A query is one read command on one line, written as for `valkey-cli`:

```text
ZRANGE leaderboard 0 9 REV WITHSCORES
```

```text
HSCAN session:9f2c 0 MATCH cart:* COUNT 100
```

The commands that run are those listed on the
[Redis page](redis.md#what-you-can-query). Commands from modules, such as
JSON or Bloom filters, run when the server has the module and its own
`COMMAND INFO` flags the command read-only. Writes, scripts, `SELECT`,
`INFO`, `KEYS` and administrative commands are refused. See
[Safety](../safety.md).

## In your editor

`gridpnt lsp` reads each line as one command, as on
[Redis](redis.md#in-your-editor): completion of the commands gridpnt
runs and of the cached keys, hover and signature help for each
command's arguments, and a quick fix that turns a refused `KEYS` into a
`SCAN`. See [Your editor](../editor.md#redis-commands).

## Notes

- **Limits, results and cancel** are as on [Redis](redis.md#notes):
  10,000 rows and 16 MiB per result, and `Ctrl-c` closes the socket.
- **Cluster.** In Valkey Cluster, commands follow `MOVED` and `ASK`
  redirects, and the catalog scans every primary, but only to the nodes
  the [Redis page](redis.md#cluster-nodes) describes.
- **No side effects.** gridpnt asks for `CLIENT NO-TOUCH ON`, so its reads
  leave keys' LRU and LFU data alone.
- **The catalog is remembered** between runs. Press `R` on a database to
  scan it again.

## See also

- [Redis](redis.md), with the full command list and the managed services'
  sign-in.
- [Dragonfly](dragonfly.md), [KeyDB](keydb.md), [Microsoft Garnet](garnet.md)
  and [Apache Kvrocks](kvrocks.md).
