use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use super::*;

#[path = "../../../fusenet-cli/tests/support/stored_zip.rs"]
mod stored_zip;

use stored_zip::{Entry, stored_zip};

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let mut random = [0u8; 6];
        getrandom::fill(&mut random).unwrap();
        let suffix: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let dir = std::env::temp_dir().join(format!("fusenet-backup-test-{name}-{suffix}"));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Opens with the scratch folder as the place the copy is made, so what is left over is seen.
fn open_in(scratch: &Scratch, path: &Path) -> Result<Backup, ImportError> {
    open_with(
        path,
        &Limits {
            temp: scratch.0.clone(),
            ..Limits::default()
        },
    )
}

fn import_folders(scratch: &Scratch) -> Vec<PathBuf> {
    fs::read_dir(&scratch.0)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("fusenet-import-")
        })
        .map(|e| e.path())
        .collect()
}

const XML: &[u8] = b"<Config><ApiKey>abc</ApiKey></Config>";

fn fixture_zip() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/import/prowlarr/prowlarr_backup_v3.1.0.5799_2026.12.06_21.25.36.zip")
}

fn error_text(result: Result<Backup, ImportError>) -> String {
    result.unwrap_err().to_string()
}

#[test]
fn the_fixture_zip_gives_its_database_and_its_config_xml() {
    let backup = open(&fixture_zip()).unwrap();
    assert!(
        fs::read(&backup.db)
            .unwrap()
            .starts_with(b"SQLite format 3\0"),
        "the database is copied whole"
    );
    let xml = backup.config_xml.as_deref().unwrap();
    assert!(
        xml.contains("<ApiKey>abcdef0123456789abcdef0123456789</ApiKey>"),
        "{xml}"
    );
}

#[test]
fn the_copy_is_in_a_folder_only_this_user_can_use_and_it_goes_when_the_backup_does() {
    let backup = open(&fixture_zip()).unwrap();
    let dir = backup.db.parent().unwrap().to_owned();
    assert_eq!(
        fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&backup.db).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(
        dir.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("fusenet-import-")
    );
    drop(backup);
    assert!(!dir.exists());
}

#[test]
fn a_folder_that_holds_the_files_is_a_backup_too() {
    let scratch = Scratch::new("folder");
    scratch.file("b/prowlarr.db", b"SQLite format 3\0 and more");
    scratch.file("b/config.xml", XML);
    scratch.file("b/prowlarr.db-wal", b"log");
    let backup = open(&scratch.0.join("b")).unwrap();
    assert_eq!(fs::read(&backup.db).unwrap(), b"SQLite format 3\0 and more");
    assert_eq!(
        backup.config_xml.as_deref(),
        Some(std::str::from_utf8(XML).unwrap())
    );
    assert_eq!(
        fs::read(backup.db.with_file_name("prowlarr.db-wal")).unwrap(),
        b"log"
    );
}

#[test]
fn a_folder_without_a_config_xml_is_a_backup_without_a_key() {
    let scratch = Scratch::new("folder-no-xml");
    scratch.file("b/prowlarr.db", b"db");
    assert!(open(&scratch.0.join("b")).unwrap().config_xml.is_none());
}

#[test]
fn a_folder_with_no_database_is_not_a_backup() {
    let scratch = Scratch::new("folder-empty");
    scratch.file("b/config.xml", XML);
    let message = error_text(open(&scratch.0.join("b")));
    assert!(
        message.contains("has no prowlarr.db") && message.contains("not a Prowlarr backup"),
        "{message}"
    );
}

#[test]
fn a_database_that_is_a_link_is_refused_so_a_folder_cannot_name_another_file() {
    let scratch = Scratch::new("folder-link");
    let secret = scratch.file("elsewhere/secret", b"not a database");
    fs::create_dir_all(scratch.0.join("b")).unwrap();
    symlink(&secret, scratch.0.join("b/prowlarr.db")).unwrap();
    let message = error_text(open(&scratch.0.join("b")));
    assert!(message.contains("is not a plain file"), "{message}");
}

#[test]
fn a_config_xml_that_is_a_link_is_not_read() {
    let scratch = Scratch::new("folder-xml-link");
    scratch.file("b/prowlarr.db", b"db");
    let secret = scratch.file("elsewhere/secret", b"<ApiKey>stolen</ApiKey>");
    symlink(&secret, scratch.0.join("b/config.xml")).unwrap();
    assert!(open(&scratch.0.join("b")).unwrap().config_xml.is_none());
}

#[test]
fn a_path_that_is_not_there_names_itself_in_the_error() {
    let scratch = Scratch::new("missing");
    let message = error_text(open(&scratch.0.join("nothing.zip")));
    assert!(
        message.contains("nothing.zip") && message.contains("cannot read"),
        "{message}"
    );
}

#[test]
fn a_file_that_is_not_a_zip_is_said_to_be_neither_a_folder_nor_a_zip() {
    let scratch = Scratch::new("not-zip");
    let path = scratch.file("backup.zip", b"this is not a zip file at all");
    let message = error_text(open(&path));
    assert!(
        message.contains("neither a folder nor a zip file"),
        "{message}"
    );
}

#[test]
fn a_zip_with_a_name_that_climbs_out_of_a_folder_is_refused_whole() {
    let scratch = Scratch::new("traversal");
    for bad in [
        "../evil",
        "../../etc/cron.d/evil",
        "/etc/passwd",
        "sub/../../evil",
        "..\\evil",
        "c:\\windows\\evil",
        "ok\0/../evil",
    ] {
        let zip = stored_zip(&[
            Entry::new("prowlarr.db", b"db"),
            Entry::new("config.xml", XML),
            Entry::new(bad, b"x"),
        ]);
        let path = scratch.file("backup.zip", &zip);
        let message = error_text(open_in(&scratch, &path));
        assert!(
            message.contains("could be written outside a folder"),
            "{bad:?}: {message}"
        );
    }
    assert!(!scratch.0.parent().unwrap().join("evil").exists());
    assert!(!scratch.0.join("evil").exists());
}

#[test]
fn a_name_never_decides_where_a_file_goes_a_database_in_a_folder_is_not_the_database() {
    let scratch = Scratch::new("nested");
    let zip = stored_zip(&[
        Entry::new("backup/prowlarr.db", b"db"),
        Entry::new("config.xml", XML),
    ]);
    let message = error_text(open(&scratch.file("backup.zip", &zip)));
    assert!(message.contains("has no prowlarr.db"), "{message}");
}

#[test]
fn a_zip_with_two_databases_gives_one_of_them_and_never_both() {
    let scratch = Scratch::new("twice");
    let zip = stored_zip(&[
        Entry::new("prowlarr.db", b"one"),
        Entry::new("prowlarr.db", b"two"),
    ]);
    let backup = open_in(&scratch, &scratch.file("backup.zip", &zip)).unwrap();
    let copied = fs::read(&backup.db).unwrap();
    assert!(copied == b"one" || copied == b"two", "{copied:?}");
}

#[test]
fn a_member_that_claims_to_be_larger_than_a_backup_can_be_is_refused_without_being_read() {
    let scratch = Scratch::new("claims");
    let zip = stored_zip(&[Entry::new("prowlarr.db", b"db").claiming(3 * 1024 * 1024 * 1024 - 1)]);
    let message = error_text(open(&scratch.file("backup.zip", &zip)));
    assert!(
        message.contains("claims to be") && message.contains("bytes"),
        "{message}"
    );
    let zip = stored_zip(&[
        Entry::new("prowlarr.db", b"db"),
        Entry::new("config.xml", b"x").claiming(5_000_000),
    ]);
    let message = error_text(open(&scratch.file("backup.zip", &zip)));
    assert!(
        message.contains("config.xml in the zip claims"),
        "{message}"
    );
}

#[test]
fn a_member_that_is_larger_than_it_claims_is_cut_at_the_limit() {
    let scratch = Scratch::new("liar");
    let limits = Limits {
        db: 1000,
        xml: 1000,
        entries: 10,
        temp: scratch.0.clone(),
    };
    let big = vec![7u8; 5000];
    let zip = stored_zip(&[Entry::new("prowlarr.db", &big).claiming(10)]);
    let path = scratch.file("backup.zip", &zip);
    let message = error_text(open_with(&path, &limits));
    assert!(
        message.contains("larger than") || message.contains("cannot be read"),
        "{message}"
    );
    assert!(import_folders(&scratch).is_empty());
}

#[test]
fn a_folder_with_a_database_over_the_limit_is_refused_and_leaves_nothing_behind() {
    let scratch = Scratch::new("folder-big");
    scratch.file("b/prowlarr.db", &[1u8; 3000]);
    let limits = Limits {
        db: 1000,
        xml: 1000,
        entries: 10,
        temp: scratch.0.clone(),
    };
    let message = error_text(open_with(&scratch.0.join("b"), &limits));
    assert!(message.contains("prowlarr.db is larger than"), "{message}");
}

#[test]
fn a_config_xml_over_the_limit_is_refused() {
    let scratch = Scratch::new("xml-big");
    scratch.file("b/prowlarr.db", b"db");
    scratch.file("b/config.xml", &[b'x'; 3000]);
    let limits = Limits {
        db: 1000,
        xml: 1000,
        entries: 10,
        temp: scratch.0.clone(),
    };
    let message = error_text(open_with(&scratch.0.join("b"), &limits));
    assert!(message.contains("config.xml is larger than"), "{message}");
}

#[test]
fn a_zip_with_more_entries_than_a_backup_has_is_refused() {
    let scratch = Scratch::new("many");
    let names: Vec<String> = (0..6).map(|n| format!("f{n}")).collect();
    let entries: Vec<Entry> = names.iter().map(|n| Entry::new(n, b"x")).collect();
    let path = scratch.file("backup.zip", &stored_zip(&entries));
    let limits = Limits {
        db: 1000,
        xml: 1000,
        entries: 5,
        temp: scratch.0.clone(),
    };
    let message = error_text(open_with(&path, &limits));
    assert!(message.contains("6 entries"), "{message}");
}

#[test]
fn a_zip_with_no_database_says_so() {
    let scratch = Scratch::new("no-db");
    let path = scratch.file("backup.zip", &stored_zip(&[Entry::new("config.xml", XML)]));
    let message = error_text(open(&path));
    assert!(message.contains("has no prowlarr.db"), "{message}");
}

#[test]
fn a_refused_backup_leaves_no_folder_behind() {
    let scratch = Scratch::new("cleanup");
    let bad = scratch.file("bad.zip", &stored_zip(&[Entry::new("../evil", b"x")]));
    let big = scratch.file(
        "big.zip",
        &stored_zip(&[Entry::new("prowlarr.db", &[1u8; 4000])]),
    );
    let tiny = Limits {
        db: 100,
        xml: 100,
        entries: 10,
        temp: scratch.0.clone(),
    };
    assert!(open_in(&scratch, &bad).is_err());
    assert!(open_with(&big, &tiny).is_err());
    assert!(open_in(&scratch, &scratch.0.join("missing.zip")).is_err());
    assert_eq!(import_folders(&scratch), Vec::<PathBuf>::new());
    let backup = open_in(&scratch, &fixture_zip()).unwrap();
    assert_eq!(import_folders(&scratch).len(), 1);
    drop(backup);
    assert_eq!(import_folders(&scratch), Vec::<PathBuf>::new());
}
