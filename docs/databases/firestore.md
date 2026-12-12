# Google Cloud Firestore

Firestore is Google Cloud's serverless document database. gridpnt reads it
through its REST API, with a small JSON query that becomes a Firestore
structured query, sent to `runQuery`.

| | |
|---|---|
| Connection type | `firestore` |
| Query language | JSON query (a Firestore structured query) |
| Default port | 443 (HTTPS); 8080 for the emulator on this machine |
| Read-only on the server | Yes: gridpnt calls only `runQuery` and `listCollectionIds`, which cannot write |
| Write mode | Not available: gridpnt only reads from Firestore |
| Wizard | `gridpnt config set`, then choose `firestore`; or `gridpnt config set NAME --type firestore --project PROJECT` |

## Quick start

```ini
[app]
type = firestore
project = my-project
pin = users, orders      ; optional collection ids
```

Sign in once with Google's own tools, then open it:

```sh
gcloud auth application-default login
gridpnt app
```

## Sign-in methods

gridpnt borrows a Google access token, with the Datastore scope, from the
first of these it finds:

1. the connection's `credentials_file`;
2. `GOOGLE_OAUTH_ACCESS_TOKEN`;
3. the file named by `GOOGLE_APPLICATION_CREDENTIALS`, else the Application
   Default Credentials file that `gcloud` writes;
4. `gcloud auth print-access-token`.

The connection's own file comes first, so a least-privilege service
account set there is never overridden by your environment. A Google token
goes only to Google's API hosts (under `googleapis.com`) over HTTPS.
Whoever signs in needs a role that can read documents; a read-only one,
such as Cloud Datastore Viewer, is enough.

### Application Default Credentials

The usual choice on your own machine. Run
`gcloud auth application-default login` once; it writes
`~/.config/gcloud/application_default_credentials.json`
(`%APPDATA%\gcloud\application_default_credentials.json` on Windows), which
gridpnt reads, refreshing the token itself.

### Service account key file

For a dedicated identity, name a service account's JSON key on the
connection, or in `GOOGLE_APPLICATION_CREDENTIALS`:

```ini
[app]
type = firestore
project = my-project
credentials_file = ~/.config/gridpnt/firestore-reader.json
```

gridpnt signs the token request with the key itself. The file may also be
an `authorized_user` file such as the one `gcloud` writes; other kinds are
refused.

### Access token

`GOOGLE_OAUTH_ACCESS_TOKEN` holds a token you already have. It is used as
it is and not renewed.

### gcloud CLI

With none of the above, gridpnt runs `gcloud auth print-access-token`, so a
plain `gcloud auth login` works too.

### Emulator

The Firestore emulator never gets a Google token; gridpnt sends it
`Bearer owner`, the emulator's stand-in for an administrator. Point `host`
at it on this machine (`host = localhost:8080`), or set
`FIRESTORE_EMULATOR_HOST` as Google's own tools read it.

### Project

The project is `project` on the connection, else the `project_id` (or
`quota_project_id`) in the credentials file, else `GOOGLE_CLOUD_PROJECT`,
else `GCLOUD_PROJECT`.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `firestore` | required |
| `project` | Google Cloud project | the credentials file's, else `GOOGLE_CLOUD_PROJECT` or `GCLOUD_PROJECT` |
| `database` | Firestore database ID | `(default)` |
| `credentials_file` | Service account or `authorized_user` JSON file, used before anything in the environment | none |
| `host` | API address instead of `https://firestore.googleapis.com`: another `googleapis.com` endpoint, or the emulator on this machine | `FIRESTORE_EMULATOR_HOST`, else `https://firestore.googleapis.com` |
| `sslmode` | `require` (also `verify-full`), `prefer` or `disable` for `host` | HTTPS, or plain HTTP for this machine |
| `trust_server_certificate` | `on` skips certificate checks for `host`, never for Google's token endpoint | `off` |
| `pin` | Comma-separated top-level collection ids: the only ones listed | every collection |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from Firestore | `off` |
| `allow` | The powers `gridpnt mcp` may grant AI agents ([privacy mode](../connections.md#privacy-mode)) | `none` |

A `host` that is neither under `googleapis.com` nor on this machine is
refused, so a Google token cannot be sent elsewhere. Certificates are
checked against your operating system's trust store; see
[TLS](../connections.md#tls) and [Proxies](../connections.md#proxies).
`token`, `access_token`, `private_key`, `key` and other secrets are refused
in `connections.ini` ([Credentials](../connections.md#credentials)).

## What you can query

The catalog shows the top-level collections, then the fields of each with
their types, sampled from 50 documents when you open one. Sub-collections
are not listed; reach them in a query with `parent`.

A query is one JSON object:

```json
{"collection": "users", "select": ["name", "age"],
 "where": [["age", ">=", 18], ["country", "==", "FR"]],
 "orderBy": [["age", "desc"]], "limit": 20}
```

- `collection` names a collection; `collectionGroup` instead searches every
  collection with that id. `parent` is the document a sub-collection is
  under, such as `"users/alice"`.
- `select` lists the fields to return; `limit` and `offset` are whole
  numbers.
- `where` is a list of conditions that must all hold, each
  `[field, operator, value]`. The operators are `==`, `!=`, `<`, `<=`,
  `>`, `>=`, `in`, `not-in`, `array-contains` and `array-contains-any`.
  `is-null`, `is-not-null`, `is-nan` and `is-not-nan` take no value:
  `["nick", "is-null"]` asks for a null field, as `["nick", "==", null]`
  does, and `["score", "is-nan"]` for a number that is NaN.
- Values are typed: a whole number is an integer, any other number a
  double; strings, `true`, `false` and `null` are themselves; a list is an
  array; `{"timestamp": "2024-01-01T00:00:00Z"}`,
  `{"reference": "users/alice"}` and `{"bytes": "3q0="}` (base64) are what
  they say.
- `orderBy` is a list of `[field, "asc" | "desc"]`.

The read-only check refuses anything else: unknown or repeated keys,
values of the wrong type, operators outside the list, and paths that could
leave their collection or the database (`..`, empty segments, absolute
paths, URLs). gridpnt sends a structured query built from the checked
object, never the text itself. See [Safety](../safety.md).

## Notes

- **Cost.** Firestore bills each document gridpnt reads, the sample the
  catalog reads to learn fields included. The grid's footer says so the
  first time browsing reads one. An agent needs the `spend` power and
  `confirm: true` for every query and for that sample; without them the
  catalog lists no fields and says the fields were not sampled (see
  [AI agents](../agents.md)). `gridpnt lsp` never reads the sample: it
  offers fields the grid or an agent has already read.
- **Limits.** The query asks Firestore for one document past the row cap
  (10,000 rows, a preview 1,000), and the reply is read one document at a
  time, stopping there or at 16 MiB.
- **Cancel.** Firestore has no cancel request. `Ctrl-c` stops reading and
  drops the connection, which ends the stream on the server.
- **Values.** `__name__` comes first: the document's id, or its full path
  in a collection-group query. Then each field is a column. Timestamps
  show as text; maps, arrays and geopoints as JSON.
- **Indexes.** Firestore refuses some combinations of filters and order
  until you create a composite index for them; its error says which.
- **The catalog is remembered** between runs. Press `R` on a collection to
  re-read it.

## See also

- [Firebase Realtime Database](firebase-rtdb.md), Firebase's other
  database.
- [Google Cloud Spanner](spanner.md), which signs in the same way.
