//! The release a person grabs on the Search page, when it is of a watched show: its episodes are filed
//! as those of one the watcher grabs are, whatever the show is wanted in and whatever is monitored.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use fusenet_tv::choose::{Offer, is_numbered_release};
use fusenet_tv::release::{Numbering, parse_as};
use fusenet_tv::{Numbers, Scheme};

use super::model::{choose_show, numbers};
use super::titles::{Names, titles};
use super::{Series, SeriesError};
use crate::domain::{EpisodeId, SeriesId, Timestamp, has_aired};
use crate::store::{SeriesEpisodes, SeriesPick};

impl Series {
    /// The watched show each of `offers` is a release of, and holds episodes of. `None` for one that
    /// is of none, or that could be of more than one.
    pub async fn whose(&self, offers: &[Offer]) -> Result<Vec<Option<SeriesId>>, SeriesError> {
        let store = &self.inner.store;
        let named = store.named_shows().await?;
        let names = Names::of(&named);
        let others: HashMap<_, _> = (named.iter())
            .map(|show| (show.id, show.others.as_slice()))
            .collect();
        let shows = store.every_series().await?.into_iter().map(|show| {
            let others = others.get(&show.id).copied().unwrap_or_default();
            let read = choose_show(&show, titles(&show, others, &names));
            (show.id, read, Numbers::new(show.numbering, []))
        });
        let shows: Vec<_> = shows.collect();
        let now = self.inner.clock.now();
        let mut read: HashMap<SeriesId, Option<SeriesEpisodes>> = HashMap::new();
        let mut found = Vec::with_capacity(offers.len());
        for offer in offers {
            let mut of = (shows.iter())
                .filter(|(_, show, numbers)| is_numbered_release(show, numbers, offer))
                .map(|(id, _, _)| *id);
            let (Some(id), None) = (of.next(), of.next()) else {
                found.push(None);
                continue;
            };
            let rows = match read.entry(id) {
                Entry::Occupied(rows) => rows.into_mut(),
                Entry::Vacant(place) => place.insert(store.series_episodes(id).await?),
            };
            let holds =
                (rows.as_ref()).and_then(|rows| picked(rows, &offer.title, offer.posted, now));
            found.push(holds.map(|_| id));
        }
        Ok(found)
    }

    /// What the release `title`, posted at `posted` in unix seconds, is grabbed for, when a person
    /// picks it for the show. `None` when no such show is watched any more, or the release holds no
    /// episode of it.
    pub async fn pick(
        &self,
        id: SeriesId,
        title: &str,
        posted: Option<i64>,
    ) -> Result<Option<SeriesPick>, SeriesError> {
        let rows = self.inner.store.series_episodes(id).await?;
        Ok(rows.and_then(|rows| picked(&rows, title, posted, self.inner.clock.now())))
    }
}

/// What the release `title` holds of the show: the episodes it names, each of which the show has, or
/// for a season those that are out and have no file, and all that are out when none lacks one.
fn picked(
    rows: &SeriesEpisodes,
    title: &str,
    posted: Option<i64>,
    now: Timestamp,
) -> Option<SeriesPick> {
    let show = &rows.series;
    let release = parse_as(title, show.numbering)?;
    let episodes: Vec<EpisodeId> = match release.numbering {
        Numbering::Season { season } => {
            let out: Vec<_> = (rows.episodes.iter())
                .filter(|episode| {
                    rows.scene
                        .source((episode.season, episode.number))
                        .is_some_and(|(of, _)| of == season)
                })
                .filter(|episode| episode.file.is_some() || has_aired(episode.aired, now))
                .collect();
            let missing = out.iter().filter(|episode| episode.file.is_none());
            let missing: Vec<EpisodeId> = missing.map(|episode| episode.id).collect();
            if missing.is_empty() {
                out.iter().map(|episode| episode.id).collect()
            } else {
                missing
            }
        }
        Numbering::Daily(_) if show.numbering != Scheme::Daily => return None,
        _ => {
            let named = numbers(rows, show.numbering).episodes(&release, posted)?;
            let row = |key: &(u16, u16)| {
                let mut all = rows.episodes.iter();
                all.find(|episode| (episode.season, episode.number) == *key)
            };
            named
                .iter()
                .map(|key| Some(row(key)?.id))
                .collect::<Option<_>>()?
        }
    };
    (!episodes.is_empty()).then_some(SeriesPick {
        scene: rows.scene.clone().into(),
        series: show.id,
        quality: release.quality,
        revision: release.revision,
        episodes,
        grabbed: now,
    })
}
