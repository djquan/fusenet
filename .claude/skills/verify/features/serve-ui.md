# Serve: the UI in a browser

`fusenet serve` has a web UI: server-rendered pages, htmx, and a live stream, behind the login. This is milestone M8 of `docs/web-server/plan.md`: the shell and the navigation, sessions and CSRF, the stream, the Queue and History pages, the Search and Indexers pages (their journey is [serve-search-grab](./serve-search-grab.md)), and the Settings and System pages ([their own feature](./serve-settings.md)). Apps, Log and Orphans are pages that say they are not built yet.

## Sub-features

- `ui-login` the login form in a browser: a right password lands on the Queue page (`/`, title `Queue - fusenet`) with the six-entry navigation and Queue marked; a wrong one says so. The login, the first-run `/setup` page and the refusal of a `Host` use the same stylesheet.
- `ui-queue` the Queue page lists the jobs that are not finished, in the order the dispatcher runs them (the SABnzbd API's order), each with its name, status, category, priority, a native `<progress>`, the percent, the bytes done and the size, the speed and time left, and the buttons that fit its state. An empty queue says what to do.
- `ui-escape` a job's name is text. A name such as `<img src=x onerror="window.__xss=1">` is the row's `textContent`: no `img`, no inline script, nothing ran. It holds on the page, in every fragment the stream sends and in the answer of each button.
- `ui-live` the running job's bar, percent, speed and time left move on the page, and so does the speed readout above the list, from a stream (`GET /native/v1/events`) that sends a JSON message of numbers a second and markup only when the list changes. A job that finishes leaves the page by itself.
- `ui-buttons` Pause and Resume of a row, its priority (Force, High, Normal, Low), Move to the top and to the bottom, Delete and Delete and its files, the pause and the resume of the whole queue, Pause for 5, 15, 30 or 60 minutes, and Add a link. Each posts with htmx and the visitor's CSRF token, and does what the SABnzbd API's call does: the API shows the same state.
- `ui-history` the History page lists the finished jobs, newest first, in the order and with the status, category, size, folder and failure message that `mode=history` gives the same jobs, each with the time it ended (in the visitor's own time, with the instant in `<time datetime>`) and where it came from. Search, a category, Failed only and Archived change the list and the address in place; a page is 50 rows, with links to the next and the one before. Retry (a failed job), Archive, Delete and Delete and its files do what the API's `retry` and `history` `delete` do. A job that finishes while the page is open arrives at the top with no reload, from the same stream, which sends this page a `history` event when history changes. A job that ran a post-processing script has its output in the row, closed behind a summary that says `Script:` and the line history shows, as text whatever markup the script wrote (driven in [serve-scripts](./serve-scripts.md), `scripts-ui`). A name, a source or a message is text.
- `ui-csrf` a state change through the UI needs the same origin and the visitor's token. A post with no token, another visitor's, or an `Origin` of another site is 403 and changes nothing. A call by key is exempt.
- `ui-sessions` a session ends 30 days after it was last used or 90 days after it was made; its row is removed. **Log out everywhere** ends every session, the one that asked too, and the streams of those sessions. The cookie is `HttpOnly; SameSite=Strict`, and `Secure` over https.
- `ui-assets` the stylesheet, the page script, the icon and the two vendored htmx files are served as `/static/{name}.{hash}.{ext}` with `Cache-Control: immutable`, an `ETag` and a 304, with no session. `crates/fusenet-server/static/VENDOR.md` records each vendored file's version, source and checksum.
- `ui-csp` every page has `Content-Security-Policy: default-src 'self'; script-src 'self'; frame-ancestors 'self'; base-uri 'none'; form-action 'self'; object-src 'none'`, and a browser reports no violation and no script error on any of them.
- `ui-looks` light and dark follow the browser's `prefers-color-scheme`; on a phone the navigation is a tab bar at the bottom and nothing scrolls sideways.

## How to get to it (user POV)

- Open the URL `fusenet serve` printed, finish `/setup`, and the Queue page is the home page. Click a button, or add a link.

## Driving it with scripts/serve-ui.sh

Preconditions: `PAYLOAD="a-big.bin:6000000 b-mid.bin:1000000 c-mid.bin:1000000" scripts/launch.sh --part-size 100000 --serve --serve-news --slow 100000`, then `scripts/doctor.sh` is all `ok`. A Chrome (`google-chrome`, `chromium`) and Node 22 or later are on the `PATH`; without them the journey says `SKIP` and does not claim the UI verified.

- **`serve-ui.sh`.** Sets a password with `fusenet auth set-password`, drives a headless Chrome through the login, four jobs (one with a hostile name), the live progress of the running one, the buttons, Log out everywhere and the stream's behaviour after it, and saves the Queue page at 1280 and 390 pixels wide in light and dark. It then adds two jobs whose articles the news server lacks (one with the hostile name), opens the History page, compares it with the API's history, saves it in the same four sizes, adds a third failing job while the page is open, filters, and presses Retry, Archive and Delete and its files. Evidence: `$RUN/evidence/serve-ui/` (`result.txt`, `queue-desktop-light.png`, `queue-desktop-dark.png`, `queue-phone-light.png`, `queue-phone-dark.png`, `history-desktop-light.png`, `history-desktop-dark.png`, `history-phone-light.png`, `history-phone-dark.png`, `problems.json`, `browser.txt`).

## Gotchas

- The browser is `crates/fusenet-cli/tests/browser/drive.mjs`, the same driver as the Rust tests. It reads one JSON command a line and answers one a line; `scripts/browser.sh` wraps it for bash (`b_goto`, `b_eval`, `b_wait`, `b_click`, `b_shot`). Every wait is a poll with a timeout (`b_wait`), never a sleep.
- Chrome asks the page for `/favicon.ico` unless it links an icon; the layout does, so a 404 in the console is a bug.
- The journey takes its screenshots while the big job is still running, so the queue shows a bar burning, a paused row, a High job and the hostile name. The job finishes about 15 s after it is added.
- The frame test (300 rows, 4x CPU throttle, 30 s, no main-thread task over 16.7 ms) and the CPU of 50 streams are `crates/fusenet-cli/tests/serve_ui_load.rs`, which is `#[ignore]`d: they measure, and want a machine that is not busy. They are not part of this journey.
