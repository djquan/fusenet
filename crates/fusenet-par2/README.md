# fusenet-par2

PAR2 parsing, verification, rename by hash and repair. It is synchronous and CPU-bound, and runs its parallel work on rayon. The crate documentation (`cargo doc -p fusenet-par2 --open`, or the `//!` comment in `src/lib.rs`) describes the flow and the arithmetic in full; this page is the summary.

It does not fetch recovery volumes and does not create PAR2 sets. The [`fusenet`](../fusenet/README.md) engine decides which volumes to download from what `plan_repair` asks for.

## Entry points

| Item | Role |
| --- | --- |
| `scan(source)` | Reads the packets of one PAR2 file, an index or a recovery volume |
| `scan_keeping(source, kept)` | The same for one of a post's files: the scans of all of them share a `Kept` |
| `RecoverySet::from_scans` | Merges the scans of a post into one validated recovery set |
| `RecoverySet::identify`, `first_16k_md5` | Finds which described file a renamed file is, from the MD5 of its first 16 KiB |
| `RecoverySet::verify` | Checks files slice by slice and reports exactly which slices are bad, as a `DamageReport` |
| `RecoverySet::plan_repair` | Picks recovery blocks for the damage and solves for the lost slices without touching a file |
| `RecoverySet::repair` | Rebuilds the lost slices in memory-bounded passes through a `RepairStorage`, and checks each against its recorded checksum |
| `SliceHasher`, `SliceBatch` | Hash slices while a file is written, so verification need not read it again. The engine uses these |

## Example

`examples/repair.rs` verifies and repairs a PAR2 set in a directory, the work `par2 repair` does, and prints the time of each phase. Try it on a copy of a fixture with one file damaged:

```sh
cp -r fixtures/e2e/dod2-repair /tmp/par2-demo
dd if=/dev/zero of=/tmp/par2-demo/alpha.bin bs=1 seek=10000 count=20000 conv=notrunc
cargo run --release -p fusenet-par2 --example repair -- /tmp/par2-demo
```

It reports `3 slices lost of 32, 15 blocks available`, then `3 slices rebuilt`, and `alpha.bin` matches `expected.sha256` again.

## Tests

- `tests/fixtures.rs` and `tests/repair_fixtures.rs` run every set under [`fixtures/par2/`](../../fixtures/par2/), made with par2cmdline, and compare with `par2`'s own verdicts and repaired bytes.
- `tests/properties.rs` and `tests/repair_properties.rs` are property tests: random sets, damage and slice sizes, against a model written apart from the crate. `tests/repair.rs` repairs real files with recovery data from an independent encoder in `tests/support`.
- `tests/scan.rs`, `tests/set.rs`, `tests/verify.rs`, `tests/plan.rs` and `tests/hostile.rs` cover packet scanning, set building, damage maps, block choice and inputs shaped to hurt.
- `cargo test --release -p fusenet-par2 --lib -- --ignored every_product` checks all 2^32 GF(2^16) products (`#[ignore]`d, about 5 s in release).
- `benches/gf.rs`, `benches/verify.rs` and `benches/repair.rs` are criterion benches. `benches/par2_turbo_compare.py` and `benches/par2_repair_time.py` time par2cmdline-turbo on the same work.
- Fuzz targets: `par2_scan` scans arbitrary bytes and plans and runs repairs from them, and `gf_kernels` holds every GF(2^16) kernel to the scalar one ([`fuzz/README.md`](../../fuzz/README.md)).
- The [`par2-gf`](../../.claude/skills/par2-gf/SKILL.md) skill proves with Kani that the GF(2^16) tables and operations are the field PAR2 defines. The harnesses are in `src/gf/proofs.rs`.

## Safety

- A packet is accepted only when its MD5 holds. After a bad one, the scanner resynchronises on the next packet magic, and work on false packet headers is capped at a small multiple of the input size.
- Lengths are checked against the real input size before anything is allocated. Slices are at most `MAX_SLICE_SIZE` (256 MiB). A repair solves for at most `MAX_LOST_SLICES` (8192) lost slices, and fewer when the slices are small.
- Recovery slice data is never held in memory beyond one bounded pass of a repair.
- A pass reads a few KiB of every slice, which is one seek a slice on a hard disk whose files the system does not have in its cache. `RepairOptions::read_ahead` has repair tell its readers (`ReadAt::will_read`, `has_read`) what the passes to come read, so that a reader can have it fetched in one go. It costs the process no memory.
- The scans that share a `Kept` keep at most 64 MiB between them of what their files' packets say, whatever sets they belong to and however small they are, and each packet that describes the set once. `RecoverySet::from_scans` borrows the scans; give it all of them, and it copies out only its own set's packets. A set of more than 32768 slices, which the format has no recovery constants for, is refused.
- File names in a PAR2 set are data. Check them before you use them as paths.
- `unsafe` code is limited to the SIMD kernels in `src/gf/kernel.rs` (NEON, SSSE3, AVX2, GFNI) and `src/md5_lanes/kernel.rs` (MD5 in 8, 16 or 32 lanes). Each runs only after runtime CPU feature detection, and tests hold each to a scalar oracle.
