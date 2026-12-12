# Security Policy

## Reporting a vulnerability

If you find a security issue — especially a read-only guard bypass, a privacy
mode leak in `gridpnt mcp`, a credential handling flaw, or a local IPC issue in
`gridpnt run` — please **do not open a public issue**.

Report it privately via [GitHub Security Advisories](https://github.com/ls-ads/gridpnt/security/advisories/new)
or by emailing `andrew@datapnt.com`. Include a minimal reproduction (for a guard
bypass, the exact SQL text and target database).

## Security model

gridpnt is built to fail closed, but its checks are **defence in depth** — not a
replacement for database access controls:

- **Least-privilege credentials are the real guarantee.** Always connect with a
  token or role that can only read the data you intend to expose. On SQLite,
  gridpnt layers engine-level enforcement (read-only file open, `query_only`, an
  authorizer hook, and `stmt.readonly()`) underneath its SQL classifier. On
  Databricks, there is no read-only session API, so the SQL guard and your
  token's permissions are the barriers.
- **SQL guard (`src/guard.rs`).** Every statement from the TUI, `gridpnt run`,
  and `gridpnt mcp` passes through a single-statement, fail-closed classifier
  backed by an adversarial test corpus (`tests/guard_corpus.rs`). Syntax that
  databases parse differently is refused rather than guessed.
- **Credentials.** gridpnt stores no passwords or tokens of its own. Tokens come
  from `.databrickscfg`, environment variables, or the Databricks CLI, are bound
  to their configured workspace host, and are never sent over plain `http://`
  (except loopback for tests).
- **Editor hand-off (`gridpnt run`).** Listens only on `127.0.0.1` and requires
  a 256-bit random secret written to a user-only file (`0600` in a `0700`
  directory on Unix; the user's profile on Windows). Incoming SQL goes through
  the guard before reaching the TUI, and query results never cross the socket.
- **MCP privacy mode (`gridpnt mcp`).** On by default and configurable only by
  the human in `connections.ini`. No cell values, `min`/`max` statistics,
  comments (unless opted in), or raw database error messages are returned to
  MCP or written to the local audit log. Privacy mode is **not** differential
  privacy: when free-form `run_query` is enabled, a hostile or prompt-injected
  agent can still infer individual facts slowly through `WHERE` row-count,
  error, or timing oracles. Disable free-form queries (`agent_queries = off`)
  and use least-privilege database views/masks when defending against hostile
  agents.
- **The person's own acts.** Giving an agent more (an allowance, a trusted
  certificate on an allowed connection, whole statements in the audit log)
  needs standard input to be a terminal and the connection's name typed;
  applying or rejecting an agent's proposal needs a terminal on standard
  input. This keeps out a script, a pipe and an MCP client. It is **not** a
  barrier against an agent that drives a real terminal of yours, which can
  type as you can. It covers only what gridpnt itself protects: an agent's
  allowance, what it is bound to, and settling proposals. Reading data and
  scripted set-up that gives an agent nothing more work without a terminal.
- **Billed services.** On a service that bills each statement or read, an
  agent's statements, and the document samples some stores learn fields
  from, need the `spend` power and `confirm: true`. A connection of a type
  such a service speaks (PostgreSQL, MySQL, SQL Server, CQL, MongoDB,
  Redis, libSQL) is taken to be billed, for an agent, unless its host is
  plainly the person's own (this machine, a private address, a local name),
  since the services' host names change; the person says otherwise with
  `billed = off`. On an allowed connection any change that lowers the
  gate (`on` to unset, `on` to `off`, unset to `off`, by `config set` or
  `config edit`) needs the name typed at a terminal. At the command line only a recognised billed service asks for
  `--yes`. A billed service reached by a private address or an internal
  name is not recognised, and counts as the person's own: mark it
  `billed = on`, and it is gated as a recognised one is. A Snowflake warehouse whose state cannot be told is warned
  about as a suspended one is. Listing the names in the catalog (tables,
  collections, keys) the first time, or from the cache, is not confirmed:
  those are metadata calls, which these services bill at metadata rates,
  and a Redis listing sends at most 1,100 commands in all. Refreshing a
  listing on a billed or may-be-billed connection, which an agent could
  repeat at will, needs the `spend` power and `confirm: true` as a
  statement does. `gridpnt status` says what the gate will do for each
  connection. See [AI agents](docs/agents.md).
- **An allowance is bound to the database its definition names.** A
  project's MCP configuration can set the environment of the `gridpnt mcp`
  it starts, so for a connection that allows an agent any power:
  - The target comes from the definition alone. Credentials (a token, key,
    user or password, AWS keys included) may still come from the
    environment or a profile; the account, host, project, region,
    database, schema, Snowflake role and warehouse, and the AWS profile
    (which picks the account) may not. A variable that would set one is
    refused at start-up, naming the setting to write instead, and a
    Snowflake profile's database, schema, role and warehouse are not used.
  - HTTP traffic goes through the proxy the definition names in `proxy`,
    or none. `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`, `NO_PROXY` (either
    case) are ignored, and programs gridpnt starts get none of them.
    This is for `gridpnt mcp` only: the grid, the command line and the
    language server are the person's own use, and follow the person's own
    proxy environment, unless the definition names a `proxy`, which they
    then use.
    One proxy serves the whole process, since some HTTP clients are built
    later, at a token refresh: the language server, which can open several
    connections, refuses a second one that names a different proxy.
    Changing `proxy` on such a connection needs its name typed at a
    terminal, as pointing it at another database does.
  - The definition, the allowance, `~/` paths and the default credential
    files are read from the folders the operating system reports, never
    from `HOME`, `USERPROFILE`, `APPDATA` or `XDG_CONFIG_HOME`.
  - The catalog cache is read and written only in the cache folder the
    operating system reports: the Local AppData folder the registry gives
    on Windows, `~/.cache/gridpnt` under the reported home on Linux and
    macOS, never where `GRIDPNT_HOME`, `XDG_CACHE_HOME` or `LOCALAPPDATA`
    point. No catalog cache, for any connection, stores comments: names
    and types only. On Linux and macOS the file is `0600`; on Windows it
    takes the permissions of the user's profile folder, which by default
    give access to the user, `SYSTEM` and the Administrators group only.

  Known limits: programs gridpnt starts read their own configuration from
  their own environment, `HOME` included: the `aws`, `az`, `gcloud`,
  `databricks` and `sf` command lines, the `duckdb` command line, SQLcl,
  `db2` and `clpplus`, `hdbsql` and `hdbuserstore`, and the mdbtools. And
  the variables that name a credential file are still honoured:
  `PGPASSFILE`, `MYSQL_CNF`, `GOOGLE_APPLICATION_CREDENTIALS`,
  `AWS_SHARED_CREDENTIALS_FILE`, `AWS_CONFIG_FILE`,
  `DATABRICKS_CONFIG_FILE` and `SNOWFLAKE_HOME`. A credential found that
  way is still sent only to the target the definition names. See
  [AI agents](docs/agents.md#privacy-mode).
- **Hardening.** No `unsafe` code (`#![forbid(unsafe_code)]`), OS trust-store
  TLS verification (`rustls-platform-verifier`), and zero telemetry. A
  connection that names a CA file (`ssl_ca`) trusts only that file's CAs,
  over its own protocol and over HTTPS alike; `tls_server_name` changes
  only the name the certificate must carry. A refused certificate stops
  the connection in the handshake, before credentials are sent, and its
  reason is read from the TLS library's error type.
