//! Reading an `/api` request: the query, then a urlencoded body or multipart fields, merged with
//! the first value winning. What a caller with no valid key can make the server read is bounded
//! before anything is parsed (plan.md, "Reading an `/api` request").
//!
//! ```text
//!   body ──► metered stream ──► multer / urlencoded parser
//!               │  counts every byte, framing included; no valid key yet: 64 KiB in all
//!               │  with no key, a read not done `keyless_time` after its slot was taken ends
//!               │  multipart: one chunk at a time, and at most 64 KiB held that is not a
//!               │  field's or a file's bytes (boundaries, part headers, a preamble)
//!               ▼
//!        413 (cap)   408 (stall)        a valid key lifts the 64 KiB to the body's ceiling
//! ```

use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, header};
use futures_util::{Stream, StreamExt};
use thiserror::Error;
use tokio::io::{AsyncWriteExt, BufWriter};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

use super::key::{Credentials, Presented};

const MIB: u64 = 1024 * 1024;

/// The most file bytes one request may hold, for the API's file parts and for a file the UI
/// uploads: an NZB at the cap, as `Intake` allows it once unzipped.
pub const UPLOAD_CAP: u64 = 100 * MIB;

/// The caps of the body rule. `Default` is the plan's numbers.
#[derive(Debug, Clone)]
pub struct BodyLimits {
    /// A non-file multipart field, before and after the key.
    pub field: usize,
    /// All the non-file fields of one multipart body, after the key too: the plan caps the
    /// fields one at a time, and many small ones would otherwise fill memory.
    pub fields_total: usize,
    /// A urlencoded body.
    pub urlencoded: usize,
    /// Everything read from a body, framing included, until a valid key has been seen.
    pub prekey_total: u64,
    /// The file bytes of one request, after a valid key.
    pub file: u64,
    /// The file parts of one request. `addfile` reads one.
    pub file_parts: usize,
    /// Bodies from callers with no valid key, read at once. As many more callers may wait for a
    /// slot, and the next one gets a 503 at once, so that what a caller with no key holds in
    /// flight is bounded.
    pub keyless_slots: usize,
    /// How long a caller waits for a slot before it gets a 503.
    pub keyless_wait: Duration,
    /// How long a caller with no valid key has to send its whole body, from when it takes its
    /// slot. Without it, four bodies stalled or sent a byte at a time would hold every slot until
    /// their sockets closed.
    pub keyless_time: Duration,
}

impl Default for BodyLimits {
    fn default() -> Self {
        Self {
            field: 64 * 1024,
            fields_total: 1024 * 1024,
            urlencoded: 64 * 1024,
            prekey_total: 64 * 1024,
            file: UPLOAD_CAP,
            file_parts: 4,
            keyless_slots: 4,
            keyless_wait: Duration::from_secs(2),
            keyless_time: Duration::from_secs(10),
        }
    }
}

/// The merged parameters of a request. The first value of a repeated key wins, and a key is
/// present when it is in the set, whatever its value: `mode=` and `apikey=` are present.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Params(Vec<(String, String)>);

impl Params {
    /// The pairs of a query string. Bytes that are not UTF-8 become U+FFFD.
    pub fn from_query(query: Option<&str>) -> Self {
        Self(
            query
                .and_then(|q| serde_urlencoded::from_str::<Vec<(String, String)>>(q).ok())
                .unwrap_or_default(),
        )
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn has(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// Every value of a key that may repeat or hold a comma list, without the blanks:
    /// `a=1&a=2,3` is 1, 2 and 3.
    pub fn list<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.iter()
            .filter(move |(key, _)| *key == name)
            .flat_map(|(_, value)| value.split(','))
            .map(str::trim)
            .filter(|part| !part.is_empty())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    fn push(&mut self, key: String, value: String) {
        self.0.push((key, value));
    }

    fn extend(&mut self, pairs: Vec<(String, String)>) {
        self.0.extend(pairs);
    }
}

/// A file part, streamed to disk. The file is removed when this is dropped, so a handler that
/// refuses the upload, and a request that fails after the part, leave nothing behind. A handler
/// that takes the file calls [`StagedFile::keep`].
#[derive(Debug)]
pub struct StagedFile {
    field: String,
    filename: String,
    path: PathBuf,
    bytes: u64,
    kept: bool,
}

impl StagedFile {
    /// The multipart field name: `name` for Sonarr, `nzbfile` for Headphones.
    pub fn field(&self) -> &str {
        &self.field
    }

    /// The name the client gave the file. It is hostile text: it names a release in the history
    /// and is never part of a path.
    pub fn filename(&self) -> &str {
        &self.filename
    }

    /// Where the bytes are, under the upload directory, flushed and synced.
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Takes the file out of this guard's care, and returns where it is.
    pub fn keep(mut self) -> PathBuf {
        self.kept = true;
        self.path.clone()
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        if !self.kept {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// An `/api` request after the body rule.
#[derive(Debug)]
pub struct Parsed {
    pub params: Params,
    pub presented: Presented,
    pub files: Vec<StagedFile>,
}

/// Why the rule refused to read on.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum Refusal {
    /// A file part came before a key that may upload: 403, `API Key Required` when none was shown
    /// and `API Key Incorrect` when one was.
    #[error("a file part needs a valid key")]
    Forbidden { shown: bool },
    /// A field, a urlencoded body, the file parts or the body before a key went over its cap: 413.
    #[error("the request body is over its limit")]
    TooLarge,
    /// Four other callers with no key are being read, and this one waited its turn or found
    /// four others waiting: 503.
    #[error("too many request bodies are being read")]
    Busy,
    /// A caller with no key did not send its body in time: 408.
    #[error("the request body stalled")]
    Stalled,
    /// The body is not what its `Content-Type` says, or the connection ended in it: 400.
    #[error("the request body is malformed: {0}")]
    Malformed(String),
    /// The upload directory could not take the file: 500.
    #[error("could not stage the upload: {0}")]
    Store(String),
}

/// What happened to the stream between the socket and a parser.
#[derive(Debug, Error)]
enum BodyError {
    #[error("body over its cap")]
    Over,
    #[error("body stalled")]
    Stalled,
    #[error("the connection ended mid-body")]
    Closed,
}

/// The bytes read so far against the most that may be, and whether the reader is still a
/// caller with no valid key. Shared between the stream and the code that parses it.
///
/// `handed` counts the bytes a parser gave back as a field's value or a file's data. The rest of
/// what was read, `used - handed`, is framing the parser holds or has dropped, and may not pass
/// `framing`.
#[derive(Debug)]
struct Budget {
    used: AtomicU64,
    handed: AtomicU64,
    limit: AtomicU64,
    framing: u64,
    deadline: Option<Instant>,
    keyless: AtomicBool,
    over: AtomicBool,
    stalled: AtomicBool,
}

impl Budget {
    /// `deadline` is when a caller with no valid key must have sent its body; `None` for one
    /// with a key.
    fn new(limit: u64, framing: u64, deadline: Option<Instant>) -> Arc<Self> {
        Arc::new(Self {
            used: AtomicU64::new(0),
            handed: AtomicU64::new(0),
            limit: AtomicU64::new(limit),
            framing,
            deadline,
            keyless: AtomicBool::new(deadline.is_some()),
            over: AtomicBool::new(false),
            stalled: AtomicBool::new(false),
        })
    }

    /// A valid key arrived: the body's ceiling in place of the cap before a key, and no deadline
    /// from here on.
    fn lift(&self, ceiling: u64) {
        self.limit.store(ceiling, Ordering::Relaxed);
        self.keyless.store(false, Ordering::Relaxed);
    }

    fn hand(&self, bytes: usize) {
        self.handed.fetch_add(bytes as u64, Ordering::Relaxed);
    }

    fn framing_over(&self) -> bool {
        let used = self.used.load(Ordering::Relaxed);
        used.saturating_sub(self.handed.load(Ordering::Relaxed)) > self.framing
    }

    /// The refusal for an error a parser reports: the stream's own reason if it had one.
    fn refusal(&self, error: impl Display) -> Refusal {
        if self.over.load(Ordering::Relaxed) {
            Refusal::TooLarge
        } else if self.stalled.load(Ordering::Relaxed) {
            Refusal::Stalled
        } else {
            Refusal::Malformed(error.to_string())
        }
    }
}

/// The request body as a stream that counts every byte before a parser sees it, ends with an
/// error when the budget is spent, and, while the caller has no valid key, at its deadline.
///
/// It yields before each chunk, so multer, which pulls a stream for as long as it is ready, takes
/// one chunk at a time and hands its fields' bytes back out before it asks for more. The framing
/// it holds then is `used - handed`, checked before each pull.
fn metered(
    body: Body,
    budget: Arc<Budget>,
) -> impl Stream<Item = Result<Bytes, BodyError>> + Send + 'static {
    let state = (body.into_data_stream(), budget, false);
    futures_util::stream::unfold(state, move |(mut data, budget, failed)| async move {
        if failed {
            return None;
        }
        tokio::task::yield_now().await;
        if budget.framing_over() {
            budget.over.store(true, Ordering::Relaxed);
            return Some((Err(BodyError::Over), (data, budget, true)));
        }
        let deadline = budget
            .deadline
            .filter(|_| budget.keyless.load(Ordering::Relaxed));
        let next = if let Some(deadline) = deadline {
            match tokio::time::timeout_at(deadline, data.next()).await {
                Ok(next) => next,
                Err(_) => {
                    budget.stalled.store(true, Ordering::Relaxed);
                    return Some((Err(BodyError::Stalled), (data, budget, true)));
                }
            }
        } else {
            data.next().await
        };
        let item = match next? {
            Ok(chunk) => {
                let used = budget.used.fetch_add(chunk.len() as u64, Ordering::Relaxed)
                    + chunk.len() as u64;
                if used > budget.limit.load(Ordering::Relaxed) {
                    budget.over.store(true, Ordering::Relaxed);
                    Err(BodyError::Over)
                } else {
                    Ok(chunk)
                }
            }
            Err(_) => Err(BodyError::Closed),
        };
        let failed = item.is_err();
        Some((item, (data, budget, failed)))
    })
}

enum Kind {
    Urlencoded,
    Multipart(String),
}

/// The body kinds the rule reads. A request with no body, or with a missing or unknown
/// `Content-Type`, or `multipart/form-data` with no boundary, has no body parameters.
fn kind(headers: &HeaderMap) -> Option<Kind> {
    let has_body = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim() != "0")
        || headers.contains_key(header::TRANSFER_ENCODING);
    if !has_body {
        return None;
    }
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())?;
    let media = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    match media.as_str() {
        "application/x-www-form-urlencoded" => Some(Kind::Urlencoded),
        "multipart/form-data" => multer::parse_boundary(content_type)
            .ok()
            .map(Kind::Multipart),
        _ => None,
    }
}

fn declared_length(headers: &HeaderMap) -> Option<u64> {
    headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse().ok())
}

/// The body rule, with the slots it hands out and the directory file parts go to.
pub struct ApiReader {
    limits: BodyLimits,
    upload_dir: PathBuf,
    keyless: Arc<Semaphore>,
    waiting: Arc<Semaphore>,
}

impl ApiReader {
    pub fn new(limits: BodyLimits, upload_dir: PathBuf) -> Self {
        Self {
            keyless: Arc::new(Semaphore::new(limits.keyless_slots)),
            waiting: Arc::new(Semaphore::new(limits.keyless_slots)),
            limits,
            upload_dir,
        }
    }

    /// Reads the parameters of an `/api` request and stages its file parts.
    pub async fn read(
        &self,
        credentials: &dyn Credentials,
        headers: &HeaderMap,
        query: Option<&str>,
        body: Body,
    ) -> Result<Parsed, Refusal> {
        let params = Params::from_query(query);
        let presented = Presented::of(credentials, params.get("apikey"), headers);
        match kind(headers) {
            None => Ok(Parsed {
                params,
                presented,
                files: Vec::new(),
            }),
            Some(Kind::Urlencoded) => {
                self.read_urlencoded(credentials, headers, params, presented, body)
                    .await
            }
            Some(Kind::Multipart(boundary)) => {
                self.read_multipart(credentials, headers, boundary, params, presented, body)
                    .await
            }
        }
    }

    /// When a caller with no valid key, which has just taken its slot, must have sent its body.
    fn deadline(&self, keyless: bool) -> Option<Instant> {
        keyless.then(|| Instant::now() + self.limits.keyless_time)
    }

    /// How many keyless slots requests hold right now.
    pub fn keyless_slots_taken(&self) -> usize {
        self.limits.keyless_slots - self.keyless.available_permits()
    }

    /// One of the four slots, unless the caller has already shown a key that may upload.
    async fn keyless_slot(
        &self,
        presented: Presented,
    ) -> Result<Option<OwnedSemaphorePermit>, Refusal> {
        if presented.may_upload() {
            return Ok(None);
        }
        if let Ok(slot) = self.keyless.clone().try_acquire_owned() {
            return Ok(Some(slot));
        }
        let Ok(_waiting) = self.waiting.try_acquire() else {
            return Err(Refusal::Busy);
        };
        let wait = self.keyless.clone().acquire_owned();
        match tokio::time::timeout(self.limits.keyless_wait, wait).await {
            Ok(Ok(permit)) => Ok(Some(permit)),
            _ => Err(Refusal::Busy),
        }
    }

    async fn read_urlencoded(
        &self,
        credentials: &dyn Credentials,
        headers: &HeaderMap,
        mut params: Params,
        presented: Presented,
        body: Body,
    ) -> Result<Parsed, Refusal> {
        let cap = self.limits.urlencoded as u64;
        if declared_length(headers).is_some_and(|n| n > cap) {
            return Err(Refusal::TooLarge);
        }
        let _slot = self.keyless_slot(presented).await?;
        let keyless = !presented.may_upload();
        let limit = if keyless {
            cap.min(self.limits.prekey_total)
        } else {
            cap
        };
        let budget = Budget::new(limit, u64::MAX, self.deadline(keyless));
        let mut stream = pin!(metered(body, budget.clone()));
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            match chunk {
                Ok(chunk) => bytes.extend_from_slice(&chunk),
                Err(error) => return Err(budget.refusal(error)),
            }
        }
        params.extend(serde_urlencoded::from_bytes(&bytes).unwrap_or_default());
        let presented = Presented::of(credentials, params.get("apikey"), headers);
        Ok(Parsed {
            params,
            presented,
            files: Vec::new(),
        })
    }

    async fn read_multipart(
        &self,
        credentials: &dyn Credentials,
        headers: &HeaderMap,
        boundary: String,
        mut params: Params,
        mut presented: Presented,
        body: Body,
    ) -> Result<Parsed, Refusal> {
        let ceiling = self.limits.file + self.limits.fields_total as u64 + FORM_ENVELOPE;
        if declared_length(headers).is_some_and(|declared| declared > ceiling) {
            return Err(Refusal::TooLarge);
        }
        let mut slot = self.keyless_slot(presented).await?;
        let keyless = !presented.may_upload();
        let limit = if keyless {
            self.limits.prekey_total
        } else {
            ceiling
        };
        let budget = Budget::new(limit, FORM_ENVELOPE, self.deadline(keyless));
        let stream = metered(body, budget.clone());
        let mut multipart = multer::Multipart::new(stream, boundary);
        let mut files = Vec::new();
        let mut file_bytes = 0u64;
        let mut field_bytes = 0usize;
        loop {
            let mut field = match multipart.next_field().await {
                Ok(Some(field)) => field,
                Ok(None) => break,
                Err(error) => return Err(budget.refusal(error)),
            };
            let name = field.name().unwrap_or_default().to_owned();
            if let Some(filename) = field.file_name().map(str::to_owned) {
                if !presented.may_upload() {
                    return Err(Refusal::Forbidden {
                        shown: presented != Presented::Nothing,
                    });
                }
                if files.len() == self.limits.file_parts {
                    return Err(Refusal::TooLarge);
                }
                let staged = self
                    .stage(&mut field, name, filename, &mut file_bytes, &budget)
                    .await?;
                files.push(staged);
                continue;
            }
            let mut value = Vec::new();
            loop {
                match field.chunk().await {
                    Ok(Some(chunk)) => {
                        budget.hand(chunk.len());
                        value.extend_from_slice(&chunk);
                        if value.len() > self.limits.field {
                            return Err(Refusal::TooLarge);
                        }
                    }
                    Ok(None) => break,
                    Err(error) => return Err(budget.refusal(error)),
                }
            }
            field_bytes += name.len() + value.len();
            if field_bytes > self.limits.fields_total {
                return Err(Refusal::TooLarge);
            }
            params.push(name, String::from_utf8_lossy(&value).into_owned());
            if !presented.may_upload() {
                presented = Presented::of(credentials, params.get("apikey"), headers);
                if presented.may_upload() {
                    slot = None;
                    budget.lift(ceiling);
                }
            }
        }
        drop(slot);
        let presented = Presented::of(credentials, params.get("apikey"), headers);
        Ok(Parsed {
            params,
            presented,
            files,
        })
    }

    /// Streams one file part into a new file of the upload directory, mode 0600, and syncs it.
    async fn stage(
        &self,
        field: &mut multer::Field<'static>,
        name: String,
        filename: String,
        total: &mut u64,
        budget: &Budget,
    ) -> Result<StagedFile, Refusal> {
        stage_stream(
            &self.upload_dir,
            field,
            name,
            filename,
            total,
            self.limits.file,
            budget,
        )
        .await
    }
}

/// Streams the whole body of a request, which is one file, into a new file of `dir`, as a file part
/// is. For a caller whose session is already checked: `declared` and the bytes read are held to
/// `cap`, and a body over it leaves no file behind.
pub async fn stage_body(
    dir: &Path,
    filename: String,
    headers: &HeaderMap,
    body: Body,
    cap: u64,
) -> Result<StagedFile, Refusal> {
    if declared_length(headers).is_some_and(|declared| declared > cap) {
        return Err(Refusal::TooLarge);
    }
    let budget = Budget::new(cap, u64::MAX, None);
    let mut stream = Box::pin(metered(body, budget.clone()));
    let mut total = 0;
    stage_stream(
        dir,
        &mut stream,
        String::new(),
        filename,
        &mut total,
        cap,
        &budget,
    )
    .await
}

/// What a multipart form may hold besides its fields' and files' bytes: boundaries, part headers
/// and a preamble, and in a form the UI uploads, its other fields.
const FORM_ENVELOPE: u64 = 64 * 1024;

/// Streams the first file part of a multipart form into a new file of `dir`, as [`stage_body`]
/// does a whole body. For a caller whose session is already checked: the bytes of the body are
/// held to `cap` and the envelope, and a file over `cap` leaves nothing behind. The parts before
/// the file are dropped, and count to the envelope; the body after the file is not read.
pub async fn stage_form_file(
    dir: &Path,
    headers: &HeaderMap,
    body: Body,
    cap: u64,
) -> Result<StagedFile, Refusal> {
    let boundary = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| multer::parse_boundary(value).ok())
        .ok_or_else(|| Refusal::Malformed("the body is not a multipart form".to_owned()))?;
    let limit = cap + FORM_ENVELOPE;
    if declared_length(headers).is_some_and(|declared| declared > limit) {
        return Err(Refusal::TooLarge);
    }
    let budget = Budget::new(limit, FORM_ENVELOPE, None);
    let stream = metered(body, budget.clone());
    let mut multipart = multer::Multipart::new(stream, boundary);
    let mut total = 0;
    loop {
        let mut field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => return Err(Refusal::Malformed("the form has no file".to_owned())),
            Err(error) => return Err(budget.refusal(error)),
        };
        let Some(filename) = field.file_name().map(str::to_owned) else {
            continue;
        };
        let name = field.name().unwrap_or_default().to_owned();
        return stage_stream(dir, &mut field, name, filename, &mut total, cap, &budget).await;
    }
}

/// Writes `chunks` to a new file of `dir`, flushed and synced. `total` counts file bytes across
/// the file parts of one request, and is held to `cap`.
async fn stage_stream<E: Display>(
    dir: &Path,
    chunks: &mut (impl Stream<Item = Result<Bytes, E>> + Unpin),
    name: String,
    filename: String,
    total: &mut u64,
    cap: u64,
    budget: &Budget,
) -> Result<StagedFile, Refusal> {
    let (file, path) = create_upload(dir).await?;
    let mut staged = StagedFile {
        field: name,
        filename,
        path,
        bytes: 0,
        kept: false,
    };
    let mut out = BufWriter::with_capacity(256 * 1024, file);
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(|error| budget.refusal(error))?;
        budget.hand(chunk.len());
        *total += chunk.len() as u64;
        if *total > cap {
            return Err(Refusal::TooLarge);
        }
        out.write_all(&chunk).await.map_err(store)?;
        staged.bytes += chunk.len() as u64;
    }
    out.flush().await.map_err(store)?;
    out.get_ref().sync_all().await.map_err(store)?;
    Ok(staged)
}

fn store(error: std::io::Error) -> Refusal {
    Refusal::Store(error.to_string())
}

/// A new file under `dir` named by 16 random bytes, so no client names a path.
async fn create_upload(dir: &Path) -> Result<(tokio::fs::File, PathBuf), Refusal> {
    let mut id = [0u8; 16];
    getrandom::fill(&mut id).map_err(|error| Refusal::Store(error.to_string()))?;
    let name: String = id.iter().map(|b| format!("{b:02x}")).collect();
    let path = dir.join(name);
    let file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .await
        .map_err(store)?;
    Ok((file, path))
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use axum::http::HeaderValue;

    use super::super::key::testing::{FULL, Keys, NZB};
    use super::*;

    const B: &str = "XfusenetBoundaryX";
    const CHUNK: usize = 8 * 1024;
    const TOTAL: usize = 50 * 1024 * 1024;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "fusenet-body-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn part_head(name: &str, filename: Option<&str>) -> String {
        match filename {
            Some(f) => format!(
                "--{B}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{f}\"\r\n\r\n"
            ),
            None => format!("--{B}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n"),
        }
    }

    /// A body of `TOTAL` bytes: `prefix`, then `cycle` over and over, in 8 KiB chunks, counting
    /// every byte the reader pulls. Each chunk arrives on its own wakeup, as a body does from a
    /// socket: multer drains a stream for as long as it stays ready, so an iterator that never
    /// waits would be pulled whole before multer parsed the first field.
    fn body_of(prefix: &str, cycle: &str) -> (Body, Arc<AtomicU64>) {
        let pulled = Arc::new(AtomicU64::new(0));
        let counter = pulled.clone();
        let (prefix, cycle) = (prefix.as_bytes().to_vec(), cycle.as_bytes().to_vec());
        let chunks = futures_util::stream::unfold(0usize, move |i| {
            let counter = counter.clone();
            let (prefix, cycle) = (prefix.clone(), cycle.clone());
            async move {
                if i == TOTAL / CHUNK {
                    return None;
                }
                tokio::task::yield_now().await;
                let chunk: Vec<u8> = (i * CHUNK..(i + 1) * CHUNK)
                    .map(|at| match at.checked_sub(prefix.len()) {
                        None => prefix[at],
                        Some(past) => cycle[past % cycle.len()],
                    })
                    .collect();
                counter.fetch_add(chunk.len() as u64, Ordering::Relaxed);
                Some((Ok::<_, Infallible>(Bytes::from(chunk)), i + 1))
            }
        });
        (Body::from_stream(chunks), pulled)
    }

    fn head_of(content_type: &str, length: Option<u64>) -> HeaderMap {
        let mut map = HeaderMap::new();
        map.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_str(content_type).unwrap(),
        );
        match length {
            Some(n) => map.insert(header::CONTENT_LENGTH, HeaderValue::from(n)),
            None => map.insert(
                header::TRANSFER_ENCODING,
                HeaderValue::from_static("chunked"),
            ),
        };
        map
    }

    fn multipart() -> HeaderMap {
        head_of(&format!("multipart/form-data; boundary={B}"), None)
    }

    fn reader(limits: BodyLimits) -> (ApiReader, Scratch) {
        let dir = Scratch::new();
        (ApiReader::new(limits, dir.0.clone()), dir)
    }

    /// What reached a parser is what was pulled, less the chunk that broke the cap.
    const AT_MOST: u64 = 64 * 1024 + CHUNK as u64;

    #[tokio::test]
    async fn no_body_shape_is_pulled_past_the_cap_before_a_key() {
        let small_field = format!("{}{}\r\n", part_head("f", None), "x".repeat(100));
        let endless_header = format!("--{B}\r\nX-Junk: ");
        let cases: Vec<(&str, String, &str, Refusal)> = vec![
            (
                "a file part first",
                part_head("name", Some("big.nzb")),
                "a",
                Refusal::Forbidden { shown: false },
            ),
            (
                "one huge field",
                part_head("name", None),
                "a",
                Refusal::TooLarge,
            ),
            (
                "many small fields",
                String::new(),
                &small_field,
                Refusal::TooLarge,
            ),
            (
                "a part header that never ends",
                endless_header,
                "a",
                Refusal::TooLarge,
            ),
        ];
        for (label, prefix, cycle, want) in cases {
            let (reader, _dir) = reader(BodyLimits::default());
            let (body, pulled) = body_of(&prefix, cycle);
            let got = reader
                .read(&Keys, &multipart(), Some("mode=addfile"), body)
                .await
                .unwrap_err();
            let pulled = pulled.load(Ordering::Relaxed);
            assert_eq!(got, want, "{label}");
            assert!(
                pulled <= AT_MOST,
                "{label}: pulled {pulled} bytes of {TOTAL}"
            );
        }
    }

    #[tokio::test]
    async fn the_framing_of_a_keyed_body_is_pulled_to_its_envelope_and_no_further() {
        let endless_header = format!("--{B}\r\nX-Junk: ");
        let after_a_file = format!(
            "{}<nzb/>\r\n--{B}\r\nX-Junk: ",
            part_head("name", Some("a.nzb"))
        );
        let cases = [
            ("a part header that never ends", endless_header.as_str()),
            ("a preamble with no boundary", ""),
            ("a part header after a file part", after_a_file.as_str()),
        ];
        for key in [NZB, FULL] {
            for (label, prefix) in cases {
                let (reader, _dir) = reader(BodyLimits::default());
                let (body, pulled) = body_of(prefix, "a");
                let query = format!("mode=addfile&apikey={key}");
                let got = reader
                    .read(&Keys, &multipart(), Some(&query), body)
                    .await
                    .unwrap_err();
                let pulled = pulled.load(Ordering::Relaxed);
                assert_eq!(got, Refusal::TooLarge, "{label}");
                assert!(
                    pulled <= AT_MOST,
                    "{label}: pulled {pulled} bytes of {TOTAL}"
                );
            }
        }

        let scratch = Scratch::new();
        let (body, pulled) = body_of(&endless_header, "a");
        let got = stage_form_file(&scratch.0, &multipart(), body, UPLOAD_CAP)
            .await
            .unwrap_err();
        let pulled = pulled.load(Ordering::Relaxed);
        assert_eq!(
            got,
            Refusal::TooLarge,
            "a form whose part header never ends"
        );
        assert!(
            pulled <= AT_MOST,
            "the form: pulled {pulled} bytes of {TOTAL}"
        );
    }

    #[tokio::test]
    async fn a_keyed_body_that_says_it_is_over_the_ceiling_is_not_read() {
        let (reader, _dir) = reader(BodyLimits::default());
        let (body, pulled) = body_of(&part_head("name", Some("a.nzb")), "a");
        let head = head_of(
            &format!("multipart/form-data; boundary={B}"),
            Some(UPLOAD_CAP + 2 * 1024 * 1024),
        );
        let query = format!("mode=addfile&apikey={NZB}");
        let got = reader.read(&Keys, &head, Some(&query), body).await;
        assert_eq!(got.map(|p| p.files.len()), Err(Refusal::TooLarge));
        assert_eq!(pulled.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn a_keyed_body_stages_at_most_its_file_parts_and_leaves_nothing_past_them() {
        let one = format!("{}\r\n", part_head("f", Some("a.nzb")));
        let query = format!("mode=addfile&apikey={NZB}");
        for parts in [5, 5_000] {
            let (reader, dir) = reader(BodyLimits::default());
            let body = Body::from(format!("{}--{B}--\r\n", one.repeat(parts)));
            let got = reader.read(&Keys, &multipart(), Some(&query), body).await;
            assert_eq!(
                got.map(|p| p.files.len()),
                Err(Refusal::TooLarge),
                "{parts} file parts"
            );
            assert_eq!(files_in(&dir), 0, "{parts} file parts left files behind");
        }
        let (reader, _dir) = reader(BodyLimits::default());
        let parts = 4;
        let body = Body::from(format!("{}--{B}--\r\n", one.repeat(parts)));
        let got = reader.read(&Keys, &multipart(), Some(&query), body).await;
        assert_eq!(got.map(|p| p.files.len()), Ok(parts));
    }

    #[tokio::test]
    async fn a_urlencoded_body_is_pulled_to_the_cap_and_no_further() {
        let (reader, _dir) = reader(BodyLimits::default());
        let (body, pulled) = body_of("mode=addurl&junk=", "a");
        let headers = head_of("application/x-www-form-urlencoded", None);
        let got = reader.read(&Keys, &headers, None, body).await.unwrap_err();
        assert_eq!(got, Refusal::TooLarge);
        assert!(pulled.load(Ordering::Relaxed) <= AT_MOST);

        // A declared length over the cap is refused without a byte being pulled.
        let (body, pulled) = body_of("mode=addurl&junk=", "a");
        let headers = head_of("application/x-www-form-urlencoded", Some(TOTAL as u64));
        let got = reader.read(&Keys, &headers, None, body).await.unwrap_err();
        assert_eq!(got, Refusal::TooLarge);
        assert_eq!(pulled.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn the_cap_is_the_total_with_a_key_that_may_not_upload() {
        let (reader, _dir) = reader(BodyLimits::default());
        let small_field = format!("{}{}\r\n", part_head("f", None), "x".repeat(100));
        let (body, pulled) = body_of("", &small_field);
        let got = reader
            .read(
                &Keys,
                &multipart(),
                Some("t=caps&apikey=feedfeedfeedfeedfeedfeedfeedfeed"),
                body,
            )
            .await
            .unwrap_err();
        assert_eq!(got, Refusal::TooLarge);
        assert!(pulled.load(Ordering::Relaxed) <= AT_MOST);
    }

    #[tokio::test]
    async fn a_keyless_body_that_stops_sending_is_stalled_and_a_keyed_one_is_not() {
        let limits = BodyLimits {
            keyless_time: Duration::from_millis(100),
            ..BodyLimits::default()
        };
        let (reader, _dir) = reader(limits);
        let stuck = || {
            let first = Bytes::from(format!("{}abc", part_head("f", None)));
            let chunks = futures_util::stream::iter([Ok::<_, Infallible>(first)]);
            Body::from_stream(chunks.chain(futures_util::stream::pending()))
        };
        let got = tokio::time::timeout(
            Duration::from_secs(5),
            reader.read(&Keys, &multipart(), None, stuck()),
        )
        .await
        .expect("the stalled body was waited on")
        .unwrap_err();
        assert_eq!(got, Refusal::Stalled);

        let keyed = format!("apikey={FULL}");
        let waited = tokio::time::timeout(
            Duration::from_millis(500),
            reader.read(&Keys, &multipart(), Some(&keyed), stuck()),
        )
        .await;
        assert!(waited.is_err(), "a keyed body was given up on");
    }

    #[tokio::test]
    async fn a_keyless_body_sent_a_byte_at_a_time_has_one_deadline_for_all_of_it() {
        let stall = Duration::from_millis(200);
        let (reader, _dir) = reader(BodyLimits {
            keyless_time: stall,
            ..BodyLimits::default()
        });
        let drip = || {
            let bytes = futures_util::stream::iter(0..1000).then(move |_| async move {
                tokio::time::sleep(stall / 2).await;
                Ok::<_, Infallible>(Bytes::from_static(b"a"))
            });
            Body::from_stream(bytes)
        };
        let urlencoded = head_of("application/x-www-form-urlencoded", Some(1000));
        for (label, headers) in [("urlencoded", urlencoded), ("multipart", multipart())] {
            let got = tokio::time::timeout(
                Duration::from_secs(20),
                reader.read(&Keys, &headers, None, drip()),
            )
            .await;
            assert_eq!(
                got.map(|r| r.map(|_| ())),
                Ok(Err(Refusal::Stalled)),
                "{label}"
            );
            assert_eq!(reader.keyless_slots_taken(), 0, "{label}");
        }
    }

    #[test]
    fn the_first_value_of_a_repeated_key_wins_and_present_means_in_the_set() {
        let p = Params::from_query(Some("mode=queue&mode=addfile&t=&apikey=&q=a+b%20c"));
        assert_eq!(p.get("mode"), Some("queue"));
        assert_eq!((p.get("t"), p.get("apikey")), (Some(""), Some("")));
        assert!(p.has("t") && p.has("apikey") && !p.has("cat"));
        assert_eq!(p.get("q"), Some("a b c"));
        assert_eq!(p.iter().count(), 5);
        assert!(!p.is_empty());
        assert!(Params::from_query(None).is_empty());
        assert!(Params::from_query(Some("")).is_empty());
        assert_eq!(
            Params::from_query(Some("a=%FF")).get("a"),
            Some("\u{fffd}"),
            "bytes that are not UTF-8 do not drop the other parameters"
        );
    }

    #[test]
    fn only_a_body_with_a_known_type_and_something_in_it_is_read() {
        let kind_of = |pairs: &[(&str, &str)]| {
            let mut map = HeaderMap::new();
            for (n, v) in pairs {
                map.insert(
                    header::HeaderName::from_bytes(n.as_bytes()).unwrap(),
                    HeaderValue::from_str(v).unwrap(),
                );
            }
            match kind(&map) {
                None => "none",
                Some(Kind::Urlencoded) => "urlencoded",
                Some(Kind::Multipart(_)) => "multipart",
            }
        };
        let urlenc = ("content-type", "application/x-www-form-urlencoded");
        let mp = ("content-type", "multipart/form-data; boundary=x");
        assert_eq!(kind_of(&[urlenc, ("content-length", "5")]), "urlencoded");
        assert_eq!(
            kind_of(&[urlenc, ("transfer-encoding", "chunked")]),
            "urlencoded"
        );
        assert_eq!(kind_of(&[urlenc, ("content-length", "0")]), "none");
        assert_eq!(kind_of(&[urlenc]), "none");
        assert_eq!(kind_of(&[("content-length", "5")]), "none");
        assert_eq!(
            kind_of(&[
                (
                    "content-type",
                    "Application/X-WWW-Form-Urlencoded; charset=UTF-8"
                ),
                ("content-length", "5")
            ]),
            "urlencoded"
        );
        assert_eq!(kind_of(&[mp, ("content-length", "5")]), "multipart");
        assert_eq!(
            kind_of(&[
                ("content-type", "multipart/form-data"),
                ("content-length", "5")
            ]),
            "none"
        );
        assert_eq!(
            kind_of(&[
                ("content-type", "application/json"),
                ("content-length", "5")
            ]),
            "none"
        );
    }

    fn files_in(scratch: &Scratch) -> usize {
        std::fs::read_dir(&scratch.0).unwrap().count()
    }

    #[tokio::test]
    async fn a_whole_body_is_a_staged_file_and_it_goes_when_dropped() {
        let scratch = Scratch::new();
        let body = Body::from(vec![7u8; 1000]);
        let staged = stage_body(&scratch.0, "a.nzb".into(), &HeaderMap::new(), body, 1000)
            .await
            .unwrap();
        assert_eq!((staged.filename(), staged.bytes()), ("a.nzb", 1000));
        assert_eq!(std::fs::read(staged.path()).unwrap(), vec![7u8; 1000]);
        assert!(staged.path().starts_with(&scratch.0));
        drop(staged);
        assert_eq!(files_in(&scratch), 0);
    }

    #[tokio::test]
    async fn a_body_over_the_cap_is_refused_whether_it_says_so_or_not_and_leaves_no_file() {
        let scratch = Scratch::new();
        let none = HeaderMap::new();
        let over = Body::from(vec![7u8; 1001]);
        let refused = stage_body(&scratch.0, "a".into(), &none, over, 1000).await;
        assert_eq!(refused.unwrap_err(), Refusal::TooLarge);

        let chunks: Vec<Result<Bytes, Infallible>> =
            (0..10).map(|_| Ok(Bytes::from(vec![7u8; 200]))).collect();
        let streamed = Body::from_stream(futures_util::stream::iter(chunks));
        let refused = stage_body(&scratch.0, "a".into(), &none, streamed, 1000).await;
        assert_eq!(refused.unwrap_err(), Refusal::TooLarge);
        assert_eq!(
            files_in(&scratch),
            0,
            "what was written before the cap is removed"
        );

        let declared = head_of("application/octet-stream", Some(5000));
        let refused = stage_body(&scratch.0, "a".into(), &declared, Body::empty(), 1000).await;
        assert_eq!(refused.unwrap_err(), Refusal::TooLarge);
        assert_eq!(
            files_in(&scratch),
            0,
            "a declared length over the cap makes no file"
        );
    }

    #[tokio::test]
    async fn a_body_that_ends_early_is_malformed_and_leaves_no_file() {
        let scratch = Scratch::new();
        let chunks: Vec<Result<Bytes, std::io::Error>> = vec![
            Ok(Bytes::from_static(b"some of it")),
            Err(std::io::Error::other("the connection ended")),
        ];
        let body = Body::from_stream(futures_util::stream::iter(chunks));
        let refused = stage_body(&scratch.0, "a".into(), &HeaderMap::new(), body, 1000).await;
        assert!(matches!(refused, Err(Refusal::Malformed(_))), "{refused:?}");
        assert_eq!(files_in(&scratch), 0);
    }
}
