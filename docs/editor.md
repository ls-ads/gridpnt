# Your editor

Two commands connect gridpnt to the editor you already use. `gridpnt run`
sends SQL from the editor to a running gridpnt, and `gridpnt lsp` gives the
editor completion and hover for the names in your catalog.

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
when you name none (or name `-`). The running gridpnt checks it with the
same [read-only check](safety.md#the-read-only-check) and runs it as if you
had typed it at `:`. The results appear in gridpnt, not in your editor.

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

## Completion and hover

`gridpnt lsp TARGET` is a language server for one connection or file. It
speaks the Language Server Protocol on standard input and output, so any
editor with an LSP client can use it.

- **Completion** of catalogs, schemas, tables, views and columns, and of
  the aliases and common table expressions in the statement you are
  writing. It offers table names from anywhere in the catalog it knows, so
  `from ord` can complete to `main.sales.orders`. A `.`, a backtick or a
  double quote asks for completion straight away.
- **Hover** over a table shows its columns and their types, and over a
  column, its type.

It works from the same catalog cache as the grid and `gridpnt mcp`, and
picks up what they read, so a part of the catalog you re-read in the grid
with `R` is soon up to date in your editor too. When it meets a table it
has not seen, it asks the database for that table's columns once. It reads
only the catalog: it never runs your queries.

For a named connection, it starts even when the database cannot be
reached (offline, or signed out), and answers from the cache alone. A
SQLite, DuckDB or Access file is read directly. For a database queried
with something other than SQL, it completes the names it knows but does
not read your text as SQL, and offers no hover.

One server serves one connection. To switch, start another with a
different `TARGET`, for example in a project's own editor settings.

### Editor set-ups

Neovim 0.11 or newer:

```lua
vim.lsp.config("gridpnt", {
  cmd = { "gridpnt", "lsp", "work" },
  filetypes = { "sql" },
})
vim.lsp.enable("gridpnt")
```

Helix, in `languages.toml`:

```toml
[language-server.gridpnt]
command = "gridpnt"
args = ["lsp", "work"]

[[language]]
name = "sql"
language-servers = ["gridpnt"]
```

Emacs, with Eglot:

```elisp
(with-eval-after-load 'eglot
  (add-to-list 'eglot-server-programs
               '(sql-mode . ("gridpnt" "lsp" "work"))))
```

`gridpnt lsp` exits with status 0 when the editor shuts it down properly
(a `shutdown` request before `exit`), and with status 1 otherwise, as the
protocol asks.
