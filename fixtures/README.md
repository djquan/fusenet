# Fixtures

Checked-in test inputs, so tests never need `par2`, `rar` or `unrar` at run time.

## Layout

`fixtures/<crate-suffix>/<case-name>/`, one directory per case. The crate suffix
is the crate name without `fusenet-` (`nzb`, `newznab`, `yenc`, `nntp`, `par2`, `rar`). The exceptions are
`fixtures/e2e/`, which serves the post-processing in the engine crate, `fixtures/web/`, which serves
`fusenet-server` and `fusenet-cli`, and `fixtures/import/`, which serves `fusenet-import`: the files of the programs
fusenet replaces.
Case names are kebab-case, for example `fixtures/par2/two-files-damaged/`.

## Rule

Every case has a row in the table below. A fixture with no recorded command must
not be checked in.

| Path | Exercises | Command(s) | Tool and version |
|---|---|---|---|
| `fixtures/e2e/archives/` | Encrypted 7z headers and a ZIP inside a subdirectory. Both passwords are `secret`. | In an empty folder with the absolute case path in `$out`, run `mkdir extras; printf 'a small subtitle\n' > extras/en.srt; printf 'a second subtitle\n' > extras/fr.srt; printf 'movie data\n' > movie.mkv; zip -q -j -P secret extras/tracks.zip extras/en.srt extras/fr.srt; 7z a -psecret -mhe=on "$out/post.7z" movie.mkv extras/tracks.zip; sha256sum movie.mkv extras/*.srt > "$out/expected.sha256"; printf 'secret\n' > "$out/password.txt"` | 7-Zip 26.00 and Info-ZIP 3.0 |
| `fixtures/e2e/archive-link/` | ZIP holding a symbolic link that leaves its folder. | `ln -s ../escape link; zip -q -y "$out/link.zip" link` in an empty folder with the absolute case path in `$out` | Info-ZIP 3.0 |
| `fixtures/e2e/dod2-repair/` | Plain payload and its PAR2 set, every file intact: `alpha.bin` (150000 bytes), `beta.bin` (70000) and `gamma.txt` (30000) in 8000-byte slices (19, 9 and 4 slices), and 15 recovery blocks in volumes of 1, 2, 4 and 8 blocks | `par2 c -s8000 -c15 -q post.par2 alpha.bin beta.bin gamma.txt`, run in a scratch directory holding the content | par2cmdline 2.0.0 (Homebrew) |
| `fixtures/e2e/dod3-obfuscated/` | The files of `dod2-repair`, payload and PAR2 alike, under 24-hex-digit names with no extension, so only their content identifies them; `expected.sha256` has the original names | copy of `fixtures/e2e/dod2-repair/`, every file except `expected.sha256` and `password.txt` renamed to the first 24 hex digits of the SHA-256 of its name, with no extension; `mapping.txt` written by `make-fixtures.py` | renamed copy; no tool run |
| `fixtures/e2e/dod3-obfuscated-rar/` | The volumes and PAR2 files of `dod4-stored-multivolume` under 24-hex-digit names with no extension, so only their content identifies them; `expected.sha256` has the unpacked names | copy of `fixtures/e2e/dod4-stored-multivolume/`, every file except `expected.sha256` and `password.txt` renamed to the first 24 hex digits of the SHA-256 of its name, with no extension; `mapping.txt` written by `make-fixtures.py` | renamed copy; no tool run |
| `fixtures/e2e/dod4-stored-multivolume/` | Stored RAR5 archive of `movie.bin`, `readme.txt` and `sub/extra.bin` (a file in a subdirectory) in four volumes (`archive.part1.rar` to `archive.part4.rar`), and a PAR2 set over the volumes: 8000-byte slices and 15 recovery blocks in volumes of 1, 2, 4 and 8 blocks | `rar7 a -ma5 -m0 -v60k archive.rar movie.bin readme.txt sub/extra.bin; par2 c -s8000 -c15 -q archive.par2 <volumes>`, run in a scratch directory holding the content; `expected.sha256` from `unrar7 x <first volume> out/` | RAR 7.23 (`rar7`, `unrar7`), par2cmdline 2.0.0 (Homebrew) |
| `fixtures/e2e/dod5-password-data/` | RAR5 archive of `secret-payload.bin` and `readme.txt` with encrypted data (`-p`) and visible headers, in two volumes, and a PAR2 set over the volumes: 8000-byte slices and 7 recovery blocks in volumes of 1, 2 and 4 blocks; the password is in `password.txt` | `rar7 a -ma5 -m0 -v60k -pfusenet-test-pw archive.rar secret-payload.bin readme.txt; par2 c -s8000 -c7 -q archive.par2 <volumes>`, run in a scratch directory holding the content; `expected.sha256` from `unrar7 x -p<password> <first volume> out/` | RAR 7.23 (`rar7`, `unrar7`), par2cmdline 2.0.0 (Homebrew) |
| `fixtures/e2e/dod5-password-headers/` | RAR5 archive of `secret-payload.bin` and `readme.txt` with encrypted headers (`-hp`), so the file names are hidden, in two volumes, and a PAR2 set over the volumes: 8000-byte slices and 7 recovery blocks in volumes of 1, 2 and 4 blocks; the password is in `password.txt` | `rar7 a -ma5 -m0 -v60k -hpfusenet-test-pw archive.rar secret-payload.bin readme.txt; par2 c -s8000 -c7 -q archive.par2 <volumes>`, run in a scratch directory holding the content; `expected.sha256` from `unrar7 x -p<password> <first volume> out/` | RAR 7.23 (`rar7`, `unrar7`), par2cmdline 2.0.0 (Homebrew) |
| `fixtures/e2e/dod9-rar4-solid/` | Compressed (`-m3`) solid (`-s`) RAR4 archive of `story.txt` and `notes.txt` in three volumes (`archive.part01.rar` to `archive.part03.rar`, the naming rar 6.24 uses for RAR4 by default), and a PAR2 set over the volumes: 8000-byte slices and 7 recovery blocks in volumes of 1, 2 and 4 blocks | `rar6 a -ma4 -s -m3 -v48k archive.rar story.txt notes.txt; par2 c -s8000 -c7 -q archive.par2 <volumes>`, run in a scratch directory holding the content; `expected.sha256` from `unrar7 x <first volume> out/` | RAR 7.23 (`unrar7`), RAR 6.24 (`rar6`, `-ma4`), par2cmdline 2.0.0 (Homebrew) |
| `fixtures/e2e/dod9-rar5-compressed/` | Compressed (`-m3`) RAR5 archive of `story.txt` and `notes.txt` in three volumes (`archive.part01.rar` to `archive.part03.rar`), and a PAR2 set over the volumes: 8000-byte slices and 7 recovery blocks in volumes of 1, 2 and 4 blocks | `rar7 a -ma5 -m3 -v48k archive.rar story.txt notes.txt; par2 c -s8000 -c7 -q archive.par2 <volumes>`, run in a scratch directory holding the content; `expected.sha256` from `unrar7 x <first volume> out/` | RAR 7.23 (`rar7`, `unrar7`), par2cmdline 2.0.0 (Homebrew) |
| `fixtures/e2e/nested-archive/` | A stored RAR5 archive `outer.rar` that holds a stored RAR5 archive `inner.rar` and `top.txt`; extracting it yields `inner.rar`, which is not unpacked further; no PAR2 | `rar7 a -ma5 -m0 inner.rar deep.txt; rar7 a -ma5 -m0 outer.rar inner.rar top.txt`, run in a scratch directory holding the content; `expected.sha256` from `unrar7 x <first volume> out/` | RAR 7.23 (`rar7`, `unrar7`) |
| `fixtures/newznab/caps-audio-search-only/` | An old indexer whose caps list `audio-search` and no `music-search`; the reader must give `music` the audio entry; no `limits`, so 100 and 100 | hand-written, from the Newznab specification and the shapes in `docs/web-server/research/prowlarr-api.md` §2; the file is `caps.xml` | none |
| `fixtures/newznab/caps-entity-bomb/` | DOCTYPE with ten levels of nested internal entities (billion laughs shape, 10^9 expansions) and an external `SYSTEM` entity, referenced from the server title and a category name; parses at once, nothing expanded | hand-written, from the Newznab specification and the shapes in `docs/web-server/research/prowlarr-api.md` §2; the file is `caps.xml` | none |
| `fixtures/newznab/caps-error/` | `<error code="100" description="Incorrect user credentials"/>` where caps should be | hand-written, from the Newznab specification and the shapes in `docs/web-server/research/prowlarr-api.md` §2; the file is `caps.xml` | none |
| `fixtures/newznab/caps-full/` | Caps as nZEDb and NNTmux write them: `server` with extra attributes, `limits max=200 default=50`, `registration`, every search function with `supportedParams`, `searchEngine` on two, `audio-search` beside `music-search`, an unavailable `book-search`, categories with sub-categories and a site category numbered 100123 | hand-written, from the Newznab specification and the shapes in `docs/web-server/research/prowlarr-api.md` §2; the file is `caps.xml` | none |
| `fixtures/newznab/caps-minimal/` | The smallest caps: one `search` function with `q`; no server, limits or categories | hand-written, from the Newznab specification and the shapes in `docs/web-server/research/prowlarr-api.md` §2; the file is `caps.xml` | none |
| `fixtures/newznab/caps-sloppy/` | Entities (`&eacute;`, `&amp;`, a numeric reference) and a lone `&` in names, `available="YES"` and `"maybe"` and none, `limits max="lots"`, a blank and an unknown parameter name, an unknown function and unknown elements, a category whose id is not a number (with a sub-category inside it), a sub-category whose id is not a number | hand-written, from the Newznab specification and the shapes in `docs/web-server/research/prowlarr-api.md` §2; the file is `caps.xml` | none |
| `fixtures/newznab/html-block-page/` | A Cloudflare block page where an XML document should be, for caps and RSS alike | hand-written, from the Newznab specification and the shapes in `docs/web-server/research/prowlarr-api.md` §2; the file is `page.html` | none |
| `fixtures/newznab/rss-apilimits-response/` | nZEDb's `newznab:apilimits` with all six attributes beside a `newznab:response` whose `total` equals its page size, and one item | hand-written, from the Newznab specification and the shapes in `docs/web-server/research/prowlarr-api.md` §2; the file is `feed.xml` | none |
| `fixtures/newznab/rss-empty-channel/` | A well-formed feed with no items and `newznab:response total=0` | hand-written, from the Newznab specification and the shapes in `docs/web-server/research/prowlarr-api.md` §2; the file is `feed.xml` | none |
| `fixtures/newznab/rss-entities/` | Predefined and numeric references (including an astral one), HTML 4 named entities (`&eacute;`, `&nbsp;`, `&hellip;`, `&euro;`), an unknown entity, a lone `&`, a bare `&` in a link, the invalid references `&#0;` and `&#x110000;`, CDATA with markup, control characters as references and raw (`0x01`, `0x0b`, `0x1f`), and a key in `coverurl` | hand-written, from the Newznab specification and the shapes in `docs/web-server/research/prowlarr-api.md` §2; the file is `feed.xml` | none |
| `fixtures/newznab/rss-entity-bomb/` | DOCTYPE with ten levels of nested internal entities and an external `SYSTEM` entity, referenced from the channel title, an item title and an item description; parses at once, nothing expanded | hand-written, from the Newznab specification and the shapes in `docs/web-server/research/prowlarr-api.md` §2; the file is `feed.xml` | none |
| `fixtures/newznab/rss-error/` | `<error code="100" ...>` where a feed should be | hand-written, from the Newznab specification and the shapes in `docs/web-server/research/prowlarr-api.md` §2; the file is `feed.xml` | none |
| `fixtures/newznab/rss-error-request-limit/` | `<error code="500" description="Request limit reached"/>`, the answer an indexer gives when its account is out of requests | hand-written, from the Newznab specification and the shapes in `docs/web-server/research/prowlarr-api.md` §2; the file is `feed.xml` | none |
| `fixtures/newznab/rss-latin1/` | Prolog declares `ISO-8859-1` and the file holds raw Latin-1 bytes (`0xE9` and `0xE7` in the title) | hand-written, from the Newznab specification and the shapes in `docs/web-server/research/prowlarr-api.md` §2; the file is `feed.xml` | none |
| `fixtures/newznab/rss-prowlarr-shape/` | What Prowlarr writes as an indexer: `rss version="1.0"`, an `atom:link` with no `href`, the `prowlarrindexer` element, `<size>`, numeric `<category>` elements, an enclosure and `newznab:attr` entries, and a download link with the proxy key in its query; the shape `fusenet` copies | hand-written, from the Newznab specification and the shapes in `docs/web-server/research/prowlarr-api.md` §2; the file is `feed.xml` | none |
| `fixtures/newznab/rss-sizes-and-dates/` | Eight items: size from `newznab:attr size`, from the enclosure `length`, both (the attribute wins), neither (`length="0"`), and unreadable (`lots`, `many`); `usenetdate` and `pubDate` alone and together (`usenetdate` wins), with a zone, a named zone and a two-digit year, and unreadable (`yesterday`, `soon`); an item with only a link, one with a torrent enclosure, one with no guid | hand-written, from the Newznab specification and the shapes in `docs/web-server/research/prowlarr-api.md` §2; the file is `feed.xml` | none |
| `fixtures/newznab/rss-truncated/` | Two whole items and a third cut off in the middle of its title, as after an interrupted download | hand-written, from the Newznab specification and the shapes in `docs/web-server/research/prowlarr-api.md` §2; the file is `feed.xml` | none |
| `fixtures/newznab/rss-typical/` | A page as an nZEDb indexer sends it: `atom:link`, channel metadata, `newznab:response`, three TV items with `guid`, a `link` and an enclosure carrying `r=SECRETKEY`, `comments`, a category name in `<category>` and the numbers in `newznab:attr`, `files`, `grabs`, `poster`, `password`, `usenetdate`, `group`, ids and `season` and `episode` as `S01` and `E02`, and a `coverurl` with the key | hand-written, from the Newznab specification and the shapes in `docs/web-server/research/prowlarr-api.md` §2; the file is `feed.xml` | none |
| `fixtures/newznab/rss-unparseable-items/` | Eight items: four fine (0, 2, 5, 7), one with no title (1), one with no link or enclosure (3), one that closes `</lnk>` (4) and one with a raw `<` in its title (6) | hand-written, from the Newznab specification and the shapes in `docs/web-server/research/prowlarr-api.md` §2; the file is `feed.xml` | none |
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
| `fixtures/yenc/all-byte-values/` | Every byte value ascending then descending (512 bytes), line length 64 | `y.post('all.bin', input, 64)` then framing, see below | node `yencode` 1.2.4 |
| `fixtures/yenc/leading-dots/` | 2560 bytes of `0x04`, which encode to `.`, so every line starts with one. yencode escapes a leading dot as `=n`, so framing has nothing to double | `y.post('dots.bin', input)` then framing | node `yencode` 1.2.4 |
| `fixtures/yenc/multipart-3-parts/` | A 2 MiB file in parts of 700000, 700000 and 697152 bytes; `=ypart` ranges, `pcrc32`, and a whole-file `crc32` on the last part. The input is not checked in; the test regenerates it | `y.multi_post('multipart.bin', 2097152, 3)` then `enc.encode(chunk)` per part, then framing | node `yencode` 1.2.4 |
| `fixtures/yenc/name-spaces-non-ascii/` | A name with a leading and trailing space, interior spaces, `=`, a second ` name=`, and UTF-8 text (`é`, `★`) | `y.post(' my résumé = final ★ name=x.bin ', input)` then framing | node `yencode` 1.2.4 |
| `fixtures/yenc/single-part-small/` | One article, 5000 pseudo-random bytes, `crc32` in `=yend` | `y.post('small.bin', input)` then framing | node `yencode` 1.2.4 |
| `fixtures/rar/blake2sp-vectors/` | BLAKE2sp digests: the 256 unkeyed `blake2sp` known-answer vectors (inputs `00`, `00 01`, ..., 255 bytes) and 6 longer ones from an independent implementation | `curl -O https://raw.githubusercontent.com/BLAKE2/BLAKE2/ed1974ea83433eba7b2d95c5dcd9ac33cb847913/testvectors/blake2-kat.json`, then `python3 -I fixtures/scripts/rar/make-blake2sp-vectors.py blake2-kat.json fixtures/rar/blake2sp-vectors/vectors.txt` | BLAKE2 reference repo (CC0-1.0, OpenSSL or Apache-2.0) at commit `ed1974ea83433eba7b2d95c5dcd9ac33cb847913`; Python 3 `hashlib.blake2s` for the long vectors |
| `fixtures/rar/rar4-compressed/` | Compressed RAR4 entries: listed, but extraction reports `Compressed` until M8c | `rar6 a -ma4 -m3 -ep <case>/archive.rar text.txt alpha.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-damaged-flipped-data/` | One bit flipped in the data of `.r00`; headers stay valid, so only the final checksum fails | copy of `fixtures/rar/rar4-stored-multivolume-old-naming/`, `archive.r00` bit 0 of byte 700 flipped, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-damaged-flipped-header/` | One bit flipped in the file header of `.r00`, whose CRC16 no longer matches | copy of `fixtures/rar/rar4-stored-multivolume-old-naming/`, `archive.r00` bit 0 of byte 30 flipped, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-damaged-missing-first-volume/` | `.rar` absent | copy of `fixtures/rar/rar4-stored-multivolume-old-naming/`, `archive.rar` left out, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-damaged-missing-last-volume/` | `.r02` absent; `.r01` says another volume follows | copy of `fixtures/rar/rar4-stored-multivolume-old-naming/`, `archive.r02` left out, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-damaged-missing-middle-volume/` | `.r00` absent | copy of `fixtures/rar/rar4-stored-multivolume-old-naming/`, `archive.r00` left out, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-damaged-truncated-volume/` | `.r01` cut inside the file data | copy of `fixtures/rar/rar4-stored-multivolume-old-naming/`, `archive.r01` cut to 600 bytes, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-directories/` | RAR4 directory entries, an empty directory and nested files | `rar6 a -ma4 -m0 -r <case>/archive.rar tree`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-empty-file/` | A zero-byte RAR4 file | `rar6 a -ma4 -m0 -ep <case>/archive.rar empty.dat beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-encrypted-data/` | RAR4 encrypted data with visible names; listed, extraction reports RAR 4 encryption; password `secret` | `rar6 a -ma4 -m0 -ep -psecret <case>/archive.rar alpha.bin beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-encrypted-headers/` | RAR4 encrypted headers; opening reports RAR 4 encryption; password `secret` | `rar6 a -ma4 -m0 -ep -hpsecret <case>/archive.rar alpha.bin beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-filter-audio/` | Audio filter over 16-bit stereo samples (4 byte channels) | `rar6 a -ma4 -m3 -mc4a+ -ep <case>/archive.rar wave.pcm`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-filter-delta/` | Delta filter over 32-bit records (4 byte channels) | `rar6 a -ma4 -m3 -mc4d+ -ep <case>/archive.rar table.dat`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-filter-e8/` | x86 call filter over code-like data | `rar6 a -ma4 -m3 -mce+ -ep <case>/archive.rar code.x86`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-filter-e8e9/` | x86 call and jump filter, which rar picks itself (with no `-mc` switch) when calls repeat their targets | `rar6 a -ma4 -m3 -ep <case>/archive.rar calls.x86`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-filter-rgb/` | True-colour filter over 24-bit bitmap-like rows | `rar6 a -ma4 -m3 -mcc+ -ep <case>/archive.rar image.rgb`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-filter-then-ppmd/` | An E8 filter in an LZ block, then a PPMd block, in one file | `rar6 a -ma4 -m3 -mce+ -mct+ -ep <case>/archive.rar code.x86`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-legacy-v15/` | A compressed entry that claims to need RAR 1.5 to extract; must be refused as a legacy method | copy of `fixtures/rar/rar4-compressed/`, `archive.rar` unpack version of compressed entries set to 15, header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-legacy-v20/` | A compressed entry that claims to need RAR 2.0 to extract; must be refused as a legacy method | copy of `fixtures/rar/rar4-compressed/`, `archive.rar` unpack version of compressed entries set to 20, header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-legacy-v26/` | A compressed entry that claims to need RAR 2.0 with large file support to extract; must be refused as a legacy method | copy of `fixtures/rar/rar4-compressed/`, `archive.rar` unpack version of compressed entries set to 26, header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-lz-dict-4m/` | LZ with the largest dictionary: a 100000-byte block repeated after 3 MiB of zeros, which is the longest distance slots | `rar6 a -ma4 -m5 -md4096k -ep <case>/archive.rar far.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-dict-64k/` | LZ with the smallest dictionary, 64 KiB | `rar6 a -ma4 -m5 -md64k -ep <case>/archive.rar prose.txt records.dat`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-edge/` | A 1-byte and a 2-byte file, incompressible data that rar stores, and 2 MB of zeros that compress to bytes | `rar6 a -ma4 -m3 -ep <case>/archive.rar one.txt two.txt random.bin zeros.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-m1/` | LZ method 1 (fastest) over text and 32-bit records | `rar6 a -ma4 -m1 -ep <case>/archive.rar prose.txt table.dat`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-m2/` | LZ method 2 over text and 32-bit records | `rar6 a -ma4 -m2 -ep <case>/archive.rar prose.txt table.dat`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-m3/` | LZ method 3 (normal) over text and 32-bit records | `rar6 a -ma4 -m3 -ep <case>/archive.rar prose.txt table.dat`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-m4/` | LZ method 4 over text and 32-bit records | `rar6 a -ma4 -m4 -ep <case>/archive.rar prose.txt table.dat`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-m5/` | LZ method 5 (best) over text and 32-bit records | `rar6 a -ma4 -m5 -ep <case>/archive.rar prose.txt table.dat`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-multivolume/` | Compressed LZ data split across volumes (`.rar`, `.r00`, ...), entries continuing between volumes | `rar6 a -ma4 -m3 -vn -v16k -ep <case>/archive.rar prose.txt table.dat`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-records/` | LZ over 16-byte records, whose matches reuse the low distance bits | `rar6 a -ma4 -m5 -ep <case>/archive.rar records.dat`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-solid-delta/` | Solid LZ with the delta filter forced on, where rar ends an entry with an empty block before the end marker, so the next entry has no table header | `rar6 a -ma4 -m3 -s -ds -mc2d+ -ep <case>/archive.rar prose.txt prose-2.txt table.dat one.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-solid-incompressible/` | Solid LZ with an incompressible file, which rar still codes as compressed data inside a solid chain | `rar6 a -ma4 -m5 -s -ep <case>/archive.rar prose.txt random.bin table.dat`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-solid-multivolume/` | Solid LZ split across `.partN.rar` volumes | `rar6 a -ma4 -m3 -s -v24k -ep <case>/archive.rar prose.txt prose-2.txt table.dat`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-solid/` | Solid LZ: later files match earlier ones, and the window carries over | `rar6 a -ma4 -m3 -s -ep <case>/archive.rar prose.txt prose-2.txt table.dat records.dat`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-lz-wrap/` | LZ over 5.2 MB with matches of 4 MB and 1 MB, so the largest window wraps while matches reach across it | `rar6 a -ma4 -m5 -md4096k -ep <case>/archive.rar wrap.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-ppmd-auto/` | PPMd chosen by rar for the text parts of a mixed file, so LZ and PPMd blocks alternate | `rar6 a -ma4 -m5 -mct -ep <case>/archive.rar mixed.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-ppmd-multivolume/` | PPMd data split across volumes | `rar6 a -ma4 -m3 -mct+ -v12k -ep <case>/archive.rar prose.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-ppmd-order2/` | PPMd at order 2 with 16 MB of model memory | `rar6 a -ma4 -m3 -mc2:16t+ -ep <case>/archive.rar prose.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-ppmd-order63/` | PPMd at order 63, which the header encodes as a stepped value | `rar6 a -ma4 -m3 -mc63:16t+ -ep <case>/archive.rar prose.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-ppmd-restart/` | PPMd with 1 MB of model memory, so the model runs out and restarts many times | `rar6 a -ma4 -m3 -mc12:1t+ -ep <case>/archive.rar prose.txt mixed.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-ppmd-solid-auto/` | Solid entries in the order given (`-ds`) that rar codes with PPMd or LZ as the data suggests, so a solid chain goes from PPMd to LZ and back | `rar6 a -ma4 -m5 -s -ds -mct -ep <case>/archive.rar prose.txt table.dat prose-2.txt records.dat`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-ppmd-solid/` | Solid PPMd: the model carries over between entries | `rar6 a -ma4 -m3 -mct+ -s -ep <case>/archive.rar prose.txt prose-2.txt table.dat`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-ppmd/` | PPMd (`-mct+`) over text and a file of text, binary and random segments | `rar6 a -ma4 -m3 -mct+ -ep <case>/archive.rar prose.txt mixed.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-service-headers/` | RAR4 comment and recovery record blocks, which must be skipped | `rar6 a -ma4 -m0 -ep -rr3 -z<case>/comment.txt <case>/archive.rar alpha.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-split-file/` | One 100000-byte RAR4 file across 51 volumes; `.r00` to `.r49` | `rar6 a -ma4 -m0 -ep -vn -v2k <case>/archive.rar big.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-stored-multivolume-old-naming/` | RAR4 with `.rar`, `.r00`, `.r01`, `.r02`; volume numbers come from the end-of-archive headers | `rar6 a -ma4 -m0 -ep -vn -v1k <case>/archive.rar alpha.bin beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-stored-multivolume-part-naming/` | RAR4 with `.partN.rar` names | `rar6 a -ma4 -m0 -ep -v1k <case>/archive.rar alpha.bin beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-stored/` | Single-volume stored RAR4 | `rar6 a -ma4 -m0 -ep <case>/archive.rar alpha.bin beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-symlink/` | A RAR4 symlink entry, rejected as unsupported | `rar6 a -ma4 -m0 -ol -ep <case>/archive.rar alpha.bin link`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar4-traversal-absolute/` | Entry name `/tmp/evil.sh`; must be rejected | copy of `fixtures/rar/rar4-directories/`, `archive.rar` name `tree\top.txt` replaced by `/tmp/evil.sh` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-traversal-backslash-parent/` | Entry name `..\evil2.txt`; must be rejected | copy of `fixtures/rar/rar4-directories/`, `archive.rar` name `tree\top.txt` replaced by `..\evil2.txt` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-traversal-drive/` | Entry name `C:\tempp.txt`; must be rejected | copy of `fixtures/rar/rar4-directories/`, `archive.rar` name `tree\top.txt` replaced by `C:\tempp.txt` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-traversal-embedded-parent/` | Entry name `a/../b/c.txt`; must be rejected | copy of `fixtures/rar/rar4-directories/`, `archive.rar` name `tree\top.txt` replaced by `a/../b/c.txt` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-traversal-nested-parent/` | Entry name `../../ab.txt`; must be rejected | copy of `fixtures/rar/rar4-directories/`, `archive.rar` name `tree\top.txt` replaced by `../../ab.txt` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-traversal-parent/` | Entry name `../toppp.txt`; must be rejected | copy of `fixtures/rar/rar4-directories/`, `archive.rar` name `tree\top.txt` replaced by `../toppp.txt` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar4-unicode-name/` | RAR4 name with the zero-separated, compressed UTF-16 form | `rar6 a -ma4 -m0 -ep <case>/archive.rar unicode-*.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 6.24 (`-ma4`) |
| `fixtures/rar/rar5-bad-block-checksum/` | The first block's checksum byte is wrong; extraction must fail | written by `corpus.bad_block_checksum()` through `craft5.archive()`; no `expected.sha256` | `craft5.py` |
| `fixtures/rar/rar5-bad-block-ends-inside-a-code/` | The last block's bit count ends before its last code does; extraction must fail | written by `corpus.block_ends_inside_a_code()` through `craft5.archive()`; no `expected.sha256` | `craft5.py` |
| `fixtures/rar/rar5-bad-block-size-field/` | The first block's flags say its size takes four bytes; three is the most; extraction must fail | written by `corpus.bad_block_size_field()` through `craft5.archive()`; no `expected.sha256` | `craft5.py` |
| `fixtures/rar/rar5-bad-empty-block-with-tables/` | A zero-byte block that claims to carry tables; extraction must fail | written by `corpus.empty_block_with_tables()` through `craft5.archive()`; no `expected.sha256` | `craft5.py` |
| `fixtures/rar/rar5-bad-filter-overlap/` | A filter that starts before the previous one ends; extraction must fail | written by `corpus.filter_overlap()` through `craft5.archive()`; no `expected.sha256` | `craft5.py` |
| `fixtures/rar/rar5-bad-filter-past-end/` | A 100-byte filter in an entry of 50 bytes; extraction must fail | written by `corpus.filter_past_end()` through `craft5.archive()`; no `expected.sha256` | `craft5.py` |
| `fixtures/rar/rar5-bad-filter-too-long/` | A 5 MiB filter, longer than the 4 MiB no encoder exceeds; extraction must fail | written by `corpus.filter_too_long()` through `craft5.archive()`; no `expected.sha256` | `craft5.py` |
| `fixtures/rar/rar5-bad-filter-unknown-type/` | A filter of type 5, which does not exist; extraction must fail | written by `corpus.filter_unknown_type()` through `craft5.archive()`; no `expected.sha256` | `craft5.py` |
| `fixtures/rar/rar5-bad-invalid-code/` | A table with a lone one-bit code, followed by the bit pattern that is not that code; extraction must fail | written by `corpus.invalid_code()` through `craft5.archive()`; no `expected.sha256` | `craft5.py` |
| `fixtures/rar/rar5-bad-match-before-start/` | A match 11 bytes back after 10 bytes of data; extraction must fail | written by `corpus.match_before_start()` through `craft5.archive()`; no `expected.sha256` | `craft5.py` |
| `fixtures/rar/rar5-bad-match-past-dictionary/` | A match 262145 bytes back in an archive whose window is 262144; extraction must fail | written by `corpus.match_past_dictionary()` through `craft5.archive()`; no `expected.sha256` | `craft5.py` |
| `fixtures/rar/rar5-bad-missing-tables/` | The first block has no tables and none came before it; extraction must fail | written by `corpus.missing_tables()` through `craft5.archive()`; no `expected.sha256` | `craft5.py` |
| `fixtures/rar/rar5-bad-newer-version/` | Algorithm version 2, which unrar refuses as an unknown method; extraction must fail | written by `corpus.newer_version()` through `craft5.archive()`; no `expected.sha256` | `craft5.py` |
| `fixtures/rar/rar5-bad-no-data/` | A compressed entry with no packed data at all; extraction must fail | written by `corpus.no_data()` through `craft5.archive()`; no `expected.sha256` | `craft5.py` |
| `fixtures/rar/rar5-bad-output-overrun/` | The stream decodes 100 bytes and the header says 50; extraction must fail | written by `corpus.output_overrun()` through `craft5.archive()`; no `expected.sha256` | `craft5.py` |
| `fixtures/rar/rar5-bad-output-short/` | The stream decodes 50 bytes, ends, and the header says 100; extraction must fail | written by `corpus.output_short()` through `craft5.archive()`; no `expected.sha256` | `craft5.py` |
| `fixtures/rar/rar5-bad-oversubscribed-table/` | A literal table whose 306 codes of 8 bits do not fit in 8 bits; extraction must fail | written by `corpus.oversubscribed_table()` through `craft5.archive()`; no `expected.sha256` | `craft5.py` |
| `fixtures/rar/rar5-bad-too-many-filters/` | 8193 filters waiting at once, one more than the decoder holds; extraction must fail | written by `corpus.too_many_filters()` through `craft5.archive()`; no `expected.sha256` | `craft5.py` |
| `fixtures/rar/rar5-bad-truncated-block/` | The first block says it is 100 bytes longer than the data that follows; extraction must fail | written by `corpus.truncated_block()` through `craft5.archive()`; no `expected.sha256` | `craft5.py` |
| `fixtures/rar/rar5-bench-64m/` | 64 MiB of 4 KiB pages drawn from a set of 256, which the decompression benchmark extracts: 256 literal pages and 16384 long matches in a 1.1 MB archive | `rar7 a -m3 -ep <case>/archive.rar pages.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-blake2sp-multivolume/` | BLAKE2sp over a file split across volumes; only the last part holds the whole-file hash | `rar7 a -m0 -ep -htb -v16k <case>/archive.rar big.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-blake2sp/` | BLAKE2sp file hashes (`-htb`) over inputs of many blocks, with no CRC32 | `rar7 a -m0 -ep -htb <case>/archive.rar big.bin beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-compressed-encrypted-headers/` | Compressed data with encrypted headers; password `secret` | `rar7 a -m3 -ep -hpsecret <case>/archive.rar words.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-compressed-encrypted-multivolume/` | Compressed, encrypted and split: one CBC stream across volumes; password `secret` | `rar7 a -m3 -ep -v64k -psecret <case>/archive.rar words.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-compressed-encrypted/` | Compressed and encrypted data, plain headers; password `secret` | `rar7 a -m3 -ep -psecret <case>/archive.rar words.txt x86.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-compressed-multivolume/` | Compressed entry split across `.partN.rar` volumes; blocks straddle the volume boundaries | `rar7 a -m3 -ep -v64k <case>/archive.rar words.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-compressed/` | Compressed RAR5 entries: listed, but extraction reports `Compressed` until M8b | `rar7 a -m3 -ep <case>/archive.rar text.txt alpha.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-crafted-filters/` | Hand-written stream with every filter kind including ARM, which rar never writes: lengths 3 to 262143, one- and two-byte offsets, filters declared together and back to back, one spanning a block boundary, delta channels 1 to 32 | written by `corpus.crafted_filters()` through `craft5.archive()`; `expected.sha256` from `unrar7 x -md16g archive.rar out/` | `craft5.py` + RAR 7.23 `unrar` |
| `fixtures/rar/rar5-crafted-matches/` | Hand-written stream with every length code and distance slot at both ends of its range, a 1.6 MB history, and the four-entry repeat cache in every position | written by `corpus.crafted_matches()` through `craft5.archive()`; `expected.sha256` from `unrar7 x -md16g archive.rar out/` | `craft5.py` + RAR 7.23 `unrar` |
| `fixtures/rar/rar5-crafted-solid/` | Hand-written solid chain of three entries that reach into earlier entries and reuse the repeat distances and last length they leave behind | written by `corpus.crafted_solid()` through `craft5.archive()`; `expected.sha256` from `unrar7 x -md16g archive.rar out/` | `craft5.py` + RAR 7.23 `unrar` |
| `fixtures/rar/rar5-crafted-tables/` | Hand-written stream whose blocks switch between incomplete and complete Huffman tables, written plain and with every run-length escape, plus a sparse table with lengths 1 to 15 | written by `corpus.crafted_tables()` through `craft5.archive()`; `expected.sha256` from `unrar7 x -md16g archive.rar out/` | `craft5.py` + RAR 7.23 `unrar` |
| `fixtures/rar/rar5-crafted-version1/` | Hand-written algorithm version 1 entry with the 80-slot distance alphabet and a 1.25 GiB dictionary in the version 1 field form; opens only with a raised cap | written by `corpus.crafted_version1()` through `craft5.archive()`; `expected.sha256` from `unrar7 x -md16g archive.rar out/` | `craft5.py` + RAR 7.23 `unrar` |
| `fixtures/rar/rar5-damaged-compressed-encrypted-flipped/` | One bit flipped in encrypted compressed data: CBC garbles the block and the next one | copy of `fixtures/rar/rar5-compressed-encrypted-multivolume/`, `archive.part2.rar` bit 0 of byte 20000 flipped, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-damaged-compressed-flipped-block-header/` | One bit flipped in the first block's flags byte, which its checksum byte no longer matches | copy of `fixtures/rar/rar5-method-3/`, `archive.rar` bit 0 of byte 0 of the first entry's compressed data flipped, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-damaged-compressed-flipped-data/` | One bit flipped in the middle of the compressed data, which may decode to other bytes or to nonsense, and must never pass the checksum | copy of `fixtures/rar/rar5-method-3/`, `archive.rar` bit 0 of byte 40000 flipped, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-damaged-compressed-flipped-tables/` | One bit flipped in the Huffman table definition at the start of the first block | copy of `fixtures/rar/rar5-method-3/`, `archive.rar` bit 0 of byte 9 of the first entry's compressed data flipped, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-damaged-compressed-multivolume-flipped/` | One bit flipped in the compressed data of volume 2 of 5 | copy of `fixtures/rar/rar5-compressed-multivolume/`, `archive.part2.rar` bit 0 of byte 5000 flipped, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-damaged-encrypted-flipped-data/` | One bit flipped in encrypted data; the HMAC-converted CRC32 no longer matches | copy of `fixtures/rar/rar5-encrypted-data/`, `archive.rar` bit 0 of byte 300 flipped, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-damaged-encrypted-flipped-header/` | A bit flipped in the IV of the first encrypted header, which corrupts its CRC32 after decryption | copy of `fixtures/rar/rar5-encrypted-headers/`, `archive.rar` bit 0 of the first IV byte after the encryption header flipped, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-damaged-flipped-data/` | One bit flipped in the data of volume 2; headers stay valid, so only the final checksum fails | copy of `fixtures/rar/rar5-stored-multivolume/`, `archive.part2.rar` bit 0 of byte 700 flipped, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-damaged-flipped-header/` | One bit flipped in the file header of volume 2, whose CRC32 no longer matches | copy of `fixtures/rar/rar5-stored-multivolume/`, `archive.part2.rar` bit 0 of byte 40 flipped, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-damaged-missing-first-volume/` | Volume 1 absent | copy of `fixtures/rar/rar5-stored-multivolume/`, `archive.part1.rar` left out, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-damaged-missing-last-volume/` | Volume 5 absent; volume 4 says another volume follows | copy of `fixtures/rar/rar5-stored-multivolume/`, `archive.part5.rar` left out, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-damaged-missing-middle-volume/` | Volume 3 absent | copy of `fixtures/rar/rar5-stored-multivolume/`, `archive.part3.rar` left out, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-damaged-solid-flipped-data/` | One bit flipped in the first entry of a solid chain, which every entry after it depends on | copy of `fixtures/rar/rar5-solid-m5/`, `archive.rar` bit 0 of byte 30000 flipped, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-damaged-truncated-volume/` | Volume 3 of 5 cut inside the file data | copy of `fixtures/rar/rar5-stored-multivolume/`, `archive.part3.rar` cut to 600 bytes, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-data-constant/` | 3 MB of zeros and 2 MB of a ten-byte pattern: a handful of very long matches each | `rar7 a -m3 -ep <case>/archive.rar zeros-3m.bin pattern.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-data-incompressible/` | Random bytes at -m3: rar stores them, so the entry is method 0 | `rar7 a -m3 -ep <case>/archive.rar random-100k.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-data-tiny-solid/` | The same tiny entries in a solid chain | `rar7 a -s -m3 -ep <case>/archive.rar tiny-1.bin tiny-100.txt tiny-2k.txt empty.dat`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-data-tiny/` | Entries of 1, 100 and 2000 bytes and an empty one, at -m3 | `rar7 a -m3 -ep <case>/archive.rar tiny-1.bin tiny-100.txt tiny-2k.txt empty.dat`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-dict-128k/` | 128 KiB dictionary over 600 KB of data, so the window wraps; decoders use at least 256 KiB | `rar7 a -m3 -md128k -ep <case>/archive.rar words.txt x86.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-dict-256m-small-data/` | 256 MiB requested over 300 KB of data: rar records 512 KiB, not 256 MiB | `rar7 a -m3 -md256m -ep <case>/archive.rar words.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-dict-256m/` | A real 256 MiB dictionary: 136 MB of zeros between two copies of a 3000-byte marker, so the second is a match 130 MiB back; the archive is 10 KB | `rar7 a -m3 -md256m -ep <case>/archive.rar far-256m.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-dict-4608m-version1/` | Algorithm version 1 with a 4.5 GiB dictionary: 4.7 GB of zeros between two markers, a match 4.7 GB back (distance slots 64 and up); needs a raised dictionary cap and a 4.7 GB window, so its extraction test is ignored by default | `rar7 a -m1 -md8g -ep <case>/archive.rar huge.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-dict-4m/` | 4 MiB requested over 500 KB of data: rar records the 512 KiB it needs | `rar7 a -m3 -md4m -ep <case>/archive.rar words.txt bitmap.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-directories/` | Directory entries, an empty directory and nested files | `rar7 a -m0 -r <case>/archive.rar tree`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-empty-file/` | A zero-byte file, which has no data area | `rar7 a -m0 -ep <case>/archive.rar empty.dat beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-encrypted-blake2sp/` | Encrypted data with BLAKE2sp hashes, which are HMAC-converted; password `secret` | `rar7 a -m0 -ep -htb -psecret <case>/archive.rar big.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-encrypted-data/` | Encrypted data, plain headers; password `secret`; CRC32 values are HMAC-converted | `rar7 a -m0 -ep -psecret <case>/archive.rar alpha.bin beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-encrypted-headers-blake2sp/` | Encrypted headers with BLAKE2sp hashes; password `secret` | `rar7 a -m0 -ep -htb -hpsecret <case>/archive.rar big.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-encrypted-headers-multivolume/` | Encrypted headers across five volumes, each with its own encryption header; password `secret` | `rar7 a -m0 -ep -hpsecret -v1k <case>/archive.rar alpha.bin beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-encrypted-headers/` | Encrypted headers and data (`-hp`); password `secret` | `rar7 a -m0 -ep -hpsecret <case>/archive.rar alpha.bin beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-encrypted-long-password/` | 130-character password; RAR keeps only the first 127 UTF-16 units | `rar7 a -m0 -ep -p0123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789 <case>/archive.rar beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-encrypted-multivolume/` | Encrypted file whose AES blocks straddle volume boundaries; password `secret` | `rar7 a -m0 -ep -v1k -psecret <case>/archive.rar alpha.bin beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-encrypted-unicode-password/` | Password with non-ASCII characters (`pässwörd☃`), hashed as UTF-8 | `rar7 a -m0 -ep -ppässwörd☃ <case>/archive.rar beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-filter-delta-2ch/` | Delta filter forced to 2 channels | `rar7 a -m3 -mc2D+ -ep <case>/archive.rar audio16.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-filter-delta-3ch/` | Delta filter forced to 3 channels | `rar7 a -m3 -mc3D+ -ep <case>/archive.rar bitmap.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-filter-delta-4ch/` | Delta filter forced to 4 channels | `rar7 a -m3 -mc4D+ -ep <case>/archive.rar audio16.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-filter-delta-audio/` | 16-bit stereo, 24-bit stereo and 8-bit mono samples that rar filters with delta | `rar7 a -m3 -ep <case>/archive.rar audio16.bin audio24.bin audio8.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-filter-delta-bitmap/` | 24-bit pixel rows that rar filters with delta | `rar7 a -m3 -ep <case>/archive.rar bitmap.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-filter-x86-calls/` | x86 code forced through `-mcE+`, which rar writes as the E8-only filter | `rar7 a -m3 -mcE+ -ep <case>/archive.rar x86.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-filter-x86/` | x86 code that rar filters with the E8/E9 filter | `rar7 a -m3 -ep <case>/archive.rar x86.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-method-1/` | Method 1 (fastest) on 300 KB of text | `rar7 a -m1 -ep <case>/archive.rar words.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-method-2/` | Method 2 (fast) on 300 KB of text | `rar7 a -m2 -ep <case>/archive.rar words.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-method-3/` | Method 3 (normal) on 300 KB of text | `rar7 a -m3 -ep <case>/archive.rar words.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-method-4/` | Method 4 (good) on 300 KB of text | `rar7 a -m4 -ep <case>/archive.rar words.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-method-5/` | Method 5 (best) on 300 KB of text | `rar7 a -m5 -ep <case>/archive.rar words.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-service-headers/` | Archive comment and recovery record service headers, which must be skipped | `rar7 a -m0 -ep -rr3 -z<case>/comment.txt <case>/archive.rar alpha.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-solid-dict128k/` | Solid archive whose window wraps while it moves from one entry to the next | `rar7 a -s -m3 -md128k -ep <case>/archive.rar words.txt words2.txt x86.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-solid-encrypted/` | Solid chain of encrypted entries, each with its own salt and IV; password `secret` | `rar7 a -s -m3 -ep -psecret <case>/archive.rar words.txt words2.txt x86.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-solid-m5/` | Solid archive at method 5 | `rar7 a -s -m5 -ep <case>/archive.rar words.txt words2.txt x86.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-solid-mixed/` | Solid archive of text, x86 code, audio, a bitmap, incompressible and constant data; later entries match earlier ones | `rar7 a -s -m3 -ep <case>/archive.rar words.txt words2.txt x86.bin audio16.bin bitmap.bin random-100k.bin zeros-3m.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-solid-multivolume/` | Solid chain across volumes | `rar7 a -s -m3 -ep -v100k <case>/archive.rar words.txt words2.txt x86.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-solid-reused-tables/` | Solid chain whose second entry opens with a block that has no tables of its own: rar ends each entry with a block that carries the next entry's tables, so the decoder has to read to the block marked last and not stop when the output is complete | `rar7 a -s -m3 -ep <case>/archive.rar pattern.bin small.bin zeros-3m.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-split-file/` | One 100000-byte file split across 53 volumes of 2 KiB; part numbers pass 10 | `rar7 a -m0 -ep -v2k <case>/archive.rar big.bin`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-stored-multivolume/` | Five `.partN.rar` volumes; `alpha.bin` spans volumes 1 to 4, `beta.txt` volumes 4 and 5 | `rar7 a -m0 -ep -v1k <case>/archive.rar alpha.bin beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-stored/` | Single-volume stored RAR5 with CRC32 checksums | `rar7 a -m0 -ep <case>/archive.rar alpha.bin beta.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-symlink/` | A symlink entry (`-ol`), rejected as unsupported | `rar7 a -m0 -ol -ep <case>/archive.rar alpha.bin link`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/rar/rar5-traversal-absolute/` | Entry name `/tmp/evil.sh`; must be rejected | copy of `fixtures/rar/rar5-directories/`, `archive.rar` name `tree/top.txt` replaced by `/tmp/evil.sh` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-traversal-backslash-parent/` | Entry name `..\evil2.txt`; must be rejected | copy of `fixtures/rar/rar5-directories/`, `archive.rar` name `tree/top.txt` replaced by `..\evil2.txt` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-traversal-drive/` | Entry name `C:\tempp.txt`; must be rejected | copy of `fixtures/rar/rar5-directories/`, `archive.rar` name `tree/top.txt` replaced by `C:\tempp.txt` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-traversal-embedded-parent/` | Entry name `a/../b/c.txt`; must be rejected | copy of `fixtures/rar/rar5-directories/`, `archive.rar` name `tree/top.txt` replaced by `a/../b/c.txt` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-traversal-nested-parent/` | Entry name `../../ab.txt`; must be rejected | copy of `fixtures/rar/rar5-directories/`, `archive.rar` name `tree/top.txt` replaced by `../../ab.txt` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-traversal-nul/` | Entry name with a NUL byte; must be rejected | copy of `fixtures/rar/rar5-directories/`, `archive.rar` name `tree/top.txt` replaced by `tree/to\0p.tx` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/rar/rar5-traversal-parent/` | Entry name `../toppp.txt`; must be rejected | copy of `fixtures/rar/rar5-directories/`, `archive.rar` name `tree/top.txt` replaced by `../toppp.txt` (same length), header CRC recomputed, made by `make-fixtures.py` | patched copy; no `rar` run |
| `fixtures/sabnzbd-api/` | 150 recorded SABnzbd API request and response pairs, for the web server's SABnzbd conformance tests. Not a per-case directory: one flat folder of `<name>.request.txt`, `.response.txt` and `.body` triples, described in its own `README.md` | `capture.sh NAME PATH_AND_QUERY [curl args]` against a throwaway SABnzbd backed by `fusenet-testserver`'s `serve` example | SABnzbd 4.5.4 (Ubuntu `sabnzbdplus`) |
| `fixtures/rar/rar5-unicode-name/` | A UTF-8 file name with accents, a space and CJK characters | `rar7 a -m0 -ep <case>/archive.rar unicode-*.txt`, run in the content directory; `expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | RAR 7.23 |
| `fixtures/e2e/rar-video/` | An episode packed in one RAR volume, as most releases are posted: its video is 20,000 bytes of `v`, which nothing plays. For the watched series, whose import files the video | `head -c 20000 /dev/zero \| tr '\0' v > The.Office.S01E01.720p.WEB.h264-FUSE.mkv`, then `rar a -ma5 -m0 -ep the.office.s01e01.rar The.Office.S01E01.720p.WEB.h264-FUSE.mkv` | RAR 7.20 |
| `fixtures/e2e/sonarr-import-video/` | One real video, `Pioneer.One.S01E01.1080p.WEB.h264-FUSE.mkv`: 660 s of a 64x64 H.264 test pattern at 1 frame a second with a silent AAC track, 368 KB. A file that Sonarr can read the media information of, so that it can tell it is no sample (it takes a file shorter than 10 minutes for a sample in a series of hour-long episodes, and shorter than 5 in one of 30-minute episodes, as Pioneer One has) and has an audio track (it refuses a file with none), and imports it: the journey `serve-connect-app` grabs it through fusenet and Sonarr imports it. No PAR2 | `ffmpeg -hide_banner -loglevel error -y -f lavfi -i testsrc=size=64x64:rate=1 -f lavfi -i anullsrc=r=22050:cl=mono -t 660 -c:v libx264 -preset veryfast -g 60 -pix_fmt yuv420p -c:a aac -b:a 8k -shortest Pioneer.One.S01E01.1080p.WEB.h264-FUSE.mkv`, run in a scratch directory with `docker run --rm --user $(id -u):$(id -g) -v <dir>:/out lscr.io/linuxserver/ffmpeg@sha256:e8310ad08911ce7adada3a4d84f25050ded91fbe28beb58a6dff4338d824f809 ... /out/<file>`; `expected.sha256` from `shasum -a 256` | ffmpeg 9.0.2 (`lscr.io/linuxserver/ffmpeg@sha256:e8310ad08911ce7adada3a4d84f25050ded91fbe28beb58a6dff4338d824f809`), 2026-12-06 |
| `fixtures/apps/sonarr/` | What a real Sonarr gives `fusenet serve` to sync against: `system-status.json` (`appName`, which the Connect form checks), the `Sabnzbd` entry of `downloadclient-schema.json` and the `Newznab` entry of `indexer-schema.json`, with their field names and defaults. A key field's value is null in a schema, and a list returns it as `********` | `K=<key>; B=http://127.0.0.1:<port>/api/v3`; `curl -s "$B/system/status?apikey=$K" \| jq -S '{appName,version,urlBase,branch,isDocker,authentication}'`; `curl -s "$B/downloadclient/schema?apikey=$K" \| jq -S '[.[] \| select(.implementation=="Sabnzbd")]'`; `curl -s "$B/indexer/schema?apikey=$K" \| jq -S '[.[] \| select(.implementation=="Newznab") \| del(.presets)]'`, against a fresh container with the key written in its `config.xml` | `lscr.io/linuxserver/sonarr@sha256:8f4571cb63ab8f187723a0aa23c9346f5d12b85352e864267e1885ccbafca535` (Sonarr 4.0.20.3014), 2026-12-06 |
| `fixtures/apps/radarr/` | The same three files of a real Radarr, whose indexer has no anime categories | the commands of `fixtures/apps/sonarr/` with `/api/v3` on Radarr | `lscr.io/linuxserver/radarr@sha256:77dff080a4596fc5d13ed3af0753aa34747d7b600b8d7b831b6f5bb9e1cbeb9b` (Radarr 7.0.3.10918), 2026-12-06 |
| `fixtures/apps/lidarr/` | The same three files of a real Lidarr, whose API root is `/api/v1`, whose indexer has `earlyReleaseLimit`, and whose SABnzbd category field is `musicCategory` | the commands of `fixtures/apps/sonarr/` with `/api/v1` on Lidarr | `lscr.io/linuxserver/lidarr@sha256:3f8b3852b29be71c5cc3d070350d9993931323c96d0fadfbc64235794b3fc1af` (Lidarr 3.1.6.5079), 2026-12-06 |
| `fixtures/import/sabnzbd/sabnzbd.ini` | The `sabnzbd.ini` of a SABnzbd that was set up by hand: both keys (`api_key` and `nzb_key`), a web login, three news servers (one over TLS with 30 connections, one with a comma, a quote of each kind and a `#` in its password and `optional`, `retention` and `notes` set, one turned off with a quota), six categories (`*`, `tv`, `movies` with script `None`, `audio` with a script and a priority, `anime hd` with no folder, `software` with a folder outside the complete folder and priority `-2`), the folders, `bandwidth_max`, `download_free`, `permissions`, `no_dupes`, history retention, an RSS feed, two schedules and a notification enabled. Three passwords are `!!!encoded!!!` (the web login, the second server, the third server, whose password has a non-ASCII letter) | `scripts/import-fixtures/make-sabnzbd.sh fixtures/import/sabnzbd/sabnzbd.ini`: starts `sabnzbdplus -f <dir>/sabnzbd.ini -s 127.0.0.1:18091 -b 0 --disable-file-log --console` on a throwaway folder (`/tmp/fusenet-sab-fixture`, which is why the folders in the file are there), sets everything through its own `mode=set_config` API and `config/scheduling/addSchedule`, stops it with `mode=shutdown`, then writes the three passwords the way an older SABnzbd did, with SABnzbd's own `sabnzbd.config.encode_password` (4.5.4 writes passwords in the clear and still reads this form) | SABnzbd 4.5.4 (Ubuntu `sabnzbdplus`), Python 3.14 (system `/usr/bin/python3`), 2026-12-06 |
| `fixtures/import/prowlarr/prowlarr_backup_v3.1.0.5799_2026.12.06_21.25.36.zip` | The backup zip (`INFO`, `config.xml`, `prowlarr.db`) of a Prowlarr with the API key `abcdef0123456789abcdef0123456789`, five indexers (ids 1, 3, 4, 5 and 6, id 2 was deleted): three Newznab (`Fake Geek` with limits, a priority, a tag and `&extended=1`; `Fake Other` turned off, on `/nzbapi`, with hourly limits and a timeout; the `NZBgeek` preset), an `NzbIndex` and a `Torznab`; four applications: a real Sonarr (full sync) and a real Radarr (add only) it tested on saving, and a Lidarr and a Mylar with sync off | `cargo build -p fusenet-testserver --example serve-indexer && scripts/import-fixtures/make-prowlarr.sh fixtures/import/prowlarr`: starts two `serve-indexer` examples (the Newznab indexers) and a Torznab stub, the three containers below on the host network, adds the indexers and applications through `POST /api/v1/indexer` and `/api/v1/applications`, has Prowlarr make a backup with `POST /api/v1/command {"name":"Backup"}`, and downloads it from `GET /backup/manual/<name>` with the API key; the containers are removed | `lscr.io/linuxserver/prowlarr@sha256:5411875d60114c4cedeb0a681b531da790b22e1901d7b15563a742dccea6e628` (Prowlarr 3.1.0.5799), `lscr.io/linuxserver/sonarr@sha256:8f4571cb63ab8f187723a0aa23c9346f5d12b85352e864267e1885ccbafca535` (4.0.20.3014), `lscr.io/linuxserver/radarr@sha256:77dff080a4596fc5d13ed3af0753aa34747d7b600b8d7b831b6f5bb9e1cbeb9b` (7.0.3.10918), 2026-12-06 |
| `fixtures/import/configobj/cases/` | 27 small `sabnzbd.ini` files, each with what `configobj` reads from it in a `.json` beside it, or `{"__error__": true}` where it refuses the file: nesting, quoting, lists, triple quotes, a BOM, CRLF, Unicode, an empty file, a file with no final newline, and 15 refusals (a duplicate key, a duplicate section, a section too deep, brackets that differ, a line with no `=`, an unclosed quote, a list with an empty member, a line that is not UTF-8) | the `.ini` files are by hand; `/usr/bin/python3 -I scripts/import-fixtures/configobj-oracle.py write` makes each `.json` with `configobj.ConfigObj(infile=path, default_encoding="utf-8", encoding="utf-8", interpolation=False)`, the call SABnzbd makes; `check` reruns it and says what differs | `configobj` 5.0.9 (Ubuntu `python3-configobj`), 2026-12-06 |
| `fixtures/import/configobj/random.jsonl` | 3,200 one-to-six-line files made from pieces that the expressions of `configobj` trip over (`'`, `"`, `'''`, `#`, `,`, `=`, `[`, `]`, a tab, a `\r`, an accented letter), one `{"ini": ..., "expected": ...}` per line, 1,276 of which `configobj` reads and 1,924 of which it refuses | `/usr/bin/python3 -I scripts/import-fixtures/configobj-oracle.py write`, seed 20261206; the file never changes by itself, and `check` says if it would | `configobj` 5.0.9 (Ubuntu `python3-configobj`), 2026-12-06 |
| `fixtures/tmdb/search/` | A search of TMDB: two movies of one title in two years, one with a title of its own language, and one with no date (`"release_date": ""`) | `python3 -I fixtures/scripts/tmdb/make.py` | Python 3.14; written by hand after TMDB's API reference (`search-movie`), 2026-12-21, of movies that do not exist: TMDB answers only with a person's own key |
| `fixtures/tmdb/movie/` | A movie with `release_dates` of three countries: a premiere, limited, theatrical, digital, physical and TV releases, out of order | `python3 -I fixtures/scripts/tmdb/make.py` | The same (`movie-details` with `append_to_response=release_dates`) |
| `fixtures/tv/search-the-office/` | The 10 hits of a search for `the office`: a score, a show with `network` (NBC, BBC Two, CBS) or `webChannel` (Prime Video), the same title for five different shows, and two shows with no `thetvdb` id | `curl -sS 'https://api.tvmaze.com/search/shows?q=the+office' -o fixtures/tv/search-the-office/search.json`, as `fixtures/scripts/tv/capture.sh` runs it | curl 8.18.0; TVmaze API, no key, 2026-12-09 UTC |
| `fixtures/tv/search-no-hits/` | A search that finds nothing: `[]` | `curl -sS 'https://api.tvmaze.com/search/shows?q=zzqqxxvv' -o fixtures/tv/search-no-hits/search.json`, as `fixtures/scripts/tv/capture.sh` runs it | curl 8.18.0; TVmaze API, no key, 2026-12-09 UTC |
| `fixtures/tv/show-the-office/` | An ended show on a network (NBC), 202 episodes in 9 seasons, all with an `airstamp` at `+00:00`, `thetvdb` and `imdb` ids; the largest case | `curl -sS 'https://api.tvmaze.com/shows/526?embed=episodes' -o fixtures/tv/show-the-office/show.json`, as `fixtures/scripts/tv/capture.sh` runs it | curl 8.18.0; TVmaze API, no key, 2026-12-09 UTC |
| `fixtures/tv/show-sherlock/` | An ended show (BBC One) of 12 episodes in 4 seasons. `embed=episodes` leaves out the specials | `curl -sS 'https://api.tvmaze.com/shows/335?embed=episodes' -o fixtures/tv/show-sherlock/show.json`, as `fixtures/scripts/tv/capture.sh` runs it | curl 8.18.0; TVmaze API, no key, 2026-12-09 UTC |
| `fixtures/tv/show-sherlock-specials/` | The 18 episodes of Sherlock with its specials: 6 have `"number": null` (a `significant_special` and five `insignificant_special`) and a season. A bare array, not a show, read by `read_episodes` as `fusenet serve` reads it, and the answer the fake TVmaze of `fusenet-testserver` is held to | `curl -sS 'https://api.tvmaze.com/shows/335/episodes?specials=1' -o fixtures/tv/show-sherlock-specials/episodes.json`, as `fixtures/scripts/tv/capture.sh` runs it | curl 8.18.0; TVmaze API, no key, 2026-12-09 UTC |
| `fixtures/tv/show-severance/` | A running show on a web channel (`network` null, `webChannel` Apple TV), 19 episodes in 2 seasons | `curl -sS 'https://api.tvmaze.com/shows/44933?embed=episodes' -o fixtures/tv/show-severance/show.json`, as `fixtures/scripts/tv/capture.sh` runs it | curl 8.18.0; TVmaze API, no key, 2026-12-09 UTC |
| `fixtures/tv/show-the-last-of-us/` | A running show on a network with a country and a time zone (HBO), 16 episodes in 2 seasons, an apostrophe in an episode name | `curl -sS 'https://api.tvmaze.com/shows/46562?embed=episodes' -o fixtures/tv/show-the-last-of-us/show.json`, as `fixtures/scripts/tv/capture.sh` runs it | curl 8.18.0; TVmaze API, no key, 2026-12-09 UTC |
| `fixtures/tv/show-chez-dean/` | A show whose `status` is `To Be Determined`, with a network and no `thetvdb` or `imdb` id (`externals` has only nulls), and an episode with `airdate` `""` and `airstamp` null (S01E20) | `curl -sS 'https://api.tvmaze.com/shows/96273?embed=episodes' -o fixtures/tv/show-chez-dean/show.json`, as `fixtures/scripts/tv/capture.sh` runs it | curl 8.18.0; TVmaze API, no key, 2026-12-09 UTC |
| `fixtures/tv/show-in-development/` | A show that is `In Development`: `premiered` null, no `thetvdb` id, and `_embedded.episodes` empty | `curl -sS 'https://api.tvmaze.com/shows/66058?embed=episodes' -o fixtures/tv/show-in-development/show.json`, as `fixtures/scripts/tv/capture.sh` runs it | curl 8.18.0; TVmaze API, no key, 2026-12-09 UTC |
| `fixtures/tv/show-the-daily-show/` | A show whose `type` is `Talk Show`, on four days a week: one that is matched by its air date | `curl -sS 'https://api.tvmaze.com/shows/66198' -o fixtures/tv/show-the-daily-show/show.json`, as `fixtures/scripts/tv/capture.sh` runs it | curl 8.18.0; TVmaze API, no key, 2026-12-21 UTC |
| `fixtures/tv/show-jeopardy/` | A show of another type (`Game Show`) with five days in `schedule.days` | `curl -sS 'https://api.tvmaze.com/shows/2193' -o fixtures/tv/show-jeopardy/show.json`, as `fixtures/scripts/tv/capture.sh` runs it | curl 8.18.0; TVmaze API, no key, 2026-12-21 UTC |
| `fixtures/tv/show-frieren/` | An anime: `Anime` among the `genres`, 28 episodes in season 1 and 10 in season 2, so that season 2 begins at the absolute number 29 | `curl -sS 'https://api.tvmaze.com/shows/69956?embed=episodes' -o fixtures/tv/show-frieren/show.json`, as `fixtures/scripts/tv/capture.sh` runs it | curl 8.18.0; TVmaze API, no key, 2026-12-21 UTC |
| `fixtures/tv/show-one-piece/` | An anime with four genres, whose seasons are years on TVmaze (without its episodes, which are a megabyte) | `curl -sS 'https://api.tvmaze.com/shows/1505' -o fixtures/tv/show-one-piece/show.json`, as `fixtures/scripts/tv/capture.sh` runs it | curl 8.18.0; TVmaze API, no key, 2026-12-21 UTC |
| `fixtures/tv/titles-frieren/` | The other titles of `Frieren: Beyond Journey's End`: the Japanese title in Latin letters, one in Cyrillic and a German one | `curl -sS 'https://api.tvmaze.com/shows/69956/akas' -o fixtures/tv/titles-frieren/akas.json`, as `fixtures/scripts/tv/capture.sh` runs it | curl 8.18.0; TVmaze API, no key, 2026-12-21 UTC |
| `fixtures/tv/titles-game-of-thrones/` | 18 other titles: `GoT` with `country` null, which is the show's own country, and scripts from Greek to Arabic | `curl -sS 'https://api.tvmaze.com/shows/82/akas' -o fixtures/tv/titles-game-of-thrones/akas.json`, as `fixtures/scripts/tv/capture.sh` runs it | curl 8.18.0; TVmaze API, no key, 2026-12-21 UTC |
| `fixtures/tv/titles-overlord/` | Titles of the seasons among those of the show: `Overlord II - (S2)` | `curl -sS 'https://api.tvmaze.com/shows/4270/akas' -o fixtures/tv/titles-overlord/akas.json`, as `fixtures/scripts/tv/capture.sh` runs it | curl 8.18.0; TVmaze API, no key, 2026-12-21 UTC |
| `fixtures/tv/show-not-found/` | What TVmaze answers for a show that does not exist: HTTP 404 and `{"name":"Not Found","message":"","code":0,"status":404}` | `curl -sS 'https://api.tvmaze.com/shows/99999999?embed=episodes' -o fixtures/tv/show-not-found/show.json`, as `fixtures/scripts/tv/capture.sh` runs it, which expects the 404 | curl 8.18.0; TVmaze API, no key, 2026-12-09 UTC |

The NZB fixtures are text written by hand. A throwaway script assembled the ones that hold raw
bytes (`latin1-subject`, `gzip-magic`, `utf8-bom`, `empty-file`) or repeat content
(`realistic-multi-file` ids, `deeply-nested-unknown-elements`, the 300-byte id in
`invalid-message-ids`). The script is not checked in and nothing is generated at test time.

## TV fixtures

`fixtures/tv/` is what `fusenet-tv` reads, captured from TVmaze's API by `fixtures/scripts/tv/capture.sh`, so that the reader
is held to real answers and not to what its author thought they look like. The shows are live data: these are the
answers of 2026-12-09, and of 2026-12-21 for the daily shows and the anime, and the tests hold their exact numbers. The data is TVmaze's, under
[CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/): attribution to [TVmaze](https://www.tvmaze.com/api),
shared under the same licence. Nothing in it has been changed.

## Import fixtures

`fixtures/import/` is what `fusenet import sabnzbd` and `fusenet import prowlarr` read, made by the programs themselves
(`scripts/import-fixtures/`), so that the importers are held to real files and not to what their author thought a
file looks like.

- Every key, password and address in them is a test value: `0123456789abcdef0123456789abcdef` and
  `fedcba9876543210fedcba9876543210` are SABnzbd's two keys, `abcdef0123456789abcdef0123456789` is Prowlarr's, and the
  passwords are `hunter2`, `ui pass#1` and the like. The tests and the `serve-import` journey search every output of the
  importers and the server's log for each of them.
- The fake indexers of the Prowlarr backup listened on free ports, so the addresses in its database differ from one run of
  `make-prowlarr.sh` to the next. The tests read an address from the backup's own database and never name one.
- The Prowlarr backup has no tool-made Cardigann indexer, because Prowlarr tests an indexer before it keeps it and the
  definitions reach the internet. The tests change a copy of its database where they need one (`UPDATE Indexers SET
  Implementation = 'Cardigann'`), which says so in the test.
- SABnzbd is GPL-2.0-or-later and Prowlarr is GPL-3.0. The files are recorded program output used as test data, the way
  `fixtures/sabnzbd-api/` is. They are outside every crate and outside the Docker image, so no binary or image of fusenet
  contains them.

## App fixtures

`fixtures/apps/` holds the `system-status`, `downloadclient-schema` and `indexer-schema` JSON that a real Sonarr, Radarr
and Lidarr answered (the rows above give the image and the commands). Those programs are GPL-3.0. The files are recorded
program output used as test data: field names, defaults and status strings that `fusenet serve` must match. They are
outside every crate and outside the Docker image, so no binary or image of fusenet contains them.

## RAR fixtures

`rar7` is `~/.local/opt/rar-7.23/rar`, `rar6` is `~/.local/opt/rar-6.24/rar` (RAR 7 removed `-ma4`,
so RAR4 archives come from 6.24) and `unrar7` is `~/.local/opt/rar-7.23/unrar`. All three were
downloaded from rarlab.com on 2026-12-01.

`python3 -I fixtures/scripts/rar/make-fixtures.py <repo root>` regenerates everything: it writes
the content files below into a scratch directory, runs each `rar` command from the table there
(`<case>` is the case directory), then records `expected.sha256` by extracting with `unrar7` and
hashing the results. `--only <case> ...` makes some cases. The archive bytes are not reproducible
for encrypted archives and service headers (rar stamps random salts and times), so the output is
checked in. The content is deterministic, and the unencrypted file archives regenerate to the same
bytes:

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
| `words.txt`, `words2.txt` | 300000 and 120000 bytes of lower-case words from a made-up vocabulary; about 3 to 1 |
| `x86.bin` | 200000 bytes of imitation x86 code: opcode-like bytes with `E8` calls and `E9` jumps to 40 function addresses |
| `audio16.bin`, `audio24.bin`, `audio8.bin` | 150000, 100000 and 80000 bytes of interleaved integer PCM (stereo 16-bit, stereo 24-bit, mono 8-bit) |
| `bitmap.bin` | 150000 bytes of 24-bit pixel rows, 160 pixels wide |
| `zeros-3m.bin`, `pattern.bin` | 3000000 zero bytes; 2000000 bytes of `abcdefghij` repeated |
| `random-100k.bin` | 100000 bytes of a SHA-256 counter stream, which rar cannot compress |
| `tiny-1.bin`, `tiny-100.txt`, `tiny-2k.txt` | 1 byte, and 100 and 2000 bytes of the repeated line |
| `far-256m.bin` | made only for `rar5-dict-256m`: a 3000-byte marker, 130 MiB of zeros, the marker again and 500 bytes |
| `huge.bin` | made only for `rar5-dict-4608m-version1`: a 3000-byte marker, 4500 MiB of zeros, the marker and 500 bytes; the run needs 4.4 GiB of scratch disk and about a minute |

Archives with a password use `secret`, except `rar5-encrypted-unicode-password`, which uses
`pässwörd☃`. Both are test values.

`expected.sha256` lists `SHA-256  path` for every regular file `unrar7` extracts. The tests compare
the bytes this crate extracts with it, so the oracle is `unrar`, not this crate. Cases with no
`expected.sha256` are the ones that never extract.

The `traversal` cases patch a file name in a copy of a `directories` archive: `rar` refuses to
store `..` names. The new name has the same length as `tree/top.txt` (RAR4 stores it as
`tree\top.txt`), so only the name bytes and the header CRC change. The `damaged` cases copy a
healthy multi-volume archive and cut, flip or drop one volume. Both kinds are made by
`make-fixtures.py` from the checked-in sources, with no `rar` run. The compressed `damaged` cases
copy a healthy compressed archive and flip one bit in its data, tables or first block header.

The `crafted` cases are not made by compressing anything. `craft5.py` writes a RAR 5.0 stream
symbol by symbol (literals, matches, repeats, filter declarations, tables spelled out in
full), and `corpus.py` says which symbols each case holds. They exist because `rar` never writes
some of what the format allows: the ARM filter, a block of tables written with every run-length
escape, repeat distances carried from one solid entry to the next, version 1 entries with 80
distance slots. The archives carry no checksum, so `expected.sha256` is simply what `unrar7` makes
of them: `unrar` is the oracle for these as for the rest. `rar5-dict-4608m-version1` is the one
case here whose full extraction is too large for the default test run.

Facts about `unrar` 7.23 that these cases and the decoder's rules rest on, each measured with
hand-written streams: it decodes with a window of at least 256 KiB whatever dictionary the header
declares; it accepts a filter over any range shorter than that window, down to zero bytes; it
reads 80 distance slots for every algorithm version 1 entry and 64 for version 0, and refuses
version 2 and up as an unknown method; and `rar` writes the `tables present` flag on every block,
which is why the crafted blocks all carry tables (`unrar` decodes a block that omits them only
when it is short).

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
| Itanium filter | not possible | rar 6.24 documents `-mc` modules A, C, D, E and T; `-mci+` is accepted and ignored, and Itanium-like data never gets the filter. fusenet does not decode this filter: a stream that uses it is unsupported |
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

## End-to-end fixtures

`fixtures/e2e/<case>/` holds one directory per end-to-end post-processing scenario (verify and repair with PAR2, extract RAR, rename obfuscated files). A case holds exactly the files a poster would upload: archive volumes and PAR2 files, or plain payload and PAR2 files. This is the one fixture directory that is not named after a crate. A name that starts with `dodN` serves definition-of-done scenario N. A case can also hold these side files:

| File | Content |
|---|---|
| `expected.sha256` | `sha256sum` format, sorted by path. It lists the final result files under their original names, also in the obfuscated cases. For a plain case these are the payload files. For a RAR case these are the files `unrar7` extracts, so `nested-archive` lists `inner.rar` and `top.txt`, and `inner.rar` is not unpacked further |
| `password.txt` | The password `fusenet-test-pw` and one newline, in the two `dod5` cases. Strip the newline before use |
| `mapping.txt` | One `<hex name> <original name>` line per renamed file, sorted by hex name, in the two `dod3` cases |

`python3 -I fixtures/scripts/e2e/make-fixtures.py <repo root>` regenerates every case, or only some with `--only <case> ...`. The script writes the content below into a scratch directory and runs the commands from the Rule table at the top of this file there. `rar7`, `rar6` and `unrar7` are the tools of the RAR section, `par2` is the tool of the PAR2 section, and `<volumes>` is every volume that the `rar` command before it wrote, in volume order. The script then builds the case directory in the scratch directory and checks it. Only after that does it replace `fixtures/e2e/<case>/`. The check works on a copy with the original names (it undoes the obfuscation with `mapping.txt`) and fails unless both of these hold:

- `par2 v -q` exits with 0, and each PAR2 file named `+N` holds N recovery blocks.
- `unrar7 x` extracts exactly the files and hashes that `expected.sha256` lists.

When the script makes a RAR case, `expected.sha256` records what `unrar7` extracted, and the script asserts that this equals the content it wrote. `--verify [case ...]` runs the check on the checked-in cases and prints every file with its size, slice count and recovery block count. `--rows` prints the Rule table rows of these cases.

The PAR2 bytes are deterministic for fixed inputs, and the script pins the modification times of the content, so most cases regenerate byte for byte (a full rerun gave byte-identical volumes and PAR2 files for every case except the next three). The two `dod5` sets do not, because rar adds random salts, and `nested-archive` does not, because `outer.rar` stores the time rar made `inner.rar`. A regenerated `dod5` set has new volumes and new PAR2 files, with the same sizes. `dod3-obfuscated-rar` is a renamed copy of the checked-in `dod4-stored-multivolume`, so regenerate it after that case. A full run does.

The content is deterministic. `alpha.bin`, `beta.bin`, `movie.bin`, `sub/extra.bin` and `secret-payload.bin` are SHA-256 counter streams, `gamma.txt`, `readme.txt`, `deep.txt` and `top.txt` are the repeated line of text of the RAR section cut to length, and `story.txt` and `notes.txt` are word salad from `prose()` in `fixtures/scripts/rar/make-fixtures.py`, which the script loads.

| File | Content | Cases |
|---|---|---|
| `alpha.bin` | 150000 bytes labelled `alpha` | `dod2-repair`, `dod3-obfuscated` |
| `beta.bin` | 70000 bytes labelled `beta` | `dod2-repair`, `dod3-obfuscated` |
| `gamma.txt` | 30000 bytes of text | `dod2-repair`, `dod3-obfuscated` |
| `movie.bin` | 200000 bytes labelled `movie` | `dod4-stored-multivolume`, `dod3-obfuscated-rar` |
| `readme.txt` | 4000 bytes of text | `dod4-stored-multivolume`, `dod3-obfuscated-rar`, both `dod5` cases |
| `sub/extra.bin` | 20000 bytes labelled `extra` | `dod4-stored-multivolume`, `dod3-obfuscated-rar` |
| `secret-payload.bin` | 100000 bytes labelled `secret` | both `dod5` cases |
| `story.txt` | 287086 bytes: `prose(40000, "story")`, 40000 words | both `dod9` cases |
| `notes.txt` | 107588 bytes: `prose(15000, "notes")`, 15000 words | both `dod9` cases |
| `deep.txt` | 300 bytes of text, inside `inner.rar` | `nested-archive` |
| `top.txt` | 200 bytes of text | `nested-archive` |

Every PAR2 set uses 8000-byte slices and par2's default volume layout (no `-n`), which gives volumes of 1, 2, 4 and 8 blocks. A volume file `<base>.vol<first>+<count>.par2` holds `<count>` recovery blocks, with the exponents `<first>` up. The index file holds no recovery blocks.

| PAR2 set | Files, with their recovery blocks |
|---|---|
| 15 blocks: `dod2-repair` and `dod3-obfuscated` (`<base>` is `post`), `dod4-stored-multivolume` and `dod3-obfuscated-rar` (`<base>` is `archive`) | `<base>.par2` (index), `<base>.vol00+1.par2` (1 block, exponent 0), `<base>.vol01+2.par2` (2 blocks, exponents 1 and 2), `<base>.vol03+4.par2` (4 blocks, exponents 3 to 6), `<base>.vol07+8.par2` (8 blocks, exponents 7 to 14) |
| 7 blocks: both `dod5` cases and both `dod9` cases | `archive.par2` (index), `archive.vol0+1.par2` (1 block, exponent 0), `archive.vol1+2.par2` (2 blocks, exponents 1 and 2), `archive.vol3+4.par2` (4 blocks, exponents 3 to 6) |

| Case | Protected files, as bytes (slices of 8000) |
|---|---|
| `dod2-repair`, `dod3-obfuscated` (32 slices) | `alpha.bin` 150000 (19), `beta.bin` 70000 (9), `gamma.txt` 30000 (4) |
| `dod4-stored-multivolume`, `dod3-obfuscated-rar` (30 slices) | `archive.part1.rar` 61440 (8), `archive.part2.rar` 61440 (8), `archive.part3.rar` 61440 (8), `archive.part4.rar` 40390 (6) |
| `dod5-password-headers` (14 slices) | `archive.part1.rar` 61440 (8), `archive.part2.rar` 43678 (6) |
| `dod5-password-data` (14 slices) | `archive.part1.rar` 61440 (8), `archive.part2.rar` 43168 (6) |
| `dod9-rar5-compressed` (16 slices) | `archive.part01.rar` 49152 (7), `archive.part02.rar` 49152 (7), `archive.part03.rar` 13544 (2) |
| `dod9-rar4-solid` (16 slices) | `archive.part01.rar` 49152 (7), `archive.part02.rar` 49152 (7), `archive.part03.rar` 10874 (2) |

The damage scenarios of `dod2-repair`. A post of these files cut into 10000-byte articles has 15 articles of `alpha.bin`, 7 of `beta.bin` and 3 of `gamma.txt`, and an article that is missing damages every 8000-byte slice it overlaps. A missing article is a gap of zero bytes in the assembled file. `postprocess::tests::damage` in `crates/fusenet/src/postprocess/tests/` asserts every number here.

| Scenario | Missing articles | Slices lost | Outcome |
|---|---|---|---|
| Repairable | `alpha.bin` 3, `beta.bin` 2 | 4: slices 2 and 3 of `alpha.bin`, 1 and 2 of `beta.bin` | repaired from the 15 blocks on offer |
| Needs a volume | the same, with only `post.par2` and `post.vol00+1.par2` downloaded | 4, with 1 block at hand | fetch `post.vol03+4.par2`, the cheapest volume that adds the 3 missing blocks |
| Needs two volumes | `alpha.bin` 3 and 4, `beta.bin` 2, `gamma.txt` 1, same download | 7, with 1 block at hand | fetch `post.vol01+2.par2` and `post.vol03+4.par2`, which add exactly the 6 missing blocks |
| Unrepairable | all 15 articles of `alpha.bin` | 19 | fails with 19 blocks needed and 15 on offer |

The unrepairable scenario serves definition-of-done item 6, so there is no `dod6` directory.

`nested-archive` has no PAR2 files. Its `outer.rar` is 676 bytes and holds `inner.rar` (366 bytes) and `top.txt` (200 bytes).

What the tools did, as observed:

- The `k` of `-v60k` is 1024, so `-v60k` makes volumes of 61440 bytes and `-v48k` makes volumes of 49152 bytes.
- rar 7.23 names RAR5 volumes `archive.partN.rar`, and rar 6.24 uses the same names for RAR4 unless `-vn` asks for `.rar`, `.r00`, and so on. Both writers apparently choose the number of digits from the uncompressed size, before they compress. The `dod9` input (`story.txt` and `notes.txt`, 394674 bytes) gives `part1` and `part2` with `-v60k`, but `part01` to `part03` with `-v48k` and `-v40k`, and `part01` to `part04` with `-v30k`.
- At `-m3` the `dod9` input compresses 3.5 to 1 as RAR5 (111848 bytes in three volumes) and 3.6 to 1 as solid RAR4 (109178 bytes).
- In the solid RAR4 archive `unrar7 l` lists `notes.txt` before `story.txt`, though the command line gives `story.txt` first. In the RAR5 archive `story.txt` starts volume 1.
- `unrar7 l -p-` on `dod5-password-headers/archive.part1.rar` reports `Incorrect password`, `RAR 5, encrypted headers` and 0 files. The same command on `dod5-password-data/archive.part1.rar` lists `secret-payload.bin`, marked as encrypted.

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

## Web server TLS fixtures

`fixtures/web/tls/` holds the certificates `fusenet serve` is given for its built-in HTTPS (`tls_cert_file`
and `tls_key_file` under `[web]`) in the tests of `fusenet-server` and `fusenet-cli`, and that the same
tests trust as a root. They are test material: every key is public on purpose, and nothing outside the
test suite should ever trust the CA. The CA is not the one of `fixtures/nntp/tls/`.

| File | Content |
|---|---|
| `ca.pem` | Self-signed test CA (`CN = fusenet web test CA`), EC P-256, `CA:TRUE, pathlen:0`, valid 2024-01-01 to 2124-01-01 |
| `server.pem` | Server certificate signed by that CA, `CN = localhost`, SAN `DNS:localhost, DNS:fusenet.test, IP:127.0.0.1, IP:::1`, EKU `serverAuth`, same validity window |
| `server.key` | Its private key, PKCS#8 (`BEGIN PRIVATE KEY`), EC P-256 with a named curve |
| `server-sec1.key` | The same key in SEC1 form (`BEGIN EC PRIVATE KEY`), the form `certbot --key-type ecdsa` writes |
| `fullchain.pem` | `server.pem` followed by `ca.pem`, the shape of a `fullchain.pem` from an ACME client |
| `other.key` | An unrelated EC P-256 key in PKCS#8, which belongs to no certificate here, for the test of a key that does not match |

The CA key is not kept: `sh fixtures/scripts/web/make-tls.sh <repo root>` makes everything again with a
fresh CA and fresh keys, so regenerating means replacing all six files. It runs the `openssl` commands of
`fixtures/scripts/nntp/make-tls.sh` with the CA name and the subject alternative names above, then:

```sh
openssl ec -in fixtures/web/tls/server.key -out fixtures/web/tls/server-sec1.key
cat fixtures/web/tls/server.pem fixtures/web/tls/ca.pem > fixtures/web/tls/fullchain.pem
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:prime256v1 -pkeyopt ec_param_enc:named_curve -out fixtures/web/tls/other.key
```

Made with OpenSSL 3.5.5 on Linux. The window starts in 2024 so a CI clock that is behind the generating
machine's still accepts the files.

## Library media information

| Case | What it exercises | Command in the case directory | Tool |
|---|---|---|---|
| `web/media-info` | One black video frame tagged PQ, a silent French audio track and one English subtitle | `printf '1\n00:00:00,000 --> 00:00:00,200\nFixture\n' > /tmp/fixture.srt` then `ffmpeg -hide_banner -loglevel error -threads 1 -f lavfi -i color=black:s=320x180:r=5:d=0.2 -f lavfi -i anullsrc=r=48000:cl=stereo:d=0.2 -i /tmp/fixture.srt -map 0:v -map 1:a -map 2:s -c:v libx264 -threads:v 1 -pix_fmt yuv420p -color_trc smpte2084 -color_primaries bt2020 -colorspace bt2020nc -c:a aac -metadata:s:a:0 language=fra -c:s srt -metadata:s:s:0 language=eng -f matroska pipe:1 >sample.mkv` | Debian FFmpeg 5.1.9-0+deb12u1 |
