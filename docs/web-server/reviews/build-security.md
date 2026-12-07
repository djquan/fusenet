# Review: builder and attacker lens on `docs/web-server/plan.md`

Plan reviewed: branch `web-plan` at `77543b0` (`git show web-plan:docs/web-server/plan.md`; line numbers below are that file's). Engine code is the same branch (equal to `main` `b4dd295`). Upstream source read: SABnzbd 4.5.4 as installed from the distribution package, reqwest 0.13.5, hyper-util 0.1.21, axum 0.8.9 and quick-xml 0.42.0 from the local cargo registry, and Sonarr `develop` `CleanseLogMessage.cs`. Nothing was built or run.

Two halves. Part A covers the builder who gets only the plan and the repo. Part B covers an attacker on the LAN, or a malicious indexer, NZB or web page. Each finding has a severity, the plan section, the evidence and the exact change to make. The last section lists what I checked and found sound.

Severity counts: 3 BLOCKER, 21 MAJOR, 15 MINOR.

---

## Part B first: the security findings that block shipping

### B1. BLOCKER: on first run, any web page a LAN user opens can take over fusenet through DNS rebinding

- **Section.** HP8, lines 875 to 877; Security model, line 1204; config, line 450 (`allowed_hosts = []`); Q38.
- **Evidence.** These are the plan's defaults: listen on `0.0.0.0`, no UI password, and "the UI and the full key work only from loopback and private addresses". `allowed_hosts` is empty by default, and the plan never says what an empty list means. The security table says `allowed_hosts` is checked "for unauthenticated local access", but an empty list checks nothing. The `Origin`/`Referer` CSRF rule (line 1203) does not help: after a rebind, `Origin` equals `Host`, and both are the attacker's domain. SABnzbd blocks this case on purpose. Its `check_hostname()` (`interface.py:227-262`, comment "Similar to CVE-2019-5702") runs whenever no login is set, the API included. It accepts only IP literals, `localhost`, `*.local` and `host_whitelist`, and that whitelist defaults to `socket.gethostname()` (`cfg.py:817-818`). The plan drops this rule (line 875, Q17) and adds nothing for the passwordless state. The fixture `err_hostname_check` is listed as a deliberate deviation (line 1243).
- **Walkthrough.** A LAN user's browser opens `evil.example`, which rebinds to `192.168.1.10:7272`. The page fetches `/settings/...` with `Host: evil.example`. The peer is a private address and no password is set, so the request is "local". The page reads the full API key from Settings > Security, sets a UI password through the first-run flow, and the operator is locked out.
- **Change.** Add to HP8 and the security table: "Whenever a request is authorized by address rather than by a credential (no password, or `auth = local_bypass`), the `Host` header must be an IP literal, `localhost`, a name ending in `.local`, the machine's hostname, the `public_url` host, or a name in `allowed_hosts`. An empty `allowed_hosts` means this default set, never 'no check'." Add the e2e test "foreign `Host` with no password set gets 403 on `/`, `/native/v1` and `/settings/*`". Drop the `err_hostname_check` deviation for the passwordless state.

### B2. BLOCKER: behind a reverse proxy on the same host, the whole internet counts as "local"

- **Section.** HP8, line 877 (the passwordless local rule); Base URL table, line 547; Security model, lines 1205 and 1212 ("TLS: terminate at a reverse proxy by default").
- **Evidence.** The plan uses forwarded headers only from `trusted_proxies`. It never says what happens when an untrusted peer sends them. The default deployment the plan recommends is Caddy or nginx on the same host. That proxy connects from `127.0.0.1`, and `trusted_proxies` is not set yet. The peer is loopback, so every internet request is "local", and the passwordless UI is open to the internet. SABnzbd handles this case. When the peer looks local, it can deny access based on the `X-Forwarded-For` list (`interface.py:212-220`). The same thing happens with rootless Docker and Podman port forwarding, which hide the source address (inferred).
- **Change.** Add to HP8: "A request that carries `X-Forwarded-For`, `Forwarded` or `X-Real-IP` from a peer not in `trusted_proxies` is never local. From a trusted peer, the client address is the rightmost `X-Forwarded-For` entry that is not itself a trusted proxy." Narrow the passwordless rule (Q38) to loopback only, plus a one-time setup token. fusenet prints the token to the log and stdout on first start, and the first-run page asks for it before it sets a password. That fixes this finding and the first-run race in B10. Change the example `trusted_proxies = ["172.16.0.0/12"]` (line 449). It trusts every Docker network on the host. Use the single proxy address instead.

### B3. BLOCKER: the SSRF client as specified misses IP literals and environment proxies

- **Section.** HP12 rule table, lines 925 to 931; Proof, line 937.
- **Evidence (read).**
  1. hyper-util `HttpConnector::call_async` (`hyper-util-0.1.21/src/client/legacy/connect/http.rs:557-560`) skips the resolver when the host is already an IP. reqwest's `dns_resolver` hook therefore never sees `http://169.254.169.254/`, `http://[::1]/` or `http://2130706433/` (the url crate normalizes that one to `127.0.0.1`). The plan's single control, "resolve, check every address, then connect (reqwest's `dns_resolver` hook)", lets all of these through.
  2. reqwest sets `auto_sys_proxy: true` by default (`reqwest-0.13.5/src/async_impl/client.rs:310, 417-418`), and the plan enables the `socks` feature. With `HTTP_PROXY`, `HTTPS_PROXY` or `ALL_PROXY` in the environment (common in Docker and corporate setups), the proxy resolves the name and the resolver hook never runs.
  3. On redirects, reqwest sends `Referer` set to the previous URL with its query string kept (`redirect.rs:294-304`). An indexer URL `...?apikey=INDEXER_KEY` that redirects to a CDN or another host therefore sends the indexer key to that host.
  4. On a cross-host redirect, reqwest strips only `Authorization`, `Cookie`, `Proxy-Authorization` and `WWW-Authenticate` (`redirect.rs:239-251`). App calls send `X-Api-Key`, and that header follows a redirect to any host.
- **Change.** Replace the HP12 table with these rules:
  - Build the client with `.no_proxy()` and `.referer(false)`.
  - Check the URL's host with the same address classifier before every request and every redirect hop, whether it is an IP literal or a name.
  - The resolver hook stays for names.
  - App (`[[app]]`) calls use `redirect::Policy::none()`.

  Add tests: an IP-literal `addurl` to `127.0.0.1` and `[::ffff:127.0.0.1]` with the NZB key is refused. A process started with `HTTP_PROXY` set still refuses a private target. A redirect request carries no `Referer`.

### B4. MAJOR: the address classes are incomplete

- **Section.** HP12, lines 927 and 928.
- **Evidence.** The plan names link-local, multicast, unspecified, loopback, RFC 1918 and ULA. It omits these:
  - `0.0.0.0/8`. On Linux, connecting to `0.0.0.1` or `0.0.0.0` reaches the host itself.
  - `100.64.0.0/10`, CGNAT. This is Tailscale's tailnet range, and operators commonly run Tailscale. With the NZB key, `addurl` could reach every tailnet host.
  - `198.18.0.0/15`, `192.0.0.0/24`, `240.0.0.0/4` and `255.255.255.255`.
  - IPv4-mapped (`::ffff:0:0/96`) and IPv4-compatible IPv6, NAT64 `64:ff9b::/96`, 6to4 `2002::/16` (embeds v4), Teredo `2001::/32`, and the deprecated site-local `fec0::/10`.

  Rust's `is_global` is unstable, so these classes need a hand-written table.
- **Change.** Put the full table in HP12. Convert embedded IPv4 addresses (mapped, compatible, NAT64, 6to4) before the check. Treat CGNAT as private. Add a unit test per row.

### B5. MAJOR: a malicious indexer can make fusenet send GET requests into the LAN

- **Section.** HP7, line 832; HP12, lines 928 and 935 ("Full-key callers keep loopback and LAN access").
- **Evidence.** `release.upstream_url` comes straight from the indexer's RSS `link` or `enclosure`. The download proxy and in-process grabs fetch it with "full-key authority", where private addresses are allowed. The full-key exemption exists because a person configured a LAN indexer. But a hostile public indexer chooses this URL, for example `http://192.168.1.1/cgi-bin/reboot` or a Home Assistant webhook. The fetch is triggered by Sonarr's grab or by any holder of a token (B13). The fake indexer already plans "a redirect to a link-local address" (line 1248), but nothing covers a first-hop private URL in an item.
- **Change.** Add a rule to HP12: "A URL that came from an indexer response (item links, enclosures, redirects of a grab) may reach a private address only if the indexer's configured `url` host is itself private." Add a fake-indexer fault, "item link points at `127.0.0.1:<listener>`", and assert that the listener receives no request.

### B6. MAJOR: the UI has no XSS rules, and indexer and NZB strings reach it

- **Section.** HP18 (line 1016, "about 100 lines of hand-written script"); Search page; Security model (no row).
- **Evidence.** Attacker-controlled strings reach the UI in several ways:
  - release `title` and `info_url`/`comments` from any indexer;
  - NZB names, `<meta>` values and file names;
  - stage-log text, which includes archive member names;
  - `addurl` URLs;
  - indexer error `description` text (line 842 "Newznab error from upstream" is shown on the Indexers page).

  askama escapes `.html` templates by default, but the plan sets no rule for the SSE JSON-delta script or for attribute contexts. An `info_url` of `javascript:...` rendered as a link runs script in fusenet's origin when clicked. A session-holding script can read the API key from Settings. The plan also sends no `Content-Security-Policy` and no `X-Frame-Options`. SABnzbd sends `X-Frame-Options: SameOrigin` (`interface.py:152-153`).
- **Change.** Add a security-table row "XSS from indexer, NZB and archive strings":
  - Use askama escaping only; no `|safe` on external data.
  - The delta script writes `textContent` only, never `innerHTML`.
  - Render links only for `http`/`https` URLs.
  - Send `Content-Security-Policy: default-src 'self'; script-src 'self'; frame-ancestors 'self'` on every UI page, with htmx configured for no `eval`. Also send `X-Content-Type-Options: nosniff`.

  Test: the fake indexer serves `<title><img src=x onerror=...></title>` and `<comments>javascript:...</comments>`. The Search page HTML contains them escaped and with no `href` (a `serve-ui` step).

### B7. MAJOR: the server reads unauthenticated request bodies of up to 100 MiB before it checks the key

- **Section.** URL dispatch, lines 527 to 536 (routing reads "query + urlencoded body + multipart fields"); HP16 (line 995).
- **Evidence.** The route and the `apikey` can both sit in the body, so the handler must read the whole multipart body before it knows whether the caller is authenticated. axum's default body limit is 2 MiB (`axum-core-0.5.6/src/ext_traits/request.rs:319`), and the plan must raise it to 100 MiB for uploads. Any LAN host can then stream many concurrent 100 MiB uploads with no key. The parse semaphore in HP16 only applies after the read.
- **Change.** Add to the dispatch rule:
  - Authenticate from the query and headers first. Sonarr, Radarr and the other arr apps send `apikey` in the query (fixture `addfile_*.request.txt`).
  - Read a urlencoded body only up to 64 KiB.
  - Read multipart fields in order. Before a valid key has been seen, cap each non-file field at 64 KiB and reject any file part.
  - Allow at most N (say 4) unauthenticated bodies in flight.
  - Raise the 100 MiB limit only after the key is checked.

  Add an e2e test: a 50 MiB multipart body with no key gets 403 after reading at most 64 KiB.

### B8. MAJOR: other unauthenticated denial of service: login hashing, slow connections, failure logging

- **Section.** Security model, line 1202 ("fixed delay"); Process model rules (line 184); HP8.
- **Evidence.**
  1. Each `POST /login` runs 600,000 PBKDF2 iterations. The plan's handler rule lists blocking IO and rayon work but not CPU-heavy hashing. On a 4-worker runtime (line 183), four concurrent logins stall every API handler, including Sonarr's polls. A "fixed delay" does not limit concurrency.
  2. `axum::serve` builds `hyper_util::server::conn::auto::Builder::new(TokioExecutor::new())` with no timer (`axum-0.8.9/src/serve/mod.rs:391`), so hyper has no header-read timeout. The plan adds no connection cap, and tower-http is "Not added". A Slowloris attack holds open connections until the process runs out of file descriptors. The engine's NNTP sockets and output files then fail with EMFILE, so a LAN attacker breaks downloads.
  3. If each auth failure writes a `warning` row, as SABnzbd logs each refused connection, an unauthenticated flood loads the single SQLite writer that every queue transition goes through (line 185).
- **Change.**
  - Login: hash in `spawn_blocking` behind a semaphore of 1. Limit failures per source address and globally (for example 5 per minute per address, 30 globally). Above the limit, refuse before hashing.
  - Connections: run the server with a hand-built accept loop: `hyper_util` with `TokioTimer`, `header_read_timeout` 10 s, a connection cap of 256 and an idle timeout. Raise `RLIMIT_NOFILE` at start. Note that `hyper-util` becomes a direct dependency, which needs sign-off.
  - Failure warnings: coalesce them in memory, one row per source per minute.
  - Add each to the security table with an e2e test (1,000 idle sockets; a Sonarr-shaped poll still answers under the p99 budget).

### B9. MAJOR: indexer keys end up in SQLite, backups and logs despite `_env`/`_file`

- **Section.** Data model, line 368 (`upstream_url TEXT NOT NULL -- holds the indexer key`); line 650 (`VACUUM INTO` backup); HP12 redaction, line 931; `Source::Url`, line 262.
- **Evidence.**
  - `release.upstream_url` stores every indexer's key in plain text in `fusenet.db`. That defeats `api_key_env`/`_file` for indexers.
  - `VACUUM INTO` creates its target with SQLite's default mode, 0644 before umask (inferred from the SQLite unix VFS default, `SQLITE_DEFAULT_FILE_PERMISSIONS`). It does not copy the 0600 of `fusenet.db`, so the backup is world-readable on a typical 022 umask. It holds indexer keys, `link_secret` and archive passwords.
  - Redaction only matches `apikey=` and `X-Api-Key`, and only on outbound requests. Indexers also put the key elsewhere. Sonarr's own log cleanser has a rule for `getnzb ... r=` and for `/fetch/<32>/<32>` path keys (Sonarr `CleanseLogMessage.cs`, rules 6 and 7), so name-based redaction misses real indexer link shapes.
  - Inbound requests also carry secrets: `apikey`, `password=` on `addfile` (fixture `addfile_password.request.txt`), `link=` tokens, and `set_config` `value` for password keywords. The plan says nothing about redacting inbound logs.
  - The Grabbing slot shows `Trying to fetch NZB from <url>` (line 746) with third-party keys in it, for example Prowlarr's `apikey` in its own download links.
- **Change.**
  - Store `upstream_url` with the configured indexer key replaced by a placeholder, and substitute it back at fetch time. Do the same for `source_name` of URL adds: blank out the values of the key-bearing parameters listed below.
  - Redact by value, not only by name. The tracing layer replaces every configured secret value (server, indexer and app keys, the API and NZB keys, link tokens) with `***`. On top of that, apply name rules for `apikey`, `api`, `r`, `token`, `password`, `link` and `nzbkey`.
  - Redact inbound request logs with the same rules.
  - Before `VACUUM INTO`, create the target empty with mode 0600. SQLite accepts an existing empty file. Give `nzb/`, `logs/` and backups 0600 files in 0700 directories.
  - Test: run the e2e suite and grep every log, the DB file and the backup file for each configured key value.

### B10. MAJOR: auth modes `local_bypass` and `external`, the first-run password, and session rules are left undefined

- **Section.** Config, line 448 (`auth = "required" | local_bypass | external`); HP8; product step 1.
- **Evidence.**
  - `local_bypass` and `external` appear only in the config example. The plan never says what `local_bypass` covers (UI only, or the API without a key) or which header `external` trusts and from whom.
  - The research specified these (web-stack A5, lines 189 to 191): 30-day idle expiry, "log out everywhere", and an auth header from a trusted proxy. The plan dropped them, and the `session` table has no expiry rule.
  - With the default `trusted_proxies` of `172.16.0.0/12`, any container on the Docker host could send the `external` header.
  - First-run race: whichever LAN host reaches the first-run page first sets the password.
- **Change.** Add an "Auth modes" table to HP8:
  - `local_bypass` covers UI routes only. It never covers the SABnzbd, Prowlarr or Newznab APIs, and it is subject to B1 and B2.
  - `external` trusts a named header (`[web] auth_header = "Remote-User"`) only from `trusted_proxies`, and refuses to start if `trusted_proxies` is empty.
  - Sessions: 30-day idle expiry, absolute expiry 90 days. A password change or `auth rotate-key` deletes all sessions.
  - First-run password: loopback or the setup token from B2.

### B11. MAJOR: the config writer has to write a file full of secrets atomically, and the plan leaves out mode, symlinks, bind mounts, durability and who may write

- **Section.** Config rules, lines 498 to 501; HP15; `fusenet-config` row.
- **Evidence.**
  - A tmp-file-plus-rename writer creates `config.toml.tmp` with umask permissions (0644). After the rename, the 0600 secrets file (`password_hash`, `nzb_key`, inline server passwords) is world-readable. The existing CLI only warns about this (`crates/fusenet-cli/src/config.rs:140-141, 288-290`).
  - `rename` replaces a symlinked `config.toml` (dotfiles, NixOS, configs mounted from elsewhere) with a regular file.
  - In a single-file Docker bind mount, `rename` onto the mount point fails with `EBUSY`.
  - The plan does not fsync the directory after the rename, so the rename itself may not survive a crash.
  - The mtime check cannot see a change inside one mtime tick, and editors that preserve mtime defeat it.
  - Line 498 says "the server is the only writer while it runs", yet M2 ships `fusenet auth set-password` and `fusenet auth rotate-key`, which write the same file from another process. The plan never says whether the server notices.
  - Inside the server, UI edits, app sync, key generation and `set_config` can write at the same time, and two writers of the fixed `.tmp` name would clobber each other.
  - Line 501 generates keys "written to the file", but `api_key_file = /run/secrets/...` (line 444) is read-only, so first run cannot complete.
- **Change.** Add a "Config writer" subsection:
  - One writer task serializes every edit.
  - Resolve symlinks and write beside the real file.
  - Create the temp file with `O_CREAT|O_EXCL|O_NOFOLLOW`, mode 0600 (or the original's mode masked with 0600), and the original's owner. Fsync it, rename it, then fsync the directory.
  - Detect changes by (inode, size, mtime_ns, SHA-256), and re-check just before the rename.
  - If the directory is not writable, or the target is a mount point, refuse with a message. Never fall back to a non-atomic in-place write.
  - The CLI `auth` subcommands send the running server a reload (SIGHUP, or `/native/v1/reload` with the full key) after writing, and refuse while the file has unsaved server edits.
  - Keys generated on first run go to `<data_dir>/secrets.toml` (0600) when the configured source is read-only.
  - A UI edit of a field whose secret comes from `_env` or `_file` is refused with an explanation, rather than written inline.

  Add unit tests for each case, plus an e2e test that a symlinked config survives an edit.

### B12. MAJOR: post-processing scripts are half in, half out, with no security contract

- **Section.** Domain `JobRow.script` (line 253); schema `script`, `post_step running`, `script_line`; lifecycle `Running`; `[downloads] scripts_dir`, `[[category]] script`; HP2 ("a script that started is not rerun"); M8 delivers `change_script` and `get_scripts` (line 1035); M4 and Q24 defer scripts.
- **Evidence.** A builder cannot tell whether to implement scripts, and M8 builds API surface for a feature no milestone builds. The security points are absent:
  - `script=` is a client-supplied file name (`addfile`, `change_script`, fixture `change_script`). `../../bin/sh` traverses out of `scripts_dir`.
  - `tokio::process::Command` inherits the parent environment by default, and the plan's secret scheme puts `NEWS_PASSWORD` and `*_KEY` in that environment (`password_env`, line 435).
  - NZB-derived values (name, category from `<meta type="category">`, HP13 line 946) would become arguments.
  - If `scripts_dir` or a category's `script` can be set through `set_config` (Tier 2 "a few `misc` keys", line 1035), the API key becomes code execution.
- **Change.** Pick one:
  - (a) Remove `script` and `Running` from v1. `get_scripts` returns `["None"]`, and `change_script` accepts only `None`.
  - (b) Add a scripts milestone with this contract: a script is a plain file name found in a fresh listing of `scripts_dir`; run with `execve`, no shell; arguments as argv; environment cleared, then a documented allowlist; a timeout; output capped. `scripts_dir` and category `script` can be set only in `config.toml`, never through the API.

  Either way, list the `set_config` keywords the API may write. None of them may be a path (`complete_dir`, `work_dir`, category `dir`, `scripts_dir`, `local_roots`, `addurl_allowed_hosts`) or an auth setting.

### B13. MAJOR: the download-token design: Q31's reasoning is wrong, and a leaked log is a 30-day pass to the operator's indexer accounts

- **Section.** HP7, lines 830 to 834; Q31 (line 1443); Data model (`meta.link_secret`).
- **Evidence.**
  - Q31 rejects putting a key in links because it "puts the full key in every app's database". But Connect-app already stores fusenet's full key in every app, as the Newznab indexer `apiKey` (line 142) and as the download client key. So putting a key in the link adds no new exposure.
  - Without a key, the token alone is the capability. Sonarr's log cleanser does not redact a `link=` parameter (it covers `apikey`, `token`, `r` and others, Sonarr `CleanseLogMessage.cs`, read 2026-12-04). Users routinely paste Sonarr debug logs in public.
  - Anyone holding such a link can make fusenet fetch that NZB with the operator's paid indexer key for 30 days. Each fetch uses up grab quota, and the plan says exceeding quota gets accounts banned (line 915). There is no cache, so every replay hits upstream ("No NZB byte cache is needed", line 834).
  - The MAC does not cover the path's `{indexer_id}`.
  - `link_secret` sits in the DB with the backup problem from B9.
- **Change.**
  - Links carry `apikey=<key>&link=<token>`, as Prowlarr's do. Sonarr cleanses `apikey`. Make the key a new feed key, scoped to Newznab feeds and downloads only, so a leaked link does not grant SABnzbd control.
  - Include `indexer_id` in the MAC input.
  - Cache each proxied NZB in the content-addressed `nzb/` store, and serve repeat downloads of a release within 24 h from disk without contacting upstream.
  - A bad MAC writes nothing to the DB.
  - Build `Content-Disposition` from the stored `release.title` (sanitized, RFC 6266 `filename*`), never from the unsigned `file=` parameter.
  - Restate Q31 with the corrected reasoning.

### B14. MAJOR: `get_config` and other secret-bearing responses have no test that proves masking

- **Section.** Config rules, line 500; Security model, line 1200; HP3 conformance method (lines 1242 to 1244, "values are ignored").
- **Evidence.**
  - The conformance comparator compares key sets and JSON types only. Every fixture has an empty server `password` (`get_config_servers.body`, `get_config_full.body`), so a fusenet that echoes a real server password passes.
  - `get_config_full` carries `misc.password`, the UI password. In fusenet that maps to `password_hash`, and the plan never says the hash is withheld.
  - The plan lists no mode set for `prowlarr_api_key`, indexer keys in `/api/v1/indexer`, or app keys.
  - `config&name=set_apikey` (fixture `config_set_apikey_rotates`) rotates the key with a GET. Its tier is not stated.
- **Change.** Add a "secret fields" table: field, which credential may read it, and what is returned.
  - `api_key` and `nzb_key` go to the full key only (Mylar needs `api_key`, fixture `get_config_misc_apikey`).
  - Server passwords, indexer and app keys, `password_hash` and `link_secret` are returned only as `**********`.

  Add a value-level contract test: set every secret to a known value, call every endpoint, and grep the responses. Put `set_apikey` in Tier 3, answering `not implemented`, or in Tier 2 with app re-sync.

### B15. MINOR: path handling details

- **Section.** HP4 folder name (line 789); HP12 `addlocalfile` (line 933); category `dir` (line 465).
- **Evidence.**
  - SABnzbd keeps `{{s3cret}}` in the job name when `password=` is also given (fixture `queue_password_jobs`: `Pw.Release {{s3cret}}`). Because history `name` must equal the folder, the archive password would land in the folder name on disk and in Sonarr's database. The engine strips `{{pw}}` only from the NZB file's stem, not from a given name (`crates/fusenet/src/names.rs:102-112`, test at line 249).
  - Category `dir` can be written through `set_config` (Tier 2) with `..` or an absolute path.
  - `addlocalfile` canonicalize-then-open has a symlink race, and its errors can tell a caller holding only the NZB key whether a file exists.
- **Change.**
  - Strip every password form before the server chooses the folder and the history `name`. This is a deliberate deviation; list it in `sab-deviations.toml`.
  - Category `dir` from the API must be one or more `Normal` components, with no `..` and no absolute path. Absolute paths are allowed only in `config.toml`.
  - `addlocalfile` requires the full key, opens with `O_NOFOLLOW` and checks the opened fd's real path (`/proc/self/fd`) against `local_roots`. It returns one uniform error.

### B16. MINOR: clickjacking, the `file=` header and `/metrics` details

`X-Frame-Options` is folded into B6. Feed-link `Host` poisoning: the 5-minute shared cache (line 910) must cache upstream items, not rewritten responses. Otherwise one full-key request with a forged `Host` writes links into every app's feed for 5 minutes. Change: state in HP11 "cache parsed upstream items; rewrite links per request".

### B17. MINOR: XML hardening is stated for `fusenet-nzb` but not for the new Newznab reader

`fusenet-nzb` refuses entities other than the five predefined ones and ignores DOCTYPE (`crates/fusenet-nzb/src/parse.rs:170, 262-263`), which is sound. `fusenet-newznab` is new code, and research A6 says indexers send HTML entities. A builder who "helps" by resolving DOCTYPE-declared entities reintroduces billion-laughs expansion. Change: add to the Reader bullet (line 678): "Resolve predefined, numeric and a fixed HTML named-entity table. Never resolve DTD-declared entities. Ignore DOCTYPE." Add a test with a billion-laughs caps document that parses with bounded memory.

---

## Part A: the builder's guesses

### A1. MAJOR (operator rule): the build proceeds on dependency defaults that need sign-off

- **Section.** Line 9 ("The build proceeds on the defaults"); Q3 default "Yes, all"; M0 entry (line 1288); D8.
- **Evidence.** The operator's rule is that every new dependency needs sign-off (brief). The plan both requires sign-off at M0 entry and tells the builder to proceed on Q3's "yes". Dependencies the plan relies on without listing them:
  - `base64`, for the token in HP7. It is in the lock only as a transitive dependency.
  - Date formatting and parsing (RFC 822 `pubDate`, local-time `month_size`/`week_size`). The research said "by hand or jiff/time".
  - `hyper-util` direct, if B8 is adopted.
  - Preact and its Node toolchain, if S6 picks it.
  - `ipnet`, mentioned in research A5.
- **Change.** State that M0 is a hard stop on Q3 for the four network/storage crates. S1 (engine only) and S3/S2 without new crates may run first. Add the missing rows to the sign-off table, or state "hand-written" for each (base64url: about 30 lines; RFC 822: hand-written formatter; CIDR: hand-written).

### A2. MAJOR: the schema cannot store a failed URL grab

- **Section.** Schema line 354, `CHECK ((phase = 'grabbing') = (content IS NULL))`; lifecycle line 290, `Grabbing --> Failed`; `Outcome::Failed { storage: PathBuf }` (line 274).
- **Evidence.** A finished row whose fetch failed has `phase = 'finished'` and `content IS NULL`, so the CHECK evaluates `0 = 1` and the UPDATE fails. SABnzbd records this case as a history entry (fixture `addurl_unreachable` returns an id). The domain type also requires a `storage` path that a failed fetch does not have. The builder hits this in M3's Tier 1 `addurl`.
- **Change.** Use `CHECK (phase <> 'grabbing' OR content IS NULL)` and `CHECK (phase NOT IN ('waiting','active') OR content IS NOT NULL)`, and change `Outcome::Failed.storage` to `Option<PathBuf>`. Add an M3 acceptance item: an unreachable `addurl` ends in history `Failed` with an empty `storage`.

### A3. MAJOR: `addurl` is built in M3, but the SSRF client arrives in M5

- **Section.** M3 deliverables ("`addurl` with retries and the Grabbing slot"); M5 deliverables ("`outbound.rs` with the SSRF policy"); HP12 ("every outbound request goes through one reqwest client").
- **Evidence.** The builder either writes an unguarded client in M3 (unsafe for two milestones, and a rewrite later) or pulls M5 work forward without being told to.
- **Change.** Move `outbound.rs` and its SSRF tests to M3, or move `addurl` to M5. The first is better: `addurl` is Tier 1, and Prowlarr and NZBHydra2 depend on it.

### A4. MAJOR: the toml_edit writer is needed in M2 but delivered in M7

- **Section.** M2 (key generation "written to the file", `auth set-password`, `auth rotate-key`); M8 (Tier 2 `set_config`/`del_config` for categories); M7 ("settings edits through toml_edit with live apply"). The graph has M8 depending on M4 and M6, not M7.
- **Evidence.** Three milestones need the writer before, or independently of, the milestone that delivers it.
- **Change.** Deliver the config writer (with B11's rules) in M2. M7 adds only the UI forms.

### A5. MAJOR: restart reconciliation reads `OutputExists` as success, which disagrees with the engine and is unsafe

- **Section.** HP2 crash table, line 731 ("Resubmit returns `OutputExists`. Record `Completed` with that folder"); restart sequence, lines 662 and 663.
- **Evidence.** In the engine, `prepare` first checks `WorkDir::finished`. A job that already published comes back `Ok` with `finished_earlier` and the marker is cleared (`crates/fusenet/src/engine.rs:477-484`). `refuse_occupied` runs only after that, and only when the job was not mid-publish (line 488-489). So `OutputExists` means one of two things. Either the target holds something else (a foreign folder, or a second crash after the marker was cleared), or the server's folder name differs from what the engine actually used. Recording `Completed` for a foreign folder makes Sonarr import the wrong files. The plan also never says what the dispatcher does on `OutputExists` at first submit.
- **Change.**
  - Record `Completed` only from `Ok(report)`, `finished_earlier` included. `OutputExists` makes the job `Failed` with the message "output folder occupied: <path>".
  - Close the double-crash window with a small engine change: keep the finished marker until the server calls `discard`/`acknowledge`. Add that to Phase 1.
  - At first submit, re-choose the folder on `OutputExists`. The folder was not yet in use, so this keeps the "chosen once" invariant in spirit.

### A6. MAJOR: the folder name must come from the engine's own function, or the history `name` can differ from the folder on disk

- **Section.** HP4, line 789 ("made safe as one path component ... add `.1`, `.2`").
- **Evidence.** The engine applies `directory_name` again to whatever name it is given. It replaces control characters, `/` and `\`, trims, and cuts to 239 bytes (`names.rs:71-95`). If the server's own sanitizer differs, or a `.1` suffix pushes a long name past 239 bytes and the engine cuts it off, then the published folder differs from `JobRow.folder`. History `name` is then not an ancestor of `storage`, so the arr import fails, or two jobs collide.
- **Change.** Export `fusenet::folder_name(text) -> Option<String>` (the existing `directory_name`). The server uses it, and adds the numeric suffix inside the length limit. Add a unit test with a 300-byte name plus collisions.

### A7. MAJOR: the thinnest vertical slice arrives late; Sonarr cannot use fusenet until M4

- **Section.** Milestones graph; M3 "Deferred: categories beyond `*`".
- **Evidence.** Sonarr sends `cat=tv` and filters `queue` and `history` by `category=tv` (line 575). Its client test requires the category to exist with a non-null `dir` (line 1042). With only `*`, an unknown `cat` maps to `*` (HP13), and Sonarr never sees its own job. M3's acceptance still claims "the arr ... contract tests". The operator's first milestone they can use themselves is therefore M4, behind M0 (six spikes, including a two-framework UI bake-off) and M1 (`suspend`). The thin slice (FIFO queue, `addfile`, queue/history, categories) needs neither `suspend` nor S5 or S6. Per-job pause can keep the engine slot until M1 lands.
- **Change.** Reorder to M0 (S1 to S4) → M2 → M3' → M1 → M4.
  - M3' is the thin slice: config, store, `addfile`, `addurl`, FIFO dispatcher, `[[category]]` with `name`/`dir` only, `queue`/`history`/`get_cats`/`get_config`.
  - Acceptance for M3': a recorded run of the operator's own Sonarr (or the Sonarr contract test) adding an NZB over the SABnzbd API and importing it.
  - Move S6 to M7 entry and fold S5 into M2 acceptance.

### A8. MAJOR: scope promised but in no milestone, or built but unscheduled

- **Evidence.**
  - Scripts: see B12.
  - Watched folder (`dirscan`): research B1 rates it "v1 watched folder" (line 262 of web-stack). The plan has it in neither goals nor non-goals.
  - Output file permissions (`permissions`/umask, a SABnzbd `misc` key in `get_config_full.body`). Research A7 says Unraid needs `UMASK` "via a config key". The plan has no such key. In Docker, Sonarr usually runs as a different user, and import fails on 0600/0700 output. This is the most common arr support issue (inferred).
  - Schedules and notifications are listed only in "Later". G1 says "SABnzbd-class", and the operator said "the features you would expect (categories and so on)".
- **Change.** Add `[downloads] permissions = "0775"` (applied at publish) to M4. Add watched folder to M4 or to Non-goals with a reason. Add a goals-table line that names what "SABnzbd-class" excludes in v1.

### A9. MAJOR: "full API compatibility with both" is narrowed to tiers without asking the operator

- **Section.** G4, G5, D2; the brief's operator words: "Full API support compatible with BOTH".
- **Evidence.** SABnzbd Tier 3 and `output=xml` answer `not implemented`, and Prowlarr Tier 3 returns 404. That may be the right call, but the plan never asks the operator to confirm that "full" means "every surveyed client works unchanged" rather than "every endpoint".
- **Change.** Add Q0: "Does 'full compatibility' mean every surveyed client works unchanged (this plan), or every documented endpoint? Default: clients." Put it first in Open questions.

### A10. MAJOR: M0 spike criteria that cannot be measured or that block on the operator

- **S4 fail path.** "Ask the operator". The operator is away. Change: "use `synchronous=NORMAL` with WAL, accept losing the last transaction on power loss only, record the number".
- **S6.** "htmx misses 60 fps on a phone": there is no phone or device lab here. Change: "Chrome DevTools performance trace at 4x CPU throttle, 300 rows at 1 Hz: no frame over 16.7 ms in a 30 s window". Also, Preact needs Node to bundle, which conflicts with "no Node" in D8. Say a vendored prebuilt `preact` ESM file with no bundler.
- **S5.** "Idle RSS under 16 MB" contradicts the 20 MB idle budget (line 1357). Pick one, or explain the 4 MB margin.
- **S2.** "Lists compared by the union of their elements' type trees" means an empty list matches any list. Require the scenario to make every list that is non-empty in the fixture non-empty in fusenet's response too.

### A11. MINOR: milestone acceptance items that name work from a later milestone

- M2 acceptance includes journey `serve-auth`, which covers "UI login" (line 1260). Login is built in M7.
- M3 says "orphans listed", "on System" (line 670). The System page is M7. Say "logged and returned by `/native/v1/orphans`".
- HP18's proof uses spike S6. Spikes are throwaway (line 1288), so the proof must be a real test in M7.

### A12. MINOR: HP15's live-apply table misses the `[web]` security keys

`api_key`, `nzb_key`, `password_hash`, `auth`, `allowed_hosts`, `trusted_proxies` and `prowlarr_api_key` are not in the table. These must apply at once, and a key change must trigger app re-sync and session invalidation (B10). Add a row.

### A13. MINOR: the `post_step` phase is ambiguous

The Phase enum (line 265) has no state for "engine done, server steps running". The status table says "Finished pending". The restart query reads "phase active, or post_step set". Say that `phase` stays `active` while `post_step` is set, and add `CHECK (post_step IS NULL OR phase = 'active')`.

### A14. MINOR: the `nzo_id` alphabet differs from the evidence

The plan uses `[a-z0-9]`. The research and fixtures show `[a-z0-9_]` (`SABnzbd_nzo_zsodgk_h`, `SABnzbd_nzo__kfizp0n`; SABnzbd builds ids with `tempfile.mkstemp`, `filesystem.py:1044`). Narrowing the alphabet is harmless, but "the fixture regex" in HP5's proof would then disagree with the generator. State both: generate from `[a-z0-9]`, and accept `[a-z0-9_]` on input.

### A15. MINOR: the dispatch table overlaps

Rows 6 and 7 (`/api/v1/indexer/{id}/newznab` and `/download`) overlap row 8 (`/api/v1/*`, full key), and row 7's auth is a token, not a key. Say "rows are matched in order; 6 and 7 before 8".

---

## Checked and found sound

- Engine file-name handling. Hostile article names are refused, not repaired, and job names never contain a separator (`crates/fusenet/src/names.rs:46-95`, with tests). The plan's "NZB file names are made safe by the engine" is true.
- RAR symlink entries are refused (`fusenet-rar/src/rar4.rs:248-251`, `rar5.rs:434`), so extraction cannot plant a symlink in the job folder.
- `fusenet-nzb` refuses custom entities and ignores DOCTYPE (`parse.rs:170, 262-263`). XXE and billion-laughs expansion do not apply to NZB input.
- HMAC token construction: a 128-bit truncated MAC, constant-time compare, a domain-separation prefix, and `issued` as u32 seconds (good until 2106).
- Constant-time key compare. Cookie flags `HttpOnly; SameSite=Strict`. Key-authenticated APIs ignore cookies, so CSRF against `/api` needs the key. The SABnzbd 403 surface is mirrored.
- The NZB key level matches SABnzbd's level-1 mode list (research A5 cites `api.py`).
- `addlocalfile` is refused when `local_roots` is empty.
- Proxying grabs with the indexer key kept server-side (D5), with redirect mode opt-in and a warning.
- SQLite WAL and `-shm` files take the database file's mode, so the 0600 on `fusenet.db` covers them (inferred from the SQLite unix VFS). The backup is the exception (B9).
- HP3's status mapping is closed over Sonarr's 16 names, with a test over every combination.
- HP1's dispatch rule is a pure function with an enumerated test.
- The HP2 crash tests kill from outside with no hooks, which is consistent with the no-mocks rule.
- D9 and the testing strategy contain no mocks. The fake indexer is a real HTTP server.
- No `unsafe` is proposed anywhere in the plan.
