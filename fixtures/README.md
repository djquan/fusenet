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
| `fixtures/yenc/all-byte-values/` | Every byte value ascending then descending (512 bytes), line length 64 | `y.post('all.bin', input, 64)` then framing, see below | node `yencode` 1.2.4 |
| `fixtures/yenc/leading-dots/` | 2560 bytes of `0x04`, which encode to `.`, so every line starts with one. yencode escapes a leading dot as `=n`, so framing has nothing to double | `y.post('dots.bin', input)` then framing | node `yencode` 1.2.4 |
| `fixtures/yenc/multipart-3-parts/` | A 2 MiB file in parts of 700000, 700000 and 697152 bytes; `=ypart` ranges, `pcrc32`, and a whole-file `crc32` on the last part. The input is not checked in; the test regenerates it | `y.multi_post('multipart.bin', 2097152, 3)` then `enc.encode(chunk)` per part, then framing | node `yencode` 1.2.4 |
| `fixtures/yenc/name-spaces-non-ascii/` | A name with a leading and trailing space, interior spaces, `=`, a second ` name=`, and UTF-8 text (`é`, `★`) | `y.post(' my résumé = final ★ name=x.bin ', input)` then framing | node `yencode` 1.2.4 |
| `fixtures/yenc/single-part-small/` | One article, 5000 pseudo-random bytes, `crc32` in `=yend` | `y.post('small.bin', input)` then framing | node `yencode` 1.2.4 |

The NZB fixtures are text written by hand. A throwaway script assembled the ones that hold raw
bytes (`latin1-subject`, `gzip-magic`, `utf8-bom`, `empty-file`) or repeat content
(`realistic-multi-file` ids, `deeply-nested-unknown-elements`, the 300-byte id in
`invalid-message-ids`). The script is not checked in and nothing is generated at test time.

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
