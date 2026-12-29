# Serve: watched movies

`fusenet serve` watches movies as it watches shows: a person adds a film, fusenet learns from TMDB when it comes out at home, finds a good copy on the indexers once it has, downloads it, and files the video in the folder of the movies category. The plan is `docs/features/plan.md`, Movies.

## Sub-features

- `mov-key` TMDB needs the operator's own key, which is entered on Settings, Movies (`/settings/movies`) and nowhere else. With none, Add on Movies goes there (`?then=add`), and a save that leaves a key goes on to `/movies/add`. Test asks TMDB; Save refuses a key TMDB refuses. The page shows a mask.
- `mov-roots` Settings → Import registers additional movie libraries. The journey imports a second copy from another folder, compares the two files and checks that a root in use cannot be removed. The CLI tests restart the server and check the job and final file under the selected root.
- `mov-add` `/movies/add?q=` lists what TMDB finds, and Add posts the resolution. The movie is stored in the folder `Title (Year)`, and the category is made if there is none. Adding one that is watched goes to its page. Accept lower until it is found is beside the resolution, off, and hidden for any resolution.
- `mov-when` By default the watcher waits for the first digital or physical release in the region, or 90 days after cinemas when neither date is known. Search from also offers In cinemas and Announced. A person's Search always asks.
- `mov-details` Posters opens a preview. The movie page downloads `movie.nfo` and links to recommendations and the collection, directors and cast that TMDB listed.
- `mov-discover` Discover opens popular, upcoming and top rated movies, a collection, a director, an actor or a public TMDB list. Follow monitors future additions or every missing movie and future additions. `movies_service.rs` moves the clock to prove a follow skips removed movies and a list reads the next page.
- `mov-watchlist` Import watchlist reads an IMDb CSV or Trakt JSON export once. The journey imports Film Returns and keeps Film at 1080p. The CLI tests clear a pending import while the provider holds its response.
- `mov-choose` a release is this movie by its TMDB or IMDb id, or by its title and year. A cam, telesync, telecine, screener or workprint, a 3D or disc image, a collection, a trailer and a dub are never taken.
- `mov-import` the video is filed as `Title (Year)/Title (Year) [quality].ext`, byte for byte, the job's folder goes, and the page says Have.
- `mov-upgrade` a film with that tick takes the first release of the wanted resolution or a lower one, and for 14 days a better one replaces its file by the rules of [upgrades](upgrades.md). The replaced file is whole in `<library>/.fusenet/replaced/<n>/` for 7 days. Search is offered while the file is below the wanted resolution.
- `mov-replace` Replace, in the Details of a film that is here, blocks the release its file came from, searches at once, and keeps the file until another is in the library. Keep takes it back.
- `mov-told` a destination that wants movies is told once that a film is ready, and again after a Replace, with a link to its page. An upgrade is told to nobody.
- `mov-links` the category of a film's job links to the film in the Queue and in History, and Upcoming has Copy link.
- `mov-readd` Remove leaves the file, and a movie that is added again has it.

## How to get to it (user POV)

Open `/movies`, press Add, enter the key when asked, type the film's name, press Add on its row. The movie's page says what it is (Not out, In cinemas, Wanted, the Queue's word for its job, Have) with its days.

## Driving it with scripts/movies.sh

Preconditions: `PAYLOAD="Film.2020.1080p.WEB-DL.H264-FUSE.mkv:300000" .claude/skills/verify/scripts/launch.sh --serve --serve-news --serve-tmdb`, then `scripts/doctor.sh` is all `ok`. The fake TMDB takes `$TMDB_KEY` and knows Film (2020, at home) and Film Returns (in cinemas since yesterday). The journey starts an indexer of its own, whose catalog has a cam, a trilogy and a remake of 1987 beside the one good release, and a telesync of Film Returns.

## Driving it with scripts/movie-upgrades.sh

Preconditions: `PAYLOAD="a.720p.mkv:200000 b.1080p.mkv:300000 c.1080p.mkv:310000" .claude/skills/verify/scripts/launch.sh --serve --serve-news --serve-tmdb --serve-pushover`, then `scripts/doctor.sh` is all `ok`. It makes three catalogs from the posted files, each with one release more, and points the `[[indexer]]` at an indexer of its own for each, with a reload, as `upgrades.sh` does. Each file is compared byte for byte with the posted one, in the library and in `replaced/`. Evidence: `$RUN/evidence/movie-upgrades/`.

## Gotchas

- The week in `replaced/`, the 14 days, a crash between each two steps and a file a person changed meanwhile are `crates/fusenet-server/tests/movies_upgrades.rs` and `movies_crash_points.rs`.

- The journey takes a few seconds: each add and each Search wakes the watcher, and it looks at the jobs every 2 seconds.
- The browser's side (the poller, the notice of a search, a phone's width) is `crates/fusenet-cli/tests/serve_ui_movies.rs`.
- TMDB is asked again for each movie once a day, which no journey waits for: `crates/fusenet-server/tests/movies_service.rs` moves the clock.

The movies journey opens **Activity** and checks the release name, import decision and next search heading.
