#![no_main]

use fusenet_nzb::Warning;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(nzb) = fusenet_nzb::parse(data) {
        let segments = nzb.files.iter().flat_map(|file| &file.segments);
        assert!(segments.clone().all(|segment| segment.bytes > 0));
        let estimated = nzb
            .warnings
            .iter()
            .filter(|warning| matches!(warning, Warning::EstimatedBytes { .. }))
            .count();
        assert!(estimated <= segments.count());
    }
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = fusenet_nzb::split_filename_password(text);
    }
});
