//! `upgrade::Wish`: what may be taken, what is taken first, and what replaces a file that is here.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet_tv::choose::ResolutionFilter::{self, Any, Only};
use fusenet_tv::upgrade::{Held, Picture, WINDOW_SECS, Wish};
use fusenet_tv::{Quality, Resolution as R, Source as S};

const FIRST: i64 = 1_700_000_000;
const SOON: i64 = FIRST + 3_600;

const RESOLUTIONS: [R; 6] = [R::Unknown, R::R480, R::R576, R::R720, R::R1080, R::R2160];
const SOURCES: [S; 6] = [S::Unknown, S::Tv, S::WebRip, S::WebDl, S::Bluray, S::Remux];

fn picture(resolution: R, source: S, revision: u8) -> Picture {
    Picture {
        quality: Quality { resolution, source },
        revision,
    }
}

fn web(resolution: R) -> Picture {
    picture(resolution, S::WebDl, 1)
}

fn held(picture: Picture) -> Held {
    Held {
        picture,
        first: Some(FIRST),
        score: None,
        replace: false,
    }
}

fn exactly(resolution: ResolutionFilter) -> Wish {
    Wish {
        resolution,
        upgrade: false,
    }
}

fn up_to(resolution: R) -> Wish {
    Wish {
        resolution: Only(resolution),
        upgrade: true,
    }
}

#[test]
fn a_wish_with_no_upgrades_takes_its_resolution_alone_and_any_takes_every_one() {
    for resolution in RESOLUTIONS {
        assert_eq!(
            exactly(Only(R::R1080)).takes(resolution),
            resolution == R::R1080
        );
        assert!(exactly(Any).takes(resolution));
    }
}

#[test]
fn a_wish_with_upgrades_also_takes_what_states_a_lower_resolution_and_never_a_higher_one() {
    let taken: Vec<R> = RESOLUTIONS
        .into_iter()
        .filter(|&r| up_to(R::R1080).takes(r))
        .collect();
    assert_eq!(
        taken,
        [R::R480, R::R576, R::R720, R::R1080],
        "a release that states none may be of any"
    );
}

#[test]
fn the_wanted_resolution_comes_first_and_then_the_next_lower_one() {
    let mut order = RESOLUTIONS.map(web).to_vec();
    order.retain(|p| up_to(R::R2160).takes(p.quality.resolution));
    order.sort_by_key(|p| up_to(R::R2160).rank(*p));
    let resolutions: Vec<R> = order.iter().map(|p| p.quality.resolution).collect();
    assert_eq!(resolutions, [R::R2160, R::R1080, R::R720, R::R576, R::R480]);
}

#[test]
fn with_any_resolution_1080p_comes_before_720p_and_720p_before_2160p() {
    let mut order = RESOLUTIONS.map(web).to_vec();
    order.sort_by_key(|p| exactly(Any).rank(*p));
    let resolutions: Vec<R> = order.iter().map(|p| p.quality.resolution).collect();
    assert_eq!(
        resolutions,
        [R::R1080, R::R720, R::R2160, R::R576, R::R480, R::Unknown]
    );
}

#[test]
fn of_one_resolution_the_source_comes_before_the_revision() {
    let wish = exactly(Any);
    let proper = picture(R::R1080, S::Tv, 2);
    assert!(wish.rank(web(R::R1080)) < wish.rank(proper));
    assert!(wish.rank(proper) < wish.rank(picture(R::R1080, S::Tv, 1)));
}

#[test]
fn a_higher_resolution_replaces_a_lower_one_up_to_the_wanted_one() {
    let wish = up_to(R::R1080);
    let have = held(web(R::R720));
    assert!(wish.beats(picture(R::R1080, S::Tv, 1), &have, SOON));
    assert!(!wish.beats(web(R::R720), &have, SOON), "the same again");
    assert!(!wish.beats(web(R::R480), &have, SOON));
    assert!(!wish.beats(web(R::R2160), &have, SOON), "past the wanted");
}

#[test]
fn a_better_source_of_the_same_resolution_replaces_nothing() {
    let wish = up_to(R::R1080);
    for resolution in [R::R720, R::R1080] {
        let have = held(picture(resolution, S::Tv, 1));
        assert!(!wish.beats(picture(resolution, S::Remux, 1), &have, SOON));
    }
}

#[test]
fn a_proper_replaces_a_file_of_its_own_quality_and_no_other() {
    for wish in [
        up_to(R::R1080),
        Wish {
            resolution: Any,
            upgrade: true,
        },
    ] {
        let have = held(web(R::R1080));
        assert!(wish.beats(picture(R::R1080, S::WebDl, 2), &have, SOON));
        assert!(!wish.beats(picture(R::R1080, S::Bluray, 2), &have, SOON));
        assert!(!wish.beats(picture(R::R720, S::WebDl, 3), &have, SOON));
        let proper = held(picture(R::R1080, S::WebDl, 2));
        assert!(!wish.beats(picture(R::R1080, S::WebDl, 2), &proper, SOON));
        assert!(wish.beats(picture(R::R1080, S::WebDl, 3), &proper, SOON));
    }
}

#[test]
fn a_file_is_replaced_for_fourteen_days_after_the_first_and_never_without_upgrades() {
    let better = web(R::R1080);
    let have = held(web(R::R720));
    let last = FIRST + WINDOW_SECS - 1;
    assert_eq!(WINDOW_SECS, 14 * 86_400);
    assert!(up_to(R::R1080).beats(better, &have, last));
    assert!(!up_to(R::R1080).beats(better, &have, last + 1));
    assert!(!exactly(Only(R::R1080)).beats(better, &have, SOON));
    let found_on_disk = Held {
        first: None,
        ..have
    };
    assert!(
        !up_to(R::R1080).beats(better, &found_on_disk, SOON),
        "a file fusenet did not fetch has no window"
    );
}

#[test]
fn a_file_a_person_asked_to_replace_gives_way_to_any_that_is_as_large_whenever_it_came() {
    let have = Held {
        first: None,
        replace: true,
        ..held(web(R::R720))
    };
    let later = FIRST + 900 * 86_400;
    let any = exactly(Any);
    assert!(any.beats(picture(R::R720, S::Tv, 1), &have, later));
    assert!(any.beats(web(R::R2160), &have, later));
    assert!(!any.beats(web(R::R480), &have, later));
    assert!(!any.beats(web(R::Unknown), &have, later));
    assert!(exactly(Only(R::R1080)).beats(web(R::R1080), &have, later));
    assert!(
        !exactly(Only(R::R1080)).beats(web(R::R720), &have, later),
        "a resolution the show does not take"
    );
}

#[test]
fn a_file_larger_than_what_is_wanted_now_is_replaced_by_the_wanted_resolution() {
    let have = Held {
        replace: true,
        ..held(web(R::R2160))
    };
    let wish = up_to(R::R1080);
    assert!(wish.beats(web(R::R1080), &have, SOON));
    assert!(!wish.beats(web(R::R720), &have, SOON));
}

#[test]
fn a_file_is_searched_for_while_it_is_below_what_is_wanted_or_a_person_asked() {
    let low = held(web(R::R720));
    let last = FIRST + WINDOW_SECS - 1;
    let wish = up_to(R::R1080);
    assert!(wish.seeks(&low, last));
    assert!(!wish.seeks(&low, last + 1), "the window is over");
    assert!(!exactly(Only(R::R1080)).seeks(&low, SOON));
    let there = held(web(R::R1080));
    assert!(!wish.seeks(&there, SOON), "only a PROPER could replace it");
    assert!(wish.may_give_way(&there, SOON), "and a feed may list one");
    let asked = Held {
        first: None,
        replace: true,
        ..there
    };
    assert!(exactly(Any).seeks(&asked, last + 1));
    assert!(exactly(Any).may_give_way(&asked, last + 1));
}

/// What cannot give way is beaten by nothing, so that a look for a better file costs nothing then.
#[test]
fn nothing_beats_a_file_that_may_not_give_way() {
    let late = FIRST + WINDOW_SECS;
    for a in RESOLUTIONS {
        for b in RESOLUTIONS {
            let have = held(web(b));
            assert!(!up_to(R::R1080).may_give_way(&have, late));
            assert!(!up_to(R::R1080).beats(picture(a, S::WebDl, 3), &have, late));
        }
    }
}

/// Each automatic replacement is a step up that no later one undoes, so a file cannot be replaced
/// back and forth.
#[test]
fn no_two_pictures_replace_each_other() {
    let all: Vec<Picture> = RESOLUTIONS
        .into_iter()
        .flat_map(|r| SOURCES.into_iter().map(move |s| (r, s)))
        .flat_map(|(r, s)| (1..=3).map(move |revision| picture(r, s, revision)))
        .collect();
    let mut wishes = vec![Wish {
        resolution: Any,
        upgrade: true,
    }];
    wishes.extend(RESOLUTIONS.map(up_to));
    for wish in wishes {
        for &a in &all {
            assert!(!wish.beats(a, &held(a), SOON), "{a:?} replaces itself");
            for &b in &all {
                assert!(
                    !(wish.beats(a, &held(b), SOON) && wish.beats(b, &held(a), SOON)),
                    "{wish:?}: {a:?} and {b:?}"
                );
            }
        }
    }
}
