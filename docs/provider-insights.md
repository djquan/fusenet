# Provider and indexer performance

## Check a backup news server

Open **System → Status → News servers → Article delivery**. The
**Performance** link in **Settings → Servers** goes to the same section. The table covers
today and the previous 29 UTC days. It uses the answers Fusenet already
received, so viewing the table costs no extra requests.

| Column | What counts |
| --- | --- |
| Completion | Intact articles divided by articles answered. An unanswered request, such as a connection reset, has no vote. A dash means the server answered no article requests in the window. |
| Missing or damaged | Negative article replies and damaged articles. These count even when the download failed. |
| Segments supplied | Distinct segments retained from each provider at the end of completed engine runs. A rejected article or a segment resumed from an earlier run adds nothing. |
| After another server failed | Of those segments, how many a different server had already tried unsuccessfully. A peer at the same priority can fill a gap. |
| Jobs as backup | Completed runs this provider supplied at least one segment for while a higher-priority provider was configured. |

For example, a primary that cannot log in never answers an article request.
The second server can supply a whole job as backup without filling an observed
article gap. If the primary instead reports three articles missing and the
backup supplies all three, the backup gets credit for three rescues in one job.
Fusenet does not ask the other providers for copies to try to establish
exclusivity.

The three contribution counts start with this version. They belong to the UTC
day the engine finished. The answer counts include work on failed and paused
downloads and can span several days. **History → Servers** shows backup and
rescue counts for a completed job. The completed event from
`fusenet download --json` includes `segments_supplied`, `segments_rescued`
and `is_backup` per server.

## Compare indexers

Open **System → Status → Indexer performance → Compare indexers**.
The **Performance** link in **Settings → Indexers** also leads here.
Searches include feed requests. The NZB columns count fetches from the
indexer. A successful fetch can still lead to an incomplete download.

| Column | What counts |
| --- | --- |
| Searches OK and NZBs fetched | Successful requests out of attempts. Capability checks are excluded. |
| Mean search and Mean fetch | Average duration of timed attempts in milliseconds, including failures. An untimed attempt has no effect on the mean. |
| Titles here only | Distinct titles seen on this indexer alone out of all distinct titles seen on it. Case and punctuation are ignored. |
| Downloads completed | Completed jobs out of the qualifying download results below, attributed to the indexer that supplied the NZB. |

A dash means no observations. The window is the last 30 days, capped across
all indexers at the latest 2,000 request records, the 2,000 most recently
seen listings and 500 finished jobs.
The data comes from local activity, so a search that selected just one
indexer can make a title look unique. A provider that was offline or a title
outside the sample can have the same effect.

## Break release ties with download history

In **System → Status → Indexer performance**, set **Break release ties with
download history** to **On** and select **Save**. This setting is off by default
and applies to automatic movie and series picks. **Compare releases** shows
the same evidence without grabbing anything. Selecting a specific release
manually still requests that release.

A release must pass all existing rules. Quality, format preferences, upgrades,
blocks, episode coverage and indexer priority keep precedence. History
breaks ties before posting date. It cannot trigger an upgrade on its own.
Copies of a single post keep their usual fallback order.

Fusenet uses up to 500 recent finished jobs from the last 30 days. It counts
a completion or a failure caused by missing or damaged content, failed repair
or failed extraction. Cancellations, server errors, disk errors, scripts and
password problems have no vote. A retry of the same NZB or the same title
counts once, using the newest qualifying result. Only jobs with an NZB
fingerprint and a release title of at most 512 bytes qualify.

- A group or indexer needs at least five results. Completion of at least 90%
  favors it. Completion of 50% or less counts against it. Results in between
  are neutral.
- A group tag such as `-STEADY` at the end of a release name counts twice as
  much as the indexer. Ambiguous tags such as the DL in WEB-DL are ignored.
- An exact release title with a previous failure loses a tie to an untried
  title even if its group and indexer usually do well. It can still win when
  it is the only eligible release.

For example, **STEADY · 5 of 5 completed** gives an otherwise equal release
an advantage over one from a group with no track record. **Download history**
marks comparisons where the evidence decided the result.
