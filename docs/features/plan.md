# Movies, notifications, upgrades and the rest: build plan

`fusenet serve` watches movies as it watches series, tells a phone what happened, replaces a file by a better one, opens on a page that says how things stand, gives a calendar feed, and finds daily shows and anime. This is the plan of record for branch `night` and the lanes that merge into it. [lanes.md](lanes.md) says who builds what.

The scaffold is built: the migrations 014 to 017, the config keys, the domain types, the notification outbox and its loop, `fusenet_tv::upgrade`, `collect` (what series and movies share), the routes, and the fake TMDB and Pushover. A section says **Built** for what is there and **Lane** for what is not.

## Contents

- [Decisions](#decisions)
- [Facts, and where they are from](#facts-and-where-they-are-from)
- [Notifications](#notifications)
- [Upgrades and Replace](#upgrades-and-replace)
- [Movies](#movies)
- [Home and navigation](#home-and-navigation)
- [Calendar feed](#calendar-feed)
- [Daily shows and anime](#daily-shows-and-anime)
- [What series and movies share](#what-series-and-movies-share)
- [Later](#later)

## Decisions

| # | Decision | Why |
| --- | --- | --- |
| F1 | The event is written in the commit of what made it happen; messages are made from events later, in one commit; a try is counted before the send. | Nothing is lost to a crash and nothing is told twice but a message whose answer was lost, which Pushover gives no way to recognise. |
| F2 | "Failed for good" is a job nothing in fusenet tries again: one that is no show's or movie's, or the fifth blocked release of an episode in a week, when the watcher gives it up. | A show's failed release is followed by the next one at once, and a message for each is noise. |
| F3 | No priority per kind. | It is a second setting on each of six ticks, and a phone's own rules do it per application. |
| F4 | A message links to its page only when `[web] public_url` is set. | It is the one address the operator said a phone can use. An address guessed from a request may be `localhost`. |
| F5 | A service counts as stopped after two minutes, and not again until an hour after it was said to work, then two, four and so on up to a day for each stop that was told of in a week. A stop that lasts six hours is told of whatever came before. One that stays down is told of again after a week. | Most breaks of a news server are over within two minutes. A server that is down forty minutes and up forty was 36 messages a day, and is ten on the first day and two on each after it. |
| F6 | An automatic upgrade is told to nobody; a Replace a person asked for is. | The episode was ready already. |
| F7 | A better source of the same resolution replaces nothing. | N8 ends at the wanted resolution, and a second download of each episode for Blu-ray over WEB is what people turn upgrades off for. |
| F8 | "Accept lower" takes a release that *states* a lower resolution, never one that states none. | An unstated one may be anything, the wanted resolution included. |
| F9 | The window counts from the first file fusenet fetched. A file found on the disk, and every file from before this version, has no window. | Turning upgrades on for an old show must not download it again. Replace works for these. |
| F10 | A replacement never takes the old file's name while that file is there: the new one gets ` (2)` before its quality when the name is taken. | The new file is in place before the old one moves, with no moment and no crash that leaves neither, on filesystems with no atomic exchange too. |
| F11 | The movies category is `films` by default. | `movies` is seeded, and a connected Radarr imports from it. |
| F12 | The TMDB key is the v3 `api_key`, sent in the query. | The outbound client sends no headers by design, so that no key follows a redirect. TMDB says both ways give the same access. |
| F13 | TMDB's key is entered in Settings, Movies and nowhere else. With no key, Add goes to `/settings/movies?then=add`, and a save from there goes on to `/movies/add`. | The operator, 2026-12-21. The pattern is commit `9a22fb4b`, the series library of PR #10. |
| F14 | A movie is refreshed every 24 hours, had or not. | Dates move, and TMDB's terms allow no copy older than six months. |
| F15 | The calendar key ends no session when it changes, and opens nothing but the feed. No other key opens the feed. | A calendar service stores the address it is given. |
| F16 | An episode with no time of day is a whole day in the feed, by the date where it airs. | TVmaze gives such an episode a made-up moment (noon UTC, or another), which is the wrong day in half the world. |
| F17 | A film's page offers Search while its file is below the wanted resolution and may still give way. | A film has one Search, where a show has a season's to look for a better copy with. |
| F18 | TMDB's logo and notice are in a section Credits at the foot of Settings, Movies, and on no other page. | TMDB's FAQ asks for them in a section of the type About or Credits, and its terms for no place beside the content. The operator wants no sentence on the other pages. |
| F19 | Only a file fusenet placed is upgraded, replaced or retired by itself, and that is written down, never told from a name: before an import moves a video, the row of its grab says where it goes and how large it is (`placing`). Any other file that is found for an episode or a film is Have, with no release and no window. | A person's file may have any name, that of an import too. The first rule here, by the name and the quality, had a person's only copy removed a week after an upgrade. |
| F20 | A release a person grabs on the Search page is always filed as the episode or the film. A file fusenet placed gives way to it, as after Replace. One it only found stays where it is, and the new file is filed beside it and becomes the episode's or the film's. `file_placed` (migration 020) says which it is. | Grab says nothing of the file that is there. A person who wants their own file gone presses Replace. |
| F21 | Removing a show or a movie does not cancel its download, on purpose. | The operator, 2026-12-22. A person can delete the download from the queue. |

## Facts, and where they are from

Checked on 2026-12-21.

| Fact | Source |
| --- | --- |
| TMDB search: `GET /3/search/movie?query=`, with `year`, `primary_release_year`, `region`, `page`; `release_date` is `""` for none | <https://developer.themoviedb.org/reference/search-movie> |
| TMDB movie: `GET /3/movie/{id}`, with `append_to_response` | <https://developer.themoviedb.org/reference/movie-details> |
| Release dates by country; types 1 premiere, 2 limited theatrical, 3 theatrical, 4 digital, 5 physical, 6 TV | <https://developer.themoviedb.org/reference/movie-release-dates> |
| An `api_key` in the query and a bearer token give the same access | <https://developer.themoviedb.org/docs/authentication-application> |
| About 40 requests a second, which may change; honour a 429 | <https://developer.themoviedb.org/docs/rate-limiting> |
| The logo and a notice are required, in an About or Credits section, less prominent than the application's own mark; non-commercial use is free | <https://developer.themoviedb.org/docs/faq> |
| Nothing is cached longer than 6 months; the notice reads "This product uses TMDB and the TMDB APIs but is not endorsed, certified, or otherwise approved by TMDB." | <https://www.themoviedb.org/api-terms-of-use> |
| A wrong key is `401` with `status_code` 7 | measured against `api.themoviedb.org` |
| Pushover: `POST /1/messages.json` with `token`, `user`, `message`; `title` 250, `message` 1024, `url` 512, `url_title` 100 characters; tokens and keys are 30 letters and digits, device names up to 25 | <https://pushover.net/api> |
| Pushover: a 4xx is not repeated unchanged; after a 5xx or no answer wait at least 5 seconds; at most 2 connections; over the month's limit is a 429; many 4xx block the address | <https://pushover.net/api#friendly> |
| Pushover: `POST /1/users/validate.json` checks a user and a device | <https://pushover.net/api#validate> |
| iCalendar: CRLF lines folded at 75 octets (3.1); `\\`, `\;`, `\,`, `\n` in text (3.3.11); `PRODID` and `VERSION` (3.6); `UID` and `DTSTAMP` in each `VEVENT`, a `DATE` start alone lasts one day, a `DATE-TIME` start alone ends when it starts (3.6.1); `UID` is persistent and globally unique (3.8.4.7) | <https://www.rfc-editor.org/rfc/rfc5545> |
| Radarr asks `t=movie` with `tmdbid` and `imdbid` (no `tt`), then `t=search` with `q=Title Year` | <https://github.com/Radarr/Radarr/blob/develop/src/NzbDrone.Core/Indexers/Newznab/NewznabRequestGenerator.cs> |
| Sonarr asks a daily episode as `t=tvsearch&season=2024&ep=01/15`, and an anime episode as `t=search&q=Title 07` (two digits at least), then `season` and `ep` | <https://github.com/Sonarr/Sonarr/blob/develop/src/NzbDrone.Core/Indexers/Newznab/NewznabRequestGenerator.cs> |
| TVmaze gives `airdate`, the day where it airs, `airtime`, empty for a streamed episode, and an `airstamp` even then; a show has `type`, `genres` (with `Anime`), `language` and `schedule.days` | measured against `api.tvmaze.com` |

## Notifications

```mermaid
flowchart LR
  C[a commit: an import, a job's end] -->|same commit| E[(notice_event)]
  H[health watcher: servers, indexers, disk, engine, apps] --> E
  E -->|window over: join by topic, is it news?| R{rules: which destination wants the kind}
  R -->|one commit| M[(notice_message, one per destination)]
  M -->|try counted, then sent| T[Transport: Pushover]
  T -->|sent, or given up| M
  M -->|given up| A[Needs attention]
```

**Built.** The README of `crates/fusenet-server` ([Notifications](../../crates/fusenet-server/README.md#notifications)) has the modules, what counts as stopped, and the list of the files a second service touches, which a test holds. `domain::notice::Event` is what happened, with its `kind()`, `topic()`, `join()` and `told()`. `store::notices` is the outbox (migration 014). `notify::window::judge` decides when a topic is told of and whether it is news, `notify::health` writes the events that no commit does, and `notify::Notify` is the task. `notify::transport::Transport` is the seam: an enum with a variant for each service. Events written in a commit: `EpisodesReady` in `settle_series_grab`, `MovieReady` in `settle_movie_grab`, `DownloadsFinished` and `DownloadsFailed` in `job::apply`, and `DownloadsFailed` when a watcher gives an episode or a movie up that waits for a file.

| Rule | Value |
| --- | --- |
| Window of a topic | 30 seconds after its last event, 5 minutes after its first at most; 2 minutes for a service |
| Topic | the show, the movie, all failures, all finished downloads, the service, the matter |
| Tries | 5: at once, then after 1 minute, 5, 30 and 2 hours. A 4xx is given up at once, a used-up month (429) included |
| Too old | a message about something more than a day ago, which waits only when fusenet did not run, is forgotten: it says nothing of the destination |
| Kept | 30 days, and the last event told of each topic |

Edges:

- **A crash while a message is sent.** The try is counted, so it is sent again after its wait, 5 times at most. A message whose answer was lost may arrive twice. After the fifth it is given up as `fusenet stopped while it was sent.`
- **Two destinations** have a message each. One whose service does not answer holds up the other for one timeout of 10 seconds at most, as messages go out one after the other (Pushover allows two connections), and is left until the next step, so its other messages spend no try on the same outage.
- **A destination removed, renamed or turned off** loses the messages that wait for it. One added later hears only of what is routed after.
- **A service that came back while fusenet was down** is said to work: the first look after a start writes an event for each service that works, which is news only after a stop that was told of.
- **A news server that is back within two minutes** is known to be: the watcher has a server that just stopped probed at each look, where the check of every failing server runs every two minutes.
- **An indexer that fails once** has not stopped: it is asked seldom, and the next answer may be a quarter of an hour away. A refused key is a stop, and so are failures two minutes or more apart with no good answer between them.
- **An event of a newer version** after a downgrade is left out and logged.

- `[pushover] url`, which only the file sets, is one for every destination, so one that is added in the browser of a demo or a journey goes to the fake.
- `Outbound` has `Purpose::Notify { allow_private }`: a public host unless the service's `url` is not the default, no redirect followed, 10 seconds for a call. The keys are in the form body, which is never logged.
- What a message says is made plain in one place (`Told::new`), is redacted as a log line is, and is cut to Pushover's limits at a character, with `…`. A link over 512 characters is left out.
- **Settings, Notifications** (`/settings/notifications`) is list-first like Servers: a row of name, service, state and kinds with Test, Edit and Turn off. **Add Pushover** opens the form: user key and application token (masked; one from `_env` or `_file` says where it comes from and is not editable), device, sound (Pushover's own, and one the file names), name, a tick for each kind. Send a test sends a message through what the form holds, and first asks Pushover whether it knows the device, since a message to one it does not know goes to every device. `notify_edit::apply` writes the file.
- The reason a message was given up goes when a message or a row's Test arrives, or when the destination is changed.
- **Journey** `notifications.sh`: a Test, two destinations, an episode told of once with its link across a kill, a wrong key under Needs attention that goes once it is right.

## Upgrades and Replace

**Built**, for movies too: read "movie" for "episode" below, but for the packs. `fusenet_tv::upgrade`: `Wish { resolution, upgrade }` with `takes`, `rank`, `may_give_way`, `seeks` and `beats(offer, held, now)`, the one function that says whether an offer beats a file. Migration 015 has the columns. `collect::replaced::retire` moves and removes what gave way, for series and movies, whose watchers take turns.

| The file | An offer beats it when the wish takes it and |
| --- | --- |
| Replace was asked for | it is of the file's resolution at least, or of the wanted one |
| Within 14 days of `file_first`, upgrades on | it is of a higher resolution, up to the wanted one, or a later revision of the same resolution and source |
| Otherwise | never |

```rust
// fusenet-tv
pub struct Wants { pub episodes: .., pub seasons: .., pub held: BTreeMap<(u16, u16), Held> }
pub fn choose(show: &Show, wants: &Wants, offers: &[Offer], now: i64) -> Vec<Pick>;
// series service
pub async fn set_wish(&self, id: SeriesId, wish: Wish) -> Result<(), SeriesError>;   // replaces set_resolution
pub async fn replace(&self, id: SeriesId, episode: EpisodeId) -> Result<(), SeriesError>;
pub async fn keep(&self, id: SeriesId, episode: EpisodeId) -> Result<(), SeriesError>;
// collect/replaced.rs, for series and movies
pub async fn retire(store: &Store, now: Timestamp) -> Result<Vec<String>, Stopped>;   // what could not be done
```

1. **Look.** An episode is looked for when it is wanted, or when it has a file that something may beat. The feed serves both. The schedule adds a search a day and a week after `file_first` for an episode below the wanted resolution. Replace queues a person's search at once, and its episode is looked for whether it is monitored or not, with a search a day and a week after it was pressed. A search reads on past a page whose best is below the wanted resolution.
2. **Choose.** Rule 3 of `choose` becomes: every episode the offer covers is wanted, or has a file the offer beats. A season pack needs every *monitored* episode of the season to gain by it.
3. **Import.** The new file is placed under a free name. Each episode is judged again against the file it has at that moment: one that no longer gains keeps its file, and is neither missing nor a reason to block. Its download stays in the job's folder.
4. **Settle.** In one commit: the new file on its episodes, and a `replaced_file` row for each old path that no episode or movie names any more.
5. **Retire.** For a row with `moved` NULL: the file at `path` is a regular file of `size`, so it is renamed to `<library>/.fusenet/replaced/<id>/<name>` and `moved` is set. Seven days later that folder is removed, then the row. Each part is safe to run again.

Edges:

- **A season pack that upgrades some episodes** is taken only when all monitored episodes gain. Otherwise they are upgraded one by one.
- **A file of two episodes** is retired when both have another file.
- **A file the user replaced by hand** (another size at the recorded path): an automatic upgrade files nothing, and the row takes the file as it is on the disk with no `file_first`. If it changes between the settle and the retire, it is not touched and the `replaced_file` row goes.
- **A release grabbed on the Search page** is filed whatever it is of: an episode at a time in a pack, after a retry from History, and in whatever category the job was put. Only a file with `file_placed` that is on the disk as it was recorded gives way. Every other stays: one found when the show was added or in the way of an import, one from before migrations 018 and 019, one of another size, a link, and one no row knows. The new file gets the next free name (` (2)`) and no window, unless the episode had no file on record. A file that Replace was pressed on goes when the release is one Replace takes.
- **A file the user deleted** has nothing to retire; the new file is filed.
- **A file whose folder is gone too** may be on a disk that is not mounted, so the import waits and says so. It waits as well when a person deleted the folder: making it again, or taking the film or the show off the list, ends that. A library that had files and that is wholly empty, `.fusenet/replaced/` gone too, or that has only the folders of a person's own downloads, is the mount point of such a disk: nothing is grabbed for it or filed in it.
- **A name that differs in case only**, or a folder that is a link, can make the old file and the new one a single file. `retire` looks before it moves (`collect::files::one_file`), and leaves such a file alone. The listing of the folder decides between two names, as a share may make up the numbers of its files.
- **Replace** first records the file as it is on the disk, blocks `file_release` for the show, sets `replace_asked`, and queues the search. The old file stays until another is in. Replace of an episode with a live grab is refused. The mark goes when a file arrives, or when the person presses Keep, which is where Replace was and has an address of its own, so that a second tap on Replace is no second thought.
- **A crash** after the place and before the settle: the next step takes the new file by what the grab's row says of it, its path and its size, and no other file. After the settle: the retire is owed in the table.
- **A failed upgrade** blocks its release and queues a search only when Replace was asked for.
- **The library's folder changed**: a `replaced_file` row holds the folder it was in.

The show page: the resolution select gains the tick **Accept lower until it is found**, which any resolution hides and turns off; a row that is Have shows the job that brings a better file; its Details has **Replace**. **Tests:** the rules in `fusenet-tv`; on the watch kit each edge above, with the bytes and the size of the old file checked after; crash points between place, settle and retire. **Journeys** `movie-upgrades.sh`, the same of a film with what a phone is told, and `upgrades.sh`: 720p first, 1080p replaces it, the 720p is in `replaced/`; Replace takes another release of the same resolution and blocks the first.

## Movies

**Built.** Migration 016 (`movie`, `movie_grab`, `movie_block`, `movie_search`). `domain::movie`: `ReleaseDates::{home, sought_from}`, `MovieState`, `movie_state`. The job of a movie: `GrabOrigin::Movie`, `LibraryPick::Movie(MoviePick)`, its grab written with the job and carried over by a retry. `movies::Movies` with `library`, `has_key`, `clock` and `wake`. `[movies]`: `category`, `rss_every`, `api_key`, `region`, `metadata_url`, written by `settings::set_movies`; `Snapshot::movies_key`. The places and buttons of `/movies` and `/settings/movies` are parsed.

A movie's state is the first of these that holds:

| State | When |
| --- | --- |
| `Have(quality)` | it has a file |
| `Grabbed(job)` | a live grab is of it |
| `Wanted`, or `Unmonitored` | the day it is sought from has come |
| `ToCinemas(day)` | it is not in cinemas yet, and not at home before that |
| `ToHome(day)` | a digital or physical day is known |
| `InCinemas` | it is in cinemas and no day is known for home |
| `Announced` | no date is known |

Dates are those of `region`: cinemas is the first of type 3, else 2, else TMDB's `release_date`; digital is type 4 or 6; physical is type 5. It is sought from the earlier of digital and physical, or 90 days after cinemas. A premiere (1) counts as nothing.

`fusenet_tv::tmdb` and `fusenet_tv::movie` read TMDB's answers and the names of releases and choose one, and `movies::{Movies, Watch}` is the service and its watcher.

- **A release name.** The year is the last word of 1900 to 2099 before the first word of quality that has a word before it, so `Blade.Runner.2049.2017`, `1917.2019` and `Wonder.Woman.1984.2020` are read right. A name that numbers an episode or a season is no movie's, nor is one that says nothing of a picture (a soundtrack, a book).
- **Never taken:** `CAM`, `HDCAM`, `CAMRip`, `TS`, `HDTS`, `TELESYNC`, `TC`, `HDTC`, `TELECINE`, `SCR`, `SCREENER`, `DVDSCR`, `BDSCR`, `WORKPRINT`, `WP` and `3D`, in every spelling, each as a word after the year, or in the title when the title is not the movie's own, so the film `Cam` (2018) can be had and `Movie.TS.2024` cannot. Neither are the files of a disc (`COMPLETE.BLURAY`, `DVD9`), which hold no video the library takes, a trilogy or a collection, a trailer, the extras alone.
- **A dub** (`GERMAN`, `FRENCH` with no `MULTi`, `DL` or English beside it) is taken only for a movie whose own language is not English: `movie.original` is set for each of those, also when the two titles are the same.
- **It is this movie** when an id both have is equal and the name's year is within one of the movie's; or, with no id in common, when the title's key is the title's or the original title's and the year is the movie's `year` or `year_was`. A name with no year needs an id. The key of a movie's title keeps a year that ends it (`Wonder Woman 1984`), unlike `title::key`.
- **A movie whose year moves:** `year_was` keeps the one before, so releases named by either match. The folder follows the title and the year until something is grabbed or filed, then never. It never becomes one that is in the library already, and a movie that got `Title (Year) [<tmdb id>]` beside another of that name keeps it when the other is removed, whose file is still there.
- **Asked** as Radarr asks: `t=movie&cat=2000` with `tmdbid` and `imdbid`, and when nothing is grabbed `t=search` with `q=Title Year`, then the same with the original title. The feed is `t=movie&cat=2000` every `rss_every`, while a movie is wanted.
- **When:** an hour, a day, a week and thirty days after the day it is sought from, then every thirty days. A person's Search always asks, whatever the date, and ends. It may take a release that was blocked, when there is no other. It says why nothing was taken: no release, only a cam, only other resolutions, or no indexer that answered.
- **Filed** as `Title (Year)/Title (Year) [quality].ext`, the largest video that is no sample. A second large video is left with the job's folder. No video blocks the release.
- **A movie TMDB no longer has** (404) stays as it is and is logged once. A 429 or a 5xx ends the step's reads for 15 minutes, as does a key TMDB refuses, which is written once as a warning; a new key or region ends the wait. A movie whose read failed is read after every other that is due, so one that TMDB always answers 500 for holds up none. A date that is gone is taken away; a year that is gone stays, as releases are matched by it.
- **The settling** writes `Event::movie_ready` in its commit, for a movie that had no file.
- **Giving up** is told once, at the fifth blocked release in a week, one with no video included (`movie.gave_up`). It is told again only after a file came or a person asked for a search or a Replace.

Pages, each like its Series twin: `/movies` (tabs Movies, Wanted, Upcoming; title, year, state; Add), `/movies/add` (search, hits with year and a TMDB link, resolution, Accept lower until it is found, and Add), `/movies/{id}` (facts, state, Monitored, resolution, Accept lower until it is found, Search, Remove, the file and Replace), `/movies/wanted`, `/movies/upcoming` (the next 90 days, cinemas and home apart, with Subscribe and Copy link). The category of a film's job links to its page in the Queue and in History. **Settings, Movies** holds the key (masked, with Test), the region and the category with its folder. The credit is TMDB's logo and the notice above, in a section Credits at the foot of that page and nowhere else (F18): the terms ask for both, so the notice is the one sentence this feature adds, by N5.

**Tests:** `fusenet-tv` a table of release names, and answers in the shape of TMDB's reference in `fixtures/tmdb/` (none is captured, as TMDB answers only with a key); fuzz targets `movie_title` and `tmdb_movie`; the service and the watcher against `TmdbServer`, the fake indexer and news server; each edge above. **Journey** `movies.sh`: Add with no key goes to Settings, the key passes Test, the save goes on to the search, a movie out at home lands in the library, one in cinemas is not asked for, a CAM release is left alone.

## Home and navigation

**Built.** `/` has, in this order: what downloads now (up to 5, with their progress, from a stream of its own kind of the same frames as the Queue's), what needs attention (`attention::notices`), what arrived in 7 days, what airs or comes out in the next 7, and how many episodes and movies are wanted. Each is a heading with its count and links; one with nothing in it is the heading and 0.

`Store::week(now, since, until)` reads the shows and the movies in one transaction. A file counts as arrived by `file_first`, so an upgrade is no arrival (F6). `crates/fusenet-server/README.md`, "Home and More", has the rest.

The rail is Home, Queue, Search, Series, Movies, History, Settings, System. A phone shows Home, Queue, Search, Series, Movies, More; More is `/more`, a page of the other three, and carries the badge of System. A login with no page asked for lands on `/`, and one asked for by `/queue` goes back to the queue. **Tests:** each section empty and full, the phone's six places at 360 pixels, the badge, `serve_ui_browser` on both widths. **Journey:** `serve-ui.sh` gains Home and More.

## Calendar feed

**Built.** `calendar_key` in `[web]`, generated like the others, `Keys::opens_calendar`, and `GET /calendar.ics?key=`: 401 without the key. `episode.airdate` and `episode.timed` (migration 017), which every show's next refresh fills.

```rust
// calendar.rs
pub struct Entry { pub uid: String, pub summary: String, pub when: Airs, pub stamp: Timestamp, pub url: Option<String> }
pub enum Airs { At(Timestamp), On(AirDate) }   // store/arrivals.rs
pub fn tag(entries: &[Entry]) -> String;          // the ETag, without the stamps
pub fn write(entries: &[Entry]) -> String;   // pure: RFC 5545
pub async fn entries(app: &AppState, now: Timestamp) -> Result<Vec<Entry>, StoreError>;
```

- Monitored episodes of watched shows and the cinema and home days of monitored movies, from 30 days back to 365 ahead.
- `UID` is `tvmaze-<episode>@fusenet`, `tmdb-<movie>-cinemas@fusenet` or `tmdb-<movie>-home@fusenet`: the source's ids, so a show removed and added again has the same events, and a moved date moves its event.
- **Time zones.** A timed episode is `DTSTART:20240115T010000Z`: the calendar shows it in the zone of whoever looks, and no `VTIMEZONE` is needed. One with no time, and a movie, is `DTSTART;VALUE=DATE:20240114`, the same day everywhere. There is no `DTEND`: fusenet does not know how long an episode is.
- `DTSTAMP` is when the show or the movie was last refreshed. `TRANSP:TRANSPARENT`, so nobody is busy.
- The answer is `text/calendar; charset=utf-8` and `Cache-Control: private, no-cache`, with a weak `ETag`: a client that polls every few minutes is answered 304 until an event changes.

Upcoming of Series and of Movies has **Copy link** (`calendar_macros.html`); Settings, Security makes a new key, which ends no session. **Tests:** folding inside a UTF-8 character, escapes, a hostile title with a line break, each edge of the range, a date that moves keeps its `UID`, no other key opens it and it opens nothing else. **Journey** `calendar.sh`: the link of the page, parsed by the script's own reader.

## Daily shows and anime

**Built.** `fusenet_tv::Scheme` is how a show is numbered, `release::parse_as(title, scheme)` reads a name so, and `Numbers` says which episodes its numbers are. `series.numbering` keeps the scheme (migration 017), and `Series::set_numbering` a person's choice.

The rule over all of it: a name that can be read two ways is read as neither. A release that is missed can be found by hand, and one that is taken for another episode is filed as it.

- **The guess:** `Anime` among the genres is `absolute`; type `Talk Show` or `News`, or four or more days in `schedule.days`, is `daily`; else `seasons`. It is made when the column is NULL and never again, so what a person set stays.
- **A show by seasons** reads every name as before. `tests/seasons_as_before.rs` holds 400,000 random names to what the reader said before this.
- **A date** names the episode with that `airdate`, the day where it airs, and no neighbour: a daily show has an episode the day before too. A date that several episodes share, specials included, names none, as the file is one of them. `05.04.2024` is April or May, so it is none.
- **An absolute number** counts the numbered episodes of the seasons from 1 on, or from the first year when TVmaze names seasons by year. `01-12` is a batch, taken when each is wanted. `v2` is revision 2. Specials and an episode 0 have none. The count ends at the first hole, since every number after it could be off by one.
- **It needs the show's title.** An equal id is not enough for a bare number: indexers give the ids of the show to `Show Second Season - 05` too.
- **A season beside the number** (`S2 - 05`, `2nd Season - 29`) counts in the season or over the show, whichever is an episode of that season. When both are, or the number could be the season's next episode, it is none.
- **A date or a count beside `S02E05`** has to name the same episode.
- **The time** of the post says no when it is 7 days or more before the episode airs (another show of that title), or in the week in which a later season's episode of the same number aired (a group that counts from 1 again).
- The seasonal form is accepted for every scheme. An absolute number is read only for a show that is `absolute`: `Show - 24` is no episode of any other.
- **Asked:** daily as `t=tvsearch` with `season=2024&ep=01/15`, and by the last two years for more than one episode; anime as `t=search&cat=5070&q=Title 07`, and by the title for more than one. Then the seasonal request, for what that did not find.
- **Filed** by season and number, as every episode is, whatever the release was called. The files of a job are read by the scheme that makes the release's title its episodes, so a change of the numbering while it is fetched changes nothing.
- **An episode TVmaze takes back** and that has a file stays, and in a show that is counted it loses its number and is listed as a special. Setting `absolute` by hand reads the show from TVmaze at once, for this.

The show page has a select, Numbering, among its facts. **Tests:** `numbering.rs` (tables of 89 daily and 109 anime names), `numbers.rs`, `series_numbering.rs`, `serve_ui_series_numbering.rs`. **Journey** `numbering.sh`.

### Other titles

**Built.** Most groups post an anime under its Japanese title, so `Sousou no Frieren` has to reach `Frieren: Beyond Journey's End`. `series_title` (migration 019) keeps the other titles of a show with who says each: TVmaze, or a person on the show's page. TVmaze's are `GET /shows/{id}/akas`, `[{"name", "country"}]` with `country` null for the show's own (<https://www.tvmaze.com/api>, which allows 20 calls in 10 seconds), the first 100 of them.

- **Read** with the show, as its third call, when it is added and at each refresh. A show without them is added all the same, and they are asked for again 15 minutes later. A step reads three shows, 9 calls. A show from before gets them at its next refresh, and nothing is searched for because of them.
- **A title a person takes away** stays as a removed row, so no refresh brings it back. One a person adds outlives TVmaze's list.
- **They match** wherever the show's own title does, whatever its numbering: the feed, a search, Replace, and the files of a job.
- **Never:** a title of a season or a part (`Overlord II`, `2nd Season`, `Yuukaku-hen`, `Star Kitchen 2`), as its releases count from 1 again, and one of another year than the show's.
- **Only with an id that agrees:** a title that another watched show has too, its own or another, and one that is short (under 6 letters, 3 in another script) or of common words alone. This holds for two shows of one own title as well: `Twin.Peaks.S01E01` is of neither, and `Twin.Peaks.2017.S01E01` or a country that only one of them has says which.
- **Asked by text**, which only an anime is: its own title, then at most two others, then by season, each only when the ones before did not find every episode. First a person's titles, then the ones in Latin letters of the country the show is from (Japan, China, Korea and Taiwan for an anime), then those with no country, then English ones. One in another script or of a country that translates it is matched and not asked by.

| A search of one episode | Requests to an indexer before | Now |
| --- | --- | --- |
| By season or by date | 1, or 2 | the same |
| Anime, found by its own title | 1 | 1 |
| Anime, found by another title | 2, and nothing found | 2 or 3 |
| Anime, found by none | 2 | 2 with no other title to ask by, 3 or 4 with one or two |

Two others is the most a step has the asks for: four requests of five pages are its 20.

What can still go wrong: TVmaze lists a title that is also the name of a show nobody here watches. One of six letters or more in common use would match that show's releases when they carry no id. The words that are known to be common are a list in `fusenet_tv::title`, and Remove on the page takes such a title away.

**Tests:** `title.rs`, `choose.rs` and `tvmaze.rs` of `fusenet-tv` (with TVmaze's answers for three real shows), `series_titles.rs`, `serve_ui_series_titles.rs`. **Journey** `numbering.sh`.

## What series and movies share

**Built.** `collect`, which neither owns:

| Module | Holds |
| --- | --- |
| `collect::Library` | the folder of a category, its `.fusenet`, whether it is there |
| `collect::files` | the videos of a job's folder, `place` (never replaces, across filesystems too), the removal of the job's folder |
| `collect::offers` | the posts of the indexers as `Offer`s, what was grabbed lately, what an indexer did not have |
| `collect::stand` | what becomes of the file that is there when a release is imported, and a free name beside it |
| `collect::replaced` | the files that gave way, a week in `.fusenet/replaced/` |
| `collect::step` | what stops a watcher's step, how long a failed import waits |
| `store::library` | a grab for a show or a movie, written with its job, carried over by a retry; the SQL of when a search is due |
| `fusenet_tv::upgrade` | what is taken, in which order, and what replaces a file |

How a show or a movie is named, matched, scheduled and shown stays with each.

## Later

- Importing a library, quiet hours: not in this plan, by the operator.
- A second transport: the README of `crates/fusenet-server` lists the files it touches.
- A Sonarr and Radarr `/api/v3` subset for Seerr.
- TMDB collections, and a movie's editions.
