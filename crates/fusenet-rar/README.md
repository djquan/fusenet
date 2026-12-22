# fusenet-rar

A RAR reader and decompressor in pure Rust: RAR 5.0 and RAR 4 (2.9 and 3.x) containers, multi-volume sets, solid archives, native decompression, and RAR 5.0 decryption. It needs no `unrar`. The crate documentation (`cargo doc -p fusenet-rar --open`, or the `//!` comment in `src/lib.rs`) is the full description; this page is the summary.

What it decodes:

- RAR 5.0: stored entries, methods 1 to 5 (LZ with Huffman coding), the delta, x86 and ARM filters, solid archives, and AES-256 encrypted data and headers. Each entry's CRC32 or BLAKE2sp is checked.
- RAR 2.9 and 3.x: LZ and PPMd blocks with the delta, E8, E8E9, RGB and audio filters.

What it refuses with `RarError::UnsupportedArchive`: RAR 4 encryption, the RAR 1.5 and 2.0 methods, RAR 4 filter programs other than those five (the Itanium filter among them), symbolic and hard links, and dictionaries above the cap. It does not read 7z or zip, and it does not create archives.

## Entry points

| Item | Role |
| --- | --- |
| `Archive::open(source, &OpenOptions)` | Reads the headers of volume 0 as far as its first entry. Later headers are read when the archive reaches them |
| `Archive::entry(index)`, `Archive::list_all`, `Archive::entries` | One merged `Entry`, reading headers only as far as it needs; or every header, then the whole list |
| `Archive::extract(index, writer)` | Streams one entry to a writer, reading the volumes it spans as it goes. A solid entry that needs a larger window than the entries listed before it is `RarError::ChainOutgrown` rather than a decode of its chain again: list the archive whole first to extract such a set |
| `VolumeSource`, `VolumeSet` | Where volumes come from. `VolumeSet` holds volumes that are all at hand and orders them by their header volume numbers |
| `OpenOptions` | The password, and `dictionary_cap`, the largest dictionary an archive may make this crate allocate (`DEFAULT_DICTIONARY_CAP` is 1 GiB) |
| `group_volume_names`, `volume_order` | Group file names into volume sets, and order volumes |
| `EntryPath` | An entry name checked to be a safe relative path |

Because volumes are read only when the archive reaches them, a set can be unpacked while its last volumes are still arriving. The engine uses that to unpack during the download.

## Example

`examples/extract.rs` extracts every entry of a set and prints the seconds it took. Run it on the compressed RAR5 fixture:

```sh
cargo build --release -p fusenet-rar --example extract
target/release/examples/extract /tmp/rar-out fixtures/e2e/dod9-rar5-compressed/archive.part01.rar fixtures/e2e/dod9-rar5-compressed/archive.part02.rar fixtures/e2e/dod9-rar5-compressed/archive.part03.rar
```

Entry `i` is written to `/tmp/rar-out.i`. Their SHA-256 sums match `fixtures/e2e/dod9-rar5-compressed/expected.sha256`.

## Tests

- `tests/fixtures.rs` opens and extracts every archive under [`fixtures/rar/`](../../fixtures/rar/), made with the real `rar`, and checks the exact result against `unrar`'s. A directory without an assertion fails the test.
- `tests/compressed/` is the RAR 5.0 corpus: every method, dictionary sizes, solid chains, volumes, encryption, each filter, and streams that must be refused. One case decodes 4.7 GB and is `#[ignore]`d.
- `tests/encryption.rs`, `tests/hostile.rs`, `tests/open_options.rs`, `tests/lazy.rs`, `tests/read_ahead.rs`, `tests/memory.rs` and `tests/listing_memory.rs` cover passwords, hand-built hostile headers, the dictionary cap, reading volumes as they arrive, the RAR 5.0 decoder's read-ahead, and the memory that decoding and listing take.
- `src/unpack3/tests.rs` tests the RAR 4 decoder. Its randomized differential run against `unrar` is `#[ignore]`d and needs `FUSENET_RAR4_CAMPAIGN`; `fixtures/README.md` says how to run it.
- `benches/unpack5.rs` measures RAR 5.0 decompression over the checked-in fixtures.
- Fuzz targets: `rar_open` opens and extracts arbitrary volumes, `rar4_unpack` and `rar5_unpack` drive the decoders directly ([`fuzz/README.md`](../../fuzz/README.md)).

## Safety

- Headers are bounded and checked before their sizes are trusted, so memory use follows the input, not the claims in it.
- The decompressor allocates its window as the data needs it, up to the declared dictionary and never past `OpenOptions::dictionary_cap`.
- Output is bounded only by the entry's declared size, which an archive can set as high as it likes. To limit a decompression bomb, pass a writer that stops accepting bytes.
- Entry names become `EntryPath`s: relative, with no `.` or `..` component, no NUL and no drive prefix, so joining one onto an output directory cannot leave it, and at most 256 components deep, so an entry cannot make a caller create thousands of nested directories. An unsafe name is `RarError::PathTraversal`.
- The reader is synchronous. A source that waits for a volume makes the calling thread wait.

## License

`MIT AND BSD-2-Clause`. The RAR 2.9 and 3.x decoder (`src/unpack3/`) and parts of the RAR 4 header reader (`src/rar4.rs`) are written from libarchive's BSD-licensed RAR reader, and the RAR 5.0 decoder (`src/unpack5/`) draws on the same reader: commit `f3c5857` records a window rule it had taken from libarchive. libarchive's notice is in [`LICENSE-libarchive`](LICENSE-libarchive). A binary that includes this crate must reproduce that notice when you redistribute it.
