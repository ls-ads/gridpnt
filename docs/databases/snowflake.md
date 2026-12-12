# Snowflake

gridpnt reads Snowflake through its SQL REST API (`/api/v2/statements`) over
HTTPS, with no driver to install. Browsing the catalog never wakes a
warehouse.

| | |
|---|---|
| Connection type | `snowflake` |
| Query language | SQL (Snowflake dialect) |
| Read-only on the server | No: the SQL API has no read-only session, so use a read-only role |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config set`, then choose `snowflake`; or `gridpnt config set NAME --type snowflake --account ORG-ACCOUNT` |

## Quick start

With a connection you already use in the Snowflake CLI:

```ini
[sf_prod]
type = snowflake
profile = prod            ; a connection in ~/.snowflake/connections.toml
```

Or on its own, with a programmatic access token:

```ini
[sf_prod]
type = snowflake
account = myorg-prod      ; your account identifier
user = ANALYST_RO
warehouse = COMPUTE_WH    ; optional
role = ANALYST_RO         ; optional, but use a least-privilege read-only role
```

```sh
export SNOWFLAKE_TOKEN=your-programmatic-access-token
gridpnt sf_prod
```

The account identifier is `orgname-accountname`, or an account locator with
its region, such as `xy12345.us-east-2.aws`. gridpnt reaches it at
`https://ACCOUNT.snowflakecomputing.com`, with any `_` in the name written as
`-`. `gridpnt config set` with no flags starts the wizard, which lists the
profiles it finds in `~/.snowflake`.

## Sign-in methods

Set `auth` to choose a method, or leave it at `auto`. With `auto`, gridpnt
uses the first of these that applies:

1. a profile whose `authenticator` is `programmatic_access_token` or `oauth`
   and that has a token: that kind of token;
2. a private key file: key-pair authentication;
3. a token from the profile or `SNOWFLAKE_TOKEN`: a programmatic access
   token;
4. `oauth_resource` on the connection: a Microsoft Entra ID token from the
   Azure CLI.

So with `auto`, a token in `SNOWFLAKE_TOKEN` is sent as a programmatic
access token. For an OAuth token there, set `auth = oauth`.

### Programmatic access token

`auth = pat` (or `programmatic_access_token`). The token comes from the
profile's `token`, or its `password` when its `authenticator` is
`programmatic_access_token`, else from `SNOWFLAKE_TOKEN`. Snowflake accepts
programmatic access tokens only from a user or account with a network
policy.

### Key pair (JWT)

`auth = keypair` (also `key_pair`, `jwt` or `snowflake_jwt`). gridpnt signs a
short-lived JWT itself from an unencrypted PKCS#8 PEM private key, so it
needs a `user` and a key file:

```ini
[sf_svc]
type = snowflake
account = myorg-prod
user = SVC_READER
auth = keypair
private_key_file = ~/.snowflake/svc_reader.p8
```

The key file may also come from the profile's `private_key_file` (or
`private_key_path`), or from `SNOWFLAKE_PRIVATE_KEY_FILE` (or
`SNOWFLAKE_PRIVATE_KEY_PATH`). Register the public key on the user first,
with `ALTER USER SVC_READER SET RSA_PUBLIC_KEY = '...'`. An encrypted key,
or a PKCS#1 key (`BEGIN RSA PRIVATE KEY`), is refused with the `openssl`
command that converts it. Each JWT lasts 50 minutes and is replaced after
45.

### OAuth token

`auth = oauth` sends a token you already hold, such as one from your
identity provider, as a Snowflake OAuth token. It comes from the profile's
`token`, or its `password` when its `authenticator` is `oauth`, else from
`SNOWFLAKE_TOKEN`. gridpnt does not renew it.

### Microsoft Entra ID (External OAuth)

`auth = azure` (also `entra` or `aad`) asks the Azure CLI
(`az account get-access-token`) for a token for the Entra application that
Snowflake trusts, named by `oauth_resource` or `SNOWFLAKE_OAUTH_RESOURCE`.
A value with a `/`, such as `api://snowflake-app/session:role:ANALYST_RO`,
is asked for as a scope, anything else as a resource. Run `az login` first;
gridpnt asks for a new token when one expires.

```ini
[sf_entra]
type = snowflake
account = myorg-prod
auth = azure
oauth_resource = api://snowflake-app/session:role:ANALYST_RO
```

### Profiles

gridpnt reads the Snowflake CLI's connection files,
`~/.snowflake/connections.toml` and `~/.snowflake/config.toml` (sections
`[NAME]` or `[connections.NAME]`), or the same files in `SNOWFLAKE_HOME`.
The profile is the connection's `profile`, else
`SNOWFLAKE_DEFAULT_CONNECTION_NAME`, else the files'
`default_connection_name`, else `default`. A profile named on the connection
that does not exist is an error.

From a profile gridpnt takes `account` or `host`, `user`, `warehouse`,
`role`, `database`, `schema`, `private_key_file`, `authenticator` and
`token`. Settings on the connection win over the profile, and these
variables fill in what both leave out: `SNOWFLAKE_ACCOUNT`,
`SNOWFLAKE_HOST`, `SNOWFLAKE_USER`, `SNOWFLAKE_WAREHOUSE`,
`SNOWFLAKE_ROLE`, `SNOWFLAKE_DATABASE` and `SNOWFLAKE_SCHEMA`.

A credential is never sent to another account. A profile's settings are
used only when the profile names the same account or host as the
connection, and the `SNOWFLAKE_*` credentials only when
`SNOWFLAKE_ACCOUNT` and `SNOWFLAKE_HOST` are unset or name the same one.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `snowflake` | required |
| `account` | Account identifier, such as `myorg-prod` or `xy12345.us-east-2.aws` | the profile's, else `SNOWFLAKE_ACCOUNT` |
| `host` | Full endpoint URL to use instead of the one made from `account`, such as a private link address | made from `account` |
| `profile` | Connection in `~/.snowflake/connections.toml` or `config.toml` | `SNOWFLAKE_DEFAULT_CONNECTION_NAME`, the files' default, else `default` |
| `user` | User name; needed for key-pair authentication | the profile's, else `SNOWFLAKE_USER` |
| `auth` | `auto`, `pat`, `keypair`, `oauth` or `azure` | `auto` |
| `private_key_file` (or `private_key_path`) | Unencrypted PKCS#8 PEM private key for key-pair authentication | the profile's, else `SNOWFLAKE_PRIVATE_KEY_FILE` |
| `oauth_resource` (or `scope`) | Entra scope or resource for `auth = azure` | `SNOWFLAKE_OAUTH_RESOURCE` |
| `warehouse` | Warehouse that runs queries; never used to browse the catalog | the profile's, else `SNOWFLAKE_WAREHOUSE`, else the user's default |
| `role` | Role for every statement | the profile's, else `SNOWFLAKE_ROLE`, else the user's default |
| `database` | Database that unqualified names resolve in | the profile's, else `SNOWFLAKE_DATABASE` |
| `schema` | Schema that unqualified names resolve in | the profile's, else `SNOWFLAKE_SCHEMA` |
| `pin` | Comma-separated `DATABASE` or `DATABASE.SCHEMA` names: the only parts of the catalog gridpnt lists | everything |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` allows confirmed writes and DDL in the terminal interface ([write mode](../connections.md#write-mode)) | `off` |
| `allow` | The powers `gridpnt mcp` may grant AI agents ([privacy mode](../connections.md#privacy-mode)) | `none` |

There are no TLS settings: certificates are checked against your operating
system's trust store ([TLS](../connections.md#tls)), and proxy variables are
honoured ([Proxies](../connections.md#proxies)). Plain `http://` in `host`
is refused except for `localhost` and `127.0.0.1`. `password`, `token`,
`private_key` and other secrets are refused in `connections.ini`
([Credentials](../connections.md#credentials)).

## What you can query

The catalog lists databases, schemas (without `INFORMATION_SCHEMA`), tables
and views, then columns with their types, `pk`, `not null` and
`fk -> target`. It comes from `SHOW` and `DESCRIBE` commands, which Snowflake
answers from its Cloud Services layer without a warehouse.

Queries are Snowflake SQL, one statement at a time:

```sql
SELECT o_orderpriority, count(*) AS orders
FROM SNOWFLAKE_SAMPLE_DATA.TPCH_SF1.ORDERS
GROUP BY o_orderpriority
ORDER BY o_orderpriority
```

The read-only check lets through `SELECT`, `WITH`, `VALUES`, `SHOW`,
`DESCRIBE` and `EXPLAIN`. It refuses writes, DDL, `USE`, `SET`, `CALL`,
`EXECUTE IMMEDIATE`, scripting blocks, `$$` strings, and `SYSTEM$` functions
other than a few that only read, such as `SYSTEM$TYPEOF` and
`SYSTEM$CLUSTERING_INFORMATION`. Every statement is also sent with
`MULTI_STATEMENT_COUNT = 1`, so Snowflake itself runs only one. The role's
privileges are the real limit, so use a read-only role. See
[the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads Snowflake SQL: `QUALIFY`, `SAMPLE`, time travel with
`AT` and `BEFORE`, `LATERAL FLATTEN`, `MATCH_RECOGNIZE`, `CONNECT BY`,
`@stage` paths, and the `:path` of semi-structured values with `::` casts.
Snowflake reads a bare name in upper case, so a catalog name with
lower-case letters completes in double quotes, and a code action that
quotes a bare name writes it in upper case. The `INFORMATION_SCHEMA`
and `SNOWFLAKE.ACCOUNT_USAGE` views are offered with what each holds, and
never flagged unknown. Code actions add `LIMIT 100` to a query with no
limit, write a limit as `TOP` or `FETCH FIRST` and back, and write
`x::type` as `CAST(x AS type)` and back. Functions are read with
`SHOW FUNCTIONS`.

The language server never resumes a suspended warehouse. The first
statement it sends asks for the server's version; when the warehouse is
suspended, gridpnt refuses it. Once a statement it sends for functions
fails, at the start or later because the warehouse was suspended, the
language server reads no more functions for the rest of the session. Its
catalog needs no warehouse. See [Your editor](../editor.md#sql).

## Notes

- **Browsing is free.** Catalog commands are sent without a warehouse, so
  they never resume one.
- **Resuming a warehouse costs credits.** When the connection's warehouse
  is suspended, the query that would resume it is not sent: gridpnt says
  so, and running the query again goes ahead. gridpnt asks the warehouse's
  state before every query, so one that has suspended itself since is
  warned about again.
- **Limits.** A result keeps the first 10,000 rows or about 16 MiB, and the
  status line says TRUNCATED when it is cut short. Each statement carries
  gridpnt's 10-minute timeout, and `Ctrl-c` or the timeout cancels it on the
  server.
- **Query history.** Every statement carries the query tag `gridpnt`, so
  you can find gridpnt's queries in Snowflake's query history.
- **Values.** `NUMBER` values stay exact, binary values are shown as hex
  (`X'DEADBEEF'`), `VARIANT`, `OBJECT` and `ARRAY` values as one-line JSON,
  and dates, times and timestamps as text, with the offset for
  `TIMESTAMP_TZ`.
- **The catalog is remembered** between runs. Press `R` to re-read part of
  it.

## See also

- [Apache Iceberg REST catalogs](iceberg.md), for Iceberg tables in Apache
  Polaris.
- [Databricks](databricks.md).
