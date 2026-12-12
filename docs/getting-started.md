# Getting started

This page takes you through a first session: open a database, find your way
around, run a query, save the result, and add a connection of your own. It
assumes gridpnt is [installed](install.md).

## Open a file

The quickest start is a file. A SQLite database opens as it is:

```sh
gridpnt shop.db
```

Data files open through DuckDB, so install its command-line program first
(see [DuckDB](databases/duckdb.md)):

```sh
gridpnt sales.parquet
gridpnt events.csv
```

gridpnt decides how to open a file from its name and contents:

- `.mdb` and `.accdb` files open as Microsoft Access files.
- DuckDB databases, Parquet, CSV, TSV, JSON, Avro, Excel (`.xlsx`) and
  geospatial files, Delta Lake and Iceberg table folders, MotherDuck
  (`md:NAME`) and remote files (`https://`, `s3://` and the like) open
  through DuckDB.
- Anything else opens as SQLite.

If a connection in `connections.ini` has the same name as the file, the
connection opens instead. A file opened by its name is always read-only:
gridpnt never changes it.

## Find your way around

The screen has three parts:

- the **catalog** on the left: catalogs, schemas, tables, views and their
  columns, each column with its type and marks such as `pk`, `not null` and
  `fk -> other_table`;
- the **result** grid on the right;
- the **status line** at the bottom. It starts with `READ-ONLY` (or
  `WRITE-ENABLED`), then the connection's environment label if it has one,
  its name, the latest message, and where you are in the result.

| Key | What it does |
|---|---|
| `j` `k` | Down and up |
| `l` `h` | Open and close in the catalog; right and left in the grid |
| `Enter` | Preview the table under the cursor, or show a whole cell |
| `Tab` | Switch between the catalog and the grid |
| `/` | Search the pane you are in |
| `?` | Show every key |
| `q` | Quit |

Previewing a table reads up to 1,000 of its rows. [Keys](keys.md) lists the
rest.

## Run a query

Press `:`, type a query and press `Enter`:

```
:select country, count(*) from customers group by country
```

The rows fill the grid. Move around with `h` `j` `k` `l`, sort by the column
under the cursor with `s`, filter the rows with `f`, copy a cell with `y`,
and press `Enter` to read a long cell in full.

You type queries in the database's own language: SQL for most, and the
native language of the others, such as MongoDB's query language or PromQL.
Each [database page](databases/README.md) shows what yours takes.

gridpnt keeps the first 10,000 rows of a result and says so in the status
line (`TRUNCATED at 10000 rows`) when there were more. A query that runs
for 10 minutes is cancelled; press `Ctrl-c` to cancel one sooner.

Anything but a single read is refused before it reaches the database, with
the reason:

```
refused (read-only): DELETE changes data
```

To change data, see [Write mode](connections.md#write-mode).

## Save a result

`:w FILE` writes the rows you can see, filtered and sorted as they are, to a
CSV, JSON or Markdown file, chosen by its extension:

```
:w ~/customers-by-country.csv
```

## Export an ERD

gridpnt can draw how your tables fit together as an entity-relationship
diagram (ERD) in [Mermaid](https://mermaid.js.org) text, which GitHub,
GitLab and many documentation tools show as a picture. It is drawn from
the primary and foreign keys the database declares; gridpnt does not
guess at relationships nobody declared.

In the catalog, press `E` on a table to copy its diagram, or on a schema
to copy the diagram of every table in it. From the shell, `gridpnt erd show`
prints one:

```sh
gridpnt erd show shop.db > shop.mmd           # every table of a SQLite file
gridpnt erd show shop --schema public         # every table in one schema
gridpnt erd show shop.db orders,customers       # only these tables
```

The last one prints:

```
erDiagram
    %% 1 foreign key points at a table outside this diagram; its column says where.
    orders {
        integer id PK
        integer customer_id FK
        text region_code FK "-> regions"
        decimal(10_2) total
    }
    customers {
        integer id PK
        text email
        text first_name "first name"
    }
    customers ||..o{ orders : "customer_id"
```

Each foreign key between two tables in the diagram is a line. Read
`customers ||..o{ orders` as: an order has exactly one customer (`|o` would
mean at most one), and a customer has any number of orders. The line is
solid (`--`) when the foreign key is part of its own table's primary key,
and dashed otherwise. A foreign key to a table you left out is noted on
its column instead. Names Mermaid cannot take as they are are quoted, or
spelled with `_` with the real name beside them. Views are left out unless
you name them, and one diagram takes at most 200 tables.

To show the diagram on GitHub, put it in a Markdown file, in a fenced code
block marked `mermaid`.

## Add a connection

The wizard asks for a name, a type, and only the settings that type needs:

```sh
gridpnt config set
```

Or give it everything at once:

```sh
gridpnt config set shop --type postgres --host db.example.com --database shop --user reader
```

Either way it saves the connection to `connections.ini` and shows how to
open it:

```sh
gridpnt shop
```

The wizard never asks for a password, and gridpnt never stores one. The
PostgreSQL connection above takes its password from `PGPASSWORD` or
`~/.pgpass`, as `psql` does; each [database page](databases/README.md) says
where its credentials come from. [Connections](connections.md) explains
the file and the settings every connection shares.

## Next

- [Your editor](editor.md): send SQL from your editor, with completion.
- [AI agents](agents.md): let an agent explore a connection, safely.
- [Safety](safety.md): what read-only means, and what it does not stop.
- [Colours](colours.md): pick a theme.
