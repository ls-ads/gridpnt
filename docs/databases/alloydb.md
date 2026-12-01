# AlloyDB

AlloyDB for PostgreSQL is Google Cloud's PostgreSQL-compatible database.
gridpnt reaches it with its PostgreSQL client, at an instance's address or
through the AlloyDB Auth Proxy on your machine, so the
[PostgreSQL](postgresql.md) page applies; this page covers what differs.

| | |
|---|---|
| Connection type | `alloydb` |
| Query language | SQL (PostgreSQL dialect) |
| Default port | 5432 |
| Read-only on the server | Yes: the session starts read-only and every query runs in a `READ ONLY` transaction |
| Write mode | Supported with `write = on` |
| Wizard | `gridpnt config add NAME --type alloydb --host HOST --database DB` (flags only: the interactive list does not offer it) |

## Quick start

With the AlloyDB Auth Proxy running on your machine, which encrypts the
connection and checks the instance for you:

```ini
[alloy]
type = alloydb
host = 127.0.0.1
database = postgres
user = reader
```

The password comes from `PGPASSWORD` or `~/.pgpass`, as for PostgreSQL.
`type = alloydb` behaves exactly like `type = postgres`; the name only
records what the connection points at.

## Sign-in methods

### Password

A database user's password, from `PGPASSWORD` or `~/.pgpass`
([details](postgresql.md#password)).

### IAM through the Auth Proxy

Run the AlloyDB Auth Proxy with automatic IAM sign-in (its
`--auto-iam-authn` option) and set `user` to the IAM user's database user
name. The proxy signs in for you, so gridpnt sends no password to
`127.0.0.1`.

gridpnt has no AlloyDB token command of its own: with `auth = gcloud` it
asks Cloud SQL's `gcloud sql generate-login-token`. A token you fetch
yourself can go in `PGPASSWORD`; gridpnt sends it as the password, only
over TLS or to this machine.

## Settings

Every [PostgreSQL setting](postgresql.md#settings) applies, with
`type = alloydb`.

To connect to an instance's address instead of the proxy, gridpnt needs
TLS with a certificate it can check: save the cluster's CA certificate as a
PEM file and name it in `sslrootcert`, and put the name the certificate
carries in `tls_server_name` when it is not the address you connect to.

## What you can query

As on PostgreSQL: schemas, tables and views, columns with their keys, and
PostgreSQL SQL. See [Safety](../safety.md) for what the read-only check
refuses.

## Notes

- Limits, cancel and value display work as on PostgreSQL.
- On `127.0.0.1` an unset `sslmode` means `prefer`, so gridpnt talks to the
  proxy without TLS unless the proxy offers it. The proxy encrypts the rest
  of the way.

## See also

- [PostgreSQL](postgresql.md), including Google Cloud SQL sign-in.
