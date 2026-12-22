# Lanes

[plan.md](plan.md) says what each part does. This page says who writes which file, so that four people can build at once. A lane is a branch off `night` in a worktree of its own, and merges into `night`.

## Rules for every lane

- **Write only the files your lane owns.** A line you need in another file is a finding for whoever merges, unless [Shared files](#shared-files) says how.
- **No migration.** 014 to 017 hold every column of the plan. A missing one is a finding.
- **Tests first**, in a commit of their own that starts with `Tests:`. No mocks: `TvmazeServer`, `TmdbServer`, `PushoverServer`, `IndexerServer` and `TestServer` are real servers with faults.
- **No fixed sentence** in the UI but the TMDB notice of lane 3. An empty list shows its count.
- **`BUILT` in your page's module turns true in your last commit**, when the page is whole. Nothing else shows it.
- **Never a real service.** The key of a test or a journey is a fake's. `[pushover] url` and `metadata_url` point at the fakes before anything is sent.
- **The repository is public.** No tailnet or LAN address, tailnet name, home path or real key goes in a commit, a fixture, a doc or a picture. The calendar link, the link of a notification and `public_url` are where one slips in: tests and docs use `127.0.0.1` or a name under `.example`. Pictures are published through `scripts/demo/screenshots.sh` alone, and each is looked at first.
- `AGENTS.md`, D1 to D61 and the kit (`crates/fusenet-server/README.md`) hold.

## Shared files

| File | How |
| --- | --- |
| `crates/fusenet-server/static/app.css` | One block of your own, with a comment that names it, right before the comment named here: lane 1 `/* Security: a key and its Copy button on one line. */`; lane 2 `/* What an episode is: its word, then its quality or why it is not here. */`; lane 3 `/* Settings, Series: where the folder is, under its box. */`; lane 4 `/* The Search page */`. Lane 4 also owns the blocks of the rail and the tab bar |
| `crates/fusenet-cli/tests/ui_prose.txt` | Blessed in your lane, and blessed again by whoever merges. Never merged by hand |
| `CEILING` in `serve_ui_prose.rs` | Not raised in a lane. Your report lists each new line that is made of data, and whoever merges sets the number |
| `crates/fusenet-server/tests/main.rs`, `crates/fusenet-cli/tests/main.rs` | Your `mod` lines, each at its place in the alphabet |
| `src/lib.rs`, `src/store/mod.rs`, `fusenet-tv/src/lib.rs` | The same |
| `.claude/skills/verify/scripts/all.sh`, `features/README.md` | Your journey's row at its place in the alphabet |
| `scripts/demo/` | Stage 3. Your report says what content your pages need |
| `AGENTS.md`, `docs/features/plan.md` | A sentence your code makes wrong is corrected in your lane |

`launch.sh` has `--serve-tmdb` and `--serve-pushover` already.

## Stage 1, at once

### Lane 1: notifications (`night-notify`)

| | |
| --- | --- |
| Owns | `src/notify/`, `src/notify_edit.rs`, `src/domain/notice.rs`, `src/store/notices.rs`, `src/outbound.rs` and `src/outbound/` (the new purpose), `src/http/ui/settings/notifications.rs`, `templates/settings_notifications*.html`, `src/http/ui/attention.rs`, `tests/notify*.rs`, `fusenet-cli/tests/serve_ui_notifications*.rs`, `notifications.sh` |
| Calls | `Transport`, `Outgoing`, `SendError`, `Snapshot::notify_secrets`, `ServerStatus::failing`, `Indexers::overview`, `Live::engine_error`, `Store::pause_state`, `AppSync::trouble` |
| Not | `src/series/`, `src/store/series*`: the events of a show are written there already. `src/store/job.rs`: the events of a job are too |
| Done | A pack that is imported is one message with a link, through the fake. Each refusal of Pushover is given up at once, a 5xx and a lost answer are tried again, five times at most, a restart included. A server that stops for a minute is no message, one that stops for three is one. Test, Edit, Turn off and Delete work in a browser at 360 and 1280 pixels. No key is in a page, a log or an error |

`Transport::of` makes the variant, and `Transport` gets it: with that the loop sends. The health watcher is spawned in `Notify::spawn`, so `serve.rs` stays as it is.

### Lane 2: upgrades and Replace (`night-upgrades`)

| | |
| --- | --- |
| Owns | `fusenet-tv/src/choose.rs`, `upgrade.rs`, `release.rs` and their tests, `src/series/`, `src/store/series.rs`, `src/store/series/`, `src/domain/series.rs`, `src/collect/` (with the new `replaced.rs`), `src/http/ui/series/` but its Upcoming, `templates/series_*.html` but `series_upcoming.html`, `tests/series_*`, `upgrades.sh` |
| Calls | `Wish`, `Held`, `notices::record` (through `settle_series_grab`) |
| Not | `src/store/library.rs`, `src/store/movies.rs`, `src/movies/`. What lane 3 calls of `collect` keeps its signature: `Library`, `list_videos`, `place`, `cut`, `named_quality`, `remove_finished`, `offers`, `taken_since`, `Gone`, `Reach`, `import_wait` |
| Done | Each edge of the plan has a test that reads the bytes of both files after. A crash at each new point converges. A show from before this version downloads nothing by itself, with upgrades turned on too. `serve_ui_series*` pass, and Replace works in a browser |

`collect::replaced::retire` takes the store and the clock and nothing of series: the movies of stage 2 call it too.

### Lane 3: movies (`night-movies`)

| | |
| --- | --- |
| Owns | `fusenet-tv/src/movie.rs`, `tmdb.rs` and their tests, `fixtures/tmdb/`, `fuzz/` (two targets), `src/movies/`, `src/store/movies.rs`, `src/domain/movie.rs`, `src/http/ui/movies/`, `src/http/ui/settings/movies.rs`, `templates/movies_*.html`, `templates/settings_movies.html`, `tests/movies_*`, `fusenet-cli/tests/serve_ui_movies*.rs`, `movies.sh` |
| Calls | `collect`, `LibraryPick::Movie`, `release::grab_first` with `GrabOrigin::Movie`, `settings::{set_movies, ensure_category}`, `Purpose::Metadata`, `Event::movie_ready` through `store::notices::record` |
| Not | `src/collect/`, `src/release.rs`, `src/series/`, `fusenet-tv/src/choose.rs`. An upgrade of a movie and its Replace are stage 2: pass `None` for the file it has, and look for a movie only while it has none |
| Also | One line of `src/serve.rs`, after `Watch::new(app.clone()).spawn();`, spawns the movies' watcher. `Movies::new` in `src/app.rs` gets the store and the config writer |
| Done | With no key, Add goes to `/settings/movies?then=add`, a save from there goes on to `/movies/add`, and no other page has a field for the key. A movie out at home is in the library as `Title (Year)/Title (Year) [quality].ext`. One in cinemas is not asked for until its day, by the clock of the test. No CAM, TS, TC, SCR or workprint release is ever chosen, whatever else is offered, a person's Search included. `Dune.1984` is never `Dune` of 2021. The TMDB logo and notice are on the Movies pages |

### Lane 4: home, navigation and calendar (`night-home`)

| | |
| --- | --- |
| Owns | `src/http/ui/home.rs`, `chrome.rs`, `pages.rs`, `src/http/ui/mod.rs`, `templates/app.html`, `home*.html`, `more.html`, `src/store/arrivals.rs` (new), `src/calendar.rs` (new), `src/http/calendar.rs`, `src/http/ui/settings/security.rs`, `templates/settings_security.html`, `templates/series_upcoming.html` with its handler and its struct in `src/http/ui/series/`, `tests/calendar.rs`, `tests/arrivals.rs`, `fusenet-cli/tests/serve_ui_home*.rs`, `calendar.sh`, `serve-ui.sh` |
| Calls | `attention::notices`, `Hub`, `Series::{wanted, upcoming}`, `Keys::calendar_key`, `Snapshot`, the tables `movie` and `episode` by reads of its own |
| Not | Any write of the store. The rest of `src/http/ui/series/` |
| Done | Home shows each of its sections full and empty (a heading and 0) at 360 and 1280 pixels. A phone has six places, none cut, with the badge on More. The feed is read by a parser that is not ours (the journey's), its lines are folded at 75 octets inside UTF-8, and an episode with no time is a whole day. No key but its own opens it, and a new one closes the old link and ends no session |

Home links to Movies only while `movies::BUILT`, so the lane is whole before lane 3 is.

## Stage 2, after stage 1 is merged

| Lane | Does | Owns | Done |
| --- | --- | --- | --- |
| 5: daily shows and anime (`night-numbering`) | Everything under that heading of the plan | What lane 2 owned, and `fusenet-tv/src/tvmaze.rs` | A daily show and an anime are found, filed and shown from the feed and from a search. A person's choice of numbering outlives a refresh. No release of a `seasons` show is read differently than before (the whole table of `tests/release.rs`) |
| 6: movies' upgrades and Replace (`night-movie-upgrades`) | `choose(movie, held, ..)`, the tick, Replace, `retire` for the movies library, Copy link on the movies' Upcoming | What lane 3 owned | The edges of Upgrades and Replace, on a movie |
| 7: notifications of movies (`night-movie-notices`) | A movie that is ready is one message, a Replace too, an upgrade none; a movie the watcher gives up is a failure | `src/store/movies.rs` (its settling), tests, `notifications.sh` | The journey tells of a movie. Small enough to go with lane 6 |

## Stage 3

Merge, bless the prose, set `CEILING`, the demo's content and its fakes (`up.sh` starts TMDB and Pushover, `seed.py` writes the movies), the reviews, the whole gate.
