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

`cargo test` also runs the Neovim plugin's tests (`editors/nvim`) in a
headless Neovim 0.10 or newer, when one is on your `PATH` or named by
`GRIDPNT_NVIM`; without one it skips them.

## Licensing

By contributing to gridpnt, you agree that your contributions will be licensed
under the **GPL-3.0-only** licence (see [LICENSE](LICENSE)).
