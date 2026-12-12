# Keys

gridpnt is driven from the keyboard, with keys that work like vim's. They
are fixed, so they are the same on every machine. The arrow keys work as
`h` `j` `k` `l` do. Press `?` inside gridpnt to see the keys; any key
closes that list.

The top line shows the gridpnt badge and the two views: 1 data, whose
two panes, the catalog and the result, sit side by side (the one you are
in is named beside it), and 2 review, the agent review queue.

## Everywhere

| Key | What it does |
|---|---|
| `j` `k` | Down, up |
| `Ctrl-d` `Ctrl-u` | Half a page down, up |
| `gg` `G` | First row, last row |
| `5j` `12G` `12gg` | A count repeats a move; before `G` or `gg` it goes to that row |
| `gt` `gT` | Next view, previous view |
| `1gt` `2gt` | The data view, the review queue; back in the data view you are in the pane you left |
| `Tab` `Shift-Tab` | Switch between the catalog and the result |
| `Ctrl-w` `h`, `Ctrl-w` `l` | Go to the catalog, go to the result (`Ctrl-w` `w` switches) |
| `/` | Search the pane you are in |
| `n` `N` | Next, previous match |
| `:` | Run a query |
| `:w FILE` | Export the result to `FILE` (`.csv`, `.json` or `.md`) |
| `a` | Open the [agent review queue](agents.md#proposals-and-the-review-queue) |
| `g<` | Show the status line's message in full |
| `Ctrl-c` | Cancel the running query; with none running, quit |
| `Ctrl-l` | Redraw the screen, and read the colours and the review queue again |
| `?` | Show every key |
| `q` | Quit |

A search matches text anywhere in a name or cell, ignoring case unless you
type a capital letter, and moves as you type. In the catalog it searches
the entries that are listed; in the result, every cell, row by row.

## Catalog

| Key | What it does |
|---|---|
| `l` | Open: list what is inside, or a table's columns |
| `h` | Close |
| `Enter` | Preview the table or view, up to 1,000 rows |
| `y` | Copy the name |
| `Y` | Copy a `SELECT` for the table or view |
| `E` | Copy an ERD of the table, or of every table in the schema, as Mermaid text |
| `R` | Re-read this part of the catalog from the database |

The `SELECT` that `Y` copies lists the columns and, on most SQL databases,
asks for the first 100 rows the database's own way: `LIMIT 100`, or
`TOP 100` on SQL Server and its family and on Teradata, or
`FETCH FIRST 100 ROWS ONLY` on Oracle, Db2 and Firebird. A database with a
query language of its own gets a starting query in that language.

`E` copies an entity-relationship diagram (ERD): on a table, or on one of
its columns, the diagram of that table; on a schema, of every table in it,
up to 200. It is the Mermaid text [`gridpnt erd show`](cli.md#gridpnt-erd-show)
prints, drawn from the keys the database declares, and the status line
says how many tables and relationships it holds. A schema's diagram reads
the columns of each of its tables, so it runs like a query: `Ctrl-c` stops
it.

Columns show their type and marks such as `pk`, `not null` and
`fk -> other_table`, then their comment after `--` where the database keeps
one (PostgreSQL, MySQL, SQL Server, Snowflake, BigQuery, Databricks, DuckDB
and ClickHouse). When the entry under the cursor has a comment, the status
line shows it; `g<` shows the whole of it.

gridpnt remembers the catalog of most network databases between runs, so
the tree appears at once. `R` brings a part of it up to date.

## Result

| Key | What it does |
|---|---|
| `h` `l` or `b` `w` | Column left, right |
| `0` `$` | First column, last column |
| `s` | Sort by this column: ascending, then descending, then not at all. `NULL` sorts last either way. |
| `f` | Filter: keep the rows with a cell that contains what you type |
| `F` | Clear the filter |
| `y` | Copy the cell, or the selection |
| `Y` | Copy the row, its cells separated by tabs |
| `v` | Select from here: move to grow the block, `y` copies it (a line per row, tabs between cells), `v` or `Esc` stops |
| `c` | Copy the column's name |
| `Enter` | Show the whole cell |

Sorting and filtering work on the rows already loaded and never query the
database again. `:w FILE` exports the rows as you see them, filtered and
sorted.

## Prompt

At the `:`, `/` and `f` prompts:

| Key | What it does |
|---|---|
| `Enter` | Run the query, search, or keep the filter |
| `Esc` or `Ctrl-c` | Leave. A search puts the cursor back; a filter goes back to what it was |
| `Backspace` | Delete a character; on an empty line, leave |
| `Ctrl-u` | Clear the line |
| `Ctrl-w` | Delete the word before the cursor |
| `Ctrl-e` | At `:`, edit the statement in your editor (`$VISUAL`, else `$EDITOR`, else `vi` or Notepad). What you save comes back to the prompt, lines and comments kept, and runs when you press `Enter` |

## Whole cell or message

| Key | What it does |
|---|---|
| `j` `k` | Scroll a line |
| `Ctrl-d` `Ctrl-u` | Scroll ten lines |
| `g` | Back to the top |
| `y` | Copy all of it |
| `q`, `Esc` or `Enter` | Close |

## Write confirmation

On a connection in [write mode](connections.md#write-mode), a write asks
you to type the connection's name (or the name followed by `ALL ROWS`).

| Key | What it does |
|---|---|
| Letters | Type the confirmation |
| `Backspace` | Delete a character |
| `Ctrl-u` | Clear what you typed |
| `Enter` | Run the statement, if what you typed matches |
| `Esc` or `Ctrl-c` | Cancel |

## Agent review queue

| Key | What it does |
|---|---|
| `j` `k`, `gg` `G` | Move |
| `gt` `gT` | Leave for the next or previous view |
| `Enter` or `r` | Run the statement (a write asks for confirmation) |
| `e` | Edit it at the `:` prompt first |
| `x` or `d` | Reject a pending proposal |
| `y` | Copy the statement |
| `R` | Reload the queue |
| `q` or `Esc` | Close |

## Copying

Copying goes through your terminal (the OSC 52 escape sequence), so it
works over SSH too. Inside tmux, gridpnt sends it both plain and wrapped
for passthrough, so either `set -g set-clipboard on` or `set -g
allow-passthrough on` in your tmux configuration lets it through. A terminal takes only so much at once, so gridpnt refuses
to copy more than about 70,000 bytes and says so.
