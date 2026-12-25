# Library and download automation

## Upgrade an existing server

This version uses database schema 31. On the first start with an older, populated database, the server saves a copy of the database and its settings under `backups/` in the data directory before it migrates. The startup log gives the backup path. Protect these copies because they can contain credentials.

An older binary refuses a database from a newer schema. To roll back, stop the service, keep the upgraded data directory intact and restore the matching pre-upgrade database and settings in a separate directory. Changes made after that backup will be absent from the restored database. Check the library against disk before resuming downloads.

## Bring in existing files

1. Open **Settings → Import**. Use the existing series or movie folder, or register an additional root with an absolute path. For Docker, use the path inside the container and mount the folder there.
2. Preview the root. Each page shows up to eight folders. Check the suggested TVmaze or TMDB match and select the titles to import. You can search again with a different title.
3. For movies with several videos, choose the main file. For a show, open **Episodes** to correct a number with a value such as `S01E02`. Enter `-` to leave that video out.
4. Apply the selection. Import records the existing paths and leaves the files in place. A new preview is required if the files changed. Review monitoring before turning it on.

Preview the same root to reconcile a watched folder. Review the missing files before checking **Forget missing files**. Removing a file association can make the episode or movie wanted again. Wait for active downloads to settle before changing their file assignments.

For an existing Sonarr or Radarr installation, configure its URL and API key in **Settings → Apps**. Use sync off if you only want to read the catalog. In **Settings → Import**, choose the source. The preview maps the source folder's final component into the local library. Check the proposed quality for each title. Profile names and resolution hints are used to approximate the old settings. External custom format definitions and scores are not imported. **Keep monitoring** can start searches for missing releases.

## Choose what to watch

- In **Series** or **Movies**, choose **Edit** to set monitoring, tags, quality or upgrades for selected titles. **Keep** preserves the existing value. A tag can narrow the selection.
- Open **Posters** to browse cover art. Wider screens show the preview beside the gallery. Open a title for cast, metadata and an NFO download. Media information reads a bounded sample from the local file and lists matching subtitle files.
- In **Movies → Discover**, follow a TMDB collection, public list, actor or director. Use the ID of the collection, list or person. For a one-time watchlist import, paste IMDb CSV or Trakt JSON in batches of up to 500 rows and 64 KiB. The queue resolves titles gradually. The original watchlist stays unchanged.
- Set movie availability to announced, in cinemas or released. A show's scene exceptions map release numbers to its TVmaze episodes. For example, `S02E01-02 = S01E07` files two episodes as S01E07 and S01E08.

### Quality and upgrades

| Preset | Target | Preference among releases at the target |
| --- | --- | --- |
| Efficient | 720p | HEVC, then smaller files |
| Balanced | 1080p | WEB-DL |
| High quality | 1080p | Blu-ray encode |
| 4K | 2160p | HDR or Dolby Vision, then WEB-DL |
| Maximum | 2160p | Remux |

On a series page, **Options** jumps to the release settings. Open **Release rules** for size, score, age and upgrade limits. A minimum age schedules another search when an eligible release reaches that age. Size limits apply to the entire release, including season packs. **Compare releases** shows how the current results fit the rules. **Cutoff unmet** shows files below the requested quality.

With upgrades enabled, set an **Upgrade score cutoff** to let a better-scoring release replace one at the same resolution during the upgrade window. For example, with `+6 HEVC` and `+4 Atmos`, a cutoff of 10 lets a six-point file be replaced by one with both tags. Leave the cutoff blank to disable this. A file without a recorded release name cannot trigger a score upgrade.

After saving a title's rules, use **Saved profiles** to name a copy of the settings. Applying the profile to another title creates an independent copy. Editing either title or deleting the saved profile leaves the other title unchanged.

The picker uses information in release names. An audio language or edition can only be matched when the release identifies it. See the [format syntax and examples](../crates/fusenet-tv/README.md) and the [file naming and sorting settings](../crates/fusenet-config/README.md).

## Schedule downloads and backups

Open **Settings → Downloads → Schedules, quotas and backups**. Times and reset dates are UTC.

- Save up to eight bandwidth windows. For example, set weekdays from `17:00` to `22:00` to `5MB/s`, or enter `pause`. A window crossing midnight belongs to the day it starts. Equal times cover 24 hours. The lowest active speed limit wins, including the manual limit.
- Set one reset period for all quotas. Daily resets happen at midnight, weekly resets on Monday and monthly resets on the first. Blank limits are disabled. For example, `800GB` under **All servers** limits total traffic and `50GB` next to one provider limits that provider. A provider at its limit drops out of rotation. Quotas use periodically recorded wire bytes, so a transfer can exceed its allowance between checks.
- Set a daily backup time. A server started after that time catches up once for the day. Copies under `backups/` in the data directory include the database, configuration and local secrets file if present. Protect them like the live configuration. Media and external secret files need separate backups. Copies accumulate until you move or remove them. Clear the time to stop automatic backups.

## Process files and notify other services

In **Settings → Downloads**, configure file names and sorting for future downloads. Unwanted extensions reject a whole job before publication. Cleanup rules can omit sample videos or files with selected extensions. Both are off by default. Keep the original rules while resuming an interrupted publication.

On Linux, [extended unpacking](../crates/fusenet-cli/README.md#extended-unpacking) uses a local decoder for ZIP, 7z and nested archives. The packaged decoder handles ZIP and 7z. Encrypted single-volume RAR 4 and nested RAR require a RAR-capable decoder. See the [image requirements](../packaging/README.md).

In **Settings → Notifications**, choose events for each Pushover, Discord, Telegram or webhook destination. For Plex, add one destination per library section and select the corresponding media type. A test reads the section. Filing a matching movie or episode requests a refresh.

## Subscribe to an indexer feed

Go to **Settings → Downloads → RSS rules**. Choose a configured Newznab indexer or use all enabled indexers. Enter a search or at least one required term. Separate terms with commas. Every included term must occur in the title, and any excluded term rules it out. Matching ignores case. Optional size limits require a known release size.

**Preview** reads the latest 100 results without adding a job. **Subscribe** starts with future matches unless you select **Include current matches**. Each check tries up to ten new matches. The interval is 15 to 1,440 minutes. Up to 32 rules can be active. Each remembers the last 2,048 matching release titles and also checks the job history. Removing a rule leaves existing jobs in place.

## Connect qBittorrent

This optional connection uses the [qBittorrent Web API](https://github.com/qbittorrent/qBittorrent/wiki/WebUI-API-%28qBittorrent-5.0%29). qBittorrent handles transfers, files and seeding. Use a trusted Web UI server and TLS whenever the connection crosses an untrusted network.

Add this table to `config.toml` and reload settings. Set the environment variables for the service, or use `password_file` and `api_key_file` instead. Omit the last two lines for magnet links alone.

```toml
[torrents]
url = "https://downloads.example.org/qbt"
username = "refusenet"
password_env = "QBT_PASSWORD"
torznab_url = "https://indexers.example.org/1/api"
api_key_env = "TORZNAB_KEY"
```

In **Queue → Torrents**, paste a magnet link or search the configured Torznab endpoint. Search lists results with a usable magnet or info hash. Select **Add** to send a link. **Refresh** lists up to 100 jobs tagged `refusenet`. Torrent files, automatic torrent selection by the watchers and automatic import from the client's download folder are outside this integration. Use the library preview for media already in a library folder.
