# Serve: the watched folder

An NZB dropped in `[downloads] watch_dir` is added by `fusenet serve` as a job, and the file is moved to `watch_dir/added/`. This is part of milestone M5 of `docs/web-server/plan.md`; the README of `crates/fusenet-server` ("The watched folder") says what each case does.

## Sub-features

- `sw-quiet` the folder is read every 5 s, and a file is added only when two polls in a row find its size and last-write time the same. A file dropped now is added 5 to 10 s later, never sooner, and a copy that goes on for nine seconds in pieces 3 s apart is not taken while it goes on and leaves no warning.
- `sw-add` the job is named by the file without `.nzb` or `.nzb.gz`, has the source `watched` and the category `*`, and downloads into `$WEB_COMPLETE/<name>` byte for byte. The file is then in `watch_dir/added/` with its bytes, and the folder holds nothing else. A name already in `added/` gets `.1`, `.2` before its extension.
- `sw-gzip` a `.nzb.gz` is unzipped; the job loses both extensions.
- `sw-left` a file that is no NZB stays where it is with one `warning` row that names it (in `mode=fullstatus`'s `warnings`) and is read again only when it changes. A hidden file, `.txt`, `.nzb.part`, a directory and a link are not candidates and are never touched.

## How to get to it (user POV)

- Set `watch_dir = "/downloads/watch"` under `[downloads]` in `config.toml` (an empty value, or no key, turns it off) and drop `.nzb` files there. A reload (`SIGHUP`, `POST /native/v1/reload`) applies a changed value with no restart.

## Driving it with scripts/serve-watch.sh

Preconditions: `.claude/skills/verify/scripts/launch.sh --serve --serve-news`, then `scripts/doctor.sh` is all `ok`.

- **`serve-watch.sh`.** Adds `watch_dir = $RUN/web-watch` to `$WEB_DIR/config.toml` and reloads the server, drops `Watched.Show.S01E07.nzb`, shows it untouched at 3.5 s, waits for the job and for `Completed`, checks the folder against `expected.sha256` and the moved file against `post.nzb`; copies a second NZB in four pieces 3 s apart and counts the watched jobs (still one) after each piece; then drops a `.nzb.gz`, a text file, a hidden `.nzb` and a `.nzb.part` and a file that is no NZB, and checks the warning, the listing of the folder and of `added/`, and three jobs in the database. Evidence: `$RUN/evidence/serve-watch-*/`, `serve-watch-first.json` (the first job's slot) and `serve-watch-warnings.txt`. About a minute.

## Gotchas

- The clock is the real one, 5 s a poll, so the journey sleeps. `launch.sh --serve-crash-points` sets `FUSENET_TEST_TUNING=quick`, which polls every 200 ms, and this journey's 3.5 s check then fails on purpose: it is a journey for the plan's clock.
- `serve-watch.sh` changes `$WEB_DIR/config.toml`; launch again for a clean start.
