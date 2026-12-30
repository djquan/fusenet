# Serve: watched series

`fusenet serve` watches TV shows the way Sonarr does: a user adds a show, fusenet learns its episodes from TVmaze, finds each aired episode it wants on the indexers, downloads it, and files the video in a library: the folder of the series category. No download client, no category handoff and no import from another program's folder sit between the indexer and the library. This is `docs/series/plan.md` (milestones S1 to S6); the README of `crates/fusenet-server` has the service and the watcher, and `crates/fusenet-tv` the parsing and the choice of a release.

## Sub-features

- `ser-library` the library is the folder of `[series] category` (`series` by default), resolved as any category's: `complete_dir/series` until the operator gives the category another folder on Settings, Series or Settings, Categories. Add needs nothing set first; the first add makes the category, folder `series`, with no Newznab category. Settings, Series (`/settings/series`) is a select of the categories that writes `[series] category`, and the folder of the chosen one; a name that is no category is 422 and writes nothing. While the library is a full path that is not a folder (a disk not mounted), the watcher grabs nothing and says so once. `metadata_url` (a TVmaze of one's own, a private address allowed) is read from the file only.
- `ser-roots` Settings → Import registers additional series libraries. The CLI tests file an episode there and keep identically named folders separate on rescan. They also replace a file while TVmaze answers and submit a nonexistent episode number. Neither import stores a show.
- `ser-add` `/series/add?q=` lists what TVmaze finds, and Add posts the resolution and Monitor (all, future or none). The show is stored with its episodes, in the folder `Show (Year)`, every episode monitored for `all`, and a search of the whole show is queued. Adding a show that is watched goes to its page and changes nothing.
- `ser-preview` Home search links to an existing series and requests the catalog and indexers separately. The release rule preview reads the filed episode, scores a sample, masks its password and leaves both settings and indexer traffic unchanged.
- `ser-details` A show request embeds its cast. Posters opens a preview and the show page downloads `tvshow.nfo` from the stored metadata.
- `ser-search` the watcher asks the indexers for each wanted episode: a `tvsearch` in the TV category with the show's TheTVDB id, `season` and `ep`. An episode that has not aired is not wanted, so it is never asked for and never downloaded, though the indexer lists a release for it. It has no Search button, and a Search posted for it anyway is refused with 404 and queues nothing.
- `ser-grab` the best release is grabbed through the same path as every other grab (a `release` row, the indexer's limits, a job named for the release in the category `[series] category`, `series` by default). The job's row says `grab_origin` series.
- `ser-import` a series grab's job is published in `<library>/.fusenet/<job>/`, which media servers skip. When the job is Completed the video is renamed to `<library>/Show (Year)/Season NN/Show (Year) - SxxEyy - <title> [<resolution> <source>].<ext>`, the job's folder is removed, the episode row holds the path and the grab is settled. The show page says Have, with the quality, for that episode.
- `ser-remove` Remove stops watching and deletes the rows of the show. The files stay.
- `ser-readd` a show that is added has the files that are in its folder under the names an import gives: each such episode is Have at once, and is not searched for or downloaded. No file is changed.

## How to get to it (user POV)

- Open `/series`, press Add, type the show's name, choose its resolution and Monitor, press Add on the row. The show page lists each season with the state of each episode (Unaired, Unmonitored, Wanted, the Queue's word for the job that fetches it with a link to it, Have with its quality), and Search and Monitored buttons for the show, a season and an episode.

## Driving it with scripts/series.sh

Preconditions: `PAYLOAD="Show.S01E01.1080p.WEB.h264-FUSE.mkv:300000" .claude/skills/verify/scripts/launch.sh --serve --serve-news --serve-indexer --serve-tvmaze`, then `scripts/doctor.sh` is all `ok`. The fake indexer lists 8 episodes of `Show` (TheTVDB id 81189) that each download the post; the fake TVmaze (`crates/fusenet-testserver/examples/serve-tvmaze.rs`) knows `Show`, premiered 2013, with `S01E01` aired and `S01E02` due in 30 days. The video's name is the first release's, which is how the import matches it to the episode.

- **`series.sh`.** Signs in with curl (the session cookie and the CSRF token of the page, as a browser sends them), sees the empty Series page with its Add, which is the search, and Settings, Series with its select of the categories (a name that is no category refused, nothing written), searches TVmaze and adds the show at 1080p with every episode monitored (which makes the category `series`, folder `series`, no Newznab category), and adds it a second time. It waits for the file at `<complete_dir>/series/Show (2013)/Season 01/Show (2013) - S01E01 - Episode 1 [1080p WEB-DL].mkv`, compares it with the posted file byte for byte and by hash, reads the show page (Have with `1080p WEB-DL` for episode 1, Unaired for episode 2) and the list (`1 series`, `1/1`), reads the rows of the grab (Completed in `series`, `grab_origin` series, settled, the episode's file, the job published in `<library>/.fusenet` and its folder there gone), and reads the indexer's request file: one `tvsearch` for `season=1&ep=1` by `tvdbid=81189`, no search for another episode, one NZB fetched, `tvdb81189s1e1`. It posts Search for episode 2, which is refused with 404 and queues nothing, then checks that the indexer was asked nothing more and that no second job exists. It removes the show and checks the file is still there, then adds the show again: episode 1 is had at once from that file, the show's search ends as `nothing wanted`, and no NZB is fetched. Evidence: `$RUN/evidence/series/` (the pages as HTML, `library-tree.txt`, `library-sha256.txt`, the indexer's and TVmaze's request files, the grab's slot).

## Gotchas

- The journey takes about a minute. The watcher learns a job's end by reading the job row once a minute (S-D3 of the plan), not from a hook, so the file lands up to a minute after the job completes.
- The TVmaze and indexer request files are written every 100 ms. The journey sends a request of its own and waits for it in the file (`indexer_synced URL FILE`) before it reads either.
- `launch.sh --serve-tvmaze` writes `[series] metadata_url` to the config before the server starts, so a launch with it needs no reload. The library is `$RUN/web-complete/series`, which cleanup deletes with the rest of `web-complete` after the proof has been copied to the evidence.
- The Series pages in a browser (the Add and Search buttons, the poller while an episode is fetched) are driven by `crates/fusenet-cli/tests/serve_ui_browser.rs`; this journey uses the same requests the pages send, with curl.

The series journey saves and reopens a weekly alternative limit of one. It follows the show to **Activity** after import and checks the episode and History link.

## Manual import

`ser-manual` exercises the recovery link for a completed episode download. Run
`bash .claude/skills/verify/scripts/all.sh manual-import.sh`. The fake indexer
offers episode 1, but the download contains videos numbered 7 and 8. The
journey selects the second file, checks the first cannot be substituted after
preview, confirms the import and compares both videos with their original
bytes. The selected video's English forced subtitles take the library name,
and the other video's Spanish subtitles stay in the download. The journey
checks both files byte for byte, the alert clearing and a refused repeat
confirmation. Evidence is in `$RUN/evidence/manual-import/`.

The CLI integration tests cover the movie case, touch layouts, destination
conflicts and recovery after an interrupted move.
