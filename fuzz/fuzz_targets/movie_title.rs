#![no_main]

use fusenet_tv::movie::{MAX_NAME_BYTES, key, parse};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(name) = std::str::from_utf8(data) else {
        return;
    };
    let _ = key(name);
    let Some(release) = parse(name) else {
        return;
    };
    assert!(name.len() <= MAX_NAME_BYTES);
    assert!(name.contains(&release.title));
    assert!(!release.title.is_empty());
    assert!((1..=3).contains(&release.revision));
    assert!(
        release
            .year
            .is_none_or(|year| (1900..=2099).contains(&year))
    );
    assert_eq!(parse(name), Some(release.clone()));

    let upper = parse(&name.to_ascii_uppercase()).expect("case does not change what is read");
    assert_eq!(upper.year, release.year);
    assert_eq!(upper.quality, release.quality);
    assert_eq!(upper.revision, release.revision);
    assert_eq!(upper.flaw, release.flaw);
    assert_eq!(upper.title_flaw, release.title_flaw);
    assert_eq!(upper.dubbed, release.dubbed);

    // A name that was read says a leak whatever else it says.
    let leaked = parse(&format!("{name}.HDCAM.TS")).filter(|leaked| leaked.flaw.is_none());
    assert_eq!(leaked, None);
});
