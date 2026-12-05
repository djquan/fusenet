#!/usr/bin/env bash
# Journey: `fusenet config check` names the server that refuses the login and still reports
# the others, in the order of the config file (feature: config-check). Needs a first server
# that answers every password with 481 and a good backup:
#   scripts/launch.sh --backup --auth-fail
# Writes evidence/config-check-auth/ in the run directory.
#
# usage: scripts/config-check-auth.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin config-check-auth

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-config-check-auth.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0

"$here/capture.sh" config-check-auth -- "$FUSENET" config check --config "$CONFIG"
"$here/capture.sh" config-check-auth-json -- "$FUSENET" config check --json --config "$CONFIG"
stats_idle "$RUN/stats" "$RUN/backup-stats"
d=$RUN/evidence/config-check-auth
j=$RUN/evidence/config-check-auth-json
cp "$RUN/stats" "$d/primary-stats.txt"
cp "$RUN/backup-stats" "$d/backup-stats.txt"

expect "exit 3 because one of two servers cannot be used" exit_is "$d" 3
expect "stdout has three lines: one for each server and the hint under the failed one" test "$(lines_of "$d/stdout.txt")" = 3
expect "line 1 is server 1, authentication failed" \
  sh -c "sed -n 1p '$d/stdout.txt' | grep -q '^server 1 127\\.0\\.0\\.1:$PORT: authentication failed'"
expect "the hint under it says what to check" \
  sh -c "sed -n 2p '$d/stdout.txt' | grep -qx '  check \`username\` and the password of this server in the config file'"
expect "line 3 is server 2, ok" \
  sh -c "sed -n 3p '$d/stdout.txt' | grep -Eq '^server 2 127\\.0\\.0\\.1:$BACKUP_PORT: ok \\([0-9]+ ms\\)\$'"
expect "stderr counts 1 of 2 servers" grep -qx 'fusenet: 1 of 2 servers cannot be used' "$d/stderr.txt"
expect "--json: exit 3" exit_is "$j" 3
expect "--json: server index 0 is auth_failed with a message that says authentication" \
  jq -es '.[0] | .event == "server" and .server == 0 and .status == "auth_failed" and (.message | test("authentication")) and (.hint | test("username"))' "$j/stdout.txt"
expect "--json: server index 1 is ok" jq -es '.[1] | .event == "server" and .server == 1 and .status == "ok"' "$j/stdout.txt"
expect "--json: checked has servers 2, failed 1, exit_code 3" \
  jq -es '.[2] | .event == "checked" and .servers == 2 and .failed == 1 and .exit_code == 3' "$j/stdout.txt"
expect "the server that refuses logins counted none" test "$(counter auth_successes "$d/primary-stats.txt")" = 0
expect "the backup counted one login for each check" test "$(counter auth_successes "$d/backup-stats.txt")" = 2
finish
