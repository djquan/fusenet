# Serve: connecting Sonarr, Radarr and Lidarr in one step

Settings, Apps takes an app's address and API key and makes fusenet the app's Newznab indexers (one for each of fusenet's own, with the feed key and the app's categories among the indexer's caps) and its SABnzbd download client (the full key, the host, port and category), makes the category in fusenet if it is missing, and keeps both right: every 6 hours, 20 seconds after the server starts, and soon after a key, an indexer or an app of the settings changes. It records what it made in `app_remote`, so that it changes and removes only its own entries. This is milestone M10 of `docs/web-server/plan.md`; [`crates/fusenet-server/docs/connect-apps.md`](../../../../crates/fusenet-server/docs/connect-apps.md) says how it is built and which decisions the plan left open.

## Sub-features

- `ca-probe` Connect (and a Save that changes the address or the key) asks the app `GET system/status` with the key before it writes anything: a wrong key, an address that is another app, a redirect, a login page and an address nobody answers are each a sentence on the field they are about, and the file is as it was. The Rust tests cover those against real listeners; this journey shows the happy path.
- `ca-client` the app gets a SABnzbd download client called `fusenet`: its host, port, TLS and URL base from `fusenet_url`, the full key (shown by the app as `********`), and the category field of its kind (`tvCategory`, `movieCategory`, `musicCategory`).
- `ca-indexers` the app gets one Newznab indexer called `<name> (fusenet)` for each enabled indexer of fusenet's that shares a category with it: `baseUrl` `{fusenet_url}/{id}/`, `apiPath` `/api`, the feed key, the app's categories that the indexer's caps list (anime categories for Sonarr), its grabs sent to the client above, and fusenet's own priority. An app that refuses an indexer in its own words (Radarr and Lidarr refuse one that lists nothing in their categories) is told on that indexer's line, and the rest are made.
- `ca-category` the category of the form is made in fusenet, with its folder and the kind's Newznab category, when fusenet has none by that name.
- `ca-test` Test runs the app's own test (`/indexer/test`, `/downloadclient/test`) of each entry fusenet made and nothing else.
- `ca-converge` a second sync changes nothing, and an app's own entries (an indexer and a SABnzbd client the user added) are never changed or removed.
- `ca-keys` a new feed key reaches the indexers, and a new full key the download client, with no click: until the sync, the app's own test of the entry fails, and after it, passes. With sync off nothing is done, the app's own test fails on the old key, and turning sync on brings it right at once.
- `ca-repair` a client the user deleted in the app is made again and the indexers' grabs point at it; a renamed fusenet indexer is renamed in the app under its number; a turned-off one is removed and a turned-on one added; a new one is added, with its priority, and a deleted one removed.
- `ca-grab` the whole path works: a release that Sonarr's search finds through fusenet's indexer is grabbed (its NZB is fetched through fusenet's link and posted to fusenet's SABnzbd API), fusenet's job shows in Sonarr's queue under the client `fusenet`, and Sonarr imports the finished download from fusenet's folder: the file in its library is the file the news server was given.
- `ca-disconnect` Disconnect removes what fusenet made and takes the app out of the settings, the category stays; the app's own entries stay.
- `ca-secrets` a key is the mask or nothing on the page, and is in no log or database page of fusenet (the database holds a digest of each key an app was given).

## How to get to it (user POV)

- Open Settings, Apps, choose the app, paste its address and its API key (Settings, General in the app), check the address the app reaches fusenet at, press Connect. Each entry says what was done to it, and the card says In step.

## Driving it with scripts/serve-connect-app.sh

Preconditions: `FIXTURE=sonarr-import-video scripts/launch.sh --serve --serve-news --serve-indexer` (the fixture is a real 11 minute video with a silent audio track, `fixtures/e2e/sonarr-import-video/`, which Sonarr reads the media information of, to know it is no sample and to import it), `scripts/doctor.sh` all `ok`, Docker (`DOCKER` names the command; the default is `docker`, else `sudo -n docker`), a Chrome and Node 22 or later. Without any of them the journey says `SKIP`. The images are pulled by digest if they are not here:

| App | Image | Version |
| --- | --- | --- |
| Sonarr | `lscr.io/linuxserver/sonarr@sha256:8f4571cb63ab8f187723a0aa23c9346f5d12b85352e864267e1885ccbafca535` | 4.0.20.3014 (`latest` on 2026-12-06) |
| Radarr | `lscr.io/linuxserver/radarr@sha256:77dff080a4596fc5d13ed3af0753aa34747d7b600b8d7b831b6f5bb9e1cbeb9b` | 7.0.3.10918 |
| Lidarr | `lscr.io/linuxserver/lidarr@sha256:3f8b3852b29be71c5cc3d070350d9993931323c96d0fadfbc64235794b3fc1af` | 3.1.6.5079 |

- **`serve-connect-app.sh`.** Starts Sonarr on the host network with a key written in its `config.xml`, adds an indexer and a download client of the user's own, signs in, opens the empty Apps page, fills the Connect form in the browser (category `shows`) and waits for In step. It reads what Sonarr holds (the client and the indexer, field by field), runs Sonarr's own tests, presses Test and Sync now (a second sync changes nothing), turns sync off, makes a new feed key and shows Sonarr's own test fail, turns sync on and shows it pass, makes a new full key and shows the client updated, grabs a release through Sonarr and watches it imported, deletes the client in Sonarr and presses Sync now, renames, turns off and on, adds and deletes indexers, starts Radarr and Lidarr and connects them with the form's own post (each refuses the indexer that has none of its releases, in its own words, and takes the one that has), takes the screenshots of the page with three apps, disconnects each, and checks that Sonarr still holds exactly what the user put in it and that no key is in a log. Evidence: `$RUN/evidence/serve-connect-app/` (`result.txt`, `images.txt`, `browser.txt`, `sonarr-client.json`, `sonarr-indexer.json`, `radarr-*.json`, `lidarr-*.json`, `own-*.json`, `apps-<desktop|phone>-<light|dark>.png`, `problems.json`), and the screenshots in `target/verify-evidence/m10-apps/`.

## Gotchas

- The apps run on the host network, so they reach fusenet at `127.0.0.1:<port>`, and a port that the script picks is free when it picks it. A host where something else holds the `20000` to `20400` range says so as a failed launch.
- An app lists a key as `********`, so the journey never reads a key back: it shows a key is right by the app's own test passing, and wrong by it failing.
- Sonarr tests an indexer and a client when it saves them, so each step of the journey that adds or changes one costs the fake indexer a request, and `$RUN/indexer.requests` has them.
- Radarr and Lidarr refuse an indexer that returns nothing in their categories, even with `forceSave`. The harness's indexer lists episodes, so the journey adds a third indexer (`--movies 3 --albums 3`) and turns the first off, which is what a user with TV-only and movie indexers sees.
- The series is looked up by Sonarr on the internet (`skyhook.sonarr.tv`), so the grab and import needs a machine that reaches it. Random bytes named `.mkv` are not imported, whatever their size: Sonarr cannot read their media information and stays `importPending` with `Unable to determine if file is a sample`, and a video with no audio track stays there with `No audio tracks detected`, which is why the fixture is a real video with a track of silence.
- The journey pauses the Fusenet queue before the grab and resumes it once Sonarr shows the job. This keeps the small fixture visible until the queue check completes. The journey asks Sonarr to check its download clients with `CheckForFinishedDownload` after the grab and every three seconds while waiting for the import.
