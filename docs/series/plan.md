# Watched series: build plan

`fusenet serve` watches TV series the way Sonarr does. A user adds a show, fusenet learns its episodes from TVmaze, finds each aired episode it wants on the indexers, downloads it, and files the video in a library folder. Sonarr needs a downloader and an indexer manager beside it. fusenet already is both, so a watched series needs no download client, no category handoff and no import from another program's folder.

This plan is built on branch `series-watch` and lands on `main` through one pull request. [one-folder.md](one-folder.md) changed it after: the library is the series category's folder, and `[series] library` is gone.

## Contents

- [Goals and non-goals](#goals-and-non-goals)
- [Decisions](#decisions)
- [The loop](#the-loop)
- [Data model](#data-model)
- [Crates and modules](#crates-and-modules)
- [The service](#the-service)
- [Parsing a release title](#parsing-a-release-title)
- [Choosing a release](#choosing-a-release)
- [The watcher](#the-watcher)
- [Import](#import)
- [Config](#config)
- [UI](#ui)
- [Testing](#testing)
- [Milestones](#milestones)
- [Later](#later)

## Goals and non-goals

### Goals

- Add a show by searching TVmaze. Choose to want every episode, only future episodes, or none.
- Keep each show's episode list current: new episodes, changed titles and air dates.
- Find every wanted, aired episode: by a search when the show is added or a button is pressed, and by reading each indexer's newest TV releases every 15 minutes.
- Grab the best release for the show's resolution, and never grab a release that failed before.
- When the job completes, move each episode's video into `<library>/<Show (Year)>/Season NN/` under a fixed name. The library is the series category's folder. When the job fails, block that release and look again.
- Show the shows, their seasons and episodes, and each episode's state on a Series page.

### Non-goals for this branch

- Upgrades. Once an episode has a file, fusenet does not look for a better one.
- Anime absolute numbering and daily shows by date, which were built later ([features plan](../features/plan.md#daily-shows-and-anime)).
- A Sonarr-compatible `/api/v3` for Overseerr or Jellyseerr.
- Renaming files that are already on disk, or taking one that has another name than the import gives.
- Posters. The CSP allows no outside images, and a proxy for them is not needed for the loop.

## Decisions

| # | Decision | Why |
| --- | --- | --- |
| S-D1 | TVmaze is the only metadata source. | No key, at least 20 calls per 10 seconds, data under CC BY-SA 4.0, which asks for a credit link. TVDB and TMDB need a key ([plan Q38](../web-server/plan.md#other-questions)). Its shows carry `thetvdb` and `imdb` ids, so a search can still ask an indexer by `tvdbid`. |
| S-D2 | Parsing, the TVmaze reader and the choice of release live in a new crate, `fusenet-tv`, with no IO. | The same split as `fusenet-newznab`: the hostile input is parsed in a crate that can be fuzzed and unit-tested without a server. |
| S-D3 | The watcher learns a job's end by reading the job row, not from a hook. | Nothing announces the end of a job today (`post.rs`, `dispatch.rs`). Reading state converges after a crash or a restart, and post-processing needs no change. |
| S-D4 | Series grabs go to their own category, `series` by default, created on first use. | A connected Sonarr lists every job in `tv` and tries to import it ([plan, One-click grab](../web-server/plan.md#one-click-grab)). fusenet moves the file away, so the two would race for it. |
| S-D5 | An episode's state is derived from three stored facts: the air date, a file, and a live grab. | A stored state field would have to be kept in step with the job and the clock. Derived, it cannot disagree with them. |
| S-D6 | Every request to an indexer goes through `Indexers::search` and `release::grab`. | Limits, backoff, the cache, the release rows and the grab's fallback across copies apply as for any other search. |
| S-D7 | The UI adds no fixed sentence. A line made from data, such as a count, may raise the prose ceiling by exactly its lines. | The operator allowed raising the ceiling for dynamic text on 2026-12-08; a fixed sentence still needs the operator by name (`AGENTS.md`). The TVmaze credit is a link in the table header. |
| S-D8 to S-D12 | The library is the series category's folder, a series grab is published in its `.fusenet` folder, the category is made with no Newznab categories, Settings, Series is a select of the categories, and `[series] library` is gone with no migration. | [one-folder.md](one-folder.md). |

## The loop

```mermaid
flowchart LR
  A[Add show] -->|TVmaze show + episodes| S[(series, episode)]
  R[Refresh every 12 h] -->|TVmaze| S
  S --> W{Wanted: monitored, aired, no file, no live grab}
  W -->|on add, on a button| Q[tvsearch per season or episode]
  T[Every 15 min] --> F[Each indexer's newest TV releases]
  Q --> C[choose: parse, match show, episodes wanted, resolution, not blocked]
  F --> C
  C -->|release::grab, category series| J[Job]
  J -->|row Completed| I[Import: rename videos from library/.fusenet into the show's folder]
  J -->|row Failed| B[Block the release, want the episodes again]
  I --> S
  B --> W
```

## Data model

Migration `011_series.sql` adds six tables. The statements below are abridged: the file has the `CHECK`s, the keys and every index.

```sql
CREATE TABLE series (
  id          INTEGER PRIMARY KEY AUTOINCREMENT,  -- never reused: a link to a removed show finds nothing
  tvmaze      INTEGER NOT NULL UNIQUE,
  tvdb        INTEGER,
  imdb        TEXT,
  title       TEXT NOT NULL,
  year        INTEGER,
  status      TEXT NOT NULL,            -- TVmaze: Running, Ended, To Be Determined, In Development
  network     TEXT,
  folder      TEXT NOT NULL,            -- "Show (Year)", made safe once at add, never renamed
  resolution  TEXT NOT NULL,            -- any, 480p, 576p, 720p, 1080p, 2160p, unknown
  monitored   INTEGER NOT NULL,         -- new episodes are monitored when this is 1
  added       INTEGER NOT NULL,
  refreshed   INTEGER                   -- last good TVmaze read
);
-- UNIQUE INDEX series_folder (folder COLLATE NOCASE): two shows never share a folder

CREATE TABLE episode (
  id          INTEGER PRIMARY KEY AUTOINCREMENT,
  series      INTEGER NOT NULL REFERENCES series(id) ON DELETE CASCADE,
  tvmaze      INTEGER NOT NULL UNIQUE,
  season      INTEGER NOT NULL,
  number      INTEGER NOT NULL,
  title       TEXT NOT NULL,
  aired       INTEGER,                  -- unix seconds of the airstamp, NULL when unknown
  monitored   INTEGER NOT NULL,
  file        TEXT,                     -- path below the library once imported
  file_size   INTEGER,
  file_quality TEXT,
  UNIQUE (series, season, number)
);

CREATE TABLE series_grab (
  nzo_id      TEXT PRIMARY KEY,         -- the job; the job row is the truth about its state
  series      INTEGER NOT NULL REFERENCES series(id) ON DELETE CASCADE,
  indexer     INTEGER NOT NULL,
  guid        TEXT NOT NULL,
  title       TEXT NOT NULL,
  quality     TEXT NOT NULL,
  grabbed     INTEGER NOT NULL,
  settled     INTEGER                   -- set once imported or blocked; the row stays as history
);

CREATE TABLE series_grab_episode (
  nzo_id      TEXT NOT NULL REFERENCES series_grab(nzo_id) ON DELETE CASCADE,
  episode     INTEGER NOT NULL REFERENCES episode(id) ON DELETE CASCADE,
  PRIMARY KEY (nzo_id, episode)
);

CREATE TABLE series_block (
  series      INTEGER NOT NULL REFERENCES series(id) ON DELETE CASCADE,
  title       TEXT NOT NULL,            -- a release is blocked by its title on every indexer
  reason      TEXT NOT NULL,
  blocked     INTEGER NOT NULL,
  PRIMARY KEY (series, title)
);

CREATE TABLE series_search (            -- a durable queue of searches
  id          INTEGER PRIMARY KEY,
  series      INTEGER NOT NULL REFERENCES series(id) ON DELETE CASCADE,
  season      INTEGER,                  -- NULL and episode NULL: the whole show
  episode     INTEGER REFERENCES episode(id) ON DELETE CASCADE,
  asked       INTEGER NOT NULL,
  CHECK (episode IS NULL OR season IS NULL)
);
-- UNIQUE INDEX series_search_once (series, COALESCE(season, -1), COALESCE(episode, -1)):
-- a search that is asked again while it waits is one row
```

A search is a row until the watcher has run it: the watcher reads the queue (`queued_series_searches`) and takes a row out (`finish_series_search`) after the search ran, so a search that was running when the process stopped runs again. A block of a release's title and the searches for the episodes it left without a file are written in the same commit as the settling of its grab (`settle_series_grab`), so a step that runs again after a crash finds nothing to settle.

An episode's state is a function of the row, its live grab and the time:

```rust
pub enum EpisodeState {
    Unaired,                 // aired is NULL or later than now
    Unmonitored,             // aired, not monitored, no file
    Wanted,                  // aired, monitored, no file, no live grab
    Grabbed(NzoId),          // a series_grab with settled NULL names it
    Have(Quality),           // file is set
}
```

The first of these that holds decides it: a file (`Have`), then a live grab (`Grabbed`, even before the air time), then no air date or one after now (`Unaired`), then not monitored (`Unmonitored`), else `Wanted`. `domain::episode_state` is that one function.

A grab is live while `settled` is NULL. The watcher settles it when the job row reaches history.

## Crates and modules

| Where | What |
| --- | --- |
| `crates/fusenet-tv` (new, no IO) | `release::parse`, `title::key`, `tvmaze::{read_search, read_show, read_episodes}`, `choose::choose`, `AirDate`, `Quality` |
| `crates/fusenet-testserver/src/tvmaze.rs` | A fake TVmaze: a real HTTP server with shows and episodes set by the test, a request log, and 429 and 500 faults |
| `crates/fusenet-config` | `[series]`: `category`, `rss_every`, `metadata_url` |
| `crates/fusenet-server/src/store/series.rs` | The tables above, their reads and writes: `series.rs` (a show and its episodes), `series/refresh.rs` (bringing the episodes in step with TVmaze), `series/grabs.rs` (grabs, blocks, the queue of searches) |
| `crates/fusenet-server/src/domain/series.rs` | `SeriesId`, `EpisodeId`, `SearchId`, `Monitor`, `AddHow`, `SeriesTarget` and `episode_state` |
| `crates/fusenet-server/src/series/` | `mod.rs` (`Series`, the service), `tvmaze.rs` (the client through `Outbound`), `add.rs` (lookup, add, refresh), `model.rs` (what the pages and the watcher read), `error.rs`; then `watch.rs` (the task), `hunt.rs` (search and RSS into `choose` and `release::grab`) and `import.rs` |
| `crates/fusenet-server/src/http/ui/series/` | The Series pages |

`fusenet-tv` depends on `serde`, `serde_json` and `thiserror`, all in the workspace already. No new crate from crates.io is needed.

## The service

`series::Series` is what the pages and the watcher are built on. It is built with the store, the live settings, the config writer and an `indexers::Clock`, held by `AppState` (`app.series()`), and it reads TVmaze through `Outbound` with `Purpose::Metadata`: a public host unless `metadata_url` is not the default, redirects followed, answers capped at 8 MiB. Every call returns `SeriesError`.

| Call | Does |
| --- | --- |
| `lookup(q)` | A TVmaze search: `Vec<ShowHit>`, best first. A blank search asks nothing |
| `add(tvmaze, AddHow { resolution, monitor })` | Refused with `Already(id)` for a watched show. Reads the show (`/shows/{id}`) and its episodes with the specials (`/shows/{id}/episodes?specials=1`; TVmaze embeds no special in a show), makes the `[series] category` if the file lacks it (its folder named like it, no Newznab categories), stores the show, watched, with its network's country (`All`: every episode monitored and a search of the whole show queued, the watcher woken; `Future`: the episodes with no date or after now; `None`: none). `All` and `Future` set `monitor_new`, so the episodes TVmaze adds later are monitored; `None` does not. The folder is `Title (Year)` through `folder_name`. An episode with a file under the import's name for it in the show's folder is stored with that file, in the same commit, so it is Have before the first search is queued: the season folders are read by the import's own rule, off the async runtime, no link is followed and no file is changed. What cannot be read is left out |
| `refresh(id)`, `refresh_due(now)` | Reads the show again. A new episode is monitored when `monitor_new` says, a changed title, date or country is taken, an episode TVmaze dropped is deleted unless it has a file or is being fetched, and a special with no number is found again by its id only. `refresh_due` reads the shows not read for 12 hours, at most 5 a call (10 calls, half of TVmaze's 20 in 10 seconds), and leaves a show whose read failed alone for 15 minutes |
| `remove(id)` | Deletes the rows of the show; the files stay |
| `set_monitored(target, on)` | A show's toggle watches the show or stops (`series.monitored`) and leaves each episode's own flag; a season's sets its episodes; an episode's sets it. Searches for nothing |
| `ask_search(target)` | A person's ask: a row of the queue of searches, and a notification on `wake()`. With no indexer on it is refused with `NoIndexer` and queues nothing |
| `set_resolution(id, resolution)` | What later grabs of the show are of. The files that are here stay, and nothing is searched for because of it |
| `set_category(name)`, `library()` | Writes `[series] category` as the file spells the name, refused with `NoCategory` for a name the file has no category of. `library()` is that category's folder, resolved as every job's folder is |
| `list()`, `detail(id)` | What the Series pages read: a count line for each show, and a show with its seasons, the state of each episode, the grab of each the watcher settled last (`last`), its file, what became of the last search of the show, each season and each episode (`LastSearch`: when, and the episodes grabbed or why none), and its specials with no number apart |
| `wanted(limit, offset)`, `upcoming()` | The episodes across shows: those wanted now (aired, looked for, no file and no live grab), the newest first, with their count; those that air in the next 14 days, the soonest first |
| `hunt(id)` | What the watcher reads of a show, in one read: the episodes it wants and the facts of each season, the show as `choose` reads it (its keys, ids, year, country and resolution), the row of each episode by season and number, and the blocked titles |

An episode is looked for when its show is watched (`series.monitored`), it is monitored itself and it has a number: that is what makes an aired episode with no file and no live grab `Wanted`, what a hunt wants, and what a search of the show looks for. The counts are of every episode that aired and has a number, monitored or not. A special TVmaze gives no number (a `significant_special`, like a film between seasons) is stored with a NULL number, listed under Specials and never looked for: the store gives these apart (`SeriesEpisodes::specials`), so the watcher and the import, which name an episode by season and number, never see one.

A target is `SeriesTarget::{Show(SeriesId), Season(SeriesId, u16), Episode(SeriesId, EpisodeId)}`; an episode that is not the show's is refused. What the watcher writes it writes through the store: the grab's rows in the commit that adds its job (`Store::add_series_job`), `settle_series_grab` (the files of a finished job, or a block that queues the searches again), `block_series_title`, `queued_series_searches` and `finish_series_search`.

## Parsing a release title

`release::parse(title: &str) -> Option<Release>` reads a scene or P2P name.

```rust
pub struct Release {
    pub show: String,                    // the words before the numbering, as written
    pub numbering: Numbering,
    pub quality: Quality,
    pub revision: u8,                    // 1, or 2 for PROPER or REPACK, 3 for REAL.PROPER
}

pub enum Numbering {
    Episodes { season: u16, episodes: Vec<u16> },   // S01E02, S01E02E03, S01E02-E04, 1x02, S01.E02, S01.EP02
    Season { season: u16 },                         // S01, Season 1, S01.COMPLETE
    Daily { year: u16, month: u8, day: u8 },        // 2024.01.15, parsed, not matched yet
}

pub struct Quality { pub resolution: Resolution, pub source: Source }
pub enum Resolution { Unknown, R480, R576, R720, R1080, R2160 }
pub enum Source { Unknown, Tv, WebRip, WebDl, Bluray, Remux }
```

`title::key(name) -> String` makes the key two titles are compared by: lowercase, `&` read as `and`, a Latin letter with a mark read as the letter without it (Latin-1 Supplement and Latin Extended-A, so `ß` is `ss`), every run of non-alphanumerics dropped, a trailing year dropped. `"Marvel's Agents of S.H.I.E.L.D. (2013)"` and `"Marvels.Agents.of.S.H.I.E.L.D"` both give `marvelsagentsofshield`, and `Shōgun` and `Shogun.2024` both give `shogun`. `title::Name::new(name)` reads a name as its `key`, the `year` the key leaves out (`Battlestar.Galactica.1978` has year 1978), which is how a release is told from another show of the same title, and its key `without_country`, when the name ends in `us`, `uk`, `au`, `nz` or `ca` after another word.

A season number alone is the whole season only. When the word after it is `Vol`, `Volume`, `Part`, `Pt`, `Disc`, `Disk`, `Extras`, `Bonus`, `Special`, `Specials` or `Featurettes` (with or without a number), the release is a part of a season and gives `None`, so `Stranger.Things.S04.Part.1` is never taken for the whole of season 4. When it is `Episode`, `Ep` or `E` and a number (`Show.Name.S01.EP01`), the release is that episode, and a list or a range of them (`S01.EP01-EP03`) gives `None`.

Hostile input: a title is at most 1,024 bytes (longer gives `None`), and an episode list holds at most 50 numbers. A fuzz target, `release_title`, runs `parse` on anything.

## Choosing a release

`choose::choose(show: &Show, wants: &Wants, offers: &[Offer]) -> Vec<Pick>` is pure.

- `Show` is the show's title keys (its title, and its title without a year), its `tvdb` and `tvmaze` ids, the `year` of its first episode, and its resolution.
- `Wants` is the episodes the show wants now, keyed by `(season, number)`, with each season's count of monitored episodes and whether the season has fully aired.
- `Offer` is one release from a search or a feed: indexer, guid, title, size, the `ids` and `attrs` of the item, and whether its title is blocked.

An offer is accepted when every rule holds:

1. Its title parses, and its numbering is `Episodes` or `Season`.
2. It is this show: the item's `tvdbid` or `tvmazeid` equals the show's (an id of 0, which an indexer writes for no match, is no id, as it is to Sonarr; the Newznab reader leaves it out of the item's ids), or, when the item has neither, the parsed show's key is one of the show's keys. A parsed show that ends in a year (1900 to 2099, after another word) also needs that year to be the show's `year`, so `Battlestar.Galactica.1978.S01E05` is not the show of 2003; a release with no year matches by key alone, and a show with no year is no release that names one, since the year cannot be confirmed. A parsed show may also end in a country word (`us`, `uk`, `au`, `nz`, `ca`) that the show's key lacks, so `The.Office.US` is the show `The Office`; the whole key is tried first (`This.Is.Us` stays itself), and a show whose own title has another country refuses it. The show does not say which country it is of, so the item's ids and the year are what tell `The.Office.UK` from `The.Office.US`.
3. Every episode it covers is wanted. A season pack also needs its season fully aired and every monitored episode of it wanted.
4. Its resolution is the show's, or the show's is `any`.
5. Its title is not blocked.

The accepted offers are ranked, best first, by: resolution for `any` (1080p, 720p, 2160p, 576p, 480p, unknown), then source (remux, Blu-ray, WEB-DL, WEBRip, TV, unknown), then revision, then the number of wanted episodes covered, then the indexer's priority, then the oldest post. The picture comes before the revision, as in Sonarr: a `PROPER` 480p is not a 1080p WEB-DL, and a `PROPER` replaces a release of its own picture and source only. The picks never overlap: walking the ranked list, an offer is picked only when none of its episodes is in an earlier pick.

## The watcher

`series::Watch` is one task, spawned in `serve.rs` beside the indexers' upkeep. It has a stepped form for tests, as `Watcher` has, and reads the time the series service reads (`indexers::Clock`). It steps every minute, and at once when `Series::wake` says so (an add, a button). Beside the steps, and not held up by one, it reads `Store::job_changes` every 2 seconds and settles alone when the count moved, so a job that ended is imported or blocked within seconds. Each step runs these in order and is safe to rerun after a crash:

1. **Settle.** For each live grab, read its job row. Completed: import, then settle. Failed: block the release's title with the reason `failed: <the kind>` (`failed: incomplete`), so that a page can say what History says of it and never the engine's message, settle, and queue a search for the episodes it left without a file. A job that is gone (the user deleted it from history) is blocked the same way with the reason `removed`. History retention never deletes a job while a grab that is not settled names it, so a job is gone only by the user's hand. In the queue or held: nothing. A settled grab keeps its `outcome`: `imported`, or the reason of its block. An episode with five grabs blocked in the week before is held: the settlement queues no search of it, and only a search of the episode that a person asked for grabs it (one `series` warning says so). A failed job retried from History takes its grab with it: the retry's transaction moves the grab to the new job (a job whose script runs again keeps its id), makes it live again, and deletes the block and the waiting searches its settling wrote.
2. **Refresh.** Each show read from TVmaze more than 12 hours ago is read again (`Series::refresh_due`). A show that gained episodes has a search of the whole show queued.
3. **Search.** While an indexer is enabled, the searches the schedule says are due are queued first, then the queue is worked, the searches a person asked for first and then the oldest; with none a person's search ends as `no indexer answered`, and the others stay. A search a person asks for always ends: it is refused at once while no indexer is on. A waiting row of `series_search` says who asked in its `note`, which holds the result once the search ran. The schedule: a wanted episode is due an hour after it airs, then a day, a week and 30 days after, then 30 days after its last search (`episode.searched`, which every search sets for the episodes it asks for), while no waiting search names it, its season or its show; a season with one episode due gets a search of the episode, one with more a search of the season, those due longest first, at most 20 a step. A search a person asked for gets what it names. Of one episode it ignores the episode's blocks and hold, whether it or the show is monitored, and that the release was grabbed for it before; it takes no pack for the one episode. Of a season it looks for the monitored episodes, or for every aired one when none is monitored, whether the show is watched or not. Of the show it looks for what the show wants. It changes no monitor flag, and never searches for an episode that is here or being fetched. Every other search keeps every rule. A search of the whole show asks for each season that wants something in turn, and ends once, when all of them were asked for. A season that wants one episode is a `tvsearch` with `season` and `ep`; one that wants more is one `tvsearch` with `season`. A search asks by `tvdbid` when the show has a TheTVDB id, else by `tvmazeid`, and by `q` with the title only for a show with neither. A search reads the merged answer a page of 100 at a time (`offset`), the next page while an episode it is for has no pick of `choose` on the pages read and the indexers have more, up to 5 pages, and grabs what `choose` picks of all of them. A season whose 5 pages ran out first, with releases of the show numbered by episode or season on them, is asked for each episode it still wants; a season whose pages hold only dated releases (a talk show's) is not, as `choose` takes no dated release and a search of each episode would find only more. A step asks the indexers at most 20 times, a page being one ask; a search the asks ran out on goes on in the next step (from its start after a restart, which finds what it grabbed), and so does one that no indexer answered, unless a person asked for it: that one is over, as `no indexer answered`; one that an indexer refused (error 200 to 203) and none answered is over, as nothing found. A search that ran is marked finished with the number of episodes that the releases it grabbed hold (a pack of ten is 10) and a note (`nothing wanted`, `nothing found`, `no indexer answered`), and the rows that finished a week before go.
4. **Feed.** Every `rss_every` (15 minutes by default), one `tvsearch` with only the TV category for each enabled indexer, and only while some show wants an episode. The items go to `choose` for every show, held episodes left out. The feed is not counted in the 20.

While the library is a full path that is not a folder (a disk not mounted), a step searches and grabs nothing and says so once: a job's publish would make the folder on the disk below. Each pick is grabbed with `release::grab_first` over the copies of its post, best first, in category `[series] category`, published in `<library>/.fusenet/`, origin `GrabOrigin::Series`, and its `series_grab` row is written in the commit that adds the job (`Store::add_series_job`): a job is never there without its grab, and a grab that cannot be written, of a show removed meanwhile, adds no job. A release that no copy of could be had is left out for that step and the rest chosen again, so the next best release is tried at once; it blocks nothing, and the episode stays wanted. A copy its indexer did not have (a takedown, or a page that is no NZB) is not asked for again for a day. One step of a search asks an indexer for at most ten releases in vain; when some of them are gone, the search goes on behind them in the next step, all searches together for at most a hundred such releases of an indexer a day. A release whose NZB was had and that the add path refused (a duplicate that `no_dupes = "discard"` drops) is blocked with the reason `not added: <why>`, since each fetch of it would be refused the same way. The picks of one choice hold no episode twice, and the show is read again before the next choice, so an episode is never grabbed twice. A release grabbed for a show in the last 14 days is taken: no show whose name it fits grabs it again, but for its own show when a person searches for the episode.

## Import

When a grab's job is Completed, its row gives the finished folder, `<library>/.fusenet/<job name>/`. The import is blocking file work in `series/import.rs` that reads no database: the watcher tells it which episodes the job holds.

1. List the folder, recursively (8 folders deep, 10,000 entries), for videos: regular files, not links, with the extension `mkv`, `mp4`, `m4v`, `avi`, `ts` or `wmv`. Skip a file that has the word `sample` in its name or in the name of a folder it is in, and that is under 300 MB. The listing says whether it looked at every entry; one that did not counts as a video left over.
2. Match each video to the grab's episodes: parse its file name; a name that numbers episodes is those of them that the grab holds. A video whose name numbers no episode is the episode of a grab that holds one, when it is the folder's only video. Of two videos of one episode the larger is it.
3. Move each matched video to `<library>/<Show (Year)>/Season NN/<Show (Year)> - SxxEyy - <Episode title> [<quality>].<ext>`. A file of several episodes is named `SxxEyy-Ezz` when they follow one another and `SxxEyyEzz` when not, and has all their titles joined with ` + `. Every part made from TVmaze text goes through `fusenet::folder_name`, and a name that would be longer than 255 bytes loses the end of its show part, then of its title. The library folder itself must be there: the import makes the show's folders in it and never the library, which may be a mount that is down. The move is a rename that never replaces (`renameat2` with `RENAME_NOREPLACE`, or a hard link and the removal of the source where the filesystem's rename cannot refuse); across filesystems it is a copy to `.fusenet-import.part` in the season folder, an fsync, the same rename and the removal of the original, and the copy is not begun when the target's filesystem has less room than the file. A file of the same size at the target is the same import made before, and the original, if it is still there, is taken away. A file of another size, or one that takes the name while the copy runs, is never replaced.
4. An episode with no matched video is looked for in its season folder, by a name this import gave: that is what a step finds that runs again after the move and before the grab was settled. A file that is there, whoever put it, is the episode's file, of the quality its own name says: the brackets the import writes, else the words a release name would have.
5. Record the file on each episode, then settle the grab. The quality of a file the import moved is the release's.
6. Remove the job's folder when the listing looked at all of it and either every video it lists is in the library and an episode has a file, or the import placed nothing and an episode got no video (a release with nothing the library takes is not kept to fill the disk), and the folder is a direct child of `<library>/.fusenet`.

An episode of the grab with no video found stays wanted, and the import is still settled: the release is blocked with the reason `no video for S01E02`, and the episode is searched for again. An import that cannot be made (the library gone or not a folder, the library cannot be written, no room for the copy) leaves the grab live and writes one `series` warning; a failed import is made again a minute later, then 5, 15 and 60 minutes, then every 6 hours (`series_grab.tries`, `next_try`).

## Config

```toml
[series]
category = "series"             # its folder is the library; created on first add if missing
rss_every = "15m"               # 5m to 24h
# metadata_url = "https://api.tvmaze.com"   # tests point this at the fake
```

`category` is written from Settings, Series by a signed-in session only, and only as a category the file has. Its folder is set on Settings, Categories like any category's. `metadata_url` is read from the file only, never from the UI. A `metadata_url` that is not the default may be a private address.

## UI

The rail gains **Series** between Search and History.

| Page | Path | Shows | Actions |
| --- | --- | --- | --- |
| Series: Shows | `/series` | Tabs: Shows, Wanted, Upcoming. A count, `N series`. A table: title, network, status, episodes had of aired, next air date, by title without a leading The, A or An. Add | Sort by a header (title, status, missing episodes, next air; again for the other way), add a show, open a show |
| Series: Wanted | `/series/wanted` | The tabs, a count, `N wanted`, and the watched shows with aired episodes that are looked for and have no file and no live grab, the one with the newest first, 20 a page. Each show folds over its newest 20: episode, title, air date, state | Search a show or an episode |
| Series: Upcoming | `/series/upcoming` | The tabs, a count, `N in 14 days`, and the episodes looked for that air in the next 14 days, the soonest first | Open a show |
| Settings: Series | `/settings/series` | A tab of Settings with a select, Category, of the file's categories (the series category first while the file has none of its name), which writes `[series] category`, and that category's Folder, the library | Save |
| Add | `/series/add` | A search field labelled Show, a count, `N shows`, and the results as a table: title, year, network, status, a TVmaze link; a watched show's row has Added, a link to it | Add, with the resolution and Monitor (all, future, none) |
| Show | `/series/{id}` | The facts, then a table per season, the newest first and the specials last; a season with nothing to do (every episode had, or aired and not looked for) folded under its heading. A row: number, title, air date, state (Unaired; Unmonitored; Wanted, with the reason its last grab was blocked, linked to the job, and what its last search came to; the Queue's word for the job that fetches it, linked to it; Have with its quality and a link to the job that imported it, and the path of its file in its Details) | Search the show, a season or an aired episode that is not here. Monitor or unmonitor the show (watch it), a season or an episode. Change its resolution. Remove the show (files stay) |

Every button posts with the CSRF header and answers htmx with the changed fragment, and a plain form with a redirect, as History does. A toggle's answer sends its season's heading and the show's count out of band. A Search answers with its button, busy while its row of the queue waits. A page has one poller, which asks every 2 seconds while a job fetches an episode of the page or a search waits (`/series/{id}/live?since=…&rows=…&searches=…`, `/series/wanted/live`): it names what the page shows that can change, and its answer is 204 until something did, then what differs, out of band, with a notice of what each search that is over came to, in episodes (`Season 1: 6 episodes grabbed`, `S01E02 Pilot: nothing found`). On a phone a row is two lines, its state, toggle and Search on one, every button at least 44 px.

## Testing

No mocks. Every test that needs TVmaze starts the fake from `fusenet-testserver`; every test that needs an indexer starts the fake Newznab indexer; every test that downloads starts the NNTP test server.

| Layer | Holds |
| --- | --- |
| `fusenet-tv` unit tests | A table of at least 60 real-world release titles with their parse; `title::key` pairs; every rule of `choose`, each with a test that fails when the rule is removed; the TVmaze reader on captured JSON |
| Fuzz | `release_title` and `tvmaze_show` |
| `fusenet-server` tests (`series_*.rs`) | Add and refresh against the fake TVmaze; a search grabs the wanted episode and not an unaired or had one; the feed grabs a new episode; a failed job blocks the release and the next search grabs another; a completed job's video lands at its library path; a crash between import and settle converges on the next step; a show's removal leaves the files |
| `fusenet-cli` tests | The Series pages in the empty and full states, the rail, the prose test (only data lines added, the ceiling raised by them), and one browser test that adds a show and sees an episode reach Have |
| verify journey | `series.sh`: serve, add a show from the fake TVmaze with nothing set first, watch the episode download into the library's `.fusenet` and land in the library |

## Milestones

| # | Unit | Ends when | Built |
| --- | --- | --- | --- |
| S1 | `fusenet-tv`: parse, key, TVmaze reader, choose, fuzz targets | Its tests and `cargo +nightly fuzz build` pass | `506be8a0` |
| S2 | Fake TVmaze in `fusenet-testserver`; `[series]` in `fusenet-config` | Their tests pass | `721a62b3` |
| S3 | Store migration and `store/series.rs`; TVmaze client; add and refresh | Server tests add and refresh a show against the fake | `d45f579a` |
| S4 | The watcher: search, feed, grab, settle, import, block | Server tests run the whole loop against the fakes | `1fa6e381` |
| S5 | The Series pages | CLI UI tests and the browser test pass, no fixed sentence added | `e4dfc2d9` |
| S6 | verify journey, READMEs, `AGENTS.md` layout row | `scripts/ci-local/run.sh` and the journey pass | the merge of `series-s6-journey`; `series.sh` and `serve-tvmaze` |

## Later

- Upgrades to a better resolution until a cutoff.
- A Sonarr `/api/v3` subset so Overseerr and Jellyseerr can add shows.
- Importing a library whose files have other names than the import gives.
- A show with no TheTVDB id is searched by its TVmaze id, so only on indexers whose caps list `tvmazeid`; an indexer that takes neither is read through the feed only, so an episode of such a show waits for its release to be among an indexer's newest.
