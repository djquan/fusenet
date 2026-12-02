#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = fusenet_nzb::parse(data);
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = fusenet_nzb::split_filename_password(text);
    }
});
