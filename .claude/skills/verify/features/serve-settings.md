# Serve: the Settings and System pages

`fusenet serve` has pages to change its settings and to see what it is doing, behind the login (M8 of `docs/web-server/plan.md`). Each Settings form changes `config.toml` through the config writer, with the file's comments kept, and takes effect with no restart where HP15 says so. Apps, Import and Advanced, and the Log and Orphans pages of System, still say they are not built yet; the Indexers page has `[[indexer]]`.

## Sub-features

- `settings-servers` News servers: add, edit, turn off or on, delete, and **Test server**, which logs in with what the form holds (a password left as the mask is the stored one). A password is the mask and never the password; one that comes from an environment variable or a file says where, and is not the form's to change. A value the file refuses (a port out of range, a user name with no password, a name another server has) is shown on its field with the file's words and writes nothing.
- `settings-categories` Categories: the folder, post-processing level, priority and Newznab categories of each; one added; one deleted. The folder is a path below the finished folder, or a full path such as `/media/books` that only a signed-in session can set: it has to exist, be a folder, be writable (a probe file, removed at once) and not be fusenet's work folder or data directory, and each refusal is shown on the field with nothing written. A card says where its jobs land. `set_config` still takes a relative folder only. The default category `*` is always first, is created in the file by its first save, and has no Delete. A name is not edited.
- `settings-downloads` Downloads: `work_dir`, `complete_dir`, `watch_dir`, the speed limit (`rate_limit`), `bandwidth_max`, `download_free`, `default_pp`, `permissions`, `no_dupes` and `history_retention`, in one form. An empty field takes its key out. The folder of jobs in progress waits for a restart, and is refused while a job waits or runs.
- `settings-security` Security: the password (the current one is asked; the other sessions end, this one stays), the API, NZB and feed keys (shown to a session, each with **Make a new** key that ends the other sessions and keeps this one), who may skip the password, the networks, the proxies, the header and the names fusenet answers to, and **Log out everywhere**.
- `settings-outside-edit` A `config.toml` changed outside fusenet is found on every Settings page and on System, which show **Reload config**; a save is refused until it is read again, and the outside edit stands.
- `system-status` System: the version, how long it has run, the downloader and the queue, the data folder, config file and listen address, both disks with how full each is, what each news server sent today, this week, this month and in all, what needs attention (no server, a downloader that cannot use the settings, a restart pending, a disk pause, the proxy warning, a file changed outside) and the warnings, newest first, with **Clear warnings**.
- `settings-escape` Every name is text: a server or category named `<img src=x onerror="window.__xss=1">` is the heading's text, the field's value and the confirmation's words, and comes back as text from a refused form and from the answer of Test server.

## How to get to it (user POV)

- Sign in and open Settings or System in the navigation. Each Settings page has a row of tabs.

## Driving it with scripts/serve-settings.sh

Preconditions: `scripts/launch.sh --serve --serve-news`, then `scripts/doctor.sh` is all `ok`. A Chrome and Node 22 or later are on the `PATH`; without them the journey says `SKIP` and does not claim the pages verified.

- **`serve-settings.sh`.** Sets a password, puts a comment first in `config.toml`, and drives a headless Chrome through every page, Test server, a save with the comment kept, a port that is refused on its field, a category's level, priority and Newznab categories, a category's folder set to a full path (one that is not there and the data directory refused on the field, `set_config` still refusing a full path, a job published there with history's storage that path and the post byte for byte, `del_files` taking the job's folder and not the category's), a category named with markup (text) and its deletion, the Downloads form with the speed limit read back by the SABnzbd API and a size that is refused with the file's words, a new feed key and a new password with the browser still signed in (and the old password and the old session dead), and the System page. It takes twenty screenshots, five pages at 1280 and 390 pixels wide in light and dark. Evidence: `$RUN/evidence/serve-settings/` (`result.txt`, `problems.json`, `browser.txt`, `settings-<page>-<desktop|phone>-<light|dark>.png`, `system-<desktop|phone>-<light|dark>.png`), copied to `target/verify-evidence/m8-settings/`.

## Gotchas

- A form that posts is a plain form; **Test server**, **Delete** and **Make a new key** are htmx buttons. After a change that ended every session, the answer sets a new session cookie for the visitor who made it.
- Enabling `local_bypass` changes who the visitor is (the address, not the cookie), so the CSRF token of an open page is another visitor's: reload the page.
- Only a request that carries forwarded headers from a peer that is not in `trusted_proxies` raises the proxy warning, for an hour.
