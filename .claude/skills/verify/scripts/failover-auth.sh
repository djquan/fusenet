#!/usr/bin/env bash
# Journey: a primary that refuses the login is given up and the backup finishes the job
# (feature: failover). Needs a run whose first server refuses every password:
#   scripts/launch.sh --backup --auth-fail
# Writes evidence/failover-auth/ in the run directory.
#
# usage: scripts/failover-auth.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin failover-auth
"$here/reset.sh" "$RUN"

d=$RUN/evidence/failover-auth
"$here/capture.sh" failover-auth -- "$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$NZB" > /dev/null
stats_idle "$RUN/stats" "$RUN/backup-stats"
cp "$RUN/stats" "$d/primary-stats.txt"
cp "$RUN/backup-stats" "$d/backup-stats.txt"
segments=$(grep -c '<segment ' "$NZB")

expect "exit code is 0" exit_is "$d" 0
expect_path "$d/stdout.txt" "queued>downloading>verifying>completed"
expect "the output is byte-identical to what the server was given" \
  sh -c "cd '$RUN/out/post' && shasum -a 256 -c '$RUN/expected.sha256'"
expect "a server_unavailable event names server index 0 and its 481" \
  jq -es 'any(.[]; .event == "server_unavailable" and .server == 0 and (.reason | test("481")))' "$d/stdout.txt"
expect "the primary was asked for no article" sh -c "[ \"\$(sed -n 's/^bodies=//p' '$d/primary-stats.txt')\" = 0 ]"
expect "the backup was asked for all $segments articles" \
  sh -c "[ \"\$(sed -n 's/^bodies=//p' '$d/backup-stats.txt')\" = $segments ]"
expect "the backup supplied every segment with no observed article miss" \
  jq -es --argjson total "$segments" '.[-1].servers[1] |
    .is_backup == true and .segments_supplied == $total and .segments_rescued == 0' "$d/stdout.txt"
"$here/reset.sh" "$RUN"
finish
