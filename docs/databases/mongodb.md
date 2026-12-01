# MongoDB

MongoDB is the document database. gridpnt speaks its wire protocol
(OP_MSG) itself, over TCP with TLS, so there is no driver to install. You
query it with MongoDB shell reads or with command documents.

The same client opens [FerretDB](ferretdb.md) and
[Amazon DocumentDB](documentdb.md), which have connection types of their
own, and MongoDB Atlas when you list the cluster's hosts.

| | |
|---|---|
| Connection type | `mongodb` |
| Query language | MQL: shell reads such as `db.people.find(...)`, or command documents in Extended JSON |
| Default port | 27017 |
| Read-only on the server | No: MongoDB has no read-only session, so sign in as a user with only the `read` role |
| Write mode | Not available: gridpnt only reads from MongoDB |
| Wizard | `gridpnt config add`, then choose `mongodb`; or `gridpnt config add NAME --type mongodb --host HOST --user USER` |

## Quick start

```ini
[documents]
type = mongodb
host = mongo-a.example.com:27017, mongo-b.example.com:27017
replica_set = rs0          ; optional
user = reader
auth_source = admin        ; where the user is defined
database = shop            ; for queries that name no database
```

gridpnt never stores the password. Export it before you open the
connection:

```sh
export MONGODB_PASSWORD='your-password'
gridpnt documents
```

A server without access control needs neither: leave `user` out.

## Sign-in methods

### Password

For a user created with `db.createUser()`. Set `user`, and gridpnt reads
the password from `MONGODB_PASSWORD`, which is then required.

- gridpnt signs in with SCRAM-SHA-256 when the server offers it for that
  user, else with SCRAM-SHA-1. Neither sends the password, and gridpnt
  checks the server's proof in return.
- The user is looked up in the `auth_source` database, `admin` unless you
  set it.
- `password =` and other secrets in `connections.ini` are refused, and so
  is a host written with `user:password@`. See
  [Credentials](../connections.md#credentials).

### No access control

A server started without authentication needs no sign-in. Leave `user`
out and gridpnt sends no credentials.

Other mechanisms are not supported: X.509 client certificates, LDAP,
Kerberos, AWS IAM (`MONGODB-AWS`) and OIDC. For a cluster that offers
them, create a password user for gridpnt.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `mongodb` | required |
| `host` | One host, or a comma-separated seed list of `host` or `host:port` (IPv6 as `[::1]:27017`). Not a `mongodb://` URL: `mongodb+srv://` is refused, since gridpnt does no SRV lookup | required |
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
| `write` | `on` is refused: gridpnt only reads from MongoDB | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

`~/` at the start of `ssl_ca` is your home directory. The shared TLS rules
are in [TLS](../connections.md#tls). gridpnt connects straight to the
server, so proxy variables such as `HTTPS_PROXY` do not apply.

## What you can query

The catalog shows the databases the user may see, then their collections
and views, then fields with their BSON types, sampled from up to 100
documents (`$sample`) when you open a collection. `admin`, `local` and
`config` are hidden unless pinned, and `pin` narrows the list further.

A query is one shell read or one command document. Shell reads run in
`database`:

```js
db.people.find({age: {$gte: 18}}, {name: 1, age: 1}).sort({age: -1}).limit(20)
```

```js
db.orders.aggregate([
  {$match: {status: "shipped"}},
  {$group: {_id: "$customer", total: {$sum: "$amount"}}},
  {$sort: {total: -1}}
])
```

A command document names its database in `"$db"`:

```json
{"find": "people", "filter": {"age": {"$gte": 18}}, "sort": {"age": -1}, "limit": 20, "$db": "shop"}
```

The shell reads are `find` (with `.sort()`, `.limit()`, `.skip()` and
`.projection()`), `aggregate`, `countDocuments`, `distinct` and
`db.getCollectionNames()`. The commands are `find`, `aggregate`, `count`,
`distinct`, `listCollections`, `listIndexes`, `dbStats` and `collStats`,
each with only its reading options. Values may be written as
`ObjectId(...)`, `ISODate(...)`, `new Date(...)`, `NumberLong(...)`,
`NumberInt(...)`, `NumberDecimal(...)`, `UUID(...)`, `Timestamp(...)`,
`/regex/i` or their Extended JSON forms (`{"$oid": ...}` and so on).

Everything is read as data, never run as JavaScript. The read-only check
refuses any other command, any pipeline stage outside the reading ones
(`$out` and `$merge` included), JavaScript (`$where`, `$function`,
`$accumulator`, code values), internal operators, cursor options (gridpnt
sets its own), comments and text after the command. See
[Safety](../safety.md).

## In your editor

In `gridpnt lsp`, shell reads and command documents both get what
[Your editor](../editor.md#the-json-languages) lists for every JSON
language. Completion offers only what the read-only check accepts: the
shell reads, modifiers and commands above, each command's options, the
stages that only read, operators, constructors, `$field` paths from the
catalog and from fields that earlier stages made, and the `$$` variables
in scope. `$lookup`'s `foreignField` offers the cached fields of the
collection its `from` names (and so do `$graphLookup`'s
`connectFromField` and `connectToField`), and `$db` the databases in the
catalog. Signature help and inlay hints name the parameters of shell
methods and constructors, such as `find(filter?, projection?)`.

The names an aggregation makes have definitions, references, highlights
and rename:

- variables, used as `$$name`: `$let`'s `vars`, the `as` of `$map` and
  `$filter`, `$lookup`'s `let`, seen in its `pipeline`, and a command
  document's `let`, seen throughout it;
- fields, used by the stages after the one that makes them: `$lookup`'s
  and `$graphLookup`'s `as`, `$unwind`'s `includeArrayIndex`, `$count`,
  what `$group`, `$addFields`, `$set`, `$bucket`, `$bucketAuto`,
  `$setWindowFields` and `$facet` output, and `$project`'s computed
  fields. A `$lookup` or `$unionWith` pipeline reads another collection,
  so it does not see the fields made before it; a `$facet` pipeline
  does.

A new name must be one MongoDB takes: a variable starts with a lower-case
letter, and a field neither starts with `$` nor holds a `.`. A collection
a statement names, including a `$lookup`'s `from`, is marked missing
(`catalog`) only when the cache lists the collections of the database
`$db` names or, without `$db`, of every database, and none of them holds
it.

## Notes

- **Limits.** A query keeps up to 10,000 rows (a preview 1,000) and 16 MiB
  of values. Each command carries `maxTimeMS`, its time limit, so the
  server stops the query too.
- **Cancel.** `Ctrl-c` closes the connection, which stops the query on the
  server; the next query connects again.
- **Which server.** Reads ask for `secondaryPreferred` and read concern
  `local`. From a seed list gridpnt picks a secondary (or a `mongos`) when
  it finds one, else a primary, and skips arbiters and hidden members.
- **Values.** Each top-level field is a column. ObjectIds show as hex,
  dates as text, `Decimal128` keeps every digit, UUIDs show as UUIDs and
  other binary data as `<blob N bytes>`. Nested documents and arrays show
  as Extended JSON.
- **Versions.** MongoDB 3.6 and later, which speak OP_MSG.
- **MongoDB Atlas.** List the cluster's hosts from its standard (not SRV)
  connection string, and keep TLS on.
- **Privacy mode.** When a pipeline makes new top-level field names
  (`$replaceRoot`, `$replaceWith`), agents see the columns by position. See
  [privacy mode](../connections.md#privacy-mode).
- **The catalog is remembered** between runs. Press `R` on a database or
  collection to re-read it.

## See also

- [FerretDB](ferretdb.md) and [Amazon DocumentDB](documentdb.md), which
  speak MongoDB's protocol.
- [Azure Cosmos DB](cosmosdb.md), [Couchbase](couchbase.md) and
  [Apache CouchDB](couchdb.md), other document stores.
