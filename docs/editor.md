# Your editor

Two commands connect gridpnt to the editor you already use. `gridpnt send`
sends SQL from the editor to a running gridpnt. `gridpnt lsp` is a
language server for every query language gridpnt connects to: it marks
the statements gridpnt would refuse, completes names from your catalog,
and sends the statement you choose to the gridpnt beside your editor. For
each language it does more, from SQL and MongoDB's queries to Cypher, KQL
and Redis commands: see
[What each language gets](#what-each-language-gets). In Neovim, a small
[plugin](#the-neovim-plugin) adds the rest: a key that runs a statement,
lists to choose a document's connection and dialect, and catalog search.

## Run SQL from your editor

Open gridpnt in one terminal, or one tmux pane, and send SQL to it from your
editor or from any other terminal:

```sh
echo 'select 1' | gridpnt send
gridpnt send query.sql
gridpnt send --to work query.sql       # the gridpnt showing the connection called work
gridpnt send --to pid:12345 query.sql  # one gridpnt in particular
```

`gridpnt send` reads the SQL from the file you name, or from standard input
when you name none (or name `-`), and leaves out a
[`gridpnt:` directive](#the-directive) on its first line. The running
gridpnt checks it with the same
[read-only check](safety.md#the-read-only-check) and runs it as if you had
typed it at `:`. The results appear in gridpnt, not in your editor.

When gridpnt accepts the SQL, `gridpnt send` prints nothing and exits with
status 0. When it refuses it, `gridpnt send` prints the reason and exits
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
- When several match, `gridpnt send` lists their `--to` choices and sends
  nothing. Inside tmux it first looks at the window you are in: if exactly
  one of them is in that window, the SQL goes there.

### Editor set-ups

Any editor that can pipe text to a command works. In Neovim, these send
the paragraph under the cursor, or the selected lines:

```lua
vim.keymap.set("n", "<leader>r", "vip:w !gridpnt send<CR>")
vim.keymap.set("x", "<leader>r", ":w !gridpnt send<CR>")
```

In Vim, the same in your `.vimrc`:

```vim
nnoremap <leader>r vip:w !gridpnt send<CR>
xnoremap <leader>r :w !gridpnt send<CR>
```

In Helix, select the SQL and run `:pipe-to gridpnt send`. In Emacs, select
it and use `M-|` (`shell-command-on-region`) with `gridpnt send`.

With the [language server](#the-language-server) running, its Run lens
and the `gridpnt.send` command do the same for the statement under the
cursor, in any query language. The [Neovim plugin](#the-neovim-plugin)
puts that on a key, and opens gridpnt when none is running.

### How it is kept private

A running gridpnt listens on this machine only (`127.0.0.1`), on a port
the system picks, and writes the port and a random 256-bit secret to a
file only you can read. `gridpnt send` reads that file and sends the secret
with the SQL, so another user on the same machine can reach the port but
cannot use it. Nothing comes back but `sent` or a refusal: results never
leave the gridpnt screen. A request larger than 4 MiB is refused.

The file goes when gridpnt quits, and files left by a gridpnt that stopped
without tidying up are removed the next time `gridpnt send` looks.
[Files](cli.md#files) says where they live. If gridpnt cannot listen, it
works as usual; only `gridpnt send` cannot reach it.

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

The [Neovim plugin](#the-neovim-plugin) starts the server for every query
language, and adds commands to run statements and choose a document's
connection. To start the server without it, in Neovim 0.11 or newer:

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

The plugin's commands also work with a server started this way. In Neovim
0.12, `vim.lsp.codelens.enable()` also shows the Run lens above each
statement, and `vim.lsp.codelens.run()` runs the one on the cursor's line.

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
`:pipe-to gridpnt send` as above.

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
  sent to a database. `gridpnt send` leaves it out too.

### Commands

The server answers four commands, which your editor sends with the
protocol's `workspace/executeCommand`:

| Command | Arguments | What it does |
|---|---|---|
| `gridpnt.useConnection` | The document's URI, then a connection's name | Uses that connection for the document until the server stops, in its dialect unless you chose another with `gridpnt.useDialect`. It answers with the edit that writes the choice into the document's [directive](#the-directive), for an editor to offer. With the URI alone, it answers with the names it knows and the one the document uses. |
| `gridpnt.useDialect` | The document's URI, then a dialect's name | Uses that dialect for the document until the server stops, and answers with the same kind of edit. With the URI alone, it answers with every dialect's `id` and `name`, and the one the document uses. |
| `gridpnt.send` | The document's URI, then a position or a range | Sends the statement at that position, or the text of that range, such as a selection, to the gridpnt showing the document's connection, as `gridpnt send --to NAME` would, or as `gridpnt send` would when the document has no connection. The directive line is never sent. |
| `gridpnt.describe` | A `gridpnt://catalog/` URI, as workspace symbols give | Answers with the object's connection, the name a query writes for it, and what the catalog holds about it, in Markdown. |

The Run lens above each statement sends `gridpnt.send` for you. The
language server never runs a statement itself: the gridpnt that receives
it checks it again and runs it as if you had typed it at `:`, so a write
on a connection with `write = on` still waits for you to type the
connection's name there. When the statement is refused, or no gridpnt is
running, your editor shows why; the error also says whether a gridpnt was
running for the connection at all, which the
[Neovim plugin](#the-neovim-plugin) uses to offer to open one.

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

Each of them also has an engine of its own, which reads each statement as
you type, even half written, and knows what may come next and what each
name refers to. What a language gets on top of the list above depends on
its group:

- **SQL**: every SQL dialect in the [Dialects](#dialects) table, Solr's
  SQL, and CQL, PartiQL, InfluxQL and SOQL, which read like SQL. Each
  dialect is read by a grammar of its own; see [SQL](#sql).
- **JSON**: MongoDB's query language, CouchDB Mango, Firestore queries,
  vector search, Solr's JSON requests, etcd, Azure Table, Meilisearch and
  the Firebase Realtime Database.
- **Text languages**: Cypher, KQL, PromQL and MetricsQL, LogQL, LogsQL,
  Logs Insights, SPL, ES|QL, SPARQL, AQL, SurrealQL, Redis commands and
  A1 ranges, each read by an engine of its own; see
  [The text languages](#the-text-languages).

| Feature | SQL | JSON |
|---|---|---|
| Completion | By clause, with snippets | What the check accepts, by place |
| Hover | Names and functions | Keys, operators, catalog names |
| Signature help | Functions | MongoDB shell form |
| Syntax errors | Yes | Yes |
| Unknown names | Tables and columns | Collections, tables, indexes |
| Definition, references, rename | CTEs, aliases, derived columns, variables | MongoDB aggregations |
| Formatting | Yes | Yes |
| Code actions of its own | Expand `*`, qualify, quote, limit rows, and each dialect's own | Add a key, quote, make a list |
| Inlay hints | Argument names, `*` columns | MongoDB shell form |
| Outline | Statements, CTEs, created tables, variables | Statements, keys, pipeline stages |
| Semantic highlighting | Names by what they name | Keys, operators, filters |

The text languages' engines differ from one another, so each has a row
of its own. Each of them also highlights names by what they name, such
as labels, tables, fields, variables and functions.

| Language | Completion | Hover | Signature help | Diagnostics of its own | Definition, references, rename | Formatting | Code actions | Inlay hints |
|---|---|---|---|---|---|---|---|---|
| Cypher | Clauses, labels, relationship types, properties, variables, functions, procedures | Functions, procedures, labels, properties, variables, clauses | Functions, procedures | Syntax, unknown labels and types, unbound variables, parameters, argument counts | Variables | One clause a line | Fix a misspelt name | Parameter names |
| KQL | Tables, `let` names, operators, columns by stage, functions, plugins | Tables, columns, operators, functions, `let` names | Functions, operators | Syntax, keyword case, unknown tables and columns, argument counts | `let` names | One stage a line | Fix case or a misspelt name | Names of unnamed aggregates |
| PromQL and MetricsQL | Metrics, labels, label values, functions, durations | Metrics, labels, functions, durations | Functions | Syntax, types, unknown functions, metrics and labels, argument counts | No | One line, broken past 100 characters | Fix a misspelt name, add a range | Parameter names |
| LogQL | Selectors, labels, values, stages, line filters, functions, durations | Stages, filters, functions, labels, durations | Functions | Syntax, what Loki refuses, unknown stream labels, argument counts | Labels the query names | One line, broken past 100 characters | Fix a misspelt label, add a range | Parameter names |
| LogsQL | Fields, stream filters, values, pipes, functions, durations | Pipes, filters, functions, fields, durations | Functions | Syntax, incomplete pipes, unknown stream fields, argument counts | Fields the query names | One pipe a line past 100 characters | Fix a misspelt field | Parameter names |
| Logs Insights | Commands, fields, functions, log groups, durations | Commands, functions, fields, log groups | Functions | Syntax, misplaced aggregations, unknown log groups, argument counts | Fields the query names | One command a line | Fix a misspelt log group | Parameter names |
| SPL | Commands, indexes, source types, fields, options, functions | Commands, functions, indexes, source types, fields | Functions | Syntax, unknown indexes, `#` lines | Fields the query makes | One command a line | Fix a command or function | Parameter names before literals |
| ES\|QL | Commands, indexes, columns by stage, functions, types | Commands, functions, indexes, columns | Functions | Syntax, unknown indexes and columns | Columns the query makes | One command a line | Fix a command, function or column | Parameter names before literals |
| SPARQL | Keywords, variables, prefixes, classes, predicates, functions | Variables, IRIs, prefixes, functions, keywords | Functions | Syntax, undeclared and unused prefixes, unbound variables, unknown classes | Variables and prefixes | One triple a line | Declare a prefix, write IRIs short or in full | Parameter names before literals |
| AQL | Operations, collections, variables, attributes, functions | Variables, collections, attributes, functions | Functions | Syntax, unknown collections | Variables | One operation a line | Fix a collection, variable or function | Parameter names before literals |
| SurrealQL | Statements, tables, fields, parameters, functions | Parameters, tables, fields, functions | Functions | Syntax, unset parameters, unknown tables | Parameters | One clause a line | Fix a table or function | Parameter names before literals |
| Redis commands | Read commands, options, keys | Commands, options, keys | Commands | Syntax, wrong arguments | No | One space between arguments | Use a command that reads, fix a name | Parameter names before numbers |
| A1 ranges | Sheets, columns | Sheets, ranges | No | Unknown sheets, ranges past the grid | No | No | Quote, fix or reorder | No |

A Solr document can hold both SQL and JSON requests; each statement is
read by the engine it is written for.

#### SQL

The SQL engine parses each statement with a grammar of SQL's clauses that
carries on past mistakes, so the statement you are typing still has a
shape. Each dialect adds a grammar of its own, with its own clauses,
reserved words, quotes, literals, types and functions: PostgreSQL's
dollar-quoted strings, MySQL's backticks and `#` comments, T-SQL's `TOP`
and `[bracketed]` names, Oracle's `CONNECT BY`, Snowflake's `QUALIFY`,
BigQuery's pipe syntax, ClickHouse's `PREWHERE`, CQL's `ALLOW FILTERING`,
and so on. So a comma just before `FROM` is fine in DuckDB and an error in
PostgreSQL. The engine works out what each name refers to: the tables in
scope and their aliases, common table expressions (CTEs), subqueries, the
columns each of them makes, and the variables procedural code declares.

- **Completion** follows the clause you are in. After `FROM` or `JOIN` it
  offers schemas, tables, views and the statement's CTEs, and in the
  dialects that have them, the engine's own system views, each with a line
  on what it holds. In the select list or `WHERE`, it offers the columns
  of the tables in scope (a column two tables share comes qualified, as
  `o.id`), their aliases, the variables declared before the cursor, and
  functions once you type a letter. After `INSERT INTO t (` or
  `UPDATE t SET` it offers that table's columns; after `::`, `CAST(x AS`
  or in a column definition, types; after `SET`, `SHOW` or `PRAGMA`, the
  dialect's settings; after `OVER`, the query's named windows. It offers
  the keywords that may come next, the dialect's own clauses among them,
  in the case you are typing, but where a name is wanted they wait for
  your first letter, so `FROM ` lists only tables. Table names come from
  anywhere in the catalog, so `from ord` can complete to
  `main.sales.orders`. A name that needs quotes comes in the dialect's
  quotes, and one you start with an opening quote completes inside it. A
  function is inserted with its brackets and its parameters as
  placeholders, in editors that take snippets; one used without brackets,
  such as `CURRENT_DATE`, goes in bare. A `.`, a backtick or a double
  quote asks for completion straight away.
- **Hover** shows what a name stands for: a column's type and table; a
  table's or view's description and columns, or what a system view holds;
  the table an alias names; a CTE's columns; a schema's description and
  how much of it is cached; a variable's type and the line that declares
  it; and a function's signatures and what it does.
- **Signature help** shows a function's parameters while you type its
  arguments, and which one you are on. Your editor highlights that
  parameter in the signature, even where its name is part of another's,
  as `date` is of `datepart` in `DATEADD(datepart, number, date)`.
- **Syntax errors** as you type: the first problem in each statement,
  since what follows it is usually a consequence. A statement the grammar
  does not know at all, such as Cypher in a `.sql` file, is left to the
  read-only check.
- **Unknown tables and columns**, as warnings, in a document with a
  connection. A name is checked only when the cached catalog lists
  everything it could be: the schema a qualified table is in, every
  catalog and schema for an unqualified one, or, for a column, the columns
  of every table in scope. The check never asks the database, so it starts
  once that part of the catalog has been read, in the grid or by
  completion. On a connection with `pin`, which lists only what its pins
  name, no table is called unknown, though columns still are. Never
  flagged are tables the document creates (with `CREATE TABLE`,
  `CREATE VIEW` or `SELECT ... INTO`), CTEs, aliases, variables, the
  engine's own columns such as `rowid` and `ctid`, date parts such as
  `year` in `extract(year FROM d)`, lambda parameters, and the engine's
  own tables, in the table below. The catalog only samples the fields of
  Couchbase, Cosmos DB and DynamoDB documents, so a field missing from the
  sample is never flagged either, nor, in Cosmos DB, the `c` of `FROM c`,
  which names no table.
- **Definition, references, highlights and rename** for the names a
  statement makes: CTEs, table aliases, the columns of CTEs and
  subqueries, select-list aliases used again in `ORDER BY` and the like,
  named windows, and the variables of procedural code. Definition also
  finds the `CREATE TABLE`, `CREATE VIEW` or `SELECT ... INTO` that makes
  a table elsewhere in the document. Tables and columns from the catalog
  are not renamed. A new name that needs quotes gets the dialect's, and
  renaming a column that a CTE or subquery takes without an alias adds one
  (`id AS order_id`), so it still reads the same column. Cosmos DB SQL and
  SOQL cannot quote a name, so there a new name must be a plain word.
- **Formatting** of the document, or of the statements a selection
  touches, in one style: keywords in upper case, and names, functions,
  types and literals as you wrote them; each clause on a line of its own
  (`SELECT`, `FROM`, each join, `WHERE`, `GROUP BY`, `ORDER BY`, `LIMIT`
  and so on, and the dialect's own, such as `QUALIFY`, `SAMPLE BY` or a
  pipe step); a list on its clause's line when it fits in 100 columns,
  else one item a line, indented four spaces; a long `WHERE` broken before
  its `AND`s and `OR`s; a CTE's query indented under `name AS (`, and a
  subquery kept on one line when it fits; a `CREATE TABLE` with one column
  a line. Comments stay where they were. Only whitespace and the case of
  keywords change, and formatting twice changes nothing more. A statement
  with a syntax error, or one the formatter has no layout for, such as
  `GRANT`, is left as written, and so is a block of procedural code that
  `;`s cut into pieces (below).
- **Code actions** on the statement at the cursor: expand `*` (or `t.*`)
  into the columns it stands for, once they are known, qualified when the
  query reads several tables; qualify the column names of a query that
  reads several tables with their table's alias or name; quote the name at
  the cursor in the dialect's quotes, in the letters the database reads it
  in, so it still names the same thing (see the table below); limit a
  query that has no limit to 100 rows, in the dialect's way; write a
  query's limit in another way the dialect has, such as `LIMIT n` as
  `FETCH FIRST n ROWS ONLY`; and the dialect's own, below.
- **Inlay hints**: before each argument of a call with two or more, its
  parameter's name, as in `power(base: 2, exponent: 10)`, where the
  function list names it and the argument is not already that name; and
  after a `*`, the columns it stands for, up to eight, when the cache
  knows them all.
- **The outline** lists each statement with the CTEs it defines, the table
  or view it creates, each with its columns, and the variables it
  declares. CTEs, subqueries and `CASE` expressions fold too.
- **Semantic highlighting** tells tables, schemas, columns, aliases,
  functions, types, parameters, keywords and operators apart.

**Procedural code.** T-SQL, Oracle's PL/SQL, Db2's SQL PL, HANA's
SQLScript, Teradata's macros and stored procedures, and Firebird's PSQL
are read for their blocks, conditions, loops, declarations and handlers. A
document is still cut into statements at each `;`, and that is what Run
sends, so a block whose statements end in `;` reaches the engine in
pieces, such as `BEGIN SELECT ...;`, `END IF;` and `END;`; each piece
reads without an error. T-SQL needs no `;`: its statements may run
together, and `GO` on a line of its own ends a batch. A script's own lines
are read too: SQL\*Plus's `/` and commands such as `SET SERVEROUTPUT ON`,
Db2's `@` terminator, Firebird's `SET TERM`, and Teradata's BTEQ commands,
such as `.LOGON`. A variable, such as T-SQL's `@total`, a PL/SQL variable,
a routine's parameter or a cursor, belongs to its batch: the statements
between two separators. The formatter lays out a whole T-SQL
`BEGIN ... END`, `IF` or `WHILE`, its statements indented four spaces, and
leaves a block that `;`s cut into pieces as written, from its `BEGIN` to
its `END`. The read-only check still judges each statement on its own, and
refuses most procedural code.

**PostgreSQL, MySQL, SQLite and DuckDB.** `postgres`, `mysql`, `sqlite`
and `duckdb` serve these four and the databases that speak their dialects,
such as CockroachDB, MariaDB, libSQL and MotherDuck; `access` reads Access
queries as SQLite, which runs them. `generic`, for a `.sql` file with
nothing else to go on, accepts what those four accept where they do not
conflict. PostgreSQL reads the variables of psql (`:name`, `:'name'`
and `:"name"`), and PostgreSQL and MySQL read the placeholders of
Python's drivers, such as psycopg and PyMySQL (`%s` and `%(name)s`; after
a value, `a %s` is still `a` modulo `s`). MySQL reads a list of tables in
a join (`JOIN (t2, t3) ON ...`), DuckDB a column by its place in the
select list (`GROUP BY #1`), and PostgreSQL the names SQL/XML gives
elements and attributes (`xmlelement(name item, xmlattributes(id AS
code))`). A `?` placeholder may stand right after its comparison, as in
`a=?`. `generic` reads all of these.

**T-SQL, Oracle, Db2, HANA, Teradata and Firebird.** Besides procedural
code, these read T-SQL's `APPLY`, table hints, `OPTION` and `#temp`
tables, for SQL Server, Azure SQL, Fabric, Synapse and Dataverse; Oracle's
hierarchical queries, `(+)` joins, `q'[...]'` strings and database links;
Db2's special registers and labelled durations; HANA's `DUMMY` and
`WITH HINT`; Teradata's `SEL` and other short keywords, `SAMPLE` and
`LOCKING`; and Firebird's `FIRST`, `SKIP` and `ROWS`. Oracle, Db2, HANA
and Firebird read a bare name in upper case. Code actions of their own add
`WITH UR` to a Db2 query, so it reads without waiting for locks, and write
Teradata's short keywords in full, as the read-only check wants them.

**Snowflake, GoogleSQL, Spark SQL, Trino, Redshift and ClickHouse.** These
serve Snowflake; BigQuery and Spanner; Databricks, Spark, Hive and Impala;
Trino, Presto, Athena and Starburst; Redshift; and ClickHouse. They read
`QUALIFY`, `PIVOT`, `MATCH_RECOGNIZE`, lambdas such as `x -> x + 1`, types
such as `ARRAY<STRUCT<a INT64>>` and the `:path` of semi-structured
values, BigQuery's backtick paths as their parts, and the pipe syntax of
BigQuery and Databricks (`FROM t |> WHERE ...`), where a row limit is
added as a step, `|> LIMIT 100`. Where a table goes, each offers the
engine's own system views, such as
`SNOWFLAKE.ACCOUNT_USAGE.QUERY_HISTORY`, `system.query.history` or
`svv_table_info`, each with a line on what it holds. In Snowflake, Spark
SQL, Redshift and ClickHouse, a code action writes `x::type` as
`CAST(x AS type)` or back; in ClickHouse, whose function names are
case-sensitive, a quick fix writes `todate` as `toDate`. A Spanner
database in the PostgreSQL dialect reads as `postgres` when its connection
says `dialect = postgresql`.

**Druid, Pinot, Dremio, Solr, OpenSearch, DataFusion, QuestDB and
TDengine.** Druid, Pinot, Dremio and Solr's SQL handler parse with Apache
Calcite, which reserves most of standard SQL's words, so a column called
`user`, `value` or `timestamp` completes in quotes. Each reads its store's
own forms: Druid's `__time` and ingestion clauses, Pinot's `OPTION(...)`,
Dremio's folder paths and `AT BRANCH`, OpenSearch's relevance functions,
the `date_bin` of DataFusion, which InfluxDB 3 runs, QuestDB's
`SAMPLE BY`, `LATEST ON` and `ASOF JOIN`, and TDengine's windows and
pseudo-columns, such as `_wstart` and `tbname`. For a Druid query of a
datasource that does not name `__time`, a code action adds a filter on the
last day, so Druid reads only that day's segments.

**SQL++, Cosmos DB SQL, CQL, PartiQL, InfluxQL and SOQL.** These read like
SQL, with rules of their own. Couchbase's SQL++ binds variables with
`ANY ... SATISFIES`, `ARRAY ... FOR` and `LET`. Cosmos DB SQL reads a
container's properties through the name `FROM c` gives it, and completes
them from the container a statement's `-- container:` line names. CQL
completes each column with its place in the key, and a quick fix adds
`ALLOW FILTERING` to a query that filters on a column outside the key.
DynamoDB's PartiQL has no `LIMIT`, so none is added, but it completes a
table's indexes, and a code action reads through one whose key the query
filters on. InfluxQL completes measurements as `db..m`, and wants a
keyword used as a name in double quotes. SOQL completes fields through
relationships, as in `Owner.Name`, and in a child relationship's subquery,
and a code action writes `FIELDS(STANDARD)` out as the fields it stands
for.

For the last four groups, the database pages say more; see
[Databases](databases/README.md).

Each dialect quotes a name its own way: in brackets in T-SQL, in backticks
in MySQL, GoogleSQL, Spark SQL, ClickHouse, Solr, OpenSearch, TDengine and
SQL++, and in double quotes in the rest, but for Cosmos DB SQL and SOQL,
which cannot quote a name at all. A name needs quotes when it holds
characters the dialect does not allow bare, or is one of its reserved
words, and, where the dialect reads a bare name in one case, when a
catalog name has letters of the other: Snowflake reads a bare `total` as
`TOTAL`, so a column stored as `total` completes as `"total"`, and
PostgreSQL reads a bare `Total` as `total`, so a table created as
`"Total"` completes as `"Total"`. The column "Quoted for its case" in the
table says which dialects read a bare name in one case. The others keep a
name as written, or match it in any case, quoted or not, so quotes never
change what a name names there.

In the table, the row limit is what a code action adds to a query with no
limit, then how a limit may be rewritten. Where an engine gives only the
functions its users wrote, they are added to the built-in list (see
[The catalog and function lists](#the-catalog-and-function-lists)). A name
is never flagged when any part of it, in any case, is one in the last
column, or starts with one of its prefixes; so in PostgreSQL every table
in `information_schema` or `pg_catalog` is never flagged.

| Dialect | Quotes | Quoted for its case | Row limit | Functions read from the engine | Never flagged |
|---|---|---|---|---|---|
| `generic` | Double quotes | No | `LIMIT 100`; as `FETCH FIRST` and back | None | `information_schema`, `mysql`, `performance_schema`, `sys`, `dual`; names starting `pg_`, `sqlite_` or `duckdb_` |
| `postgres` | Double quotes | With capitals | `LIMIT 100`; as `FETCH FIRST` and back | All, from `pg_proc` | `information_schema`; names starting `pg_` |
| `mysql` | Backticks | No | `LIMIT 100` | User-defined, from `information_schema.ROUTINES` | `information_schema`, `mysql`, `performance_schema`, `sys`, `dual` |
| `sqlite`, `access` | Double quotes | No | `LIMIT 100` | All, from `pragma_function_list()`; none in `access` | Names starting `sqlite_` or `pragma_` |
| `duckdb` | Double quotes | No | `LIMIT 100` | All, from `duckdb_functions()` | `information_schema`; names starting `duckdb_`, `pg_` or `sqlite_` |
| `tsql` | Brackets | No | `TOP 100`; as `OFFSET ... FETCH` and back | User-defined, from `sys.objects` | `information_schema`, `master`, `model`, `msdb`, `sys`, `tempdb`; temporary tables (`#t`) |
| `oracle` | Double quotes | With lower-case letters | `FETCH FIRST 100 ROWS ONLY`; with `ROWNUM` and back | User-defined, from `ALL_PROCEDURES` | `dual`, `sys`, `system`; names starting `all_`, `cdb_`, `dba_`, `dbms_`, `gv$`, `user_`, `utl_` or `v$` |
| `db2` | Double quotes | With lower-case letters | `FETCH FIRST 100 ROWS ONLY`; as `LIMIT` and back | All, from `SYSCAT.ROUTINES` | `session`, `sysfun`, `sysibm`, `sysibmadm`, `syscat`, `sysproc`, `sysstat`, `systools` |
| `hana` | Double quotes | With lower-case letters | `TOP 100`; as `LIMIT` and back | User-defined, from `SYS.FUNCTIONS` | `dummy`, `public`, `sys`; names starting `_sys_` or `m_` |
| `teradata` | Double quotes | No | `TOP 100`; as `QUALIFY` or `SAMPLE` | All, from `DBC.FunctionsV` | `dbc`, `sys_calendar`, `sysbar`, `syslib`, `sysspatial`, `sysudtlib`, `td_analytics_db`, `td_sysfnlib`, `td_sysxml`, `tdstats` |
| `firebird` | Double quotes | With lower-case letters | `FETCH FIRST 100 ROWS ONLY`; as `FIRST` and back, and `ROWS` as `FETCH FIRST` | User-defined, from `RDB$FUNCTIONS` | Names starting `rdb$`, `mon$` or `sec$` |
| `snowflake` | Double quotes | With lower-case letters | `LIMIT 100`; as `TOP` or `FETCH FIRST`, and back | All, from `SHOW FUNCTIONS` | `information_schema`, `snowflake` |
| `googlesql` | Backticks | No | `LIMIT 100`, as a step in pipe syntax | User-defined, in BigQuery: from `INFORMATION_SCHEMA.ROUTINES` of the connection's `location`, or of `region-us` and `region-eu` | `information_schema`, `spanner_sys`; wildcard tables (`events_*`) |
| `spark` | Backticks | No | `LIMIT 100`, as a step in pipe syntax | All, from `SHOW FUNCTIONS`, each described by `DESCRIBE FUNCTION` when first needed; in Impala, the built-ins from `_impala_builtins` with the current database's own | `global_temp`, `information_schema`, `system` |
| `trino` | Double quotes | With capitals | `LIMIT 100`; as `FETCH FIRST` and back | All, from `SHOW FUNCTIONS` | `information_schema`, `system` |
| `redshift` | Double quotes | With capitals | `LIMIT 100`; as `TOP` and back | User-defined, from `svv_redshift_functions` or `pg_proc` | `information_schema`; names starting `pg_`, `stl_`, `stv_`, `svcs_`, `svl_`, `svv_` or `sys_` |
| `clickhouse` | Backticks | No | `LIMIT 100`; as `FETCH FIRST` and back | All, from `system.functions` | `information_schema`, `system` |
| `druid` | Double quotes | No | `LIMIT 100` | All, from `INFORMATION_SCHEMA.ROUTINES` | `information_schema`, `sys` |
| `pinot` | Double quotes | No | `LIMIT 100` | None | None |
| `dremio` | Double quotes | No | `LIMIT 100`; as `FETCH FIRST` and back | None | `information_schema`, `sys` |
| `solr` | Backticks | No | `LIMIT 100` | None | None |
| `opensearch` | Backticks | No | `LIMIT 100` | None | None |
| `datafusion` | Double quotes | With capitals | `LIMIT 100` | All, from `SHOW FUNCTIONS` | `information_schema` |
| `questdb` | Double quotes | No | `LIMIT 100` | All, from `functions()` | `information_schema`, `telemetry`; names starting `pg_` |
| `tdengine` | Backticks | With capitals | `LIMIT 100` | User-defined, from `information_schema.ins_functions` | `information_schema`, `performance_schema` |
| `sqlpp` | Backticks | No | `LIMIT 100` | User-defined, from `system:functions` | `system` |
| `cosmos` | None | No | `TOP 100`; as `OFFSET 0 LIMIT` and back | None | Every name: none is flagged |
| `cql` | Double quotes | With capitals | `LIMIT 100` | User-defined, from `system_schema.functions` | `system`; names starting `system_` |
| `partiql` | Double quotes | No | None: DynamoDB has no `LIMIT` | None | None |
| `influxql` | Double quotes | No | `LIMIT 100` | None | `_internal` |
| `soql` | None | No | `LIMIT 100` | None | None |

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
  it offers the filter keys of the connection's store: Qdrant's `must`
  and its kin, Weaviate's `path`, `operator` and `value...`, or Chroma's
  and Pinecone's `$and`, `$or` and fields (and none for Milvus, whose
  filter is a string). A document with no connection is offered every
  store's, each saying which store takes it. In MongoDB, `foreignField`
  in `$lookup` (and `connectFromField` and `connectToField` in
  `$graphLookup`) offers the fields of the collection `from` names, and
  `$db` the databases in the catalog. Inside a string that holds a
  language of its own, it follows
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
  filter; and collections the cached catalog does not hold, once it lists
  them all, and never on a connection with `pin`, which lists only what
  its pins name. A comment is a syntax error too, since the check refuses
  it: only the directive line may be one. Until a statement is free of
  syntax errors, only those show, beside the check's verdict.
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

#### The text languages

Each text language has an engine of its own, with a parser for its
grammar that carries on past mistakes, so the query you are typing still
has a shape. What they share:

- **Completion** follows the place in the statement, and offers only
  what the read-only check lets run: the commands, clauses, operators and
  procedures that read. Names come from the
  connection's catalog, as [below](#the-catalog-and-function-lists), and
  from the names the query makes. In SPL, ES|QL, SPARQL, AQL and
  SurrealQL a function comes with its required parameters as
  placeholders, in editors that take snippets. In those five, Redis
  commands and A1 ranges, a completion replaces the whole name typed,
  `$`, `:` and quotes included, where an editor's idea of a word would
  stop short.
- **Hover** shows a function's signature and what it does, a command's
  or clause's syntax, and what the cached catalog holds of a name.
- **Signature help**, in all but A1 ranges, shows the parameters of the
  call or command you are typing, and which one you are on.
- **Diagnostics**, with the [codes](#diagnostic-codes) below: syntax
  errors (`syntax`) at every place a statement does not parse, in all but
  A1 ranges; names the cached catalog does not have (`unknown-name`), as
  warnings; and the mistakes each engine knows beyond those, each with a
  code that says what it is, such as a call with the wrong number of
  arguments (`arity`). A name is called unknown only against a cached
  listing that holds every name it could be: never on a connection with
  `pin`, which lists only what its pins name (a table's columns, which
  pins never cut, aside). The checks never ask the database.
- **Code actions**, in all but SPARQL, change a misspelt name to the
  closest one the catalog or the language has.
- **Formatting** of the document, or of the statements a selection
  touches, changes only the whitespace between words, and in Cypher the
  case of keywords. Comments stay where they were, and formatting twice
  changes nothing more. A statement with a syntax error is left as
  written, as in every engine.
- **The outline** lists each statement, with the names it binds or the
  commands it runs where it has them.

#### Cypher

The Cypher engine serves Neo4j, Amazon Neptune's openCypher, and the
queries inside FalkorDB's `GRAPH.RO_QUERY` (see
[Redis commands](#redis-commands)). It follows Cypher's scoping: a
pattern binds the variables it introduces, `WITH` keeps only what it
lists, `UNION` starts again, and a subquery sees the variables around it.

- **Completion**: the clauses that may come next, only those that read;
  labels after `:` in a node, and relationship types after `:` in a
  relationship; a variable's properties after `p.`, by the labels it was
  matched with, and the keys of a pattern's `{...}`; the variables in
  scope, functions and the words that start a value, with namespaced
  functions a part at a time (`date.` offers `truncate`); after `CALL`,
  the procedures gridpnt runs, and after `YIELD`, the columns the
  procedure returns. Labels, types and properties come from the catalog
  and from the patterns the document writes, so a document with no
  connection still completes the names it uses.
- **Hover** on a function or procedure, with the columns a procedure
  yields; a label or relationship type, with the properties seen in a
  sample; a property, with its types under the variable's labels; a
  variable, with what it is bound to, such as `node (:Person)`; and a
  clause's keyword.
- **Signature help** for functions and procedures, and for `all`, `any`,
  `none`, `single` and `reduce`.
- **Diagnostics**: syntax errors; and as warnings, a label or
  relationship type the cached catalog does not have (`unknown-name`), a
  variable used where none is bound, in a statement that parses
  (`unbound-variable`), and a `$parameter`, which has no value, since
  gridpnt sends Cypher without parameters (`unset-parameter`); and as an
  error, a function called with the wrong number of arguments (`arity`).
- **Definition, references, highlights and rename** for variables.
  Labels, relationship types and property keys belong to the graph, not
  to the query, so they are not renamed. A new name that is not a plain
  word, or is one Cypher reserves, is written in backticks, and one that
  another variable of the statement has is refused. A column a `YIELD`
  names keeps the procedure's name for it: renaming `label` in
  `CALL db.labels() YIELD label RETURN label` to `x` writes
  `YIELD label AS x RETURN x`, and renaming the alias back to `label`
  takes the `AS` away.
- **Formatting** as Neo4j's style guide writes Cypher: one clause a line,
  `YIELD` on its `CALL`'s line, and a subquery's clauses indented two
  spaces inside its braces; keywords in upper case, and `true`, `false`
  and `null` in lower case; patterns tight, as
  `(a:Person)-[:KNOWS]->(b)`, and maps as `{name: 'x'}`. An empty line
  between clauses is kept.
- **Code actions** change a misspelt label, relationship type or variable
  to the closest one.
- **Inlay hints** name the parameter before each argument of a call that
  takes two or more, as in `substring(original: 'abc', start: 1)`.
- **The outline** lists each statement with the variables it binds.

#### KQL

The KQL engine serves Azure Data Explorer, Fabric Eventhouse, Azure
Monitor Logs and Application Insights. It follows the columns down a
pipeline as Kusto does: a table's come from the catalog and a `let`
name's from its value; `extend` adds, `project` keeps what it lists,
`summarize` leaves its groups and aggregates (with Kusto's names for
unnamed ones, such as `count_`), and `join` and `lookup` add the other
side's. After an operator it does not follow, such as a plugin, the
columns are only "at least these", and none is called unknown.

- **Completion**: tables, `let` names and source commands such as `print`
  where a query starts; after `|`, the operators gridpnt runs; where a
  value goes, the columns at that stage (aggregations first in
  `summarize`), functions and `let` names; plugins after `evaluate`,
  chart types after `render`, join kinds after `kind=`, a database's
  tables after `database('...').`, and the words that may follow a value,
  such as `by`, `asc`, `has` and `and`.
- **Hover** on a table, with its database, description and columns; a
  column, with its type and where it comes from; an operator, with its
  syntax; a function; and a `let` name, with its definition.
- **Signature help** for functions, and for an operator's syntax, with
  the part you are in.
- **Diagnostics**: syntax errors; as errors, a word in the wrong case,
  such as `Where`, since KQL is case-sensitive (`case`), and a call with
  the wrong number of arguments (`arity`); and as warnings
  (`unknown-name`), a table or view the cached catalog does not have, and
  a column a stage does not receive. A table is judged only once the
  cache lists the tables of every database, since a query reads the
  connection's own database, which the language server does not know; a
  name `| as` gives is no table. A column is judged only when the cache
  holds every column before the stage, and the check never asks the
  database for them.
- **Definition, references, highlights and rename** for `let` names and
  the parameters of a `let` function. Tables and columns are not renamed,
  not even a column the query makes with `extend`. A new name that is not
  a plain word is written as `['my name']`.
- **Formatting** as Kusto's own editors write KQL: each `let` statement
  and the query on lines of their own, and each `|` stage on a line of
  its own; a pipeline inside brackets stays on its line, and a function's
  body is indented four spaces. Nothing changes case.
- **Code actions** write a word in the right case, and change a misspelt
  table or column to the closest one.
- **Inlay hints** show the name Kusto gives each unnamed aggregate of
  `summarize`, as in `count_ = count()`.
- **The outline** lists each statement with its `let` names and
  functions.

#### PromQL and MetricsQL

One engine reads PromQL, for Prometheus and the services that speak it,
and MetricsQL, for VictoriaMetrics. The catalog gives metric names with
their types, and each metric's label names.

- **Completion**: metric names, functions and aggregations where a value
  goes; a metric's label names inside its `{...}` and in a label list
  such as `by (...)`; a label's values after a matcher's operator and
  inside its quotes, from the document's other matchers for that label,
  since the catalog keeps no values; durations inside `[...]` and after
  `offset`; `start()` and `end()` after `@`; and the operators and
  modifiers that may follow a value. MetricsQL's own functions are
  offered only in a MetricsQL document. Its `default`, `if`, `ifnot`,
  `limit` and `keep_metric_names`, and `or` between label matchers, are
  not offered: the read-only check reads every query as PromQL and
  refuses them.
- **Hover** on a metric, with its type and labels; a label; a function or
  aggregation; a duration, such as `5m`; and a keyword.
- **Signature help** for functions and aggregations.
- **Diagnostics**: syntax errors; as warnings, a metric, or a label of
  a metric, that the cached catalog does not have (`unknown-name`); and
  as errors, what Prometheus would refuse in a query that parses: a value
  of the wrong type (`type`), that is an instant vector given to a
  function that needs a range vector, a range after anything but a
  series selector (a subquery such as `[30m:1m]` aside), a range vector
  or a string given to an operator, two scalars compared without `bool`,
  or a range query whose expression is a range vector; a function
  Prometheus does not have (`unknown-function`), such as one of
  MetricsQL's; and a call with the wrong number of arguments (`arity`).
  MetricsQL is lenient about types, so in a MetricsQL document only
  names and argument counts are checked, and an unknown function is only
  a warning.
- **No definition, references or rename**: a query names nothing of its
  own.
- **Formatting** on one line, spaced as Prometheus prints a query:
  `sum by (job) (rate(http_requests_total{job="api"}[5m]))`. A query
  longer than 100 characters is broken at its outermost level: an
  operator goes on a line of its own between its operands, or each
  argument of a call on a line of its own, indented two spaces.
- **Code actions** change a misspelt metric, label or function to the
  closest one, and add `[5m]` where a function needs a range vector and
  is given a series selector.
- **Inlay hints** name the parameter before each argument of a call that
  takes two or more, as in `topk(k: 5, v: up)`.
- **Header lines**: see [below](#header-lines).

#### LogQL, LogsQL and Logs Insights

The three log languages, for Grafana Loki, VictoriaLogs and CloudWatch
Logs Insights, read a query as a pipeline: a stream selector or filters,
then stages, pipes or commands after `|`. The catalog gives Loki's stream
labels and their values, VictoriaLogs' stream fields and their values,
and the log groups of Logs Insights with the fields found in each. Their
header lines are [below](#header-lines).

- **Completion in LogQL**: where a query starts, the stream selectors the
  catalog knows, such as `{app="api"}`, and the range functions and
  aggregations; in a selector, label names, then a label's values; after
  a selector or a stage, the line filters and stages (`|= "…"`,
  `| json` ...), and inside a range function, a range such as `[5m]`;
  `logfmt`'s flags; and labels after `unwrap`, `drop` and `keep`, and in
  `by (...)`.
- **Completion in LogsQL**: `field:` for each field the catalog and the
  query know; durations after `_time:`; the cached stream filters after
  `_stream:`; the filter calls, and a stream field's values, after
  another `field:`; and after `|`, the pipes, then what each takes.
- **Completion in Logs Insights**: the commands gridpnt runs, then what
  each takes: fields (the built-in `@` ones, the log groups' and those
  the query names) and functions, with aggregations first in `stats`;
  and after a value, the words that may follow it, such as `as`, `by` and
  `like`.
- **Hover** on a stage, pipe or command, with its syntax; a line filter
  or a LogQL flag; a function; a duration; and a label or field: a stream
  label's values, a built-in field's meaning, the log groups a field was
  found in, or the stage that names one of the query's own.
- **Signature help** for functions, and for LogsQL's filter calls, such
  as `range(min, max)`.
- **Diagnostics**: syntax errors; as warnings, a stream label, stream
  field or log group the cached catalog does not have (`unknown-name`);
  and as errors, a call with the wrong number of arguments (`arity`) and
  what the database would refuse in a query that parses (`refused`).
  Loki refuses a range function with no range or no log query,
  `| unwrap` where the function does not take it or left out where it
  must be, log lines where numbers belong, a range outside a range
  function, and a selector whose every matcher also matches an empty
  value; VictoriaLogs, a pipe missing what it needs, such as `limit` with
  no number or `stats` with no function; Logs Insights, an aggregation
  outside `stats`.
- **Definition, references, highlights and rename** for the names a
  query gives: in LogQL, a label `json` or `logfmt` extracts as
  `name="path"`, or `label_format` makes; in LogsQL, a name after `as`, a
  `stats` result named without `as`, and the new name in `copy` or
  `rename`; in Logs Insights, a name after `as` or `into`, and the names
  `parse` gives. A name from the logs, such as a stream label or
  `@message`, is not the query's to change, so it is not renamed. A new
  LogQL label is letters, digits and `_`, not starting with a digit; a
  LogsQL field that needs quotes gets double quotes, and a Logs Insights
  one backticks. In LogQL, a label a `line_format` or `label_format`
  template reads, as `{{.code}}`, is one of its uses too: references and
  highlights find it, and rename changes it. A `label_format` template
  reads the labels from before its stage, so in
  `label_format a="{{.a}}-x"` the `.a` is the `a` an earlier stage gave.
- **Formatting of LogQL** as Loki's own prettifier lays it out: on one
  line when it fits in 100 characters, otherwise broken open from the
  outside in, with a log query's line filters and stages each on a line
  under its selector, and a call's arguments each on a line of its own.
- **Formatting of LogsQL** never joins words you kept apart, nor parts
  words you wrote together, since `err*` and `err *` are not the same
  filter. It takes the spaces from inside brackets and before a comma,
  puts one after a comma and around `|`, and makes any run of spaces
  one; a query longer than 100 characters puts each pipe on a line of
  its own.
- **Formatting of Logs Insights** puts each command on a line of its own,
  from the second on starting with `| `, and keeps the case you wrote.
- **Code actions** change a misspelt stream label, stream field or log
  group to the closest one, and in LogQL add `[5m]` after a range
  function's log query.
- **Inlay hints** name the parameter before each argument of a call that
  takes two or more, as in `quantile_over_time(phi: 0.99, ...)`.
- **The outline** lists each query with the names it gives.

#### Header lines

PromQL, MetricsQL and the log languages take lines that gridpnt reads
before the query, and removes before sending it: `# range <duration>`,
with `step <duration>` in PromQL, MetricsQL and a LogQL metric query, and
in Logs Insights `-- log groups: <name>, ...`. The database pages say
what each asks for. In PromQL and MetricsQL only a query's first line can
be one; in the log languages, each line at the top, up to the query.

- **Completion** on a `# range` line offers durations, then `step` and
  durations again where a step is allowed; on a `-- log groups:` line,
  the cached log groups the line does not name yet.
- **Hover** says what the line asks for, such as "a range query over the
  last 6 hours, a point every 5 minutes", and on a log group's name, its
  class, stored size and the fields found in it.
- **Diagnostics**: a log group the cached catalog does not have is a
  warning (`unknown-name`), with a quick fix for a misspelling, unless
  the cache holds 10,000 log groups, the most gridpnt lists, when it may
  just be past the end of the list, or on a connection with `pin`. In
  PromQL, a range query whose expression is a range vector, such as
  `up[5m]`, is an error (`type`).
- **Formatting** keeps the header lines first, as written.

SPL takes `# range` lines too, without a step, and its engine reads them
as comments. On such a line, finished or still being typed, completion
offers durations and nothing else. A `#` line after them is part of the
search, since SPL has no `#` comments, and is marked as such
(`not-a-comment`, information).

#### SPL and ES|QL

SPL, for Splunk, and ES|QL, for Elasticsearch, are pipelines of commands
joined by `|`, and their engines follow the fields, or columns, along the
pipeline: those of the indexes the query reads, as the catalog has them,
then what each command makes, replaces or drops. In SPL, `eval`,
`rename`, `stats ... as`, `rex` groups, `spath` and `lookup` make
fields; in ES|QL, `ROW`, `EVAL`, `STATS`, `RENAME`, `DISSECT`, `GROK`,
`ENRICH`, `LOOKUP JOIN` and `CHANGE_POINT` make columns, and `KEEP` and
`DROP` narrow them.

- **Completion**: after `|`, the commands gridpnt runs. In SPL, indexes
  after `index=` and their source types after `sourcetype=`, search terms
  such as `earliest=`, a command's options, such as `span=`, and the
  statistics functions in `stats`, `chart`, `timechart` and the like. In
  ES|QL, the source commands where a query starts, indexes after `FROM`,
  metadata fields after `METADATA`, and types after `::`. In both, the
  fields or columns there are at the cursor, and functions where a value
  goes, in ES|QL aggregations only in `STATS`, and first there.
- **Hover** on a command, with its syntax; a function; an index, with its
  fields, or in SPL its source types; an SPL source type or option; and a
  field or column, with its type and where it comes from, or the command
  that made it and on which line.
- **Signature help** for functions.
- **Diagnostics**: syntax errors; and with the code `unknown-name`, as
  warnings, an index the cached catalog does not have (in ES|QL, also a
  data stream or alias), and in ES|QL a column that no index or earlier
  command has, once every index the query reads has its fields cached.
  In SPL, a `#` line after the [header lines](#header-lines) is marked as
  search text.
- **Definition, references, highlights and rename** for the fields and
  columns a query makes. References and highlights also find the uses of
  one an index has, but that one is the data's, so it is not renamed. A
  new SPL name may hold no quotes, `|`, brackets, backslashes or
  backticks, and goes in single quotes where it needs them; a new ES|QL
  name that is not a plain word goes in backticks.
- **Formatting**: one command a line, each after the first starting with
  `| `. SPL keeps the spaces inside a command, one for several, and adds
  none between words written together, since in SPL a space can change
  what is searched; ES|QL puts one space between words and around
  operators, and none inside brackets.
- **Code actions** change a misspelt command or function, and in ES|QL a
  column no command has, to the closest one.
- **Inlay hints** name the parameter before a literal argument, as in
  `round(bytes, digits: 2)`.
- **The outline** lists each query with its commands.

#### SPARQL

The SPARQL engine reads SPARQL 1.1 queries, for every SPARQL endpoint,
Neptune's included. It binds two kinds of names: variables (`?x` and `$x`
are one), each subquery being a scope of its own but for what it
projects, and prefixes, declared by `PREFIX` and used by every prefixed
name. The catalog gives classes, by their IRIs, and the predicates their
instances use.

- **Completion**: `PREFIX`, `BASE` and the query forms where a query
  starts; after `PREFIX`, well-known prefixes with their namespaces, such
  as `foaf:`, `schema:` and `wdt:`; the query's variables; inside a
  pattern, the pattern keywords (`OPTIONAL`, `FILTER` ...), classes after
  `a` or `rdf:type`, and predicates after a subject, those of the
  subject's class first; functions in expressions; and solution modifiers
  after the pattern. A class or predicate is written with a prefix the
  query declares, else with a well-known prefix, which a code action then
  declares, else as a full IRI.
- **Hover** on a variable, with where it is bound and used; a prefixed
  name or IRI, with what it stands for and, from the catalog, a class's
  predicates or the classes whose instances use a predicate; a prefix
  declaration; a function; and a keyword.
- **Signature help** for functions, such as
  `REGEX(text, pattern, [flags])`.
- **Diagnostics**: syntax errors; a prefix the query does not declare
  (`undeclared-prefix`, a warning: an endpoint that does not predefine it
  refuses the query); a prefix declared and never used (`unused-prefix`,
  a hint); a variable no pattern binds, so that it has no value
  (`unbound-variable`, a warning); and a class after `a` that the cached
  catalog does not have (`unknown-name`, a warning), checked only while
  the catalog holds fewer than 500 classes, since it lists no more.
- **Definition, references, highlights and rename** for variables and
  prefixes, which the query binds itself, so any of them can be renamed.
  A prefix's rename changes its `PREFIX` and every name written with it;
  a variable keeps the `?` or `$` each use was written with.
- **Formatting**: each `PREFIX` and `BASE` on a line of its own, then the
  query form; `{` ends its line and `}` stands on its own; one triple a
  line, with a `;` continuation indented; each pattern keyword and
  solution modifier starts a line. A small group, of one triple and no
  comment, stays on its line: `OPTIONAL { ?s ex:p ?o }`.
- **Code actions** declare a well-known prefix a name uses; write the
  query's full IRIs with prefixes, declaring the well-known ones they
  need; and write the prefixed name at the cursor as a full IRI.
- **Inlay hints** name the parameter before a literal argument.
- **The outline** lists each query with its prefixes and the variables it
  selects.

#### AQL and SurrealQL

AQL, for ArangoDB, and SurrealQL, for SurrealDB, read documents from
collections or tables, whose attributes or fields the catalog samples.

In AQL, `FOR`, `LET`, `COLLECT` (its groups, aggregates, `INTO` and
`WITH COUNT INTO`), `WINDOW` and `PRUNE` bind variables. Each query and
subquery is a scope that sees the scopes around it, and `COLLECT` hides
the variables before it. A name that is no variable in scope is a
collection, as AQL reads it.

In SurrealQL, `LET` binds a parameter for the rest of its statement: a
`$name` is the last `LET $name` before it in the same statement. gridpnt
runs one statement at a time, so a `LET` in another statement sets
nothing here, and the read-only check refuses `LET` itself, which
changes the session. SurrealDB's own parameters, such as `$this`,
`$parent` and `$auth`, are bound by the server.

- **Completion in AQL**: the operations that read, where one may start;
  collections after `FOR ... IN` and `WITH`, with the traversal words
  (`OUTBOUND` ...) after `IN`; the variables in scope; and after `doc.`,
  the attributes of the collection a `FOR` variable iterates.
- **Completion in SurrealQL**: the statements that read (`SELECT`,
  `INFO FOR` and `SHOW CHANGES FOR TABLE`); tables after `FROM`,
  `INFO FOR TABLE` and a graph arrow (`->`); the fields of the tables a
  `SELECT` reads, even where its `FROM` comes after the cursor; the
  clauses that may follow; after `$`, the parameters set before the
  cursor in its statement and SurrealDB's own; and a namespace's
  functions after
  `string::` and the like. In both languages, a function comes with its
  required parameters as placeholders.
- **Hover** on a variable or parameter, with the operation or `LET` that
  binds it and, for an AQL `FOR` variable, its collection; a collection
  or table, with its attributes or fields; an attribute or field, with
  its type; a function; and a keyword.
- **Signature help** for functions, such as SurrealQL's
  `string::slice(string, start, [length])`.
- **Diagnostics**: syntax errors; with the code `unknown-name`, as
  warnings, a collection or table the cached catalog does not have, and
  in AQL a name that is neither a variable in scope nor a collection (a
  view AQL reads with `SEARCH` is never marked, since the catalog does not
  list views); and in SurrealQL a parameter no `LET` of its statement
  sets before it, which SurrealDB reads as `NONE` (`unset-parameter`, a
  hint).
- **Definition, references, highlights and rename** for AQL's variables
  and SurrealQL's parameters, each within its statement. Names bound
  outside the query are not
  renamed: AQL's `CURRENT`, `NEW` and `OLD`, and SurrealDB's own
  parameters, which no parameter may be renamed to either. A new AQL name
  must be a plain word and no keyword, and a variable written as
  `{ name }` in an object becomes `{ name: new }`, so the attribute keeps
  its name.
- **Formatting**: AQL puts one operation a line, the operations after a
  `FOR` indented under it, and a subquery of several operations on lines
  of its own between its brackets. SurrealQL puts each clause of a
  `SELECT` (`FROM`, `WHERE`, `ORDER BY` ...) on a line of its own, and
  each statement after a `;` on a new line.
- **Code actions** change a misspelt collection, table, AQL variable or
  function to the closest one.
- **Inlay hints** name the parameter before a literal argument, as in
  `SUBSTRING(name, offset: 1, length: 2)`.
- **The outline** lists each AQL query with its variables, and each
  SurrealQL block of several statements with its statements.

#### Redis commands

Each line is one command, read as the read-only check reads it: words
separated by spaces, a quoted part belonging to its word. The engine
knows the commands gridpnt runs on Redis, Valkey and the compatible
stores argument by argument, as the check allows them, so each argument
has a role: a key, another parameter, an option word or an option's
value.

- **Completion**: at the start of a line, the read commands gridpnt
  runs, and nothing that writes; then the option words that may stand
  next, and a parameter's choices, such as `OBJECT`'s subcommands; for a
  key, the keys of every cached database, those of the type the command
  reads first, quoted when they hold spaces; and after `MATCH`, patterns
  made from the cached keys, such as `user:*`.
- **Hover** on a command, with its syntax, what it does and the kind of
  value it reads; an option; a key, with its type and database, as the
  catalog has them; and a parameter. On a command gridpnt does not run,
  it says so.
- **Signature help** shows the command's syntax and the argument you are
  on: a parameter, or an option and its values.
- **Diagnostics**: on a line the check accepts, a quote never closed or a
  quoted argument with no space after it (`syntax`); on a line it
  refuses, of a command gridpnt runs, where the arguments go wrong, such
  as one the command does not take or one left out (`arity`, an error),
  beside the check's own reason.
- **No definition, references or rename** outside `GRAPH.RO_QUERY`'s
  query (below): a command names nothing of its own.
- **Formatting** leaves one space between arguments; a line with a quote
  never closed is left as written.
- **Code actions** on a refused command offer a read that does the same:
  `SCAN 0 MATCH pattern COUNT 1000` for `KEYS pattern`, and `SORT_RO`,
  `GEORADIUS_RO`, `GEORADIUSBYMEMBER_RO`, `BITFIELD_RO` and
  `GRAPH.RO_QUERY` for the commands they read for, unless the line asks
  one to write, as with `STORE`. Otherwise they change a misspelt
  command to the closest one gridpnt runs.
- **Inlay hints** name the parameter before a number, as in
  `LRANGE list start: 0 stop: 9`.

FalkorDB's `GRAPH.RO_QUERY` takes a Cypher query in a string. Inside it,
the [Cypher](#cypher) engine answers, at the string's place in the line:
completion, hover, signature help, definition, references and
highlights, its diagnostics and its highlighting. It reads the query
without a catalog, since a Redis connection's catalog lists keys, not a
graph's labels, so labels complete from the query alone and are never
marked unknown. Rename, formatting, code actions and inlay hints stop at
the string.

#### A1 ranges

Each line is one range of Google Sheets or Excel Online: a sheet and,
after `!`, at most one rectangle of cells. The read-only check says what
is wrong with a range it refuses; the engine adds what only the catalog
knows. Neither catalog is remembered between runs, since header cells
are data, so the language server has one only while it may open the
connection: the target `gridpnt lsp` was started with, or one you chose
with `gridpnt.useConnection`.

- **Completion**: sheet names, quoted when they need it, as
  `'My Sheet'`; after `!` or `:`, the columns by letter, each with its
  header's name, and in Google Sheets the whole grid, such as
  `A1:D1000`.
- **Hover** on the sheet, with what the catalog says of it and its
  columns, and on the cells, with the rectangle they cover, such as
  "columns B to C, rows 2 to 5: 2 × 4 cells", and those columns' names.
- **Diagnostics**: a sheet the cached catalog does not have, in any case
  of its name (`unknown-name`, a warning), and in Google Sheets a range
  that starts below the sheet's last row or right of its last column,
  where there are no cells (`outside-grid`, a warning).
- **Code actions** quote a sheet name that needs quotes, change a
  misspelt sheet name to the closest one, and write a range given
  bottom-right first, such as `D50:A1`, top-left first.
- **No signature help, rename, formatting or inlay hints**: a range has
  nothing for them to do.

#### Diagnostic codes

Every diagnostic has the source `gridpnt` and a code, which your editor
can show and filter on:

| Code | Severity | Languages | What it marks |
|---|---|---|---|
| `write`, `ddl` | Warning; information on a connection with `write = on` | All | A statement that changes data or structure, on its first line |
| `session`, `multiple`, `unknown` | Warning | All | A session command, more than one statement, or a statement the check does not recognise, on its first line |
| `context` | Warning, or information | All | A mistake in the directive, or a dialect in another language than the connection's |
| `syntax` | Error | SQL, JSON, the text languages but A1 ranges | Where a statement does not parse: the first place in a SQL statement, every place in the others; in Redis commands, only on a line the check accepts |
| `unknown-table`, `unknown-column` | Warning | SQL | A table, view or column the cached catalog does not have |
| `guard` | Warning | JSON | The read-only check's reason, on the part of the statement it is about |
| `schema` | Warning | JSON | An operator the database does not have, a value of the wrong kind, a key that does not belong there, or a required key left out |
| `filter` | Error | Meilisearch | A filter Meilisearch would refuse, though the check lets it through |
| `catalog` | Warning | JSON | A collection, table, index, database or node the cached catalog does not have; never an etcd key |
| `unknown-name` | Warning | The text languages | A name the cached catalog does not have, such as a label, table, column, metric, index, log group, class, collection or sheet; never on a connection with `pin`, but for a table's columns |
| `unknown-function` | Error; a warning in MetricsQL | PromQL and MetricsQL | A function the language does not have, such as one of MetricsQL's in a PromQL document |
| `arity` | Error | Cypher, KQL, PromQL and MetricsQL, LogQL, LogsQL, Logs Insights, Redis commands | A call with the wrong number of arguments; in Redis commands, on a line the check refuses, of a command gridpnt runs, an argument the command does not take, one it needs and is not given, or an option without its values |
| `type` | Error | PromQL | A value of the wrong type, such as an instant vector given to a function that needs a range vector |
| `case` | Error | KQL | A word in the wrong case, such as `Where`, since KQL is case-sensitive |
| `refused` | Error | LogQL, LogsQL, Logs Insights | What the database would refuse in a query that parses, such as `rate` with no range in LogQL |
| `not-a-comment` | Information | SPL | A `#` line after the header lines, which Splunk searches for rather than skips |
| `undeclared-prefix` | Warning | SPARQL | A prefixed name whose prefix the query does not declare |
| `unused-prefix` | Hint | SPARQL | A `PREFIX` the query never uses |
| `unbound-variable` | Warning | SPARQL, Cypher | A variable no pattern binds, or in Cypher one used where none is bound, so it has no value |
| `unset-parameter` | Hint in SurrealQL, warning in Cypher | SurrealQL, Cypher | A `$parameter` with no value: in SurrealQL one no `LET` of its statement sets before it, which SurrealDB reads as `NONE`; in Cypher any, since gridpnt sends Cypher without parameters |
| `outside-grid` | Warning | A1 ranges | A Google Sheets range that starts below the sheet's last row or right of its last column |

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
| SPARQL | `sparql` | `.rq`, `.sparql` | A blank line outside braces, or inside them before what starts a new query; `PREFIX` and `BASE` lines stay with the query after them |
| AQL | `aql` | `.aql` | A blank line |
| SurrealQL | `surrealql` | `.surql`, `.surrealql` | A blank line |
| Redis commands | `redis` | `.redis` | Each line |
| A1 ranges | `a1` | | Each line |

In the languages split at blank lines, a comment on lines of its own
belongs to the statement after it, so a header such as `# range 1h` stays
with its query. A bracket left open, as while you type one, does not
join the statements after it into one: in SPARQL a blank line before
`PREFIX`, `BASE`, `ASK`, `CONSTRUCT`, `DESCRIBE`, or a `SELECT` at the
start of its line, ends the statement even inside braces, and in MongoDB
the next statement starts with every bracket closed. The open bracket is
then a syntax error of its own statement, and the others keep theirs.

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
is cached, and only a listing that holds every name there could be. On a
connection with `pin`, which lists only the parts of the catalog its
pins name, no name is called unknown, in any language, but for a
table's columns, which pins never cut. The language server asks only
through a connection it may open:

- the target it was started with;
- a SQLite, DuckDB or Access file in `connections.ini`, even one a
  document names only in its directive;
- a connection you chose with `gridpnt.useConnection`.

A connection over the network that a document names only in its
directive is never opened: the language server answers from its catalog
cache alone. Browse it in the grid to fill the cache, or choose it with
the command.

For functions, gridpnt reads the engine's own list where the engine gives
one: the table under [SQL](#sql) says what each dialect reads, and from
where. Where an engine gives only the functions its users wrote, they are
added to the built-in list. Databricks, Spark and Hive name their
functions without describing them, so the language server asks
`DESCRIBE FUNCTION` about one the first time it needs it, for hover,
completion or signature help, up to 32 a session. Impala lists its
built-ins with their signatures in `_impala_builtins`, scalar, aggregate
and analytic apart, and its users' functions in the current database: each
list is read. BigQuery keeps a project's functions per region: they are
read from the region of the connection's `location`, or from both
multi-regions, `region-us` and `region-eu`, when it names none. The
language server reads only through a connection it may open, with fixed
queries that pass the same read-only check as any other. It keeps the
list beside the connection's catalog cache, as `functions-NAME.json`; in
later sessions it asks only for the server's version, and reads the list
again when that has changed. BigQuery gives no version, so the date
stands in, and its list is read at most once a day. Until a list arrives,
and where the engine gives none, a built-in list answers: the dialect's
own functions, with their signatures and descriptions, and standard SQL's
where the dialect has them. The text languages' lists of functions,
commands and operators are built into gridpnt.

The language server never starts a stopped Databricks warehouse or resumes
a suspended Snowflake one. On either, gridpnt refuses the first statement
that would start the warehouse, as it does for a query you run, and runs
whatever comes next. So once a statement the language server sends for
functions fails, because the warehouse stopped or for any other reason, it
sends nothing more for functions on that connection for the rest of the
session: no other form of the list, and no `DESCRIBE FUNCTION`, not even
one already asked for. Its first statement asks for the server's version,
so a warehouse that is not running when the session starts is asked
nothing else. It browses the catalog of both without a warehouse.

Apart from those catalog and function reads, the language server never
sends anything to a database.

### Speed

Requests run on worker threads and answer from an in-memory index of the
catalog cache. With 100,000 tables and a 5,000-line file, the targets at
the 95th percentile are 20 ms for completions and 50 ms for diagnostics
after an edit. Diagnostics can take longer on large documents, particularly
when many statements produce warnings. The server keeps the guard verdict
for each unchanged statement.

## The Neovim plugin

A small plugin for Neovim 0.10 or newer, in the repository's
`editors/nvim` folder, does in Neovim what a language server cannot:

- It runs the statement under the cursor, or what you select, in the
  gridpnt for the document's connection, and opens gridpnt in a window of
  its own when none is running.
- It chooses a document's connection and dialect from a list, and writes
  the choice into the [directive](#the-directive) when you want it to
  last.
- It finds tables, views and columns in the catalog of every connection,
  then inserts one's name or shows what the catalog holds about it.

Everything else comes from the [language server](#the-language-server),
which the plugin starts. Neither runs a statement itself: the gridpnt that
receives one checks it and runs it, as with `gridpnt send`.

### Installing it

Clone the repository, add the plugin's folder to Neovim's `runtimepath`,
and call `setup()`, in your `init.lua`:

```lua
vim.opt.runtimepath:append(vim.fn.expand("~/src/gridpnt/editors/nvim"))
require("gridpnt").setup()
```

With lazy.nvim:

```lua
{
  "ls-ads/gridpnt",
  config = function(plugin)
    vim.opt.runtimepath:append(plugin.dir .. "/editors/nvim")
    require("gridpnt").setup()
  end,
}
```

`setup()` starts `gridpnt lsp` for SQL and every other query language
whose extension gridpnt knows, giving a filetype to the extensions Neovim
has none for, such as `.kql` and `.promql`. Its options are all optional:

| Option | What it does | Default |
|---|---|---|
| `cmd` | The gridpnt program, as a list | `{ "gridpnt" }` |
| `target` | A connection or file that documents use unless they name another, as with `gridpnt lsp work` | None |
| `filetypes` | The filetypes to start the server for | Those of every query language |
| `pane` | Where gridpnt opens when none is running: `"float"`, `"split"`, `"vsplit"` or `"tab"` | `"float"` |
| `keymaps` | `true` for the keys below, or a table that changes some of them | `false` |

`:help gridpnt` covers the rest, once you run `:helptags` on the plugin's
`doc` folder.

### Commands and keys

| Command | What it does |
|---|---|
| `:GridpntSend` | Runs the statement under the cursor; with a range, such as `:'<,'>GridpntSend`, those lines |
| `:GridpntConnection [NAME]` | Uses the connection `NAME`, or one chosen from a list, which marks the one in use; after a choice from the list, offers to write it into the directive. With `!`, writes it without asking. |
| `:GridpntDialect [NAME]` | The same for the dialect |
| `:GridpntFind [TEXT]` | Finds catalog objects whose names match, then inserts the name of the one you choose or shows its details |
| `:GridpntOpen [NAME]` | Goes to the gridpnt for the connection, opening it if this Neovim has not |

With `keymaps = true`, each document the server serves gets
`<LocalLeader>r`, which runs the statement under the cursor, or in Visual
mode exactly what you selected; `<LocalLeader>c` and `<LocalLeader>d`,
which choose the connection and dialect; and `<LocalLeader>f`, which
finds. `keymaps = { run = "<leader>r", find = false }` changes one key and
leaves another out.

### Running a statement

The statement goes where `gridpnt send --to NAME` would send it: to the
gridpnt showing the document's connection or, for a document with no
connection, to the one gridpnt that is running. Neovim says
`gridpnt: sent` when it arrives, and the reason when gridpnt refuses it.

When no gridpnt is running for the connection, the plugin offers to open
one. It runs `gridpnt NAME` in a floating terminal window, or wherever the
`pane` option says, and sends the statement once gridpnt is listening,
waiting up to 30 seconds while it connects. For a document with no
connection, it first asks which connection to open, and the document uses
that connection for the rest of the session, as if you had chosen it with
`:GridpntConnection`. Closing the window leaves gridpnt running, and the
next statement you run brings the window back. `q` in gridpnt quits it
and closes the window; if gridpnt stops with an error, the window stays to
show it.

### Finding catalog objects

`:GridpntFind` searches the same cached catalogs as
[workspace symbols](#what-each-language-gets): what you have browsed in
gridpnt, or completion has read, in every connection. Choosing an object
then inserts its name after the cursor, such as `main.sales.orders` for a
table in SQL, or shows what the catalog holds about it, such as a table's
columns, in a float. A location such as
`gridpnt://catalog/work/main/sales/orders`, which your editor's workspace
symbol search gives, opens to the same details.
