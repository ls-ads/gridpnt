# Apache Kvrocks

Apache Kvrocks is a distributed key-value store that keeps its data on
disk in RocksDB and speaks Redis's protocol. gridpnt reaches it with its
own Redis client, over TCP with TLS, and runs the same read-only commands
as on [Redis](redis.md).

| | |
|---|---|
| Connection type | `kvrocks` |
| Query language | Redis commands (reads only) |
| Default port | 6666 |
| Read-only on the server | No: Kvrocks has no read-only session or read-only users, so gridpnt's own check is the guard; a replica, which refuses writes, is the safest server to read from |
| Write mode | Not available: gridpnt only reads from Kvrocks |
| Wizard | `gridpnt config set`, then choose `kvrocks`; or `gridpnt config set NAME --type kvrocks --host HOST` |

## Quick start

```ini
[kv]
type = kvrocks
host = kvrocks.example.com       ; port 6666
```

```sh
export REDIS_PASSWORD='your-password'
gridpnt kv
```

A server on this machine is reached over plain TCP, any other over TLS. A
remote server without TLS needs `sslmode = disable`.

## Sign-in methods

### Password

The password comes from `REDIS_PASSWORD`, else `REDISCLI_AUTH`, and is
sent with `HELLO 3` or, when the server does not know `HELLO`, with
`AUTH`. With `user` set, gridpnt signs in as that user. Details are on the
[Redis page](redis.md#password-and-acl-users).

### No password

A server without `requirepass` needs nothing: set no password and leave
`user` out.

`password =` in `connections.ini` is refused, and so is a host written
with `user:password@`. See [Credentials](../connections.md#credentials).

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `kvrocks` | required |
| `host` | Host name or IP address, `host:port`, `[IPv6]:port`, or `rediss://host[:port][/database]`, which also turns TLS on | required |
| `port` | TCP port; wins over a port in `host` | 6666 |
| `database` | Database number | 0 |
| `user` | User to sign in as | `default` |
| `sslmode` | `require` (TLS everywhere, checked), `disable` (plain TCP) or `prefer` (the same as leaving it out); `verify-full` means `require` | TLS, except plain TCP when the host is this machine |
| `ssl_ca` | PEM file of CA certificates to trust instead of the system store; `sslrootcert` is the same setting | the system store |
| `tls_server_name` | Name the server's certificate must carry, when it is not the host | `host` |
| `trust_server_certificate` | `on` skips the certificate check, for self-signed test servers only | `off` |
| `pin` | Comma-separated key patterns (`SCAN MATCH` patterns): the only keys listed | every key |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from Kvrocks | `off` |
| `allow` | The powers `gridpnt mcp` may grant AI agents ([privacy mode](../connections.md#privacy-mode)) | `none` |

`auth`, `cache_name`, `serverless`, `region` and `profile` are read too,
for the managed Redis services' logins on the
[Redis page](redis.md#sign-in-methods), and `nodes`, for a cluster's
[other nodes](redis.md#cluster-nodes). The shared TLS rules are in
[TLS](../connections.md#tls).

## What you can query

The catalog shows databases, then keys with their type and TTL, found
with `SCAN` over the pinned patterns, as on [Redis](redis.md).

A query is one read command on one line:

```text
ZRANGE ranking 0 19 REV WITHSCORES
```

The commands that run are those listed on the
[Redis page](redis.md#what-you-can-query), where Kvrocks implements them;
writes, scripts, `SELECT`, `INFO`, `KEYS` and administrative commands are
refused. See [Safety](../safety.md).

## In your editor

`gridpnt lsp` reads each line as one command, as on
[Redis](redis.md#in-your-editor): completion of the commands gridpnt
runs and of the cached keys, hover and signature help for each
command's arguments, and a quick fix that turns a refused `KEYS` into a
`SCAN`. See [Your editor](../editor.md#redis-commands).

## Notes

- **Limits, results and cancel** are as on [Redis](redis.md#notes):
  10,000 rows and 16 MiB per result, and `Ctrl-c` closes the socket.
- **The catalog is remembered** between runs. Press `R` on a database to
  scan it again.

## See also

- [Redis](redis.md) and [Valkey](valkey.md).
