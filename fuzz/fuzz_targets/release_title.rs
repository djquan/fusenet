#![no_main]

use fusenet_tv::release::{MAX_EPISODES, MAX_TITLE_BYTES, Numbering, parse};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(title) = std::str::from_utf8(data) else {
        return;
    };
    let Some(release) = parse(title) else {
        return;
    };
    assert!(title.len() <= MAX_TITLE_BYTES);
    assert!(title.contains(&release.show));
    assert!((1..=3).contains(&release.revision));
    assert_eq!(parse(title), Some(release.clone()));

    let canonical = match &release.numbering {
        Numbering::Episodes { season, episodes } => {
            assert!((1..=MAX_EPISODES).contains(&episodes.len()));
            let list: String = episodes.iter().map(|e| format!("E{e:02}")).collect();
            format!("Show.S{season:02}{list}.720p")
        }
        Numbering::Season { season } => format!("Show.S{season:02}.720p"),
        Numbering::Daily(date) => format!(
            "Show.{:04}.{:02}.{:02}.720p",
            date.year(),
            date.month(),
            date.day()
        ),
    };
    let again = parse(&canonical).expect("a numbering written in the plain form is read");
    assert_eq!(
        again.numbering, release.numbering,
        "{title:?} as {canonical:?}"
    );

    let upper = parse(&title.to_ascii_uppercase()).expect("case does not change what is read");
    assert_eq!(upper.numbering, release.numbering);
    assert_eq!(upper.quality, release.quality);
    assert_eq!(upper.revision, release.revision);
});
