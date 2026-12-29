//! Compare an observed library with the catalogue, without opening videos or changing files.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

use fusenet_tv::{
    Quality, Resolution, Source,
    release::{Numbering, parse},
};
use rustix::fs::FileType;

use super::{INCOMING, REPLACED, files, inventory, scan};
use crate::store::{LibraryKind, audit::Catalogue};

pub(crate) enum Problem {
    Missing,
    Link,
    Changed {
        was: u64,
        now: u64,
    },
    Empty,
    Duplicate(PathBuf),
    Unrecognized,
    Quality {
        recorded: Quality,
        named: Quality,
        target: Option<Resolution>,
    },
    Import {
        reason: Option<String>,
        tries: u32,
    },
}

pub(crate) struct Finding {
    pub path: String,
    pub title: Option<i64>,
    pub preview: Option<String>,
    pub problem: Problem,
}

pub(crate) struct Report {
    pub checked: usize,
    pub partial: bool,
    pub findings: Vec<Finding>,
}

#[derive(Default)]
struct Disk {
    folders: HashSet<String>,
    videos: BTreeMap<PathBuf, u64>,
    links: BTreeSet<PathBuf>,
    partial: bool,
}

fn folder_of(path: &Path) -> Option<&str> {
    let mut parts = path.iter();
    let first = parts.next()?.to_str()?;
    parts.next().map(|_| first)
}

impl Disk {
    fn read(root: &Path, known: &Catalogue) -> io::Result<Self> {
        let mut disk = Self::default();
        let mut left = inventory::ENTRIES;
        let complete = inventory::walk(root, &mut left, |path, info| {
            let name = path.file_name().unwrap_or_default();
            if name.as_encoded_bytes().starts_with(b".") || known.other_folders.contains(path) {
                return false;
            }
            match FileType::from_raw_mode(info.st_mode) {
                FileType::Directory => {
                    if path.parent() == Some(Path::new(""))
                        && let Some(folder) = name.to_str().filter(|n| scan::importable(n))
                    {
                        disk.folders.insert(folder.to_owned());
                    }
                    return true;
                }
                FileType::RegularFile if files::video_extension(path).is_some() => {
                    let size = u64::try_from(info.st_size).unwrap_or_default();
                    let relative = folder_of(path)
                        .and_then(|folder| path.strip_prefix(folder).ok())
                        .unwrap_or(path);
                    if !files::is_sample(relative, size) || known.files.contains_key(path) {
                        disk.videos.insert(path.to_owned(), size);
                    }
                }
                FileType::Symlink => {
                    disk.links.insert(path.to_owned());
                }
                _ => {}
            }
            false
        })?;
        disk.partial = !complete;

        if !known.files.is_empty()
            && disk.folders.is_empty()
            && disk.videos.is_empty()
            && !files::is_folder(&root.join(INCOMING).join(REPLACED))
        {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(disk)
    }
}

fn mismatch(recorded: Quality, named: Quality, target: Option<Resolution>) -> bool {
    let r = recorded.resolution;
    let n = named.resolution;
    let stated = if n == Resolution::Unknown { r } else { n };
    (r != Resolution::Unknown && n != Resolution::Unknown && r != n)
        || (recorded.source != Source::Unknown
            && named.source != Source::Unknown
            && recorded.source != named.source)
        || (stated != Resolution::Unknown && target.is_some_and(|t| stated < t))
}

pub(crate) fn check(root: &Path, kind: LibraryKind, known: Catalogue) -> io::Result<Report> {
    let mut disk = Disk::read(root, &known)?;
    // If both catalogues claim a folder, an omission cannot prove that a video went missing.
    let shared_titles: HashSet<_> = known
        .other_folders
        .iter()
        .filter_map(|p| p.iter().next()?.to_str())
        .collect();
    disk.partial |= shared_titles
        .iter()
        .any(|name| known.titles.contains_key(*name));
    let mut findings = Vec::new();
    let finding = |folder: Option<&str>, path: String, problem| Finding {
        path,
        title: folder.and_then(|f| known.titles.get(f)).map(|t| t.id),
        preview: if disk.partial || known.partial || matches!(problem, Problem::Link) {
            None
        } else {
            folder
                .filter(|f| disk.folders.contains(*f) && !shared_titles.contains(*f))
                .map(str::to_owned)
        },
        problem,
    };
    for import in known.imports {
        findings.push(finding(
            Some(&import.folder),
            import.release,
            Problem::Import {
                reason: import.reason,
                tries: import.tries,
            },
        ));
    }

    // Manual assignments take precedence over what the filename suggests. Several
    // episodes may share a single path, and that path is checked once.
    let mut copies = HashMap::new();
    let movies = kind == LibraryKind::Movies;
    for (path, file) in &known.files {
        let folder = folder_of(path);
        let issue = |problem| finding(folder, path.display().to_string(), problem);
        let Some(&size) = disk.videos.get(path) else {
            if path.ancestors().any(|part| disk.links.contains(part)) {
                findings.push(issue(Problem::Link));
            } else if !disk.partial {
                findings.push(issue(Problem::Missing));
            }
            continue;
        };
        if size == 0 {
            findings.push(issue(Problem::Empty));
            continue;
        }
        if let Some(was) = file.size.filter(|n| *n != size) {
            findings.push(issue(Problem::Changed { was, now: size }));
        }
        let target = folder
            .and_then(|f| known.titles.get(f))
            .and_then(|t| t.target);
        let named = scan::quality(path, movies);
        if mismatch(file.quality, named, target) {
            findings.push(issue(Problem::Quality {
                recorded: file.quality,
                named,
                target,
            }));
        }
        if movies {
            copies.insert((folder, None), path);
        } else {
            for episode in &file.episodes {
                copies.insert((folder, Some(*episode)), path);
            }
        }
    }
    let mut partial = disk.partial || known.partial;
    if !known.partial {
        for (path, &size) in &disk.videos {
            if known.files.contains_key(path) {
                continue;
            }
            let folder = folder_of(path);
            let mut duplicate = None;
            if size > 0 && folder.is_some() {
                if movies {
                    let existing = *copies.entry((folder, None)).or_insert(path);
                    duplicate = (existing != path).then_some(existing);
                } else if let Some(Numbering::Episodes { season, episodes }) = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .and_then(parse)
                    .map(|r| r.numbering)
                {
                    for number in episodes {
                        if copies.len() >= inventory::ENTRIES {
                            partial = true;
                            break;
                        }
                        let existing = *copies
                            .entry((folder, Some((season, number))))
                            .or_insert(path);
                        if existing != path {
                            duplicate = Some(existing);
                        }
                    }
                }
            }
            let problem = match duplicate {
                Some(other) => Problem::Duplicate(other.clone()),
                None if size == 0 => Problem::Empty,
                None => Problem::Unrecognized,
            };
            findings.push(finding(folder, path.display().to_string(), problem));
        }
    }
    Ok(Report {
        checked: disk.videos.len(),
        partial,
        findings,
    })
}
