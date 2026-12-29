# fusenet-nntp

An async NNTP client for downloading articles, on tokio. It connects over TCP or implicit TLS, logs in with `AUTHINFO`, and streams each `BODY` into a sink you supply, chunk by chunk, so a yEnc decoder reads it straight off the socket and no article is buffered whole.

It does not retry, fail over, or choose between servers. Each failure carries an `ErrorKind` that says what the caller should do, and the [`fusenet`](../fusenet/README.md) engine acts on it. It does not post articles, and it does not support STARTTLS.

## Entry points

| Item | Role |
| --- | --- |
| `Connector::new(ServerAddr, Option<Credentials>, Timeouts)` | Opens connections to one server. Build it once: loading the TLS roots is the expensive part |
| `connect(&ServerAddr, Option<&Credentials>, &Timeouts)` | `Connector::new` and `Connector::connect` for one connection |
| `Connection<S>` | One session over any `AsyncRead + AsyncWrite`: TCP, TLS or an in-memory pipe |
| `Connection::body(id, group, sink)` | `BODY <id>`, streamed into a `BodySink`. With a `group`, a `412` answer is retried once after `GROUP` |
| `Connection::send_body`, `read_body` | Pipelining: send several `BODY` commands, then read the answers in order |
| `Connection::stat`, `group`, `date`, `quit` | The other commands the engine uses |
| `BodySink`, `DiscardBody` | Receives the raw dot-stuffed body. `DiscardBody` only finds its end |
| `NntpError`, `ErrorKind` | `ArticleMissing`, `Transient`, `AuthFailed`, `ConnectionLimit` or `Fatal` |
| `Timeouts`, `TlsMode`, `TlsRoots` | Connect, TLS and idle-read timeouts (10 s, 10 s, 30 s by default); implicit TLS or none; platform roots or a PEM file |

## Example

```rust,no_run
use fusenet_nntp::{ArticleId, Credentials, DiscardBody, ServerAddr, Timeouts, TlsMode, connect};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let server = ServerAddr::new("news.example.com", 563, TlsMode::Implicit);
    let login = Credentials::new("me", "secret");
    let mut connection = connect(&server, Some(&login), &Timeouts::default()).await?;

    let id = ArticleId::parse("part1of10@example.com").ok_or("not a message-id")?;
    connection.body(&id, None, &mut DiscardBody::new()).await?;
    connection.quit().await?;
    Ok(())
}
```

This example compiles as a doctest (`cargo test -p fusenet-nntp --doc`). To decode the body instead of discarding it, implement `BodySink` over a `fusenet_yenc::Decoder`, as `YencSink` in `tests/support/yenc_sink.rs` does.

## Tests

- `tests/fetch.rs` and `tests/pipeline.rs` fetch and decode articles from a real `fusenet-testserver` over TCP and TLS, serially and pipelined.
- `tests/errors.rs` drives each error class with a fault in the test server, and checks that only a missing article leaves the connection usable.
- `tests/chunked.rs` has the server cut its writes at random points, and the client must still decode every article.
- `tests/framing.rs` scripts the far end of an in-memory pipe byte by byte, for every awkward split and malformed response.
- `benches/body.rs` measures `BODY` throughput over loopback, with and without the yEnc decoder.
- The `nntp_response` fuzz target plays arbitrary bytes as the server and checks that the outcome does not depend on how the stream is cut into reads ([`fuzz/README.md`](../../fuzz/README.md)).

## Safety

- Every stage runs under a timeout: connect, TLS handshake, each read or write, and the greeting and login together (three read timeouts, `Timeouts::handshake`).
- A successful `BODY` or `STAT` reply that names a different message-id ends the connection. No bytes from that body reach the sink. Replies without an id still rely on request order. Drain pipelined answers with `read_body` before calling `body`.
- A status line is limited to 2048 bytes (`MAX_STATUS_LINE` in `src/connection.rs`). A body has no length limit here: bound it in your `BodySink`. The engine's sink refuses an article past 16 MiB decoded.
- Credentials go out as clear text on a connection without TLS.
- The responses that map to each `ErrorKind` are decided in one function, `classify`, in `src/error.rs`.
