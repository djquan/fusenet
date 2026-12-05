# Serve: adding jobs

An app adds a job to `fusenet serve` with SABnzbd's `addfile` (the NZB as an upload) or `addurl` (a link the server fetches itself). Either answers `{"status":true,"nzo_ids":["SABnzbd_nzo_xxxxxxxx"]}`, and the job downloads from the news server into `<complete_dir>/<category dir>/<name>/`. An upload that is no NZB answers `{"status":false,"nzo_ids":[]}` and leaves no row. This is milestone M3 of `docs/web-server/plan.md`; the README of `crates/fusenet-server` ("The add path") says what each answer is.

## Sub-features

- `sad-addfile` `mode=addfile` takes the NZB as a multipart part named `name` (Sonarr, Radarr) or `nzbfile`, with `cat` and `priority` in the query. The job's name is the upload's file name without `.nzb`, the category is `cat`, and `priority=-100` (SABnzbd's "default") makes a Normal job.
- `sad-gzip` an upload named `X.nzb.gz` is unzipped; the job's name loses both extensions.
- `sad-addurl` `mode=addurl` with a link in `name`, three ways, all with the full key because a link to `127.0.0.1` is refused to a lower key: everything in the query with an empty `POST` body and no `Content-Type` (Prowlarr), a urlencoded form body (Mylar), and a plain `GET`. The server fetches the link once, and the job is named after the file in the link's path.
- `sad-bad` a text file and a gzip that is not gzip answer `{"status":false,"nzo_ids":[]}`. History and the queue keep their rows, no NZB is stored and `nzb/tmp/` is empty.
- `sad-done` each job ends `Completed` in history under the id the add answered, with `name` equal to the folder, `category` as asked, and `storage` the absolute path `$WEB_COMPLETE/<category>/<name>`. The folder holds exactly the post's files, byte for byte, and the engine's work directory is gone.

## How to get to it (user POV)

- Sonarr and Radarr add with `addfile`; Prowlarr and NZBHydra2 with `addurl` through the grab link; `curl -F name=@x.nzb "http://host/api?mode=addfile&cat=tv&apikey=KEY"` does the same by hand.

## Driving it with scripts/serve-add.sh

Preconditions: `.claude/skills/verify/scripts/launch.sh --serve --serve-news`, then `scripts/doctor.sh` is all `ok`. The launch writes `$WEB_DIR/config.toml` with the test server as the news server, so the engine runs from the start (no `/setup`).

- **`serve-add.sh`.** Starts a link server (`python3 -I -m http.server --bind 127.0.0.1 PORT --directory $RUN/links`, stopped when the script ends), adds six jobs (`addfile` with `name`, with `nzbfile`, a `.nzb.gz`, then `addurl` in the three ways), then the two bad uploads, waits for the six to be `Completed` and checks each one's slot, folder and hashes. Evidence: `$RUN/evidence/serve-add-*/` (each curl's command, headers and body), `$RUN/evidence/serve-add-job-<name>/slot.json`, and `$RUN/links.err`, the link server's request log, which shows one `GET` for each link.

## Gotchas

- The six jobs are the same post, so they share their NZB file in `$WEB_DIR/nzb/` (the store names it by content), and they run one after another.
- A link on `127.0.0.1` needs the full key (`api_key`), or `addurl_allowed_hosts` for the NZB key; the journey uses the full key, as an app on the same machine does.
- The journey needs `python3` for the link server and nothing else beyond the baseline tools.
