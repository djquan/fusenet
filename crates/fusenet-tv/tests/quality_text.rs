//! The text a quality and a resolution filter are stored and shown as, and read back from.

use fusenet_tv::choose::ResolutionFilter;
use fusenet_tv::{Quality, Resolution, Source};

const RESOLUTIONS: [(Resolution, &str); 6] = [
    (Resolution::Unknown, "unknown"),
    (Resolution::R480, "480p"),
    (Resolution::R576, "576p"),
    (Resolution::R720, "720p"),
    (Resolution::R1080, "1080p"),
    (Resolution::R2160, "2160p"),
];

const SOURCES: [(Source, &str); 6] = [
    (Source::Unknown, "unknown"),
    (Source::Tv, "HDTV"),
    (Source::WebRip, "WEBRip"),
    (Source::WebDl, "WEB-DL"),
    (Source::Bluray, "BluRay"),
    (Source::Remux, "REMUX"),
];

#[test]
fn each_resolution_and_source_has_one_text_that_reads_back() {
    for (resolution, text) in RESOLUTIONS {
        assert_eq!(resolution.to_string(), text);
        assert_eq!(text.parse::<Resolution>().unwrap(), resolution);
    }
    for (source, text) in SOURCES {
        assert_eq!(source.to_string(), text);
        assert_eq!(text.parse::<Source>().unwrap(), source);
    }
}

#[test]
fn a_quality_shows_what_its_name_states_and_nothing_else() {
    let quality = |resolution, source| Quality { resolution, source }.to_string();
    assert_eq!(quality(Resolution::R1080, Source::WebDl), "1080p WEB-DL");
    assert_eq!(quality(Resolution::R720, Source::Unknown), "720p");
    assert_eq!(quality(Resolution::Unknown, Source::Remux), "REMUX");
    assert_eq!(quality(Resolution::Unknown, Source::Unknown), "unknown");
}

#[test]
fn every_quality_reads_back_from_its_text() {
    for (resolution, _) in RESOLUTIONS {
        for (source, _) in SOURCES {
            let quality = Quality { resolution, source };
            assert_eq!(
                quality.to_string().parse::<Quality>().unwrap(),
                quality,
                "{quality}"
            );
        }
    }
}

#[test]
fn the_text_is_read_in_any_case_and_in_either_order() {
    assert_eq!(
        "web-dl 1080P".parse::<Quality>().unwrap(),
        Quality {
            resolution: Resolution::R1080,
            source: Source::WebDl
        }
    );
    assert_eq!(
        "UNKNOWN".parse::<Resolution>().unwrap(),
        Resolution::Unknown
    );
    assert_eq!("bluray".parse::<Source>().unwrap(), Source::Bluray);
}

#[test]
fn text_that_is_no_quality_is_refused() {
    for text in [
        "",
        " ",
        "4K",
        "1080p 720p",
        "WEB-DL BluRay",
        "1080p WEB-DL x265",
        "unknown 1080p",
        "unknown unknown",
        "1080p,WEB-DL",
    ] {
        assert!(text.parse::<Quality>().is_err(), "{text:?}");
    }
    for text in ["", "1080", "p1080", "any", "4K"] {
        assert!(text.parse::<Resolution>().is_err(), "{text:?}");
    }
    for text in ["", "WEB", "DVD", "1080p"] {
        assert!(text.parse::<Source>().is_err(), "{text:?}");
    }
}

#[test]
fn a_resolution_filter_is_any_or_a_resolution_and_reads_back() {
    assert_eq!(ResolutionFilter::Any.to_string(), "any");
    assert_eq!(
        "any".parse::<ResolutionFilter>().unwrap(),
        ResolutionFilter::Any
    );
    assert_eq!(
        "ANY".parse::<ResolutionFilter>().unwrap(),
        ResolutionFilter::Any
    );
    for (resolution, text) in RESOLUTIONS {
        let filter = ResolutionFilter::Only(resolution);
        assert_eq!(filter.to_string(), text);
        assert_eq!(text.parse::<ResolutionFilter>().unwrap(), filter);
    }
    for text in ["", "all", "1080", "any 1080p"] {
        assert!(text.parse::<ResolutionFilter>().is_err(), "{text:?}");
    }
}
