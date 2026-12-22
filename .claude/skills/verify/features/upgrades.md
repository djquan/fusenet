# Serve: upgrades and Replace

A show that is wanted at one resolution can take a lower one until the wanted one is found, and then the better file replaces the one that is there. A person can also ask for another file in the place of a bad one. The section Upgrades and Replace of `docs/features/plan.md` has the rules; the README of `crates/fusenet-server` has what is built.

## Sub-features

- `upg-tick` Accept lower until it is found, beside the resolution on a show's page, posts `upgrade` with the resolution. It is off for every show until it is ticked, and any resolution has no use for it.
- `upg-first` the first release of the wanted resolution or a lower one is taken at once.
- `upg-better` for 14 days after the first file, a release of a higher resolution, up to the wanted one, or a `PROPER` of the same quality replaces it. The new file is whole in the library first, and then the old one goes to `<library>/.fusenet/replaced/<n>/`, where it is kept 7 days.
- `upg-same` another release of the same resolution replaces nothing by itself.
- `upg-replace` Replace, in the Details of an episode that is here, blocks the release its file came from, searches at once, and keeps the file until another is in the library. Pressed twice it is one ask. Keep takes it back.

## How to get to it (user POV)

- Open a show, choose its resolution and tick Accept lower until it is found. In the row of an episode that is here, open Details and press Replace.

## Driving it with scripts/upgrades.sh

Preconditions: `PAYLOAD="a.720p.mkv:200000 b.1080p.mkv:300000 c.1080p.mkv:310000" .claude/skills/verify/scripts/launch.sh --serve --serve-news --serve-indexer --serve-tvmaze`, then `scripts/doctor.sh` is all `ok`.

- **`upgrades.sh`.** Makes three catalogs for the fake indexer from the posted files: the first lists a 720p release of `S01E01`, the second a 1080p one too, the third another 1080p one. It points the `[[indexer]]` of the settings at an indexer of its own for each, with a reload. It adds the show, ticks the box, monitors and searches season 1, and waits for each file, which it compares byte for byte with the posted one, in the library and in `replaced/`. Evidence: `$RUN/evidence/upgrades/` (the catalogs, the library's files at each stage, the row before and after, the indexers' request files).

## Gotchas

- The indexer that `launch.sh` starts is asked for nothing: the journey changes the `url` of its entry before the show is added. The journey stops its own indexers when it ends.
- The week in `replaced/`, the 14 days, a crash between each two steps and a file a person changed meanwhile are not driven here, as they need a clock and a process that dies: `crates/fusenet-server/tests/series_upgrades.rs` and `series_crash_points.rs` hold them.
