# Salesforce

gridpnt reads a Salesforce org through its REST API, one SOQL `SELECT` at a
time, signed in through the Salesforce CLI (`sf`) or with an access token
you already have. Every request is a `GET`, and the token goes only to
Salesforce's own hosts.

| | |
|---|---|
| Connection type | `salesforce` (also `sfdc`) |
| Query language | SOQL: one `SELECT` |
| Read-only on the server | Only with a read-only user: a profile and permission sets that grant only Read on the objects |
| Write mode | Not available: gridpnt only reads from Salesforce |
| Wizard | `gridpnt config add`, then choose `salesforce`; or `gridpnt config add NAME --type salesforce --org ALIAS` |

## Quick start

Log in to the org with the Salesforce CLI once, under an alias:

```sh
sf org login web --alias my-org
```

Then name that alias on the connection:

```ini
[crm]
type = salesforce
org = my-org                   ; an alias or username the `sf` CLI knows
pin = Account, Contact, Opportunity
```

```sh
gridpnt crm
```

gridpnt asks the CLI for the org's address and a fresh token each time it
connects, so nothing is stored in `connections.ini`
([Credentials](../connections.md#credentials)). `gridpnt config add` with
no flags starts the wizard; choose `salesforce` and it asks for the alias,
or for the instance URL when you have none.

## Sign-in methods

### Salesforce CLI (`org`)

The usual way, with any login the Salesforce CLI supports, including your
browser's single sign-on.

- `org` (or `target_org`) is the alias or username you logged in with:
  letters, digits and `@ . _ + -`, not starting with `-`.
- gridpnt runs `sf org display --target-org ORG --json` for the org's
  instance URL and API version (which also renews an expired login), then
  `sf org auth show-access-token --target-org ORG --json` for the token.
  With an older CLI that has no `show-access-token`, it takes the token
  that `org display` shows instead.
- Only the alias or username is passed to `sf`, as one argument. The token
  stays in memory and is never printed or written to a log.
- When Salesforce refuses the token (HTTP 401), gridpnt asks the CLI once
  more and tries again.
- For a sandbox, log in at its login address, as in
  `sf org login web --alias dev --instance-url https://test.salesforce.com`.

### Access token (`instance_url`)

For a token you got some other way, such as from a connected app of your
own:

```ini
[crm_token]
type = salesforce
instance_url = https://acme.my.salesforce.com
```

```sh
export SF_ACCESS_TOKEN='your-access-token'
gridpnt crm_token
```

The token is used as it is and not renewed, so a session that expires
needs a new one. Set `org` or `instance_url`, not both.

### Where the token may go

gridpnt sends a token only over HTTPS to Salesforce's hosts: names ending
in `.salesforce.com` (My Domain, sandbox and instance hosts),
`.salesforce.mil` (Government Cloud Plus) or `.sfcrmproducts.cn`
(Salesforce on Alibaba Cloud). Hosts under `.force.com`, which serve
Lightning pages, Visualforce and Sites, are refused, and so is an
`instance_url` with a path. A test server on this machine is allowed.

### When sign-in fails

| Message | What to do |
|---|---|
| `the Salesforce CLI (sf) was not found on PATH` | Install the Salesforce CLI, or use `instance_url` with `SF_ACCESS_TOKEN`. |
| `Salesforce CLI: ...` | The CLI's own message, such as an alias it does not know. Run `sf org login web --alias ALIAS`. |
| `Salesforce needs SF_ACCESS_TOKEN for instance_url` | Export the token, or use `org` instead. |
| `refusing to send a Salesforce token to HOST` | The org's address is not a Salesforce host; use its `https://DOMAIN.my.salesforce.com` address. |
| `[Salesforce INVALID_SESSION_ID]` | The token has expired or was revoked. With `org`, log in again with `sf org login web`; with `instance_url`, export a new token. |

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `salesforce` or `sfdc` | required |
| `org` | Salesforce CLI alias or username (`target_org` works too) | `org` or `instance_url` is required |
| `instance_url` | The org's address, such as `https://acme.my.salesforce.com`, for a token in `SF_ACCESS_TOKEN` | `org` or `instance_url` is required |
| `api_version` | REST API version, such as `62.0` | the CLI's version for the org, else `62.0` |
| `sslmode` | Matters only for a test server on this machine: an org is always reached over HTTPS | HTTPS |
| `trust_server_certificate` | `on` accepts any certificate, for a test server only | `off` |
| `pin` | Comma-separated object API names: the only objects the catalog lists | every queryable object |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | Refused: gridpnt only reads from Salesforce | `off` |
| `agent_privacy`, `agent_comments`, `agent_queries` | What AI agents may see and run ([privacy mode](../connections.md#privacy-mode)) | `on`, `off`, `on` |

`token`, `access_token`, `password`, `security_token`, `client_secret`,
`consumer_secret`, `refresh_token` and `sfdx_auth_url` are refused.
Certificates are checked against your operating system's trust store
([TLS](../connections.md#tls)), and proxy variables such as `HTTPS_PROXY`
are honoured ([Proxies](../connections.md#proxies)); the `sf` program
follows its own proxy settings.

## What you can query

The catalog lists the objects you may query, by API name, with their
labels, and under each object its fields with their types, such as
`string(80)`, `reference(Account)`, `currency(18,2)` and `picklist`.

A query is one SOQL `SELECT`. Relationship queries are reads, so parent
fields, child subqueries in the field list and semi-joins in `WHERE` all
work:

```sql
SELECT Name, Industry, Owner.Name,
       (SELECT LastName, Email FROM Contacts)
FROM Account
WHERE AnnualRevenue > 1000000
ORDER BY Name
LIMIT 50
```

- Columns follow the `SELECT`. A parent's fields become dotted columns,
  such as `Owner.Name`, and a child subquery's records are one JSON cell,
  as are compound fields such as an address.
- `SELECT COUNT() FROM Account` gives one `count` row.
- Previewing an object runs `SELECT FIELDS(STANDARD) FROM OBJECT LIMIT 200`,
  and `Y` copies a `SELECT` of the fields you pick.

The read-only check refuses anything but one `SELECT`: Apex DML (`INSERT`,
`UPDATE`, `DELETE`, `UPSERT`, `MERGE`, `UNDELETE`), SOSL's `FIND`, a second
`SELECT` outside parentheses, and the clauses that change records as they
read them: `FOR VIEW` and `FOR REFERENCE` (which set last-viewed dates),
`UPDATE TRACKING` and `UPDATE VIEWSTAT` (which update Knowledge article
statistics) and `FOR UPDATE` (which locks records). It refuses the words
`FOR`, `UPDATE` and `SET` anywhere outside a string, so a clause added to
SOQL later is refused too. SOQL has no comments, double quotes or `;`, so
those are refused, as is any character SOQL does not use outside a
string. See [the read-only check](../safety.md#the-read-only-check).

## In your editor

`gridpnt lsp` reads SOQL, and completion follows relationships through the
catalog's reference fields: after `Owner.` it offers the fields of the
object that `OwnerId` points to, a field's name also offers the queried
object's relationships, such as `Owner`, and a subquery such as
`(SELECT ... FROM Contacts)` offers the fields of the child relationship's
object. Hover on a relationship names the objects it leads to, and on a
field read through one, its type and object.

Date literals such as `LAST_N_DAYS:7` complete, and date-times and amounts
written bare, such as `2024-01-01T00:00:00Z` and `USD5000`, read as
values. A code action writes `FIELDS(ALL)`, `FIELDS(STANDARD)` or
`FIELDS(CUSTOM)` out as the fields it stands for, and another adds
`LIMIT 100`. SOQL cannot quote a name and writes an alias without `AS`, so
a new alias must be a plain word, and `AS` is an error. Functions come
from a built-in list. See [Your editor](../editor.md#sql).

## Notes

- **Rows.** gridpnt follows a query's result pages only until it has one
  record past the row cap (10,000), and reads no further, so a longer
  answer shows as TRUNCATED. It follows a next page only when Salesforce
  points to a later page of the same query on the same org.
- **API limits.** Each page, object list and describe is one API request,
  which counts towards your org's daily allowance.
- **Cancel.** `Ctrl-c` stops gridpnt waiting at once and asks for no
  further page; a page already asked for goes on until Salesforce answers
  or the 10-minute timeout closes its connection. Salesforce frees the
  query's cursor itself.
- **Values** keep the types Salesforce sends: numbers as numbers, `true`
  and `false`, and dates and times as text.
- **Errors** start with `[Salesforce CODE]`, Salesforce's own error code,
  such as `[Salesforce INVALID_FIELD]`, or `[Salesforce http_STATUS]`.
- **The catalog is remembered** between runs. Press `R` on an object to
  re-read it.

## See also

- [Microsoft Dataverse](dataverse.md), for Dynamics 365 and Power Apps
  data.
