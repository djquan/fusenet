---
name: demo
description: Start the fusenet demo on fw13 so the operator can try a finished feature by hand from their phone. `scripts/demo/up.sh` runs `fusenet serve` of the current checkout on port 8099 with a fake news server, two indexers, TVmaze, TMDB and Pushover full of demo shows and films, as user systemd units that outlive the session. Use when a work stream is finished (merged into its feature branch, or a PR opened), or when the operator asks for the demo, or to stop or check it.
---

# Demo

## Rule

When a work stream is finished, merged into its feature branch or opened as a PR, run `scripts/demo/up.sh` from that branch. Then give the operator the URL and the password:

- URL: the one `up.sh` and `status.sh` print. It names the tailnet, so it goes in the reply to the operator only, never in a commit, a pull request or a screenshot
- Password: `test`
- The page of what a phone was sent, which `up.sh` and `status.sh` print too, for the same reply only

Run `scripts/demo/check.sh` before you send them. It signs in through the Tailscale URL and checks every part of the demo that is listed below. Send the URL only after it ends in `RESULT: pass`.

## Commands

| Command | What it does |
| --- | --- |
| `scripts/demo/up.sh` | Builds the release binaries and copies them to `~/fusenet-demo/bin/<commit>/`. Stops the units of an earlier demo, starts the units again on a fresh `~/fusenet-demo/state/`, adds the shows and films, and prints the URLs and the password. It takes about a minute after the build; the last messages reach the phone within another |
| `scripts/demo/up.sh --keep` | The same, but it keeps the database, the downloads and the library of the last run |
| `scripts/demo/status.sh` | Lists each unit and its state, the build, and the URLs |
| `scripts/demo/screenshots.sh [--phone] [--publish] PATH...` | Signs in and photographs each path at 1280x900, or 390x844 with `--phone`, dark, at twice the pixels, into `~/fusenet-demo/screenshots/<branch>/`. `--publish` commits them to the `pr-screenshots` branch and prints the Markdown for a pull request's body. Every PR that changes the UI carries these |
| `scripts/demo/check.sh [URL]` | Signs in with `test` and checks each part of the demo that is listed below, waiting for what is still on its way. It changes nothing, and exits 1 on a failure |
| `scripts/demo/down.sh` | Stops every unit. `--wipe` also removes `~/fusenet-demo/state/`, up to 18 GB when the big film has downloaded |
| `journalctl --user -u 'fusenet-demo-*'` | The logs of all the units |

The units are `fusenet-demo-news`, `-indexer`, `-indexer2`, `-tvmaze`, `-tmdb`, `-pushover`, `-phone` (the page of the messages) and `-web`. They are transient user units (`systemd-run --user`), and the user lingers, so they keep running after the session ends. A reboot stops them. Run `up.sh` again after a reboot. The demo changes no firewall, Tailscale or system setting.

### A second demo beside the first

Give each demo a distinct service prefix, home and ports. Export the same variables for every script. The stop script targets only the eight service names in `PARTS`. Run `bash scripts/demo/test-units.sh` on the demo host to check that a second demo with a longer prefix stays up.

| Variable | What it moves | Default |
| --- | --- | --- |
| `FUSENET_DEMO_HOME` | The binaries, the state and the screenshots | `~/fusenet-demo` |
| `FUSENET_DEMO_UNITS` | The start of the unit names | `fusenet-demo` |
| `FUSENET_DEMO_PORT` | The port; the page of the messages has the one after it | 8099 |
| `FUSENET_DEMO_CHROME_PORT` | The port that `screenshots.sh` drives Chrome on | 9339 |

## What the demo holds

`scripts/demo/seed.py` makes all of the content. Every title, name and person is invented. Air, release and post dates are set from the time that `up.sh` runs, in this machine's time zone.

| Show | What it shows |
| --- | --- |
| The Tidewater Clerks | Upgrades and Replace. Wanted at 1080p with **Accept lower until it is found**. Its four episodes arrived at 720p from the first indexer, and 1080p from the second replaced them. `up.sh` then pressed Replace on episode 1. Episodes 2 to 4 have another 1080p release for the operator's own Replace (**Details** > **Replace**). Episode 5 aired yesterday and nobody posted it: it is the wanted one |
| Night Harbor | A running show. Season 1 aired a year ago. Season 2 has four aired episodes, episode 5 airs tomorrow, and three more follow weekly. The indexer has 720p, 1080p and 2160p releases, a `PROPER` of S02E03, and `Night.Harbor.UK`, another show with another TheTVDB id |
| The Late Ferry | A talk show, every night at 11:30 PM, found by its air date. The last five nights are there, and the next two are to come |
| Paper Comet Brigade | An anime of two seasons, found by its absolute number: a batch of 01-12, and 13 to 16. Season 2 goes on in three days |
| The Quiet Coast | An ended show of two seasons. The indexer has a 1080p Blu-ray season pack of each season, and single episodes besides |
| Copper & Ash | To add. A British show with a Christmas special after season 1, and a season 2 with no dates |
| Lanternfield | To add. Eleven seasons of 24 episodes, for the folding of seasons and for the rows that come once a season is opened. The indexer has a season pack of season 10 and six episodes of season 11 |

| Film | What it shows |
| --- | --- |
| The Glass Orchard | Filed at 1080p |
| Eleven Tin Moons | Filed at 720p with the tick on, then replaced by its 1080p. Another 1080p release is there for Replace |
| The Beekeeper's Silence | A foreign film, found by its French title |
| The Cartographer's Wake | In cinemas, with no day for home |
| Ordinary Comets | At home in four days, so on Home under Coming |
| A Harvest of Static | In cinemas in forty days |
| Foundry at Midnight | At home since three days ago, but the only release is a cam. It is refused, and the film stays wanted. **Search** for `Foundry` lists the cam |
| Paper Lanterns, The Long Field, Small Hours in Varga | To add |

| Place | What it shows |
| --- | --- |
| Home and Queue | `The.Winter.Archive.2022`, 18 GB at 600 kB/s, downloads for eight hours at Low priority. Whatever the operator adds goes first, within half a minute. The album `Marrow.Bay-Low.Tide` waits paused |
| Home, Arrived | The season packs of The Quiet Coast, one row each, and The Glass Orchard |
| Home, Needs attention | The Tablet has a bad key. The old 720p copy of The Long Field has two missing articles. **Search similar** finds a 1080p and a 2160p copy. |
| Settings, Notifications | The Phone, which works, and the Tablet. The right user key for the Tablet is `PUSHOVER_USER` in `up.sh` |
| Settings, Movies | The key of the fake TMDB |
| Upcoming of Series and of Movies | **Copy link**. The link starts with `http://fusenet.example`, the demo's `public_url`, so no page or message says where this machine is. To subscribe to it, put the demo's own address in that place |
| History | The jobs of all of these, and the film `Paper.Lanterns.2019`. To try **Check availability** on The Long Field, pause The Winter Archive until downloads are idle, then resume it afterwards. |

Each release downloads small files from the news server. The files are named like the release, so a download completes and the watcher imports it into `~/fusenet-demo/state/library/` or `films/`. Files that gave way are in `.fusenet/replaced/` there. The links to TVmaze and TMDB leave the demo: TVmaze has other shows under these numbers, and TMDB has no films.

## What a phone was sent

- Open the page that `up.sh` and `status.sh` print, port 8100. It lists the messages, the newest first, and looks again every ten seconds. A **Test** on Settings, Notifications shows there at once.
- Or read `~/fusenet-demo/state/phone.jsonl`, a line of JSON for each message: `jq . ~/fusenet-demo/state/phone.jsonl`.

A message comes half a minute after the last event it is about, since a season is told of once.

## How it is built

- `crates/fusenet-testserver/examples/serve.rs` makes up the bytes of the files that `seed.py files` names, and writes `state/catalog/post.nzb`. It sends 75 kB/s on each of eight connections.
- `seed.py catalogs` splits that NZB into one NZB per release, and writes `indexer.json`, `indexer2.json`, `tvmaze.json` and `tmdb.json` beside it. `serve-indexer`, `serve-tvmaze` and `serve-tmdb` serve them.
- The second indexer is off until the 720p copies are in the library. Then `up.sh` turns it on and presses Search, so there is something to upgrade.
- `serve-pushover` writes the messages it takes to `state/phone.jsonl`, and `phone.py` shows them.
- `state/web/config.toml` sets `[web] listen` to this machine's tailnet address and port 8099 (the tailnet address of fw13, so the LAN does not reach the weak password), the `allowed_hosts`, one news server, two indexers with `allow_private`, the two libraries, the two destinations and the addresses of the fakes.
- The config holds the PBKDF2 hash of `test` in `password_hash`. `fusenet auth set-password` refuses a password shorter than 8 characters, so `up.sh` writes the hash itself in the same stored form.

The fakes listen on ports that the system picks, so `up.sh` writes the config again on every run. `--keep` carries the keys of `[web]` and the categories over; any other change made in Settings goes.
