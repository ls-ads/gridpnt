# FerretDB

FerretDB is an open-source database that speaks MongoDB's protocol and
keeps its data in PostgreSQL. gridpnt reaches it with its own MongoDB
client, and you query it as you query [MongoDB](mongodb.md).

| | |
|---|---|
| Connection type | `ferretdb` |
| Query language | MQL, as on MongoDB |
| Default port | 27017 |
| Read-only on the server | No: sign in as a user that may only read |
| Write mode | Not available: gridpnt only reads from FerretDB |
| Wizard | `gridpnt config add`, then choose `ferretdb`; or `gridpnt config add NAME --type ferretdb --host HOST --user USER` |

## Quick start

```ini
[ferret]
type = ferretdb
host = localhost
user = reader
database = shop
```

```sh
export MONGODB_PASSWORD='your-password'
gridpnt ferret
```

A server on this machine is reached over plain TCP; any other uses TLS
unless you set `sslmode = disable`.

## Sign-in methods

### Password

Set `user`, and gridpnt reads the password from `MONGODB_PASSWORD`, which
is then required. It signs in with SCRAM-SHA-256 when FerretDB offers it
for that user, else with SCRAM-SHA-1, and never sends the password
itself. The user is looked up in `auth_source`, `admin` unless you set it.
Other mechanisms, such as `PLAIN`, are not supported.

### No authentication

A FerretDB with authentication turned off needs no sign-in: leave `user`
out.

`password =` and other secrets in `connections.ini` are refused. See
[Credentials](../connections.md#credentials).

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `ferretdb` | required |
| `host` | One host, or a comma-separated seed list of `host` or `host:port` | required |
| `port` | Port for hosts in `host` that name none | 27017 |
| `user` | User to sign in as, with `MONGODB_PASSWORD` | none: no sign-in |
| `auth_source` | Database the user is defined in | `admin` |
| `database` | Database for a shell call, or for a command document without `"$db"` | `test` |
| `replica_set` | Replica set name; a seed that belongs to another set is skipped | none |
| `sslmode` | `require` (TLS everywhere, checked), `disable` (plain TCP) or `prefer` (the same as leaving it out); `verify-full` means `require` | TLS, except plain TCP to this machine |
| `ssl_ca` | PEM file of CA certificates to trust instead of the system store; `sslrootcert` is the same setting, so set only one | the system store |
| `tls_server_name` | Name the server's certificate must carry, when it is not the host | each host |
| `trust_server_certificate` | `on` skips the certificate check, for self-signed test servers only | `off` |
| `pin` | Comma-separated databases or `database.collection` names: the only ones listed | every database except `admin`, `local` and `config` |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from FerretDB | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

The shared TLS rules are in [TLS](../connections.md#tls). gridpnt connects
straight to the server, so proxy variables such as `HTTPS_PROXY` do not
apply.

## What you can query

The same as on [MongoDB](mongodb.md#what-you-can-query): databases, then
collections, then fields sampled from up to 100 documents, queried with
shell reads such as

```js
db.people.find({city: "Lisbon"}, {name: 1, age: 1}).sort({age: -1}).limit(20)
```

or command documents such as
`{"count": "people", "query": {"city": "Lisbon"}, "$db": "shop"}`.
The read-only check is MongoDB's: only reading commands and pipeline
stages run, and JavaScript, `$out` and `$merge` are refused. See
[Safety](../safety.md).

FerretDB supports fewer commands and operators than MongoDB; one it lacks
fails with FerretDB's own error.

## Notes

- **Databases.** FerretDB does not know `listDatabases`'s
  `authorizedDatabases` option. gridpnt then lists databases without it,
  and FerretDB shows the ones the user may see.
- **Limits, cancel and values** are as on [MongoDB](mongodb.md#notes):
  10,000 rows and 16 MiB per result, `maxTimeMS` on every command, and
  `Ctrl-c` closes the connection.
- **The catalog is remembered** between runs. Press `R` on a database or
  collection to re-read it.

## See also

- [MongoDB](mongodb.md), whose client and query language this page shares.
- [Amazon DocumentDB](documentdb.md), and [PostgreSQL](postgresql.md),
  where FerretDB keeps its data.
