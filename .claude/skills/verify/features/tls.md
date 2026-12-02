# TLS

A `[[server]]` with `tls = true` uses implicit TLS. `ca_file` names a PEM file that replaces the platform's trusted roots for that server; the test server's certificate is signed by `fixtures/nntp/tls/ca.pem`.

## Sub-features

- `tls-download` a clean post downloads byte-identical over TLS with `ca_file` set.
- `tls-untrusted` without `ca_file` the client refuses the certificate: exit 3, `server_failure`, a reason naming the TLS handshake, and nothing written to the output directory.

## How to get to it (user POV)

- Put `tls = true` and `ca_file = "/path/to/ca.pem"` in a `[[server]]` of the config file and run `fusenet download`.

## Driving it with scripts/tls.sh

Preconditions:

- `.claude/skills/verify/scripts/launch.sh --tls` succeeded. `scripts/doctor.sh` is all `ok`, including the TLS handshake check.

- **Whole journey.** `.claude/skills/verify/scripts/tls.sh`. It confirms the generated config has `ca_file`, runs `clean-download.sh` against the TLS server (so every [download-clean](./download-clean.md) assertion holds over TLS), then removes `ca_file` from a copy of the config and downloads again, asserting exit 3. It ends with `RESULT: pass`. Evidence: `$RUN/evidence/tls/result.txt`, `$RUN/evidence/tls-clean-download.txt`, `$RUN/evidence/tls-without-ca/`.

## Gotchas

- The `ca_file` path is joined to the config file's directory; the generated config uses an absolute path, which wins.
- The reason text for an untrusted certificate comes from the platform verifier and differs between macOS and Linux. The check matches only `TLS handshake`.
- Pointing a plain-text client (`tls = false`) at a TLS server is not driven: it waits 30 seconds for a greeting before giving up with exit 3.
- The fixture certificate is for `127.0.0.1` and `localhost` only, which is what `launch.sh` uses.
