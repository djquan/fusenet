//! The ways a job is added: from an upload or a local file, which waits in the queue at once, and
//! from a link, which waits as grabbing until a task has fetched its NZB.

use std::io;
use std::path::Path;
use std::sync::Arc;

use fusenet::JobId;

use super::choice::{Wanted, choose};
use super::grab::{Grabber, RetryPolicy};
use super::intake::{Intake, IntakeError};
use super::local;
use super::name::{
    Named, blank_url_keys, folder_of, grab_placeholder, name_job, nameless, password_list,
    without_nzb_extension, without_password,
};
use super::{Parses, Wake};
use crate::domain::{
    Credential, FetchUrl, GrabOrigin, NzoId, Pp, ReleaseLink, Source, Target, Timestamp,
};
use crate::settings::{Live, Snapshot};
use crate::store::{Added, JobRelease, LibraryGrab, NewGrab, NewJob, Store, StoreError};
use crate::unfollowed::open_regular;

/// Why a job was not added.
#[derive(Debug, thiserror::Error)]
pub enum AddError {
    /// The upload is not an NZB that can be downloaded. SABnzbd answers this with a status of
    /// false and no ids, and so does the API.
    #[error("{0}")]
    Invalid(#[from] IntakeError),
    /// `no_dupes` is `discard` and the NZB is a duplicate of a job that completed. Nothing was
    /// added, and SABnzbd answers as it does for a file that is no NZB.
    #[error("a duplicate of a job that completed, discarded")]
    Duplicate,
    /// The store could not take the job, or could not make it an id.
    #[error("the job could not be stored: {0}")]
    Store(#[from] StoreError),
}

/// Why `addlocalfile` added nothing.
#[derive(Debug, thiserror::Error)]
pub enum LocalError {
    /// The path may not be read. This is every reason there is, and it says none of them.
    #[error("the file may not be read")]
    Refused,
    /// The file could be read, and the add that followed failed as any other does.
    #[error(transparent)]
    Add(#[from] AddError),
}

impl From<local::Refused> for LocalError {
    fn from(_: local::Refused) -> Self {
        Self::Refused
    }
}

/// What the commit that adds a job writes with it.
enum Along {
    Nothing,
    /// The release the job was grabbed as.
    Release(JobRelease),
    /// The same, and the grab of the show or the movie it was grabbed for.
    Library(JobRelease, LibraryGrab),
}

/// What the SABnzbd API's `addfile`, `addurl` and `addlocalfile` call.
#[derive(Clone)]
pub struct Adder {
    store: Store,
    wake: Wake,
    parses: Parses,
    grabber: Grabber,
}

impl Adder {
    /// An adder over `store`, with the grabber that fetches what `addurl` adds. `live` is where
    /// the grabber reads the settings of each try, and `wake` is called after every job that can
    /// run at once.
    pub fn new(store: Store, live: Arc<Live>, wake: Wake) -> Self {
        Self::with_policy(store, live, wake, RetryPolicy::default())
    }

    /// As [`new`](Self::new), with its own waits between the tries of an `addurl`.
    pub fn with_policy(store: Store, live: Arc<Live>, wake: Wake, policy: RetryPolicy) -> Self {
        let parses = Parses::default();
        let grabber =
            Grabber::with_policy(store.clone(), live, wake.clone(), parses.clone(), policy);
        Self {
            store,
            wake,
            parses,
            grabber,
        }
    }

    /// The two places for parsing an NZB, which every parse of the server shares.
    pub fn parses(&self) -> &Parses {
        &self.parses
    }

    /// The task that fetches `addurl` jobs. Restart reconciliation asks it to
    /// [`resume_grabs`](Grabber::resume_grabs).
    pub fn grabber(&self) -> &Grabber {
        &self.grabber
    }

    /// Adds the NZB in the file `upload`, which may be gzip, as a waiting job named by `wanted`,
    /// else `file_name`, else the NZB's title. The settings that decide its category and folder
    /// are `snap`'s. The file is the caller's to remove, whatever the answer.
    pub async fn file(
        &self,
        snap: &Snapshot,
        upload: &Path,
        file_name: &str,
        wanted: &Wanted,
    ) -> Result<NzoId, AddError> {
        let source = Source::Upload {
            file_name: without_password(file_name).chars().take(256).collect(),
        };
        self.add_file(snap, upload, file_name, wanted, source).await
    }

    /// Adds the NZB in `path`, a file of the watched folder, as `file` does for an upload: the job
    /// is named by the file's name and is in the category the NZB names, else `*`. The file is the
    /// watcher's to move, whatever the answer.
    pub async fn watched(
        &self,
        snap: &Snapshot,
        path: &Path,
        file_name: &str,
    ) -> Result<NzoId, AddError> {
        let source = Source::Watched {
            file_name: without_password(file_name).chars().take(256).collect(),
        };
        self.add_file(snap, path, file_name, &Wanted::default(), source)
            .await
    }

    /// Adds the NZB in the file `requested`, which must be a regular file under one of
    /// `[downloads] local_roots`, as `file` does for an upload: the job is named by `wanted`, else
    /// by the name of the file that was asked for, else by the NZB's title. The file is the
    /// caller's: it is never moved or removed.
    pub async fn local(
        &self,
        snap: &Snapshot,
        requested: &Path,
        wanted: &Wanted,
    ) -> Result<NzoId, LocalError> {
        let roots = snap.settings.downloads.local_roots.clone();
        let asked = requested.to_owned();
        let (intake, shown) = self
            .parses
            .run(move || {
                let (file, shown) = local::open(&roots, &asked)?.into_parts();
                Ok::<_, LocalError>((Intake::from_open(file).map_err(AddError::from)?, shown))
            })
            .await
            .ok_or(AddError::Store(StoreError::Closed))??;
        let file_name = requested
            .file_name()
            .or_else(|| shown.file_name())
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        let source = Source::Local { path: shown };
        Ok(self
            .add_named(snap, intake, &file_name, wanted, source)
            .await?)
    }

    /// Adds the NZB in `path`, a `job.nzb` of the engine's work directory named `content`, as a
    /// waiting job: named by the NZB's title, else `job-` and the start of its id, in the category
    /// and the folder the add path gives, and its source is the path. The engine resumes a work
    /// directory only for the NZB it was made for, so bytes that are not the ones `content` is the
    /// digest of are refused, and nothing is added.
    pub async fn stored(
        &self,
        snap: &Snapshot,
        path: &Path,
        content: JobId,
    ) -> Result<NzoId, AddError> {
        let from = path.to_owned();
        let intake = self
            .parses
            .run(move || Intake::from_open(open_regular(&from).map_err(IntakeError::Read)?))
            .await
            .ok_or(StoreError::Closed)??;
        if JobId::from_nzb_bytes(&intake.bytes) != content {
            let mismatch = io::Error::new(
                io::ErrorKind::InvalidData,
                "the NZB is not the one the work directory is named for",
            );
            return Err(IntakeError::Read(mismatch).into());
        }
        let source = Source::Local {
            path: path.to_owned(),
        };
        let (id, _) = self
            .add_intake(
                snap,
                intake,
                None,
                &Wanted::default(),
                source,
                Along::Nothing,
            )
            .await?;
        Ok(id)
    }

    async fn add_file(
        &self,
        snap: &Snapshot,
        upload: &Path,
        file_name: &str,
        wanted: &Wanted,
        source: Source,
    ) -> Result<NzoId, AddError> {
        let path = upload.to_owned();
        let intake = self
            .parses
            .run(move || Intake::from_open(open_regular(&path).map_err(IntakeError::Read)?))
            .await
            .ok_or_else(|| StoreError::Closed)??;
        self.add_named(snap, intake, file_name, wanted, source)
            .await
    }

    /// Adds a parsed NZB that came in a file called `file_name`, and links it to the release it
    /// is the bytes of, if one was grabbed.
    async fn add_named(
        &self,
        snap: &Snapshot,
        intake: Intake,
        file_name: &str,
        wanted: &Wanted,
        source: Source,
    ) -> Result<NzoId, AddError> {
        let stem = without_nzb_extension(file_name);
        let (id, content) = self
            .add_intake(snap, intake, Some(stem), wanted, source, Along::Nothing)
            .await?;
        self.link_release(snap, &id, content).await;
        Ok(id)
    }

    /// Adds the NZB of a release that was grabbed from an indexer, as a waiting job named by
    /// `wanted`, linked to the release in the commit that adds it, as is the grab of a show or a movie,
    /// whose job is published in the category's [`INCOMING`](crate::collect::INCOMING) folder for
    /// the import to file. When a job that is not finished has one of the copies `release` names
    /// as once only, that job is the answer and nothing is added.
    pub async fn grabbed(
        &self,
        snap: &Snapshot,
        intake: Intake,
        wanted: &Wanted,
        release: JobRelease,
        origin: GrabOrigin,
        library: Option<LibraryGrab>,
    ) -> Result<NzoId, AddError> {
        let source = Source::Grab { origin };
        let along = match library {
            Some(grab) => Along::Library(release, grab),
            None => Along::Release(release),
        };
        let (id, _) = self
            .add_intake(snap, intake, None, wanted, source, along)
            .await?;
        Ok(id)
    }

    /// The row a parsed NZB becomes, and its content id. `stem` is the name of the file it came
    /// in, without `.nzb`, if it came in one. The job that already has the release `along`
    /// names, when there is one, is the id.
    async fn add_intake(
        &self,
        snap: &Snapshot,
        intake: Intake,
        stem: Option<&str>,
        wanted: &Wanted,
        source: Source,
        along: Along,
    ) -> Result<(NzoId, JobId), AddError> {
        let content = JobId::from_nzb_bytes(&intake.bytes);
        let facts = intake.facts;
        let named = name_job(
            [wanted.nzbname.as_deref(), stem, facts.title.as_deref()]
                .into_iter()
                .flatten(),
        )
        .unwrap_or_else(|| Named {
            name: nameless(content),
            password: None,
        });
        let chosen = choose(
            &snap.settings,
            &snap.dirs.complete,
            wanted,
            facts.category.as_deref(),
        );
        // The import files what is in the post, so a release of a library is unpacked whatever the
        // settings leave to another program.
        let (output_dir, pp) = if let Along::Library(_, grab) = &along {
            let (kind, id) = match grab {
                LibraryGrab::Movie(entry) => {
                    (crate::store::LibraryKind::Movies, entry.pick.movie.get())
                }
                LibraryGrab::Series(entry) => {
                    (crate::store::LibraryKind::Series, entry.pick.series.get())
                }
            };
            let root = self.store.title_root(kind, id).await?;
            let target = match root {
                None => chosen.output_dir,
                Some(path) => {
                    let root = crate::collect::Library::of(snap, kind, chosen.category.as_str())
                        .at(Some(&path));
                    if !root.is_there(&self.store).await? {
                        return Err(
                            StoreError::Io(std::io::Error::other("library unavailable")).into()
                        );
                    }
                    root.root().to_owned()
                }
            };
            let incoming = target.join(crate::collect::INCOMING);
            (incoming, chosen.pp.max(Pp::Unpack))
        } else {
            (chosen.output_dir, chosen.pp)
        };
        let target = Target {
            output_dir,
            folder: folder_of(&named.name, facts.title.as_deref(), stem, content),
        };
        let passwords = password_list(wanted.password.as_deref(), named.password);
        let staged = self.store.stage(intake.bytes).await?;
        let job = NewJob {
            nzo_id: NzoId::generate().map_err(|_| StoreError::Closed)?,
            name: named.name,
            category: chosen.category,
            priority: chosen.priority,
            pp,
            script: chosen.script,
            paused: chosen.paused,
            passwords,
            source,
            target,
            bytes_total: facts.bytes_total,
            files_total: facts.files_total,
            added: Timestamp::now(),
            dupes: snap.settings.downloads.no_dupes,
            nzb: staged,
        };
        let id = job.nzo_id.clone();
        let added = match along {
            Along::Nothing => self.store.add_job(job).await?,
            Along::Release(release) => self.store.add_grabbed(job, release).await?,
            Along::Library(release, grab) => self.store.add_library_job(job, release, grab).await?,
        };
        match added {
            Added::Discarded => return Err(AddError::Duplicate),
            Added::Existing(open) => return Ok((open, content)),
            Added::Queued(_) | Added::Failed(_) => {}
        }
        self.wake.wake();
        Ok((id, content))
    }

    /// Names the release an upload was grabbed as. Sonarr, Radarr and Lidarr upload the bytes
    /// they downloaded from a link of ours unchanged, so the newest grab of those bytes says
    /// which release it is. A job nobody grabbed has no release, and a store that cannot link
    /// one leaves the job as it is.
    async fn link_release(&self, snap: &Snapshot, id: &NzoId, content: JobId) {
        let grab = match self.store.release_for_content(&content).await {
            Ok(Some(grab)) => grab,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, "could not look for the release of an upload");
                return;
            }
        };
        let Some(indexer) = snap
            .settings
            .indexers
            .iter()
            .find(|indexer| indexer.id.get() == grab.indexer_id)
        else {
            return;
        };
        let link = ReleaseLink {
            id: Some(grab.release_id),
            indexer: indexer.name.clone(),
            title: grab.title,
        };
        if let Err(error) = self.store.link_release(id, link).await {
            tracing::warn!(%error, "could not link an upload to its release");
        }
    }

    /// Adds the link `url` as a grabbing job and starts the task that fetches it. `credential` is
    /// the key the client used, which decides which private addresses the fetch may reach.
    pub async fn url(
        &self,
        snap: &Snapshot,
        url: &str,
        wanted: &Wanted,
        credential: Credential,
    ) -> Result<NzoId, AddError> {
        let url = url.trim();
        let shown = blank_url_keys(url);
        let named = name_job(wanted.nzbname.as_deref()).unwrap_or_else(|| Named {
            name: grab_placeholder(&shown),
            password: None,
        });
        let chosen = choose(&snap.settings, &snap.dirs.complete, wanted, None);
        let id = NzoId::generate().map_err(|_| StoreError::Closed)?;
        self.store
            .add_grab(NewGrab {
                nzo_id: id.clone(),
                name: named.name,
                category: chosen.category,
                priority: chosen.priority,
                pp: chosen.pp,
                script: chosen.script,
                paused: chosen.paused,
                passwords: password_list(wanted.password.as_deref(), named.password),
                shown_url: shown,
                fetch_url: FetchUrl::new(url, credential),
                added: Timestamp::now(),
            })
            .await?;
        self.grabber.spawn(id.clone());
        Ok(id)
    }
}
