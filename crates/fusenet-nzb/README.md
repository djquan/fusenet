# fusenet-nzb

Parses NZB files into an owned model. It does no IO: it takes bytes and returns values. Real NZBs are sloppy, so the parser tolerates what the NZB spec says clients must tolerate, and reports every item it drops or repairs as a `Warning` instead of failing.

## Entry points

| Item | Role |
| --- | --- |
| `parse(&[u8]) -> Result<Nzb, ParseError>` | The parser |
| `Nzb` | `meta` (title, passwords, category, tags), `files`, `warnings` |
| `NzbFile` | One posted file: subject, poster, groups, `segments` sorted by number, `gaps`, `name_guess`, `kind` |
| `Segments`, `Segment`, `MessageId`, `SegmentNumber` | A file's articles, each with its validated message-id and 1-based number. The ids of a file are one text, so a segment costs its id and 16 bytes |
| `FileKind`, `classify` | A guess from the file name: payload, PAR2 index or PAR2 volume |
| `split_filename_password` | Splits `Name{{password}}.nzb` into the name and the password |

## Example

```rust
fn main() -> Result<(), fusenet_nzb::ParseError> {
    let xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<nzb xmlns="http://www.newzbin.com/DTD/2003/nzb">
  <file poster="me@example.com" date="1700000000" subject="&quot;hello.txt&quot; yEnc (1/1)">
    <groups><group>alt.binaries.test</group></groups>
    <segments><segment bytes="1000" number="1">abc123@news.example.com</segment></segments>
  </file>
</nzb>"#;
    let nzb = fusenet_nzb::parse(xml)?;
    let file = &nzb.files[0];
    assert_eq!(file.name_guess.as_deref(), Some("hello.txt"));
    let ids: Vec<&str> = file.segments.iter().map(|segment| segment.message_id.as_str()).collect();
    assert_eq!(ids, ["abc123@news.example.com"]);
    assert!(nzb.warnings.is_empty());
    Ok(())
}
```

This example runs as a doctest (`cargo test -p fusenet-nzb --doc`). `fusenet inspect` in [`fusenet-cli`](../fusenet-cli/README.md) prints what the parser finds in a file.

## Tests

- `tests/memory.rs` reads the peak memory of a process that parses 300,000 segments: each takes its message-id and at most 32 bytes.
- `tests/fixtures.rs` parses every case in [`fixtures/nzb/`](../../fixtures/nzb/) and checks the exact model and warnings. `fixtures/README.md` says what each case exercises.
- The `nzb_parse` fuzz target ([`fuzz/README.md`](../../fuzz/README.md)) parses arbitrary bytes.

## Safety

- Memory use is proportional to the input length.
- A DTD can neither define nor expand entities, so an entity bomb is an XML error (`fixtures/nzb/doctype-entity-bomb/`).
- Gzip input is refused with `ParseError::Gzip` rather than read as XML.
- A message-id is checked against RFC 3977's length and character rules (`MessageId::parse`). A segment's `bytes` is at most `MAX_SEGMENT_BYTES` (32 MiB). A `(1/yy)` total that would imply more gaps than the document could describe is ignored.
- `name_guess` comes from the subject and is untrusted: it can contain path separators. Check it before you use it as a path.
