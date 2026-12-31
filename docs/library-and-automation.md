# Library and download automation

## Upgrade an existing server

This version uses database schema 42. After the upgrade, older unarchived failures can appear in **Needs attention** even if you already viewed History. On the first start with an older, populated database, the server saves a copy of the database and its settings under `backups/` in the data directory before it migrates. The startup log gives the backup path. Protect these copies because they can contain credentials. Use a real directory for `backups/`. If that path is a symlink, backups and upgrades stop before writing through it.

**Upgrades from a schema before 41 skip pending notifications.** This includes
events still waiting to be grouped. Earlier versions did not record who was
subscribed when those events happened. Delivery history stays available. See [Delivery times](#delivery-times)
for how later changes affect queued messages.

## Make and check a backup

Open **Settings → Downloads → Schedules, quotas and backups** and select **Back up now**.
The result names a directory under `backups/` in the data folder. The button copies the
saved settings. It leaves unsaved edits on screen and the daily schedule unchanged.
Manual backups stay outside daily rotation. Both `config.toml` and `secrets.toml`
must fit within 16 MiB each, the same limit used when loading them.
Copy the whole directory to another disk and protect it like the live credentials.

To check the copy, use a completed directory with no process writing to it.

```sh
fusenet backup verify /mnt/backups/fusenet-0.1.0-2027.01.15_08.00.00
```

The check reads the settings, optional local secrets, SQLite database and each distinct
queued NZB. It checks the database for the tables, columns, views, indexes and
triggers expected at the saved version. Extra database objects or changed
view and trigger definitions fail verification. The check also covers SQLite
integrity, foreign keys and the content ID of every queued file. It leaves
the copy untouched.

New manual and scheduled backups include `SHA256SUMS`. It covers `config.toml`,
`fusenet.db` and `secrets.toml` when present. Verify the copy before editing paths
or starting the server. Even a valid edit changes the checksum. If a checksum
fails, compare the copy with the original or use a different backup.

Use `--json` for a script. Exit 0 means the checks passed and exit 2 means the
copy could not be verified. If `SHA256SUMS` is missing, the older checks still
run and the report says `"checksums": false`. In that case a missing optional
secrets file can go unnoticed. For new backups, look for both `"valid": true`
and `"checksums": true`.

The check cannot confirm that the credentials work or prove a backup came
from a trusted source. Keep the matching external secrets,
media, unfinished downloads and history NZBs separately. For pre-upgrade snapshots,
follow the file list below.

## Restore a backup

If the server is running, open **Settings → Downloads → Backups** to
[verify and restore a compatible copy](backup-restore.md). The preview
checks compatibility and shows what will change. For older directory backups
with checksums from schema 34 onward, the browser tests the upgrade on a
temporary copy. Restoring ends sessions and creates a rollback backup.
It leaves media files in place.

### Offline recovery and version rollback

For a rollback, choose the snapshot taken immediately before the upgrade. A backup made by the newer version can already contain a schema the older version cannot read.

Fusenet needs the configured settings file to make a backup. If `secrets.toml` is a symbolic link, its target must also be readable. Restore access to these files before retrying a failed backup or upgrade.

| Backup | How to recognize a complete set in `backups/` |
| --- | --- |
| Before a database upgrade | Files with the same prefix, such as `fusenet-v32-1798175419.config.toml`, optional `.secrets.toml` and `.db`. The number after `v` is the old schema version. Fusenet writes the database last. |
| Scheduled, **Back up now** or API | A directory named for the Fusenet version and UTC time. It contains `fusenet.db`, `nzb/` when queued jobs have NZBs, optional `secrets.toml` and `config.toml`. New backups also contain `SHA256SUMS`. Fusenet publishes `config.toml` last. |

If two backups share a timestamp, a numeric suffix distinguishes them. Keep each set together. Scheduled copies have a hidden `.daily` marker for rotation. To keep one indefinitely, copy the entire directory outside `backups/`. Skip any backup directory that contains `unfinished` or lacks `config.toml`.

For a directory backup, [check the copy](#make-and-check-a-backup) **before stopping the live service**. Keep the verified copy unchanged while you restore. The separate files made before a database upgrade use a different format and cannot be checked with `backup verify`.

1. Stop the service. Keep the current configuration and the entire data directory together, including `fusenet.db-wal` and `fusenet.db-shm` if present. Leave that copy untouched.
2. Prepare an empty data directory for the restored server. Copy the snapshot database there as `fusenet.db`. Leave out SQLite side files from other databases.
3. Restore the matching configuration at the path passed to `--config`. Check that `[web] data_dir` points to the restored directory. If unset, Fusenet uses the directory containing the configuration. Copy the matching `secrets.toml` into the restored data directory only if the backup includes one.
4. Give the service account ownership of the restored files and set their mode to `0600`. Restore any referenced environment variables or external secret files separately.
5. Check the work, download and library paths before starting the matching version. Copy the matching `nzb/` directory from the backup if present, with directory mode `0700` and file mode `0600`. For older backups and pre-upgrade snapshots, recover queued NZBs separately. Restore work files separately to keep partial progress. Use a real directory for `nzb/`. Startup refuses a symbolic link because it cleans out `nzb/tmp/`. Check the queue and library against the files on disk after startup.

**Moving to a new machine?** Queued jobs remember their original output paths. Changing the default download folder in the restored settings affects future jobs. Make the original folders available at the same paths before resuming. Keep a test restore isolated from the live folders.

If a job reports **NZB file lost**, check for a missing file or a copy whose contents no longer match its name. Restore the original NZB or upload it again. Renaming a different NZB to match the old filename will not recover the job.

Before publishing each backup, Fusenet parses the saved settings and local secrets, opens the copied database read-only, checks SQLite integrity and foreign keys and verifies every queued NZB against its content ID. The checks run locally without resolving external credentials or contacting providers. Jobs still fetching their NZB have only their database record. Back up unfinished downloads, media, history NZBs and external secrets separately. Keep a copy on a different disk in case this one fails. A rollback loses database changes made after the snapshot and leaves newer media files on disk. Never run the two versions against the same folders at once.

## Edit several queued downloads

Select the job count in **Queue** to show only active, waiting, paused, held
or post-processing jobs. **Find** and **Category** narrow that list further.
In the count menu, **All statuses** keeps your search and category. If either
is set, **Clear filters** shows the full queue and keeps your selection.
**Select all** checks only visible jobs. A job that stops matching leaves
the selection, even if a live update brings it back later.

Select up to 1,000 jobs in **Queue** and choose an action from the selection bar.
For a larger queue, work in batches. If you select more than 1,000 jobs, Fusenet
leaves the entire selection unchanged. Jobs that finish before you apply the
action are skipped. Pause, resume and priority changes each save the selection
in one transaction. If a write fails, the previous settings stay in effect.

To resume at a particular time, open the arrow beside **Pause** and enter
a time under **Until**. Check the displayed day and time zone before pressing
**Pause**. A time earlier than the device clock means tomorrow. Once saved,
the deadline stays fixed if you travel or close the browser. **Resume** ends
a manual pause early. A disk hold or a recurring limit can still block the queue.

## Search from Home

Enter a title on **Home** and press **Search**. Fusenet checks your library, including
alternate series titles and original movie names, and asks your enabled indexers
for releases. It also sends the title to TVmaze and, if a movie key is configured,
TMDB. Each service answers independently. A season or episode number such as
`S01E03` narrows the lookup to TV. The library still works without indexers.

Select a library match to open it. Expand a new title to choose a resolution,
monitoring options and the library root before adding it. To search only indexers,
open **Search** from the navigation. **Compare releases** and **Search similar**
also keep queries out of the title catalogs.

## See the coming week

Open **Coming** on Home for the full seven-day list of monitored episodes
and movie releases. Timed episodes appear on the day they air in your device's
time zone. Releases with only a date keep that date everywhere. A film can
have separate cinema and home release entries. Select a title to open it,
or use **Series** and **Movies** for their individual calendars.

## Recover a failed download

For a watched movie or episode that still needs a file, the watcher blocks a failed
release across indexers and searches for a different one. Under **Settings → Downloads
→ Schedules, quotas and backups**, choose **Automatic alternatives** from 0 to 4.
The default allows four alternatives after the first blocked release in a rolling
seven days. A zero stops automatic attempts after the first block. A failed pack
counts once for each affected episode. Removed releases, empty downloads and failed
upgrades also count. A manual search for the movie or an individual episode can
still proceed. Standalone downloads stay manual.

Home and Queue show a live count when articles are missing. PAR2 recovery can still
repair the job. While the download runs, **Queue → More → Search similar** opens
a separate search and leaves the job running.

Home shows the five most recent unresolved failures. Open **System → Needs attention** for the full list. Select a failed download’s name to open its details in History, even after it moves to an older page. Each alert shows the reason and offers these actions.

- **Retry** tries the same download again. Fusenet checks a saved NZB against the original content ID before replacing the failed job or discarding work. If the file is missing or damaged, restore it or use **Search similar**. For an encrypted archive, enter the password. If only a script failed and the downloaded files are still available, choose **Run script again**.
- **Search similar** opens Search so you can choose another release. Fusenet keeps the episode or movie year when it recognizes one. For a watched movie or series, the results compare releases with its profile. A link with no usable title opens an empty search. You can also open this search from **History → Details**.
- **Dismiss** clears just that alert. The job and its files stay in History.

Select the reason on an alert or **Same cause** in History to see failures
of that kind. In **History**, check **Failed** to filter by cause, **Needs
attention** or **Dismissed**. Search and category still apply. Bulk actions
include matching entries on every page, so check the count before confirming.

To undo a dismissal, open **History → Failed → Dismissed**, expand the job's
**Details** and choose **Show in Needs attention**. This brings back the alert
without downloading anything. Archived entries must be unarchived first.

For missing or damaged articles, a failed repair with too little recovery data, or
a provider failure, open **History → Details → Check availability** while downloads
are idle. This sends up to 12 article IDs from across the payload to your news servers
using NNTP `STAT`. It skips PAR2 files and never requests article bodies or retries the job.

- **Available** means at least one provider reported the article present.
- **Missing** means every enabled provider reported it absent.
- **Unknown** means no provider reported it present and at least one could not answer.
  Fusenet skips logins the provider already refused.

If a download starts, the check stops. You see any answers already received.
If none arrived, try again when downloads are idle.

A sample can miss gaps. A server may still fail to deliver an article it lists.
For failures recorded after this update, History also keeps the bytes received and
time spent downloading and processing. Older entries retain their original values.

On System, repeat failures on the same page share a **Retry** button and a
link to the relevant settings. File errors and full disks group by destination
folder. Fetch failures group by indexer or host. News delivery failures share
one group because a download can use several providers. Check the service
or storage first, then confirm the group retry. The button only retries
those failures still unresolved with the same cause and finish time.
An active fetch of the same link or a download for the same NZB, movie
or episode takes precedence. **Retrying** and **Skipped** show how many
jobs started again and how many were left alone.
Jobs that need a password, script rerun or cleanup after power loss keep
their individual controls.

On System, **Dismiss … download alerts** asks for confirmation and clears only the
failed downloads shown on that page. New failures and other pages stay visible.

Reading History leaves alerts in place. A retry, archiving or deleting the job, or a successful replacement in a watched library clears the alert. For a failed pack, all affected episodes need replacements. Downloads without a library match stay visible until you act on them.

### Review jobs on a folding phone

Select a release name in **Search**, a job name in **Queue**, an episode
title in **Wanted**, or **Details** on a movie or cutoff file. You can also
open a failure from **Needs attention** on Home or in System. The details
appear alongside the list on the inner screen and in a tray on the cover.
**Previous** and **Next** move through the visible entries. Folding keeps
the same selection. A live rename keeps your place in the details. If a
download leaves the queue, its details close.

Opening a job from Home takes you straight to its Queue details. Copy the
address to reopen that job with the same filters. **Previous** and **Next**
update the address. A link to a job that has left the queue opens the list.

Open **History → Details**. On an inner screen with room for both panes, the
selected job stays beside the list. Folding back puts its details under the
same job. **Newer** and **Older** move within the current page. **Close**
returns focus to the job. Several entries opened on a desktop stay inline.

## File a completed download by hand

[Matching subtitles](subtitles.md) follow the video when you confirm the import.

If a watched download finishes but Fusenet cannot file it, open
**System → Needs attention → Import manually**. With several downloads, open
**Review imports** and choose one. An alert needs both a missing file in the
original title and at least one video recorded when the import failed. A
download with no usable video still needs a different release.

For a season pack with several missing episodes, open **Review season pack**.
Unique numbers such as `01.mkv`, `E02.mkv` and `Episode 03.mp4` suggest episodes
from that season. A name such as `02 - Diversity Day.mkv` must also match
the episode title. If two videos have the same assignment, change one before
you preview the pack. Check each suggestion. Choose an episode for an ambiguous
file or leave it on **Skip**. Each page offers up to 50 videos and the first
50 available episodes. **Preview selected** shows the library and each
destination. Uncheck any you want to leave behind, then choose **Import selected**.

The results list imported and skipped items. A changed source or occupied
destination can skip one move while the others succeed. Each move is confirmed
separately on disk. After an interruption, a pending move can resume and you
can review the remaining videos again.

Both previews show how many [subtitles](subtitles.md) matched each video when
the job completed. Edited tracks and conflicts stay in the download folder.

For one video or a different title, use the individual controls.

1. Choose the video by its name and size.
2. Choose a movie or numbered episode. Use **Find another title** to search
   your library by name or episode number, such as `S02E04`. A title that
   already has a file or another active download is unavailable.
3. Choose **Preview import**. Check the video, library and proposed name
   before you choose **Move into library**. The file takes the quality of the
   downloaded release. Fusenet rejects a changed video or library and never
   overwrites a destination.

Other videos stay in the download folder and still use disk space. Assigning
a file to a different title leaves the original episode or movie missing.
The alert goes away once the original title has all its files or you have
used all the recorded videos. **Dismiss alert** hides the offer permanently
and leaves the files in place. Automatic import retries can still run.

A restart resumes a confirmed move under the original filename, even after
a title refresh. While the import is pending, Fusenet reserves the movie or
episode, keeps the job in History and protects both watched titles from
removal. Restoring a backup also waits.

If **Import pending** persists, check the confirmed path and reconnect the
original library disk. When the destination has changed permanently, choose
**Stop recovery** to release the reservation and dismiss the alert. This
leaves files where they are. If the move already finished, use
[Settings → Import](#bring-in-existing-files) to match the video in place.

A move between disks requires Linux with `/proc/self/fd`, space for the video
and a destination filesystem that can publish an unnamed temporary file. An unsupported copy
leaves the original in place.

## See what happened to a title

Open a movie or series and choose **Activity**. A watched download also links
there from **Needs attention** and **History → Details**. The newest 50 events include
searches, grabs and import decisions. Expand **Rejected** on a search to see up
to three example releases and the rules they missed at that time. Examples
come from the first 24 offers examined for the search. Search records expire
after a week as new searches finish. A release links to its Queue or History
entry while the job still exists.

**Next search** shows the earliest planned check across the title, excluding
live downloads and weekly holds. **Due** can wait for the library or an
indexer to become available. A feed can find a release sooner. Older imports
without a recorded filing decision show **Completed**.

## Bring in existing files

To check an established library, use [Library health](library-health.md).
To reverse an individual file replacement during the retention period,
see [Undo a movie or episode upgrade](undo-upgrades.md).

1. Open **Settings → Import**. Use the existing series or movie folder, or register an additional root with an absolute path. For Docker, use the path inside the container and mount the folder there.
2. Preview the root. Each page shows up to eight folders. Check the suggested TVmaze or TMDB match and select the titles to import. You can search again with a different title.
3. For movies with several videos, choose the main file. For a show, open **Episodes** to correct a number with a value such as `S01E02`. Enter `-` to leave that video out.
4. Apply the selection. Import records the existing paths and leaves the files in place. A new preview is required if the files changed. Review monitoring before turning it on.

Preview the same root to reconcile a watched folder. Rescans keep manual episode matches unless you enter a correction. Imported movie folders keep their names when metadata changes, even while empty. Review the missing files before checking **Forget missing files**. Removing a file association can make the episode or movie wanted again. Wait for active downloads to settle before changing their file assignments.

For an existing Sonarr or Radarr installation, configure its URL and API key in **Settings → Apps**. Use sync off if you only want to read the catalog. In **Settings → Import**, choose the source. The preview maps the source folder's final component into the local library. Check the proposed quality for each title. Profile names and resolution hints are used to approximate the old settings. External custom format definitions and scores are not imported. **Keep monitoring** can start searches for missing releases.

## Choose what to watch

- In **Series** or **Movies**, choose **Edit** to set monitoring, tags, quality or upgrades for selected titles. **Keep** preserves the existing value. Filter by title, tag, monitoring, missing files, upgrades or cutoff. From **Wanted**, **Edit** opens the missing titles. From **Cutoff unmet**, it opens the titles with files below cutoff. Each show is listed once, even when several episodes match.
- **Select page** checks only the visible page of up to 100 titles. Open **Edit selected** to choose changes and apply them before changing pages or filters.
- Open **Posters** to browse cover art. Wider screens show the preview beside the gallery. Open a title for cast, metadata and an NFO download. Media information reads a bounded sample from the local file and lists matching subtitle files.
- In **Movies → Discover**, follow a TMDB collection, public list, actor or director. Use the ID of the collection, list or person. For a one-time watchlist import, paste IMDb CSV or Trakt JSON in batches of up to 500 rows and 64 KiB. The queue resolves titles gradually. The original watchlist stays unchanged.
- Set movie availability to announced, in cinemas or released. A show's scene exceptions map release numbers to its TVmaze episodes. For example, `S02E01-02 = S01E07` files two episodes as S01E07 and S01E08. Retrying a download from History uses the mapping saved when the release was selected. For downloads made before schema 32, the upgrade records the mapping available at upgrade time.

### Quality and upgrades

| Preset | Target | Preference among releases at the target |
| --- | --- | --- |
| Efficient | 720p | HEVC, then smaller files |
| Balanced | 1080p | WEB-DL |
| High quality | 1080p | Blu-ray encode |
| 4K | 2160p | HDR or Dolby Vision, then WEB-DL |
| Maximum | 2160p | Remux |

On a series page, **Options** jumps to the release settings. Open **Release rules** for size, score, age and upgrade limits. A minimum age schedules another search when an eligible release reaches that age. The last search shows **Waiting for minimum age** if it scheduled a retry and grabbed nothing. Size limits apply to the entire release, including season packs. **Cutoff unmet** shows files below the requested quality.

### Preview quality preferences

Open **Release rules** on a movie or series. Pick a video codec, dynamic range,
audio format or language. Each matching field adds five points once, even if the
release lists both `x265` and `HEVC`. **Any** leaves that field unscored. These
preferences use release-name tags. They cannot verify the tracks in the download.
An explicit language preference can admit a movie marked as dubbed in that language.
Use **Prefer smaller releases on a tie** to favor a known, smaller download at the
same resolution and format rank. A smaller size alone never replaces a file.

Keep the editor open to include a change of resolution or upgrades in the draft.
Select **Preview changes** to see how many monitored files would be searched for
again under the proposed rules. Up to 12 examples appear, with changes first.
These are eligible files, not a count of requests or guaranteed replacements.
Paste a **Test release name** to compare its score. The preview also uses recent
rejected names when available. Name scores exclude posting age and archive size.
The preview uses local data and leaves the settings, queue and files unchanged.

Choose **Save rules** to use the changes. You can also preview a saved profile
on another title before applying it.

### Compare releases and control upgrades

Use **Compare releases** on a movie or season to check the results on that page without starting a download. Expand a comparison to see matching score rules, the rule that rejected a release or the preference that decided between eligible copies. **Winning release** takes you to the chosen row. For example, a format score can outweigh the preferred source at the same resolution. If the quality stays the same, an upgrade can still improve the score or replace a file with a corrected revision.

If several releases fit equally well, [local download history](provider-insights.md#break-release-ties-with-download-history) can help choose between them. This preference is off by default.

Two episodes can have different winners. A season pack competes with the first chosen release that covers one of its episodes. The comparison uses current settings and the releases on the page, so an earlier automatic search can have a different outcome.

With upgrades enabled, set an **Upgrade score cutoff** to let a better-scoring release replace one at the same resolution during the upgrade window. For example, with `+6 HEVC` and `+4 Atmos`, a cutoff of 10 lets a six-point file be replaced by one with both tags. Leave the cutoff blank to disable this. A file without a recorded release name cannot trigger a score upgrade.

After saving a title's rules, use **Saved profiles** to name a copy of the settings. Applying the profile to another title creates an independent copy. Editing either title or deleting the saved profile leaves the other title unchanged.

The picker uses information in release names. An audio language or edition can only be matched when the release identifies it. See the [format syntax and examples](../crates/fusenet-tv/README.md) and the [file naming and sorting settings](../crates/fusenet-config/README.md).

## Schedule downloads and backups

Open **Settings → Downloads → Schedules, quotas and backups**. Under **Time zone**, choose a region and city such as `America/Los_Angeles` or select **Use device time zone**. Select **Save** to apply it. Visiting from another device leaves the choice unchanged. Fusenet keeps UTC until you change it. The choice applies to every bandwidth window, daily backup, [daily library check](library-health.md#schedule-a-daily-check) and [notification schedule](#delivery-times). Changing the zone keeps the hours you entered. A backup set for `08:00` now runs at 8 a.m. in the new zone.

Bandwidth windows and quiet hours follow the local clock, including both occurrences of a repeated hour. A daily backup, library check or digest uses the first occurrence of its time. If the clock skips that time, the first valid minute takes its place. For example, a digest set for `02:30` is due at `03:00` when the clock jumps from 2 to 3.

Fusenet reads the server's time zone files in `/usr/share/zoneinfo`. The container image includes them. Restart Fusenet after updating time zone data. If a saved zone is unavailable after a move, scheduled backups, library checks and timed notifications wait. A configured bandwidth window pauses downloads until the zone is available or you select a valid one. You can always choose UTC.

- Save up to eight bandwidth windows. For example, set weekdays from `17:00` to `22:00` to `5MB/s`, or enter `pause`. A window crossing midnight belongs to the day it starts. Equal times cover a full local day. The lowest active speed limit wins, including the manual limit.
- Set one reset period for all quotas. Quotas use the same UTC days as provider statistics. Daily resets happen at midnight UTC, weekly resets on Monday and monthly resets on the first. Blank limits are disabled. For example, `800GB` under **All servers** limits total traffic and `50GB` next to one provider limits that provider. A provider at its limit drops out of rotation. Quotas use periodically recorded wire bytes, so a transfer can exceed its allowance between checks.
- Set a daily backup time. A server started after that time catches up once for the day. Copies under `backups/` in the data directory include the database, queued NZBs, configuration and local secrets file if present. Protect them like the live configuration. Media and external secret files need separate backups. Choose how many daily copies to keep (1–365, default 7). After a new backup passes verification, Fusenet removes older daily copies above that limit. Manual backups, snapshots taken before upgrades and older unmarked copies stay in place. Clear the time to stop automatic backups and rotation.
- If a scheduled copy fails, **Schedules** shows **Backup failed**. The running server waits 15 minutes before retrying automatically. Once the destination is ready, save the schedule to retry a due backup immediately. **Backup saved · Cleanup failed** means the new copy succeeded and older copies may need attention.
- Rotation checks the new copy again before removing older ones. It skips directories with changed file names, sizes, modification times or file identities. Copies moved to another filesystem may therefore need manual cleanup. Keep any copy you want to preserve outside the rotation directory.

## Process files and notify other services

In **Settings → Downloads**, configure file names and sorting for future downloads. Unwanted extensions reject a whole job before publication. Cleanup rules can omit sample videos or files with selected extensions. Both are off by default. Keep the original rules while resuming an interrupted publication.

On Linux, [extended unpacking](../crates/fusenet-cli/README.md#extended-unpacking) uses a local decoder for ZIP, 7z and nested archives. The packaged decoder handles ZIP and 7z. Encrypted single-volume RAR 4 and nested RAR require a RAR-capable decoder. See the [image requirements](../packaging/README.md).

In **Settings → Notifications**, choose events for each Pushover, Discord, Telegram or webhook destination. For Plex, add one destination per library section and select the corresponding media type. A test reads the section. Filing a matching movie or episode requests a refresh.

### Delivery times

Open **Edit → Delivery times** on a destination. Leave the times blank for normal delivery.
Times follow the [schedule time zone](#schedule-downloads-and-backups), initially UTC. **Send a test** always sends immediately.

- **Quiet from** and **Quiet until** hold deliveries overnight or during a meeting.
  For example, `22:30` to `06:00` allows delivery again at 06:00.
- **Daily digest** groups updates ready by that time. If you choose `05:00` with
  the quiet hours above, the digest goes out at 06:00. Updates ready after 05:00
  go into the next digest. A single update keeps its usual title and link.
  Larger digests show up to five entries, with problems first, and count the rest.
  Each delivery covers at most 100 updates. Plex uses **Daily refresh** instead.
- **Snooze** a destination for 1, 8 or 24 hours. **Resume** lifts the snooze early
  and keeps any daily schedule. A restart preserves the snooze and pending messages.
  Turning the destination off cancels pending deliveries. Unticking an event cancels
  its queued messages.

Quiet hours and snoozes hold retries too. Fusenet discards undelivered updates after
one day, or up to three days when a schedule or snooze can delay them.

Changing a webhook URL, token, chat, device, server or library section cancels
messages waiting for that recipient, even if the name stays the same. This
includes changes to a secret file while Fusenet is stopped. New and re-enabled
destinations receive only events that happen after they subscribe. This also
applies when you add an event to an existing destination. Changing just the
delivery times or sound keeps queued messages and retry deadlines.

Fusenet checks held disk, engine, app and library alerts again before sending.
Resolved alerts drop out. Service outages and recoveries keep their own records.

Set `[web] public_url` to the address you use to open Fusenet to include links.
A single download opens its History details, even if you need to sign in first.
From there you can review the error and choose an action. A [daily library check](library-health.md#schedule-a-daily-check)
opens the latest report. A digest links to the first problem it shows, or to Home.
Webhook deliveries include the link label in `action` and use `kind = "digest"`
for grouped updates.

### Quiet failure notifications

For any destination that receives **Failed downloads**, turn on **Only failures
still unresolved after 5 min** (`unresolved_only = true` in its `[[notify]]`
table). Fusenet first groups nearby failures, then waits five more minutes
for that destination. It checks again before every delivery attempt, even after
a restart. Dismissed, archived, removed and recovered jobs drop out. When
nothing remains, no message goes out. Otherwise the alert groups names by
cause. With a public URL, one failed download links to its details and several
link to **Needs attention**. A movie with no usable video links to **Wanted** if
it still needs a file.

Leave this off on a logging destination to retain the usual delivery timing.
The setting does not delay successful imports, service alerts or Plex refreshes.

## Subscribe to an indexer feed

Go to **Settings → Downloads → RSS rules**. Enable at least one Newznab indexer before subscribing. Choose one indexer or use all enabled indexers. Enter a search or at least one required term. Separate terms with commas. Every included term must occur in the title, and any excluded term rules it out. Matching ignores case. Optional size limits require a known release size.

**Preview** reads the latest 100 results without adding a job. **Subscribe** starts with future matches unless you select **Include current matches**. Each check tries up to ten new matches. The interval is 15 to 1,440 minutes. Up to 32 rules can be active. Each remembers the last 2,048 matching release titles and also checks the job history. Removing a rule leaves existing jobs in place.
