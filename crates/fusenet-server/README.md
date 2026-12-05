# fusenet-server

`fusenet serve`: one process that downloads like SABnzbd, searches usenet indexers like Prowlarr, and speaks both of their APIs. The build plan is [`docs/web-server/plan.md`](../../docs/web-server/plan.md). This crate is being built milestone by milestone, so this file lists only what exists.

## What exists

The HTTP layer of the M2 skeleton: a bounded accept loop, and a router that applies the plan's dispatch table and the rule for reading an `/api` request. No handler is behind it yet, and there is no store, no auth and no `run`.

| Item | Role |
| --- | --- |
| `http::accept::serve(acceptor, service, limits, exempt, shutdown)` | The accept loop of HP8. Closes a connection that idles 60 s, takes 10 s over a request head, or is the 33rd from its address; at 256 connections it closes the idlest one with no request in flight from the busiest address. Stops listening when `shutdown` resolves, and lets requests in flight finish |
| `Acceptor`, `Serve` | The loop is generic over where connections come from (a `TcpListener`, or a test's wrapper) and over what answers them. `Serve::serve` gets the peer's address, which no header can carry |
| `http::router::Router::new(config, credentials, handlers)` | The dispatch table over `Serve`. `RouterConfig` holds the `UrlBase`, the directory file parts stream to, and `BodyLimits` |
| `Handlers::handle(route, routed)` | The one entry point behind the router. A `Route` is a row of the table (`Sab`, `Aggregate`, `Download(IndexerId)`, `ProwlarrV1`, `Ui`, ...); a `Routed` holds the peer, the request head, the merged `Params`, what the caller `Presented`, the staged `files` and the unread `body`. `Unimplemented` answers every route with a 404, until the real handlers replace it |
| `Credentials::level(key, source)` | The router's only question to auth: is this key valid where it was shown, and at what `KeyLevel` (`Full`, `Nzb`, `Feed`) |
| `UrlBase::new` | Validates `url_base` (a free first segment, no number, plain characters). The reserved names come from the table: `reserved_bases()` |
| `http::body::ApiReader`, `StagedFile` | The body rule. A file part streams to a file of mode 0600 in the upload directory, synced, and is removed when its `StagedFile` drops unless a handler calls `keep` |

The router answers two things itself: `GET /ping`, and row 4 (an `/api` request with no `mode` and no `t`, which SABnzbd 4.5.4 answers with `{"status":false,"error":"not implemented"}`). Everything else goes to `Handlers::handle`.

## Limits the loop and the rule enforce

| Limit | Value |
| --- | --- |
| Header timeout, idle timeout | 10 s from a head's first byte, 60 s from the last answer. No clock while a request is in flight |
| Connections | 32 per source address (not for a trusted proxy), 256 in all, a request head of at most 64 KiB |
| Before a key that may upload | 64 KiB of body in all, framing included; no file part; 4 such bodies at once, a fifth waits 2 s and gets 503; a body that sends nothing for 10 s gets 408 |
| After it | 64 KiB per non-file field, 1 MiB of non-file fields in all, 100 MiB of file parts |
| Urlencoded body | 64 KiB, refused from its `Content-Length` before any of it is read |

Every refusal is a status, never a silent close: 403 for a file part with no valid key (`API Key Required` or `API Key Incorrect`, as SABnzbd words them), 413, 408, 503, 400.

## Tests

`cargo test -p fusenet-server` runs everything. The tests use real sockets and no mocks; some need Linux loopback's whole `127.0.0.0/8`, and `a_poll_gets_through_a_flood_of_idle_sockets` needs `ulimit -n` of at least 8,512.

- `tests/accept.rs` drives the accept loop with a test service: the two clocks, the per-address cap and the exemption, who is evicted at the total cap, a head over the limit, a failing accept, a stop, and HP8's flood of 2,000 idle sockets with a poll behind them.
- `tests/routes.rs` pins every row of the table and the order they match in, with no base, with a base, and with a base a proxy strips. It routes the 150 recorded SABnzbd requests and the 19 entries of the client request corpus (`tests/client-requests/`, each with a citation from the client's source).
- `tests/body.rs` pushes 50 MiB bodies of every shape through the rule and checks the answer, the bytes the server read from the socket (under 128 KiB when it refuses), and that no staged file is left. It also covers where a key has to be, the four slots, and the stall clock.
- `tests/memory.rs` reads the peak resident set: a 50 MiB file part streams in a few MiB, an endless part header is not held, and with the pre-key cap off it is.
- `tests/shape.rs` and `tests/harness.rs` test the harness itself. The shape comparator (`tests/support/shape.rs`) is what the SABnzbd conformance tests will use: 150 of 150 recorded answers match themselves, and no single mutation that changes a type tree gets by.
- Unit tests in `src/http/` cover the credential grid, the table's matching and `UrlBase`, and, on a body that arrives chunk by chunk, that the rule pulls at most 64 KiB and one chunk before a key.

## Plugging in

The real handlers attach without a change to the router: the app state implements `Handlers`, a `Credentials` reads the settings' keys, `UrlBase::new` takes `[web] url_base`, and the store's `nzb/tmp/` is the upload directory. `accept::serve` takes the listener `run` has bound. A handler that reads `Routed::body` (any route but `/api`) must bound what it reads: the router reads only `/api` bodies.
