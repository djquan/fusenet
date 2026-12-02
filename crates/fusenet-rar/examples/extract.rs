//! Extracts every entry of a RAR set and prints the seconds it took, for timing and profiling
//! the decoder on archives too large to check in.
//!
//! ```sh
//! cargo build --release -p fusenet-rar --example extract
//! target/release/examples/extract OUT post.part01.rar post.part02.rar ...
//! ```
//!
//! Entry `i` is written to `OUT.i`, through the same 256 KiB buffer fusenet's extract stage
//! uses. With `OUT` given as `-` the bytes are counted and dropped, which leaves the decoder and
//! the checksum.

#![allow(clippy::unwrap_used, clippy::panic, clippy::print_stderr)]

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::time::Instant;

use fusenet_rar::{Archive, OpenOptions, VolumeSet};

struct Discard;

impl Write for Discard {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let out = args.next().unwrap();
    let readers = args.map(|path| File::open(path).unwrap()).collect();
    let mut archive = Archive::open(
        VolumeSet::new(readers, None).unwrap(),
        &OpenOptions::default(),
    )
    .unwrap();
    archive.list_all().unwrap();
    let start = Instant::now();
    for index in 0..archive.entries().len() {
        if out == "-" {
            archive.extract(index, &mut Discard).unwrap();
        } else {
            let file = File::create(format!("{out}.{index}")).unwrap();
            let mut writer = BufWriter::with_capacity(256 * 1024, file);
            archive.extract(index, &mut writer).unwrap();
            writer.flush().unwrap();
        }
    }
    eprintln!("{:.3}", start.elapsed().as_secs_f64());
}
