//! Repair over real files in a temporary directory, and a ready-made recovery set to repair.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use fusenet_par2::{FileDescription, RecoverySet, RepairStorage, scan};
use rayon::prelude::*;

use super::{Built, encoder};

static NEXT: AtomicU32 = AtomicU32::new(0);

/// A directory under the system temp dir, removed on drop.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "fusenet-par2-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The directory of a download: input files by name under `root`, recovery volumes at
/// `volumes[source]`. It records every handle it hands out.
pub struct DirStorage {
    pub root: PathBuf,
    pub volumes: Vec<PathBuf>,
    pub inputs_opened: Vec<String>,
    pub outputs_opened: Vec<String>,
    pub volumes_opened: Vec<usize>,
}

impl DirStorage {
    pub fn new(root: &Path, volumes: Vec<PathBuf>) -> Self {
        Self {
            root: root.to_path_buf(),
            volumes,
            inputs_opened: Vec::new(),
            outputs_opened: Vec::new(),
            volumes_opened: Vec::new(),
        }
    }
}

impl RepairStorage for DirStorage {
    type Reader = File;
    type Writer = File;

    fn open_input(&mut self, file: &FileDescription) -> io::Result<Option<File>> {
        self.inputs_opened.push(file.name.clone());
        match File::open(self.root.join(&file.name)) {
            Ok(f) => Ok(Some(f)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn open_output(&mut self, file: &FileDescription) -> io::Result<File> {
        self.outputs_opened.push(file.name.clone());
        let path = self.root.join(&file.name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        f.set_len(file.length)?;
        Ok(f)
    }

    fn open_recovery(&mut self, source: usize) -> io::Result<File> {
        self.volumes_opened.push(source);
        File::open(&self.volumes[source])
    }
}

/// A recovery set with real recovery data on disk: the input files under `dir`, and
/// `volume_count` PAR2 volumes that split the recovery slices of `exponents` between them, each
/// starting with a copy of the index as `par2` writes them.
pub struct World {
    pub dir: TempDir,
    pub built: Built,
    pub set: RecoverySet,
    pub volumes: Vec<PathBuf>,
}

impl World {
    pub fn new(
        slice_size: u64,
        files: &[(&str, Vec<u8>)],
        exponents: &[u32],
        volume_count: usize,
    ) -> Self {
        let dir = TempDir::new("world");
        let built = Built::new(slice_size, files);
        for f in &built.files {
            let path = dir.path().join(&f.name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, &f.data).unwrap();
        }
        let datas: Vec<&[u8]> = built.files.iter().map(|f| &f.data[..]).collect();
        let size = usize::try_from(slice_size).unwrap();
        let mut bodies: Vec<Vec<u8>> = vec![built.index(); volume_count];
        let packets: Vec<Vec<u8>> = exponents
            .par_iter()
            .map(|&e| built.recovery_with_data(e, &encoder::recovery_data(size, &datas, e)))
            .collect();
        for (i, packet) in packets.iter().enumerate() {
            bodies[i * volume_count / exponents.len().max(1)].extend_from_slice(packet);
        }
        let mut volumes = Vec::new();
        let mut scans = Vec::new();
        for (i, body) in bodies.iter().enumerate() {
            let path = dir.path().join(format!("set.vol{i}.par2"));
            fs::write(&path, body).unwrap();
            scans.push(scan(&mut File::open(&path).unwrap()).unwrap());
            volumes.push(path);
        }
        let set = RecoverySet::from_scans(scans).unwrap();
        Self {
            dir,
            built,
            set,
            volumes,
        }
    }

    pub fn storage(&self) -> DirStorage {
        DirStorage::new(self.dir.path(), self.volumes.clone())
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// The damage report of the files as they are on disk now.
    pub fn report(&self) -> fusenet_par2::DamageReport {
        self.set
            .verify_with(|f| match File::open(self.path(&f.name)) {
                Ok(file) => Ok(fusenet_par2::Source::Read(file)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(fusenet_par2::Source::Missing),
                Err(e) => Err(e),
            })
            .unwrap()
    }
}
