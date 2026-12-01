# Your editor

Two commands connect gridpnt to the editor you already use. `gridpnt run`
sends SQL from the editor to a running gridpnt. `gridpnt lsp` is a
language server for every query language gridpnt connects to: it marks
the statements gridpnt would refuse, completes names from your catalog,
and sends the statement you choose to the gridpnt beside your editor. For
SQL and the JSON query languages, such as MongoDB's, it does more: see
[What each language gets](#what-each-language-gets).

## Run SQL from your editor

Open gridpnt in one terminal, or one tmux pane, and send SQL to it from your
editor or from any other terminal:

```sh
echo 'select 1' | gridpnt run
gridpnt run query.sql
gridpnt run --to work query.sql       # the gridpnt showing the connection called work
gridpnt run --to pid:12345 query.sql  # one gridpnt in particular
```

`gridpnt run` reads the SQL from the file you name, or from standard input
when you name none (or name `-`), and leaves out a
[`gridpnt:` directive](#the-directive) on its first line. The running
gridpnt checks it with the same
[read-only check](safety.md#the-read-only-check) and runs it as if you had
typed it at `:`. The results appear in gridpnt, not in your editor.

When gridpnt accepts the SQL, `gridpnt run` prints nothing and exits with
status 0. When it refuses it, `gridpnt run` prints the reason and exits
with status 1. On a connection in [write mode](connections.md#write-mode),
a write opens the usual confirmation in gridpnt, where you type the
connection's name.

### Choosing a gridpnt

- With one gridpnt running, the SQL goes there.
- `--to NAME` chooses the gridpnt showing that connection (or that file,
  by its file name). If the name itself starts with `pid:` or `name:`,
  write `--to name:NAME` to match it as it is.
- `--to pid:NUMBER` chooses one process. Press `?` in gridpnt to see its
  own `--to pid:NUMBER` at the top of the help.
- When several match, `gridpnt run` lists their `--to` choices and sends
  nothing. Inside tmux it first looks at the window you are in: if exactly
  one of them is in that window, the SQL goes there.

### Editor set-ups

Any editor that can pipe text to a command works. In Neovim, these send
the paragraph under the cursor, or the selected lines:

```lua
vim.keymap.set("n", "<leader>r", "vip:w !gridpnt run<CR>")
vim.keymap.set("x", "<leader>r", ":w !gridpnt run<CR>")
```

In Vim, the same in your `.vimrc`:

```vim
nnoremap <leader>r vip:w !gridpnt run<CR>
xnoremap <leader>r :w !gridpnt run<CR>
```

In Helix, select the SQL and run `:pipe-to gridpnt run`. In Emacs, select
it and use `M-|` (`shell-command-on-region`) with `gridpnt run`.

With the [language server](#the-language-server) running, its Run lens
and the `gridpnt.run` command do the same for the statement under the
cursor, in any query language.

### How it is kept private

A running gridpnt listens on this machine only (`127.0.0.1`), on a port
the system picks, and writes the port and a random 256-bit secret to a
file only you can read. `gridpnt run` reads that file and sends the secret
with the SQL, so another user on the same machine can reach the port but
cannot use it. Nothing comes back but `sent` or a refusal: results never
leave the gridpnt screen. A request larger than 4 MiB is refused.

The file goes when gridpnt quits, and files left by a gridpnt that stopped
without tidying up are removed the next time `gridpnt run` looks.
[Files](cli.md#files) says where they live. If gridpnt cannot listen, it
works as usual; only `gridpnt run` cannot reach it.

## The language server

`gridpnt lsp` speaks the Language Server Protocol on standard input and
output, so any editor with an LSP client can start it. One server serves
every document you open, in every query language gridpnt connects to, and
knows every connection in `connections.ini`.

```sh
gridpnt lsp           # each document chooses its own connection
gridpnt lsp work      # documents use work unless they choose another
gridpnt lsp shop.db   # the same, with a file
```

The target is optional. Without one, a document has no connection until
it names one in a [directive](#the-directive) or you choose one with a
[command](#commands). Until then it is still checked and outlined, in the
language its file name or your editor gives it, but completion has no
catalog to draw on.

With a target, a document in the target's query language uses it unless
it chooses another connection. A document in another query language, such
as a `.cypher` file beside your SQL, does not: it has no connection until
it chooses one. When the target is a connection, the server starts even
if the database cannot be reached (offline, or signed out), and answers
from the catalog cache. A SQLite, DuckDB or Access file is opened
directly, and the server does not start if it cannot open it.

The server reads `connections.ini` when it starts, so restart it to pick
up a connection you have added since. It exits with status 0 when the
editor shuts it down properly (a `shutdown` request before `exit`) or
closes its input, and with status 1 when `exit` comes without `shutdown`,
as the protocol asks.

### Starting it from your editor

Each set-up below starts `gridpnt lsp` with no target. To give documents a
default connection, add its name, or a file, after `lsp`.

#### Neovim

Neovim 0.11 or newer:

```lua
vim.lsp.config("gridpnt", {
  cmd = { "gridpnt", "lsp" }, -- or { "gridpnt", "lsp", "work" }
  filetypes = { "sql", "mysql", "plsql", "cypher", "sparql" },
})
vim.lsp.enable("gridpnt")
```

Neovim has no filetype for most other query languages. Give one to the
extensions you use, and add it to `filetypes`; gridpnt reads the language
from the extension itself:

```lua
vim.filetype.add({ extension = { kql = "kql", promql = "promql" } })
```

These add `:GridpntConnection NAME` and `:GridpntDialect NAME`, which
choose the current document's connection or dialect, and a key that runs
the statement under the cursor:

```lua
-- Send one of gridpnt's commands for the current document.
local function gridpnt(command, argument)
  local client = vim.lsp.get_clients({ bufnr = 0, name = "gridpnt" })[1]
  if not client then
    return
  end
  -- gridpnt.run takes the cursor's position, in the server's encoding.
  argument = argument
    or vim.lsp.util.make_position_params(0, client.offset_encoding).position
  client:exec_cmd({
    title = command,
    command = command,
    arguments = { vim.uri_from_bufnr(0), argument },
  })
end

vim.api.nvim_create_user_command("GridpntConnection", function(opts)
  gridpnt("gridpnt.useConnection", opts.args)
end, { nargs = 1 })
vim.api.nvim_create_user_command("GridpntDialect", function(opts)
  gridpnt("gridpnt.useDialect", opts.args)
end, { nargs = 1 })
vim.keymap.set("n", "<leader>R", function()
  gridpnt("gridpnt.run")
end)
```

In Neovim 0.12, `vim.lsp.codelens.enable()` also shows the Run lens above
each statement, and `vim.lsp.codelens.run()` runs the one on the cursor's
line.

#### VS Code

VS Code starts a language server only from an extension, and gridpnt has
no extension of its own yet. This small one starts `gridpnt lsp`. Put two
files in a folder of their own. `package.json`:

```json
{
  "name": "gridpnt-lsp",
  "publisher": "local",
  "version": "0.0.1",
  "engines": { "vscode": "^1.82.0" },
  "main": "./extension.js",
  "activationEvents": ["onStartupFinished"],
  "dependencies": { "vscode-languageclient": "^9.0.1" }
}
```

`extension.js`:

```js
const { LanguageClient } = require("vscode-languageclient/node");

let client;

exports.activate = () => {
  client = new LanguageClient(
    "gridpnt",
    "gridpnt",
    // No `transport`: one adds a flag such as --stdio, which gridpnt refuses.
    { command: "gridpnt", args: ["lsp"] },
    {
      documentSelector: [
        { language: "sql" },
        { pattern: "**/*.{cypher,kql,promql,sparql}" },
      ],
    },
  );
  return client.start();
};

exports.deactivate = () => client?.stop();
```

Add the extensions of any other query language you use to the `pattern`.
Then, in that folder, fetch its one dependency, package it, and install
the package:

```sh
npm install
npx @vscode/vsce package --allow-missing-repository --skip-license
code --install-extension gridpnt-lsp-0.0.1.vsix
```

VS Code shows the Run lens above each statement, and offers the dialect
actions among its code actions.

#### Helix

In `languages.toml`:

```toml
[language-server.gridpnt]
command = "gridpnt"
args = ["lsp"]

[[language]]
name = "sql"
language-servers = ["gridpnt"]
```

Of gridpnt's query languages, Helix knows SQL. For another, add a
`[[language]]` of your own that lists its `file-types` and
`language-servers = ["gridpnt"]`. In Helix, choose a document's connection
with a [directive](#the-directive), and send a statement with
`:pipe-to gridpnt run` as above.

#### Zed

Zed starts a language server only from an extension, and gridpnt has no
extension of its own yet. This small dev extension starts `gridpnt lsp`
for SQL files, alongside Zed's SQL extension, which you need installed
too. Building it needs Rust, installed with rustup. Make a folder with
three files. `extension.toml`:

```toml
id = "gridpnt"
name = "gridpnt"
version = "0.0.1"
schema_version = 1
authors = ["Your Name"]
description = "Starts gridpnt's language server"
repository = "https://github.com/ls-ads/gridpnt"

[language_servers.gridpnt]
name = "gridpnt"
languages = ["SQL"]
```

`Cargo.toml`:

```toml
[package]
name = "gridpnt-zed"
version = "0.0.1"
edition = "2021"

[lib]
crate-type = ["cdylib"]

[dependencies]
zed_extension_api = "0.7.0"
```

`src/lib.rs`:

```rust
use zed_extension_api as zed;

struct Gridpnt;

impl zed::Extension for Gridpnt {
    fn new() -> Self {
        Gridpnt
    }

    fn language_server_command(
        &mut self,
        _server: &zed::LanguageServerId,
        worktree: &zed::Worktree,
    ) -> zed::Result<zed::Command> {
        let command = worktree
            .which("gridpnt")
            .ok_or("gridpnt is not on your PATH")?;
        Ok(zed::Command {
            command,
            args: vec!["lsp".into()],
            env: Vec::new(),
        })
    }
}

zed::register_extension!(Gridpnt);
```

Then run `zed: install dev extension` from the command palette and choose
the folder. Choose a document's connection with a
[directive](#the-directive).

#### Emacs

With Eglot:

```elisp
(with-eval-after-load 'eglot
  (add-to-list 'eglot-server-programs
               '(sql-mode . ("gridpnt" "lsp"))))
```

### Which connection and dialect a document uses

A document has a connection, whose catalog it completes from and whose
`write` setting its checks follow, and a dialect, the query language it is
written in. gridpnt settles each on its own, from the first of these that
gives one:

1. What you chose for the document since the server started, with the
   `gridpnt.useConnection` or `gridpnt.useDialect` [command](#commands).
   A connection chosen this way brings its dialect.
2. The [directive](#the-directive) on the document's first line. A
   connection named there brings its dialect too.
3. The target `gridpnt lsp` was started with, as long as the document's
   language, as the steps above or step 4 give it, is the target's.
4. The file's extension (see [Dialects](#dialects)), or else the editor's
   name for the document's language. This step gives a dialect only.
5. Generic SQL, with no connection.

So under `gridpnt lsp work`, a `.sql` file uses `work` and its dialect,
while a `.cypher` file beside it is Cypher with no connection.

Hover over a document's directive line to see what gridpnt settled on:
the dialect, the connection and whether it can write, and which step
chose the dialect.

gridpnt never switches a dialect by itself. When a statement looks written
in another dialect, such as Cypher in a `.sql` file, the editor's code
actions offer that dialect, either for this session or as a directive
written on the first line, which keeps any connection the directive
already names. When a document's dialect belongs to another language than
its connection, gridpnt says so on the first line, and checks statements
in the connection's language, since that is where they would run.

### The directive

The first line of a document can name its connection, its dialect or
both, in a comment that starts `gridpnt:`:

```sql
-- gridpnt: connection=work dialect=postgres
```

- Write it after `--` in SQL, CQL, PartiQL, InfluxQL and Solr; after `#`
  in PromQL, MetricsQL, LogQL, LogsQL, Logs Insights, SPL and SPARQL; and
  after `//` in the rest, including the languages with no comments of
  their own: the JSON languages, Redis commands, A1 ranges and SOQL. Any
  of the three works in any language.
- Only the first line counts.
- Separate settings with spaces or commas. Put a value that holds spaces
  in double quotes: `connection="night shift"`.
- `connection` is a connection in `connections.ini`, or the target.
  `dialect` is a name from the [Dialects](#dialects) table, or another
  name the dialect goes by, such as `postgresql`, `mariadb`, `bigquery`,
  `kusto` or `neo4j`, in any case.
- An unknown setting, connection or dialect gets a warning where it is
  written, and is ignored.
- The line is never part of a statement, so it is never checked, run or
  sent to a database. `gridpnt run` leaves it out too.

### Commands

The server answers three commands, which your editor sends with the
protocol's `workspace/executeCommand`:

| Command | Arguments | What it does |
|---|---|---|
| `gridpnt.useConnection` | The document's URI, then a connection's name | Uses that connection for the document until the server stops, in its dialect unless you chose another with `gridpnt.useDialect`. With the URI alone, it answers with the names it knows. |
| `gridpnt.useDialect` | The document's URI, then a dialect's name | Uses that dialect for the document until the server stops. With the URI alone, it answers with every dialect's `id` and `name`. |
| `gridpnt.run` | The document's URI, then a position | Sends the statement at that position to the gridpnt showing the document's connection, as `gridpnt run --to NAME` would, or as `gridpnt run` would when the document has no connection. |

The Run lens above each statement sends `gridpnt.run` for you. The
language server never runs a statement itself: the gridpnt that receives
it checks it again and runs it as if you had typed it at `:`, so a write
on a connection with `write = on` still waits for you to type the
connection's name there. When the statement is refused, or no gridpnt is
running, your editor shows why.

### What each language gets

gridpnt connects to 27 query languages. Every one of them gets:

- **Diagnostics**: the [read-only check](safety.md#the-read-only-check)'s
  verdict on each statement, shown on its first line. A statement the
  document's connection would refuse is a warning, with the check's
  reason. On a connection with [`write = on`](connections.md#write-mode),
  a write or change of structure is information instead: it would run
  once you confirm it. Session commands, more than one statement at a
  time and anything the check does not recognise stay warnings. A
  document with no connection is checked as read-only.
- **An outline** of its statements, each named by its first line;
  **folding** of statements, brackets and runs of comments; **selection
  ranges** that grow from a word to its brackets, its statement and the
  whole document; and **semantic highlighting** of comments, strings and
  numbers.
- **A Run lens** above each statement, and the [commands](#commands).
- **A code action** that switches the dialect, when a statement looks
  written in another one.
- **Hover on the directive line**, saying what gridpnt settled on for
  the document, and why.
- **Completion** of the names in its connection's catalog that match the
  word you are typing.
- **Workspace symbols**: your editor's symbol search finds tables, views
  and columns in the cached catalogs of every connection, up to 200 at a
  time.

SQL and the JSON languages also have an engine of their own, which reads
each statement as you type, even half written, and knows what may come
next and what each name refers to. What a language gets on top of the
list above depends on its group:

- **SQL with its own grammar**: the `generic`, `postgres`, `mysql`,
  `sqlite` and `duckdb` dialects, and `access`, whose queries run in
  SQLite. These cover PostgreSQL, MySQL, SQLite and DuckDB and the
  databases that speak their dialects, such as CockroachDB, MariaDB,
  libSQL and MotherDuck.
- **Other SQL**: every other SQL dialect, and CQL, read with the generic
  grammar until they have grammars of their own.
- **JSON**: MongoDB's query language, CouchDB Mango, Firestore queries,
  vector search, Solr's JSON requests, etcd, Azure Table, Meilisearch and
  the Firebase Realtime Database.
- **Other languages**: PartiQL, InfluxQL, SOQL, Cypher, KQL, PromQL and
  MetricsQL, LogQL, LogsQL, Logs Insights, SPL, ES|QL, SPARQL, AQL,
  SurrealQL, Redis commands and A1 ranges.

| Feature | SQL with its own grammar | Other SQL | JSON | Other languages |
|---|---|---|---|---|
| Completion | By clause, with snippets | By clause, with snippets | What the check accepts, by place | Catalog names |
| Hover | Names and functions | Names and functions | Keys, operators, catalog names | Directive line only |
| Signature help | Functions | Functions | MongoDB shell form | No |
| Syntax errors | Yes | No | Yes | No |
| Unknown names | Tables and columns | No | Collections, tables, indexes | No |
| Definition, references, rename | CTEs, aliases, derived columns | CTEs, aliases, derived columns | MongoDB aggregations | No |
| Formatting | Yes | No | Yes | No |
| Code actions of its own | Expand `*`, qualify, quote, limit rows | Expand `*`, qualify | Add a key, quote, make a list | No |
| Inlay hints | Argument names, `*` columns | Argument names, `*` columns | MongoDB shell form | No |
| Outline | Statements, CTEs, created tables | Statements, CTEs, created tables | Statements, keys, pipeline stages | Statements |
| Semantic highlighting | Names by what they name | Names by what they name | Keys, operators, filters | Comments, strings, numbers |

Engines for more languages, and grammars for more SQL dialects, are being
added. A Solr document can hold both SQL and JSON requests; each statement
is read by the engine it is written for.

#### SQL

The SQL engine parses each statement with a grammar of SQL's clauses that
carries on past mistakes, so the statement you are typing still has a
shape. It works out what each name refers to: the tables in scope and
their aliases, common table expressions (CTEs), subqueries, and the
columns each of them makes. A dialect with its own grammar reads its own
syntax, such as PostgreSQL's dollar-quoted strings and `$1` parameters,
MySQL's backticks and `#` comments, SQLite's `[name]` quoting, and
DuckDB's `FROM`-first queries and `[1, 2]` lists. So a comma just before
`FROM` is fine in DuckDB and an error in PostgreSQL.

- **Completion** follows the clause you are in. After `FROM` or `JOIN`
  it offers schemas, tables, views and the statement's CTEs. In the
  select list or `WHERE`, it offers the columns of the tables in scope (a
  column two tables share comes qualified, as `o.id`), their aliases, and
  functions once you type a letter. After `INSERT INTO t (` or
  `UPDATE t SET` it offers that table's columns; after `::`, `CAST(x AS`
  or in a column definition, types; after `SET`, `SHOW` or `PRAGMA`, the
  dialect's settings; after `OVER`, the query's named windows. It offers
  the keywords that may come next, in the case you are typing, but where
  a name is wanted they wait for your first letter, so `FROM ` lists only
  tables. Table names come from anywhere in the catalog, so `from ord`
  can complete to `main.sales.orders`. A function is inserted with its
  brackets and its parameters as placeholders, in editors that take
  snippets. A `.`, a backtick or a double quote asks for completion
  straight away.
- **Hover** shows what a name stands for: a column's type and table; a
  table's or view's description and columns; the table an alias names; a
  CTE's columns; a schema's description and how much of it is cached;
  and a function's signatures and what it does.
- **Signature help** shows a function's parameters while you type its
  arguments, and which one you are on.
- **Syntax errors** as you type: the first problem in each statement,
  since what follows it is usually a consequence. A statement the grammar
  does not know at all, such as Cypher in a `.sql` file, is left to the
  read-only check.
- **Unknown tables and columns**, as warnings, in a document with a
  connection. A name is checked only when the cached catalog lists
  everything it could be: the schema a qualified table is in, every
  catalog and schema for an unqualified one, or, for a column, the
  columns of every table in scope. The check never asks the database, so
  it starts once that part of the catalog has been read, in the grid or
  by completion. Never flagged are tables the document creates (with
  `CREATE TABLE`, `CREATE VIEW` or `SELECT ... INTO`), CTEs, aliases, the
  engine's own columns such as `rowid` and `ctid`, date parts such as
  `year` in `extract(year FROM d)`, lambda parameters, and the engine's
  own tables, in the table below.
- **Definition, references, highlights and rename** for the names a
  statement makes: CTEs, table aliases, the columns of CTEs and
  subqueries, select-list aliases used again in `ORDER BY` and the like,
  and named windows. Definition also finds the `CREATE TABLE`,
  `CREATE VIEW` or `SELECT ... INTO` that makes a table elsewhere in the
  document. Tables and columns from the catalog are not renamed. A new
  name that needs quotes gets the dialect's, and renaming a column that a
  CTE or subquery takes without an alias adds one (`id AS order_id`), so
  it still reads the same column.
- **Formatting** of the document, or of the statements a selection
  touches, in one style: keywords in upper case, and names, functions,
  types and literals as you wrote them; each clause on a line of its own
  (`SELECT`, `FROM`, each join, `WHERE`, `GROUP BY`, `ORDER BY`, `LIMIT`
  and so on); a list on its clause's line when it fits in 100 columns,
  else one item a line, indented four spaces; a long `WHERE` broken
  before its `AND`s and `OR`s; a CTE's query indented under `name AS (`,
  and a subquery kept on one line when it fits; a `CREATE TABLE` with one
  column a line. Comments stay where they were. Only whitespace and the
  case of keywords change, and formatting twice changes nothing more. A
  statement with a syntax error, or one the formatter has no layout for,
  such as `GRANT`, is left as written.
- **Code actions** on the statement at the cursor: expand `*` (or `t.*`)
  into the columns it stands for, once they are known, qualified when the
  query reads several tables; qualify the column names of a query that
  reads several tables with their table's alias or name; quote the name
  at the cursor in the dialect's quotes; add `LIMIT 100` to a query with
  no limit; and in `generic` and `postgres`, which take both, write a
  query's `LIMIT n` as `FETCH FIRST n ROWS ONLY`, or back.
- **Inlay hints**: before each argument of a call with two or more, its
  parameter's name, as in `power(base: 2, exponent: 10)`, where the
  function list names it and the argument is not already that name; and
  after a `*`, the columns it stands for, up to eight, when the cache
  knows them all.
- **The outline** lists each statement with the CTEs it defines and the
  table or view it creates, each with its columns. CTEs, subqueries and
  `CASE` expressions fold too.
- **Semantic highlighting** tells tables, schemas, columns, aliases,
  functions, types, parameters, keywords and operators apart.

A name is the engine's own when any part of it, in any case, is one of
these, so every table in `information_schema` or `pg_catalog` is never
flagged:

| Dialect | The engine's own tables and schemas |
|---|---|
| `generic` | `information_schema`, `mysql`, `performance_schema`, `sys`, `dual`, and names starting `pg_`, `sqlite_` or `duckdb_` |
| `postgres` | `information_schema`, and names starting `pg_` |
| `mysql` | `information_schema`, `mysql`, `performance_schema`, `sys` and `dual` |
| `sqlite`, `access` | Names starting `sqlite_` or `pragma_` |
| `duckdb` | `information_schema`, and names starting `duckdb_`, `pg_` or `sqlite_` |

Every other SQL dialect, and CQL, is read with the generic grammar, which
accepts what the dialects above accept where they do not conflict. That
is enough for completion, hover, signature help, definitions, references
and rename, inlay hints, the outline and highlighting, and for the code
actions that do not depend on how the dialect writes things: expanding
`*` and qualifying column names. It is not enough to say that a statement
is wrong, or how it should be laid out, so these dialects get no syntax
errors, no warnings about unknown names and no formatting until they have
a grammar of their own.

#### The JSON languages

The JSON engine reads MongoDB's query language, CouchDB Mango, Firestore
queries, vector search, Solr's JSON requests, etcd, Azure Table,
Meilisearch and the Firebase Realtime Database. A statement is one JSON
value, in strict JSON, as the read-only check reads it. MongoDB also
takes the shell form, as `mongosh` writes it:
`db.orders.find({status: 'A'}).limit(5)`, with bare keys, single quotes,
trailing commas, regular expressions and constructors such as
`ObjectId('...')`. Each language has a schema of what may stand where,
built from the same lists of keys, operators and stages that the
read-only check enforces.

- **Completion** offers what may stand at the cursor, and only what the
  check accepts: the keys the object you are in may still take, the words
  a value may be, and names from the catalog, such as collections and
  their fields. In MongoDB that means its read commands and their
  options, the shell's reading methods, the pipeline stages that only
  read, operators, `$field` paths and `$$variables`, but never `$where`,
  `$out` or `insertOne`. A key comes with its quotes, except in the shell
  form, where a plain name needs none. Inside a vector search's `filter`
  it offers every vector store's filter keys, each saying which store
  takes it. Inside a string that holds a language of its own, it follows
  that language: Azure Table's and Meilisearch's filters, Meilisearch's
  `sort`, Solr's query, sort and field lists, and the Realtime Database's
  `orderBy`.
- **Hover** on a key, operator, stage or word says what it does and what
  it takes, and on a collection or field, what the cached catalog holds.
- **Signature help** and **inlay hints** for MongoDB's shell methods and
  constructors: the parameters of the call you are typing, and their
  names before the arguments of a call that takes two or more.
- **Diagnostics**, with the [codes](#diagnostic-codes) below: syntax
  errors where they are; the read-only check's reason on the very key,
  value, stage or method it is about; mistakes the schema knows, such as
  an operator the database does not have; problems inside a Meilisearch
  filter; and collections the cached catalog does not hold. A comment is
  a syntax error too, since the check refuses it: only the directive line
  may be one. Until a statement is free of syntax errors, only those
  show, beside the check's verdict.
- **Formatting** of the document, or of the statements a selection
  touches, which changes only whitespace. An object, list or argument
  list stays on one line when it fits in 80 columns and holds no comment,
  and otherwise puts each item on a line of its own, indented two spaces.
  A key gets a space after its colon, and an object in the shell form a
  space inside its braces, as in `{ $match: { status: 'A' } }`. Comments
  stay where they were, and a statement that cannot be read whole, such
  as one missing a bracket, is left as written.
- **The outline** names each statement by what it runs, such as
  `db.orders.aggregate` or `find orders`, and lists its keys, or its
  pipeline's stages, with the stages of `$facet`, `$lookup` and
  `$unionWith` pipelines inside them.
- **Semantic highlighting** of keys, operators and values, and of
  MongoDB's `db`, collections and methods; inside Azure Table's and
  Meilisearch's filters and MongoDB's `$field` and `$$variable` strings,
  word by word.
- **Code actions** that add a key the object needs, such as Mango's
  `selector` or Firestore's `collection`; in strict JSON, quote a key
  written without quotes, or write a single-quoted string with double
  quotes; and put a value in a list where the language wants a list.
- **Definition, references, highlights and rename** for the names a
  MongoDB aggregation makes: its variables, used as `$$name`, and the
  fields a stage makes for the stages after it.

The pages for [MongoDB](databases/mongodb.md#in-your-editor),
[Azure Table](databases/azure-table.md#in-your-editor),
[Meilisearch](databases/meilisearch.md#in-your-editor) and
[Solr](databases/solr.md#in-your-editor) say what else their languages
get.

#### Diagnostic codes

Every diagnostic has the source `gridpnt` and a code, which your editor
can show and filter on:

| Code | Severity | Languages | What it marks |
|---|---|---|---|
| `write`, `ddl` | Warning; information on a connection with `write = on` | All | A statement that changes data or structure, on its first line |
| `session`, `multiple`, `unknown` | Warning | All | A session command, more than one statement, or a statement the check does not recognise, on its first line |
| `context` | Warning, or information | All | A mistake in the directive, or a dialect in another language than the connection's |
| `syntax` | Error | SQL with its own grammar, JSON | Where a statement does not parse: the first place in a SQL statement, every place in a JSON one |
| `unknown-table`, `unknown-column` | Warning | SQL with its own grammar | A table, view or column the cached catalog does not have |
| `guard` | Warning | JSON | The read-only check's reason, on the part of the statement it is about |
| `schema` | Warning | JSON | An operator the database does not have, a value of the wrong kind, a key that does not belong there, or a required key left out |
| `filter` | Error | Meilisearch | A filter Meilisearch would refuse, though the check lets it through |
| `catalog` | Warning | JSON | A collection, table, index, database or node the cached catalog does not have; never an etcd key |

### Dialects

A connection brings the dialect of its database, such as `postgres` for
PostgreSQL, `googlesql` for BigQuery and `spark` for Databricks. To name
one yourself, use its name from this table in a directive or with
`gridpnt.useDialect`. The table also shows the file extensions that pick
a dialect, and where one statement ends and the next begins, which is
what Run sends and what each diagnostic is about.

| Language | Dialects | Extensions | A statement ends at |
|---|---|---|---|
| SQL | `generic`, `postgres`, `mysql`, `sqlite`, `tsql`, `oracle`, `db2`, `hana`, `teradata`, `firebird`, `snowflake`, `googlesql`, `spark`, `trino`, `redshift`, `clickhouse`, `duckdb`, `druid`, `pinot`, `dremio`, `questdb`, `tdengine`, `sqlpp`, `cosmos`, `opensearch`, `access`, `datafusion` | `.sql` (`generic`), `.pgsql` and `.psql` (`postgres`), `.mysql`, `.tsql`, `.plsql` (`oracle`), `.hql` (`spark`), `.n1ql` and `.sqlpp` (`sqlpp`) | `;`, outside strings and comments, as the read-only check reads it |
| CQL | `cql` | `.cql` | `;` |
| Cypher | `cypher` | `.cypher`, `.cyp` | `;` |
| PartiQL | `partiql` | `.partiql` | A blank line |
| InfluxQL | `influxql` | `.influxql` | A blank line |
| SOQL | `soql` | `.soql` | A blank line |
| Solr | `solr` | | The end of a JSON request; SQL at `;` |
| MongoDB query | `mql` | `.mql`, `.mongodb` | A blank line, or a new line that starts `db.` or `{` once every bracket is closed |
| CouchDB Mango, Firestore query, vector search, etcd range read, Azure Table query, Meilisearch search, Firebase RTDB read | `mango`, `firestore`, `vector`, `etcd`, `azuretable`, `meilisearch`, `rtdb` | | The end of each JSON value |
| KQL | `kql` | `.kql`, `.csl` | A blank line |
| PromQL | `promql`, `metricsql` | `.promql`, `.metricsql` | A blank line |
| LogQL | `logql` | `.logql` | A blank line |
| LogsQL | `logsql` | `.logsql` | A blank line |
| Logs Insights | `logs-insights` | | A blank line |
| SPL | `spl` | `.spl` | A blank line |
| ES\|QL | `esql` | `.esql` | A blank line |
| SPARQL | `sparql` | `.rq`, `.sparql` | A blank line outside braces; `PREFIX` and `BASE` lines stay with the query after them |
| AQL | `aql` | `.aql` | A blank line |
| SurrealQL | `surrealql` | `.surql`, `.surrealql` | A blank line |
| Redis commands | `redis` | `.redis` | Each line |
| A1 ranges | `a1` | | Each line |

In the languages split at blank lines, a comment on lines of its own
belongs to the statement after it, so a header such as `# range 1h` stays
with its query.

### The catalog and function lists

Completion, hover, warnings about unknown names, inlay hints and
workspace symbols work from the same catalog cache as the grid and
`gridpnt mcp`, and pick up what they read, so a part of the catalog you
re-read in the grid with `R` is soon up to date in your editor too.

When a request needs something the cache lacks, such as the columns of a
table it has not seen, the language server asks the database in the
background. A request waits up to three quarters of a second for the
answer (two seconds for a local file), and a slower answer is there for
the next one. Warnings about unknown names never ask: they use only what
is cached. The language server asks only through a connection it may
open:

- the target it was started with;
- a SQLite, DuckDB or Access file in `connections.ini`, even one a
  document names only in its directive;
- a connection you chose with `gridpnt.useConnection`.

A connection over the network that a document names only in its
directive is never opened: the language server answers from its catalog
cache alone. Browse it in the grid to fill the cache, or choose it with
the command.

For functions, gridpnt reads the engine's own list on a connection in the
`postgres`, `duckdb`, `sqlite` or `clickhouse` dialect. On one in the
`mysql` or `tsql` dialect it reads the user-defined functions, and adds
them to its built-in list. It reads only through a connection it may
open, with fixed queries that pass the same read-only check as any other.
It keeps the list beside the connection's catalog cache, as
`functions-NAME.json`; in later sessions it asks only for the server's
version, and reads the list again when that has changed. Until a list
arrives, and in every other SQL dialect, a built-in list answers:
standard SQL functions, and some of those six engines' own.

Apart from those catalog and function reads, the language server never
sends anything to a database.

### Speed

Requests run on worker threads and answer from an in-memory index of the
catalog cache. Even when a catalog holds 100,000 tables, 95 per cent of
completions arrive within 20 ms; after you edit a file of 5,000 lines, its
diagnostics follow within 50 ms. A statement you did not
change keeps its verdict, so only what you edited is checked again.
