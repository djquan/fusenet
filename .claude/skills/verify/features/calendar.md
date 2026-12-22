# Serve: the calendar feed

`fusenet serve` gives the air dates of the watched shows and the release days of the watched movies as iCalendar at `/calendar.ics?key=`, for the calendar of a phone. The plan is `docs/features/plan.md`, "Calendar feed".

## Sub-features

- `cal-link` Upcoming of Series has **Copy calendar link**. The link has the address the person reached fusenet at (or `public_url`) and a key of its own. The page does not show it.
- `cal-feed` the feed has the monitored episodes of watched shows and the days in cinemas and at home of monitored movies, from 30 days back to a year ahead. An event's id is made of TVmaze's or TMDB's, so a date that moves moves its event. An episode with no time of day, and a movie, is a whole day.
- `cal-poll` the answer has an `ETag`. A client that sends it back gets a 304 until an event changed: a show that was only read again changes nothing.
- `cal-key` the key opens the feed and nothing else, and no other key and no session opens the feed. **Make a new calendar key** on Settings, Security closes the old link and ends no session. The key is in no log.

## How to get to it (user POV)

- Open Series, Upcoming, press Copy calendar link, and give the link to a calendar as a subscription (on an iPhone: Settings, Calendar, Accounts, Add Subscribed Calendar).

## Driving it with scripts/calendar.sh

Preconditions: `scripts/launch.sh --serve --serve-news --serve-tvmaze`, then `scripts/doctor.sh` is all `ok`.

- **`calendar.sh`.** Signs in with curl, watches the show of the fake TVmaze, takes the link from Upcoming and reads the feed with a strict reader of its own (line ends, folds at 75 bytes between characters, escapes, one id an event), compares the event with the episode's row, polls with the `ETag`, tries the key on pages, the API and the feeds, makes a new key, and looks for both keys in the logs.

## Gotchas

- Hostile titles, whole days, movies, the edges of the window and a date that moves are `crates/fusenet-server/tests/calendar.rs` and `arrivals.rs` and `crates/fusenet-cli/tests/serve_calendar.rs`.
- The database and the config file hold the key, so the journey does not look for it there.
