# fusenet-testserver

A real NNTP server for tests and benchmarks, with fault injection. It listens on a TCP socket on `127.0.0.1`, with implicit TLS if asked, and speaks enough of RFC 3977 to serve `BODY`, `STAT`, `GROUP`, `DATE` and `AUTHINFO`. It builds each article from an `ArticleSource` with the encoder of [`fusenet-yenc`](../fusenet-yenc/README.md). It knows nothing about the client under test.

The crate is `publish = false`. The project's tests use it instead of mocks: a client test talks to this server over a real socket, and a failure case sets one of its `Faults`.

## Entry points

| Item | Role |
| --- | --- |
| `TestServer::start(ServerConfig)` | Binds a free port and serves until `shutdown()`. `addr()` gives the address. Several servers can run at once |
| `ServerConfig` | The articles, an optional login, TLS, a session limit, faults, and whether to cache encoded articles |
| `ArticleSource` | `Files` (real bytes, split into parts) or `Synthetic` (seeded pseudo-random files of any size, which need no storage). `nzb()` writes the matching NZB, and `expected_sha256()` gives each file's hash |
| `Faults` | Missing, corrupt, truncated or stalled articles, bad CRCs, wrong headers, slow or chunked output, latency, refused logins, connection limits, dropped connections, and more. `TestServer::set_faults` changes them while the server runs |
| `Stats` | What the server saw: connections, logins, how many times each article was asked for, and the bytes of the bodies it sent |
| `DeadAddress` | An address where nothing answers, for unreachable-server tests |
| `test_ca_der()` | The CA certificate that signs the server's TLS certificate, from `fixtures/nntp/tls/` |

Message-ids are `<file>.<part>@fusenet.test`, with a 0-based file index and a 1-based part number (`ArticleSource::message_id`).

## Example

```rust
use fusenet_testserver::{ArticleSource, Faults, ServerConfig, TestServer};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let articles = ArticleSource::Files {
        files: vec![("hello.bin".to_owned(), vec![7; 250_000])],
        part_size: 100_000,
    };
    let mut config = ServerConfig::new(articles.clone());
    config.faults = Faults {
        missing: [articles.message_id(0, 2)].into(),
        ..Faults::default()
    };
    let server = TestServer::start(config).await?;

    let nzb = articles.nzb("fusenet.test");
    assert_eq!(nzb.matches("<segment ").count(), 3);
    println!("serving {} articles at {}", 3, server.addr());

    server.shutdown().await;
    Ok(())
}
```

This example runs as a doctest (`cargo test -p fusenet-testserver --doc`). For whole downloads against the server, read `crates/fusenet/tests/support/` and `crates/fusenet-cli/tests/support/`.

## Standalone server

`examples/serve.rs` runs a `TestServer` on its own, so a person, an agent or the benchmark harness can point a real downloader at it. It serves files from `--dir`, or `--synthetic NAME:BYTES` files, writes the NZB, prints `listening <addr>`, and serves until it is killed:

```sh
cargo run -p fusenet-testserver --example serve -- --synthetic demo.bin:5000000 --nzb /tmp/demo.nzb
```

Run it with no arguments to list its options. The [`verify`](../../.claude/skills/verify/SKILL.md) skill and `bench/run.py` both drive it.

## Tests

`tests/protocol.rs` speaks NNTP to the server by hand over a plain socket and holds it to RFC 3977, RFC 4643 and its faults. It uses no client crate.
