use std::borrow::Cow;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds since the Unix epoch, as the database stores every time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(i64);

impl Timestamp {
    /// The time now.
    pub fn now() -> Self {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| {
                i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
            });
        Self(secs)
    }

    /// The time `secs` seconds after the epoch.
    pub const fn from_secs(secs: i64) -> Self {
        Self(secs)
    }

    /// Seconds after the epoch.
    pub const fn secs(self) -> i64 {
        self.0
    }
}

/// SABnzbd's priority numbers. Paused (-2) is a flag on the job, not a priority. Default (-100)
/// becomes the category's priority when a job is added, so neither is ever stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Priority {
    /// -1
    Low = -1,
    /// 0
    Normal = 0,
    /// 1
    High = 1,
    /// 2
    Force = 2,
}

impl Priority {
    /// The priority a stored or client number names, for -1 to 2 only.
    pub fn from_number(number: i64) -> Option<Self> {
        match number {
            -1 => Some(Self::Low),
            0 => Some(Self::Normal),
            1 => Some(Self::High),
            2 => Some(Self::Force),
            _ => None,
        }
    }

    /// SABnzbd's number for this priority.
    pub const fn number(self) -> i64 {
        self as i64
    }
}

/// SABnzbd's `pp`: how far post-processing goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Pp {
    /// 0: download only.
    Download = 0,
    /// 1: also repair.
    Repair = 1,
    /// 2: also unpack.
    Unpack = 2,
    /// 3: also delete the archives.
    UnpackDelete = 3,
}

impl Pp {
    /// The level a stored or client number names, for 0 to 3 only.
    pub fn from_number(number: i64) -> Option<Self> {
        match number {
            0 => Some(Self::Download),
            1 => Some(Self::Repair),
            2 => Some(Self::Unpack),
            3 => Some(Self::UnpackDelete),
            _ => None,
        }
    }

    /// SABnzbd's number for this level.
    pub const fn number(self) -> i64 {
        self as i64
    }
}

/// The stored `phase` column: which stage of its life a job is in. The facts that belong to a
/// stage (a hold's cause, an outcome) are columns of their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PhaseKind {
    /// No NZB yet; a fetch is pending.
    Grabbing,
    /// Queued, not submitted.
    Waiting,
    /// Queued, waiting for a cause outside the job to clear.
    Held,
    /// Submitted to the engine.
    Active,
    /// In history.
    Finished,
}

impl PhaseKind {
    /// The text the `phase` column holds.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Grabbing => "grabbing",
            Self::Waiting => "waiting",
            Self::Held => "held",
            Self::Active => "active",
            Self::Finished => "finished",
        }
    }

    /// The phase the column text names.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "grabbing" => Some(Self::Grabbing),
            "waiting" => Some(Self::Waiting),
            "held" => Some(Self::Held),
            "active" => Some(Self::Active),
            "finished" => Some(Self::Finished),
            _ => None,
        }
    }
}

/// Which door a grab came through.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GrabOrigin {
    /// The web UI.
    Ui,
    /// The Prowlarr-compatible `/api/v1`.
    ApiV1,
    /// A link in a Newznab feed.
    NewznabLink,
    /// The watcher of a watched show.
    Series,
    /// The watcher of a watched movie.
    Movie,
}

impl GrabOrigin {
    /// The value of the `grab_origin` and `grab.origin` columns.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ui => "ui",
            Self::ApiV1 => "api_v1",
            Self::NewznabLink => "newznab_link",
            Self::Series => "series",
            Self::Movie => "movie",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "ui" => Some(Self::Ui),
            "api_v1" => Some(Self::ApiV1),
            "newznab_link" => Some(Self::NewznabLink),
            "series" => Some(Self::Series),
            "movie" => Some(Self::Movie),
            _ => None,
        }
    }
}

/// How a job came to be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// `addfile`: the NZB came in a request.
    Upload {
        /// The uploaded file's name.
        file_name: String,
    },
    /// `addurl`.
    Url {
        /// The URL with the values of key-bearing parameters blanked, never the real one.
        url: String,
    },
    /// `addlocalfile`.
    Local {
        /// The path, for display.
        path: PathBuf,
    },
    /// A file found in the watched folder.
    Watched {
        /// The file's name.
        file_name: String,
    },
    /// A release grabbed from an indexer.
    Grab {
        /// The door the grab came through.
        origin: GrabOrigin,
    },
}

impl Source {
    /// Whether the watcher grabbed the job for a watched show.
    pub fn is_series_grab(&self) -> bool {
        matches!(
            self,
            Self::Grab {
                origin: GrabOrigin::Series
            }
        )
    }

    /// Whether the watcher grabbed the job for a watched movie.
    pub fn is_movie_grab(&self) -> bool {
        matches!(
            self,
            Self::Grab {
                origin: GrabOrigin::Movie
            }
        )
    }

    /// Whether a watcher grabbed the job, for a show or a movie.
    pub fn is_library_grab(&self) -> bool {
        matches!(
            self,
            Self::Grab {
                origin: GrabOrigin::Series | GrabOrigin::Movie
            }
        )
    }

    /// Whether a person grabbed the job on the Search page, of any release.
    pub fn is_picked(&self) -> bool {
        matches!(
            self,
            Self::Grab {
                origin: GrabOrigin::Ui
            }
        )
    }

    /// What a stage log says of where the job came from: the file name, the link as it may be
    /// shown, or the path.
    pub fn line(&self) -> String {
        match self {
            Self::Upload { file_name } | Self::Watched { file_name } => file_name.clone(),
            Self::Url { url } => url.clone(),
            Self::Local { path } => path.display().to_string(),
            Self::Grab { .. } => "grabbed from an indexer".to_owned(),
        }
    }
}

/// A [`Source`] as the `source`, `source_name` and `grab_origin` columns hold it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceColumns<'a> {
    /// `upload`, `url`, `local`, `watched` or `grab`.
    pub kind: &'static str,
    /// The name, URL or path, for the kinds that have one.
    pub name: Option<Cow<'a, str>>,
    /// The grab origin, for `grab` only.
    pub grab_origin: Option<&'static str>,
}

impl Source {
    /// The columns that store this source.
    pub fn columns(&self) -> SourceColumns<'_> {
        fn named<'a>(kind: &'static str, name: Cow<'a, str>) -> SourceColumns<'a> {
            SourceColumns {
                kind,
                name: Some(name),
                grab_origin: None,
            }
        }
        match self {
            Self::Upload { file_name } => named("upload", Cow::Borrowed(file_name)),
            Self::Url { url } => named("url", Cow::Borrowed(url)),
            Self::Local { path } => named("local", path.to_string_lossy()),
            Self::Watched { file_name } => named("watched", Cow::Borrowed(file_name)),
            Self::Grab { origin } => SourceColumns {
                kind: "grab",
                name: None,
                grab_origin: Some(origin.as_str()),
            },
        }
    }

    /// The source the columns store, or `None` for a combination this code never writes.
    pub fn from_columns(kind: &str, name: Option<&str>, grab_origin: Option<&str>) -> Option<Self> {
        match (kind, name, grab_origin) {
            ("upload", Some(name), None) => Some(Self::Upload {
                file_name: name.to_owned(),
            }),
            ("url", Some(name), None) => Some(Self::Url {
                url: name.to_owned(),
            }),
            ("local", Some(name), None) => Some(Self::Local {
                path: PathBuf::from(name),
            }),
            ("watched", Some(name), None) => Some(Self::Watched {
                file_name: name.to_owned(),
            }),
            ("grab", None, Some(origin)) => Some(Self::Grab {
                origin: GrabOrigin::parse(origin)?,
            }),
            _ => None,
        }
    }
}

/// Where a job's folder goes: `output_dir.join(folder)`. Resolved and stored when the job is
/// added, and frozen once the engine has a work dir for the job's content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// The absolute directory the job's folder goes in.
    pub output_dir: PathBuf,
    /// The folder's name, safe as one path component.
    pub folder: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priorities_order_as_their_numbers_and_only_minus_one_to_two_exist() {
        let all = [
            Priority::Low,
            Priority::Normal,
            Priority::High,
            Priority::Force,
        ];
        for pair in all.windows(2) {
            assert!(pair[0] < pair[1]);
        }
        for priority in all {
            assert_eq!(Priority::from_number(priority.number()), Some(priority));
        }
        assert_eq!(Priority::Low.number(), -1);
        assert_eq!(Priority::Force.number(), 2);
        for number in [-100, -2, 3, 100, i64::MIN, i64::MAX] {
            assert_eq!(Priority::from_number(number), None, "{number}");
        }
    }

    #[test]
    fn pp_levels_round_trip_and_only_zero_to_three_exist() {
        for number in 0..=3 {
            assert_eq!(Pp::from_number(number).unwrap().number(), number);
        }
        for number in [-1, 4, 100] {
            assert_eq!(Pp::from_number(number), None);
        }
        assert_eq!(Pp::from_number(2), Some(Pp::Unpack));
    }

    #[test]
    fn phase_text_round_trips_and_other_text_is_no_phase() {
        let all = [
            PhaseKind::Grabbing,
            PhaseKind::Waiting,
            PhaseKind::Held,
            PhaseKind::Active,
            PhaseKind::Finished,
        ];
        for phase in all {
            assert_eq!(PhaseKind::parse(phase.as_str()), Some(phase));
        }
        assert_eq!(PhaseKind::parse("Waiting"), None);
        assert_eq!(PhaseKind::parse("queued"), None);
    }

    #[test]
    fn every_source_survives_its_columns() {
        let sources = [
            Source::Upload {
                file_name: "Show.S01E01.nzb".into(),
            },
            Source::Url {
                url: "https://indexer.example/get?id=7&apikey=".into(),
            },
            Source::Local {
                path: PathBuf::from("/watch/a.nzb"),
            },
            Source::Watched {
                file_name: "b.nzb".into(),
            },
            Source::Grab {
                origin: GrabOrigin::Ui,
            },
            Source::Grab {
                origin: GrabOrigin::ApiV1,
            },
            Source::Grab {
                origin: GrabOrigin::NewznabLink,
            },
            Source::Grab {
                origin: GrabOrigin::Series,
            },
        ];
        for source in sources {
            let columns = source.columns();
            let back =
                Source::from_columns(columns.kind, columns.name.as_deref(), columns.grab_origin);
            assert_eq!(back, Some(source));
        }
    }

    #[test]
    fn columns_this_code_never_writes_are_no_source() {
        assert_eq!(Source::from_columns("ftp", Some("x"), None), None);
        assert_eq!(Source::from_columns("upload", None, None), None);
        assert_eq!(Source::from_columns("upload", Some("x"), Some("ui")), None);
        assert_eq!(Source::from_columns("grab", None, None), None);
        assert_eq!(
            Source::from_columns("grab", None, Some("carrier-pigeon")),
            None
        );
        assert_eq!(Source::from_columns("grab", Some("x"), Some("ui")), None);
    }

    #[test]
    fn a_timestamp_counts_seconds_and_now_is_after_2026() {
        assert_eq!(Timestamp::from_secs(86_400).secs(), 86_400);
        assert!(Timestamp::from_secs(1) < Timestamp::from_secs(2));
        assert!(Timestamp::now().secs() > 1_780_000_000);
    }
}
