# SPARQL 1.1 endpoints

gridpnt queries any SPARQL 1.1 endpoint over HTTP or HTTPS, with the SPARQL
protocol's query operation and never its update operation. `type = sparql`
takes an endpoint's whole URL; for the common stores, a preset builds the
URL from a host name instead.

| | |
|---|---|
| Connection type | `sparql`; each store's preset has a page of its own ([Presets](#presets)) |
| Query language | SPARQL 1.1 queries: `SELECT`, `ASK`, `CONSTRUCT` and `DESCRIBE` |
| Read-only on the server | Only with a read-only user. gridpnt sends only queries, never updates, but the endpoint decides what its users may do |
| Write mode | Not available: gridpnt only sends SPARQL queries, never updates |
| Wizard | `gridpnt config add`, then choose `sparql`; or `gridpnt config add NAME --type sparql --endpoint URL` |

## Quick start

```ini
[kg]
type = sparql
endpoint = https://query.example.org/sparql
```

```sh
gridpnt kg
```

A public endpoint needs nothing more. For one that asks you to sign in,
add `user` and export `SPARQL_PASSWORD`, or export `SPARQL_TOKEN`; neither
is ever stored in `connections.ini`
([Credentials](../connections.md#credentials)).

`gridpnt config add` with no flags starts the wizard; choose `sparql` and
it asks for the endpoint's URL, an optional user, and whether to sign
with AWS IAM (`auth`, for Amazon Neptune only).

### Presets

Each preset adds its store's usual port and path to `host`, and names the
dataset, repository or database where the store has several:

| Type | Store | Port | Path added to `host` | Also needs |
|---|---|---|---|---|
| `fuseki`, `jena` | [Apache Jena Fuseki](fuseki.md) | 3030 | `/DATASET/sparql` | `dataset` |
| `graphdb` | [Ontotext GraphDB](graphdb.md) | 7200 | `/repositories/REPOSITORY` | `repository` |
| `stardog` | [Stardog](stardog.md) | 5820 | `/DATABASE/query` | `database` |
| `virtuoso` | [OpenLink Virtuoso](virtuoso.md) | 8890 | `/sparql` | nothing |
| `allegrograph` | [AllegroGraph](allegrograph.md) | 10035 | `/repositories/REPOSITORY` | `repository` |
| `qlever` | [QLever](qlever.md) | 7001 | `/` | nothing |
| `oxigraph` | [Oxigraph](oxigraph.md) | 7878 | `/query` | nothing |
| `neptune-sparql` | [Amazon Neptune](neptune.md) | 8182 | `/sparql` | nothing |

A bare host name gets the port, and HTTPS unless it is this machine; a URL
in `host` keeps its own scheme and port. Any preset also takes `endpoint`
in place of `host`, for an endpoint at another path. The wizard offers
each preset by its type: it asks for the host, then the dataset,
repository or database when the store needs one. With flags:
`gridpnt config add kg --type fuseki --host localhost --dataset people`.

## Sign-in methods

Unless it signs for Amazon Neptune ([below](#aws-iam-amazon-neptune)),
gridpnt uses `SPARQL_TOKEN` when it is set, otherwise `user` with
`SPARQL_PASSWORD`, otherwise nothing. It signs in with HTTP Basic or a
bearer token only, so an endpoint that asks for another scheme, such as
Digest, cannot be reached signed in.

### Password

HTTP Basic sign-in.

- `user` names the user; the password is `SPARQL_PASSWORD`, which is then
  required. A user name cannot contain `:`.
- Give the user read access only.

```ini
[kg]
type = sparql
endpoint = https://kg.example.com/sparql
user = reader
```

### Token

`SPARQL_TOKEN` holds a token, sent as `Authorization: Bearer TOKEN`. It
wins over `user` and `SPARQL_PASSWORD` when both are set.

### No sign-in

With neither `SPARQL_TOKEN` nor `user`, requests carry no credentials, as
a public endpoint expects.

### AWS IAM (Amazon Neptune)

`auth = iam` (or `aws`) signs each request with AWS Signature Version 4,
using your AWS credentials, `region` and `profile`, and sends no token or
password. gridpnt signs only for Neptune's own endpoints: `https://` hosts
under `neptune.amazonaws.com` (or `neptune.amazonaws.com.cn`), or a test
server on this machine. For any other host the connection does not open,
and gridpnt reads no AWS credentials for it.

The `neptune-sparql` preset signs by default, as `type = neptune` does;
`auth = none` (or `basic` or `token`) turns that off. `type = sparql` and
the other presets sign only with `auth = iam` (or `aws`). The preset is
described with the rest of [Amazon Neptune](neptune.md).

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `sparql`, or a preset | required |
| `endpoint` | The query endpoint's URL | required for `sparql`; a preset builds it from `host` |
| `port` | Port, when the URL has none | the scheme's own |
| `user` | User for HTTP Basic sign-in, with `SPARQL_PASSWORD` | none |
| `auth` | `iam` (or `aws`) signs requests for Amazon Neptune; `basic`, `token` and `none` do not sign, and otherwise change nothing. Any other value is refused | none; `iam` for `neptune-sparql` |
| `region`, `profile` | AWS region and profile, used when signing | the AWS environment |
| `sslmode` | `disable` allows plain HTTP to an endpoint on another machine; `require` makes a bare name use HTTPS even on this one | HTTPS, except for this machine |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated class IRIs: the only classes the catalog lists | the classes the store holds |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only sends SPARQL queries, never updates | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

`password`, `token` and `bearer` lines are refused, and `neptune-sparql`
refuses AWS key settings as well
([Amazon Neptune](neptune.md#without-iam-authentication)). Certificates are
checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)). The URL may not hold
credentials, and gridpnt follows no redirects.

| Variable | Use |
|---|---|
| `SPARQL_TOKEN` | A bearer token |
| `SPARQL_PASSWORD` | The password for `user` |

## What you can query

The catalog lists the classes the store's subjects have (`?s a ?class`),
up to 500, and under each class the predicates its instances use, up to
500. Both come from ordinary SPARQL queries, which can be slow on a large
store; with `pin`, gridpnt lists the classes you name, as full IRIs, and
does not ask for the rest:

```ini
pin = http://schema.org/Person, http://schema.org/Organization
```

A query is one SPARQL 1.1 query: `BASE` and `PREFIX` lines, then
`SELECT`, `ASK`, `CONSTRUCT` or `DESCRIBE`.

```sparql
PREFIX schema: <http://schema.org/>
SELECT ?person ?name ?born
WHERE {
  ?person a schema:Person ;
          schema:name ?name .
  OPTIONAL { ?person schema:birthDate ?born }
}
ORDER BY ?name
```

- `SELECT` gives a column for each variable.
- `ASK` gives one `ask` column, `true` or `false`.
- `CONSTRUCT` and `DESCRIBE` give `subject`, `predicate` and `object`
  columns, a row for each triple.

Previewing a class runs `SELECT ?s ?p ?o WHERE { ?s a <CLASS> ; ?p ?o }`,
and `Y` copies a `SELECT` of the class's instances with an `OPTIONAL` for
each predicate.

The read-only check reads the text as SPARQL does, so a word inside a
string, an IRI, a variable or a prefixed name is only text. Outside those
it refuses SPARQL Update's words (`INSERT`, `DELETE`, `LOAD`, `CLEAR`,
`CREATE`, `DROP`, `COPY`, `MOVE`, `ADD`, `WITH`), `SERVICE`, which would
make the endpoint query another host, and Virtuoso's `DEFINE` pragmas. It
also refuses a `;` outside every bracket (a second operation), brackets
that do not balance, a string or IRI never closed, a line break inside a
one-line string, control characters, and a `FROM` not followed by an IRI.
See [the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads SPARQL with an engine of its own, for this type and
every preset. It completes the classes and predicates above, written
with a prefix the query declares, or a well-known one it offers to
declare; it renames variables and prefixes; and it warns of a prefix
the query uses without declaring, which an endpoint that does not
predefine it refuses. See [Your editor](../editor.md#sparql).

## Notes

- **Rows.** A `SELECT`, `CONSTRUCT` or `DESCRIBE` with no `LIMIT` of its
  own (outside every bracket) gets `LIMIT` one past the row cap, on a line
  of its own. A query that ends in a `VALUES` block gets none, since
  nothing may follow it. Either way gridpnt reads the answer as it arrives
  and stops one row past the cap.
- **Values.** `SELECT` values are typed by their XSD datatype: the integer
  types become whole numbers, and `xsd:decimal`, `xsd:double` and
  `xsd:float` become numbers. Everything else is text: an IRI without its
  angle brackets, a blank node as `_:b0`, and a literal without its
  language tag. An unbound variable is NULL.
- **Formats.** gridpnt asks for `SELECT` and `ASK` answers in SPARQL's JSON
  results format, and for `CONSTRUCT` and `DESCRIBE` answers in
  N-Triples. With an endpoint that cannot answer in N-Triples, those two
  fail with an error such as `[SPARQL bad_reply]`.
- **Cancel.** `Ctrl-c` and the 10-minute timeout stop gridpnt waiting. The
  endpoint is not told, so it may run a long query on until its own time
  limit.
- **Errors** start with `[SPARQL http_STATUS]`, followed by the first line
  of the endpoint's message, or just the status when it answers with a web
  page.
- **The catalog is remembered** between runs. Press `R` on a class to
  re-read it.

## See also

- [Apache Jena Fuseki](fuseki.md), [Ontotext GraphDB](graphdb.md),
  [Stardog](stardog.md), [OpenLink Virtuoso](virtuoso.md),
  [AllegroGraph](allegrograph.md), [QLever](qlever.md) and
  [Oxigraph](oxigraph.md), the presets.
- [Amazon Neptune](neptune.md), whose SPARQL endpoint has the
  `neptune-sparql` preset.
