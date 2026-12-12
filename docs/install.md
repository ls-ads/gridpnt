# Install

gridpnt is one program. Put it on your `PATH` and it is installed.

## Download the alpha

gridpnt is in alpha. Its one release,
[v0.1.0-alpha](https://github.com/ls-ads/gridpnt/releases/tag/v0.1.0-alpha),
is rebuilt from `main` each time a change passes CI, so expect breaking
changes. The file names stay the same across rebuilds; `gridpnt --version`
names the commit and its date, such as `gridpnt 0.1.0-alpha (4041ca7
2026-12-12)`. In the names below, `TAG` is `v0.1.0-alpha`.

| Platform | Archive |
|---|---|
| Linux, x86-64 | `gridpnt-TAG-linux-x86_64.tar.gz` |
| Linux, arm64 | `gridpnt-TAG-linux-arm64.tar.gz` |
| macOS, Apple silicon | `gridpnt-TAG-macos-arm64.tar.gz` |
| macOS, Intel | `gridpnt-TAG-macos-x86_64.tar.gz` |
| Windows, x86-64 | `gridpnt-TAG-windows-x86_64.zip` |
| Windows, arm64 | `gridpnt-TAG-windows-arm64.zip` |

Each archive holds one folder with the program (`gridpnt`, or `gridpnt.exe`
on Windows), its man page `gridpnt.1`, `README.md` and `LICENSE`.

On Linux and macOS, unpack it and copy the program to a folder on your
`PATH`, such as `~/.local/bin`:

```sh
tar -xzf gridpnt-TAG-linux-x86_64.tar.gz
mkdir -p ~/.local/bin
cp gridpnt-TAG-linux-x86_64/gridpnt ~/.local/bin/
```

The program is not notarised. If macOS refuses to run it because you
downloaded it with a browser, clear its quarantine flag once:

```sh
xattr -d com.apple.quarantine ~/.local/bin/gridpnt
```

On Windows, unzip the archive and put `gridpnt.exe` in a folder on your
`PATH`. It needs no other files.

## Check the download

The release has `SHA256SUMS.txt` and GitHub build provenance. Nothing is
signed yet. Check either one before you run the program:

```sh
sha256sum -c SHA256SUMS.txt --ignore-missing
gh attestation verify gridpnt-TAG-linux-x86_64.tar.gz --repo ls-ads/gridpnt
```

## Install the man page

`gridpnt.1` is in every archive. To read it in place:

```sh
man ./gridpnt-TAG-linux-x86_64/gridpnt.1
```

To make `man gridpnt` work for you alone, copy it to
`~/.local/share/man/man1`. `man` searches that folder when `~/.local/bin`
is on your `PATH`; where it does not, add `~/.local/share/man` to
`MANPATH`.

```sh
mkdir -p ~/.local/share/man/man1
cp gridpnt-TAG-linux-x86_64/gridpnt.1 ~/.local/share/man/man1/
```

For everyone on the machine, copy it to `/usr/local/share/man/man1` instead
(with `sudo`). Windows has no `man`; [Command line](cli.md) has the same
content.

## Build from source

You need the current stable Rust and a C compiler, since the bundled SQLite
and the cryptography library are partly written in C.

```sh
git clone https://github.com/ls-ads/gridpnt
cd gridpnt
cargo build --release --locked
```

The program is `target/release/gridpnt`, and the man page is
`man/gridpnt.1`. `cargo install --path . --locked` builds it and copies it
to `~/.cargo/bin` instead.

Or, without cloning, build and install `main` in one step:

```sh
cargo install --git https://github.com/ls-ads/gridpnt --locked
```

## What some connections need

Most databases need nothing else. gridpnt itself speaks the wire protocols
of PostgreSQL, MySQL, SQL Server, MongoDB, Redis, Cassandra, Firebird and
Hive, and the HTTP APIs of most of the rest. A few connections use a
program you install first:

| To use | Install |
|---|---|
| DuckDB databases, data files (Parquet, CSV, JSON, Excel and more), MotherDuck, DuckLake, Iceberg catalogs, Delta Sharing | The DuckDB command-line program, 1.2.0 or newer, on your `PATH`, and the DuckDB extensions the files need. gridpnt never installs extensions itself. See [DuckDB](databases/duckdb.md). |
| Microsoft Access files | The mdbtools programs, such as `apt install mdbtools` or `brew install mdbtools`. |
| Oracle through SQLcl, Db2 through its command line, SAP HANA through hdbsql | That vendor's program. The [support grid](databases/README.md) links each page. |
| Signing in through a cloud's command line | `az`, `aws`, `gcloud`, `databricks` or `sf`, signed in. Each database page says which. |

## Check that it works

```sh
gridpnt --version
gridpnt --help
```

`--help` also lists the connections you have defined.

## Remove

Delete the program and the man page. Your settings are in
`connections.ini` and `colors.ini`; gridpnt also keeps a catalog cache and,
if you use agents, an audit log. [Files](cli.md#files) lists where each one
lives.
