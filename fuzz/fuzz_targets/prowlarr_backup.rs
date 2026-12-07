#![no_main]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use fusenet_import::read_prowlarr;
use libfuzzer_sys::fuzz_target;

static NEXT: AtomicU32 = AtomicU32::new(0);

/// A folder of its own for each input, gone when the input is done.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "fusenet-fuzz-prowlarr-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// The first byte says what the rest is: a zip file, or the `prowlarr.db` of a folder (with the
// next bytes, up to a NUL, as its `config.xml`). Nothing may panic.
fuzz_target!(|data: &[u8]| {
    let Some((mode, rest)) = data.split_first() else {
        return;
    };
    let scratch = Scratch::new();
    let path = if mode % 2 == 0 {
        let path = scratch.0.join("backup.zip");
        fs::write(&path, rest).unwrap();
        path
    } else {
        let (xml, db) = rest.split_at(rest.iter().position(|b| *b == 0).unwrap_or(0));
        fs::write(scratch.0.join("config.xml"), xml).unwrap();
        fs::write(scratch.0.join("prowlarr.db"), db.get(1..).unwrap_or(&[])).unwrap();
        scratch.0.clone()
    };
    let _ = read_prowlarr(&path);
});
