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
  from, need the `spend` power and `confirm: true`. Listing the names in the
  catalog (tables, collections, keys) is not confirmed: those are metadata
  calls, which these services bill at metadata rates, and a Redis listing
  sends a fixed number of `SCAN` calls at most. See
  [AI agents](docs/agents.md).
- **Hardening.** No `unsafe` code (`#![forbid(unsafe_code)]`), OS trust-store
  TLS verification (`rustls-platform-verifier`), and zero telemetry.
