# Serve: notifications

`fusenet serve` tells a phone what happened, through Pushover. This is the Notifications part of `docs/features/plan.md`; the README of `crates/fusenet-server` has the parts and what a second service touches.

## Sub-features

- `not-destination` `/settings/notifications` lists the `[[notify]]` tables of `config.toml`: each has Test, Edit and Turn off, and Delete in its form. A form has the user key, the application token (both masked once saved; one from an environment variable or a file is named and not editable), the device, the sound, the name, and a tick for each kind: Episodes, Movies, Failed downloads, Servers and indexers, Needs attention, Other downloads.
- `not-test` Send a test sends "Test" through what the form holds and writes nothing. A row's Test is of the destination as it is saved.
- `not-episode` an episode that lands in the library is one message, about half a minute later, so that a season that lands together is one message with its count. It links to the show when `[web] public_url` is set.
- `not-restart` what happened is written down in the commit that made it happen, so a server that dies before it says so says it after the restart.
- `not-trouble` a refusal (a wrong key) is given up at once, and no answer or a 5xx after five tries. The destination's row and Needs attention say why, until it is changed or a message arrives.
- `not-stopped` a news server or an indexer that stops is told of after two minutes, and once in an hour at most. No journey waits that long: `crates/fusenet-server/tests/notify_health.rs` moves the clock.
- `not-delivery` each destination can have quiet hours, a daily delivery time in UTC and a temporary snooze. The journey saves and resumes a snooze. The clock tests in `crates/fusenet-server/tests/notify_send.rs` cross midnight, a restart and a retry.
- `not-action` the phone opens the exact job in History. Without a browser session it returns to that job after sign-in.
- `not-library` a daily library check reports two copies of the episode, leaves their contents intact and links from Needs attention until turned off. The phone gets a count and the direct link without file paths.

## How to get to it (user POV)

- Settings, Notifications, Add Pushover.

## Driving it with scripts/notifications.sh

Preconditions: `PAYLOAD="Show.S01E01.1080p.WEB.h264-FUSE.mkv:300000" .claude/skills/verify/scripts/launch.sh --serve --serve-news --serve-indexer --serve-tvmaze --serve-pushover`, then `scripts/doctor.sh` is all `ok`.

- **`notifications.sh`.** Signs in with curl and sets `public_url` to a name under `.example`. It sends a Test with a wrong key and with the right ones, and adds two destinations, the second with a wrong key. It adds the show, waits for the file in the library, checks that the event is in `notice_event` and unsaid, kills the server with SIGKILL and starts it again: the fake has one message for the episode, with its link. The second destination is under Needs attention and on its row, tried once; the right key is saved and both are clear. A job added through the API finishes and is told of to the one destination that ticked Other downloads. It turns a destination off, deletes it, and looks for both keys in the pages, the log, the outputs and the database. Evidence: `$RUN/evidence/notifications/` (the pages, `messages.json`).

## Gotchas

- `[pushover] url` must be the fake's address before anything is sent. The journey stops with exit 2 when it is not.
- Allow about three minutes for the watcher to file the episode and for each group of messages to reach the phone.
- `$PUSHOVER_MESSAGES` is written every 100 ms, so wait for a message with `wait_until`.

The journey saves **Only failures still unresolved after 5 min** and checks the saved control. The manual-clock tests in `tests/notify.rs` exercise filtering at delivery and retry.
