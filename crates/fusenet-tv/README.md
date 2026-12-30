# fusenet-tv

Watched series and movies for fusenet, with no IO: it takes text and returns values. `fusenet serve` uses it to read what TVmaze says about a show, to read the name of a release, and to choose which of the releases that indexers offer to grab. It does not fetch, store or move anything; `fusenet-server` does that.

The hostile input here is a release name from an indexer and a JSON answer from TVmaze. Both are read with limits that are checked before anything is built.

## Entry points

| Item | Role |
| --- | --- |
| `release::parse` -> `Release` | A scene or P2P name, or a file name: the `show` as written (before the numbering), the `numbering`, the `quality` and the `revision` (1, 2 for `PROPER`, `REPACK` and `RERIP`, 3 for `REAL.PROPER`) |
| `release::Numbering` | `Episodes { season, episodes }` for `S01E02`, `S01E02E03`, `S01E02-E04`, `S01E02-04`, `S01E01-S01E03`, `1x02`, `S01.E02`, `S01.EP02` and `Season 1 Episode 2`; `Season { season }` for `S01`, `S01.COMPLETE` and `Season 1`, never for a part of a season (`S01.Vol.1`, `S01.Part.1`, `S01.Disc.1`, `S01.Extras`); `Daily(AirDate)` for `2024.01.15` and `2024-01-15` |
| `release::parse_as`, `Scheme` | The same for a show whose releases number its episodes by `Seasons` (what `parse` does), by `Daily` air date or by `Absolute` number. It also reads `Numbering::Absolute` (`Show - 05`, `Show - 01-12`), `Numbering::InSeason` (`Show S2 - 05`), more forms of a date (`15.01.2024`, `20240115`, `15 Jan 2024`) and a second numbering beside the first (`Release::also`) |
| `Numbers` | Which episodes of a show those are, from the episodes TVmaze lists: `episodes(release, posted)` is one answer or `None`, never a guess between two |
| `Quality`, `Resolution`, `Source` | `480p`, `576p`, `720p`, `1080p` (and `1080i`), `2160p` (`4K`, `UHD`); `HDTV` (and `PDTV`, `SDTV`) as `Tv`, `WEBRip`, `WEB-DL` (and `WEB`), `BluRay` (and `BDRip`, `BRRip`) and `REMUX`. Read from the words after the numbering, the first of each. Each has one text (`1080p`, `WEB-DL`, `1080p WEB-DL`, `unknown`, and `any`, a profile key or a resolution for `choose::ResolutionFilter`) that `Display` writes and `FromStr` reads in any case, which is how a store keeps them |
| `title::key` | The key two spellings of a title share: lowercase, `&` read as `and`, a Latin letter with a mark (Latin-1 Supplement and Latin Extended-A) read as the letter without it, every run of other characters dropped, a last word that is a year (1900 to 2099) dropped when a word comes before it |
| `title::Name::new` | A title or a release's show part read for comparing: its `key`, the `year` that ended it, which the key leaves out, and the key `without_country` when its last word is `us`, `uk`, `au`, `nz` or `ca` and a word comes before it |
| `title::worth` -> `Worth` | What another title of a show is good for: a release that has it is the show, or is it only when an id agrees (too short, or of common words), or never (a season's or a part's title, or one of another year) |
| `tvmaze::read_search` -> `ShowHit` | `GET /search/shows?q=`: the score and the `Show` of each hit |
| `tvmaze::read_show` -> `Show` | `GET /shows/{id}`: id, name, page, premiere (`AirDate`), status, network (the web channel when there is none) and its country (ISO 3166, `US`, `GB`), `thetvdb` and `imdb` ids, and the `Episode`s of `?embed=episodes` when it has them, which TVmaze lists with no special |
| `tvmaze::read_episodes` -> `Vec<Episode>` | `GET /shows/{id}/episodes?specials=1`: the episodes with their air time in unix seconds, and the `significant_special`s with no number among them, the only answer that lists them. Held to the same limits as a show |
| `tvmaze::read_titles` -> `Vec<OtherTitle>` | `GET /shows/{id}/akas`: the other titles, each with its country, `None` for the show's own. The first `MAX_TITLES` (100) of up to `MAX_TITLE_BYTES` (300) are kept and the rest left out |
| `choose::choose` -> `Pick` | The offers to grab, from a `choose::Show`, the `Wants` and the `Offer`s: five rules, then a ranking, then no two picks that share an episode |
| `choose::is_numbered_release` | Whether an offer is a release of the show numbered by episode or season, wanted or not: the first two rules of `choose`. The watcher asks a search of each episode only when a cut season search held one |
| `choose::Wants` | What the show wants now: the `episodes` that have no file, those `held` that have one a better file may replace, and the facts of each season |
| `choose::Wants::{in_season, season_pack}` | The episodes wanted in a season, and the episodes a pack of the whole season would give, when it has fully aired and every monitored episode of it is wanted. `choose` reads the season pack rule from it, and so does the watcher when it plans a search |
| `movie::parse` -> `MovieRelease` | The name of a movie's release: the `title` before the year, the `year`, the `quality`, the `revision`, whether it is `dubbed`, and the `Flaw` that says nobody wants it: a leak (cam, telesync, telecine, screener, workprint, in every spelling), 3D, the files of a disc, several movies, extras |
| `movie::key` | The key two spellings of a movie's title share. It keeps a year (`Wonder Woman 1984`), and reads `II`, `Two` and `2` as one |
| `movie::choose` -> `Pick` | The one offer to grab for a `movie::Wanted`. `movie::read` and `choose_listed` are its two halves, for a list that many movies are compared with |
| `tmdb::read_search`, `tmdb::read_movie` | `GET /3/search/movie` and `GET /3/movie/{id}?append_to_response=release_dates`, with the days it comes out in one region |
| `AirDate`, `parse_rfc3339` | A calendar date from year 1 to 9999 and its unix second; an RFC 3339 time with its offset to unix seconds, by hand |

`tvmaze::Show` is what TVmaze says, and `choose::Show` is what the choice needs (title keys, the doubtful ones apart, ids, the year of its first episode, and the resolution wanted); the two are different types in different modules.

## What the readers do with what they are sent

- **Release names:** a name longer than `MAX_TITLE_BYTES` (1,024) or one that names more than `MAX_EPISODES` (50) distinct episodes is `None`. So is a name with no numbering (a movie, an anime name that numbers its episodes with a bare `- 05`, which `parse_as` reads for a show that is `Absolute`), a pack of several seasons (`S01-S03`, `Seasons 1-3`), a part of a season (a season number followed by `Vol`, `Volume`, `Part`, `Pt`, `Disc`, `Disk`, `Extras`, `Bonus`, `Special`, `Specials` or `Featurettes`, so a pack of `S04.Part.1` is never taken for the whole of season 4), an episode labelled `EP`, `Episode` or `E` after a season that goes on as a list or a range (`S01.EP01-EP03`), and a range that runs backwards or into another season. The show is empty for a file named `S01E02.mkv`.
- **The numbering is the first of the strongest kind.** `S01E02` and `S01` come before `Season 1`, which comes before `1x02`, which comes before a date, so `Show.24x7.S01E01` is season 1, `The.Four.Seasons.2025.S01E01` is no pack of seasons and `9-1-1` is no date. `PROPER` and the picture are read after the numbering only, so a show called `The Proper Show` has revision 1.
- **TVmaze answers** over `tvmaze::MAX_BYTES` (8 MiB) are refused before they are parsed, and a list of more than `MAX_EPISODES` (20,000, twice Days of Our Lives) episodes or `MAX_HITS` (1,000) hits is `ReadError::TooMany`. The list is read through a visitor that keeps the first of them and skips the rest without building them. Unknown fields are ignored. A show needs an `id` and a `name`. A text of a show or an episode is one line, cut to `MAX_TEXT_BYTES` (500), as TMDB's are; an address that is longer is none, and an IMDb id is `tt` and at most ten digits.
- **Specials** TVmaze gives no `number` are kept, with none, when TVmaze calls them `significant_special` (a film between seasons), and left out otherwise (a making-of, a pilot that never aired). An episode with no season, one whose season or number does not fit 0 to 65535, and one that repeats an earlier id or season and number are left out, so that no answer can break a store's unique keys.
- **An episode's `aired`** is its `airstamp`, else the start of its `airdate` in UTC, else `None`.

## Choosing

`choose::choose(show, wants, offers, now)` accepts an offer when its title parses to episodes or a season, it is this show, every episode it covers gains by it, which is to be wanted or to have a file the offer beats (a season pack also needs its season fully aired and every monitored episode of it to gain), the show's `upgrade::Wish` takes its resolution, and its title is not blocked. The accepted offers are ranked by resolution (1080p, 720p, 2160p, 576p, 480p, none stated), source (remux, Blu-ray, WEB-DL, WEBRip, TV, none stated), revision, the episodes that gain, the indexer's priority and the oldest post; walking that order, an offer is picked only when none of its episodes is in an earlier pick. The picture comes before the revision, as in Sonarr, so a `PROPER` 480p never beats a 1080p WEB-DL; of two releases of one picture and source, the better revision of one episode keeps a season pack that holds it from being picked.

**Which show an offer is.** The item's `tvdb` or `tvmaze` id decides when both it and the show have one of a kind (an id of 0 is no id; the newznab reader leaves it out). With no id to compare, the title decides:

- The key of the release's show part is one of the show's keys. One that is among its `doubtful` titles, which other shows have or which means no show by itself, is not enough: an equal id has to say so, or the year or the country the release names has to be this show's and none of the others'. A bare absolute number needs a title of the show even with an equal id, and a doubtful one does then.
- When that show part ends in a year (1900 to 2099, after another word), the year is the show's `year`: `Battlestar.Galactica.1978` is not the show of 2003. A release with no year matches by key, and a show with no year is no release that names one, since the year cannot be confirmed. A show whose own title ends in a year, such as `Space: 1999`, is matched by id, or by a release that names the year of its first episode.
- A release may end its show part in a country word, `us`, `uk`, `au`, `nz` or `ca`, that the show's key lacks: `The.Office.US` is the show `The Office`. The whole key is tried first, so `This.Is.Us` is still the show `This Is Us`, and a show whose own title has another country (`The Office UK`) refuses `The.Office.US`. A show does not say which country it is of, so `The.Office.UK` is also the show `The Office` when the item has no id and no year to tell the two apart.

## Movies

The year of a release is the last word of 1900 to 2099 before the first word of the picture, so `Blade.Runner.2049.2017` and `1917.2019` are read right, and `The.Thing.1982.Remastered.2016` is of 1982. A name that numbers an episode or a season, or that says nothing of a picture, is no movie's.

`movie::choose` takes an offer when its name has no flaw, it is this movie, it is no dub (unless the movie's own language is not English), the wish takes its resolution, and it is not blocked. It is this movie when an id both have (`tmdb`, `imdb`) is equal and the year is within one of the movie's; with no id in common, when the title is the movie's or its original one and the year is exactly the movie's, or the one it had before TMDB moved it. A name with no year needs an id. A flaw in the words of the title (`The.Matrix.Trilogy`, `Movie.TS.2024`) counts unless the title is the movie's own (`Cam`, `The Collection`).

## Examples

```rust
use fusenet_tv::release::{Numbering, parse};
use fusenet_tv::{Resolution, Source};

fn main() {
    let release = parse("The.Show.S02E05E06.PROPER.1080p.WEB-DL.DDP5.1-GRP").unwrap();
    assert_eq!(release.show, "The.Show");
    assert_eq!(
        release.numbering,
        Numbering::Episodes { season: 2, episodes: vec![5, 6] }
    );
    assert_eq!(release.quality.resolution, Resolution::R1080);
    assert_eq!(release.quality.source, Source::WebDl);
    assert_eq!(release.revision, 2);

    assert_eq!(parse("Show Name Season 3").unwrap().numbering, Numbering::Season { season: 3 });
    assert!(parse("Movie.Name.2019.1080p.BluRay.x264-GRP").is_none());
    assert!(parse("Show.Name.S01-S03.COMPLETE.720p").is_none());
}
```

An anime counts over its seasons, and a name that may be two episodes is none:

```rust
use fusenet_tv::release::parse_as;
use fusenet_tv::{Listed, Numbers, Scheme};

fn main() {
    let listed = [(1, 1), (1, 2), (2, 1), (2, 2), (2, 3)].map(|(season, number)| Listed {
        season,
        number: Some(number),
        airdate: None,
        aired: None,
    });
    let numbers = Numbers::new(Scheme::Absolute, listed);
    let episodes = |name: &str| numbers.episodes(&parse_as(name, Scheme::Absolute)?, None);
    assert_eq!(episodes("[Group] Show - 03 [1080p]"), Some(vec![(2, 1)]));
    assert_eq!(episodes("[Group] Show S2 - 02 [1080p]"), Some(vec![(2, 2)]));
    assert_eq!(episodes("[Group] Show S2 - 03 [1080p]"), None);
}
```

Two spellings of a title have one key:

```rust
use fusenet_tv::title::key;

fn main() {
    assert_eq!(key("Marvel's Agents of S.H.I.E.L.D. (2013)"), "marvelsagentsofshield");
    assert_eq!(key("Marvels.Agents.of.S.H.I.E.L.D"), "marvelsagentsofshield");
    assert_eq!(key("Law & Order"), key("Law.and.Order"));
    assert_eq!(key("Shōgun"), key("Shogun.2024"));
}
```

A show from TVmaze, with an episode that has no number and is not a `significant_special` left out:

```rust
use fusenet_tv::tvmaze::{ReadError, read_show};
use fusenet_tv::AirDate;

fn main() -> Result<(), ReadError> {
    let json = br#"{
        "id": 526, "name": "The Office", "premiered": "2005-03-24", "status": "Ended",
        "network": {"name": "NBC"}, "externals": {"thetvdb": 73244, "imdb": "tt0386676"},
        "_embedded": {"episodes": [
            {"id": 47640, "season": 1, "number": 1, "name": "Pilot",
             "airstamp": "2005-03-25T02:30:00+00:00"},
            {"id": 99, "season": 1, "number": null, "name": "A special"}
        ]}
    }"#;
    let show = read_show(json)?;
    assert_eq!(show.premiered, AirDate::new(2005, 3, 24));
    assert_eq!(show.network.as_deref(), Some("NBC"));
    assert_eq!(show.tvdb, Some(73244));
    assert_eq!(show.episodes.len(), 1);
    assert_eq!(show.episodes[0].aired, Some(1_111_717_800));
    Ok(())
}
```

Two indexers offer the wanted episode; the better release is picked, and the offer that is the same episode in a worse picture is not:

```rust
use fusenet_tv::choose::{Offer, ResolutionFilter, SeasonFacts, Show, Wants, choose};
use fusenet_tv::title::key;
use fusenet_tv::upgrade::Wish;

fn offer(indexer: u16, title: &str) -> Offer {
    Offer {
        indexer,
        priority: 25,
        guid: format!("{indexer}-{title}"),
        title: title.to_owned(),
        size: 1_000_000_000,
        posted: Some(1_700_000_000),
        tvdb: None,
        tvmaze: None,
        tmdb: None,
        imdb: None,
        blocked: false,
    }
}

fn main() {
    let show = Show {
        keys: vec![key("The Office")],
        doubtful: Vec::new(),
        tvdb: Some(73244),
        tvmaze: Some(526),
        year: Some(2005),
        country: Some("US".to_owned()),
        wish: Wish {
            resolution: ResolutionFilter::Any,
            upgrade: false,
        },
    };
    let mut wants = Wants::default();
    wants.episodes.insert((1, 2));
    wants.seasons.insert(1, SeasonFacts { monitored: 1, aired: true });

    let offers = [
        offer(1, "The.Office.S01E02.720p.HDTV.x264-GRP"),
        offer(2, "The.Office.S01E02.1080p.WEB-DL.DD5.1.H.264-GRP"),
        offer(1, "The.Office.S01E03.1080p.WEB-DL.DD5.1.H.264-GRP"),
    ];
    let picks = choose(&show, &wants, &offers, 1_700_000_000);
    assert_eq!(picks.len(), 1);
    assert_eq!(picks[0].offer, 1);
    assert_eq!(picks[0].episodes, [(1, 2)]);
}
```

These examples run as doctests (`cargo test -p fusenet-tv --doc`).

## Scene numbering

On a show's page, **Scene numbering** maps release numbers on the left to TVmaze numbers on the right. For example, if the second half of season one starts at episode 9 and is released as season two, enter `S02E01-08 = S01E09`. The watcher searches for S02E01 and saves it under S01E09. With absolute numbering, `#13-24 = S02E01` maps releases 13 through 24 to season two, episodes 1 through 12.

Each line maps one episode or a contiguous range within one season. Enter every range that changes. A reassigned number no longer names its former episode. In each numbering system, each source and each destination can appear only once. The destination episodes must exist. Clear the field to restore the listing. The form accepts up to 64 lines, 4096 bytes and 1024 mapped episodes. A live download prevents a change until it finishes.

**Compare releases** on a season or movie opens Search with that title's rules. The best choices are relative to the visible page. A rejected release shows the first rule it failed. **Below cutoff** on Wanted includes monitored files below their resolution or score target with upgrades enabled, even after their upgrade window closes.

## What replaces a file

The default `Any` keeps the order above. Both pickers also take the following profiles. A profile aims for one resolution. The option to accept lower resolutions works as it does for an exact resolution.

| Profile | Key | Cutoff | Preference at the same resolution |
| --- | --- | --- | --- |
| Efficient | `efficient` | 720p | HEVC, then smaller known size |
| Balanced | `balanced` | 1080p | WEB-DL |
| High quality | `high-quality` | 1080p | Blu-ray encode |
| 4K | `uhd` | 2160p | HDR or Dolby Vision, then WEB-DL |
| Maximum | `maximum` | 2160p | Remux |

The Release rules panel on a show or movie sets an upgrade window of 1 to 90 days, a delay of 0 to 10,080 minutes from posting, whole-release size limits in MiB, and a minimum format score. A delay requires a posting date and a size limit requires a known size. Zero disables a size limit. For a monitored item the watcher schedules a new search when the earliest otherwise eligible release reaches the minimum age. The search checks current offers and rules again, including the upgrade window.

### Saved profiles

After saving a show's or movie's release rules, open **Saved profiles** and enter a name. **Save current profile** copies its resolution, upgrade setting, window, delay, size limits, quality preferences and custom formats. Use **Apply profile** on another title to copy the saved settings. Later edits to either title and deletion of the saved profile leave other copies unchanged. Names must be unique and at most 64 characters. You can save up to 128 profiles.

### Quality preferences and history

The profile can prefer a codec, dynamic range, audio format and language.
Each matching field adds five points once. The name parser keeps compound
audio tags such as `E-AC-3`. A trailing `-FRENCH` could be a release group,
so the parser needs a separate language tag to award language points.
**Prefer smaller releases** breaks format ties with known sizes first.
The [profile preview](../../docs/library-and-automation.md#preview-quality-preferences)
uses the same scoring rules as automatic searches.

The server can supply a [download history](../../docs/provider-insights.md#break-release-ties-with-download-history)
score when ranking otherwise equal offers. `release::group` excludes
ambiguous suffixes such as language and format tags from group statistics.
Explicit `group:` rules still match the requested suffix directly.

### Custom formats

Enter one rule per line in **Release rules**, up to 64 lines and 4096 bytes in total. Each line tests words in the indexer's release name. The picker has no access to the audio tracks or video stream before download. Use `|` to list spellings that count as a single match. Each term can be up to 128 bytes. Matching ignores case and treats punctuation as spaces.

| Goal | Example |
| --- | --- |
| Require an English or multilingual tag | `require English\|ENG\|MULTI` |
| Prefer HEVC video | `+10 HEVC\|H.265\|H265\|x265` |
| Prefer TrueHD, DTS-HD MA or Atmos audio | `+6 TrueHD\|DTS-HD MA\|Atmos` |
| Prefer HDR10 or Dolby Vision | `+4 HDR10\|HDR10Plus\|Dolby Vision\|DV\|DoVi` |
| Prefer a release group | `+3 group:GREAT` |
| Exclude a group | `reject group:BAD` |
| Prefer a movie cut | `+8 edition:Director's Cut\|edition:Extended` |
| Penalize a theatrical release | `-2 edition:Theatrical` |

Every `require` line must match and any `reject` match rules the release out. A required or positively weighted language such as `German` permits a matching movie dub. A `group:` term matches the final group after a hyphen. A movie's `edition:` term looks for cut names before the year and tags after it. It recognizes `Directors.Cut`, `Director's.Cut` and `DC` as the same cut. Extended editions can also be labelled `Extended.Cut`, `Extended.Edition` or `Extended.Version`.

Each matching weight adds to the score once, even if two alternatives match. For example, the video, audio and HDR preferences above award 20 points to a release tagged `HEVC.TrueHD.Atmos.HDR10`. The default minimum is zero. Lower it to admit negative scores. **Compare releases** shows the score or the first rejection. The picker ranks accepted releases by resolution, then score, then the profile's preferences, source and revision.

### When a file can change

With upgrades enabled, the picker can take a lower resolution until the selected profile or exact resolution is available. The window starts at the first file and defaults to 14 days. During it, the watcher searches for files below the resolution cutoff and can take a later revision of identical quality from a feed. By default a better source or a higher format score alone leaves the file in place. Use **Replace** to request another release after the window closes or at the same resolution. See `upgrade::Wish` for the shared movie and series rules.

For same-resolution upgrades, select a resolution or quality profile, enable **Accept lower until it is found** and enter an **Upgrade score cutoff**. Leave the field blank to turn these upgrades off. For example, with a target of 10 and rules `+6 HEVC` and `+4 Atmos`, a file at zero points can improve to 6 and then 10. The score must increase and the revision cannot decrease. At 10 points the watcher stops looking for extra points. Resolution upgrades and newer revisions stay eligible under their own rules.

The watcher rescores the original release name under the current rules. A file without a known release name or a file found on disk gets no automatic score upgrade. The minimum score still applies to every new release. When the score target is set, **Below cutoff** shows the known file score and target.

## Tests

- `tests/upgrade.rs` holds `Wish` to its rules, and shows over every pair of pictures that no two replace each other.
- `tests/release.rs` holds `release::parse` to a table of over a hundred release names, file names and names that must give nothing, and checks that dots, spaces and underscores, upper and lower case, and every cut of every name say the same thing or nothing.
- `tests/numbering.rs` holds `parse_as` to a table of daily names and one of anime names, and `tests/seasons_as_before.rs` a show numbered by seasons to what was read of 400,000 random names before there were either.
- `tests/numbers.rs` holds `Numbers`, and what `choose` takes by it: the count over the seasons, holes, specials, shared days, and every name that may be two episodes.
- `tests/title.rs` has the pairs of titles that share a key and the ones that do not.
- `tests/tvmaze.rs` reads the answers of [`fixtures/tv/`](../../fixtures/tv/) (captured from TVmaze; `fixtures/README.md` has each command and the licence) and hand-written hostile ones: the limits, nesting, duplicates and text that is not JSON.
- `tests/choose.rs` has each rule of the choice with a test that fails when the rule is removed, each step of the ranking, the overlap rule, and a generated run that checks what every pick must be.
- `tests/dates.rs` holds the calendar to known instants and to a walk over every day from year 1 to year 9999.
- The `release_title` and `tvmaze_show` fuzz targets ([`fuzz/README.md`](../../fuzz/README.md)) read arbitrary bytes.
