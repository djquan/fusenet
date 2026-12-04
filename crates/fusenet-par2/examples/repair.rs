//! Verifies and repairs a PAR2 set in a directory, the work `par2 repair` does, and prints the
//! time of each phase. `benches/par2_turbo_compare.py` times it against par2cmdline-turbo.
//!
//! ```sh
//! cargo run --release -p fusenet-par2 --example repair -- <dir> [--memory-mib N] [--chunk-kib N] [--kernel NAME]
//! ```
//!
//! Every file in `<dir>` that starts like a PAR2 file is scanned as a volume of the one set.

use std::error::Error;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Instant;

use rayon::prelude::*;

use fusenet_par2::{
    DamageReport, FileDescription, RecoverySet, RepairOptions, RepairStorage, Source,
    looks_like_par2, scan,
};

struct Dir {
    root: PathBuf,
    volumes: Vec<PathBuf>,
}

impl RepairStorage for Dir {
    type Reader = File;
    type Writer = File;

    fn open_input(&mut self, file: &FileDescription) -> io::Result<Option<File>> {
        open_existing(&self.root.join(&file.name))
    }

    fn open_output(&mut self, file: &FileDescription) -> io::Result<File> {
        let f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.root.join(&file.name))?;
        f.set_len(file.length)?;
        Ok(f)
    }

    fn open_recovery(&mut self, source: usize) -> io::Result<File> {
        File::open(&self.volumes[source])
    }
}

fn open_existing(path: &Path) -> io::Result<Option<File>> {
    match File::open(path) {
        Ok(f) => Ok(Some(f)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn verify(set: &RecoverySet, root: &Path) -> Result<DamageReport, Box<dyn Error>> {
    Ok(set.verify_with(|f| {
        Ok(open_existing(&root.join(&f.name))?.map_or(Source::Missing, Source::Read))
    })?)
}

/// CPU seconds this process has used, user and system, where `/proc` tells; 0 elsewhere.
fn cpu_seconds() -> f64 {
    let Ok(stat) = fs::read_to_string("/proc/self/stat") else {
        return 0.0;
    };
    // Fields after the command name, which is in parentheses and may hold spaces: utime and
    // stime are the 12th and 13th, in clock ticks of 1/100 s on Linux.
    let after = stat.rsplit_once(") ").map_or("", |(_, rest)| rest);
    let ticks: u64 = after
        .split(' ')
        .skip(11)
        .take(2)
        .filter_map(|f| f.parse::<u64>().ok())
        .sum();
    ticks as f64 / 100.0
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let root = PathBuf::from(args.next().ok_or("usage: repair <dir> [options]")?);
    let mut options = RepairOptions::default();
    while let Some(flag) = args.next() {
        let value = args.next().ok_or("missing value")?;
        match flag.as_str() {
            "--memory-mib" => options.memory_limit = value.parse::<usize>()? << 20,
            "--chunk-kib" => options.chunk_size = value.parse::<usize>()? << 10,
            "--kernel" => {
                if !fusenet_par2::fuzzing::force_kernel(Some(&value)) {
                    return Err(format!("no kernel {value} here").into());
                }
            }
            _ => return Err(format!("unknown option {flag}").into()),
        }
    }
    println!(
        "kernel {}, memory limit {} MiB, chunk {} KiB, threads {}",
        fusenet_par2::fuzzing::selected_kernel(),
        options.memory_limit >> 20,
        options.chunk_size >> 10,
        rayon::current_num_threads()
    );

    let all = Instant::now();
    let mut volumes = Vec::new();
    for entry in fs::read_dir(&root)? {
        let path = entry?.path();
        let mut head = [0u8; 8];
        let n = File::open(&path)?.read(&mut head)?;
        if looks_like_par2(&head[..n]) {
            volumes.push(path);
        }
    }
    volumes.sort();
    let started = Instant::now();
    let scans = volumes
        .par_iter()
        .map(|v| {
            let mut file = File::open(v).map_err(|e| e.to_string())?;
            scan(&mut file).map_err(|e| e.to_string())
        })
        .collect::<Result<Vec<_>, _>>()?;
    let set = RecoverySet::from_scans(scans)?;
    println!("scan    {:8.3} s", started.elapsed().as_secs_f64());

    let started = Instant::now();
    let before = verify(&set, &root)?;
    println!(
        "verify  {:8.3} s  {} slices lost of {}, {} blocks available",
        started.elapsed().as_secs_f64(),
        before.blocks_needed,
        set.total_slices(),
        before.blocks_available
    );

    let started = Instant::now();
    let plan = set.plan_repair(&before)?;
    println!("plan    {:8.3} s", started.elapsed().as_secs_f64());

    let started = Instant::now();
    let cpu = cpu_seconds();
    let mut storage = Dir {
        root: root.clone(),
        volumes,
    };
    let stats = set.repair(&plan, &mut storage, &options)?;
    println!(
        "repair  {:8.3} s  {} slices rebuilt, {:.1} CPU s",
        started.elapsed().as_secs_f64(),
        stats.slices_repaired,
        cpu_seconds() - cpu
    );

    let started = Instant::now();
    let after = verify(&set, &root)?;
    println!("verify  {:8.3} s", started.elapsed().as_secs_f64());
    println!("total   {:8.3} s", all.elapsed().as_secs_f64());
    if after.blocks_needed != 0 {
        return Err("still damaged after repair".into());
    }
    Ok(())
}
