# Watched series: one folder

Status: built, 2026-12-12. [plan.md](plan.md) says it in its sections.

## The problem

A watched show has two folders today: the series category's folder, where its job lands as the release came, and `[series] library`, where the import files it. That split is Sonarr's and SABnzbd's: two programs hand a file over through a folder. fusenet is one program, so nobody needs the folder in between, and the operator has to learn a second setting that a download client never had.

On the operator's server the `tv` category's folder is already the TV library (`dir = "/media/tv"`), so "isn't the library just the TV category's folder?" is the model people bring.

## The model

The series category's folder is the library. A category says where a job's files go; the series category files them as a library.

```mermaid
flowchart LR
  G[Series grab] --> W["work/ (the engine's, as for any job)"]
  W -->|engine publish| S["&lt;library&gt;/.fusenet/&lt;job name&gt;/"]
  S -->|import: rename| L["&lt;library&gt;/Show (Year)/Season NN/<br/>Show (Year) - S01E02 - Title [1080p].mkv"]
  S -->|then removed| X[gone]
```

| | Today | Proposed |
| --- | --- | --- |
| Where episodes go | `[series] library` | the folder of `[series] category` |
| Where the job lands | `<category folder>/<job name>/`, visible next to everything else | `<library>/.fusenet/<job name>/`, hidden from media servers |
| Settings to make before Add works | one, the library folder | none: the default `series` category is `complete_dir/series` |
| The import's move | a rename, or a copy across filesystems | a rename within one folder tree (the copy stays for a mount inside the library) |

## Decisions

| # | Decision | Why |
| --- | --- | --- |
| S-D8 | `[series] library` goes. The library is the series category's folder, resolved by `add::choice::output_dir_of`, the one function every job's folder already comes from. | One folder, one setting, one resolver. |
| S-D9 | A series grab publishes to `<library>/.fusenet/<job name>/`. | The engine keeps its publish, its crash recovery and its cross-filesystem copy unchanged; the import is then a rename on one filesystem. A dot folder is hidden from Plex and Jellyfin scans, so a release is never seen half-filed. |
| S-D10 | The series category is created with no Newznab numbers. | It claims 5000 today (`ensure_category`), so a grab from the Search page with no category picked may land raw in the library. A category the operator chose themselves, such as `tv`, keeps its numbers. |
| S-D11 | Settings, Series becomes one select, Category, over the categories in the file. Its folder is edited where every category's is, Settings, Categories. | The operator on the server above picks `tv` and is done. |
| S-D12 | No migration of `[series] library`. A file that still has it fails to load with the unknown key error. | No deployment sets it: the server's file has no `[series]`. Only the demo and the tests do, and they change with this. |
| S-D4 | Kept: series grabs still use a category of their own by default. | A connected Sonarr that also reads `tv` would race the import. Choosing `tv` is the operator's call once Sonarr is gone. |

## Code

| Where | Change |
| --- | --- |
| `fusenet-config` `Series` | Drop `library`. `raw.rs` drops the key. |
| `fusenet-server` `series/mod.rs`, `series/library.rs` | `Series::library()` becomes `library(&self) -> Library`, below. `set_library` and `SeriesError::{NoLibrary, LibraryPath, Library}` go. New `set_category(name)`, refused with `NoCategory` for a name that is not a category. |
| `series/add.rs` | No `NoLibrary` check. `ensure_category` with no Newznab numbers. |
| `add/adder.rs` | A job added with a series grab is published in its category folder's `.fusenet` (`INCOMING`). |
| `series/watch.rs` | While an absolute library is not a folder (a mount that is down), the step searches and grabs nothing and says so once, so the engine's `create_dir_all` never makes the library on the root disk. |
| `series/import.rs` | `Plan::library` is the library's root, which the job's publish made. `remove_finished` removes only a direct child of a `.fusenet` folder, the library's or the one it was before the category's folder changed. |
| `series/watch.rs` | The "no library folder is set" warning and its wait go. |
| `http/ui/settings/series.rs`, `settings_series.html` | The folder field becomes the Category select. `?then=add` and the gate on Add go. |
| `http/ui/series/` | Add is always a link to `/series/add`. |
| `scripts/demo/up.sh`, `check.sh`, the `series.sh` journey | The category's `dir` instead of `library`. |

```rust
/// Where a watched show's episodes go: the series category's folder.
pub struct Library {
    root: PathBuf,
    /// A full path the operator gave; never made by fusenet, which may be a mount that is down.
    full_path: bool,
}

impl Library {
    pub fn root(&self) -> &Path;
    /// `<root>/.fusenet`, where a series grab's job is published.
    pub fn incoming(&self) -> PathBuf;
    /// Whether a release may be grabbed: a full path has to be a folder that is there.
    pub fn is_there(&self) -> bool;
}
```

`episode.file` stays a path below the library, so a change of category or folder leaves the recorded files where they were and the next import goes to the new place, as a category's change does for its jobs today.

## UI prose

Sentences go and none come: the Settings, Series hint, the Add redirect's line and the "no library folder is set" warning. `CEILING` is lowered by the count.

## Tests

`Tests:` commit first, failing without the change:

- A completed grab's job is published under `<library>/.fusenet/` and its video renamed to `<library>/Show (Year)/Season 01/…`; `.fusenet/<job>` is gone after.
- A show can be added on a fresh config, and its episode lands in `complete_dir/series/Show (Year)/…`.
- `[series] category = "tv"` with `dir = "<absolute>"` files into that folder.
- An absolute library that is not there: no grab, one warning, nothing made on disk; once the folder is there, the grab and the import go through.
- A crash between publish and import, and between import and settle, converges (the existing tests, on the new paths).
- The series category made on first add has no Newznab numbers, and a Search page grab of a TV release does not land in it.
- `[series] library` in a file is the unknown key error.
- Settings, Series: the select lists the categories, saves `[series] category`, refuses a name that is not one.
- The prose test with the lowered ceiling; the browser test adds a show with no setup.
- The `series.sh` journey and the demo's `check.sh` on the new layout.

## Open

- Plex and Jellyfin skip a folder whose name starts with a dot, so S-D9 holds (both forums say so; checked 2026-12-12).
- A job someone else adds to the series category (the SABnzbd API, a picked category on Search) lands raw at `<library>/<job name>/`, as it does today. Importing such a job when it names a watched show's episode is in [Later](plan.md#later), with importing a library that is already on disk.
