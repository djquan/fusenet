//! What a caller asks of one job.

use std::path::PathBuf;

/// How far the engine takes a job after the download.
///
/// Every mode but [`DownloadOnly`](Self::DownloadOnly) leaves the PAR2 recovery volumes unfetched
/// until verification finds damage, and then fetches only as many as the damage needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PostProcess {
    /// Fetch every file, PAR2 recovery volumes included, and stop. Missing articles are
    /// reported, never fatal.
    DownloadOnly,
    /// Download, then verify against PAR2. Damage fails the job and the files stay in the work
    /// directory.
    Verify,
    /// Download, verify, and repair from PAR2. PAR2 files are not in the output.
    Repair,
    /// Download, verify, repair and unpack. Neither PAR2 files nor the archive volumes that were
    /// unpacked are in the output.
    #[default]
    Unpack,
}

/// What a caller asks of one job.
#[derive(Debug, Clone)]
pub struct JobOptions {
    /// The files land in `<output_dir>/<job name>/`.
    pub output_dir: PathBuf,
    /// The job's name. Without it the NZB's `title` is used, then the stem of
    /// [`source_name`](Self::source_name), then a name made from the job id.
    pub name: Option<String>,
    /// The NZB's file name, if it has one. It supplies the job name and a `{{password}}`.
    pub source_name: Option<String>,
    /// Archive passwords, tried in order before the NZB's `password` metas, which come in
    /// their order, and last a `{{password}}` in the file name.
    pub passwords: Vec<String>,
    /// How far to take the job.
    pub post_process: PostProcess,
    /// Keep the intermediate files (PAR2 data, archive volumes) in the output.
    pub keep_intermediates: bool,
    /// Unpack the RAR sets of the post while they are still downloading, one at a time, when
    /// the NZB's names or its PAR2 data show which files are their volumes, and use the result
    /// of each set only if the download and PAR2 find nothing wrong with its volumes. Otherwise
    /// that set is unpacked after the download as usual, so this changes how long the job takes
    /// and never what it makes. Only [`PostProcess::Unpack`] unpacks. Default `true`.
    pub direct_unpack: bool,
    /// Start writing each unpacked file to the disk while it is being unpacked, on a thread of
    /// its own, and end the job only once those writes are done. A caller that syncs the results
    /// when the job ends, to know they are on the disk, then finds them there already, instead
    /// of waiting for the disk to write everything at once. The unpacking never waits for the
    /// disk. Without it the kernel writes the files when it chooses, and the job ends sooner.
    /// Default `false`.
    pub write_back: bool,
}

impl JobOptions {
    /// Options that put the result under `output_dir` and leave everything else at its default.
    pub fn new(output_dir: impl Into<PathBuf>) -> Self {
        Self {
            output_dir: output_dir.into(),
            name: None,
            source_name: None,
            passwords: Vec::new(),
            post_process: PostProcess::default(),
            keep_intermediates: false,
            direct_unpack: true,
            write_back: false,
        }
    }
}
