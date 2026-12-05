#![no_main]

use fusenet_newznab::{Function, Request, format_rfc822, parse_rfc822, read_caps, write_caps};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(caps) = read_caps(data) {
        let written = write_caps(&caps);
        let reread = read_caps(written.as_bytes()).expect("what write_caps wrote is readable");
        assert_eq!(write_caps(&reread), written);
        for function in Function::ALL {
            let _ = caps.supports(function, &fusenet_newznab::SearchParam::Q);
        }
    }
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    if let Some(unix) = parse_rfc822(text) {
        assert_eq!(parse_rfc822(&format_rfc822(unix)), Some(unix));
    }
    let pairs = text
        .split('&')
        .map(|pair| pair.split_once('=').unwrap_or((pair, "")));
    if let Ok(request) = Request::from_pairs(pairs) {
        let written = request.to_pairs();
        let again =
            Request::from_pairs(written.iter().map(|(name, value)| (*name, value.as_str())))
                .expect("what to_pairs wrote is a request");
        assert_eq!(again.to_pairs(), written);
    }
});
