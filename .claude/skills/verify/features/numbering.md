# Serve: daily shows and anime

The releases of a talk show are named by the day it aired, and those of an anime by one count over its seasons. The section Daily shows and anime of `docs/features/plan.md` has the rules.

## Sub-features

- `num-guess` a show is numbered by season, by air date or by absolute number as TVmaze's type, genres and days say.
- `num-daily` an episode is asked for by its day, taken from a release of that day alone, and filed by its season and number.
- `num-anime` an episode is asked for by the title and its number over the seasons, and filed in its season.
- `num-neither` a name that can be read two ways, a part of a day, an OVA and a recap are left alone.
- `num-choice` Numbering on the page of a show changes how its releases are read from then on, moves no file, and outlives every refresh.

- `num-titles` the page of a show lists its other titles, TVmaze's and a person's, and when each counts. An episode its own title does not find is asked for by another. A title that is taken away finds nothing, and one that is added does.

## How to get to it (user POV)

- Open a show. Numbering is the last of the facts under its title, and Other titles is folded under the last season.

## Driving it with scripts/numbering.sh

Preconditions: `PAYLOAD="desk.mkv:200000 kitchen.mkv:300000 tea.mkv:250000 wrong.mkv:100000" .claude/skills/verify/scripts/launch.sh --serve --serve-news --serve-indexer --serve-tvmaze`, then `scripts/doctor.sh` is all `ok`.

- **`numbering.sh`.** Starts a TVmaze and an indexer of its own from catalogs it writes, and points the settings at them. It adds a talk show and an anime, searches for an episode of each, and compares each file with the posted one. Every wrong release is listed at 2160p, so that it would be taken first if it were read. Evidence: `$RUN/evidence/numbering/` (the catalogs, the library's files, the request files).

## Gotchas

- The TVmaze and the indexer that `launch.sh` starts are asked for nothing. The journey stops its own when it ends.
- Batches, versions, a shared day, a hole in the count and a change of the numbering while a release is fetched are held by `crates/fusenet-server/tests/series_numbering.rs`, and a title that two shows have, a refresh and a TVmaze that gives no titles by `series_titles.rs` beside it, and `crates/fusenet-tv/tests/`.
