# Serve: built-in HTTPS

`[web] tls_cert_file` and `tls_key_file` make `fusenet serve` answer HTTPS on its listen address, with a certificate chain and a key that the config file names (PEM; the key as PKCS#8, SEC1 or PKCS#1). With neither key set the server speaks plain HTTP, which is what a reverse proxy in front of it wants and the plan's default. This is the M12 part of `docs/web-server/plan.md` that Q27 asks for. The files are read at start; a new certificate takes a restart.

## Sub-features

- `shs-chain` the server sends the certificates of `tls_cert_file`, in file order: one for a leaf file, two for a full chain. The chain verifies against its CA for `localhost`, and a client that trusts another CA refuses the server.
- `shs-alpn` a client that offers `h2` and then `http/1.1` is answered in HTTP/1.1, because the server speaks no other protocol.
- `shs-cleartext` a cleartext request to the port gets no HTTP answer, and the server answers the next HTTPS request.
- `shs-surface` the API (`mode=queue` with the full key, and its `API Key Required` without), the redirect of a first run to `/setup`, and the first-run line on stdout name an `https://` address, and the session cookie of a login is `Secure`.
- `shs-auth-cli` `fusenet health` (exit 0 and `answered /ping`) and `fusenet auth set-password` reach the HTTPS server on the loopback address by trusting the first certificate of the file, whatever name it is for, and nothing else.
- `shs-refused` a key that belongs to another certificate, or a certificate file with no PEM in it, stops the start with exit 2 and a message that names the setting and the file. Nothing listens, and the database is not opened.
- `shs-relative` the two paths are relative to the config file.

## How to get to it (user POV)

- Put `tls_cert_file = "fullchain.pem"` and `tls_key_file = "privkey.pem"` under `[web]` next to the files, and restart. Open `https://<name>:7272/`.

## Driving it with scripts/serve-https.sh

Preconditions: `.claude/skills/verify/scripts/launch.sh --serve`, then `scripts/doctor.sh` is all `ok`. Needs `openssl` and `jq`, and a `curl` with `--resolve` (any since 7.21).

- **`serve-https.sh`.** Stops the plain server the launch started, copies the full chain and the SEC1 key of `fixtures/web/tls` into `$WEB_DIR/tls/`, adds the two keys to the config, starts the server again with `start_web`, and drives every sub-feature above with curl and `openssl s_client` that trust only `fixtures/web/tls/ca.pem`. It then breaks the pair twice (another certificate's key, a file with no PEM) and runs the binary under `timeout 20` to read the refusal, and puts the good pair back. Evidence: `$RUN/evidence/serve-https-*/` (each command, its output and exit code, and `serve-https-chain.txt` from `openssl s_client`).

## Gotchas

- The test CA and keys are public on purpose (`fixtures/README.md`). Never trust the CA anywhere else.
- curl is told `--resolve localhost:PORT:127.0.0.1` because the server listens on `127.0.0.1` and the certificate is for the name `localhost`.
- The server's own `fusenet auth` client does not verify a name: it accepts exactly the first certificate of `tls_cert_file`. That is why the journey can reach it by `127.0.0.1` while the certificate is for `localhost`.
- A TLS client that connects and says nothing holds a slot of its address's cap for the handshake clock (10 s). `crates/fusenet-server/tests/tls.rs` drives that, with a short clock.
