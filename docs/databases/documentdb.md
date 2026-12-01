# Amazon DocumentDB

Amazon DocumentDB is AWS's managed document database, compatible with
MongoDB. gridpnt reaches it with its own MongoDB client, over TLS unless
you turn TLS off, and you query it as you query
[MongoDB](mongodb.md).

| | |
|---|---|
| Connection type | `documentdb` (also `docdb`) |
| Query language | MQL, as on MongoDB |
| Default port | 27017 |
| Read-only on the server | No: sign in as a user with only the `read` role, or connect to the cluster's reader endpoint |
| Write mode | Not available: gridpnt only reads from DocumentDB |
| Wizard | `gridpnt config add`, then choose `documentdb`; or `gridpnt config add NAME --type documentdb --host HOST --user USER --ssl-ca FILE` |

## Quick start

```ini
[docdb]
type = documentdb
host = docs.cluster-ro-abc123.eu-west-1.docdb.amazonaws.com
user = reader
ssl_ca = ~/global-bundle.pem
database = shop
```

DocumentDB's certificates come from Amazon's own certificate authorities.
Download Amazon's certificate bundle (`global-bundle.pem`) and name it in
`ssl_ca`, or add it to your operating system's trust store.

gridpnt never stores the password. Export it before you open the
connection:

```sh
export MONGODB_PASSWORD='your-password'
gridpnt docdb
```

## Sign-in methods

### Password

DocumentDB users sign in with a password. Set `user`, and gridpnt reads
the password from `MONGODB_PASSWORD`, which is then required. It signs in
with SCRAM-SHA-256 when the cluster offers it for that user, else with
SCRAM-SHA-1, and never sends the password itself. The user is looked up
in `auth_source`, `admin` unless you set it.

IAM authentication is not supported: create a password user for gridpnt.
`password =` and other secrets in `connections.ini` are refused. See
[Credentials](../connections.md#credentials).

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `documentdb` or `docdb` | required |
| `host` | The cluster, reader or instance endpoint, or a comma-separated list of `host:port` seeds | required |
| `port` | Port for hosts in `host` that name none | 27017 |
| `user` | User to sign in as, with `MONGODB_PASSWORD` | none: no sign-in |
| `auth_source` | Database the user is defined in | `admin` |
| `database` | Database for a shell call, or for a command document without `"$db"` | `test` |
| `replica_set` | Replica set name; a seed that belongs to another set is skipped | none |
| `sslmode` | `require` (TLS, checked; `verify-full` means the same), `prefer` (TLS except to this machine) or `disable` (plain TCP) | `require`, on this machine too |
| `ssl_ca` | PEM file of CA certificates to trust instead of the system store, such as `global-bundle.pem`; `sslrootcert` is the same setting, so set only one | the system store |
| `tls_server_name` | Name the server's certificate must carry, such as the cluster endpoint when you connect through an SSH tunnel to `localhost` | each host |
| `trust_server_certificate` | `on` skips the certificate check, for tests only | `off` |
| `pin` | Comma-separated databases or `database.collection` names: the only ones listed | every database except `admin`, `local` and `config` |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from DocumentDB | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

`~/` at the start of `ssl_ca` is your home directory. The shared TLS rules
are in [TLS](../connections.md#tls). gridpnt connects straight to the
cluster, so proxy variables such as `HTTPS_PROXY` do not apply.

A cluster in a VPC is often reached through an SSH tunnel. Forward a local
port to the cluster, then connect to it by its own name:

```ini
[docdb_tunnel]
type = documentdb
host = localhost:27017
tls_server_name = docs.cluster-abc123.eu-west-1.docdb.amazonaws.com
ssl_ca = ~/global-bundle.pem
user = reader
```

## What you can query

The same as on [MongoDB](mongodb.md#what-you-can-query): databases,
collections and fields sampled from up to 100 documents, queried with
shell reads such as

```js
db.orders.find({status: "shipped"}, {customer: 1, total: 1}).sort({total: -1}).limit(20)
```

or command documents such as

```json
{"aggregate": "orders", "pipeline": [{"$match": {"status": "shipped"}}], "$db": "shop"}
```

The read-only check is MongoDB's: only reading commands and pipeline
stages run, and JavaScript, `$out` and `$merge` are refused. See
[Safety](../safety.md).

DocumentDB supports most of MongoDB's reading commands and operators, but
not all; one it lacks fails with DocumentDB's own error.

## Notes

- **Limits, cancel and values** are as on [MongoDB](mongodb.md#notes):
  10,000 rows and 16 MiB per result, `maxTimeMS` on every command, and
  `Ctrl-c` closes the connection.
- **Reader endpoint.** Reads ask for `secondaryPreferred`. The cluster's
  reader endpoint (`cluster-ro-`) sends them to replicas, which cannot
  write.
- **The catalog is remembered** between runs. Press `R` on a database or
  collection to re-read it.

## See also

- [MongoDB](mongodb.md), whose client and query language this page shares.
- [FerretDB](ferretdb.md), another MongoDB-compatible database.
