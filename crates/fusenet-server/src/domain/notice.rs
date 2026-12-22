//! What a notification is about, as data: the *event*. It knows nothing of who is told
//! (`fusenet_config::Destination`) nor of how (`notify::transport`).
//!
//! ```text
//!   the commit that makes it happen ──► Event ──► joined with others of its topic ──► Told
//! ```
//!
//! A new event is a variant here: the compiler asks for its kind, its topic, what it says and how
//! two of one topic join.

use fusenet_config::NoticeKind;
use serde::{Deserialize, Serialize};

use super::{EpisodeId, FailKind, MovieId, NzoId, SeriesId};

/// Something that happened. Its JSON is what the store holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// Episodes of a show are in the library.
    EpisodesReady {
        /// The show's number.
        series: i64,
        /// Its title.
        show: String,
        /// The episodes, by season and number.
        episodes: Vec<ReadyEpisode>,
    },
    /// A movie is in the library.
    MovieReady {
        /// The movie's number.
        movie: i64,
        /// Its title.
        title: String,
        /// Its year.
        year: Option<u16>,
    },
    /// Downloads failed that nothing will try again.
    DownloadsFailed {
        /// Them, the first to fail first.
        jobs: Vec<EndedJob>,
    },
    /// Downloads finished that were for no watched show or movie.
    DownloadsFinished {
        /// Them, the first to finish first.
        jobs: Vec<EndedJob>,
    },
    /// A service stopped working.
    Stopped {
        /// The service.
        service: Service,
        /// Why, as the System page says it.
        why: String,
    },
    /// A service that had stopped works.
    Works {
        /// The service.
        service: Service,
    },
    /// Something waits for a person.
    Attention {
        /// What.
        about: Matter,
        /// It in words, as the System page says it.
        text: String,
    },
}

/// An episode of [`Event::EpisodesReady`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadyEpisode {
    /// Its number of a row.
    pub id: i64,
    /// Its season.
    pub season: u16,
    /// Its number in the season.
    pub number: u16,
    /// Its title.
    pub title: String,
}

/// A job that ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndedJob {
    /// The job's id.
    pub job: String,
    /// Its name.
    pub name: String,
    /// Why it failed ([`FailKind::as_str`]). `None` for one that finished.
    pub why: Option<String>,
}

/// What stops and works again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
pub enum Service {
    /// The news server of this name.
    NewsServer(String),
    /// The indexer of this name.
    Indexer(String),
}

/// What waits for a person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
pub enum Matter {
    /// A disk with no room, which pauses the queue.
    Disk,
    /// The engine cannot use the servers in the settings.
    Engine,
    /// The app of this name is out of step.
    App(String),
}

/// What a message says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Told {
    /// Its first line.
    pub title: String,
    /// What follows. Never empty: Pushover takes no message without one.
    pub body: String,
    /// The page of it, below the site's own base.
    pub path: String,
}

/// How many names one message lists.
const NAMES: usize = 5;

impl Event {
    /// An episode that is in the library.
    pub fn episodes_ready(
        series: SeriesId,
        show: &str,
        episodes: impl IntoIterator<Item = (EpisodeId, u16, u16, String)>,
    ) -> Self {
        Self::EpisodesReady {
            series: series.get(),
            show: show.to_owned(),
            episodes: episodes
                .into_iter()
                .map(|(id, season, number, title)| ReadyEpisode {
                    id: id.get(),
                    season,
                    number,
                    title,
                })
                .collect(),
        }
    }

    /// A movie that is in the library.
    pub fn movie_ready(movie: MovieId, title: &str, year: Option<u16>) -> Self {
        Self::MovieReady {
            movie: movie.get(),
            title: title.to_owned(),
            year,
        }
    }

    /// A download that failed for good.
    pub fn download_failed(job: &NzoId, name: &str, kind: FailKind) -> Self {
        Self::DownloadsFailed {
            jobs: vec![EndedJob {
                job: job.to_string(),
                name: name.to_owned(),
                why: Some(kind.as_str().to_owned()),
            }],
        }
    }

    /// A download that finished.
    pub fn download_finished(job: &NzoId, name: &str) -> Self {
        Self::DownloadsFinished {
            jobs: vec![EndedJob {
                job: job.to_string(),
                name: name.to_owned(),
                why: None,
            }],
        }
    }

    /// What a destination ticks to be told of it.
    pub fn kind(&self) -> NoticeKind {
        match self {
            Self::EpisodesReady { .. } => NoticeKind::Episode,
            Self::MovieReady { .. } => NoticeKind::Movie,
            Self::DownloadsFailed { .. } => NoticeKind::Failed,
            Self::DownloadsFinished { .. } => NoticeKind::Finished,
            Self::Stopped { .. } | Self::Works { .. } => NoticeKind::Stopped,
            Self::Attention { .. } => NoticeKind::Attention,
        }
    }

    /// What it is about: events of one topic that happen close together are one message.
    pub fn topic(&self) -> String {
        match self {
            Self::EpisodesReady { series, .. } => format!("series:{series}"),
            Self::MovieReady { movie, .. } => format!("movie:{movie}"),
            Self::DownloadsFailed { .. } => "failed".to_owned(),
            Self::DownloadsFinished { .. } => "finished".to_owned(),
            Self::Stopped { service, .. } | Self::Works { service } => match service {
                Service::NewsServer(name) => format!("server:{name}"),
                Service::Indexer(name) => format!("indexer:{name}"),
            },
            Self::Attention { about, .. } => match about {
                Matter::Disk => "attention:disk".to_owned(),
                Matter::Engine => "attention:engine".to_owned(),
                Matter::App(name) => format!("attention:app:{name}"),
            },
        }
    }

    /// This event and a later one of the same topic as one: their episodes or jobs together,
    /// each once, and for a state that changed the later one.
    #[must_use]
    pub fn join(self, later: Self) -> Self {
        match (self, later) {
            (
                Self::EpisodesReady {
                    series,
                    mut episodes,
                    ..
                },
                Self::EpisodesReady {
                    show,
                    episodes: more,
                    ..
                },
            ) => {
                episodes.retain(|had| more.iter().all(|new| new.id != had.id));
                episodes.extend(more);
                episodes.sort_by_key(|episode| (episode.season, episode.number));
                Self::EpisodesReady {
                    series,
                    show,
                    episodes,
                }
            }
            (Self::DownloadsFailed { jobs }, Self::DownloadsFailed { jobs: more }) => {
                Self::DownloadsFailed {
                    jobs: together(jobs, more),
                }
            }
            (Self::DownloadsFinished { jobs }, Self::DownloadsFinished { jobs: more }) => {
                Self::DownloadsFinished {
                    jobs: together(jobs, more),
                }
            }
            (_, later) => later,
        }
    }

    /// What a message of it says.
    pub fn told(&self) -> Told {
        match self {
            Self::EpisodesReady {
                series,
                show,
                episodes,
            } => {
                let of_show = format!("/series/{series}");
                match episodes.as_slice() {
                    [one] => Told {
                        title: show.clone(),
                        body: format!(
                            "S{:02}E{:02} {} is ready",
                            one.season, one.number, one.title
                        ),
                        path: format!("{of_show}#episode-{}", one.id),
                    },
                    many => {
                        let of = match many.first().map(|first| first.season) {
                            Some(season) if many.iter().all(|e| e.season == season) => {
                                format!(" of season {season}")
                            }
                            _ => String::new(),
                        };
                        Told {
                            title: show.clone(),
                            body: format!("{} episodes{of} are ready", many.len()),
                            path: of_show,
                        }
                    }
                }
            }
            Self::MovieReady { movie, title, year } => Told {
                title: match year {
                    Some(year) => format!("{title} ({year})"),
                    None => title.clone(),
                },
                body: "The movie is ready".to_owned(),
                path: format!("/movies/{movie}"),
            },
            Self::DownloadsFailed { jobs } => Told {
                title: counted(jobs.len(), "failed"),
                body: listed(jobs, |job| {
                    let why = job.why.as_deref().and_then(FailKind::parse);
                    match why {
                        Some(kind) => format!("{}: {}", job.name, kind.headline()),
                        None => job.name.clone(),
                    }
                }),
                path: "/history?failed=1".to_owned(),
            },
            Self::DownloadsFinished { jobs } => Told {
                title: counted(jobs.len(), "finished"),
                body: listed(jobs, |job| job.name.clone()),
                path: "/history".to_owned(),
            },
            Self::Stopped { service, why } => Told {
                title: format!("{} stopped working", service.name()),
                body: why.clone(),
                path: service.path(),
            },
            Self::Works { service } => Told {
                title: format!("{} works again", service.name()),
                body: service.what().to_owned(),
                path: service.path(),
            },
            Self::Attention { about, text } => Told {
                title: match about {
                    Matter::Disk => "Downloads are paused".to_owned(),
                    Matter::Engine => "Downloads cannot start".to_owned(),
                    Matter::App(name) => format!("{name} is out of step"),
                },
                body: text.clone(),
                path: "/system/status".to_owned(),
            },
        }
    }
}

impl Service {
    fn name(&self) -> &str {
        match self {
            Self::NewsServer(name) | Self::Indexer(name) => name,
        }
    }

    fn what(&self) -> &'static str {
        match self {
            Self::NewsServer(_) => "News server",
            Self::Indexer(_) => "Indexer",
        }
    }

    fn path(&self) -> String {
        match self {
            Self::NewsServer(_) => "/settings/servers",
            Self::Indexer(_) => "/settings/indexers",
        }
        .to_owned()
    }
}

fn together(mut jobs: Vec<EndedJob>, more: Vec<EndedJob>) -> Vec<EndedJob> {
    jobs.retain(|had| more.iter().all(|new| new.job != had.job));
    jobs.extend(more);
    jobs
}

fn counted(count: usize, how: &str) -> String {
    match count {
        1 => format!("A download {how}"),
        count => format!("{count} downloads {how}"),
    }
}

/// The first [`NAMES`] jobs, a line each, and how many more there are.
fn listed(jobs: &[EndedJob], line: impl Fn(&EndedJob) -> String) -> String {
    let mut lines: Vec<String> = jobs.iter().take(NAMES).map(line).collect();
    if jobs.len() > NAMES {
        lines.push(format!("and {} more", jobs.len() - NAMES));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready(episodes: &[(i64, u16, u16)]) -> Event {
        Event::episodes_ready(
            SeriesId::new(7),
            "The Office",
            episodes
                .iter()
                .map(|&(id, season, number)| (EpisodeId::new(id), season, number, "Pilot".into())),
        )
    }

    fn job(id: &str) -> NzoId {
        NzoId::parse(&format!("SABnzbd_nzo_{id}")).unwrap()
    }

    fn every() -> Vec<Event> {
        let server = Service::NewsServer("News".into());
        vec![
            ready(&[(1, 1, 1)]),
            Event::movie_ready(MovieId::new(3), "Dune", Some(2021)),
            Event::download_failed(&job("aaaaaaaa"), "Name", FailKind::Incomplete),
            Event::download_finished(&job("aaaaaaaa"), "Name"),
            Event::Stopped {
                service: server.clone(),
                why: "No answer.".into(),
            },
            Event::Works { service: server },
            Event::Stopped {
                service: Service::Indexer("Idx".into()),
                why: "No answer.".into(),
            },
            Event::Attention {
                about: Matter::Disk,
                text: "Full.".into(),
            },
            Event::Attention {
                about: Matter::App("Sonarr".into()),
                text: "No.".into(),
            },
        ]
    }

    #[test]
    fn an_event_is_read_back_from_its_json() {
        for event in every() {
            let json = serde_json::to_string(&event).unwrap();
            assert_eq!(serde_json::from_str::<Event>(&json).unwrap(), event);
        }
    }

    #[test]
    fn every_event_has_a_kind_a_title_a_body_and_a_page() {
        for event in every() {
            let told = event.told();
            assert!(
                !told.title.is_empty() && !told.body.is_empty() && told.path.starts_with('/'),
                "{told:?}"
            );
        }
        let kinds: Vec<NoticeKind> = every().iter().map(Event::kind).collect();
        assert!(NoticeKind::ALL.iter().all(|kind| kinds.contains(kind)));
    }

    #[test]
    fn a_season_that_comes_in_ten_jobs_is_one_message_with_its_count() {
        let joined = (2..=10).fold(ready(&[(1, 1, 1)]), |event, n| {
            event.join(ready(&[(n, 1, u16::try_from(n).unwrap())]))
        });
        let told = joined.told();
        assert_eq!(told.title, "The Office");
        assert_eq!(told.body, "10 episodes of season 1 are ready");
        assert_eq!(told.path, "/series/7");
        let two = ready(&[(1, 1, 9)]).join(ready(&[(2, 2, 1)]));
        assert_eq!(two.told().body, "2 episodes are ready");
    }

    #[test]
    fn an_episode_told_twice_counts_once() {
        let told = ready(&[(4, 1, 4)]).join(ready(&[(4, 1, 4)])).told();
        assert_eq!(told.body, "S01E04 Pilot is ready");
        assert_eq!(told.path, "/series/7#episode-4");
    }

    #[test]
    fn many_failures_are_one_message_that_names_the_first_five() {
        let one = Event::download_failed(&job("aaaaaaa0"), "Film 0", FailKind::Incomplete);
        assert_eq!(one.told().title, "A download failed");
        assert_eq!(one.told().body, "Film 0: Missing articles");
        let joined = (1..7).fold(one, |event, n| {
            event.join(Event::download_failed(
                &job(&format!("aaaaaaa{n}")),
                &format!("Film {n}"),
                FailKind::DiskFull,
            ))
        });
        let told = joined.told();
        assert_eq!(told.title, "7 downloads failed");
        assert_eq!(told.body.lines().count(), 6);
        assert!(told.body.ends_with("Film 4: Disk full\nand 2 more"));
    }

    #[test]
    fn of_a_service_that_changed_the_later_state_is_the_one() {
        let service = Service::NewsServer("News".into());
        let stopped = Event::Stopped {
            service: service.clone(),
            why: "No answer.".into(),
        };
        let works = Event::Works { service };
        assert_eq!(stopped.topic(), works.topic());
        assert_eq!(stopped.clone().join(works.clone()), works);
        assert_eq!(works.join(stopped.clone()), stopped);
    }

    #[test]
    fn a_server_and_an_indexer_of_one_name_are_two_topics() {
        let topics: Vec<String> = [
            Service::NewsServer("A".into()),
            Service::Indexer("A".into()),
        ]
        .into_iter()
        .map(|service| Event::Works { service }.topic())
        .collect();
        assert_ne!(topics[0], topics[1]);
    }
}
