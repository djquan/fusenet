# Serve: importing from SABnzbd and Prowlarr

`fusenet import sabnzbd <sabnzbd.ini>` and `fusenet import prowlarr <backup.zip or folder>` bring what a person set up in SABnzbd and Prowlarr into the config file of `fusenet serve`, so that Sonarr and Radarr go on working without being touched. This is milestone M14 of `docs/web-server/plan.md`. Both take `--config PATH` (the same rule as `fusenet serve`), `--dry-run` (say what would happen and write nothing) and `--replace` (use the imported value where the config has another). The files are the real ones of `fixtures/import/`: a `sabnzbd.ini` of SABnzbd 4.5.4 and the backup zip of Prowlarr 3.1.0.5799.

## Sub-features

- `si-dry-run` a dry run lists what would be imported (`Would import N:`) and what would not (`Not imported N:`, each with the reason), ends with `Dry run: nothing was written.`, leaves the config file byte for byte as it was, asks no server to reload, makes no file and no folder where there is no config, and prints no key or password.
- `si-sabnzbd` what the ini gives: `api_key` and `nzb_key` (both kept, so an app that holds SABnzbd's key keeps working), the web login (SABnzbd's password, hashed; its user name is not used), the folders (`download_dir` to `work_dir`, `complete_dir`, `dirscan_dir` to `watch_dir`, `script_dir` to `scripts_dir`), `bandwidth_max` (and a `bandwidth_perc` under 100 as `rate_limit`), `download_free`, `permissions`, `no_dupes`, the history retention where it deletes, every server (an `!!!encoded!!!` password is decoded as SABnzbd decodes it; a disabled server stays disabled) and every category (folder, `pp`, priority, script, and the Newznab numbers of `newzbin`).
- `si-skipped` what is left behind has a reason on its line: an RSS feed, sorting, schedules and quotas, notifications, the web server settings of SABnzbd itself, post-processing choices fusenet makes itself, a retention that archives, a category priority fusenet has no word for, a server's `optional`, `retention` and `quota`. A setting that is empty or 0 in the ini is not listed.
- `si-prowlarr` what the backup gives: the Newznab indexers with the numbers Prowlarr gave them (a gap stays a gap), their address, API path, key, priority, enabled, limits, timeout and extra parameters, `allow_private` where the address is private; every Sonarr, Radarr and Lidarr application with its key, the address it reaches Prowlarr at (which becomes `fusenet_url`) and the category its downloads go in (made if missing; sync off where Prowlarr's was off or add only); and Prowlarr's `ApiKey` as `prowlarr_api_key`, a second full key. A Torznab, Cardigann or `NzbIndex` indexer and an application of another kind are listed with the reason.
- `si-conflicts` an item that the config holds with other values (the same server, category, key, folder or app) is left alone and listed with `run with --replace`; `--replace` sets what the source says and keeps every other key of that table and its comments. A name that is in use by another server or app is renamed `name (imported)`. An indexer number that the config has, that a deleted indexer once had (`meta.indexer_ids_used` of `fusenet.db`) or that is over 999 gives the lowest number never used, and the line says so. A key that an environment variable or file holds is never replaced.
- `si-idempotent` a second import of the same file changes neither the config file nor `secrets.toml`, says `Imported 0:` and `nothing changed in the config file`, and a second import of an indexer matches it by address and key or by number, so two look-alike indexers stay two.
- `si-reload` a running server is asked to read the file again (`the running server reloaded; the import is in use`), so the imported key opens the API at once and the key it replaced is refused.
- `si-hostile` a zip with a name that could leave its folder (`../x`, `/x`, a backslash, a drive letter, a NUL), one with a member that claims over 1 GiB, one that has more than 1000 entries, a database that is not SQLite or not Prowlarr's, an ini that is not UTF-8, is over 8 MiB or has a line that is not a setting: each is refused with exit 2 and a reason, and writes nothing. No name in a zip is ever made into a path: the database is copied to a private folder (mode 700) under a name of the importer's own, and the folder is removed.
- `si-no-secret` no key or password of either file is in the output of any command above, in `fusenet.log`, or in the server's stdout and stderr.

## How to get to it (user POV)

- `fusenet import sabnzbd /path/to/sabnzbd.ini --dry-run`, read it, then again without `--dry-run`; the same with `fusenet import prowlarr /path/to/prowlarr_backup_*.zip`. Add `--replace` to use the imported keys where the config has its own.

## Driving it with scripts/serve-import.sh

Preconditions: `.claude/skills/verify/scripts/launch.sh --serve` (a fresh server: the journey relies on the keys and categories of a first run), then `scripts/doctor.sh` is all `ok`.

- **`serve-import.sh`.** Does every sub-feature above in order against the server `--serve` started: dry runs, an import that meets the server's own keys and categories, `--replace` (SABnzbd's keys, login, servers and categories read back through `get_cats`, `get_config` and a login), the Prowlarr import (read back through `/api/v1/indexer`, the Prowlarr key on `/api/v1` and the SABnzbd API, the apps in the config), the second imports, two hostile zips made with Python's `struct`, and a search of the server's log for every secret. Evidence: `$RUN/evidence/serve-import-*/` (each command, its stdout, stderr and exit code).

## Gotchas

- The journey needs a first-run server: against one that has been imported into already, the checks of the first import (the key it leaves alone, the categories it adds) fail by design. Relaunch.
- The fake indexers of the Prowlarr backup are not running, so the journey reads indexers, not their feeds. A feed or a grab through an imported indexer is `serve-newznab-feed` and `serve-search-grab` with the fake indexer they start.
- The imported server entries are not reachable news servers; the journey does not download.
- `crates/fusenet-cli/tests/import.rs` runs the same imports field by field against `Settings`, and `crates/fusenet-import/tests/` holds the cases that need a changed database or a zip made by hand.
