//! Review only the missing episodes of the original grab. An assignment
//! becomes a move only after the operator sees its exact destination.

use std::collections::HashSet;

use super::{
    NzoId, PAGE, Request, StoreError, Target, View, Visit, display_release, label, manual,
    video_label,
};
use crate::store::manual::Source;
use fusenet_tv::release::{Numbering, parse};

pub(super) struct Matches {
    pub rows: Vec<(usize, String)>,
    pub episodes: Vec<(String, String)>,
    pub matched: usize,
    pub next: Option<usize>,
    pub previous: Option<usize>,
}

fn numbered(stem: &str, season: u16, show: &str, targets: &[Target]) -> Option<u16> {
    if let Some(release) = parse(stem) {
        let Numbering::Episodes {
            season: found,
            episodes,
        } = release.numbering
        else {
            return None;
        };
        let [number] = episodes.as_slice() else {
            return None;
        };
        return (found == season
            && (release.show.is_empty()
                || fusenet_tv::title::key(&release.show) == fusenet_tv::title::key(show)))
        .then_some(*number);
    }
    // When the short name includes an episode title, require agreement
    // between the number and the catalogue title. "02 - Outtakes" is not
    // enough to offer episode 2.
    let (short, title) = stem
        .split_once(" - ")
        .map_or((stem, None), |(n, t)| (n, Some(t)));
    let lower = short.to_ascii_lowercase();
    let digits = lower
        .strip_prefix("episode")
        .or_else(|| lower.strip_prefix('e'))
        .map_or(lower.as_str(), |s| {
            s.trim_start_matches([' ', '.', '-', '_'])
        });
    if !(1..=3).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number = digits.parse().ok()?;
    if let Some(title) = title {
        let key = fusenet_tv::title::key(title);
        if key.is_empty()
            || !targets
                .iter()
                .filter_map(|t| t.episode.as_ref())
                .any(|e| e.number == number && fusenet_tv::title::key(&e.title) == key)
        {
            return None;
        }
    }
    Some(number)
}

pub(super) fn matches(from: &Source, targets: &[Target], start: usize) -> Option<Matches> {
    if targets.len() < 2 || from.videos.len() < 2 {
        return None;
    }
    let first = targets.first()?;
    let season = first.episode.as_ref()?.season;
    if !targets
        .iter()
        .all(|t| t.id == first.id && t.episode.as_ref().is_some_and(|e| e.season == season))
    {
        return None;
    }
    // Count the entire pack, including files outside the page. Never guess
    // which of two encodes or two discs is the right one.
    let numbers: Vec<_> = from
        .videos
        .iter()
        .map(|file| {
            if file.path.parent()?.components().any(|part| {
                let name = part.as_os_str().to_string_lossy().to_ascii_lowercase();
                matches!(
                    name.as_str(),
                    "extras"
                        | "sample"
                        | "samples"
                        | "bonus"
                        | "specials"
                        | "trailers"
                        | "featurettes"
                ) || matches!(parse(&name).map(|r| r.numbering),
                    Some(Numbering::Season { season: other }) if other != season)
            }) {
                return None;
            }
            numbered(
                file.path.file_stem()?.to_str()?,
                season,
                &first.title,
                targets,
            )
        })
        .collect();
    let start = if start < numbers.len() {
        start / PAGE * PAGE
    } else {
        0
    };
    let mut rows = Vec::new();
    let mut matched = 0;
    for (index, number) in numbers.iter().enumerate().skip(start).take(PAGE) {
        let mut choices = targets
            .iter()
            .filter(|t| t.episode.as_ref().map(|e| e.number) == *number);
        let mut key = String::new();
        if let Some(one) = choices.next()
            && choices.next().is_none()
            && numbers.iter().filter(|&n| n == number).count() == 1
        {
            key = one.key();
            matched += 1;
        }
        rows.push((index, key));
    }
    // The release heading already names the show. Keep the episode
    // number and title visible on a cover screen.
    let episodes = targets
        .iter()
        .filter_map(|target| {
            let ep = target.episode.as_ref()?;
            Some((
                target.key(),
                format!("S{:02}E{:02} · {}", ep.season, ep.number, ep.title),
            ))
        })
        .collect();
    Some(Matches {
        episodes,
        rows,
        matched,
        previous: start.checked_sub(PAGE),
        next: (start + PAGE < numbers.len()).then_some(start + PAGE),
    })
}

pub(super) struct Row {
    pub video: String,
    pub title: String,
    pub path: String,
    pub value: String,
}

pub(super) struct Review {
    pub job: NzoId,
    pub root: String,
    pub rows: Vec<Row>,
    pub unavailable: Vec<String>,
}

pub(super) async fn preview(
    v: &Visit,
    job: NzoId,
    fields: &[(String, String)],
) -> Result<View, StoreError> {
    let changed = || View::Changed(Some(job.clone()));
    let store = v.app.store();
    let Some(offer) = store.unfiled_job(job.clone()).await? else {
        return Ok(changed());
    };
    if offer.pending.is_some() {
        return Ok(changed());
    }
    let targets = store.import_targets(job.clone(), None, 0).await?;
    let mut review = Review {
        job: job.clone(),
        root: String::new(),
        rows: Vec::new(),
        unavailable: Vec::new(),
    };
    let mut videos = HashSet::new();
    let mut episodes = HashSet::new();
    for (name, key) in fields {
        let Some(index) = name.strip_prefix("assign-") else {
            continue;
        };
        if key.is_empty() {
            continue;
        }
        let Ok(index) = index.parse::<usize>() else {
            return Ok(changed());
        };
        if !videos.insert(index)
            || !episodes.insert(key)
            || videos.len() > PAGE
            || !targets
                .iter()
                .any(|t| t.episode.is_some() && t.key() == *key)
        {
            return Ok(changed());
        }
        let Some(file) = offer.source.videos.get(index) else {
            return Ok(changed());
        };
        let video = video_label(file);
        let Some(plan) = manual::plan(&v.app, offer.source.clone(), index, key.clone()).await?
        else {
            review.unavailable.push(video);
            continue;
        };
        if !plan.available(store).await? {
            review.unavailable.push(video);
            continue;
        }
        let root = plan.claim.root.display().to_string();
        if !review.rows.is_empty() && review.root != root {
            return Ok(changed());
        }
        review.root = root;
        review.rows.push(Row {
            video,
            title: label(&plan.to),
            path: plan.claim.path,
            value: format!("{index},{key},{}", plan.claim.request.check),
        });
    }
    if videos.is_empty() {
        return Ok(View::Empty(job));
    }
    Ok(View::Review(review))
}

pub(super) struct ResultPage {
    pub job: NzoId,
    pub imported: Vec<String>,
    pub skipped: Vec<String>,
    pub remaining: bool,
}

pub(super) async fn apply(
    v: &Visit,
    job: NzoId,
    fields: &[(String, String)],
) -> Result<View, StoreError> {
    let changed = || View::Changed(Some(job.clone()));
    let store = v.app.store();
    let Some(offer) = store.unfiled_job(job.clone()).await? else {
        return Ok(changed());
    };
    if offer.pending.is_some() {
        return Ok(changed());
    }
    let targets = store.import_targets(job.clone(), None, 0).await?;
    let mut videos = HashSet::new();
    let mut episodes = HashSet::new();
    let mut requests = Vec::new();
    for (_, value) in fields.iter().filter(|(key, _)| key == "pick") {
        let Some((index, rest)) = value.split_once(',') else {
            return Ok(changed());
        };
        let Some((key, check)) = rest.split_once(',') else {
            return Ok(changed());
        };
        let Ok(video) = index.parse::<usize>() else {
            return Ok(changed());
        };
        if !videos.insert(video)
            || !episodes.insert(key)
            || videos.len() > PAGE
            || check.len() != 64
            || !check.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Ok(changed());
        }
        let Some(file) = offer.source.videos.get(video) else {
            return Ok(changed());
        };
        if !key.starts_with("episode-") {
            return Ok(changed());
        }
        let request = Request {
            video,
            target: key.to_owned(),
            check: check.to_owned(),
        };
        requests.push((request, display_release(&file.path.to_string_lossy())));
    }
    if requests.is_empty() {
        return Ok(View::Empty(job));
    }
    // finish_import removes the chosen video. Work backwards so all lower
    // indexes remain valid. The fingerprint still binds each file to its
    // owner and path if a second browser or watcher changes the list.
    requests.sort_unstable_by_key(|(request, _)| std::cmp::Reverse(request.video));
    let mut result = ResultPage {
        job: job.clone(),
        imported: Vec::new(),
        skipped: Vec::new(),
        remaining: false,
    };
    for (request, name) in requests {
        if targets.iter().any(|t| t.key() == request.target)
            && let Some(target) = manual::apply(v.app.clone(), job.clone(), request).await?
        {
            result.imported.push(label(&target));
        } else {
            result.skipped.push(name);
        }
    }
    result.imported.reverse();
    result.skipped.reverse();
    result.remaining = store.unfiled_job(job).await?.is_some();
    Ok(View::Result(result))
}
