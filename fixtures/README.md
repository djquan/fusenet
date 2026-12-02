# Fixtures

Checked-in test inputs, so tests never need `par2`, `rar` or `unrar` at run time.

## Layout

`fixtures/<crate-suffix>/<case-name>/`, one directory per case. The crate suffix
is the crate name without `fusenet-` (`nzb`, `yenc`, `nntp`, `par2`, `rar`).
Case names are kebab-case, for example `fixtures/par2/two-files-damaged/`.

## Rule

Every case has a row in the table below. A fixture with no recorded command must
not be checked in.

| Path | Exercises | Command(s) | Tool and version |
|---|---|---|---|
| `fixtures/nzb/bad-number-and-bytes/` | Segments with missing, zero, non-numeric, negative and overflowing `number`, and missing, zero and non-numeric `bytes`; a padded `number` that must still parse; both attributes bad at once | hand-written | none |
| `fixtures/nzb/bracketed-message-ids/` | Message-ids wrapped in `<>`, with surrounding whitespace, and a double-wrapped one that must be rejected; the rejected number is below the `(1/3)` total, so it is a gap | hand-written | none |
| `fixtures/nzb/cdata-comment-pi/` | CDATA, comments and processing instructions, which the spec says are not expected | hand-written | none |
| `fixtures/nzb/deeply-nested-unknown-elements/` | 5000 nested unknown elements inside a `<file>`, as a stack-depth probe | hand-written | none |
| `fixtures/nzb/doctype-entity-bomb/` | DOCTYPE with nested internal entities (billion laughs shape), referenced from a subject; must be an XML error, never expanded | hand-written | none |
| `fixtures/nzb/doctype-internal-entity/` | DOCTYPE declaring an internal entity that a subject references; must be an XML error, never expanded | hand-written | none |
| `fixtures/nzb/doctype-internal-entity-unused/` | DOCTYPE declaring an internal entity that nothing references; parses, declaration ignored | hand-written | none |
| `fixtures/nzb/duplicate-segments/` | Repeated segment numbers with different message-ids and sizes; the first in document order wins | hand-written | none |
| `fixtures/nzb/empty-file/` | Zero-byte input | hand-written | none |
| `fixtures/nzb/empty-nzb/` | `<nzb/>` with no files | hand-written | none |
| `fixtures/nzb/entities/` | `&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;`, decimal and hex numeric references in subject, meta text and message-id | hand-written | none |
| `fixtures/nzb/file-without-segments/` | A `<file>` with an empty `<segments/>`, one with no `<segments>` at all, then valid files; warning indexes count dropped files | hand-written | none |
| `fixtures/nzb/filename-password/` | Valid NZB whose file name is `Some.Release{{s3cret}}.nzb`, for `split_filename_password` and `fusenet inspect` password masking | hand-written | none |
| `fixtures/nzb/gaps/` | Missing segment numbers inside a file, a `(1/6)` subject whose highest segment is 3, and a subject with no counter | hand-written | none |
| `fixtures/nzb/gzip-magic/` | `.nzb.gz` content: gzip magic `1f 8b`, rejected in phase 1 | hand-written | none |
| `fixtures/nzb/huge-segment-numbers/` | Segment numbers near `u32::MAX` and a `(1/4000000000)` subject, which would otherwise allocate billions of gap entries from a tiny document | hand-written | none |
| `fixtures/nzb/invalid-message-ids/` | Message-ids with an embedded newline, a space, an embedded CR (`&#13;`), a stray `<`, an empty body, an empty element, and 300 bytes; a 248-byte id (the RFC 3977 limit without brackets) is accepted | hand-written | none |
| `fixtures/nzb/latin1-subject/` | Prolog declares `iso-8859-1` and the file holds raw Latin-1 bytes (`0xE9` in a subject, `0xFC 0xDF` in the title) | hand-written | none |
| `fixtures/nzb/meta-entries/` | Repeated `password` metas (one empty, one padded, one repeated), repeated `title` and `category`, `tag`, `X-` and unknown meta types, wrong-case `Title`, a meta with no `type` | hand-written | none |
| `fixtures/nzb/minimal/` | The smallest well-formed NZB: Newzbin DTD prolog, one file, one segment | hand-written | none |
| `fixtures/nzb/no-prolog-doctype-namespace/` | No XML prolog, no DOCTYPE, no namespace on `<nzb>` | hand-written | none |
| `fixtures/nzb/no-valid-segments/` | A single file whose only segment has an invalid message-id; nothing downloadable | hand-written | none |
| `fixtures/nzb/not-xml/` | Plain text, not XML | hand-written | none |
| `fixtures/nzb/other-namespace/` | A default namespace other than the Newzbin one | hand-written | none |
| `fixtures/nzb/out-of-order-segments/` | Segments listed in the order 3, 1, 5, 2, 4 | hand-written | none |
| `fixtures/nzb/prefixed-namespace/` | Every NZB element written with a namespace prefix (`z:nzb`) | hand-written | none |
| `fixtures/nzb/realistic-multi-file/` | Indexer-style post: par2 index, three `.volNNN+MMM.par2` volumes, four `.partNN.rar` parts, `[nn/08] - "name" yEnc (1/n)` subjects, title, category and password metas, two groups | hand-written | none |
| `fixtures/nzb/root-not-nzb/` | Well-formed XML whose root is `<html>` | hand-written | none |
| `fixtures/nzb/sloppy-file-attributes/` | Non-numeric, negative and overflowing `date`; missing `poster` and `subject`; empty group; repeated attributes (first wins) | hand-written | none |
| `fixtures/nzb/text-before-root/` | Stray text before the root element | hand-written | none |
| `fixtures/nzb/trailing-garbage/` | Junk, including a NUL byte, after `</nzb>` | hand-written | none |
| `fixtures/nzb/truncated/` | Document cut off between elements, as after an interrupted download | hand-written | none |
| `fixtures/nzb/truncated-mid-tag/` | Document cut off inside a start tag | hand-written | none |
| `fixtures/nzb/undefined-entity-in-attribute/` | `&nbsp;` in a subject attribute; only the five predefined entities exist, so an XML error | hand-written | none |
| `fixtures/nzb/undefined-entity-in-text/` | `&nbsp;` in a message-id; an XML error | hand-written | none |
| `fixtures/nzb/unknown-elements-and-attributes/` | Unknown elements and attributes, a `<segment>` outside `<segments>`, a `<segment>` and a `<meta>` inside unknown elements | hand-written | none |
| `fixtures/nzb/unquoted-subject/` | Subjects with no quoted name: file name before ` yEnc (`, an upper-case `.PAR2` volume, and no name at all | hand-written | none |
| `fixtures/nzb/utf8-bom/` | UTF-8 byte order mark before the prolog | hand-written | none |
| `fixtures/nzb/utf8-subject/` | UTF-8 subject with non-ASCII characters | hand-written | none |
| `fixtures/par2/corrupt-packet-middle/` | Three patched copies of the index, next to the intact recovery volumes: a File Description body bit flipped (beta.txt), the length field of the IFSC packet of gamma.dat enlarged, and junk bytes between packets | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; patched copies made by make-fixtures.py: index-flipped-body.par2, index-bad-length.par2, index-junk-between.par2` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/damaged-missing-file/` | gamma.dat (two slices) is absent | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; delete gamma.dat; par2 v -B <scratch> multi.par2; par2 r -B <scratch> -q multi.par2 (on a copy)` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/damaged-one-slice/` | One flipped bit at byte 5000 of alpha.bin (slice 1); par2 reports 1 block missing | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; flip bit 0 of alpha.bin[5000]; par2 v -B <scratch> multi.par2; par2 r -B <scratch> -q multi.par2 (on a copy)` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/damaged-oversize/` | gamma.dat with 100 bytes appended: every slice still matches, the length does not | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; append 100 bytes to gamma.dat; par2 v -B <scratch> multi.par2; par2 r -B <scratch> -q multi.par2 (on a copy)` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/damaged-several-slices/` | Flipped bits in alpha.bin slices 0 and 2, gamma.dat slice 1 and the short last slice of docs/delta.bin; par2 reports 4 blocks missing | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; flip bit 0 of alpha.bin[100], alpha.bin[9000], gamma.dat[4096], docs/delta.bin[16999]; par2 v -B <scratch> multi.par2; par2 r -B <scratch> -q multi.par2 (on a copy)` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/damaged-too-many/` | alpha.bin and docs/delta.bin absent and beta.txt damaged: 9 blocks needed, 8 recovery blocks exist, so par2 says repair is not possible | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; delete alpha.bin and docs/delta.bin; flip bit 0 of beta.txt[10]; par2 v -B <scratch> multi.par2; par2 r -B <scratch> -q multi.par2 (on a copy)` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/damaged-truncated/` | docs/delta.bin cut to 9000 bytes: slices 0 and 1 survive, slice 2 is cut, 3 and 4 are gone | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; truncate docs/delta.bin to 9000 bytes; par2 v -B <scratch> multi.par2; par2 r -B <scratch> -q multi.par2 (on a copy)` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/damaged-zeroed-range/` | alpha.bin[3000..9000] set to zero, as the assembler leaves lost segments: slices 0, 1 and 2 are bad | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; zero alpha.bin[3000..9000]; par2 v -B <scratch> multi.par2; par2 r -B <scratch> -q multi.par2 (on a copy)` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/duplicate-packets/` | The same packets in many files: a byte-identical copy of the index, one file holding the index, volume 0, the index again and volume 1 back to back, and the original volumes (which repeat the index packets themselves) | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; copy-of-index.par2 is a copy of multi.par2; concatenated.par2 is multi.par2 + vol00 + multi.par2 + vol04` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/multi-file/` | Four files: one shorter than a slice, one 8192 bytes (a whole number of slices), two that end mid-slice, one in a subdirectory; index plus three recovery volumes (8 blocks, 21 slices); every file verifies | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/obfuscated/` | Every input renamed to a random 24-hex name with no extension and every PAR2 file to a random 24-hex name ending in .par2 (mapping.txt lists them); par2 matches them by content | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; rename every file to the first 24 hex digits of SHA-256 of its name (PAR2 files keep `.par2`); par2 v -B <scratch> <index> <every other file>` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/obfuscated-damaged-head/` | As obfuscated, but one bit flipped in docs/delta.bin[100] (inside its first 16 KiB) and one in gamma.dat[4096] (a file under 16 KiB is hashed whole): rename-by-hash cannot match either, par2 matches them by block | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; flip bit 0 of docs/delta.bin[100] and gamma.dat[4096]; rename as in obfuscated; par2 v as in obfuscated` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/obfuscated-damaged-tail/` | As obfuscated, but one bit flipped in docs/delta.bin[16500], past its first 16 KiB: rename-by-hash still matches it, and verification then finds its bad slice 4 | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; flip bit 0 of docs/delta.bin[16500]; rename as in obfuscated; par2 v as in obfuscated` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/obfuscated-identical-files/` | Two byte-identical 6000-byte files (copy-a.bin, copy-b.bin) and a third file, all under random names: the 16 KiB hash cannot tell the copies apart | `par2 c -s4096 -c4 -n2 -B <scratch> -q twins.par2 copy-a.bin copy-b.bin other.bin; rename as in obfuscated (mapping.txt)` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/recovery-volume-damaged/` | Intact inputs; one recovery slice of multi.vol04+4.par2 has a bit flipped in its data, so that packet fails its MD5 and 7 of the 8 recovery blocks are usable | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; flip a bit in the data of the second recovery packet of the second volume; par2 v -B <scratch> multi.par2` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/recovery-volume-truncated/` | Intact inputs; multi.vol3+3.par2 is cut in the middle of its last recovery packet, as an interrupted download leaves it | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; cut multi.vol3+3.par2 in the middle of its last recovery packet; par2 v -B <scratch> multi.par2` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/repair-at-limit/` | Eight slices damaged, exactly as many as there are recovery blocks: alpha.bin slices 0, 1 and 2, gamma.dat slices 0 and 1, docs/delta.bin slices 0, 2 and the short last slice 4; repair needs every block of all three volumes | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; flip bit 0 of alpha.bin[10], [5000], [9000], gamma.dat[100], [5000], docs/delta.bin[20], [9000], [16999]; par2 v -B <scratch> multi.par2; par2 r -B <scratch> -q multi.par2 (on a copy)` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/repair-at-limit-damaged-recovery/` | One recovery slice of multi.vol3+3.par2 (exponent 4) has a bit flipped in its data, so 7 of the 8 blocks are usable, and exactly 7 slices are damaged: alpha.bin slices 0, 1, 2, gamma.dat slices 0, 1 and docs/delta.bin slices 0 and 2 | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; flip a bit in the data of the second recovery packet of the second volume; flip bit 0 of alpha.bin[100], [5000], [9000], gamma.dat[100], [5000], docs/delta.bin[100], [9000]; par2 v -B <scratch> multi.par2; par2 r -B <scratch> -q multi.par2 (on a copy)` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/repair-first-volume-missing/` | multi.vol0+3.par2 was never downloaded, so only exponents 3 to 7 exist; alpha.bin[100], gamma.dat[4096] and docs/delta.bin[9000] are damaged and repair uses blocks 3, 4 and 5 from multi.vol3+3.par2 | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; delete multi.vol0+3.par2; flip bit 0 of alpha.bin[100], gamma.dat[4096], docs/delta.bin[9000]; par2 v -B <scratch> multi.par2; par2 r -B <scratch> -q multi.par2 (on a copy)` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/repair-high-exponents/` | The base inputs protected with recovery blocks 100 to 107 (par2 -f100) in three volumes; alpha.bin slices 0 and 2, gamma.dat slice 1 and docs/delta.bin slices 1 and 4 are damaged | `par2 c -s4096 -f100 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; flip bit 0 of alpha.bin[100], [9000], gamma.dat[4096], docs/delta.bin[5000], [16999]; par2 v -B <scratch> multi.par2; par2 r -B <scratch> -q multi.par2 (on a copy)` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/repair-large-slices/` | Two files (100000 and 40000 bytes) with 32768-byte slices, three recovery blocks in one volume; big.bin slices 1 and 3 (the short 1696-byte last slice) and small.bin slice 0 are damaged, which is exactly the recovery limit | `par2 c -s32768 -c3 -n1 -B <scratch> -q big.par2 big.bin small.bin; flip bit 0 of big.bin[40000], [99999], small.bin[0]; par2 v -B <scratch> big.par2; par2 r -B <scratch> -q big.par2 (on a copy)` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/repair-short-last-slice/` | The whole short last slice zeroed in two files: docs/delta.bin[16384..17000] (616 bytes) and alpha.bin[8192..12000] (3808 bytes); par2 reports 2 blocks missing | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; zero docs/delta.bin[16384..17000] and alpha.bin[8192..12000]; par2 v -B <scratch> multi.par2; par2 r -B <scratch> -q multi.par2 (on a copy)` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/repair-small-slices/` | The base inputs with 100-byte slices (387 of them, so slices that do not divide the file lengths and a 92-byte short last slice in gamma.dat) and 12 recovery blocks; eight slices are damaged, three of them by one zeroed range | `par2 c -s100 -c12 -n2 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; flip bit 0 of alpha.bin[0], [5000], gamma.dat[8191], docs/delta.bin[8000], [16999]; zero gamma.dat[300..600]; par2 v -B <scratch> multi.par2; par2 r -B <scratch> -q multi.par2 (on a copy)` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/single-file/` | One 33000-byte file with 16384-byte slices (three, the last one short), an index and one recovery volume of two blocks; every file verifies | `par2 c -s16384 -c2 -n1 -B <scratch> -q data.bin.par2 data.bin` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/unknown-packet-type/` | The index with three valid packets of types the crate does not interpret inserted: an application-specific type, the optional ASCII comment type, and a Unicode filename type | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; patched index made by make-fixtures.py (valid MD5, the set's recovery set id)` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/rar/blake2sp-vectors/` | BLAKE2sp digests: the 256 unkeyed `blake2sp` known-answer vectors (inputs `00`, `00 01`, ..., 255 bytes) and 6 longer ones from an independent implementation | `curl -O https://raw.githubusercontent.com/BLAKE2/BLAKE2/ed1974ea83433eba7b2d95c5dcd9ac33cb847913/testvectors/blake2-kat.json`, then `python3 -I fixtures/scripts/rar/make-blake2sp-vectors.py blake2-kat.json fixtures/rar/blake2sp-vectors/vectors.txt` | BLAKE2 reference repo (CC0-1.0, OpenSSL or Apache-2.0) at commit `ed1974ea83433eba7b2d95c5dcd9ac33cb847913`; Python 3 `hashlib.blake2s` for the long vectors |
| `fixtures/rar/rar4-compressed/` | Compressed RAR4 entries: listed, but extraction reports `Compressed` until M8c | `rar6 a -ma4 -m3 -ep <case>/archive.rar text.txt alpha.bin`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-damaged-flipped-data/` | One bit flipped in the data of `.r00`; headers stay valid, so only the final checksum fails | copy of `fixtures/rar/rar4-stored-multivolume-old-naming/`, `archive.r00` bit 0 of byte 700 flipped, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-damaged-flipped-header/` | One bit flipped in the file header of `.r00`, whose CRC16 no longer matches | copy of `fixtures/rar/rar4-stored-multivolume-old-naming/`, `archive.r00` bit 0 of byte 30 flipped, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-damaged-missing-first-volume/` | `.rar` absent | copy of `fixtures/rar/rar4-stored-multivolume-old-naming/`, `archive.rar` left out, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-damaged-missing-last-volume/` | `.r02` absent; `.r01` says another volume follows | copy of `fixtures/rar/rar4-stored-multivolume-old-naming/`, `archive.r02` left out, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-damaged-missing-middle-volume/` | `.r00` absent | copy of `fixtures/rar/rar4-stored-multivolume-old-naming/`, `archive.r00` left out, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-damaged-truncated-volume/` | `.r01` cut inside the file data | copy of `fixtures/rar/rar4-stored-multivolume-old-naming/`, `archive.r01` cut to 600 bytes, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-directories/` | RAR4 directory entries, an empty directory and nested files | `rar6 a -ma4 -m0 -r <case>/archive.rar tree`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-empty-file/` | A zero-byte RAR4 file | `rar6 a -ma4 -m0 -ep <case>/archive.rar empty.dat beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-encrypted-data/` | RAR4 encrypted data with visible names; listed, extraction reports RAR 4 encryption; password `secret` | `rar6 a -ma4 -m0 -ep -psecret <case>/archive.rar alpha.bin beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-encrypted-headers/` | RAR4 encrypted headers; opening reports RAR 4 encryption; password `secret` | `rar6 a -ma4 -m0 -ep -hpsecret <case>/archive.rar alpha.bin beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-service-headers/` | RAR4 comment and recovery record blocks, which must be skipped | `rar6 a -ma4 -m0 -ep -rr3 -z<case>/comment.txt <case>/archive.rar alpha.bin`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-split-file/` | One 100000-byte RAR4 file across 51 volumes; `.r00` to `.r49` | `rar6 a -ma4 -m0 -ep -vn -v2k <case>/archive.rar big.bin`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-stored-multivolume-old-naming/` | RAR4 with `.rar`, `.r00`, `.r01`, `.r02`; volume numbers come from the end-of-archive headers | `rar6 a -ma4 -m0 -ep -vn -v1k <case>/archive.rar alpha.bin beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-stored-multivolume-part-naming/` | RAR4 with `.partN.rar` names | `rar6 a -ma4 -m0 -ep -v1k <case>/archive.rar alpha.bin beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-stored/` | Single-volume stored RAR4 | `rar6 a -ma4 -m0 -ep <case>/archive.rar alpha.bin beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-symlink/` | A RAR4 symlink entry, rejected as unsupported | `rar6 a -ma4 -m0 -ol -ep <case>/archive.rar alpha.bin link`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-traversal-absolute/` | Entry name `/tmp/evil.sh`; must be rejected | copy of `fixtures/rar/rar4-directories/`, `archive.rar` name `tree\top.txt` replaced by `/tmp/evil.sh` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-traversal-backslash-parent/` | Entry name `..\evil2.txt`; must be rejected | copy of `fixtures/rar/rar4-directories/`, `archive.rar` name `tree\top.txt` replaced by `..\evil2.txt` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-traversal-drive/` | Entry name `C:\tempp.txt`; must be rejected | copy of `fixtures/rar/rar4-directories/`, `archive.rar` name `tree\top.txt` replaced by `C:\tempp.txt` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-traversal-embedded-parent/` | Entry name `a/../b/c.txt`; must be rejected | copy of `fixtures/rar/rar4-directories/`, `archive.rar` name `tree\top.txt` replaced by `a/../b/c.txt` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-traversal-nested-parent/` | Entry name `../../ab.txt`; must be rejected | copy of `fixtures/rar/rar4-directories/`, `archive.rar` name `tree\top.txt` replaced by `../../ab.txt` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-traversal-parent/` | Entry name `../toppp.txt`; must be rejected | copy of `fixtures/rar/rar4-directories/`, `archive.rar` name `tree\top.txt` replaced by `../toppp.txt` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-unicode-name/` | RAR4 name with the zero-separated, compressed UTF-16 form | `rar6 a -ma4 -m0 -ep <case>/archive.rar unicode-*.txt`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar5-blake2sp-multivolume/` | BLAKE2sp over a file split across volumes; only the last part holds the whole-file hash | `rar7 a -m0 -ep -htb -v16k <case>/archive.rar big.bin`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-blake2sp/` | BLAKE2sp file hashes (`-htb`) over inputs of many blocks, with no CRC32 | `rar7 a -m0 -ep -htb <case>/archive.rar big.bin beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-compressed/` | Compressed RAR5 entries: listed, but extraction reports `Compressed` until M8b | `rar7 a -m3 -ep <case>/archive.rar text.txt alpha.bin`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-damaged-encrypted-flipped-data/` | One bit flipped in encrypted data; the HMAC-converted CRC32 no longer matches | copy of `fixtures/rar/rar5-encrypted-data/`, `archive.rar` bit 0 of byte 300 flipped, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-damaged-encrypted-flipped-header/` | A bit flipped in the IV of the first encrypted header, which corrupts its CRC32 after decryption | copy of `fixtures/rar/rar5-encrypted-headers/`, `archive.rar` bit 0 of the first IV byte after the encryption header flipped, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-damaged-flipped-data/` | One bit flipped in the data of volume 2; headers stay valid, so only the final checksum fails | copy of `fixtures/rar/rar5-stored-multivolume/`, `archive.part2.rar` bit 0 of byte 700 flipped, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-damaged-flipped-header/` | One bit flipped in the file header of volume 2, whose CRC32 no longer matches | copy of `fixtures/rar/rar5-stored-multivolume/`, `archive.part2.rar` bit 0 of byte 40 flipped, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-damaged-missing-first-volume/` | Volume 1 absent | copy of `fixtures/rar/rar5-stored-multivolume/`, `archive.part1.rar` left out, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-damaged-missing-last-volume/` | Volume 5 absent; volume 4 says another volume follows | copy of `fixtures/rar/rar5-stored-multivolume/`, `archive.part5.rar` left out, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-damaged-missing-middle-volume/` | Volume 3 absent | copy of `fixtures/rar/rar5-stored-multivolume/`, `archive.part3.rar` left out, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-damaged-truncated-volume/` | Volume 3 of 5 cut inside the file data | copy of `fixtures/rar/rar5-stored-multivolume/`, `archive.part3.rar` cut to 600 bytes, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-directories/` | Directory entries, an empty directory and nested files | `rar7 a -m0 -r <case>/archive.rar tree`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-empty-file/` | A zero-byte file, which has no data area | `rar7 a -m0 -ep <case>/archive.rar empty.dat beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-encrypted-blake2sp/` | Encrypted data with BLAKE2sp hashes, which are HMAC-converted; password `secret` | `rar7 a -m0 -ep -htb -psecret <case>/archive.rar big.bin`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-encrypted-data/` | Encrypted data, plain headers; password `secret`; CRC32 values are HMAC-converted | `rar7 a -m0 -ep -psecret <case>/archive.rar alpha.bin beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-encrypted-headers-blake2sp/` | Encrypted headers with BLAKE2sp hashes; password `secret` | `rar7 a -m0 -ep -htb -hpsecret <case>/archive.rar big.bin`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-encrypted-headers-multivolume/` | Encrypted headers across five volumes, each with its own encryption header; password `secret` | `rar7 a -m0 -ep -hpsecret -v1k <case>/archive.rar alpha.bin beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-encrypted-headers/` | Encrypted headers and data (`-hp`); password `secret` | `rar7 a -m0 -ep -hpsecret <case>/archive.rar alpha.bin beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-encrypted-long-password/` | 130-character password; RAR keeps only the first 127 UTF-16 units | `rar7 a -m0 -ep -p0123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789 <case>/archive.rar beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-encrypted-multivolume/` | Encrypted file whose AES blocks straddle volume boundaries; password `secret` | `rar7 a -m0 -ep -v1k -psecret <case>/archive.rar alpha.bin beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-encrypted-unicode-password/` | Password with non-ASCII characters (`pässwörd☃`), hashed as UTF-8 | `rar7 a -m0 -ep -ppässwörd☃ <case>/archive.rar beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-service-headers/` | Archive comment and recovery record service headers, which must be skipped | `rar7 a -m0 -ep -rr3 -z<case>/comment.txt <case>/archive.rar alpha.bin`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-split-file/` | One 100000-byte file split across 53 volumes of 2 KiB; part numbers pass 10 | `rar7 a -m0 -ep -v2k <case>/archive.rar big.bin`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-stored-multivolume/` | Five `.partN.rar` volumes; `alpha.bin` spans volumes 1 to 4, `beta.txt` volumes 4 and 5 | `rar7 a -m0 -ep -v1k <case>/archive.rar alpha.bin beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-stored/` | Single-volume stored RAR5 with CRC32 checksums | `rar7 a -m0 -ep <case>/archive.rar alpha.bin beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-symlink/` | A symlink entry (`-ol`), rejected as unsupported | `rar7 a -m0 -ol -ep <case>/archive.rar alpha.bin link`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-traversal-absolute/` | Entry name `/tmp/evil.sh`; must be rejected | copy of `fixtures/rar/rar5-directories/`, `archive.rar` name `tree/top.txt` replaced by `/tmp/evil.sh` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-traversal-backslash-parent/` | Entry name `..\evil2.txt`; must be rejected | copy of `fixtures/rar/rar5-directories/`, `archive.rar` name `tree/top.txt` replaced by `..\evil2.txt` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-traversal-drive/` | Entry name `C:\tempp.txt`; must be rejected | copy of `fixtures/rar/rar5-directories/`, `archive.rar` name `tree/top.txt` replaced by `C:\tempp.txt` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-traversal-embedded-parent/` | Entry name `a/../b/c.txt`; must be rejected | copy of `fixtures/rar/rar5-directories/`, `archive.rar` name `tree/top.txt` replaced by `a/../b/c.txt` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-traversal-nested-parent/` | Entry name `../../ab.txt`; must be rejected | copy of `fixtures/rar/rar5-directories/`, `archive.rar` name `tree/top.txt` replaced by `../../ab.txt` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-traversal-nul/` | Entry name with a NUL byte; must be rejected | copy of `fixtures/rar/rar5-directories/`, `archive.rar` name `tree/top.txt` replaced by `tree/to\0p.tx` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-traversal-parent/` | Entry name `../toppp.txt`; must be rejected | copy of `fixtures/rar/rar5-directories/`, `archive.rar` name `tree/top.txt` replaced by `../toppp.txt` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-unicode-name/` | A UTF-8 file name with accents, a space and CJK characters | `rar7 a -m0 -ep <case>/archive.rar unicode-*.txt`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/yenc/all-byte-values/` | Every byte value ascending then descending (512 bytes), line length 64 | `y.post('all.bin', input, 64)` then framing, see below | node `yencode` 1.2.4 |
| `fixtures/yenc/leading-dots/` | 2560 bytes of `0x04`, which encode to `.`, so every line starts with one. yencode escapes a leading dot as `=n`, so framing has nothing to double | `y.post('dots.bin', input)` then framing | node `yencode` 1.2.4 |
| `fixtures/yenc/multipart-3-parts/` | A 2 MiB file in parts of 700000, 700000 and 697152 bytes; `=ypart` ranges, `pcrc32`, and a whole-file `crc32` on the last part. The input is not checked in; the test regenerates it | `y.multi_post('multipart.bin', 2097152, 3)` then `enc.encode(chunk)` per part, then framing | node `yencode` 1.2.4 |
| `fixtures/yenc/name-spaces-non-ascii/` | A name with a leading and trailing space, interior spaces, `=`, a second ` name=`, and UTF-8 text (`é`, `★`) | `y.post(' my résumé = final ★ name=x.bin ', input)` then framing | node `yencode` 1.2.4 |
| `fixtures/yenc/single-part-small/` | One article, 5000 pseudo-random bytes, `crc32` in `=yend` | `y.post('small.bin', input)` then framing | node `yencode` 1.2.4 |

The NZB fixtures are text written by hand. A throwaway script assembled the ones that hold raw
bytes (`latin1-subject`, `gzip-magic`, `utf8-bom`, `empty-file`) or repeat content
(`realistic-multi-file` ids, `deeply-nested-unknown-elements`, the 300-byte id in
`invalid-message-ids`). The script is not checked in and nothing is generated at test time.

## RAR fixtures

`rar7` is `~/.local/opt/rar-7.23/rar`, `rar6` is `~/.local/opt/rar-6.24/rar` (RAR 7 removed `-ma4`,
so RAR4 archives come from 6.24) and `unrar7` is `~/.local/opt/rar-7.23/unrar`. All three were
downloaded from rarlab.com on 2026-12-01.

`python3 -I fixtures/scripts/rar/make-fixtures.py <repo root>` regenerates everything: it writes
the content files below into a scratch directory, runs each `rar` command from the table there
(`<case>` is the case directory), then records `expected.sha256` by extracting with `unrar7` and
hashing the results. The archive bytes are not reproducible (rar stamps times and random salts),
so the output is checked in. The content is deterministic:

| File | Content |
|---|---|
| `alpha.bin` | 3000 bytes of a SHA-256 counter stream labelled `alpha` |
| `big.bin` | 100000 bytes of the same stream labelled `big` |
| `beta.txt` | 700 bytes of a repeated line of text |
| `text.txt` | 20000 bytes of the same text, which compresses |
| `empty.dat` | 0 bytes |
| `unicode-üñï 日本.txt` | 300 bytes of text |
| `tree/` | `top.txt`, `dir-a/file1.txt`, `dir-a/sub/file2.bin`, and an empty `empty-dir/` |
| `link` | symlink to `alpha.bin` |

Archives with a password use `secret`, except `rar5-encrypted-unicode-password`, which uses
`pässwörd☃`. Both are test values.

`expected.sha256` lists `SHA-256  path` for every regular file `unrar7` extracts. The tests compare
the bytes this crate extracts with it, so the oracle is `unrar`, not this crate. Cases with no
`expected.sha256` are the ones that never extract.

The `traversal` cases patch a file name in a copy of a `directories` archive: `rar` refuses to
store `..` names. The new name has the same length as `tree/top.txt` (RAR4 stores it as
`tree\top.txt`), so only the name bytes and the header CRC change. The `damaged` cases copy a
healthy multi-volume archive and cut, flip or drop one volume. Both kinds are made by
`make-fixtures.py` from the checked-in sources, with no `rar` run.

## PAR2 fixtures

`par2` is par2cmdline 2.0.0, installed with Homebrew on 2026-12-01 (`par2 --version` prints
`par2cmdline version 2.0.0`). It is used only as a black box: to create the sets and to say what
it thinks of the damaged ones.

`python3 -I fixtures/scripts/par2/make-fixtures.py <repo root>` regenerates everything, or only
some cases with `--only <case> ...`. It writes the inputs below into a scratch directory, runs
the `par2` commands from the table there (`<scratch>` is that directory, and `-B` needs its real
path), and copies the results into `fixtures/par2/<case>/`. The PAR2 bytes are deterministic, so
a rerun reproduces the checked-in files exactly. The inputs are SHA-256 counter streams, except
`beta.txt`:

| File | Content |
|---|---|
| `alpha.bin` | 12000 bytes labelled `alpha`: three 4096-byte slices, the last one short |
| `beta.txt` | 1500 bytes of a repeated line of text: shorter than one slice |
| `gamma.dat` | 8192 bytes labelled `gamma`: exactly two slices |
| `docs/delta.bin` | 17000 bytes labelled `delta`: five slices, and longer than 16 KiB |

`multi-file` is the base set: 11 slices, and 8 recovery blocks spread over `multi.vol0+3.par2`,
`multi.vol3+3.par2` and `multi.vol6+2.par2`. Damaged cases are patched copies of those inputs
next to the original PAR2 files.

Each case that has inputs next to its PAR2 files also has `par2-verify.txt`, the output of
`par2 v` run over it (progress text removed, `Target:` lines sorted so reruns match, and its exit
status last: 0 clean, 1 repair needed and possible, 2 not possible). The tests compare the
crate's damage map and recovery block counts with it, so the oracle is `par2`, not this crate. `par2` finds damaged files by block content, so it also matches obfuscated names that
rename-by-hash cannot.

The `damaged-*` and `repair-*` cases also have `par2-repair.txt` and, when `par2` repaired the
set, `expected.sha256`. The script copies the case to a scratch directory, runs
`par2 r -B <scratch> -q <index>` there, and records the normalised output (`Target:` lines
sorted, the summary lines, exit status last: 0 repaired, 2 not possible) and the SHA-256 of
every input file afterwards in `sha256sum` format. `par2` keeps the damaged originals as
`<name>.1`; those are not recorded, and neither are the repaired bytes: the repaired files are
the original inputs, whose content is described above. `damaged-too-many` has the verdict only,
because `par2` could not repair it. The tests repair a copy with the crate and compare its
bytes with these hashes. The `repair-*` cases use other geometries on purpose: 100-byte slices
(387 of them), 32768-byte slices, recovery blocks 100 to 107 (`par2 c -f100`), a set whose
first volume is missing, damage that fills the recovery limit exactly, and one corrupt recovery
packet with the remaining seven blocks exactly enough. `repair-small-slices` leaves `beta.txt`
alone: its text repeats every 56 bytes, so `par2` finds a damaged block's content again at a
shifted offset, which the crate's aligned verification does not.

The `obfuscated` cases rename every file to the first 24 hex digits of the SHA-256 of its name
(PAR2 files keep `.par2`, which `par2` insists on) and list the pairs in `mapping.txt`. The
`corrupt-packet-middle`, `duplicate-packets` and `unknown-packet-type` cases patch PAR2 files
with helpers in the script (valid MD5s are recomputed where a packet is added) and have no
inputs. A fixture directory with no assertion in `crates/fusenet-par2/tests/fixtures.rs` fails
that suite.
## yEnc fixtures

Produced by node `yencode` 1.2.4 (CC0-1.0), used only through its documented API as a black box
(Node v26.8.2, macOS aarch64). Install it in a scratch directory, never in the repo:

```sh
mkdir yencode-tool && cd yencode-tool && npm init -y && npm install yencode@1.2.4
node make-fixtures.js <repo>/fixtures/yenc
```

`make-fixtures.js` is the script below. It is not checked in; the calls it makes are the commands
recorded in the table.

yencode returns the article without a trailing CRLF, without NNTP framing and without the
terminator. `frame()` adds the framing a server sends after the `222` line: it appends CRLF,
doubles the first dot of every line (none of these articles has one, because yencode escapes a
leading dot) and appends `.\r\n`. Each `article.yenc` is therefore a complete BODY payload.

Inputs are `input.bin` where small. The 2 MiB multi-part input is generated, to keep it out of
git: splitmix64 with seed 2 (state advances by `0x9E3779B97F4A7C15`, then the usual two multiply
and xor-shift rounds), each 64-bit output written little-endian, truncated to 2097152 bytes. The
other seeds are 1 (`single-part-small`, 5000 bytes) and 3 (`name-spaces-non-ascii`, 1000 bytes).

```js
const fs = require('fs');
const path = require('path');
const y = require('yencode');
const outRoot = process.argv[2];

function splitmix(seed, len) {
  const M = (1n << 64n) - 1n;
  let s = BigInt(seed);
  const buf = Buffer.alloc(len);
  for (let i = 0; i < len; i += 8) {
    s = (s + 0x9E3779B97F4A7C15n) & M;
    let z = s;
    z = ((z ^ (z >> 30n)) * 0xBF58476D1CE4E5B9n) & M;
    z = ((z ^ (z >> 27n)) * 0x94D049BB133111EBn) & M;
    z ^= z >> 31n;
    const b = Buffer.alloc(8);
    b.writeBigUInt64LE(z);
    b.copy(buf, i, 0, Math.min(8, len - i));
  }
  return buf;
}

function frame(buf) {
  const text = Buffer.concat([buf, Buffer.from('\r\n')]);
  const lines = [];
  let start = 0;
  for (let i = 0; i < text.length - 1; i++) {
    if (text[i] === 13 && text[i + 1] === 10) {
      lines.push(text.subarray(start, i + 2));
      start = i + 2;
    }
  }
  const out = lines.map(l => (l[0] === 0x2e ? Buffer.concat([Buffer.from('.'), l]) : l));
  out.push(Buffer.from('.\r\n'));
  return Buffer.concat(out);
}

function write(caseName, file, data) {
  const dir = path.join(outRoot, caseName);
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, file), data);
}

{ // single-part-small
  const input = splitmix(1, 5000);
  write('single-part-small', 'input.bin', input);
  write('single-part-small', 'article.yenc', frame(y.post('small.bin', input)));
}
{ // multipart-3-parts
  const size = 2 * 1024 * 1024, partSize = 700000;
  const input = splitmix(2, size);
  const parts = Math.ceil(size / partSize);
  const enc = y.multi_post('multipart.bin', size, parts);
  for (let p = 0; p < parts; p++) {
    const chunk = input.subarray(p * partSize, Math.min(size, (p + 1) * partSize));
    write('multipart-3-parts', `part${p + 1}.yenc`, frame(enc.encode(chunk)));
  }
}
{ // all-byte-values: 0..255 ascending then descending, line length 64
  const bytes = [];
  for (let i = 0; i < 256; i++) bytes.push(i);
  for (let i = 255; i >= 0; i--) bytes.push(i);
  const input = Buffer.from(bytes);
  write('all-byte-values', 'input.bin', input);
  write('all-byte-values', 'article.yenc', frame(y.post('all.bin', input, 64)));
}
{ // name-spaces-non-ascii
  const input = splitmix(3, 1000);
  const name = ' my r\u00e9sum\u00e9 = final \u2605 name=x.bin ';
  write('name-spaces-non-ascii', 'input.bin', input);
  write('name-spaces-non-ascii', 'article.yenc', frame(y.post(name, input)));
}
{ // leading-dots: every line starts with a byte that encodes to "."
  const input = Buffer.alloc(128 * 20, 0x04);
  write('leading-dots', 'input.bin', input);
  write('leading-dots', 'article.yenc', frame(y.post('dots.bin', input)));
}
```
