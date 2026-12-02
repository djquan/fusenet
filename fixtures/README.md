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
| `fixtures/rar/rar4-lz-solid-incompressible/` | Solid LZ with an incompressible file, which rar still codes as compressed data inside a solid chain | `rar6 a -ma4 -m5 -s -ep <case>/archive.rar prose.txt random.bin table.dat`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-solid-multivolume/` | Solid LZ split across `.partN.rar` volumes | `rar6 a -ma4 -m3 -s -v24k -ep <case>/archive.rar prose.txt prose-2.txt table.dat`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-solid/` | Solid LZ: later files match earlier ones, and the window carries over | `rar6 a -ma4 -m3 -s -ep <case>/archive.rar prose.txt prose-2.txt table.dat records.dat`, run in the content directory; `expected.sha256` from `unrar7 x -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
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
| `zeros.bin`, `random.bin`, `one.txt`, `two.txt` | 2000000 zero bytes, 60000 random bytes, a 1-byte and a 2-byte file |

Archives with a password use `secret`, except `rar5-encrypted-unicode-password`, which uses
`pässwörd☃`. Both are test values.

The repository's global ignore rules in some setups list `*.rar`, which silently drops every
`archive.rar` from a commit; `fixtures/.gitignore` re-includes them.

`expected.sha256` lists `SHA-256  path` for every regular file `unrar7` extracts. The tests compare
the bytes this crate extracts with it, so the oracle is `unrar`, not this crate. Cases with no
`expected.sha256` are the ones that never extract.

The `traversal` cases patch a file name in a copy of a `directories` archive: `rar` refuses to
store `..` names. The new name has the same length as `tree/top.txt` (RAR4 stores it as
`tree\top.txt`), so only the name bytes and the header CRC change. The `damaged` cases copy a
healthy multi-volume archive and cut, flip or drop one volume. Both kinds are made by
`make-fixtures.py` from the checked-in sources, with no `rar` run.
