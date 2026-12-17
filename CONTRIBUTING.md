# Contributing

Contributions are welcome, especially bug reports, adversarial SQL cases for
the read-only guard, and targeted fixes.

## Project principles

Before opening a large PR, keep these constraints in mind:

- **One binary, minimal dependencies.** Do not add a new crate without opening
  an issue to discuss it first.
- **Opinionated and keyboard-only.** No plugin system, no mouse-first UI, and no
  behaviour configuration (only connections and colours are configurable).
- **Readable Rust.** Prefer small modules, plain names, and comments that
  explain *why*. No `unsafe` code (`unsafe_code = "forbid"`).
- **Strict module boundaries.** See `src/lib.rs`: interfaces (`tui`, `mcp`,
  `lsp`) never import a concrete database backend, and no SQL reaches a backend
  without passing through `src/guard.rs` and `src/exec.rs`.

## Safety and privacy changes

- **Read-only guard:** Add the failing SQL case to `tests/guard_corpus.rs`
  first, verify it fails, and then update `src/guard.rs`.
- **MCP privacy mode:** Any change touching `src/privacy.rs`, `src/profile.rs`,
  `src/audit.rs`, or `src/mcp.rs` must keep `tests/privacy_corpus.rs` passing
  and add canary tests for any new surface.

## Before opening a pull request

Run the same checks enforced by CI across Linux, macOS, and Windows:

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

### Programs a debug build may start

Every test runs with `GRIDPNT_TEST_STANDINS` set (`.cargo/config.toml`),
so a test build starts no program of yours (a cloud CLI, DuckDB, your
editor, `claude`) unless it is a stand-in that variable names
(`src/host_program.rs`); a test that needs one makes it with
`tests/common/isolated.rs`. The same file points gridpnt's own-folder
variables and the cloud and database tools' config paths at empty test
folders, so no test reads your settings or credentials. A test that
calls gridpnt in its own process finds no folder of yours either: with
`GRIDPNT_TEST_STANDINS` set, a folder named by HOME, USERPROFILE, APPDATA,
LOCALAPPDATA, an XDG variable, GRIDPNT_HOME or a credential-file variable
is used only if it lies in the temporary folder or this repository, and
anything else becomes a folder of the process's own sandbox,
`gridpnt-test-sandbox-<pid>` in the temporary folder (`src/env_folder.rs`).
When gridpnt refuses to start a program, it says:

A debug build run through cargo (cargo run, cargo test) is confined to the stand-ins GRIDPNT_TEST_STANDINS names; for a manual run, start target/debug/gridpnt from a shell where GRIDPNT_TEST_STANDINS is unset, or set it in the shell to the folders or programs to allow (cargo keeps a value already set).

`cargo test` also runs the Neovim plugin's tests (`editors/nvim`) in a
headless Neovim 0.10 or newer, when one is on your `PATH` or named by
`GRIDPNT_NVIM`; without one it skips them.

## Licensing

By contributing to gridpnt, you agree that your contributions will be licensed
under the **GPL-3.0-only** licence (see [LICENSE](LICENSE)).
