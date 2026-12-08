# Vendored files

Two files are third party. Both were downloaded from the npm registry tarballs on 2026-12-05, copied out of `package/dist/` and never edited. The same files were taken for spike S6 (`docs/web-server/spikes.md`), and their checksums were checked again against fresh downloads for M8. A unit test in `src/http/ui/assets.rs` holds the embedded bytes to the checksums below, so a changed file fails the build until this table is changed with it.

| File here | Package, version | Source | Taken from | Licence | sha256 | Bytes |
| --- | --- | --- | --- | --- | --- | --- |
| `htmx.min.js` | `htmx.org` 2.0.11 | `https://registry.npmjs.org/htmx.org/-/htmx.org-2.0.11.tgz` | `package/dist/htmx.min.js` | 0BSD (`license` in its `package.json`) | `d6fdc75f204e6bdefa99b69bf1e6d4ac69b8a364f77929f45c13476b4000f717` | 52,182 |
| `htmx-sse.min.js` | `htmx-ext-sse` 2.2.4 | `https://registry.npmjs.org/htmx-ext-sse/-/htmx-ext-sse-2.2.4.tgz` | `package/dist/sse.min.js` | BSD Zero Clause, Copyright (c) 2023 Alexander Petros (its `LICENSE` file; the package has no `license` field) | `98a46496de0c3605fbffdce9167ba427bdd9553184f83f149c261891a92c0136` | 2,853 |

Every other file in this directory (`app.css`, `app.js`, `icon.svg`) is fusenet's own. The two packages' `LICENSE` files, copied from the same tarballs, are `../LICENSE-htmx` and `../LICENSE-htmx-ext-sse`, and `scripts/third-party-notices.py` puts them in `THIRD-PARTY-NOTICES`.

To update a file: download the new tarball into a new, empty directory, copy the file here, put its version, source and checksum in this table, change the checksum in the unit test, copy the package's `LICENSE` over the one beside the crate's `Cargo.toml`, and change the version in `scripts/third-party-notices.py` and run it. Then run `cargo test -p fusenet-cli --test cli serve_ui_browser::`, which loads every page in Chrome and fails on any CSP violation or script error.

htmx is configured by the `<meta name="htmx-config">` of the layout: `allowEval` is false, so no `hx-on` or `js:` expression runs, and `includeIndicatorStyles` is false, because htmx would otherwise inject an inline `<style>` that the CSP blocks.
