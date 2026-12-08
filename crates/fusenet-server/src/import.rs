//! The server's side of Import: where an uploaded file waits, how it is read, and what the config
//! writer does with it.
//!
//! ```text
//!   upload ─► <data_dir>/import/<token>        a private file named by 128 random bits
//!   token ──► read (a zip is a Prowlarr backup, anything else is read as a sabnzbd.ini)
//!               └─► plan against the config the writer holds   ─► the two lists, nothing written
//!   Import ─► the file is claimed (renamed, so a second use finds nothing), read again, planned
//!             against the file as it is now and written, all on the writer's thread; then removed
//! ```
//!
//! The file is hostile input: its size is capped by the upload, a name in it is never a path, the
//! backup's database is copied under the import folder and not the system's temporary folder, and
//! the importer's own limits hold. Every file is removed when it is used, cancelled or an hour old.
//! No secret is in a line of a plan.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use fusenet_config::ConfigFile;
use fusenet_import::{
    COPY_DIR_PREFIX, CategoryIntent, Found, Group, ImportError, InPlace, Intent, Line, Options,
    Origin, Passwords, Plan, Replace, Setting, Target, WebChecks, What, apply_to, plan,
    read_prowlarr_in, read_sabnzbd_bytes, writes_category_dir,
};

use crate::admin;
use crate::category_dir::{CategoryDir, OwnFolders};
use crate::config_writer::{ConfigWriter, ConfigWriterError};
use crate::download_dirs::{WORK_DIR_IN_USE, watch_dir_problem};

/// How long an upload waits for the person to press Import.
const STALE: Duration = Duration::from_secs(3600);
/// The length of a token: 128 bits as lowercase hexadecimal.
const TOKEN_LEN: usize = 32;
/// The largest `sabnzbd.ini` that is read.
const MAX_INI: usize = fusenet_import::configobj::MAX_BYTES;

/// The web UI's password rules, which the importer applies to a password it brings.
pub struct ServerPasswords;

impl Passwords for ServerPasswords {
    fn check(&self, plain: &str) -> Result<(), String> {
        admin::check_password(plain)
    }

    fn hash(&self, plain: &str) -> Result<String, String> {
        admin::hash_password(plain)
    }

    fn matches(&self, plain: &str, stored: &str) -> bool {
        admin::password_matches(plain, stored)
    }
}

/// Where uploads wait.
#[derive(Debug, Clone)]
pub struct Staging {
    dir: PathBuf,
}

impl Staging {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            dir: data_dir.join("import"),
        }
    }

    /// The folder, made private if it is not there, with every upload that is an hour old gone.
    pub fn ready(&self) -> std::io::Result<&Path> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)?;
        self.sweep();
        Ok(&self.dir)
    }

    fn sweep(&self) {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            // Not followed: a link is old or not by its own time, and is removed, not its target.
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let old = meta
                .modified()
                .ok()
                .and_then(|modified| SystemTime::now().duration_since(modified).ok())
                .is_some_and(|age| age >= STALE);
            if !old {
                continue;
            }
            let copy = meta.is_dir()
                && entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.starts_with(COPY_DIR_PREFIX));
            if copy {
                remove_copy(&entry.path());
            } else {
                remove(&entry.path());
            }
        }
    }

    /// Where the upload `token` is, if `token` is one: 32 lowercase hexadecimal digits and a file.
    pub fn path_of(&self, token: &str) -> Option<PathBuf> {
        let well_formed = token.len() == TOKEN_LEN
            && token
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        let path = self.dir.join(token);
        (well_formed && fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file()))
            .then_some(path)
    }

    /// Takes the upload for one use: renamed, so that a second claim finds nothing, and removed
    /// when the claim is dropped.
    pub fn claim(&self, token: &str) -> Option<Claimed> {
        let path = self.path_of(token)?;
        let claimed = path.with_extension("used");
        fs::rename(&path, &claimed).ok()?;
        Some(Claimed(claimed))
    }

    /// Removes the upload `token`, if it is there.
    pub fn discard(&self, token: &str) {
        if let Some(path) = self.path_of(token) {
            remove(&path);
        }
    }

    /// The folder a backup is copied under while it is read.
    pub fn temp(&self) -> &Path {
        &self.dir
    }
}

/// Removes the folder of a backup's copy that a read left: one the process stopped in, before the
/// read could remove it.
fn remove_copy(path: &Path) {
    if let Err(error) = fs::remove_dir_all(path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(%error, "an import file could not be removed");
    }
}

fn remove(path: &Path) {
    if let Err(error) = fs::remove_file(path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(%error, "an import file could not be removed");
    }
}

/// An upload that one use has taken, and removes when it is dropped.
pub struct Claimed(PathBuf);

impl Claimed {
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Claimed {
    fn drop(&mut self) {
        remove(&self.0);
    }
}

/// What a file turned out to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Sabnzbd,
    Prowlarr,
}

impl Source {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Sabnzbd => "SABnzbd settings",
            Self::Prowlarr => "Prowlarr backup",
        }
    }
}

/// Reads the upload: a zip is a Prowlarr backup, and any other file is read as a `sabnzbd.ini`.
/// Blocking. The refusal is a sentence for the page, and names the file by `shown`, never by
/// where it is kept. Why a file is not a `sabnzbd.ini` is parser text, which goes to the log.
pub fn read(
    path: &Path,
    shown: &str,
    data_dir: &Path,
    temp: &Path,
) -> Result<(Source, Vec<Found>), String> {
    let mut head = [0u8; 4];
    let mut file =
        File::open(path).map_err(|error| format!("The file cannot be read: {error}."))?;
    let read = file
        .read(&mut head)
        .map_err(|error| format!("The file cannot be read: {error}."))?;
    if read == 4 && head[..2] == *b"PK" {
        let found = read_prowlarr_in(path, temp).map_err(|error| refused(&error, path, shown))?;
        return Ok((Source::Prowlarr, found));
    }
    let mut bytes = head[..read].to_vec();
    file.take(MAX_INI as u64 + 1 - read as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("The file cannot be read: {error}."))?;
    read_sabnzbd_bytes(&bytes, data_dir)
        .map(|found| (Source::Sabnzbd, found))
        .map_err(|error| {
            tracing::debug!(%error, "an import file is not a sabnzbd.ini");
            "This is not a sabnzbd.ini or a Prowlarr backup.".to_owned()
        })
}

/// What the importer said of a file, with the place the server keeps it replaced by the name the
/// person gave it.
fn refused(error: &ImportError, path: &Path, shown: &str) -> String {
    error
        .to_string()
        .replace(&path.display().to_string(), shown)
}

/// What the importer would do with `found` against the settings file as the writer holds it:
/// every line, and whether anything would be written.
#[derive(Debug, Clone)]
pub struct Planned {
    pub lines: Vec<Line>,
    pub changes: bool,
}

/// Plans `found` against the file as the writer holds it. `work_dir_in_use` says that jobs have
/// their files in the work folder, so a new one is refused as Settings, Downloads refuses it.
pub async fn preview(
    writer: &ConfigWriter,
    found: Vec<Found>,
    replace: Replace,
    work_dir_in_use: bool,
) -> Result<Planned, String> {
    let looked = look(writer, &found, replace).await?;
    let planned = writer
        .inspect(move |file| {
            planned(file, found, replace, work_dir_in_use, &looked).map(|plan| Planned {
                changes: plan.changes_anything(),
                lines: plan.lines,
            })
        })
        .await
        .map_err(writer_said)?;
    planned.map_err(|error| error.to_string())
}

/// Plans `found` against the file as it is when the writer gets to it, and writes the plan.
pub async fn import(
    writer: &ConfigWriter,
    found: Vec<Found>,
    replace: Replace,
    work_dir_in_use: bool,
) -> Result<InPlace, String> {
    let looked = look(writer, &found, replace).await?;
    let done = writer
        .run(move |file| {
            Ok(planned(file, found, replace, work_dir_in_use, &looked)
                .and_then(|plan| apply_to(plan, file, &ServerPasswords)))
        })
        .await
        .map_err(writer_said)?;
    done.map_err(|error| error.to_string())
}

/// The plan of a web session's import: what `config.toml` alone may set is left out, a
/// category's folder is checked as Settings, Categories checks it, and the work and watched
/// folders as Settings, Downloads checks them.
fn planned(
    file: &ConfigFile,
    found: Vec<Found>,
    replace: Replace,
    work_dir_in_use: bool,
    looked: &Looked,
) -> Result<Plan, ImportError> {
    let target = Target::existing(file)?;
    let checks = SessionChecks {
        looked,
        work_dir_in_use,
    };
    let options = Options {
        replace,
        origin: Origin::Web(&checks),
    };
    Ok(plan(found, &target, &options, &ServerPasswords))
}

/// What the disk says of each category folder the import would write and each watched folder it
/// names. The plan runs on the writer's thread, which every write of the config waits on, so the
/// disk is looked at before it, away from that thread: a mount that hangs holds this request only.
/// A full folder is probed by a file made in it and removed, so a folder the plan keeps, or does
/// not write without Replace, is not probed.
#[derive(Default)]
struct Looked {
    categories: HashMap<String, Result<(), String>>,
    watch: HashMap<String, Option<String>>,
}

async fn look(writer: &ConfigWriter, found: &[Found], replace: Replace) -> Result<Looked, String> {
    let mut looked = Looked::default();
    let mut absolute = Vec::new();
    for item in found {
        match &item.what {
            What::Take(Intent::Category(CategoryIntent {
                name,
                dir: Some(dir),
                ..
            })) => match CategoryDir::parse(dir) {
                Ok(CategoryDir::Absolute(path)) => {
                    absolute.push((name.clone(), dir.clone(), path));
                }
                parsed => {
                    let verdict = parsed.map(|_| ()).map_err(|refusal| refusal.to_string());
                    looked.categories.insert(dir.clone(), verdict);
                }
            },
            What::Take(Intent::Setting(Setting::WatchDir(dir))) => {
                let problem = watch_dir_problem(writer, dir).await;
                looked.watch.insert(dir.clone(), problem);
            }
            _ => {}
        }
    }
    if absolute.is_empty() {
        return Ok(looked);
    }
    let (own, written) = writer
        .inspect(move |file| {
            let dirs = crate::settings::Dirs::read(file);
            let own = OwnFolders {
                work: dirs.work,
                data: file.data_dir().to_owned(),
                complete: dirs.complete,
            };
            let replace = replace.allows(Group::Categories);
            absolute
                .retain(|(name, dir, _)| writes_category_dir(file.settings(), name, dir, replace));
            (own, absolute)
        })
        .await
        .map_err(writer_said)?;
    let probed = tokio::task::spawn_blocking(move || {
        written
            .into_iter()
            .map(|(_, dir, path)| (dir, path.probe(&own).map_err(|refusal| refusal.to_string())))
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|_| "fusenet could not look at the folders the file names.".to_owned())?;
    looked.categories.extend(probed);
    Ok(looked)
}

/// The checks of Settings, Categories and Settings, Downloads, answered from what was looked at.
struct SessionChecks<'a> {
    looked: &'a Looked,
    work_dir_in_use: bool,
}

fn unlooked(dir: &str) -> String {
    format!("fusenet cannot look at the folder {dir}.")
}

impl WebChecks for SessionChecks<'_> {
    fn category_folder(&self, dir: &str) -> Result<(), String> {
        self.looked
            .categories
            .get(dir)
            .cloned()
            .unwrap_or_else(|| Err(unlooked(dir)))
    }

    fn setting(&self, setting: &Setting) -> Result<(), String> {
        match setting {
            Setting::WorkDir(_) if self.work_dir_in_use => Err(WORK_DIR_IN_USE.to_owned()),
            Setting::WatchDir(dir) => match self.looked.watch.get(dir) {
                Some(None) => Ok(()),
                Some(Some(problem)) => Err(problem.clone()),
                None => Err(unlooked(dir)),
            },
            _ => Ok(()),
        }
    }
}

fn writer_said(error: ConfigWriterError) -> String {
    match error {
        ConfigWriterError::Write(fusenet_config::WriteError::Changed { .. }) => {
            "config.toml was changed outside fusenet. Reload it on Settings, then try again."
                .to_owned()
        }
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download_dirs::held::Hold;
    use crate::download_dirs::tests::{PATIENCE, a_write_completes, writer};
    use crate::store::testing::TempDir;

    /// A category folder that hangs when the import probes it holds the Import page's request,
    /// not the config writer: every other write goes on meanwhile.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_config_write_completes_while_the_probe_of_a_category_folder_hangs() {
        let dir = TempDir::new("import-held");
        let places = TempDir::new("import-held-places");
        let folder = places.path().join("shows");
        fs::create_dir(&folder).unwrap();
        let writer = writer(dir.path());
        let ini = format!(
            "[categories]\n[[shows]]\nname = shows\ndir = {}\n",
            folder.display()
        );
        let found = read_sabnzbd_bytes(ini.as_bytes(), dir.path()).unwrap();
        let hold = Hold::new(&folder);
        let previewing = {
            let writer = writer.clone();
            tokio::spawn(async move { preview(&writer, found, Replace::NONE, false).await })
        };
        tokio::time::timeout(PATIENCE, hold.reached())
            .await
            .expect("the probe never came to the folder");
        a_write_completes(&writer).await;
        assert!(!previewing.is_finished(), "the probe was not held");
        drop(hold);
        let planned = previewing.await.unwrap().unwrap();
        assert!(planned.changes, "{:?}", planned.lines);
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("fusenet-staging-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn only_a_token_of_32_lowercase_hex_digits_names_a_file() {
        let data = scratch("tokens");
        let staging = Staging::new(&data);
        staging.ready().unwrap();
        let token = "0123456789abcdef0123456789abcdef";
        fs::write(staging.temp().join(token), b"x").unwrap();
        fs::write(data.join("secret"), b"x").unwrap();
        assert!(staging.path_of(token).is_some());
        for bad in [
            "../secret",
            "0123456789ABCDEF0123456789ABCDEF",
            "0123456789abcdef0123456789abcde",
            "0123456789abcdef0123456789abcdef0",
            "0123456789abcdef0123456789abcdeg",
            "",
            "/etc/passwd",
        ] {
            assert!(staging.path_of(bad).is_none(), "{bad:?}");
        }
        fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn a_claim_is_for_one_use_and_the_file_goes_with_it() {
        let data = scratch("claim");
        let staging = Staging::new(&data);
        staging.ready().unwrap();
        let token = "0123456789abcdef0123456789abcdef";
        fs::write(staging.temp().join(token), b"x").unwrap();
        let claimed = staging.claim(token).unwrap();
        assert!(staging.claim(token).is_none(), "a second use finds nothing");
        assert!(staging.path_of(token).is_none());
        assert!(claimed.path().exists());
        drop(claimed);
        assert_eq!(fs::read_dir(staging.temp()).unwrap().count(), 0);
        fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn the_folder_is_private_and_an_old_upload_is_swept() {
        use std::os::unix::fs::PermissionsExt;
        let data = scratch("sweep");
        let staging = Staging::new(&data);
        let dir = staging.ready().unwrap().to_owned();
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let old = dir.join("0123456789abcdef0123456789abcdef");
        let new = dir.join("fedcba9876543210fedcba9876543210");
        fs::write(&old, b"x").unwrap();
        fs::write(&new, b"x").unwrap();
        let hours_ago = SystemTime::now() - Duration::from_secs(2 * 3600);
        File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(hours_ago)
            .unwrap();
        staging.ready().unwrap();
        assert!(!old.exists() && new.exists());
        fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn a_backup_copy_left_by_a_read_that_never_finished_is_swept_when_an_hour_old() {
        let data = scratch("sweep-copy");
        let staging = Staging::new(&data);
        let dir = staging.ready().unwrap().to_owned();
        let left = dir.join("fusenet-import-0123456789abcdef");
        fs::create_dir(&left).unwrap();
        fs::write(left.join("prowlarr.db"), b"every key of the backup").unwrap();
        let fresh = dir.join("fusenet-import-fedcba9876543210");
        fs::create_dir(&fresh).unwrap();
        fs::write(fresh.join("prowlarr.db"), b"a read under way").unwrap();
        let hours_ago = SystemTime::now() - Duration::from_secs(2 * 3600);
        File::open(&left).unwrap().set_modified(hours_ago).unwrap();
        staging.ready().unwrap();
        assert!(!left.exists(), "the stale copy and the keys in it are gone");
        assert!(
            fresh.join("prowlarr.db").exists(),
            "a read under way keeps its copy"
        );
        fs::remove_dir_all(&data).unwrap();
    }
}
