//! The quality profiles: what a show or a movie can be wanted in, as the pages offer it. Seerr stores
//! the number of one, so a number means the same for ever: a new wish gets a new number.

use fusenet_tv::Resolution;
use fusenet_tv::choose::ResolutionFilter;
use fusenet_tv::profile::Profile;
use fusenet_tv::upgrade::Wish;
use serde_json::{Value, json};

const ANY: i64 = 1;

const fn only(resolution: Resolution, upgrade: bool) -> Wish {
    Wish {
        resolution: ResolutionFilter::Only(resolution),
        upgrade,
    }
}

const fn profile(profile: Profile, upgrade: bool) -> Wish {
    Wish {
        resolution: ResolutionFilter::Profile(profile),
        upgrade,
    }
}

const PROFILES: [(i64, &str, Wish); 21] = [
    (
        ANY,
        "Any",
        Wish {
            resolution: ResolutionFilter::Any,
            upgrade: false,
        },
    ),
    (2, "2160p", only(Resolution::R2160, false)),
    (3, "2160p or lower", only(Resolution::R2160, true)),
    (4, "1080p", only(Resolution::R1080, false)),
    (5, "1080p or lower", only(Resolution::R1080, true)),
    (6, "720p", only(Resolution::R720, false)),
    (7, "720p or lower", only(Resolution::R720, true)),
    (8, "576p", only(Resolution::R576, false)),
    (9, "576p or lower", only(Resolution::R576, true)),
    (10, "480p", only(Resolution::R480, false)),
    (11, "480p or lower", only(Resolution::R480, true)),
    (12, "Efficient", profile(Profile::Efficient, false)),
    (13, "Efficient or lower", profile(Profile::Efficient, true)),
    (14, "Balanced", profile(Profile::Balanced, false)),
    (15, "Balanced or lower", profile(Profile::Balanced, true)),
    (16, "High quality", profile(Profile::High, false)),
    (17, "High quality or lower", profile(Profile::High, true)),
    (18, "4K", profile(Profile::Uhd, false)),
    (19, "4K or lower", profile(Profile::Uhd, true)),
    (20, "Maximum", profile(Profile::Maximum, false)),
    (21, "Maximum or lower", profile(Profile::Maximum, true)),
];

pub fn list() -> Value {
    PROFILES
        .iter()
        .map(|(id, name, _)| json!({ "id": id, "name": name }))
        .collect()
}

/// What the profile `id` wants, if there is one.
pub fn wish(id: Option<i64>) -> Option<Wish> {
    PROFILES
        .iter()
        .find(|(known, ..)| Some(*known) == id)
        .map(|(_, _, wish)| wish.clone())
}

/// The profile of a wish.
pub fn of(wish: &Wish) -> i64 {
    PROFILES
        .iter()
        .find(|(_, _, known)| {
            known.resolution == *wish.resolution.base() && known.upgrade == wish.upgrade
        })
        .map_or(ANY, |(id, ..)| *id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalogue_recognizes_every_advertised_profile() {
        for (_, name, expected) in PROFILES {
            let row = json!({ "name": name });
            assert_eq!(crate::apps::catalogue::profile(&row), expected, "{name}");
        }
    }

    #[test]
    fn a_number_means_what_it_always_did() {
        let said: Vec<String> = PROFILES
            .iter()
            .map(|(id, name, wish)| format!("{id} {name}: {} {}", wish.resolution, wish.upgrade))
            .collect();
        assert_eq!(
            said,
            [
                "1 Any: any false",
                "2 2160p: 2160p false",
                "3 2160p or lower: 2160p true",
                "4 1080p: 1080p false",
                "5 1080p or lower: 1080p true",
                "6 720p: 720p false",
                "7 720p or lower: 720p true",
                "8 576p: 576p false",
                "9 576p or lower: 576p true",
                "10 480p: 480p false",
                "11 480p or lower: 480p true",
                "12 Efficient: efficient false",
                "13 Efficient or lower: efficient true",
                "14 Balanced: balanced false",
                "15 Balanced or lower: balanced true",
                "16 High quality: high-quality false",
                "17 High quality or lower: high-quality true",
                "18 4K: uhd false",
                "19 4K or lower: uhd true",
                "20 Maximum: maximum false",
                "21 Maximum or lower: maximum true",
            ]
        );
        for (id, _, wanted) in PROFILES {
            assert_eq!((of(&wanted), wish(Some(id))), (id, Some(wanted)));
        }
        assert_eq!(
            (wish(Some(22)), wish(Some(0)), wish(None)),
            (None, None, None)
        );
    }
}
