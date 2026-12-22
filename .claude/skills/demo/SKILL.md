---
name: demo
description: Start the fusenet demo on fw13 so the operator can try a finished feature by hand from their phone. `scripts/demo/up.sh` runs `fusenet serve` of the current checkout on port 8099 with a fake news server, indexer and TVmaze full of demo shows, as user systemd units that outlive the session. Use when a work stream is finished (merged into its feature branch, or a PR opened), or when the operator asks for the demo, or to stop or check it.
---

# Demo

## Rule

When a work stream is finished, merged into its feature branch or opened as a PR, run `scripts/demo/up.sh` from that branch. Then give the operator the URL and the password:

- URL: the one `up.sh` and `status.sh` print. It names the tailnet, so it goes in the reply to the operator only, never in a commit, a pull request or a screenshot
- Password: `test`

Run `scripts/demo/check.sh` before you send them. It signs in through the Tailscale URL and checks every part of the demo that is listed below. Send the URL only after it ends in `RESULT: pass`.

## Commands

| Command | What it does |
| --- | --- |
| `scripts/demo/up.sh` | Builds the release binaries and copies them to `~/fusenet-demo/bin/<commit>/`. Stops the units of an earlier demo, starts the units again on a fresh `~/fusenet-demo/state/`, and prints the URL and the password |
| `scripts/demo/up.sh --keep` | The same, but it keeps the database, the downloads and the library of the last run |
| `scripts/demo/status.sh` | Lists each unit and its state, the build, and the URL |
| `scripts/demo/screenshots.sh [--phone] [--publish] PATH...` | Signs in and photographs each path at 1280x900, or 390x844 with `--phone`, dark, at twice the pixels, into `~/fusenet-demo/screenshots/<branch>/`. `--publish` commits them to the `pr-screenshots` branch and prints the Markdown for a pull request's body. Every PR that changes the UI carries these |
| `scripts/demo/check.sh [URL]` | Signs in with `test` and checks the shows, the library, the queue, the history and the Add page. It exits 1 on a failure |
| `scripts/demo/down.sh` | Stops every unit. `--wipe` also removes `~/fusenet-demo/state/` |
| `journalctl --user -u 'fusenet-demo-*'` | The logs of all four units |

The units are `fusenet-demo-news`, `fusenet-demo-indexer`, `fusenet-demo-tvmaze` and `fusenet-demo-web`. They are transient user units (`systemd-run --user`), and the user lingers, so they keep running after the session ends. A reboot stops them. Run `up.sh` again after a reboot. The demo changes no firewall, Tailscale or system setting.

## What the demo holds

`scripts/demo/seed.py` makes all of the content. Air dates and post dates are set from the time that `up.sh` runs.

| Show | What it shows |
| --- | --- |
| Night Harbor | A running show. Season 1 aired a year ago. Season 2 has four aired episodes, episode 5 airs tomorrow, and three more follow weekly. The indexer has 720p, 1080p and 2160p releases, a `PROPER` of S02E03, and `Night.Harbor.UK`, another show with another TheTVDB id |
| The Quiet Coast | An ended show of two seasons. The indexer has a 1080p Blu-ray season pack of each season, and single episodes besides |
| Copper & Ash | A British show with a Christmas special after season 1, and a season 2 with no dates |
| Lanternfield | Eleven seasons, for the folding of seasons. The indexer has a season pack of season 10 and six episodes of season 11 |

`up.sh` adds Night Harbor and The Quiet Coast at 1080p with every episode monitored. Both reach Have within a minute. Copper & Ash and Lanternfield are left for the operator to add from **Series** > **Add**.

The indexer also lists two films and an album for the **Search** page. The film `Paper.Lanterns.2019` is in the history. The album `Marrow.Bay-Low.Tide` waits paused in the queue.

Each release downloads small files from the news server. The files are named like the release, so a download completes and the watcher imports it into `~/fusenet-demo/state/library/`.

## How it is built

- `crates/fusenet-testserver/examples/serve.rs` serves `state/payload/` and writes `state/catalog/post.nzb`.
- `seed.py catalogs` splits that NZB into one NZB per release, and writes `state/catalog/indexer.json` and `state/catalog/tvmaze.json`.
- `serve-indexer --catalog` and `serve-tvmaze --catalog` serve those two files.
- `state/web/config.toml` sets `[web] listen` to this machine's tailnet address and port 8099 (the tailnet address of fw13, so the LAN does not reach the weak password), the `allowed_hosts`, one news server, one indexer with `allow_private`, the library and the `metadata_url` of the fake TVmaze.
- The config holds the PBKDF2 hash of `test` in `password_hash`. `fusenet auth set-password` refuses a password shorter than 8 characters, so `up.sh` writes the hash itself in the same stored form.

The fakes listen on ports that the system picks, so `up.sh` writes the config again on every run. `--keep` carries the keys of `[web]` over.
