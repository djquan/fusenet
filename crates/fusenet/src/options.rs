//! What a caller asks of one job.

use std::path::PathBuf;

/// How far the engine takes a job after the download.
///
/// Only the download exists yet. A job that asks for more still downloads, skips the PAR2
/// recovery volumes it could not use, and says so with
/// [`JobWarning::PostProcessingUnavailable`](crate::JobWarning::PostProcessingUnavailable).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PostProcess {
    /// Fetch every file, PAR2 recovery volumes included, and stop. Missing articles are
    /// reported, never fatal.
    DownloadOnly,
    /// Download, then verify against PAR2.
    Verify,
    /// Download, verify, and repair from PAR2.
    Repair,
    /// Download, verify, repair and unpack.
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
    /// The archive password. Without it the NZB's `password` meta is used, then a `{{password}}`
    /// in the file name. Only unpacking uses it, and unpacking does not exist yet.
    pub password: Option<String>,
    /// How far to take the job.
    pub post_process: PostProcess,
    /// Keep the intermediate files (PAR2 data, archive volumes) in the output. No stage deletes
    /// them yet, so this has no effect yet.
    pub keep_intermediates: bool,
}

impl JobOptions {
    /// Options that put the result under `output_dir` and leave everything else at its default.
    pub fn new(output_dir: impl Into<PathBuf>) -> Self {
        Self {
            output_dir: output_dir.into(),
            name: None,
            source_name: None,
            password: None,
            post_process: PostProcess::default(),
            keep_intermediates: false,
        }
    }
}
