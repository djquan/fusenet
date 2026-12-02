#![no_main]

use std::io::{self, Read, Write};

use fusenet_rar::fuzzing::Unpack3;
use libfuzzer_sys::fuzz_target;

/// Collects what the decoder writes and checks it against the declared size as it goes.
struct Bounded {
    limit: u64,
    data: Vec<u8>,
}

impl Write for Bounded {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.data.extend_from_slice(buf);
        assert!(
            self.data.len() as u64 <= self.limit,
            "wrote past unpacked_size"
        );
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Hands out its bytes a few at a time, so the decoder's buffering cannot matter.
struct Drip<'a> {
    data: &'a [u8],
    step: usize,
}

impl Read for Drip<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        const STEPS: [usize; 6] = [1, 2, 3, 5, 8, 13];
        let n = STEPS[self.step % STEPS.len()]
            .min(buf.len())
            .min(self.data.len());
        self.step += 1;
        buf[..n].copy_from_slice(&self.data[..n]);
        self.data = &self.data[n..];
        Ok(n)
    }
}

type Outcome = (Result<(), String>, Vec<u8>);

/// Decodes `entries` in order with one decoder, as a solid run would.
fn run(dictionary: u64, entries: &[(&[u8], u64, bool)], drip: bool) -> Vec<Outcome> {
    let mut decoder = Unpack3::new(dictionary);
    let mut outcomes = Vec::new();
    for &(packed, size, solid) in entries {
        let mut sink = Bounded {
            limit: size,
            data: Vec::new(),
        };
        let result = if drip {
            decoder.unpack(
                &mut Drip {
                    data: packed,
                    step: 0,
                },
                size,
                solid,
                &mut sink,
            )
        } else {
            decoder.unpack(&mut &packed[..], size, solid, &mut sink)
        };
        if result.is_ok() {
            assert_eq!(
                sink.data.len() as u64,
                size,
                "success must write the whole entry"
            );
        }
        let failed = result.is_err();
        outcomes.push((result.map_err(|e| format!("{e:?}")), sink.data));
        if failed {
            break;
        }
    }
    outcomes
}

// Input: a parameter byte (low three bits: dictionary of 64 KiB << n, capped at 4 MiB; bit 3:
// split the rest into two entries, the second solid; bit 4: the first entry is solid too), a
// 22-bit unpacked size, then the packed bytes. A second entry takes its size from its first
// three bytes.
fuzz_target!(|data: &[u8]| {
    let [flags, a, b, c, d, rest @ ..] = data else {
        return;
    };
    let dictionary = (64u64 << 10) << (flags & 7).min(6);
    let mask = (1u64 << 22) - 1;
    let first_size = u64::from(u32::from_le_bytes([*a, *b, *c, *d])) & mask;
    let mut entries = Vec::new();
    if flags & 8 == 0 {
        entries.push((rest, first_size, flags & 16 != 0));
    } else {
        let (first, second) = rest.split_at(rest.len() / 2);
        entries.push((first, first_size, flags & 16 != 0));
        if let [x, y, z, tail @ ..] = second {
            let size = u64::from(u32::from_le_bytes([*x, *y, *z, 0])) & mask;
            entries.push((tail, size, true));
        }
    }
    let whole = run(dictionary, &entries, false);
    // Decoding twice costs as much again, so a quarter of the inputs check chunking.
    if data.len() % 4 == 0 {
        let dripped = run(dictionary, &entries, true);
        assert_eq!(
            whole, dripped,
            "the result depends on how the input is chunked"
        );
    }
});
