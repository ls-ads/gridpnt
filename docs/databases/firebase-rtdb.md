# Firebase Realtime Database

The Firebase Realtime Database is a JSON tree, hosted by Google. gridpnt
reads it through the database's REST API, with plain `GET`s of
`<path>.json` and only the documented query parameters.

| | |
|---|---|
| Connection type | `firebase` (also `rtdb`, `firebase-rtdb`) |
| Query language | JSON query: a path and the REST API's filters |
| Default port | 443 (HTTPS); 9000 for the emulator on this machine |
| Read-only on the server | Yes: gridpnt sends only `GET`s, which never write, and no method override |
| Write mode | Not available: gridpnt only reads from the Firebase Realtime Database |
| Wizard | `gridpnt config set`, then choose `firebase`; or `gridpnt config set NAME --type firebase --database NAME --region REGION` |

## Quick start

```ini
[rtdb]
type = firebase
database = my-project-default-rtdb
region = europe-west1                        ; leave out for us-central1
credentials_file = ~/keys/rtdb-viewer.json   ; a service account's key
```

The database's address comes from its name and region:
`https://<database>.firebaseio.com` in `us-central1`, else
`https://<database>.<region>.firebasedatabase.app`. Then open it:

```sh
gridpnt rtdb
```

## Sign-in methods

gridpnt sends a Google OAuth access token with each request, from the
first of these it finds:

1. the connection's `credentials_file`, a service account key or an
   `authorized_user` file;
2. `FIREBASE_DATABASE_TOKEN`, an access token used as it is;
3. `GOOGLE_OAUTH_ACCESS_TOKEN`;
4. the file named by `GOOGLE_APPLICATION_CREDENTIALS`, else the Application
   Default Credentials file that `gcloud` writes;
5. `gcloud auth print-access-token`.

A token goes only to the database's own host over HTTPS
(`<name>.firebaseio.com` or `<name>.<region>.firebasedatabase.app`); any
other `host` is refused.

### Service account

The safest identity: a service account holding only the Firebase Realtime
Database Viewer role, named in `credentials_file` or
`GOOGLE_APPLICATION_CREDENTIALS`. gridpnt signs the token request with the
key itself, asking for the `firebase.database` and `userinfo.email`
scopes. The connection's own file comes first, so it is never overridden
by your environment.

### Your Google account

With Application Default Credentials, gridpnt reads as you, and the
database's Security Rules decide what you see. Sign in with the scopes
the database reads:

```sh
gcloud auth application-default login --scopes=https://www.googleapis.com/auth/firebase.database,https://www.googleapis.com/auth/userinfo.email,https://www.googleapis.com/auth/cloud-platform
```

Without any file, gridpnt falls back to `gcloud auth print-access-token`.

### Access token

`FIREBASE_DATABASE_TOKEN` holds an OAuth 2.0 access token you already
have; it is used as it is and not renewed. Legacy database secrets are not
supported, and are refused in `connections.ini` along with `token`,
`access_token`, `key` and the like. See
[Credentials](../connections.md#credentials).

### Emulator

Point `host` at the emulator on this machine (`host = localhost:9000`), or
set `FIREBASE_DATABASE_EMULATOR_HOST`. `database` names the emulator's
database. The emulator gets no token unless `FIREBASE_DATABASE_TOKEN` is
set.

## Settings

| Setting | What it does | Default |
|---|---|---|
| `type` | `firebase`, `rtdb` or `firebase-rtdb` | required |
| `database` | The database's name, such as `my-project-default-rtdb`: lower-case letters, digits and `-` | required unless `host` is set |
| `region` | The database's region, such as `europe-west1`, when it is not `us-central1` | none |
| `host` | The database's URL, or the emulator's address | `FIREBASE_DATABASE_EMULATOR_HOST`, else built from `database` and `region` |
| `credentials_file` | Service account or `authorized_user` JSON file, used before anything in the environment | none |
| `sslmode` | `require` (also `verify-full`), `prefer` or `disable` for `host` | HTTPS, or plain HTTP for this machine |
| `trust_server_certificate` | `on` skips the certificate check, for tests only | `off` |
| `pin` | Comma-separated paths to list instead of the root's keys, such as `users, chats/public` | the root's keys |
| `env` | Label shown in the status line ([environment labels](../connections.md#environment-labels)) | none |
| `write` | `on` is refused: gridpnt only reads from the Firebase Realtime Database | `off` |
| `allow` | The powers `gridpnt mcp` may grant AI agents ([privacy mode](../connections.md#privacy-mode)) | `none` |

Certificates are checked against your operating system's trust store; see
[TLS](../connections.md#tls) and [Proxies](../connections.md#proxies).

## What you can query

The catalog shows the root's keys, read with `shallow=true` so that only
keys come back, or the pinned paths. Under each are the fields that a
sample of 20 children holds.

A query is one JSON object naming a node, whose children become rows:

```json
{"path": "users", "orderBy": "age", "startAt": 18, "limitToFirst": 10}
```

- `path` is required (`""` for the root).
- `orderBy` is `$key`, `$value`, `$priority` or a child path such as
  `address/city`.
- `startAt`, `endAt` and `equalTo` take a string, number or boolean.
- `limitToFirst` or `limitToLast` take a whole number from 1.

Every other key is refused, so nothing that changes what a request does
(`print`, `callback`, `format`, `shallow`, a method override) can be
written. A path segment may not hold `. $ # [ ] /`, `?`, `%`, `\` or
control characters, so a path can never climb out with `..` or reach a
special location. See [Safety](../safety.md).

Filtering by a child needs an `.indexOn` rule for it in the database's
rules; without one the database refuses the query.

## Notes

- **Cost.** The Firebase Realtime Database bills the data each read
  downloads, the sample the catalog reads to learn fields included. The grid's footer says so the
  first time browsing reads one. An agent needs the `spend` power and
  `confirm: true` for every query and for that sample; without them the
  catalog lists only `$key` and says the fields were not sampled (see
  [AI agents](../agents.md)). `gridpnt lsp` never reads the sample: it
  offers fields the grid or an agent has already read.
- **Limits.** Each query asks for one child past the row cap
  (`limitToFirst`, or `limitToLast` when the query reads from the end),
  lowering but never raising its own limit, and ordered by key unless it
  names an order. A reply larger than 64 MiB is refused rather than read.
- **Timeout and cancel.** Each request carries `timeout`, so the database
  stops reading at gridpnt's time limit. `Ctrl-c` stops gridpnt waiting at
  once; the request itself goes on until the database answers or that time
  limit passes.
- **Rows.** Each child is a row: `$key`, then `$value` when the child is a
  plain value, then the fields of children that are objects, in name
  order. Nested objects show as JSON. Rows are sorted as the database
  orders them.
- **Privacy.** Field names are stored keys, and often data (user ids,
  encoded emails), so agents in privacy mode see them by position, while
  `$key` and `$value` keep their names. For the same reason the catalog is
  never written to disk. See [privacy mode](../connections.md#privacy-mode).

## See also

- [Google Cloud Firestore](firestore.md), Firebase's document database.
