//! A comparison reads the same offers and preferences as a watcher but cannot create a grab.

use std::collections::HashMap;

use fusenet_tv::choose::{self, Offer, Rejection};
use fusenet_tv::formats::Refusal;
use fusenet_tv::movie::{self, Flaw};
use fusenet_tv::upgrade::{Held, Picture, Preference, Rank, Wish};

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
            let mut chosen = HashMap::new();
            for (order, pick) in choose::choose(&hunt.show, &hunt.wants, &offers, now)
                .into_iter()
                .enumerate()
            {
                for episode in pick.episodes {
                    chosen.insert(episode, (order, pick.offer));
                }
            }
            let mut groups = Contenders::default();
            let wish = &hunt.show.wish;
            for (index, (row, offer)) in rows.iter_mut().zip(&offers).enumerate() {
                let result = choose::evaluate(&hunt.show, &hunt.wants, offer, now);
                row.comparison = match result {
                    Ok(candidate) => {
                        let episodes = &candidate.episodes;
                        let count = episodes.len();
                        let best = episodes
                            .iter()
                            .filter_map(|ep| chosen.get(ep))
                            .min()
                            .map(|&(_, id)| id);
                        let upgrades = episodes
                            .iter()
                            .filter(|ep| hunt.wants.held.contains_key(ep))
                            .count();
                        if let [episode] = episodes.as_slice()
                            && let Some(file) = hunt.wants.held.get(episode)
                        {
                            row.reasons
                                .push(change(file, candidate.picture, candidate.rank));
                        } else if upgrades > 0 {
                            row.reasons
                                .push(format!("Upgrades · {upgrades} of {count}"));
                        }
                        groups.record(best, index, candidate.rank);
                        scores(row, wish, offer);
                        let noun = if count == 1 { "episode" } else { "episodes" };
                        format!(
                            "{} · {count} {noun}",
                            ranked(
                                candidate.picture,
                                candidate.rank.score(),
                                best == Some(index)
                            )
                        )
                    }
                    Err(reason) => refusal(row, wish, offer, reason),
                };
            }
            groups.explain(rows);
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
            let mut groups = Contenders::default();
            for (index, (row, offer)) in rows.iter_mut().zip(&offers).enumerate() {
                row.comparison = match movie::evaluate(&wanted, held, offer, now) {
                    Err(Rejection::Held) if !wanted.wish.upgrade && !view.replacing() => {
                        "Upgrades off".to_owned()
                    }
                    Err(Rejection::Held)
                        if held.is_some_and(|h| !wanted.wish.may_give_way(h, now)) =>
                    {
                        "Upgrade window closed".to_owned()
                    }
                    Err(reason) => refusal(row, &wanted.wish, offer, reason),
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
                    Ok((picture, rank)) => {
                        if let Some(file) = held {
                            row.reasons.push(change(file, picture, rank));
                        }
                        scores(row, &wanted.wish, offer);
                        groups.record(best, index, rank);
                        ranked(picture, rank.score(), best == Some(index))
                    }
                };
            }
            groups.explain(rows);
            Some(heading(&view.movie.title, &wanted.wish))
        }
    }
}

// Eligibility has already been decided by Wish. Show the change that
// distinguishes the pictures even when both quality labels are identical.
fn change(file: &Held, picture: Picture, rank: Rank) -> String {
    let old = file.picture;
    if file.replace {
        return format!("Replacement · {} → {}", old.quality, picture.quality);
    }
    if old.quality == picture.quality && picture.revision > old.revision {
        return format!("Upgrade · Revision {} → {}", old.revision, picture.revision);
    }
    if old.quality.resolution == picture.quality.resolution
        && let Some(previous) = file.score
    {
        return format!("Upgrade · Score {previous} → {}", rank.score());
    }
    format!("Upgrade · {} → {}", old.quality, picture.quality)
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

// A season pack may intersect several winners. Attribute it to the first
// release that took an episode it needed, using the actual order of picks.
#[derive(Default)]
struct Contenders(HashMap<usize, Vec<(Rank, usize)>>);

impl Contenders {
    fn record(&mut self, winner: Option<usize>, index: usize, rank: Rank) {
        if let Some(winner) = winner {
            self.0.entry(winner).or_default().push((rank, index));
        }
    }

    fn explain(self, rows: &mut [ResultRow]) {
        for (winner, mut group) in self.0 {
            group.sort_unstable();
            let Some(&(first, index)) = group.first() else {
                continue;
            };
            if index != winner {
                continue;
            }
            for (position, &(other, loser)) in group.iter().enumerate().skip(1) {
                let reason = match first.decider(other) {
                    Preference::Resolution => "Preferred resolution",
                    Preference::Score => &format!(
                        "Higher format score · {} vs {}",
                        first.score(),
                        other.score()
                    ),
                    Preference::Format => "Preferred format",
                    Preference::Size => "Smaller known size",
                    Preference::Source => "Preferred source",
                    Preference::Revision => "Newer revision",
                    Preference::Coverage => "More wanted episodes",
                    Preference::Indexer => "Indexer priority",
                    Preference::Posted => "Earlier posting date",
                    Preference::Order => "First in result order",
                };
                if position == 1 {
                    rows[winner].reasons.insert(0, reason.to_owned());
                }
                rows[loser].winner = Some(rows[winner].id);
                rows[loser].reasons.insert(0, reason.to_owned());
            }
        }
    }
}

fn scores(row: &mut ResultRow, wish: &Wish, offer: &Offer) {
    let rules = wish.resolution.rules();
    row.reasons.extend(
        rules
            .contributions(&offer.title)
            .into_iter()
            .map(str::to_owned),
    );
}

fn refusal(row: &mut ResultRow, wish: &Wish, offer: &Offer, reason: Rejection) -> String {
    let rules = wish.resolution.rules();
    if let Rejection::Format(Refusal::Missing(line) | Refusal::Rejected(line)) = reason
        && let Some(text) = rules.text().lines().nth(line.saturating_sub(1))
    {
        row.reasons.push(text.to_owned());
    }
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
        Rejection::Format(Refusal::Size) if offer.size == 0 => "Size unknown",
        Rejection::Format(Refusal::Size)
            if offer.size < u64::from(rules.smallest()) * 1024 * 1024 =>
        {
            return format!("Below {} MiB minimum", rules.smallest());
        }
        Rejection::Format(Refusal::Size) => {
            return format!("Above {} MiB maximum", rules.largest());
        }
        Rejection::Format(Refusal::Missing(line)) => {
            return format!("Missing required format {line}");
        }
        Rejection::Format(Refusal::Rejected(line)) => return format!("Rejected by rule {line}"),
        Rejection::Format(Refusal::Score(score)) => {
            scores(row, wish, offer);
            return format!("Score {score} below {}", rules.minimum());
        }
    }
    .to_owned()
}
