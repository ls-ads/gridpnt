# FalkorDB

FalkorDB is a graph database that runs inside a Redis server, queried with
Cypher. It has no connection type of its own: open it with
`type = redis`, and query its graphs with `GRAPH.RO_QUERY`, which
FalkorDB itself keeps from writing.

| | |
|---|---|
| Connection type | `redis` (FalkorDB has no type of its own) |
| Query language | Cypher, inside `GRAPH.RO_QUERY` |
| Default port | 6379 |
| Read-only on the server | Graph queries, yes: FalkorDB refuses any write inside `GRAPH.RO_QUERY`. For the server's other commands, sign in as an ACL user that may only read |
| Write mode | Not available: gridpnt only reads from Redis |
| Wizard | `gridpnt config add`, then choose `redis`; or `gridpnt config add NAME --type redis --host HOST` |

## Quick start

```ini
[graphs]
type = redis
host = localhost           ; or rediss://graphs.example.com:6379
```

A server on this machine is reached over plain TCP, any other over TLS. A
remote server without TLS needs `sslmode = disable`. If the server asks
for a password:

```sh
export REDIS_PASSWORD='your-password'
gridpnt graphs
```

## Sign-in methods

### Password and ACL users

The password comes from `REDIS_PASSWORD`, else `REDISCLI_AUTH`; the user
is `user`, else the `default` user. A named user is always signed in, with
an empty password if none is set. Details are on the
[Redis page](redis.md#password-and-acl-users).

An ACL user for graphs needs `GRAPH.RO_QUERY` and `GRAPH.LIST`, and
`COMMAND INFO`, which gridpnt asks before it runs a module's command.

### No password

A server without a password needs nothing: leave `user` out.

`password =` in `connections.ini` is refused, and so is a host written
with `user:password@`. See [Credentials](../connections.md#credentials).

## Settings

Every setting on the [Redis page](redis.md#settings) applies. The ones
you are likely to need:

| Setting | What it does | Default |
|---|---|---|
| `type` | `redis` | required |
| `host` | Host name or IP address, `host:port`, or `rediss://host[:port]`, which also turns TLS on | required |
| `port` | TCP port | 6379 |
| `user` | ACL user | `default` |
| `sslmode` | `require`, `disable` or `prefer` (the same as leaving it out) | TLS, except plain TCP when the host is this machine |
| `ssl_ca` | PEM file of CA certificates to trust instead of the system store | the system store |
| `trust_server_certificate` | `on` skips the certificate check, for self-signed test servers only | `off` |
| `pin` | Comma-separated key patterns, such as the names of your graphs | every key |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from Redis | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

## What you can query

Graphs are keys, so they appear in the catalog among the database's keys,
with their type. Selecting one shows only that type: query a graph with
`GRAPH.RO_QUERY`.

```text
GRAPH.LIST
```

```text
GRAPH.RO_QUERY social "MATCH (p:Person)-[:KNOWS]->(f:Person) RETURN p.name AS name, count(f) AS friends ORDER BY friends DESC LIMIT 10"
```

The command takes the graph's name and the Cypher query, in double
quotes, on one line. The result is a table whose columns are named by the
query's `RETURN`; FalkorDB's statistics are left out.

gridpnt checks the command, not the Cypher inside it: only
`GRAPH.RO_QUERY` and `GRAPH.LIST` run, each after FalkorDB's own
`COMMAND INFO` flags it read-only, and FalkorDB refuses any write inside a
read-only query. `GRAPH.QUERY`, `GRAPH.DELETE` and the other graph
commands are refused. The Redis commands listed on the
[Redis page](redis.md#what-you-can-query) run too. See
[Safety](../safety.md).

## In your editor

A FalkorDB connection is a Redis one, so `gridpnt lsp` reads its
documents as [Redis commands](../editor.md#redis-commands). Inside the
query string of `GRAPH.RO_QUERY`, the [Cypher](../editor.md#cypher)
engine answers: completion, hover, signature help, the definitions and
references of variables, and its checks, such as a variable used where
none is bound. It has no catalog there, since a Redis catalog lists
keys, so labels complete from the query itself and are never marked
unknown.

## Notes

- **Limits.** A result keeps up to 10,000 rows and 16 MiB; a reply cut off
  there is not read to its end, and the next query opens a new connection.
- **Values.** Nodes, edges and paths show as JSON.
- **Cancel.** `Ctrl-c` closes the socket, and the next query reconnects.
  A query the server is already running may still finish.

## See also

- [Redis](redis.md), whose client and settings FalkorDB uses.
- [Neo4j](neo4j.md), also queried with Cypher.
