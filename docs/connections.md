# Connections

A connection is a named section of `connections.ini` that says which
database to open and how. You open one by its name, from any of gridpnt's
three ways in:

```sh
gridpnt work        # the grid
gridpnt mcp work    # an MCP server for an AI agent
gridpnt lsp work    # a language server for your editor
```

A connection's name takes priority over a file with the same name.

This page covers what every connection shares. The settings of each kind
of database (hosts, ports, sign-in methods and so on) are on its own page,
listed in the [support grid](databases/README.md).

## connections.ini

| System | File |
|---|---|
| Linux, macOS | `$XDG_CONFIG_HOME/gridpnt/connections.ini`, or `~/.config/gridpnt/connections.ini` when `XDG_CONFIG_HOME` is not set |
| Windows | `%APPDATA%\gridpnt\connections.ini` |

`gridpnt config path` prints where it is on your machine. The file is
created the first time you add a connection or edit the file with
`gridpnt config edit`.

```ini
[work]
type = databricks
profile = DEFAULT              ; a profile in ~/.databrickscfg
warehouse = 1234567890abcdef   ; the SQL warehouse that runs queries
env = prod                     ; shown in the status line
pin = main.sales, main.finance ; the only parts of the catalog to list

[scratch]
type = sqlite
path = /home/me/scratch.db

[shop]
type = postgres
host = db.example.com
database = shop
user = reader
```

The rules:

- `[name]` starts a connection. A name has no spaces, brackets, `#`, `;`
  or `=`.
- Each `key = value` line belongs to the connection above it.
- A line that starts with `#` or `;` is a comment, and so is the end of a
  line from ` ;` or ` #` (with a space before it).
- `type` names are lower case, as each database page gives them.
- `on` and `off` settings also take `true` and `false` or `yes` and `no`.
  Any other value is an error rather than a guess.
- Write paths in full: not every setting expands `~`. A relative path is
  read from the folder gridpnt starts in, except on a connection that
  allows an agent a power, where it is read from the folder
  `connections.ini` is in. On such a connection `gridpnt mcp` takes `~/`
  from the home folder your operating system reports, not from `HOME`.
- gridpnt ignores settings it does not know, so check the spelling of
  anything that seems to have no effect against the database's page.
- Passwords, tokens and other secrets are refused; see
  [Credentials](#credentials).

If any connection in the file is wrong, gridpnt stops with the error rather
than guess, even when you open a file. `gridpnt config check` reports what
is wrong. A few checks need more than the file, such as whether a cloud
credential may be sent to the `host`, so they run only when you open the
connection, and `gridpnt config check` cannot report them.

### Settings every connection takes

| Setting | What it does | Default |
|---|---|---|
| `type` | Which database this is. Each [database page](databases/README.md) lists the names its type takes. | Required |
| `env` | A label such as `prod` or `dev`, always shown. See [Environment labels](#environment-labels). | None |
| `pin` | The only parts of the catalog to list, separated by commas. See [Pins](#pins). | Everything |
| `write` | `on` lets you run confirmed writes in the grid. See [Write mode](#write-mode). | `off` |
| `allow` | The powers `gridpnt mcp` may grant an AI agent here. See [Privacy mode](#privacy-mode). | `none` |
| `proxy` | The HTTP proxy for this connection, such as `http://proxy.example.com:3128`, in place of the proxy variables. See [Proxies](#proxies). | The variables' |

### Pins

With `pin`, gridpnt lists only the parts of the catalog you name and never
crawls the rest. That keeps a large catalog fast, avoids listing what you
may not read, and applies to agents as well as to you. What a pin names
depends on the database: a catalog or `catalog.schema` on Databricks, a
schema or `schema.table` on PostgreSQL, a key pattern such as `user:*` on
Redis. Each database page says what its pins are.

```ini
pin = main.sales, main.finance
```

## The wizard

`gridpnt config set` with no settings runs the wizard. It asks for:

1. a name for the connection;
2. which database. Type its name, such as `postgres`, `cockroachdb` or
   `fuseki`, or choose a kind of database by number and then one of the
   databases listed under it; `Enter` there goes back to the kinds. Every
   name `type =` takes works, short ones such as `pg`, `bq` and `es`
   included, and the wizard saves the name you type;
3. the settings that database needs, with defaults in brackets. Press
   `Enter` to leave an optional one out;
4. an environment label, write mode (only for databases that can write),
   and the powers an agent may be granted.

For Databricks and Snowflake it offers the profiles it finds in
`~/.databrickscfg` and `~/.snowflake/connections.toml` (or `config.toml`).
`DATABRICKS_CONFIG_FILE` and `SNOWFLAKE_HOME` point it elsewhere.

You can give the settings as flags instead, and skip the questions:

```sh
gridpnt config set shop --type postgres --host db.example.com --database shop --user reader --env dev
```

Every setting has a flag, nearly always of the same name with hyphens for
underscores (`--host`, `--database`, `--tls-server-name`). `--host=x`
works as well as `--host x`, and `--force` replaces a connection that
already exists. `--type` takes every name the database pages list, as the
wizard does. [Command line](cli.md#options-for-gridpnt-config-set) lists
every flag and the databases that read it.

Either way, gridpnt checks the new connection before it saves anything, as
`gridpnt config check` would. It keeps the rest of the file as it was,
comments included, and replaces the file in one step. Then it prints the
new section, how to open it, and where its credentials will come from.

### Managing connections

| Command | What it does |
|---|---|
| `gridpnt config` | Shows where `connections.ini` and `colors.ini` are, then lists your connections. |
| `gridpnt config list` | Lists your connections, with their type, where they point and their `env`, `write` and privacy settings. |
| `gridpnt config show NAME` | Prints one connection's section. |
| `gridpnt config edit` | Opens a copy of the file in `$VISUAL` or `$EDITOR` and saves it only if it is still valid. |
| `gridpnt config check` | Checks `connections.ini` and `colors.ini`. |
| `gridpnt config remove NAME` | Removes a connection. |
| `gridpnt config path` | Prints where `connections.ini` is. |

## Credentials

gridpnt stores no passwords, tokens or keys, and refuses them in
`connections.ini`. A setting called `password`, `passwd`, `pwd`, `token`,
`pat`, `secret`, `passphrase`, `private_key`, `private_key_passphrase`,
`api_key`, `apikey`, `secret_access_key` or `aws_secret_access_key`, or
one whose name ends in `_password`, `_token` or `_secret`, stops the file
from loading. Host URLs may not carry credentials either.
`gridpnt config set` refuses such flags, and `gridpnt config edit` will not
save such a file.

Instead, gridpnt borrows credentials from where they already are:

- **Environment variables**, such as `PGPASSWORD`, `MYSQL_PWD`,
  `MSSQL_PASSWORD`, `SNOWFLAKE_TOKEN` or `DATABRICKS_TOKEN`.
- **Your database's own client files**, such as `~/.pgpass`, `~/.my.cnf`,
  `~/.databrickscfg`, `~/.snowflake/connections.toml`, `~/.aws` and SAP
  HANA's `hdbuserstore`. For a connection that allows an agent a power,
  `gridpnt mcp` reads these from the home folder your operating system
  reports, never from `HOME`, `USERPROFILE` or `APPDATA`; see
  [AI agents](agents.md).
- **A command-line tool you are signed in to**: `az` for Microsoft Entra
  ID, `aws` for AWS (including SSO), `gcloud` for Google Cloud,
  `databricks` and the Salesforce `sf` tool. gridpnt asks the tool for a
  short-lived token when it connects.
- **Key and certificate files you name**, such as `private_key_file`
  (Snowflake), `credentials_file` (Google Cloud), or `sslcert` and `sslkey`
  (client certificates).
- **Your Windows login**, for SQL Server and PostgreSQL on Windows.

Each database page lists the variables, files and tools it uses, and in
which order. However gridpnt signs in, give it credentials that can only
read what you mean to read: a read-only user, role or key is the real
guarantee, and gridpnt's own checks are a second line.
[Safety](safety.md) explains why.

## TLS

Unless a database's page says otherwise:

- gridpnt requires TLS for every server that is not on this machine. A
  server on this machine (`localhost`, `127.0.0.1`, `::1`) may be reached
  without it.
- Certificates are checked against your operating system's trust store,
  so a company's own root certificate works with no setup.
- `sslmode = require` requires TLS on this machine too.
- `sslmode = disable` turns TLS off. A remote server without TLS needs this
  written out, so plain text is always your choice, never a fallback.
- For a database reached over HTTP, a `host` written as an `https://` or
  `http://` URL chooses for itself, but plain `http://` to another machine
  is still refused without `sslmode = disable`.
- `trust_server_certificate = on` skips the certificate check. Use it only
  for a test server with a self-signed certificate. It is `off` unless you
  set it. While it is on, the grid's footer shows TLS UNVERIFIED and
  `gridpnt status` reports `tls: unverified`; it reports `tls: off` for
  a connection that is plain text, or does not require TLS on this
  machine, and `tls: verified` otherwise. On a connection that
  allows an agent anything, turning it on asks you to type the
  connection's name, as allowing more does.

`sslmode` also takes `prefer`, and `verify-full` as another name for
`require`; certificates are checked either way. A few databases differ:
MySQL uses no TLS over a Unix socket, and Firebird has its own wire
encryption (`wire_crypt`). Their pages explain.

Every connection that uses TLS also takes these two: the ones over a
database's own protocol (PostgreSQL, MySQL, SQL Server, Cassandra,
MongoDB, Redis, Hive) and every one over HTTPS (ClickHouse, Trino,
Elasticsearch and OpenSearch, Druid, the warehouses, the cloud services
and the rest):

| Setting | What it does |
|---|---|
| `ssl_ca` | A PEM file of CA certificates to trust instead of the operating system's, such as Amazon RDS's `global-bundle.pem` or a Cloud SQL instance's `server-ca.pem`. `sslrootcert`, PostgreSQL's name for it, works too; set one or the other. |
| `tls_server_name` | The name the server's certificate must carry, when it is not the host you connect to, such as through a tunnel or by IP address. |

PostgreSQL and MySQL take client certificates as well, in `sslcert` and
`sslkey`; see their pages.

A certificate that is refused stops the connection during the TLS
handshake, before any password or query is sent, and is not retried. The
error says `certificate refused:` and why: `unknown issuer` (no CA you
trust signed it; name its CA in `ssl_ca`), `name mismatch` (it is for
another name; set `tls_server_name`), `expired`, `not yet valid`,
`revoked`, or `not trusted`.

## Proxies

Connections made over HTTP or HTTPS honour the usual proxy variables. That
covers most databases: the warehouses, the cloud services, search engines
and the other HTTP APIs.

| Variable | What it does |
|---|---|
| `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY` | The proxy, as a URL such as `http://proxy.example.com:3128`. The first of `ALL_PROXY`, `HTTPS_PROXY` and `HTTP_PROXY` that is set is used for every request. Lower-case names work too. |
| `NO_PROXY` | Hosts to reach directly, separated by commas: a name such as `localhost`, `*.example.com` or `.example.com` for the hosts under a domain, or `*` for all. |

The proxy must be an HTTP proxy; SOCKS proxies are not supported. A proxy
that inspects TLS works when its root certificate is in your operating
system's trust store, or in the connection's `ssl_ca`.

A connection can name its own proxy instead, in `proxy`:

```ini
[warehouse]
type = snowflake
account = myorg-myaccount
proxy = http://proxy.example.com:3128
```

Then every request for it goes through that proxy, whatever the variables
say, `NO_PROXY` included. The URL holds no user name or password. A
connection that [allows an agent a power](#privacy-mode) never follows the
variables under `gridpnt mcp`, since a project's MCP configuration can set
them for the server it starts, and a proxy sees where each request goes:
it uses the proxy its `proxy` names, or none. Changing `proxy` on such a
connection asks you to type its name, as pointing it at another database
does. The language server, which can open several connections at once,
refuses a second one that names a different proxy.

Connections over a database's own protocol (PostgreSQL, MySQL, SQL Server,
Cassandra, MongoDB, Redis, Firebird, and Hive over TCP) go straight to the
server and ignore these variables. To reach one through a jump host, use an
SSH tunnel, and set `tls_server_name` to the name on the server's
certificate. Programs that gridpnt starts, such as DuckDB or a cloud's
command line, follow their own proxy settings; when a connection names a
`proxy`, or allows an agent a power, gridpnt starts them without the proxy
variables, so they reach the network directly or by their own settings.

## Environment labels

`env` labels a connection, such as `env = prod` or `env = dev`. The label
is always on screen:

- The status line shows it in capitals, right after `READ-ONLY` or
  `WRITE-ENABLED`. `prod` and `production` are red; any other label is
  blue.
- With write mode on, the `WRITE-ENABLED` badge is red on a `prod` or
  `production` connection too.
- The write confirmation shows it next to the connection's name.
- `gridpnt config list` shows it, and an agent is told it when it connects
  through `gridpnt mcp`.

## Write mode

Every connection is read-only unless you turn write mode on for it, in its
section:

```ini
[shop_dev]
type = postgres
host = localhost
database = shop
env = dev
write = on
```

With `write = on`:

- The status line says `WRITE-ENABLED` instead of `READ-ONLY`.
- Reads run exactly as before, through the database's read-only path.
- A single `INSERT`, `UPDATE`, `DELETE`, `MERGE` or DDL statement such as
  `CREATE` or `DROP` opens a confirmation. It shows the connection, its
  environment and the statement; type the connection's name and press
  `Enter` to run it, or press `Esc` to cancel.
- An `UPDATE` or `DELETE` with no `WHERE` clause warns that it changes
  every row, and asks you to type the name followed by `ALL ROWS`.
- Still refused: more than one statement at a time, transaction and
  session commands such as `BEGIN`, `COMMIT`, `SET` and `USE`,
  administrative commands, and anything the read-only check does not
  recognise.
- SQL sent with `gridpnt send` or your editor's Run lens, and statements
  from the agent review queue, go through the same confirmation.
- `gridpnt mcp` and `gridpnt lsp` never write, whatever this setting says.

Write mode is there for many SQL databases, among them SQLite, PostgreSQL,
MySQL, SQL Server, Oracle, Snowflake, Databricks and BigQuery; the
[support grid](databases/README.md) marks each one. A database that gridpnt
only reads refuses `write = on` with an error when the file is loaded.

## Privacy mode

An AI agent connected through `gridpnt mcp` works in privacy mode: it gets
names, types, keys, counts and the shape of each result (column names and
types, row count, whether it was cut short, time taken), and never a cell
value, a catalog comment or a database's own error message. On a
connection in your own `connections.ini`, or a file, two powers are on
from the start, and you can deny either; content is off until you grant
it, in two steps, so a file or a launch command planted by someone else
cannot do it alone. Under every power, an agent never writes.

| Power | From the start | What the agent gets |
|---|---|---|
| `content` | off | Up to 200 rows of each result, each cell cut at 500 characters, catalog comments, and the database's error messages. |
| `queries` | on | Read-only queries of its own with `run_query`. |
| `spend` | on | Statements that cost money, such as starting a stopped warehouse or a large scan, each one only when the call confirms it. |

To deny a power on by default, for one connection or for the server:

```sh
gridpnt config set warehouse --deny queries,spend
gridpnt mcp warehouse --deny-spend
```

To grant content:

1. Allow it for the connection, in the `connections.ini` in your own
   config folder:

   ```sh
   gridpnt config set warehouse --allow content
   ```

   This writes `allow = content` in the connection's section, after you
   type the connection's name at a terminal; `--allow none` takes it back.
2. Grant it when you start the server, in your agent's MCP configuration:

   ```sh
   gridpnt mcp warehouse --allow-content
   ```

An agent sees cell values only when both say so. `gridpnt mcp` refuses to
start when `--allow-content` asks for content the file does not allow, naming the
flag and the file it read. It reads that file from the folder your
operating system gives as yours, never from a folder named by
`APPDATA`, `XDG_CONFIG_HOME` or `HOME`, which a project's own MCP
configuration could set; when the system cannot say, no power is granted.

A connection an agent holds any power on is bound to the database its definition
names, and `gridpnt mcp` takes nothing that decides where it points from
the environment. It refuses to start while a variable would fill in part
of the target, such as `SNOWFLAKE_ROLE` or `AWS_PROFILE`, until the
definition names it; it ignores the proxy variables; it ignores the
database, schema, role and warehouse in a Snowflake profile; and it reads
the catalog cache only from the folder your operating system reports.
[AI agents](agents.md#privacy-mode) has the details.

The agent always sees every tool. A call that needs a power it does not
hold is refused with the power's name, and the server's instructions list
which powers it holds.

The settings `agent_privacy`, `agent_comments` and `agent_queries` are
gone. A connection that still has one is refused with the `allow` line to
write instead.

Allow `content` only for data you would be happy to paste into the agent
yourself. [Safety](safety.md#privacy-mode) says what privacy mode
does and does not stop, and [AI agents](agents.md) describes the tools.