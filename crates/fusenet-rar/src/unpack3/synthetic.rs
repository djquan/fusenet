//! Behaviour of the decoder on streams written symbol by symbol, including ones rar never
//! produces. The expected bytes come from the writer, which tracks them independently of the
//! decoder.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::io::{self, Read};

use super::builder::{Definition, Stream};
use super::programs;
use super::*;

type Decoded = (Result<(), RarError>, Vec<u8>);

fn decode(decoder: &mut Unpack3, packed: &[u8], size: u64, solid: bool) -> Decoded {
    let mut out = Vec::new();
    let result = decoder.unpack(&mut &packed[..], size, solid, &mut out);
    (result, out)
}

fn decode_one(packed: &[u8], size: u64) -> Result<Vec<u8>, RarError> {
    let (result, out) = decode(&mut Unpack3::new(1 << 20), packed, size, false);
    result.map(|()| out)
}

/// Like [`decode_one`], but a decoder that never returns fails the test instead of hanging it.
fn decode_one_promptly(packed: &[u8], size: u64) -> Result<Vec<u8>, RarError> {
    let (done, finished) = std::sync::mpsc::channel();
    let packed = packed.to_vec();
    std::thread::spawn(move || {
        let _ = done.send(decode_one(&packed, size));
    });
    finished
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("the decoder must come back")
}

/// A decoder with the smallest window, so that wrapping and its limits are cheap to reach.
fn small() -> Unpack3 {
    Unpack3::new(64 << 10)
}

fn corrupt(reason: CorruptReason) -> impl Fn(&RarError) -> bool {
    move |e| matches!(e, RarError::Corrupt { reason: r, .. } if *r == reason)
}

/// A reproducible byte pattern that is neither constant nor periodic.
fn noise(seed: u32, n: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x >> 8) as u8
        })
        .collect()
}

#[test]
fn literals_decode_to_themselves() {
    let mut s = Stream::new();
    s.table();
    s.literals(b"hello, world");
    s.end_of_block(false, true);
    let (packed, expected) = s.finish();
    assert_eq!(
        decode_one(&packed, expected.len() as u64).unwrap(),
        expected
    );
}

#[test]
fn every_kind_of_match_copies_from_the_window() {
    let mut s = Stream::new();
    s.table();
    s.literals(&noise(1, 400));
    s.matched(300, 40); // long form, 9-bit distance slot
    s.short(7); // two bytes from seven back
    s.short(256);
    s.matched(1, 20); // overlapping: a run of one byte
    s.matched(2, 33); // overlapping with period two
    s.repeat_last();
    s.old_distance(2, 9);
    s.old_distance(0, 257);
    s.matched(100, 3);
    s.old_distance(3, 2);
    s.literals(&noise(2, 5));
    s.end_of_block(false, true);
    let (packed, expected) = s.finish();
    assert_eq!(
        decode_one(&packed, expected.len() as u64).unwrap(),
        expected
    );
}

#[test]
fn long_distances_add_to_the_match_length() {
    // Distances from 0x2000 gain a byte of length and from 0x40000 another, so the writer
    // codes the length less that.
    let mut s = Stream::new();
    s.table();
    s.literals(&noise(3, 0x4_1000));
    s.matched(0x2000, 50);
    s.matched(0x1FFF, 50);
    s.matched(0x4_0000, 50);
    s.matched(0x3_FFFF, 50);
    s.matched(0x4_0FFF, 258);
    s.end_of_block(false, true);
    let (packed, expected) = s.finish();
    let mut decoder = Unpack3::new(1 << 20);
    let (result, out) = decode(&mut decoder, &packed, expected.len() as u64, false);
    result.unwrap();
    assert_eq!(out, expected);
}

#[test]
fn output_longer_than_the_window_is_decoded_and_written_in_order() {
    // 700,000 bytes through a 256 KiB window: the ring wraps twice and the output is
    // written in several pieces.
    let mut s = Stream::new();
    s.table();
    for round in 0..140u32 {
        s.literals(&noise(round, 5000));
        s.matched(
            1 + (round as usize * 977) % 4000,
            3 + (round as usize * 31) % 250,
        );
        s.matched(4999, 258);
        if round % 20 == 19 {
            s.end_of_block(true, true);
            s.table();
        }
    }
    s.end_of_block(false, true);
    let (packed, expected) = s.finish();
    assert!(expected.len() > 700_000);
    let (result, out) = decode(&mut small(), &packed, expected.len() as u64, false);
    result.unwrap();
    assert!(out == expected, "output differs");
}

#[test]
fn the_farthest_distance_is_the_window_and_one_more_is_corrupt() {
    for (distance, ok) in [(262_144usize, true), (262_145, false)] {
        let mut s = Stream::new();
        s.table();
        s.literals(&noise(4, 262_300));
        s.matched(distance, 10);
        s.end_of_block(false, true);
        let (packed, expected) = s.finish();
        let (result, out) = decode(&mut small(), &packed, expected.len() as u64, false);
        if ok {
            result.unwrap();
            assert!(out == expected, "output differs");
        } else {
            assert!(
                result.is_err_and(|e| corrupt(CorruptReason::Rar4Distance)(&e)),
                "a distance past the window must be refused"
            );
        }
    }
}

#[test]
fn a_distance_before_the_start_of_the_entry_is_corrupt() {
    let mut s = Stream::new();
    s.table();
    s.literals(b"abc");
    s.matched(4, 5);
    let (packed, _) = s.finish();
    let err = decode_one(&packed, 8).unwrap_err();
    assert!(corrupt(CorruptReason::Rar4Distance)(&err), "{err:?}");

    // Distance 0 cannot be written by the writer; an old-distance symbol before any match
    // refers to the zeroed cache.
    let mut s = Stream::new();
    s.table();
    s.literals(b"abc");
    s.bits().put(259, 9);
    s.bits().put(0, 5);
    let (packed, _) = s.finish();
    let err = decode_one(&packed, 5).unwrap_err();
    assert!(corrupt(CorruptReason::Rar4Distance)(&err), "{err:?}");
}

#[test]
fn a_match_that_overruns_the_declared_size_is_cut() {
    let mut s = Stream::new();
    s.table();
    s.literal(b'a');
    s.matched(1, 100);
    let (packed, _) = s.finish();
    assert_eq!(decode_one(&packed, 11).unwrap(), vec![b'a'; 11]);
    assert_eq!(decode_one(&packed, 101).unwrap(), vec![b'a'; 101]);
}

#[test]
fn a_stream_that_runs_out_while_every_symbol_does_nothing_is_truncated() {
    // The only code is a one-bit 0 for symbol 258, which with no previous match is a no-op, and
    // bits past the end read as zeros. A decoder that does not look at the end of the data
    // for such a symbol never stops.
    let mut lengths = vec![0u8; TABLE_SIZE];
    lengths[258] = 1;
    let mut s = Stream::new();
    table_with(&mut s, &lengths);
    s.bits().put(0, 8);
    let (packed, _) = s.finish();
    let err = decode_one_promptly(&packed, 5).unwrap_err();
    assert!(matches!(err, RarError::Truncated { .. }), "{err:?}");
}

/// The input the fuzzer reported as a hang, in the target's format: one parameter byte, the
/// first entry's size, the packed bytes split in half into two entries, the second solid.
#[test]
fn the_input_that_hung_the_fuzzer_ends_in_an_error() {
    let input = programs::bytes(concat!(
        "09204e000010d5554cfd8c10b7c057805325c0f80194396fe4769e9e7300000000",
        "00000000000000000000000000000000000000000000000000000000a00900000000",
        "000000ba59c3bcd1feaf1cfd47290000000000000000000000000000ed963367d1a7",
        "56bd249b776fc7ec05e3f602f1fb017982",
    ));
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rest = &input[5..];
        let (first, second) = rest.split_at(rest.len() / 2);
        let mut decoder = Unpack3::new(64 << 10 << 1);
        let a = decode(&mut decoder, first, 0x4E20, false).0;
        let b = decode(&mut decoder, &second[3..], 0x1_0000, true).0;
        let _ = done.send((a.is_err(), b.is_err()));
    });
    let outcome = finished
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("the decoder must come back from this input");
    assert!(outcome.0 || outcome.1);
}

/// Symbol 256 and a 0 bit end the entry, whichever way the bit after says the next entry starts.
/// unrar 6.24 and 7.23 stop the file there, so an entry that declares more is cut short.
#[test]
fn an_lz_end_marker_before_the_declared_size_is_an_early_end() {
    for table_after_entry in [false, true] {
        let mut s = Stream::new();
        s.table();
        s.literals(b"short");
        s.end_of_block(false, table_after_entry);
        if table_after_entry {
            s.table();
        }
        s.literals(b", and more that is never read");
        s.end_of_block(false, true);
        let (packed, expected) = s.finish();
        let err = decode_one(&packed, expected.len() as u64).unwrap_err();
        assert!(corrupt(CorruptReason::Rar4EarlyEnd)(&err), "{err:?}");
        assert_eq!(decode_one(&packed, 5).unwrap(), b"short");
    }
    // Symbol 256 and a 1 bit only start a new table.
    let mut s = Stream::new();
    s.table();
    s.literals(b"short");
    s.end_of_block(true, true);
    s.table();
    s.literals(b", and more in the next block");
    s.end_of_block(false, true);
    let (packed, expected) = s.finish();
    assert_eq!(
        decode_one(&packed, expected.len() as u64).unwrap(),
        expected
    );
}

#[test]
fn repeating_with_no_previous_match_does_nothing() {
    let mut s = Stream::new();
    s.table();
    s.literal(b'x');
    s.bits().put(258, 9);
    s.literal(b'y');
    let (packed, _) = s.finish();
    assert_eq!(decode_one(&packed, 2).unwrap(), b"xy");
}

// ---- tables

/// A table header whose code lengths are exactly `lengths` (404 of them), written with a
/// precode of sixteen four-bit codes.
fn table_with(s: &mut Stream, lengths: &[u8]) {
    let w = s.bits();
    w.put(0, 2);
    for _ in 0..16 {
        w.put(4, 4);
    }
    for _ in 0..4 {
        w.put(0, 4);
    }
    for &length in lengths {
        w.put(u64::from(length), 4);
    }
}

#[test]
fn over_subscribed_code_lengths_are_corrupt() {
    let mut lengths = vec![0u8; TABLE_SIZE];
    lengths[..299].fill(8); // 299 codes of 8 bits do not fit in 256
    let mut s = Stream::new();
    table_with(&mut s, &lengths);
    s.literal(b'a');
    let (packed, _) = s.finish();
    let err = decode_one(&packed, 1).unwrap_err();
    assert!(corrupt(CorruptReason::Rar4HuffmanTable)(&err), "{err:?}");
}

#[test]
fn an_empty_main_table_fails_on_the_first_symbol() {
    let mut s = Stream::new();
    table_with(&mut s, &[0u8; TABLE_SIZE]);
    s.bits().put(0, 16);
    let (packed, _) = s.finish();
    let err = decode_one(&packed, 1).unwrap_err();
    assert!(corrupt(CorruptReason::Rar4PrefixCode)(&err), "{err:?}");
}

#[test]
fn a_code_with_one_symbol_decodes_it() {
    // An incomplete code: one literal with a one-bit code and nothing else.
    let mut lengths = vec![0u8; TABLE_SIZE];
    lengths[usize::from(b'z')] = 1;
    let mut s = Stream::new();
    table_with(&mut s, &lengths);
    s.bits().put(0, 8);
    let (packed, _) = s.finish();
    assert_eq!(decode_one(&packed, 8).unwrap(), vec![b'z'; 8]);
    // The pattern that no code uses is refused, not guessed.
    let mut s = Stream::new();
    table_with(&mut s, &lengths);
    s.bits().put(0b0100_0000, 8);
    let (packed, _) = s.finish();
    let err = decode_one(&packed, 8).unwrap_err();
    assert!(corrupt(CorruptReason::Rar4PrefixCode)(&err), "{err:?}");
}

#[test]
fn a_repeat_code_with_nothing_to_repeat_is_corrupt() {
    // Precode: symbol 16 has the one-bit code 0; symbols 0 and 1 share the codes under 1.
    let mut s = Stream::new();
    let w = s.bits();
    w.put(0, 2);
    for symbol in 0..20 {
        let length = match symbol {
            0 | 1 => 2,
            16 => 1,
            _ => 0,
        };
        w.put(length, 4);
    }
    w.put(0, 1); // symbol 16
    w.put(0, 3);
    let (packed, _) = s.finish();
    let err = decode_one(&packed, 1).unwrap_err();
    assert!(corrupt(CorruptReason::Rar4HuffmanTable)(&err), "{err:?}");
}

#[test]
fn a_table_can_keep_the_lengths_of_the_one_before() {
    let mut s = Stream::new();
    s.table();
    s.literals(b"one ");
    s.end_of_block(true, true);
    s.table_keeping();
    s.literals(b"two");
    s.matched(5, 4);
    s.end_of_block(false, true);
    let (packed, expected) = s.finish();
    assert_eq!(
        decode_one(&packed, expected.len() as u64).unwrap(),
        expected
    );
}

// ---- entries and solid runs

#[test]
fn a_solid_entry_continues_the_window_distances_and_tables() {
    let mut s = Stream::new();
    s.table();
    s.literals(&noise(5, 200));
    s.matched(150, 30);
    // No header follows: the next entry goes on with this entry's tables.
    s.end_of_block(false, false);
    let first = s.next_entry();
    let first_expected = s.history.clone();
    s.literals(b"second entry: ");
    s.old_distance(0, 12); // the distance of the match before, from the earlier entry
    s.repeat_last();
    s.matched(210, 20); // reaches into the first entry
    s.end_of_block(false, true);
    let (second, expected) = s.finish();

    let mut decoder = Unpack3::new(1 << 20);
    let (result, out) = decode(&mut decoder, &first, first_expected.len() as u64, false);
    result.unwrap();
    assert_eq!(out, first_expected);
    let (result, out) = decode(&mut decoder, &second, expected.len() as u64, true);
    result.unwrap();
    assert_eq!(out, expected);
}

#[test]
fn an_empty_block_before_the_end_marker_leaves_the_next_entry_without_a_header() {
    // rar ends an entry whose data stops at a block boundary with `end of block, table follows`,
    // a table, and the end marker. The next entry continues with that table and no header.
    let mut s = Stream::new();
    s.table();
    s.literals(&noise(29, 120));
    s.end_of_block(true, true);
    s.table_keeping();
    s.end_of_block(false, false);
    let first = s.next_entry();
    let first_expected = s.history.clone();
    s.literals(b"no header here");
    s.matched(100, 30);
    s.end_of_block(false, true);
    let (second, expected) = s.finish();

    let mut decoder = Unpack3::new(1 << 20);
    let (r, out) = decode(&mut decoder, &first, first_expected.len() as u64, false);
    r.unwrap();
    assert_eq!(out, first_expected);
    let (r, out) = decode(&mut decoder, &second, expected.len() as u64, true);
    r.unwrap();
    assert_eq!(out, expected);
    assert_eq!(decoder.stats().trailing_blocks, 1);
}

#[test]
fn a_trailing_ppmd_block_teaches_the_model_both_markers() {
    let text: Vec<u8> = b"jackdaws love my big sphinx of quartz. "
        .iter()
        .copied()
        .cycle()
        .take(3000)
        .collect();
    let mut s = Stream::new();
    s.ppmd_block(Some(6), None);
    s.ppmd_bytes(&text);
    s.ppmd_end(0); // another block header follows the data
    s.ppmd_block(None, None);
    s.ppmd_end(2);
    let first = s.next_entry();
    let first_expected = s.history.clone();
    s.ppmd_block(None, None);
    s.ppmd_bytes(&text);
    s.ppmd_end(2);
    let (second, expected) = s.finish();

    let mut decoder = Unpack3::new(1 << 20);
    let (r, out) = decode(&mut decoder, &first, first_expected.len() as u64, false);
    r.unwrap();
    assert_eq!(out, first_expected);
    let (r, out) = decode(&mut decoder, &second, expected.len() as u64, true);
    r.unwrap();
    assert_eq!(out, expected);
    assert_eq!(decoder.stats().trailing_blocks, 1);
}

/// An entry whose last block ends with `end of block, table follows` and whose next header
/// fails: it is missing (the next entry holds it), cut off part way, or whole but
/// over-subscribed. The failure is past the entry's data and is not an error, but the header
/// must leave nothing behind: the next solid entry keeps the lengths of the last whole table.
#[test]
fn a_trailing_table_header_that_fails_leaves_the_last_whole_table() {
    let mut over_subscribed = vec![0u8; TABLE_SIZE];
    over_subscribed[..MAIN_SYMBOLS].fill(8);
    let mut failures = Vec::new();
    for name in ["missing", "cut off", "over-subscribed"] {
        let mut s = Stream::new();
        s.table();
        s.literals(b"first entry");
        s.end_of_block(true, true);
        s.bits().align();
        match name {
            "missing" => {}
            "cut off" => {
                let w = s.bits();
                w.put(0b01, 2); // LZ, keep the old lengths
                for _ in 0..16 {
                    w.put(4, 4);
                }
                for _ in 0..4 {
                    w.put(0, 4);
                }
                for _ in 0..usize::from(b'a') {
                    w.put(0, 4);
                }
                w.put(15, 4); // 'a' goes from nine bits to eight; the data ends here
            }
            _ => table_with(&mut s, &over_subscribed),
        }
        let first = s.next_entry();
        s.table_keeping();
        s.literals(b"the second entry deltas its table from the first");
        s.end_of_block(false, true);
        let (second, expected) = s.finish();

        let mut decoder = Unpack3::new(1 << 20);
        let (r, out) = decode(&mut decoder, &first, 11, false);
        r.unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert_eq!(out, b"first entry", "{name}");
        match decode(&mut decoder, &second, expected.len() as u64, true) {
            (Ok(()), out) if out == expected => {}
            (Ok(()), out) => failures.push(format!("{name}: {:?}", String::from_utf8_lossy(&out))),
            (Err(e), _) => failures.push(format!("{name}: {e:?}")),
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// The PPMd form of the same: the header after `escape, 0` fails once it has read the escape
/// byte, either at a model order that does not exist or in its range coder, which the data cuts
/// off. The next solid entry continues the model and the escape byte the last whole block left.
#[test]
fn a_trailing_ppmd_header_that_fails_leaves_the_model_and_escape_byte() {
    let text: Vec<u8> = b"jackdaws love my big sphinx of quartz. "
        .iter()
        .copied()
        .cycle()
        .take(2000)
        .collect();
    // Seven flag bits: a fresh model (0x20) of the order below plus one, and an escape byte
    // (0x40), then the memory byte and the escape byte 'e', which the text is full of.
    let headers: [(&str, u64, usize); 2] = [("order 1", 0x60, 4), ("range cut off", 0x65, 2)];
    let mut failures = Vec::new();
    for (name, flags, range_bytes) in headers {
        let mut s = Stream::new();
        s.ppmd_block(Some(6), None);
        s.ppmd_bytes(&text);
        s.ppmd_end(0);
        let w = s.bits();
        w.align();
        w.put(1, 1);
        w.put(flags, 7);
        w.put(0, 8);
        w.put(u64::from(b'e'), 8);
        for _ in 0..range_bytes {
            w.put(0x11, 8);
        }
        let first = s.next_entry();
        let first_expected = s.history.clone();
        s.ppmd_block(None, None);
        s.ppmd_bytes(&text);
        s.ppmd_end(2);
        let (second, expected) = s.finish();

        let mut decoder = Unpack3::new(1 << 20);
        let (r, out) = decode(&mut decoder, &first, first_expected.len() as u64, false);
        r.unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert!(out == first_expected, "{name}");
        match decode(&mut decoder, &second, expected.len() as u64, true) {
            (Ok(()), out) if out == expected => {}
            (Ok(()), out) => failures.push(format!(
                "{name}: {} bytes, {} differ",
                out.len(),
                out.iter().zip(&expected).filter(|(a, b)| a != b).count()
            )),
            (Err(e), _) => failures.push(format!("{name}: {e:?}")),
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn a_solid_entry_that_starts_with_a_header_reads_it() {
    let mut s = Stream::new();
    s.table();
    s.literals(&noise(6, 100));
    s.end_of_block(false, true);
    let first = s.next_entry();
    let first_expected = s.history.clone();
    s.table();
    s.matched(60, 40);
    s.end_of_block(false, true);
    let (second, expected) = s.finish();
    let mut decoder = Unpack3::new(1 << 20);
    let (r, out) = decode(&mut decoder, &first, first_expected.len() as u64, false);
    r.unwrap();
    assert_eq!(out, first_expected);
    let (r, out) = decode(&mut decoder, &second, expected.len() as u64, true);
    r.unwrap();
    assert_eq!(out, expected);
}

#[test]
fn a_non_solid_entry_forgets_the_window() {
    let mut s = Stream::new();
    s.table();
    s.literals(b"abcdef");
    s.end_of_block(false, true);
    let (first, _) = s.finish();
    let mut s = Stream::new();
    s.table();
    s.literals(b"ab");
    s.matched(2, 4);
    let (second, expected) = s.finish();
    let mut decoder = Unpack3::new(1 << 20);
    decode(&mut decoder, &first, 6, false).0.unwrap();
    // Not solid: the window starts empty, so distance 2 is valid after two bytes only.
    let (result, out) = decode(&mut decoder, &second, 6, false);
    result.unwrap();
    assert_eq!(out, expected);
    // The six bytes of the first entry are out of reach for a match that reaches back five.
    let mut s = Stream::new();
    s.table();
    s.literals(b"ab");
    s.matched(5, 4);
    let (third, _) = s.finish();
    let (result, _) = decode(&mut decoder, &third, 6, false);
    assert!(result.is_err_and(|e| corrupt(CorruptReason::Rar4Distance)(&e)));
}

#[test]
fn after_a_failed_entry_a_solid_entry_is_refused_and_a_fresh_one_is_not() {
    let mut decoder = Unpack3::new(1 << 20);
    let (result, _) = decode(&mut decoder, &[0xFF; 4], 10, false);
    assert!(result.is_err());
    let mut s = Stream::new();
    s.table();
    s.literals(b"ok");
    let (good, expected) = s.finish();
    let (result, out) = decode(&mut decoder, &good, 2, true);
    assert!(result.is_err_and(|e| corrupt(CorruptReason::Rar4SolidState)(&e)));
    assert!(out.is_empty());
    let (result, out) = decode(&mut decoder, &good, 2, false);
    result.unwrap();
    assert_eq!(out, expected);
}

#[test]
fn an_empty_entry_reads_nothing_and_changes_nothing() {
    let mut s = Stream::new();
    s.table();
    s.literals(b"abc");
    s.end_of_block(false, false);
    let first = s.next_entry();
    s.matched(3, 3);
    let (second, expected) = s.finish();
    let mut decoder = Unpack3::new(1 << 20);
    decode(&mut decoder, &first, 3, false).0.unwrap();
    let (result, out) = decode(&mut decoder, &[0xFF], 0, true);
    result.unwrap();
    assert!(out.is_empty());
    let (result, out) = decode(&mut decoder, &second, 3, true);
    result.unwrap();
    assert_eq!(out, &expected[..3]);
}

#[test]
fn a_stream_that_ends_early_is_truncated_and_none_of_its_prefixes_panic() {
    let mut s = Stream::new();
    s.table();
    s.literals(&noise(7, 300));
    s.matched(40, 100);
    s.short(3);
    s.old_distance(1, 7);
    s.matched(299, 258);
    s.end_of_block(false, true);
    let (packed, expected) = s.finish();
    let size = expected.len() as u64;
    let mut whole = 0;
    for cut in 0..=packed.len() {
        match decode_one(&packed[..cut], size) {
            Ok(out) => {
                assert_eq!(out, expected, "cut at {cut}");
                whole += 1;
            }
            Err(RarError::Truncated { .. } | RarError::Corrupt { .. }) => {}
            Err(other) => panic!("cut at {cut}: {other:?}"),
        }
    }
    // Only the end marker's bits can be cut away; the data itself is needed whole.
    assert!((1..=3).contains(&whole), "{whole}");
}

#[test]
fn every_single_bit_flip_of_a_stream_decodes_or_fails_cleanly() {
    let mut s = Stream::new();
    s.table();
    s.literals(&noise(8, 60));
    s.matched(30, 60);
    s.old_distance(0, 20);
    s.end_of_block(false, true);
    let (packed, expected) = s.finish();
    let size = expected.len() as u64;
    let mut differing = 0;
    for byte in 0..packed.len() {
        for bit in 0..8 {
            let mut flipped = packed.clone();
            flipped[byte] ^= 1 << bit;
            match decode_one(&flipped, size) {
                Ok(out) => {
                    assert_eq!(out.len() as u64, size);
                    differing += usize::from(out != expected);
                }
                Err(RarError::Truncated { .. } | RarError::Corrupt { .. }) => differing += 1,
                Err(other) => panic!("byte {byte} bit {bit}: {other:?}"),
            }
        }
    }
    assert!(differing > packed.len() * 4, "{differing}");
}

#[test]
fn feeding_the_stream_a_byte_at_a_time_changes_nothing() {
    struct OneAtATime<'a>(&'a [u8]);
    impl Read for OneAtATime<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(1).min(self.0.len());
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }
    let mut s = Stream::new();
    s.table();
    for round in 0..40u32 {
        s.literals(&noise(round, 2000));
        s.matched(1999, 100);
    }
    s.end_of_block(false, true);
    let (packed, expected) = s.finish();
    let mut out = Vec::new();
    Unpack3::new(1 << 20)
        .unpack(
            &mut OneAtATime(&packed),
            expected.len() as u64,
            false,
            &mut out,
        )
        .unwrap();
    assert!(out == expected);
}

#[test]
fn a_reader_that_fails_surfaces_the_io_error() {
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("disk"))
        }
    }
    let err = Unpack3::new(1 << 20)
        .unpack(&mut Broken, 5, false, &mut Vec::new())
        .unwrap_err();
    assert!(matches!(err, RarError::Io(_)), "{err:?}");
}

#[test]
fn a_writer_that_fails_surfaces_the_io_error() {
    struct Full;
    impl io::Write for Full {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("full"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut s = Stream::new();
    s.table();
    s.literals(b"abc");
    let (packed, _) = s.finish();
    let err = Unpack3::new(1 << 20)
        .unpack(&mut &packed[..], 3, false, &mut Full)
        .unwrap_err();
    assert!(matches!(err, RarError::Io(_)), "{err:?}");
}

#[test]
fn only_the_versions_rar_29_writes_are_decoded() {
    for version in [29, 36] {
        assert!(check_version(version).is_ok());
    }
    for version in [0, 15, 20, 26, 28] {
        assert!(
            matches!(
                check_version(version),
                Err(RarError::UnsupportedArchive {
                    reason: Unsupported::LegacyMethod
                })
            ),
            "{version}"
        );
    }
    for version in [30, 35, 37, 50, 255] {
        assert!(
            matches!(
                check_version(version),
                Err(RarError::UnsupportedArchive {
                    reason: Unsupported::Rar4Version(v)
                }) if v == version
            ),
            "{version}"
        );
    }
}

// ---- filters

fn delta_def<'a>(code: Option<&'a [u8]>, start: u32, length: u32, channels: u32) -> Definition<'a> {
    Definition {
        program: None,
        bytecode: code,
        start,
        length: Some(length),
        registers: vec![(0, channels)],
        ..Definition::default()
    }
}

/// Undoes delta coding the plain way: each channel is its own byte stream.
fn delta_undo(coded: &[u8], channels: usize) -> Vec<u8> {
    let mut out = vec![0u8; coded.len()];
    let mut next = 0;
    for channel in 0..channels {
        let mut last = 0u8;
        let mut at = channel;
        while at < coded.len() {
            last = last.wrapping_sub(coded[next]);
            next += 1;
            out[at] = last;
            at += channels;
        }
    }
    out
}

#[test]
fn a_delta_filter_runs_on_its_block_and_leaves_the_rest() {
    let delta = programs::bytes(programs::DELTA);
    for channels in [1usize, 3, 4] {
        let coded = noise(9, 100);
        let mut s = Stream::new();
        s.table();
        s.literals(b"before");
        s.filter(&delta_def(Some(&delta), 0, 100, channels as u32));
        s.literals(&coded);
        s.literals(b"after");
        s.end_of_block(false, true);
        let (packed, window) = s.finish();
        assert_eq!(window.len(), 111);
        let mut expected = b"before".to_vec();
        expected.extend(delta_undo(&coded, channels));
        expected.extend(b"after");
        assert_eq!(
            decode_one(&packed, 111).unwrap(),
            expected,
            "{channels} channels"
        );
    }
}

#[test]
fn a_block_may_start_later_and_the_258_flag_adds_to_the_start() {
    let delta = programs::bytes(programs::DELTA);
    let coded = noise(10, 50);
    for (start, plus_258) in [(7u32, false), (3, true)] {
        let gap = if plus_258 { 261 } else { 7 };
        let mut s = Stream::new();
        s.table();
        let mut definition = delta_def(Some(&delta), start, 50, 1);
        definition.plus_258 = plus_258;
        s.filter(&definition);
        let plain = noise(11, gap);
        s.literals(&plain);
        s.literals(&coded);
        s.literals(b"!");
        s.end_of_block(false, true);
        let (packed, window) = s.finish();
        let mut expected = plain;
        expected.extend(delta_undo(&coded, 1));
        expected.push(b'!');
        assert_eq!(window.len(), expected.len());
        assert_eq!(
            decode_one(&packed, expected.len() as u64).unwrap(),
            expected
        );
    }
}

#[test]
fn the_e8_filter_makes_calls_relative_again() {
    let e8 = programs::bytes(programs::E8);
    // The block starts at entry offset 10. The call at block offset 1 has operand 0x10 and
    // becomes 0x10 - (10 + 1 + 1); the E9 beside it is left alone by the E8-only program.
    let block = [
        0x90, 0xE8, 0x10, 0, 0, 0, 0xE9, 0x10, 0, 0, 0, 0x90, 0x90, 0x90,
    ];
    let mut want = block;
    want[2] = 0x10 - 12;
    let mut s = Stream::new();
    s.table();
    s.literals(&[0x55; 10]);
    let def = Definition {
        start: 0,
        length: Some(block.len() as u32),
        bytecode: Some(&e8),
        ..Definition::default()
    };
    s.filter(&def);
    s.literals(&block);
    s.end_of_block(false, true);
    let (packed, _) = s.finish();
    let mut expected = vec![0x55; 10];
    expected.extend(want);
    assert_eq!(
        decode_one(&packed, expected.len() as u64).unwrap(),
        expected
    );
}

#[test]
fn the_e8e9_filter_also_converts_jumps() {
    let program = programs::bytes(programs::E8E9);
    let block = [0xE9, 0x10, 0, 0, 0, 0x90, 0xE8, 0x20, 0, 0, 0, 0x90];
    let mut s = Stream::new();
    s.table();
    s.filter(&Definition {
        start: 0,
        length: Some(block.len() as u32),
        bytecode: Some(&program),
        ..Definition::default()
    });
    s.literals(&block);
    let (packed, _) = s.finish();
    // The jump is at position 1 (operand 0x10 - 1) and the call at position 7 (0x20 - 7).
    let want = [0xE9, 0x0F, 0, 0, 0, 0x90, 0xE8, 0x19, 0, 0, 0, 0x90];
    assert_eq!(decode_one(&packed, 12).unwrap(), want);
}

#[test]
fn the_rgb_and_audio_filters_take_their_parameters_from_registers() {
    let rgb = programs::bytes(programs::RGB);
    // One row of three pixels (10, 5, 1), (20, 5, 2), (30, 5, 3); the stride is the whole block.
    let coded = [251, 246, 246, 251, 0, 0, 4, 255, 255];
    let mut s = Stream::new();
    s.table();
    s.filter(&Definition {
        start: 0,
        length: Some(9),
        bytecode: Some(&rgb),
        registers: vec![(0, 9)],
        ..Definition::default()
    });
    s.literals(&coded);
    let (packed, _) = s.finish();
    assert_eq!(
        decode_one(&packed, 9).unwrap(),
        [10, 5, 1, 20, 5, 2, 30, 5, 3]
    );

    // Audio with no change anywhere stays silent in both channels.
    let audio = programs::bytes(programs::AUDIO);
    let mut s = Stream::new();
    s.table();
    s.filter(&Definition {
        start: 0,
        length: Some(70),
        bytecode: Some(&audio),
        registers: vec![(0, 2)],
        ..Definition::default()
    });
    s.literals(&[0; 70]);
    let (packed, _) = s.finish();
    assert_eq!(decode_one(&packed, 70).unwrap(), vec![0; 70]);
}

#[test]
fn a_program_is_reused_without_its_code_and_blocks_run_in_turn() {
    let delta = programs::bytes(programs::DELTA);
    let (a, b) = (noise(12, 40), noise(13, 40));
    let mut s = Stream::new();
    s.table();
    s.filter(&delta_def(Some(&delta), 0, 40, 1));
    s.literals(&a);
    // The second use names no program (the last one) and no length (the last one's).
    s.filter(&Definition {
        start: 0,
        registers: vec![(0, 2)],
        ..Definition::default()
    });
    s.literals(&b);
    s.end_of_block(false, true);
    let (packed, _) = s.finish();
    let mut expected = delta_undo(&a, 1);
    expected.extend(delta_undo(&b, 2));
    assert_eq!(decode_one(&packed, 80).unwrap(), expected);
}

#[test]
fn two_filters_on_one_block_run_one_after_the_other() {
    let delta = programs::bytes(programs::DELTA);
    let coded = noise(14, 64);
    let mut s = Stream::new();
    s.table();
    s.filter(&delta_def(Some(&delta), 0, 64, 1));
    s.filter(&delta_def(None, 0, 64, 2));
    s.literals(&coded);
    s.end_of_block(false, true);
    let (packed, _) = s.finish();
    let expected = delta_undo(&delta_undo(&coded, 1), 2);
    assert_eq!(decode_one(&packed, 64).unwrap(), expected);
}

#[test]
fn a_block_that_straddles_the_end_of_the_window_is_filtered_whole() {
    // The window is 256 KiB. Decode 250,000 plain bytes, then a 100,000-byte block that wraps.
    let delta = programs::bytes(programs::DELTA);
    let plain = noise(15, 250_000);
    let coded = noise(16, 100_000);
    let mut s = Stream::new();
    s.table();
    s.literals(&plain);
    // A block can be at most 0x3C000 bytes; use two that meet at the wrap.
    s.filter(&delta_def(Some(&delta), 0, 100_000, 1));
    s.literals(&coded);
    s.literals(b"tail");
    s.end_of_block(false, true);
    let (packed, _) = s.finish();
    let mut expected = plain;
    expected.extend(delta_undo(&coded, 1));
    expected.extend(b"tail");
    let (result, out) = decode(&mut small(), &packed, expected.len() as u64, false);
    result.unwrap();
    assert!(out == expected, "output differs");
}

#[test]
fn programs_survive_into_the_next_solid_entry_but_pending_blocks_do_not() {
    let delta = programs::bytes(programs::DELTA);
    let (a, b) = (noise(17, 30), noise(18, 30));
    let mut s = Stream::new();
    s.table();
    s.filter(&delta_def(Some(&delta), 0, 30, 1));
    s.literals(&a);
    s.end_of_block(false, false);
    let first = s.next_entry();
    s.filter(&Definition {
        start: 0,
        length: Some(30),
        registers: vec![(0, 1)],
        ..Definition::default()
    });
    s.literals(&b);
    s.end_of_block(false, true);
    let (second, _) = s.finish();
    let mut decoder = Unpack3::new(1 << 20);
    let (r, out) = decode(&mut decoder, &first, 30, false);
    r.unwrap();
    assert_eq!(out, delta_undo(&a, 1));
    let (r, out) = decode(&mut decoder, &second, 30, true);
    r.unwrap();
    assert_eq!(out, delta_undo(&b, 1));
}

fn filter_error(definition: &Definition<'_>, data: usize, size: u64) -> RarError {
    let mut s = Stream::new();
    s.table();
    s.filter(definition);
    s.literals(&noise(19, data));
    let (packed, _) = s.finish();
    decode_one(&packed, size).unwrap_err()
}

#[test]
fn an_unknown_program_is_unsupported_and_a_damaged_one_is_corrupt() {
    // Not one of the five: the leading XOR byte is right, the fingerprint is not.
    let unknown = [1 ^ 2 ^ 3, 1, 2, 3];
    let err = filter_error(
        &Definition {
            start: 0,
            length: Some(8),
            bytecode: Some(&unknown),
            ..Definition::default()
        },
        8,
        8,
    );
    assert!(
        matches!(
            err,
            RarError::UnsupportedArchive {
                reason: Unsupported::Rar4Filter
            }
        ),
        "{err:?}"
    );
    let damaged = [9, 1, 2, 3];
    let err = filter_error(
        &Definition {
            start: 0,
            length: Some(8),
            bytecode: Some(&damaged),
            ..Definition::default()
        },
        8,
        8,
    );
    assert!(corrupt(CorruptReason::Rar4Filter)(&err), "{err:?}");
}

/// No archive or traceable source confirms the Itanium filter's program, so a stream whose
/// program has that filter's fingerprint is unsupported.
#[test]
fn the_dropped_itanium_fingerprint_is_unsupported() {
    // Not the Itanium program, whose bytecode fusenet never had: 120 bytes solved so that the
    // leading XOR byte is right and the length and CRC-32 match the fingerprint fusenet dropped.
    let program = programs::bytes(concat!(
        "9c7573656e65743a20666f726765642c206e6f7420746865204974616e69756d",
        "2070726f6772616d2e20667573656e65743a20666f726765642c206e6f742074",
        "6865204974616e69756d2070726f6772616d2e20667573656e65743a20666f72",
        "6765642c206e6f7420746865204974616e69756dc588fb72",
    ));
    let fingerprint = (program.len() as u64) << 32 | u64::from(crc32fast::hash(&program));
    assert_eq!(fingerprint, 0x78_3769_893F);
    let err = filter_error(
        &Definition {
            start: 0,
            length: Some(64),
            bytecode: Some(&program),
            ..Definition::default()
        },
        64,
        64,
    );
    assert!(
        matches!(
            err,
            RarError::UnsupportedArchive {
                reason: Unsupported::Rar4Filter
            }
        ),
        "{err:?}"
    );
}

#[test]
fn malformed_definitions_are_corrupt() {
    let delta = programs::bytes(programs::DELTA);
    let ok = || delta_def(Some(&delta), 0, 16, 1);
    let cases: Vec<(&str, Definition<'_>)> = vec![
        (
            "zero length",
            Definition {
                length: Some(0),
                ..ok()
            },
        ),
        (
            "block larger than the VM's memory",
            Definition {
                length: Some(0x3C001),
                ..ok()
            },
        ),
        (
            "program number past the next new one",
            Definition {
                program: Some(5),
                ..ok()
            },
        ),
        (
            "R4 disagrees with the length",
            Definition {
                registers: vec![(0, 1), (4, 17)],
                ..ok()
            },
        ),
        (
            "too much global data",
            Definition {
                global: Some(vec![0; 0x1FC1]),
                ..ok()
            },
        ),
        (
            "empty bytecode",
            Definition {
                bytecode: Some(&[]),
                ..ok()
            },
        ),
    ];
    for (what, definition) in cases {
        let err = filter_error(&definition, 16, 16);
        assert!(corrupt(CorruptReason::Rar4Filter)(&err), "{what}: {err:?}");
    }
}

#[test]
fn a_definition_cut_short_is_corrupt() {
    let delta = programs::bytes(programs::DELTA);
    let mut bytes = delta_def(Some(&delta), 0, 16, 1).encode();
    // Shorten the declared code by five bytes and drop them: the bytecode runs out.
    assert_eq!(bytes[0] & 7, 6);
    bytes[1] -= 5;
    bytes.truncate(bytes.len() - 5);
    let mut s = Stream::new();
    s.table();
    s.bits().put(257, 9);
    for b in bytes {
        s.bits().put(u64::from(b), 8);
    }
    s.literals(&noise(20, 16));
    let (packed, _) = s.finish();
    let err = decode_one(&packed, 16).unwrap_err();
    assert!(corrupt(CorruptReason::Rar4Filter)(&err), "{err:?}");
}

#[test]
fn a_delta_filter_with_no_channels_is_corrupt() {
    let delta = programs::bytes(programs::DELTA);
    let err = filter_error(&delta_def(Some(&delta), 0, 16, 0), 16, 16);
    assert!(corrupt(CorruptReason::Rar4Filter)(&err), "{err:?}");
}

#[test]
fn overlapping_blocks_are_corrupt_but_adjacent_ones_are_not() {
    let delta = programs::bytes(programs::DELTA);
    for (second_start, ok) in [(20u32, true), (19, false)] {
        let mut s = Stream::new();
        s.table();
        s.filter(&delta_def(Some(&delta), 0, 20, 1));
        s.filter(&delta_def(None, second_start, 20, 1));
        s.literals(&noise(21, 40));
        let (packed, _) = s.finish();
        let result = decode_one(&packed, 40);
        if ok {
            result.unwrap();
        } else {
            assert!(corrupt(CorruptReason::Rar4Filter)(&result.unwrap_err()));
        }
    }
}

#[test]
fn a_block_that_runs_past_the_end_of_the_entry_is_corrupt() {
    let delta = programs::bytes(programs::DELTA);
    let err = filter_error(&delta_def(Some(&delta), 0, 40, 1), 40, 30);
    assert!(corrupt(CorruptReason::Rar4Filter)(&err), "{err:?}");
    // A block that starts after the end never matters.
    let delta2 = delta_def(Some(&delta), 100, 40, 1);
    let mut s = Stream::new();
    s.table();
    s.filter(&delta2);
    s.literals(&noise(22, 30));
    let (packed, expected) = s.finish();
    assert_eq!(decode_one(&packed, 30).unwrap(), expected);
}

// ---- PPMd

fn ppmd_round_trip(order: u32, escape: Option<u8>, data: &[u8]) {
    let mut s = Stream::new();
    s.ppmd_block(Some(order), escape);
    s.ppmd_bytes(data);
    s.ppmd_end(2);
    let (packed, expected) = s.finish();
    assert_eq!(expected, data);
    let out = decode_one(&packed, data.len() as u64).unwrap();
    assert!(out == data, "order {order}: output differs");
}

#[test]
fn ppmd_streams_round_trip_at_every_kind_of_order() {
    let text: Vec<u8> = b"the quick brown fox jumps over the lazy dog. "
        .iter()
        .copied()
        .cycle()
        .take(20_000)
        .collect();
    for order in [2, 4, 6, 16, 19, 25, 64] {
        ppmd_round_trip(order, None, &text);
    }
}

#[test]
fn ppmd_streams_round_trip_every_byte_value_and_escape_choice() {
    let mut data = noise(23, 30_000);
    data.extend((0..=255u8).cycle().take(3000));
    for escape in [None, Some(0u8), Some(2), Some(255), Some(77)] {
        ppmd_round_trip(8, escape, &data);
    }
}

#[test]
fn the_escape_byte_itself_is_written_as_escape_then_one() {
    ppmd_round_trip(6, None, &[2, 2, 2, 7, 2, 9]);
    ppmd_round_trip(6, Some(9), &[9, 1, 9, 9, 2, 9]);
}

#[test]
fn ppmd_commands_copy_repeat_and_define_filters() {
    let delta = programs::bytes(programs::DELTA);
    let coded = noise(24, 48);
    let mut s = Stream::new();
    s.ppmd_block(Some(6), None);
    s.ppmd_bytes(&noise(25, 600));
    s.ppmd_long_match(500, 100); // code 4
    s.ppmd_long_match(300, 287);
    s.ppmd_bytes(b"x");
    s.ppmd_run(4); // code 5
    s.ppmd_run(259);
    s.ppmd_filter(&delta_def(Some(&delta), 0, 48, 1)); // code 3
    s.ppmd_bytes(&coded);
    s.ppmd_bytes(b"tail");
    s.ppmd_end(2);
    let (packed, window) = s.finish();
    // The window holds the coded bytes; the output has them filtered.
    let mut expected = window.clone();
    let at = window.len() - 4 - 48;
    expected.splice(at..at + 48, delta_undo(&coded, 1));
    assert_eq!(
        decode_one(&packed, expected.len() as u64).unwrap(),
        expected
    );
}

#[test]
fn blocks_of_both_kinds_follow_each_other() {
    let mut s = Stream::new();
    s.table();
    s.literals(b"lz block one, ");
    s.end_of_block(true, true);
    s.ppmd_block(Some(5), Some(200));
    s.ppmd_bytes(&noise(26, 3000));
    s.ppmd_end(0); // a block header follows
    s.table();
    s.matched(100, 50);
    s.end_of_block(true, true);
    s.ppmd_block(None, None); // the model and the escape byte 200 carry on
    s.ppmd_bytes(&[2, 3, 4]);
    s.ppmd_end(2);
    let (packed, expected) = s.finish();
    assert_eq!(
        decode_one(&packed, expected.len() as u64).unwrap(),
        expected
    );
}

#[test]
fn a_solid_ppmd_entry_continues_the_model() {
    let text: Vec<u8> = b"pack my box with five dozen liquor jugs. "
        .iter()
        .copied()
        .cycle()
        .take(6000)
        .collect();
    let mut s = Stream::new();
    s.ppmd_block(Some(8), None);
    s.ppmd_bytes(&text);
    s.ppmd_end(2);
    let first = s.next_entry();
    let first_expected = s.history.clone();
    s.ppmd_block(None, None);
    s.ppmd_bytes(&text);
    s.ppmd_end(2);
    let (second, expected) = s.finish();
    let mut decoder = Unpack3::new(1 << 20);
    let (r, out) = decode(&mut decoder, &first, first_expected.len() as u64, false);
    r.unwrap();
    assert_eq!(out, first_expected);
    let (r, out) = decode(&mut decoder, &second, expected.len() as u64, true);
    r.unwrap();
    assert_eq!(out, expected);
    // The second entry only decodes because the model learned the first. Without it, a fresh
    // model fails or produces something else.
    let mut fresh = Unpack3::new(1 << 20);
    let (result, out) = decode(&mut fresh, &second, expected.len() as u64, true);
    assert!(result.is_err() || out != expected);
}

#[test]
fn a_fresh_entry_cannot_continue_the_model_of_an_earlier_one() {
    let mut s = Stream::new();
    s.ppmd_block(Some(6), None);
    s.ppmd_bytes(b"first entry");
    s.ppmd_end(2);
    let first = s.next_entry();
    s.ppmd_block(None, None);
    s.ppmd_bytes(b"second entry");
    s.ppmd_end(2);
    let (second, _) = s.finish();
    let mut decoder = Unpack3::new(1 << 20);
    decode(&mut decoder, &first, 11, false).0.unwrap();
    // Solid: the model carries over. Not solid: there is none, and the stream says to use it.
    let (result, _) = decode(&mut decoder, &second, 12, false);
    assert!(
        result.is_err_and(|e| corrupt(CorruptReason::Rar4Ppmd)(&e)),
        "a block without a reset needs a model from the same run"
    );
}

#[test]
fn bad_ppmd_blocks_are_corrupt() {
    // A block without a reset flag, before any model exists.
    let mut s = Stream::new();
    s.bits().put(1, 1);
    s.bits().put(0, 7);
    s.bits().put(0, 40);
    let (packed, _) = s.finish();
    let err = decode_one(&packed, 4).unwrap_err();
    assert!(corrupt(CorruptReason::Rar4Ppmd)(&err), "{err:?}");

    // Order 1 is not an order.
    let mut s = Stream::new();
    s.bits().put(1, 1);
    s.bits().put(0x20, 7);
    s.bits().put(0, 8);
    s.bits().put(0, 40);
    let (packed, _) = s.finish();
    let err = decode_one(&packed, 4).unwrap_err();
    assert!(corrupt(CorruptReason::Rar4Ppmd)(&err), "{err:?}");

    // A range coder that starts at all ones cannot have been written.
    let mut s = Stream::new();
    s.bits().put(1, 1);
    s.bits().put(0x25, 7);
    s.bits().put(0, 8);
    s.bits().put(0xFFFF_FFFF, 32);
    s.bits().put(0, 16);
    let (packed, _) = s.finish();
    let err = decode_one(&packed, 4).unwrap_err();
    assert!(corrupt(CorruptReason::Rar4Ppmd)(&err), "{err:?}");
}

#[test]
fn a_ppmd_end_marker_before_the_declared_size_is_an_early_end() {
    let mut s = Stream::new();
    s.ppmd_block(Some(6), None);
    s.ppmd_bytes(b"short");
    s.ppmd_end(2);
    let (packed, _) = s.finish();
    let err = decode_one(&packed, 50).unwrap_err();
    assert!(corrupt(CorruptReason::Rar4EarlyEnd)(&err), "{err:?}");
    assert_eq!(decode_one(&packed, 5).unwrap(), b"short");
}

/// unrar 6.24 and 7.23 read past the end of an entry's packed bytes as zeros, and learn an end
/// marker whose last bits lie there like any other: they decode the next solid entry of such a
/// pair. Here an entry's trailing zero bytes are cut off, so the marker comes from the padding.
#[test]
fn a_ppmd_end_marker_read_from_the_padding_past_an_entry_is_learned() {
    let text: Vec<u8> = b"pack my box with five dozen liquor jugs. "
        .iter()
        .copied()
        .cycle()
        .take(3000)
        .collect();
    let (first, first_expected, second) = (1000..5000)
        .find_map(|n| {
            let mut s = Stream::new();
            s.ppmd_block(Some(6), None);
            s.ppmd_bytes(&noise(n, n as usize));
            s.ppmd_end(2);
            let first = s.next_entry();
            let first_expected = s.history.clone();
            s.ppmd_block(None, None);
            s.ppmd_bytes(&text);
            s.ppmd_end(2);
            let (second, _) = s.finish();
            first
                .ends_with(&[0, 0])
                .then_some((first, first_expected, second))
        })
        .expect("an entry that ends in zero bytes");
    let kept = first.len() - first.iter().rev().take_while(|&&b| b == 0).count();

    let mut decoder = Unpack3::new(1 << 20);
    let (r, out) = decode(
        &mut decoder,
        &first[..kept],
        first_expected.len() as u64,
        false,
    );
    r.unwrap();
    assert_eq!(out, first_expected);
    let (r, out) = decode(&mut decoder, &second, text.len() as u64, true);
    r.unwrap();
    assert_eq!(out, text);
}

#[test]
fn a_ppmd_match_that_reaches_before_the_data_is_corrupt() {
    let mut s = Stream::new();
    s.ppmd_block(Some(6), None);
    s.ppmd_bytes(b"abc");
    s.ppmd_long_match(10, 40);
    s.ppmd_end(2);
    let (packed, _) = s.finish();
    let err = decode_one(&packed, 43).unwrap_err();
    assert!(corrupt(CorruptReason::Rar4Distance)(&err), "{err:?}");
}

#[test]
fn every_bit_flip_of_a_ppmd_stream_decodes_or_fails_cleanly() {
    let mut s = Stream::new();
    s.ppmd_block(Some(6), Some(33));
    s.ppmd_bytes(&noise(27, 200));
    s.ppmd_long_match(100, 40);
    s.ppmd_end(2);
    let (packed, expected) = s.finish();
    let size = expected.len() as u64;
    for byte in 0..packed.len() {
        for bit in 0..8 {
            let mut flipped = packed.clone();
            flipped[byte] ^= 1 << bit;
            match decode_one(&flipped, size) {
                Ok(out) => assert_eq!(out.len() as u64, size),
                Err(RarError::Truncated { .. } | RarError::Corrupt { .. }) => {}
                Err(other) => panic!("byte {byte} bit {bit}: {other:?}"),
            }
        }
    }
}

#[test]
fn a_stream_cannot_queue_unbounded_filters_or_programs() {
    let delta = programs::bytes(programs::DELTA);
    // Adjacent blocks of 16 bytes: each one starts where the one before ends.
    let queue = |count: u32, new_programs: bool| {
        let mut s = Stream::new();
        s.table();
        for i in 0..count {
            let mut definition = delta_def(
                (new_programs || i == 0).then_some(&delta[..]),
                if i == 0 { 0 } else { 16 * i },
                16,
                1,
            );
            if new_programs {
                definition.program = Some(i + 1);
            }
            s.filter(&definition);
        }
        s.literals(&noise(28, 16 * count as usize));
        let (packed, _) = s.finish();
        decode_one(&packed, 16 * u64::from(count))
    };
    // The first block starts at the position of the definition, the rest where the one before
    // ended: starts are offsets from the position of each definition, which has not moved.
    queue(1024, false).unwrap();
    let err = queue(1025, false).unwrap_err();
    assert!(corrupt(CorruptReason::Rar4Filter)(&err), "{err:?}");
    queue(1024, true).unwrap();
    let err = queue(1025, true).unwrap_err();
    assert!(corrupt(CorruptReason::Rar4Filter)(&err), "{err:?}");
}

#[test]
fn one_block_runs_at_most_four_filters_in_turn_from_either_kind_of_block() {
    // Each filter in a chain is a pass over the whole block, up to 240 KiB, bought with a few
    // bytes of definition.
    let delta = programs::bytes(programs::DELTA);
    let coded = noise(29, 64);
    let chain = |count: u32, ppmd: bool| {
        let mut s = Stream::new();
        if ppmd {
            s.ppmd_block(Some(6), None);
        } else {
            s.table();
        }
        for i in 0..count {
            let definition = delta_def((i == 0).then_some(&delta[..]), 0, 64, i + 1);
            if ppmd {
                s.ppmd_filter(&definition);
            } else {
                s.filter(&definition);
            }
        }
        if ppmd {
            s.ppmd_bytes(&coded);
            s.ppmd_end(2);
        } else {
            s.literals(&coded);
        }
        let (packed, _) = s.finish();
        decode_one(&packed, 64)
    };
    let expected = (1..=4).fold(coded.clone(), |data, channels| delta_undo(&data, channels));
    for ppmd in [false, true] {
        assert_eq!(chain(4, ppmd).unwrap(), expected, "ppmd {ppmd}");
        let err = chain(5, ppmd).unwrap_err();
        assert!(
            corrupt(CorruptReason::Rar4Filter)(&err),
            "ppmd {ppmd}: {err:?}"
        );
    }
}
