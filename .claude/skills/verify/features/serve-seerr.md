# Serve: requests from Seerr

Seerr takes fusenet for a Sonarr and for a Radarr: fusenet answers the part of their `/api/v3` that Seerr uses, below `/sonarr` and `/radarr`. A request that is approved in Seerr becomes a watched show or film, Seerr shows its download, and its scans see when it is there. The journey drives the real Seerr, not a stand-in, so it fails when a new Seerr or a change here breaks that.

## Sub-features

- `se-test` Seerr's Test of a server passes with the full key, and gets the profiles, the default folder and the URL base. The name Seerr asks fusenet by needs no `[web] allowed_hosts`. The Test fails with a wrong key and with the feed key.
- `se-roots` The CLI test `serve_seerr::seerr_can_choose_an_extra_library_and_reads_it_back_on_every_resource` registers two libraries through Settings and uses each with the matching API. It checks the path on add, list, lookup and update. The container journey uses the default library.
- `se-fail` a request that fusenet cannot take (a film, with no TMDB key in fusenet) is failed in Seerr, whose log has fusenet's sentence. Retry takes it once the key is there.
- `se-request` a film is watched at the quality Seerr was given. Seasons 1 and 2 of a show are watched and season 3 is not. A request of season 3 later adds it to the same show.
- `se-progress` Seerr shows each download with its size and what is left, an episode by its season and number, and nothing once it is filed. Its links open the page of the show or the film in fusenet.
- `se-available` after Seerr's scans the film and the seasons are available and the requests completed.
- `se-delete` Delete with files in Seerr makes fusenet stop watching. No file is moved or removed. Requested again, the titles are available with no download.
- `se-beside` what Seerr does with the shows of a Sonarr it had before. With fusenet beside it, nothing. Once fusenet replaces it, a wanted show goes back to unknown and its request is declined, a show with files that Plex does not have is marked deleted, and one that is in Plex stays available.

## How to get to it (user POV)

- In Seerr, Settings, Services: Add Sonarr Server, with fusenet's host name and port, the full API key and the URL Base `/sonarr`; Add Radarr Server with `/radarr`. Test, choose the profile and the folder, tick Default Server and Enable Scan, and save.

## Driving it with scripts/serve-seerr.sh

Preconditions: `PAYLOAD="film.mkv:3000000 one.mkv:200000 two.mkv:210000 three.mkv:220000 four.mkv:230000" scripts/launch.sh --serve --serve-news --serve-indexer --serve-tvmaze --serve-tmdb`, `scripts/doctor.sh` all `ok`, `openssl`, and Docker (`DOCKER` names the command; the default is `docker`, else `sudo -n docker`). Without Docker or the image the journey says `SKIP`.

| App | Image | Version |
| --- | --- | --- |
| Seerr | `ghcr.io/seerr-team/seerr@sha256:aadee014b40e28cf9aa4928bc9d1183a6eb08f8c44d543cddc9efdcb16549be2` | 3.5.2 (18a90b4e) |

Everything is asked of Seerr's own API (`/api/v1`), with the bodies that its pages send. Its scans and its look at the downloads are started as Run Now does, and none runs on its schedule.

`scripts/seerr/rig.sh` runs Seerr with no account and nothing outside:

- **No network.** The container has only a loopback. A Unix socket for each of fusenet, the fake TMDB and Seerr itself, in a folder that the host sees too, is the one way in and out. `relay.mjs` joins the sockets to ports, once in Seerr's container and once in a second one on the host network. It runs on the Node of Seerr's image, so the host needs none.
- **TMDB.** Seerr has the address of TMDB and a key for it built in. The container's hosts file says that `api.themoviedb.org` is its loopback, and `NODE_EXTRA_CA_CERTS` makes Seerr trust a certificate authority made for the run. The key is read from the image, and the fake TMDB takes that one.
- **Past the setup.** `settings.json` says that Seerr is initialized, with Plex as its media server and a key of the run. Seerr's own migrations and its own `seedTestDb` make the database with an administrator.
- **The neighbours.** `neighbours.mjs` is a small Sonarr and a small Plex in Seerr's container, with three shows that fusenet does not know. Its answers have the fields that Seerr reads, as the real Sonarr 4.0.20.3014 gave them.

Evidence: `$RUN/evidence/serve-seerr/` (`result.txt`, `test-*.json`, `request-*.json`, `downloads-*.json`, `neighbours-*.txt`, `library-*.txt`, `seerr.log`, `neighbours.log`, `tmdb-paths.txt`).

## Gotchas

- Seerr's numbers: a title is 1 unknown, 2 pending, 3 processing, 4 partly available, 5 available, 7 deleted. A request is 1 pending, 2 approved, 3 declined, 4 failed, 5 completed.
- Seerr leaves a title at 3 when its request fails, with the real Sonarr too. The request is what says that it failed.
- A path of a Unix socket has at most 107 bytes, so the sockets are in `/tmp/fusenet-seerr.*` and not in the run directory. The journey removes them.
- A scan that finds a server with no title at all clears nothing, so Seerr's cleanup is only seen once fusenet watches something.
- A season that TMDB lists and TVmaze does not stays open in a request that has other seasons too: Seerr neither fails nor declines it.
- To try a newer Seerr, change `IMAGE_SEERR` in `rig.sh` and the version the journey expects.

## Not covered

- Seerr's pages in a browser, its login and its setup, 4K servers, and a request by a user who may not approve his own.
- A real Plex. The one here has the four answers that Seerr's scan and its availability job read.
- What becomes of the films of an old Radarr. Seerr's code for them is the same as for shows, but no run shows it.
