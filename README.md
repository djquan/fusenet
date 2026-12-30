# fusenet

fusenet is a usenet downloader written in Rust. Give it an NZB file and your news server's login, and it downloads the post, checks it against the post's PAR2 data, repairs what is damaged and unpacks the RAR archives. It needs no `par2`, `unrar` or other external tool: PAR2 repair and RAR extraction are built in.

## Status

fusenet is at version 0.1.0.

- **Usable today:** the `fusenet` command line (`download`, `inspect`, `config check` and `import`) and `fusenet serve`. Each feature below has an end-to-end test that runs the real binary against a real NNTP test server.
- **`fusenet serve`:** one process that downloads like SABnzbd, searches indexers like Prowlarr, and speaks both APIs, so that Sonarr and Radarr can use it. Its web UI has Home, Queue, History, Search, Series, Movies, Settings and System pages. A first run makes the config file and its keys, `/setup` and a login set the password, and `fusenet auth` manages both. It takes jobs by upload, by link and from a watched folder, queues them by priority and category, and runs them through the engine, with a pause, a speed limit and `no_dupes`. It lists your Newznab indexers, serves their feeds and one merged feed, and grabs a release as a job. Sonarr, Radarr, Lidarr, Prowlarr and NZBHydra2 use it as a download client, and dashboards such as Home Assistant and Homepage use the SABnzbd and Prowlarr reads, `set_config` and `/metrics` of the second tier. Settings, Apps connects Sonarr, Radarr and Lidarr to it in one step. It also [watches TV series](#watching-a-series) itself, with no Sonarr: it learns a show's episodes from TVmaze, finds and downloads each one that has aired, and files it in a library folder. [`docs/web-server/plan.md`](docs/web-server/plan.md) is its build plan, and [`crates/fusenet-server/README.md`](crates/fusenet-server/README.md) says what exists and what is not built yet.
- **Platforms:** Unix only (Linux, macOS, the BSDs). CI builds and tests on Linux only. The benchmarks ran on Linux and macOS.
- **Releases:** none yet. Build from source.

## What it does

Each link goes to the feature's page in the verification map, which says exactly what is tested and how.

- Downloads from one or more servers over plain TCP or implicit TLS, with a custom CA file per server if you need one ([TLS](.claude/skills/verify/features/tls.md)).
- Asks a fill server, by `priority`, for the articles the primary server lacks, and gives up a server that refuses the login ([failover](.claude/skills/verify/features/failover.md)).
- Keeps several `BODY` requests in flight per connection when you set `pipeline_depth`, which helps on a distant server ([pipelining](.claude/skills/verify/features/pipeline.md)).
- Verifies every file against the PAR2 set while it downloads, then fetches only as many recovery blocks as the damage needs and repairs it ([repair](.claude/skills/verify/features/repair.md)). A post that cannot be repaired fails early, with a message that says how many blocks are short ([unrepairable](.claude/skills/verify/features/unrepairable.md)).
- Gives obfuscated files their real names from the PAR2 data ([rename](.claude/skills/verify/features/rename.md)).
- Unpacks RAR5 and RAR4 sets: stored and compressed, solid, multi-volume ([extract](.claude/skills/verify/features/extract.md)). Unpacks password-protected RAR5 sets, with the password from `--password`, the NZB's `password` meta, or `{{password}}` in the NZB's file name ([passwords](.claude/skills/verify/features/password.md)).
- On Linux, `--unpack-archives` or `[downloads] unpack_archives = true` also unpacks ZIP, 7z, encrypted single-volume RAR 4 and nested archives with [the system 7-Zip decoder](crates/fusenet-cli/README.md#extended-unpacking). By default ZIP, 7z and nested archives [stay packed](.claude/skills/verify/features/passthrough.md).
- In **Settings > Downloads**, omit sample videos, remove files by extension or reject the entire job if an extension is unwanted. These rules apply to unpack jobs. All are off by default.
- Starts unpacking a RAR set while its last volumes are still arriving, and uses the result only if nothing about the volumes is in doubt ([unpack while downloading](.claude/skills/verify/features/direct-unpack.md)).
- Resumes an interrupted or failed job when you run the same command again, without fetching what it already has ([resume](.claude/skills/verify/features/resume.md), [interrupt](.claude/skills/verify/features/interrupt.md)).
- Takes requests from Seerr for shows and movies, as its Sonarr and its Radarr ([connecting Seerr](docs/seerr.md)).
- Limits the download speed ([rate limit](.claude/skills/verify/features/rate-limit.md)).
- Refuses a job before it starts when the disk does not have room for it.
- Prints one JSON event per line with `--json`, and exits with a code that says why a job failed ([JSON events and exit codes](.claude/skills/verify/features/json-and-exit-codes.md)). The codes are listed in [`crates/fusenet-cli/README.md`](crates/fusenet-cli/README.md#exit-codes).

## What it does not do

- It does not unpack encrypted multi-volume RAR 4 sets, the RAR 1.5 and 2.0 methods, symbolic links or hard links. Use `--no-unpack` to get an archive as posted.
- It does not use STARTTLS. TLS is implicit, on port 563 by default.
- `fusenet download` has no command to pause or cancel a running job. `fusenet serve` and the `fusenet` library crate can do both.

## Build and install

fusenet builds on Unix only (Linux, macOS, the BSDs). You need Rust 1.100 or later. `rust-toolchain.toml` pins 1.100.1. From the root of a clone, `rustup toolchain install` installs it, and this installs `fusenet`:

```sh
cargo install --locked --path crates/fusenet-cli
```

This puts the `fusenet` binary in `~/.cargo/bin`. To build without installing, run `cargo build --release -p fusenet-cli`. The binary is then `target/release/fusenet`.

## Quick start

1. Write the config file at `~/.config/fusenet/config.toml` (or `$XDG_CONFIG_HOME/fusenet/config.toml`):

   ```toml
   # Where jobs in progress live. This is the default.
   work_dir = "~/.local/state/fusenet/work"
   # Optional. --rate on the command line overrides it.
   rate_limit = "50MB/s"

   [[server]]
   host = "news.example.com"
   # port defaults to 563 with TLS and 119 without; tls defaults to true.
   username = "me"
   # Read the password from this environment variable. Or write password = "..." and chmod 600 the file.
   password_env = "FUSENET_PASSWORD"
   connections = 20

   # A fill server: asked only for articles the priority-0 servers lack.
   [[server]]
   host = "fill.example.net"
   priority = 1
   username = "me"
   password_env = "FILL_PASSWORD"
   connections = 4
   ```

   [`crates/fusenet-cli/README.md`](crates/fusenet-cli/README.md#config-file) lists every key.

2. Check that each server answers and accepts the login:

   ```sh
   fusenet config check
   ```

   ```text
   server 1 news.example.com:563: ok (41 ms)
   server 2 fill.example.net:563: ok (63 ms)
   ```

3. See what an NZB holds:

   ```sh
   fusenet inspect post.nzb
   ```

4. Download it into `~/Downloads/<name of the post>/`:

   ```sh
   fusenet download post.nzb -o ~/Downloads
   ```

   ```text
   unpacking archive.part01.rar while it downloads
   downloaded; verifying
   unpacking
   Finished 2 files (385.4 KiB) in 0.0 s (25.5 MiB/s) to /home/me/Downloads/post
   Unpacked 2 files (385.4 KiB), 0.0 s of it after the download
   Left 3 PAR2 recovery volumes (7 blocks) on the server; nothing needed them
   ```

   fusenet never overwrites: if the output directory for the post is not empty, the job exits 2. Press Ctrl-C to stop a job, then run the same command again to resume it.

Useful flags of `fusenet download`:

| Flag | Effect |
| --- | --- |
| `--password PW` | The archive password. The NZB's own passwords are tried after it |
| `--no-unpack` | Verify and repair, but leave the archives packed |
| `--download-only` | Fetch every file, recovery volumes included, and do nothing else |
| `--keep` | Keep the PAR2 files and the archive volumes in the output |
| `--rate 10MiB/s` | Limit the download speed |
| `--json` | Print one JSON event per line on stdout instead of a progress bar |

`fusenet download --help` prints them all.

### Try it without a news server

The repository's test server serves any files as a usenet post and writes the NZB for them. In one terminal, start it:

```sh
mkdir -p /tmp/fusenet-try
cargo run -p fusenet-testserver --example serve -- --synthetic demo.bin:5000000 --nzb /tmp/fusenet-try/demo.nzb
```

It prints `listening 127.0.0.1:<port>`. In another terminal, write `/tmp/fusenet-try/config.toml` with that port:

```toml
work_dir = "/tmp/fusenet-try/work"

[[server]]
host = "127.0.0.1"
port = 35089
tls = false
connections = 4
```

Then download the post:

```sh
fusenet download --config /tmp/fusenet-try/config.toml -o /tmp/fusenet-try/out /tmp/fusenet-try/demo.nzb
```

The file lands in `/tmp/fusenet-try/out/demo/demo.bin`. `cargo run -p fusenet-testserver --example serve` with no arguments lists the server's options, such as `--dir` to serve real files and `--missing` to make an article disappear.

## Running `fusenet serve`

`fusenet serve` is one process with nothing else to run beside it. However you start it, the first start makes `config.toml` (mode 0600, in a directory of mode 0700) with its API keys, and prints a setup token on its output: in `docker logs`, in `journalctl -u fusenet`, or on the terminal. Open the address it prints, enter the token, set a password and add your news server. The engine starts when the server is saved, with no restart. [`packaging/README.md`](packaging/README.md) has the details of each way, and says what is tested.

In **Settings**, choose **Language / Idioma** to use English or Spanish for navigation and common actions. Other text, including help and errors, stays in English. Each browser remembers the choice separately for each URL base. With JavaScript off, the pages stay in English. If browser storage is blocked, a change lasts until you leave the page.

See [Library and download automation](docs/library-and-automation.md) for importing a library, following movies, comparing releases, scheduling downloads and backups, setting quotas and subscribing to RSS.

### Checking and recovering your library

| What you want to do | Where to start |
| --- | --- |
| [Find a title in your library, add it or grab a release](docs/library-and-automation.md#search-from-home) | Home → Search |
| [Keep an item selected while folding the screen](docs/library-and-automation.md#review-jobs-on-a-folding-phone) | Select a name or open Details |
| [Preview a quality profile](docs/library-and-automation.md#preview-quality-preferences) | Movie or series → Release rules |
| [Use local history to break release ties](docs/provider-insights.md#break-release-ties-with-download-history) | System → Indexer performance |
| [Check which backup server filled gaps](docs/provider-insights.md#check-a-backup-news-server) | Settings → Servers → Performance |
| [Assign an unfiled video to a movie or episode](docs/library-and-automation.md#file-a-completed-download-by-hand) | Needs attention → Import manually |
| [Review a failure or find another release](docs/library-and-automation.md#recover-a-failed-download) | Home → Needs attention |
| [See why a release was skipped](docs/library-and-automation.md#see-what-happened-to-a-title) | Open the movie or show → Activity |
| [Restore a previous video](docs/undo-upgrades.md) | Movie or episode details → Undo upgrade |
| [Schedule a check for missing or duplicate files](docs/library-health.md#schedule-a-daily-check) | System → Library health |
| [Check space for the queue](docs/library-health.md#plan-space-for-downloads) | System → Storage |
| [Check and restore a backup](docs/backup-restore.md) | Settings → Downloads → Backups |
| [Set quiet hours or collect updates in a digest](docs/library-and-automation.md#delivery-times) | Settings → Notifications → Edit |
| [Wait for failures to clear before sending alerts](docs/library-and-automation.md#quiet-failure-notifications) | Settings → Notifications |

For [offline recovery](docs/library-and-automation.md#restore-a-backup), run
`fusenet backup verify <directory>` on a copy of a manual or daily backup first.

### Moving from SABnzbd and Prowlarr

`fusenet import` brings what you set up in SABnzbd and Prowlarr into the config file, so Sonarr and Radarr go on working without being touched. Each command takes `--dry-run` (say what would be imported and what would not, and write nothing), `--replace` (use the imported value where the config has another) and `--config`:

```sh
fusenet import sabnzbd /path/to/sabnzbd.ini --dry-run
fusenet import sabnzbd /path/to/sabnzbd.ini
fusenet import prowlarr /path/to/prowlarr_backup_*.zip
```

- **SABnzbd** gives both its keys (`api_key` and `nzb_key`), the web password (hashed), the news servers (a password SABnzbd stored as `!!!encoded!!!` is decoded), the categories, the folders and the limits.
- **Prowlarr** (the zip that System, Backup makes, or the folder it was unzipped into) gives the Newznab indexers with the numbers Prowlarr gave them, so the addresses your apps hold for them keep their meaning, its API key as a second full key, and the apps it syncs to, with the address they use for Prowlarr as the address they use for fusenet. Make `[web] listen` that address if you want fusenet to answer there.
- The importer lists settings it skips, including RSS rules, sorting, schedules and notifications. Configure these separately after importing. Torrent indexers are unsupported. A key or password is never printed.
- A second import changes nothing. What the config holds with other values is left alone and listed until you pass `--replace`. A running server is asked to read the file again.

### Watching a series

`fusenet serve` can do what Sonarr does for a show, with no Sonarr, download client or indexer manager beside it ([the verified journey](.claude/skills/verify/features/series.md), [the plan](docs/series/plan.md)).

1. Open Settings, Series and choose the library: a category and its folder. It is the category `series`, in the folder `series` below the finished folder, until you change it. To keep watched shows beside the rest of your TV, set its folder to the full path of that library, such as `/media/tv`. Move the files that are in the old folder yourself.
2. Press Add, search for the show by name, choose its resolution (Any, or one of 2160p to 480p) and which episodes to monitor (All, Future or None), and press Add on its row.
3. fusenet reads the show and its episodes from TVmaze, then searches your indexers for each monitored episode that has aired, by TheTVDB id, and reads each indexer's newest TV releases every 15 minutes (`[series] rss_every`). It grabs the best release for the show's resolution as a job in the category `series`, and never grabs a release that failed before.
4. When the job completes, the video moves to `<library>/Show (Year)/Season 01/Show (Year) - S01E02 - Title [1080p WEB-DL].mkv`. The show's page says Have for the episode, and Unaired, Wanted or Grabbed for the others. The Search and Monitored buttons of a show, a season and an episode work as their names say. Remove stops watching and leaves the files.

```toml
[series]
category = "series"   # apart from tv, which a connected Sonarr imports from
rss_every = "15m"

[[category]]
name = "series"
dir = "/media/tv"     # the library
newznab = []
```

Daily shows are matched by air date and anime by absolute number as well. Of Sonarr's own API it answers the part that [Seerr](docs/seerr.md) uses. Show data comes from [TVmaze](https://www.tvmaze.com/) under CC BY-SA 4.0.

### Categories

A category says where a job's finished files go. In Settings, Categories, the Folder field is a path below the finished folder (`tv`, `shows/tv`), or a full path such as `/media/books`, and the card says where the files land (`Finished jobs land in ...`). A full path has to be a folder that exists and that fusenet can write to, and not fusenet's own work folder or data directory; the page says which of these is wrong. Only a signed-in session can set one. The SABnzbd API's `set_config` takes a relative folder only, so Sonarr and the other apps, which hold a key, cannot point a category at an arbitrary path. A job takes its category's folder when it is added, so changing a category does not move a job that is already queued, and one folder in another filesystem works (files are linked when they can be and copied when they cannot). In `config.toml` it is `dir` of `[[category]]`.

Sonarr, Radarr and Lidarr import from the `storage` path of a finished job, so they must see the same path as fusenet does. Mount the folder at the same path in each of them.

### Docker

No image is published yet. Build it from a clone (the build takes a few minutes and needs no Rust on the host), then run it:

```sh
docker build -t fusenet .
docker run -d --name fusenet --restart on-failure --stop-timeout 30 \
  -p 7272:7272 --ulimit nofile=65536:65536 \
  -v fusenet-config:/config -v /srv/downloads:/downloads \
  fusenet
docker logs fusenet        # the setup token, once
```

Or with Compose, from a clone: `docker compose -f packaging/compose.yaml up -d --build`. [`packaging/compose.yaml`](packaging/compose.yaml) builds the same image and sets the restart policy, the stop timeout, the open-file limit, a `/config` volume and a bind mount for `/downloads` (`FUSENET_DOWNLOADS`, default `/srv/downloads`).

- The image is Google's distroless `cc-debian12` with the release binary and the tools for [ZIP and 7z unpacking](packaging/README.md#archive-tools) and [library media inspection](crates/fusenet-server/README.md#media-info). It has no shell. It runs as the user 65532, reads `FUSENET_CONFIG=/config/config.toml`, declares the volume `/config` and listens on port 7272. Its health check is `fusenet health`, which asks the server for `/ping`. It sets `MALLOC_ARENA_MAX=1` and `MALLOC_TRIM_THRESHOLD_=131072`, which keep the server's memory near its idle size after a burst of adds or searches ([packaging](packaging/README.md#memory)).
- The setup page offers `/downloads/incomplete` and `/downloads/complete` when `/downloads` exists, so mount your downloads folder there, at the same path in Sonarr, Radarr and Lidarr.
- A category whose folder is outside `/downloads` (`/media/books`, say) must be mounted into the container too, with `-v /srv/media/books:/media/books` or one more line under `volumes:` in the Compose file, and be writable by the container's user. fusenet refuses a full path that is not there or that it cannot write to, and does not make it.
- A named volume is owned by 65532 from the start. A folder from the host is not: give it to that user (`chown -R 65532:65532 /srv/fusenet`), or run the container as the folder's owner with `--user "$(id -u):$(id -g)"`.
- `--ulimit nofile=65536:65536` matters: Docker 29 hands a container a soft limit of 1,024, and the server keeps up to 256 connections and a job's articles open. It warns at start below 4,096.
- `docker stop` sends SIGTERM. The server stops its listener and its engine (up to 16 s in the worst case, under a second when idle), leaves a job that was running to resume at the next start, and exits 0. `--stop-timeout 30` (`stop_grace_period: 30s`) keeps Docker's default 10 s from killing a slow stop.
- `--restart on-failure` is what lets the SABnzbd API's `restart` work: it exits with code 75, and Docker starts the container again. `shutdown` exits 0 and stays down. With `unless-stopped` or `always`, every exit restarts, so `shutdown` does too.

### systemd

```sh
cargo build --release -p fusenet-cli
sudo install -m 0755 target/release/fusenet /usr/local/bin/fusenet
sudo install -m 0644 packaging/systemd/sysusers.conf /usr/lib/sysusers.d/fusenet.conf
sudo systemd-sysusers
sudo install -m 0644 packaging/systemd/fusenet.service /etc/systemd/system/fusenet.service
sudo systemctl daemon-reload
sudo systemctl enable --now fusenet
journalctl -u fusenet | grep -A1 'first run'      # the address and the setup token
```

The unit runs `fusenet serve --config /var/lib/fusenet/config.toml` as the user `fusenet`, with `StateDirectory=fusenet`, `LimitNOFILE=65536`, `ProtectSystem=strict` and the image's two malloc variables. Everything but `/var/lib/fusenet` is read-only to it, so give it its downloads folders: `sudo systemctl edit fusenet`, then `[Service]` and `ReadWritePaths=/srv/downloads`, and `chown fusenet:fusenet` the folder. A category folder outside it (a full path in Settings, Categories) goes in `ReadWritePaths=` too. `systemctl reload fusenet` reads the config file again. The unit has `Restart=on-failure`, so the SABnzbd API's `restart` (exit 75) starts the server again and `shutdown` (exit 0) leaves it stopped; keep 75 out of `SuccessExitStatus`.

### Going back to an older version

Before a database upgrade, Fusenet saves a snapshot in `backups/` under the data directory. The default data directory is the folder containing the configuration file, usually `/config` in the container or `/var/lib/fusenet` with the systemd unit. Check `[web] data_dir` for an override.

An older version refuses a newer database even if the only change was an index. [Restore the matching pre-upgrade snapshot](docs/library-and-automation.md#restore-a-backup) with the service stopped. Keep the current database, its SQLite side files and the settings together until you have checked the restored server. Changes made since the snapshot will be absent from the restored database. Media files stay on disk.

If `url_base` starts with `/sonarr` or `/radarr`, [change it before the upgrade](docs/seerr.md#upgrading). Fusenet reserves those paths for its own API.

### Behind a reverse proxy

This is the default way to reach it from outside the house: the proxy holds the certificate, and `fusenet serve` speaks plain HTTP on a port that only the proxy reaches. Three settings under `[web]` tell fusenet about the proxy:

```toml
[web]
trusted_proxies = ["192.168.1.5"]            # the proxy's own address, never a whole Docker range
public_url = "https://fusenet.example.com"   # links it writes name this; its host is allowed
# url_base = "/fusenet"                      # only if the proxy serves it under a path
```

`trusted_proxies` is the one that matters: `X-Forwarded-For`, `X-Forwarded-Proto` and the other forwarded headers are believed only from those peers, and a request that carries one is never "local" for `auth = "local_bypass"`. `X-Forwarded-Proto: https` makes the session cookie `Secure`. Before a password is set the server refuses a `Host` that is not an address, a name with no dot or one it was told of, so `public_url` (or `allowed_hosts`) has to name the proxy's host for `/setup` to open through it.

Caddy needs one line, `fusenet.example.com { reverse_proxy 127.0.0.1:7272 }`. nginx needs the headers, no buffering (the UI streams events) and room for an NZB upload (the server accepts file parts up to 100 MiB):

```nginx
location / {
    proxy_pass http://127.0.0.1:7272;
    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $remote_addr;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_buffering off;
    client_max_body_size 100m;
}
```

Sonarr, Radarr and Prowlarr in the same Docker network reach it by container name (`http://fusenet:7272`), with its API key, and need no proxy at all.

### Built-in HTTPS

For a server that is reached directly, `fusenet serve` can hold the certificate itself. Give it a PEM certificate chain (its own certificate first) and the private key (PKCS#8, SEC1 or PKCS#1), as a Let's Encrypt client writes them, under `[web]`:

```toml
[web]
tls_cert_file = "fullchain.pem"      # relative to this file, or an absolute path
tls_key_file = "privkey.pem"         # chmod 600; fusenet warns if other users can read it
```

Both or neither. The listener then answers HTTPS only (HTTP/1.1; a browser that offers h2 is answered in 1.1), the session cookie is `Secure`, and the first-run line names an `https://` address. A pair that cannot be used (a missing file, no certificate or key in it, a key that is another certificate's) stops the start with exit code 2 and a message that names the setting and the file. The files are read at start, so a renewed certificate takes a restart: `systemctl restart fusenet`, `docker restart fusenet`, or a `--deploy-hook` of your ACME client that does either. To listen on port 443 under systemd, add `AmbientCapabilities=CAP_NET_BIND_SERVICE` and `CapabilityBoundingSet=CAP_NET_BIND_SERVICE` in a drop-in and `listen = "0.0.0.0:443"`.

`fusenet auth` and `fusenet health` still reach the server by its loopback address. They trust the first certificate of `tls_cert_file`, whatever name it is for, and nothing else.

## Performance

On a Framework 13 laptop (AMD Ryzen AI 9 HX 370, NVMe, Ubuntu 26.04), fusenet finished each of four test posts faster than SABnzbd 4.5.4 and NZBGet 26.3, with less CPU time and less peak memory. Each figure is the median of 5 runs, with 20 connections:

| Post | fusenet | SABnzbd | NZBGet |
| --- | --- | --- | --- |
| 10 GB stored RAR | 3.0 s, 18 MB | 6.9 s, 272 MB | 12.7 s, 20 MB |
| The same with 5% of the articles missing | 17.9 s, 28 MB | 41.2 s, 845 MB | 40.8 s, 47 MB |
| 4 GB of text in compressed RAR5 | 6.6 s, 49 MB | 11.9 s, 650 MB | 13.2 s, 53 MB |
| 50 GB, ten files, no archive | 23.5 s, 21 MB | 26.0 s, 258 MB | 41.4 s, 26 MB |

These runs used loopback to `fusenet-testserver` on the same machine. Loopback has no latency, no loss and no provider limits, so the numbers compare the downloaders' own costs (decoding, verifying, repairing, unpacking, memory), not how they do on a real connection. [`docs/benchmarks.md`](docs/benchmarks.md) has the method, the ranges, the CPU times and the command that reproduces them.

## Crates

| Crate | What it is |
| --- | --- |
| [`fusenet`](crates/fusenet/README.md) | The engine: queue, download, verify, repair, unpack, resume. Applications depend on this crate |
| [`fusenet-cli`](crates/fusenet-cli/README.md) | The `fusenet` command |
| [`fusenet-server`](crates/fusenet-server/README.md) | `fusenet serve`: the SABnzbd and Prowlarr APIs, the queue, the indexer client, the web UI. Not published |
| [`fusenet-config`](crates/fusenet-config/README.md) | The settings file that `download` and `serve` share |
| [`fusenet-import`](crates/fusenet-import/README.md) | `fusenet import`: a SABnzbd `sabnzbd.ini` or a Prowlarr backup into the settings file. Not published |
| [`fusenet-newznab`](crates/fusenet-newznab/README.md) | Newznab requests, capabilities and feeds as values, with no IO |
| [`fusenet-tv`](crates/fusenet-tv/README.md) | Release names, TVmaze answers and the choice of a release for a watched series, with no IO |
| [`fusenet-nzb`](crates/fusenet-nzb/README.md) | NZB parser |
| [`fusenet-nntp`](crates/fusenet-nntp/README.md) | Async NNTP client |
| [`fusenet-yenc`](crates/fusenet-yenc/README.md) | yEnc decoder with SIMD kernels, and an encoder |
| [`fusenet-par2`](crates/fusenet-par2/README.md) | PAR2 verify, rename by hash and repair |
| [`fusenet-rar`](crates/fusenet-rar/README.md) | RAR4 and RAR5 reader and decompressor |
| [`fusenet-testserver`](crates/fusenet-testserver/README.md) | NNTP server, fake Newznab indexer and fake TVmaze with fault injection, for tests, benchmarks and journeys |

## Documentation

- [`CONTRIBUTING.md`](CONTRIBUTING.md): how to contribute.
- [`SECURITY.md`](SECURITY.md): how to report a vulnerability privately.
- [`AGENTS.md`](AGENTS.md): how to work in this repository (layout, rules, tests, commits).
- [`docs/benchmarks.md`](docs/benchmarks.md): benchmark method and results.
- [`docs/web-server/plan.md`](docs/web-server/plan.md): the plan for `fusenet serve`.
- [`docs/series/plan.md`](docs/series/plan.md): the plan for watched series.
- [`packaging/README.md`](packaging/README.md): the Docker image, the Compose file, the systemd unit, and the test that runs the image.
- [`fixtures/README.md`](fixtures/README.md): where every test fixture comes from.
- [`fuzz/README.md`](fuzz/README.md): the fuzz targets.

## License

fusenet is licensed under the [MIT license](LICENSE).

`fusenet-rar` also holds code derived from libarchive's RAR readers, which is under the BSD-2-Clause license ([`crates/fusenet-rar/LICENSE-libarchive`](crates/fusenet-rar/LICENSE-libarchive)). That crate's license is `MIT AND BSD-2-Clause`. A binary that includes it, such as `fusenet`, must reproduce that notice when you redistribute it.

[`THIRD-PARTY-NOTICES`](THIRD-PARTY-NOTICES) holds the license text of every crate the `fusenet` binary links, with that libarchive notice, configobj's license, and the licenses of htmx and its SSE extension, which the web UI serves. `scripts/third-party-notices.py` writes it from `cargo metadata`, and the Docker image carries it with `LICENSE` in `/usr/share/doc/fusenet/`.
