//! A comparison reads the same offers and preferences as a watcher but cannot create a grab.

use std::collections::HashSet;

use fusenet_tv::choose::{self, Rejection};
use fusenet_tv::formats::Refusal;
use fusenet_tv::movie::{self, Flaw};
use fusenet_tv::upgrade::{Picture, Wish};

use super::sources::Whose;
use super::view::ResultRow;
use super::{Post, Visit, offers};
use crate::collect::offers::taken_since;
use crate::domain::{MovieState, Timestamp};
use crate::http::ui::series::model::resolution_label;

pub(super) async fn annotate(
    visit: &Visit,
    target: Whose,
    posts: &[&Post],
    rows: &mut [ResultRow],
    now: i64,
) -> Option<String> {
    let store = visit.app.store();
    let since = taken_since(Timestamp::from_secs(now));
    match target {
        Whose::Show(id) => {
            let hunt = visit.app.series().hunt(id).await.ok()?;
            let taken = store.series_grab_titles(since, None).await.ok()?;
            let offers = offers(posts.iter().copied(), |title| {
                hunt.blocked.contains(title) || taken.contains(title)
            });
            let picks: HashSet<_> = choose::choose(&hunt.show, &hunt.wants, &offers, now)
                .into_iter()
                .map(|pick| pick.offer)
                .collect();
            let wish = &hunt.show.wish;
            for (index, (row, offer)) in rows.iter_mut().zip(&offers).enumerate() {
                let result = choose::assess(&hunt.show, &hunt.wants, offer, now);
                row.comparison = match result {
                    Ok((picture, score, count)) => {
                        let noun = if count == 1 { "episode" } else { "episodes" };
                        format!(
                            "{} · {count} {noun}",
                            ranked(picture, score, picks.contains(&index))
                        )
                    }
                    Err(reason) => refusal(wish, reason),
                };
            }
            Some(heading(&hunt.title, wish))
        }
        Whose::Movie(id) => {
            let view = visit.app.movies().detail(id).await.ok()??;
            let mut blocked = store.blocked_movie_titles(id).await.ok()?;
            blocked.extend(store.movie_grab_titles(since, None).await.ok()?);
            let offers = offers(posts.iter().copied(), |title| blocked.contains(title));
            let wanted = view.wanted();
            let held = view.held.as_ref();
            let best = movie::choose(&wanted, held, &offers, now).map(|pick| pick.offer);
            for (index, (row, offer)) in rows.iter_mut().zip(&offers).enumerate() {
                row.comparison = match movie::assess(&wanted, held, offer, now) {
                    Err(reason) => refusal(&wanted.wish, reason),
                    Ok(_)
                        if view.better.is_some()
                            || matches!(view.state, MovieState::Grabbed(_)) =>
                    {
                        "Already downloading".to_owned()
                    }
                    Ok(_) if !view.movie.monitored && !view.replacing() => "Unmonitored".to_owned(),
                    Ok(_) if !matches!(view.state, MovieState::Wanted | MovieState::Have(_)) => {
                        "Not out at home".to_owned()
                    }
                    Ok((picture, score)) => ranked(picture, score, best == Some(index)),
                };
            }
            Some(heading(&view.movie.title, &wanted.wish))
        }
    }
}

fn heading(title: &str, wish: &Wish) -> String {
    let profile = resolution_label(wish.resolution.base().clone());
    match wish.resolution.cutoff() {
        Some(resolution) if resolution.to_string() != profile => {
            format!("{title} · {profile} · {resolution}")
        }
        _ => format!("{title} · {profile}"),
    }
}

fn ranked(picture: Picture, score: i32, picked: bool) -> String {
    let status = if picked { "Best on page" } else { "Eligible" };
    format!("{status} · {} · Score {score}", picture.quality)
}

fn refusal(wish: &Wish, reason: Rejection) -> String {
    let rules = wish.resolution.rules();
    match reason {
        Rejection::Resolution => "Outside profile",
        Rejection::Identity => "Title, year, ID or numbering mismatch",
        Rejection::Blocked => "Blocked or previously grabbed",
        Rejection::Coverage => "Episodes not wanted or already covered",
        Rejection::Unaired => "Season still airing",
        Rejection::Held => "No upgrade for this file",
        Rejection::Dubbed => "Unrequested dub",
        Rejection::Flaw(Flaw::Leaked) => "Cam, screener or leak",
        Rejection::Flaw(Flaw::ThreeD) => "3D release",
        Rejection::Flaw(Flaw::Disc) => "Disc image",
        Rejection::Flaw(Flaw::Several) => "Collection or series",
        Rejection::Flaw(Flaw::Extra) => "Extra or trailer",
        Rejection::Format(Refusal::Delay) => return format!("Minimum age {} min", rules.delay()),
        Rejection::Format(Refusal::Size) => "Size unknown or outside limits",
        Rejection::Format(Refusal::Missing(line)) => {
            return format!("Missing required format {line}");
        }
        Rejection::Format(Refusal::Rejected(line)) => return format!("Rejected by rule {line}"),
        Rejection::Format(Refusal::Score(score)) => {
            return format!("Score {score} below {}", rules.minimum());
        }
    }
    .to_owned()
}
