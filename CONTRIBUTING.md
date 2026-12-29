# Contributing

The conventions for code, tests, fixtures and commits are in [AGENTS.md](AGENTS.md). They apply
to people and coding agents alike.

## Before you open a pull request

The toolchain is pinned in `rust-toolchain.toml`; `rustup` installs it on first use. CI
([.github/workflows/ci.yml](.github/workflows/ci.yml)) runs these, and a pull request should
pass them:

```sh
cargo fmt --all --check
cargo fmt --manifest-path fuzz/Cargo.toml --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p fusenet --features fuzzing --all-targets -- -D warnings
cargo clippy -p fusenet --features crash-points --all-targets -- -D warnings
cargo clippy -p fusenet-server --features crash-points --all-targets -- -D warnings
cargo clippy -p fusenet-cli --features crash-points --all-targets -- -D warnings
cargo test --workspace
cargo test -p fusenet --features crash-points --test crash
cargo test -p fusenet-server --features crash-points --test server -- crash_points:: dispatch_crash::
cargo test -p fusenet-cli --features crash-points --test cli -- serve_holds:: serve_suspend:: serve_servers:: dod:: serve_ui_restore::a_crash_during_a_restore
cargo bench --workspace --no-run
```

The fuzz targets build with nightly Rust and `cargo-fuzz` (see [fuzz/README.md](fuzz/README.md)).

- Tests are unit tests or end-to-end tests against real processes and sockets, such as
  `fusenet-testserver`. Do not add mocks.
- Every fixture has a row in [fixtures/README.md](fixtures/README.md) with the command and tool
  version that made it. A fixture without one is not accepted.
- Report security bugs privately, as [SECURITY.md](SECURITY.md) describes.

## Licence

fusenet is licensed under the [MIT licence](LICENSE). By contributing, you agree that your
contribution is licensed under it too.
