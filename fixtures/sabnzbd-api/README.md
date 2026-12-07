# SABnzbd API fixtures

Real request and response pairs recorded from SABnzbd 4.5.4 (the Ubuntu `sabnzbdplus` package) on 2026-12-04. The web server's SABnzbd conformance tests replay them. The plan that uses them is [`docs/web-server/plan.md`](../../docs/web-server/plan.md); what each fixture shows is described in [`docs/web-server/research/sabnzbd-api.md`](../../docs/web-server/research/sabnzbd-api.md).

## Files

Each of the 150 fixtures is three files:

| File | Content |
| --- | --- |
| `<name>.request.txt` | The `curl` command that made the request |
| `<name>.response.txt` | The status line and headers, without `Date` and `Server` |
| `<name>.body` | The response body, byte for byte |

`shutdown.body` is a note, not a body: SABnzbd sent its headers and exited before the body arrived.

## How they were captured

1. SABnzbd ran as a plain process (not the system service) with a throwaway config in `/tmp/sabrun`, listening on `127.0.0.1:18090`.
2. Its news server was `fusenet-testserver`'s `serve` example, started with `--synthetic "Show.S01E01.720p.mkv:300000" --synthetic "Show.S01E01.nfo:1200"` at the default seed and part size. That gives the same NZB every run, so jobs really completed and failed.
3. The "broken" NZB is the same NZB with `@fusenet.test` replaced by `@missing.test`.
4. A local HTTP server served NZBs for the `addurl_*` fixtures.
5. `capture.sh NAME PATH_AND_QUERY [curl args]` made each request. Set `SAB_URL` to capture from another instance.

## What is in them, and what is not

- The API key `0123456789abcdef0123456789abcdef` and the NZB key `fedcba9876543210fedcba9876543210` were set for the capture only. `f9eae1f8e65743b9902492e3000457e8` is the key that `config_set_apikey_rotates` generated. None is used anywhere else.
- Passwords such as `hunter2` and `abc123` are test values for archive-password fixtures.
- The capture machine's hostname was replaced with `box1` (same length, so `Content-Length` still matches).
- In `fullstatus.body`, the machine's addresses were replaced with documentation addresses of the same length: `localipv4` is `198.51.100.10` (RFC 5737) and `ipv6` is `2001:0db8:0000:0000:0000:0000:0000:0001` (RFC 3849).
- Paths, epochs, ids and load averages are this run's values. Compare shapes (key sets, JSON types, status codes, content types), never values.

## Licence

SABnzbd is GPL-2.0-or-later. These files are recorded program output used as test data: field names, status strings and error strings that clients depend on. A few SABnzbd UI strings appear in them (warning texts, the hostname-check message). They are the recorded output of a GPL program and serve as test data only. They sit outside every crate and outside the Docker image, so no binary or image of fusenet contains them.
