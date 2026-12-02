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
| `fixtures/par2/damaged-missing-file/` | gamma.dat (two slices) is absent | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; delete gamma.dat; par2 v -B <scratch> multi.par2` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/damaged-one-slice/` | One flipped bit at byte 5000 of alpha.bin (slice 1); par2 reports 1 block missing | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; flip bit 0 of alpha.bin[5000]; par2 v -B <scratch> multi.par2` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/damaged-oversize/` | gamma.dat with 100 bytes appended: every slice still matches, the length does not | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; append 100 bytes to gamma.dat; par2 v -B <scratch> multi.par2` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/damaged-several-slices/` | Flipped bits in alpha.bin slices 0 and 2, gamma.dat slice 1 and the short last slice of docs/delta.bin; par2 reports 4 blocks missing | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; flip bit 0 of alpha.bin[100], alpha.bin[9000], gamma.dat[4096], docs/delta.bin[16999]; par2 v -B <scratch> multi.par2` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/damaged-too-many/` | alpha.bin and docs/delta.bin absent and beta.txt damaged: 9 blocks needed, 8 recovery blocks exist, so par2 says repair is not possible | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; delete alpha.bin and docs/delta.bin; flip bit 0 of beta.txt[10]; par2 v -B <scratch> multi.par2` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/damaged-truncated/` | docs/delta.bin cut to 9000 bytes: slices 0 and 1 survive, slice 2 is cut, 3 and 4 are gone | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; truncate docs/delta.bin to 9000 bytes; par2 v -B <scratch> multi.par2` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/damaged-zeroed-range/` | alpha.bin[3000..9000] set to zero, as the assembler leaves lost segments: slices 0, 1 and 2 are bad | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; zero alpha.bin[3000..9000]; par2 v -B <scratch> multi.par2` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/duplicate-packets/` | The same packets in many files: a byte-identical copy of the index, one file holding the index, volume 0, the index again and volume 1 back to back, and the original volumes (which repeat the index packets themselves) | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; copy-of-index.par2 is a copy of multi.par2; concatenated.par2 is multi.par2 + vol00 + multi.par2 + vol04` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/multi-file/` | Four files: one shorter than a slice, one 8192 bytes (a whole number of slices), two that end mid-slice, one in a subdirectory; index plus three recovery volumes (8 blocks, 21 slices); every file verifies | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/obfuscated/` | Every input renamed to a random 24-hex name with no extension and every PAR2 file to a random 24-hex name ending in .par2 (mapping.txt lists them); par2 matches them by content | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; rename every file to the first 24 hex digits of SHA-256 of its name (PAR2 files keep `.par2`); par2 v -B <scratch> <index> <every other file>` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/obfuscated-damaged-head/` | As obfuscated, but one bit flipped in docs/delta.bin[100] (inside its first 16 KiB) and one in gamma.dat[4096] (a file under 16 KiB is hashed whole): rename-by-hash cannot match either, par2 matches them by block | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; flip bit 0 of docs/delta.bin[100] and gamma.dat[4096]; rename as in obfuscated; par2 v as in obfuscated` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/obfuscated-damaged-tail/` | As obfuscated, but one bit flipped in docs/delta.bin[16500], past its first 16 KiB: rename-by-hash still matches it, and verification then finds its bad slice 4 | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; flip bit 0 of docs/delta.bin[16500]; rename as in obfuscated; par2 v as in obfuscated` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/obfuscated-identical-files/` | Two byte-identical 6000-byte files (copy-a.bin, copy-b.bin) and a third file, all under random names: the 16 KiB hash cannot tell the copies apart | `par2 c -s4096 -c4 -n2 -B <scratch> -q twins.par2 copy-a.bin copy-b.bin other.bin; rename as in obfuscated (mapping.txt)` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/recovery-volume-damaged/` | Intact inputs; one recovery slice of multi.vol04+4.par2 has a bit flipped in its data, so that packet fails its MD5 and 7 of the 8 recovery blocks are usable | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; flip a bit in the data of the second recovery packet of the second volume; par2 v -B <scratch> multi.par2` | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/par2/recovery-volume-truncated/` | Intact inputs; multi.vol3+3.par2 is cut in the middle of its last recovery packet, as an interrupted download leaves it | `par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; cut multi.vol3+3.par2 in the middle of its last recovery packet; par2 v -B <scratch> multi.par2` | par2cmdline 2.0.0 (Homebrew) |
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
| `fixtures/rar/rar4-filter-audio/` | Audio filter over 16-bit stereo samples (4 byte channels) | `rar6 a -ma4 -m3 -mc4a+ -ep <case>/archive.rar wave.pcm`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-filter-delta/` | Delta filter over 32-bit records (4 byte channels) | `rar6 a -ma4 -m3 -mc4d+ -ep <case>/archive.rar table.dat`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-filter-e8/` | x86 call filter over code-like data | `rar6 a -ma4 -m3 -mce+ -ep <case>/archive.rar code.x86`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-filter-e8e9/` | x86 call and jump filter, which rar picks itself (with no `-mc` switch) when calls repeat their targets | `rar6 a -ma4 -m3 -ep <case>/archive.rar calls.x86`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-filter-rgb/` | True-colour filter over 24-bit bitmap-like rows | `rar6 a -ma4 -m3 -mcc+ -ep <case>/archive.rar image.rgb`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-filter-then-ppmd/` | An E8 filter in an LZ block, then a PPMd block, in one file | `rar6 a -ma4 -m3 -mce+ -mct+ -ep <case>/archive.rar code.x86`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-legacy-v15/` | A compressed entry that claims to need RAR 1.5 to extract; must be refused as a legacy method | copy of `fixtures/rar/rar4-compressed/`, `archive.rar` unpack version of compressed entries set to 15, header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-legacy-v20/` | A compressed entry that claims to need RAR 2.0 to extract; must be refused as a legacy method | copy of `fixtures/rar/rar4-compressed/`, `archive.rar` unpack version of compressed entries set to 20, header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-legacy-v26/` | A compressed entry that claims to need RAR 2.0 with large file support to extract; must be refused as a legacy method | copy of `fixtures/rar/rar4-compressed/`, `archive.rar` unpack version of compressed entries set to 26, header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-lz-dict-4m/` | LZ with the largest dictionary: a 100000-byte block repeated after 3 MiB of zeros, which is the longest distance slots | `rar6 a -ma4 -m5 -md4096k -ep <case>/archive.rar far.bin`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-dict-64k/` | LZ with the smallest dictionary, 64 KiB | `rar6 a -ma4 -m5 -md64k -ep <case>/archive.rar prose.txt records.dat`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-edge/` | A 1-byte and a 2-byte file, incompressible data that rar stores, and 2 MB of zeros that compress to bytes | `rar6 a -ma4 -m3 -ep <case>/archive.rar one.txt two.txt random.bin zeros.bin`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-m1/` | LZ method 1 (fastest) over text and 32-bit records | `rar6 a -ma4 -m1 -ep <case>/archive.rar prose.txt table.dat`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-m2/` | LZ method 2 over text and 32-bit records | `rar6 a -ma4 -m2 -ep <case>/archive.rar prose.txt table.dat`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-m3/` | LZ method 3 (normal) over text and 32-bit records | `rar6 a -ma4 -m3 -ep <case>/archive.rar prose.txt table.dat`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-m4/` | LZ method 4 over text and 32-bit records | `rar6 a -ma4 -m4 -ep <case>/archive.rar prose.txt table.dat`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-m5/` | LZ method 5 (best) over text and 32-bit records | `rar6 a -ma4 -m5 -ep <case>/archive.rar prose.txt table.dat`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-multivolume/` | Compressed LZ data split across volumes (`.rar`, `.r00`, ...), entries continuing between volumes | `rar6 a -ma4 -m3 -vn -v16k -ep <case>/archive.rar prose.txt table.dat`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-records/` | LZ over 16-byte records, whose matches reuse the low distance bits | `rar6 a -ma4 -m5 -ep <case>/archive.rar records.dat`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-solid-delta/` | Solid LZ with the delta filter forced on, where rar ends an entry with an empty block before the end marker, so the next entry has no table header | `rar6 a -ma4 -m3 -s -ds -mc2d+ -ep <case>/archive.rar prose.txt prose-2.txt table.dat one.txt`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-solid-incompressible/` | Solid LZ with an incompressible file, which rar still codes as compressed data inside a solid chain | `rar6 a -ma4 -m5 -s -ep <case>/archive.rar prose.txt random.bin table.dat`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-solid-multivolume/` | Solid LZ split across `.partN.rar` volumes | `rar6 a -ma4 -m3 -s -v24k -ep <case>/archive.rar prose.txt prose-2.txt table.dat`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-solid/` | Solid LZ: later files match earlier ones, and the window carries over | `rar6 a -ma4 -m3 -s -ep <case>/archive.rar prose.txt prose-2.txt table.dat records.dat`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-wrap/` | LZ over 5.2 MB with matches of 4 MB and 1 MB, so the largest window wraps while matches reach across it | `rar6 a -ma4 -m5 -md4096k -ep <case>/archive.rar wrap.bin`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-ppmd-auto/` | PPMd chosen by rar for the text parts of a mixed file, so LZ and PPMd blocks alternate | `rar6 a -ma4 -m5 -mct -ep <case>/archive.rar mixed.bin`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-ppmd-multivolume/` | PPMd data split across volumes | `rar6 a -ma4 -m3 -mct+ -v12k -ep <case>/archive.rar prose.txt`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-ppmd-order2/` | PPMd at order 2 with 16 MB of model memory | `rar6 a -ma4 -m3 -mc2:16t+ -ep <case>/archive.rar prose.txt`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-ppmd-order63/` | PPMd at order 63, which the header encodes as a stepped value | `rar6 a -ma4 -m3 -mc63:16t+ -ep <case>/archive.rar prose.txt`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-ppmd-restart/` | PPMd with 1 MB of model memory, so the model runs out and restarts many times | `rar6 a -ma4 -m3 -mc12:1t+ -ep <case>/archive.rar prose.txt mixed.bin`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-ppmd-solid-auto/` | Solid entries in the order given (`-ds`) that rar codes with PPMd or LZ as the data suggests, so a solid chain goes from PPMd to LZ and back | `rar6 a -ma4 -m5 -s -ds -mct -ep <case>/archive.rar prose.txt table.dat prose-2.txt records.dat`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-ppmd-solid/` | Solid PPMd: the model carries over between entries | `rar6 a -ma4 -m3 -mct+ -s -ep <case>/archive.rar prose.txt prose-2.txt table.dat`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-ppmd/` | PPMd (`-mct+`) over text and a file of text, binary and random segments | `rar6 a -ma4 -m3 -mct+ -ep <case>/archive.rar prose.txt mixed.bin`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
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
| `prose.txt`, `prose-2.txt` | 215575 and 86423 bytes of word salad drawn from one invented lexicon, so the second compresses against the first in a solid archive |
| `code.x86`, `calls.x86` | 150000 bytes each of x86-like instructions with relative `E8` and `E9` operands; the calls of `calls.x86` go to 48 shared targets |
| `wave.pcm` | 160000 bytes of 16-bit stereo samples (integer triangle waves plus noise) |
| `image.rgb` | 138240 bytes: 180 rows of 256 24-bit pixels |
| `table.dat` | 160000 bytes of 32-bit records with slowly rising fields |
| `records.dat` | 640000 bytes of 16-byte records, whose matches reuse the same low distance bits |
| `mixed.bin` | 202361 bytes: text, random, x86-like and 32-bit record segments in turn |
| `far.bin` | 3345728 bytes: 100000 random bytes, 3 MiB of zeros, the same random bytes again |
| `wrap.bin` | 5200000 bytes: a 100000-byte random block, 3.9 MB of zeros, the block, 1 MB of zeros, the block |
| `zeros.bin`, `random.bin`, `one.txt`, `two.txt` | 2000000 zero bytes, 60000 random bytes, a 1-byte and a 2-byte file |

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

### Making rar emit each RAR 4 feature

Recorded from rar 6.24 with `-ma4`; the tests in `crates/fusenet-rar/src/unpack3/tests.rs` pin
what each fixture really contains, so a rar release that chooses differently shows up there.

| To get | Use | Notes |
|---|---|---|
| LZ only | `-m1` to `-m5`, no `-mc` | `-m3` and up add delta filters by themselves on record-like data |
| PPMd on everything | `-mct+`, optionally `-mc<order>:<MB>t+` | order 2 to 63, 1 to 128 MB; the model restarts when it fills, which the 1 MB fixture forces |
| PPMd and LZ blocks mixed | `-mct` (no sign), with `-m5` | rar picks per block |
| E8 filter | `-mce+` | forced for all data, even where rar would pick E8E9 |
| E8E9 filter | no switch, on code whose calls and jumps repeat their targets | rar picks it itself; `-mce+` never gives it |
| Delta filter | `-mc<n>d+` | `n` byte channels |
| RGB filter | `-mcc+` | |
| Audio filter | `-mc<n>a+` | `n` byte channels; on data that does not suit it rar stores the file instead |
| Itanium filter | not possible | rar 6.24 documents `-mc` modules A, C, D, E and T; `-mci+` is accepted and ignored, and Itanium-like data never gets the filter |
| A filter inside a PPMd block | not possible | rar keeps filters to LZ blocks; the synthetic tests cover it |
| Dictionary size | `-md64k` to `-md4096k` | rar picks a size from the input otherwise |

The `legacy` cases copy `expected.sha256` from their source: it records what the data is, though
`unrar` cannot extract the patched copies (it decodes them as RAR 2.0 and reports a checksum error).

### Randomized differential run

`python3 -I fixtures/scripts/rar/rar4-campaign.py . <dir> <seed> <count>` makes a corpus of random
RAR 4 archives (inputs from the generators above, random switches, each case with the hashes
`unrar` extracted), and the ignored test `campaign_archives_match_unrar` decodes all of them:

```sh
FUSENET_RAR4_CAMPAIGN=<dir> cargo test -p fusenet-rar --release --lib -- --ignored campaign
```

It is not part of the default suite because it needs `rar` and `unrar`. A run of 2080 archives
(seeds 1 to 5, 11 to 16 and 21 to 26) found the empty block that can end an entry, which the fixed
corpus had not reached, and now decodes byte-identically.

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
crate's damage map and recovery block counts with it, so the oracle is `par2`, not this crate.
`par2` finds damaged files by block content, so it also matches obfuscated names that
rename-by-hash cannot.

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

## NNTP TLS fixtures

`fixtures/nntp/tls/` holds the certificates `fusenet-testserver` uses for its TLS mode and the
`fusenet-nntp` tests trust as a custom root. They are test material: the server key is public on
purpose, and nothing outside the test suite should ever trust the CA.

| File | Content |
|---|---|
| `ca.pem` | Self-signed test CA (`CN = fusenet test CA`), EC P-256, `CA:TRUE, pathlen:0`, valid 2024-01-01 to 2124-01-01 (100 years) |
| `server.pem` | Server certificate signed by that CA, `CN = localhost`, SAN `DNS:localhost, IP:127.0.0.1`, EKU `serverAuth`, same validity window |
| `server.key` | Its private key, PKCS#8, EC P-256 with a named curve |

The CA key is not kept: `sh fixtures/scripts/nntp/make-tls.sh <repo root>` makes everything again
with a fresh CA and fresh keys, so regenerating means replacing all three files. The script runs
these `openssl` commands (shown with `$work` for its scratch directory; the config file `$work/openssl.cnf`
is written by the script and holds the extension sections `v3_ca` and `v3_leaf`):

```sh
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:prime256v1 -pkeyopt ec_param_enc:named_curve -out $work/ca.key
openssl req -new -key $work/ca.key -config $work/openssl.cnf -out $work/ca.csr
openssl ca -batch -config $work/openssl.cnf -selfsign -keyfile $work/ca.key -in $work/ca.csr \
    -extensions v3_ca -startdate 20240101000000Z -enddate 21240101000000Z -notext -out fixtures/nntp/tls/ca.pem
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:prime256v1 -pkeyopt ec_param_enc:named_curve -out fixtures/nntp/tls/server.key
openssl req -new -key fixtures/nntp/tls/server.key -subj /CN=localhost -out $work/server.csr
openssl ca -batch -config $work/openssl.cnf -cert fixtures/nntp/tls/ca.pem -keyfile $work/ca.key -in $work/server.csr \
    -extensions v3_leaf -startdate 20240101000000Z -enddate 21240101000000Z -notext -out fixtures/nntp/tls/server.pem
```

Made with the LibreSSL 3.3.6 that ships with macOS (`/usr/bin/openssl`); OpenSSL 1.1 and later take the
same commands. The window starts in 2024 so a CI clock that is behind the generating machine's still
accepts the files. The named-curve option matters: LibreSSL writes explicit curve parameters
otherwise, which rustls rejects.
