#![no_main]

use fusenet_tv::release::{MAX_EPISODES, MAX_TITLE_BYTES, Numbering, parse, parse_as};
use fusenet_tv::{AirDate, Listed, Numbers, Scheme};
use libfuzzer_sys::fuzz_target;

/// A name that has the numbering and nothing beside it, in the plain form of its kind.
fn plain(numbering: &Numbering) -> String {
    let list = |numbers: &[u16]| match numbers {
        [one] => format!("{one:02}"),
        [first, .., last] => format!("{first:02}-{last:02}"),
        [] => panic!("a numbering of nothing"),
    };
    match numbering {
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
        Numbering::Absolute(numbers) => format!("[G] Show - {} [720p]", list(numbers)),
        Numbering::InSeason { season, numbers } => {
            format!("[G] Show S{season} - {} [720p]", list(numbers))
        }
    }
}

/// A show of three seasons of twelve weekly episodes.
fn numbers(scheme: Scheme) -> Numbers {
    let listed = (1..=3).flat_map(|season| (1..=12).map(move |number| (season, number)));
    Numbers::new(
        scheme,
        listed.map(|(season, number)| {
            let first = AirDate::new(2020 + season, 1, 1).expect("a date").unix();
            let aired = first + i64::from(number) * 7 * 86_400;
            Listed {
                season,
                number: Some(number),
                airdate: AirDate::of_unix(aired),
                aired: Some(aired),
            }
        }),
    )
}

fuzz_target!(|data: &[u8]| {
    let Ok(title) = std::str::from_utf8(data) else {
        return;
    };
    assert_eq!(parse_as(title, Scheme::Seasons), parse(title));
    for scheme in Scheme::ALL {
        let Some(release) = parse_as(title, scheme) else {
            continue;
        };
        assert!(title.len() <= MAX_TITLE_BYTES);
        assert!(title.contains(&release.show));
        assert!((1..=9).contains(&release.revision));
        for numbering in [Some(&release.numbering), release.also.as_ref()] {
            let Some(numbering) = numbering else { continue };
            let read = match numbering {
                Numbering::Daily(_) => scheme != Scheme::Absolute,
                Numbering::Absolute(_) | Numbering::InSeason { .. } => scheme == Scheme::Absolute,
                _ => true,
            };
            assert!(read, "{title:?} as {scheme} is {numbering:?}");
            let plain = plain(numbering);
            let again = parse_as(&plain, scheme).expect("a numbering in the plain form is read");
            assert_eq!(&again.numbering, numbering, "{title:?} as {plain:?}");
        }
        if let Some(episodes) = numbers(scheme).episodes(&release, None) {
            assert!((1..=MAX_EPISODES).contains(&episodes.len()));
        }

        let upper = parse_as(&title.to_ascii_uppercase(), scheme)
            .expect("case does not change what is read");
        assert_eq!(upper.numbering, release.numbering);
        assert_eq!(upper.also, release.also);
        assert_eq!(upper.quality, release.quality);
        assert_eq!(upper.revision, release.revision);
    }
});
