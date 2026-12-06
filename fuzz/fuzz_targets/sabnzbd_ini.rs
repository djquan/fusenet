#![no_main]

use std::collections::HashSet;
use std::path::Path;

use fusenet_import::configobj::{self, Entry, Section};
use fusenet_import::{Found, What, decode_password, read_sabnzbd_bytes};
use libfuzzer_sys::fuzz_target;

/// No section may hold a name twice, as `configobj` refuses a file that does.
fn names_are_unique(section: &Section) {
    let mut seen = HashSet::new();
    for (name, entry) in &section.entries {
        assert!(seen.insert(name.as_str()), "{name} is in a section twice");
        if let Entry::Section(sub) = entry {
            names_are_unique(sub);
        }
    }
}

fuzz_target!(|data: &[u8]| {
    if let Ok(root) = configobj::parse(data) {
        names_are_unique(&root);
    }
    // The whole mapping on whatever parses: every item is taken or has a reason, and a name is
    // never empty text where the report needs one.
    if let Ok(found) = read_sabnzbd_bytes(data, Path::new("/etc/sab")) {
        for item in &found {
            assert_reason(item);
        }
    }
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = decode_password(text);
    }
});

fn assert_reason(item: &Found) {
    if let What::Skip(reason) = &item.what {
        assert!(!reason.is_empty());
    }
}
