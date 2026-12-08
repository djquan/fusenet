# Serve: first run, keys and login

`fusenet serve [--config PATH] [--listen ADDR] [-v]` is the web server. With no config file it makes one (mode 600, in a directory of mode 700) with the three keys `api_key`, `nzb_key` and `feed_key` and the default categories `tv`, `movies` and `music`, prints a setup token on stdout and in `logs/fusenet.log`, and listens. Nothing but the keys and that token gets anyone past the door until a password is set. This is milestone M2 of `docs/web-server/plan.md`: the SABnzbd modes that are built are listed in [the other serve features](README.md), and the pages behind the login are in [serve-ui](./serve-ui.md).

## Sub-features

- `sa-first-run` the files a first run makes and their modes: the config (600), the data directory (700), `fusenet.db` (600), `logs/` (700) and `logs/fusenet.log` (600).
- `sa-token` the setup token is 32 hex characters, on its own line, once on stdout and once in the log file.
- `sa-keys` who is refused and in whose words. SABnzbd: no key is `403 API Key Required`, a wrong key or a key of too low a level is `403 API Key Incorrect`, both as `text/html;charset=utf-8`. The NZB key opens `addurl` and `addfile` as `apikey=` and nowhere else. `addlocalfile` is level 1 in 4.5.4 and the full key's here (it reads a path the caller chose), so the NZB key gets `403 API Key Incorrect` on it. The feed key opens no SABnzbd mode. The full key opens everything as `apikey=`, `X-Api-Key` or `Authorization: Bearer`. `mode=version` (4.5.0, with `fusenet_version` beside it) and `mode=auth` need no key, and `auth` answers `apikey`, `nzbkey` or `badkey`. A request to `/api` with parameters but no `mode` is SABnzbd's too, and a missing mode needs the full key: 403 `API Key Required` with no key, 403 `API Key Incorrect` with a wrong, NZB or feed key, and `{"status":false,"error":"not implemented"}` with the full key. `/api/v1` answers 401 with no body, and a Newznab feed answers 401 with `<error code="100" .../>`.
- `sa-sab` what a SABnzbd client reads from the running server, with the full key: `get_cats` lists `*`, `tv`, `movies` and `music`; `fullstatus` lists no news server before `/setup` and the one from the form after it (active), names the two folders and the same process before and after, and shows `apikey` to the full key only; `get_config` shows `api_key`, `nzb_key`, `download_dir`, `complete_dir` and the server with no clear password to the full key, and 403 to the NZB and feed keys; `/sabnzbd/api/` answers `version` where 4.5.4 404s.
- `sa-host` the `Host` allow-list: while no password is set, a foreign name such as `evil.example.com` gets 403 on every UI route and the page says to add it in Settings, Security, Names fusenet answers to; a name with no dot (`tower`) gets through; a request with a valid key, `mode=version`, `mode=auth` and `/ping` are never checked. Once a password is set, a foreign `Host` reaches `/login`.
- `sa-setup` every UI route redirects to `/setup`; `/setup` without the token or with a wrong one is 403 and changes nothing; with the token it takes a password, one news server and two folders. **Test** connects to the news server and saves nothing; in a browser it answers in place (htmx, so the token and passwords typed stay), and with no script it is the page again with a line that says to type the token and the passwords again. Saving writes the file, signs the user in (a `fusenet_session` cookie, `HttpOnly; SameSite=Strict; Path=/`), builds the engine with no restart (`/native/v1/status` says `engine.running` is true, the process is the same, the log shows one start), and `/setup` is gone.
- `sa-login` a wrong password is 401 with no cookie; the right one is 303 with a cookie; `/` with the cookie is the Queue page (200, its navigation, the page's CSP and no inline style); the page carries the visitor's CSRF token (64 hex characters); a logout with no token, or from another site, is 403 and the session lives on; with the token it takes the cookie away and the session is dead.
- `sa-next` a page asked for with no session goes to `/login?next=<path>`, without the query (a key may ride in it), and the login goes to that page after the right password; a `next` that names another site, a command or an address that is no page goes to the Queue. The login says "Your login ended." only to a browser that sent a session cookie, and a wrong password names `fusenet auth set-password`. A logout goes to `/login?bye=1`. `/settings` goes to `/settings/servers`, `/queue/` to `/queue` (308), and an address that is no page is a styled 404 for a browser and a plain one for an app.
- `sa-everywhere` `POST /logout/everywhere` with the token ends the session that asked and every other one, and clears the cookie; the password still logs in.
- `sa-expiry` a session idle 29 days is still good; one idle 31 days is sent to the login, and its row is removed from the database.
- `sa-single-instance` a second `fusenet serve` on the data directory exits 2 and names the holder's pid.
- `sa-auth-cli` `fusenet auth set-password` (the password on stdin) and `fusenet auth rotate-key [api|nzb|feed]` change the file and then ask the running server to reload (`POST /native/v1/reload` with the full key). The old password and the old key stop working at once, and every session ends.
- `sa-signals` SIGHUP reads the config file again, and SIGTERM stops the server, which logs `stopped`.
- `sa-no-secret` the log, stdout and stderr hold no key and no password.

## How to get to it (user POV)

- `fusenet serve`, then open the URL on the first line it prints and paste the token below it. Or `fusenet auth set-password < file` first, from a shell.

## Driving it with scripts/serve-auth.sh

Preconditions: `.claude/skills/verify/scripts/launch.sh --serve`, then `scripts/doctor.sh` is all `ok`.

- **`serve-auth.sh`.** Does every sub-feature above in order against the server `--serve` started, with curl, and ends by stopping it. Evidence: `$RUN/evidence/serve-auth-*/` (each curl's command, headers and body, and exit code), `$RUN/web.out`, `$RUN/web.err` and `$RUN/web/` (the data directory, with `logs/fusenet.log`).

## Gotchas

- The journey sends no `Origin` header, which a browser always does. The server accepts a state-changing request with neither `Origin` nor `Referer` (it is not a browser's cross-site post), and refuses one whose `Origin` or `Referer` names another host: `crates/fusenet-cli/tests/serve_auth.rs` drives that. A visitor's post also needs the token the page carries, which the journey reads from the page with `sed`.
- The expiry step moves a session's `last_seen` back in the server's database with Python's `sqlite3`, as a clock cannot be moved from here.
- `local_bypass`, `external` and trusted proxies need a peer address other than `127.0.0.1`, so they are driven by `crates/fusenet-cli/tests/serve_auth.rs`, which binds other loopback addresses.
- The journey runs the server at the default log level, which logs no request line. `crates/fusenet-cli/tests/serve_secrets.rs` runs it at `-vv` and searches the debug log of every request.
- A launch picks a random free port from 20000 to 20400. A machine that listens on all of them would fail the launch.
