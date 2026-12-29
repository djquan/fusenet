# fusenet

The download engine, and the crate applications depend on. It takes an NZB, fetches its articles from a set of news servers, writes the files, verifies them against the post's PAR2 data, repairs them, and unpacks the RAR sets. The `fusenet` command in [`fusenet-cli`](../fusenet-cli/README.md) is a thin layer over it.

It does not read config files, print anything, or decide exit codes. Those belong to the caller.

It is Unix only (Linux, macOS, the BSDs): it places a job's files through folder descriptors (`rustix`).

## Entry points

| Item | Role |
| --- | --- |
| `Engine::new(Config)` | Checks the config and starts the engine. It downloads one job at a time and post-processes one at a time, so the next job downloads while the last is verified, repaired and unpacked, and it never opens more connections than a server allows. Clones share one engine |
| `Engine::submit(nzb_bytes, JobOptions)` | Starts a job, or continues the one an earlier run of the same NZB left in the work directory |
| `Engine::submit_to(servers, nzb_bytes, JobOptions)` | `submit` with the caller's servers for the job in place of the engine's list, checked as `Engine::new` checks them (`SubmitError::Servers`). A caller that holds a job when no server may be logged in to reads the list once and gives it here, so nothing changes between its decision and the job |
| `JobHandle` | `events()`, `progress()`, `pause()`, `resume()`, `cancel()`, `suspend()`, `files()`, and `wait()` for the `JobReport` or a `JobError` |
| `JobHandle::controller()` | A cloneable `JobControl` with the same `pause()`, `resume()`, `cancel()`, `suspend()` and `files()`, so one task can `wait()` while another controls the job |
| `JobControl::files()` | A snapshot of every file of the job, in the NZB's order, with its name, size, segments and stage (`Skipped`, `Queued`, `Downloading`, `Done`, `Missing`), answered in every phase; `None` once the job has ended |
| `JobControl::suspend()` | Stops the job as a shutdown does and keeps its work directory, and returns once the job's task has ended, so the engine is free for the next job. Submitting the same NZB again continues it. `Suspension::Suspended` when `wait()` gives `JobError::Suspended`, else `Ended`: a job that is publishing finishes first |
| `Engine::work_dir()` | The directory the jobs' work directories are in, as the configuration gave it |
| `Engine::acknowledge(job)` | Drops the record a completed job leaves in the work directory. Until then, submitting the same job again returns `finished_earlier` with its files, so a caller that dies between `wait()` and saving the result finds the job finished |
| `Engine::leftovers()`, `Engine::discard(job)` | Lists the job directories in the work directory that no job of the engine owns, and deletes one by the engine's own removal protocol. A running job is refused, and so is one another process holds |
| `Engine::set_rate_limit(limit)`, `Engine::rate_limit()` | Changes the speed limit for the running job, within a moment, and for every job after it |
| `Engine::set_servers(list)`, `JobHandle::servers()` | Replaces the servers `submit` gives every job after the call, checked as `Engine::new` checks them. A job of `submit_to` has its own list, so to a caller that submits only that way, as `fusenet serve` does, it is the check alone. A submitted job keeps the list it was submitted with, which `servers()` returns |
| `Engine::check_servers()` | Connects and logs in to each server, as `fusenet config check` does. A server with no login configured is asked for an article nobody posted (`STAT`), and one that wants a login is `ServerFailure::AuthFailed` |
| `check_server(server, tuning)` | The same check of one server that need not be configured yet |
| `Engine::check_availability(server, ids)` | Checks up to 12 article IDs by STAT on one connection. Only replies received count. A connection failure leaves later IDs unknown |
| `Engine::check_article(servers, message_id)` | Logs in to each of `servers`, which need not be the engine's own, and fetches one body, which it discards, so it also sees a server that lets a client in and then cannot deliver. It opens connections of its own and leaves running jobs alone |
| `Config`, `ServerConfig`, `Tuning` | Servers, work directory, rate limit, timeouts and retries |
| `JobOptions`, `PostProcess` | Output directory, the passwords to try in order, and how far to take the job: `DownloadOnly`, `Verify`, `Repair` or `Unpack` (the default) |
| `JobEvent`, `Progress`, `JobReport`, `JobError` | What a job says while it runs and when it ends. `Progress` also says whether the job is in its first download (`first_pass`), waiting for the post gate (`waiting_to_post`) or downloading PAR2 volumes (`fetching_recovery`), and how many bytes each server sent in this run and how many articles it answered, intact or missing (`server_bytes`, `server_articles`). Its `bytes_per_sec` is decoded bytes over fetching time, the last few seconds weighing most (`scheduler/rate.rs`): 0 while the job does not fetch and for its first 2 s of fetching, and a pause does not reset it |

`fusenet::nzb` re-exports [`fusenet-nzb`](../fusenet-nzb/README.md). Run `cargo doc -p fusenet --open` for the full API.

## Example

```rust,no_run
use fusenet::{Config, Credentials, Engine, JobOptions, ServerConfig};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut server = ServerConfig::new("news.example.com", 563);
    server.credentials = Some(Credentials::new("me", "secret"));
    server.max_connections = 20;
    let engine = Engine::new(Config::new(vec![server], "/var/tmp/fusenet-work"))?;

    let nzb = std::fs::read("post.nzb")?;
    let job = engine.submit(nzb, JobOptions::new("/srv/downloads")).await?;
    let report = job.wait().await?;
    println!("{} files in {}", report.files.len(), report.output_dir.display());

    engine.shutdown().await;
    Ok(())
}
```

`ServerConfig::new` defaults to implicit TLS against the platform's roots, 10 connections, priority 0 and a pipeline depth of 1. This example compiles as a doctest of the crate (`cargo test -p fusenet --doc`).

## How it works

A job's files live in `<work_dir>/<job id>/` until they are finished, and only then move to `<output_dir>/<job name>/`. Connections decode each article straight off the socket into one 256 KiB chunk per connection, and writer threads write the chunks to their files (`src/buffers.rs`, `src/writer.rs`). Each PAR2 slice is hashed as soon as the download has written all of it (`src/hashing.rs`), so verification does not read the files again. An append-only journal records each segment after its bytes are written (`src/journal.rs`), and a rerun replays it to resume. PAR2 repair and RAR extraction run on a thread pool with one thread per physical core (`src/engine.rs`).

Every article's `=ybegin` line gives the file's size and a name. The articles of a file vote on the size, the majority sets it, and an article of another size is fetched again from another server (`src/tally.rs`). The name is no vote: a file is named by the name all its articles agree on, and when one disagrees, as in obfuscated posts that give every article a random name of its own, by the NZB subject's name for it, which is what SABnzbd keeps over a yEnc name that looks obfuscated. A name changes at most once, so the resume journal does not grow a record per article. PAR2 renames a file by its hash later, whatever it was called.

Jobs pass two gates. The download gate (`src/gate.rs`) lets one job download at a time; a job closes its connections and leaves it when its download is done, and then waits for the post gate, which lets one job verify, repair, unpack and publish at a time. A job whose post-processing needs PAR2 recovery volumes asks the download gate for a recovery turn: the job that downloads yields (it hands out no more articles, lets the ones in flight finish, closes its connections and shows `Queued`), the recovery fetch borrows the slot, and the slot goes back when the volumes are in. A user's resume never reopens a yielded job's connections; only the gate does. A job with nothing left to fetch, which an earlier run downloaded, skips the download gate. Each job keeps the disk room it was measured against at submit, on the filesystems that room is on, less what it has downloaded and unpacked, until it ends, and the next job is measured against the free space less those promises (`src/space.rs`). A refusal (`SubmitError::DiskFull`) names the job's own need and the promises apart, and `Engine::promised_at` reads the promises again, so a caller that holds the job back knows when it would fit. The TLA+ model of the gates, checked with TLC, is in [`docs/web-server/models/gate/`](../../docs/web-server/models/gate/README.md).

## Tests

- `tests/` runs the engine against `fusenet-testserver` over real TCP and TLS: downloads, failover, resume, rate limits, pipelining, direct unpack, post-processing, pause, cancel and suspend (`control.rs`, `hardening.rs`, and `suspend_leak.rs`, which counts descriptors, threads and tasks in a process of its own), the next job downloading while the last post-processes and yielding to its recovery fetch (`overlap.rs`), what a job leaves in the work directory and discarding it (`leftovers.rs`), whether a server delivers an article (`article_check.rs`), failing servers (`resilience.rs`) and full disks (`space.rs`). `tests/matrix.rs` runs every fault the test server has against one server, against a primary with a clean backup, and with pipelining.
- `tests/crash.rs` runs a job in a child process that dies at a named point: the `crash-points` feature aborts the process where `FUSENET_CRASH_AT` says (`mid_post`, `mid_publish`), and `FUSENET_TEST_TUNING=quick` gives the engine `Tuning::quick()`. It runs with `cargo test -p fusenet --features crash-points --test crash`.
- Unit tests sit beside the code, `src/postprocess/tests/` among them.
- `benches/download.rs` times whole downloads from an in-process test server.
- The `journal_replay` fuzz target ([`fuzz/README.md`](../../fuzz/README.md)) replays arbitrary bytes as the resume journal, through the hidden `fuzzing` feature.

## Safety

- A file name from an article header can be `../../.ssh/keys`. Outside names become path components only in `src/names.rs`: a name from an article or an NZB subject that is not exactly one safe path component is refused and replaced by a generated name, and a job name has its separators replaced.
- A decoded article larger than 16 MiB is refused (`MAX_ARTICLE` in `src/buffers.rs`), and its memory does not grow with its size: it passes through the connection's one chunk.
- A job is refused before it starts when the disk that holds the work directory lacks the room it needs beside what the engine's other jobs still have to write.
- RAR dictionaries are capped (`Config::dictionary_cap`), so an archive cannot make the engine allocate what it likes.
- Unpacking after the download writes no more than each entry declares, and refuses, before it writes a byte, archives whose declared sizes are more than the disk has free (`src/postprocess/extract.rs`). The room promised to the job downloading beside it is not set against it: that job holds on its own full disk.
- The journal is written but not synced to the disk. A power loss can lose more of it than a `kill -9`, and the rerun then fetches what it cannot find.
