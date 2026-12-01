# Neo4j

Neo4j is the graph database, self-managed or as Neo4j Aura. gridpnt sends
Cypher over its HTTP API, so no Bolt driver is needed: the Query API on
Neo4j 5.19 and later and on Aura, and the older transaction API on 4.4 to
5.18. It finds out which once per connection.

| | |
|---|---|
| Connection type | `neo4j` |
| Query language | Cypher |
| Default port | 7474 over HTTP, 7473 over HTTPS; an `https://` URL without a port uses 443 |
| Read-only on the server | Yes: every statement runs in a read transaction |
| Write mode | Not available: gridpnt only reads from Neo4j |
| Wizard | `gridpnt config add`, then choose `neo4j`; or `gridpnt config add NAME --type neo4j --host HOST --user USER` |

## Quick start

For Aura, give the address Aura shows; gridpnt uses its HTTPS API:

```ini
[graph]
type = neo4j
host = neo4j+s://abcd1234.databases.neo4j.io
user = neo4j
```

gridpnt never stores the password. Export it before you open the
connection:

```sh
export NEO4J_PASSWORD='your-password'
gridpnt graph
```

A server on this machine:

```ini
[graph_local]
type = neo4j
host = localhost          ; http://localhost:7474
database = movies         ; optional, neo4j by default
```

## Sign-in methods

### Password

HTTP Basic authentication with the password from `NEO4J_PASSWORD`. The
user is `user`, else `NEO4J_USERNAME`, else `neo4j`. A user name with a
colon cannot be sent this way, and is refused.

### Bearer token

When `NEO4J_TOKEN` is set, gridpnt sends it as a bearer token instead, for
a server set up for single sign-on. It wins over `NEO4J_PASSWORD`.

### No authentication

With neither `NEO4J_TOKEN` nor `NEO4J_PASSWORD` set, gridpnt sends no
credentials, which suits a server with authentication turned off.

`password =`, `token =` and `bearer =` in `connections.ini` are refused.
See [Credentials](../connections.md#credentials). Every statement runs in
a read transaction whatever the user may do, but a user with only read
privileges is still the safest.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `neo4j` | required |
| `host` | A host name (port 7474, or 7473 over TLS), an `http://` or `https://` URL, or Aura's `neo4j+s://<id>.databases.neo4j.io`, read as its HTTPS address. Other Bolt addresses (`neo4j://`, `bolt://` and the like) are refused | required |
| `port` | HTTP or HTTPS port | 7474, or 7473 over TLS |
| `user` | User for a password | `NEO4J_USERNAME`, else `neo4j` |
| `database` | The database to query | `neo4j` |
| `sslmode` | `require` (also `verify-full`), `prefer` or `disable` for a host name | HTTPS, or plain HTTP to this machine |
| `trust_server_certificate` | `on` skips the certificate check, for self-signed test servers only | `off` |
| `pin` | Comma-separated labels and relationship types: the only ones listed | everything |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from Neo4j | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

Certificates are checked against your operating system's trust store
(`ssl_ca` is not read for Neo4j); see [TLS](../connections.md#tls) and
[Proxies](../connections.md#proxies).

## What you can query

The catalog has two groups, "Node labels" and "Relationship types" (up to
10,000 of each). Under a label or type are its property names, with the
value types seen in a sample of 100 nodes or relationships (names only
before Neo4j 5.13).

Queries are Cypher, one statement at a time:

```cypher
MATCH (p:Person)-[:KNOWS]->(f:Person)
WHERE p.name = 'Alice'
RETURN f.name AS friend, f.age AS age
ORDER BY age DESC
LIMIT 20
```

A statement must start with a reading clause (`MATCH`, `OPTIONAL MATCH`,
`WITH`, `UNWIND`, `RETURN`, `CALL`), `SHOW` of databases, indexes,
constraints, procedures or functions, or `EXPLAIN` of a read. The
read-only check refuses words that change data or the server anywhere
(`CREATE`, `MERGE`, `SET`, `DELETE`, `DETACH`, `REMOVE`, `FOREACH`,
`LOAD CSV`, `USE`, `IN TRANSACTIONS`, `DROP`, `ALTER`, `GRANT`, `DENY`,
`REVOKE`, `TERMINATE`, `PROFILE` and the like), unless they are a property
name (`n.set`) or quoted with backticks. Only built-in functions run, and
only these procedures: `db.labels`, `db.relationshipTypes`,
`db.propertyKeys`, `db.schema.visualization`,
`db.schema.nodeTypeProperties`, `db.schema.relTypeProperties` and
`dbms.components`. Plugins such as APOC and GDS are refused, since they
can write or reach the network. See [Safety](../safety.md).

## In your editor

`gridpnt lsp` reads Cypher with an engine of its own. Completion offers
the labels, relationship types and properties in the catalog above, the
variables in scope, and only the clauses and procedures gridpnt runs. A
label or relationship type the cached catalog does not have is marked,
with a quick fix for a misspelling; variables can be renamed; and
formatting puts each clause on a line of its own. See
[Your editor](../editor.md#cypher).

## Notes

- **Limits.** Reading stops one row past the row cap (10,000 rows, a
  preview 1,000), and the rest of the reply is dropped.
- **Cancel.** Each statement carries a tag in a comment. `Ctrl-c` and the
  time limit find its transaction and terminate it on the server; the
  request also ends at gridpnt's deadline. On Neo4j 4.4, a query that
  touches no data can run to the end before it stops.
- **Values.** Nodes, relationships, paths, lists and maps show as JSON.
- **Versions.** Neo4j 4.4 and later, and Aura.
- **The catalog is remembered** between runs. Press `R` on a group or
  label to re-read it.

## See also

- [Amazon Neptune](neptune.md), queried with openCypher.
- [FalkorDB](falkordb.md), [ArangoDB](arangodb.md) and
  [SurrealDB](surrealdb.md), other databases with graph queries.
