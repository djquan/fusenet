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
    /// Why it failed ([`FailKind::as_str`]). `None` for one that finished, or that held no video.
    pub why: Option<String>,
}

impl EndedJob {
    fn label(&self) -> String {
        // Older outboxes may include an archive password in the release.
        cut(&plain(&crate::add::name::display_release(&self.name)), NAME)
    }
}

/// What stops and works again.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
pub enum Service {
    /// The news server of this name.
    NewsServer(String),
    /// The indexer of this name.
    Indexer(String),
}

/// What waits for a person.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
pub enum Matter {
    /// A disk with no room, which pauses the queue.
    Disk,
    /// The engine cannot use the servers in the settings.
    Engine,
    /// The latest scheduled library check found a problem.
    Library,
    /// The app of this name is out of step.
    App(String),
}

/// What a message says. [`Told::new`] is the only way to make one.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Told {
    /// Its first line. Never empty.
    pub title: String,
    /// What follows. Never empty: a service may take no message without one.
    pub body: String,
    /// The page of it, below the site's own base.
    pub path: String,
}

/// How many names one message lists.
const NAMES: usize = 5;

/// The most characters a listed name takes, so that five of them leave room for how many more
/// there are.
const NAME: usize = 140;

impl Told {
    /// A message of a title and the lines under it. Each may hold a name an indexer, a server or
    /// a post chose, so each is made [`plain`] here, whatever wrote it.
    fn new(title: &str, lines: impl IntoIterator<Item = String>, path: impl Into<String>) -> Self {
        let lines: Vec<String> = lines
            .into_iter()
            .map(|line| plain(&line))
            .filter(|line| !line.is_empty())
            .collect();
        let title = Some(plain(title)).filter(|title| !title.is_empty());
        let title = title.unwrap_or_else(|| "fusenet".to_owned());
        Self {
            body: if lines.is_empty() {
                title.clone()
            } else {
                lines.join("\n")
            },
            title,
            path: path.into(),
        }
    }
}

/// `text` on one line: what breaks, moves or hides text on a screen is gone (control characters,
/// line separators, marks that turn the direction of what follows, characters with no width), and
/// a run of spaces is one.
pub fn plain(text: &str) -> String {
    let hides = |c: char| {
        matches!(c,
            '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{061c}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}')
    };
    let shown: String = text
        .chars()
        .filter(|c| !hides(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    shown.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `text` in at most `most` characters, with `…` for what is left out.
pub fn cut(text: &str, most: usize) -> String {
    if text.chars().count() <= most {
        return text.to_owned();
    }
    let kept: String = text.chars().take(most.saturating_sub(1)).collect();
    format!("{}…", kept.trim_end())
}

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
                name: crate::add::name::display_release(name),
                why: Some(kind.as_str().to_owned()),
            }],
        }
    }

    /// A download for the library that finished with no video in it.
    pub fn download_empty(job: &NzoId, name: &str) -> Self {
        Self::DownloadsFailed {
            jobs: vec![EndedJob {
                job: job.to_string(),
                name: crate::add::name::display_release(name),
                why: None,
            }],
        }
    }

    /// A download that finished.
    pub fn download_finished(job: &NzoId, name: &str) -> Self {
        Self::DownloadsFinished {
            jobs: vec![EndedJob {
                job: job.to_string(),
                name: crate::add::name::display_release(name),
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
                Matter::Library => "attention:library".to_owned(),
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

    /// Give each cause once, with a short list of the downloads it affects.
    pub(crate) fn grouped(&self) -> Told {
        let Self::DownloadsFailed { jobs } = self else {
            return self.told();
        };
        let mut groups = std::collections::BTreeMap::<_, Vec<_>>::new();
        for job in jobs.iter().take(NAMES) {
            let why = job
                .why
                .as_deref()
                .and_then(FailKind::parse)
                .map(FailKind::headline)
                .unwrap_or("No matching video");
            groups.entry(why).or_default().push(job.label());
        }
        let mut lines: Vec<_> = groups
            .into_iter()
            .map(|(cause, names)| format!("{cause} · {}", names.join(", ")))
            .collect();
        if jobs.len() > NAMES {
            lines.push(format!("and {} more", jobs.len() - NAMES));
        }
        let path = if jobs.iter().all(|job| job.why.is_none()) {
            "/movies/wanted"
        } else {
            "/system/status#health"
        };
        Told::new(&counted(jobs.len(), "failed"), lines, path)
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
                    [one] => Told::new(
                        show,
                        [format!(
                            "S{:02}E{:02} {} is ready",
                            one.season, one.number, one.title
                        )],
                        format!("{of_show}#episode-{}", one.id),
                    ),
                    many => {
                        let of = match many.first().map(|first| first.season) {
                            Some(season) if many.iter().all(|e| e.season == season) => {
                                format!(" of season {season}")
                            }
                            _ => String::new(),
                        };
                        let body = format!("{} episodes{of} are ready", many.len());
                        Told::new(show, [body], of_show)
                    }
                }
            }
            Self::MovieReady { movie, title, year } => Told::new(
                &match year {
                    Some(year) => format!("{title} ({year})"),
                    None => title.clone(),
                },
                ["The movie is ready".to_owned()],
                format!("/movies/{movie}"),
            ),
            Self::DownloadsFailed { jobs } => Told::new(
                &counted(jobs.len(), "failed"),
                listed(jobs, |job| {
                    let name = job.label();
                    match job.why.as_deref().and_then(FailKind::parse) {
                        Some(kind) => format!("{name}: {}", kind.headline()),
                        None => name,
                    }
                }),
                "/history?failed=1",
            ),
            Self::DownloadsFinished { jobs } => Told::new(
                &counted(jobs.len(), "finished"),
                listed(jobs, EndedJob::label),
                "/history",
            ),
            Self::Stopped { service, why } => Told::new(
                &format!("{} stopped working", service.name()),
                [why.clone()],
                service.path(),
            ),
            Self::Works { service } => Told::new(
                &format!("{} works again", service.name()),
                [service.what().to_owned()],
                service.path(),
            ),
            Self::Attention { about, text } => Told::new(
                &match about {
                    Matter::Disk => "Downloads are paused".to_owned(),
                    Matter::Library => "Library check".to_owned(),
                    Matter::Engine => "Downloads cannot start".to_owned(),
                    Matter::App(name) => format!("{name} is out of step"),
                },
                [text.clone()],
                if *about == Matter::Library {
                    "/system/library#daily"
                } else {
                    "/system/status"
                },
            ),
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

    fn path(&self) -> &'static str {
        match self {
            Self::NewsServer(_) => "/settings/servers",
            Self::Indexer(_) => "/settings/indexers",
        }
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
fn listed(jobs: &[EndedJob], line: impl Fn(&EndedJob) -> String) -> Vec<String> {
    let mut lines: Vec<String> = jobs.iter().take(NAMES).map(line).collect();
    if jobs.len() > NAMES {
        lines.push(format!("and {} more", jobs.len() - NAMES));
    }
    lines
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
            Event::download_empty(&job("aaaaaaaa"), "Name"),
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

    #[test]
    fn a_hostile_name_stays_on_its_line_and_hides_nothing() {
        let hostile = "A\r\nB\0C\u{1b}[31m\u{202e}gpj.exe\u{2066}\u{200b}\t D\u{2028}E\u{feff}";
        let failed =
            |name: &str| Event::download_failed(&job("aaaaaaaa"), name, FailKind::DiskFull);
        let told = failed(hostile).told();
        assert_eq!(told.body, "A B C [31mgpj.exe D E: Disk full");
        let show = Event::episodes_ready(
            SeriesId::new(1),
            hostile,
            [(EpisodeId::new(1), 1, 1, hostile.to_owned())],
        );
        let told = show.told();
        assert_eq!(told.title, "A B C [31mgpj.exe D E");
        assert_eq!(told.body, "S01E01 A B C [31mgpj.exe D E is ready");
        assert_eq!(
            plain("Amélie 👩\u{200d}🚀 東京"),
            "Amélie 👩\u{200d}🚀 東京"
        );
    }

    #[test]
    fn a_message_with_nothing_to_say_still_has_a_title_and_a_body() {
        let told = Event::Stopped {
            service: Service::Indexer("Idx".into()),
            why: "\u{202e}\n".into(),
        }
        .told();
        assert_eq!(told.body, "Idx stopped working");
        let told = Event::movie_ready(MovieId::new(1), "\0", None).told();
        assert_eq!(told.title, "fusenet");
    }

    #[test]
    fn long_names_leave_room_for_how_many_more_there_are() {
        let failed = |n: usize| {
            let name = "名".repeat(5_000);
            Event::download_failed(&job(&format!("aaaaaa{n:02}")), &name, FailKind::Incomplete)
        };
        let told = (1..40)
            .fold(failed(0), |event, n| event.join(failed(n)))
            .told();
        assert!(told.body.ends_with("\nand 35 more"));
        assert!(told.body.chars().count() < 1_000, "{}", told.body.len());
        assert!(told.body.contains("名…: Missing articles"));
    }

    #[test]
    fn a_cut_counts_characters_and_says_that_it_cut() {
        assert_eq!(cut("éééé", 4), "éééé");
        assert_eq!(cut("ééééé", 4), "ééé…");
        assert_eq!(cut("ab cd", 4), "ab…");
    }
}
