# etcd

etcd is the distributed key-value store that keeps Kubernetes' state,
among much else. gridpnt reads key ranges through its v3 JSON gateway
over HTTP or HTTPS, and makes no other call.

| | |
|---|---|
| Connection type | `etcd` |
| Query language | JSON query: one key, or a key prefix |
| Default port | 2379 |
| Read-only on the server | Yes: gridpnt calls only the range read (and sign-in), which cannot write |
| Write mode | Not available: gridpnt only reads from etcd |
| Wizard | `gridpnt config add`, then choose `etcd`; or `gridpnt config add NAME --type etcd --host URL --user USER` |

## Quick start

```ini
[keys]
type = etcd
host = https://etcd.example.com:2379
user = reader            ; optional
pin = /app/              ; prefixes to list
```

gridpnt never stores the password. Export it before you open the
connection:

```sh
export ETCD_PASSWORD='your-password'
gridpnt keys
```

## Sign-in methods

### Password

With `user` set, gridpnt signs in at the gateway's `/v3/auth/authenticate`
with the password from `ETCD_PASSWORD`, which is then required. The token
it gets back goes with every later request, and gridpnt signs in again
when etcd says the token has expired.

A user whose only role holds `read` on the keys it needs keeps gridpnt to
those keys on the server as well:

```sh
etcdctl user add gridpnt
etcdctl role add reader
etcdctl role grant-permission reader --prefix=true read /app/
etcdctl user grant-role gridpnt reader
```

Such a user may not list every key, so set `pin` to the prefixes it may
read.

### No authentication

A cluster without authentication needs none: leave `user` out.

Client certificates are not supported: a cluster that requires them
(`--client-cert-auth`) cannot be read. `password =` and `token =` in
`connections.ini` are refused. See
[Credentials](../connections.md#credentials).

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `etcd` | required |
| `host` | A host name (port 2379 added), or an `http://` or `https://` URL | required |
| `port` | TCP port | 2379; an `https://` URL without a port uses 443 |
| `user` | User to sign in as, with `ETCD_PASSWORD` | none |
| `sslmode` | `require` (also `verify-full`), `prefer` or `disable` for a host name | HTTPS, or plain HTTP to this machine |
| `trust_server_certificate` | `on` skips the certificate check, for test clusters only | `off` |
| `pin` | Comma-separated key prefixes, such as `/app/, /config/`: the only ones listed | the prefixes found among the keys |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from etcd | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store, so
a cluster's own certificate authority must be added there (`ssl_ca` is
not read for etcd). See [TLS](../connections.md#tls) and
[Proxies](../connections.md#proxies).

## What you can query

The catalog shows the top-level key prefixes, such as `/registry/` for
`/registry/pods/web`, found by reading key names only (a key with no `/`
after its first character is listed as itself), or the pinned prefixes.
Under each are the columns of its rows. The catalog lists up to 1,000
prefixes.

A query is one JSON object:

```json
{"prefix": "/app/", "limit": 100}
```

```json
{"key": "/app/config/name", "revision": 42}
```

- `key` reads one key; `prefix` reads every key that starts with it (`""`
  for every key). Name exactly one of the two.
- `limit` is the most keys to return (0 leaves only gridpnt's row cap).
- `revision` reads the store as it was at that revision.
- `keys_only` (`true` or `false`) leaves the values out.

Nothing else can be named: no put, delete, transaction, lease or watch.
Unknown or repeated keys, wrong types and text after the object are
refused. See [Safety](../safety.md).

## Notes

- **Rows.** Each key is a row: `key`, `value`, `create_revision`,
  `mod_revision`, `version` and `lease` (empty without one). A key or value
  that is not UTF-8 text shows by its size.
- **Limits.** A read asks for one key past the row cap (10,000 rows, a
  preview 1,000), lowering but never raising its own `limit`, and reads
  the reply as it arrives.
- **Cancel.** `Ctrl-c` stops gridpnt waiting at once; the request itself
  goes on until etcd answers or the timeout closes its connection. A range
  read is one short request on the server.
- **Versions.** etcd 3.4 and later serve the JSON gateway at `/v3/`.
- **The catalog is remembered** between runs. Press `R` to re-read it.

## See also

- [Redis](redis.md), whose keys the catalog lists the same way.
