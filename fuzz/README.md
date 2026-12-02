# Fuzz targets

`fuzz/` is a cargo-fuzz project with its own workspace, excluded from the root
workspace. It has no `Cargo.toml` yet because Cargo rejects a manifest with no
targets.

The first milestone that adds a target (M1) creates `fuzz/Cargo.toml` with
`[package.metadata] cargo-fuzz = true` and `[workspace] members = ["."]`.

Running fuzz targets needs nightly Rust and `cargo-fuzz`; the owner must approve
installing them. One target per parser.
