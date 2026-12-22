#!/usr/bin/env bash
# Journey: `fusenet config check` logs in to every configured server and says what each
# answered (feature: config-check). Needs a plain run, no faults:
#   scripts/launch.sh
# Runs it against that server, against copies of the config with a wrong password, with no login
# and with a port nobody listens on, and against configs that cannot be used. The server that refuses
# every login is config-check-auth.sh. Writes evidence/config-check/ and
# evidence/config-check-*/ in the run directory.
#
# usage: scripts/config-check.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin config-check

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-config-check.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0

sed "s/$USER_PASSWORD/wrong-password/" "$CONFIG" > "$RUN/wrong-password.toml"
sed 's/^port = .*/port = 1/' "$CONFIG" > "$RUN/dead-port.toml"
printf 'work_dir = "%s"\n' "$RUN/work" > "$RUN/no-server.toml"
sed '/^username = /d; /^password = /d' "$CONFIG" > "$RUN/no-login.toml"
chmod 600 "$RUN/no-login.toml" "$RUN/wrong-password.toml" "$RUN/dead-port.toml" "$RUN/no-server.toml"

stats_idle
auth_before=$(counter auth_successes)
quits_before=$(counter quits)
"$here/capture.sh" config-check -- "$FUSENET" config check --config "$CONFIG"
"$here/capture.sh" config-check-json -- "$FUSENET" config check --json --config "$CONFIG"
stats_idle
d=$RUN/evidence/config-check
j=$RUN/evidence/config-check-json
cp "$RUN/stats" "$d/server-stats.txt"

expect "a good server: exit 0" exit_is "$d" 0
expect "a good server: stdout is one line, server 1 127.0.0.1:$PORT: ok (N ms)" \
  grep -Ex "server 1 127\\.0\\.0\\.1:$PORT: ok \\([0-9]+ ms\\)" "$d/stdout.txt"
expect "a good server: stdout has no other line" test "$(lines_of "$d/stdout.txt")" = 1
expect "a good server: stderr is empty" test ! -s "$d/stderr.txt"
expect "--json: exit 0" exit_is "$j" 0
expect "--json: exactly two events, a server event and a checked event" \
  jq -es 'map(.event) == ["server", "checked"]' "$j/stdout.txt"
expect "--json: the server event has server index 0 (text says server 1), address 127.0.0.1:$PORT, status ok, a millis number and no message" \
  jq -es --arg address "127.0.0.1:$PORT" '.[0] | .server == 0 and .address == $address and .status == "ok" and (.millis | type == "number") and (has("message") | not)' "$j/stdout.txt"
expect "--json: the checked event has servers 1, failed 0, exit_code 0" \
  jq -es '.[1] | .servers == 1 and .failed == 0 and .exit_code == 0' "$j/stdout.txt"
expect "the server counted one login for each check" \
  test "$(( $(counter auth_successes "$d/server-stats.txt") - auth_before ))" = 2
expect "and one goodbye for each: the check hangs up properly" \
  test "$(( $(counter quits "$d/server-stats.txt") - quits_before ))" = 2
expect "and no article was asked for: the check downloads nothing" test "$(counter bodies "$d/server-stats.txt")" = 0

"$here/capture.sh" config-check-wrong-password -- "$FUSENET" config check --config "$RUN/wrong-password.toml"
w=$RUN/evidence/config-check-wrong-password
expect "a wrong password: exit 3" exit_is "$w" 3
expect "a wrong password: the line names the server and says authentication failed" \
  grep -q "^server 1 127\\.0\\.0\\.1:$PORT: authentication failed" "$w/stdout.txt"
expect "a wrong password: stderr counts 1 of 1 servers" grep -qx 'fusenet: 1 of 1 servers cannot be used' "$w/stderr.txt"

"$here/capture.sh" config-check-no-login -- "$FUSENET" config check --config "$RUN/no-login.toml"
g=$RUN/evidence/config-check-no-login
expect "no login in the file for a server that wants one: exit 3" exit_is "$g" 3
expect "no login in the file: the line says authentication failed, 480" \
  grep -q "^server 1 127\\.0\\.0\\.1:$PORT: authentication failed: 480" "$g/stdout.txt"

"$here/capture.sh" config-check-dead-port -- "$FUSENET" config check --config "$RUN/dead-port.toml"
"$here/capture.sh" config-check-dead-port-json -- "$FUSENET" config check --json --config "$RUN/dead-port.toml"
p=$RUN/evidence/config-check-dead-port
pj=$RUN/evidence/config-check-dead-port-json
expect "a port nobody listens on: exit 3" exit_is "$p" 3
expect "a port nobody listens on: the line says unreachable" grep -q '^server 1 127\.0\.0\.1:1: unreachable' "$p/stdout.txt"
expect "a port nobody listens on: stderr counts 1 of 1 servers" grep -qx 'fusenet: 1 of 1 servers cannot be used' "$p/stderr.txt"
expect "a port nobody listens on, --json: exit 3" exit_is "$pj" 3
expect "a port nobody listens on, --json: status unreachable with a message" \
  jq -es '.[0] | .event == "server" and .status == "unreachable" and (.message | length > 0)' "$pj/stdout.txt"
expect "a port nobody listens on, --json: checked has failed 1 and exit_code 3" \
  jq -es '.[1] | .event == "checked" and .failed == 1 and .exit_code == 3' "$pj/stdout.txt"

"$here/capture.sh" config-check-missing-file -- "$FUSENET" config check --config "$RUN/does-not-exist.toml"
"$here/capture.sh" config-check-no-server -- "$FUSENET" config check --config "$RUN/no-server.toml"
"$here/capture.sh" config-check-no-server-json -- "$FUSENET" config check --json --config "$RUN/no-server.toml"
m=$RUN/evidence/config-check-missing-file
n=$RUN/evidence/config-check-no-server
nj=$RUN/evidence/config-check-no-server-json
expect "a config file that is not there: exit 2" exit_is "$m" 2
expect "a config file that is not there: stderr says it cannot read it" grep -q '^fusenet: cannot read the config file ' "$m/stderr.txt"
expect "a config with no server: exit 2" exit_is "$n" 2
expect "a config with no server: stderr says so" grep -q '^fusenet: .*no-server.toml has no \[\[server\]\] table' "$n/stderr.txt"
expect "a config with no server, --json: exit 2" exit_is "$nj" 2
expect "a config with no server, --json: one failed event with error config and exit_code 2" \
  jq -es 'length == 1 and (.[0] | .event == "failed" and .error == "config" and .exit_code == 2)' "$nj/stdout.txt"
finish
