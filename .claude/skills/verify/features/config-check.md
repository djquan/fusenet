# Config check

`fusenet config check [--config PATH] [--json]` connects and logs in to every server in the config file, prints one line for each server in config order, and exits 0 only if all of them are `ok`. It downloads nothing. A server that cannot be used makes it exit 3. A config that cannot be read, or that has no server, exits 2.

## Sub-features

- `cc-ok` against a good server: exit 0, one stdout line `server 1 127.0.0.1:<port>: ok (N ms)`, empty stderr. The server counted one login and one `QUIT` for the check and no `BODY` request.
- `cc-json` with `--json`: a `server` event for each server (`server`, `address`, `status`, `millis`, and a `message` and a `hint` when it is not `ok`) and one `checked` event (`servers`, `failed`, `exit_code`).
- `cc-auth` a server that answers the login with `481`: exit 3, status `auth_failed`, the line says `authentication failed` and an indented line under it says what to check, stderr says `fusenet: 1 of 1 servers cannot be used`. With a backup the other server is still reported, in config order. A server with no `username` in the file that wants one ends the same way, with the server's `480`: with no login to send, the check asks for an article nobody posted (`STAT`).
- `cc-unreachable` a port nobody listens on: exit 3, status `unreachable`.
- `cc-config` a config file that is not there, or one with no `[[server]]`: exit 2, stderr names the file (`... has no [[server]] table`), and with `--json` one `failed` event with `error` `config`. A `password` that is not a quoted string (`password = 90817263`, `true`, a float) exits 2 the same way with ``line N: `password` must be a quoted string``, and the value is in neither the text nor the event; `download` says the same (`crates/fusenet-cli/tests/config_check.rs` drives both commands).

Not driven here: `connection_limit` and `protocol` (a TLS certificate the platform does not trust; `crates/fusenet-cli/tests/config_check.rs` does both).

## How to get to it (user POV)

- `fusenet config check` after writing the config file, before the first download. The hint on a failed download points to it.

## Driving it with scripts/config-check.sh and scripts/config-check-auth.sh

Preconditions:

- For `cc-ok`, `cc-json`, `cc-unreachable`, `cc-config` and a wrong password: `.claude/skills/verify/scripts/launch.sh`, then `scripts/doctor.sh` is all `ok`.
- For `cc-auth`: `.claude/skills/verify/scripts/launch.sh --backup --auth-fail`. The first server answers every login with `481`; the backup is good.

- **`config-check.sh`.** Runs the check in text and `--json` mode against the good server, then against copies of the config with a wrong password, with no login and with port 1, a missing file, and a config with no server. Evidence: `$RUN/evidence/config-check/`, `config-check-json/`, `config-check-wrong-password/`, `config-check-no-login/`, `config-check-dead-port/`, `config-check-dead-port-json/`, `config-check-missing-file/`, `config-check-no-server/`, `config-check-no-server-json/`.
- **`config-check-auth.sh`.** Runs both modes against the two-server config and asserts the two lines in order, the exit code, the events and the counters of both servers. Evidence: `$RUN/evidence/config-check-auth/` and `config-check-auth-json/`.

## Gotchas

- The reason text of an `unreachable` server comes from the operating system. The checks match only the word `unreachable`.
- The `auth_failed` message repeats the phrase (`authentication failed: authentication failed: 481 ...`). The journey matches `authentication`.
- Port 1 is used for the dead port, as in [json-and-exit-codes](./json-and-exit-codes.md); a machine that listens on it would make the journey fail.
